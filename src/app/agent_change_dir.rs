//! Fork (agent change dir): move a live Claude Code session to another
//! working directory of this machine with Claude's own `/cd`
//! (`agent.change_dir`).
//!
//! The request is checked and accepted at once: herdr types `/cd <dir>` into
//! the idle agent's prompt (the exit command's typing path) and records a
//! pending change. [`App::poll_agent_dir_changes`] (the scheduler tick, only
//! while a change is pending, every [`POLL_INTERVAL`]) reads the bottom of
//! the pane's screen after the last echo of the typed command
//! ([`read_answer`]), up to the next prompt or reply:
//!
//! - `Moved to <dir>` / `Already in <dir>` (Claude's own line wrap of a long
//!   path undone), or Claude's own process now in `<dir>`: the pane's
//!   directory becomes `<dir>` and the agent is recorded there
//!   ([`crate::terminal::TerminalState::agent_dir`], saved in the snapshot):
//!   the shell the agent runs in stays in the old directory, so
//!   persistence, the suspended release, a relaunch into a kept shell and
//!   the API's pane and agent `cwd` ([`App::reported_pane_cwd`]) use the
//!   agent's directory instead. `Already in`, or a request for the
//!   directory the agent was in, is told as "already in", not as a move.
//! - Claude's refusals (`Couldn't find…`, `isn't a directory`, `Can't move
//!   to…`, `Couldn't move to…`, `Staying in…` when its trust question was
//!   declined) or the agent gone: a toast and an `agent.change_dir.failed`
//!   log line; herdr's directory is unchanged.
//! - No answer within [`CONFIRM_TIMEOUT`]: an `agent.change_dir.overdue` log
//!   line and a toast saying it is not confirmed yet; herdr keeps watching up
//!   to [`WATCH_TIMEOUT`] (Claude may first ask its user to trust the folder)
//!   and applies a late confirmation. While Claude asks its user (its trust
//!   question, or any dialog: [`App::agent_asks_its_user`]) the
//!   [`CONFIRM_TIMEOUT`] starts again: no toast then, only a debug line
//!   once.
//!
//! Every final outcome (done, refused, expired) is also an `actions.jsonl`
//! line (`change_dir_result`). herdr never edits Claude's configuration:
//! what does not follow the session (local MCP servers, untracked project
//! files) is the `plus:cd` skill's to report.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use bytes::Bytes;

use super::agents::runtime_hosts_agent;
use super::agents_model::{ModelError, ModelResult, TabTarget};
use super::App;
use crate::agents_model::policy::{Action, SoftEdit};
use crate::api::schema::agent_change_dir::AgentChangeDirParams;
use crate::api::schema::agents_model::{error_code, AgentsActionOutcome};
use crate::api::schema::{ErrorBody, ResponseResult};
use crate::terminal::TerminalId;

/// How long Claude gets to confirm the move before the user is told.
pub(crate) const CONFIRM_TIMEOUT: Duration = Duration::from_secs(10);
/// How long herdr keeps watching for a late answer (Claude may ask its user
/// to trust the folder first).
pub(crate) const WATCH_TIMEOUT: Duration = Duration::from_secs(5 * 60);
/// How often a pending change reads the screen.
pub(crate) const POLL_INTERVAL: Duration = Duration::from_millis(250);
/// How many bottom lines of the screen are read for Claude's answer.
const ANSWER_LINES: usize = 60;

/// The error codes `agent.change_dir` answers with, past the target and
/// agents-model ones (`not_found`, `user_typing`, `agent_blocked`).
pub(crate) mod change_dir_error {
    /// `cwd` is not an absolute path to an existing directory, or it cannot
    /// be typed as one line.
    pub const CWD_INVALID: &str = "change_dir_cwd_invalid";
    /// Not a local Claude Code agent: only Claude Code changes its directory
    /// live.
    pub const NOT_MOVABLE: &str = "agent_not_movable";
    /// The agent is suspended; activate it first.
    pub const SUSPENDED: &str = "agent_suspended";
    /// A directory change of the agent is already waiting for Claude.
    pub const PENDING: &str = "agent_change_dir_pending";
    /// No running agent in the pane (or it is still starting).
    pub const NOT_READY: &str = "agent_not_ready";
    /// The agent is mid-turn.
    pub const WORKING: &str = "agent_working";
    /// The `/cd` line could not be typed.
    pub const INPUT_FAILED: &str = "agent_input_failed";
}

/// A directory change that passed every check.
pub(crate) struct CheckedDirChange {
    terminal_id: TerminalId,
    pane_id: String,
    dir: PathBuf,
}

/// A `/cd` typed into an agent, waiting for Claude's answer.
#[derive(Debug, Clone)]
pub(crate) struct PendingDirChange {
    pub(crate) to: PathBuf,
    /// Where the agent was (its own process's directory when known).
    pub(crate) from: PathBuf,
    /// Past this the user is told Claude has not confirmed yet (once), and
    /// not before `asked_until`.
    confirm_by: Instant,
    /// Past this herdr stops watching.
    watch_until: Instant,
    next_check: Instant,
    /// The not-confirmed-yet toast went out.
    told_late: bool,
    /// The overdue debug line for Claude asking its user went out.
    noted_question: bool,
    /// [`CONFIRM_TIMEOUT`] after the last poll that saw Claude asking its
    /// user: no overdue toast before it.
    asked_until: Option<Instant>,
    /// The agent was already in `to` when it was typed (its directory, or
    /// its process's when it has none of its own, canonical): a
    /// confirmation by its process's directory is told as "already in", not
    /// as a move (Claude's own `Moved to` always is a move).
    already_there: bool,
    /// How many echoes of this `/cd <dir>` the screen showed before it was
    /// typed: only an echo past them (and its answer) belongs to this
    /// request.
    echoes_before: usize,
    /// The agent's foreground process group when it was typed: a different
    /// one later is another agent.
    agent_group: Option<u32>,
    /// Who asked (`None`: the user), for the outcome's actions-log line.
    caller: Option<super::agents_model::ModelCaller>,
}

/// The server's pending directory changes.
#[derive(Debug, Default)]
pub(crate) struct AgentDirChanges {
    pub(crate) pending: HashMap<TerminalId, PendingDirChange>,
    /// Tests: the agent's and the shell's process directories per terminal
    /// (a test runtime has no processes).
    #[cfg(test)]
    pub(crate) test_cwds: HashMap<TerminalId, (Option<PathBuf>, Option<PathBuf>)>,
}

impl AgentDirChanges {
    /// The next tick a pending change needs. O(pending).
    pub(crate) fn next_deadline(&self) -> Option<Instant> {
        self.pending
            .values()
            .map(|pending| pending.next_check)
            .min()
    }
}

/// Claude's answer to `/cd`, read from the screen.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum DirChangeAnswer {
    Moved,
    /// `Already in <dir>`: Claude was there.
    AlreadyThere,
    /// Claude refused; the line it printed.
    Refused(String),
}

/// How Claude's answer lines start when `/cd` did not move the session
/// (`<path> isn't a directory` is matched by its middle).
const REFUSALS: [&str; 5] = [
    "Couldn't find a directory at",
    "Can't move to",
    "Couldn't move to",
    "Staying in",
    "Usage: /cd",
];

/// `dir` as Claude shows it: the absolute path, or `~/…` under `home`.
fn shown_forms(dir: &Path, home: Option<&Path>) -> Vec<String> {
    let mut out = vec![dir.display().to_string()];
    if let Some(rest) = home.and_then(|home| dir.strip_prefix(home).ok()) {
        out.push(if rest.as_os_str().is_empty() {
            "~".to_string()
        } else {
            format!("~/{}", rest.display())
        });
    }
    out
}

/// A line break Claude put into its own output at `at`: spaces, one or
/// more newlines, then the next line's indentation. Returns where the text
/// goes on.
fn wrap_break(text: &[char], at: usize) -> Option<usize> {
    let mut i = at;
    let mut newline = false;
    while i < text.len() && (text[i].is_whitespace()) {
        newline |= text[i] == '\n';
        i += 1;
    }
    (newline && i > at).then_some(i)
}

/// Whether `text[at..]` spells `target`, where Claude's line wrap may break
/// it anywhere (a break at a space may swallow the space). Returns the end.
fn spells(text: &[char], at: usize, target: &str) -> Option<usize> {
    let mut i = at;
    for wanted in target.chars() {
        if text.get(i) == Some(&wanted) {
            i += 1;
            continue;
        }
        let next = wrap_break(text, i)?;
        if text.get(next) == Some(&wanted) {
            i = next + 1;
        } else if wanted == ' ' {
            i = next;
        } else {
            return None;
        }
    }
    Some(i)
}

/// Whether a path spelled up to `end` ends there: no further path character
/// (a full stop counts only when another one follows).
fn path_ends(text: &[char], end: usize) -> bool {
    match text.get(end) {
        None => true,
        Some(ch) if ch.is_whitespace() => true,
        Some('.') => text.get(end + 1).is_none_or(|next| next.is_whitespace()),
        Some(_) => false,
    }
}

/// Where `phrase` + `path` (one of `paths`) is spelled at or after `from`
/// in `text`, ending as a whole path: the first match's end.
fn find_path_phrase(text: &[char], from: usize, phrase: &str, paths: &[String]) -> Option<usize> {
    let first = phrase.chars().next()?;
    (from..text.len())
        .filter(|&at| text[at] == first)
        .find_map(|at| {
            paths.iter().find_map(|path| {
                let end = spells(text, at, &format!("{phrase}{path}"))?;
                path_ends(text, end).then_some(end)
            })
        })
}

/// Whether a screen line starts a new turn: the user's next prompt (`❯`)
/// or a reply (`⏺`).
fn starts_turn(line: &str) -> bool {
    let line = line.trim_start();
    line.starts_with('❯') || line.starts_with('⏺')
}

/// Claude's answer to the typed `/cd <dir>` on `screen`, if any: only the
/// text after the last echo of that command, up to the next prompt or reply,
/// is read (an older answer above it, or tool output elsewhere, never
/// counts). The echo is the transcript's `❯ /cd <dir>` line, wrapped like
/// any output.
pub(crate) fn read_answer(
    screen: &str,
    dir: &Path,
    home: Option<&Path>,
    echoes_before: usize,
) -> Option<DirChangeAnswer> {
    let text: Vec<char> = screen.chars().collect();
    let echoes = echo_ends(&text, dir);
    // Only an echo past the ones already shown is this request's (a miss,
    // when older ones scrolled away, falls back to the process directory or
    // the watch's end).
    if echoes.len() <= echoes_before {
        return None;
    }
    let echo_end = *echoes.last()?;
    // The answer runs to the next prompt or reply.
    let rest: String = text[echo_end..].iter().collect();
    let mut region = String::new();
    for (index, line) in rest.split('\n').enumerate() {
        if index > 0 && starts_turn(line) {
            break;
        }
        region.push_str(line);
        region.push('\n');
    }
    let region: Vec<char> = region.chars().collect();
    let paths = shown_forms(dir, home);
    for (phrase, answer) in [
        ("Moved to ", DirChangeAnswer::Moved),
        ("Already in ", DirChangeAnswer::AlreadyThere),
    ] {
        if find_path_phrase(&region, 0, phrase, &paths).is_some() {
            return Some(answer);
        }
    }
    let region: String = region.into_iter().collect();
    region
        .lines()
        .map(|line| {
            line.trim_start_matches(|ch: char| ch.is_whitespace() || ch == '⎿')
                .trim_end()
        })
        .find(|line| {
            REFUSALS.iter().any(|refusal| line.starts_with(refusal))
                || line.contains("isn't a directory. Did you mean")
        })
        .map(|line| DirChangeAnswer::Refused(line.to_string()))
}

/// Whether `screen` shows Claude's `/cd` trust question ("Moving to a new
/// directory: …" with its "No, stay put" / "Yes, move here" choices). It is
/// shown where the input box was, possibly before the command's echo, so the
/// whole read is searched: the question goes once answered.
pub(crate) fn asks_trust_question(screen: &str) -> bool {
    screen.contains("Moving to a new directory")
        && (screen.contains("Yes, move here") || screen.contains("No, stay put"))
}

/// Where each echo of `/cd <dir>` on the screen ends, in order.
fn echo_ends(text: &[char], dir: &Path) -> Vec<usize> {
    let command = format!("/cd {}", dir.display());
    let mut ends = Vec::new();
    let mut at = 0;
    while let Some(start) = find_from(text, at, &command) {
        if let Some(end) = spells(text, start, &command).filter(|&end| path_ends(text, end)) {
            ends.push(end);
        }
        at = start + 1;
    }
    ends
}

/// How many echoes of `/cd <dir>` `screen` shows.
pub(crate) fn count_echoes(screen: &str, dir: &Path) -> usize {
    echo_ends(&screen.chars().collect::<Vec<_>>(), dir).len()
}

/// The start of the next `needle` in `text` at or after `from`, by its
/// first three characters (the rest is checked by [`spells`]).
fn find_from(text: &[char], from: usize, needle: &str) -> Option<usize> {
    let head: Vec<char> = needle.chars().take(3).collect();
    (from..text.len()).find(|&at| text[at..].starts_with(&head))
}

/// `cwd` as a destination: absolute, canonical, an existing directory that
/// can be typed as one `/cd` line (Claude trims the argument).
pub(crate) fn change_dir_target(cwd: &str) -> Result<PathBuf, String> {
    let path = Path::new(cwd);
    if cwd.is_empty() || !path.is_absolute() {
        return Err(format!("{cwd:?} is not an absolute path"));
    }
    let canonical =
        std::fs::canonicalize(path).map_err(|err| format!("{cwd} cannot be used: {err}"))?;
    if !canonical.is_dir() {
        return Err(format!("{} is not a directory", canonical.display()));
    }
    let text = canonical
        .to_str()
        .ok_or_else(|| format!("{} is not valid UTF-8", canonical.display()))?;
    if text.chars().any(char::is_control) || text.trim() != text {
        return Err(format!(
            "{text:?} has control characters or surrounding spaces; it cannot be typed as /cd's argument"
        ));
    }
    Ok(canonical)
}

/// The pane's foreground process group (the agent's, while it runs).
fn agent_group(runtime: &crate::terminal::TerminalRuntime) -> Option<u32> {
    crate::detect::foreground_process_group_id(runtime.child_pid()?)
}

fn error_body(code: &str, message: impl Into<String>) -> ErrorBody {
    ErrorBody {
        code: code.into(),
        message: message.into(),
    }
}

/// How a watched change ended, for the actions log.
enum DirChangeEnd {
    /// Confirmed; `already`: the agent was there before.
    Done {
        already: bool,
    },
    Refused(String),
    Expired,
}

impl App {
    pub(super) fn handle_agent_change_dir(
        &mut self,
        id: String,
        params: AgentChangeDirParams,
    ) -> String {
        let result = self.agent_change_dir_request(&params);
        Self::model_reply(id, result)
    }

    /// `agent.change_dir`: the user without `caller_pane`; an agent is
    /// checked like `agents.restart` (a soft edit in its team, never a tab
    /// outside it or the coordinator's) and logged. Every refusal comes
    /// before the soft edit is spent.
    fn agent_change_dir_request(
        &mut self,
        params: &AgentChangeDirParams,
    ) -> ModelResult<ResponseResult> {
        let reply = |result: Result<(String, PathBuf), ErrorBody>| {
            result
                .map(|(pane_id, cwd)| ResponseResult::AgentChangeDirAccepted {
                    pane_id,
                    cwd: cwd.display().to_string(),
                })
                .map_err(|body| ModelError::new(&body.code, body.message))
        };
        let Some(caller) = self.model_caller(params.caller_pane.as_deref())? else {
            return reply(
                self.check_agent_dir_change(&params.target, &params.cwd)
                    .and_then(|checked| self.start_agent_dir_change(checked, None)),
            );
        };
        let target = self.resolve_model_tab(&params.target)?;
        let pane = self
            .target_pane(target)
            .ok_or_else(|| ModelError::new(error_code::NOT_FOUND, "no pane"))?;
        let public = self.public_pane_id(target.ws_idx, pane).unwrap_or_default();
        let name = self
            .model_terminal(target.ws_idx, pane)
            .and_then(|terminal| terminal.agent_name.clone())
            .unwrap_or_else(|| public.clone());
        let mut line = self.tab_line("change_dir", target);
        line.target_pane = Some(public.clone());
        line.target_name = Some(name);
        line.detail = Some(params.cwd.clone());
        self.authorize_on_tab(
            &caller,
            target,
            Action::SoftEdit(SoftEdit::SuspendRestart),
            &line,
        )?;
        let started = match self.check_agent_dir_change(&public, &params.cwd) {
            Ok(checked) => {
                self.take_soft_edit(&caller, &line)?;
                self.start_agent_dir_change(checked, Some(caller.clone()))
            }
            Err(body) => Err(body),
        };
        match started {
            Ok(accepted) => {
                self.log_model_action(Some(&caller), AgentsActionOutcome::Ok, line);
                reply(Ok(accepted))
            }
            Err(body) => {
                line.code = Some(body.code.clone());
                line.detail = Some(body.message.clone());
                self.log_model_action(Some(&caller), AgentsActionOutcome::Failed, line);
                reply(Err(body))
            }
        }
    }

    /// Every check of a directory change of the agent hosted by `target`,
    /// without writing.
    fn check_agent_dir_change(
        &self,
        target: &str,
        cwd: &str,
    ) -> Result<CheckedDirChange, ErrorBody> {
        let dir = change_dir_target(cwd)
            .map_err(|message| error_body(change_dir_error::CWD_INVALID, message))?;
        let resolved = self
            .resolve_suspended_agent_target(target)
            .map_err(|err| self.agent_activate_error_body(err))?;
        let terminal_id = self
            .state
            .terminal_id_for_pane(resolved.ws_idx, resolved.pane_id)
            .ok_or_else(|| {
                error_body(error_code::NOT_FOUND, format!("agent {target} has no pane"))
            })?;
        let terminal = self.state.terminals.get(&terminal_id).ok_or_else(|| {
            error_body(error_code::NOT_FOUND, format!("agent {target} has no pane"))
        })?;
        if terminal.suspended_agent.is_some() {
            return Err(error_body(
                change_dir_error::SUSPENDED,
                format!(
                    "agent {target} is suspended; activate it first, then change its directory"
                ),
            ));
        }
        if self.agent_dir_changes.pending.contains_key(&terminal_id) {
            return Err(error_body(
                change_dir_error::PENDING,
                format!(
                    "agent {target} is already changing its directory; wait for Claude's answer"
                ),
            ));
        }
        if let Some(remote) = terminal.agent_remote() {
            return Err(error_body(
                change_dir_error::NOT_MOVABLE,
                format!(
                    "agent {target} runs on another machine behind {}; herdr cannot change its directory there",
                    remote.client.label()
                ),
            ));
        }
        match terminal.effective_known_agent() {
            None => {
                return Err(error_body(
                    change_dir_error::NOT_READY,
                    format!("agent {target} is not a running agent"),
                ))
            }
            Some(crate::detect::Agent::Claude) => {}
            Some(agent) => {
                return Err(error_body(
                    change_dir_error::NOT_MOVABLE,
                    format!(
                        "agent {target} runs {}; only Claude Code supports a live directory change",
                        crate::detect::agent_label(agent)
                    ),
                ))
            }
        }
        if terminal.managed_agent_launch_pending() {
            return Err(error_body(
                change_dir_error::NOT_READY,
                format!("agent {target} is still starting"),
            ));
        }
        match terminal.state {
            crate::detect::AgentState::Working => {
                return Err(error_body(
                    change_dir_error::WORKING,
                    format!("agent {target} is working; wait for it to go idle"),
                ))
            }
            crate::detect::AgentState::Blocked => {
                return Err(error_body(
                    error_code::AGENT_BLOCKED,
                    format!("agent {target} is blocked on a prompt; answer it first"),
                ))
            }
            _ => {}
        }
        if self.pane_user_typing(resolved.ws_idx, resolved.pane_id) {
            return Err(error_body(
                error_code::USER_TYPING,
                format!("the user is typing in {target}; try again later"),
            ));
        }
        if self.pane_waits_on_user(resolved.ws_idx, resolved.pane_id) {
            return Err(error_body(
                error_code::AGENT_BLOCKED,
                format!("{target} waits on its user (a dialog or a menu); try again later"),
            ));
        }
        if !self
            .terminal_runtimes
            .get(&terminal_id)
            .is_some_and(|runtime| runtime_hosts_agent(runtime, crate::detect::Agent::Claude))
        {
            return Err(error_body(
                change_dir_error::NOT_READY,
                format!("agent {target} is not a running agent"),
            ));
        }
        let pane_id = self
            .public_pane_id(resolved.ws_idx, resolved.pane_id)
            .unwrap_or_else(|| target.to_string());
        Ok(CheckedDirChange {
            terminal_id,
            pane_id,
            dir,
        })
    }

    /// Type `/cd <dir>` into the checked agent and record the pending
    /// change. Returns the public pane id and the canonical directory.
    fn start_agent_dir_change(
        &mut self,
        checked: CheckedDirChange,
        caller: Option<super::agents_model::ModelCaller>,
    ) -> Result<(String, PathBuf), ErrorBody> {
        let CheckedDirChange {
            terminal_id,
            pane_id,
            dir,
        } = checked;
        let (Some(terminal), Some(runtime)) = (
            self.state.terminals.get(&terminal_id),
            self.terminal_runtimes.get(&terminal_id),
        ) else {
            return Err(error_body(
                error_code::NOT_FOUND,
                "the agent's pane is gone",
            ));
        };
        let from = self
            .agent_process_cwd(&terminal_id)
            .or_else(|| terminal.agent_dir().map(Path::to_path_buf))
            .unwrap_or_else(|| terminal.cwd.clone());
        // Its own directory decides when it has one (its process may not
        // follow `/cd`); `dir` is canonical, `from` may not be.
        let already_there = terminal.agent_dir().map_or_else(
            || std::fs::canonicalize(&from).unwrap_or_else(|_| from.clone()) == dir,
            |agent_dir| agent_dir == dir,
        );
        let echoes_before = count_echoes(
            &runtime.recent_unwrapped_text_snapshot(ANSWER_LINES).text,
            &dir,
        );
        let agent_group = agent_group(runtime);
        let line = format!("/cd {}", dir.display());
        let (text, enter) = super::api_helpers::encode_api_submission_parts(runtime, &line);
        runtime
            .queue_user_input_submission(
                Bytes::from(text),
                Bytes::from(enter),
                super::api::AGENT_PROMPT_SUBMIT_DELAY,
                None,
            )
            .map_err(|err| error_body(change_dir_error::INPUT_FAILED, err.to_string()))?;
        self.note_input(
            &terminal_id,
            crate::agents_model::InputSource::Programmatic(crate::agents_model::Programmatic::Api),
        );
        let now = Instant::now();
        tracing::info!(
            event = "agent.change_dir.accepted",
            terminal_id = %terminal_id,
            from = %from.display(),
            to = %dir.display(),
            "typed /cd into the agent; waiting for Claude to confirm"
        );
        self.agent_dir_changes.pending.insert(
            terminal_id,
            PendingDirChange {
                to: dir.clone(),
                from,
                confirm_by: now + CONFIRM_TIMEOUT,
                watch_until: now + WATCH_TIMEOUT,
                next_check: now + POLL_INTERVAL,
                told_late: false,
                noted_question: false,
                asked_until: None,
                already_there,
                echoes_before,
                agent_group,
                caller,
            },
        );
        Ok((pane_id, dir))
    }

    /// The scheduler tick for pending directory changes: read the due
    /// panes' screens for Claude's answer and apply, refuse, or expire them.
    /// O(1) with none pending.
    pub(crate) fn poll_agent_dir_changes(&mut self, now: Instant) -> bool {
        if self.agent_dir_changes.pending.is_empty() {
            return false;
        }
        let due: Vec<TerminalId> = self
            .agent_dir_changes
            .pending
            .iter()
            .filter(|(_, pending)| now >= pending.next_check)
            .map(|(terminal_id, _)| terminal_id.clone())
            .collect();
        let home = crate::integration::home_dir().ok();
        let mut changed = false;
        for terminal_id in due {
            let Some(pending) = self.agent_dir_changes.pending.get(&terminal_id).cloned() else {
                continue;
            };
            // The agent that got the `/cd` must still be there: a pending
            // change ends with it (whatever its screen still shows).
            if !self.same_agent_running(&terminal_id, &pending) {
                self.agent_dir_changes.pending.remove(&terminal_id);
                changed = true;
                self.finish_agent_dir_change(
                    &terminal_id,
                    pending,
                    DirChangeEnd::Refused("the agent is gone".to_string()),
                );
                continue;
            }
            // Claude's own process now runs in the new directory: as good
            // as its answer.
            let process_moved =
                self.agent_process_cwd(&terminal_id).as_deref() == Some(pending.to.as_path());
            let screen = (!process_moved)
                .then(|| self.terminal_runtimes.get(&terminal_id))
                .flatten()
                .map(|runtime| runtime.recent_unwrapped_text_snapshot(ANSWER_LINES).text);
            let answer = if process_moved {
                Some(DirChangeAnswer::Moved)
            } else {
                screen.as_deref().and_then(|screen| {
                    read_answer(screen, &pending.to, home.as_deref(), pending.echoes_before)
                })
            };
            let end = match answer {
                // Claude's own `Moved to` is a move; its process found in
                // `to` is one unless the agent was there already.
                Some(DirChangeAnswer::Moved) => DirChangeEnd::Done {
                    already: process_moved && pending.already_there,
                },
                Some(DirChangeAnswer::AlreadyThere) => DirChangeEnd::Done { already: true },
                Some(DirChangeAnswer::Refused(line)) => {
                    DirChangeEnd::Refused(format!("Claude answered: {line}"))
                }
                None if now >= pending.watch_until => DirChangeEnd::Expired,
                None => {
                    // Claude asking its user (its trust question) is no
                    // delay: the wait for its answer starts again after it.
                    let asking = !pending.told_late
                        && self.agent_asks_its_user(&terminal_id, screen.as_deref(), now);
                    let overdue = !pending.told_late && now >= pending.confirm_by;
                    let note_question = asking && overdue && !pending.noted_question;
                    let late =
                        overdue && !asking && pending.asked_until.is_none_or(|until| now >= until);
                    if let Some(pending) = self.agent_dir_changes.pending.get_mut(&terminal_id) {
                        pending.next_check = now + POLL_INTERVAL;
                        pending.told_late |= late;
                        pending.noted_question |= note_question;
                        if asking {
                            pending.asked_until = Some(now + CONFIRM_TIMEOUT);
                        }
                    }
                    if note_question {
                        tracing::debug!(
                            event = "agent.change_dir.overdue",
                            terminal_id = %terminal_id,
                            to = %pending.to.display(),
                            "waiting on Claude's question to its user; still watching"
                        );
                    }
                    if late {
                        self.note_agent_dir_change_late(&terminal_id, &pending);
                        changed = true;
                    }
                    continue;
                }
            };
            self.agent_dir_changes.pending.remove(&terminal_id);
            changed = true;
            self.finish_agent_dir_change(&terminal_id, pending, end);
        }
        changed
    }

    fn agent_label_for(&self, terminal_id: &TerminalId) -> String {
        self.state
            .terminals
            .get(terminal_id)
            .and_then(|terminal| terminal.agent_name.clone())
            .unwrap_or_else(|| "claude".to_string())
    }

    /// Whether the agent of a pending change waits on its user: its state
    /// reads blocked, its own status report says so, its input box is gone
    /// (a dialog or a menu, as `pane_waits_on_user` sees it), or `screen`
    /// shows Claude's trust question for `/cd`.
    fn agent_asks_its_user(
        &self,
        terminal_id: &TerminalId,
        screen: Option<&str>,
        now: Instant,
    ) -> bool {
        let Some(terminal) = self.state.terminals.get(terminal_id) else {
            return false;
        };
        if terminal.state == crate::detect::AgentState::Blocked
            || screen.is_some_and(asks_trust_question)
        {
            return true;
        }
        let Some(runtime) = self.terminal_runtimes.get(terminal_id) else {
            return false;
        };
        runtime.program_status_blocked()
            || crate::app::typing_guard::runtime_typing_block(
                terminal.effective_known_agent(),
                runtime,
                now,
            ) == Some(crate::app::typing_guard::TypingBlock::InputBoxAbsent)
    }

    /// No answer within [`CONFIRM_TIMEOUT`]: not a failure yet.
    fn note_agent_dir_change_late(&mut self, terminal_id: &TerminalId, pending: &PendingDirChange) {
        tracing::info!(
            event = "agent.change_dir.overdue",
            terminal_id = %terminal_id,
            to = %pending.to.display(),
            "Claude has not confirmed the move yet; still watching"
        );
        let name = self.agent_label_for(terminal_id);
        self.queue_relaunch_notice(
            terminal_id,
            format!(
                "{name}: move to {} not confirmed yet, still watching (answer Claude if it asks)",
                pending.to.display()
            ),
        );
    }

    /// Apply, refuse or expire a watched change: the log, a toast and an
    /// actions-log line.
    fn finish_agent_dir_change(
        &mut self,
        terminal_id: &TerminalId,
        pending: PendingDirChange,
        end: DirChangeEnd,
    ) {
        let name = self.agent_label_for(terminal_id);
        let (outcome, code, detail) = match &end {
            DirChangeEnd::Done { already } => {
                let already = *already;
                // Whether Claude's own process followed the `/cd` (then its
                // directory is trusted at the next suspend, also back home).
                let follows =
                    self.agent_process_cwd(terminal_id).as_deref() == Some(pending.to.as_path());
                if let Some(terminal) = self.state.terminals.get_mut(terminal_id) {
                    terminal.cwd = pending.to.clone();
                    terminal.revision = terminal.revision.saturating_add(1);
                    terminal.set_agent_dir(Some(pending.to.clone()), follows);
                }
                self.state.mark_session_dirty();
                self.schedule_session_save();
                if already {
                    tracing::info!(
                        event = "agent.change_dir.done",
                        terminal_id = %terminal_id,
                        to = %pending.to.display(),
                        already = true,
                        "Claude is already in the directory; nothing moved"
                    );
                } else {
                    tracing::info!(
                        event = "agent.change_dir.done",
                        terminal_id = %terminal_id,
                        from = %pending.from.display(),
                        to = %pending.to.display(),
                        "Claude moved the session; the pane's directory follows"
                    );
                }
                if pending.told_late {
                    let title = if already {
                        format!("{name}: already in {}", pending.to.display())
                    } else {
                        format!("{name}: moved to {} after all", pending.to.display())
                    };
                    self.queue_relaunch_notice(terminal_id, title);
                }
                (
                    AgentsActionOutcome::Ok,
                    None,
                    if already {
                        format!("already in {}", pending.to.display())
                    } else {
                        pending.to.display().to_string()
                    },
                )
            }
            DirChangeEnd::Refused(reason) => {
                tracing::warn!(
                    event = "agent.change_dir.failed",
                    terminal_id = %terminal_id,
                    to = %pending.to.display(),
                    reason = %reason,
                    "the agent's directory change did not happen; the pane's directory is unchanged"
                );
                self.queue_relaunch_notice(
                    terminal_id,
                    format!(
                        "{name}: couldn't change directory to {} — {reason}",
                        pending.to.display()
                    ),
                );
                (
                    AgentsActionOutcome::Failed,
                    Some("refused"),
                    format!("{}: {reason}", pending.to.display()),
                )
            }
            DirChangeEnd::Expired => {
                tracing::info!(
                    event = "agent.change_dir.expired",
                    terminal_id = %terminal_id,
                    to = %pending.to.display(),
                    "no answer from Claude; stopped watching, the pane's directory is unchanged"
                );
                (
                    AgentsActionOutcome::Failed,
                    Some("expired"),
                    format!("{}: no answer from Claude", pending.to.display()),
                )
            }
        };
        if let Some(target) = self
            .terminal_targets()
            .into_iter()
            .find(|target| target.terminal_id == terminal_id.to_string())
        {
            let mut line = self.tab_line(
                "change_dir_result",
                TabTarget {
                    ws_idx: target.ws_idx,
                    tab_idx: target.tab_idx,
                    pane_id: Some(target.pane_id),
                },
            );
            line.code = code.map(str::to_string);
            line.detail = Some(detail);
            self.log_model_action(pending.caller.as_ref(), outcome, line);
        }
    }

    /// Fork (agent change dir): at suspend, record the directory the agent's
    /// own process runs in when it is not its shell's (a `/cd` herdr did not
    /// see, or one it did). One process read, on the suspend request only.
    pub(super) fn note_agent_dir_at_suspend(&mut self, terminal_id: &TerminalId) {
        let Some(agent_cwd) = self
            .agent_process_cwd(terminal_id)
            .filter(|cwd| cwd.is_dir())
        else {
            return;
        };
        let shell_cwd = self.shell_process_cwd(terminal_id);
        let Some(terminal) = self.state.terminals.get_mut(terminal_id) else {
            return;
        };
        if shell_cwd.as_deref() == Some(agent_cwd.as_path()) {
            // Back where its shell is (a `/cd` home by hand): an earlier
            // move no longer holds, but only when Claude's process is known
            // to follow `/cd` (else its directory says nothing).
            if terminal.agent_dir().is_some() && terminal.agent_dir_follows_process() {
                tracing::info!(
                    event = "agent.change_dir.noted",
                    terminal_id = %terminal_id,
                    cwd = %agent_cwd.display(),
                    "the suspended agent is back in its shell's directory"
                );
                terminal.set_agent_dir(None, false);
                terminal.cwd = agent_cwd;
                terminal.revision = terminal.revision.saturating_add(1);
            }
            return;
        }
        if terminal.agent_dir() != Some(agent_cwd.as_path()) {
            tracing::info!(
                event = "agent.change_dir.noted",
                terminal_id = %terminal_id,
                cwd = %agent_cwd.display(),
                "the suspended agent runs elsewhere than its shell; relaunching it there"
            );
            terminal.cwd = agent_cwd.clone();
            terminal.set_agent_dir(Some(agent_cwd), true);
            terminal.revision = terminal.revision.saturating_add(1);
        }
    }

    /// Fork (agent change dir): the directory the API reports for a pane
    /// (`PaneInfo.cwd`, and through it `AgentInfo.cwd` and the client
    /// shell's pane rows; target candidates): the agent's own directory
    /// ([`crate::terminal::TerminalState::agent_dir`], set by a confirmed
    /// `/cd` or noted at suspend, only while the agent runs or is parked),
    /// else the tab's `cwd_for_pane` (the shell's). Split and new-tab
    /// inheritance, the workspace's identity directory, layouts and custom
    /// commands keep reading `cwd_for_pane`: they start shells, and the
    /// shell is still in the old directory.
    pub(super) fn reported_pane_cwd(
        &self,
        ws_idx: usize,
        tab_idx: usize,
        pane_id: crate::layout::PaneId,
    ) -> Option<PathBuf> {
        let tab = self.state.workspaces.get(ws_idx)?.tabs.get(tab_idx)?;
        tab.terminal_id(pane_id)
            .and_then(|terminal_id| self.state.terminals.get(terminal_id))
            .and_then(|terminal| terminal.agent_dir().map(Path::to_path_buf))
            .or_else(|| tab.cwd_for_pane(pane_id, &self.state.terminals, &self.terminal_runtimes))
    }

    /// The directory of the agent's own process (the pane's foreground
    /// job), when known.
    fn agent_process_cwd(&self, terminal_id: &TerminalId) -> Option<PathBuf> {
        #[cfg(test)]
        if let Some((agent, _)) = self.agent_dir_changes.test_cwds.get(terminal_id) {
            return agent.clone();
        }
        self.terminal_runtimes
            .get(terminal_id)?
            .foreground_cwd()
            .filter(|cwd| cwd.is_absolute())
    }

    /// The directory of the pane's shell, when known.
    fn shell_process_cwd(&self, terminal_id: &TerminalId) -> Option<PathBuf> {
        #[cfg(test)]
        if let Some((_, shell)) = self.agent_dir_changes.test_cwds.get(terminal_id) {
            return shell.clone();
        }
        self.terminal_runtimes
            .get(terminal_id)?
            .cwd_for_persistence()
    }

    /// Whether the Claude agent `pending` was typed into still runs in the
    /// pane: not parked, not relaunching, the same foreground process group.
    fn same_agent_running(&self, terminal_id: &TerminalId, pending: &PendingDirChange) -> bool {
        let (Some(terminal), Some(runtime)) = (
            self.state.terminals.get(terminal_id),
            self.terminal_runtimes.get(terminal_id),
        ) else {
            return false;
        };
        terminal.suspended_agent.is_none()
            && !terminal.managed_agent_launch_pending()
            && terminal.effective_known_agent() == Some(crate::detect::Agent::Claude)
            && runtime_hosts_agent(runtime, crate::detect::Agent::Claude)
            && (pending.agent_group.is_none() || agent_group(runtime) == pending.agent_group)
    }

    /// Fork (agent change dir): before relaunching a parked session that
    /// moved with `/cd` into a kept shell still in the old directory, give
    /// that shell back (only once the exit is observed, the shell is at its
    /// prompt, as the relaunch itself needs, and the directory exists), so
    /// the activation starts a new shell in the session's directory.
    pub(super) fn relocate_kept_shell_for_agent_dir(
        &mut self,
        terminal_id: &TerminalId,
        resolved: &super::terminal_targets::TerminalTarget,
    ) {
        let Some(terminal) = self.state.terminals.get(terminal_id) else {
            return;
        };
        let (Some(dir), Some(record)) = (
            terminal.agent_dir().map(Path::to_path_buf),
            terminal.suspended_agent.as_ref(),
        ) else {
            return;
        };
        let Some(runtime) = self.terminal_runtimes.get(terminal_id) else {
            return;
        };
        // A directory that is gone keeps the shell (the relaunch then runs
        // where the shell is, and finds no session there: better than no
        // shell or an empty directory recreated under the home).
        if !dir.is_dir()
            || !record.exit_observed()
            || super::agents::available_shell_name(runtime).is_none()
            || runtime.cwd_for_persistence().as_deref() == Some(dir.as_path())
        {
            return;
        }
        tracing::info!(
            event = "agent.change_dir.relocate",
            terminal_id = %terminal_id,
            cwd = %dir.display(),
            "the kept shell is elsewhere than the session; starting a new one there"
        );
        self.release_terminal(resolved.ws_idx, resolved.pane_id, terminal_id);
    }
}

#[cfg(test)]
mod tests;
