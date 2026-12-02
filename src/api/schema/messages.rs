//! External message sources (fork): a local program the user registered
//! in `[[messages.sources]]` (not a herdr pane) messages agents as itself
//! (`messages.send_external`), asks what became of a message
//! (`messages.status`) and shows the user a card (`messages.notify_external`).
//!
//! Every call names the source and presents its token; the server checks
//! both against the config and the token file, refuses callers that run
//! inside a herdr pane, and labels everything with the source's name as an
//! external source, never as the user or an agent. Every field past the
//! required core is optional or defaulted, and the closed enums carry an
//! `Unknown` fallback, so an older client can read a newer server's reply.

use serde::{Deserialize, Serialize};

/// The method names.
// Fork: the wire names; fork_method_constants_match_the_operations_table
// checks them against the operations table in src/api/schema.rs.
#[allow(dead_code)]
pub mod method {
    pub const SEND_EXTERNAL: &str = "messages.send_external";
    pub const STATUS: &str = "messages.status";
    pub const NOTIFY_EXTERNAL: &str = "messages.notify_external";
}

/// The error codes these methods answer with.
pub mod error_code {
    /// No usable `[[messages.sources]]` entry has this name.
    pub const UNKNOWN_SOURCE: &str = "unknown_source";
    /// The token does not match the source's token file (or the file is
    /// missing, unreadable, empty or readable by others).
    pub const BAD_TOKEN: &str = "bad_token";
    /// The calling process runs inside a herdr pane (agents message with
    /// agents_send_message), or herdr cannot tell where it runs.
    pub const FROM_PANE: &str = "from_pane";
    /// `to` is not in the source's `targets`.
    pub const TARGET_NOT_ALLOWED: &str = "target_not_allowed";
    /// An allowed target names no running agent now.
    pub const TARGET_MISSING: &str = "target_missing";
    /// A `role:<role>` target matches several allowed agents.
    pub const TARGET_AMBIGUOUS: &str = "target_ambiguous";
    /// The target agent is suspended (by its user or for idling): an
    /// external message never wakes it; show a card instead.
    pub const TARGET_SUSPENDED: &str = "target_suspended";
    /// The target does not read herdr messages by id; external text is
    /// never pasted into an agent's input.
    pub const NO_MESSAGE_READER: &str = "no_message_reader";
    /// `quiet` to an agent that does not take quiet messages (Claude only).
    pub const QUIET_UNSUPPORTED: &str = "quiet_unsupported";
    /// The source's budget (messages and cards per 10 minutes), or the
    /// card limits; the message says when to retry.
    pub const RATE_LIMITED: &str = "rate_limited";
    /// The text, the data or the whole envelope is over its cap.
    pub const TOO_LARGE: &str = "too_large";
    /// The source already has [`super::MAX_SOURCE_BACKLOG`] messages
    /// waiting (queued or stored); retry once some are delivered.
    pub const SOURCE_BACKLOG: &str = "source_backlog";
    /// herdr's queue or the agent's quiet store is full.
    pub const QUEUE_FULL: &str = "queue_full";
    /// A required field is empty.
    pub const INVALID_PARAMS: &str = "invalid_params";
    /// `messages.status`: no message with this id from this source.
    pub const NOT_FOUND: &str = "not_found";
}

/// The longest text (bytes).
pub const MAX_TEXT_BYTES: usize = 2 * 1024;
/// The longest data (bytes).
pub const MAX_DATA_BYTES: usize = 4 * 1024;
/// The longest whole envelope (header, text, data, footer) after cleaning:
/// every reader shows it uncut (agents_messages answers at most 8 KiB, the
/// quiet hook 16 000 characters).
pub const MAX_ENVELOPE_BYTES: usize = 7_500;
/// Messages of one source waiting at once (queued or stored).
pub const MAX_SOURCE_BACKLOG: usize = 16;
/// `messages.status` calls per source per 10 minutes.
pub const STATUS_PER_10M: usize = 60;

/// The source's token, never printed.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema, Default)]
#[serde(transparent)]
pub struct SourceToken(pub String);

impl std::fmt::Debug for SourceToken {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("SourceToken(<redacted>)")
    }
}

/// `messages.send_external`: message an agent the source may reach.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema, Default)]
pub struct MessagesSendExternalParams {
    /// The source's `[[messages.sources]]` name.
    pub source: String,
    /// The contents of the source's token file.
    pub token: SourceToken,
    /// One entry of the source's `targets`, exactly as configured.
    pub to: String,
    /// The message (at most 2 KiB).
    pub text: String,
    /// Optional attached content (at most 4 KiB), shown quoted as
    /// untrusted data.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub data: Option<String>,
    /// Store it for the agent's next prompt instead of typing it in
    /// (Claude agents).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub quiet: bool,
}

/// `messages.status`: what became of a message this source sent.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema, Default)]
pub struct MessagesStatusParams {
    pub source: String,
    pub token: SourceToken,
    /// The id `messages.send_external` answered.
    pub id: String,
}

/// `messages.notify_external`: show the user a card from the source.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema, Default)]
pub struct MessagesNotifyExternalParams {
    pub source: String,
    pub token: SourceToken,
    /// One line, at most 80 characters after sanitizing; must not be empty.
    pub title: String,
    /// At most 3 lines and 280 characters after sanitizing.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub body: Option<String>,
    #[serde(default)]
    pub kind: super::agent_notices::AgentNoticeKind,
}

/// What `messages.send_external` did.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema, Default,
)]
#[serde(rename_all = "snake_case")]
pub enum ExternalMessageOutcome {
    /// Waiting for the agent (busy, its user typing, or being typed in);
    /// herdr types it in once it is free, within 2 h.
    #[default]
    Queued,
    /// Typed in now.
    Delivered,
    /// Stored for the agent's next prompt (quiet, or its tab is in
    /// do-not-disturb).
    Stored,
    #[serde(other)]
    Unknown,
}

/// Where a message stands (`messages.status`).
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema, Default,
)]
#[serde(rename_all = "snake_case")]
pub enum ExternalMessageState {
    #[default]
    Queued,
    Stored,
    Delivered,
    Expired,
    Failed,
    #[serde(other)]
    Unknown,
}

impl ExternalMessageOutcome {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Queued => "queued",
            Self::Delivered => "delivered",
            Self::Stored => "stored",
            Self::Unknown => "unknown",
        }
    }
}
