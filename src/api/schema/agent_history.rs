//! Agent history (fork): an agent's last conversation, read from its own
//! native transcript through the session reference herdr keeps for resuming
//! it (`agent.history`). Works with the agent process gone, so a suspended
//! agent stays readable.
//!
//! Every field past the required core is optional or defaulted, and the
//! closed enums carry an `Unknown` fallback, so an older client can read a
//! newer server's reply.

use serde::{Deserialize, Serialize};

/// The `agent.history` method name.
// Fork: the wire name; fork_method_constants_match_the_operations_table
// checks it against the operations table in src/api/schema.rs.
#[allow(dead_code)]
pub mod method {
    pub const HISTORY: &str = "agent.history";
}

/// The error codes `agent.history` answers with, past the usual target
/// errors (`agent_not_found`, `agent_target_ambiguous`).
pub mod error_code {
    /// herdr knows no native session for the pane's agent (a plain shell,
    /// or an agent that never reported one).
    pub const NO_SESSION: &str = "no_session";
    /// The session is known but its transcript file is missing or
    /// unreadable (and no herdr backup of it exists).
    pub const TRANSCRIPT_NOT_FOUND: &str = "transcript_not_found";
    /// The agent keeps no transcript herdr can read (only Claude Code and
    /// Codex do).
    pub const HISTORY_UNSUPPORTED: &str = "history_unsupported";
}

/// The default number of messages `agent.history` returns.
pub const DEFAULT_LIMIT: u32 = 30;
/// The most messages one `agent.history` returns.
pub const MAX_LIMIT: u32 = 200;

/// Read an agent's last conversation from its native transcript; `target`
/// is a pane id or an agent name (a suspended agent's saved name works).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
pub struct AgentHistoryParams {
    pub target: String,
    /// How many messages, newest last: default 30, at most 200.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub limit: Option<u32>,
}

/// Who wrote a history message.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum AgentHistoryRole {
    User,
    Assistant,
    #[serde(other)]
    Unknown,
}

/// What a tool call did: `run` (read, search, run a command) or `write`
/// (edit, write or patch files).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum AgentHistoryToolKind {
    Run,
    Write,
    #[serde(other)]
    Unknown,
}

/// One tool call, collapsed to a line: its name, its main argument, and a
/// result only when that is cheap to tell.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
pub struct AgentHistoryTool {
    /// The agent's own tool name (`Bash`, `Edit`, `exec_command`, …).
    pub name: String,
    pub kind: AgentHistoryToolKind,
    /// The main argument on one line (a command, a path, a pattern), capped.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
    /// Lines added by a write, when known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub added: Option<u32>,
    /// Lines removed by a write, when known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub removed: Option<u32>,
    /// A short result (`12 passed`, `exit 1`), when cheap to tell.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub result: Option<String>,
    /// Whether the call failed (an error result, failing tests, a non-zero
    /// exit); absent when unknown.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub failed: Option<bool>,
}

/// One message: a user turn, or an assistant reply with the tool calls it
/// made after its text.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
pub struct AgentHistoryEntry {
    pub role: AgentHistoryRole,
    /// The message text (paragraphs joined by a blank line); empty for a
    /// reply that only called tools.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub text: String,
    /// The text was cut at the per-message cap.
    #[serde(default, skip_serializing_if = "super::is_false")]
    pub text_truncated: bool,
    /// When the message was written (Unix milliseconds), when the transcript
    /// says.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub at_unix_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tools: Vec<AgentHistoryTool>,
}

/// An agent's last messages, as `agent.history` reports them.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
pub struct AgentHistoryInfo {
    /// The pane's public id.
    pub pane_id: String,
    /// The agent kind (`claude`, `codex`).
    pub agent: String,
    /// The native session the transcript belongs to (the Claude session id,
    /// the Codex thread id).
    pub session_id: String,
    /// The agent is suspended in its pane.
    #[serde(default, skip_serializing_if = "super::is_false")]
    pub suspended: bool,
    /// When this server suspended it (Unix milliseconds, server clock);
    /// absent when unknown (for example after a server restart).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub suspended_since_unix_ms: Option<u64>,
    /// When the transcript was last written (Unix milliseconds).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub transcript_modified_unix_ms: Option<u64>,
    /// The server's clock when it answered, so a client can turn the times
    /// above into ages without trusting its own clock.
    pub server_now_unix_ms: u64,
    /// The messages, oldest first, newest last.
    pub entries: Vec<AgentHistoryEntry>,
    /// Older messages exist before the first entry.
    #[serde(default, skip_serializing_if = "super::is_false")]
    pub more_before: bool,
    /// The history came from herdr's backup copy of the transcript (the
    /// agent's own file is gone).
    #[serde(default, skip_serializing_if = "super::is_false")]
    pub from_backup: bool,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unknown_roles_and_kinds_fall_back() {
        let role: AgentHistoryRole = serde_json::from_str("\"system\"").unwrap();
        assert_eq!(role, AgentHistoryRole::Unknown);
        let kind: AgentHistoryToolKind = serde_json::from_str("\"delete\"").unwrap();
        assert_eq!(kind, AgentHistoryToolKind::Unknown);
    }

    #[test]
    fn optional_fields_are_omitted_and_defaulted() {
        let entry = AgentHistoryEntry {
            role: AgentHistoryRole::User,
            text: "hi".into(),
            text_truncated: false,
            at_unix_ms: None,
            tools: Vec::new(),
        };
        let json = serde_json::to_value(&entry).unwrap();
        assert_eq!(json, serde_json::json!({ "role": "user", "text": "hi" }));
        let back: AgentHistoryEntry = serde_json::from_value(json).unwrap();
        assert_eq!(back, entry);
        let params: AgentHistoryParams = serde_json::from_str(r#"{"target":"w1:p2"}"#).unwrap();
        assert_eq!(params.limit, None);
    }
}
