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
//! command line read, `agent.rebind`) plan a claim first
//! ([`App::plan_agent_session_claim`]); nothing changes until the claim is
//! accepted. The report setter (the `AgentSessionReported` event, in
//! [`AppState`]) refuses an id another terminal holds unless the handler
//! granted that move ([`SessionClaimGrant`]), and releases the holders only
//! once the report was applied, so a rejected (stale) report leaves every
//! binding as it was. `pane.report_agent` never binds a held id.
//! Restore, handoff and herdr's own launches keep their saved or chosen
//! sessions; a duplicate they bring is logged
//! ([`AppState::warn_duplicate_agent_sessions`], [`App::warn_if_session_held`])
//! and settled by the next report from the session's own process or by
//! `agent.rebind`.
//!
//! A claim moves a session from the panes holding it only on evidence those
//! bindings are wrong: the reporting process runs in the claiming pane and
//! in none of theirs (`agent.rebind` also when each holder's own process
//! names another session, or with `force`). A pane bound to a session never
//! switches to one whose reporting process runs in another pane's tree.
//!
//! Claude's background host is placed by process, not by environment: its
//! daemon stays the child of the Claude that started it, so every worker's
//! chain passes that Claude's pane, and Claude drops
//! `CLAUDE_CODE_SESSION_KIND` from the hooks and MCP servers it runs. A
//! chain is cut where it enters the host ([`PeerPlacement`], checked against
//! the rosters of every Claude config directory the panes use and against
//! the processes' own command lines); a worker's requests belong to the
//! pane bound to the worker's session, and to no pane when none is.

mod rebind;

use std::path::PathBuf;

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
    /// The walk reached the root (launchd or init): the chain is whole.
    pub(crate) rooted: bool,
}

impl PeerPlacement {
    /// `chain` (nearest first) placed against Claude's background host as
    /// the rosters at `rosters` describe it.
    pub(crate) fn of_chain(chain: &[u32], rooted: bool, rosters: &[PathBuf]) -> Self {
        let mut chain: Vec<u32> = chain.iter().copied().filter(|&pid| pid > 1).collect();
        match crate::agent_session_chain::background_host_cut(&chain, rosters) {
            Some(cut) => {
                chain.truncate(cut.index);
                Self {
                    chain,
                    background: true,
                    worker_session: cut.session_id,
                    rooted,
                }
            }
            None => Self {
                chain,
                background: false,
                worker_session: None,
                rooted,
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

/// Fork (session binding): the move a report handler allowed for the
/// `AgentSessionReported` event it is about to send: `terminal` may take
/// `session` from `release`, which lose it only once the report applied.
/// Taken by that event (runtime only).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct SessionClaimGrant {
    pub(crate) terminal: TerminalId,
    pub(crate) session: String,
    pub(crate) release: Vec<TerminalId>,
}

fn is_id(session_ref: &crate::agent_resume::AgentSessionRef) -> bool {
    session_ref.kind == crate::agent_resume::AgentSessionRefKind::Id
}

impl AppState {
    /// Fork (session binding): every terminal other than `except` whose
    /// agent session (live, launched or parked) is the id `id`, in id
    /// order. O(terminals).
    pub(crate) fn agent_session_holders(
        &self,
        except: Option<&TerminalId>,
        id: &str,
    ) -> Vec<TerminalId> {
        let mut holders: Vec<TerminalId> = self
            .terminals
            .values()
            .filter(|terminal| {
                Some(&terminal.id) != except
                    && terminal.persistable_agent_session().is_some_and(|session| {
                        is_id(&session.session_ref) && session.session_ref.value == id
                    })
            })
            .map(|terminal| terminal.id.clone())
            .collect();
        holders.sort_by(|a, b| a.as_str().cmp(b.as_str()));
        holders
    }

    /// Fork (session binding): one terminal other than `except` holding
    /// `id`, if any.
    pub(crate) fn agent_session_holder(
        &self,
        except: Option<&TerminalId>,
        id: &str,
    ) -> Option<TerminalId> {
        self.agent_session_holders(except, id).into_iter().next()
    }

    fn pane_terminal_id(&self, pane_id: PaneId) -> Option<TerminalId> {
        self.workspaces
            .iter()
            .find_map(|ws| ws.pane_state(pane_id))
            .map(|pane| pane.attached_terminal_id.clone())
    }

    /// Fork (session binding): the terminals other than the pane's that
    /// hold the reported session id (empty: none, or not an id).
    pub(crate) fn reported_session_held_elsewhere(
        &self,
        pane_id: PaneId,
        session_ref: Option<&crate::agent_resume::AgentSessionRef>,
    ) -> Vec<TerminalId> {
        let (Some(session_ref), Some(terminal_id)) = (
            session_ref.filter(|session_ref| is_id(session_ref)),
            self.pane_terminal_id(pane_id),
        ) else {
            return Vec::new();
        };
        self.agent_session_holders(Some(&terminal_id), &session_ref.value)
    }

    /// Fork (session binding): the hard guard of the report setter. `Ok`
    /// with the holders to release once the report applied (all of them
    /// granted), or `Err` with the holders when any is not granted.
    pub(crate) fn admit_reported_session(
        &self,
        pane_id: PaneId,
        session_ref: Option<&crate::agent_resume::AgentSessionRef>,
        grant: Option<&SessionClaimGrant>,
    ) -> Result<Vec<TerminalId>, Vec<TerminalId>> {
        let holders = self.reported_session_held_elsewhere(pane_id, session_ref);
        if holders.is_empty() {
            return Ok(holders);
        }
        let granted = grant.is_some_and(|grant| {
            Some(&grant.terminal) == self.pane_terminal_id(pane_id).as_ref()
                && session_ref.is_some_and(|session_ref| session_ref.value == grant.session)
                && holders.iter().all(|holder| grant.release.contains(holder))
        });
        if granted {
            Ok(holders)
        } else {
            Err(holders)
        }
    }

    /// Fork (session binding): after the report setter ran, the granted
    /// holders lose `session` when the pane now names it; a report the
    /// setter did not apply (stale, gated) leaves them as they were.
    pub(crate) fn release_after_accepted_report(
        &mut self,
        pane_id: PaneId,
        session: &str,
        release: &[TerminalId],
    ) {
        if release.is_empty() {
            return;
        }
        let accepted = self
            .pane_terminal_id(pane_id)
            .and_then(|terminal_id| self.terminals.get(&terminal_id))
            .and_then(crate::terminal::TerminalState::persistable_agent_session)
            .is_some_and(|current| {
                is_id(&current.session_ref) && current.session_ref.value == session
            });
        if !accepted {
            tracing::info!(
                session,
                "the report naming a session other panes hold was not applied; they keep it"
            );
            return;
        }
        for holder in release {
            if let Some(terminal) = self.terminals.get_mut(holder) {
                terminal.release_agent_session(session);
            }
        }
        tracing::warn!(
            session,
            released = ?release,
            "an agent session other panes recorded moved to the pane whose process runs it"
        );
        self.mark_session_dirty();
    }

    /// Fork (session binding): every agent session id more than one
    /// terminal holds, with the terminals (sorted; empty when the invariant
    /// holds). [`AppState::assert_invariants_for_test`] checks it.
    pub(crate) fn agent_session_duplicates(&self) -> Vec<(String, Vec<TerminalId>)> {
        let mut by_id: std::collections::BTreeMap<String, Vec<TerminalId>> =
            std::collections::BTreeMap::new();
        for terminal in self.terminals.values() {
            if let Some(session) = terminal
                .persistable_agent_session()
                .filter(|session| is_id(&session.session_ref))
            {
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
    /// Fork (session binding): the rosters of Claude's background host to
    /// check: the configured Claude directory's and the one next to each
    /// Claude config directory a pane's transcript lives under. No
    /// transcript search: only paths the panes already know. O(terminals).
    pub(crate) fn claude_roster_paths(&self) -> Vec<PathBuf> {
        let mut paths: Vec<PathBuf> = crate::agent_session_chain::default_roster()
            .into_iter()
            .collect();
        for terminal in self.state.terminals.values() {
            let Some(session) = terminal
                .persistable_agent_session()
                .filter(crate::agent_session_chain::is_claude_id)
            else {
                continue;
            };
            if let Some(path) = session
                .transcript_path
                .as_deref()
                .and_then(crate::agent_session_chain::roster_path_of_transcript)
            {
                if !paths.contains(&path) {
                    paths.push(path);
                }
            }
        }
        paths
    }

    /// Fork (session binding): where the current request's process runs,
    /// placed once per request (cached for the peer until the next
    /// request); `None` for an in-process or delegated call or a request
    /// without a socket peer. The chain may be partial (`rooted` false)
    /// when a parent is gone.
    pub(crate) fn peer_placement_any(&self) -> Option<PeerPlacement> {
        if self.agents_model.delegating > 0 {
            return None;
        }
        let peer = self.agents_model.caller_process?;
        if let Some((cached_peer, placement)) = self.agents_model.peer_placement.borrow().as_ref() {
            if *cached_peer == peer {
                return Some(placement.clone());
            }
        }
        let (chain, rooted) = match crate::platform::process_ancestry_to_root(peer) {
            Some(chain) => (chain, true),
            None => (crate::platform::process_ancestry(peer), false),
        };
        let placement = PeerPlacement::of_chain(&chain, rooted, &self.claude_roster_paths());
        *self.agents_model.peer_placement.borrow_mut() = Some((peer, placement.clone()));
        Some(placement)
    }

    /// Fork (session binding): [`Self::peer_placement_any`] when the chain
    /// is whole (the reporter is still there to place).
    pub(crate) fn peer_placement(&self) -> Option<PeerPlacement> {
        self.peer_placement_any()
            .filter(|placement| placement.rooted)
    }

    /// Fork (session binding): for a request from inside Claude's
    /// background host, the pane bound to the worker's session:
    /// `Some(Some(pane))`, or `Some(None)` when no pane holds it (the
    /// request is no pane's: the HERDR_PANE_ID it carries is the daemon's
    /// starter). `None` when the request is not from the host.
    pub(crate) fn background_peer_pane(&self) -> Option<Option<(usize, PaneId)>> {
        let placement = self.peer_placement_any()?;
        if !placement.background {
            return None;
        }
        Some(
            placement
                .worker_session
                .as_deref()
                .and_then(|session| self.pane_holding_session(session)),
        )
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

    /// Fork (session binding): the one check before a pane's terminal
    /// names agent session `id`. Changes nothing: `Ok(holders)` are the
    /// terminals the claim may take the session from once it is accepted
    /// (empty when none holds it).
    ///
    /// - A pane bound to another session never switches to one whose
    ///   reporting process runs in another pane's tree.
    /// - A parked record elsewhere is never taken.
    /// - A report from a process in the claiming pane and in none of the
    ///   holders' takes it (the live process is ours); `agent.rebind`
    ///   decides its own moves.
    /// - Anything else is refused while another terminal holds it.
    pub(crate) fn plan_agent_session_claim(
        &self,
        terminal_id: &TerminalId,
        id: &str,
        claim: SessionClaim<'_>,
    ) -> Result<Vec<TerminalId>, ClaimRefusal> {
        let is_switching_session = self
            .state
            .terminals
            .get(terminal_id)
            .and_then(crate::terminal::TerminalState::persistable_agent_session)
            .is_some_and(|current| is_id(&current.session_ref) && current.session_ref.value != id);
        if let (true, SessionClaim::Report { chain: Some(chain) }) = (is_switching_session, claim) {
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
        let holders = self.state.agent_session_holders(Some(terminal_id), id);
        let Some(first) = holders.first().cloned() else {
            return Ok(holders);
        };
        if let Some(parked) = holders.iter().find(|holder| {
            self.state
                .terminals
                .get(*holder)
                .is_some_and(|terminal| terminal.suspended_agent.is_some())
        }) {
            return Err(ClaimRefusal::Held {
                holder: parked.clone(),
                parked: true,
            });
        }
        let take = match claim {
            SessionClaim::Report { chain: Some(chain) } => {
                let ours = self
                    .pane_process(terminal_id)
                    .is_some_and(|pid| chain.contains(&pid));
                let theirs = holders.iter().any(|holder| {
                    self.pane_process(holder)
                        .is_some_and(|pid| chain.contains(&pid))
                });
                ours && !theirs
            }
            SessionClaim::Report { chain: None } | SessionClaim::Lineage => false,
        };
        if take {
            Ok(holders)
        } else {
            Err(ClaimRefusal::Held {
                holder: first,
                parked: false,
            })
        }
    }

    /// Fork (session binding): a claim that may not take a session from
    /// anyone ([`SessionClaim::Lineage`]); logged at info when refused.
    /// True when the terminal may name the session.
    pub(crate) fn may_bind_agent_session(
        &self,
        terminal_id: &TerminalId,
        id: &str,
        what: &'static str,
    ) -> bool {
        match self.plan_agent_session_claim(terminal_id, id, SessionClaim::Lineage) {
            Ok(_) => true,
            Err(refusal) => {
                self.log_claim_refusal(terminal_id, id, &refusal, what);
                false
            }
        }
    }

    pub(crate) fn log_claim_refusal(
        &self,
        terminal_id: &TerminalId,
        id: &str,
        refusal: &ClaimRefusal,
        what: &'static str,
    ) {
        let (other, parked, foreign) = match refusal {
            ClaimRefusal::Held { holder, parked } => (holder, *parked, false),
            ClaimRefusal::ForeignProcess { pane } => (pane, false, true),
        };
        tracing::info!(
            session = id,
            pane = ?self.public_pane_of_terminal(terminal_id),
            other = ?self.public_pane_of_terminal(other),
            parked,
            foreign_process = foreign,
            what,
            "an agent session another pane records (or runs) is not bound here"
        );
    }

    /// Fork (session binding): a launch or reopen herdr makes with its own
    /// chosen session keeps it; a session another pane already records is
    /// logged so the duplicate is visible (`agent rebind` settles it).
    pub(crate) fn warn_if_session_held(
        &self,
        terminal_id: &TerminalId,
        id: &str,
        what: &'static str,
    ) {
        let holders = self.state.agent_session_holders(Some(terminal_id), id);
        if !holders.is_empty() {
            tracing::warn!(
                session = id,
                pane = ?self.public_pane_of_terminal(terminal_id),
                holders = ?holders,
                what,
                "herdr bound a session other panes record"
            );
        }
    }

    /// Fork (session binding): the pane's own Claude process reported
    /// `session` now (its report applied; the reporter ran in the pane).
    /// [`Self::derive_pane_claude_session`] prefers it over an older
    /// command line (a `/clear` after `--resume`). Runtime only.
    pub(crate) fn note_own_session_report(&mut self, terminal_id: &TerminalId, session: &str) {
        let terminals = &self.state.terminals;
        self.agents_model
            .own_session_reports
            .retain(|id, _| terminals.contains_key(id));
        self.agents_model.own_session_reports.insert(
            terminal_id.clone(),
            (session.to_string(), crate::codex_sessions::now_unix_ms()),
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_chain_without_the_background_host_is_kept_whole() {
        crate::agent_session_chain::test_support::use_roster(None);
        let placement = PeerPlacement::of_chain(&[40, 30, 1], true, &[]);
        assert_eq!(
            placement,
            PeerPlacement {
                chain: vec![40, 30],
                background: false,
                worker_session: None,
                rooted: true,
            }
        );
    }
}
