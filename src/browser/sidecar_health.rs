//! Fork (sidecar health): the browser sidecar's watchdog, restart and crashed tabs, a child
//! module of the hub so it reaches its private state.
//!
//! A sidecar can stop reading its browsers' DevTools sockets while its process and stdio stay
//! fine (the stdio `ping` answers, 0% CPU): every attach then times out, and herdr used to blame
//! the companion. Each supervisor pass also sends `cdp_ping` (one bounded DevTools round trip
//! per attached profile); two failures in a row while the browser's own `/json/version`
//! answers restart the sidecar (after a stack sample and its open files are captured:
//! `diagnostics`), never the browser. A companion attach that times out twice with the
//! companion's DevTools answering does the same, and the companion's registration deadline
//! counts again (`Launcher` hold), so herdr no longer kills a healthy companion for it.
//!
//! Crashed tabs: a tab whose renderer crashed (the companion's report with its reason and exit
//! code, or the sidecar's event) answers later ops at once with `tab_crashed`, until a
//! navigate or reload revives it (the sidecar reloads the page and attaches again) or it
//! closes.

use std::time::{Duration, Instant};

use serde_json::{json, Value};

use super::{is_companion, BrowserHub, PING_MISSES, PING_TIMEOUT};
use crate::browser::state::{ProfileStatus, TabKey};
use crate::browser::BrowserError;

/// cdp_ping's budget per profile (the sidecar's own bound).
pub const CDP_PING_BUDGET: Duration = Duration::from_millis(2500);
/// The hub's deadline for the cdp_ping answer.
pub const CDP_PING_TIMEOUT: Duration = Duration::from_secs(4);
/// CDP pings failed in a row, while the browser's DevTools answers, before the sidecar is
/// restarted.
pub const CDP_PING_MISSES: u32 = 2;
/// The least time between two automatic sidecar restarts (the respawn limit stays the last
/// word).
pub const WATCHDOG_COOLDOWN: Duration = Duration::from_secs(30);
/// A blocked companion attach restarts the sidecar at most this often (a frozen page can
/// block an attach with the companion answering too; a restart does not help that one).
pub const ATTACH_RESTART_COOLDOWN: Duration = Duration::from_secs(300);
/// A companion crash report this soon after the tab was revived is the revived crash's own
/// (its reports come in batches, after the sidecar saw the crash): it marks nothing.
const STALE_REPORT: Duration = Duration::from_secs(10);
/// How long the browser's `/json/version` may take to show it is alive.
const DEVTOOLS_PROBE: Duration = Duration::from_millis(1500);

/// The ops that still run on a crashed tab: its buffers, closing it, a page's watch going.
const CRASH_SAFE_OPS: [&str; 4] = ["close", "console", "network", "unwatch"];

/// Why the sidecar is restarted.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SidecarRestart {
    /// The supervisor's stdio pings went unanswered.
    MissedPings,
    /// cdp_ping failed twice while the browser answered.
    CdpPings,
    /// A companion attach timed out twice while the companion answered.
    AttachBlocked,
    /// `herdr browser sidecar restart`.
    Manual,
}

impl SidecarRestart {
    fn reason(self) -> &'static str {
        match self {
            Self::MissedPings => "the browser sidecar missed two pings",
            Self::CdpPings => {
                "the browser sidecar stopped reading the browser's DevTools connection (two CDP pings failed while the browser answered)"
            }
            Self::AttachBlocked => {
                "the companion did not accept the sidecar's attach twice while its DevTools answered"
            }
            Self::Manual => "restarted by hand (herdr browser sidecar restart)",
        }
    }

    /// Captured before the kill: a stuck process only (not a hand restart).
    fn diagnose(self) -> bool {
        !matches!(self, Self::Manual)
    }
}

/// The hint every message about a stuck browser driver carries.
pub const RESTART_HINT: &str = "`herdr browser sidecar restart` restarts herdr's browser driver (your tabs and the browser stay)";

/// The `tab_crashed` error of a tab whose page crashed (`detail`: the companion's reason and
/// exit code, when it told).
pub fn tab_crashed(detail: Option<&str>) -> BrowserError {
    let detail = detail
        .map(str::trim)
        .filter(|detail| !detail.is_empty())
        .map(|detail| format!(" ({detail})"))
        .unwrap_or_default();
    BrowserError::new(
        "tab_crashed",
        format!(
            "this tab's page crashed{detail}; reload it (browser navigate to its address, or browser history reload) or close it"
        ),
    )
}

impl BrowserHub {
    /// One supervisor pass over the sidecar: the stdio ping, then (it answered and a profile
    /// is attached) one CDP ping. Runs from `supervise`; tests call it directly.
    pub fn check_sidecar_health(&self) {
        if self.inner.host.lock().unwrap().is_none() {
            return;
        }
        match self.request("ping", None, None, Value::Null, PING_TIMEOUT) {
            Ok(_) => {
                if let Some(link) = self.inner.host.lock().unwrap().as_mut() {
                    link.missed_pings = 0;
                }
            }
            Err(err) if err.code == "browser_timeout" => {
                let wedged = {
                    let mut host = self.inner.host.lock().unwrap();
                    match host.as_mut() {
                        Some(link) => {
                            link.missed_pings += 1;
                            link.missed_pings >= PING_MISSES
                        }
                        None => false,
                    }
                };
                if wedged {
                    self.restart_sidecar(SidecarRestart::MissedPings);
                }
                return;
            }
            Err(_) => return,
        }
        self.check_cdp();
    }

    fn check_cdp(&self) {
        let attached: Vec<String> = match self.inner.host.lock().unwrap().as_ref() {
            Some(link) => link.attached.iter().cloned().collect(),
            None => return,
        };
        if attached.is_empty() {
            self.set_cdp_failures(0);
            return;
        }
        let failing: Vec<String> = match self.request(
            "cdp_ping",
            None,
            None,
            json!({ "budget_ms": CDP_PING_BUDGET.as_millis() as u64 }),
            CDP_PING_TIMEOUT,
        ) {
            Ok(reply) => attached
                .iter()
                .filter(|name| {
                    let profile = &reply.result["profiles"][name.as_str()];
                    profile["attached"].as_bool() == Some(true)
                        && profile["ok"].as_bool() == Some(false)
                        && profile["code"].as_str() == Some("cdp_timeout")
                })
                .cloned()
                .collect(),
            // the stdio ping answered a moment ago: no answer at all counts too
            Err(err) if err.code == "browser_timeout" => attached,
            // an older sidecar (unknown_op) or a restart under way: no verdict
            Err(_) => Vec::new(),
        };
        if failing.is_empty() {
            self.set_cdp_failures(0);
            return;
        }
        // The browser itself answers DevTools: the sidecar is the one not reading. A gone or
        // frozen browser is not the sidecar's fault (the profile checks handle a gone one).
        let browser_answers = failing.iter().any(|name| {
            self.profile_devtools_port(name)
                .is_some_and(|port| self.devtools_answers(port))
        });
        if !browser_answers {
            self.set_cdp_failures(0);
            return;
        }
        let failures = {
            let mut host = self.inner.host.lock().unwrap();
            match host.as_mut() {
                Some(link) => {
                    link.cdp_failures += 1;
                    link.cdp_failures
                }
                None => return,
            }
        };
        tracing::warn!(event = "browser.host.cdp_ping", profiles = ?failing, failures, "the sidecar's DevTools connection did not answer while the browser did");
        if failures >= CDP_PING_MISSES && self.watchdog_may_restart(WATCHDOG_COOLDOWN) {
            self.restart_sidecar(SidecarRestart::CdpPings);
        }
    }

    fn set_cdp_failures(&self, n: u32) {
        if let Some(link) = self.inner.host.lock().unwrap().as_mut() {
            link.cdp_failures = n;
        }
    }

    /// Outside `cooldown` since the last automatic restart.
    pub(super) fn watchdog_may_restart(&self, cooldown: Duration) -> bool {
        self.inner
            .watchdog_restart_at
            .lock()
            .unwrap()
            .is_none_or(|at| at.elapsed() >= cooldown)
    }

    /// The DevTools port of a profile herdr knows: the companion's lease, else the running
    /// profile's record.
    pub(super) fn profile_devtools_port(&self, name: &str) -> Option<u16> {
        if is_companion(name) {
            return self
                .inner
                .companion_host
                .lock()
                .unwrap()
                .as_ref()
                .map(|lease| lease.port);
        }
        match self.inner.state.lock().unwrap().profile(name) {
            ProfileStatus::Running { port, .. } => Some(port),
            _ => None,
        }
    }

    /// Whether the browser on `port` answers `/json/version` (tests answer it themselves).
    pub(super) fn devtools_answers(&self, port: u16) -> bool {
        #[cfg(test)]
        if let Some(answer) = *self.inner.devtools_probe_for_test.lock().unwrap() {
            return answer;
        }
        crate::browser::launch::json_version(port, DEVTOOLS_PROBE).is_some()
    }

    /// Restart the sidecar: a stuck one's stack sample and open files first (its own
    /// process only, never a test's fake), then its process group goes; the next browser
    /// call starts a fresh one and attaches again (the browsers and their tabs stay). Whether
    /// one was running.
    pub(super) fn restart_sidecar(&self, why: SidecarRestart) -> bool {
        let link = self
            .inner
            .host
            .lock()
            .unwrap()
            .as_ref()
            .map(|link| (link.generation, link.pid, link.child.is_some()));
        let Some((generation, pid, own_process)) = link else {
            return false;
        };
        let reason = why.reason();
        let diagnostics = (why.diagnose() && own_process)
            .then(|| crate::browser::diagnostics::capture(&self.inner.home, "sidecar", pid, reason))
            .flatten();
        if let Some(path) = &diagnostics {
            tracing::warn!(event = "browser.host.diagnostics", pid, path = %path.display(), "captured the stuck sidecar's stack sample and open files");
        }
        if why != SidecarRestart::Manual {
            *self.inner.watchdog_restart_at.lock().unwrap() = Some(Instant::now());
        }
        let note = diagnostics
            .map(|path| format!("{reason}; restarted (diagnostics: {})", path.display()))
            .unwrap_or_else(|| format!("{reason}; restarted"));
        self.drop_host(generation, Some(note));
        true
    }

    /// `browser.sidecar_restart` (`herdr browser sidecar restart`): the sidecar starts afresh
    /// now; a give-up after too many restarts is cleared. Blocks for the new one's `hello`.
    pub fn sidecar_restart_now(&self) -> Result<(), BrowserError> {
        self.restart_sidecar(SidecarRestart::Manual);
        self.inner.respawns.lock().unwrap().clear();
        {
            let mut state = self.inner.state.lock().unwrap();
            if matches!(state.host, crate::browser::state::HostStatus::Failed { .. }) {
                state.set_host(crate::browser::state::HostStatus::Absent);
            }
        }
        if self
            .inner
            .test_mode
            .load(std::sync::atomic::Ordering::Relaxed)
        {
            return Ok(());
        }
        self.ensure_host()?;
        tracing::info!(
            event = "browser.host.restart",
            "browser sidecar restarted by hand"
        );
        Ok(())
    }

    /// The companion's attach timed out twice: when its DevTools still answers, the sidecar
    /// is the one stuck. It is restarted (outside the cooldown) and the companion's
    /// registration deadline counts again, so the companion's next try meets a fresh sidecar
    /// instead of herdr killing a healthy companion. Whether it was restarted.
    pub(super) fn restart_sidecar_for_blocked_attach(&self, port: u16) -> bool {
        if !self.watchdog_may_restart(ATTACH_RESTART_COOLDOWN) || !self.devtools_answers(port) {
            return false;
        }
        if self.inner.host.lock().unwrap().is_none() {
            return false;
        }
        // first: the capture before the kill takes seconds of the register deadline
        self.launcher().lock().hold_for_sidecar(Instant::now());
        self.restart_sidecar(SidecarRestart::AttachBlocked)
    }

    // ----- crashed tabs ---------------------------------------------------

    /// A tab's page crashed (`detail`: why, and the exit code, when the companion said).
    pub(super) fn note_tab_crashed(&self, key: TabKey, detail: Option<&str>) {
        let detail = detail.unwrap_or_default().trim().to_string();
        self.inner
            .crashed_tabs
            .lock()
            .unwrap()
            .entry(key)
            .and_modify(|known| {
                if !detail.is_empty() {
                    known.clone_from(&detail);
                }
            })
            .or_insert(detail);
    }

    /// The companion's report of a crash (why, the exit code): marks the tab, unless it came
    /// right after a revive of it (then it is that crash's, already handled).
    pub(super) fn note_tab_crash_report(&self, key: TabKey, detail: &str) {
        let revived = self
            .inner
            .revived_tabs
            .lock()
            .unwrap()
            .get(&key)
            .is_some_and(|at| at.elapsed() < STALE_REPORT);
        if !revived {
            self.note_tab_crashed(key, Some(detail));
        }
    }

    /// The `tab_crashed` error of a marked tab, with what the companion said when it did.
    pub(super) fn crashed_error(&self, key: &TabKey) -> BrowserError {
        let detail = self.inner.crashed_tabs.lock().unwrap().get(key).cloned();
        tab_crashed(detail.as_deref())
    }

    /// The tab closed or came back (`revived`: a navigate or reload brought it back).
    pub(super) fn forget_tab_crash(&self, key: &TabKey, revived: bool) {
        self.inner.crashed_tabs.lock().unwrap().remove(key);
        let mut revived_tabs = self.inner.revived_tabs.lock().unwrap();
        revived_tabs.retain(|_, at| at.elapsed() < STALE_REPORT);
        if revived {
            revived_tabs.insert(key.clone(), Instant::now());
        } else {
            revived_tabs.remove(key);
        }
    }

    /// Before a sidecar request on a tab: a crashed one answers `tab_crashed` at once, except
    /// for what still works there and what revives it (navigate, a reload: told `crashed` so
    /// the sidecar revives it even when it did not see the crash itself). `Some(true)`: a
    /// revive goes out (its success clears the mark).
    pub(super) fn crash_gate(
        &self,
        op: &str,
        profile: Option<&str>,
        target: Option<&str>,
        args: &mut Value,
    ) -> Result<bool, BrowserError> {
        let (Some(profile), Some(target)) = (profile, target) else {
            return Ok(false);
        };
        let key = TabKey::new(profile, target);
        let Some(detail) = self.inner.crashed_tabs.lock().unwrap().get(&key).cloned() else {
            return Ok(false);
        };
        if CRASH_SAFE_OPS.contains(&op) {
            return Ok(false);
        }
        let revives = op == "navigate" || (op == "history" && args["action"] == "reload");
        if !revives {
            return Err(tab_crashed(Some(&detail)));
        }
        if !args.is_object() {
            *args = json!({});
        }
        args["crashed"] = json!(true);
        Ok(true)
    }

    /// Tests: what `/json/version` answers (`None`: the real probe).
    #[cfg(test)]
    pub fn set_devtools_probe_for_test(&self, answer: Option<bool>) {
        *self.inner.devtools_probe_for_test.lock().unwrap() = answer;
    }

    /// Tests: whether a tab is marked crashed.
    #[cfg(test)]
    pub fn tab_crashed_for_test(&self, profile: &str, target: &str) -> bool {
        self.inner
            .crashed_tabs
            .lock()
            .unwrap()
            .contains_key(&TabKey::new(profile, target))
    }
}
