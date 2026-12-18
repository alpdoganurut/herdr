//! Fork (dead subagents): a plain suspend or restart of an agent with
//! running Claude subagents waits here while a worker reads their
//! transcripts (src/app/subagents.rs, `SubagentEvidence`), so no transcript
//! I/O runs on the server loop. The request is parked with its socket peer
//! and lane, and dispatched again once the worker is done (or after
//! [`crate::app::SUBAGENT_CHECK_WAIT`]); the suspend then drops the
//! subagents the verdict found dead, after checking the verdict still
//! matches the agent's session and subagents.

use std::time::Instant;

use super::HeadlessServer;
use crate::api;

/// How often the loop looks at a parked request's check.
const SUBAGENT_CHECK_POLL: std::time::Duration = std::time::Duration::from_millis(50);

/// A request parked for its target's subagent transcript check.
pub(super) struct DeferredSubagentCheck {
    msg: api::ApiRequestMessage,
    skip_default_workspace: bool,
    client_local: bool,
    terminal_id: crate::terminal::TerminalId,
    deadline: Instant,
}

impl HeadlessServer {
    /// Park `msg` when its suspend or restart must wait for a transcript
    /// check (starting the worker); hands it back otherwise. A request
    /// dispatched again after its wait is never parked twice.
    pub(super) fn park_for_subagent_check(
        &mut self,
        msg: api::ApiRequestMessage,
        skip_default_workspace: bool,
        client_local: bool,
    ) -> Option<api::ApiRequestMessage> {
        if self.redispatching_subagent_check {
            return Some(msg);
        }
        let Some((terminal_id, job)) = self.app.pending_subagent_check(&msg.request.method) else {
            return Some(msg);
        };
        if let Some(job) = job {
            if !self.app.subagent_evidence.spawn(job) {
                return Some(msg);
            }
        }
        tracing::debug!(
            request = %msg.request.id,
            terminal = %terminal_id,
            "suspend or restart waits for its subagent transcript check"
        );
        self.deferred_subagent_checks.push(DeferredSubagentCheck {
            msg,
            skip_default_workspace,
            client_local,
            terminal_id,
            deadline: Instant::now() + crate::app::SUBAGENT_CHECK_WAIT,
        });
        None
    }

    /// When the loop should look at the parked requests again (`None`
    /// without any).
    pub(super) fn subagent_check_poll_deadline(&self, now: Instant) -> Option<Instant> {
        (!self.deferred_subagent_checks.is_empty()).then(|| now + SUBAGENT_CHECK_POLL)
    }

    /// Dispatch the parked requests whose check is done or overdue.
    /// Returns whether app state changed.
    pub(super) fn process_deferred_subagent_checks(&mut self, now: Instant) -> bool {
        if self.deferred_subagent_checks.is_empty() {
            return false;
        }
        let parked = std::mem::take(&mut self.deferred_subagent_checks);
        let mut changed = false;
        for check in parked {
            if now < check.deadline && self.app.subagent_evidence.in_flight(&check.terminal_id) {
                self.deferred_subagent_checks.push(check);
                continue;
            }
            self.redispatching_subagent_check = true;
            changed |= self.handle_api_request_with_shutdown_check_inner(
                check.msg,
                check.skip_default_workspace,
                check.client_local,
            );
            self.redispatching_subagent_check = false;
        }
        changed
    }
}
