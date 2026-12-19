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
/// Fork (browser stall signals): a hand restart this soon after the last restart (by hand or
/// the watchdog's) leaves the running sidecar alone.
pub const MANUAL_RESTART_DEBOUNCE: Duration = Duration::from_secs(45);
/// A companion crash report this soon after the tab was revived is the revived crash's own
/// (its reports come in batches, after the sidecar saw the crash): it marks nothing.
const STALE_REPORT: Duration = Duration::from_secs(10);
/// A DevTools socket that received anything this recently is being read: no restart.
const CDP_RX_RECENT_MS: u64 = 3000;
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
    fn should_capture_diagnostics(self) -> bool {
        !matches!(self, Self::Manual)
    }

    /// The cooldown stamp it sets and obeys (none for a hand restart).
    fn stamp(self, hub: &BrowserHub) -> Option<&std::sync::Mutex<Option<Instant>>> {
        match self {
            Self::MissedPings | Self::CdpPings => Some(&hub.inner.watchdog_restart_at),
            Self::AttachBlocked => Some(&hub.inner.attach_restart_at),
            Self::Manual => None,
        }
    }

    /// The least time between two restarts of this kind.
    fn cooldown(self) -> Duration {
        match self {
            Self::AttachBlocked => ATTACH_RESTART_COOLDOWN,
            _ => WATCHDOG_COOLDOWN,
        }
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
                        // Fork (browser stall signals): counted from the sidecar's hello on
                        // (its playwright version is known then): a sidecar still starting
                        // is not penalised for the restart gap
                        Some(link) if !link.playwright.is_empty() => {
                            link.missed_pings += 1;
                            link.missed_pings >= PING_MISSES
                        }
                        _ => false,
                    }
                };
                // within the watchdog's cooldown of any restart (a hand one too) it waits; a
                // sidecar still missing pings after it is restarted on the next pass
                if wedged && self.may_restart(SidecarRestart::MissedPings) {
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
        let mut last_rx = Value::Null;
        let failing: Vec<String> = match self.request(
            "cdp_ping",
            None,
            None,
            json!({ "budget_ms": CDP_PING_BUDGET.as_millis() as u64 }),
            CDP_PING_TIMEOUT,
        ) {
            Ok(reply) => {
                last_rx = reply.result["cdp_last_rx"].clone();
                attached
                    .iter()
                    .filter(|name| {
                        let profile = &reply.result["profiles"][name.as_str()];
                        // a socket that received a moment ago is being read (a slow browser)
                        let reading = last_rx[name.as_str()]
                            .as_u64()
                            .is_some_and(|ms| ms < CDP_RX_RECENT_MS);
                        profile["attached"].as_bool() == Some(true)
                            && profile["ok"].as_bool() == Some(false)
                            && profile["code"].as_str() == Some("cdp_timeout")
                            && !reading
                    })
                    .cloned()
                    .collect()
            }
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
        let watchdog = self.config().sidecar_watchdog;
        tracing::warn!(event = "browser.host.cdp_ping", profiles = ?failing, failures, cdp_last_rx = %last_rx, watchdog, "the sidecar's DevTools connection did not answer while the browser did");
        if failures >= CDP_PING_MISSES && watchdog && self.may_restart(SidecarRestart::CdpPings) {
            self.restart_sidecar(SidecarRestart::CdpPings);
        }
    }

    fn set_cdp_failures(&self, n: u32) {
        if let Some(link) = self.inner.host.lock().unwrap().as_mut() {
            link.cdp_failures = n;
        }
    }

    /// Outside the cooldown of a restart of this kind.
    fn may_restart(&self, why: SidecarRestart) -> bool {
        // Fork (browser stall signals): the watchdog never restarts a sidecar another restart
        // (a hand one) started within its cooldown
        if matches!(why, SidecarRestart::MissedPings | SidecarRestart::CdpPings)
            && self
                .inner
                .last_sidecar_restart
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .is_some_and(|at| at.elapsed() < WATCHDOG_COOLDOWN)
        {
            return false;
        }
        why.stamp(self).is_none_or(|stamp| {
            stamp
                .lock()
                .unwrap()
                .is_none_or(|at| at.elapsed() >= why.cooldown())
        })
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
    /// The stuck one is unlinked at once (the next call starts a fresh one); its capture and
    /// its stop run on a thread of their own, outside every lock and caller (a companion's
    /// attach holds its profile lock).
    pub(super) fn restart_sidecar(&self, why: SidecarRestart) -> bool {
        let generation = match self.inner.host.lock().unwrap().as_ref() {
            Some(link) => link.generation,
            None => return false,
        };
        if let Some(stamp) = why.stamp(self) {
            *stamp.lock().unwrap() = Some(Instant::now());
        }
        // Fork (browser stall signals): any restart, for the hand-restart debounce and the hint
        *self
            .inner
            .last_sidecar_restart
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(Instant::now());
        let reason = why.reason();
        let Some(unlinked) = self.unlink_host(generation, Some(format!("{reason}; restarting")))
        else {
            return false;
        };
        let super::Unlinked { pid, child, stdin } = unlinked;
        // only this process's own child is ever sampled or signalled (a test's fake has none)
        let Some(mut child) = child else {
            return true;
        };
        let home = self.inner.home.clone();
        let capture = why.should_capture_diagnostics();
        let spawned = std::thread::Builder::new()
            .name("herdr-browser-sidecar-stop".into())
            .spawn(move || {
                // its stdin stays open through the capture: the sidecar exits on EOF
                if capture {
                    if let Some(path) =
                        crate::browser::diagnostics::capture(&home, "sidecar", pid, reason)
                    {
                        tracing::warn!(event = "browser.host.diagnostics", pid, path = %path.display(), "captured the stuck sidecar's stack sample and open files");
                    }
                }
                drop(stdin);
                super::host::kill_group(pid);
                let _ = child.wait();
            });
        if let Err(err) = spawned {
            // the child went with the closure: its process group is still ours to stop
            tracing::warn!(event = "browser.host.exit", pid, %err, "no thread for the sidecar's stop; stopping it now");
            super::host::kill_group(pid);
        }
        true
    }

    /// `browser.sidecar_restart` (`herdr browser sidecar restart`): the sidecar starts afresh
    /// now; a give-up after too many restarts is cleared. Blocks for the new one's `hello`.
    /// Fork (browser stall signals): within [`MANUAL_RESTART_DEBOUNCE`] of the last restart
    /// (by hand or the watchdog's) a running sidecar is left alone: every agent the stall hint
    /// reaches may ask at once. `Some(seconds since that restart)` then.
    pub fn sidecar_restart_now(&self) -> Result<Option<u64>, BrowserError> {
        // the check, the mark and the restart through the new one's hello are one critical
        // section: a second request waits and then finds the fresh sidecar
        let _one_at_a_time = self
            .inner
            .manual_restart
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        {
            let mut last = self
                .inner
                .last_sidecar_restart
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let since = last.map(|at| at.elapsed());
            if let Some(since) = since.filter(|since| *since < MANUAL_RESTART_DEBOUNCE) {
                if self.inner.host.lock().unwrap().is_some() {
                    tracing::info!(
                        event = "browser.host.restart",
                        secs_ago = since.as_secs(),
                        "a hand restart right after another restart was skipped"
                    );
                    return Ok(Some(since.as_secs()));
                }
            }
            // marked before the restart: the watchdog leaves the fresh one alone too
            *last = Some(Instant::now());
        }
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
            #[cfg(test)]
            {
                let respawn = self
                    .inner
                    .respawn_for_test
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .clone();
                if let Some(respawn) = respawn {
                    respawn(self);
                }
            }
            return Ok(None);
        }
        self.ensure_host()?;
        tracing::info!(
            event = "browser.host.restart",
            "browser sidecar restarted by hand"
        );
        Ok(None)
    }

    /// The companion's attach timed out twice: when its DevTools still answers, the sidecar
    /// is the one stuck. It is restarted (outside the cooldown) and the companion's
    /// registration deadline counts again, so the companion's next try meets a fresh sidecar
    /// instead of herdr killing a healthy companion. Whether it was restarted.
    pub(super) fn restart_sidecar_for_blocked_attach(&self, port: u16) -> bool {
        if !self.config().sidecar_watchdog
            || !self.may_restart(SidecarRestart::AttachBlocked)
            || !self.devtools_answers(port)
        {
            return false;
        }
        if self.inner.host.lock().unwrap().is_none() {
            return false;
        }
        // first: the capture before the kill takes seconds of the register deadline
        self.launcher().lock().hold_for_sidecar(Instant::now());
        self.restart_sidecar(SidecarRestart::AttachBlocked)
    }

    /// The targets of `profile`'s shown pages without network (an attach's `no_network`).
    pub(super) fn no_network_targets(&self, profile: &str) -> Vec<String> {
        self.inner
            .no_network_views
            .lock()
            .unwrap()
            .iter()
            .filter(|key| key.profile == profile)
            .map(|key| key.target_id.clone())
            .collect()
    }

    // ----- crashed tabs ---------------------------------------------------

    /// A tab's page crashed (`detail`: why, and the exit code, when the companion said).
    pub(super) fn note_tab_crashed(&self, key: TabKey, detail: Option<&str>) {
        let detail = detail.unwrap_or_default().trim().to_string();
        tracing::debug!(event = "browser.tab.crash_mark", profile = %key.profile, target = %key.target_id, %detail, "set");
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

    /// The tab closed or came back (`revived`: a navigate or reload brought it back).
    pub(super) fn forget_tab_crash(&self, key: &TabKey, revived: bool) {
        if self
            .inner
            .crashed_tabs
            .lock()
            .unwrap()
            .remove(key)
            .is_some()
        {
            tracing::debug!(event = "browser.tab.crash_mark", profile = %key.profile, target = %key.target_id, revived, "cleared");
        }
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

    /// Tests: a watchdog restart of the current sidecar.
    #[cfg(test)]
    pub fn restart_sidecar_for_test(&self) -> bool {
        self.restart_sidecar(SidecarRestart::CdpPings)
    }

    /// Tests: what `/json/version` answers (`None`: the real probe).
    #[cfg(test)]
    pub fn set_devtools_probe_for_test(&self, answer: Option<bool>) {
        *self.inner.devtools_probe_for_test.lock().unwrap() = answer;
    }

    /// Tests: what a hand restart does instead of spawning a sidecar.
    #[cfg(test)]
    pub fn set_respawn_for_test(&self, respawn: impl Fn(&BrowserHub) + Send + Sync + 'static) {
        *self
            .inner
            .respawn_for_test
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) =
            Some(std::sync::Arc::new(respawn));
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
