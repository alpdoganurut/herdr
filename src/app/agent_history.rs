//! Fork (suspended history): `agent.history`, an agent's last conversation
//! read from its native transcript ([`crate::agent_history`] has the
//! parsing and the evidence).
//!
//! The server loop only resolves the target and copies its session record
//! (no file I/O); a worker thread follows the Claude session chain the way
//! activation does (`agent_session_chain::advance`), locates the transcript
//! (Claude's project directories, Codex's day directories), falls back to
//! herdr's own backup copy when the agent deleted its file, reads the tail
//! and answers on the request's channel. Nothing here mutates app state.

use std::path::PathBuf;

use super::App;
use crate::agent_context::{ContextAgent, ContextSession};
use crate::agent_resume::PersistedAgentSession;
use crate::api::schema::agent_history::{
    error_code, AgentHistoryInfo, AgentHistoryParams, DEFAULT_LIMIT, MAX_LIMIT,
};
use crate::api::schema::{ErrorBody, Method, Request, ResponseResult};

use super::api::responses::{encode_error, encode_error_body, encode_success};

/// What the worker thread needs to answer one `agent.history`.
#[derive(Debug, Clone)]
pub(crate) struct HistoryJob {
    pub(crate) pane_id: String,
    pub(crate) agent: ContextAgent,
    pub(crate) session: PersistedAgentSession,
    pub(crate) suspended: bool,
    pub(crate) suspended_since_unix_ms: Option<u64>,
    pub(crate) limit: usize,
    pub(crate) home: Option<PathBuf>,
    pub(crate) codex_sessions_root: Option<PathBuf>,
    pub(crate) backup_store: Option<PathBuf>,
}

impl App {
    /// `agent.history` from the server loop: resolve, then answer from a
    /// worker thread. Returns whether app state changed (never).
    pub(crate) fn handle_deferred_agent_history(
        &mut self,
        request: Request,
        respond_to: std::sync::mpsc::Sender<String>,
    ) -> bool {
        let Method::AgentHistory(params) = request.method else {
            return false;
        };
        let id = request.id;
        let job = match self.agent_history_job(&params) {
            Ok(job) => job,
            Err(body) => {
                let _ = respond_to.send(encode_error_body(id, body));
                return false;
            }
        };
        let thread_id = id.clone();
        let thread_respond_to = respond_to.clone();
        let spawned = crate::thread_spawn::spawn_named("herdr-agent-history", move || {
            let response = match run_history_job(&job) {
                Ok(history) => encode_success(thread_id, ResponseResult::AgentHistory { history }),
                Err(body) => encode_error_body(thread_id, body),
            };
            let _ = thread_respond_to.send(response);
        });
        if let Err(err) = spawned {
            tracing::warn!(err = %err, "failed to spawn agent history thread");
            let _ = respond_to.send(encode_error(
                id,
                "history_failed",
                format!("could not start the transcript read: {err}"),
            ));
        }
        false
    }

    /// The target's agent and session, as the worker needs them. O(panes)
    /// for the target lookup; no file I/O.
    pub(crate) fn agent_history_job(
        &self,
        params: &AgentHistoryParams,
    ) -> Result<HistoryJob, ErrorBody> {
        let resolved = self
            .resolve_terminal_target(&params.target)
            .or_else(|err| self.resolve_suspended_name(&params.target).ok_or(err))
            .map_err(|err| self.agent_target_error_body(err))?;
        let terminal = self
            .state
            .terminals
            .get(resolved.terminal_id.as_str())
            .ok_or_else(|| ErrorBody {
                code: "agent_not_found".into(),
                message: format!("agent target {} not found", params.target),
            })?;
        let pane_id = self
            .public_pane_id(resolved.ws_idx, resolved.pane_id)
            .unwrap_or_else(|| params.target.clone());
        let Some(session) = terminal.persistable_agent_session() else {
            return Err(ErrorBody {
                code: error_code::NO_SESSION.into(),
                message: format!("no history: herdr has no session id for the agent in {pane_id}"),
            });
        };
        let agent = crate::detect::parse_agent_label(&session.agent)
            .and_then(ContextAgent::from_agent)
            .ok_or_else(|| ErrorBody {
                code: error_code::HISTORY_UNSUPPORTED.into(),
                message: format!(
                    "no history: herdr cannot read {}'s transcript (only Claude Code and Codex)",
                    session.agent
                ),
            })?;
        let record = terminal.suspended_agent.as_ref();
        let limit = params.limit.unwrap_or(DEFAULT_LIMIT).clamp(1, MAX_LIMIT) as usize;
        Ok(HistoryJob {
            pane_id,
            agent,
            session,
            suspended: record.is_some(),
            suspended_since_unix_ms: record.and_then(|record| record.suspended_at_unix_ms),
            limit,
            home: crate::integration::home_dir().ok(),
            codex_sessions_root: crate::integration::codex_dir()
                .ok()
                .map(|dir| dir.join("sessions")),
            backup_store: Some(crate::persist::agent_transcripts::store_dir()),
        })
    }

    /// A suspended agent's saved name (activation's target rule).
    fn resolve_suspended_name(
        &self,
        target: &str,
    ) -> Option<super::terminal_targets::TerminalTarget> {
        let mut matches = self.terminal_targets().into_iter().filter(|candidate| {
            self.state
                .terminals
                .get(candidate.terminal_id.as_str())
                .and_then(|terminal| terminal.suspended_agent.as_ref())
                .is_some_and(|record| record.name.as_deref() == Some(target))
        });
        let first = matches.next()?;
        matches.next().is_none().then_some(first)
    }
}

/// The worker's part: follow, locate, read. File I/O only.
pub(crate) fn run_history_job(job: &HistoryJob) -> Result<AgentHistoryInfo, ErrorBody> {
    let session = match job.agent {
        ContextAgent::Claude => {
            crate::agent_session_chain::advance(&job.session).unwrap_or_else(|| job.session.clone())
        }
        ContextAgent::Codex => job.session.clone(),
    };
    let session_id = session.session_ref.value.clone();
    let context = ContextSession {
        agent: job.agent,
        id: session_id.clone(),
        session,
    };
    let native = crate::agent_context::locate_session_file(
        &context,
        job.home.as_deref(),
        job.codex_sessions_root.as_deref(),
    );
    let backup = || {
        let store = job.backup_store.as_deref()?;
        let dir =
            crate::persist::agent_transcripts::backup_dir(store, job.agent.key(), &session_id)?;
        let file = dir.join("transcript.jsonl");
        file.is_file().then_some(file)
    };
    let (path, from_backup) = match native {
        Some(path) => (path, false),
        None => match backup() {
            Some(path) => (path, true),
            None => {
                return Err(ErrorBody {
                    code: error_code::TRANSCRIPT_NOT_FOUND.into(),
                    message: format!(
                        "no transcript found for {} session {}",
                        job.agent.key(),
                        short_id(&session_id)
                    ),
                })
            }
        },
    };
    let not_found = |err: std::io::Error| ErrorBody {
        code: error_code::TRANSCRIPT_NOT_FOUND.into(),
        message: format!(
            "the transcript of {} session {} could not be read: {err}",
            job.agent.key(),
            short_id(&session_id)
        ),
    };
    let modified = std::fs::metadata(&path)
        .ok()
        .and_then(|meta| meta.modified().ok())
        .and_then(|modified| modified.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|age| age.as_millis().min(u128::from(u64::MAX)) as u64);
    let read =
        crate::agent_history::read_history(job.agent, &path, job.limit).map_err(not_found)?;
    Ok(AgentHistoryInfo {
        pane_id: job.pane_id.clone(),
        agent: job.agent.key().to_string(),
        session_id,
        suspended: job.suspended,
        suspended_since_unix_ms: job.suspended_since_unix_ms,
        transcript_modified_unix_ms: modified,
        server_now_unix_ms: crate::codex_sessions::now_unix_ms(),
        entries: read.entries,
        more_before: read.more_before,
        from_backup,
    })
}

/// The first eight characters of a session id, for messages.
pub(crate) fn short_id(id: &str) -> &str {
    let end = id
        .char_indices()
        .nth(8)
        .map_or(id.len(), |(index, _)| index);
    &id[..end]
}

#[cfg(test)]
mod tests;
