//! The agent message log (`messages.jsonl`): one JSON object per line,
//! appended by whichever MCP server sent the message. Agents message each
//! other directly; the log is how the coordinator agent and the dashboard
//! stay aware of that traffic without relaying it.

use std::collections::hash_map::RandomState;
use std::collections::HashSet;
use std::hash::{BuildHasher, Hasher};
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::OnceLock;
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

use super::messages_path;

/// Lock taken by appenders and by rotation, so no line lands in a file that
/// is being renamed away.
const MESSAGES_LOCK: &str = "messages";

/// `kind` of a log line for a message that was not typed into its target.
pub const KIND_REFUSAL: &str = "refusal";

/// `outcome` of a message typed into its target.
pub const OUTCOME_SENT: &str = "sent";

/// `outcome` of a reply that was not typed in because the asker was busy
/// (usually waiting in agents_wait_for_message). Not a refusal: the asker
/// receives it from the log (agents_wait_for_message, agents_messages).
pub const OUTCOME_LOGGED: &str = "logged";

/// `outcome` of a message the server queued because its target could not
/// take it (working, blocked, suspended, its user typing, a live coordinator
/// turn). Not a refusal: the server types it in once the target is free.
pub const OUTCOME_QUEUED: &str = "queued";
/// A queued message was typed in (or claimed by the target's
/// agents_wait_for_message). Only on [`KIND_UPDATE`] lines.
pub const OUTCOME_DELIVERED: &str = "delivered";
/// A queued message was never deliverable within its lifetime (2 h).
pub const OUTCOME_EXPIRED: &str = "expired";
/// A queued message's target pane or agent is gone.
pub const OUTCOME_DROPPED: &str = "dropped";
/// Fork (lost-message fix): a delivered message's target took it in: it
/// read the message by id (a pointer line) or started a turn (a paste).
/// Only on [`KIND_UPDATE`] lines, after `delivered` (or `sent`).
pub const OUTCOME_CONFIRMED: &str = "confirmed";
/// Fork (lost-message fix): no proof the target took the message in. Either
/// its text was typed but never showed in the target's input box, so no
/// Enter went in, or it went in and was neither read by id within 60 s nor
/// followed by a turn within 30 s. Never redelivered automatically; the
/// sender is told. Only on [`KIND_UPDATE`] lines.
pub const OUTCOME_UNCONFIRMED: &str = "unconfirmed";

/// Fork: a quiet message (`agents_send_message quiet=true`, or any message to
/// a tab in do-not-disturb), stored for its target without being typed in
/// (src/app/quiet_messages.rs). An update line moves it to `delivered` when
/// the target's hook took it into its context (or a waiter claimed it), or
/// to `expired`. Not a refusal: waiters receive it like a queued message.
pub const OUTCOME_QUIET: &str = "quiet";
/// Fork: a quiet message a newer one with the same coalescing key replaced
/// before its target was offered it (a browser page-error notice for the
/// same tab: the agent holds the latest only). Not a failure: the newer
/// message carries the news. Only on [`KIND_UPDATE`] lines.
pub const OUTCOME_SUPERSEDED: &str = "superseded";

/// `kind` of a line that only moves an earlier message (same `id`) to a new
/// outcome (`queued`, `delivered`, `expired`, `dropped`, `confirmed`,
/// `unconfirmed`, `quiet`, `superseded`). The log stays
/// append-only; readers fold these lines into the message ([`fold`]).
pub const KIND_UPDATE: &str = "update";

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentMessage {
    pub unix: u64,
    /// Sender pane id; `None` for an outside caller (a tool not in a pane).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub from_pane: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub from_name: Option<String>,
    pub to_pane: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub to_name: Option<String>,
    pub text: String,
    /// [`OUTCOME_SENT`], [`OUTCOME_LOGGED`] for a reply delivered through
    /// the log, or the error code when delivery was refused.
    pub outcome: String,
    /// Message id (`m...`, see [`new_id`]); absent on lines written before ids.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id: Option<String>,
    /// The id of the message this one answers.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reply_to: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub from_role: Option<String>,
    /// `None` for a message, [`KIND_REFUSAL`] when herdr+ refused to deliver it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kind: Option<String>,
    /// The team (its group's workspace id) when sender and target are
    /// teammates (fork teams); shown on the dashboard.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub team: Option<String>,
}

/// The rotated log (`messages.1.jsonl`), replaced on every rotation.
pub fn rotated_path(dir: &Path) -> PathBuf {
    dir.join("messages.1.jsonl")
}

/// A new message id: `m`, the unix time in milliseconds in base 36, and four
/// hex digits. The hex digits are a per-process random start (pid and clock
/// hashed with `RandomState`) plus a counter, so ids from one process never
/// collide (up to 65536 per millisecond) and ids from two processes collide
/// only if both the millisecond and the 16-bit suffix match.
pub fn new_id() -> String {
    static START: OnceLock<u64> = OnceLock::new();
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default();
    let start = *START.get_or_init(|| {
        let mut hasher = RandomState::new().build_hasher();
        hasher.write_u128(now.as_nanos());
        hasher.write_u32(std::process::id());
        hasher.finish()
    });
    let suffix = start.wrapping_add(COUNTER.fetch_add(1, Ordering::Relaxed)) & 0xffff;
    format!("m{}{suffix:04x}", base36(now.as_millis() as u64))
}

/// Whether `value` has the shape of a message id from [`new_id`].
pub fn is_id(value: &str) -> bool {
    value.len() > 1
        && value.len() <= 32
        && value.starts_with('m')
        && value[1..]
            .chars()
            .all(|ch| ch.is_ascii_digit() || ch.is_ascii_lowercase())
}

/// Fork (external sources): when message `id` was made (Unix ms), read
/// from the base-36 time [`new_id`] writes before its four hex digits.
pub fn id_unix_ms(id: &str) -> Option<u64> {
    if !is_id(id) || id.len() < 6 {
        return None;
    }
    let time = &id[1..id.len() - 4];
    u64::from_str_radix(time, 36).ok()
}

fn base36(mut value: u64) -> String {
    const DIGITS: &[u8; 36] = b"0123456789abcdefghijklmnopqrstuvwxyz";
    let mut out = Vec::new();
    loop {
        out.push(DIGITS[(value % 36) as usize]);
        value /= 36;
        if value == 0 {
            break;
        }
    }
    out.reverse();
    String::from_utf8_lossy(&out).into_owned()
}

impl AgentMessage {
    /// Whether this line only moves an earlier message to a new outcome.
    pub fn is_update(&self) -> bool {
        self.kind.as_deref() == Some(KIND_UPDATE)
    }

    /// An update line for `message` (same id, panes and names; no text).
    pub fn update(message: &AgentMessage, outcome: &str, unix: u64) -> Self {
        AgentMessage {
            unix,
            from_pane: message.from_pane.clone(),
            from_name: message.from_name.clone(),
            to_pane: message.to_pane.clone(),
            to_name: message.to_name.clone(),
            text: String::new(),
            outcome: outcome.to_string(),
            id: message.id.clone(),
            reply_to: None,
            from_role: None,
            kind: Some(KIND_UPDATE.into()),
            team: message.team.clone(),
        }
    }
}

/// Fold the update lines into the messages they name (the last update for an
/// id wins, wherever it sits relative to the message: an older sender may log
/// its line after the server's first update) and drop them. Updates whose
/// message rotated away are dropped too.
pub fn fold(lines: Vec<AgentMessage>) -> Vec<AgentMessage> {
    let mut latest: std::collections::HashMap<String, String> = std::collections::HashMap::new();
    for line in lines.iter().filter(|line| line.is_update()) {
        if let Some(id) = &line.id {
            latest.insert(id.clone(), line.outcome.clone());
        }
    }
    lines
        .into_iter()
        .filter(|line| !line.is_update())
        .map(|mut line| {
            if let Some(outcome) = line.id.as_ref().and_then(|id| latest.get(id)) {
                line.outcome = outcome.clone();
            }
            line
        })
        .collect()
}

/// Fold one new line into a window of folded messages (the engine's live
/// tail): an update moves its message; anything else is pushed.
pub fn fold_into(window: &mut std::collections::VecDeque<AgentMessage>, line: AgentMessage) {
    if !line.is_update() {
        window.push_back(line);
        return;
    }
    if let Some(message) = window
        .iter_mut()
        .rev()
        .find(|message| message.id.is_some() && message.id == line.id)
    {
        message.outcome = line.outcome;
    }
}

pub fn append(dir: &Path, message: &AgentMessage) -> io::Result<()> {
    let _lock = super::lock::exclusive(dir, MESSAGES_LOCK)?;
    let mut line = serde_json::to_string(message).map_err(io::Error::other)?;
    line.push('\n');
    // One write per entry in append mode: concurrent writers do not interleave lines.
    let mut file = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(messages_path(dir))?;
    file.write_all(line.as_bytes())
}

/// The newest `limit` messages (oldest first, update lines folded in),
/// optionally only those a pane sent or received. Unparseable lines are
/// skipped.
pub fn recent(dir: &Path, limit: usize, involving: Option<&str>) -> Vec<AgentMessage> {
    let Ok(text) = std::fs::read_to_string(messages_path(dir)) else {
        return Vec::new();
    };
    let lines = text
        .lines()
        .filter_map(|line| serde_json::from_str::<AgentMessage>(line).ok())
        .collect();
    let mut out: Vec<AgentMessage> = fold(lines)
        .into_iter()
        .filter(|message| {
            involving.is_none_or(|pane| {
                message.from_pane.as_deref() == Some(pane) || message.to_pane == pane
            })
        })
        .collect();
    if out.len() > limit {
        out.drain(..out.len() - limit);
    }
    out
}

/// The complete lines appended since byte `offset`, and the offset to pass
/// next time. A trailing line without its newline is left for the next call
/// (a writer may be mid-append). A file shorter than `offset` was rotated:
/// reading restarts at 0. Unparseable lines are skipped.
pub fn since_offset(dir: &Path, offset: u64) -> (Vec<AgentMessage>, u64) {
    let mut file = match std::fs::File::open(messages_path(dir)) {
        Ok(file) => file,
        Err(err) => {
            if err.kind() != io::ErrorKind::NotFound {
                tracing::warn!("coordinator: cannot open the message log: {err}");
            }
            return (Vec::new(), 0);
        }
    };
    let len = file.metadata().map(|meta| meta.len()).unwrap_or(0);
    let start = if len < offset { 0 } else { offset };
    let mut bytes = Vec::new();
    if let Err(err) = file
        .seek(SeekFrom::Start(start))
        .and_then(|_| file.read_to_end(&mut bytes))
    {
        tracing::warn!("coordinator: cannot read the message log: {err}");
        return (Vec::new(), start);
    }
    let Some(end) = bytes.iter().rposition(|byte| *byte == b'\n') else {
        return (Vec::new(), start);
    };
    let messages = bytes[..end]
        .split(|byte| *byte == b'\n')
        .filter_map(|line| serde_json::from_slice::<AgentMessage>(line).ok())
        .collect();
    (messages, start + end as u64 + 1)
}

/// The oldest message addressed to `to_pane` that answers `reply_to` and/or
/// comes from `from_pane` (each filter applies only when given), skipping the
/// ids in `skip` (already returned to this waiter). Only messages logged after
/// the line with id `after_id` count when that line is in the log (log order,
/// not the clock: a message from the same second before it does not count);
/// otherwise those at or after `after_unix`. A queued message counts: an
/// agent waiting for a reply is `working`, so the reply is usually queued
/// (`queued`; `logged` or a `busy` refusal from older senders) instead of
/// being typed in, and this log line is how the waiter receives it (the
/// waiter then claims it so the server does not type it in as well). Any
/// other refusal (`rate_limited`, `loop_guard`, `offline`, …) was never sent
/// and does not count. Update lines are folded in.
pub fn find_reply(
    dir: &Path,
    to_pane: &str,
    reply_to: Option<&str>,
    from_pane: Option<&str>,
    after_unix: u64,
    after_id: Option<&str>,
    skip: &HashSet<String>,
) -> Option<AgentMessage> {
    let text = std::fs::read_to_string(messages_path(dir)).ok()?;
    let log: Vec<AgentMessage> = fold(
        text.lines()
            .filter_map(|line| serde_json::from_str::<AgentMessage>(line).ok())
            .collect(),
    );
    let anchor = after_id.and_then(|id| log.iter().position(|m| m.id.as_deref() == Some(id)));
    let (tail, after_unix) = match anchor {
        Some(index) => (&log[index + 1..], 0),
        None => (&log[..], after_unix),
    };
    tail.iter()
        .find(|message| {
            message.to_pane == to_pane
                && message.unix >= after_unix
                && reply_to.is_none_or(|id| message.reply_to.as_deref() == Some(id))
                && from_pane.is_none_or(|pane| message.from_pane.as_deref() == Some(pane))
                && message.id.as_ref().is_none_or(|id| !skip.contains(id))
                && delivered_to_waiter(message)
        })
        .cloned()
}

/// The message line (not an update) with id `id`, from the log or, when it
/// rotated away, the rotated log: a queued message's text for the waiter
/// that takes it off the queue.
pub fn find_by_id(dir: &Path, id: &str) -> Option<AgentMessage> {
    [messages_path(dir), rotated_path(dir)]
        .iter()
        .find_map(|path| {
            let text = std::fs::read_to_string(path).ok()?;
            text.lines()
                .filter_map(|line| serde_json::from_str::<AgentMessage>(line).ok())
                .find(|message| !message.is_update() && message.id.as_deref() == Some(id))
        })
}

/// Fork (external sources): the latest outcome of message `id` in the log
/// and the rotated log (its last update line, else its own line's), and its
/// own line. One streaming pass per file; only lines holding the id are
/// parsed.
pub fn latest_outcome(dir: &Path, id: &str) -> Option<(AgentMessage, String)> {
    use std::io::BufRead;
    let mut found: Option<AgentMessage> = None;
    let mut update: Option<String> = None;
    for path in [rotated_path(dir), messages_path(dir)] {
        let Ok(file) = std::fs::File::open(path) else {
            continue;
        };
        for line in std::io::BufReader::new(file).lines() {
            let Ok(line) = line else {
                break;
            };
            if !line.contains(id) {
                continue;
            }
            let Ok(message) = serde_json::from_str::<AgentMessage>(&line) else {
                continue;
            };
            if message.id.as_deref() != Some(id) {
                continue;
            }
            if message.is_update() {
                update = Some(message.outcome);
            } else {
                found = Some(message);
            }
        }
    }
    let found = found?;
    let outcome = update.unwrap_or_else(|| found.outcome.clone());
    Some((found, outcome))
}

/// Whether a log line reached (or will reach) its target: everything but a
/// refusal, except the older senders' reply to a busy asker (`busy`,
/// `logged`), which was delivered through the log. A quiet message a newer
/// one replaced ([`OUTCOME_SUPERSEDED`]) never will: the newer one carries
/// its news.
pub fn delivered_to_waiter(message: &AgentMessage) -> bool {
    if message.outcome == OUTCOME_SUPERSEDED {
        return false;
    }
    message.kind.as_deref() != Some(KIND_REFUSAL)
        || matches!(message.outcome.as_str(), "busy" | OUTCOME_LOGGED)
}

/// Move the log to `messages.1.jsonl` (replacing the previous one) once it is
/// larger than `max_bytes`; `true` when it rotated. `read_to` is the offset
/// the caller has read up to ([`since_offset`]): a log that grew past it (a
/// line appended since) is left for a later call, so no line moves away unread.
pub fn rotate_if_large(dir: &Path, max_bytes: u64, read_to: u64) -> io::Result<bool> {
    let _lock = super::lock::exclusive(dir, MESSAGES_LOCK)?;
    let len = match std::fs::metadata(messages_path(dir)) {
        Ok(meta) => meta.len(),
        Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(false),
        Err(err) => return Err(err),
    };
    if len <= max_bytes || len != read_to {
        return Ok(false);
    }
    std::fs::rename(messages_path(dir), rotated_path(dir))?;
    Ok(true)
}

#[cfg(test)]
mod fork_id_time_tests {
    #[test]
    fn a_new_id_carries_its_time() {
        let before = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_millis() as u64;
        let id = super::new_id();
        let at = super::id_unix_ms(&id).expect("time");
        assert!(at >= before && at < before + 60_000, "{id} {at} {before}");
        assert_eq!(super::id_unix_ms("m1"), None);
        assert_eq!(super::id_unix_ms("../x"), None);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn message(from: &str, to: &str, text: &str) -> AgentMessage {
        AgentMessage {
            unix: 1,
            from_pane: Some(from.into()),
            to_pane: to.into(),
            text: text.into(),
            outcome: "sent".into(),
            ..AgentMessage::default()
        }
    }

    #[test]
    fn appends_and_reads_back_the_newest_first_filtered() {
        let dir = super::super::test_dir("messages");
        assert!(recent(&dir, 10, None).is_empty());
        append(&dir, &message("a", "b", "one")).unwrap();
        append(&dir, &message("b", "c", "two")).unwrap();
        append(&dir, &message("c", "a", "three")).unwrap();
        std::fs::OpenOptions::new()
            .append(true)
            .open(messages_path(&dir))
            .unwrap()
            .write_all(b"not json\n")
            .unwrap();
        let raw = std::fs::read_to_string(messages_path(&dir)).unwrap();
        assert_eq!(raw.lines().count(), 4);
        let all = recent(&dir, 10, None);
        assert_eq!(all.len(), 3);
        assert_eq!(all[0].text, "one");
        let last = recent(&dir, 2, None);
        assert_eq!(
            last.iter().map(|m| m.text.as_str()).collect::<Vec<_>>(),
            ["two", "three"]
        );
        let involving_a = recent(&dir, 10, Some("a"));
        assert_eq!(
            involving_a
                .iter()
                .map(|m| m.text.as_str())
                .collect::<Vec<_>>(),
            ["one", "three"]
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn old_lines_without_the_new_fields_still_parse() {
        let line =
            r#"{"unix":5,"from_pane":"w1:p1","to_pane":"w1:p2","text":"hi","outcome":"sent"}"#;
        let message: AgentMessage = serde_json::from_str(line).unwrap();
        assert_eq!(message.text, "hi");
        assert_eq!(message.id, None);
        assert_eq!(message.kind, None);
        // And the new fields stay out of lines that do not use them.
        let written = serde_json::to_string(&message).unwrap();
        assert!(!written.contains("reply_to"), "{written}");
        assert!(!written.contains("team"), "{written}");
        let full = AgentMessage {
            id: Some("m1".into()),
            reply_to: Some("m0".into()),
            from_role: Some("lead".into()),
            kind: Some(KIND_REFUSAL.into()),
            team: Some("w3".into()),
            ..message
        };
        let back: AgentMessage =
            serde_json::from_str(&serde_json::to_string(&full).unwrap()).unwrap();
        assert_eq!(back, full);
    }

    #[test]
    fn update_lines_fold_into_their_message_in_any_order() {
        let dir = super::super::test_dir("messages-fold");
        let queued = AgentMessage {
            id: Some("mq1".into()),
            outcome: OUTCOME_QUEUED.into(),
            ..message("a", "b", "later")
        };
        // An older sender logs its own line after the server's first update.
        append(&dir, &AgentMessage::update(&queued, OUTCOME_QUEUED, 2)).unwrap();
        append(&dir, &queued).unwrap();
        append(&dir, &message("b", "c", "other")).unwrap();
        let all = recent(&dir, 10, None);
        assert_eq!(all.len(), 2, "update lines are not rows");
        assert_eq!(all[0].outcome, OUTCOME_QUEUED);
        append(&dir, &AgentMessage::update(&queued, OUTCOME_DELIVERED, 3)).unwrap();
        let all = recent(&dir, 10, Some("a"));
        assert_eq!(all.len(), 1);
        assert_eq!(all[0].outcome, OUTCOME_DELIVERED);
        assert_eq!(all[0].text, "later");
        // The live tail folds the same way.
        let mut window = std::collections::VecDeque::new();
        fold_into(&mut window, queued.clone());
        fold_into(
            &mut window,
            AgentMessage::update(&queued, OUTCOME_EXPIRED, 9),
        );
        assert_eq!(window.len(), 1);
        assert_eq!(window[0].outcome, OUTCOME_EXPIRED);
        // A waiter finds the queued reply (folded), never an update line.
        let reply = AgentMessage {
            id: Some("mr1".into()),
            reply_to: Some("mq0".into()),
            outcome: OUTCOME_QUEUED.into(),
            ..message("b", "a", "answer")
        };
        append(&dir, &AgentMessage::update(&reply, OUTCOME_QUEUED, 4)).unwrap();
        append(&dir, &reply).unwrap();
        let found = find_reply(&dir, "a", Some("mq0"), None, 0, None, &HashSet::new()).unwrap();
        assert_eq!(found.text, "answer");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn new_ids_are_well_formed_and_distinct() {
        let ids: Vec<String> = (0..1000).map(|_| new_id()).collect();
        for id in &ids {
            assert!(id.starts_with('m'), "{id}");
            assert!(
                id[1..]
                    .bytes()
                    .all(|b| b.is_ascii_digit() || b.is_ascii_lowercase()),
                "{id}"
            );
        }
        let unique: std::collections::HashSet<&String> = ids.iter().collect();
        assert_eq!(unique.len(), ids.len());
        assert_eq!(base36(0), "0");
        assert_eq!(base36(36 * 36 + 35), "10z");
    }

    #[test]
    fn since_offset_reads_only_new_complete_lines_and_restarts_after_rotation() {
        let dir = super::super::test_dir("messages-offset");
        assert_eq!(since_offset(&dir, 0), (Vec::new(), 0));
        assert_eq!(
            since_offset(&dir, 40),
            (Vec::new(), 0),
            "missing file resets"
        );
        append(&dir, &message("a", "b", "one")).unwrap();
        append(&dir, &message("b", "a", "two")).unwrap();
        let (first, offset) = since_offset(&dir, 0);
        assert_eq!(first.len(), 2);
        assert_eq!(
            offset,
            std::fs::metadata(messages_path(&dir)).unwrap().len()
        );
        assert_eq!(since_offset(&dir, offset), (Vec::new(), offset));

        // A line still being written is left for the next call.
        let mut file = std::fs::OpenOptions::new()
            .append(true)
            .open(messages_path(&dir))
            .unwrap();
        let three = serde_json::to_string(&message("a", "c", "three")).unwrap();
        file.write_all(&three.as_bytes()[..10]).unwrap();
        assert_eq!(since_offset(&dir, offset), (Vec::new(), offset));
        file.write_all(&three.as_bytes()[10..]).unwrap();
        file.write_all(b"\nnot json\n").unwrap();
        let (new, offset) = since_offset(&dir, offset);
        assert_eq!(
            new.iter().map(|m| m.text.as_str()).collect::<Vec<_>>(),
            ["three"]
        );

        // Rotation: the log moves away and a fresh, shorter one starts.
        assert!(
            !rotate_if_large(&dir, 1 << 20, offset).unwrap(),
            "small enough"
        );
        assert!(
            !rotate_if_large(&dir, 10, offset - 1).unwrap(),
            "a line appended after the read stays until it is read"
        );
        assert!(rotate_if_large(&dir, 10, offset).unwrap());
        assert!(rotated_path(&dir).exists());
        assert!(
            !rotate_if_large(&dir, 10, 0).unwrap(),
            "nothing left to rotate"
        );
        assert_eq!(since_offset(&dir, offset), (Vec::new(), 0));
        append(&dir, &message("c", "a", "four")).unwrap();
        let (after, _) = since_offset(&dir, offset);
        assert_eq!(
            after.iter().map(|m| m.text.as_str()).collect::<Vec<_>>(),
            ["four"]
        );
        assert_eq!(recent(&dir, 10, None).len(), 1);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn find_reply_matches_by_reply_id_or_sender_but_skips_refusals() {
        let dir = super::super::test_dir("messages-reply");
        let with =
            |unix: u64, from: &str, to: &str, text: &str, reply: Option<&str>| AgentMessage {
                unix,
                reply_to: reply.map(str::to_string),
                ..message(from, to, text)
            };
        append(&dir, &with(10, "rev", "lead", "stale", Some("m1"))).unwrap();
        append(&dir, &with(20, "lead", "rev", "question", None)).unwrap();
        // A reply the limiter refused was never sent: never a delivery.
        let refused = AgentMessage {
            outcome: "rate_limited".into(),
            kind: Some(KIND_REFUSAL.into()),
            ..with(20, "rev", "lead", "refused", Some("m1"))
        };
        append(&dir, &refused).unwrap();
        append(&dir, &with(21, "other", "lead", "noise", None)).unwrap();
        // The waiter was working, so the reply was logged as a busy refusal.
        let busy = AgentMessage {
            outcome: "busy".into(),
            kind: Some(KIND_REFUSAL.into()),
            ..with(22, "rev", "lead", "hi", Some("m1"))
        };
        append(&dir, &busy).unwrap();
        append(&dir, &with(23, "rev", "lead", "later", None)).unwrap();
        let none = HashSet::new();

        assert_eq!(
            find_reply(&dir, "lead", Some("m1"), None, 20, None, &none),
            Some(busy.clone())
        );
        assert_eq!(
            find_reply(&dir, "lead", Some("m1"), None, 0, None, &none).map(|m| m.text),
            Some("stale".into()),
            "the oldest match after the start"
        );
        assert_eq!(
            find_reply(&dir, "lead", None, Some("rev"), 20, None, &none),
            Some(busy)
        );
        assert_eq!(
            find_reply(&dir, "lead", None, Some("rev"), 23, None, &none).map(|m| m.text),
            Some("later".into()),
            "same-second messages count"
        );
        assert_eq!(
            find_reply(&dir, "lead", None, None, 21, None, &none).map(|m| m.text),
            Some("noise".into())
        );
        assert_eq!(
            find_reply(&dir, "lead", Some("m9"), None, 0, None, &none),
            None
        );
        assert_eq!(
            find_reply(&dir, "rev", None, Some("rev"), 0, None, &none),
            None
        );
        assert_eq!(find_reply(&dir, "lead", None, None, 24, None, &none), None);

        // Anchored on the waiter's own question (log order): a same-second
        // message logged before it does not count, and a returned reply is
        // not returned again.
        let ask = AgentMessage {
            id: Some("mq".into()),
            ..with(30, "lead", "rev", "again?", None)
        };
        let early = AgentMessage {
            id: Some("ma".into()),
            ..with(30, "rev", "lead", "before", None)
        };
        append(&dir, &early).unwrap();
        append(&dir, &ask).unwrap();
        for (id, text) in [("mb", "first"), ("mc", "second")] {
            let reply = AgentMessage {
                id: Some(id.into()),
                ..with(30, "rev", "lead", text, None)
            };
            append(&dir, &reply).unwrap();
        }
        let mut returned = HashSet::new();
        let next = |returned: &HashSet<String>| {
            find_reply(&dir, "lead", None, Some("rev"), 30, Some("mq"), returned)
        };
        let first = next(&returned).unwrap();
        assert_eq!(first.text, "first");
        returned.insert(first.id.unwrap());
        assert_eq!(next(&returned).map(|m| m.text), Some("second".into()));
        returned.insert("mc".into());
        assert_eq!(next(&returned), None);
        // An anchor rotated away falls back to the clock.
        assert_eq!(
            find_reply(&dir, "lead", None, Some("rev"), 30, Some("mgone"), &none).map(|m| m.text),
            Some("before".into())
        );
        // A superseded quiet message never reaches a waiter; expired and
        // dropped lines keep their old answer.
        let quiet = AgentMessage {
            outcome: OUTCOME_QUIET.into(),
            ..message("rev", "lead", "q")
        };
        assert!(delivered_to_waiter(&quiet));
        for (outcome, delivered) in [
            (OUTCOME_SUPERSEDED, false),
            (OUTCOME_EXPIRED, true),
            (OUTCOME_DROPPED, true),
        ] {
            let line = AgentMessage {
                outcome: outcome.into(),
                ..quiet.clone()
            };
            assert_eq!(delivered_to_waiter(&line), delivered, "{outcome}");
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn fork_smoke_a_waiter_never_gets_a_superseded_page_error_notice() {
        let dir = super::super::test_dir("messages-superseded");
        let notice = |id: &str, unix: u64, text: &str| AgentMessage {
            unix,
            from_pane: None,
            from_name: Some("herdr browser".into()),
            to_pane: "lead".into(),
            text: text.into(),
            outcome: OUTCOME_QUIET.into(),
            id: Some(id.into()),
            ..AgentMessage::default()
        };
        let old = notice("mold", 10, "old errors");
        append(&dir, &old).unwrap();
        append(&dir, &AgentMessage::update(&old, OUTCOME_SUPERSEDED, 11)).unwrap();
        let none = HashSet::new();
        assert_eq!(
            find_reply(&dir, "lead", None, None, 0, None, &none),
            None,
            "the replaced notice is not a delivery"
        );
        append(&dir, &notice("mnew", 11, "new errors")).unwrap();
        assert_eq!(
            find_reply(&dir, "lead", None, None, 0, None, &none).map(|m| m.text),
            Some("new errors".into()),
            "the newer notice is"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }
}
