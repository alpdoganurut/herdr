//! Agent directory change (fork): move a live Claude Code session to another
//! working directory of this machine with its own `/cd` (`agent.change_dir`).
//!
//! Every field past `target` and `cwd` is optional, so an older client's
//! request still parses.

use serde::{Deserialize, Serialize};

/// The `agent.change_dir` method name.
// Fork: the wire name; fork_method_constants_match_the_operations_table
// checks it against the operations table in src/api/schema.rs.
#[allow(dead_code)]
pub mod method {
    pub const CHANGE_DIR: &str = "agent.change_dir";
}

/// Move the idle Claude Code agent hosted by `target` (a pane id or an agent
/// name) to the existing directory `cwd`: herdr types `/cd <cwd>` into its
/// prompt and, once Claude confirms, records the new directory for the
/// pane. Without `caller_pane` the caller is the user; an agent names its
/// own pane and is checked like `agents.restart`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
pub struct AgentChangeDirParams {
    pub target: String,
    /// An absolute path to an existing directory on the server's machine.
    pub cwd: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub caller_pane: Option<String>,
}
