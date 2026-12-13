//! Fork (timers): agents' schedules and waits.
//!
//! What the Claude hook asset reports (`pane.report_timers` from
//! PostToolUse of CronCreate, CronList, CronDelete and ScheduleWakeup, and
//! the session crons and background task details on `pane.report_subagent`)
//! and what herdr answers (`agents.timers`, the `AgentInfo.timers` summary
//! and the `endpoint.agent-timers.v1` push). Runtime facts only: never
//! persisted, cleared with the agent's background task set.

use serde::{Deserialize, Serialize};

pub mod error_code {
    pub const INVALID_TIMER_REPORT: &str = "invalid_timer_report";
}

/// One session cron from a Stop or SubagentStop hook's `session_crons`
/// (`pane.report_subagent` `crons`): CronCreate jobs, `/loop` intervals and
/// ScheduleWakeup one-shots (`loop: true`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
pub struct SessionCronReport {
    pub id: String,
    /// The cron expression (five fields, the agent's local time).
    #[serde(default)]
    pub schedule: String,
    #[serde(default)]
    pub recurring: bool,
    /// The prompt it runs (the hook caps it at 200 characters).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub prompt: Option<String>,
    /// Claude's `loop` flag (a ScheduleWakeup one-shot of a self-paced
    /// `/loop`).
    #[serde(default, rename = "loop", skip_serializing_if = "super::is_false")]
    pub is_loop: bool,
}

/// One background task's details from a Stop or SubagentStop hook's
/// `background_tasks` (`pane.report_subagent` `task_details`): a shell, a
/// monitor, a workflow or another type; subagents are not listed here.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
pub struct BackgroundTaskReport {
    pub id: String,
    /// Claude's task type (`shell`, `monitor`, `workflow`, ...).
    #[serde(default, rename = "type", skip_serializing_if = "Option::is_none")]
    pub kind: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    /// The command it runs (capped at 200 characters).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub command: Option<String>,
}

/// What a `pane.report_timers` reports (the tool whose PostToolUse ran).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum TimerReportEvent {
    /// CronCreate: one job (`jobs[0]`) with its exact next fire.
    Created,
    /// CronList: every job of the session, replacing the list.
    Listed,
    /// CronDelete: the job `id` is gone.
    Deleted,
    /// ScheduleWakeup: a one-shot at `wake.scheduled_for_ms` (Claude names
    /// no id; herdr matches it to the session cron the next report lists).
    Wakeup,
}

/// A cron job from CronCreate's or CronList's tool response.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
pub struct TimerJobReport {
    pub id: String,
    /// The cron expression (CronCreate's input, CronList's `cron`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cron: Option<String>,
    /// Claude's `humanSchedule` ("Every 30 minutes").
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub human: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub prompt: Option<String>,
    /// Absent means one-shot (CronList leaves `recurring` out for those).
    #[serde(default, skip_serializing_if = "super::is_false")]
    pub recurring: bool,
    /// Claude's `nextFireAt`, Unix milliseconds.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub next_fire_at_ms: Option<u64>,
}

/// A ScheduleWakeup call: its `scheduledFor` and its input's prompt and
/// reason.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
pub struct TimerWakeReport {
    pub scheduled_for_ms: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub prompt: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
}

/// `pane.report_timers`: a Claude scheduling tool ran in the pane's agent
/// (its PostToolUse hook, Claude integration v18).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
pub struct PaneReportTimersParams {
    pub pane_id: String,
    pub agent: String,
    pub event: TimerReportEvent,
    /// `created`: the new job; `listed`: every job.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub jobs: Vec<TimerJobReport>,
    /// `deleted`: the job's id.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id: Option<String>,
    /// `wakeup`: the one-shot.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub wake: Option<TimerWakeReport>,
}

/// `agents.timers`: one agent's or one tab's (`target`: a pane id, agent
/// name, tab id or tab label), else every agent with a schedule or a wait.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
pub struct AgentsTimersParams {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target: Option<String>,
}

/// A scheduled entry's kind: an interval loop (`/loop 10m`, any every-N
/// minutes or hours cron), another recurring cron expression, or a one-shot
/// wake (ScheduleWakeup, a one-shot CronCreate).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum AgentTimerKind {
    Loop,
    Cron,
    Wake,
    /// A kind this client does not know.
    #[serde(other)]
    Unknown,
}

/// One scheduled entry of an agent.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
pub struct AgentTimerCron {
    /// Claude's job id; absent for a wake herdr saw scheduled but no list
    /// has named yet.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id: Option<String>,
    pub kind: AgentTimerKind,
    /// The cron expression (the agent's local time); empty when unknown.
    #[serde(default)]
    pub schedule: String,
    /// A readable schedule: Claude's own when it said one, else herdr's
    /// ("every 30m", "daily 09:00").
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub human: Option<String>,
    /// When it fires next, Unix milliseconds; absent when unknown. A
    /// one-shot that is due and has not run yet keeps its past time.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub next_fire_at_ms: Option<u64>,
    /// `next_fire_at_ms` was computed from the expression in the server's
    /// local time, not reported by Claude (Claude jitters recurring jobs by
    /// up to a few minutes). Absent when exact.
    #[serde(default, skip_serializing_if = "super::is_false")]
    pub approx: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub prompt: Option<String>,
    /// ScheduleWakeup's reason.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
}

/// One thing an agent waits on: a background task (shell, monitor,
/// workflow, ...) or a subagent waiting on its own background task.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
pub struct AgentTimerWait {
    pub id: String,
    /// Claude's task type (`shell`, `monitor`, `workflow`, ...) or
    /// `subagent`; `task` when Claude named none.
    pub kind: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub command: Option<String>,
    /// When herdr first saw it, Unix milliseconds.
    pub since_ms: u64,
}

/// `agents.timers`: one agent's schedules and waits.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
pub struct AgentTimersInfo {
    pub pane_id: String,
    pub tab_id: String,
    pub workspace_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    /// The tab's label and its group's, as the sidebar shows them.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tab_label: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub group_label: Option<String>,
    /// Soonest first; entries without a time last.
    #[serde(default)]
    pub schedules: Vec<AgentTimerCron>,
    /// Oldest first.
    #[serde(default)]
    pub waits: Vec<AgentTimerWait>,
}

/// `AgentInfo.timers`: counts and the soonest fire, for lists.
#[derive(
    Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema,
)]
pub struct AgentTimersSummary {
    #[serde(default, skip_serializing_if = "super::is_zero")]
    pub loops: u32,
    #[serde(default, skip_serializing_if = "super::is_zero")]
    pub crons: u32,
    #[serde(default, skip_serializing_if = "super::is_zero")]
    pub wakes: u32,
    #[serde(default, skip_serializing_if = "super::is_zero")]
    pub waits: u32,
    /// The soonest next fire, Unix milliseconds.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub next_fire_at_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "super::is_false")]
    pub next_fire_approx: bool,
}

impl AgentTimersSummary {
    pub fn is_empty(&self) -> bool {
        self.loops == 0 && self.crons == 0 && self.wakes == 0 && self.waits == 0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reports_parse_the_hook_shapes_and_unknown_kinds_decode() {
        let cron: SessionCronReport = serde_json::from_str(
            r#"{"id":"9d6441d2","schedule":"6 15 * * *","recurring":false,"prompt":"look at lane R","loop":true}"#,
        )
        .unwrap();
        assert!(cron.is_loop);
        assert!(!cron.recurring);
        let task: BackgroundTaskReport = serde_json::from_str(
            r#"{"id":"bz9","type":"shell","description":"sleep 200","command":"sleep 200","status":"running"}"#,
        )
        .unwrap();
        assert_eq!(task.kind.as_deref(), Some("shell"));
        let kind: AgentTimerKind = serde_json::from_str(r#""interval""#).unwrap();
        assert_eq!(kind, AgentTimerKind::Unknown);
        let summary = AgentTimersSummary::default();
        assert!(summary.is_empty());
        assert_eq!(serde_json::to_string(&summary).unwrap(), "{}");
    }
}
