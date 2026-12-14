//! Fork (session binding): one agent session id is bound to at most one
//! pane.
//!
//! A pane's agent session (its terminal's
//! [`crate::terminal::TerminalState::persistable_agent_session`]) names the
//! conversation herdr resumes, follows, reads the context of and routes
//! messages by. Two panes naming one id make all of that ambiguous: the
//! 2026-12-14 incident bound a Claude conversation running in Claude's
//! background host to the pane that had started the host's daemon, and the
//! pane whose conversation it was could no longer follow it.
//!
//! The live binding paths (a hook report, a transcript-chain follow, a
//! command line read, `agent.rebind`) ask [`App::claim_agent_session`] (or
//! check the holder) first, and [`AppState`]'s report setter refuses an id
//! another terminal holds whoever asked
//! ([`AppState::reported_session_held_elsewhere`]). Restore, handoff and
//! herdr's own launches keep their saved or chosen sessions; a duplicate
//! they bring is logged at startup
//! ([`AppState::warn_duplicate_agent_sessions`]) and settled by the next
//! report from the session's own process or by `agent.rebind`. A claim moves a session
//! from the pane holding it only on evidence that binding is wrong: the
//! reporting process runs in the claiming pane and not in the holder's
//! (`herdr agent rebind` also when the holder's own process names another
//! session, or with `--force`). A pane bound to a session never moves to
//! one whose reporting process runs in another pane's tree.
//!
//! Claude's background host is placed by process, not by environment: its
//! daemon stays the child of the Claude that started it, so every worker's
//! chain passes that Claude's pane, and Claude drops
//! `CLAUDE_CODE_SESSION_KIND` from the hooks and MCP servers it runs. A
//! chain is cut where it enters the host ([`PeerPlacement`]); a worker's
//! requests belong to the pane bound to the worker's session.

use crate::app::state::AppState;
use crate::app::App;
use crate::layout::PaneId;
use crate::terminal::TerminalId;

/// Where the process that sent the current request runs.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct PeerPlacement {
    /// The process and its ancestors (nearest first, without launchd or
    /// init), up to where the chain enters Claude's background host.
    pub(crate) chain: Vec<u32>,
    /// The chain enters Claude's background host.
    pub(crate) background: bool,
    /// The session of the background worker the chain passes, if known.
    pub(crate) worker_session: Option<String>,
}

impl PeerPlacement {
    /// `chain` (nearest first) placed against Claude's background host.
    pub(crate) fn of_chain(chain: &[u32]) -> Self {
        let mut chain: Vec<u32> = chain.iter().copied().filter(|&pid| pid > 1).collect();
        match crate::agent_session_chain::background_host_cut(&chain) {
            Some(cut) => {
                chain.truncate(cut.index);
                Self {
                    chain,
                    background: true,
                    worker_session: cut.session_id,
                }
            }
            None => Self {
                chain,
                background: false,
                worker_session: None,
            },
        }
    }
}

/// How a pane came to name a session.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum SessionClaim<'a> {
    /// An integration's report. `chain` is the reporter's placed process
    /// chain ([`PeerPlacement::chain`]); `None` when herdr cannot place it
    /// (an in-process call, a reporter gone, a background-host worker).
    Report { chain: Option<&'a [u32]> },
    /// The pane's own records name it: its transcript's `continued-in`
    /// chain, its command line, a parked record advancing.
    Lineage,
}

/// Why a claim was refused.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum ClaimRefusal {
    /// Another terminal holds the session and nothing shows it is wrong
    /// (or it is parked there: activate or close it first).
    Held { holder: TerminalId, parked: bool },
    /// The process reporting the session runs in another pane.
    ForeignProcess { pane: TerminalId },
}

impl AppState {
    /// Fork (session binding): the terminal other than `except` whose agent
    /// session (live, launched or parked) is the id `id`. O(terminals).
    pub(crate) fn agent_session_holder(
        &self,
        except: Option<&TerminalId>,
        id: &str,
    ) -> Option<TerminalId> {
        self.terminals.values().find_map(|terminal| {
            (Some(&terminal.id) != except
                && terminal.persistable_agent_session().is_some_and(|session| {
                    session.session_ref.kind == crate::agent_resume::AgentSessionRefKind::Id
                        && session.session_ref.value == id
                }))
            .then(|| terminal.id.clone())
        })
    }

    /// Fork (session binding): the hard guard of the report setter (the
    /// `AgentSessionReported` event): the terminal other than the pane's
    /// that already holds the reported session id, if any. Callers that
    /// have evidence the holder is wrong release it first
    /// ([`App::claim_agent_session`]).
    pub(crate) fn reported_session_held_elsewhere(
        &self,
        pane_id: PaneId,
        session_ref: Option<&crate::agent_resume::AgentSessionRef>,
    ) -> Option<TerminalId> {
        let session_ref = session_ref.filter(|session_ref| {
            session_ref.kind == crate::agent_resume::AgentSessionRefKind::Id
        })?;
        let terminal_id = self
            .workspaces
            .iter()
            .find_map(|ws| ws.pane_state(pane_id))
            .map(|pane| pane.attached_terminal_id.clone())?;
        self.agent_session_holder(Some(&terminal_id), &session_ref.value)
    }

    /// Fork (session binding): every agent session id more than one
    /// terminal holds, with the terminals (sorted; empty when the invariant
    /// holds). [`AppState::assert_invariants_for_test`] checks it.
    pub(crate) fn agent_session_duplicates(&self) -> Vec<(String, Vec<TerminalId>)> {
        let mut by_id: std::collections::BTreeMap<String, Vec<TerminalId>> =
            std::collections::BTreeMap::new();
        for terminal in self.terminals.values() {
            if let Some(session) = terminal.persistable_agent_session().filter(|session| {
                session.session_ref.kind == crate::agent_resume::AgentSessionRefKind::Id
            }) {
                by_id
                    .entry(session.session_ref.value)
                    .or_default()
                    .push(terminal.id.clone());
            }
        }
        by_id
            .into_iter()
            .filter(|(_, terminals)| terminals.len() > 1)
            .map(|(id, mut terminals)| {
                terminals.sort_by(|a, b| a.as_str().cmp(b.as_str()));
                (id, terminals)
            })
            .collect()
    }
}

impl AppState {
    /// Fork (session binding): log each session id more than one restored
    /// or handed-off terminal records (saved before the one-pane rule): the
    /// next report from the session's own process, or `herdr agent rebind`,
    /// settles it. Nothing is changed here. Once, at startup.
    pub(crate) fn warn_duplicate_agent_sessions(&self) {
        for (session, terminals) in self.agent_session_duplicates() {
            tracing::warn!(
                session = %session,
                terminals = ?terminals,
                "panes record the same agent session; `herdr agent rebind <pane>` binds each to its own"
            );
        }
    }
}

impl App {
    /// Fork (session binding): where the current request's process runs;
    /// `None` for an in-process or delegated call, or a chain that cannot
    /// be walked to the root (the reporter already gone).
    pub(crate) fn peer_placement(&self) -> Option<PeerPlacement> {
        if self.agents_model.delegating > 0 {
            return None;
        }
        let peer = self.agents_model.caller_process?;
        let chain = crate::platform::process_ancestry_to_root(peer)?;
        Some(PeerPlacement::of_chain(&chain))
    }

    /// Fork (session binding): the pane whose terminal holds session `id`.
    pub(crate) fn pane_holding_session(&self, id: &str) -> Option<(usize, PaneId)> {
        let terminal_id = self.state.agent_session_holder(None, id)?;
        self.locate_terminal(&terminal_id)
            .map(|(ws_idx, _, pane_id)| (ws_idx, pane_id))
    }

    /// The process id of the pane's own process (its shell or agent).
    pub(crate) fn pane_process(&self, terminal_id: &TerminalId) -> Option<u32> {
        self.terminal_runtimes.get(terminal_id)?.child_pid()
    }

    /// Fork (session binding): the one gate before a pane's terminal names
    /// agent session `id`. `Ok(Some(holder))` when the session was taken
    /// from `holder` (its live records of it cleared), `Ok(None)` when no
    /// other terminal held it.
    ///
    /// - A pane bound to another session never moves to one whose
    ///   reporting process runs in another pane's tree.
    /// - Another terminal's parked record is never taken.
    /// - A report from a process in the claiming pane and not in the
    ///   holder's takes it (the live process is ours); `agent.rebind`
    ///   decides its own moves ([`App::handle_agent_rebind`]).
    /// - Anything else is refused while another terminal holds it.
    pub(crate) fn claim_agent_session(
        &mut self,
        terminal_id: &TerminalId,
        id: &str,
        claim: SessionClaim<'_>,
    ) -> Result<Option<TerminalId>, ClaimRefusal> {
        // A pane bound to another session never moves to one whose
        // reporting process runs in another pane's tree (a pane with no
        // session yet may take a report sent for it from elsewhere).
        let moves = self
            .state
            .terminals
            .get(terminal_id)
            .and_then(crate::terminal::TerminalState::persistable_agent_session)
            .is_some_and(|current| {
                current.session_ref.kind == crate::agent_resume::AgentSessionRefKind::Id
                    && current.session_ref.value != id
            });
        if let (true, SessionClaim::Report { chain: Some(chain) }) = (moves, claim) {
            if let Some(foreign) = self.state.terminals.keys().find(|other| {
                *other != terminal_id
                    && self
                        .pane_process(other)
                        .is_some_and(|pid| chain.contains(&pid))
            }) {
                return Err(ClaimRefusal::ForeignProcess {
                    pane: foreign.clone(),
                });
            }
        }
        let Some(holder) = self.state.agent_session_holder(Some(terminal_id), id) else {
            return Ok(None);
        };
        let parked = self
            .state
            .terminals
            .get(&holder)
            .is_some_and(|terminal| terminal.suspended_agent.is_some());
        if parked {
            return Err(ClaimRefusal::Held {
                holder,
                parked: true,
            });
        }
        let take = match claim {
            SessionClaim::Report { chain: Some(chain) } => {
                let ours = self
                    .pane_process(terminal_id)
                    .is_some_and(|pid| chain.contains(&pid));
                let theirs = self
                    .pane_process(&holder)
                    .is_some_and(|pid| chain.contains(&pid));
                ours && !theirs
            }
            SessionClaim::Report { chain: None } | SessionClaim::Lineage => false,
        };
        if !take {
            return Err(ClaimRefusal::Held {
                holder,
                parked: false,
            });
        }
        if let Some(terminal) = self.state.terminals.get_mut(&holder) {
            terminal.release_agent_session(id);
        }
        tracing::warn!(
            session = id,
            from = ?self.public_pane_of_terminal(&holder),
            to = ?self.public_pane_of_terminal(terminal_id),
            "an agent session another pane recorded moved to the pane whose process runs it"
        );
        self.state.mark_session_dirty();
        Ok(Some(holder))
    }

    /// Fork (session binding): [`Self::claim_agent_session`] logged; true
    /// when the terminal may name the session.
    pub(crate) fn claim_agent_session_logged(
        &mut self,
        terminal_id: &TerminalId,
        id: &str,
        claim: SessionClaim<'_>,
        what: &'static str,
    ) -> bool {
        match self.claim_agent_session(terminal_id, id, claim) {
            Ok(_) => true,
            Err(refusal) => {
                let (holder, parked, foreign) = match &refusal {
                    ClaimRefusal::Held { holder, parked } => (Some(holder), *parked, false),
                    ClaimRefusal::ForeignProcess { pane } => (Some(pane), false, true),
                };
                tracing::info!(
                    session = id,
                    pane = ?self.public_pane_of_terminal(terminal_id),
                    other = ?holder.and_then(|holder| self.public_pane_of_terminal(holder)),
                    parked,
                    foreign_process = foreign,
                    what,
                    "an agent session another pane records (or runs) is not bound here"
                );
                false
            }
        }
    }
}

// ----- agent.rebind ---------------------------------------------------------

fn claude_session(
    session_ref: crate::agent_resume::AgentSessionRef,
) -> crate::agent_resume::PersistedAgentSession {
    crate::agent_resume::PersistedAgentSession {
        source: "herdr:claude".into(),
        agent: "claude".into(),
        session_ref,
        transcript_path: None,
    }
}

fn is_claude_id(session: &crate::agent_resume::PersistedAgentSession) -> bool {
    (session.source.as_str(), session.agent.as_str()) == ("herdr:claude", "claude")
        && session.session_ref.kind == crate::agent_resume::AgentSessionRefKind::Id
}

impl App {
    /// `agent.rebind` (fork: session binding).
    pub(crate) fn handle_agent_rebind(
        &mut self,
        id: String,
        params: crate::api::schema::agent_rebind::AgentRebindParams,
    ) -> String {
        let result = self
            .rebind_agent(&params)
            .map(|rebind| crate::api::schema::ResponseResult::AgentRebind { rebind });
        Self::model_reply(id, result)
    }

    /// The session the live Claude agent in `terminal_id` runs, from its
    /// own records: the session its foreground command line names
    /// (`--resume`, `--session-id`), else the pane's recorded one, advanced
    /// to the newest session of its transcript's `continued-in` chain
    /// unless the pane started that session after the link was written (it
    /// was resumed in place). `None` for another agent, a parked or remote
    /// one, or no session at all. One process read; request paths only.
    pub(crate) fn derive_pane_claude_session(
        &self,
        terminal_id: &TerminalId,
    ) -> Option<crate::agent_resume::PersistedAgentSession> {
        let terminal = self.state.terminals.get(terminal_id)?;
        if terminal.suspended_agent.is_some()
            || terminal.agent_remote().is_some()
            || terminal.effective_known_agent() != Some(crate::detect::Agent::Claude)
        {
            return None;
        }
        let (argvs, _) = self.agent_process_argvs(terminal_id, true);
        let from_argv = argvs.into_iter().flatten().find_map(|argv| {
            crate::agent_resume::persisted_session_from_process_argv(
                crate::detect::Agent::Claude,
                &argv,
            )
        });
        let current = terminal.persistable_agent_session().filter(is_claude_id);
        let start = from_argv.or_else(|| current.clone()).filter(is_claude_id)?;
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

    fn rebind_agent(
        &mut self,
        params: &crate::api::schema::agent_rebind::AgentRebindParams,
    ) -> crate::app::agents_model::ModelResult<crate::api::schema::agent_rebind::AgentRebindResult>
    {
        use crate::app::agents_model::ModelError;
        let resolved = self.resolve_agent_target(&params.target).map_err(|err| {
            let body = self.agent_target_error_body(err);
            ModelError::new(&body.code, body.message)
        })?;
        let terminal_id = self
            .state
            .terminal_id_for_pane(resolved.ws_idx, resolved.pane_id)
            .ok_or_else(|| ModelError::new("agent_not_found", "the agent's pane is gone"))?;
        let pane = self
            .public_pane_id(resolved.ws_idx, resolved.pane_id)
            .unwrap_or_else(|| params.target.clone());
        let (parked, claude, remote, current) = {
            let terminal =
                self.state.terminals.get(&terminal_id).ok_or_else(|| {
                    ModelError::new("agent_not_found", "the agent's pane is gone")
                })?;
            (
                terminal.suspended_agent.is_some(),
                terminal.effective_known_agent() == Some(crate::detect::Agent::Claude),
                terminal.agent_remote().is_some(),
                terminal.persistable_agent_session().filter(is_claude_id),
            )
        };
        if parked {
            return Err(ModelError::new(
                "agent_parked",
                format!("{pane} is suspended; activate it first"),
            ));
        }
        if !claude || remote {
            return Err(ModelError::new(
                "not_claude",
                format!("{pane} runs no local Claude Code agent"),
            ));
        }
        let target = match params.session.as_deref().map(str::trim) {
            Some(value) => {
                let invalid =
                    || ModelError::new("invalid_session", format!("{value} is not a session id"));
                let session_ref = crate::agent_resume::AgentSessionRef::id(value)
                    .filter(|_| crate::agent_session_chain::is_session_id(value))
                    .ok_or_else(invalid)?;
                let session = claude_session(session_ref);
                self.state
                    .terminals
                    .get(&terminal_id)
                    .map(|terminal| terminal.attach_transcript_path(session.clone()))
                    .unwrap_or(session)
            }
            None => self.derive_pane_claude_session(&terminal_id).ok_or_else(|| {
                ModelError::new(
                    "session_unknown",
                    format!(
                        "herdr cannot tell which session {pane}'s Claude runs (its command line names none); pass --session <id>"
                    ),
                )
            })?,
        };
        let to = target.session_ref.value.clone();
        let from = current.map(|current| current.session_ref.value);
        let mut released = None;
        if let Some(holder) = self.state.agent_session_holder(Some(&terminal_id), &to) {
            let holder_pane = self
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
                    format!("{to} is parked in {holder_pane}; activate or close it first"),
                ));
            }
            // The holder's own process names another session: its binding
            // is the wrong one.
            let own = self
                .derive_pane_claude_session(&holder)
                .filter(|own| own.session_ref.value != to);
            if own.is_none() && !params.force {
                return Err(ModelError::new(
                    "session_held",
                    format!(
                        "{to} is bound to {holder_pane}, and nothing shows that is wrong; pass --force to move it"
                    ),
                ));
            }
            if let Some(terminal) = self.state.terminals.get_mut(&holder) {
                terminal.release_agent_session(&to);
            }
            let mut now = None;
            if let Some(own) = own {
                let own_id = own.session_ref.value.clone();
                if self.claim_agent_session_logged(
                    &holder,
                    &own_id,
                    SessionClaim::Lineage,
                    "rebind",
                ) && self
                    .state
                    .terminals
                    .get_mut(&holder)
                    .is_some_and(|terminal| terminal.rebind_agent_session(own))
                {
                    self.note_claude_session_start(&holder, &own_id);
                    now = Some(own_id);
                }
            }
            tracing::warn!(
                session = %to,
                from_pane = %holder_pane,
                to_pane = %pane,
                holder_now = ?now,
                forced = params.force,
                "agent rebind: took the session from the pane holding it"
            );
            released = Some(crate::api::schema::agent_rebind::AgentRebindReleased {
                pane_id: holder_pane,
                session: now,
            });
        }
        let changed = from.as_deref() != Some(to.as_str());
        if changed || released.is_some() {
            let lineage = changed
                && self
                    .state
                    .terminals
                    .get(&terminal_id)
                    .is_some_and(|terminal| {
                        terminal
                            .persistable_agent_session()
                            .filter(is_claude_id)
                            .is_some_and(|current| {
                                crate::agent_session_chain::is_later_in_chain(&current, &to)
                            })
                    });
            if !self
                .state
                .terminals
                .get_mut(&terminal_id)
                .is_some_and(|terminal| terminal.rebind_agent_session(target))
            {
                return Err(ModelError::new(
                    "not_claude",
                    format!("{pane} runs no local Claude Code agent"),
                ));
            }
            self.note_claude_session_start(&terminal_id, &to);
            // Queued and quiet messages follow only the pane's own
            // conversation (not the session it was wrongly bound to).
            if let (true, Some(from)) = (lineage, from.as_deref()) {
                self.follow_queued_session(from, &to);
            }
            self.state.mark_session_dirty();
            tracing::info!(
                pane = %pane,
                from = ?from,
                to = %to,
                forced = params.force,
                "agent rebind: the pane's agent session is bound"
            );
        }
        Ok(crate::api::schema::agent_rebind::AgentRebindResult {
            pane_id: pane,
            from,
            session: to,
            changed,
            released,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_chain_without_the_background_host_is_kept_whole() {
        crate::agent_session_chain::test_support::use_roster(None);
        let placement = PeerPlacement::of_chain(&[40, 30, 1]);
        assert_eq!(
            placement,
            PeerPlacement {
                chain: vec![40, 30],
                background: false,
                worker_session: None,
            }
        );
    }
}
