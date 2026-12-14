//! Fork: Claude Code session chains.
//!
//! When the user backgrounds a Claude Code session, Claude's daemon carries
//! it on as a fork-resume (`--fork-session --resume <old>.jsonl`) outside the
//! pane, under a new session id, and appends one record to the old
//! session's transcript:
//!
//! ```text
//! {"type":"continued-in","timestamp":"…","sessionId":"<old>","continuedInSessionId":"<new>"}
//! ```
//!
//! The pane still names the old id (read from its command line or its
//! hooks), so a resume would reopen the conversation as it stood before the
//! fork. [`newest_session_in`] follows those records to the newest link.
//!
//! A link counts only while it is the old transcript's last word: when a
//! conversation entry (any line with a `"uuid"`) follows the record, the old
//! session was resumed in place afterwards and the link is stale. Only small
//! bookkeeping lines (`last-prompt`, `cost-state`) follow a live link, so the
//! record is looked for in the transcript's last [`TAIL_BYTES`] only;
//! transcripts run to hundreds of megabytes.
//!
//! Each transcript's link is cached by (path, modification time, length).
//! This reads files: it runs on identity and resume events (a restore, an
//! activation or restart, a reopen, a caller resolved by its session id),
//! never on render, PTY or detection paths.

use std::collections::{HashMap, HashSet};
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};
use std::time::SystemTime;

use crate::agent_resume::{AgentSessionRef, AgentSessionRefKind, PersistedAgentSession};

/// The most links followed from one session.
pub const MAX_DEPTH: usize = 16;
/// How much of a transcript's end is searched for its `continued-in` record.
pub const TAIL_BYTES: u64 = 256 * 1024;
/// Cached transcripts before the cache starts over.
const CACHE_CAP: usize = 512;

const RECORD_TYPE: &str = "continued-in";

#[derive(Clone, PartialEq, Eq)]
struct Stamp {
    modified: Option<SystemTime>,
    len: u64,
}

/// A transcript's link: the session it was continued in and when the
/// record says that happened (unix ms; `None` without a readable time).
#[derive(Clone, PartialEq, Eq, Debug)]
struct Link {
    to: String,
    at_ms: Option<u64>,
}

type Cache = HashMap<PathBuf, (Stamp, Option<Link>)>;

fn cache() -> &'static Mutex<Cache> {
    static CACHE: OnceLock<Mutex<Cache>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(HashMap::new()))
}

/// A session id that can name a transcript file in its project directory.
fn valid_id(id: &str) -> bool {
    AgentSessionRef::id(id).is_some() && crate::agent_resume::is_safe_path_component(id)
}

/// Fork (session binding): a Claude session id a user may name
/// (`agent.rebind`): one that can name a transcript, made of letters,
/// digits, `-` and `_` only (Claude's are UUIDs).
pub fn is_session_id(id: &str) -> bool {
    valid_id(id)
        && id.len() <= 128
        && id
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-' || byte == b'_')
}

fn transcript_file(dir: &Path, id: &str) -> PathBuf {
    dir.join(format!("{id}.jsonl"))
}

/// The session `id`'s transcript (in `dir`) says it was continued in, if
/// its last record says so and nothing was written to it since. Missing or
/// unreadable files have no link.
fn continued_in(dir: &Path, id: &str) -> Option<String> {
    link_of(dir, id).map(|link| link.to)
}

/// [`continued_in`] with the record's time.
fn link_of(dir: &Path, id: &str) -> Option<Link> {
    let path = transcript_file(dir, id);
    let meta = std::fs::metadata(&path)
        .ok()
        .filter(|meta| meta.is_file())?;
    let stamp = Stamp {
        modified: meta.modified().ok(),
        len: meta.len(),
    };
    if let Ok(cache) = cache().lock() {
        if let Some((cached, link)) = cache.get(&path) {
            if *cached == stamp {
                return link.clone();
            }
        }
    }
    let link = read_tail(&path, stamp.len)
        .ok()
        .and_then(|(tail, partial)| link_in_tail(&tail, partial, id));
    if let Ok(mut cache) = cache().lock() {
        if cache.len() >= CACHE_CAP {
            cache.clear();
        }
        cache.insert(path, (stamp, link.clone()));
    }
    link
}

/// The file's last [`TAIL_BYTES`]; `true` when that starts mid-file (its
/// first line is partial).
fn read_tail(path: &Path, len: u64) -> std::io::Result<(Vec<u8>, bool)> {
    let mut file = std::fs::File::open(path)?;
    let start = len.saturating_sub(TAIL_BYTES);
    file.seek(SeekFrom::Start(start))?;
    let mut tail = Vec::new();
    file.take(TAIL_BYTES).read_to_end(&mut tail)?;
    Ok((tail, start > 0))
}

/// The link the transcript tail of session `id` ends on (see the module
/// docs). A record for another session, a garbled record or an invalid id
/// end it with none.
fn link_in_tail(tail: &[u8], partial: bool, id: &str) -> Option<Link> {
    let mut lines = tail.split(|byte| *byte == b'\n');
    if partial {
        lines.next();
    }
    let mut link = None;
    for line in lines {
        let line = line.trim_ascii();
        if line.is_empty() {
            continue;
        }
        let names_record = contains(line, RECORD_TYPE.as_bytes());
        if !names_record {
            if contains(line, b"\"uuid\"") {
                // The conversation went on in this session.
                link = None;
            }
            continue;
        }
        let Ok(value) = serde_json::from_slice::<serde_json::Value>(line) else {
            link = None;
            continue;
        };
        if value.get("type").and_then(serde_json::Value::as_str) != Some(RECORD_TYPE) {
            if value.get("uuid").is_some() {
                link = None;
            }
            continue;
        }
        let from = value.get("sessionId").and_then(serde_json::Value::as_str);
        let to = value
            .get("continuedInSessionId")
            .and_then(serde_json::Value::as_str);
        link = match (from, to) {
            (Some(from), Some(to)) if from == id && to != id && valid_id(to) => Some(Link {
                to: to.to_string(),
                at_ms: value
                    .get("timestamp")
                    .and_then(serde_json::Value::as_str)
                    .and_then(rfc3339_unix_ms),
            }),
            _ => None,
        };
    }
    link
}

/// `YYYY-MM-DDTHH:MM:SS[.fff]Z` (the UTC form Claude Code writes) as unix
/// milliseconds; any other form is `None`.
fn rfc3339_unix_ms(value: &str) -> Option<u64> {
    let bytes = value.as_bytes();
    let num = |range: std::ops::Range<usize>| -> Option<i64> {
        let text = value.get(range)?;
        text.bytes()
            .all(|byte| byte.is_ascii_digit())
            .then(|| text.parse().ok())?
    };
    if bytes.len() < 20
        || bytes[4] != b'-'
        || bytes[7] != b'-'
        || bytes[10] != b'T'
        || bytes[13] != b':'
        || bytes[16] != b':'
        || bytes.last() != Some(&b'Z')
    {
        return None;
    }
    let (year, month, day) = (num(0..4)?, num(5..7)?, num(8..10)?);
    let (hour, minute, second) = (num(11..13)?, num(14..16)?, num(17..19)?);
    if !(1..=12).contains(&month) || !(1..=31).contains(&day) || hour > 23 || minute > 59 {
        return None;
    }
    let millis = match bytes[19] {
        b'Z' if bytes.len() == 20 => 0,
        b'.' => {
            let fraction = value.get(20..value.len() - 1)?;
            let digits: String = fraction.chars().chain("000".chars()).take(3).collect();
            if fraction.is_empty() || !fraction.bytes().all(|byte| byte.is_ascii_digit()) {
                return None;
            }
            digits.parse::<i64>().ok()?
        }
        _ => return None,
    };
    // Days from the civil date (Howard Hinnant's algorithm).
    let year = if month <= 2 { year - 1 } else { year };
    let era = year.div_euclid(400);
    let year_of_era = year - era * 400;
    let month_index = (month + 9) % 12;
    let day_of_year = (153 * month_index + 2) / 5 + day - 1;
    let day_of_era = year_of_era * 365 + year_of_era / 4 - year_of_era / 100 + day_of_year;
    let days = era * 146_097 + day_of_era - 719_468;
    let seconds = days * 86_400 + hour * 3_600 + minute * 60 + second;
    u64::try_from(seconds * 1_000 + millis).ok()
}

fn contains(haystack: &[u8], needle: &[u8]) -> bool {
    haystack
        .windows(needle.len())
        .any(|window| window == needle)
}

/// Every session `id` (in project directory `dir`) was continued in, oldest
/// first, `id` itself not included. A link is followed only when its
/// transcript exists in `dir`; the walk stops at [`MAX_DEPTH`] links, at a
/// cycle, or at a missing or garbled transcript (the last good id ends it).
pub fn chain_in(dir: &Path, id: &str) -> Vec<String> {
    let mut chain = Vec::new();
    if !valid_id(id) {
        return chain;
    }
    let mut seen = HashSet::from([id.to_string()]);
    let mut current = id.to_string();
    while chain.len() < MAX_DEPTH {
        let Some(next) = continued_in(dir, &current) else {
            break;
        };
        if !seen.insert(next.clone()) || !transcript_file(dir, &next).is_file() {
            break;
        }
        chain.push(next.clone());
        current = next;
    }
    chain
}

/// The newest session of `id`'s chain in `dir` (`id` itself without one).
#[cfg(test)]
fn newest_session_in(dir: &Path, id: &str) -> String {
    chain_in(dir, id).pop().unwrap_or_else(|| id.to_string())
}

/// The Claude project directory a session's transcript lives in.
fn project_dir(session: &PersistedAgentSession) -> Option<PathBuf> {
    project_dir_in(session, &crate::integration::home_dir().ok()?)
}

/// [`project_dir`] with the transcript looked up under `home`.
fn project_dir_in(session: &PersistedAgentSession, home: &Path) -> Option<PathBuf> {
    if !is_claude_id(session) {
        return None;
    }
    let file = crate::agent_resume::native_transcript_locations_in(session, home)?.file;
    file.parent().map(Path::to_path_buf)
}

fn is_claude_id(session: &PersistedAgentSession) -> bool {
    session.source == "herdr:claude"
        && session.agent == "claude"
        && session.session_ref.kind == AgentSessionRefKind::Id
}

/// Every later session of a Claude session's chain, oldest first; empty for
/// other agents, an unknown transcript, or no chain.
pub fn session_chain(session: &PersistedAgentSession) -> Vec<String> {
    match project_dir(session) {
        Some(dir) => chain_in(&dir, &session.session_ref.value),
        None => Vec::new(),
    }
}

/// The same Claude session advanced to the newest link of its chain (its id
/// and transcript path), or `None` when there is nothing to advance.
pub fn advance(session: &PersistedAgentSession) -> Option<PersistedAgentSession> {
    let next = newest_link(session)?;
    tracing::info!(
        from = %session.session_ref.value,
        to = %next.session_ref.value,
        "the Claude session was continued in another session; following it"
    );
    Some(next)
}

/// Fork (suspended history): [`advance`] for a read (`agent.history`),
/// which resumes nothing: logged at debug only.
pub fn advance_for_read(session: &PersistedAgentSession) -> Option<PersistedAgentSession> {
    let next = newest_link(session)?;
    tracing::debug!(
        from = %session.session_ref.value,
        to = %next.session_ref.value,
        "reading the newest session of a continued Claude session"
    );
    Some(next)
}

/// Whether Claude session `id` is a later session of `session`'s chain:
/// the conversation `session` names went on in it (a backgrounded or
/// forked conversation). Reads transcripts (cached); event paths only.
pub fn is_later_in_chain(session: &PersistedAgentSession, id: &str) -> bool {
    session_chain(session).iter().any(|later| later == id)
}

/// When `session`'s own transcript says it was continued in another
/// session (its `continued-in` record's time, unix ms), with the
/// transcript looked up under `home`; `None` without a link or a time.
pub fn continued_at_in(session: &PersistedAgentSession, home: &Path) -> Option<u64> {
    let dir = project_dir_in(session, home)?;
    link_of(&dir, &session.session_ref.value)?.at_ms
}

/// Fork (session chains): [`advance_for_read`] with the transcript looked
/// up under `home` (the context reader's worker thread).
pub fn advance_for_read_in(
    session: &PersistedAgentSession,
    home: &Path,
) -> Option<PersistedAgentSession> {
    newest_link_in(session, &project_dir_in(session, home)?)
}

fn newest_link(session: &PersistedAgentSession) -> Option<PersistedAgentSession> {
    newest_link_in(session, &project_dir(session)?)
}

fn newest_link_in(session: &PersistedAgentSession, dir: &Path) -> Option<PersistedAgentSession> {
    let newest = chain_in(dir, &session.session_ref.value).pop()?;
    let session_ref = AgentSessionRef::id(newest.clone())?;
    Some(PersistedAgentSession {
        source: session.source.clone(),
        agent: session.agent.clone(),
        session_ref,
        transcript_path: Some(transcript_file(dir, &newest)),
    })
}

// ----- Claude's background host -------------------------------------------
//
// Claude Code's background host (`/background`, its spare workers) runs
// conversations outside every pane: a `--bg-pty-host` process under the
// daemon (`claude daemon run`), whose worker carries the environment of
// whichever Claude started the daemon (its `HERDR_PANE_ID` too) plus
// `CLAUDE_CODE_SESSION_KIND=bg`. The daemon stays that Claude's child, so
// every worker's process chain passes its pane; and Claude drops
// `CLAUDE_CODE_SESSION_KIND` from what it runs (hooks, MCP servers), so a
// hook cannot tell it runs in the host. Its roster,
// `<claude config dir>/daemon/roster.json` (the config directory the
// session's transcript lives under), lists each live worker:
//
// ```text
// {"proto":1,"supervisorPid":…,"workers":{"<short>":{"sessionId":"<id>","pid":<host>,"replPid":<worker>,…}}}
// ```
//
// Each worker is read on its own and only its `sessionId`, `pid` and
// `replPid` (every other field is left unread: some are socket
// credentials), so one odd entry does not hide the others. An entry counts
// only while its process is alive and is a Claude process (a crashed host
// leaves its entry behind; its pid may be reused).

/// A conversation Claude's background host runs now.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BackgroundWorker {
    pub session_id: String,
    /// The host process (`--bg-pty-host`), else the worker's.
    pub pid: u32,
}

/// One roster worker as read.
#[derive(Debug, Clone, PartialEq, Eq)]
struct RosterEntry {
    session_id: String,
    host_pid: Option<u32>,
    worker_pid: Option<u32>,
}

/// The most of a roster that is read (it is a few kilobytes).
const ROSTER_MAX_BYTES: u64 = 1024 * 1024;

/// Each roster's workers, parsed once per (modification time, length).
type RosterCache = HashMap<PathBuf, (Stamp, Roster)>;

/// A roster as read: the daemon (`supervisorPid`) and its workers.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
struct Roster {
    supervisor_pid: Option<u32>,
    entries: Vec<RosterEntry>,
}

fn roster_cache() -> &'static Mutex<RosterCache> {
    static CACHE: OnceLock<Mutex<RosterCache>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(HashMap::new()))
}

/// The roster for `session`: next to the Claude config directory its
/// transcript lives under (`<config>/projects/<project>/<id>.jsonl`), else
/// the configured Claude directory's. Tests never read the user's: there
/// the fallback is the thread's [`test_support::use_roster`] file.
fn roster_path(session: &PersistedAgentSession) -> Option<PathBuf> {
    let from_transcript = project_dir(session).and_then(|dir| {
        let config = dir.parent()?.parent()?;
        Some(config.join("daemon").join("roster.json"))
    });
    if let Some(path) = from_transcript.filter(|path| path.is_file()) {
        return Some(path);
    }
    default_roster_path()
}

/// The background worker running Claude session `session`, when the roster
/// lists it and its process is alive and a Claude process. A missing,
/// oversized or unreadable roster, or a dead or reused pid, is no worker.
/// Reads one small file (cached by stamp) and probes a pid: identity and
/// resume events only, never render paths.
pub fn running_background_worker(session: &PersistedAgentSession) -> Option<BackgroundWorker> {
    if !is_claude_id(session) {
        return None;
    }
    background_worker_in(
        &roster_path(session)?,
        &session.session_ref.value,
        is_live_claude_process,
    )
}

/// A live process whose name is Claude Code's (`claude`, its versioned
/// binary, or the `node` it may run under).
fn is_live_claude_process(pid: u32) -> bool {
    // Tests list their own process as the host.
    #[cfg(test)]
    if pid == std::process::id() {
        return true;
    }
    if !crate::platform::process_exists(pid) {
        return false;
    }
    match crate::platform::process_comm_name(pid) {
        Some(name) => {
            let name = name.to_ascii_lowercase();
            name.contains("claude") || name == "node" || is_version_name(&name)
        }
        // A platform that cannot name it: the live pid alone.
        None => true,
    }
}

/// Claude's own binaries are named by their version (`2.1.340`).
fn is_version_name(name: &str) -> bool {
    !name.is_empty()
        && name.split('.').count() >= 2
        && name
            .split('.')
            .all(|part| !part.is_empty() && part.bytes().all(|byte| byte.is_ascii_digit()))
}

fn read_roster(path: &Path) -> Roster {
    let Ok(file) = std::fs::File::open(path) else {
        return Roster::default();
    };
    let mut bytes = Vec::new();
    if file
        .take(ROSTER_MAX_BYTES + 1)
        .read_to_end(&mut bytes)
        .is_err()
        || bytes.len() as u64 > ROSTER_MAX_BYTES
    {
        return Roster::default();
    }
    let Ok(roster) = serde_json::from_slice::<serde_json::Value>(&bytes) else {
        return Roster::default();
    };
    let Some(workers) = roster.get("workers").and_then(serde_json::Value::as_object) else {
        return Roster::default();
    };
    let pid = |worker: &serde_json::Value, key: &str| {
        worker
            .get(key)
            .and_then(serde_json::Value::as_u64)
            .and_then(|pid| u32::try_from(pid).ok())
    };
    let supervisor_pid = roster
        .get("supervisorPid")
        .and_then(serde_json::Value::as_u64)
        .and_then(|pid| u32::try_from(pid).ok());
    let entries = workers
        .values()
        .filter_map(|worker| {
            let session_id = worker.get("sessionId")?.as_str()?.to_string();
            Some(RosterEntry {
                session_id,
                host_pid: pid(worker, "pid"),
                worker_pid: pid(worker, "replPid"),
            })
        })
        .collect();
    Roster {
        supervisor_pid,
        entries,
    }
}

fn background_worker_in(
    path: &Path,
    id: &str,
    alive: impl Fn(u32) -> bool,
) -> Option<BackgroundWorker> {
    if !valid_id(id) {
        return None;
    }
    cached_roster(path)?
        .entries
        .iter()
        .filter(|entry| entry.session_id == id)
        .find_map(|entry| {
            [entry.host_pid, entry.worker_pid]
                .into_iter()
                .flatten()
                .find(|pid| *pid > 1 && alive(*pid))
                .map(|pid| BackgroundWorker {
                    session_id: entry.session_id.clone(),
                    pid,
                })
        })
}

/// The roster at `path`, parsed once per (modification time, length);
/// `None` without a file.
fn cached_roster(path: &Path) -> Option<Roster> {
    let meta = std::fs::metadata(path).ok().filter(|meta| meta.is_file())?;
    let stamp = Stamp {
        modified: meta.modified().ok(),
        len: meta.len(),
    };
    let mut cache = roster_cache().lock().ok()?;
    match cache.get(path) {
        Some((cached, roster)) if *cached == stamp => Some(roster.clone()),
        _ => {
            let roster = read_roster(path);
            if cache.len() >= 16 {
                cache.clear();
            }
            cache.insert(path.to_path_buf(), (stamp, roster.clone()));
            Some(roster)
        }
    }
}

/// The roster of the configured Claude directory (tests: the thread's
/// [`test_support::use_roster`] file).
fn default_roster_path() -> Option<PathBuf> {
    #[cfg(test)]
    {
        test_support::ROSTER.with(|roster| roster.borrow().clone())
    }
    #[cfg(not(test))]
    {
        crate::integration::claude_dir()
            .ok()
            .map(|dir| dir.join("daemon").join("roster.json"))
    }
}

/// Fork (session binding): where a process chain enters Claude's
/// background host.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BackgroundHostCut {
    /// The index in the chain of the first host process (a worker, its
    /// `--bg-pty-host` or the daemon): the processes before it run inside
    /// the host, the ones from it up are the host's and its spawner's.
    pub index: usize,
    /// The session of the roster worker the chain passes, when it passes
    /// one (a spare not claimed yet, or the daemon itself, names none).
    pub session_id: Option<String>,
}

/// Fork (session binding): `chain` (a process and its ancestors, nearest
/// first) cut where it enters Claude's background host, or `None` when it
/// never does. The daemon is started by whichever Claude first needed it
/// and stays that Claude's child, so every worker's chain passes that
/// Claude's pane: the processes from the host up prove nothing about which
/// pane a worker's conversation belongs to. A roster pid counts only while
/// it is a Claude process (a stale roster's pid may be reused). Reads one
/// small file (cached by stamp); event and request paths only.
pub fn background_host_cut(chain: &[u32]) -> Option<BackgroundHostCut> {
    let roster = cached_roster(&default_roster_path()?)?;
    background_host_cut_in(&roster, chain, is_live_claude_process)
}

fn background_host_cut_in(
    roster: &Roster,
    chain: &[u32],
    is_claude: impl Fn(u32) -> bool,
) -> Option<BackgroundHostCut> {
    chain.iter().enumerate().find_map(|(index, &pid)| {
        if pid <= 1 {
            return None;
        }
        let worker = roster
            .entries
            .iter()
            .find(|entry| entry.worker_pid == Some(pid) || entry.host_pid == Some(pid));
        let host = worker.is_some() || roster.supervisor_pid == Some(pid);
        (host && is_claude(pid)).then(|| BackgroundHostCut {
            index,
            session_id: worker.map(|entry| entry.session_id.clone()),
        })
    })
}

/// Claude-shaped project directories for tests (here and in the app).
#[cfg(test)]
pub(crate) mod test_support {
    use std::cell::RefCell;
    use std::path::PathBuf;

    thread_local! {
        /// The roster file this test thread reads (none: no worker).
        pub(super) static ROSTER: RefCell<Option<PathBuf>> = const { RefCell::new(None) };
    }

    /// Point this thread's roster reads at `path` (`None`: no roster).
    pub(crate) fn use_roster(path: Option<PathBuf>) {
        ROSTER.with(|roster| *roster.borrow_mut() = path);
    }

    /// A roster listing session `id` run by host process `pid`, written
    /// next to the project (`<root>/daemon/roster.json`), in this thread.
    pub(crate) fn write_roster(project: &Project, workers: &[(&str, u32)]) -> PathBuf {
        let workers: serde_json::Map<String, serde_json::Value> = workers
            .iter()
            .map(|(id, pid)| {
                (
                    id.chars().take(8).collect(),
                    serde_json::json!({
                        "pid": pid,
                        "sessionId": id,
                        "rvAuth": "not-read",
                        "dispatch": {"env": {"HERDR_PANE_ID": "w1:p1"}},
                    }),
                )
            })
            .collect();
        let path = project.root.join("daemon").join("roster.json");
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        let roster = serde_json::json!({"proto": 1, "supervisorPid": 1, "workers": workers});
        std::fs::write(&path, roster.to_string()).unwrap();
        use_roster(Some(path.clone()));
        path
    }

    use crate::agent_resume::{AgentSessionRef, PersistedAgentSession};

    /// `<temp>/<name>/projects/-tmp-project`, removed with its root on drop.
    pub(crate) struct Project {
        pub(crate) dir: PathBuf,
        pub(crate) root: PathBuf,
    }

    impl Project {
        pub(crate) fn new(name: &str) -> Self {
            let root = std::env::temp_dir()
                .join(format!("herdr-session-chain-{}-{name}", std::process::id()));
            let _ = std::fs::remove_dir_all(&root);
            let dir = root.join("projects").join("-tmp-project");
            std::fs::create_dir_all(&dir).unwrap();
            Self { dir, root }
        }

        pub(crate) fn file(&self, id: &str) -> PathBuf {
            super::transcript_file(&self.dir, id)
        }

        pub(crate) fn write(&self, id: &str, lines: &[String]) {
            let mut text = lines.join("\n");
            text.push('\n');
            std::fs::write(self.file(id), text).unwrap();
        }

        /// A transcript for `id` with one conversation entry, ending on a
        /// `continued-in` record for `next` when given.
        pub(crate) fn session_file(&self, id: &str, next: Option<&str>) {
            let mut lines = vec![entry(id)];
            lines.extend(next.map(|next| record(id, next)));
            self.write(id, &lines);
        }

        /// The Claude session `id`, its transcript path in this project.
        pub(crate) fn session(&self, id: &str) -> PersistedAgentSession {
            PersistedAgentSession {
                source: "herdr:claude".into(),
                agent: "claude".into(),
                session_ref: AgentSessionRef::id(id).unwrap(),
                transcript_path: Some(self.file(id)),
            }
        }
    }

    impl Drop for Project {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.root);
        }
    }

    pub(crate) fn entry(id: &str) -> String {
        format!(
            r#"{{"type":"user","uuid":"u-{id}","sessionId":"{id}","message":{{"content":"hi"}}}}"#
        )
    }

    /// The record Claude Code appends when it continues `from` in `to`.
    pub(crate) fn record(from: &str, to: &str) -> String {
        format!(
            r#"{{"type":"continued-in","timestamp":"2026-10-26T22:05:06.662Z","sessionId":"{from}","continuedInSessionId":"{to}"}}"#
        )
    }
}

#[cfg(test)]
mod tests {
    use super::test_support::{entry, record, Project};
    use super::*;

    const A: &str = "11111111-1111-4111-8111-111111111111";
    const B: &str = "22222222-2222-4222-8222-222222222222";
    const C: &str = "33333333-3333-4333-8333-333333333333";

    fn bookkeeping(id: &str) -> String {
        format!(r#"{{"type":"last-prompt","lastPrompt":"go","sessionId":"{id}"}}"#)
    }

    #[test]
    fn a_single_link_is_followed() {
        let dir = Project::new("single");
        dir.write(A, &[entry(A), record(A, B), bookkeeping(A)]);
        dir.write(B, &[entry(B)]);
        assert_eq!(chain_in(&dir.dir, A), vec![B.to_string()]);
        assert_eq!(newest_session_in(&dir.dir, A), B);
        assert_eq!(newest_session_in(&dir.dir, B), B, "the newest has no link");
    }

    #[test]
    fn a_chain_is_followed_to_its_newest_session() {
        let dir = Project::new("chain");
        dir.write(A, &[entry(A), record(A, B)]);
        dir.write(B, &[entry(B), record(B, C)]);
        dir.write(C, &[entry(C)]);
        assert_eq!(chain_in(&dir.dir, A), vec![B.to_string(), C.to_string()]);
        assert_eq!(newest_session_in(&dir.dir, A), C);
    }

    #[test]
    fn a_cycle_stops_at_the_last_new_session() {
        let dir = Project::new("cycle");
        dir.write(A, &[entry(A), record(A, B)]);
        dir.write(B, &[entry(B), record(B, A)]);
        assert_eq!(chain_in(&dir.dir, A), vec![B.to_string()]);
        assert_eq!(newest_session_in(&dir.dir, A), B);
    }

    #[test]
    fn a_missing_transcript_stops_at_the_last_good_session() {
        let dir = Project::new("missing");
        dir.write(A, &[entry(A), record(A, B)]);
        dir.write(B, &[entry(B), record(B, C)]);
        // C was never written.
        assert_eq!(newest_session_in(&dir.dir, A), B);
        assert_eq!(newest_session_in(&dir.dir, C), C, "no transcript at all");
    }

    #[test]
    fn a_malformed_record_is_no_link() {
        let dir = Project::new("malformed");
        dir.write(
            A,
            &[entry(A), r#"{"type":"continued-in","sessionId":"#.into()],
        );
        dir.write(B, &[entry(B), record(A, C)]);
        dir.write(C, &[entry(C), record(C, "../../etc/passwd")]);
        assert_eq!(newest_session_in(&dir.dir, A), A, "garbled JSON");
        assert_eq!(
            newest_session_in(&dir.dir, B),
            B,
            "another session's record"
        );
        assert_eq!(newest_session_in(&dir.dir, C), C, "an unsafe id");
    }

    #[test]
    fn a_session_resumed_in_place_after_the_record_has_no_link() {
        // Seen in real transcripts: the old session was continued in another
        // one, then resumed directly and written to again.
        let dir = Project::new("stale");
        dir.write(A, &[entry(A), record(A, B), bookkeeping(A), entry(A)]);
        dir.write(B, &[entry(B)]);
        assert_eq!(newest_session_in(&dir.dir, A), A);
    }

    #[test]
    fn the_record_is_found_in_the_tail_of_a_long_transcript() {
        let dir = Project::new("long");
        let filler = format!(
            r#"{{"type":"user","uuid":"x","pad":"{}"}}"#,
            "p".repeat(4096)
        );
        let mut lines: Vec<String> = std::iter::repeat_n(filler, 200).collect();
        lines.push(record(A, B));
        dir.write(A, &lines);
        dir.write(B, &[entry(B)]);
        assert!(std::fs::metadata(dir.file(A)).unwrap().len() > TAIL_BYTES);
        assert_eq!(newest_session_in(&dir.dir, A), B);
    }

    #[test]
    fn the_cache_sees_a_rewritten_transcript() {
        let dir = Project::new("cache");
        dir.write(B, &[entry(B)]);
        dir.write(A, &[entry(A)]);
        assert_eq!(newest_session_in(&dir.dir, A), A);
        dir.write(A, &[entry(A), record(A, B)]);
        assert_eq!(newest_session_in(&dir.dir, A), B, "the length changed");
    }

    #[test]
    fn a_claude_session_advances_with_its_transcript_path() {
        let dir = Project::new("advance");
        dir.write(A, &[entry(A), record(A, B)]);
        dir.write(B, &[entry(B)]);
        let session = PersistedAgentSession {
            source: "herdr:claude".into(),
            agent: "claude".into(),
            session_ref: AgentSessionRef::id(A).unwrap(),
            transcript_path: Some(dir.file(A)),
        };
        let next = advance(&session).unwrap();
        assert_eq!(next.session_ref.value, B);
        assert_eq!(next.transcript_path, Some(dir.file(B)));
        assert_eq!(session_chain(&session), vec![B.to_string()]);
        assert!(advance(&next).is_none(), "the newest stays");
        let codex = PersistedAgentSession {
            source: "herdr:codex".into(),
            agent: "codex".into(),
            ..session
        };
        assert!(advance(&codex).is_none(), "only Claude sessions chain");
    }

    #[test]
    fn a_roster_worker_counts_only_while_its_process_lives() {
        let dir = Project::new("roster");
        dir.session_file(A, None);
        dir.session_file(B, None);
        let me = std::process::id();
        let path = test_support::write_roster(&dir, &[(A, me), (B, 0x7fff_fff0)]);
        assert_eq!(
            running_background_worker(&dir.session(A)),
            Some(BackgroundWorker {
                session_id: A.into(),
                pid: me
            })
        );
        assert_eq!(
            running_background_worker(&dir.session(B)),
            None,
            "a dead host"
        );
        assert_eq!(
            running_background_worker(&dir.session(C)),
            None,
            "not listed"
        );
        assert_eq!(
            background_worker_in(&path, A, |_| false),
            None,
            "no live Claude process (a dead or reused pid)"
        );
        std::fs::write(&path, "{not json").unwrap();
        assert_eq!(
            running_background_worker(&dir.session(A)),
            None,
            "an unreadable roster"
        );
        std::fs::remove_file(&path).unwrap();
        test_support::use_roster(None);
        assert_eq!(
            running_background_worker(&dir.session(A)),
            None,
            "no roster"
        );
    }

    #[test]
    fn an_odd_roster_entry_does_not_hide_the_others() {
        let dir = Project::new("roster-odd");
        dir.session_file(A, None);
        let me = std::process::id();
        let path = dir.root.join("daemon").join("roster.json");
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        let roster = serde_json::json!({"workers": {
            "x": {"sessionId": 42, "pid": "nope"},
            "y": "a string",
            "z": {"sessionId": B, "pid": -1},
            "a": {"sessionId": A, "pid": "1", "replPid": me, "newField": [1, 2]},
        }});
        std::fs::write(&path, roster.to_string()).unwrap();
        assert_eq!(
            running_background_worker(&dir.session(A)).map(|worker| worker.pid),
            Some(me),
            "the worker pid when the host pid is unreadable"
        );
        // An oversized roster is not read.
        std::fs::write(&path, " ".repeat((ROSTER_MAX_BYTES + 1) as usize)).unwrap();
        assert_eq!(running_background_worker(&dir.session(A)), None);
    }

    #[test]
    fn claude_process_names_are_recognized() {
        assert!(is_version_name("2.1.340"));
        assert!(!is_version_name("zsh"));
        assert!(!is_version_name("2."));
        assert!(!is_version_name(""));
    }

    #[test]
    fn a_link_records_when_it_was_made() {
        let dir = Project::new("link-time");
        dir.write(A, &[entry(A), record(A, B)]);
        dir.write(B, &[entry(B)]);
        assert_eq!(
            continued_at_in(&dir.session(A), &dir.root),
            rfc3339_unix_ms("2026-10-26T22:05:06.662Z")
        );
        assert_eq!(continued_at_in(&dir.session(B), &dir.root), None);
        assert_eq!(rfc3339_unix_ms("1970-01-01T00:00:01.5Z"), Some(1_500));
        assert_eq!(
            rfc3339_unix_ms("2000-03-01T00:00:00Z"),
            Some(951_868_800_000)
        );
        assert_eq!(rfc3339_unix_ms("2000-03-01 00:00:00Z"), None);
        assert_eq!(rfc3339_unix_ms("2000-13-01T00:00:00Z"), None);
    }

    #[test]
    fn a_later_session_of_the_chain_is_later_in_it() {
        let dir = Project::new("continues");
        dir.write(A, &[entry(A), record(A, B)]);
        dir.write(B, &[entry(B), record(B, C)]);
        dir.write(C, &[entry(C)]);
        let session = dir.session(A);
        assert!(is_later_in_chain(&session, B));
        assert!(is_later_in_chain(&session, C));
        assert!(!is_later_in_chain(&session, A), "not a later session");
        assert!(!is_later_in_chain(&dir.session(C), A), "never backwards");
    }

    #[test]
    fn a_chain_is_cut_where_it_enters_the_background_host() {
        let roster = Roster {
            supervisor_pid: Some(500),
            entries: vec![
                RosterEntry {
                    session_id: A.into(),
                    host_pid: Some(510),
                    worker_pid: Some(511),
                },
                RosterEntry {
                    session_id: B.into(),
                    host_pid: Some(520),
                    worker_pid: None,
                },
            ],
        };
        let claude = |_| true;
        // hook → worker → host → daemon → the spawning Claude → its shell
        assert_eq!(
            background_host_cut_in(&roster, &[900, 511, 510, 500, 40, 30], claude),
            Some(BackgroundHostCut {
                index: 1,
                session_id: Some(A.into())
            })
        );
        assert_eq!(
            background_host_cut_in(&roster, &[900, 520, 500, 40], claude),
            Some(BackgroundHostCut {
                index: 1,
                session_id: Some(B.into())
            }),
            "a worker known by its host only"
        );
        assert_eq!(
            background_host_cut_in(&roster, &[900, 600, 500, 40], claude),
            Some(BackgroundHostCut {
                index: 2,
                session_id: None
            }),
            "a spare under the daemon names no session"
        );
        assert_eq!(
            background_host_cut_in(&roster, &[900, 40, 30], claude),
            None,
            "a pane's own Claude"
        );
        assert_eq!(
            background_host_cut_in(&roster, &[900, 511, 510, 500], |_| false),
            None,
            "a reused pid is not the host"
        );
    }
}
