//! Fork (browser stall signals): what tells an agent and the user that
//! herdr's browser driver (the sidecar) is stuck, or that the running
//! server is older than the herdr installed on disk.
//!
//! On 2026-12-19 the sidecar's DevTools connection went deaf for about 70
//! minutes while the live server was an older build that lacked the
//! watchdog: every browser call answered a bare timeout and nothing said
//! that one shared driver was stuck, or that a herdr restart would bring
//! the fix. This module keeps the facts for that: a bounded sample of
//! recent call latencies (recorded per operation on the connection lane,
//! never on a render path), the binary the server started from, and the
//! wording of the hints.

use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, UNIX_EPOCH};

use crate::api::schema::{BrowserCallStatsInfo, BrowserServerBuildInfo, BrowserStatusInfo};

/// How many recent operations the latency figures cover.
pub const CALL_SAMPLES: usize = 200;
/// The window `timeouts_15m` counts in.
pub const TIMEOUT_WINDOW: Duration = Duration::from_secs(15 * 60);
/// At most this many timeout marks are kept (older ones fall out first).
const TIMEOUT_MARKS: usize = 256;
/// From this many timeouts in the window, an ordinary timeout (a slow page
/// can cause one) gets the stuck-driver hint too.
pub const REPEATED_TIMEOUTS: u32 = 3;
/// Every hint carries this, so an error is never annotated twice.
const HINT_MARK: &str = "all browser calls share it";

/// The recent operations' latencies and timeouts.
#[derive(Debug, Default)]
pub struct CallStats {
    samples: VecDeque<u64>,
    timeouts: VecDeque<Instant>,
    last_timeout: Option<(u64, String)>,
}

impl CallStats {
    /// One operation that took `ms`; `timeout` names it (op and message)
    /// when it answered `browser_timeout`.
    pub fn record(&mut self, ms: u64, timeout: Option<String>, now: Instant, unix: u64) {
        if self.samples.len() == CALL_SAMPLES {
            self.samples.pop_front();
        }
        self.samples.push_back(ms);
        self.prune(now);
        if let Some(what) = timeout {
            if self.timeouts.len() == TIMEOUT_MARKS {
                self.timeouts.pop_front();
            }
            self.timeouts.push_back(now);
            self.last_timeout = Some((unix, what));
        }
    }

    fn prune(&mut self, now: Instant) {
        while self
            .timeouts
            .front()
            .is_some_and(|at| now.saturating_duration_since(*at) > TIMEOUT_WINDOW)
        {
            self.timeouts.pop_front();
        }
    }

    /// Timeouts within [`TIMEOUT_WINDOW`] of `now`.
    pub fn recent_timeouts(&self, now: Instant) -> u32 {
        self.timeouts
            .iter()
            .filter(|at| now.saturating_duration_since(**at) <= TIMEOUT_WINDOW)
            .count() as u32
    }

    /// The figures `browser.status` answers (sorts a copy of at most
    /// [`CALL_SAMPLES`] values; only a status call asks).
    pub fn info(&self, now: Instant) -> BrowserCallStatsInfo {
        let mut sorted: Vec<u64> = self.samples.iter().copied().collect();
        sorted.sort_unstable();
        BrowserCallStatsInfo {
            samples: sorted.len() as u32,
            p50_ms: percentile(&sorted, 50),
            p95_ms: percentile(&sorted, 95),
            max_ms: sorted.last().copied().unwrap_or(0),
            timeouts_15m: self.recent_timeouts(now),
            last_timeout_unix: self.last_timeout.as_ref().map(|(at, _)| *at),
            last_timeout: self.last_timeout.as_ref().map(|(_, what)| what.clone()),
        }
    }
}

/// Nearest-rank percentile of an ascending slice (0 when empty).
fn percentile(sorted: &[u64], pct: usize) -> u64 {
    if sorted.is_empty() {
        return 0;
    }
    let rank = (pct * sorted.len()).div_ceil(100).max(1);
    sorted[rank.min(sorted.len()) - 1]
}

/// A binary's identity on disk: modification time (ms) and length.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ExeFingerprint {
    pub mtime_ms: u64,
    pub len: u64,
}

impl ExeFingerprint {
    pub fn of(path: &Path) -> Option<Self> {
        let meta = std::fs::metadata(path).ok()?;
        let mtime_ms = meta
            .modified()
            .ok()?
            .duration_since(UNIX_EPOCH)
            .ok()?
            .as_millis() as u64;
        Some(Self {
            mtime_ms,
            len: meta.len(),
        })
    }
}

/// The binary this process started from, read when the hub is created
/// (server start): read later, an install's `mv -f` would already show the
/// new file.
#[derive(Debug, Clone)]
pub struct ServerBuild {
    pub version: String,
    pub started_unix: u64,
    pub exe: Option<PathBuf>,
    pub fingerprint: Option<ExeFingerprint>,
}

impl ServerBuild {
    pub fn capture() -> Self {
        let exe = std::env::current_exe().ok();
        let fingerprint = exe.as_deref().and_then(ExeFingerprint::of);
        Self {
            version: crate::build_info::version(),
            started_unix: super::unix_now(),
            exe,
            fingerprint,
        }
    }

    /// The file at the server's path now, when it is another one than the
    /// server started from (one stat; asked by a status call or a failed
    /// browser call only).
    pub fn replaced_by(&self) -> Option<ExeFingerprint> {
        let now = ExeFingerprint::of(self.exe.as_deref()?);
        replaced(self.fingerprint, now)
    }

    pub fn info(&self) -> BrowserServerBuildInfo {
        let replaced = self.replaced_by();
        BrowserServerBuildInfo {
            version: self.version.clone(),
            started_unix: self.started_unix,
            exe: self.exe.as_ref().map(|exe| exe.display().to_string()),
            exe_mtime_unix: self.fingerprint.map(|f| f.mtime_ms / 1000),
            exe_replaced: replaced.is_some(),
            exe_replaced_mtime_unix: replaced.map(|f| f.mtime_ms / 1000),
        }
    }
}

/// `now` when it is another binary than `started` (both known). A missing
/// file says nothing: herdr may be mid-install or run from elsewhere.
pub fn replaced(
    started: Option<ExeFingerprint>,
    now: Option<ExeFingerprint>,
) -> Option<ExeFingerprint> {
    match (started, now) {
        (Some(started), Some(now)) if started != now => Some(now),
        _ => None,
    }
}

/// Why a failed browser call may mean a stuck driver.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StallKind {
    /// The sidecar sent no answer at all by the deadline (it answers even a
    /// slow page's timeout itself).
    DriverSilent,
    /// The browser did not answer the sidecar where no page load is
    /// involved: the companion's control page (`companion open did not
    /// answer in 5000 ms`), a DevTools call, or a step of a profile's
    /// serial chain.
    BrowserSilent,
    /// Any other `browser_timeout` (a slow page can cause one).
    Timeout,
}

/// The kind of a failed call, `None` when it is no timeout.
pub fn classify(code: &str, message: &str, driver_silent: bool) -> Option<StallKind> {
    if code != "browser_timeout" {
        return None;
    }
    if driver_silent {
        return Some(StallKind::DriverSilent);
    }
    const NO_ANSWER: [&str; 4] = [
        "the companion did not answer",
        "did not answer DevTools",
        "the browser did not create the tab in time",
        "a tab operation did not finish within",
    ];
    let silent = (message.contains("companion ") && message.contains(" did not answer in "))
        || NO_ANSWER.iter().any(|needle| message.contains(needle));
    Some(if silent {
        StallKind::BrowserSilent
    } else {
        StallKind::Timeout
    })
}

/// What the hint knows besides the error.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct HintFacts {
    /// Timeouts in the last 15 minutes, this one included.
    pub recent_timeouts: u32,
    /// The herdr binary was replaced after the server started.
    pub server_replaced: bool,
    /// The Mac a remote browser link serves the browser from: its driver
    /// runs there, so this machine's restart would not help.
    pub linked: Option<String>,
}

/// The sentence an agent's timeout error ends with, `None` when the
/// timeout says nothing about the driver.
pub fn stall_hint(kind: StallKind, facts: &HintFacts) -> Option<String> {
    if facts.linked.is_some() {
        return None;
    }
    let recent = if facts.recent_timeouts >= 2 {
        format!(
            "{} browser calls timed out in the last 15 min; ",
            facts.recent_timeouts
        )
    } else {
        String::new()
    };
    let cause = match kind {
        StallKind::DriverSilent => {
            "herdr's browser driver did not answer at all (it answers even a slow page's timeout), so it may be stuck"
        }
        StallKind::BrowserSilent => {
            "the browser did not answer herdr's browser driver; if browser calls keep timing out, the driver may be stuck"
        }
        StallKind::Timeout if facts.recent_timeouts >= REPEATED_TIMEOUTS => {
            "if pages that should load quickly keep timing out, herdr's browser driver may be stuck"
        }
        StallKind::Timeout => return None,
    };
    let mut hint = format!(
        "{recent}{cause}, and {HINT_MARK}: run `herdr browser sidecar restart` (your tabs and the browser stay), or ask the user."
    );
    if facts.server_replaced {
        hint.push_str(
            " herdr was updated after its server started, so browser fixes are not running yet: ask the user to restart herdr.",
        );
    }
    Some(hint)
}

/// `message` with `hint` after it, once.
pub fn with_hint(message: &str, hint: &str) -> String {
    if message.contains(HINT_MARK) {
        return message.to_string();
    }
    format!("{} — {hint}", message.trim_end())
}

const RESTART_HERDR: &str = "restart herdr so browser fixes apply";

/// The warnings `herdr browser status` and `doctor` lead with: the running
/// server or its sidecar older than the herdr this CLI is.
/// `cli_assets`: the sha256 of the sidecar files this herdr bundles.
/// `cli_version`: this herdr's version.
pub fn stale_warnings(
    status: &BrowserStatusInfo,
    cli_assets: &str,
    cli_version: &str,
    now: u64,
) -> Vec<String> {
    use super::shape::age;
    let mut out = Vec::new();
    let Some(health) = status.health.as_ref() else {
        out.push(format!(
            "server: the running herdr server is older than this herdr (it does not report browser health); {RESTART_HERDR}"
        ));
        if let Some(runtime) = status.runtime.as_ref() {
            if !runtime.assets_sha256.is_empty() && runtime.assets_sha256 != cli_assets {
                out.push(format!(
                    "sidecar: its files on disk ({}) are not the ones this herdr bundles ({}); {RESTART_HERDR}",
                    short(&runtime.assets_sha256),
                    short(cli_assets)
                ));
            }
        }
        return out;
    };
    let server = &health.server;
    if server.version != cli_version {
        out.push(format!(
            "server: runs herdr {}, this herdr is {cli_version}; {RESTART_HERDR}",
            server.version
        ));
    }
    if server.exe_replaced {
        out.push(format!(
            "server: {} was replaced{} after this server started {} ago; {RESTART_HERDR}",
            server.exe.as_deref().unwrap_or("the herdr binary"),
            server
                .exe_replaced_mtime_unix
                .map(|at| format!(" {} ago", age(now.saturating_sub(at))))
                .unwrap_or_default(),
            age(now.saturating_sub(server.started_unix))
        ));
    }
    if let Some(running) = health.sidecar_assets_sha256.as_deref() {
        if running != cli_assets {
            out.push(format!(
                "sidecar: runs other files ({}{}) than this herdr bundles ({}); {RESTART_HERDR}",
                short(running),
                health
                    .sidecar_started_unix
                    .map(|at| format!(", started {} ago", age(now.saturating_sub(at))))
                    .unwrap_or_default(),
                short(cli_assets)
            ));
        }
    }
    out
}

fn short(sha: &str) -> &str {
    sha.get(..12).unwrap_or(sha)
}

/// `1.2 s`, `830 ms`.
fn ms_text(ms: u64) -> String {
    if ms >= 1000 {
        format!("{:.1} s", ms as f64 / 1000.0)
    } else {
        format!("{ms} ms")
    }
}

/// The calls line of status and doctor, `None` before any call.
pub fn calls_line(calls: &BrowserCallStatsInfo, now: u64) -> Option<String> {
    if calls.samples == 0 && calls.timeouts_15m == 0 {
        return None;
    }
    let mut line = format!(
        "calls: last {} · p50 {} · p95 {} · max {} · {} timeout{} in 15 min",
        calls.samples,
        ms_text(calls.p50_ms),
        ms_text(calls.p95_ms),
        ms_text(calls.max_ms),
        calls.timeouts_15m,
        if calls.timeouts_15m == 1 { "" } else { "s" }
    );
    if let (Some(at), Some(what)) = (calls.last_timeout_unix, calls.last_timeout.as_deref()) {
        let what: String = super::shape::sanitize(what.lines().next().unwrap_or(""))
            .chars()
            .take(80)
            .collect();
        line.push_str(&format!(
            " (last {} ago: {what})",
            super::shape::age(now.saturating_sub(at))
        ));
    }
    Some(line)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::api::schema::{BrowserHealthInfo, BrowserRuntimeInfo};

    #[test]
    fn the_sample_is_bounded_and_its_percentiles_use_nearest_rank() {
        let mut stats = CallStats::default();
        let t0 = Instant::now();
        for ms in 1..=(CALL_SAMPLES as u64 + 50) {
            stats.record(ms, None, t0, 0);
        }
        let info = stats.info(t0);
        assert_eq!(info.samples, CALL_SAMPLES as u32);
        // the oldest 50 fell out: 51..=250 remain
        assert_eq!(info.p50_ms, 150);
        assert_eq!(info.p95_ms, 240);
        assert_eq!(info.max_ms, 250);
        assert_eq!(percentile(&[], 50), 0);
        assert_eq!(percentile(&[7], 95), 7);
        assert_eq!(percentile(&[1, 2], 50), 1);
    }

    #[test]
    fn timeouts_count_only_within_fifteen_minutes() {
        let mut stats = CallStats::default();
        let t0 = Instant::now();
        stats.record(30_500, Some("navigate: slow".into()), t0, 100);
        stats.record(
            5_000,
            Some("open: companion open did not answer in 5000 ms".into()),
            t0 + Duration::from_secs(600),
            700,
        );
        stats.record(40, None, t0 + Duration::from_secs(601), 701);
        assert_eq!(stats.recent_timeouts(t0 + Duration::from_secs(601)), 2);
        // the first one leaves the window
        let later = t0 + TIMEOUT_WINDOW + Duration::from_secs(1);
        assert_eq!(stats.recent_timeouts(later), 1);
        let info = stats.info(later);
        assert_eq!(info.timeouts_15m, 1);
        assert_eq!(info.last_timeout_unix, Some(700));
        assert!(info.last_timeout.unwrap().starts_with("open: companion"));
    }

    #[test]
    fn timeout_marks_are_bounded() {
        let mut stats = CallStats::default();
        let t0 = Instant::now();
        for _ in 0..(TIMEOUT_MARKS + 10) {
            stats.record(1, Some("x".into()), t0, 0);
        }
        assert_eq!(stats.recent_timeouts(t0), TIMEOUT_MARKS as u32);
    }

    #[test]
    fn a_replaced_binary_is_one_with_another_mtime_or_length() {
        let a = ExeFingerprint {
            mtime_ms: 1_000,
            len: 10,
        };
        let b = ExeFingerprint {
            mtime_ms: 2_000,
            len: 10,
        };
        let c = ExeFingerprint {
            mtime_ms: 1_000,
            len: 11,
        };
        assert_eq!(replaced(Some(a), Some(a)), None);
        assert_eq!(replaced(Some(a), Some(b)), Some(b));
        assert_eq!(replaced(Some(a), Some(c)), Some(c));
        assert_eq!(replaced(Some(a), None), None, "a missing file says nothing");
        assert_eq!(replaced(None, Some(b)), None);
    }

    #[test]
    fn a_server_build_sees_its_binary_replaced_on_disk() {
        let dir = std::env::temp_dir().join(format!("herdr-stall-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let exe = dir.join("herdr");
        std::fs::write(&exe, b"old").unwrap();
        let build = ServerBuild {
            version: "0.9.5".into(),
            started_unix: 1,
            exe: Some(exe.clone()),
            fingerprint: ExeFingerprint::of(&exe),
        };
        assert!(!build.info().exe_replaced);
        // an install writes a new file and moves it over the old one
        let next = dir.join("herdr.new");
        std::fs::write(&next, b"newer build").unwrap();
        std::fs::rename(&next, &exe).unwrap();
        let info = build.info();
        assert!(info.exe_replaced);
        assert!(info.exe_replaced_mtime_unix.is_some());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn timeouts_are_classified_by_who_did_not_answer() {
        assert_eq!(
            classify("browser_timeout", "navigate exceeded 30000 ms (…)", true),
            Some(StallKind::DriverSilent)
        );
        assert_eq!(
            classify(
                "browser_timeout",
                "companion open did not answer in 5000 ms",
                false
            ),
            Some(StallKind::BrowserSilent)
        );
        assert_eq!(
            classify("browser_timeout", "the companion did not answer", false),
            Some(StallKind::BrowserSilent)
        );
        for message in [
            "the page did not answer DevTools",
            "a tab operation did not finish within 30000 ms",
        ] {
            assert_eq!(
                classify("browser_timeout", message, false),
                Some(StallKind::BrowserSilent)
            );
        }
        assert_eq!(
            classify(
                "browser_timeout",
                "page.goto: Timeout 30000ms exceeded",
                false
            ),
            Some(StallKind::Timeout)
        );
        assert_eq!(
            classify(
                "navigation_failed",
                "companion open did not answer in 5000 ms",
                true
            ),
            None
        );
    }

    #[test]
    fn the_hint_names_the_shared_driver_and_the_restart() {
        let facts = HintFacts {
            recent_timeouts: 1,
            ..HintFacts::default()
        };
        let silent = stall_hint(StallKind::DriverSilent, &facts).unwrap();
        assert!(
            silent.starts_with("herdr's browser driver did not answer at all"),
            "{silent}"
        );
        assert!(silent.contains("all browser calls share it"));
        assert!(silent.contains("`herdr browser sidecar restart`"));
        assert!(silent.ends_with("or ask the user."));
        let browser = stall_hint(StallKind::BrowserSilent, &facts).unwrap();
        assert!(
            browser.starts_with("the browser did not answer herdr's browser driver"),
            "{browser}"
        );
        // one slow page is no stuck driver
        assert_eq!(stall_hint(StallKind::Timeout, &facts), None);
        let repeated = HintFacts {
            recent_timeouts: 4,
            server_replaced: true,
            linked: None,
        };
        let hint = stall_hint(StallKind::Timeout, &repeated).unwrap();
        assert!(
            hint.starts_with("4 browser calls timed out in the last 15 min; "),
            "{hint}"
        );
        assert!(hint.ends_with("ask the user to restart herdr."), "{hint}");
        // a linked browser's driver runs on the other Mac
        let linked = HintFacts {
            linked: Some("studio".into()),
            ..repeated
        };
        assert_eq!(stall_hint(StallKind::DriverSilent, &linked), None);
    }

    #[test]
    fn a_hint_is_added_once() {
        let hint = stall_hint(StallKind::DriverSilent, &HintFacts::default()).unwrap();
        let once = with_hint("open exceeded 30000 ms", &hint);
        assert_eq!(once, format!("open exceeded 30000 ms — {hint}"));
        assert_eq!(with_hint(&once, &hint), once);
    }

    fn health(exe_replaced: bool, sidecar: Option<&str>) -> BrowserHealthInfo {
        BrowserHealthInfo {
            server: BrowserServerBuildInfo {
                version: "0.9.5".into(),
                started_unix: 1_000,
                exe: Some("/u/.local/bin/herdr".into()),
                exe_mtime_unix: Some(900),
                exe_replaced,
                exe_replaced_mtime_unix: exe_replaced.then_some(5_000),
            },
            sidecar_assets_sha256: sidecar.map(str::to_string),
            sidecar_started_unix: sidecar.map(|_| 2_000),
            calls: BrowserCallStatsInfo::default(),
        }
    }

    #[test]
    fn stale_warnings_name_an_older_server_and_sidecar() {
        let now = 1_000 + 6 * 86_400;
        let current = BrowserStatusInfo {
            health: Some(health(false, Some("aaaaaaaaaaaaaaaa"))),
            ..BrowserStatusInfo::default()
        };
        assert!(stale_warnings(&current, "aaaaaaaaaaaaaaaa", "0.9.5", now).is_empty());

        let stale = BrowserStatusInfo {
            health: Some(health(true, Some("bbbbbbbbbbbbbbbb"))),
            ..BrowserStatusInfo::default()
        };
        let warnings = stale_warnings(&stale, "aaaaaaaaaaaaaaaa", "0.9.5", now);
        assert_eq!(warnings.len(), 2, "{warnings:?}");
        assert!(
            warnings[0].starts_with("server: /u/.local/bin/herdr was replaced"),
            "{}",
            warnings[0]
        );
        assert!(warnings[0].ends_with("restart herdr so browser fixes apply"));
        assert!(
            warnings[1].starts_with("sidecar: runs other files (bbbbbbbbbbbb, started"),
            "{}",
            warnings[1]
        );

        // a server from before this change reports no health at all
        let old = BrowserStatusInfo {
            runtime: Some(BrowserRuntimeInfo {
                assets_sha256: "cccccccccccccccc".into(),
                ..BrowserRuntimeInfo::default()
            }),
            ..BrowserStatusInfo::default()
        };
        let warnings = stale_warnings(&old, "aaaaaaaaaaaaaaaa", "0.9.5", now);
        assert_eq!(warnings.len(), 2, "{warnings:?}");
        assert!(warnings[0].contains("older than this herdr"));
        assert!(warnings[1].starts_with("sidecar: its files on disk (cccccccccccc)"));

        // another version (a preview, an older stable) says so too
        let warnings = stale_warnings(&current, "aaaaaaaaaaaaaaaa", "0.9.6", now);
        assert_eq!(
            warnings,
            vec![
                "server: runs herdr 0.9.5, this herdr is 0.9.6; restart herdr so browser fixes apply"
                    .to_string()
            ]
        );
    }

    #[test]
    fn the_calls_line_reads_latency_and_timeouts() {
        assert_eq!(calls_line(&BrowserCallStatsInfo::default(), 0), None);
        let calls = BrowserCallStatsInfo {
            samples: 120,
            p50_ms: 140,
            p95_ms: 2_300,
            max_ms: 30_512,
            timeouts_15m: 4,
            last_timeout_unix: Some(1_000),
            last_timeout: Some(
                "open: browser_timeout: companion open did not answer in 5000 ms".into(),
            ),
        };
        assert_eq!(
            calls_line(&calls, 1_120).unwrap(),
            "calls: last 120 · p50 140 ms · p95 2.3 s · max 30.5 s · 4 timeouts in 15 min (last 2m ago: open: browser_timeout: companion open did not answer in 5000 ms)"
        );
    }
}
