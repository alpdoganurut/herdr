//! Fork (external sources): `messages.send_external`, `messages.status`
//! and `messages.notify_external`. A local program the user registered in
//! `[[messages.sources]]` (a Slack relay run by launchd, a cron job), never
//! a herdr pane, messages the agents its `targets` allow, as itself.
//!
//! Every call is checked in this order: the calling process must not run
//! inside a herdr pane (`from_pane`; its ancestry holds no pane's process,
//! and herdr must know the process at all), the source must be a usable
//! config entry (`unknown_source`), and the token must match its token file
//! (`bad_token`, compared in constant time; a missing, short or
//! group-readable file never matches). Agents message with
//! agents_send_message, so none can pose as a source by calling from its
//! pane; a process that left its pane's tree (double-forked, launchd)
//! is not caught by the ancestry check and is held only by the token file.
//!
//! Delivery follows agent messages (src/app/message_queue.rs): typed in as
//! a pointer line when the agent is free, else queued and typed in once it
//! is, expiring after 2 h; stored quietly for `quiet` (Claude) or a tab in
//! do-not-disturb. Unlike agent messages it is never urgent, never pasted
//! (a target that does not read messages by id is refused
//! `no_message_reader`, and a queued one waits for a reader), and never
//! wakes a suspended agent (`target_suspended`, so the source can show a
//! card instead). The text is the source's own envelope
//! ([`crate::agents_model::envelope::external_envelope`]): "from <source>
//! (external source) … not your user", the data quoted as untrusted. The
//! log line carries that envelope as its text, `from_name` the source and no
//! `from_pane`, so agents_messages, the quiet hook and waiters all show the
//! label.
//!
//! Budgets: `rate_per_10m` (default 30) messages and cards per source per
//! 10 minutes, and the agents' loop guard per source and target
//! ([`crate::agents_model::limits::LOOP_MAX`] in
//! [`crate::agents_model::limits::LOOP_WINDOW_S`]); text at most 8 KiB,
//! data 32 KiB. In memory: a restart or handoff resets them.

use std::collections::{HashMap, VecDeque};
use std::sync::{Arc, Mutex};

use super::api::responses::{encode_error, encode_success};
use super::App;
use crate::api::schema::messages::{
    error_code, ExternalMessageOutcome, ExternalMessageState, MessagesNotifyExternalParams,
    MessagesSendExternalParams, MessagesStatusParams, SourceToken, MAX_DATA_BYTES, MAX_TEXT_BYTES,
};
use crate::api::schema::{AgentNoticeKind, AgentNotifyOutcome, ResponseResult};
use crate::config::{MessageSource, MessagesConfig, SourceTarget};
use crate::coordinator::messages::{
    AgentMessage, OUTCOME_CONFIRMED, OUTCOME_DELIVERED, OUTCOME_DROPPED, OUTCOME_EXPIRED,
    OUTCOME_QUEUED, OUTCOME_QUIET, OUTCOME_SENT, OUTCOME_UNCONFIRMED,
};
use crate::layout::PaneId;

pub(crate) mod token;

/// The source budget's window.
const BUDGET_WINDOW_S: u64 = 600;
/// Sent messages kept for `messages.status` (newest), and how long.
const SENT_KEPT: usize = 1024;
const SENT_KEPT_S: u64 = 24 * 3600;

/// A refusal: its error code and the caller's message.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct SourceRefusal {
    pub(crate) code: String,
    pub(crate) message: String,
}

impl SourceRefusal {
    fn new(code: &str, message: impl Into<String>) -> Self {
        Self {
            code: code.to_string(),
            message: message.into(),
        }
    }
}

type SourceResult<T> = Result<T, SourceRefusal>;

/// The latest log outcome of each watched message id, as the message
/// queue and the quiet store write it (shared with both; see
/// [`OutcomeWatch::note`]). Only ids a source sent are watched.
#[derive(Debug, Clone, Default)]
pub(crate) struct OutcomeWatch(Arc<Mutex<HashMap<String, String>>>);

impl OutcomeWatch {
    /// A log line was written: a watched id takes its outcome.
    pub(crate) fn note(&self, line: &AgentMessage) {
        let Some(id) = line.id.as_deref() else {
            return;
        };
        if let Ok(mut map) = self.0.lock() {
            if let Some(outcome) = map.get_mut(id) {
                outcome.clone_from(&line.outcome);
            }
        }
    }

    fn watch(&self, id: &str, outcome: &str) {
        if let Ok(mut map) = self.0.lock() {
            map.insert(id.to_string(), outcome.to_string());
        }
    }

    fn get(&self, id: &str) -> Option<String> {
        self.0.lock().ok().and_then(|map| map.get(id).cloned())
    }

    fn forget(&self, id: &str) {
        if let Ok(mut map) = self.0.lock() {
            map.remove(id);
        }
    }
}

/// A message a source sent, for `messages.status`.
#[derive(Debug, Clone, PartialEq, Eq)]
struct SentRecord {
    id: String,
    source: String,
    to_pane: String,
    to_name: String,
    unix: u64,
}

/// `[[messages.sources]]` as last applied, the budgets and the sent
/// messages (App state, in memory).
#[derive(Debug, Default)]
pub(crate) struct ExternalSources {
    config: MessagesConfig,
    /// Charged sends and cards per source: (unix, target terminal for a
    /// message), oldest first, the last [`BUDGET_WINDOW_S`].
    budget: HashMap<String, VecDeque<(u64, Option<String>)>>,
    sent: VecDeque<SentRecord>,
    pub(crate) watch: OutcomeWatch,
}

impl ExternalSources {
    pub(crate) fn new(config: MessagesConfig) -> Self {
        Self {
            config,
            ..Self::default()
        }
    }

    pub(crate) fn set_config(&mut self, config: MessagesConfig) {
        self.config = config;
    }

    fn prune(&mut self, now: u64) {
        let window = BUDGET_WINDOW_S.max(crate::agents_model::limits::LOOP_WINDOW_S);
        self.budget.retain(|_, times| {
            while times
                .front()
                .is_some_and(|(at, _)| now.saturating_sub(*at) >= window)
            {
                times.pop_front();
            }
            !times.is_empty()
        });
        while self.sent.len() > SENT_KEPT
            || self
                .sent
                .front()
                .is_some_and(|record| now.saturating_sub(record.unix) >= SENT_KEPT_S)
        {
            if let Some(old) = self.sent.pop_front() {
                self.watch.forget(&old.id);
            }
        }
    }

    /// Whether `source` may send one more now (and, for a message, to
    /// `target`): the source's budget, then the loop guard.
    fn check_budget(
        &mut self,
        source: &MessageSource,
        target: Option<&str>,
        now: u64,
    ) -> SourceResult<()> {
        self.prune(now);
        let Some(times) = self.budget.get(&source.name) else {
            return Ok(());
        };
        let inside: Vec<u64> = times
            .iter()
            .filter(|(at, _)| now.saturating_sub(*at) < BUDGET_WINDOW_S)
            .map(|(at, _)| *at)
            .collect();
        if inside.len() >= source.rate_per_10m as usize {
            let oldest = inside.iter().copied().min().unwrap_or(now);
            let retry = (oldest + BUDGET_WINDOW_S).saturating_sub(now).max(1);
            return Err(SourceRefusal::new(
                error_code::RATE_LIMITED,
                format!(
                    "{} allows {} messages and cards per 10 minutes; retry in {retry}s",
                    source.name, source.rate_per_10m
                ),
            ));
        }
        if let Some(target) = target {
            let pair = times
                .iter()
                .filter(|(at, to)| {
                    now.saturating_sub(*at) < crate::agents_model::limits::LOOP_WINDOW_S
                        && to.as_deref() == Some(target)
                })
                .count();
            if pair >= crate::agents_model::limits::LOOP_MAX {
                return Err(SourceRefusal::new(
                    crate::api::schema::agents_model::error_code::LOOP_GUARD,
                    format!(
                        "more than {} messages to this agent in {} minutes; this looks like a loop",
                        crate::agents_model::limits::LOOP_MAX,
                        crate::agents_model::limits::LOOP_WINDOW_S / 60
                    ),
                ));
            }
        }
        Ok(())
    }

    fn charge(&mut self, source: &str, target: Option<String>, now: u64) {
        self.budget
            .entry(source.to_string())
            .or_default()
            .push_back((now, target));
    }

    fn record(&mut self, record: SentRecord) {
        self.sent.push_back(record);
        self.prune(crate::coordinator::now_unix());
    }

    fn sent_by(&self, source: &str, id: &str) -> Option<&SentRecord> {
        self.sent
            .iter()
            .rev()
            .find(|record| record.id == id && record.source == source)
    }
}

/// A resolved target: its pane and names.
struct ResolvedTarget {
    ws_idx: usize,
    pane: PaneId,
    public: String,
}

/// The `messages.status` state of a log outcome, with a reason.
fn state_of(outcome: &str) -> (ExternalMessageState, Option<String>) {
    match outcome {
        OUTCOME_QUEUED => (ExternalMessageState::Queued, None),
        OUTCOME_QUIET => (
            ExternalMessageState::Stored,
            Some("stored for the agent's next prompt".into()),
        ),
        OUTCOME_SENT | OUTCOME_DELIVERED => (
            ExternalMessageState::Delivered,
            Some("typed in; not confirmed read yet".into()),
        ),
        OUTCOME_CONFIRMED => (ExternalMessageState::Delivered, None),
        OUTCOME_EXPIRED => (
            ExternalMessageState::Expired,
            Some("the agent never took it within its lifetime".into()),
        ),
        OUTCOME_DROPPED => (
            ExternalMessageState::Failed,
            Some("its agent's pane is gone".into()),
        ),
        OUTCOME_UNCONFIRMED => (
            ExternalMessageState::Failed,
            Some("typed in, but no sign the agent took it in".into()),
        ),
        code => (ExternalMessageState::Failed, Some(code.to_string())),
    }
}

/// The header an external message's envelope starts with.
fn header_prefix(id: &str, source: &str) -> String {
    format!("[herdr+ message {id} from {source} (external source) ")
}

impl App {
    // ----- the caller and the source ------------------------------------------

    /// The public id of a pane whose process is the calling process or one
    /// of its ancestors (`ancestry`, nearest first).
    pub(crate) fn pane_in_ancestry(&self, ancestry: &[u32]) -> Option<String> {
        let ancestry: Vec<u32> = ancestry.iter().copied().filter(|&pid| pid > 1).collect();
        for (ws_idx, ws) in self.state.workspaces.iter().enumerate() {
            for tab in &ws.tabs {
                for (pane_id, pane) in &tab.panes {
                    let pid = self
                        .terminal_runtimes
                        .get(&pane.attached_terminal_id)
                        .and_then(|runtime| runtime.child_pid());
                    if pid.is_some_and(|pid| ancestry.contains(&pid)) {
                        return Some(
                            self.public_pane_id(ws_idx, *pane_id)
                                .unwrap_or_else(|| "a herdr pane".into()),
                        );
                    }
                }
            }
        }
        None
    }

    /// Refuse a caller inside a herdr pane, or one herdr cannot place.
    fn refuse_pane_caller(&self) -> SourceResult<()> {
        let Some(peer) = self.agents_model.caller_process else {
            return Err(SourceRefusal::new(
                error_code::FROM_PANE,
                "herdr cannot tell which process is calling; external sources call over the local socket",
            ));
        };
        let ancestry = crate::platform::process_ancestry(peer);
        match self.pane_in_ancestry(&ancestry) {
            Some(pane) => Err(SourceRefusal::new(
                error_code::FROM_PANE,
                format!(
                    "this process runs inside herdr pane {pane}; agents message with agents_send_message, and external sources run outside herdr"
                ),
            )),
            None => Ok(()),
        }
    }

    /// The checked source of a call: not from a pane, registered, token.
    fn authenticate_source(
        &self,
        source: &str,
        token: &SourceToken,
    ) -> SourceResult<MessageSource> {
        self.refuse_pane_caller()?;
        let name = source.trim();
        let Some(source) = self.external_sources.config.source(name) else {
            return Err(SourceRefusal::new(
                error_code::UNKNOWN_SOURCE,
                format!("no [[messages.sources]] entry named {name:?} (or it has config errors; a new entry needs a config reload: herdr server reload-config)"),
            ));
        };
        let expected = match token::read_token(&source.token_file) {
            Ok(expected) => expected,
            Err(err) => {
                tracing::warn!(
                    event = "messages.source",
                    source = %source.name,
                    file = %source.token_file.display(),
                    detail = %err.detail(),
                    "source token file unusable"
                );
                return Err(SourceRefusal::new(
                    error_code::BAD_TOKEN,
                    format!(
                        "the token does not match {}'s token file (run herdr message token {} and check the server log)",
                        source.name, source.name
                    ),
                ));
            }
        };
        if !token::tokens_match(&expected, &token.0) {
            tracing::info!(event = "messages.source", source = %source.name, "bad source token");
            return Err(SourceRefusal::new(
                error_code::BAD_TOKEN,
                format!("the token does not match {}'s token file", source.name),
            ));
        }
        Ok(source)
    }

    // ----- targets --------------------------------------------------------------

    fn role_matches(wanted: &str, role: &str) -> bool {
        let slug = crate::agent_wrap::team::role_slug(wanted);
        role.trim().eq_ignore_ascii_case(wanted.trim())
            || (slug.is_some() && crate::agent_wrap::team::role_slug(role) == slug)
    }

    /// The agent panes whose team role is `role`.
    fn panes_with_role(&self, role: &str) -> Vec<(usize, PaneId)> {
        let mut hits = Vec::new();
        for (ws_idx, ws) in self.state.workspaces.iter().enumerate() {
            let Some(team) = ws.team.as_ref() else {
                continue;
            };
            for member in &team.members {
                let agent = self
                    .model_terminal(ws_idx, member.pane_id)
                    .is_some_and(crate::terminal::TerminalState::is_agent_terminal);
                if agent
                    && ws.find_tab_index_for_pane(member.pane_id).is_some()
                    && member
                        .role
                        .as_deref()
                        .is_some_and(|other| Self::role_matches(role, other))
                {
                    hits.push((ws_idx, member.pane_id));
                }
            }
        }
        hits
    }

    /// The pane a non-role entry names now.
    fn entry_pane(&self, entry: &str) -> Option<(usize, PaneId)> {
        let target = self.resolve_model_tab(entry).ok()?;
        Some((target.ws_idx, self.target_pane(target)?))
    }

    /// `to` as the source may reach it: an exact entry of its `targets`
    /// (else `target_not_allowed`), resolved now. A `role:<role>` entry is
    /// the one agent with that team role (`target_ambiguous` for several).
    fn resolve_source_target(
        &self,
        source: &MessageSource,
        to: &str,
    ) -> SourceResult<ResolvedTarget> {
        let to = to.trim();
        let Some(index) = source.entries.iter().position(|entry| entry == to) else {
            return Err(SourceRefusal::new(
                error_code::TARGET_NOT_ALLOWED,
                format!(
                    "{} may message only its targets ({}); {to:?} is not one",
                    source.name,
                    source.entries.join(", ")
                ),
            ));
        };
        let (ws_idx, pane) = match &source.targets[index] {
            SourceTarget::Role(role) => match self.panes_with_role(role).as_slice() {
                [one] => *one,
                [] => {
                    return Err(SourceRefusal::new(
                        error_code::TARGET_MISSING,
                        format!("no running agent has team role {role}"),
                    ))
                }
                many => {
                    let names: Vec<String> = many
                        .iter()
                        .map(|(ws_idx, pane)| {
                            self.public_pane_id(*ws_idx, *pane).unwrap_or_default()
                        })
                        .collect();
                    return Err(SourceRefusal::new(
                        error_code::TARGET_AMBIGUOUS,
                        format!(
                            "{} agents have team role {role} ({}); list one of them by name",
                            many.len(),
                            names.join(", ")
                        ),
                    ));
                }
            },
            SourceTarget::Name(name) => self.entry_pane(name).ok_or_else(|| {
                SourceRefusal::new(
                    error_code::TARGET_MISSING,
                    format!("no tab, pane or agent {name} now"),
                )
            })?,
        };
        let agent = self
            .model_terminal(ws_idx, pane)
            .is_some_and(crate::terminal::TerminalState::is_agent_terminal);
        let public = self.public_pane_id(ws_idx, pane).unwrap_or_default();
        if !agent {
            return Err(SourceRefusal::new(
                error_code::TARGET_MISSING,
                format!("{to} ({public}) runs no agent now"),
            ));
        }
        Ok(ResolvedTarget {
            ws_idx,
            pane,
            public,
        })
    }

    // ----- messages.send_external -------------------------------------------------

    pub(super) fn handle_messages_send_external(
        &mut self,
        id: String,
        params: MessagesSendExternalParams,
    ) -> String {
        match self.messages_send_external(&params) {
            Ok(result) => encode_success(id, result),
            Err(refusal) => {
                tracing::info!(
                    event = "messages.send_external",
                    source = %params.source,
                    to = %params.to,
                    outcome = %refusal.code,
                    "external message refused"
                );
                encode_error(id, &refusal.code, refusal.message)
            }
        }
    }

    fn messages_send_external(
        &mut self,
        params: &MessagesSendExternalParams,
    ) -> SourceResult<ResponseResult> {
        let source = self.authenticate_source(&params.source, &params.token)?;
        if params.text.trim().is_empty() {
            return Err(SourceRefusal::new(
                error_code::INVALID_PARAMS,
                "text is required",
            ));
        }
        if params.text.len() > MAX_TEXT_BYTES {
            return Err(SourceRefusal::new(
                error_code::TOO_LARGE,
                format!(
                    "text is {} bytes; at most {MAX_TEXT_BYTES}",
                    params.text.len()
                ),
            ));
        }
        let data = params
            .data
            .as_deref()
            .filter(|data| !data.trim().is_empty());
        if let Some(data) = data.filter(|data| data.len() > MAX_DATA_BYTES) {
            return Err(SourceRefusal::new(
                error_code::TOO_LARGE,
                format!("data is {} bytes; at most {MAX_DATA_BYTES}", data.len()),
            ));
        }
        let now = crate::coordinator::now_unix();
        self.external_sources.check_budget(&source, None, now)?;
        let target = self.resolve_source_target(&source, &params.to)?;
        let to_name = self
            .model_agent_name(target.ws_idx, target.pane)
            .unwrap_or_else(|| target.public.clone());
        let Ok(queue_target) = self.resolve_agent_target(&target.public) else {
            return Err(SourceRefusal::new(
                error_code::TARGET_MISSING,
                format!("{to_name} is not running"),
            ));
        };
        let suspended = self
            .state
            .terminals
            .get(queue_target.terminal_id.as_str())
            .is_some_and(|terminal| terminal.suspended_agent.is_some());
        if suspended {
            return Err(SourceRefusal::new(
                error_code::TARGET_SUSPENDED,
                format!("{to_name} is suspended; an external message never wakes it (show a card with messages.notify_external)"),
            ));
        }
        let terminal_key = queue_target.terminal_id.to_string();
        self.external_sources
            .check_budget(&source, Some(&terminal_key), now)?;
        let dnd = self.pane_in_dnd(target.ws_idx, target.pane);
        if params.quiet && !self.takes_quiet_messages(&queue_target) {
            return Err(SourceRefusal::new(
                error_code::QUIET_UNSUPPORTED,
                format!("{to_name} does not take quiet messages (Claude agents only for now); send it without quiet"),
            ));
        }
        if !params.quiet && !self.reads_messages(&queue_target.terminal_id) {
            return Err(SourceRefusal::new(
                error_code::NO_MESSAGE_READER,
                format!("{to_name} does not read herdr messages by id; external messages are never pasted"),
            ));
        }
        let message_id = crate::coordinator::messages::new_id();
        let envelope = crate::agents_model::envelope::external_envelope(
            &message_id,
            &source.name,
            &params.text,
            data,
            now,
        );
        let message = AgentMessage {
            unix: now,
            from_pane: None,
            from_name: Some(source.name.clone()),
            to_pane: target.public.clone(),
            to_name: Some(to_name.clone()),
            text: envelope.clone(),
            outcome: OUTCOME_QUEUED.into(),
            id: Some(message_id.clone()),
            ..AgentMessage::default()
        };
        let pointer = crate::agents_model::envelope::PointerFrom {
            id: message_id.clone(),
            name: source.name.clone(),
            relation: crate::agents_model::envelope::PointerRelation::External,
            ..Default::default()
        };
        let bytes = params.text.len() + data.map_or(0, str::len);
        // Watched from before its first log line, so status sees every one.
        self.external_sources
            .watch
            .watch(&message_id, OUTCOME_QUEUED);
        let delivered = self.deliver_external(
            &message_id,
            &queue_target,
            message,
            envelope,
            pointer,
            params.quiet,
            dnd,
            now,
        );
        let (outcome, reason) = match delivered {
            Ok(done) => done,
            Err(refusal) => {
                self.external_sources.watch.forget(&message_id);
                return Err(refusal);
            }
        };
        self.external_sources
            .charge(&source.name, Some(terminal_key), now);
        self.external_sources.record(SentRecord {
            id: message_id.clone(),
            source: source.name.clone(),
            to_pane: target.public.clone(),
            to_name: to_name.clone(),
            unix: now,
        });
        tracing::info!(
            event = "messages.send_external",
            source = %source.name,
            pane = %target.public,
            bytes,
            quiet = params.quiet,
            outcome = outcome.as_str(),
            message_id = %message_id,
            "external message"
        );
        Ok(ResponseResult::MessagesSendExternal {
            id: message_id,
            outcome,
            to_pane: target.public,
            to_name,
            reason,
        })
    }

    /// Store or deliver a checked external message.
    #[allow(clippy::too_many_arguments)] // One message's parts, each from a different check.
    fn deliver_external(
        &mut self,
        message_id: &str,
        queue_target: &super::terminal_targets::TerminalTarget,
        message: AgentMessage,
        envelope: String,
        pointer: crate::agents_model::envelope::PointerFrom,
        quiet: bool,
        dnd: bool,
        now: u64,
    ) -> SourceResult<(ExternalMessageOutcome, Option<String>)> {
        if quiet || dnd {
            let release = super::quiet_messages::QuietRelease {
                envelope,
                pointer: Some(pointer),
                from_terminal: None,
                from_coordinator: false,
            };
            self.store_quiet_message(queue_target, message, dnd, Some(release), now)
                .map_err(|(code, text)| SourceRefusal::new(&code, text))?;
            let reason = if dnd {
                super::quiet_messages::DND_REASON
            } else {
                super::quiet_messages::QUIET_REASON
            };
            return Ok((ExternalMessageOutcome::Stored, Some(reason.to_string())));
        }
        let check = self.agent_message_check(queue_target);
        match self.deliver_agent_message(
            &format!("messages-external:{message_id}"),
            queue_target,
            check,
            message.clone(),
            envelope,
            pointer,
            None,
            false,
            now,
        ) {
            Ok(super::message_queue::MessageDelivery::Sent) => {
                self.log_external_message(AgentMessage {
                    outcome: OUTCOME_SENT.into(),
                    ..message
                });
                Ok((ExternalMessageOutcome::Delivered, None))
            }
            Ok(super::message_queue::MessageDelivery::Queued { reason }) => {
                Ok((ExternalMessageOutcome::Queued, Some(reason)))
            }
            Err(refused) if refused.code == "offline" => Err(SourceRefusal::new(
                error_code::TARGET_MISSING,
                refused.message,
            )),
            Err(refused) => Err(SourceRefusal::new(&refused.code, refused.message)),
        }
    }

    /// The log line of an external message typed in now (queued and stored
    /// ones their store logs).
    fn log_external_message(&mut self, message: AgentMessage) {
        self.external_sources.watch.note(&message);
        #[cfg(test)]
        self.message_queue.written.push(message.clone());
        let Some(dir) = self.agents_model.dir.clone() else {
            return;
        };
        if let Err(err) = crate::coordinator::messages::append(&dir, &message) {
            tracing::warn!(err = %err, "messages.send_external: cannot append to the message log");
        }
    }

    // ----- messages.status ------------------------------------------------------

    pub(super) fn handle_messages_status(
        &mut self,
        id: String,
        params: MessagesStatusParams,
    ) -> String {
        match self.messages_status(&params) {
            Ok(result) => encode_success(id, result),
            Err(refusal) => encode_error(id, &refusal.code, refusal.message),
        }
    }

    fn messages_status(&mut self, params: &MessagesStatusParams) -> SourceResult<ResponseResult> {
        let source = self.authenticate_source(&params.source, &params.token)?;
        let id = params.id.trim();
        let not_found = || {
            SourceRefusal::new(
                error_code::NOT_FOUND,
                format!(
                    "{} sent no message {id} (or it is older than a day)",
                    source.name
                ),
            )
        };
        if !crate::coordinator::messages::is_id(id) {
            return Err(not_found());
        }
        let (to_pane, to_name, unix, outcome) =
            match self.external_sources.sent_by(&source.name, id) {
                Some(record) => {
                    let outcome = self
                        .external_sources
                        .watch
                        .get(id)
                        .unwrap_or_else(|| OUTCOME_QUEUED.to_string());
                    (
                        record.to_pane.clone(),
                        record.to_name.clone(),
                        record.unix,
                        outcome,
                    )
                }
                // Sent before a restart or handoff: the queue, the quiet store,
                // then the message log.
                None => self
                    .external_status_from_stores(&source.name, id)
                    .ok_or_else(not_found)?,
            };
        let (state, mut reason) = state_of(&outcome);
        if state == ExternalMessageState::Queued {
            reason = self
                .message_queue
                .entries
                .iter()
                .find(|entry| entry.message.id.as_deref() == Some(id))
                .map(|entry| match entry.typed_unix {
                    Some(_) => "being typed in".to_string(),
                    None => "waiting until the agent is free (2 h at most)".to_string(),
                });
        }
        Ok(ResponseResult::MessagesStatus {
            id: id.to_string(),
            state,
            outcome,
            to_pane,
            to_name,
            unix,
            reason,
        })
    }

    /// A message of `source` from before this server's memory: the queue,
    /// the quiet store, else the message log (its line must be the
    /// source's own: no sender pane, the source's name, its envelope).
    fn external_status_from_stores(
        &self,
        source: &str,
        id: &str,
    ) -> Option<(String, String, u64, String)> {
        let prefix = header_prefix(id, source);
        let owned = |line: &AgentMessage| {
            line.id.as_deref() == Some(id)
                && line.from_pane.is_none()
                && line.from_name.as_deref() == Some(source)
                && line.text.starts_with(&prefix)
        };
        let found = |line: &AgentMessage, outcome: &str| {
            (
                line.to_pane.clone(),
                line.to_name.clone().unwrap_or_default(),
                line.unix,
                outcome.to_string(),
            )
        };
        if let Some(entry) = self
            .message_queue
            .entries
            .iter()
            .find(|entry| owned(&entry.message))
        {
            return Some(found(&entry.message, OUTCOME_QUEUED));
        }
        if let Some(entry) = self
            .quiet
            .entries
            .iter()
            .find(|entry| owned(&entry.message))
        {
            return Some(found(&entry.message, OUTCOME_QUIET));
        }
        let dir = self.agents_model.dir.as_deref()?;
        let line = crate::coordinator::messages::find_by_id(dir, id).filter(|line| owned(line))?;
        let outcome = crate::coordinator::messages::latest_outcome(dir, id)
            .unwrap_or_else(|| line.outcome.clone());
        Some(found(&line, &outcome))
    }

    // ----- messages.notify_external ------------------------------------------------

    pub(super) fn handle_messages_notify_external(
        &mut self,
        id: String,
        params: MessagesNotifyExternalParams,
    ) -> String {
        match self.messages_notify_external(&params) {
            Ok(result) => encode_success(id, result),
            Err(refusal) => encode_error(id, &refusal.code, refusal.message),
        }
    }

    fn messages_notify_external(
        &mut self,
        params: &MessagesNotifyExternalParams,
    ) -> SourceResult<ResponseResult> {
        let source = self.authenticate_source(&params.source, &params.token)?;
        let Some(title) = super::agent_notices::sanitize_title(&params.title) else {
            return Err(SourceRefusal::new(
                error_code::INVALID_PARAMS,
                "the title is empty",
            ));
        };
        let body = params
            .body
            .as_deref()
            .and_then(super::agent_notices::sanitize_body);
        let now = crate::coordinator::now_unix();
        self.external_sources.check_budget(&source, None, now)?;
        let kind = match params.kind {
            AgentNoticeKind::Unknown => AgentNoticeKind::Info,
            kind => kind,
        };
        let sender = super::agent_notices::NoticeSender {
            key: format!("source:{}", source.name),
            pane_id: String::new(),
            agent: None,
            name: format!("{} (external)", source.name),
        };
        let (notice_id, outcome) = self
            .agent_notices
            .notify(sender, kind, title, body, now)
            .map_err(|refusal| SourceRefusal::new(refusal.code, refusal.message))?;
        if outcome == AgentNotifyOutcome::Shown {
            self.external_sources.charge(&source.name, None, now);
            self.render_dirty.request_generic();
            self.render_notify.notify_one();
        }
        tracing::info!(
            event = "messages.notify_external",
            source = %source.name,
            id = %notice_id,
            kind = kind.as_str(),
            ?outcome,
            "external source card"
        );
        Ok(ResponseResult::AgentNotify {
            id: notice_id,
            outcome,
        })
    }
}

#[cfg(test)]
mod tests;
