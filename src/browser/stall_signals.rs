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
    /// The timeouts since the last operation that succeeded: one agent
    /// retrying a dead address while others succeed is no stuck driver.
    streak: VecDeque<Instant>,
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
            for marks in [&mut self.timeouts, &mut self.streak] {
                if marks.len() == TIMEOUT_MARKS {
                    marks.pop_front();
                }
                marks.push_back(now);
            }
            self.last_timeout = Some((unix, what));
        }
    }

    /// An operation that succeeded: the timeout streak ends.
    pub fn record_success(&mut self, ms: u64, now: Instant) {
        self.record(ms, None, now, 0);
        self.streak.clear();
    }

    fn prune(&mut self, now: Instant) {
        for marks in [&mut self.timeouts, &mut self.streak] {
            while marks
                .front()
                .is_some_and(|at| now.saturating_duration_since(*at) > TIMEOUT_WINDOW)
            {
                marks.pop_front();
            }
        }
    }

    /// Timeouts within [`TIMEOUT_WINDOW`] of `now`.
    pub fn recent_timeouts(&self, now: Instant) -> u32 {
        within_window(&self.timeouts, now)
    }

    /// Timeouts within [`TIMEOUT_WINDOW`] of `now` and since the last
    /// operation that succeeded (what the stuck-driver hint counts).
    pub fn timeout_streak(&self, now: Instant) -> u32 {
        within_window(&self.streak, now)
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

fn within_window(marks: &VecDeque<Instant>, now: Instant) -> u32 {
    marks
        .iter()
        .filter(|at| now.saturating_duration_since(**at) <= TIMEOUT_WINDOW)
        .count() as u32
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
    // browser- or profile-wide (a single page's DevTools silence is a
    // plain timeout: it counts toward the streak only)
    const NO_ANSWER: [&str; 3] = [
        "the browser did not answer DevTools",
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

/// A sidecar restart this recent is not suggested again.
pub const RECENT_RESTART: Duration = Duration::from_secs(60);

/// What the hint knows besides the error.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct HintFacts {
    /// Timeouts in the last 15 minutes since the last call that
    /// succeeded, this one included.
    pub recent_timeouts: u32,
    /// The Mac a remote browser link serves the browser from: its driver
    /// runs there, so this machine's restart would not help.
    pub linked: Option<String>,
    /// Seconds since the last sidecar restart (by hand or the watchdog's),
    /// when one happened.
    pub restarted_secs_ago: Option<u64>,
}

/// The sentence an agent's timeout error ends with, `None` when the
/// timeout says nothing about the driver. `server_replaced` is asked only
/// once a hint is due (it stats the server binary).
pub fn stall_hint(
    kind: StallKind,
    facts: &HintFacts,
    server_replaced: impl FnOnce() -> bool,
) -> Option<String> {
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
    let action = match facts.restarted_secs_ago {
        Some(secs) if secs <= RECENT_RESTART.as_secs() => format!(
            "it was restarted {secs} s ago, so do not restart it again: retry once, then ask the user."
        ),
        _ => format!(
            "{}; run it unless it was restarted in the last minute, or ask the user.",
            super::hub::SIDECAR_RESTART_HINT
        ),
    };
    let mut hint = format!("{recent}{cause}, and {HINT_MARK}: {action}");
    if server_replaced() {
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

/// One warning of [`stale_warnings`]: a unique kind (the doctor's JSON
/// check id) and its display text.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StaleWarning {
    /// `stale_server` (it reports no health), `stale_server_version`,
    /// `stale_server_binary` or `stale_sidecar`.
    pub kind: &'static str,
    pub text: String,
    /// A herdr restart would fix it (false: the versions only differ).
    pub restart: bool,
}

fn warning(kind: &'static str, text: String) -> StaleWarning {
    StaleWarning {
        kind,
        text,
        restart: true,
    }
}

/// Whether version `a` is older than `b` (their `x.y.z` bases; `None`
/// when either does not parse).
fn older(a: &str, b: &str) -> Option<bool> {
    let base = |v: &str| crate::update::Version::parse(v.split('-').next().unwrap_or(v));
    Some(base(a)? < base(b)?)
}

/// The warnings `herdr browser status` and `doctor` lead with: the running
/// server or its sidecar older than (or different from) the herdr this CLI
/// is. `cli_assets`: the sha256 of the sidecar files this herdr bundles;
/// `cli_version`: this herdr's version.
pub fn stale_warnings(
    status: &BrowserStatusInfo,
    cli_assets: &str,
    cli_version: &str,
    now: u64,
) -> Vec<StaleWarning> {
    use super::shape::age;
    let mut out = Vec::new();
    let Some(health) = status.health.as_ref() else {
        out.push(warning(
            "stale_server",
            format!("server: the running herdr server is older than this herdr (it does not report browser health); {RESTART_HERDR}"),
        ));
        if let Some(runtime) = status.runtime.as_ref() {
            if !runtime.assets_sha256.is_empty() && runtime.assets_sha256 != cli_assets {
                out.push(warning(
                    "stale_sidecar",
                    format!(
                        "sidecar: its files on disk ({}) are not the ones this herdr bundles ({}); {RESTART_HERDR}",
                        short(&runtime.assets_sha256),
                        short(cli_assets)
                    ),
                ));
            }
        }
        return out;
    };
    let server = &health.server;
    if server.version != cli_version {
        let restart = older(&server.version, cli_version) == Some(true);
        let text = if restart {
            format!(
                "server: runs herdr {}, older than this herdr {cli_version}; {RESTART_HERDR}",
                server.version
            )
        } else {
            format!(
                "server: runs herdr {}, this herdr is {cli_version} (the versions differ)",
                server.version
            )
        };
        out.push(StaleWarning {
            kind: "stale_server_version",
            text,
            restart,
        });
    }
    if server.exe_replaced {
        // an mtime from before the server started (a copy that kept its
        // time) says nothing about when it was replaced
        let replaced_age = server
            .exe_replaced_mtime_unix
            .filter(|at| *at >= server.started_unix)
            .map(|at| format!(" {} ago", age(now.saturating_sub(at))))
            .unwrap_or_default();
        out.push(warning(
            "stale_server_binary",
            format!(
                "server: {} was replaced{replaced_age} after this server started {} ago; {RESTART_HERDR}",
                server.exe.as_deref().unwrap_or("the herdr binary"),
                age(now.saturating_sub(server.started_unix))
            ),
        ));
    }
    if let Some(running) = health.sidecar_assets_sha256.as_deref() {
        if running != cli_assets {
            out.push(warning(
                "stale_sidecar",
                format!(
                    "sidecar: runs other files ({}{}) than this herdr bundles ({}); {RESTART_HERDR}",
                    short(running),
                    health
                        .sidecar_started_unix
                        .map(|at| format!(", started {} ago", age(now.saturating_sub(at))))
                        .unwrap_or_default(),
                    short(cli_assets)
                ),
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
            classify("browser_timeout", "the page did not answer DevTools", false),
            Some(StallKind::Timeout)
        );
        for message in [
            "the browser did not answer DevTools",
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
        let never = || false;
        let facts = HintFacts {
            recent_timeouts: 1,
            ..HintFacts::default()
        };
        let silent = stall_hint(StallKind::DriverSilent, &facts, never).unwrap();
        assert!(
            silent.starts_with("herdr's browser driver did not answer at all"),
            "{silent}"
        );
        assert!(silent.contains("all browser calls share it"));
        assert!(silent.contains(super::super::hub::SIDECAR_RESTART_HINT));
        assert!(silent.ends_with("unless it was restarted in the last minute, or ask the user."));
        let browser = stall_hint(StallKind::BrowserSilent, &facts, never).unwrap();
        assert!(
            browser.starts_with("the browser did not answer herdr's browser driver"),
            "{browser}"
        );
        // one slow page is no stuck driver, and the binary is not even looked at
        assert_eq!(
            stall_hint(StallKind::Timeout, &facts, || panic!("no stat")),
            None
        );
        let repeated = HintFacts {
            recent_timeouts: 4,
            ..HintFacts::default()
        };
        let hint = stall_hint(StallKind::Timeout, &repeated, || true).unwrap();
        assert!(
            hint.starts_with("4 browser calls timed out in the last 15 min; "),
            "{hint}"
        );
        assert!(hint.ends_with("ask the user to restart herdr."), "{hint}");
        // just restarted: not suggested again
        let restarted = HintFacts {
            restarted_secs_ago: Some(20),
            ..repeated.clone()
        };
        let hint = stall_hint(StallKind::DriverSilent, &restarted, never).unwrap();
        assert!(
            hint.ends_with("it was restarted 20 s ago, so do not restart it again: retry once, then ask the user."),
            "{hint}"
        );
        assert!(!hint.contains("`herdr browser sidecar restart`"), "{hint}");
        // a linked browser's driver runs on the other Mac
        let linked = HintFacts {
            linked: Some("studio".into()),
            ..repeated
        };
        assert_eq!(stall_hint(StallKind::DriverSilent, &linked, never), None);
    }

    #[test]
    fn a_hint_is_added_once() {
        let hint = stall_hint(StallKind::DriverSilent, &HintFacts::default(), || false).unwrap();
        let once = with_hint("open exceeded 30000 ms", &hint);
        assert_eq!(once, format!("open exceeded 30000 ms — {hint}"));
        assert_eq!(with_hint(&once, &hint), once);
    }

    #[test]
    fn a_success_ends_the_timeout_streak() {
        let mut stats = CallStats::default();
        let t0 = Instant::now();
        stats.record(30_000, Some("navigate: dead".into()), t0, 1);
        stats.record(30_000, Some("navigate: dead".into()), t0, 2);
        assert_eq!(stats.timeout_streak(t0), 2);
        stats.record_success(80, t0);
        stats.record(30_000, Some("navigate: dead".into()), t0, 3);
        assert_eq!(stats.timeout_streak(t0), 1);
        // status still counts every timeout of the window
        assert_eq!(stats.recent_timeouts(t0), 3);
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
        let kinds = |warnings: &[StaleWarning]| warnings.iter().map(|w| w.kind).collect::<Vec<_>>();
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
        assert_eq!(kinds(&warnings), ["stale_server_binary", "stale_sidecar"]);
        assert_eq!(
            warnings[0].text,
            "server: /u/.local/bin/herdr was replaced 5d ago after this server started 6d ago; restart herdr so browser fixes apply"
        );
        assert!(
            warnings[1]
                .text
                .starts_with("sidecar: runs other files (bbbbbbbbbbbb, started"),
            "{}",
            warnings[1].text
        );

        // a replacement whose mtime predates the server start gives no age
        let mut kept_time = health(true, None);
        kept_time.server.exe_replaced_mtime_unix = Some(500);
        let warnings = stale_warnings(
            &BrowserStatusInfo {
                health: Some(kept_time),
                ..BrowserStatusInfo::default()
            },
            "aaaaaaaaaaaaaaaa",
            "0.9.5",
            now,
        );
        assert!(
            warnings[0]
                .text
                .starts_with("server: /u/.local/bin/herdr was replaced after this server started"),
            "{}",
            warnings[0].text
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
        assert_eq!(kinds(&warnings), ["stale_server", "stale_sidecar"]);
        assert!(warnings[0].text.contains("older than this herdr"));
        assert!(warnings[1]
            .text
            .starts_with("sidecar: its files on disk (cccccccccccc)"));

        // an older server is told to restart; a newer or other one only differs
        let warnings = stale_warnings(&current, "aaaaaaaaaaaaaaaa", "0.9.6", now);
        assert_eq!(kinds(&warnings), ["stale_server_version"]);
        assert_eq!(
            warnings[0].text,
            "server: runs herdr 0.9.5, older than this herdr 0.9.6; restart herdr so browser fixes apply"
        );
        let warnings = stale_warnings(&current, "aaaaaaaaaaaaaaaa", "0.9.4", now);
        assert_eq!(
            warnings[0].text,
            "server: runs herdr 0.9.5, this herdr is 0.9.4 (the versions differ)"
        );
        let warnings = stale_warnings(&current, "aaaaaaaaaaaaaaaa", "0.9.5-preview.20261219", now);
        assert!(warnings[0].text.ends_with("(the versions differ)"));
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
