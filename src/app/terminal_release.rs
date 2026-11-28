//! Fork (suspended release): a suspended agent's pane gives back its shell
//! and pseudo-terminal, and takes a new one when the agent is activated.
//!
//! A parked agent keeps only an idle shell in its pane, yet every shell holds
//! one pseudo-terminal and the OS caps them (macOS `kern.tty.ptmx_max`, 511 by
//! default). With `[agents] release_suspended_terminals` on (the default), a
//! suspended pane with an idle shell has no terminal runtime at all: no PTY,
//! no shell. "Released" is derived, never stored: a suspended record and no
//! entry in `App::terminal_runtimes` (a pane that failed to restore, with a
//! `restore_error`, is not released; it shows its error).
//!
//! - A cold restore never starts a shell for a suspended pane
//!   (src/persist/restore.rs).
//! - A live handoff does not adopt the shell of a suspended pane whose exit
//!   was observed and whose shell is idle (at its prompt, alone in its
//!   session): the importer keeps its descriptor and, only once the handoff
//!   committed, closes it and ends the session off the main thread
//!   ([`App::release_handoff_shells`]). Before the commit a rollback keeps
//!   the old server's shells untouched.
//! - While herdr runs, a suspended pane gives its shell back once the
//!   agent's exit settled ([`crate::terminal::SUSPENDED_RELEASE_SETTLE`]) and the shell sits
//!   idle ([`App::release_suspended_terminals`], at most
//!   [`RELEASES_PER_PASS`] per pass, O(1) when not due). The runtime it
//!   shuts down still sends its `PaneDied`; that exit is owed
//!   ([`TerminalReleaseRuntime::owed_exits`]) and closes nothing
//!   ([`App::take_released_runtime_exit`]).
//! - Activation of a released pane starts a shell first
//!   ([`App::reacquire_terminal`]); the record is taken only once the shell
//!   runs, so a failure (no pseudo-terminal left, the directory gone) keeps
//!   the agent suspended with a typed, retryable error.
//! - Reads and typed input of a released pane answer `terminal_released`
//!   (keys from a client are ignored, as for any pane without a runtime).
//!
//! A failed `openpty` that means the pseudo-terminals ran out is reported
//! readably ([`App::describe_spawn_error`], src/pty/exhausted.rs).

use crate::layout::PaneId;
use crate::terminal::{TerminalId, TerminalState};

use super::agent_suspend::AgentActivateError;
use super::App;

/// The error code of a read or input on a released pane.
pub(crate) const TERMINAL_RELEASED: &str = "terminal_released";

/// What a released pane shows in the panes layout (the tabs layout draws
/// its own suspended view).
pub(crate) const RELEASED_PLACEHOLDER: &str =
    "\u{23f8} suspended \u{2014} terminal released; activate to resume";

/// Whether `terminal` is released: suspended, no runtime and no restore
/// error. The one predicate every surface uses.
pub(crate) fn terminal_released(terminal: &TerminalState, has_runtime: bool) -> bool {
    !has_runtime && terminal.restore_error.is_none() && terminal.suspended_agent.is_some()
}

/// A handed-off shell the importer did not adopt: its master descriptor
/// (kept open until the handoff commits) and its session leader.
#[cfg(unix)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct ReleasedHandoffShell {
    pub(crate) master_fd: std::os::fd::RawFd,
    pub(crate) child_pid: u32,
}

/// Of the shells `pids`, the idle ones: the shell is the foreground job at
/// its prompt (no foreground job of its own) and the only process of its
/// session (no background job, nothing it started). Only an idle shell is
/// ever ended. One process-table scan for all of them.
pub(crate) fn idle_shell_pids(pids: &[u32]) -> std::collections::HashSet<u32> {
    classify_shells(pids).idle
}

/// [`idle_shell_pids`] with the refusals counted by reason, for the logs.
#[derive(Debug, Default)]
pub(crate) struct ShellIdleness {
    pub(crate) idle: std::collections::HashSet<u32>,
    /// Another process shares the session (a background job, a prompt
    /// helper), or the session could not be read.
    pub(crate) session_busy: usize,
    /// Alone, but not at its prompt (a foreground job, not a shell).
    pub(crate) not_at_prompt: usize,
}

/// Classify the shells `pids` (one process-table scan).
pub(crate) fn classify_shells(pids: &[u32]) -> ShellIdleness {
    let mut out = ShellIdleness::default();
    if pids.is_empty() {
        return out;
    }
    let sessions = crate::platform::session_process_counts(pids);
    for &pid in pids {
        if sessions.get(&pid) != Some(&1) {
            out.session_busy += 1;
        } else if crate::platform::available_pane_shell(pid).is_none() {
            out.not_at_prompt += 1;
        } else {
            out.idle.insert(pid);
        }
    }
    out
}

impl App {
    /// Whether the pane `pane_id` of workspace `ws_idx` is released.
    pub(crate) fn pane_terminal_released(&self, ws_idx: usize, pane_id: PaneId) -> bool {
        let Some(terminal_id) = self
            .state
            .workspaces
            .get(ws_idx)
            .and_then(|workspace| workspace.terminal_id(pane_id))
        else {
            return false;
        };
        self.state
            .terminals
            .get(terminal_id)
            .is_some_and(|terminal| {
                terminal_released(terminal, self.terminal_runtimes.get(terminal_id).is_some())
            })
    }

    /// The `terminal_released` message for a read or input on the pane, when
    /// it is released.
    pub(crate) fn released_terminal_message(
        &self,
        ws_idx: usize,
        pane_id: PaneId,
    ) -> Option<String> {
        if !self.pane_terminal_released(ws_idx, pane_id) {
            return None;
        }
        let pane = self
            .public_pane_id(ws_idx, pane_id)
            .unwrap_or_else(|| pane_id.raw().to_string());
        Some(format!(
            "pane {pane} hosts a suspended agent whose terminal was released (no shell runs there); activate the agent to use it"
        ))
    }

    /// Start a new shell for the released pane `pane_id` (terminal
    /// `terminal_id`) at the size a pane there gets, in its saved directory
    /// (recreated under the home when it is gone). The suspended record is
    /// not touched: on failure the agent stays suspended.
    pub(super) fn reacquire_terminal(
        &mut self,
        target: &str,
        ws_idx: usize,
        pane_id: PaneId,
        terminal_id: &TerminalId,
    ) -> Result<(), AgentActivateError> {
        let not_found = || {
            AgentActivateError::Target(super::terminal_targets::TerminalTargetError::NotFound {
                target: target.to_string(),
            })
        };
        let cwd = self
            .state
            .terminals
            .get(terminal_id)
            .map(|terminal| terminal.cwd.clone())
            .ok_or_else(not_found)?;
        let cwd_recreated = !cwd.is_dir() && super::missing_cwd::recreate_missing_cwd(&cwd);
        if !cwd.is_dir() {
            return Err(AgentActivateError::CwdUnavailable {
                target: target.to_string(),
                cwd: cwd.display().to_string(),
            });
        }
        let (rows, cols) = self
            .state
            .new_pane_size(crate::ui::NewPanePlacement::Existing {
                ws_idx,
                pane: pane_id,
            });
        let launch_env = self
            .pane_launch_env(ws_idx, pane_id, Vec::new())
            .ok_or_else(not_found)?;
        let runtime = match crate::terminal::TerminalRuntime::spawn(
            pane_id,
            rows,
            cols,
            cwd,
            self.state.pane_scrollback_limit_bytes,
            self.state.host_terminal_theme,
            self.pane_host_terminal_appearance(),
            crate::pane::PaneShellConfig::new(&self.state.default_shell, self.state.shell_mode),
            &launch_env,
            self.event_tx.clone(),
            self.render_notify.clone(),
            self.render_dirty.clone(),
        ) {
            Ok(runtime) => runtime,
            Err(err) => {
                let reason = self.describe_spawn_error(&err);
                tracing::warn!(
                    event = "agent.activate.terminal",
                    pane = pane_id.raw(),
                    terminal = %terminal_id,
                    err = %reason,
                    "could not start a terminal for a released suspended pane; it stays suspended"
                );
                return Err(AgentActivateError::TerminalUnavailable {
                    target: target.to_string(),
                    reason,
                });
            }
        };
        self.terminal_runtimes.insert(terminal_id.clone(), runtime);
        if let Some(terminal) = self.state.terminals.get_mut(terminal_id) {
            // A pane that failed to restore (its directory was gone then)
            // runs again.
            terminal.restore_error = None;
            terminal.revision = terminal.revision.saturating_add(1);
        }
        if cwd_recreated {
            self.note_recreated_cwd(terminal_id, true);
        }
        self.render_dirty.request_generic();
        self.render_notify.notify_one();
        Ok(())
    }

    /// `err` from starting a pane's shell, for a person: a failed `openpty`
    /// that means the pseudo-terminals ran out says so, with the limit, how
    /// many herdr holds (and how many of those belong to suspended agents)
    /// and how to raise it. Anything else as is. O(panes), on errors only.
    pub(crate) fn describe_spawn_error(&self, err: &std::io::Error) -> String {
        let Some(exhausted) = crate::pty::exhausted::PtyExhausted::of(err) else {
            return err.to_string();
        };
        let held = self.terminal_runtimes.len();
        let suspended = self
            .state
            .terminals
            .iter()
            .filter(|(terminal_id, terminal)| {
                terminal.suspended_agent.is_some()
                    && self.terminal_runtimes.get(terminal_id).is_some()
            })
            .count();
        exhausted.describe(held, suspended)
    }

    /// Fork (suspended release): once a live handoff committed, give back the
    /// handed-off shells the restore did not adopt: close their descriptors
    /// and end their sessions (hangup, then terminate, then kill) on a
    /// background thread. Never before the commit: a rollback keeps the old
    /// server's shells.
    #[cfg(unix)]
    pub(crate) fn release_handoff_shells(&mut self) {
        let shells = std::mem::take(&mut self.released_handoff_shells);
        if shells.is_empty() {
            return;
        }
        let mut pids = Vec::with_capacity(shells.len());
        for shell in shells {
            // SAFETY: the descriptor came over the handoff socket for this
            // pane and nothing else adopted it.
            drop(unsafe {
                <std::os::fd::OwnedFd as std::os::fd::FromRawFd>::from_raw_fd(shell.master_fd)
            });
            pids.push(shell.child_pid);
        }
        tracing::info!(
            event = "agent.suspend.release",
            shells = pids.len(),
            "releasing the idle shells of suspended panes taken over by the handoff"
        );
        if let Err(err) =
            crate::thread_spawn::spawn_named("herdr-release-shells", move || end_shells(&pids))
        {
            tracing::warn!(
                event = "agent.suspend.release",
                err = %err,
                "failed to spawn the suspended shell release thread"
            );
        }
    }
}

/// Hang up, then terminate, then kill the shells `pids` (each alone in its
/// session), 250 ms apart, all at once.
#[cfg(unix)]
fn end_shells(pids: &[u32]) {
    let grace = std::time::Duration::from_millis(250);
    let mut alive: Vec<u32> = pids.to_vec();
    for signal in [
        crate::platform::Signal::Hangup,
        crate::platform::Signal::Terminate,
        crate::platform::Signal::Kill,
    ] {
        crate::platform::signal_processes(&alive, signal);
        let deadline = std::time::Instant::now() + grace;
        loop {
            alive.retain(|pid| crate::platform::process_exists(*pid));
            if alive.is_empty() || std::time::Instant::now() >= deadline {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        if alive.is_empty() {
            return;
        }
    }
    // A shell whose parent (the old server) has not reaped it yet still
    // shows; it is gone once that server exits.
    tracing::info!(
        event = "agent.suspend.release",
        remaining = alive.len(),
        "released suspended shells not yet reaped after the kill"
    );
}

/// A pane whose shell was busy (typing, a job, another process in its
/// session, an overlay) is looked at again after this.
pub(crate) const RELEASE_RETRY: std::time::Duration = std::time::Duration::from_secs(30);
/// At most this many shells are ended per pass (the session escalation
/// runs off the loop); the rest are due at once on the next pass.
pub(crate) const RELEASES_PER_PASS: usize = 4;

/// Fork (suspended release): the live release pass's state.
#[derive(Debug, Default)]
pub(crate) struct TerminalReleaseRuntime {
    /// When the next pass runs: the earliest record's `release_check_at`
    /// (set again when an exit is observed); `None`: nothing to look at.
    pub(crate) next_scan: Option<std::time::Instant>,
    /// Per pane: the exits (`PaneDied`) still owed by runtimes the pass shut
    /// down. Such an exit closes nothing, also once the pane has a newer
    /// shell. Kept until consumed; dropped once the pane is gone.
    pub(crate) owed_exits: std::collections::HashMap<PaneId, u32>,
}

impl App {
    /// The loop deadline of the live release pass: O(1); `None` while no
    /// suspended pane waits to give its shell back.
    pub(crate) fn next_terminal_release_deadline(&self) -> Option<std::time::Instant> {
        if !self.agents_config.release_suspended_terminals {
            return None;
        }
        self.terminal_release.next_scan
    }

    /// An agent process exit was observed somewhere: a suspended record may
    /// now be due [`crate::terminal::SUSPENDED_RELEASE_SETTLE`] from now. O(1).
    pub(crate) fn note_agent_exit_for_release(&mut self, now: std::time::Instant) {
        let at = now + crate::terminal::SUSPENDED_RELEASE_SETTLE;
        self.terminal_release.next_scan = Some(
            self.terminal_release
                .next_scan
                .map_or(at, |next| next.min(at)),
        );
    }

    /// Fork (suspended release): give back the idle shells of suspended
    /// panes once their agent's exit has settled ([`crate::terminal::SUSPENDED_RELEASE_SETTLE`]
    /// after it was observed): the parked agent settled (no escalation,
    /// forced exit, restart or wake), no relaunch mark, not a popup or an
    /// overlay, the user not typing there, and the shell idle at its prompt,
    /// alone in its session. Runs only when due; at most
    /// [`RELEASES_PER_PASS`] shells per pass. Returns whether one went.
    pub(crate) fn release_suspended_terminals(&mut self, now: std::time::Instant) -> bool {
        self.release_suspended_terminals_with(now, idle_shells)
    }

    pub(crate) fn release_suspended_terminals_with(
        &mut self,
        now: std::time::Instant,
        idle: impl FnOnce(&[(TerminalId, Option<u32>)]) -> std::collections::HashSet<TerminalId>,
    ) -> bool {
        if !self.agents_config.release_suspended_terminals
            || self.terminal_release.next_scan.is_none_or(|at| now < at)
        {
            return false;
        }
        self.prune_owed_exits();
        // Due records, after the state-only guards.
        let mut due = Vec::new();
        let mut used_after_exit = 0usize;
        for terminal in self.state.terminals.values_mut() {
            // Input into the shell since the exit (the user's or a
            // programmatic write): it may hold state the user made.
            let last_input = terminal
                .turn()
                .last_client_input()
                .max(terminal.turn().last_programmatic());
            let resuming = terminal.agent_resuming.is_some();
            let Some(record) = terminal.suspended_agent.as_mut() else {
                continue;
            };
            let Some(at) = record.release_check_at() else {
                continue;
            };
            if now < at {
                continue;
            }
            if !record.settled_for_release(now) || resuming {
                record.set_release_check_at(Some(now + RELEASE_RETRY));
                continue;
            }
            let Some(exited) = record.exit_observed_at() else {
                record.set_release_check_at(Some(now + RELEASE_RETRY));
                continue;
            };
            if last_input.is_some_and(|input| input > exited) {
                record.set_release_check_at(None);
                used_after_exit += 1;
                continue;
            }
            due.push((terminal.id.clone(), exited));
        }
        if due.is_empty() {
            if used_after_exit > 0 {
                tracing::debug!(
                    event = "agent.suspend.release.pass",
                    used_after_exit,
                    "suspended panes whose shell was used after the exit keep it"
                );
            }
            self.schedule_next_release_scan();
            return false;
        }
        let due_ids: Vec<TerminalId> = due.iter().map(|(id, _)| id.clone()).collect();
        let panes = self.panes_by_terminal(&due_ids);
        let popup = self
            .state
            .popup_pane
            .as_ref()
            .map(|popup| popup.terminal_id.clone());
        let mut probe = Vec::new();
        let mut busy_guard = 0usize;
        for (terminal_id, exited) in due {
            let retry = |app: &mut App| {
                if let Some(record) = app
                    .state
                    .terminals
                    .get_mut(&terminal_id)
                    .and_then(|terminal| terminal.suspended_agent.as_mut())
                {
                    record.set_release_check_at(Some(now + RELEASE_RETRY));
                }
            };
            let Some(runtime) = self.terminal_runtimes.get(&terminal_id) else {
                // Released already (a restore, a handoff): nothing to give.
                if let Some(record) = self
                    .state
                    .terminals
                    .get_mut(&terminal_id)
                    .and_then(|terminal| terminal.suspended_agent.as_mut())
                {
                    record.set_release_check_at(None);
                }
                continue;
            };
            let Some(&(_, pane_id)) = panes.get(&terminal_id) else {
                retry(self);
                continue;
            };
            // A client keystroke since the exit keeps the shell for good.
            if runtime
                .last_user_input()
                .is_some_and(|input| input > exited)
            {
                if let Some(record) = self
                    .state
                    .terminals
                    .get_mut(&terminal_id)
                    .and_then(|terminal| terminal.suspended_agent.as_mut())
                {
                    record.set_release_check_at(None);
                }
                used_after_exit += 1;
                continue;
            }
            if popup.as_ref() == Some(&terminal_id)
                || self.overlay_panes.contains_key(&pane_id)
                || super::typing_guard::runtime_typing_block(None, runtime, now).is_some()
            {
                busy_guard += 1;
                retry(self);
                continue;
            }
            probe.push((terminal_id, runtime.child_pid()));
        }
        let probed = probe.len();
        let idle = if probe.is_empty() {
            std::collections::HashSet::new()
        } else {
            idle(&probe)
        };
        tracing::debug!(
            event = "agent.suspend.release.pass",
            probed,
            idle = idle.len(),
            busy_shell = probed - probe.iter().filter(|(id, _)| idle.contains(id)).count(),
            busy_guard,
            used_after_exit,
            "suspended release pass"
        );
        let mut released = 0;
        let mut changed = false;
        for (terminal_id, _) in probe {
            if !idle.contains(&terminal_id) {
                if let Some(record) = self
                    .state
                    .terminals
                    .get_mut(&terminal_id)
                    .and_then(|terminal| terminal.suspended_agent.as_mut())
                {
                    record.set_release_check_at(Some(now + RELEASE_RETRY));
                }
                continue;
            }
            if released == RELEASES_PER_PASS {
                // Still due: the next pass takes it at once.
                continue;
            }
            let Some(&(ws_idx, pane_id)) = panes.get(&terminal_id) else {
                continue;
            };
            self.release_terminal(ws_idx, pane_id, &terminal_id);
            released += 1;
            changed = true;
        }
        self.schedule_next_release_scan();
        changed
    }

    /// The next pass: the earliest record still to look at. O(terminals),
    /// once per pass, after a restore and when a record is reinstated.
    pub(crate) fn schedule_next_release_scan(&mut self) {
        self.terminal_release.next_scan = self
            .state
            .terminals
            .values()
            .filter_map(|terminal| terminal.suspended_agent.as_ref()?.release_check_at())
            .min();
    }

    /// Shut the pane's runtime down, keeping its directory; the exit it
    /// owes closes nothing.
    pub(super) fn release_terminal(
        &mut self,
        ws_idx: usize,
        pane_id: PaneId,
        terminal_id: &TerminalId,
    ) {
        // Fork (agent change dir): a session moved with `/cd` gets its new
        // shell there, not where the old shell was.
        let cwd = self
            .state
            .terminals
            .get(terminal_id)
            .and_then(TerminalState::agent_dir)
            .map(std::path::Path::to_path_buf)
            .or_else(|| {
                self.terminal_runtimes
                    .get(terminal_id)
                    .and_then(crate::terminal::TerminalRuntime::cwd_for_persistence)
            });
        if let Some(terminal) = self.state.terminals.get_mut(terminal_id) {
            if let Some(cwd) = cwd {
                terminal.cwd = cwd;
            }
            if let Some(record) = terminal.suspended_agent.as_mut() {
                record.set_release_check_at(None);
            }
            terminal.revision = terminal.revision.saturating_add(1);
        }
        *self.terminal_release.owed_exits.entry(pane_id).or_insert(0) += 1;
        tracing::info!(
            event = "agent.suspend.release",
            pane = pane_id.raw(),
            terminal = %terminal_id,
            "released the idle shell of a suspended pane"
        );
        // The session escalation runs off the loop; the watcher's PaneDied
        // still arrives and is owed.
        if let Some(runtime) = self.terminal_runtimes.remove(terminal_id) {
            runtime.shutdown_in_background();
        }
        self.emit_pane_updated(ws_idx, pane_id);
        self.state.mark_session_dirty();
        self.schedule_session_save();
        self.render_dirty.request_generic();
        self.render_notify.notify_one();
    }

    /// Fork (suspended release): whether `PaneDied` for `pane_id` closes
    /// nothing (consumed when so). It does for a released pane (no runtime, a
    /// suspended record), owed or not (a late exit of the shell the pass or
    /// a handoff gave back), and for a pane whose newer shell still runs
    /// while an exit is owed (the stale exit of the released shell). A pane a
    /// worktree removal expects to exit is never swallowed.
    pub(crate) fn take_released_runtime_exit(&mut self, pane_id: PaneId) -> bool {
        if self
            .pending_worktree_remove_runtime_exits
            .contains_key(&pane_id)
        {
            return false;
        }
        let Some(terminal_id) = self
            .find_pane(pane_id)
            .map(|(_, pane)| pane.attached_terminal_id.clone())
        else {
            self.terminal_release.owed_exits.remove(&pane_id);
            return false;
        };
        let owed = self
            .terminal_release
            .owed_exits
            .get(&pane_id)
            .copied()
            .unwrap_or(0);
        match self.terminal_runtimes.get(&terminal_id) {
            None => {
                let suspended = self
                    .state
                    .terminals
                    .get(&terminal_id)
                    .is_some_and(|terminal| terminal.suspended_agent.is_some());
                if !suspended && owed == 0 {
                    return false;
                }
                if owed == 0 {
                    tracing::info!(
                        event = "agent.suspend.release.late_exit",
                        pane = pane_id.raw(),
                        terminal = %terminal_id,
                        "an exit for a released suspended pane closes nothing"
                    );
                }
            }
            Some(runtime) => {
                if owed == 0 || runtime.child_exited() {
                    return false;
                }
                tracing::info!(
                    event = "agent.suspend.release.stale_exit",
                    pane = pane_id.raw(),
                    terminal = %terminal_id,
                    "the released shell's exit arrived after the pane got a new one; it closes nothing"
                );
            }
        }
        if owed <= 1 {
            self.terminal_release.owed_exits.remove(&pane_id);
        } else if let Some(entry) = self.terminal_release.owed_exits.get_mut(&pane_id) {
            *entry -= 1;
        }
        tracing::debug!(
            event = "agent.suspend.release.exit_swallowed",
            pane = pane_id.raw(),
            "the exit of a released suspended pane's shell closes nothing"
        );
        true
    }

    /// Owed exits of panes that are gone are dropped.
    fn prune_owed_exits(&mut self) {
        if self.terminal_release.owed_exits.is_empty() {
            return;
        }
        let gone: Vec<PaneId> = self
            .terminal_release
            .owed_exits
            .keys()
            .copied()
            .filter(|pane_id| self.find_pane(*pane_id).is_none())
            .collect();
        for pane_id in gone {
            self.terminal_release.owed_exits.remove(&pane_id);
        }
    }

    /// `(ws_idx, pane_id)` of the panes attached to `terminal_ids`. One walk
    /// over the panes, only on a pass with due records.
    fn panes_by_terminal(
        &self,
        terminal_ids: &[TerminalId],
    ) -> std::collections::HashMap<TerminalId, (usize, PaneId)> {
        let wanted: std::collections::HashSet<&TerminalId> = terminal_ids.iter().collect();
        let mut found = std::collections::HashMap::new();
        for (ws_idx, workspace) in self.state.workspaces.iter().enumerate() {
            for tab in &workspace.tabs {
                for (pane_id, pane) in &tab.panes {
                    if wanted.contains(&pane.attached_terminal_id) {
                        found.insert(pane.attached_terminal_id.clone(), (ws_idx, *pane_id));
                    }
                }
            }
        }
        found
    }
}

/// The production idle probe ([`idle_shell_pids`]); a runtime without a
/// known shell pid is never idle.
fn idle_shells(probe: &[(TerminalId, Option<u32>)]) -> std::collections::HashSet<TerminalId> {
    let pids: Vec<u32> = probe.iter().filter_map(|(_, pid)| *pid).collect();
    let idle = idle_shell_pids(&pids);
    probe
        .iter()
        .filter(|(_, pid)| pid.is_some_and(|pid| idle.contains(&pid)))
        .map(|(terminal_id, _)| terminal_id.clone())
        .collect()
}

#[cfg(test)]
mod tests {
    use std::time::{Duration, Instant};

    use crate::api::schema::{AgentActivateParams, AgentStatus, Method};
    use crate::app::App;
    use crate::terminal::TerminalId;
    use crate::workspace::Workspace;

    fn test_app() -> App {
        let (_api_tx, api_rx) = tokio::sync::mpsc::unbounded_channel();
        let mut app = App::new(
            &crate::config::Config::default(),
            crate::app::AppPolicy::TEST,
            None,
            api_rx,
            crate::api::EventHub::default(),
        );
        app.state.workspaces = vec![Workspace::test_new("release")];
        app.state.ensure_test_terminals();
        app.state.active = Some(0);
        app.state.selected = 0;
        app.state.mode = crate::app::Mode::Terminal;
        app.state.default_shell = "/bin/sh".into();
        app
    }

    fn root_terminal_id(app: &App) -> TerminalId {
        let root = app.state.workspaces[0].tabs[0].root_pane;
        app.state.workspaces[0].tabs[0].panes[&root]
            .attached_terminal_id
            .clone()
    }

    fn root_pane(app: &App) -> crate::layout::PaneId {
        app.state.workspaces[0].tabs[0].root_pane
    }

    fn public_root(app: &App) -> String {
        app.public_pane_id(0, root_pane(app)).unwrap()
    }

    fn claude_session(id: &str) -> crate::agent_resume::PersistedAgentSession {
        crate::agent_resume::PersistedAgentSession {
            source: "herdr:claude".into(),
            agent: "claude".into(),
            session_ref: crate::agent_resume::AgentSessionRef::id(id).unwrap(),
            transcript_path: None,
        }
    }

    /// The root pane holds a suspended agent and no runtime: released.
    fn released_app() -> (App, TerminalId) {
        let mut app = test_app();
        let terminal_id = root_terminal_id(&app);
        let terminal = app.state.terminals.get_mut(&terminal_id).unwrap();
        terminal.cwd = std::env::current_dir().unwrap();
        terminal.restore_suspended_agent(
            "claude".into(),
            Some("reviewer".into()),
            claude_session("claude-session"),
        );
        assert!(app.pane_terminal_released(0, root_pane(&app)));
        (app, terminal_id)
    }

    fn request(app: &mut App, method: Method) -> serde_json::Value {
        let response = app.handle_api_request(crate::api::schema::Request {
            id: "req".into(),
            method,
        });
        serde_json::from_str(&response).unwrap()
    }

    fn activate(app: &mut App, target: &str) -> serde_json::Value {
        request(
            app,
            Method::AgentActivate(AgentActivateParams {
                target: target.into(),
            }),
        )
    }

    fn status(app: &mut App) -> AgentStatus {
        app.agent_info_for_target("reviewer")
            .expect("the agent resolves")
            .agent_status
    }

    // Spawns /bin/sh.
    #[cfg(unix)]
    fn shutdown_runtimes(app: &mut App) {
        for (_, runtime) in app.terminal_runtimes.drain() {
            runtime.shutdown();
        }
    }

    #[tokio::test]
    async fn fork_smoke_a_released_pane_whose_shell_cannot_start_stays_suspended() {
        let (mut app, terminal_id) = released_app();
        app.state.default_shell = "__herdr_missing_activate_shell__".into();

        let response = activate(&mut app, "reviewer");
        assert_eq!(
            response["error"]["code"], "terminal_unavailable",
            "{response}"
        );
        let message = response["error"]["message"].as_str().unwrap();
        assert!(message.contains("stays suspended"), "{message}");
        let terminal = &app.state.terminals[&terminal_id];
        let record = terminal
            .suspended_agent
            .as_ref()
            .expect("the record is kept");
        assert_eq!(record.session, claude_session("claude-session"));
        assert!(
            terminal.restore_error.is_none(),
            "no restore error: a retry may work"
        );
        assert!(terminal.pending_agent_resume_plan.is_none());
        assert!(app.terminal_runtimes.get(&terminal_id).is_none());
        assert_eq!(status(&mut app), AgentStatus::Suspended);
        assert!(app.pane_terminal_released(0, root_pane(&app)));
    }

    #[tokio::test]
    async fn a_released_pane_whose_directory_is_gone_stays_suspended() {
        let (mut app, terminal_id) = released_app();
        // Outside the home: never recreated.
        app.state.terminals.get_mut(&terminal_id).unwrap().cwd =
            "/nonexistent-herdr-release-test/gone".into();

        let response = activate(&mut app, "reviewer");
        assert_eq!(response["error"]["code"], "cwd_unavailable", "{response}");
        let terminal = &app.state.terminals[&terminal_id];
        assert!(terminal.suspended_agent.is_some(), "the record is kept");
        assert!(terminal.restore_error.is_none());
        assert!(app.terminal_runtimes.get(&terminal_id).is_none());
        assert_eq!(status(&mut app), AgentStatus::Suspended);
    }

    // Spawns /bin/sh.
    #[cfg(unix)]
    #[tokio::test]
    async fn fork_smoke_activating_a_released_pane_starts_a_shell_then_types_the_resume_through_the_gate(
    ) {
        let (mut app, terminal_id) = released_app();
        // The new shell is not reading yet: the line waits in the gate.
        app.coordinator.assume_shell_starting = true;
        let pane = root_pane(&app);
        let public = public_root(&app);
        let expected_size = app
            .state
            .new_pane_size(crate::ui::NewPanePlacement::Existing { ws_idx: 0, pane });

        let response = activate(&mut app, "reviewer");
        assert_eq!(response["result"]["type"], "agent_activated", "{response}");

        let runtime = app
            .terminal_runtimes
            .get(&terminal_id)
            .expect("a new runtime under the same terminal id");
        assert_eq!(runtime.current_size(), expected_size);
        assert_eq!(
            app.state.workspaces[0].tabs[0].panes[&pane].attached_terminal_id,
            terminal_id
        );
        assert_eq!(public_root(&app), public, "the pane keeps its id");
        let terminal = &app.state.terminals[&terminal_id];
        assert!(
            terminal.suspended_agent.is_none(),
            "taken once the shell ran"
        );
        assert_eq!(terminal.agent_name.as_deref(), Some("reviewer"));
        assert!(terminal.managed_agent_launch_pending());
        assert_eq!(
            terminal.persisted_agent_session,
            Some(claude_session("claude-session"))
        );
        let resuming = terminal.agent_resuming.expect("shown waking");
        assert_eq!(resuming.kind, crate::terminal::AgentResumeKind::Wake);
        assert!(
            resuming.probe_at.is_none(),
            "never probed as a relaunch that did not start while the gate holds it"
        );
        let typed = &app.agents_model.launches.typed;
        assert_eq!(typed.len(), 1, "the resume line waits for the line editor");
        assert_eq!(typed[0].terminal_id, terminal_id);
        let line = String::from_utf8(typed[0].bytes.clone()).unwrap();
        assert!(line.contains("claude-session"), "{line}");
        assert!(line.ends_with('\r'), "{line}");
        assert!(!app.pane_terminal_released(0, pane));
        shutdown_runtimes(&mut app);
    }

    // Spawns /bin/sh.
    #[cfg(unix)]
    #[tokio::test]
    async fn a_wake_of_an_auto_suspended_released_pane_without_a_terminal_is_retried() {
        let (mut app, terminal_id) = released_app();
        app.state
            .terminals
            .get_mut(&terminal_id)
            .unwrap()
            .suspended_agent
            .as_mut()
            .unwrap()
            .auto = true;
        app.state.default_shell = "__herdr_missing_activate_shell__".into();
        let target = app
            .terminal_targets()
            .into_iter()
            .find(|target| target.terminal_id == terminal_id.to_string())
            .unwrap();
        let now = Instant::now();

        let reason = app
            .wake_auto_suspended(&target, now)
            .expect("auto-suspended");
        assert!(reason.contains("tries again"), "{reason}");
        let record = app.state.terminals[&terminal_id]
            .suspended_agent
            .as_ref()
            .expect("the record is kept");
        assert_eq!(
            record.resuming(now),
            Some(crate::terminal::AgentResumeKind::Wake),
            "shown waking (retried), not failed"
        );
        // The next attempt, once a terminal can be had, wakes it.
        app.state.default_shell = "/bin/sh".into();
        app.coordinator.assume_shell_starting = true;
        let later = now + Duration::from_secs(30);
        app.wake_auto_suspended(&target, later)
            .expect("auto-suspended");
        assert!(app.state.terminals[&terminal_id].suspended_agent.is_none());
        assert!(app.terminal_runtimes.get(&terminal_id).is_some());
        shutdown_runtimes(&mut app);
    }

    #[tokio::test]
    async fn fork_smoke_reads_and_input_on_a_released_pane_answer_terminal_released() {
        let (mut app, _) = released_app();
        let pane = public_root(&app);
        for method in [
            Method::PaneRead(crate::api::schema::PaneReadParams {
                pane_id: pane.clone(),
                source: crate::api::schema::ReadSource::Recent,
                lines: None,
                format: crate::api::schema::ReadFormat::Text,
                strip_ansi: false,
                intent: Default::default(),
            }),
            Method::AgentRead(crate::api::schema::AgentReadParams {
                target: "reviewer".into(),
                source: crate::api::schema::ReadSource::Recent,
                lines: None,
                format: crate::api::schema::ReadFormat::Text,
                strip_ansi: false,
            }),
            Method::PaneSendText(crate::api::schema::PaneSendTextParams {
                pane_id: pane.clone(),
                text: "ls\r".into(),
            }),
        ] {
            let response = request(&mut app, method);
            assert_eq!(response["error"]["code"], "terminal_released", "{response}");
            assert!(response["error"]["message"]
                .as_str()
                .unwrap()
                .contains("activate the agent"));
        }
        let info = request(
            &mut app,
            Method::PaneProcessInfo(crate::api::schema::PaneProcessInfoParams {
                pane_id: Some(pane.clone()),
            }),
        );
        assert_eq!(info["result"]["process_info"]["pane_id"], pane, "{info}");
        assert!(info["result"]["process_info"]["shell_pid"].is_null());
        let get = request(
            &mut app,
            Method::PaneGet(crate::api::schema::PaneTarget { pane_id: pane }),
        );
        assert_eq!(get["result"]["pane"]["terminal_released"], true, "{get}");
    }

    #[test]
    fn a_released_pane_renders_its_placeholder_in_the_panes_layout() {
        let mut app = crate::app::AppState::test_new();
        app.workspaces = vec![Workspace::test_new("released")];
        app.active = Some(0);
        app.ensure_test_terminals();
        let pane_id = app.workspaces[0].tabs[0].root_pane;
        let terminal_id = app.workspaces[0].terminal_id(pane_id).unwrap().clone();
        app.terminals
            .get_mut(&terminal_id)
            .unwrap()
            .restore_suspended_agent("claude".into(), None, claude_session("s"));
        let runtimes = crate::terminal::TerminalRuntimeRegistry::new();
        let area = ratatui::layout::Rect::new(0, 0, 80, 24);
        let layout = crate::ui::compute_tab_surface_for(
            &app,
            &runtimes,
            Some(crate::ui::TabSurfaceTarget {
                workspace_index: 0,
                tab_index: 0,
            }),
            area,
            false,
            Default::default(),
        );
        let (buffer, _, _, _) =
            crate::server::render_stream::render_tab_surface_virtual(&app, &runtimes, layout, area);
        let text: String = buffer.content.iter().map(|cell| cell.symbol()).collect();
        assert!(text.contains("terminal released"), "{text}");
    }
}

#[cfg(all(test, unix))]
mod handoff_tests {
    use std::time::{Duration, Instant};

    fn spawn_shell(
        events: &tokio::sync::mpsc::Sender<crate::events::AppEvent>,
    ) -> crate::terminal::TerminalRuntime {
        crate::terminal::TerminalRuntime::spawn(
            crate::layout::PaneId::alloc(),
            24,
            80,
            std::env::current_dir().unwrap(),
            0,
            crate::terminal_theme::TerminalTheme::default(),
            None,
            crate::pane::PaneShellConfig::new("/bin/sh", crate::config::ShellModeConfig::NonLogin),
            &crate::pane::PaneLaunchEnv::default(),
            events.clone(),
            std::sync::Arc::new(tokio::sync::Notify::new()),
            std::sync::Arc::new(crate::render_signal::RenderSignal::new()),
        )
        .expect("spawn a shell")
    }

    fn wait_until(what: &str, mut done: impl FnMut() -> bool) {
        let deadline = Instant::now() + Duration::from_secs(10);
        while !done() {
            assert!(Instant::now() < deadline, "{what}");
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    /// Only a shell at its prompt and alone in its session is idle (and so
    /// ever ended): one running a foreground job or holding a background job
    /// is not.
    #[tokio::test]
    async fn fork_smoke_only_a_shell_at_its_prompt_alone_in_its_session_is_idle() {
        let (events, _rx) = tokio::sync::mpsc::channel(256);
        let shells: Vec<_> = (0..3).map(|_| spawn_shell(&events)).collect();
        let pids: Vec<u32> = shells
            .iter()
            .map(|shell| shell.child_pid().expect("a real shell"))
            .collect();
        for pid in &pids {
            wait_until("the shell reached its prompt", || {
                crate::platform::available_pane_shell(*pid).is_some()
            });
        }
        assert_eq!(
            super::idle_shell_pids(&pids),
            pids.iter().copied().collect(),
            "all three sit at their prompt"
        );
        let (idle, background, foreground) = (pids[0], pids[1], pids[2]);
        shells[1]
            .try_send_bytes(bytes::Bytes::from_static(b"sleep 30 &\r"))
            .unwrap();
        shells[2]
            .try_send_bytes(bytes::Bytes::from_static(b"sleep 30\r"))
            .unwrap();
        wait_until("the background job runs in the session", || {
            crate::platform::session_process_counts(&[background])
                .get(&background)
                .is_some_and(|count| *count > 1)
        });
        wait_until("the foreground job holds the terminal", || {
            crate::platform::available_pane_shell(foreground).is_none()
        });
        assert_eq!(
            super::idle_shell_pids(&pids),
            std::collections::HashSet::from([idle]),
            "a shell with a job, foreground or background, is never idle"
        );
        for shell in shells {
            shell.shutdown();
        }
    }

    #[tokio::test]
    async fn fork_smoke_released_handoff_shells_are_ended_only_once_ownership_is_assumed() {
        let (_api_tx, api_rx) = tokio::sync::mpsc::unbounded_channel();
        let mut app = crate::app::App::new(
            &crate::config::Config::default(),
            crate::app::AppPolicy::TEST,
            None,
            api_rx,
            crate::api::EventHub::default(),
        );
        let mut shell = std::process::Command::new("/bin/sleep")
            .arg("30")
            .spawn()
            .expect("spawn a stand-in shell");
        let fd = std::fs::File::open("/dev/null").unwrap();
        let master_fd = std::os::fd::IntoRawFd::into_raw_fd(fd);
        app.released_handoff_shells
            .push(super::ReleasedHandoffShell {
                master_fd,
                child_pid: shell.id(),
            });
        std::thread::sleep(Duration::from_millis(100));
        assert!(
            shell.try_wait().unwrap().is_none(),
            "alive before the commit"
        );

        app.assume_handoff_ownership();
        assert!(app.released_handoff_shells.is_empty());
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            if shell.try_wait().unwrap().is_some() {
                break;
            }
            assert!(Instant::now() < deadline, "the released shell was ended");
            std::thread::sleep(Duration::from_millis(20));
        }
        // The descriptor was closed.
        assert_eq!(
            unsafe { libc::fcntl(master_fd, libc::F_GETFD) },
            -1,
            "the handed-off descriptor is closed"
        );
    }
}

#[cfg(test)]
mod live_tests {
    use std::collections::HashSet;
    use std::time::{Duration, Instant};

    use crate::app::App;
    use crate::events::AppEvent;
    use crate::terminal::{TerminalId, TerminalRuntime, SUSPENDED_RELEASE_SETTLE};
    use crate::workspace::Workspace;

    fn session() -> crate::agent_resume::PersistedAgentSession {
        crate::agent_resume::PersistedAgentSession {
            source: "herdr:claude".into(),
            agent: "claude".into(),
            session_ref: crate::agent_resume::AgentSessionRef::id("claude-session").unwrap(),
            transcript_path: None,
        }
    }

    /// `count` workspaces, each with one suspended pane (exit observed, so
    /// due [`crate::terminal::SUSPENDED_RELEASE_SETTLE`] from now) and a test runtime.
    fn app_with_suspended(count: usize) -> (App, Vec<TerminalId>) {
        let (_api_tx, api_rx) = tokio::sync::mpsc::unbounded_channel();
        let mut app = App::new(
            &crate::config::Config::default(),
            crate::app::AppPolicy::TEST,
            None,
            api_rx,
            crate::api::EventHub::default(),
        );
        app.state.workspaces = (0..count)
            .map(|i| Workspace::test_new(&format!("release-{i}")))
            .collect();
        app.state.ensure_test_terminals();
        app.state.active = Some(0);
        app.state.selected = 0;
        app.state.mode = crate::app::Mode::Terminal;
        app.state.default_shell = "/bin/sh".into();
        let mut ids = Vec::new();
        for workspace in &app.state.workspaces {
            let tab = &workspace.tabs[0];
            ids.push(tab.panes[&tab.root_pane].attached_terminal_id.clone());
        }
        for id in &ids {
            let (runtime, _rx) = TerminalRuntime::test_with_channel(80, 24);
            app.terminal_runtimes.insert(id.clone(), runtime);
            app.state
                .terminals
                .get_mut(id)
                .unwrap()
                .restore_suspended_agent("claude".into(), Some("reviewer".into()), session());
        }
        // As after a restore.
        app.schedule_next_release_scan();
        (app, ids)
    }

    fn all_idle(probe: &[(TerminalId, Option<u32>)]) -> HashSet<TerminalId> {
        probe.iter().map(|(id, _)| id.clone()).collect()
    }

    fn pane_of(app: &App, ws_idx: usize) -> crate::layout::PaneId {
        app.state.workspaces[ws_idx].tabs[0].root_pane
    }

    fn settled() -> Instant {
        Instant::now() + SUSPENDED_RELEASE_SETTLE + Duration::from_secs(1)
    }

    #[tokio::test]
    async fn fork_smoke_the_idle_shell_of_a_settled_suspended_pane_is_released_after_the_settle_time(
    ) {
        let (mut app, ids) = app_with_suspended(1);
        assert!(!app.release_suspended_terminals_with(Instant::now(), all_idle));
        assert!(
            app.terminal_runtimes.get(&ids[0]).is_some(),
            "not before it settled"
        );

        assert!(app.release_suspended_terminals_with(settled(), all_idle));
        assert!(app.terminal_runtimes.get(&ids[0]).is_none(), "released");
        let terminal = &app.state.terminals[&ids[0]];
        assert!(terminal.suspended_agent.is_some(), "still suspended");
        assert!(app.pane_terminal_released(0, pane_of(&app, 0)));
        assert_eq!(
            terminal
                .suspended_agent
                .as_ref()
                .unwrap()
                .release_check_at(),
            None
        );
    }

    #[tokio::test]
    async fn fork_smoke_nothing_is_released_while_a_guard_holds() {
        type Setup = fn(&mut App, &TerminalId);
        let cases: [(&str, Setup); 8] = [
            ("release off", |app, _| {
                app.agents_config.release_suspended_terminals = false;
            }),
            ("exit not observed", |app, id| {
                let terminal = app.state.terminals.get_mut(id).unwrap();
                terminal.suspended_agent = None;
                terminal.begin_agent_suspend(session(), Instant::now() + Duration::from_secs(5));
                // Due, so the exit guard itself is reached.
                terminal
                    .suspended_agent
                    .as_mut()
                    .unwrap()
                    .set_release_check_at(Some(Instant::now()));
            }),
            ("restart pending", |app, id| {
                app.state
                    .terminals
                    .get_mut(id)
                    .unwrap()
                    .mark_suspended_agent_resume_pending(
                        Instant::now(),
                        Instant::now() + Duration::from_secs(600),
                        false,
                    );
            }),
            ("waking", |app, id| {
                app.state
                    .terminals
                    .get_mut(id)
                    .unwrap()
                    .mark_suspended_agent_waking(
                        Instant::now(),
                        Instant::now() + Duration::from_secs(600),
                    );
            }),
            ("relaunch mark", |app, id| {
                app.state
                    .terminals
                    .get_mut(id)
                    .unwrap()
                    .begin_agent_resuming(
                        crate::terminal::AgentResumeKind::Wake,
                        None,
                        Instant::now() + Duration::from_secs(600),
                        None,
                    );
            }),
            ("user typing", |app, id| {
                app.terminal_runtimes.get(id).unwrap().note_user_input(
                    Instant::now() + SUSPENDED_RELEASE_SETTLE + Duration::from_secs(1),
                );
            }),
            ("overlay", |app, _| {
                let pane = pane_of(app, 0);
                app.overlay_panes.insert(
                    pane,
                    crate::app::OverlayPaneState {
                        ws_idx: 0,
                        tab_idx: 0,
                        previous_focus: pane,
                        previous_zoomed: false,
                        temp_files: Vec::new(),
                    },
                );
            }),
            ("shell busy or not alone", |_, _| {}),
        ];
        for (name, setup) in cases {
            let (mut app, ids) = app_with_suspended(1);
            setup(&mut app, &ids[0]);
            let busy = name == "shell busy or not alone";
            let changed = app.release_suspended_terminals_with(settled(), |probe| {
                if busy {
                    HashSet::new()
                } else {
                    all_idle(probe)
                }
            });
            assert!(!changed, "{name}");
            assert!(
                app.terminal_runtimes.get(&ids[0]).is_some(),
                "{name}: kept its shell"
            );
        }
    }

    #[tokio::test]
    async fn at_most_four_shells_go_per_pass_and_the_rest_on_the_next() {
        let (mut app, ids) = app_with_suspended(20);
        let at = settled();
        assert!(app.release_suspended_terminals_with(at, all_idle));
        let kept = |app: &App| {
            ids.iter()
                .filter(|id| app.terminal_runtimes.get(id).is_some())
                .count()
        };
        assert_eq!(kept(&app), 16);
        assert!(
            app.next_terminal_release_deadline()
                .is_some_and(|next| next <= at),
            "the rest are due at once"
        );
        assert!(app.release_suspended_terminals_with(at, all_idle));
        assert_eq!(kept(&app), 12);
    }

    #[tokio::test]
    async fn a_pass_not_due_does_no_work() {
        let (mut app, _ids) = app_with_suspended(1);
        let now = Instant::now();
        assert!(!app.release_suspended_terminals_with(now, all_idle));
        let next = app.next_terminal_release_deadline().unwrap();
        assert!(next > now);
        let mut probed = false;
        assert!(!app.release_suspended_terminals_with(now, |probe| {
            probed = true;
            all_idle(probe)
        }));
        assert!(!probed);
    }

    #[tokio::test]
    async fn fork_smoke_with_nothing_to_release_the_pass_sleeps_until_an_exit_is_observed() {
        let (mut app, ids) = app_with_suspended(1);
        let at = settled();
        assert!(app.release_suspended_terminals_with(at, all_idle));
        assert_eq!(
            app.next_terminal_release_deadline(),
            None,
            "nothing left to look at"
        );
        let now = Instant::now();
        app.note_agent_exit_for_release(now);
        assert_eq!(
            app.next_terminal_release_deadline(),
            Some(now + SUSPENDED_RELEASE_SETTLE)
        );
        assert!(app.terminal_runtimes.get(&ids[0]).is_none());
    }

    #[tokio::test]
    async fn fork_smoke_the_released_shells_exit_closes_nothing() {
        let (mut app, ids) = app_with_suspended(1);
        let pane_id = pane_of(&app, 0);
        assert!(app.release_suspended_terminals_with(settled(), all_idle));
        app.handle_internal_event(AppEvent::PaneDied {
            pane_id,
            exit_reason: crate::platform::ChildExitReason::Exited,
        });
        assert!(app.find_pane(pane_id).is_some(), "the pane stays");
        assert!(app.state.terminals[&ids[0]].suspended_agent.is_some());
        assert!(app.terminal_release.owed_exits.is_empty(), "consumed once");
        // A later exit for the still-released pane (not owed any more, long
        // after) closes nothing either.
        assert!(
            !app.release_suspended_terminals_with(settled() + Duration::from_secs(120), all_idle)
        );
        app.handle_internal_event(AppEvent::PaneDied {
            pane_id,
            exit_reason: crate::platform::ChildExitReason::Exited,
        });
        assert!(
            app.find_pane(pane_id).is_some(),
            "a late exit keeps the pane"
        );
        assert!(app.state.terminals[&ids[0]].suspended_agent.is_some());
    }

    #[tokio::test]
    async fn fork_smoke_an_owed_exit_with_a_newer_shell_that_exited_closes_the_pane() {
        let (mut app, ids) = app_with_suspended(1);
        let pane_id = pane_of(&app, 0);
        assert!(app.release_suspended_terminals_with(settled(), all_idle));
        // The pane got a new shell (activation) whose own child then exited.
        app.state
            .terminals
            .get_mut(&ids[0])
            .unwrap()
            .suspended_agent = None;
        let (runtime, _rx) = TerminalRuntime::test_with_channel(80, 24);
        runtime.mark_child_exited_for_test();
        app.terminal_runtimes.insert(ids[0].clone(), runtime);
        assert_eq!(app.terminal_release.owed_exits.get(&pane_id), Some(&1));
        app.handle_internal_event(AppEvent::PaneDied {
            pane_id,
            exit_reason: crate::platform::ChildExitReason::Exited,
        });
        assert!(
            app.find_pane(pane_id).is_none(),
            "the newer shell's own exit closes the pane as before"
        );
    }

    #[tokio::test]
    async fn fork_smoke_a_shell_used_after_the_exit_is_never_released() {
        type Use = fn(&mut App, &TerminalId);
        let uses: [(&str, Use); 2] = [
            ("a client keystroke", |app, id| {
                app.terminal_runtimes
                    .get(id)
                    .unwrap()
                    .note_user_input(Instant::now());
            }),
            ("a programmatic write", |app, id| {
                app.state
                    .terminals
                    .get_mut(id)
                    .unwrap()
                    .turn_mut()
                    .note_input(
                        &crate::agents_model::InputSource::Programmatic(
                            crate::agents_model::Programmatic::Api,
                        ),
                        Instant::now(),
                    );
            }),
        ];
        for (what, used) in uses {
            let (mut app, ids) = app_with_suspended(1);
            std::thread::sleep(Duration::from_millis(5));
            used(&mut app, &ids[0]);
            // Long after the user stopped (past the typing guard).
            let later = settled() + Duration::from_secs(60);
            assert!(
                !app.release_suspended_terminals_with(later, all_idle),
                "{what}"
            );
            assert!(app.terminal_runtimes.get(&ids[0]).is_some(), "{what}: kept");
            assert_eq!(
                app.state.terminals[&ids[0]]
                    .suspended_agent
                    .as_ref()
                    .unwrap()
                    .release_check_at(),
                None,
                "{what}: never looked at again"
            );
        }
    }

    /// The session escalation (hangup, terminate, kill: up to 750 ms) runs
    /// off the loop: a pass that releases a shell ignoring hangup and
    /// terminate returns at once, and the shell is still killed.
    #[cfg(unix)]
    #[tokio::test]
    async fn fork_smoke_a_release_pass_never_waits_for_the_shell_to_die() {
        let (mut app, ids) = app_with_suspended(1);
        let (events, _rx) = tokio::sync::mpsc::channel(64);
        let runtime = TerminalRuntime::spawn(
            pane_of(&app, 0),
            24,
            80,
            std::env::current_dir().unwrap(),
            0,
            crate::terminal_theme::TerminalTheme::default(),
            None,
            crate::pane::PaneShellConfig::new("/bin/sh", crate::config::ShellModeConfig::NonLogin),
            &crate::pane::PaneLaunchEnv::default(),
            events,
            std::sync::Arc::new(tokio::sync::Notify::new()),
            std::sync::Arc::new(crate::render_signal::RenderSignal::new()),
        )
        .expect("spawn a shell");
        let pid = runtime.child_pid().unwrap();
        let ready = Instant::now() + Duration::from_secs(10);
        while crate::platform::available_pane_shell(pid).is_none() {
            assert!(Instant::now() < ready, "the shell reached its prompt");
            std::thread::sleep(Duration::from_millis(20));
        }
        runtime
            .try_send_bytes(bytes::Bytes::from_static(b"trap '' HUP TERM\r"))
            .unwrap();
        std::thread::sleep(Duration::from_millis(300));
        if let Some(old) = app.terminal_runtimes.insert(ids[0].clone(), runtime) {
            old.shutdown();
        }
        let started = Instant::now();
        assert!(app.release_suspended_terminals_with(settled(), all_idle));
        assert!(
            started.elapsed() < Duration::from_millis(400),
            "the pass took {:?}",
            started.elapsed()
        );
        assert!(app.terminal_runtimes.get(&ids[0]).is_none());
        let gone_by = Instant::now() + Duration::from_secs(5);
        while crate::platform::process_exists(pid) {
            assert!(
                Instant::now() < gone_by,
                "the shell was killed in the background"
            );
            // Lets the child watcher run and reap it.
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    }

    // Spawns /bin/sh.
    #[cfg(unix)]
    #[tokio::test]
    async fn fork_smoke_a_stale_exit_after_release_and_activation_keeps_the_new_shell() {
        let (mut app, ids) = app_with_suspended(1);
        let pane_id = pane_of(&app, 0);
        app.state.terminals.get_mut(&ids[0]).unwrap().cwd = std::env::current_dir().unwrap();
        assert!(app.release_suspended_terminals_with(settled(), all_idle));
        app.coordinator.assume_shell_starting = true;
        let public = app.public_pane_id(0, pane_id).unwrap();
        assert!(app.activate_agent(&public).is_ok());
        assert!(app.terminal_runtimes.get(&ids[0]).is_some());
        // Long after (a pass runs meanwhile): the owed exit is still owed.
        app.release_suspended_terminals_with(settled() + Duration::from_secs(120), all_idle);

        app.handle_internal_event(AppEvent::PaneDied {
            pane_id,
            exit_reason: crate::platform::ChildExitReason::Exited,
        });
        assert!(app.find_pane(pane_id).is_some(), "the pane stays");
        assert!(
            app.terminal_runtimes.get(&ids[0]).is_some(),
            "the new shell is kept"
        );
        for (_, runtime) in app.terminal_runtimes.drain() {
            runtime.shutdown();
        }
    }

    // Spawns /bin/sh.
    #[cfg(unix)]
    #[tokio::test]
    async fn shutting_a_spawned_runtime_down_sends_exactly_one_exit() {
        let (events, mut rx) = tokio::sync::mpsc::channel(16);
        let pane_id = crate::layout::PaneId::from_raw(4242);
        let runtime = TerminalRuntime::spawn(
            pane_id,
            24,
            80,
            std::env::current_dir().unwrap(),
            0,
            crate::terminal_theme::TerminalTheme::default(),
            None,
            crate::pane::PaneShellConfig::new("/bin/sh", crate::config::ShellModeConfig::NonLogin),
            &crate::pane::PaneLaunchEnv::default(),
            events,
            std::sync::Arc::new(tokio::sync::Notify::new()),
            std::sync::Arc::new(crate::render_signal::RenderSignal::new()),
        )
        .expect("spawn a shell");
        runtime.shutdown();
        let mut died = 0;
        let deadline = tokio::time::Instant::now() + Duration::from_secs(3);
        while let Ok(Some(event)) = tokio::time::timeout_at(deadline, rx.recv()).await {
            if matches!(event, AppEvent::PaneDied { pane_id: id, .. } if id == pane_id) {
                died += 1;
            }
        }
        assert_eq!(died, 1);
    }
}

#[cfg(test)]
mod model_read_tests {
    use crate::app::App;
    use crate::workspace::Workspace;

    /// agents_read of a released agent answers `terminal_released` with a
    /// message a model can act on (the history lane serves transcripts).
    #[tokio::test]
    async fn fork_smoke_agents_read_of_a_released_agent_is_a_clear_model_error() {
        let (_api_tx, api_rx) = tokio::sync::mpsc::unbounded_channel();
        let mut app = App::new(
            &crate::config::Config::default(),
            crate::app::AppPolicy::TEST,
            None,
            api_rx,
            crate::api::EventHub::default(),
        );
        app.state.workspaces = vec![Workspace::test_new("caller"), Workspace::test_new("target")];
        app.state.ensure_test_terminals();
        app.state.active = Some(0);
        let target_pane = app.state.workspaces[1].tabs[0].root_pane;
        let target_id = app.state.workspaces[1]
            .terminal_id(target_pane)
            .unwrap()
            .clone();
        app.state
            .terminals
            .get_mut(&target_id)
            .unwrap()
            .restore_suspended_agent(
                "claude".into(),
                Some("reviewer".into()),
                crate::agent_resume::PersistedAgentSession {
                    source: "herdr:claude".into(),
                    agent: "claude".into(),
                    session_ref: crate::agent_resume::AgentSessionRef::id("s").unwrap(),
                    transcript_path: None,
                },
            );
        let caller_pane = app.state.workspaces[0].tabs[0].root_pane;
        let caller = app.public_pane_id(0, caller_pane).unwrap();
        let target = app.public_pane_id(1, target_pane).unwrap();
        let response = app.handle_api_request(crate::api::schema::Request {
            id: "read".into(),
            method: crate::api::schema::Method::AgentsRead(
                crate::api::schema::agents_model::AgentsReadParams {
                    caller_pane: caller,
                    target,
                    lines: None,
                    source: None,
                    format: None,
                },
            ),
        });
        let response: serde_json::Value = serde_json::from_str(&response).unwrap();
        assert_eq!(response["error"]["code"], "terminal_released", "{response}");
        assert!(response["error"]["message"]
            .as_str()
            .unwrap()
            .contains("activate the agent"));
    }
}

#[cfg(all(test, unix))]
mod imported_exit_tests {
    use std::time::Duration;

    use crate::events::AppEvent;

    /// The live release shuts down imported (handed-off) runtimes too: like
    /// a spawned one, that sends exactly one `PaneDied` (the reader's exit),
    /// which the owed-exit count relies on.
    #[tokio::test]
    async fn fork_smoke_shutting_an_imported_runtime_down_sends_exactly_one_exit() {
        let snapshot = {
            let mut app_state = crate::app::AppState::test_new();
            app_state.workspaces = vec![crate::workspace::Workspace::test_new("import")];
            app_state.ensure_test_terminals();
            crate::persist::capture(
                &app_state.workspaces,
                &app_state.terminals,
                &crate::terminal::TerminalRuntimeRegistry::new(),
                Some(0),
                0,
            )
        };
        let (events, _events_rx) = tokio::sync::mpsc::channel(32);
        let (workspaces, terminals, runtimes) = crate::persist::restore(
            &snapshot,
            None,
            24,
            80,
            4096,
            "/bin/sh",
            crate::config::ShellModeConfig::NonLogin,
            false,
            events,
            std::sync::Arc::new(tokio::sync::Notify::new()),
            std::sync::Arc::new(crate::render_signal::RenderSignal::new()),
        );
        let runtimes = crate::terminal::TerminalRuntimeRegistry::from(runtimes);
        let snapshot = crate::persist::capture(&workspaces, &terminals, &runtimes, Some(0), 0);
        let pane_id = workspaces[0].tabs[0].panes.keys().next().copied().unwrap();
        let runtime = runtimes.values().next().unwrap();
        runtime
            .pause_handoff_reader(Duration::from_secs(2))
            .unwrap();
        let state = serde_json::from_value(
            serde_json::to_value(runtime.handoff_runtime_state(pane_id.raw())).unwrap(),
        )
        .unwrap();
        let mut imports = std::collections::HashMap::from([(
            pane_id.raw(),
            crate::handoff_runtime::ImportedHandoffRuntime {
                master_fd: runtime.duplicate_handoff_fd().unwrap(),
                state,
            },
        )]);
        let (import_tx, mut import_rx) = tokio::sync::mpsc::channel(64);
        let (new_workspaces, _, mut imported) = crate::persist::restore_handoff(
            &snapshot,
            4096,
            "/bin/sh",
            crate::config::ShellModeConfig::NonLogin,
            &mut imports,
            import_tx,
            std::sync::Arc::new(tokio::sync::Notify::new()),
            std::sync::Arc::new(crate::render_signal::RenderSignal::new()),
        )
        .unwrap();
        let new_pane = new_workspaces[0].tabs[0].root_pane;
        let (_, runtime) = imported.drain().next().expect("imported runtime");
        runtime.set_handoff_reader_paused(false);
        runtime.shutdown();
        let mut died = 0;
        let deadline = tokio::time::Instant::now() + Duration::from_secs(3);
        while let Ok(Some(event)) = tokio::time::timeout_at(deadline, import_rx.recv()).await {
            if matches!(event, AppEvent::PaneDied { pane_id, .. } if pane_id == new_pane) {
                died += 1;
            }
        }
        assert_eq!(died, 1);
        drop(runtimes);
    }
}
