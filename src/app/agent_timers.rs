//! Fork (timers): agents' schedules and waits on the server.
//!
//! - `pane.report_timers` (the Claude hook asset's PostToolUse of
//!   CronCreate, CronList, CronDelete and ScheduleWakeup) updates the
//!   pane's [`crate::agent_timers::AgentTimers`]; the session crons and the
//!   task details arrive on `pane.report_subagent` (src/app/subagents.rs).
//! - `agents.timers` answers every agent with a schedule or a wait, or one
//!   target, with next fires computed now.
//! - `endpoint.agent-timers.v1` (src/server/headless/agent_timers.rs)
//!   pushes the same list to client shells when `agent_timers_view_rev`
//!   moves.
//!
//! The revision follows the sum of the terminals' timer generations
//! (`sync_agent_timers`): every report handler syncs after its change, and
//! so do the events after which a terminal may have dropped its timers on
//! its own (an agent that went away, a suspend, a new session). A sync is
//! one pass over the terminals reading one integer each, never on a render
//! path. A sync that saw a change also recomputes the next fires and the
//! deadline at which the soonest one passes; at the deadline the next fires
//! are recomputed and pushed again.

use std::time::{Duration, Instant};

use crate::api::schema::{
    AgentTimersInfo, AgentsTimersParams, EventKind, PaneReportTimersParams, ResponseResult,
    TimerReportEvent,
};
use crate::layout::PaneId;

use super::api::responses::{encode_error, encode_success};
use super::App;

/// Which agents `agents.timers` lists.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum TimersFilter {
    /// One pane, listed even without any.
    Pane(usize, PaneId),
    /// One tab's agents with timers.
    Tab(usize, usize),
}

impl TimersFilter {
    fn ws_idx(self) -> usize {
        match self {
            Self::Pane(ws_idx, _) | Self::Tab(ws_idx, _) => ws_idx,
        }
    }
}

impl App {
    pub(super) fn handle_pane_report_timers(
        &mut self,
        id: String,
        params: PaneReportTimersParams,
    ) -> String {
        let Some((ws_idx, pane_id)) = self.resolve_reported_pane(&params.pane_id) else {
            return encode_error(
                id,
                "pane_not_found",
                format!("pane {} not found", params.pane_id),
            );
        };
        let Some(agent) = crate::detect::parse_agent_label(params.agent.trim()) else {
            return encode_error(id, "invalid_agent", "unknown agent label");
        };
        let valid = |value: &str| {
            let value = value.trim();
            !value.is_empty() && value.len() <= crate::agent_timers::ID_MAX_LEN
        };
        let well_formed = match params.event {
            TimerReportEvent::Created => params.jobs.len() == 1,
            TimerReportEvent::Listed => true,
            TimerReportEvent::Deleted => params.id.as_deref().is_some_and(valid),
            TimerReportEvent::Wakeup => params.wake.is_some(),
        } && params.jobs.iter().all(|job| valid(&job.id));
        if !well_formed {
            return encode_error(
                id,
                crate::api::schema::timers::error_code::INVALID_TIMER_REPORT,
                "a timer report needs its job, id or wake",
            );
        }
        let Some(terminal_id) = self
            .state
            .workspaces
            .get(ws_idx)
            .and_then(|ws| ws.pane_state(pane_id))
            .map(|pane| pane.attached_terminal_id.clone())
        else {
            return encode_error(
                id,
                "pane_not_found",
                format!("pane {} not found", params.pane_id),
            );
        };
        if let Some(terminal) = self.state.terminals.get_mut(&terminal_id) {
            // A late report from an agent the pane no longer runs is dropped.
            if terminal.effective_known_agent() == Some(agent) {
                terminal.update_agent_timers(|timers| match params.event {
                    TimerReportEvent::Created => params
                        .jobs
                        .first()
                        .is_some_and(|job| timers.job_created(job)),
                    TimerReportEvent::Listed => timers.jobs_listed(&params.jobs),
                    TimerReportEvent::Deleted => params
                        .id
                        .as_deref()
                        .is_some_and(|job| timers.job_deleted(job.trim())),
                    TimerReportEvent::Wakeup => params.wake.as_ref().is_some_and(|wake| {
                        timers.wake_scheduled(wake, crate::agent_timers::unix_now_ms())
                    }),
                });
            }
        }
        self.sync_agent_timers();
        encode_success(id, ResponseResult::Ok {})
    }

    pub(super) fn handle_agents_timers(
        &mut self,
        id: String,
        params: AgentsTimersParams,
    ) -> String {
        // A passed deadline first (it pushes); a refresh that still moves a
        // published time pushes too, so clients never lag the answer.
        let now = Instant::now();
        if !self.handle_agent_timers_deadline(now) && self.refresh_agent_timers(now) {
            self.bump_agent_timers_view_rev();
        }
        let only = match params.target.as_deref().map(str::trim) {
            Some(target) if !target.is_empty() => match self.resolve_model_tab(target) {
                Ok(resolved) => Some(match resolved.pane_id {
                    Some(pane_id) => TimersFilter::Pane(resolved.ws_idx, pane_id),
                    None => TimersFilter::Tab(resolved.ws_idx, resolved.tab_idx),
                }),
                Err(err) => return encode_error(id, &err.code, err.message),
            },
            _ => None,
        };
        encode_success(
            id,
            ResponseResult::AgentTimers {
                agents: self.agent_timers_infos(only),
            },
        )
    }

    /// The agents with a schedule or a wait, in workspace and pane order,
    /// with the next fires of the last refresh: all, one tab's, or one pane
    /// (listed even without any).
    pub(crate) fn agent_timers_infos(&self, only: Option<TimersFilter>) -> Vec<AgentTimersInfo> {
        let mut infos = Vec::new();
        for (ws_idx, workspace) in self.state.workspaces.iter().enumerate() {
            if only.is_some_and(|filter| filter.ws_idx() != ws_idx) {
                continue;
            }
            for (tab_idx, tab) in workspace.tabs.iter().enumerate() {
                if matches!(only, Some(TimersFilter::Tab(_, target)) if target != tab_idx) {
                    continue;
                }
                for (pane_id, pane) in tab.panes.iter() {
                    let listed_alone =
                        matches!(only, Some(TimersFilter::Pane(_, target)) if target == *pane_id);
                    if matches!(only, Some(TimersFilter::Pane(..))) && !listed_alone {
                        continue;
                    }
                    let Some(terminal) = self.state.terminals.get(&pane.attached_terminal_id)
                    else {
                        continue;
                    };
                    if !listed_alone && terminal.agent_timers_summary().is_none() {
                        continue;
                    }
                    let (Some(public_pane), Some(tab_id)) = (
                        self.public_pane_id(ws_idx, *pane_id),
                        self.public_tab_id(ws_idx, tab_idx),
                    ) else {
                        continue;
                    };
                    infos.push(AgentTimersInfo {
                        pane_id: public_pane,
                        tab_id,
                        workspace_id: workspace.id.clone(),
                        name: terminal.agent_name.clone(),
                        tab_label: Some(self.tab_label(ws_idx, tab_idx))
                            .filter(|label| !label.is_empty()),
                        group_label: Some(self.group_label(ws_idx))
                            .filter(|label| !label.is_empty()),
                        schedules: terminal.agent_timer_crons(),
                        waits: terminal.agent_timer_waits(),
                    });
                }
            }
        }
        infos
    }

    /// The terminal and its persisted session id of a reported pane (before
    /// a session report).
    pub(super) fn reported_pane_session(
        &mut self,
        reported: &str,
    ) -> Option<(crate::terminal::TerminalId, Option<String>)> {
        let (ws_idx, pane_id) = self.resolve_reported_pane(reported)?;
        let terminal_id = self
            .state
            .workspaces
            .get(ws_idx)?
            .pane_state(pane_id)?
            .attached_terminal_id
            .clone();
        let session = self
            .state
            .terminals
            .get(&terminal_id)?
            .persistable_agent_session()
            .map(|session| session.session_ref.value);
        Some((terminal_id, session))
    }

    /// After a session report: when the pane's session changed to another
    /// one, its schedules go; then the push follows.
    pub(super) fn clear_timers_after_session_change(
        &mut self,
        before: Option<(crate::terminal::TerminalId, Option<String>)>,
    ) {
        if let Some((terminal_id, Some(before))) = before {
            if let Some(terminal) = self.state.terminals.get_mut(&terminal_id) {
                let after = terminal
                    .persistable_agent_session()
                    .map(|session| session.session_ref.value);
                if after.is_some_and(|after| after != before) {
                    terminal.update_agent_timers(|timers| timers.clear_schedules());
                }
            }
        }
        self.sync_agent_timers();
    }

    /// Follow the terminals' timer generations: on a change, recompute the
    /// next fires and bump the push revision. Returns whether it changed.
    pub(crate) fn sync_agent_timers(&mut self) -> bool {
        let sum = self.state.terminals.values().fold(0u64, |sum, terminal| {
            sum.wrapping_add(terminal.agent_timers_generation())
        });
        if sum == self.state.agent_timers_generation_sum {
            return false;
        }
        self.state.agent_timers_generation_sum = sum;
        self.refresh_agent_timers(Instant::now());
        self.bump_agent_timers_view_rev();
        true
    }

    /// Recompute every agent's next fires and the deadline of the soonest
    /// one ahead. Returns whether a published time changed.
    fn refresh_agent_timers(&mut self, now: Instant) -> bool {
        let now_ms = crate::agent_timers::unix_now_ms();
        let offset = crate::agent_timers::local_offset_secs();
        let mut ahead: Option<u64> = None;
        let mut changed = false;
        for terminal in self.state.terminals.values_mut() {
            let (next, moved) = terminal.refresh_agent_timers(now_ms, offset);
            changed |= moved;
            if let Some(at) = next {
                ahead = Some(ahead.map_or(at, |best| best.min(at)));
            }
        }
        // One second past the fire, so the next pass sees it passed.
        self.state.agent_timers_deadline = ahead.map(|at| {
            now + Duration::from_millis(at.saturating_sub(now_ms)) + Duration::from_secs(1)
        });
        changed
    }

    fn bump_agent_timers_view_rev(&mut self) {
        self.state.agent_timers_view_rev = self.state.agent_timers_view_rev.wrapping_add(1).max(1);
        self.render_dirty.request_generic();
    }

    /// The soonest listed fire passed: recompute and push. Returns whether
    /// it did.
    pub(crate) fn handle_agent_timers_deadline(&mut self, now: Instant) -> bool {
        if self
            .state
            .agent_timers_deadline
            .is_none_or(|deadline| now < deadline)
        {
            return false;
        }
        self.refresh_agent_timers(now);
        self.bump_agent_timers_view_rev();
        true
    }

    /// Events after which the pushed list may be stale: moves and closes
    /// change public ids (once anything was pushed); an agent that went
    /// away or was suspended dropped its timers inside its terminal.
    pub(crate) fn note_agent_timers_event(&mut self, event: &EventKind) {
        match event {
            EventKind::PaneMoved
            | EventKind::PaneClosed
            | EventKind::PaneExited
            | EventKind::TabMoved
            | EventKind::TabClosed
            | EventKind::WorkspaceMoved
            | EventKind::WorkspaceClosed => {
                if !self.sync_agent_timers() && self.state.agent_timers_view_rev > 0 {
                    self.bump_agent_timers_view_rev();
                }
            }
            EventKind::PaneAgentStatusChanged | EventKind::PaneAgentDetected => {
                self.sync_agent_timers();
            }
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::api::schema::{
        AgentTimerKind, Method, PaneReportSubagentParams, Request, SessionCronReport, SubagentEvent,
    };
    use crate::config::Config;
    use crate::detect::{Agent, AgentState};
    use crate::workspace::Workspace;

    fn app() -> App {
        let (_api_tx, api_rx) = tokio::sync::mpsc::unbounded_channel();
        let mut app = App::new(
            &Config::default(),
            crate::app::AppPolicy::TEST,
            None,
            api_rx,
            crate::api::EventHub::default(),
        );
        app.state.workspaces = vec![Workspace::test_new("timers")];
        app.state.active = Some(0);
        app.state.selected = 0;
        app.state.ensure_test_terminals();
        let pane = app.state.workspaces[0].tabs[0].root_pane;
        let terminal_id = app.state.workspaces[0]
            .pane_state(pane)
            .unwrap()
            .attached_terminal_id
            .clone();
        app.state
            .terminals
            .get_mut(&terminal_id)
            .unwrap()
            .set_detected_state(Some(Agent::Claude), AgentState::Working);
        app
    }

    fn pane_id(app: &App) -> String {
        let pane = app.state.workspaces[0].tabs[0].root_pane;
        app.public_pane_id(0, pane).unwrap()
    }

    fn terminal(app: &mut App) -> &mut crate::terminal::TerminalState {
        let pane = app.state.workspaces[0].tabs[0].root_pane;
        let terminal_id = app.state.workspaces[0]
            .pane_state(pane)
            .unwrap()
            .attached_terminal_id
            .clone();
        app.state.terminals.get_mut(&terminal_id).unwrap()
    }

    fn timers_report(app: &mut App, params: serde_json::Value) -> String {
        let mut params = params;
        params["pane_id"] = serde_json::Value::String(pane_id(app));
        params["agent"] = "claude".into();
        let request: Request = serde_json::from_value(serde_json::json!({
            "id": "t",
            "method": "pane.report_timers",
            "params": params,
        }))
        .unwrap();
        app.handle_api_request(request)
    }

    fn snapshot(app: &mut App, tasks: &[&str], crons: Vec<SessionCronReport>) -> String {
        let pane_id = pane_id(app);
        app.handle_api_request(Request {
            id: "s".into(),
            method: Method::PaneReportSubagent(PaneReportSubagentParams {
                pane_id,
                agent: "claude".into(),
                event: SubagentEvent::Snapshot,
                subagent_id: String::new(),
                subagent_ids: Vec::new(),
                background_task_ids: Some(tasks.iter().map(|id| id.to_string()).collect()),
                waiting_on: None,
                description: None,
                crons: Some(crons),
                task_details: Some(vec![crate::api::schema::BackgroundTaskReport {
                    id: "bz9".into(),
                    kind: Some("shell".into()),
                    description: Some("cargo nextest run lane_r".into()),
                    command: Some("cargo nextest run lane_r".into()),
                }]),
            }),
        })
    }

    fn timers(app: &mut App) -> serde_json::Value {
        let response = app.handle_api_request(Request {
            id: "q".into(),
            method: Method::AgentsTimers(AgentsTimersParams::default()),
        });
        serde_json::from_str(&response).unwrap()
    }

    #[test]
    fn reports_list_the_agent_and_the_revision_follows_them() {
        let mut app = app();
        assert_eq!(app.state.agent_timers_view_rev, 0);
        assert_eq!(timers(&mut app)["result"]["agents"], serde_json::json!([]));
        let soon = crate::agent_timers::unix_now_ms() + 10 * 60_000;
        let response = timers_report(
            &mut app,
            serde_json::json!({"event": "created", "jobs": [{
                "id": "ca70578d", "cron": "*/30 * * * *", "human": "Every 30 minutes",
                "prompt": "check build status", "recurring": true, "next_fire_at_ms": soon,
            }]}),
        );
        assert!(!response.contains("error"), "{response}");
        let rev = app.state.agent_timers_view_rev;
        assert!(rev > 0, "clients hear of it");
        assert!(app.state.agent_timers_deadline.is_some());
        let json = timers(&mut app);
        let agent = &json["result"]["agents"][0];
        assert_eq!(agent["pane_id"], pane_id(&app));
        assert_eq!(agent["schedules"][0]["kind"], "loop");
        assert_eq!(agent["schedules"][0]["next_fire_at_ms"], soon);
        assert!(agent["schedules"][0].get("approx").is_none(), "exact");
        // The summary on the agent's info.
        let pane = app.state.workspaces[0].tabs[0].root_pane;
        let info = serde_json::to_value(app.agent_info(0, pane).unwrap()).unwrap();
        assert_eq!(info["timers"]["loops"], 1);
        assert_eq!(info["timers"]["next_fire_at_ms"], soon);
        // A wake, then the Stop's list (with a shell): the wake is named.
        let wake = soon + 20 * 60_000;
        timers_report(
            &mut app,
            serde_json::json!({"event": "wakeup", "wake": {
                "scheduled_for_ms": wake, "prompt": "look at lane R", "reason": "check lane R merge",
            }}),
        );
        let offset = crate::agent_timers::local_offset_secs();
        let minutes = ((wake / 1000) as i64 + offset).rem_euclid(86_400) / 60;
        let response = snapshot(
            &mut app,
            &["bz9", "cron:ca70578d", "cron:9d64"],
            vec![
                SessionCronReport {
                    id: "ca70578d".into(),
                    schedule: "*/30 * * * *".into(),
                    recurring: true,
                    prompt: Some("check build status".into()),
                    is_loop: false,
                },
                SessionCronReport {
                    id: "9d64".into(),
                    schedule: format!("{} {} * * *", minutes % 60, minutes / 60),
                    recurring: false,
                    prompt: Some("look at lane R".into()),
                    is_loop: true,
                },
            ],
        );
        assert!(!response.contains("error"), "{response}");
        let json = timers(&mut app);
        let agent = &json["result"]["agents"][0];
        assert_eq!(agent["schedules"][1]["id"], "9d64");
        assert_eq!(agent["schedules"][1]["kind"], "wake");
        assert_eq!(agent["schedules"][1]["reason"], "check lane R merge");
        assert_eq!(agent["schedules"][1]["next_fire_at_ms"], wake);
        assert_eq!(agent["waits"][0]["id"], "bz9");
        assert_eq!(agent["waits"][0]["kind"], "shell");
        assert_eq!(agent["waits"][0]["command"], "cargo nextest run lane_r");
        assert!(agent["waits"][0]["since_ms"].as_u64().unwrap() > 0);
        // A delete drops it; a bad report is refused.
        timers_report(
            &mut app,
            serde_json::json!({"event": "deleted", "id": "ca70578d"}),
        );
        let json = timers(&mut app);
        assert_eq!(
            json["result"]["agents"][0]["schedules"]
                .as_array()
                .unwrap()
                .len(),
            1
        );
        let response = timers_report(&mut app, serde_json::json!({"event": "deleted"}));
        assert!(response.contains("invalid_timer_report"), "{response}");
        // A target: the one agent.
        let target = pane_id(&app);
        let response = app.handle_api_request(Request {
            id: "q".into(),
            method: Method::AgentsTimers(AgentsTimersParams {
                target: Some(target),
            }),
        });
        assert!(response.contains("9d64"), "{response}");
        let response = app.handle_api_request(Request {
            id: "q".into(),
            method: Method::AgentsTimers(AgentsTimersParams {
                target: Some("nobody".into()),
            }),
        });
        assert!(response.contains("\"not_found\""), "{response}");
        // A tab id: its agents with timers, with the labels.
        let tab_id = app.public_tab_id(0, 0).unwrap();
        let json: serde_json::Value = serde_json::from_str(&app.handle_api_request(Request {
            id: "q".into(),
            method: Method::AgentsTimers(AgentsTimersParams {
                target: Some(tab_id.clone()),
            }),
        }))
        .unwrap();
        assert_eq!(json["result"]["agents"][0]["tab_id"], tab_id);
        assert!(json["result"]["agents"][0]["tab_label"].is_string());
        assert!(json["result"]["agents"][0]["group_label"].is_string());
    }

    #[test]
    fn the_agent_going_away_or_suspending_clears_them_and_clients_hear_of_it() {
        let mut app = app();
        timers_report(
            &mut app,
            serde_json::json!({"event": "wakeup", "wake": {"scheduled_for_ms": crate::agent_timers::unix_now_ms() + 60_000}}),
        );
        assert_eq!(
            timers(&mut app)["result"]["agents"]
                .as_array()
                .unwrap()
                .len(),
            1
        );
        let rev = app.state.agent_timers_view_rev;
        // The agent exits: its terminal drops the timers inside detection;
        // the status event that follows syncs the push.
        terminal(&mut app).set_detected_state(None, AgentState::Unknown);
        app.note_agent_timers_event(&EventKind::PaneAgentStatusChanged);
        assert!(app.state.agent_timers_view_rev > rev);
        assert_eq!(timers(&mut app)["result"]["agents"], serde_json::json!([]));
        assert!(app.agent_timers_infos(None).is_empty());
        // Another agent's report is dropped.
        let response = timers_report(&mut app, serde_json::json!({"event": "deleted", "id": "x"}));
        assert!(!response.contains("error"), "{response}");
        // A move bumps once anything was pushed.
        let rev = app.state.agent_timers_view_rev;
        app.note_agent_timers_event(&EventKind::PaneMoved);
        assert!(app.state.agent_timers_view_rev > rev);
        // A suspend reports none.
        terminal(&mut app).set_detected_state(Some(Agent::Claude), AgentState::Idle);
        timers_report(
            &mut app,
            serde_json::json!({"event": "created", "jobs": [{"id": "c1", "cron": "0 9 * * 1-5", "recurring": true}]}),
        );
        let pane = app.state.workspaces[0].tabs[0].root_pane;
        let info = serde_json::to_value(app.agent_info(0, pane).unwrap()).unwrap();
        assert_eq!(info["timers"]["crons"], 1);
        assert_eq!(info["timers"]["next_fire_approx"], true);
        terminal(&mut app).begin_agent_suspend(
            crate::agent_resume::PersistedAgentSession {
                source: "herdr:claude".into(),
                agent: "claude".into(),
                session_ref: crate::agent_resume::AgentSessionRef::id(
                    "0f0e2c7a-1b2c-4d5e-8f90-a1b2c3d4e5f6",
                )
                .expect("valid session id"),
                transcript_path: None,
            },
            Instant::now(),
        );
        let info = serde_json::to_value(app.agent_info(0, pane).unwrap()).unwrap();
        assert!(info.get("timers").is_none(), "{info}");
        assert!(app.agent_timers_infos(None).is_empty());
    }

    // A new conversation (/clear, another session resumed) has none of the
    // old one's schedules; a compaction (same session) keeps them.
    #[test]
    fn a_new_session_drops_the_schedules() {
        use crate::api::schema::PaneReportAgentSessionParams;
        let mut app = app();
        let pane_id = pane_id(&app);
        let session = |app: &mut App, id: &str, seq: u64, source: &str| {
            app.handle_api_request(Request {
                id: "req".into(),
                method: Method::PaneReportAgentSession(PaneReportAgentSessionParams {
                    pane_id: pane_id.clone(),
                    source: "herdr:claude".into(),
                    agent: "claude".into(),
                    seq: Some(seq),
                    agent_session_id: Some(id.into()),
                    agent_session_path: None,
                    session_start_source: Some(source.into()),
                    resume_argv: None,
                    session_kind: None,
                    bg_source: None,
                }),
            })
        };
        session(
            &mut app,
            "0f0e2c7a-1b2c-4d5e-8f90-a1b2c3d4e5f6",
            1,
            "startup",
        );
        timers_report(
            &mut app,
            serde_json::json!({"event": "created", "jobs": [{"id": "c1", "cron": "*/5 * * * *", "recurring": true}]}),
        );
        assert_eq!(app.agent_timers_infos(None).len(), 1);
        session(
            &mut app,
            "0f0e2c7a-1b2c-4d5e-8f90-a1b2c3d4e5f6",
            2,
            "compact",
        );
        assert_eq!(app.agent_timers_infos(None).len(), 1, "same session");
        let rev = app.state.agent_timers_view_rev;
        session(&mut app, "1a2b3c4d-1b2c-4d5e-8f90-a1b2c3d4e5f6", 3, "clear");
        assert!(app.agent_timers_infos(None).is_empty());
        assert!(app.state.agent_timers_view_rev > rev, "clients hear of it");
    }

    // Audit: a query whose refresh moves a published time (a fire passed
    // before its deadline ran) pushes too.
    #[test]
    fn a_query_after_a_passed_fire_pushes() {
        let mut app = app();
        let now_ms = crate::agent_timers::unix_now_ms();
        timers_report(
            &mut app,
            serde_json::json!({"event": "listed", "jobs": [{
                "id": "c1", "cron": "* * * * *", "recurring": true, "next_fire_at_ms": now_ms + 30_000,
            }]}),
        );
        let rev = app.state.agent_timers_view_rev;
        // The deadline passed: the query handles it first.
        app.state.agent_timers_deadline = Some(Instant::now() - Duration::from_secs(1));
        timers(&mut app);
        assert!(app.state.agent_timers_view_rev > rev, "clients hear of it");
        // Nothing moved: no push.
        let rev = app.state.agent_timers_view_rev;
        timers(&mut app);
        assert_eq!(app.state.agent_timers_view_rev, rev);
    }

    #[test]
    fn the_deadline_recomputes_a_passed_fire() {
        let mut app = app();
        let now_ms = crate::agent_timers::unix_now_ms();
        timers_report(
            &mut app,
            serde_json::json!({"event": "listed", "jobs": [{
                "id": "c1", "cron": "* * * * *", "recurring": true, "next_fire_at_ms": now_ms + 30_000,
            }]}),
        );
        let deadline = app.state.agent_timers_deadline.expect("a deadline");
        assert!(!app.handle_agent_timers_deadline(Instant::now()));
        let rev = app.state.agent_timers_view_rev;
        assert!(app.handle_agent_timers_deadline(deadline));
        assert!(app.state.agent_timers_view_rev > rev);
        let crons = &app.agent_timers_infos(None)[0].schedules;
        assert_eq!(crons[0].kind, AgentTimerKind::Loop);
        assert!(crons[0].next_fire_at_ms.is_some());
        // A due one-shot is never a deadline (it keeps its past time).
        let mut app = super::tests::app();
        timers_report(
            &mut app,
            serde_json::json!({"event": "listed", "jobs": [{
                "id": "w1", "cron": "0 0 1 1 *", "next_fire_at_ms": now_ms - 1_000,
            }]}),
        );
        assert!(app.state.agent_timers_deadline.is_none());
    }
}
