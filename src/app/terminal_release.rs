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
    if pids.is_empty() {
        return std::collections::HashSet::new();
    }
    let sessions = crate::platform::session_process_counts(pids);
    pids.iter()
        .copied()
        .filter(|pid| {
            sessions.get(pid) == Some(&1) && crate::platform::available_pane_shell(*pid).is_some()
        })
        .collect()
}

/// Of the handed-off shells `candidates` (by old pane id), the ones that
/// are idle ([`idle_shell_pids`]).
#[cfg(unix)]
pub(crate) fn idle_handoff_shells(candidates: &[(u32, u32)]) -> std::collections::HashSet<u32> {
    let pids: Vec<u32> = candidates.iter().map(|(_, pid)| *pid).collect();
    let idle = idle_shell_pids(&pids);
    candidates
        .iter()
        .filter(|(_, pid)| idle.contains(pid))
        .map(|(old_id, _)| *old_id)
        .collect()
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
            tracing::warn!(err = %err, "failed to spawn the suspended shell release thread");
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
        remaining = alive.len(),
        "released suspended shells not yet reaped after the kill"
    );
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
