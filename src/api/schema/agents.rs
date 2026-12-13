use std::collections::HashMap;

use serde::{Deserialize, Serialize};

use super::common::{AgentStatus, ReadFormat, ReadSource};
use crate::cli::agent::bindings;
use crate::cli::projection::{cli_params, Field};

cli_params! {
    #[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
    pub struct AgentReadParams => AgentReadProjection {
        pub target: String => Field::new(String::new()).input(bindings::target()),
        pub source: ReadSource => Field::new(ReadSource::Recent).input(bindings::source()),
        #[serde(default, skip_serializing_if = "Option::is_none")]
        pub lines: Option<u32> => Field::new(None).input(bindings::lines()),
        #[serde(default)]
        pub format: ReadFormat => Field::new(ReadFormat::Text)
            .input(bindings::format()).input(bindings::ansi()),
        #[serde(default = "super::common::default_true")]
        pub strip_ansi: bool => Field::new(true),
    }
}

cli_params! {
    #[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
    pub struct AgentSendKeysParams => AgentSendKeysProjection {
        pub target: String => Field::new(String::new()).input(bindings::target()),
        pub keys: Vec<String> => Field::new(Vec::new()).input(bindings::keys()),
    }
}

cli_params! {
    #[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
    pub struct AgentWaitParams => AgentWaitProjection {
        pub target: String => Field::new(String::new()).input(bindings::target()),
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        pub until: Vec<AgentStatus> => Field::new(Vec::new()).input(bindings::until()
            .help("State to match; repeat for more than one state")),
        #[serde(default, skip_serializing_if = "Option::is_none")]
        pub timeout_ms: Option<u64> => Field::new(None).input(bindings::timeout()
            .help("Fail after this many milliseconds")),
    }
}

cli_params! {
    #[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
    pub struct AgentPromptWaitOptions => AgentPromptWaitProjection {
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        pub until: Vec<AgentStatus> => Field::new(Vec::new()).input(bindings::until()
            .help("State to match after --wait; repeat for more than one state")),
        #[serde(default, skip_serializing_if = "Option::is_none")]
        pub timeout_ms: Option<u64> => Field::new(None).input(bindings::timeout()
            .help("Fail after this many milliseconds")),
        #[serde(skip)]
        #[schemars(skip)]
        pub(crate) submission_deadline: Option<std::time::Instant> => Field::new(None::<std::time::Instant>),
    }
}

cli_params! {
    #[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
    pub struct AgentRenameParams => AgentRenameProjection {
        pub target: String => Field::new(String::new()).input(bindings::target()),
        #[serde(default, skip_serializing_if = "Option::is_none")]
        pub name: Option<String> => Field::new(None)
            .input(bindings::rename_name()).input(bindings::clear_name()),
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
pub struct AgentViewSetParams {
    pub source: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub filter: Option<AgentViewFilter>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub sort: Vec<AgentViewSort>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema, Default)]
pub struct AgentViewClearParams {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum AgentViewFilter {
    All {
        filters: Vec<AgentViewFilter>,
    },
    Any {
        filters: Vec<AgentViewFilter>,
    },
    Not {
        filter: Box<AgentViewFilter>,
    },
    Eq {
        field: AgentViewField,
        value: AgentViewValue,
    },
    In {
        field: AgentViewField,
        values: Vec<AgentViewValue>,
    },
    Exists {
        field: AgentViewField,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(untagged)]
pub enum AgentViewField {
    Builtin(AgentViewBuiltinField),
    Token { token: String },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum AgentViewBuiltinField {
    Status,
    WorkspaceId,
    TabId,
    PaneId,
    Agent,
    Seen,
    StateChangeSeq,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(untagged)]
pub enum AgentViewValue {
    String(String),
    Bool(bool),
    Number(u64),
    Context { context: AgentViewContext },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum AgentViewContext {
    CurrentWorkspaceId,
    CurrentTabId,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
pub struct AgentViewSort {
    pub field: AgentViewSortField,
    #[serde(default)]
    pub order: AgentViewSortOrder,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(untagged)]
pub enum AgentViewSortField {
    Builtin(AgentViewBuiltinSortField),
    Token { token: String },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum AgentViewBuiltinSortField {
    WorkspaceOrder,
    TabOrder,
    PaneOrder,
    Attention,
    Status,
    Agent,
    Seen,
    StateChangeSeq,
}

#[derive(
    Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema, Default,
)]
#[serde(rename_all = "snake_case")]
pub enum AgentViewSortOrder {
    #[default]
    Asc,
    Desc,
}

cli_params! {
    #[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
    pub struct AgentStartParams => AgentStartProjection {
        pub name: String => Field::new(String::new()).input(bindings::text_position("name", "NAME", 0)),
        pub kind: String => Field::new(String::new()).input(bindings::kind()),
        pub pane_id: String => Field::new(String::new()).input(bindings::pane()),
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        pub args: Vec<String> => Field::new(Vec::new()).input(bindings::agent_args()),
        /// Startup timeout in milliseconds. Values must be greater than 3000 and at most 300000.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        pub timeout_ms: Option<u64> => Field::new(None).input(bindings::timeout()
            .help("Wait for interactive readiness (default: 30000; max: 300000)")),
    }
}

/// Ask a live agent to exit gracefully while its pane keeps the native
/// session reference; `target` is a live agent name or the hosting pane id.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
pub struct AgentSuspendParams {
    pub target: String,
}

/// Relaunch a suspended agent in its own pane from the stored session
/// reference; `target` is the pane id or the name saved when it was suspended.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
pub struct AgentActivateParams {
    pub target: String,
}

/// Exit an idle live agent gracefully and relaunch it in the same pane with
/// its native resume command; `target` is a live agent name or the hosting
/// pane id.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
pub struct AgentRestartParams {
    pub target: String,
}

/// A finished native transcript backup pass, as reported by
/// `agent.transcripts`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
pub struct AgentTranscriptBackupPass {
    /// When the pass finished, in seconds since the Unix epoch.
    pub finished_unix: u64,
    pub duration_ms: u64,
    /// Sessions whose transcript or side data was copied.
    pub updated: u64,
    /// Sessions whose backup already matched.
    pub unchanged: u64,
    /// Sessions without a native transcript, or whose agent has none.
    pub skipped: u64,
    pub failed: u64,
}

cli_params! {
    #[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
    pub struct AgentPromptParams => AgentPromptProjection {
        pub target: String => Field::new(String::new()).input(bindings::target()),
        pub text: String => Field::new(String::new()).input(bindings::text_position("text", "TEXT", 1).verbatim()),
        #[serde(default, skip_serializing_if = "Option::is_none")]
        pub wait: Option<AgentPromptWaitOptions> => Field::new(None).input(bindings::wait_presence()),
        /// Fork: refuse with `user_typing` (nothing typed) while the user typed
        /// into the pane in the last few seconds or has an unsent draft in the
        /// agent's input box. For Claude Code and Codex it fails closed: when
        /// the input box is not on screen (a dialog, a permission prompt, a
        /// menu) it refuses with `input_box_absent`. Set by automatic callers
        /// (agent messages); a user's own `agent prompt` leaves it off. Guarded
        /// or not, an agent whose own status report (OSC 7501) reads blocked is
        /// refused with `agent_blocked`.
        #[serde(default, skip_serializing_if = "super::is_false")]
        pub guard_user_typing: bool => Field::new(false),
    }
}

/// Fork: an agent's voice mode, read from its screen (detection signal
/// `voice`). Absent while voice mode is off.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum AgentVoiceMode {
    /// A voice session with the microphone open.
    Live,
    /// A voice session with the microphone muted.
    Muted,
    /// A mode this client does not know.
    #[serde(other)]
    Unknown,
}

impl AgentVoiceMode {
    /// The API value of a detected voice mode; `None` while it is off.
    pub fn from_detected(voice: crate::detect::AgentVoice) -> Option<Self> {
        match voice {
            crate::detect::AgentVoice::Off => None,
            crate::detect::AgentVoice::Live => Some(Self::Live),
            crate::detect::AgentVoice::Muted => Some(Self::Muted),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
pub struct AgentInfo {
    pub terminal_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub terminal_title: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub terminal_title_stripped: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub display_agent: Option<String>,
    pub agent_status: AgentStatus,
    #[serde(default, skip_serializing_if = "super::is_false")]
    pub screen_detection_skipped: bool,
    #[serde(default, skip_serializing_if = "HashMap::is_empty")]
    pub state_labels: HashMap<String, String>,
    #[serde(default, skip_serializing_if = "HashMap::is_empty")]
    #[schemars(schema_with = "super::common::metadata_token_values_schema")]
    pub tokens: HashMap<String, String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub agent_session: Option<AgentSessionInfo>,
    pub workspace_id: String,
    pub tab_id: String,
    pub pane_id: String,
    pub focused: bool,
    #[serde(default, skip_serializing_if = "super::is_false")]
    pub launch_pending: bool,
    #[serde(default, skip_serializing_if = "super::is_false")]
    pub interactive_ready: bool,
    #[serde(default)]
    pub state_change_seq: u64,
    /// Claude Code subagents running under this agent (`pane.report_subagent`),
    /// background ones included, whatever its status; absent when none or
    /// while suspended.
    #[serde(default, skip_serializing_if = "super::is_zero")]
    pub subagents: u32,
    /// Fork (autosuspend): the agent's other background tasks in flight
    /// (shells, monitors, workflows, session crons), from its Stop hook's
    /// last snapshot (Claude integration v16); absent when none or while
    /// suspended. Suspend and restart refuse while it is not zero.
    #[serde(default, skip_serializing_if = "super::is_zero")]
    pub background_tasks: u32,
    /// Fork (autosuspend): herdr suspended it for idling
    /// (`[agents.autosuspend]`); a message to it wakes it. Absent when false.
    #[serde(default, skip_serializing_if = "super::is_false")]
    pub auto_suspended: bool,
    /// Fork: the agent's voice mode (`live`, `muted`), read from its screen;
    /// absent while voice mode is off. Automatic typing (agent messages,
    /// coordinator wake-ups) waits while it is present.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub voice: Option<AgentVoiceMode>,
    /// Fork: how full the agent's context window is, read from its session
    /// file (Claude Code, Codex); absent while unknown.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub context: Option<AgentContextInfo>,
    /// Fork: since when (Unix seconds) the agent has been waiting on its
    /// user: its screen reads blocked, or herdr holds agent messages for it
    /// because its own status report reads blocked or its input box is not
    /// on screen. Absent otherwise.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub blocked_since: Option<u64>,
    /// Fork: the agent runs on another machine behind a remote-shell
    /// client (`ssh host claude`); herdr sees only the client process, so
    /// suspend, restart, resume, handoff and quiet messages are refused for
    /// it. Absent for a local agent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub remote_agent: Option<AgentRemoteInfo>,
    /// Fork (timers): how many loops, crons, one-shot wakes and waits the
    /// agent has, and its soonest fire (details: `agents.timers`). Absent
    /// when it has none or while it is suspended.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub timers: Option<super::timers::AgentTimersSummary>,
    /// The current idle transition completed work, independently of who has viewed it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub completion_seq: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cwd: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub foreground_cwd: Option<String>,
    pub revision: u64,
}

/// Fork: an agent's context use (`AgentInfo.context`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
pub struct AgentContextInfo {
    /// Tokens in the context after the agent's last request.
    pub used_tokens: u64,
    /// The context window in tokens (stated by the session file, else
    /// `[agents] context_window`, else inferred from the model and usage).
    pub window_tokens: u64,
    /// Whole percent of the window in use, at most 100.
    pub percent: u8,
}

/// Fork: where a remote agent runs (`AgentInfo.remote_agent`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
pub struct AgentRemoteInfo {
    /// The local client in front: `ssh`, `mosh` or `et`.
    pub client: String,
    /// How the agent was identified: `client_command` (the client's remote
    /// command runs it) or `program_status` (its own OSC 7501 status
    /// reports, which anything on the other side can print).
    pub via: String,
}

impl AgentRemoteInfo {
    pub fn from_origin(origin: crate::detect::remote::RemoteOrigin) -> Self {
        Self {
            client: origin.client.label().to_string(),
            via: origin.via.label().to_string(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
pub struct AgentSessionInfo {
    pub source: String,
    pub agent: String,
    pub kind: crate::agent_resume::AgentSessionRefKind,
    pub value: String,
}
