//! Fork (session binding): `agent.rebind`, a live Claude pane bound to the
//! session its own process runs. Everything is checked before anything
//! changes: the caller, the target, the session, and every other pane that
//! holds it.

use crate::agent_resume::PersistedAgentSession;
use crate::api::schema::agent_rebind::{AgentRebindParams, AgentRebindReleased, AgentRebindResult};
use crate::app::agents_model::{ModelError, ModelResult};
use crate::app::App;
use crate::terminal::TerminalId;

use crate::agent_session_chain::is_claude_id;

fn claude_session(session_ref: crate::agent_resume::AgentSessionRef) -> PersistedAgentSession {
    PersistedAgentSession {
        source: "herdr:claude".into(),
        agent: "claude".into(),
        session_ref,
        transcript_path: None,
    }
}

/// The pane `agent.rebind` acts on, checked.
struct RebindTarget {
    terminal_id: TerminalId,
    pane: String,
    current: Option<String>,
}

/// Another pane holding the session, and what it is bound to after.
struct HolderMove {
    terminal_id: TerminalId,
    pane: String,
    own: Option<PersistedAgentSession>,
}

impl App {
    /// `agent.rebind` (fork: session binding).
    pub(crate) fn handle_agent_rebind(&mut self, id: String, params: AgentRebindParams) -> String {
        let result = self
            .rebind_agent(&params)
            .map(|rebind| crate::api::schema::ResponseResult::AgentRebind { rebind });
        if let Err(err) = &result {
            tracing::info!(
                target_pane = %params.target,
                code = %err.code,
                reason = %err.message,
                "agent rebind refused"
            );
        }
        Self::model_reply(id, result)
    }

    /// The session the live Claude agent in `terminal_id` runs, from its
    /// own records: the session its foreground command line names
    /// (`--resume`, `--session-id`), or the pane's recorded one when that
    /// pane's own Claude reported it after the process started (a `/clear`
    /// or `/resume` since the launch) or no command line names one;
    /// advanced to the newest session of its transcript's `continued-in`
    /// chain unless the pane started that session after the link was
    /// written (it was resumed in place). `None` for another agent, a
    /// parked or remote one, or no session at all. One process read;
    /// request paths only.
    pub(crate) fn derive_pane_claude_session(
        &self,
        terminal_id: &TerminalId,
    ) -> Option<PersistedAgentSession> {
        let terminal = self.state.terminals.get(terminal_id)?;
        if terminal.suspended_agent.is_some()
            || terminal.agent_remote().is_some()
            || terminal.effective_known_agent() != Some(crate::detect::Agent::Claude)
        {
            return None;
        }
        let current = terminal.persistable_agent_session().filter(is_claude_id);
        let (from_argv, process_start_ms) = self.foreground_claude_session(terminal_id);
        let own_report_since_launch = current.as_ref().is_some_and(|current| {
            self.agents_model
                .own_session_reports
                .get(terminal_id)
                .is_some_and(|(session, at)| {
                    *session == current.session_ref.value
                        && process_start_ms.is_none_or(|start| *at >= start)
                })
        });
        let start = if own_report_since_launch {
            current.clone()
        } else {
            from_argv.or_else(|| current.clone())
        }
        .filter(is_claude_id)?;
        let mut start = terminal.attach_transcript_path(start);
        // A transcript lives next to the pane's other ones (one project
        // directory per working directory).
        if start.transcript_path.is_none() {
            start.transcript_path = current
                .as_ref()
                .and_then(|current| current.transcript_path.as_deref())
                .and_then(std::path::Path::parent)
                .map(|dir| dir.join(format!("{}.jsonl", start.session_ref.value)))
                .filter(|path| path.is_file());
        }
        let Some(next) = crate::agent_session_chain::advance_for_read(&start) else {
            return Some(start);
        };
        let resumed_in_place = self
            .agents_model
            .claude_session_starts
            .get(terminal_id)
            .is_some_and(|(started, started_ms)| {
                *started == start.session_ref.value
                    && crate::integration::home_dir()
                        .ok()
                        .and_then(|home| crate::agent_session_chain::continued_at_in(&start, &home))
                        .is_some_and(|at| *started_ms > at)
            });
        Some(if resumed_in_place { start } else { next })
    }

    /// The Claude session the pane's foreground command line names, and
    /// when that process started (unix ms, when the platform says).
    fn foreground_claude_session(
        &self,
        terminal_id: &TerminalId,
    ) -> (Option<PersistedAgentSession>, Option<u64>) {
        let parse = |argv: &[String]| {
            crate::agent_resume::persisted_session_from_process_argv(
                crate::detect::Agent::Claude,
                argv,
            )
        };
        #[cfg(test)]
        if let Some(argvs) = self.agents_model.test_process_argvs.get(terminal_id) {
            return (argvs.iter().find_map(|argv| parse(argv)), None);
        }
        let Some(job) = self
            .pane_process(terminal_id)
            .and_then(crate::detect::foreground_job)
        else {
            return (None, None);
        };
        job.processes
            .iter()
            .find_map(|process| {
                let session = parse(process.argv.as_deref()?)?;
                Some((
                    Some(session),
                    crate::platform::process_start_unix_ms(process.pid),
                ))
            })
            .unwrap_or((None, None))
    }

    /// `agent.rebind` is the user's: a request whose process runs in a
    /// pane hosting a live agent, or inside Claude's background host, is
    /// an agent's and is refused (the CLI refuses it too).
    fn check_rebind_caller(&self) -> ModelResult<()> {
        let Some(placement) = self.peer_placement_any() else {
            return Ok(());
        };
        let refuse = || {
            ModelError::new(
                crate::api::schema::agents_model::error_code::AGENT_REFUSED,
                "re-binding a pane's agent session is the user's; run it from a shell pane or the TUI",
            )
        };
        if placement.background {
            return Err(refuse());
        }
        let agent_pane = self.state.terminals.keys().any(|terminal_id| {
            self.pane_process(terminal_id)
                .is_some_and(|pid| placement.chain.contains(&pid))
                && self
                    .locate_terminal(terminal_id)
                    .is_some_and(|(ws_idx, _, pane_id)| self.pane_hosts_live_agent(ws_idx, pane_id))
        });
        if agent_pane {
            return Err(refuse());
        }
        Ok(())
    }

    fn resolve_rebind_target(&self, target: &str) -> ModelResult<RebindTarget> {
        let resolved = self.resolve_agent_target(target).map_err(|err| {
            let body = self.agent_target_error_body(err);
            ModelError::new(&body.code, body.message)
        })?;
        let terminal_id = self
            .state
            .terminal_id_for_pane(resolved.ws_idx, resolved.pane_id)
            .ok_or_else(|| ModelError::new("agent_not_found", "the agent's pane is gone"))?;
        let pane = self
            .public_pane_id(resolved.ws_idx, resolved.pane_id)
            .unwrap_or_else(|| target.to_string());
        let terminal = self
            .state
            .terminals
            .get(&terminal_id)
            .ok_or_else(|| ModelError::new("agent_not_found", "the agent's pane is gone"))?;
        if terminal.suspended_agent.is_some() {
            return Err(ModelError::new(
                "agent_parked",
                format!("{pane} is suspended; activate it first"),
            ));
        }
        if terminal.effective_known_agent() != Some(crate::detect::Agent::Claude)
            || terminal.agent_remote().is_some()
        {
            return Err(ModelError::new(
                "not_claude",
                format!("{pane} runs no local Claude Code agent"),
            ));
        }
        let current = terminal
            .persistable_agent_session()
            .filter(is_claude_id)
            .map(|current| current.session_ref.value);
        Ok(RebindTarget {
            terminal_id,
            pane,
            current,
        })
    }

    fn rebind_session(
        &self,
        target: &RebindTarget,
        session: Option<&str>,
    ) -> ModelResult<PersistedAgentSession> {
        let Some(value) = session.map(str::trim) else {
            return self
                .derive_pane_claude_session(&target.terminal_id)
                .ok_or_else(|| {
                    ModelError::new(
                        "session_unknown",
                        format!(
                            "herdr cannot tell which session {}'s Claude runs (its command line names none); pass --session <id>",
                            target.pane
                        ),
                    )
                });
        };
        let invalid = || ModelError::new("invalid_session", format!("{value} is not a session id"));
        let session_ref = crate::agent_resume::AgentSessionRef::id(value)
            .filter(|_| crate::agent_session_chain::is_session_id(value))
            .ok_or_else(invalid)?;
        let session = claude_session(session_ref);
        Ok(self
            .state
            .terminals
            .get(&target.terminal_id)
            .map(|terminal| terminal.attach_transcript_path(session.clone()))
            .unwrap_or(session))
    }

    /// Every other pane holding `to`, checked: none parked, and each one's
    /// own process names another session unless `force`.
    fn plan_rebind_holders(
        &self,
        target: &RebindTarget,
        to: &str,
        force: bool,
    ) -> ModelResult<Vec<HolderMove>> {
        let mut moves = Vec::new();
        for holder in self
            .state
            .agent_session_holders(Some(&target.terminal_id), to)
        {
            let pane = self
                .public_pane_of_terminal(&holder)
                .unwrap_or_else(|| holder.to_string());
            if self
                .state
                .terminals
                .get(&holder)
                .is_some_and(|terminal| terminal.suspended_agent.is_some())
            {
                return Err(ModelError::new(
                    "session_parked",
                    format!("{to} is parked in {pane}; activate or close it first"),
                ));
            }
            let own = self
                .derive_pane_claude_session(&holder)
                .filter(|own| own.session_ref.value != to);
            if own.is_none() && !force {
                return Err(ModelError::new(
                    "session_held",
                    format!(
                        "{to} is bound to {pane}, and nothing shows that is wrong; pass --force to move it"
                    ),
                ));
            }
            moves.push(HolderMove {
                terminal_id: holder,
                pane,
                own,
            });
        }
        Ok(moves)
    }

    fn rebind_agent(&mut self, params: &AgentRebindParams) -> ModelResult<AgentRebindResult> {
        self.check_rebind_caller()?;
        let target = self.resolve_rebind_target(&params.target)?;
        let session = self.rebind_session(&target, params.session.as_deref())?;
        let to = session.session_ref.value.clone();
        let holders = self.plan_rebind_holders(&target, &to, params.force)?;
        // Checked; now every change.
        let changed = target.current.as_deref() != Some(to.as_str());
        let lineage = changed
            && self
                .state
                .terminals
                .get(&target.terminal_id)
                .and_then(crate::terminal::TerminalState::persistable_agent_session)
                .filter(is_claude_id)
                .is_some_and(|current| {
                    crate::agent_session_chain::is_later_in_chain(&current, &to)
                });
        for holder in &holders {
            if let Some(terminal) = self.state.terminals.get_mut(&holder.terminal_id) {
                terminal.release_agent_session(&to);
            }
        }
        if changed || !holders.is_empty() {
            if let Some(terminal) = self.state.terminals.get_mut(&target.terminal_id) {
                terminal.rebind_agent_session(session);
            }
            self.note_claude_session_start(&target.terminal_id, &to);
            // Queued and quiet messages follow only the pane's own
            // conversation (not the session it was wrongly bound to).
            if let (true, Some(from)) = (lineage, target.current.as_deref()) {
                self.follow_queued_session(from, &to);
            }
        }
        // The holders go back to their own sessions once the target moved
        // off its old one (two panes swapped are both settled).
        let mut released = Vec::new();
        for holder in holders {
            let mut now = None;
            if let Some(own) = holder.own {
                let own_id = own.session_ref.value.clone();
                if self.may_bind_agent_session(&holder.terminal_id, &own_id, "rebind")
                    && self
                        .state
                        .terminals
                        .get_mut(&holder.terminal_id)
                        .is_some_and(|terminal| terminal.rebind_agent_session(own))
                {
                    self.note_claude_session_start(&holder.terminal_id, &own_id);
                    now = Some(own_id);
                }
            }
            tracing::warn!(
                session = %to,
                from_pane = %holder.pane,
                to_pane = %target.pane,
                holder_now = ?now,
                forced = params.force,
                "agent rebind: took the session from a pane holding it"
            );
            released.push(AgentRebindReleased {
                pane_id: holder.pane,
                session: now,
            });
        }
        if changed || !released.is_empty() {
            self.state.mark_session_dirty();
            tracing::info!(
                pane = %target.pane,
                from = ?target.current,
                to = %to,
                forced = params.force,
                "agent rebind: the pane's agent session is bound"
            );
        }
        Ok(AgentRebindResult {
            pane_id: target.pane,
            from: target.current,
            session: to,
            changed,
            released,
        })
    }
}
