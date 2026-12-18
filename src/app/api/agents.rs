use std::time::Duration;

use bytes::Bytes;

use crate::api::schema::{
    AgentActivateParams, AgentPromptParams, AgentRenameParams, AgentRestartParams,
    AgentSendKeysParams, AgentStartParams, AgentSuspendParams, AgentTarget,
    AgentTranscriptBackupPass, PaneReadResult, ResponseResult,
};
use crate::app::App;

use super::responses::{encode_error, encode_error_body, encode_success};

pub(in crate::app) const AGENT_PROMPT_SUBMIT_DELAY: Duration = Duration::from_millis(300);

// Codex's Windows input reader does not surface bracketed paste. It detects the prompt as a
// "paste burst" and, while that burst is buffered, rewrites a following Enter into a newline
// instead of submitting. The burst only flushes after an idle timeout, so any size-based delay is
// a timing guess that fails when ConPTY delivery lags it. Codex flushes a buffered burst
// synchronously when it receives a non-character key, so appending one after the paste gives the
// submission a deterministic paste boundary regardless of prompt size or delivery speed.
//
// Fork: the same holds on every platform for text that does not go in as a bracketed paste
// (an agent message's pointer line, typed as keys; or a pane with bracketed paste off). Codex
// 0.177.3 (codex-rs/tui/src/bottom_pane/paste_burst.rs) takes plain characters arriving less
// than 8 ms apart as a paste burst and turns an Enter that comes within 120 ms
// (PASTE_ENTER_SUPPRESS_WINDOW) of the burst's last character, as Codex timed its handling,
// into a newline. herdr's Enter waited only until the pointer line showed in the box (first
// look 150 ms after the write), so a Codex that read its input late kept the line unsent with
// the cursor on a new empty line. Any non-character key (here Right, a no-op at the end of the
// line) clears that window (clear_window_after_non_char); measured on Codex 0.177.3 under
// tmux: typed line + Enter after 50, 100 or 130 ms inserted a newline, after 150 ms or more it
// submitted; typed line + Right + Enter after 0, 20 or 50 ms submitted.
fn append_codex_paste_boundary(runtime: &crate::terminal::TerminalRuntime, text: &mut Vec<u8>) {
    let keys = match crate::app::api_helpers::encode_api_keys(runtime, &["right".to_string()]) {
        Ok(keys) => keys,
        Err(key) => {
            tracing::warn!(key = %key, "failed to encode Codex paste boundary key");
            return;
        }
    };
    if let Some(key) = keys.into_iter().find(|bytes| !bytes.is_empty()) {
        text.extend_from_slice(&key);
    }
}

/// Fork: whether text written into Codex needs the paste boundary: always on Windows (no
/// bracketed paste there); elsewhere when it goes in as plain keys (a typed pointer line, or
/// bracketed paste off), which Codex's paste-burst detection would hold its Enter against.
fn codex_needs_paste_boundary(typed: bool, bracketed_paste: bool) -> bool {
    cfg!(windows) || typed || !bracketed_paste
}

fn millis(duration: Duration) -> u64 {
    u64::try_from(duration.as_millis()).unwrap_or(u64::MAX)
}

impl App {
    pub(super) fn handle_agent_list(&mut self, id: String) -> String {
        // Fork: sessions no hook reported are read from the agents' argv.
        self.fill_process_agent_sessions();
        encode_success(
            id,
            ResponseResult::AgentList {
                agents: self.collect_agent_infos(),
            },
        )
    }

    pub(super) fn handle_agent_get(&mut self, id: String, target: AgentTarget) -> String {
        self.reconcile_managed_agent_target(&target.target);
        // Fork: a session no hook reported is read from the agent's argv.
        if let Ok(resolved) = self.resolve_agent_target(&target.target) {
            if let Some(terminal_id) = self
                .state
                .terminal_id_for_pane(resolved.ws_idx, resolved.pane_id)
            {
                self.fill_process_agent_session(&terminal_id, false);
            }
        }
        let agent = match self.agent_info_for_target(&target.target) {
            Ok(agent) => agent,
            Err(err) => return encode_error_body(id, self.agent_target_error_body(err)),
        };

        encode_success(id, ResponseResult::AgentInfo { agent })
    }

    pub(super) fn handle_agent_focus(&mut self, id: String, target: AgentTarget) -> String {
        let agent = match self.focus_agent_target(&target.target) {
            Ok(agent) => agent,
            Err(err) => return encode_error_body(id, self.agent_target_error_body(err)),
        };

        encode_success(id, ResponseResult::AgentInfo { agent })
    }

    pub(super) fn handle_agent_rename(&mut self, id: String, params: AgentRenameParams) -> String {
        // Teams (fork): teammates address a member by name.
        let team_member = self.team_member_before_rename(&params.target);
        let agent = match self.rename_agent_target(&params.target, params.name) {
            Ok(agent) => agent,
            Err(err) => return encode_error_body(id, self.agent_rename_error_body(err)),
        };
        if let Some((pane, old_name)) = team_member {
            self.team_follow_agent_rename(pane, old_name);
        }

        encode_success(id, ResponseResult::AgentInfo { agent })
    }

    pub(super) fn handle_agent_start(&mut self, id: String, params: AgentStartParams) -> String {
        let (agent, argv) = match self.start_agent(params) {
            Ok(started) => started,
            Err(err) => return encode_error_body(id, self.agent_start_error_body(err)),
        };

        encode_success(id, ResponseResult::AgentStarted { agent, argv })
    }

    pub(super) fn handle_agent_suspend(
        &mut self,
        id: String,
        params: AgentSuspendParams,
    ) -> String {
        let pane_id = match self.suspend_agent(&params.target) {
            Ok(pane_id) => pane_id,
            Err(err) => return encode_error_body(id, self.agent_suspend_error_body(err)),
        };

        encode_success(id, ResponseResult::AgentSuspended { pane_id })
    }

    pub(super) fn handle_agent_activate(
        &mut self,
        id: String,
        params: AgentActivateParams,
    ) -> String {
        let pane_id = match self.activate_agent(&params.target) {
            Ok(pane_id) => pane_id,
            Err(err) => return encode_error_body(id, self.agent_activate_error_body(err)),
        };

        encode_success(id, ResponseResult::AgentActivated { pane_id })
    }

    pub(super) fn handle_agent_restart(
        &mut self,
        id: String,
        params: AgentRestartParams,
    ) -> String {
        let pane_id = match self.restart_agent(&params.target) {
            Ok(pane_id) => pane_id,
            Err(err) => return encode_error_body(id, self.agent_restart_error_body(err)),
        };

        encode_success(id, ResponseResult::AgentRestarted { pane_id })
    }

    /// Fork (force suspend): `agent.suspend_force`, refused unless the
    /// request came through the client shell lane (the user).
    pub(super) fn handle_agent_suspend_force(
        &mut self,
        id: String,
        params: AgentSuspendParams,
    ) -> String {
        if let Some(body) = self.force_user_only_refusal("suspend", &params.target) {
            return encode_error_body(id, body);
        }
        let pane_id = match self.force_suspend_agent(&params.target) {
            Ok(pane_id) => pane_id,
            Err(err) => return encode_error_body(id, self.agent_suspend_error_body(err)),
        };

        encode_success(id, ResponseResult::AgentSuspended { pane_id })
    }

    /// Fork (force suspend): `agent.restart_force`, as `agent.suspend_force`.
    pub(super) fn handle_agent_restart_force(
        &mut self,
        id: String,
        params: AgentRestartParams,
    ) -> String {
        if let Some(body) = self.force_user_only_refusal("restart", &params.target) {
            return encode_error_body(id, body);
        }
        let pane_id = match self.force_restart_agent(&params.target) {
            Ok(pane_id) => pane_id,
            Err(err) => return encode_error_body(id, self.agent_restart_error_body(err)),
        };

        encode_success(id, ResponseResult::AgentRestarted { pane_id })
    }

    pub(crate) fn handle_deferred_agent_api_request(
        &mut self,
        request: crate::api::schema::Request,
        respond_to: std::sync::mpsc::Sender<String>,
    ) -> bool {
        let crate::api::schema::Method::AgentPrompt(params) = request.method else {
            return false;
        };
        // Fork: an older herdr_agents MCP server's message (module docs of
        // crate::app::message_queue): guarded, and queued instead of refused.
        let legacy = crate::app::message_queue::is_legacy_agent_message(&request.id);
        let params = if legacy {
            match self.legacy_agent_message(&request.id, params) {
                crate::app::message_queue::LegacyPrompt::TypeNow(params) => params,
                crate::app::message_queue::LegacyPrompt::Answered(response) => {
                    let _ = respond_to.send(response);
                    return true;
                }
            }
        } else {
            params
        };
        let request_id = request.id;
        let validated = match self.validate_agent_prompt(request_id.clone(), &params) {
            Ok(validated) => validated,
            Err(response) => {
                let response = self.legacy_refusal_response(legacy, &request_id, &params, response);
                let _ = respond_to.send(response);
                return true;
            }
        };
        // Fork (agent handoff, src/app/agent_handoff.rs): nothing lands
        // between the handoff turn, /compact and the resume line. Checked
        // here, not in validate_agent_prompt, which herdr's own typing for
        // the run goes through. A legacy message is queued and held.
        if self
            .agent_handoff
            .holds_messages(&validated.terminal_id.to_string())
        {
            let response = encode_error(
                request_id.clone(),
                "agent_not_ready",
                "handoff and compaction in progress; try again once it is done",
            );
            let response = self.legacy_refusal_response(legacy, &request_id, &params, response);
            let _ = respond_to.send(response);
            return true;
        }
        // Start the completion waiter before submitting, so a refused thread
        // fails the request while nothing has been sent yet.
        let (handoff_tx, handoff_rx) = std::sync::mpsc::channel::<(
            String,
            crate::api::schema::AgentInfo,
            std::sync::mpsc::Receiver<std::io::Result<()>>,
        )>();
        let waiter_respond_to = respond_to.clone();
        let spawned = crate::thread_spawn::spawn_named("herdr-agent-prompt", move || {
            let Ok((id, agent, completion)) = handoff_rx.recv() else {
                return;
            };
            let response = match completion.recv() {
                Ok(Ok(())) => encode_success(id, ResponseResult::AgentPrompted { agent }),
                Ok(Err(err)) if err.kind() == std::io::ErrorKind::TimedOut => {
                    encode_error(id, "timeout", err.to_string())
                }
                Ok(Err(err)) => encode_error(id, "agent_prompt_failed", err.to_string()),
                Err(_) => encode_error(id, "agent_prompt_failed", "pty actor closed"),
            };
            let _ = waiter_respond_to.send(response);
        });
        if let Err(err) = spawned {
            tracing::warn!(err = %err, "failed to spawn agent prompt thread");
            let _ = respond_to.send(encode_error(
                validated.id,
                "agent_prompt_failed",
                format!("could not start prompt completion waiter: {err}"),
            ));
            return true;
        }
        match self.submit_agent_prompt(
            validated,
            &params,
            crate::agents_model::InputSource::Programmatic(crate::agents_model::Programmatic::Api),
            false,
        ) {
            Ok(submission) => {
                let _ = handoff_tx.send(submission);
            }
            Err(response) => {
                let response = self.legacy_refusal_response(legacy, &request_id, &params, response);
                let _ = respond_to.send(response);
            }
        }
        true
    }

    /// Fork: a legacy agent message refused because the target is busy is
    /// queued instead (module docs of crate::app::message_queue).
    fn legacy_refusal_response(
        &mut self,
        legacy: bool,
        request_id: &str,
        params: &AgentPromptParams,
        response: String,
    ) -> String {
        let busy = legacy
            && matches!(
                serde_json::from_str::<serde_json::Value>(&response)
                    .ok()
                    .and_then(|value| value["error"]["code"].as_str().map(str::to_string))
                    .as_deref(),
                Some("user_typing" | "input_box_absent" | "agent_blocked" | "agent_not_ready")
            );
        if busy {
            self.queue_legacy_message(request_id, params.clone())
        } else {
            response
        }
    }

    pub(in crate::app) fn queue_agent_prompt(
        &mut self,
        id: String,
        params: AgentPromptParams,
        source: crate::agents_model::InputSource,
    ) -> Result<
        (
            String,
            crate::api::schema::AgentInfo,
            std::sync::mpsc::Receiver<std::io::Result<()>>,
        ),
        String,
    > {
        self.queue_agent_prompt_as(id, params, source, false)
    }

    /// [`Self::queue_agent_prompt`]; `typed` writes the text as plain
    /// keystrokes instead of a bracketed paste (fork: an agent message's
    /// pointer line, src/app/message_pointer.rs).
    pub(in crate::app) fn queue_agent_prompt_as(
        &mut self,
        id: String,
        params: AgentPromptParams,
        source: crate::agents_model::InputSource,
        typed: bool,
    ) -> Result<
        (
            String,
            crate::api::schema::AgentInfo,
            std::sync::mpsc::Receiver<std::io::Result<()>>,
        ),
        String,
    > {
        let validated = self.validate_agent_prompt(id, &params)?;
        self.submit_agent_prompt(validated, &params, source, typed)
    }

    /// Runs every check that can reject a prompt without touching the pane.
    /// (Fork: the message queue runs it before a coordinator turn marker.)
    pub(in crate::app) fn validate_agent_prompt(
        &self,
        id: String,
        params: &AgentPromptParams,
    ) -> Result<ValidatedAgentPrompt, String> {
        if params.text.is_empty() {
            return Err(encode_error(
                id,
                "empty_agent_prompt",
                "agent prompt must not be empty",
            ));
        }
        let resolved = match self.resolve_agent_target(&params.target) {
            Ok(resolved) => resolved,
            Err(err) => return Err(encode_error_body(id, self.agent_target_error_body(err))),
        };
        let Some(terminal_id) = self
            .state
            .workspaces
            .get(resolved.ws_idx)
            .and_then(|workspace| workspace.terminal_id(resolved.pane_id))
            .cloned()
        else {
            return Err(agent_not_found(id, &params.target));
        };
        let Some(terminal) = self.state.terminals.get(&terminal_id) else {
            return Err(agent_not_found(id, &params.target));
        };
        // During the exit wait every other gate still passes; the text and
        // the delayed Enter would land in the bare shell once the agent exits.
        if terminal.suspended_agent.is_some() {
            return Err(agent_suspended(id, &params.target));
        }
        // Fork (lost-message fix, src/app/message_queue/submit.rs): an
        // agent message's text is in and its Enter waits for the input box
        // to show it; anything typed now would land in that text.
        if self.message_queue.delivery.submitting(terminal_id.as_str()) {
            return Err(encode_error(
                id,
                "busy",
                format!(
                    "agent {} is taking an agent message (its Enter is pending); try again in a moment",
                    params.target
                ),
            ));
        }
        if terminal.state == crate::detect::AgentState::Blocked {
            return Err(encode_error(
                id,
                "agent_blocked",
                format!(
                    "agent {} is blocked and requires interactive input",
                    params.target
                ),
            ));
        }
        let Some(expected_agent) = terminal.effective_known_agent() else {
            return Err(agent_not_ready(id, &params.target));
        };
        if terminal.managed_agent_launch_pending() {
            return Err(agent_not_ready(id, &params.target));
        }
        let Some(runtime) = self.lookup_runtime_sender(resolved.ws_idx, resolved.pane_id) else {
            return Err(agent_not_found(id, &params.target));
        };
        // Fork (OSC 7501): the agent's own status report says it waits on
        // its user. A veto only, guarded or not: the screen may misread a
        // dialog as idle, and an idle report never frees a blocked screen.
        if runtime.program_status_blocked() {
            return Err(encode_error(
                id,
                "agent_blocked",
                format!(
                    "agent {} is blocked and requires interactive input (its own status report)",
                    params.target
                ),
            ));
        }
        let hosts_agent = super::super::agents::runtime_hosts_agent(runtime, expected_agent)
            || super::super::agents::runtime_hosts_remote_agent(runtime, terminal.agent_remote());
        // Fork test seam: the coordinator smoke tests' stub pane stands in
        // for the agent process.
        #[cfg(test)]
        let hosts_agent = hosts_agent || self.coordinator.assume_shell_ready;
        if !hosts_agent {
            return Err(encode_error(
                id,
                "agent_not_ready",
                format!(
                    "agent {} is no longer the pane foreground process",
                    params.target
                ),
            ));
        }
        // Fork typing guard, checked on the thread that also applies client
        // input, right before anything is written.
        if params.guard_user_typing {
            // Fork: a voice session holds automatic typing like a typing user.
            let voice = terminal
                .agent_voice()
                .active()
                .then_some(crate::app::typing_guard::TypingBlock::VoiceMode);
            let block = voice.or_else(|| {
                crate::app::typing_guard::runtime_typing_block(
                    Some(expected_agent),
                    runtime,
                    std::time::Instant::now(),
                )
            });
            if let Some(block) = block {
                // Fork: `input_box_absent` when the agent's input box is not
                // on its screen (a dialog, a menu), else `user_typing`.
                return Err(encode_error(
                    id,
                    block.error_code(),
                    format!(
                        "not typed into {}: {}; retry later",
                        params.target,
                        block.reason()
                    ),
                ));
            }
        }
        let Some(agent) = self.agent_info(resolved.ws_idx, resolved.pane_id) else {
            return Err(agent_not_found(id, &params.target));
        };
        Ok(ValidatedAgentPrompt {
            id,
            ws_idx: resolved.ws_idx,
            pane_id: resolved.pane_id,
            terminal_id,
            expected_agent,
            agent,
        })
    }

    /// Writes a validated prompt; `typed` writes the text as plain
    /// keystrokes instead of a bracketed paste (fork), `source` is the
    /// fork's input attribution.
    fn submit_agent_prompt(
        &mut self,
        validated: ValidatedAgentPrompt,
        params: &AgentPromptParams,
        source: crate::agents_model::InputSource,
        typed: bool,
    ) -> Result<
        (
            String,
            crate::api::schema::AgentInfo,
            std::sync::mpsc::Receiver<std::io::Result<()>>,
        ),
        String,
    > {
        self.write_agent_prompt(validated, params, source, typed, false)
            .map(|(id, agent, completion, _)| (id, agent, completion))
    }

    /// Fork (lost-message fix, src/app/message_queue.rs): validate and
    /// write only the prompt's text, no Enter; the queue presses Enter once
    /// the text shows in the agent's input box. Returns the Enter bytes.
    pub(in crate::app) fn queue_agent_prompt_text(
        &mut self,
        id: String,
        params: AgentPromptParams,
        source: crate::agents_model::InputSource,
        typed: bool,
    ) -> Result<Vec<u8>, String> {
        let validated = self.validate_agent_prompt(id, &params)?;
        self.write_agent_prompt(validated, &params, source, typed, true)
            .map(|(_, _, _, enter)| enter)
    }

    /// [`Self::submit_agent_prompt`]; `hold_enter` writes the text alone
    /// (an empty Enter) and returns the Enter bytes for a later write.
    #[allow(clippy::type_complexity)] // submit_agent_prompt's tuple plus the Enter bytes.
    fn write_agent_prompt(
        &mut self,
        validated: ValidatedAgentPrompt,
        params: &AgentPromptParams,
        source: crate::agents_model::InputSource,
        typed: bool,
        hold_enter: bool,
    ) -> Result<
        (
            String,
            crate::api::schema::AgentInfo,
            std::sync::mpsc::Receiver<std::io::Result<()>>,
            Vec<u8>,
        ),
        String,
    > {
        let ValidatedAgentPrompt {
            id,
            ws_idx,
            pane_id,
            terminal_id,
            expected_agent,
            agent,
        } = validated;
        let Some(runtime) = self.lookup_runtime_sender(ws_idx, pane_id) else {
            return Err(agent_not_found(id, &params.target));
        };
        #[cfg(windows)]
        let submit_deadline = params
            .wait
            .as_ref()
            .and_then(|wait| wait.submission_deadline);
        #[cfg(not(windows))]
        let submit_deadline = None;
        if expected_agent == crate::detect::Agent::GithubCopilot {
            // Copilot ignores synthetic Enter after focus loss until it receives focus gained.
            let focus = match crate::ghostty::encode_focus(crate::ghostty::FocusEvent::Gained) {
                Ok(focus) => focus,
                Err(err) => {
                    return Err(encode_error(id, "agent_prompt_failed", err.to_string()));
                }
            };
            if let Err(err) = runtime.try_send_bytes(Bytes::from(focus)) {
                return Err(encode_error(id, "agent_prompt_failed", err.to_string()));
            }
        }
        let (text, enter) =
            crate::app::api_helpers::encode_api_submission_parts(runtime, &params.text);
        let text = if typed {
            params.text.as_bytes().to_vec()
        } else {
            text
        };
        let text = if expected_agent == crate::detect::Agent::Codex
            && codex_needs_paste_boundary(typed, runtime.bracketed_paste_enabled())
        {
            let mut text = text;
            append_codex_paste_boundary(runtime, &mut text);
            text
        } else {
            text
        };
        let (enter, held, delay) = if hold_enter {
            (Vec::new(), enter, Duration::ZERO)
        } else {
            (enter, Vec::new(), AGENT_PROMPT_SUBMIT_DELAY)
        };
        let completion = runtime
            .queue_user_input_submission(
                Bytes::from(text),
                Bytes::from(enter),
                delay,
                submit_deadline,
            )
            .map_err(|err| encode_error(id.clone(), "agent_prompt_failed", err.to_string()))?;
        self.note_input(&terminal_id, source);
        Ok((id, agent, completion, held))
    }

    /// The transcript backup store and schedule. Reads the store on demand;
    /// it holds one small metadata file per session.
    pub(super) fn handle_agent_transcripts(&mut self, id: String) -> String {
        let schedule = self.agent_transcript_backup_schedule();
        let store_dir = crate::persist::agent_transcripts::store_dir();
        let summary = match crate::persist::agent_transcripts::summarize_store(&store_dir) {
            Ok(summary) => summary,
            Err(err) => {
                return encode_error(
                    id,
                    "agent_transcripts_unavailable",
                    format!("failed to read the transcript store: {err}"),
                )
            }
        };
        encode_success(
            id,
            ResponseResult::AgentTranscripts {
                store_dir: store_dir.display().to_string(),
                enabled: schedule.enabled,
                sessions: summary.sessions,
                native_missing: summary.native_missing,
                transcript_bytes: summary.transcript_bytes,
                disk_bytes: summary.disk_bytes,
                last_pass: schedule.last_pass.map(|pass| AgentTranscriptBackupPass {
                    finished_unix: pass
                        .finished
                        .duration_since(std::time::UNIX_EPOCH)
                        .map(|age| age.as_secs())
                        .unwrap_or(0),
                    duration_ms: millis(pass.duration),
                    updated: pass.summary.updated as u64,
                    unchanged: pass.summary.unchanged as u64,
                    skipped: pass.summary.skipped as u64,
                    failed: pass.summary.failed as u64,
                }),
                next_pass_in_ms: schedule.next_pass_in.map(millis),
            },
        )
    }

    pub(super) fn handle_agent_read(
        &mut self,
        id: String,
        params: crate::api::schema::AgentReadParams,
    ) -> String {
        let resolved = match self.resolve_agent_target(&params.target) {
            Ok(resolved) => resolved,
            Err(err) => return encode_error_body(id, self.agent_target_error_body(err)),
        };
        let Some((pane, workspace_id)) = self.lookup_runtime(resolved.ws_idx, resolved.pane_id)
        else {
            // Fork (suspended release).
            if let Some(message) = self.released_terminal_message(resolved.ws_idx, resolved.pane_id)
            {
                return encode_error(id, crate::app::terminal_release::TERMINAL_RELEASED, message);
            }
            return agent_not_found(id, &params.target);
        };
        let snapshot = crate::app::api_helpers::read_terminal_snapshot(
            pane,
            params.source,
            params.format,
            params.lines,
        );

        encode_success(
            id,
            ResponseResult::PaneRead {
                read: PaneReadResult {
                    pane_id: self
                        .public_pane_id(resolved.ws_idx, resolved.pane_id)
                        .unwrap_or_else(|| params.target.clone()),
                    workspace_id,
                    tab_id: self
                        .public_tab_id(resolved.ws_idx, resolved.tab_idx)
                        .unwrap(),
                    source: params.source,
                    format: params.format,
                    text: snapshot.text,
                    revision: 0,
                    truncated: snapshot.truncated,
                },
            },
        )
    }

    pub(super) fn handle_agent_explain(&mut self, id: String, target: AgentTarget) -> String {
        let resolved = match self.resolve_agent_target(&target.target) {
            Ok(resolved) => resolved,
            Err(err) => return encode_error_body(id, self.agent_target_error_body(err)),
        };
        let Some((pane, _workspace_id)) = self.lookup_runtime(resolved.ws_idx, resolved.pane_id)
        else {
            return agent_not_found(id, &target.target);
        };
        let Some(terminal_id) = self
            .state
            .workspaces
            .get(resolved.ws_idx)
            .and_then(|workspace| workspace.terminal_id(resolved.pane_id))
        else {
            return agent_not_found(id, &target.target);
        };
        let Some(terminal) = self.state.terminals.get(terminal_id) else {
            return agent_not_found(id, &target.target);
        };
        if terminal.full_lifecycle_hook_authority_active() {
            let mut explain = serde_json::json!({
                "agent": terminal.effective_agent_label().unwrap_or("unknown"),
                "state": crate::detect::manifest::agent_state_label(terminal.state),
                "manifest_source": null,
                "manifest_version": null,
                "cached_remote_version": null,
                "local_override_shadowing_remote": false,
                "remote_update_status": null,
                "remote_update_error": null,
                "matched_rule": null,
                "visible_idle": false,
                "visible_blocker": false,
                "visible_working": false,
                "screen_detection_skipped": true,
                "screen_detection_skip_reason": "full_lifecycle_hook_authority",
                "skip_state_update": false,
                "skipped_update_reason": null,
                "fallback_reason": null,
                "warning": null,
                "evaluated_rules": [],
            });
            // Fork (OSC 7501): the records, with no screen state to compare.
            insert_program_status(&mut explain, pane.program_status_snapshot().to_json(None));
            insert_remote_agent(&mut explain, terminal.agent_remote());
            return encode_success(id, ResponseResult::AgentExplain { explain });
        }
        let Some(agent) = terminal.effective_known_agent().or(terminal.detected_agent) else {
            return encode_error(
                id,
                "agent_explain_unavailable",
                format!(
                    "agent target {} does not have a detected agent label",
                    target.target
                ),
            );
        };

        let screen = pane.detection_text();
        let osc_title = pane.agent_osc_title();
        let osc_progress = pane.agent_osc_progress();
        let explain = crate::detect::manifest::explain_with_input(
            agent,
            crate::detect::manifest::DetectionInput {
                screen: &screen,
                osc_title: &osc_title,
                osc_progress: &osc_progress,
            },
        );
        let mut value = crate::detect::manifest::explain_to_json_value(&explain);
        // Fork (OSC 7501): the program's own status records next to the
        // screen verdict they are compared with.
        insert_program_status(
            &mut value,
            pane.program_status_snapshot().to_json(Some(explain.state)),
        );
        insert_remote_agent(&mut value, terminal.agent_remote());

        encode_success(id, ResponseResult::AgentExplain { explain: value })
    }

    pub(super) fn handle_agent_send_keys(
        &mut self,
        id: String,
        params: AgentSendKeysParams,
    ) -> String {
        let resolved = match self.resolve_agent_target(&params.target) {
            Ok(resolved) => resolved,
            Err(err) => return encode_error_body(id, self.agent_target_error_body(err)),
        };
        let Some(terminal_id) = self
            .state
            .workspaces
            .get(resolved.ws_idx)
            .and_then(|workspace| workspace.terminal_id(resolved.pane_id))
        else {
            return agent_not_found(id, &params.target);
        };
        let Some(terminal) = self.state.terminals.get(terminal_id) else {
            return agent_not_found(id, &params.target);
        };
        // Keys sent during the exit wait would reach the bare shell.
        if terminal.suspended_agent.is_some() {
            return agent_suspended(id, &params.target);
        }
        let Some(expected_agent) = terminal.effective_known_agent() else {
            return agent_not_ready(id, &params.target);
        };
        let Some(runtime) = self.lookup_runtime_sender(resolved.ws_idx, resolved.pane_id) else {
            return agent_not_found(id, &params.target);
        };
        if !super::super::agents::runtime_hosts_agent(runtime, expected_agent)
            && !super::super::agents::runtime_hosts_remote_agent(runtime, terminal.agent_remote())
        {
            return agent_not_ready(id, &params.target);
        }
        let encoded = match super::super::api_helpers::encode_api_keys(runtime, &params.keys) {
            Ok(encoded) => encoded,
            Err(key) => {
                return encode_error(id, "invalid_key", format!("unsupported key {key}"));
            }
        };
        let bytes: Vec<u8> = encoded.into_iter().flatten().collect();
        if let Err(err) = runtime.try_send_bytes(Bytes::from(bytes)) {
            return encode_error(id, "agent_send_keys_failed", err.to_string());
        }
        // Fork (agents v2): a scripted write, for the turn origin.
        self.note_pane_input(
            resolved.ws_idx,
            resolved.pane_id,
            crate::agents_model::InputSource::Programmatic(crate::agents_model::Programmatic::Api),
        );

        encode_success(id, ResponseResult::Ok {})
    }
}

/// Fork (OSC 7501): adds `program_status` to an explain object.
fn insert_program_status(explain: &mut serde_json::Value, program_status: serde_json::Value) {
    if let Some(object) = explain.as_object_mut() {
        object.insert("program_status".into(), program_status);
    }
}

/// Fork: where the agent runs when it is behind a remote-shell client
/// (src/detect/remote.rs); `null` for a local agent.
fn insert_remote_agent(
    explain: &mut serde_json::Value,
    remote: Option<crate::detect::remote::RemoteOrigin>,
) {
    if let Some(object) = explain.as_object_mut() {
        object.insert(
            "remote_agent".into(),
            remote.map_or(serde_json::Value::Null, |remote| {
                serde_json::json!({
                    "client": remote.client.label(),
                    "via": remote.via.label(),
                })
            }),
        );
    }
}

pub(in crate::app) struct ValidatedAgentPrompt {
    id: String,
    ws_idx: usize,
    pane_id: crate::layout::PaneId,
    terminal_id: crate::terminal::TerminalId,
    expected_agent: crate::detect::Agent,
    agent: crate::api::schema::AgentInfo,
}

fn agent_not_ready(id: String, target: &str) -> String {
    encode_error(
        id,
        "agent_not_ready",
        format!("agent {target} is not an active named agent"),
    )
}

fn agent_not_found(id: String, target: &str) -> String {
    encode_error(
        id,
        "agent_not_found",
        format!("agent target {target} not found"),
    )
}

fn agent_suspended(id: String, target: &str) -> String {
    encode_error(
        id,
        "agent_suspended",
        format!("agent {target} is suspended"),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        api::schema::{AgentStatus, SuccessResponse},
        app::Mode,
        config::Config,
        detect::{Agent, AgentState},
        workspace::Workspace,
    };

    fn app_with_agent() -> App {
        let (_api_tx, api_rx) = tokio::sync::mpsc::unbounded_channel();
        let mut app = App::new(
            &Config::default(),
            crate::app::AppPolicy::TEST,
            None,
            api_rx,
            crate::api::EventHub::default(),
        );
        app.state.workspaces = vec![Workspace::test_new("agent")];
        app.state.ensure_test_terminals();
        app.state.active = Some(0);
        app.state.selected = 0;
        app.state.mode = Mode::Terminal;
        app
    }

    fn start_deferred_agent_prompt(
        app: &mut App,
        id: &str,
        params: AgentPromptParams,
    ) -> std::sync::mpsc::Receiver<String> {
        let (respond_to, response_rx) = std::sync::mpsc::channel();
        assert!(app.handle_deferred_agent_api_request(
            crate::api::schema::Request {
                id: id.into(),
                method: crate::api::schema::Method::AgentPrompt(params),
            },
            respond_to,
        ));
        response_rx
    }

    fn run_deferred_agent_prompt(app: &mut App, id: &str, params: AgentPromptParams) -> String {
        start_deferred_agent_prompt(app, id, params)
            .recv_timeout(Duration::from_secs(1))
            .expect("agent prompt responds after submission")
    }

    #[cfg(windows)]
    #[tokio::test]
    async fn windows_codex_prompt_flushes_paste_burst_before_enter() {
        let mut app = app_with_agent();
        let pane_id = app.state.workspaces[0].tabs[0].root_pane;
        let terminal_id = app.state.workspaces[0].tabs[0].panes[&pane_id]
            .attached_terminal_id
            .clone();
        let terminal = app.state.terminals.get_mut(&terminal_id).unwrap();
        terminal.set_agent_name("reviewer".into());
        terminal.set_detected_state(Some(Agent::Codex), AgentState::Idle);
        let (runtime, mut rx) = crate::terminal::TerminalRuntime::test_with_channel(80, 24);
        app.state.insert_test_runtime(pane_id, runtime);

        let response = run_deferred_agent_prompt(
            &mut app,
            "req",
            AgentPromptParams {
                target: "reviewer".into(),
                text: "A != B".into(),
                wait: None,
            },
        );
        let success: SuccessResponse = serde_json::from_str(&response).unwrap();
        assert!(matches!(
            success.result,
            ResponseResult::AgentPrompted { .. }
        ));
        // The non-character key must precede Enter so Codex commits the paste burst first.
        assert_eq!(rx.try_recv().unwrap(), Bytes::from_static(b"A != B\x1b[C"));
        assert_eq!(rx.try_recv().unwrap(), Bytes::from_static(b"\r"));
    }

    /// Fork: the paste boundary policy for Codex (see append_codex_paste_boundary).
    #[test]
    fn codex_gets_a_paste_boundary_after_text_that_is_not_a_bracketed_paste() {
        assert!(
            codex_needs_paste_boundary(true, true),
            "a typed pointer line"
        );
        assert!(
            codex_needs_paste_boundary(false, false),
            "bracketed paste off"
        );
        assert_eq!(
            codex_needs_paste_boundary(false, true),
            cfg!(windows),
            "a bracketed paste needs none outside Windows"
        );
    }

    /// Fork: Codex 0.177.3 turns an Enter within 120 ms of a burst of typed
    /// characters into a newline; a Right after the typed text ends that
    /// window, and a bracketed paste (unix) goes in as before.
    #[cfg(not(windows))]
    #[tokio::test]
    async fn codex_typed_text_ends_with_a_paste_boundary_and_a_paste_does_not() {
        let mut app = app_with_agent();
        let pane_id = app.state.workspaces[0].tabs[0].root_pane;
        let terminal_id = app.state.workspaces[0].tabs[0].panes[&pane_id]
            .attached_terminal_id
            .clone();
        let terminal = app.state.terminals.get_mut(&terminal_id).unwrap();
        terminal.set_agent_name("reviewer".into());
        terminal.set_detected_state(Some(Agent::Codex), AgentState::Idle);
        let (runtime, mut rx) =
            crate::terminal::TerminalRuntime::test_with_channel_and_scrollback_bytes(
                80, 24, 0, b"", 4,
            );
        runtime.test_process_pty_bytes(b"\x1b[?2004h");
        app.state.insert_test_runtime(pane_id, runtime);
        let params = || AgentPromptParams {
            target: "reviewer".into(),
            text: "herdr+ message m1 from lead: read it with agents_messages id=m1".into(),
            wait: None,
            guard_user_typing: false,
        };

        let enter = app
            .queue_agent_prompt_text(
                "req-typed".into(),
                params(),
                crate::agents_model::InputSource::Programmatic(
                    crate::agents_model::Programmatic::Api,
                ),
                true,
            )
            .unwrap();
        assert_eq!(enter, b"\r");
        let typed = rx.recv().await.unwrap();
        assert_eq!(
            typed,
            Bytes::from_static(
                b"herdr+ message m1 from lead: read it with agents_messages id=m1\x1b[C"
            )
        );

        app.queue_agent_prompt_text(
            "req-paste".into(),
            params(),
            crate::agents_model::InputSource::Programmatic(crate::agents_model::Programmatic::Api),
            false,
        )
        .unwrap();
        let pasted = rx.recv().await.unwrap();
        assert_eq!(
            pasted,
            Bytes::from_static(
                b"\x1b[200~herdr+ message m1 from lead: read it with agents_messages id=m1\x1b[201~"
            )
        );
    }

    #[tokio::test]
    async fn a_false_process_exit_makes_a_named_live_agent_unreachable_by_name() {
        // Reproduces the registration loss reported on #3225 by rszrszrsz:
        // a live agent pane with an assigned name stops resolving by that name
        // while its process keeps running, and renaming is the only recovery.
        let mut app = app_with_agent();
        let pane_id = app.state.workspaces[0].tabs[0].root_pane;
        let terminal_id = app.state.workspaces[0].tabs[0].panes[&pane_id]
            .attached_terminal_id
            .clone();
        let observed_at = std::time::Instant::now();
        let terminal = app.state.terminals.get_mut(&terminal_id).unwrap();
        terminal.set_detected_state(Some(Agent::Pi), AgentState::Working);
        terminal.set_agent_name("reviewer".into());

        let found = app.handle_agent_get(
            "req:before".into(),
            AgentTarget {
                target: "reviewer".into(),
            },
        );
        assert!(
            serde_json::from_str::<SuccessResponse>(&found).is_ok(),
            "the assigned name must resolve while the agent is running: {found}"
        );

        // One process-exit observation, then the same agent is observed alive
        // again on the next probe - the process never actually went away.
        app.handle_internal_event(crate::events::AppEvent::StateChanged {
            pane_id,
            agent: Some(Agent::Pi),
            state: AgentState::Idle,
            visible_blocker: false,
            visible_working: false,
            voice: crate::detect::AgentVoice::Off,
            process_exited: true,
            observed_at,
        });
        app.handle_internal_event(crate::events::AppEvent::AgentProcessDetected {
            pane_id,
            agent: Agent::Pi,
            remote: None,
            observed_at: observed_at + std::time::Duration::from_secs(1),
        });

        let terminal = &app.state.terminals[&terminal_id];
        assert_eq!(
            terminal.detected_agent,
            Some(Agent::Pi),
            "the agent process is still there"
        );

        let after = app.handle_agent_get(
            "req:after".into(),
            AgentTarget {
                target: "reviewer".into(),
            },
        );
        assert!(
            serde_json::from_str::<SuccessResponse>(&after).is_ok(),
            "a live agent must stay reachable by its assigned name: {after}"
        );
    }

    #[tokio::test]
    async fn agent_prompt_sends_text_then_delays_enter() {
        let mut app = app_with_agent();
        let pane_id = app.state.workspaces[0].tabs[0].root_pane;
        let terminal_id = app.state.workspaces[0].tabs[0].panes[&pane_id]
            .attached_terminal_id
            .clone();
        let terminal = app.state.terminals.get_mut(&terminal_id).unwrap();
        terminal.set_agent_name("reviewer".into());
        terminal.set_detected_state(Some(Agent::OpenCode), AgentState::Working);
        let (runtime, mut rx) =
            crate::terminal::TerminalRuntime::test_with_channel_and_scrollback_bytes(
                80, 24, 0, b"", 2,
            );
        runtime.test_process_pty_bytes(b"\x1b[?2004h");
        app.state.insert_test_runtime(pane_id, runtime);

        let public_pane_id = app.public_pane_id(0, pane_id).unwrap();
        let bracketed_started = std::time::Instant::now();
        let response_rx = start_deferred_agent_prompt(
            &mut app,
            "req",
            AgentPromptParams {
                target: public_pane_id,
                text: "A != B".into(),
                wait: None,
                guard_user_typing: false,
            },
        );
        assert!(response_rx.try_recv().is_err());
        let response = response_rx
            .recv_timeout(Duration::from_secs(1))
            .expect("agent prompt responds after submission");
        let success: SuccessResponse = serde_json::from_str(&response).unwrap();
        let ResponseResult::AgentPrompted { agent, .. } = success.result else {
            panic!("expected prompted response");
        };
        assert_eq!(agent.name.as_deref(), Some("reviewer"));
        assert_eq!(
            rx.try_recv().unwrap(),
            Bytes::from_static(b"\x1b[200~A != B\x1b[201~")
        );
        assert_eq!(rx.try_recv().unwrap(), Bytes::from_static(b"\r"));
        assert!(bracketed_started.elapsed() >= AGENT_PROMPT_SUBMIT_DELAY);

        app.lookup_runtime_sender(0, pane_id)
            .unwrap()
            .test_process_pty_bytes(b"\x1b[?2004l");
        let raw_started = std::time::Instant::now();
        let raw = run_deferred_agent_prompt(
            &mut app,
            "req-raw",
            AgentPromptParams {
                target: "reviewer".into(),
                text: "A != B".into(),
                wait: None,
                guard_user_typing: false,
            },
        );
        let raw: SuccessResponse = serde_json::from_str(&raw).unwrap();
        assert!(matches!(raw.result, ResponseResult::AgentPrompted { .. }));
        assert_eq!(rx.try_recv().unwrap(), Bytes::from_static(b"A != B"));
        assert_eq!(rx.try_recv().unwrap(), Bytes::from_static(b"\r"));
        assert!(raw_started.elapsed() >= AGENT_PROMPT_SUBMIT_DELAY);

        let rejected = run_deferred_agent_prompt(
            &mut app,
            "req-label",
            AgentPromptParams {
                target: "opencode".into(),
                text: "wrong target".into(),
                wait: None,
                guard_user_typing: false,
            },
        );
        let error: crate::api::schema::ErrorResponse = serde_json::from_str(&rejected).unwrap();
        assert_eq!(error.error.code, "agent_not_found");
        assert!(rx.try_recv().is_err());
    }

    fn suspended_claude_session() -> crate::agent_resume::PersistedAgentSession {
        crate::agent_resume::PersistedAgentSession {
            source: "herdr:claude".into(),
            agent: "claude".into(),
            session_ref: crate::agent_resume::AgentSessionRef::id("claude-session").unwrap(),
            transcript_path: None,
        }
    }

    #[tokio::test]
    async fn agent_prompt_and_send_keys_reject_a_suspended_agent_during_the_exit_wait() {
        let mut app = app_with_agent();
        let pane_id = app.state.workspaces[0].tabs[0].root_pane;
        let terminal_id = app.state.workspaces[0].tabs[0].panes[&pane_id]
            .attached_terminal_id
            .clone();
        let terminal = app.state.terminals.get_mut(&terminal_id).unwrap();
        terminal.set_agent_name("reviewer".into());
        // Still detected live while the exit input is being processed.
        terminal.set_detected_state(Some(Agent::Claude), AgentState::Idle);
        terminal.begin_agent_suspend(
            suspended_claude_session(),
            std::time::Instant::now() + Duration::from_secs(5),
        );
        let (runtime, mut rx) = crate::terminal::TerminalRuntime::test_with_channel(80, 24);
        app.state.insert_test_runtime(pane_id, runtime);

        let response = run_deferred_agent_prompt(
            &mut app,
            "req:prompt",
            AgentPromptParams {
                target: "reviewer".into(),
                text: "late prompt".into(),
                wait: None,
                guard_user_typing: false,
            },
        );
        let error: crate::api::schema::ErrorResponse = serde_json::from_str(&response).unwrap();
        assert_eq!(error.error.code, "agent_suspended");
        assert_eq!(error.error.message, "agent reviewer is suspended");

        let response = app.handle_agent_send_keys(
            "req:keys".into(),
            AgentSendKeysParams {
                target: "reviewer".into(),
                keys: vec!["enter".into()],
            },
        );
        let error: crate::api::schema::ErrorResponse = serde_json::from_str(&response).unwrap();
        assert_eq!(error.error.code, "agent_suspended");

        assert!(
            tokio::time::timeout(
                AGENT_PROMPT_SUBMIT_DELAY + Duration::from_millis(100),
                rx.recv()
            )
            .await
            .is_err(),
            "input reached the pane while the agent was parked"
        );
    }

    #[tokio::test]
    async fn agent_rename_is_refused_while_the_agent_is_suspended() {
        let mut app = app_with_agent();
        let pane_id = app.state.workspaces[0].tabs[0].root_pane;
        let terminal_id = app.state.workspaces[0].tabs[0].panes[&pane_id]
            .attached_terminal_id
            .clone();
        let terminal = app.state.terminals.get_mut(&terminal_id).unwrap();
        terminal.set_agent_name("reviewer".into());
        terminal.set_detected_state(Some(Agent::Claude), AgentState::Idle);
        terminal.begin_agent_suspend(
            suspended_claude_session(),
            std::time::Instant::now() + Duration::from_secs(5),
        );

        let response = app.handle_agent_rename(
            "req".into(),
            AgentRenameParams {
                target: "reviewer".into(),
                name: Some("other".into()),
            },
        );
        let error: crate::api::schema::ErrorResponse = serde_json::from_str(&response).unwrap();
        assert_eq!(error.error.code, "agent_suspended");
        let terminal = &app.state.terminals[&terminal_id];
        assert_eq!(terminal.agent_name.as_deref(), Some("reviewer"));
        assert_eq!(
            terminal
                .suspended_agent
                .as_ref()
                .and_then(|record| record.name.as_deref()),
            Some("reviewer"),
            "the parked record keeps the name it will restore"
        );
    }

    #[tokio::test]
    async fn agent_prompt_waiter_spawn_failure_fails_before_submitting() {
        let mut app = app_with_agent();
        let pane_id = app.state.workspaces[0].tabs[0].root_pane;
        let terminal_id = app.state.workspaces[0].tabs[0].panes[&pane_id]
            .attached_terminal_id
            .clone();
        let terminal = app.state.terminals.get_mut(&terminal_id).unwrap();
        terminal.set_agent_name("reviewer".into());
        terminal.set_detected_state(Some(Agent::OpenCode), AgentState::Idle);
        let (runtime, mut rx) = crate::terminal::TerminalRuntime::test_with_channel(80, 24);
        app.state.insert_test_runtime(pane_id, runtime);

        crate::thread_spawn::test_hook::fail_next_spawns(1);
        let response = run_deferred_agent_prompt(
            &mut app,
            "req",
            AgentPromptParams {
                target: "reviewer".into(),
                text: "hello".into(),
                wait: None,
                guard_user_typing: false,
            },
        );

        let error: crate::api::schema::ErrorResponse = serde_json::from_str(&response).unwrap();
        assert_eq!(error.error.code, "agent_prompt_failed");
        std::thread::sleep(AGENT_PROMPT_SUBMIT_DELAY * 2);
        assert!(rx.try_recv().is_err(), "a failed prompt must not be sent");
    }

    #[tokio::test]
    async fn agent_prompt_validation_errors_win_over_waiter_spawn_failure() {
        let mut app = app_with_agent();
        let pane_id = app.state.workspaces[0].tabs[0].root_pane;
        let terminal_id = app.state.workspaces[0].tabs[0].panes[&pane_id]
            .attached_terminal_id
            .clone();
        let terminal = app.state.terminals.get_mut(&terminal_id).unwrap();
        terminal.set_agent_name("reviewer".into());
        terminal.set_detected_state(Some(Agent::OpenCode), AgentState::Idle);
        let (runtime, mut rx) = crate::terminal::TerminalRuntime::test_with_channel(80, 24);
        app.state.insert_test_runtime(pane_id, runtime);

        for (target, text, code) in [
            ("reviewer", "", "empty_agent_prompt"),
            ("missing", "hello", "agent_not_found"),
        ] {
            crate::thread_spawn::test_hook::fail_next_spawns(1);
            let response = run_deferred_agent_prompt(
                &mut app,
                "req",
                AgentPromptParams {
                    target: target.into(),
                    text: text.into(),
                    wait: None,
                    guard_user_typing: false,
                },
            );

            let error: crate::api::schema::ErrorResponse = serde_json::from_str(&response).unwrap();
            assert_eq!(error.error.code, code);
            assert!(
                crate::thread_spawn::spawn_named("probe", || {}).is_err(),
                "a rejected prompt must not start a waiter thread"
            );
        }
        assert!(rx.try_recv().is_err());
    }

    #[tokio::test]
    async fn agent_prompt_rejects_blocked_agent_without_writing() {
        let mut app = app_with_agent();
        let pane_id = app.state.workspaces[0].tabs[0].root_pane;
        let terminal_id = app.state.workspaces[0].tabs[0].panes[&pane_id]
            .attached_terminal_id
            .clone();
        let terminal = app.state.terminals.get_mut(&terminal_id).unwrap();
        terminal.set_agent_name("reviewer".into());
        terminal.set_detected_state(Some(Agent::GithubCopilot), AgentState::Blocked);
        let (runtime, mut rx) = crate::terminal::TerminalRuntime::test_with_channel(80, 24);
        app.state.insert_test_runtime(pane_id, runtime);

        let response = run_deferred_agent_prompt(
            &mut app,
            "req",
            AgentPromptParams {
                target: "reviewer".into(),
                text: "unrelated prompt".into(),
                wait: None,
                guard_user_typing: false,
            },
        );

        let error: crate::api::schema::ErrorResponse = serde_json::from_str(&response).unwrap();
        assert_eq!(error.error.code, "agent_blocked");
        assert!(
            tokio::time::timeout(
                AGENT_PROMPT_SUBMIT_DELAY + Duration::from_millis(100),
                rx.recv()
            )
            .await
            .is_err(),
            "blocked prompt wrote or scheduled terminal input"
        );
    }

    #[tokio::test]
    async fn agent_prompt_focuses_copilot_before_submitting() {
        let mut app = app_with_agent();
        let pane_id = app.state.workspaces[0].tabs[0].root_pane;
        let terminal_id = app.state.workspaces[0].tabs[0].panes[&pane_id]
            .attached_terminal_id
            .clone();
        let terminal = app.state.terminals.get_mut(&terminal_id).unwrap();
        terminal.set_agent_name("reviewer".into());
        terminal.set_detected_state(Some(Agent::GithubCopilot), AgentState::Idle);
        let (runtime, mut rx) =
            crate::terminal::TerminalRuntime::test_with_channel_and_scrollback_bytes(
                80, 24, 0, b"", 3,
            );
        runtime.test_process_pty_bytes(b"\x1b[?2004h");
        app.state.insert_test_runtime(pane_id, runtime);

        let response = run_deferred_agent_prompt(
            &mut app,
            "req",
            AgentPromptParams {
                target: "reviewer".into(),
                text: "A != B".into(),
                wait: None,
                guard_user_typing: false,
            },
        );
        let success: SuccessResponse = serde_json::from_str(&response).unwrap();
        assert!(matches!(
            success.result,
            ResponseResult::AgentPrompted { .. }
        ));
        assert_eq!(rx.try_recv().unwrap(), Bytes::from_static(b"\x1b[I"));
        assert_eq!(
            rx.try_recv().unwrap(),
            Bytes::from_static(b"\x1b[200~A != B\x1b[201~")
        );
        assert_eq!(rx.try_recv().unwrap(), Bytes::from_static(b"\r"));
    }

    #[tokio::test]
    async fn agent_send_keys_validates_every_key_before_writing() {
        let mut app = app_with_agent();
        let pane_id = app.state.workspaces[0].tabs[0].root_pane;
        let terminal_id = app.state.workspaces[0].tabs[0].panes[&pane_id]
            .attached_terminal_id
            .clone();
        let terminal = app.state.terminals.get_mut(&terminal_id).unwrap();
        terminal.set_agent_name("reviewer".into());
        terminal.set_detected_state(Some(Agent::Pi), AgentState::Idle);
        let (runtime, mut rx) = crate::terminal::TerminalRuntime::test_with_channel(80, 24);
        app.state.insert_test_runtime(pane_id, runtime);

        let rejected = app.handle_agent_send_keys(
            "req-invalid".into(),
            AgentSendKeysParams {
                target: "reviewer".into(),
                keys: vec!["enter".into(), "not-a-key".into()],
            },
        );
        let error: crate::api::schema::ErrorResponse = serde_json::from_str(&rejected).unwrap();
        assert_eq!(error.error.code, "invalid_key");
        assert!(rx.try_recv().is_err());

        let sent = app.handle_agent_send_keys(
            "req-valid".into(),
            AgentSendKeysParams {
                target: "reviewer".into(),
                keys: vec!["up".into(), "enter".into()],
            },
        );
        let success: SuccessResponse = serde_json::from_str(&sent).unwrap();
        assert!(matches!(success.result, ResponseResult::Ok {}));
        assert_eq!(rx.try_recv().unwrap(), Bytes::from_static(b"\x1b[A\r"));
        assert!(rx.try_recv().is_err());
    }

    #[tokio::test]
    async fn agent_prompt_rejects_managed_agent_while_startup_is_pending() {
        let mut app = app_with_agent();
        let pane_id = app.state.workspaces[0].tabs[0].root_pane;
        let terminal_id = app.state.workspaces[0].tabs[0].panes[&pane_id]
            .attached_terminal_id
            .clone();
        let terminal = app.state.terminals.get_mut(&terminal_id).unwrap();
        let now = std::time::Instant::now();
        terminal.begin_managed_agent(
            "reviewer".into(),
            Agent::OpenCode,
            now,
            std::time::Duration::from_secs(3),
            std::time::Duration::from_secs(10),
        );
        terminal.set_detected_state(Some(Agent::OpenCode), AgentState::Idle);
        let (runtime, mut rx) = crate::terminal::TerminalRuntime::test_with_channel(80, 24);
        app.state.insert_test_runtime(pane_id, runtime);

        let response = run_deferred_agent_prompt(
            &mut app,
            "req-pending",
            AgentPromptParams {
                target: "reviewer".into(),
                text: "A != B".into(),
                wait: None,
                guard_user_typing: false,
            },
        );
        let error: crate::api::schema::ErrorResponse = serde_json::from_str(&response).unwrap();
        assert_eq!(error.error.code, "agent_not_ready");
        assert!(rx.try_recv().is_err());
    }

    #[test]
    fn agent_focus_marks_already_focused_done_agent_seen() {
        let mut app = app_with_agent();
        app.state.outer_terminal_focus = Some(false);

        let pane_id = app.state.workspaces[0].tabs[0].root_pane;
        let terminal_id = app.state.workspaces[0].tabs[0].panes[&pane_id]
            .attached_terminal_id
            .clone();
        app.state
            .terminals
            .get_mut(&terminal_id)
            .unwrap()
            .set_detected_state(Some(Agent::Pi), AgentState::Idle);
        app.state.workspaces[0].tabs[0]
            .panes
            .get_mut(&pane_id)
            .unwrap()
            .seen = false;
        app.state.workspaces[0].tabs[0].layout.focus_pane(pane_id);

        let response = app.handle_agent_focus(
            "req".into(),
            AgentTarget {
                target: app.public_pane_id(0, pane_id).unwrap(),
            },
        );

        let success: SuccessResponse = serde_json::from_str(&response).unwrap();
        let ResponseResult::AgentInfo { agent } = success.result else {
            panic!("expected agent info response");
        };
        assert_eq!(agent.agent_status, AgentStatus::Idle);
    }

    #[test]
    fn agent_rename_does_not_replace_the_pane_label() {
        let mut app = app_with_agent();
        let pane_id = app.state.workspaces[0].tabs[0].root_pane;
        let terminal_id = app.state.workspaces[0].tabs[0].panes[&pane_id]
            .attached_terminal_id
            .clone();
        let terminal = app.state.terminals.get_mut(&terminal_id).unwrap();
        terminal.set_manual_label("shell-pane".into());
        terminal.set_detected_state(Some(Agent::Pi), AgentState::Idle);
        let target = app.public_pane_id(0, pane_id).unwrap();

        for name in [Some("reviewer".to_string()), None] {
            let response = app.handle_agent_rename(
                "req".into(),
                AgentRenameParams {
                    target: target.clone(),
                    name,
                },
            );
            let success: SuccessResponse = serde_json::from_str(&response).unwrap();
            assert!(matches!(success.result, ResponseResult::AgentInfo { .. }));
            assert_eq!(
                app.state.terminals[&terminal_id].manual_label.as_deref(),
                Some("shell-pane")
            );
        }
    }

    /// An idle Claude agent pane named `reviewer` whose screen shows
    /// `screen`; returns the pane id and the write side of its runtime.
    fn guarded_claude(
        app: &mut App,
        screen: &[u8],
    ) -> (crate::layout::PaneId, tokio::sync::mpsc::Receiver<Bytes>) {
        let pane_id = app.state.workspaces[0].tabs[0].root_pane;
        let terminal_id = app.state.workspaces[0].tabs[0].panes[&pane_id]
            .attached_terminal_id
            .clone();
        let terminal = app.state.terminals.get_mut(&terminal_id).unwrap();
        terminal.set_agent_name("reviewer".into());
        terminal.set_detected_state(Some(Agent::Claude), AgentState::Idle);
        let (runtime, rx) =
            crate::terminal::TerminalRuntime::test_with_channel_and_scrollback_bytes(
                40, 8, 0, b"", 4,
            );
        runtime.test_process_pty_bytes(screen);
        app.state.insert_test_runtime(pane_id, runtime);
        (pane_id, rx)
    }

    fn guarded_prompt(guard: bool) -> AgentPromptParams {
        AgentPromptParams {
            target: "reviewer".into(),
            text: "message".into(),
            wait: None,
            guard_user_typing: guard,
        }
    }

    const CLAUDE_DRAFT: &[u8] = "\r\n─────\r\n❯ my unsent draft\r\n─────\r\n  footer".as_bytes();
    const CLAUDE_EMPTY: &[u8] =
        "\r\n─────\r\n❯ \x1b[2mTry \"something\"\x1b[0m\r\n─────\r\n  footer".as_bytes();

    #[tokio::test]
    async fn a_guarded_prompt_types_nothing_into_an_unsent_draft() {
        let mut app = app_with_agent();
        let (_, mut rx) = guarded_claude(&mut app, CLAUDE_DRAFT);
        let response = run_deferred_agent_prompt(&mut app, "req", guarded_prompt(true));
        let error: crate::api::schema::ErrorResponse = serde_json::from_str(&response).unwrap();
        assert_eq!(error.error.code, "user_typing");
        assert!(error.error.message.contains("unsent draft"));
        assert!(rx.try_recv().is_err(), "nothing typed");

        // A user's own prompt is not guarded.
        let response = run_deferred_agent_prompt(&mut app, "req", guarded_prompt(false));
        let success: SuccessResponse = serde_json::from_str(&response).unwrap();
        assert!(matches!(
            success.result,
            ResponseResult::AgentPrompted { .. }
        ));
        assert!(rx.try_recv().is_ok());
    }

    #[tokio::test]
    async fn a_guarded_prompt_waits_for_recent_typing_and_types_into_a_placeholder() {
        let mut app = app_with_agent();
        let (pane_id, mut rx) = guarded_claude(&mut app, CLAUDE_EMPTY);
        app.lookup_runtime_sender(0, pane_id)
            .unwrap()
            .note_user_input(std::time::Instant::now());
        let response = run_deferred_agent_prompt(&mut app, "req", guarded_prompt(true));
        let error: crate::api::schema::ErrorResponse = serde_json::from_str(&response).unwrap();
        assert_eq!(error.error.code, "user_typing");
        assert!(error.error.message.contains("typing"));
        assert!(rx.try_recv().is_err(), "nothing typed");

        // Quiet again, with only the faint placeholder in the box.
        let (_, mut rx) = guarded_claude(&mut app, CLAUDE_EMPTY);
        let response = run_deferred_agent_prompt(&mut app, "req", guarded_prompt(true));
        let success: SuccessResponse = serde_json::from_str(&response).unwrap();
        assert!(matches!(
            success.result,
            ResponseResult::AgentPrompted { .. }
        ));
        assert!(rx.try_recv().is_ok(), "typed in");
    }
}
