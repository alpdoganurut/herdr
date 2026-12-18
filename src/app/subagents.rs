//! `pane.report_subagent`: Claude Code subagents under a pane's agent,
//! reported by the Claude hook asset: `start` (SubagentStart) adds one,
//! `stop` (SubagentStop) removes one, and `snapshot` (the main agent's Stop,
//! from its `background_tasks`) replaces the set with every subagent still
//! running, background ones included. Since Claude integration v18 a
//! SubagentStop that carries `background_tasks` also sends `tasks`, which
//! replaces only the background task set, so the shells a subagent leaves
//! running count before the main agent's next Stop.
//!
//! The set is a runtime fact on the pane's terminal
//! (`TerminalState::record_subagent`, `replace_subagents`), never persisted.
//! It outlives the main turn: agent records carry the count whatever the
//! agent's status (`AgentInfo.subagents`, 0 while suspended), clients show
//! it, and suspend/restart refuse while it is not zero. A snapshot also
//! carries the agent's other background tasks (`background_task_ids`:
//! shells, monitors, workflows, session crons; Claude integration v16),
//! kept beside the set with the same lifecycle; suspend/restart refuse
//! while any runs (`background_tasks_running`). It never makes the
//! agent `working`: an agent whose own turn ended is idle while its
//! background subagents run.

use std::time::Instant;

use crate::api::schema::{PaneReportSubagentParams, ResponseResult, SubagentEvent};
use crate::terminal::state::SubagentReport;

use super::api::responses::{encode_error, encode_success};
use super::App;

/// Longest subagent id accepted; Claude's ids are short hex strings.
const MAX_SUBAGENT_ID_LEN: usize = 128;

impl App {
    pub(super) fn handle_pane_report_subagent(
        &mut self,
        id: String,
        params: PaneReportSubagentParams,
    ) -> String {
        let Some((ws_idx, pane_id)) = self.resolve_reported_pane(&params.pane_id) else {
            return encode_error(
                id,
                "pane_not_found",
                format!("pane {} not found", params.pane_id),
            );
        };
        let valid =
            |subagent_id: &str| !subagent_id.is_empty() && subagent_id.len() <= MAX_SUBAGENT_ID_LEN;
        let subagent_id = params.subagent_id.trim();
        let records_one = matches!(params.event, SubagentEvent::Start | SubagentEvent::Stop);
        if records_one && !valid(subagent_id) {
            return encode_error(
                id,
                "invalid_subagent_id",
                format!("subagent_id must be 1 to {MAX_SUBAGENT_ID_LEN} bytes"),
            );
        }
        let snapshot_ids: Vec<&str> = params.subagent_ids.iter().map(|id| id.trim()).collect();
        // Fork: supplied (an empty list included) vs absent matters to a
        // `stop`; to a snapshot or `tasks` absent is empty.
        let task_ids: Option<Vec<&str>> = params
            .background_task_ids
            .as_ref()
            .map(|ids| ids.iter().map(|id| id.trim()).collect());
        let waiting_on: Option<Vec<&str>> = params
            .waiting_on
            .as_ref()
            .map(|ids| ids.iter().map(|id| id.trim()).collect());
        if snapshot_ids
            .iter()
            .chain(task_ids.iter().flatten())
            .chain(waiting_on.iter().flatten())
            .any(|subagent_id| !valid(subagent_id))
        {
            return encode_error(
                id,
                "invalid_subagent_id",
                format!("every subagent id must be 1 to {MAX_SUBAGENT_ID_LEN} bytes"),
            );
        }
        let Some(agent) = crate::detect::parse_agent_label(params.agent.trim()) else {
            return encode_error(id, "invalid_agent", "unknown agent label");
        };
        if self
            .state
            .workspaces
            .get(ws_idx)
            .and_then(|ws| ws.pane_state(pane_id))
            .is_none()
        {
            return encode_error(
                id,
                "pane_not_found",
                format!("pane {} not found", params.pane_id),
            );
        }
        // Through the effective state, so a report that also clears the set
        // (another agent, another session) gets the usual event handling.
        // The count never changes the agent's status: background subagents
        // are not a turn.
        let previous_toast = self.state.toast.clone();
        let report = match params.event {
            SubagentEvent::Start => SubagentReport::Record(true, subagent_id),
            // Fork: a SubagentStop that carries the session's background
            // tasks or the ones the subagent started may leave it waiting.
            SubagentEvent::Stop if task_ids.is_some() || waiting_on.is_some() => {
                SubagentReport::Stop {
                    subagent_id,
                    tasks: task_ids,
                    waiting_on,
                    description: params.description.as_deref(),
                }
            }
            SubagentEvent::Stop => SubagentReport::Record(false, subagent_id),
            SubagentEvent::Snapshot => {
                SubagentReport::Snapshot(snapshot_ids, task_ids.unwrap_or_default())
            }
            SubagentEvent::Tasks => SubagentReport::Tasks(task_ids.unwrap_or_default()),
        };
        // Fork (timers): the session's crons and the tasks' details ride on
        // the snapshot and `tasks` reports (Claude integration v18).
        let crons = params.crons.as_deref();
        let details = params.task_details.as_deref();
        let offset = crons.map(|_| crate::agent_timers::local_offset_secs());
        let update = self.state.update_terminal_state(pane_id, |terminal| {
            // A late report from an agent the pane no longer runs is dropped.
            if terminal.effective_known_agent() != Some(agent) {
                return None;
            }
            let mutation = terminal.report_subagents_with_mutation(report);
            if let (Some(crons), Some(offset)) = (crons, offset) {
                terminal.update_agent_timers(|timers| timers.replace_crons(crons, offset));
            }
            if let Some(details) = details {
                terminal.update_agent_timers(|timers| timers.apply_task_details(details));
            }
            mutation
        });
        if let Some(update) = update {
            self.refresh_new_herdr_toast_context_for_update(&update, &previous_toast);
            self.emit_pane_state_update(&update);
        }
        self.sync_toast_deadline(previous_toast);
        // Fork (timers): clients hear of changed schedules or waits.
        self.sync_agent_timers();
        // Fork (dead subagents): a subagent that starts (a resumed one too)
        // is live whatever an earlier transcript check found.
        if matches!(params.event, SubagentEvent::Start | SubagentEvent::Snapshot) {
            if let Some(terminal_id) = self
                .state
                .workspaces
                .get(ws_idx)
                .and_then(|ws| ws.pane_state(pane_id))
                .map(|pane| pane.attached_terminal_id.clone())
            {
                self.subagent_evidence.invalidate(&terminal_id);
            }
        }
        encode_success(id, ResponseResult::Ok {})
    }

    /// Fork (dead subagents): drop the running subagents of the pane's
    /// agent that a fresh worker verdict ([`SubagentEvidence`]) found ended
    /// on an API error. Claude Code (2.1.352) sends no SubagentStop for a
    /// subagent it ends early on an API error (a usage limit, for one), so
    /// the set would keep it forever and every suspend and restart would
    /// refuse. No file I/O here: the server reads the transcripts on a
    /// worker before it runs the suspend or restart
    /// ([`App::pending_subagent_check`]); the verdict is used only while its
    /// session and subagent ids still match. Waiting subagents stay: Claude
    /// marks them ended while their own shells run. A resumed subagent
    /// counts again with its next SubagentStart.
    pub(super) fn reap_dead_subagents(&mut self, ws_idx: usize, pane_id: crate::layout::PaneId) {
        let Some(terminal) = self
            .state
            .workspaces
            .get(ws_idx)
            .and_then(|ws| ws.pane_state(pane_id))
            .and_then(|pane| self.state.terminals.get(&pane.attached_terminal_id))
        else {
            return;
        };
        let ids = terminal.running_subagent_ids();
        if ids.is_empty() {
            return;
        }
        let Some(session_id) = reported_transcript(terminal).map(|(session_id, _)| session_id)
        else {
            return;
        };
        let Some(dead) =
            self.subagent_evidence
                .dead_for(&terminal.id, &session_id, &ids, Instant::now())
        else {
            return;
        };
        if dead.is_empty() {
            return;
        }
        tracing::info!(
            pane = ?self.public_pane_id(ws_idx, pane_id),
            subagents = ?dead,
            "subagents ended on an API error without a SubagentStop; no longer counted"
        );
        let previous_toast = self.state.toast.clone();
        let update = self.state.update_terminal_state(pane_id, |terminal| {
            let (last, rest) = dead.split_last()?;
            for id in rest {
                terminal.record_subagent(false, id);
            }
            terminal.report_subagents_with_mutation(SubagentReport::Record(false, last))
        });
        if let Some(update) = update {
            self.refresh_new_herdr_toast_context_for_update(&update, &previous_toast);
            self.emit_pane_state_update(&update);
        }
        self.sync_toast_deadline(previous_toast);
        self.sync_agent_timers();
    }

    /// Fork (dead subagents): whether a plain suspend or restart `method`
    /// must wait for the transcripts of its target's running subagents to
    /// be read first: `Some((terminal, job))` with the job to start (`None`
    /// while one already runs for that terminal). `None` when there is
    /// nothing to check: a forced request, no running subagents, no reported
    /// transcript path (never a project scan) or a fresh verdict. Resolves
    /// the target and builds paths only; no file I/O.
    pub(crate) fn pending_subagent_check(
        &self,
        method: &crate::api::schema::Method,
    ) -> Option<(crate::terminal::TerminalId, Option<SubagentEvidenceJob>)> {
        use crate::api::schema::Method;
        let (ws_idx, pane_id) = match method {
            Method::AgentSuspend(params) => self
                .resolve_agent_target(&params.target)
                .ok()
                .map(|resolved| (resolved.ws_idx, resolved.pane_id))?,
            Method::AgentRestart(params) => self
                .resolve_agent_target(&params.target)
                .ok()
                .map(|resolved| (resolved.ws_idx, resolved.pane_id))?,
            Method::AgentsSuspend(params) | Method::AgentsRestart(params) if !params.force => {
                let tab = self.resolve_model_tab(&params.target).ok()?;
                (tab.ws_idx, self.target_pane(tab)?)
            }
            _ => return None,
        };
        let terminal = self
            .state
            .workspaces
            .get(ws_idx)
            .and_then(|ws| ws.pane_state(pane_id))
            .and_then(|pane| self.state.terminals.get(&pane.attached_terminal_id))?;
        let ids = terminal.running_subagent_ids();
        if ids.is_empty() {
            return None;
        }
        let (session_id, project) = reported_transcript(terminal)?;
        if self
            .subagent_evidence
            .dead_for(&terminal.id, &session_id, &ids, Instant::now())
            .is_some()
        {
            return None;
        }
        if self.subagent_evidence.in_flight(&terminal.id) {
            return Some((terminal.id.clone(), None));
        }
        let mut sessions: Vec<&str> = terminal.subagent_session_id().into_iter().collect();
        if !sessions.contains(&session_id.as_str()) {
            sessions.push(&session_id);
        }
        let dirs = sessions
            .into_iter()
            .filter(|id| crate::agent_resume::is_safe_path_component(id))
            .map(|id| project.join(id).join("subagents"))
            .collect();
        Some((
            terminal.id.clone(),
            Some(SubagentEvidenceJob {
                terminal_id: terminal.id.clone(),
                generation: self.subagent_evidence.generation(&terminal.id),
                session_id,
                dirs,
                ids,
            }),
        ))
    }
}

/// Fork (dead subagents): how much of a subagent transcript's end is read.
const SUBAGENT_TAIL_BYTES: u64 = 64 * 1024;

/// Fork (dead subagents): a subagent whose transcript changed within this
/// long is never taken as dead: Claude may still be retrying after an
/// error record, or about to append the next step.
pub(crate) const DEAD_SUBAGENT_GRACE: std::time::Duration = std::time::Duration::from_secs(60);

/// Fork (dead subagents): how long a worker's verdict stays usable.
const SUBAGENT_VERDICT_TTL: std::time::Duration = std::time::Duration::from_secs(30);

/// Fork (dead subagents): how long a suspend or restart waits for the
/// transcript check before it runs without it.
pub(crate) const SUBAGENT_CHECK_WAIT: std::time::Duration = std::time::Duration::from_secs(5);

/// Fork (dead subagents): record types Claude Code writes as bookkeeping
/// after a run's last step; any other record is a step of the run.
const BOOKKEEPING_RECORDS: [&str; 2] = ["data-flow-records", "file-history-snapshot"];

/// Fork (dead subagents): the agent's session id and Claude project
/// directory, from the transcript path its hook reported (no lookup when
/// none was: a full project scan has no place on the server loop).
fn reported_transcript(
    terminal: &crate::terminal::TerminalState,
) -> Option<(String, std::path::PathBuf)> {
    let session = terminal.persistable_agent_session()?;
    let path = session.transcript_path.as_deref()?;
    if !crate::agent_resume::is_native_transcript_path(path, &session.session_ref.value) {
        return None;
    }
    Some((
        session.session_ref.value.clone(),
        path.parent()?.to_path_buf(),
    ))
}

/// Fork (dead subagents): one terminal's transcript check, for a worker.
#[derive(Debug, Clone)]
pub(crate) struct SubagentEvidenceJob {
    terminal_id: crate::terminal::TerminalId,
    /// The terminal's evidence generation when the job was made: a result
    /// from before a subagent start, or for a terminal since deleted, is
    /// dropped.
    generation: u64,
    session_id: String,
    /// The `subagents` directories to look in, oldest session first.
    dirs: Vec<std::path::PathBuf>,
    ids: Vec<String>,
}

impl SubagentEvidenceJob {
    /// The ids whose transcripts show they ended (file I/O: a worker's).
    fn dead_ids(&self, now: std::time::SystemTime) -> Vec<String> {
        self.ids
            .iter()
            .filter(|id| subagent_ended_on_api_error(&self.dirs, id, now))
            .cloned()
            .collect()
    }
}

/// Fork (dead subagents): the transcript checks' verdicts and the workers
/// in flight, shared with the workers. Runtime only.
#[derive(Debug, Default, Clone)]
pub(crate) struct SubagentEvidence(std::sync::Arc<std::sync::Mutex<EvidenceState>>);

#[derive(Debug, Default)]
struct EvidenceState {
    verdicts: std::collections::HashMap<crate::terminal::TerminalId, Verdict>,
    in_flight: std::collections::HashSet<crate::terminal::TerminalId>,
    /// Each checked terminal's current generation (bumped by a subagent
    /// start, gone with the terminal).
    generations: std::collections::HashMap<crate::terminal::TerminalId, u64>,
    next_generation: u64,
}

#[derive(Debug)]
struct Verdict {
    session_id: String,
    checked: Vec<String>,
    dead: Vec<String>,
    at: Instant,
}

impl SubagentEvidence {
    fn state(&self) -> std::sync::MutexGuard<'_, EvidenceState> {
        self.0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// Whether a worker checks `terminal_id`'s subagents now.
    pub(crate) fn in_flight(&self, terminal_id: &crate::terminal::TerminalId) -> bool {
        self.state().in_flight.contains(terminal_id)
    }

    /// The dead ones among `ids`, when a verdict younger than the TTL for
    /// this session checked every one of them.
    fn dead_for(
        &self,
        terminal_id: &crate::terminal::TerminalId,
        session_id: &str,
        ids: &[String],
        now: Instant,
    ) -> Option<Vec<String>> {
        let state = self.state();
        let verdict = state.verdicts.get(terminal_id)?;
        let fresh = now.saturating_duration_since(verdict.at) < SUBAGENT_VERDICT_TTL;
        (fresh
            && verdict.session_id == session_id
            && ids.iter().all(|id| verdict.checked.contains(id)))
        .then(|| {
            ids.iter()
                .filter(|id| verdict.dead.contains(id))
                .cloned()
                .collect()
        })
    }

    /// The terminal's current generation (a new one when it has none).
    fn generation(&self, terminal_id: &crate::terminal::TerminalId) -> u64 {
        let mut state = self.state();
        if let Some(generation) = state.generations.get(terminal_id) {
            return *generation;
        }
        state.next_generation += 1;
        let generation = state.next_generation;
        state.generations.insert(terminal_id.clone(), generation);
        generation
    }

    /// A subagent of `terminal_id` started (a new one, or a resumed one a
    /// verdict found dead): its verdict goes, and a check already running
    /// for it is not used.
    pub(crate) fn invalidate(&self, terminal_id: &crate::terminal::TerminalId) {
        let mut state = self.state();
        state.verdicts.remove(terminal_id);
        if state.generations.contains_key(terminal_id) {
            state.next_generation += 1;
            let generation = state.next_generation;
            state.generations.insert(terminal_id.clone(), generation);
        }
    }

    /// The terminal is gone: forget it (a check still running for it
    /// stores nothing).
    pub(crate) fn forget(&self, terminal_id: &crate::terminal::TerminalId) {
        let mut state = self.state();
        state.verdicts.remove(terminal_id);
        state.in_flight.remove(terminal_id);
        state.generations.remove(terminal_id);
    }

    fn store(&self, job: &SubagentEvidenceJob, dead: Vec<String>) {
        let now = Instant::now();
        let mut state = self.state();
        state.in_flight.remove(&job.terminal_id);
        // Expired verdicts go; nothing outlives its TTL.
        state
            .verdicts
            .retain(|_, verdict| now.saturating_duration_since(verdict.at) < SUBAGENT_VERDICT_TTL);
        if state.generations.get(&job.terminal_id) != Some(&job.generation) {
            tracing::debug!(
                terminal = %job.terminal_id,
                "subagent transcript check dropped: a subagent started or the terminal went"
            );
            return;
        }
        state.verdicts.insert(
            job.terminal_id.clone(),
            Verdict {
                session_id: job.session_id.clone(),
                checked: job.ids.clone(),
                dead,
                at: now,
            },
        );
    }

    /// Start `job` on a worker thread. `false` when it could not start
    /// (the request then runs without it).
    pub(crate) fn spawn(&self, job: SubagentEvidenceJob) -> bool {
        if !self.state().in_flight.insert(job.terminal_id.clone()) {
            return true;
        }
        let shared = self.clone();
        let terminal_id = job.terminal_id.clone();
        let spawned = crate::thread_spawn::spawn_named("herdr-subagent-evidence", move || {
            let dead = job.dead_ids(std::time::SystemTime::now());
            shared.store(&job, dead);
        });
        if let Err(err) = spawned {
            tracing::warn!(err = %err, "failed to spawn the subagent transcript check");
            self.state().in_flight.remove(&terminal_id);
            return false;
        }
        true
    }

    /// Run `job` on this thread as of `now` (tests).
    #[cfg(test)]
    pub(crate) fn run_now(&self, job: SubagentEvidenceJob, now: std::time::SystemTime) {
        let dead = job.dead_ids(now);
        self.store(&job, dead);
    }
}

/// Fork (dead subagents): whether subagent `id`'s transcript in one of
/// `dirs` ends on a terminal API error and has been still for
/// [`DEAD_SUBAGENT_GRACE`] as of `now`.
fn subagent_ended_on_api_error(
    dirs: &[std::path::PathBuf],
    id: &str,
    now: std::time::SystemTime,
) -> bool {
    crate::agent_resume::is_safe_path_component(id)
        && dirs
            .iter()
            .any(|dir| transcript_ends_on_api_error(&dir.join(format!("agent-{id}.jsonl")), now))
}

/// Fork (dead subagents): whether a Claude subagent transcript's last step
/// is the synthetic assistant record Claude writes when an API error ends
/// the run (`"isApiErrorMessage": true`, e.g. `"apiError":
/// "usage_limit_reached"`; the parent then gets a `failed` task
/// notification, "Agent terminated early due to an API error"), and the
/// file has not changed for [`DEAD_SUBAGENT_GRACE`]. Anything else is a
/// live subagent: a missing or unreadable file, a record still being
/// written, a request or a resumed run after the error, a cut stream
/// Claude recovers from.
fn transcript_ends_on_api_error(path: &std::path::Path, now: std::time::SystemTime) -> bool {
    use std::io::{Read, Seek, SeekFrom};
    let Ok(mut file) = std::fs::File::open(path) else {
        return false;
    };
    let Some(meta) = file.metadata().ok().filter(std::fs::Metadata::is_file) else {
        return false;
    };
    let still = meta
        .modified()
        .ok()
        .and_then(|modified| now.duration_since(modified).ok())
        .is_some_and(|age| age >= DEAD_SUBAGENT_GRACE);
    if !still {
        return false;
    }
    let len = meta.len();
    let start = len.saturating_sub(SUBAGENT_TAIL_BYTES);
    if file.seek(SeekFrom::Start(start)).is_err() {
        return false;
    }
    let mut tail = Vec::new();
    if file
        .take(SUBAGENT_TAIL_BYTES)
        .read_to_end(&mut tail)
        .is_err()
    {
        return false;
    }
    tail_ends_on_api_error(&tail, start > 0)
}

/// [`transcript_ends_on_api_error`] over a tail; `partial` when it starts
/// mid-file (its first line is cut).
fn tail_ends_on_api_error(tail: &[u8], partial: bool) -> bool {
    // A record still being written: the run goes on.
    if !tail.ends_with(b"\n") {
        return false;
    }
    let lines: Vec<&[u8]> = tail
        .split(|byte| *byte == b'\n')
        .skip(usize::from(partial))
        .filter(|line| !line.trim_ascii().is_empty())
        .collect();
    for line in lines.iter().rev() {
        let Ok(record) = serde_json::from_slice::<serde_json::Value>(line) else {
            return false;
        };
        match record.get("type").and_then(serde_json::Value::as_str) {
            Some(kind) if BOOKKEEPING_RECORDS.contains(&kind) => continue,
            Some("assistant") => return is_terminal_api_error(&record),
            _ => return false,
        }
    }
    false
}

/// Fork (dead subagents): an assistant record for an API error that ends
/// the run. A cut stream (`streamCutCause`: `watchdog` for a
/// `stream_idle_timeout`, `stale_connection`) or a response cut in a tool
/// call (`stop_reason` `tool_use`, a `tool_use` block) is one Claude goes
/// on from.
fn is_terminal_api_error(record: &serde_json::Value) -> bool {
    if record
        .get("isApiErrorMessage")
        .and_then(serde_json::Value::as_bool)
        != Some(true)
        || record.get("streamCutCause").is_some()
    {
        return false;
    }
    let message = record.get("message");
    let stop_reason = message
        .and_then(|message| message.get("stop_reason"))
        .and_then(serde_json::Value::as_str);
    let tool_use = message
        .and_then(|message| message.get("content"))
        .and_then(serde_json::Value::as_array)
        .is_some_and(|blocks| {
            blocks.iter().any(|block| {
                block.get("type").and_then(serde_json::Value::as_str) == Some("tool_use")
            })
        });
    stop_reason != Some("tool_use") && !tool_use
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::api::schema::{Method, Request};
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
        app.state.workspaces = vec![Workspace::test_new("subagents")];
        app.state.active = Some(0);
        app.state.selected = 0;
        app.state.ensure_test_terminals();
        app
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

    fn report(app: &mut App, event: SubagentEvent, subagent_id: &str) -> String {
        let pane = app.state.workspaces[0].tabs[0].root_pane;
        let pane_id = app.public_pane_id(0, pane).unwrap();
        app.handle_api_request(Request {
            id: "req".into(),
            method: Method::PaneReportSubagent(PaneReportSubagentParams {
                pane_id,
                agent: "claude".into(),
                event,
                subagent_id: subagent_id.into(),
                subagent_ids: Vec::new(),
                background_task_ids: None,
                waiting_on: None,
                description: None,
                crons: None,
                task_details: None,
            }),
        })
    }

    fn snapshot(app: &mut App, ids: &[&str]) -> String {
        let pane = app.state.workspaces[0].tabs[0].root_pane;
        let pane_id = app.public_pane_id(0, pane).unwrap();
        app.handle_api_request(Request {
            id: "req".into(),
            method: Method::PaneReportSubagent(PaneReportSubagentParams {
                pane_id,
                agent: "claude".into(),
                event: SubagentEvent::Snapshot,
                subagent_id: String::new(),
                subagent_ids: ids.iter().map(|id| id.to_string()).collect(),
                background_task_ids: None,
                waiting_on: None,
                description: None,
                crons: None,
                task_details: None,
            }),
        })
    }

    fn task_snapshot(app: &mut App, subagents: &[&str], tasks: &[&str]) -> String {
        let pane = app.state.workspaces[0].tabs[0].root_pane;
        let pane_id = app.public_pane_id(0, pane).unwrap();
        app.handle_api_request(Request {
            id: "req".into(),
            method: Method::PaneReportSubagent(PaneReportSubagentParams {
                pane_id,
                agent: "claude".into(),
                event: SubagentEvent::Snapshot,
                subagent_id: String::new(),
                subagent_ids: subagents.iter().map(|id| id.to_string()).collect(),
                background_task_ids: Some(tasks.iter().map(|id| id.to_string()).collect()),
                waiting_on: None,
                description: None,
                crons: None,
                task_details: None,
            }),
        })
    }

    fn tasks_report(app: &mut App, tasks: &[&str]) -> String {
        let pane = app.state.workspaces[0].tabs[0].root_pane;
        let pane_id = app.public_pane_id(0, pane).unwrap();
        app.handle_api_request(Request {
            id: "req".into(),
            method: Method::PaneReportSubagent(PaneReportSubagentParams {
                pane_id,
                agent: "claude".into(),
                event: SubagentEvent::Tasks,
                subagent_id: String::new(),
                subagent_ids: Vec::new(),
                background_task_ids: Some(tasks.iter().map(|id| id.to_string()).collect()),
                waiting_on: None,
                description: None,
                crons: None,
                task_details: None,
            }),
        })
    }

    // Fork (Claude integration v18): a subagent's SubagentStop replaces the
    // background tasks only; the running set stays as the starts and stops
    // left it.
    #[test]
    fn a_tasks_report_replaces_only_the_background_tasks() {
        let mut app = working_claude();
        task_snapshot(&mut app, &["a1"], &["s1"]);
        report(&mut app, SubagentEvent::Start, "f1");
        report(&mut app, SubagentEvent::Stop, "a1");
        let response = tasks_report(&mut app, &["s1", "s2", "cron:c1"]);
        assert!(!response.contains("error"), "{response}");
        assert_eq!(agent_subagents(&app), 1, "the sibling stays");
        assert_eq!(agent_background_tasks(&app), 3);
        // An empty one clears them; the subagents stay.
        tasks_report(&mut app, &[]);
        assert_eq!(agent_background_tasks(&app), 0);
        assert_eq!(agent_subagents(&app), 1);
        // A bad id is refused and changes nothing.
        tasks_report(&mut app, &["s1"]);
        let response = tasks_report(&mut app, &[""]);
        assert!(response.contains("invalid_subagent_id"), "{response}");
        assert_eq!(agent_background_tasks(&app), 1);
    }

    // Fork (Claude integration v18): a subagent's `tasks` report before the
    // main agent's first snapshot is a whole list too: going idle keeps it
    // (only the subagents fall back to the old rule), so suspend and restart
    // still refuse.
    #[test]
    fn a_tasks_report_before_any_snapshot_survives_going_idle() {
        let mut app = working_claude();
        report(&mut app, SubagentEvent::Start, "a1");
        report(&mut app, SubagentEvent::Stop, "a1");
        report(&mut app, SubagentEvent::Start, "f1");
        tasks_report(&mut app, &["s1"]);
        assert!(!terminal(&mut app).subagent_snapshot_seen());
        detect(&mut app, Some(Agent::Claude), AgentState::Idle);
        assert_eq!(agent_subagents(&app), 0, "the old rule for subagents");
        assert_eq!(agent_background_tasks(&app), 1, "the shell stays counted");
        // The agent going away still forgets them.
        detect(&mut app, None, AgentState::Unknown);
        detect(&mut app, Some(Agent::Claude), AgentState::Idle);
        assert_eq!(agent_background_tasks(&app), 0);
    }

    /// A subagent's `stop` as the v18 hook sends it at a SubagentStop that
    /// carries `background_tasks`: the session's tasks, and the ones it
    /// started (`None`: its transcript could not be read).
    fn stop_report(
        app: &mut App,
        subagent_id: &str,
        tasks: &[&str],
        waiting_on: Option<&[&str]>,
    ) -> String {
        let pane = app.state.workspaces[0].tabs[0].root_pane;
        let pane_id = app.public_pane_id(0, pane).unwrap();
        app.handle_api_request(Request {
            id: "req".into(),
            method: Method::PaneReportSubagent(PaneReportSubagentParams {
                pane_id,
                agent: "claude".into(),
                event: SubagentEvent::Stop,
                subagent_id: subagent_id.into(),
                subagent_ids: Vec::new(),
                background_task_ids: Some(tasks.iter().map(|id| id.to_string()).collect()),
                waiting_on: waiting_on.map(|ids| ids.iter().map(|id| id.to_string()).collect()),
                description: Some(format!("lane {subagent_id}")),
                crons: None,
                task_details: None,
            }),
        })
    }

    fn waiting_labels(app: &mut App) -> Vec<String> {
        terminal(app).waiting_subagent_labels()
    }

    // Fork: captured from Claude Code 2.1.346 (ids shortened): a background
    // subagent runs `sleep 45` with run_in_background and ends its turn.
    // Its SubagentStop still lists it, with the shell; the main agent's
    // next Stop lists only the shell (Claude marks the subagent completed)
    // although it wakes when the shell ends (SubagentStart, then
    // SubagentStop again).
    #[test]
    fn a_subagent_waiting_on_its_own_shell_counts_until_the_shell_ends() {
        let mut app = working_claude();
        snapshot(&mut app, &[]);
        report(&mut app, SubagentEvent::Start, "a6f9");
        report(&mut app, SubagentEvent::Start, "ab6e");
        // The sibling ends without background work.
        let response = stop_report(&mut app, "ab6e", &[], Some(&[]));
        assert!(!response.contains("error"), "{response}");
        assert_eq!(agent_subagents(&app), 1);
        // The other ends its turn with its own shell running.
        let response = stop_report(&mut app, "a6f9", &["blgh"], Some(&["blgh"]));
        assert!(!response.contains("error"), "{response}");
        assert_eq!(agent_subagents(&app), 1, "waiting counts");
        assert_eq!(agent_background_tasks(&app), 1, "the stop's tasks");
        assert_eq!(waiting_labels(&mut app), ["lane a6f9"]);
        // The `tasks` that follows (for older servers) changes nothing.
        tasks_report(&mut app, &["blgh"]);
        // The main turn ends: Claude lists only the shell.
        detect(&mut app, Some(Agent::Claude), AgentState::Idle);
        task_snapshot(&mut app, &[], &["blgh"]);
        assert_eq!(agent_subagents(&app), 1, "still waiting while idle");
        let pane = root_pane(&app);
        let json = serde_json::to_value(app.agent_info(0, pane).unwrap()).unwrap();
        assert_eq!(json["subagents"], 1);
        // The shell ends: the next report no longer lists it.
        task_snapshot(&mut app, &[], &[]);
        assert_eq!(agent_subagents(&app), 0);
        assert!(waiting_labels(&mut app).is_empty());
        assert!(terminal(&mut app).active_subagents_since().is_none());
    }

    #[test]
    fn a_waiting_subagent_that_wakes_runs_and_stops_as_usual() {
        let mut app = working_claude();
        snapshot(&mut app, &[]);
        report(&mut app, SubagentEvent::Start, "a1");
        stop_report(&mut app, "a1", &["s1"], Some(&["s1"]));
        assert_eq!(agent_subagents(&app), 1);
        // Its shell ends and Claude wakes it: a start.
        report(&mut app, SubagentEvent::Start, "a1");
        assert_eq!(agent_subagents(&app), 1, "counted once");
        assert!(waiting_labels(&mut app).is_empty(), "running, not waiting");
        // A snapshot that lists it keeps it running.
        task_snapshot(&mut app, &["a1"], &[]);
        assert_eq!(agent_subagents(&app), 1);
        // It ends its turn with nothing left: gone.
        stop_report(&mut app, "a1", &[], Some(&[]));
        assert_eq!(agent_subagents(&app), 0);
        // A plain stop (an older hook) of a waiting one ends the wait too.
        stop_report(&mut app, "a2", &["s2"], Some(&["s2"]));
        assert_eq!(agent_subagents(&app), 1);
        report(&mut app, SubagentEvent::Stop, "a2");
        assert_eq!(agent_subagents(&app), 0);
    }

    #[test]
    fn sibling_subagents_wait_on_their_own_tasks() {
        let mut app = working_claude();
        snapshot(&mut app, &[]);
        stop_report(&mut app, "a1", &["s1"], Some(&["s1"]));
        stop_report(&mut app, "a2", &["s1", "m2"], Some(&["m2"]));
        assert_eq!(agent_subagents(&app), 2);
        assert_eq!(agent_background_tasks(&app), 2);
        // A main Stop listing neither keeps both.
        task_snapshot(&mut app, &[], &["s1", "m2"]);
        assert_eq!(agent_subagents(&app), 2);
        // The first one's shell ends.
        tasks_report(&mut app, &["m2"]);
        assert_eq!(agent_subagents(&app), 1);
        assert_eq!(waiting_labels(&mut app), ["lane a2"]);
        // A task it names that the stop does not list is not waited on.
        stop_report(&mut app, "a3", &["m2"], Some(&["gone"]));
        assert_eq!(agent_subagents(&app), 1);
        // The agent going away forgets them.
        detect(&mut app, None, AgentState::Unknown);
        detect(&mut app, Some(Agent::Claude), AgentState::Idle);
        assert_eq!(agent_subagents(&app), 0);
    }

    // Fork: without its transcript, the tasks a subagent's stop newly lists
    // are taken as its own.
    #[test]
    fn without_a_transcript_the_newly_listed_tasks_are_the_subagents() {
        let mut app = working_claude();
        snapshot(&mut app, &[]);
        tasks_report(&mut app, &["s1"]);
        stop_report(&mut app, "a1", &["s1", "s2"], None);
        assert_eq!(agent_subagents(&app), 1, "waits on s2");
        assert_eq!(agent_background_tasks(&app), 2);
        tasks_report(&mut app, &["s1"]);
        assert_eq!(agent_subagents(&app), 0, "s2 ended");
        // Nothing new: a plain stop.
        report(&mut app, SubagentEvent::Start, "a2");
        stop_report(&mut app, "a2", &["s1"], None);
        assert_eq!(agent_subagents(&app), 0);
    }

    // Fork: a stop's `background_task_ids` supplied empty clears the task
    // set (and the waits on it); absent leaves it alone.
    #[test]
    fn a_stop_with_an_empty_task_list_clears_the_tasks_and_waits() {
        let mut app = working_claude();
        snapshot(&mut app, &[]);
        stop_report(&mut app, "a1", &["s1"], Some(&["s1"]));
        assert_eq!(
            (agent_subagents(&app), agent_background_tasks(&app)),
            (1, 1)
        );
        // Absent: only `waiting_on` (none of its own); the set stays.
        let pane = root_pane(&app);
        let pane_id = app.public_pane_id(0, pane).unwrap();
        let response = app.handle_api_request(Request {
            id: "req".into(),
            method: Method::PaneReportSubagent(PaneReportSubagentParams {
                pane_id,
                agent: "claude".into(),
                event: SubagentEvent::Stop,
                subagent_id: "a2".into(),
                subagent_ids: Vec::new(),
                background_task_ids: None,
                waiting_on: Some(Vec::new()),
                description: None,
                crons: None,
                task_details: None,
            }),
        });
        assert!(!response.contains("error"), "{response}");
        assert_eq!(
            (agent_subagents(&app), agent_background_tasks(&app)),
            (1, 1)
        );
        // Supplied empty: the sibling's shell ended, so its wait ends too.
        stop_report(&mut app, "a2", &[], Some(&[]));
        assert_eq!(
            (agent_subagents(&app), agent_background_tasks(&app)),
            (0, 0)
        );
        // Without a transcript as well.
        stop_report(&mut app, "a3", &["s3"], Some(&["s3"]));
        stop_report(&mut app, "a4", &[], None);
        assert_eq!(
            (agent_subagents(&app), agent_background_tasks(&app)),
            (0, 0)
        );
    }

    // Fork: an older Claude Code (no background_tasks on SubagentStop) or
    // an older hook sends a plain stop: nothing waits.
    #[test]
    fn a_plain_stop_never_waits() {
        let mut app = working_claude();
        snapshot(&mut app, &[]);
        tasks_report(&mut app, &["s1"]);
        report(&mut app, SubagentEvent::Start, "a1");
        report(&mut app, SubagentEvent::Stop, "a1");
        assert_eq!(agent_subagents(&app), 0);
        assert_eq!(agent_background_tasks(&app), 1);
    }

    // Fork: waiting follows the background task set, which is a whole list
    // from Claude, so it survives the old idle rule (no snapshot yet) and
    // a suspend counts none.
    #[test]
    fn a_waiting_subagent_survives_going_idle_before_any_snapshot() {
        let mut app = working_claude();
        report(&mut app, SubagentEvent::Start, "a1");
        report(&mut app, SubagentEvent::Start, "f1");
        stop_report(&mut app, "a1", &["s1"], Some(&["s1"]));
        assert!(!terminal(&mut app).subagent_snapshot_seen());
        detect(&mut app, Some(Agent::Claude), AgentState::Idle);
        assert_eq!(agent_subagents(&app), 1, "the waiting one stays");
        assert!(terminal(&mut app).active_subagents_since().is_some());
        // A bad id is refused and changes nothing.
        let response = stop_report(&mut app, "a1", &["s1"], Some(&[" "]));
        assert!(response.contains("invalid_subagent_id"), "{response}");
        assert_eq!(agent_subagents(&app), 1);
    }

    fn agent_background_tasks(app: &App) -> u32 {
        let pane = app.state.workspaces[0].tabs[0].root_pane;
        app.agent_info(0, pane)
            .map_or(0, |agent| agent.background_tasks)
    }

    #[test]
    fn a_snapshot_with_background_tasks_counts_them_beside_the_subagents() {
        let mut app = working_claude();
        let response = task_snapshot(&mut app, &["a1"], &["s1", "m1", "cron:c1"]);
        assert!(!response.contains("error"), "{response}");
        detect(&mut app, Some(Agent::Claude), AgentState::Idle);
        assert_eq!(agent_subagents(&app), 1);
        assert_eq!(agent_background_tasks(&app), 3, "they outlive the turn");
        let pane = app.state.workspaces[0].tabs[0].root_pane;
        let json = serde_json::to_value(app.agent_info(0, pane).unwrap()).unwrap();
        assert_eq!(json["background_tasks"], 3);
        // A start or stop of a subagent leaves the tasks alone.
        report(&mut app, SubagentEvent::Stop, "a1");
        assert_eq!(agent_background_tasks(&app), 3);
        // The next snapshot replaces them; one without any (v15) clears them.
        task_snapshot(&mut app, &[], &["s1"]);
        assert_eq!(agent_background_tasks(&app), 1);
        snapshot(&mut app, &[]);
        assert_eq!(agent_background_tasks(&app), 0);
        let json = serde_json::to_value(app.agent_info(0, pane).unwrap()).unwrap();
        assert!(json.get("background_tasks").is_none(), "absent when zero");
        // A bad id is refused and changes nothing.
        task_snapshot(&mut app, &[], &["s1"]);
        let response = task_snapshot(&mut app, &[], &[""]);
        assert!(response.contains("invalid_subagent_id"), "{response}");
        assert_eq!(agent_background_tasks(&app), 1);
        // The agent going away forgets them.
        detect(&mut app, None, AgentState::Unknown);
        detect(&mut app, Some(Agent::Claude), AgentState::Idle);
        assert_eq!(agent_background_tasks(&app), 0);
    }

    fn detect(app: &mut App, agent: Option<Agent>, state: AgentState) {
        terminal(app).set_detected_state(agent, state);
    }

    fn agent_subagents(app: &App) -> u32 {
        let pane = app.state.workspaces[0].tabs[0].root_pane;
        app.agent_info(0, pane).map_or(0, |agent| agent.subagents)
    }

    fn working_claude() -> App {
        let mut app = app();
        terminal(&mut app).set_detected_state(Some(Agent::Claude), AgentState::Working);
        app
    }

    #[test]
    fn start_and_stop_count_subagents_while_the_agent_works() {
        let mut app = working_claude();
        for id in ["a1", "a2", "a2"] {
            let response = report(&mut app, SubagentEvent::Start, id);
            assert!(!response.contains("error"), "{response}");
        }
        assert_eq!(agent_subagents(&app), 2, "a repeated start counts once");
        let pane = app.state.workspaces[0].tabs[0].root_pane;
        let json = serde_json::to_value(app.agent_info(0, pane).unwrap()).unwrap();
        assert_eq!(json["subagents"], 2);

        report(&mut app, SubagentEvent::Stop, "a1");
        report(&mut app, SubagentEvent::Stop, "unknown");
        assert_eq!(agent_subagents(&app), 1);
        report(&mut app, SubagentEvent::Stop, "a2");
        assert_eq!(agent_subagents(&app), 0);
        let json = serde_json::to_value(app.agent_info(0, pane).unwrap()).unwrap();
        assert!(json.get("subagents").is_none(), "absent when zero");
    }

    #[test]
    fn the_set_is_capped() {
        let mut app = working_claude();
        for index in 0..crate::terminal::state::SUBAGENT_LIMIT + 10 {
            report(&mut app, SubagentEvent::Start, &format!("s{index}"));
        }
        assert_eq!(
            agent_subagents(&app),
            crate::terminal::state::SUBAGENT_LIMIT as u32
        );
    }

    #[test]
    fn an_idle_agent_keeps_its_subagents_once_it_sends_snapshots() {
        let mut app = working_claude();
        snapshot(&mut app, &[]);
        report(&mut app, SubagentEvent::Start, "a1");
        report(&mut app, SubagentEvent::Start, "a2");
        detect(&mut app, Some(Agent::Claude), AgentState::Blocked);
        detect(&mut app, Some(Agent::Claude), AgentState::Working);
        assert_eq!(agent_subagents(&app), 2);
        // The turn ends with background agents out: the count stays, in
        // any state, and the next turn keeps it.
        detect(&mut app, Some(Agent::Claude), AgentState::Idle);
        assert_eq!(agent_subagents(&app), 2);
        detect(&mut app, Some(Agent::Claude), AgentState::Working);
        assert_eq!(agent_subagents(&app), 2);
    }

    #[test]
    fn start_while_idle_survives_detection() {
        let mut app = working_claude();
        snapshot(&mut app, &[]);
        detect(&mut app, Some(Agent::Claude), AgentState::Idle);
        report(&mut app, SubagentEvent::Start, "a1");
        detect(&mut app, Some(Agent::Claude), AgentState::Idle);
        detect(&mut app, Some(Agent::Claude), AgentState::Idle);
        assert_eq!(agent_subagents(&app), 1);
    }

    #[test]
    fn a_snapshot_replaces_the_set_wholesale() {
        let mut app = working_claude();
        report(&mut app, SubagentEvent::Start, "a1");
        report(&mut app, SubagentEvent::Start, "a2");
        let response = snapshot(&mut app, &["a2", "b1", "b2"]);
        assert!(!response.contains("error"), "{response}");
        assert_eq!(agent_subagents(&app), 3);
        // The server takes the ids as sent (the asset does the filtering).
        snapshot(&mut app, &["internal-helper"]);
        assert_eq!(agent_subagents(&app), 1);
        snapshot(&mut app, &[]);
        assert_eq!(agent_subagents(&app), 0);
        // Capped, and bad ids are rejected whole.
        let many: Vec<String> = (0..100).map(|index| format!("s{index}")).collect();
        let many: Vec<&str> = many.iter().map(String::as_str).collect();
        snapshot(&mut app, &many);
        assert_eq!(
            agent_subagents(&app),
            crate::terminal::state::SUBAGENT_LIMIT as u32
        );
        let response = snapshot(&mut app, &["ok", " "]);
        assert!(response.contains("invalid_subagent_id"), "{response}");
        assert_eq!(
            agent_subagents(&app),
            crate::terminal::state::SUBAGENT_LIMIT as u32
        );
    }

    #[test]
    fn before_any_snapshot_an_idle_agent_drops_its_subagents() {
        // A Claude Code without background_tasks on Stop: the old rule.
        let mut app = working_claude();
        report(&mut app, SubagentEvent::Start, "a1");
        detect(&mut app, Some(Agent::Claude), AgentState::Idle);
        assert_eq!(agent_subagents(&app), 0);
    }

    #[test]
    fn a_transient_unknown_keeps_them_and_a_label_change_clears_them() {
        let mut app = working_claude();
        snapshot(&mut app, &["a1"]);
        detect(&mut app, Some(Agent::Claude), AgentState::Unknown);
        detect(&mut app, Some(Agent::Claude), AgentState::Idle);
        assert_eq!(agent_subagents(&app), 1, "same label: a blip");
        detect(&mut app, None, AgentState::Unknown);
        detect(&mut app, Some(Agent::Claude), AgentState::Working);
        assert_eq!(agent_subagents(&app), 0, "the agent went away");
        // And the snapshot flag went with it: the old rule again.
        report(&mut app, SubagentEvent::Start, "a2");
        detect(&mut app, Some(Agent::Claude), AgentState::Idle);
        assert_eq!(agent_subagents(&app), 0);
    }

    #[test]
    fn a_new_session_clears_them() {
        use crate::api::schema::PaneReportAgentSessionParams;
        let mut app = working_claude();
        let pane = app.state.workspaces[0].tabs[0].root_pane;
        let pane_id = app.public_pane_id(0, pane).unwrap();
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
        snapshot(&mut app, &["a1", "a2"]);
        assert_eq!(agent_subagents(&app), 2);
        // The same session again (a compact) keeps them; /clear starts a
        // new one.
        session(
            &mut app,
            "0f0e2c7a-1b2c-4d5e-8f90-a1b2c3d4e5f6",
            2,
            "compact",
        );
        assert_eq!(agent_subagents(&app), 2);
        let response = session(&mut app, "1a2b3c4d-1b2c-4d5e-8f90-a1b2c3d4e5f6", 3, "clear");
        assert!(!response.contains("error"), "{response}");
        let persisted = terminal(&mut app)
            .persistable_agent_session()
            .map(|session| session.session_ref.value);
        assert_eq!(
            persisted.as_deref(),
            Some("1a2b3c4d-1b2c-4d5e-8f90-a1b2c3d4e5f6"),
            "the new session was taken"
        );
        assert_eq!(agent_subagents(&app), 0);
    }

    /// The Planning session of 2026-09-28: six background agents launched at
    /// 05:34:28, the main turn ending four seconds later with all six still
    /// running, hand-back turns in between, and the last Stop at 05:59:15
    /// reporting none.
    #[test]
    fn replay_of_a_background_agent_session() {
        let mut app = working_claude();
        snapshot(&mut app, &[]);
        let ids = ["b1", "b2", "b3", "b4", "b5", "b6"];
        for id in ids {
            report(&mut app, SubagentEvent::Start, id);
        }
        assert_eq!(agent_subagents(&app), 6);
        // 05:34:33 main Stop: turn ends, snapshot still lists the six.
        detect(&mut app, Some(Agent::Claude), AgentState::Idle);
        snapshot(&mut app, &ids);
        assert_eq!(agent_subagents(&app), 6, "idle with six agents out");
        // Hand-backs: each wakes a short main turn; SubagentStop fires at a
        // subagent's turn ends (it may be resumed), and each Stop snapshot
        // shrinks the list.
        for remaining in (0..6).rev() {
            detect(&mut app, Some(Agent::Claude), AgentState::Working);
            report(&mut app, SubagentEvent::Stop, ids[remaining]);
            detect(&mut app, Some(Agent::Claude), AgentState::Idle);
            snapshot(&mut app, &ids[..remaining]);
            assert_eq!(agent_subagents(&app), remaining as u32);
        }
        // 05:59:15: the final Stop with background_tasks [] -> none.
        assert_eq!(agent_subagents(&app), 0);
    }

    fn root_pane(app: &App) -> crate::layout::PaneId {
        app.state.workspaces[0].tabs[0].root_pane
    }

    /// A detection pass through the app (completion and seen tracking).
    fn observe(app: &mut App, state: AgentState) -> Vec<crate::app::actions::PaneStateUpdate> {
        let pane_id = root_pane(app);
        app.state
            .handle_app_event(crate::events::AppEvent::StateChanged {
                pane_id,
                agent: Some(Agent::Claude),
                state,
                visible_blocker: state == AgentState::Blocked,
                visible_working: state == AgentState::Working,
                voice: crate::detect::AgentVoice::Off,
                process_exited: false,
                observed_at: std::time::Instant::now(),
            })
    }

    fn status(app: &App) -> crate::api::schema::AgentStatus {
        app.agent_info(0, root_pane(app))
            .map(|agent| agent.agent_status)
            .expect("agent")
    }

    fn completion(app: &mut App) -> Option<u64> {
        terminal(app).last_agent_completion_seq
    }

    /// A Claude that sends snapshots, working with background agents out.
    fn claude_with_background_agents(ids: &[&str]) -> App {
        let mut app = app();
        observe(&mut app, AgentState::Working);
        snapshot(&mut app, &[]);
        for id in ids {
            report(&mut app, SubagentEvent::Start, id);
        }
        app
    }

    #[test]
    fn background_agents_do_not_keep_the_agent_working_past_its_turn() {
        use crate::api::schema::AgentStatus;
        let mut app = claude_with_background_agents(&["b1", "b2"]);
        // The main turn ends (the prompt is back) with both agents out: the
        // agent finishes now, and the count stays.
        let updates = observe(&mut app, AgentState::Idle);
        assert_eq!(updates.len(), 1, "the turn's own finish: {updates:?}");
        snapshot(&mut app, &["b1", "b2"]);
        assert!(matches!(
            status(&app),
            AgentStatus::Idle | AgentStatus::Done
        ));
        assert_eq!(terminal(&mut app).state, AgentState::Idle);
        assert_eq!(terminal(&mut app).active_subagent_count(), 2);
        let finished = completion(&mut app);
        assert!(finished.is_some(), "finished with the turn");
        // A hand-back turn works and finishes like any other.
        observe(&mut app, AgentState::Working);
        assert_eq!(status(&app), AgentStatus::Working);
        observe(&mut app, AgentState::Idle);
        snapshot(&mut app, &["b2"]);
        assert!(matches!(
            status(&app),
            AgentStatus::Idle | AgentStatus::Done
        ));
        assert_eq!(terminal(&mut app).active_subagent_count(), 1);
    }

    #[test]
    fn the_last_agent_ending_changes_no_status() {
        let mut app = claude_with_background_agents(&["b1"]);
        observe(&mut app, AgentState::Idle);
        snapshot(&mut app, &["b1"]);
        let finished = completion(&mut app);
        assert!(finished.is_some(), "the turn finished");

        // The last agent reports back: the Stop snapshot lists none. No
        // transition and no second completion.
        let pane_id = root_pane(&app);
        let update = app.state.update_terminal_state(pane_id, |terminal| {
            terminal
                .report_subagents_with_mutation(SubagentReport::Snapshot(Vec::new(), Vec::new()))
        });
        assert!(update.is_none(), "{update:?}");
        assert_eq!(terminal(&mut app).active_subagent_count(), 0);
        assert_eq!(completion(&mut app), finished, "one completion");
    }

    #[test]
    fn detection_alone_decides_with_live_background_agents() {
        use crate::api::schema::AgentStatus;
        let mut app = claude_with_background_agents(&["b1"]);
        observe(&mut app, AgentState::Blocked);
        assert_eq!(status(&app), AgentStatus::Blocked);
        observe(&mut app, AgentState::Idle);
        assert!(
            matches!(status(&app), AgentStatus::Idle | AgentStatus::Done),
            "idle, not held working"
        );
        assert_eq!(terminal(&mut app).active_subagent_count(), 1);
    }

    #[test]
    fn without_snapshots_the_old_rule_stands() {
        use crate::api::schema::AgentStatus;
        let mut app = app();
        observe(&mut app, AgentState::Working);
        report(&mut app, SubagentEvent::Start, "a1");
        observe(&mut app, AgentState::Idle);
        assert!(matches!(
            status(&app),
            AgentStatus::Idle | AgentStatus::Done
        ));
        assert_eq!(agent_subagents(&app), 0);
        assert!(completion(&mut app).is_some(), "finished at the turn end");
    }

    #[test]
    fn exit_suspend_and_release_clear_the_set() {
        let mut app = working_claude();
        report(&mut app, SubagentEvent::Start, "a1");
        stop_report(&mut app, "w1", &["s1"], Some(&["s1"]));
        assert_eq!(agent_subagents(&app), 2);
        terminal(&mut app).clear_agent_runtime_identity_after_respawn();
        terminal(&mut app).set_detected_state(Some(Agent::Claude), AgentState::Working);
        assert_eq!(agent_subagents(&app), 0, "exit");

        report(&mut app, SubagentEvent::Start, "a1");
        assert_eq!(agent_subagents(&app), 1);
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
            std::time::Instant::now(),
        );
        assert_eq!(agent_subagents(&app), 0, "suspend");
        assert!(waiting_labels(&mut app).is_empty());

        let mut app = working_claude();
        report(&mut app, SubagentEvent::Start, "a1");
        terminal(&mut app).set_detected_state(None, AgentState::Unknown);
        terminal(&mut app).set_detected_state(Some(Agent::Claude), AgentState::Working);
        assert_eq!(agent_subagents(&app), 0, "agent gone");
    }

    #[test]
    fn reports_for_another_agent_or_bad_ids_change_nothing() {
        let mut app = working_claude();
        let pane = app.state.workspaces[0].tabs[0].root_pane;
        let pane_id = app.public_pane_id(0, pane).unwrap();
        let response = app.handle_api_request(Request {
            id: "req".into(),
            method: Method::PaneReportSubagent(PaneReportSubagentParams {
                pane_id,
                agent: "codex".into(),
                event: SubagentEvent::Start,
                subagent_id: "a1".into(),
                subagent_ids: Vec::new(),
                background_task_ids: None,
                waiting_on: None,
                description: None,
                crons: None,
                task_details: None,
            }),
        });
        assert!(!response.contains("error"), "{response}");
        assert_eq!(agent_subagents(&app), 0);

        let response = report(&mut app, SubagentEvent::Start, "  ");
        assert!(response.contains("invalid_subagent_id"), "{response}");
        let response = report(&mut app, SubagentEvent::Start, &"x".repeat(200));
        assert!(response.contains("invalid_subagent_id"), "{response}");
        assert_eq!(agent_subagents(&app), 0);
    }

    // ----- fork (dead subagents) ---------------------------------------------

    /// Claude Code 2.1.352's record for a subagent a usage limit ended (the
    /// real shape, trimmed): no SubagentStop follows it.
    const API_ERROR_RECORD: &str = r#"{"parentUuid":"cef2ca10","isSidechain":true,"agentId":"a5a8f22e1d777fdc8","type":"assistant","uuid":"9f09f1e3","timestamp":"2026-12-18T05:09:05.898Z","message":{"id":"74faabad","model":"<synthetic>","role":"assistant","stop_reason":"stop_sequence","stop_sequence":"","type":"message","content":[{"type":"text","text":"You've hit your weekly limit · resets Dec 24 at 4am (Europe/Istanbul)"}]},"apiError":"usage_limit_reached","error":"rate_limit","isApiErrorMessage":true,"apiErrorStatus":429,"apiErrorType":"rate_limit_error","sessionId":"6d5484ea","version":"2.1.352"}"#;
    const TOOL_USE_RECORD: &str = r#"{"type":"assistant","agentId":"a5a8f22e1d777fdc8","message":{"role":"assistant","content":[{"type":"tool_use","id":"toolu_1","name":"Bash","input":{"command":"ls"}}]}}"#;
    const TOOL_RESULT_RECORD: &str = r#"{"type":"user","agentId":"a5a8f22e1d777fdc8","message":{"role":"user","content":[{"type":"tool_result","tool_use_id":"toolu_1","content":"ok"}]}}"#;
    const API_REQUEST_RECORD: &str = r#"{"type":"api-request","agentId":"a5a8f22e1d777fdc8","timestamp":"2026-12-18T05:09:06.590Z"}"#;
    const FINAL_ANSWER_RECORD: &str = r#"{"type":"assistant","agentId":"a5a8f22e1d777fdc8","message":{"role":"assistant","stop_reason":"end_turn","content":[{"type":"text","text":"Done."}]}}"#;
    const RESUME_RECORD: &str = r#"{"type":"user","agentId":"a5a8f22e1d777fdc8","message":{"role":"user","content":"go on"}}"#;
    const BOOKKEEPING_RECORD: &str =
        r#"{"type":"file-history-snapshot","messageId":"m1","snapshot":{}}"#;

    fn tail(records: &[&str]) -> Vec<u8> {
        let mut text = records.join("\n");
        text.push('\n');
        text.into_bytes()
    }

    #[test]
    fn a_transcript_ending_on_the_api_error_record_is_a_dead_subagent() {
        assert!(tail_ends_on_api_error(
            &tail(&[
                TOOL_USE_RECORD,
                TOOL_RESULT_RECORD,
                API_REQUEST_RECORD,
                API_ERROR_RECORD
            ]),
            false
        ));
        // Bookkeeping after it changes nothing.
        assert!(tail_ends_on_api_error(
            &tail(&[API_ERROR_RECORD, BOOKKEEPING_RECORD]),
            false
        ));
        // A tail that starts mid-record drops the cut line.
        let mut cut = b"ord\":\"x\"}\n".to_vec();
        cut.extend(tail(&[API_ERROR_RECORD]));
        assert!(tail_ends_on_api_error(&cut, true));
    }

    #[test]
    fn any_other_ending_is_a_live_subagent() {
        for (what, records) in [
            ("waiting on its tool", vec![TOOL_USE_RECORD]),
            (
                "waiting on the API",
                vec![TOOL_USE_RECORD, TOOL_RESULT_RECORD],
            ),
            (
                "a request in flight",
                vec![TOOL_RESULT_RECORD, API_REQUEST_RECORD],
            ),
            (
                "a request after the error",
                vec![API_ERROR_RECORD, API_REQUEST_RECORD],
            ),
            (
                "resumed after the error",
                vec![API_ERROR_RECORD, RESUME_RECORD],
            ),
            // A normal final answer may be a subagent waiting on its own
            // shell: only the error record counts.
            ("a final answer", vec![FINAL_ANSWER_RECORD]),
        ] {
            assert!(!tail_ends_on_api_error(&tail(&records), false), "{what}");
        }
        // A record still being written, an empty or garbled tail, a cut
        // tail with nothing whole in it.
        let mut writing = tail(&[TOOL_RESULT_RECORD]);
        writing.extend_from_slice(API_ERROR_RECORD.as_bytes());
        assert!(!tail_ends_on_api_error(&writing, false));
        assert!(!tail_ends_on_api_error(b"", false));
        assert!(!tail_ends_on_api_error(b"{not json\n", false));
        assert!(!tail_ends_on_api_error(&tail(&[API_ERROR_RECORD]), true));
    }

    #[test]
    fn a_missing_transcript_or_an_unsafe_id_is_a_live_subagent() {
        let dir = std::env::temp_dir().join(format!(
            "herdr-dead-subagents-{}-missing",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let later = std::time::SystemTime::now() + DEAD_SUBAGENT_GRACE * 2;
        assert!(!transcript_ends_on_api_error(
            &dir.join("agent-a1.jsonl"),
            later
        ));
        std::fs::write(dir.join("agent-a1.jsonl"), tail(&[API_ERROR_RECORD])).unwrap();
        let dirs = vec![dir.clone()];
        assert!(subagent_ended_on_api_error(&dirs, "a1", later));
        assert!(!subagent_ended_on_api_error(&dirs, "a2", later));
        assert!(!subagent_ended_on_api_error(&dirs, "../a1", later));
        // A directory where the file should be.
        std::fs::create_dir_all(dir.join("agent-a3.jsonl")).unwrap();
        assert!(!subagent_ended_on_api_error(&dirs, "a3", later));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_transcript_written_within_the_grace_is_a_live_subagent() {
        let dir =
            std::env::temp_dir().join(format!("herdr-dead-subagents-{}-grace", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("agent-a1.jsonl");
        std::fs::write(&path, tail(&[API_ERROR_RECORD])).unwrap();
        let now = std::time::SystemTime::now();
        assert!(!transcript_ends_on_api_error(&path, now), "just written");
        assert!(!transcript_ends_on_api_error(
            &path,
            now + DEAD_SUBAGENT_GRACE / 2
        ));
        assert!(transcript_ends_on_api_error(
            &path,
            now + DEAD_SUBAGENT_GRACE * 2
        ));
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Cut streams Claude goes on from (real shapes, trimmed): a
    /// `stream_idle_timeout` the watchdog cut in a tool call, and a lost
    /// connection.
    const WATCHDOG_RECORD: &str = r#"{"type":"assistant","message":{"model":"<synthetic>","role":"assistant","stop_reason":"tool_use","content":[{"type":"text","text":"API Error: The response stopped arriving. The response above may be incomplete."}]},"apiError":"stream_idle_timeout","error":"server_error","isApiErrorMessage":true,"streamCutCause":"watchdog"}"#;
    const STALE_CONNECTION_RECORD: &str = r#"{"type":"assistant","message":{"model":"<synthetic>","role":"assistant","stop_reason":"stop_sequence","content":[{"type":"text","text":"API Error: Connection lost mid-response. The response above may be incomplete."}]},"apiError":"connection_failed","error":"server_error","isApiErrorMessage":true,"streamCutCause":"stale_connection"}"#;
    const ERROR_IN_TOOL_CALL_RECORD: &str = r#"{"type":"assistant","message":{"model":"<synthetic>","role":"assistant","stop_reason":"stop_sequence","content":[{"type":"tool_use","id":"toolu_2","name":"Bash","input":{}}]},"apiError":"overloaded","error":"server_error","isApiErrorMessage":true}"#;

    #[test]
    fn an_api_error_claude_goes_on_from_is_a_live_subagent() {
        for (what, record) in [
            ("the watchdog cut a tool call", WATCHDOG_RECORD),
            ("a stale connection", STALE_CONNECTION_RECORD),
            ("an error inside a tool call", ERROR_IN_TOOL_CALL_RECORD),
        ] {
            assert!(!tail_ends_on_api_error(&tail(&[record]), false), "{what}");
        }
        // The usage limit ends the run.
        assert!(tail_ends_on_api_error(&tail(&[API_ERROR_RECORD]), false));
    }

    #[test]
    fn a_verdict_counts_only_for_its_session_its_ids_and_while_fresh() {
        let evidence = SubagentEvidence::default();
        let terminal_id = crate::terminal::TerminalId::alloc();
        let job = SubagentEvidenceJob {
            terminal_id: terminal_id.clone(),
            generation: evidence.generation(&terminal_id),
            session_id: "s1".into(),
            dirs: Vec::new(),
            ids: vec!["a1".into(), "a2".into()],
        };
        evidence.store(&job, vec!["a1".into()]);
        let now = Instant::now();
        let ids = |list: &[&str]| list.iter().map(|id| id.to_string()).collect::<Vec<_>>();
        assert_eq!(
            evidence.dead_for(&terminal_id, "s1", &ids(&["a1", "a2"]), now),
            Some(ids(&["a1"]))
        );
        assert_eq!(
            evidence.dead_for(&terminal_id, "s2", &ids(&["a1"]), now),
            None
        );
        assert_eq!(
            evidence.dead_for(&terminal_id, "s1", &ids(&["a1", "a3"]), now),
            None,
            "an id it never checked"
        );
        assert_eq!(
            evidence.dead_for(
                &terminal_id,
                "s1",
                &ids(&["a1"]),
                now + SUBAGENT_VERDICT_TTL
            ),
            None,
            "stale"
        );
        assert!(!evidence.in_flight(&terminal_id));
    }

    #[test]
    fn a_start_or_a_gone_terminal_drops_verdicts_and_late_results() {
        let evidence = SubagentEvidence::default();
        let terminal_id = crate::terminal::TerminalId::alloc();
        let job = |evidence: &SubagentEvidence| SubagentEvidenceJob {
            terminal_id: terminal_id.clone(),
            generation: evidence.generation(&terminal_id),
            session_id: "s1".into(),
            dirs: Vec::new(),
            ids: vec!["a1".into()],
        };
        let ids = vec!["a1".to_string()];
        // A start drops the verdict.
        evidence.store(&job(&evidence), ids.clone());
        assert_eq!(
            evidence.dead_for(&terminal_id, "s1", &ids, Instant::now()),
            Some(ids.clone())
        );
        evidence.invalidate(&terminal_id);
        assert_eq!(
            evidence.dead_for(&terminal_id, "s1", &ids, Instant::now()),
            None
        );
        // A check made before a start stores nothing.
        let before = job(&evidence);
        evidence.invalidate(&terminal_id);
        evidence.store(&before, ids.clone());
        assert_eq!(
            evidence.dead_for(&terminal_id, "s1", &ids, Instant::now()),
            None
        );
        // Nor one for a terminal since gone.
        let before = job(&evidence);
        evidence.forget(&terminal_id);
        evidence.store(&before, ids.clone());
        assert_eq!(
            evidence.dead_for(&terminal_id, "s1", &ids, Instant::now()),
            None
        );
        assert!(evidence.state().verdicts.is_empty());
        assert!(evidence.state().generations.is_empty());
    }

    #[test]
    fn expired_verdicts_are_evicted() {
        let evidence = SubagentEvidence::default();
        let Some(long_ago) = Instant::now().checked_sub(SUBAGENT_VERDICT_TTL * 2) else {
            return;
        };
        let old = crate::terminal::TerminalId::alloc();
        evidence.state().verdicts.insert(
            old.clone(),
            Verdict {
                session_id: "s0".into(),
                checked: Vec::new(),
                dead: Vec::new(),
                at: long_ago,
            },
        );
        let terminal_id = crate::terminal::TerminalId::alloc();
        let job = SubagentEvidenceJob {
            terminal_id: terminal_id.clone(),
            generation: evidence.generation(&terminal_id),
            session_id: "s1".into(),
            dirs: Vec::new(),
            ids: vec!["a1".into()],
        };
        evidence.store(&job, Vec::new());
        let state = evidence.state();
        assert!(!state.verdicts.contains_key(&old));
        assert!(state.verdicts.contains_key(&terminal_id));
    }
}
