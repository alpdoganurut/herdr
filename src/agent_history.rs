//! Fork (suspended history): an agent's last conversation, read from the
//! end of its own native transcript (no PTY, no screen text), so a suspended
//! agent's work stays readable while its process is gone.
//!
//! A "message" is a turn, not a transcript line: Claude Code writes one line
//! per content block (a text, a thinking block, each tool call), so a reply
//! is the text blocks and the tool calls that follow them up to the next
//! user message or the next text after a tool call. Tool calls become one
//! line each ([`AgentHistoryTool`]); tool results only add what is cheap to
//! tell (an error, a test count, an exit code, the diff counts Claude
//! records for an edit).
//!
//! Evidence (transcripts on this machine, 2026-11, inspected read-only):
//!
//! - Claude Code (`~/.claude/projects/<slug>/<session>.jsonl`): `type`
//!   `user` / `assistant` lines carry `message.content` (a string, or blocks
//!   `text`, `thinking`, `tool_use`, `server_tool_use`, `tool_result`,
//!   `image`), `timestamp` (RFC 3339), `isSidechain`, and on user lines
//!   `isMeta`, `isCompactSummary`, `toolUseResult` (an edit's
//!   `structuredPatch`). Herdr-injected and harness lines are user strings
//!   wrapped in markup (`<task-notification>`, `<system-reminder>`,
//!   `<local-command-stdout>`, `<command-message>…<command-name>`). Many
//!   other line types (`system`, `api-request-blob`, `attachment`, …) are
//!   bookkeeping; some are megabytes long.
//! - Codex (`~/.codex/sessions/YYYY/MM/DD/rollout-*-<thread>.jsonl`):
//!   `response_item` lines with `payload.type` `message` (`role` `user`,
//!   `assistant`, `developer`; content `input_text` / `output_text`),
//!   `function_call` (`name`, JSON `arguments`), `custom_tool_call` (`name`,
//!   string `input`: `exec` wraps JavaScript calling `tools.exec_command({cmd
//!   …})`, `apply_patch` holds a patch), their `*_output` lines (`call_id`),
//!   `local_shell_call` and `web_search_call`. `<environment_context>` user
//!   messages are harness context. `event_msg` lines repeat the same turns
//!   and are skipped.
//!
//! Only the file's end is read, backwards in [`CHUNK_BYTES`] chunks, until
//! the requested messages are complete or [`MAX_READ_BYTES`] were read; a
//! line longer than [`MAX_LINE_BYTES`] (an image, a request blob) is skipped
//! without being kept. This reads files: it runs on a worker thread
//! (`agent.history`, src/app/agent_history.rs), never on the server loop or
//! a render path.

use std::collections::HashMap;
use std::io::{Read, Seek, SeekFrom};
use std::path::Path;
use std::sync::OnceLock;

use crate::agent_context::ContextAgent;
use crate::api::schema::agent_history::{
    AgentHistoryEntry, AgentHistoryRole, AgentHistoryTool, AgentHistoryToolKind,
};

/// How much of the file one backwards step reads.
pub const CHUNK_BYTES: u64 = 256 * 1024;
/// The most bytes one read takes from a file's end.
pub const MAX_READ_BYTES: u64 = 32 * 1024 * 1024;
/// A transcript line longer than this is skipped (images, request blobs).
pub const MAX_LINE_BYTES: usize = 4 * 1024 * 1024;
/// The most characters of text kept per message.
pub const MAX_TEXT_CHARS: usize = 8_000;
/// The most characters of a tool call's main argument.
const MAX_DETAIL_CHARS: usize = 240;
/// How much of a tool result's text is looked at for a summary (its start
/// and its end).
const RESULT_SCAN_BYTES: usize = 4 * 1024;

/// What one read found.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct HistoryRead {
    /// The messages, oldest first.
    pub entries: Vec<AgentHistoryEntry>,
    /// Older messages exist before the first entry (or the byte cap stopped
    /// the read before the file's start).
    pub more_before: bool,
}

/// The last `limit` messages of the transcript at `path`.
pub fn read_history(
    agent: ContextAgent,
    path: &Path,
    limit: usize,
) -> std::io::Result<HistoryRead> {
    let mut file = std::fs::File::open(path)?;
    let len = file.metadata()?.len();
    read_history_from(&mut file, len, agent, limit, CHUNK_BYTES, MAX_READ_BYTES)
}

/// [`read_history`] over any seekable source of `len` bytes, with the chunk
/// size and byte cap as parameters (tests use small ones).
pub fn read_history_from<R: Read + Seek>(
    source: &mut R,
    len: u64,
    agent: ContextAgent,
    limit: usize,
    chunk_bytes: u64,
    max_bytes: u64,
) -> std::io::Result<HistoryRead> {
    let limit = limit.max(1);
    let mut lines = TailLines::new(len, chunk_bytes.max(1), max_bytes);
    // Lines' events, newest line first.
    let mut reversed: Vec<Vec<Event>> = Vec::new();
    let mut starts = 0usize;
    loop {
        let chunk_done = lines.next_chunk(source, |line| {
            let events = parse_line(agent, line);
            starts += events.iter().filter(|event| event.starts_message()).count();
            if !events.is_empty() {
                reversed.push(events);
            }
        })?;
        // More starts than asked for: build, and stop once the oldest
        // message (possibly incomplete) can be dropped.
        if starts > limit || !chunk_done {
            let events: Vec<&Event> = reversed.iter().rev().flatten().collect();
            let mut entries = build_entries(&events);
            if entries.len() > limit {
                entries.drain(..entries.len() - limit);
                return Ok(HistoryRead {
                    entries,
                    more_before: true,
                });
            }
            if !chunk_done {
                let stopped_early = lines.stopped_early();
                // Stopped at the byte cap: the oldest message may have
                // lost its start (a reply's text before its tool calls).
                if stopped_early && entries.len() > 1 {
                    entries.remove(0);
                }
                return Ok(HistoryRead {
                    entries,
                    more_before: stopped_early,
                });
            }
        }
    }
}

/// Complete lines of a file, newest first, read backwards in chunks.
struct TailLines {
    /// Where the next chunk ends (everything from here on was read).
    pos: u64,
    chunk_bytes: u64,
    budget: u64,
    /// The bytes of the line in progress that come before what was already
    /// split off (its start lies in an earlier, unread chunk).
    carry: Vec<u8>,
    /// The line in progress is longer than [`MAX_LINE_BYTES`]: its bytes
    /// are dropped until its start is reached.
    skipping: bool,
}

impl TailLines {
    fn new(len: u64, chunk_bytes: u64, budget: u64) -> Self {
        Self {
            pos: len,
            chunk_bytes,
            budget,
            carry: Vec::new(),
            skipping: false,
        }
    }

    /// The read stopped at the byte cap with file left before it.
    fn stopped_early(&self) -> bool {
        self.pos > 0
    }

    /// Read one more chunk and hand its complete lines to `each`, newest
    /// first. `Ok(false)` once nothing is left to read (the file's start, or
    /// the byte cap); then the line that started the file was handed over
    /// too.
    fn next_chunk<R: Read + Seek>(
        &mut self,
        source: &mut R,
        mut each: impl FnMut(&[u8]),
    ) -> std::io::Result<bool> {
        if self.pos == 0 || self.budget == 0 {
            if self.pos == 0 && !self.skipping && !self.carry.is_empty() {
                let line = std::mem::take(&mut self.carry);
                each(trim_line(&line));
            }
            self.carry.clear();
            return Ok(false);
        }
        let step = self.chunk_bytes.min(self.pos).min(self.budget);
        let start = self.pos - step;
        source.seek(SeekFrom::Start(start))?;
        let mut chunk = Vec::with_capacity(step as usize);
        source.by_ref().take(step).read_to_end(&mut chunk)?;
        if chunk.len() as u64 != step {
            return Err(std::io::Error::new(
                std::io::ErrorKind::UnexpectedEof,
                "the transcript shrank while it was read",
            ));
        }
        self.pos = start;
        self.budget -= step;
        // Split at newlines, newest first: everything after the chunk's
        // first newline is complete (with the carry appended to its last
        // piece); the part before it continues an older line.
        let mut end = chunk.len();
        while let Some(newline) = chunk[..end].iter().rposition(|byte| *byte == b'\n') {
            let piece = &chunk[newline + 1..end];
            if self.skipping {
                // The piece is the start of the over-long line: drop it.
                self.skipping = false;
                self.carry.clear();
            } else if self.carry.is_empty() {
                each(trim_line(piece));
            } else {
                let mut line = Vec::with_capacity(piece.len() + self.carry.len());
                line.extend_from_slice(piece);
                line.extend_from_slice(&self.carry);
                self.carry.clear();
                if line.len() <= MAX_LINE_BYTES {
                    each(trim_line(&line));
                }
            }
            end = newline;
        }
        let head = &chunk[..end];
        if !self.skipping {
            if head.len() + self.carry.len() > MAX_LINE_BYTES {
                self.skipping = true;
                self.carry.clear();
            } else {
                let mut carry = Vec::with_capacity(head.len() + self.carry.len());
                carry.extend_from_slice(head);
                carry.extend_from_slice(&self.carry);
                self.carry = carry;
            }
        }
        if self.pos == 0 || self.budget == 0 {
            if self.pos == 0 && !self.skipping && !self.carry.is_empty() {
                let line = std::mem::take(&mut self.carry);
                each(trim_line(&line));
            }
            self.carry.clear();
            return Ok(false);
        }
        Ok(true)
    }
}

fn trim_line(line: &[u8]) -> &[u8] {
    line.trim_ascii()
}

/// What one transcript line adds to the history.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Event {
    /// A message the user wrote.
    User { text: String, at: Option<u64> },
    /// Assistant text.
    Text { text: String, at: Option<u64> },
    /// An assistant tool call; `id` matches its result.
    Tool {
        id: Option<String>,
        tool: AgentHistoryTool,
        at: Option<u64>,
    },
    /// A tool call's result.
    Result { id: String, outcome: ToolOutcome },
}

impl Event {
    fn starts_message(&self) -> bool {
        matches!(self, Self::User { .. } | Self::Text { .. })
    }
}

/// What a tool result adds to its call's line.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
struct ToolOutcome {
    /// The agent marked the call failed (Claude's `is_error`, Codex's
    /// `Script failed`): true for any tool.
    error: bool,
    /// From the output text (an exit code, a test count): read only for
    /// command tools ([`COMMAND_TOOLS`]), where it means that.
    failed: Option<bool>,
    result: Option<String>,
    added: Option<u32>,
    removed: Option<u32>,
}

/// The tools whose output is a command's: only theirs is read for an exit
/// code or a test count (a file a `Read` shows can say "3 failed").
const COMMAND_TOOLS: &[&str] = &[
    "Bash",
    "shell",
    "shell_command",
    "local_shell",
    "container.exec",
    "exec",
    "exec_command",
];

/// The messages `events` (oldest first) make.
fn build_entries(events: &[&Event]) -> Vec<AgentHistoryEntry> {
    let mut entries: Vec<AgentHistoryEntry> = Vec::new();
    let mut calls: HashMap<&str, (usize, usize)> = HashMap::new();
    for event in events {
        match event {
            Event::User { text, at } => {
                entries.push(new_entry(AgentHistoryRole::User, *at));
                if let Some(entry) = entries.last_mut() {
                    append_text(entry, text);
                }
            }
            Event::Text { text, at } => {
                let continues = entries.last().is_some_and(|entry| {
                    entry.role == AgentHistoryRole::Assistant && entry.tools.is_empty()
                });
                if !continues {
                    entries.push(new_entry(AgentHistoryRole::Assistant, *at));
                }
                if let Some(entry) = entries.last_mut() {
                    append_text(entry, text);
                }
            }
            Event::Tool { id, tool, at } => {
                if entries
                    .last()
                    .is_none_or(|entry| entry.role != AgentHistoryRole::Assistant)
                {
                    entries.push(new_entry(AgentHistoryRole::Assistant, *at));
                }
                let index = entries.len() - 1;
                let entry = &mut entries[index];
                if let Some(id) = id {
                    calls.insert(id.as_str(), (index, entry.tools.len()));
                }
                let mut tool = tool.clone();
                tool.name = without_controls(&tool.name).replace('\n', " ");
                tool.detail = tool
                    .detail
                    .map(|detail| without_controls(&detail).replace('\n', " "));
                entry.tools.push(tool);
            }
            Event::Result { id, outcome } => {
                let Some(&(entry, tool)) = calls.get(id.as_str()) else {
                    continue;
                };
                let Some(tool) = entries
                    .get_mut(entry)
                    .and_then(|entry| entry.tools.get_mut(tool))
                else {
                    continue;
                };
                if COMMAND_TOOLS.contains(&tool.name.as_str()) {
                    if outcome.failed.is_some() {
                        tool.failed = outcome.failed;
                    }
                    if outcome.result.is_some() {
                        tool.result = outcome.result.clone();
                    }
                }
                if outcome.error {
                    tool.failed = Some(true);
                }
                if outcome.added.is_some() || outcome.removed.is_some() {
                    tool.added = outcome.added;
                    tool.removed = outcome.removed;
                }
            }
        }
    }
    entries
}

fn new_entry(role: AgentHistoryRole, at: Option<u64>) -> AgentHistoryEntry {
    AgentHistoryEntry {
        role,
        text: String::new(),
        text_truncated: false,
        at_unix_ms: at,
        tools: Vec::new(),
    }
}

/// `text` without control characters (escape sequences, BEL, CR, C1,
/// DEL), which would reach a terminal as-is: tabs become spaces, line
/// breaks stay.
fn without_controls(text: &str) -> std::borrow::Cow<'_, str> {
    if !text.chars().any(|ch| ch.is_control() && ch != '\n') {
        return std::borrow::Cow::Borrowed(text);
    }
    std::borrow::Cow::Owned(
        text.chars()
            .filter_map(|ch| match ch {
                '\n' => Some('\n'),
                '\t' => Some(' '),
                ch if ch.is_control() => None,
                ch => Some(ch),
            })
            .collect(),
    )
}

fn append_text(entry: &mut AgentHistoryEntry, text: &str) {
    if entry.text_truncated {
        return;
    }
    let text = without_controls(text);
    let text = text.as_ref();
    if !entry.text.is_empty() {
        entry.text.push_str("\n\n");
    }
    let used = entry.text.chars().count();
    let room = MAX_TEXT_CHARS.saturating_sub(used);
    for (taken, ch) in text.chars().enumerate() {
        if taken == room {
            entry.text_truncated = true;
            break;
        }
        entry.text.push(ch);
    }
}

/// The events of one transcript line; none for bookkeeping, sidechains,
/// harness text and anything unparsable.
fn parse_line(agent: ContextAgent, line: &[u8]) -> Vec<Event> {
    if line.is_empty() {
        return Vec::new();
    }
    // Cheap prefilters before the JSON parse.
    let wanted: &[&[u8]] = match agent {
        ContextAgent::Claude => &[b"\"user\"", b"\"assistant\""],
        ContextAgent::Codex => &[b"\"response_item\""],
    };
    if !wanted.iter().any(|needle| contains(line, needle)) {
        return Vec::new();
    }
    let Ok(value) = serde_json::from_slice::<serde_json::Value>(line) else {
        return Vec::new();
    };
    match agent {
        ContextAgent::Claude => parse_claude(&value),
        ContextAgent::Codex => parse_codex(&value),
    }
}

fn contains(haystack: &[u8], needle: &[u8]) -> bool {
    haystack
        .windows(needle.len())
        .any(|window| window == needle)
}

fn str_field<'a>(value: &'a serde_json::Value, name: &str) -> Option<&'a str> {
    value.get(name).and_then(serde_json::Value::as_str)
}

fn flag(value: &serde_json::Value, name: &str) -> bool {
    value
        .get(name)
        .and_then(serde_json::Value::as_bool)
        .unwrap_or(false)
}

fn timestamp(value: &serde_json::Value) -> Option<u64> {
    str_field(value, "timestamp").and_then(crate::codex_sessions::parse_rfc3339_ms)
}

fn parse_claude(value: &serde_json::Value) -> Vec<Event> {
    let kind = str_field(value, "type");
    if !matches!(kind, Some("user" | "assistant")) || flag(value, "isSidechain") {
        return Vec::new();
    }
    let at = timestamp(value);
    let Some(message) = value.get("message") else {
        return Vec::new();
    };
    let content = message.get("content");
    if kind == Some("user") {
        if flag(value, "isMeta")
            || flag(value, "isCompactSummary")
            || flag(value, "isVisibleInTranscriptOnly")
        {
            return Vec::new();
        }
        let patch = value
            .get("toolUseResult")
            .and_then(|result| result.get("structuredPatch"))
            .and_then(patch_counts);
        let mut events = Vec::new();
        let mut text = String::new();
        match content {
            Some(serde_json::Value::String(body)) => text.push_str(body),
            Some(serde_json::Value::Array(blocks)) => {
                for block in blocks {
                    match str_field(block, "type") {
                        Some("text") => {
                            if let Some(body) = str_field(block, "text") {
                                if !text.is_empty() {
                                    text.push('\n');
                                }
                                text.push_str(body);
                            }
                        }
                        Some("image") => {
                            if !text.is_empty() {
                                text.push('\n');
                            }
                            text.push_str("[image]");
                        }
                        Some("tool_result") => {
                            let Some(id) = str_field(block, "tool_use_id") else {
                                continue;
                            };
                            let failed = flag(block, "is_error");
                            let body = block_text(block.get("content"));
                            let mut outcome = summarize_result(&body);
                            outcome.error |= failed;
                            if let Some((added, removed)) = patch {
                                outcome.added = Some(added);
                                outcome.removed = Some(removed);
                            }
                            events.push(Event::Result {
                                id: id.to_string(),
                                outcome,
                            });
                        }
                        _ => {}
                    }
                }
            }
            _ => {}
        }
        if let Some(text) = clean_user_text(&text) {
            events.insert(0, Event::User { text, at });
        }
        return events;
    }
    // Assistant: locally made messages (`<synthetic>`) and API errors are
    // not the agent's words.
    if str_field(message, "model") == Some("<synthetic>") || flag(value, "isApiErrorMessage") {
        return Vec::new();
    }
    let Some(serde_json::Value::Array(blocks)) = content else {
        return match content.and_then(serde_json::Value::as_str) {
            Some(text) if !text.trim().is_empty() => vec![Event::Text {
                text: text.trim().to_string(),
                at,
            }],
            _ => Vec::new(),
        };
    };
    let mut events = Vec::new();
    for block in blocks {
        match str_field(block, "type") {
            Some("text") => {
                if let Some(text) = str_field(block, "text").map(str::trim) {
                    if !text.is_empty() {
                        events.push(Event::Text {
                            text: text.to_string(),
                            at,
                        });
                    }
                }
            }
            Some("tool_use" | "server_tool_use") => {
                let name = str_field(block, "name").unwrap_or("tool");
                let input = block.get("input").cloned().unwrap_or_default();
                events.push(Event::Tool {
                    id: str_field(block, "id").map(str::to_string),
                    tool: claude_tool(name, &input),
                    at,
                });
            }
            _ => {}
        }
    }
    events
}

/// The text of a tool result's `content` (a string or text blocks).
fn block_text(content: Option<&serde_json::Value>) -> String {
    match content {
        Some(serde_json::Value::String(text)) => text.clone(),
        Some(serde_json::Value::Array(items)) => items
            .iter()
            .filter_map(|item| str_field(item, "text"))
            .collect::<Vec<_>>()
            .join("\n"),
        _ => String::new(),
    }
}

/// Added and removed lines of a Claude edit's `structuredPatch` hunks.
fn patch_counts(patch: &serde_json::Value) -> Option<(u32, u32)> {
    let hunks = patch.as_array()?;
    let (mut added, mut removed) = (0u32, 0u32);
    for line in hunks
        .iter()
        .filter_map(|hunk| hunk.get("lines").and_then(serde_json::Value::as_array))
        .flatten()
        .filter_map(serde_json::Value::as_str)
    {
        if line.starts_with('+') {
            added = added.saturating_add(1);
        } else if line.starts_with('-') {
            removed = removed.saturating_add(1);
        }
    }
    Some((added, removed))
}

fn line_count(text: &str) -> u32 {
    text.lines().count().min(u32::MAX as usize) as u32
}

/// One line for a Claude Code tool call.
fn claude_tool(name: &str, input: &serde_json::Value) -> AgentHistoryTool {
    let arg = |key: &str| str_field(input, key).map(str::to_string);
    let (kind, detail, added, removed) = match name {
        "Bash" => (AgentHistoryToolKind::Run, arg("command"), None, None),
        "Read" => (AgentHistoryToolKind::Run, arg("file_path"), None, None),
        "Edit" => (
            AgentHistoryToolKind::Write,
            arg("file_path"),
            str_field(input, "new_string").map(line_count),
            str_field(input, "old_string").map(line_count),
        ),
        "MultiEdit" => {
            let edits = input
                .get("edits")
                .and_then(serde_json::Value::as_array)
                .map(Vec::as_slice)
                .unwrap_or_default();
            let sum = |key: &str| {
                edits
                    .iter()
                    .filter_map(|edit| str_field(edit, key))
                    .map(line_count)
                    .fold(0u32, u32::saturating_add)
            };
            (
                AgentHistoryToolKind::Write,
                arg("file_path"),
                Some(sum("new_string")),
                Some(sum("old_string")),
            )
        }
        "Write" => (
            AgentHistoryToolKind::Write,
            arg("file_path"),
            str_field(input, "content").map(line_count),
            None,
        ),
        "NotebookEdit" => (
            AgentHistoryToolKind::Write,
            arg("notebook_path"),
            None,
            None,
        ),
        "Grep" => {
            let pattern = str_field(input, "pattern").map(|pattern| format!("\"{pattern}\""));
            let detail = match (pattern, str_field(input, "path")) {
                (Some(pattern), Some(path)) => Some(format!("{pattern} {path}")),
                (pattern, path) => pattern.or(path.map(str::to_string)),
            };
            (AgentHistoryToolKind::Run, detail, None, None)
        }
        "TodoWrite" => {
            let count = input
                .get("todos")
                .and_then(serde_json::Value::as_array)
                .map_or(0, Vec::len);
            (
                AgentHistoryToolKind::Run,
                Some(format!("{count} todos")),
                None,
                None,
            )
        }
        _ => (
            AgentHistoryToolKind::Run,
            first_string_arg(input),
            None,
            None,
        ),
    };
    AgentHistoryTool {
        name: name.to_string(),
        kind,
        detail: detail.as_deref().and_then(one_line),
        added,
        removed,
        result: None,
        failed: None,
    }
}

/// The first string among the arguments most tools lead with.
fn first_string_arg(input: &serde_json::Value) -> Option<String> {
    const KEYS: &[&str] = &[
        "command",
        "cmd",
        "file_path",
        "path",
        "pattern",
        "query",
        "url",
        "description",
        "target",
        "to",
        "prompt",
        "name",
    ];
    KEYS.iter().find_map(|key| match input.get(*key) {
        Some(serde_json::Value::String(text)) => Some(text.clone()),
        Some(serde_json::Value::Array(items)) => command_line(items),
        _ => None,
    })
}

/// A command given as argv: the script of `bash -lc <script>`, else the
/// words joined.
fn command_line(items: &[serde_json::Value]) -> Option<String> {
    let words: Vec<&str> = items.iter().filter_map(serde_json::Value::as_str).collect();
    if words.is_empty() {
        return None;
    }
    if words.len() == 3
        && matches!(
            words[0],
            "bash" | "sh" | "zsh" | "/bin/bash" | "/bin/sh" | "/bin/zsh"
        )
        && matches!(words[1], "-c" | "-lc")
    {
        return Some(words[2].to_string());
    }
    Some(words.join(" "))
}

/// The first non-blank line, whitespace-collapsed and capped; `None` when
/// blank.
fn one_line(text: &str) -> Option<String> {
    let first = text.lines().map(str::trim).find(|line| !line.is_empty())?;
    let collapsed: String = first.split_whitespace().collect::<Vec<_>>().join(" ");
    let more_lines = text.trim().lines().count() > 1;
    let mut out: String = collapsed.chars().take(MAX_DETAIL_CHARS).collect();
    if out.chars().count() < collapsed.chars().count() || more_lines {
        out.push('…');
    }
    Some(out)
}

/// A user message's text without harness markup: `None` for text that is
/// all markup (`<task-notification>…</task-notification>`, a command's
/// output); a slash command reads `/name args`.
fn clean_user_text(text: &str) -> Option<String> {
    let text = text.trim();
    if text.is_empty() {
        return None;
    }
    if let Some(name) = tag_body(text, "command-name") {
        let args = tag_body(text, "command-args").unwrap_or_default();
        let line = format!("{} {}", name.trim(), args.trim());
        let line = line.trim();
        return (!line.is_empty()).then(|| line.to_string());
    }
    if wrapped_in_markup(text) || not_the_users_words(text) {
        return None;
    }
    Some(text.to_string())
}

/// Text typed in by herdr or the harness rather than the user: an
/// interruption marker, another agent's message as herdr+ delivers it
/// (`[herdr+ message …]`, `herdr+ N messages: …`, `herdr+ message <id> from
/// …`). Shown as the user's words it would misattribute them.
fn not_the_users_words(text: &str) -> bool {
    if text.starts_with("[Request interrupted") || text.starts_with("[herdr+ ") {
        return true;
    }
    let Some(rest) = text.strip_prefix("herdr+ ") else {
        return false;
    };
    if rest.starts_with("message ") {
        return true;
    }
    let digits = rest.bytes().take_while(u8::is_ascii_digit).count();
    digits > 0 && rest[digits..].starts_with(" messages")
}

/// The text between `<tag>` and `</tag>`.
fn tag_body<'a>(text: &'a str, tag: &str) -> Option<&'a str> {
    let open = format!("<{tag}>");
    let close = format!("</{tag}>");
    let start = text.find(&open)? + open.len();
    let end = text[start..].find(&close)? + start;
    Some(&text[start..end])
}

/// The markup tags harnesses wrap their own text in (task results, hook
/// output, local command output, environment context). A user's own
/// markup (`<pasted_content>`, HTML) is kept.
const HARNESS_TAGS: &[&str] = &[
    "task-notification",
    "system-reminder",
    "local-command-stdout",
    "local-command-stderr",
    "local-command-caveat",
    "bash-input",
    "bash-stdout",
    "bash-stderr",
    "command-message",
    "command-name",
    "command-args",
    "user-prompt-submit-hook",
    "ide_opened_file",
    "ide_selection",
    "ide_diagnostics",
    "environment_context",
    "user_instructions",
    "turn_aborted",
    "subagent_notification",
];

/// Text that opens with a harness tag ([`HARNESS_TAGS`]) and closes with
/// a `</tag>`: harness text, not a person's words.
fn wrapped_in_markup(text: &str) -> bool {
    let Some(rest) = text.strip_prefix('<') else {
        return false;
    };
    let open_end = rest.find(['>', ' ', '\n']).unwrap_or(rest.len());
    if !HARNESS_TAGS.contains(&&rest[..open_end]) {
        return false;
    }
    text.trim_end().ends_with('>') && text.contains("</")
}

fn parse_codex(value: &serde_json::Value) -> Vec<Event> {
    if str_field(value, "type") != Some("response_item") {
        return Vec::new();
    }
    let at = timestamp(value);
    let Some(payload) = value.get("payload") else {
        return Vec::new();
    };
    match str_field(payload, "type") {
        Some("message") => {
            let role = str_field(payload, "role");
            let mut text = String::new();
            for item in payload
                .get("content")
                .and_then(serde_json::Value::as_array)
                .map(Vec::as_slice)
                .unwrap_or_default()
            {
                let piece = match str_field(item, "type") {
                    Some("input_text" | "output_text" | "text") => {
                        match str_field(item, "text").and_then(|text| match role {
                            Some("user") => clean_user_text(text),
                            _ => Some(text.trim().to_string()),
                        }) {
                            Some(piece) => piece,
                            None => continue,
                        }
                    }
                    Some("input_image") => "[image]".to_string(),
                    _ => continue,
                };
                if piece.is_empty() {
                    continue;
                }
                if !text.is_empty() {
                    text.push('\n');
                }
                text.push_str(&piece);
            }
            if text.is_empty() {
                return Vec::new();
            }
            match role {
                Some("user") => vec![Event::User { text, at }],
                Some("assistant") => vec![Event::Text { text, at }],
                _ => Vec::new(),
            }
        }
        Some("function_call") => {
            let name = str_field(payload, "name").unwrap_or("tool");
            let arguments = str_field(payload, "arguments")
                .and_then(|text| serde_json::from_str::<serde_json::Value>(text).ok())
                .unwrap_or_default();
            let tool = if name == "apply_patch" {
                let patch = str_field(&arguments, "input").unwrap_or_default();
                patch_tool(name, patch)
            } else {
                let detail = match arguments.get("command") {
                    Some(serde_json::Value::Array(items)) => command_line(items),
                    _ => first_string_arg(&arguments),
                };
                run_tool(name, detail)
            };
            vec![codex_call(payload, tool, at)]
        }
        Some("custom_tool_call") => {
            let name = str_field(payload, "name").unwrap_or("tool");
            let input = str_field(payload, "input").unwrap_or_default();
            let tool = match name {
                "apply_patch" => patch_tool(name, input),
                "exec" => exec_tool(input),
                _ => run_tool(name, Some(input.to_string())),
            };
            vec![codex_call(payload, tool, at)]
        }
        Some("local_shell_call") => {
            let detail = payload
                .get("action")
                .and_then(|action| action.get("command"))
                .and_then(serde_json::Value::as_array)
                .and_then(|items| command_line(items));
            vec![codex_call(payload, run_tool("shell", detail), at)]
        }
        Some("web_search_call") => {
            let detail = payload
                .get("action")
                .and_then(|action| str_field(action, "query"))
                .map(str::to_string);
            vec![codex_call(payload, run_tool("web_search", detail), at)]
        }
        Some("function_call_output" | "custom_tool_call_output") => {
            let Some(id) = str_field(payload, "call_id") else {
                return Vec::new();
            };
            let body = match payload.get("output") {
                Some(serde_json::Value::String(text)) => {
                    // Older rollouts wrap the text: {"output": …, "metadata": {"exit_code": …}}.
                    match serde_json::from_str::<serde_json::Value>(text) {
                        Ok(wrapped @ serde_json::Value::Object(_)) => {
                            let exit = wrapped
                                .get("metadata")
                                .and_then(|metadata| metadata.get("exit_code"))
                                .and_then(serde_json::Value::as_i64);
                            let inner = str_field(&wrapped, "output").unwrap_or_default();
                            match exit {
                                Some(code) => format!("Exit code: {code}\n{inner}"),
                                None => inner.to_string(),
                            }
                        }
                        _ => text.clone(),
                    }
                }
                other => block_text(other),
            };
            vec![Event::Result {
                id: id.to_string(),
                outcome: summarize_result(&body),
            }]
        }
        _ => Vec::new(),
    }
}

fn codex_call(payload: &serde_json::Value, tool: AgentHistoryTool, at: Option<u64>) -> Event {
    Event::Tool {
        id: str_field(payload, "call_id").map(str::to_string),
        tool,
        at,
    }
}

fn run_tool(name: &str, detail: Option<String>) -> AgentHistoryTool {
    AgentHistoryTool {
        name: name.to_string(),
        kind: AgentHistoryToolKind::Run,
        detail: detail.as_deref().and_then(one_line),
        added: None,
        removed: None,
        result: None,
        failed: None,
    }
}

/// A Codex patch (`*** Update File: <path>` sections): its first file (and
/// how many others) and its added and removed lines.
fn patch_tool(name: &str, patch: &str) -> AgentHistoryTool {
    let mut files = Vec::new();
    let (mut added, mut removed) = (0u32, 0u32);
    for line in patch.lines() {
        if let Some(path) = ["*** Update File: ", "*** Add File: ", "*** Delete File: "]
            .iter()
            .find_map(|prefix| line.strip_prefix(prefix))
        {
            files.push(path.trim().to_string());
        } else if line.starts_with('+') {
            added = added.saturating_add(1);
        } else if line.starts_with('-') {
            removed = removed.saturating_add(1);
        }
    }
    let detail = match files.len() {
        0 => None,
        1 => Some(files[0].clone()),
        count => Some(format!("{} (+{} files)", files[0], count - 1)),
    };
    AgentHistoryTool {
        name: name.to_string(),
        kind: AgentHistoryToolKind::Write,
        detail: detail.as_deref().and_then(one_line),
        added: Some(added),
        removed: Some(removed),
        result: None,
        failed: None,
    }
}

/// Codex's `exec` tool runs JavaScript that calls the real tools
/// (`tools.exec_command({cmd: "…"})`): the first call it makes, with the
/// command when it runs one.
fn exec_tool(script: &str) -> AgentHistoryTool {
    static CALL: OnceLock<Option<regex::Regex>> = OnceLock::new();
    let call = CALL
        .get_or_init(|| regex::Regex::new(r"tools\.([A-Za-z_][A-Za-z0-9_]*)\s*\(").ok())
        .as_ref();
    let Some(found) = call.and_then(|call| call.captures(script)) else {
        return run_tool("exec", None);
    };
    let name = found.get(1).map_or("exec", |name| name.as_str());
    let rest = found.get(0).map_or("", |whole| &script[whole.end()..]);
    if name == "apply_patch" {
        // The patch is the call's (template string) argument.
        return patch_tool(name, rest);
    }
    let detail = ["cmd", "command", "path", "target", "to", "prompt"]
        .iter()
        .find_map(|key| js_string_arg(rest, key));
    run_tool(name, detail)
}

/// The string literal after `<key>:` near the start of `text` (a call's
/// object argument), unescaped enough for one line.
fn js_string_arg(text: &str, key: &str) -> Option<String> {
    let window: String = text.chars().take(2_000).collect();
    let mut search = 0;
    while let Some(found) = window[search..].find(key) {
        let at = search + found;
        search = at + key.len();
        let before = window[..at].chars().next_back();
        if before.is_some_and(|ch| ch.is_ascii_alphanumeric() || ch == '_') {
            continue;
        }
        let after = window[at + key.len()..].trim_start_matches(['"', '\'']);
        let Some(after) = after.trim_start().strip_prefix(':') else {
            continue;
        };
        let after = after.trim_start();
        let quote = after.chars().next()?;
        if !matches!(quote, '"' | '\'' | '`') {
            return None;
        }
        let mut out = String::new();
        let mut chars = after[1..].chars();
        while let Some(ch) = chars.next() {
            match ch {
                '\\' => match chars.next() {
                    Some('n' | 't' | 'r') => out.push(' '),
                    Some(other) => out.push(other),
                    None => break,
                },
                ch if ch == quote => return Some(out),
                ch => out.push(ch),
            }
        }
        return Some(out);
    }
    None
}

/// What a tool result's text cheaply says: a test run's count (`12
/// passed`, `3 failed`) or a non-zero exit code.
fn summarize_result(body: &str) -> ToolOutcome {
    let head = prefix_at_char(body, RESULT_SCAN_BYTES);
    let tail = suffix_at_char(body, RESULT_SCAN_BYTES);
    let mut outcome = ToolOutcome {
        // Codex's exec tool: the script itself threw.
        error: body.trim_start().starts_with("Script failed"),
        ..ToolOutcome::default()
    };
    if let Some(code) = exit_code(head) {
        outcome.failed = Some(code != 0);
        if code != 0 {
            outcome.result = Some(format!("exit {code}"));
        }
    }
    if let Some((text, failed)) = test_counts(tail) {
        outcome.failed = Some(failed || outcome.failed == Some(true));
        outcome.result = Some(text);
    }
    outcome
}

fn prefix_at_char(text: &str, bytes: usize) -> &str {
    let mut end = bytes.min(text.len());
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    &text[..end]
}

fn suffix_at_char(text: &str, bytes: usize) -> &str {
    let mut start = text.len().saturating_sub(bytes);
    while !text.is_char_boundary(start) {
        start += 1;
    }
    &text[start..]
}

fn exit_code(text: &str) -> Option<i64> {
    static EXIT: OnceLock<Option<regex::Regex>> = OnceLock::new();
    let exit = EXIT
        .get_or_init(|| {
            regex::Regex::new(r"(?i)(?:exit code:?|exited with code|exit_code\x22?:)\s*(-?\d+)")
                .ok()
        })
        .as_ref()?;
    exit.captures(text)?.get(1)?.as_str().parse().ok()
}

/// The last test summary in `text`: `N failed` when any failed, else `N
/// passed`.
fn test_counts(text: &str) -> Option<(String, bool)> {
    static COUNT: OnceLock<Option<regex::Regex>> = OnceLock::new();
    let count = COUNT
        .get_or_init(|| regex::Regex::new(r"\b(\d+) (passed|failed)\b").ok())
        .as_ref()?;
    let mut passed = None;
    let mut failed = None;
    for found in count.captures_iter(text) {
        let number: u64 = found.get(1)?.as_str().parse().ok()?;
        match found.get(2)?.as_str() {
            "passed" => passed = Some(number),
            _ => failed = Some(number),
        }
    }
    match (passed, failed) {
        (_, Some(failed)) if failed > 0 => Some((format!("{failed} failed"), true)),
        (Some(passed), _) => Some((format!("{passed} passed"), false)),
        _ => None,
    }
}

/// A compact age: `now`, `45s`, `12m`, `2h 40m`, `3d`.
pub fn compact_age(age_ms: u64) -> String {
    let secs = age_ms / 1000;
    match secs {
        0..=9 => "now".to_string(),
        10..=59 => format!("{secs}s"),
        60..=3_599 => format!("{}m", secs / 60),
        3_600..=86_399 => {
            let minutes = (secs % 3_600) / 60;
            if minutes == 0 {
                format!("{}h", secs / 3_600)
            } else {
                format!("{}h {minutes}m", secs / 3_600)
            }
        }
        _ => format!("{}d", secs / 86_400),
    }
}

/// A tool call as one plain line: `⚙ Bash  cargo test  ✓ 12 passed`,
/// `✎ Edit  src/foo.rs  +38 −4`.
pub fn tool_line(tool: &AgentHistoryTool) -> String {
    let icon = match tool.kind {
        AgentHistoryToolKind::Write => '✎',
        _ => '⚙',
    };
    let mut line = format!("{icon} {}", tool.name);
    if let Some(detail) = tool.detail.as_deref() {
        line.push_str("  ");
        line.push_str(detail);
    }
    if let Some(trailer) = tool_trailer(tool) {
        line.push_str("  ");
        line.push_str(&trailer);
    }
    line
}

/// The right-hand part of a tool line: its result, else a write's line
/// counts.
pub fn tool_trailer(tool: &AgentHistoryTool) -> Option<String> {
    let mark = match tool.failed {
        Some(true) => "✗ ",
        Some(false) => "✓ ",
        None => "",
    };
    if let Some(result) = tool.result.as_deref() {
        return Some(format!("{mark}{result}"));
    }
    if tool.failed == Some(true) {
        return Some("✗ error".to_string());
    }
    match (tool.added, tool.removed) {
        (Some(added), Some(removed)) => Some(format!("+{added} −{removed}")),
        (Some(added), None) => Some(format!("+{added}")),
        _ => None,
    }
}

/// The history as plain text for an agent to read (agents_read): a role
/// line (`user`, never "you": the reader is another agent) with the
/// message's age, the text indented two (at most
/// `max_text_chars` of it), then its tool lines.
pub fn render_plain(
    entries: &[AgentHistoryEntry],
    agent: &str,
    now_ms: u64,
    max_text_chars: usize,
) -> String {
    let mut out = String::new();
    for entry in entries {
        if !out.is_empty() {
            out.push('\n');
        }
        let role = match entry.role {
            AgentHistoryRole::User => "user",
            _ => agent,
        };
        out.push_str(role);
        if let Some(at) = entry.at_unix_ms {
            out.push_str(" · ");
            out.push_str(&compact_age(now_ms.saturating_sub(at)));
            out.push_str(" ago");
        }
        out.push('\n');
        let total = entry.text.chars().count();
        let text: String = entry.text.chars().take(max_text_chars).collect();
        for line in text.lines() {
            out.push_str("  ");
            out.push_str(line);
            out.push('\n');
        }
        if total > max_text_chars {
            out.push_str(&format!(
                "  …({} more characters)\n",
                total - max_text_chars
            ));
        } else if entry.text_truncated {
            out.push_str("  …\n");
        }
        for tool in &entry.tools {
            out.push_str("  ");
            out.push_str(&tool_line(tool));
            out.push('\n');
        }
    }
    out
}

#[cfg(test)]
mod tests;
