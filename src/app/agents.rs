use std::time::{Duration, Instant};

use bytes::Bytes;

use super::{terminal_targets::TerminalTargetError, App};
use crate::api::schema::AgentStartParams;

pub(super) const DEFAULT_AGENT_START_TIMEOUT: Duration = Duration::from_secs(30);
pub(crate) const MAX_AGENT_START_TIMEOUT: Duration = Duration::from_secs(300);
pub(crate) const AGENT_START_SETTLE_DELAY: Duration = Duration::from_secs(3);
const INVALID_AGENT_TIMEOUT_MESSAGE: &str =
    "agent start timeout must be greater than 3000ms and at most 300000ms";
const INVALID_AGENT_NAME_MESSAGE: &str = "agent name must start with a lowercase letter and contain only lowercase letters, digits, '-' or '_' (1-32 characters)";

fn valid_agent_name(name: &str) -> bool {
    let mut chars = name.chars();
    matches!(chars.next(), Some('a'..='z'))
        && name.len() <= 32
        && chars.all(|ch| ch.is_ascii_lowercase() || ch.is_ascii_digit() || matches!(ch, '-' | '_'))
}

impl App {
    pub(super) fn collect_agent_infos(&self) -> Vec<crate::api::schema::AgentInfo> {
        self.state
            .workspaces
            .iter()
            .enumerate()
            .flat_map(|(ws_idx, ws)| {
                ws.tabs.iter().flat_map(move |tab| {
                    tab.layout
                        .pane_ids()
                        .into_iter()
                        .filter_map(move |pane_id| self.agent_info(ws_idx, pane_id))
                })
            })
            .collect()
    }

    pub(super) fn reconcile_managed_agent_target(&mut self, target: &str) {
        let Ok(resolved) = self.resolve_agent_target(target) else {
            return;
        };
        let Some(terminal_id) = self
            .state
            .workspaces
            .get(resolved.ws_idx)
            .and_then(|workspace| workspace.terminal_id(resolved.pane_id))
            .cloned()
        else {
            return;
        };
        let changed = self
            .state
            .terminals
            .get_mut(&terminal_id)
            .is_some_and(|terminal| terminal.reconcile_managed_agent_at(Instant::now(), false));
        if changed {
            self.state.mark_session_dirty();
            self.schedule_session_save();
            self.emit_pane_updated(resolved.ws_idx, resolved.pane_id);
        }
    }

    pub(super) fn agent_info_for_target(
        &self,
        target: &str,
    ) -> Result<crate::api::schema::AgentInfo, TerminalTargetError> {
        let resolved = self.resolve_agent_target(target)?;
        self.agent_info(resolved.ws_idx, resolved.pane_id)
            .ok_or_else(|| TerminalTargetError::NotFound {
                target: target.to_string(),
            })
    }

    pub(super) fn focus_agent_target(
        &mut self,
        target: &str,
    ) -> Result<crate::api::schema::AgentInfo, TerminalTargetError> {
        let resolved = self.resolve_agent_target(target)?;
        self.state
            .focus_pane_in_workspace(resolved.ws_idx, resolved.pane_id);
        self.state.mark_active_tab_seen();
        self.state.mode = crate::app::Mode::Terminal;
        self.agent_info(resolved.ws_idx, resolved.pane_id)
            .ok_or_else(|| TerminalTargetError::NotFound {
                target: target.to_string(),
            })
    }

    pub(super) fn rename_agent_target(
        &mut self,
        target: &str,
        name: Option<String>,
    ) -> Result<crate::api::schema::AgentInfo, AgentRenameError> {
        let resolved = self
            .resolve_agent_target(target)
            .map_err(AgentRenameError::Target)?;
        let normalized_name = match name {
            Some(name) if valid_agent_name(&name) => Some(name),
            Some(_) => return Err(AgentRenameError::InvalidName),
            None => None,
        };

        if let Some(name) = normalized_name.as_deref() {
            let conflicts = self.agent_name_conflicts(name, &resolved.terminal_id);
            if !conflicts.is_empty() {
                return Err(AgentRenameError::DuplicateName {
                    name: name.to_string(),
                    candidates: conflicts,
                });
            }
        }

        let Some(terminal) = self
            .state
            .terminals
            .values_mut()
            .find(|terminal| terminal.id.to_string() == resolved.terminal_id)
        else {
            return Err(AgentRenameError::Target(TerminalTargetError::NotFound {
                target: target.to_string(),
            }));
        };
        if terminal.managed_agent_launch_pending() {
            return Err(AgentRenameError::PendingLaunch);
        }
        // The parked record carries the name that the exit path and
        // activation restore; renaming only the live field would be undone.
        if terminal.suspended_agent.is_some() {
            return Err(AgentRenameError::Suspended(target.to_string()));
        }
        if terminal.effective_agent_label().is_none() {
            return Err(AgentRenameError::NotAgent);
        }
        match normalized_name {
            Some(name) => terminal.set_agent_name(name),
            None => terminal.clear_agent_name(),
        }
        self.state.mark_session_dirty();
        self.schedule_session_save();
        self.emit_pane_updated(resolved.ws_idx, resolved.pane_id);
        self.agent_info(resolved.ws_idx, resolved.pane_id)
            .ok_or_else(|| {
                AgentRenameError::Target(TerminalTargetError::NotFound {
                    target: target.to_string(),
                })
            })
    }

    pub(super) fn start_agent(
        &mut self,
        params: AgentStartParams,
    ) -> Result<(crate::api::schema::AgentInfo, Vec<String>), AgentStartError> {
        self.start_agent_gated(params, super::launch_gate::ShellGate::Foreground)
    }

    /// Fork: [`Self::start_agent`] with how ready the pane's shell must be
    /// (`src/app/launch_gate.rs`); a long command line is typed as a short
    /// `. '<script>'`.
    pub(super) fn start_agent_gated(
        &mut self,
        params: AgentStartParams,
        gate: super::launch_gate::ShellGate,
    ) -> Result<(crate::api::schema::AgentInfo, Vec<String>), AgentStartError> {
        let name = params.name;
        if !valid_agent_name(&name) {
            return Err(AgentStartError::InvalidName);
        }
        let Some(kind) = crate::detect::parse_agent_label(&params.kind) else {
            return Err(AgentStartError::UnsupportedKind(params.kind));
        };
        if params
            .args
            .iter()
            .any(|arg| arg.chars().any(char::is_control))
        {
            return Err(AgentStartError::InvalidArgument);
        }
        let persisted_agent_session =
            crate::agent_resume::persisted_session_from_launch_args(kind, &params.args);
        let conflicts = self.agent_name_conflicts(&name, "");
        if !conflicts.is_empty() {
            return Err(AgentStartError::DuplicateName {
                name,
                candidates: conflicts,
            });
        }
        let Some((ws_idx, pane_id)) = self.parse_current_public_pane_id(&params.pane_id) else {
            return Err(AgentStartError::TargetNotFound(params.pane_id));
        };
        let terminal_id = self
            .state
            .workspaces
            .get(ws_idx)
            .and_then(|workspace| workspace.terminal_id(pane_id))
            .cloned()
            .ok_or_else(|| AgentStartError::TargetNotFound(params.pane_id.clone()))?;
        let terminal = self
            .state
            .terminals
            .get(&terminal_id)
            .ok_or_else(|| AgentStartError::TargetNotFound(params.pane_id.clone()))?;
        if terminal.is_agent_terminal() || terminal.managed_agent_kind().is_some() {
            return Err(AgentStartError::TargetBusy(params.pane_id));
        }
        let runtime = self
            .terminal_runtimes
            .get(&terminal_id)
            .ok_or_else(|| AgentStartError::TargetUnavailable(params.pane_id.clone()))?;
        let shell_name = available_shell_name(runtime);
        #[cfg(test)]
        let shell_name = shell_name.or_else(|| {
            self.coordinator
                .assume_shell_ready
                .then(|| "sh".to_string())
        });
        let shell_name =
            shell_name.ok_or_else(|| AgentStartError::TargetBusy(params.pane_id.clone()))?;
        if gate == super::launch_gate::ShellGate::LineEditor
            && !self.line_editor_reading(runtime, &shell_name)
        {
            return Err(AgentStartError::ShellNotReady(params.pane_id));
        }

        let mut argv = vec![crate::detect::interactive_agent_executable(kind).to_string()];
        argv.extend(params.args);
        // Fork (agent wrap): a Claude/Codex start goes through the wrap when
        // it is on (a managed argv, like the coordinator's, stays as built);
        // the reply keeps the native argv.
        let typed = self.herdr_launch_argv(crate::detect::agent_label(kind), argv.clone());
        let command = crate::platform::interactive_shell_command(&typed, &shell_name)
            .ok_or(AgentStartError::InvalidArgument)?;
        let command = self.short_launch_line(command, &shell_name);
        let bytes = crate::app::api_helpers::encode_api_submission(runtime, &command);
        let timeout = Duration::from_millis(
            params
                .timeout_ms
                .unwrap_or(DEFAULT_AGENT_START_TIMEOUT.as_millis() as u64),
        );
        if timeout <= AGENT_START_SETTLE_DELAY || timeout > MAX_AGENT_START_TIMEOUT {
            return Err(AgentStartError::InvalidTimeout);
        }

        runtime
            .validate_input_submission(&bytes)
            .map_err(|err| AgentStartError::InputFailed(err.to_string()))?;

        let now = Instant::now();
        let terminal = self
            .state
            .terminals
            .get_mut(&terminal_id)
            .ok_or_else(|| AgentStartError::TargetUnavailable(params.pane_id.clone()))?;
        terminal.begin_managed_agent(name.clone(), kind, now, AGENT_START_SETTLE_DELAY, timeout);
        if let Err(err) = runtime.try_send_bytes(Bytes::from(bytes)) {
            terminal.clear_agent_name();
            return Err(AgentStartError::InputFailed(err.to_string()));
        }
        // Fork (session binding): the launch keeps its session; one another
        // pane records is logged.
        let launch_session = persisted_agent_session
            .as_ref()
            .map(|session| session.session_ref.value.clone());
        if let Some(session) = persisted_agent_session {
            terminal.set_managed_agent_launch_session(session);
        }
        // Fork (agents v2): a scripted write, for the turn origin.
        self.note_input(
            &terminal_id,
            crate::agents_model::InputSource::Programmatic(crate::agents_model::Programmatic::Api),
        );
        if let Some(session) = launch_session {
            self.warn_if_session_held(&terminal_id, &session, "agent start");
        }
        self.state.mark_session_dirty();
        self.schedule_session_save();

        let agent = self
            .agent_info(ws_idx, pane_id)
            .ok_or(AgentStartError::TargetUnavailable(params.pane_id))?;
        Ok((agent, argv))
    }

    pub(super) fn agent_start_error_body(
        &self,
        err: AgentStartError,
    ) -> crate::api::schema::ErrorBody {
        match err {
            AgentStartError::InvalidName => crate::api::schema::ErrorBody {
                code: "invalid_agent_name".into(),
                message: INVALID_AGENT_NAME_MESSAGE.into(),
            },
            AgentStartError::UnsupportedKind(kind) => crate::api::schema::ErrorBody {
                code: "unsupported_agent_kind".into(),
                message: format!("unsupported interactive agent kind {kind}"),
            },
            AgentStartError::InvalidArgument => crate::api::schema::ErrorBody {
                code: "invalid_agent_argument".into(),
                message: "agent arguments cannot be encoded safely for the target shell".into(),
            },
            AgentStartError::InvalidTimeout => crate::api::schema::ErrorBody {
                code: "invalid_agent_timeout".into(),
                message: INVALID_AGENT_TIMEOUT_MESSAGE.into(),
            },
            AgentStartError::TargetNotFound(target) => crate::api::schema::ErrorBody {
                code: "agent_pane_not_found".into(),
                message: format!("agent target pane {target} not found"),
            },
            AgentStartError::TargetBusy(target) => crate::api::schema::ErrorBody {
                code: "agent_pane_busy".into(),
                message: format!("agent target pane {target} is not an available shell"),
            },
            AgentStartError::ShellNotReady(target) => crate::api::schema::ErrorBody {
                code: "agent_pane_busy".into(),
                message: format!("the shell in agent target pane {target} is still starting"),
            },
            AgentStartError::TargetUnavailable(target) => crate::api::schema::ErrorBody {
                code: "agent_pane_unavailable".into(),
                message: format!("agent target pane {target} has no live terminal"),
            },
            AgentStartError::InputFailed(message) => crate::api::schema::ErrorBody {
                code: "agent_start_input_failed".into(),
                message,
            },
            AgentStartError::DuplicateName { name, candidates } => crate::api::schema::ErrorBody {
                code: "agent_name_taken".into(),
                message: format!(
                    "agent name {name} is already used; candidates: {}",
                    candidates
                        .into_iter()
                        .map(|candidate| format!(
                            "terminal_id={} pane_id={} workspace_id={} tab_id={} cwd={} status={:?}",
                            candidate.terminal_id,
                            candidate.pane_id,
                            candidate.workspace_id,
                            candidate.tab_id,
                            candidate.cwd.unwrap_or_else(|| "unknown".into()),
                            candidate.agent_status,
                        ))
                        .collect::<Vec<_>>()
                        .join("; ")
                ),
            },
        }
    }

    pub(super) fn agent_target_error_body(
        &self,
        err: TerminalTargetError,
    ) -> crate::api::schema::ErrorBody {
        match err {
            TerminalTargetError::NotFound { target } => crate::api::schema::ErrorBody {
                code: "agent_not_found".into(),
                message: format!("agent target {target} not found"),
            },
            TerminalTargetError::Ambiguous { target, candidates } => {
                crate::api::schema::ErrorBody {
                    code: "agent_target_ambiguous".into(),
                    message: format!(
                        "agent target {target} is ambiguous; candidates: {}",
                        candidates
                            .into_iter()
                            .map(|candidate| format!(
                                "terminal_id={} pane_id={} workspace_id={} tab_id={} cwd={} status={:?}",
                                candidate.terminal_id,
                                candidate.pane_id,
                                candidate.workspace_id,
                                candidate.tab_id,
                                candidate.cwd.unwrap_or_else(|| "unknown".into()),
                                candidate.agent_status,
                            ))
                            .collect::<Vec<_>>()
                            .join("; ")
                    ),
                }
            }
        }
    }

    pub(super) fn agent_rename_error_body(
        &self,
        err: AgentRenameError,
    ) -> crate::api::schema::ErrorBody {
        match err {
            AgentRenameError::Target(err) => self.agent_target_error_body(err),
            AgentRenameError::InvalidName => crate::api::schema::ErrorBody {
                code: "invalid_agent_name".into(),
                message: INVALID_AGENT_NAME_MESSAGE.into(),
            },
            AgentRenameError::NotAgent => crate::api::schema::ErrorBody {
                code: "agent_not_found".into(),
                message: "agent target does not currently host an agent".into(),
            },
            AgentRenameError::PendingLaunch => crate::api::schema::ErrorBody {
                code: "agent_launch_pending".into(),
                message: "agent name cannot change while startup is pending".into(),
            },
            AgentRenameError::Suspended(target) => crate::api::schema::ErrorBody {
                code: "agent_suspended".into(),
                message: format!("agent {target} is suspended; activate it before renaming"),
            },
            AgentRenameError::DuplicateName { name, candidates } => crate::api::schema::ErrorBody {
                code: "agent_name_taken".into(),
                message: format!(
                    "agent name {name} is already used; candidates: {}",
                    candidates
                        .into_iter()
                        .map(|candidate| format!(
                            "terminal_id={} pane_id={} workspace_id={} tab_id={} cwd={} status={:?}",
                            candidate.terminal_id,
                            candidate.pane_id,
                            candidate.workspace_id,
                            candidate.tab_id,
                            candidate.cwd.unwrap_or_else(|| "unknown".into()),
                            candidate.agent_status,
                        ))
                        .collect::<Vec<_>>()
                        .join("; ")
                ),
            },
        }
    }

    pub(super) fn agent_info(
        &self,
        ws_idx: usize,
        pane_id: crate::layout::PaneId,
    ) -> Option<crate::api::schema::AgentInfo> {
        let ws = self.state.workspaces.get(ws_idx)?;
        let pane_state = ws.pane_state(pane_id)?;
        let terminal = self.state.terminals.get(&pane_state.attached_terminal_id)?;
        if !terminal.is_agent_terminal() {
            return None;
        }
        let pane = self.pane_metadata(ws_idx, pane_id)?;
        Some(crate::api::schema::AgentInfo {
            terminal_id: pane.terminal_id,
            name: terminal.agent_name.clone(),
            agent: pane.agent,
            title: pane.title,
            terminal_title: pane.terminal_title,
            terminal_title_stripped: pane.terminal_title_stripped,
            display_agent: pane.display_agent,
            agent_status: pane.agent_status,
            screen_detection_skipped: terminal.full_lifecycle_hook_authority_active(),
            state_labels: pane.state_labels,
            tokens: pane.tokens,
            agent_session: pane.agent_session,
            workspace_id: pane.workspace_id,
            tab_id: pane.tab_id,
            pane_id: pane.pane_id,
            focused: pane.focused,
            launch_pending: terminal.managed_agent_launch_pending(),
            interactive_ready: terminal.managed_agent_interactive_ready(),
            state_change_seq: terminal.last_agent_state_change_seq.unwrap_or(0),
            subagents: terminal.active_subagent_count(),
            background_tasks: terminal.active_background_task_count(),
            auto_suspended: terminal
                .suspended_agent
                .as_ref()
                .is_some_and(|record| record.auto),
            voice: crate::api::schema::AgentVoiceMode::from_detected(terminal.agent_voice()),
            context: super::agent_context::agent_context_info(terminal.agent_context),
            blocked_since: self.agent_blocked_since(terminal),
            remote_agent: terminal
                .agent_remote()
                .map(crate::api::schema::AgentRemoteInfo::from_origin),
            timers: terminal.agent_timers_summary(),
            completion_seq: terminal.last_agent_completion_seq,
            cwd: pane.cwd,
            foreground_cwd: pane.foreground_cwd,
            revision: pane.revision,
        })
    }

    /// Fork: `AgentInfo.blocked_since`: the earlier of the message queue's
    /// user-blocked wait for the terminal (src/app/message_queue.rs) and the
    /// time its screen state turned blocked (while it reads blocked).
    fn agent_blocked_since(&self, terminal: &crate::terminal::TerminalState) -> Option<u64> {
        let queued = self
            .message_queue
            .user_blocked
            .get(terminal.id.as_str())
            .map(|blocked| blocked.since_unix);
        let screen = (terminal.state == crate::detect::AgentState::Blocked)
            .then(|| terminal.agent_state_since_unix_ms.map(|ms| ms / 1000))
            .flatten();
        match (queued, screen) {
            (Some(queued), Some(screen)) => Some(queued.min(screen)),
            (queued, screen) => queued.or(screen),
        }
    }

    fn agent_name_conflicts(
        &self,
        name: &str,
        except_terminal_id: &str,
    ) -> Vec<crate::api::schema::AgentInfo> {
        self.collect_agent_infos()
            .into_iter()
            .filter(|agent| {
                agent.name.as_deref() == Some(name) && agent.terminal_id != except_terminal_id
            })
            .collect()
    }
}

pub(super) fn available_shell_name(runtime: &crate::terminal::TerminalRuntime) -> Option<String> {
    #[cfg(test)]
    if runtime.child_pid().is_none() {
        return Some("sh".into());
    }
    crate::platform::available_pane_shell(runtime.child_pid()?)
}

pub(super) fn runtime_hosts_agent(
    runtime: &crate::terminal::TerminalRuntime,
    expected: crate::detect::Agent,
) -> bool {
    #[cfg(test)]
    if runtime.child_pid().is_none() {
        return true;
    }
    live_runtime_agent(runtime) == Some(expected)
}

/// Fork: the pane's foreground job is still led by the very remote-shell
/// client process a remote agent was identified behind (src/detect/remote.rs),
/// so typed input reaches that agent. The agent itself is only on the other
/// side; its screen, read by the caller's own gates, says whether it can
/// take it.
pub(super) fn runtime_hosts_remote_agent(
    runtime: &crate::terminal::TerminalRuntime,
    remote: Option<crate::detect::remote::RemoteOrigin>,
) -> bool {
    let Some(remote) = remote else {
        return false;
    };
    let Some(pid) = runtime.child_pid() else {
        return false;
    };
    let Some(group) = crate::detect::foreground_process_group_id(pid) else {
        return false;
    };
    let job = crate::detect::foreground_group_leader_job(group);
    remote_client_leads_job(remote, job.as_ref(), crate::platform::process_start_token)
}

/// Fork: `job`'s leader is the client process `remote` was identified
/// behind: same client kind, pid and start token. The pane's own process
/// counts (`ssh -t host claude` run as the pane's command). A held agent's
/// client in the background with another client in front does not.
fn remote_client_leads_job(
    remote: crate::detect::remote::RemoteOrigin,
    job: Option<&crate::platform::ForegroundJob>,
    start_token: impl Fn(u32) -> Option<u64>,
) -> bool {
    let Some(identified) = remote.client_process else {
        return false;
    };
    let Some(leader) = job.and_then(|job| {
        job.processes
            .iter()
            .find(|process| process.pid == job.process_group_id)
    }) else {
        return false;
    };
    leader.pid == identified.pid
        && crate::detect::remote::remote_client(leader) == Some(remote.client)
        && start_token(leader.pid) == identified.start_token
}

fn live_runtime_agent(runtime: &crate::terminal::TerminalRuntime) -> Option<crate::detect::Agent> {
    live_runtime_agent_job(runtime).and_then(|(_, agent)| agent)
}

/// The pane's foreground job together with the agent identified in it, using
/// the same identification chain as detection (process names, then the
/// platform agent hint) so callers never disagree with `runtime_hosts_agent`.
pub(super) fn live_runtime_agent_job(
    runtime: &crate::terminal::TerminalRuntime,
) -> Option<(crate::platform::ForegroundJob, Option<crate::detect::Agent>)> {
    let job = crate::detect::foreground_job(runtime.child_pid()?)?;
    let agent = crate::detect::identify_agent_in_job(&job)
        .map(|(agent, _)| agent)
        .or_else(|| {
            job.processes
                .iter()
                .find_map(|process| crate::platform::process_agent_hint(process.pid))
        });
    Some((job, agent))
}

pub(super) enum AgentStartError {
    InvalidName,
    UnsupportedKind(String),
    InvalidArgument,
    InvalidTimeout,
    TargetNotFound(String),
    TargetBusy(String),
    /// Fork: the shell is the foreground job but its line editor does not
    /// read yet (`ShellGate::LineEditor`).
    ShellNotReady(String),
    TargetUnavailable(String),
    InputFailed(String),
    DuplicateName {
        name: String,
        candidates: Vec<crate::api::schema::AgentInfo>,
    },
}

pub(super) enum AgentRenameError {
    Target(TerminalTargetError),
    InvalidName,
    NotAgent,
    PendingLaunch,
    Suspended(String),
    DuplicateName {
        name: String,
        candidates: Vec<crate::api::schema::AgentInfo>,
    },
}

#[cfg(test)]
mod tests {
    use super::valid_agent_name;

    fn ssh_job(pid: u32) -> crate::platform::ForegroundJob {
        crate::platform::ForegroundJob {
            process_group_id: pid,
            processes: vec![crate::platform::ForegroundProcess {
                pid,
                name: "ssh".into(),
                argv0: None,
                argv: Some(vec!["ssh".into(), "host".into()]),
                cmdline: Some("ssh host".into()),
            }],
        }
    }

    fn held_behind(pid: Option<u32>, token: Option<u64>) -> crate::detect::remote::RemoteOrigin {
        crate::detect::remote::RemoteOrigin {
            client: crate::detect::remote::RemoteClient::Ssh,
            via: crate::detect::remote::RemoteVia::ProgramStatus,
            client_process: pid.map(|pid| crate::detect::remote::RemoteClientProcess {
                pid,
                start_token: token,
            }),
        }
    }

    #[test]
    fn typed_input_goes_only_to_the_client_the_agent_was_identified_behind() {
        let tokens = |pid: u32| Some(u64::from(pid) * 10);
        let remote = held_behind(Some(40), Some(400));
        assert!(super::remote_client_leads_job(
            remote,
            Some(&ssh_job(40)),
            tokens
        ));
        // The agent's ssh is in the background; another ssh leads.
        assert!(!super::remote_client_leads_job(
            remote,
            Some(&ssh_job(41)),
            tokens
        ));
        // The same pid, reused by a later ssh.
        assert!(!super::remote_client_leads_job(
            remote,
            Some(&ssh_job(40)),
            |_| Some(999)
        ));
        // A mark without its client process, or no job, never matches.
        assert!(!super::remote_client_leads_job(
            held_behind(None, None),
            Some(&ssh_job(40)),
            tokens
        ));
        assert!(!super::remote_client_leads_job(remote, None, tokens));
        // Not a remote-shell client in front.
        let mut job = ssh_job(40);
        job.processes[0].name = "vim".into();
        job.processes[0].argv = Some(vec!["vim".into()]);
        assert!(!super::remote_client_leads_job(remote, Some(&job), tokens));
    }

    #[test]
    fn a_pane_whose_own_process_is_the_client_takes_input() {
        // `ssh -t host claude` as the pane's command: its group is the
        // pane's own process, and the mark names it.
        let remote = held_behind(Some(42), Some(420));
        assert!(super::remote_client_leads_job(
            remote,
            Some(&ssh_job(42)),
            |pid| Some(u64::from(pid) * 10)
        ));
    }

    #[test]
    fn agent_names_use_a_small_cli_safe_grammar() {
        for name in ["a", "reviewer-one", "reviewer_2", &"a".repeat(32)] {
            assert!(valid_agent_name(name), "expected {name:?} to be valid");
        }
        for name in [
            "",
            " reviewer",
            "reviewer ",
            "reviewer one",
            "Reviewer",
            "1reviewer",
            "reviewer.one",
            &"a".repeat(33),
        ] {
            assert!(!valid_agent_name(name), "expected {name:?} to be invalid");
        }
    }
}
