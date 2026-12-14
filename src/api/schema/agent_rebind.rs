//! Session binding (fork): bind a live Claude agent's pane to the session
//! its own process runs (`agent.rebind`), when herdr recorded another one.
//!
//! Every field past `target` is optional, so an older client's request
//! still parses.

use serde::{Deserialize, Serialize};

/// The `agent.rebind` method name.
// Fork: the wire name; fork_method_constants_match_the_operations_table
// checks it against the operations table in src/api/schema.rs.
#[allow(dead_code)]
pub mod method {
    pub const REBIND: &str = "agent.rebind";
}

/// Bind the live Claude agent hosted by `target` (a pane id or an agent
/// name) to `session`, or, without it, to the session its own foreground
/// Claude process runs: the session its command line names (`--resume`,
/// `--session-id`; else the pane's recorded one), advanced along that
/// session's transcript `continued-in` chain (a backgrounded or forked
/// conversation). One session id is bound to one pane: a session another
/// pane holds is taken only when that pane's own process names another
/// session (that pane is then re-bound to it) or with `force`; a session
/// parked in another pane is never taken. The user's (the CLI refuses it
/// from an agent's pane).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
pub struct AgentRebindParams {
    pub target: String,
    /// A Claude session id; absent: derived from the pane's own process.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session: Option<String>,
    /// Take the session from the pane holding it even when nothing shows
    /// that binding is wrong.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub force: bool,
}

/// What `agent.rebind` did.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
pub struct AgentRebindResult {
    pub pane_id: String,
    /// The session the pane named before (absent: none).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub from: Option<String>,
    /// The session the pane names now.
    pub session: String,
    /// False when the pane already named it.
    pub changed: bool,
    /// The panes the session was taken from (empty: no other pane held
    /// it).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub released: Vec<AgentRebindReleased>,
}

/// A pane `agent.rebind` took the session from.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
pub struct AgentRebindReleased {
    pub pane_id: String,
    /// The session that pane names now: the one its own process runs, when
    /// herdr could derive it and no other pane holds it (absent: none).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session: Option<String>,
}
