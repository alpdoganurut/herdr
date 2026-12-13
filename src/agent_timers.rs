//! Fork (timers): an agent's schedules and the background work it waits on,
//! as runtime facts on its pane's terminal (`TerminalState::agent_timers`).
//!
//! Sources (Claude integration v18, the hook asset):
//! - a Stop or SubagentStop hook's `session_crons` (every session cron: id,
//!   expression, recurring, prompt, `loop`), the authoritative list
//!   (`replace_crons`);
//! - PostToolUse of CronCreate (one job with its exact `nextFireAt` and
//!   `humanSchedule`), CronList (every job, likewise), CronDelete (a job is
//!   gone) and ScheduleWakeup (a one-shot at `scheduledFor` with a reason,
//!   but no id: it is matched to the `loop` one-shot the next list names,
//!   by prompt and local minute, or by exact time in a CronList);
//! - the background tasks' details (type, description, command) beside the
//!   ids `TerminalState::background_tasks` keeps, with when herdr first saw
//!   each.
//!
//! Times: Claude's exact next fire is kept while it lies ahead; otherwise
//! the next fire is computed from the expression in the server's local time
//! and marked approximate (Claude jitters recurring jobs by minutes). The
//! cache (`refresh`) is filled off the render path by the app
//! (src/app/agent_timers.rs), which also pushes the list to client shells.

use std::collections::HashMap;

use crate::api::schema::{
    AgentTimerCron, AgentTimerKind, AgentTimersSummary, BackgroundTaskReport, SessionCronReport,
    TimerJobReport, TimerWakeReport,
};

/// Longest prompt or reason kept (the hook caps at the same length).
pub(crate) const PROMPT_MAX_CHARS: usize = 200;
/// Longest command kept.
pub(crate) const COMMAND_MAX_CHARS: usize = 200;
/// Longest task description kept.
pub(crate) const DESCRIPTION_MAX_CHARS: usize = 120;
/// Longest cron expression or human schedule kept.
const SCHEDULE_MAX_CHARS: usize = 64;
/// Longest id accepted.
pub(crate) const ID_MAX_LEN: usize = 128;
/// Most crons, task details and pending wakes an agent keeps.
pub(crate) const TIMER_LIMIT: usize = 64;
const WAKE_LIMIT: usize = 16;

/// Bidirectional formatting characters, which could reorder what a
/// terminal shows around them.
fn is_bidi_control(character: char) -> bool {
    matches!(
        character,
        '\u{061C}' | '\u{200E}' | '\u{200F}' | '\u{202A}'..='\u{202E}' | '\u{2066}'..='\u{2069}'
    )
}

/// `text` on one line (whitespace runs and control characters become one
/// space, bidirectional controls go), trimmed, at most `max` characters;
/// `None` when empty.
pub(crate) fn clean_text(text: &str, max: usize) -> Option<String> {
    let filtered: String = text
        .chars()
        .filter(|character| !is_bidi_control(*character))
        .map(|character| {
            if character.is_control() {
                ' '
            } else {
                character
            }
        })
        .collect();
    let mut out = String::new();
    let mut count = 0;
    'words: for word in filtered.split_whitespace() {
        for (index, character) in std::iter::once(' ').chain(word.chars()).enumerate() {
            if index == 0 && out.is_empty() {
                continue;
            }
            if count == max {
                break 'words;
            }
            out.push(character);
            count += 1;
        }
    }
    let out = out.trim_end();
    (!out.is_empty()).then(|| out.to_owned())
}

/// A next fire: Unix milliseconds, and whether herdr computed it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Fire {
    pub(crate) at_ms: u64,
    pub(crate) approx: bool,
}

/// A pending one-shot from ScheduleWakeup, until a list names its cron.
#[derive(Debug, Clone, PartialEq, Eq)]
struct PendingWake {
    at_ms: u64,
    prompt: Option<String>,
    reason: Option<String>,
}

/// One session cron.
#[derive(Debug, Clone, PartialEq, Eq)]
struct CronState {
    id: String,
    schedule: String,
    recurring: bool,
    is_loop: bool,
    prompt: Option<String>,
    /// Claude's `humanSchedule`.
    human: Option<String>,
    /// Claude's exact next fire.
    exact_ms: Option<u64>,
    /// ScheduleWakeup's reason.
    reason: Option<String>,
    /// The cached next fire (`refresh`).
    next: Option<Fire>,
    /// `schedule` parsed once.
    expr: Option<CronExpr>,
    /// A one-shot without Claude's exact time: its first computed fire,
    /// kept (due once passed) until it goes or its schedule changes.
    pinned_ms: Option<u64>,
}

impl CronState {
    fn kind(&self) -> AgentTimerKind {
        timer_kind(self.recurring, self.is_loop, &self.schedule)
    }

    /// The fire this entry stands for, without recomputing: Claude's exact
    /// time, else a one-shot's pinned one.
    fn known_fire(&self) -> Option<u64> {
        self.exact_ms.or(self.pinned_ms.filter(|_| !self.recurring))
    }
}

/// A background task's details and when herdr first saw it.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct TaskState {
    pub(crate) kind: Option<String>,
    pub(crate) description: Option<String>,
    pub(crate) command: Option<String>,
    pub(crate) since_ms: u64,
}

/// An agent's schedules and wait details (see the module docs).
#[derive(Debug, Clone, Default)]
pub(crate) struct AgentTimers {
    crons: Vec<CronState>,
    wakes: Vec<PendingWake>,
    tasks: HashMap<String, TaskState>,
    /// Bumped by every change, a clear included (the app's push follows the
    /// sum over terminals).
    generation: u64,
    /// Counts (kept by the terminal on every change) and the soonest fire
    /// (`refresh`).
    pub(crate) summary: AgentTimersSummary,
}

impl AgentTimers {
    pub(crate) fn generation(&self) -> u64 {
        self.generation
    }

    pub(crate) fn touch(&mut self) {
        self.generation = self.generation.wrapping_add(1);
    }

    /// Whether any cron or pending wake is listed.
    pub(crate) fn has_schedules(&self) -> bool {
        !self.crons.is_empty() || !self.wakes.is_empty()
    }

    /// Forget everything (the agent went away, a new session, a suspend).
    /// Returns whether anything was there.
    pub(crate) fn clear(&mut self) -> bool {
        if self.crons.is_empty() && self.wakes.is_empty() && self.tasks.is_empty() {
            return false;
        }
        self.crons.clear();
        self.wakes.clear();
        self.tasks.clear();
        self.summary = AgentTimersSummary::default();
        self.touch();
        true
    }

    /// Forget the schedules only (a new conversation has none of the old
    /// one's crons); the task details stay with the task set. Returns
    /// whether any was there.
    pub(crate) fn clear_schedules(&mut self) -> bool {
        if self.crons.is_empty() && self.wakes.is_empty() {
            return false;
        }
        self.crons.clear();
        self.wakes.clear();
        self.summary.next_fire_at_ms = None;
        self.summary.next_fire_approx = false;
        self.touch();
        true
    }

    /// The session crons a Stop or SubagentStop listed: the whole list.
    /// Exact times, Claude's schedules and reasons carry over by id; a
    /// pending wake matches the `loop` one-shot with its prompt at its
    /// local minute (`offset_secs`: the local UTC offset), and pending
    /// wakes no entry matched are dropped (the list is authoritative).
    pub(crate) fn replace_crons(
        &mut self,
        reports: &[SessionCronReport],
        offset_secs: i64,
    ) -> bool {
        let mut next: Vec<CronState> = Vec::new();
        for report in reports.iter().take(TIMER_LIMIT) {
            let Some(id) = valid_id(&report.id) else {
                continue;
            };
            if next.iter().any(|cron| cron.id == id) {
                continue;
            }
            let previous = self.crons.iter().find(|cron| cron.id == id);
            let schedule = clean_text(&report.schedule, SCHEDULE_MAX_CHARS).unwrap_or_default();
            let same_schedule = previous.is_some_and(|cron| cron.schedule == schedule);
            let mut entry = CronState {
                id: id.to_owned(),
                recurring: report.recurring,
                is_loop: report.is_loop,
                prompt: report
                    .prompt
                    .as_deref()
                    .and_then(|prompt| clean_text(prompt, PROMPT_MAX_CHARS)),
                human: previous.and_then(|cron| cron.human.clone()),
                exact_ms: previous.and_then(|cron| cron.exact_ms),
                reason: previous.and_then(|cron| cron.reason.clone()),
                next: previous.and_then(|cron| cron.next),
                expr: CronExpr::parse(&schedule),
                pinned_ms: previous
                    .filter(|_| same_schedule)
                    .and_then(|cron| cron.pinned_ms),
                schedule,
            };
            if !entry.recurring && entry.reason.is_none() {
                if let Some(index) = self
                    .wakes
                    .iter()
                    .position(|wake| wake_matches_schedule(wake, &entry, offset_secs))
                {
                    let wake = self.wakes.remove(index);
                    entry.exact_ms = Some(wake.at_ms);
                    entry.reason = wake.reason;
                }
            }
            next.push(entry);
        }
        let changed = next != self.crons || !self.wakes.is_empty();
        self.crons = next;
        self.wakes.clear();
        if changed {
            self.touch();
        }
        changed
    }

    /// CronCreate: add or update the job with its exact time.
    pub(crate) fn job_created(&mut self, job: &TimerJobReport) -> bool {
        let index = self
            .crons
            .iter()
            .position(|cron| valid_id(&job.id) == Some(cron.id.as_str()));
        let Some(entry) = job_state(job, index.map(|index| &self.crons[index])) else {
            return false;
        };
        match index {
            Some(index) if self.crons[index] == entry => return false,
            Some(index) => self.crons[index] = entry,
            None if self.crons.len() < TIMER_LIMIT => self.crons.push(entry),
            None => return false,
        }
        self.touch();
        true
    }

    /// CronList: every job, replacing the list; reasons carry over by id,
    /// and a pending wake whose time and prompt match a one-shot names it.
    pub(crate) fn jobs_listed(&mut self, jobs: &[TimerJobReport]) -> bool {
        let mut next: Vec<CronState> = Vec::new();
        let wakes_before = self.wakes.len();
        for job in jobs.iter().take(TIMER_LIMIT) {
            let previous = self.crons.iter().find(|cron| cron.id == job.id);
            let Some(mut entry) = job_state(job, previous) else {
                continue;
            };
            if next.iter().any(|cron| cron.id == entry.id) {
                continue;
            }
            if !entry.recurring && entry.reason.is_none() {
                if let Some(index) = self.wakes.iter().position(|wake| {
                    Some(wake.at_ms) == entry.exact_ms && prompts_match(&wake.prompt, &entry.prompt)
                }) {
                    let wake = self.wakes.remove(index);
                    entry.reason = wake.reason;
                }
            }
            next.push(entry);
        }
        let changed = next != self.crons || self.wakes.len() != wakes_before;
        self.crons = next;
        if changed {
            self.touch();
        }
        changed
    }

    /// CronDelete: the job is gone.
    pub(crate) fn job_deleted(&mut self, id: &str) -> bool {
        let before = self.crons.len();
        self.crons.retain(|cron| cron.id != id);
        let changed = self.crons.len() != before;
        if changed {
            self.touch();
        }
        changed
    }

    /// ScheduleWakeup: a one-shot whose cron id is not known yet. A
    /// self-paced loop's earlier one-shot (or pending wake) for the same
    /// prompt whose time passed (`now_ms`) has fired: it goes.
    pub(crate) fn wake_scheduled(&mut self, wake: &TimerWakeReport, now_ms: u64) -> bool {
        let pending = PendingWake {
            at_ms: wake.scheduled_for_ms,
            prompt: wake
                .prompt
                .as_deref()
                .and_then(|prompt| clean_text(prompt, PROMPT_MAX_CHARS)),
            reason: wake
                .reason
                .as_deref()
                .and_then(|reason| clean_text(reason, PROMPT_MAX_CHARS)),
        };
        let crons_before = self.crons.len();
        let wakes_before = self.wakes.len();
        // Only the same loop's: both prompts known and equal (another
        // loop's overdue one-shot is its own pending work).
        self.crons.retain(|cron| {
            cron.recurring
                || !same_prompt(&cron.prompt, &pending.prompt)
                || cron
                    .known_fire()
                    .is_none_or(|at| at > now_ms || at == pending.at_ms)
        });
        self.wakes.retain(|earlier| {
            earlier.at_ms > now_ms
                || earlier.at_ms == pending.at_ms
                || !same_prompt(&earlier.prompt, &pending.prompt)
        });
        let dropped = self.crons.len() != crons_before || self.wakes.len() != wakes_before;
        // A cron already listed for it (a CronList ran first) takes it.
        if let Some(cron) = self.crons.iter_mut().find(|cron| {
            !cron.recurring
                && cron.exact_ms == Some(pending.at_ms)
                && prompts_match(&cron.prompt, &pending.prompt)
        }) {
            if cron.reason == pending.reason {
                if dropped {
                    self.touch();
                }
                return dropped;
            }
            cron.reason = pending.reason;
            self.touch();
            return true;
        }
        if self.wakes.contains(&pending) {
            if dropped {
                self.touch();
            }
            return dropped;
        }
        if self.wakes.len() >= WAKE_LIMIT {
            self.wakes.remove(0);
        }
        self.wakes.push(pending);
        self.touch();
        true
    }

    /// The background task set was replaced with `ids` (`cron:` ids are
    /// crons, not waits): details of tasks that ended go, new ones are
    /// stamped `now_ms`.
    pub(crate) fn sync_task_ids<'a>(
        &mut self,
        ids: impl IntoIterator<Item = &'a String>,
        now_ms: u64,
    ) -> bool {
        let mut next: HashMap<String, TaskState> = HashMap::new();
        for id in ids {
            if id.starts_with("cron:") {
                continue;
            }
            let state = self.tasks.get(id).cloned().unwrap_or(TaskState {
                since_ms: now_ms,
                ..TaskState::default()
            });
            next.insert(id.clone(), state);
        }
        if next == self.tasks {
            return false;
        }
        self.tasks = next;
        self.touch();
        true
    }

    /// The details of tasks the set lists.
    pub(crate) fn apply_task_details(&mut self, details: &[BackgroundTaskReport]) -> bool {
        let mut changed = false;
        for detail in details.iter().take(TIMER_LIMIT) {
            let Some(state) = self.tasks.get_mut(detail.id.as_str()) else {
                continue;
            };
            let kind = detail.kind.as_deref().and_then(|kind| clean_text(kind, 32));
            let description = detail
                .description
                .as_deref()
                .and_then(|text| clean_text(text, DESCRIPTION_MAX_CHARS));
            let command = detail
                .command
                .as_deref()
                .and_then(|text| clean_text(text, COMMAND_MAX_CHARS));
            if (&state.kind, &state.description, &state.command) != (&kind, &description, &command)
            {
                state.kind = kind;
                state.description = description;
                state.command = command;
                changed = true;
            }
        }
        if changed {
            self.touch();
        }
        changed
    }

    pub(crate) fn task(&self, id: &str) -> Option<&TaskState> {
        self.tasks.get(id)
    }

    /// Loops, crons and wakes listed (pending wakes count as wakes).
    pub(crate) fn kind_counts(&self) -> (u32, u32, u32) {
        let mut counts = (0u32, 0u32, 0u32);
        for cron in &self.crons {
            match cron.kind() {
                AgentTimerKind::Loop => counts.0 += 1,
                AgentTimerKind::Cron => counts.1 += 1,
                AgentTimerKind::Wake | AgentTimerKind::Unknown => counts.2 += 1,
            }
        }
        counts.2 += u32::try_from(self.wakes.len()).unwrap_or(u32::MAX);
        counts
    }

    /// Recompute every entry's next fire at `now_ms` (`offset_secs`: the
    /// local UTC offset) and the soonest one (the soonest ahead; a due one
    /// only when none lies ahead). Returns the soonest fire ahead (the next
    /// time a refresh changes something) and whether anything published
    /// changed.
    pub(crate) fn refresh(&mut self, now_ms: u64, offset_secs: i64) -> (Option<u64>, bool) {
        let mut changed = false;
        let mut fires: Vec<Fire> = Vec::new();
        for cron in &mut self.crons {
            let next = next_fire(cron, now_ms, offset_secs);
            if !cron.recurring && cron.exact_ms.is_none() && cron.pinned_ms.is_none() {
                cron.pinned_ms = next.map(|fire| fire.at_ms);
            }
            changed |= cron.next != next;
            cron.next = next;
            fires.extend(next);
        }
        fires.extend(self.wakes.iter().map(|wake| Fire {
            at_ms: wake.at_ms,
            approx: false,
        }));
        let ahead = fires
            .iter()
            .filter(|fire| fire.at_ms > now_ms)
            .min_by_key(|fire| fire.at_ms)
            .copied();
        let soonest = ahead.or_else(|| fires.iter().min_by_key(|fire| fire.at_ms).copied());
        let next_fire_at_ms = soonest.map(|fire| fire.at_ms);
        let next_fire_approx = soonest.is_some_and(|fire| fire.approx);
        changed |= (self.summary.next_fire_at_ms, self.summary.next_fire_approx)
            != (next_fire_at_ms, next_fire_approx);
        self.summary.next_fire_at_ms = next_fire_at_ms;
        self.summary.next_fire_approx = next_fire_approx;
        (ahead.map(|fire| fire.at_ms), changed)
    }

    /// The schedules, soonest first (entries without a time last), from
    /// the cache `refresh` filled.
    pub(crate) fn crons_view(&self) -> Vec<AgentTimerCron> {
        let mut view: Vec<AgentTimerCron> = self
            .crons
            .iter()
            .map(|cron| AgentTimerCron {
                id: Some(cron.id.clone()),
                kind: cron.kind(),
                schedule: cron.schedule.clone(),
                human: cron
                    .human
                    .clone()
                    .or_else(|| human_schedule(&cron.schedule, cron.recurring)),
                next_fire_at_ms: cron.next.map(|fire| fire.at_ms),
                approx: cron.next.is_some_and(|fire| fire.approx),
                prompt: cron.prompt.clone(),
                reason: cron.reason.clone(),
            })
            .chain(self.wakes.iter().map(|wake| AgentTimerCron {
                id: None,
                kind: AgentTimerKind::Wake,
                schedule: String::new(),
                human: None,
                next_fire_at_ms: Some(wake.at_ms),
                approx: false,
                prompt: wake.prompt.clone(),
                reason: wake.reason.clone(),
            }))
            .collect();
        view.sort_by_key(|cron| (cron.next_fire_at_ms.is_none(), cron.next_fire_at_ms));
        view
    }
}

fn valid_id(id: &str) -> Option<&str> {
    let id = id.trim();
    (!id.is_empty() && id.len() <= ID_MAX_LEN).then_some(id)
}

/// Both prompts known and equal.
fn same_prompt(left: &Option<String>, right: &Option<String>) -> bool {
    left.is_some() && left == right
}

fn prompts_match(left: &Option<String>, right: &Option<String>) -> bool {
    match (left, right) {
        (Some(left), Some(right)) => left == right,
        _ => true,
    }
}

/// A CronCreate / CronList job as a cron entry (`previous`: the entry with
/// its id, whose reason carries over).
fn job_state(job: &TimerJobReport, previous: Option<&CronState>) -> Option<CronState> {
    let id = valid_id(&job.id)?;
    let schedule = job
        .cron
        .as_deref()
        .and_then(|cron| clean_text(cron, SCHEDULE_MAX_CHARS))
        .or_else(|| previous.map(|cron| cron.schedule.clone()))
        .unwrap_or_default();
    // A one-shot reported again with its schedule unchanged and no new
    // exact time keeps the time it had (Claude's, or the pinned first
    // computed fire): otherwise a due job would jump to tomorrow.
    let unchanged_one_shot = previous
        .filter(|cron| !job.recurring && !cron.recurring && cron.schedule == schedule)
        .filter(|_| job.next_fire_at_ms.is_none());
    Some(CronState {
        id: id.to_owned(),
        expr: CronExpr::parse(&schedule),
        pinned_ms: unchanged_one_shot.and_then(|cron| cron.pinned_ms),
        schedule,
        recurring: job.recurring,
        is_loop: previous.is_some_and(|cron| cron.is_loop),
        prompt: job
            .prompt
            .as_deref()
            .and_then(|prompt| clean_text(prompt, PROMPT_MAX_CHARS))
            .or_else(|| previous.and_then(|cron| cron.prompt.clone())),
        human: job
            .human
            .as_deref()
            .and_then(|human| clean_text(human, SCHEDULE_MAX_CHARS))
            .or_else(|| previous.and_then(|cron| cron.human.clone())),
        exact_ms: job
            .next_fire_at_ms
            .or_else(|| unchanged_one_shot.and_then(|cron| cron.exact_ms)),
        reason: previous.and_then(|cron| cron.reason.clone()),
        next: previous.and_then(|cron| cron.next),
    })
}

/// Whether a pending wake is the one-shot `entry` (same prompt when both
/// have one, the expression's minute and hour within a minute of the
/// wake's local time).
fn wake_matches_schedule(wake: &PendingWake, entry: &CronState, offset_secs: i64) -> bool {
    if !prompts_match(&wake.prompt, &entry.prompt) {
        return false;
    }
    let mut fields = entry.schedule.split_whitespace();
    let (Some(minute), Some(hour)) = (fields.next(), fields.next()) else {
        return false;
    };
    let (Ok(minute), Ok(hour)) = (minute.parse::<i64>(), hour.parse::<i64>()) else {
        return false;
    };
    let local = (wake.at_ms / 1000) as i64 + offset_secs;
    let minute_of_day = local.rem_euclid(86_400) / 60;
    matches!(
        (minute_of_day - (hour * 60 + minute)).rem_euclid(1440),
        0 | 1 | 1439
    )
}

/// An entry's next fire at `now_ms`: Claude's exact time while it lies
/// ahead (a one-shot keeps it once due: it has not run yet), a one-shot's
/// pinned first computed fire, else computed from the expression
/// (approximate).
fn next_fire(cron: &CronState, now_ms: u64, offset_secs: i64) -> Option<Fire> {
    match cron.exact_ms {
        Some(exact) if exact > now_ms || !cron.recurring => {
            return Some(Fire {
                at_ms: exact,
                approx: false,
            })
        }
        _ => {}
    }
    if let Some(pinned) = cron.pinned_ms.filter(|_| !cron.recurring) {
        return Some(Fire {
            at_ms: pinned,
            approx: true,
        });
    }
    cron.expr?.next_after(now_ms, offset_secs).map(|at| Fire {
        at_ms: at,
        approx: true,
    })
}

/// A recurring job is a loop when Claude flags it or it fires every N
/// minutes or hours (what `/loop` creates); another recurring expression
/// is a cron; a one-shot is a wake.
pub(crate) fn timer_kind(recurring: bool, is_loop: bool, schedule: &str) -> AgentTimerKind {
    if !recurring {
        AgentTimerKind::Wake
    } else if is_loop || interval_of(schedule).is_some() {
        AgentTimerKind::Loop
    } else {
        AgentTimerKind::Cron
    }
}

/// The interval of an every-N-minutes or every-N-hours expression
/// (`*/10 * * * *`, `* * * * *`, `5 */2 * * *`, `5 * * * *`), in minutes.
pub(crate) fn interval_of(schedule: &str) -> Option<u32> {
    let fields: Vec<&str> = schedule.split_whitespace().collect();
    let [minute, hour, "*", "*", "*"] = fields.as_slice() else {
        return None;
    };
    let step = |field: &str| -> Option<u32> {
        if field == "*" {
            return Some(1);
        }
        field.strip_prefix("*/")?.parse().ok().filter(|n| *n > 0)
    };
    if *hour == "*" {
        if let Some(every) = step(minute) {
            return Some(every);
        }
        // `5 * * * *`: hourly.
        return minute.parse::<u32>().ok().filter(|m| *m < 60).map(|_| 60);
    }
    let hours = step(hour)?;
    minute.parse::<u32>().ok().filter(|m| *m < 60)?;
    Some(hours * 60)
}

/// A short readable schedule: `every 30m`, `every 2h`, `hourly at :05`,
/// `daily 09:00`, `weekdays 09:00`, `once at 15:06`; `None` for other
/// expressions.
pub(crate) fn human_schedule(schedule: &str, recurring: bool) -> Option<String> {
    let fields: Vec<&str> = schedule.split_whitespace().collect();
    if fields.len() != 5 {
        return None;
    }
    if recurring {
        if let Some(every) = interval_of(schedule) {
            return Some(if every == 60 && fields[1] == "*" && fields[0] != "*" {
                format!("hourly at :{:0>2}", fields[0])
            } else if every % 60 == 0 {
                format!("every {}h", every / 60)
            } else if every == 1 {
                "every minute".into()
            } else {
                format!("every {every}m")
            });
        }
    }
    let minute: u32 = fields[0].parse().ok().filter(|m| *m < 60)?;
    let hour: u32 = fields[1].parse().ok().filter(|h| *h < 24)?;
    let at = format!("{hour:02}:{minute:02}");
    if !recurring {
        return Some(format!("once at {at}"));
    }
    match (fields[2], fields[3], fields[4]) {
        ("*", "*", "*") => Some(format!("daily {at}")),
        ("*", "*", "1-5") => Some(format!("weekdays {at}")),
        _ => None,
    }
}

/// A parsed five-field cron expression (minute, hour, day of month, month,
/// day of week; numbers, `*`, `?`, ranges, steps, lists, month and day
/// names, Sunday as 0 or 7).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct CronExpr {
    minutes: u64,
    hours: u32,
    days: u32,
    months: u16,
    weekdays: u8,
    days_any: bool,
    weekdays_any: bool,
}

const MONTH_NAMES: [&str; 12] = [
    "jan", "feb", "mar", "apr", "may", "jun", "jul", "aug", "sep", "oct", "nov", "dec",
];
const WEEKDAY_NAMES: [&str; 7] = ["sun", "mon", "tue", "wed", "thu", "fri", "sat"];

impl CronExpr {
    pub(crate) fn parse(text: &str) -> Option<Self> {
        let fields: Vec<&str> = text.split_whitespace().collect();
        let [minute, hour, day, month, weekday] = fields.as_slice() else {
            return None;
        };
        let (minutes, _) = parse_field(minute, 0, 59, &[])?;
        let (hours, _) = parse_field(hour, 0, 23, &[])?;
        let (days, days_any) = parse_field(day, 1, 31, &[])?;
        let (months, _) = parse_field(month, 1, 12, &MONTH_NAMES)?;
        let (weekdays, weekdays_any) = parse_field(weekday, 0, 7, &WEEKDAY_NAMES)?;
        // Sunday is 0 or 7.
        let weekdays = (weekdays | (weekdays >> 7)) & 0x7f;
        Some(Self {
            minutes,
            hours: u32::try_from(hours).ok()?,
            days: u32::try_from(days).ok()?,
            months: u16::try_from(months).ok()?,
            weekdays: u8::try_from(weekdays).ok()?,
            days_any,
            weekdays_any,
        })
    }

    /// Vixie cron's rule: when either day field starts with `*` both masks
    /// apply (`*/2` keeps its step); when both are restricted, either one.
    fn day_matches(&self, date: time::Date) -> bool {
        let day = self.days & (1 << date.day()) != 0;
        let weekday = self.weekdays & (1 << date.weekday().number_days_from_sunday()) != 0;
        if self.days_any || self.weekdays_any {
            day && weekday
        } else {
            day || weekday
        }
    }

    /// The first fire strictly after `after_ms` (the next whole minute on),
    /// in local time `offset_secs` ahead of UTC; `None` past five years.
    pub(crate) fn next_after(&self, after_ms: u64, offset_secs: i64) -> Option<u64> {
        let local_secs = i64::try_from(after_ms / 1000).ok()? + offset_secs;
        let start = time::OffsetDateTime::from_unix_timestamp((local_secs / 60 + 1) * 60).ok()?;
        let mut date = start.date();
        let (mut first_hour, mut first_minute) = (u32::from(start.hour()), start.minute());
        for _ in 0..(366 * 5) {
            if self.months & (1 << u8::from(date.month())) != 0 && self.day_matches(date) {
                for hour in first_hour..24 {
                    if self.hours & (1 << hour) == 0 {
                        continue;
                    }
                    let from = if hour == first_hour { first_minute } else { 0 };
                    if let Some(minute) =
                        (from..60).find(|minute| self.minutes & (1 << minute) != 0)
                    {
                        let at = date
                            .with_hms(u8::try_from(hour).ok()?, minute, 0)
                            .ok()?
                            .assume_utc()
                            .unix_timestamp()
                            - offset_secs;
                        return u64::try_from(at).ok().map(|secs| secs * 1000);
                    }
                }
            }
            date = date.next_day()?;
            first_hour = 0;
            first_minute = 0;
        }
        None
    }
}

/// One field's bit mask (bit n = value n) and whether it starts with `*`
/// or is `?` (cron's "any" for the day fields).
fn parse_field(text: &str, min: u32, max: u32, names: &[&str]) -> Option<(u64, bool)> {
    let any = text.starts_with('*') || text == "?";
    let mut mask = 0u64;
    for item in text.split(',') {
        let (range, step) = match item.split_once('/') {
            Some((range, step)) => (range, step.parse::<u32>().ok().filter(|n| *n > 0)?),
            None => (item, 1),
        };
        let value = |text: &str| -> Option<u32> {
            if let Ok(number) = text.parse::<u32>() {
                return Some(number);
            }
            let lower = text.to_ascii_lowercase();
            let index = names.iter().position(|name| *name == lower)?;
            // Month names count from 1, weekday names from 0.
            u32::try_from(index).ok().map(|index| index + min)
        };
        let (from, to) = match range {
            "*" | "?" => (min, max),
            _ => match range.split_once('-') {
                Some((from, to)) => (value(from)?, value(to)?),
                // `5/15`: from 5 to the end.
                None if item.contains('/') => (value(range)?, max),
                None => {
                    let single = value(range)?;
                    (single, single)
                }
            },
        };
        if from < min || to > max || from > to {
            return None;
        }
        let mut current = from;
        while current <= to {
            mask |= 1 << current;
            let Some(after) = current.checked_add(step) else {
                break;
            };
            current = after;
        }
    }
    Some((mask, any))
}

/// The local UTC offset now, in whole minutes (as seconds; the
/// coordinator's helper).
pub(crate) fn local_offset_secs() -> i64 {
    crate::coordinator::watch::local_offset_s()
}

/// Unix milliseconds now.
pub(crate) fn unix_now_ms() -> u64 {
    crate::codex_sessions::now_unix_ms()
}

/// A span for text output: `<1m`, `12m`, `1h13`, `2d3h`.
fn span_text(ms: u64) -> String {
    let minutes = ms / 60_000;
    match minutes {
        0 => "<1m".into(),
        1..=59 => format!("{minutes}m"),
        60..=1439 => format!("{}h{:02}", minutes / 60, minutes % 60),
        _ => format!("{}d{}h", minutes / 1440, (minutes % 1440) / 60),
    }
}

/// `HH:MM` of Unix milliseconds at a local offset.
fn clock_text(unix_ms: u64, offset_secs: i64) -> String {
    let minutes = ((unix_ms / 1000) as i64 + offset_secs).rem_euclid(86_400) / 60;
    format!("{:02}:{:02}", minutes / 60, minutes % 60)
}

/// The note the text adds when a time is approximate.
pub(crate) const APPROX_NOTE: &str =
    "~ = approximate: computed from the cron expression (Claude jitters recurring jobs by a few minutes)";

/// `agents.timers` as plain text (`herdr agent timers`, the herdr_agents
/// `agents_timers` tool): agents soonest fire first (waits only after),
/// each a header line (`tab label · group (pane id)`, the agent name when
/// it differs) and one line per schedule (kind, next time: `14:05`, `~14:05`
/// when computed, `due` once passed; `in 3m`, the schedule, what it runs)
/// and per wait (kind, since when and for how long, what). Times are
/// `now_ms`'s machine's local time (`offset_secs`); a line explains `~`
/// when one shows.
pub(crate) fn timers_text_lines(
    agents: &[crate::api::schema::AgentTimersInfo],
    now_ms: u64,
    offset_secs: i64,
) -> Vec<String> {
    let mut order: Vec<&crate::api::schema::AgentTimersInfo> = agents.iter().collect();
    order.sort_by_key(|agent| {
        let next = agent
            .schedules
            .iter()
            .filter_map(|cron| cron.next_fire_at_ms)
            .min();
        (next.is_none(), next)
    });
    let mut lines = Vec::new();
    let mut approx = false;
    for agent in order {
        let label = agent
            .tab_label
            .as_deref()
            .or(agent.name.as_deref())
            .unwrap_or(agent.pane_id.as_str());
        let mut header = label.to_owned();
        if let Some(group) = agent.group_label.as_deref().filter(|g| !g.is_empty()) {
            header.push_str(" \u{00B7} ");
            header.push_str(group);
        }
        if let Some(name) = agent.name.as_deref().filter(|name| *name != label) {
            header.push_str(&format!(" \u{2014} {name}"));
        }
        header.push_str(&format!(" ({})", agent.pane_id));
        lines.push(header);
        if agent.schedules.is_empty() && agent.waits.is_empty() {
            lines.push("  no schedules or waits".into());
        }
        for cron in &agent.schedules {
            let (glyph, kind) = match cron.kind {
                AgentTimerKind::Loop => ("\u{27F3}", "loop"),
                AgentTimerKind::Cron => ("\u{2731}", "cron"),
                AgentTimerKind::Wake | AgentTimerKind::Unknown => ("\u{29D6}", "wake"),
            };
            let (time, rel) = match cron.next_fire_at_ms {
                Some(at) if at <= now_ms => ("due".to_owned(), String::new()),
                Some(at) => {
                    approx |= cron.approx;
                    (
                        format!(
                            "{}{}",
                            if cron.approx { "~" } else { "" },
                            clock_text(at, offset_secs)
                        ),
                        format!("in {}", span_text(at - now_ms)),
                    )
                }
                None => ("?".to_owned(), String::new()),
            };
            let schedule = cron
                .human
                .clone()
                .or_else(|| human_schedule(&cron.schedule, cron.kind != AgentTimerKind::Wake))
                .or_else(|| (!cron.schedule.is_empty()).then(|| cron.schedule.clone()))
                .unwrap_or_default();
            let what = cron
                .reason
                .as_deref()
                .or(cron.prompt.as_deref())
                .and_then(|text| clean_text(text, 80))
                .unwrap_or_default();
            let mut line = format!("  {glyph} {kind}  {time:>6}  {rel:<8}");
            for part in [schedule, what] {
                if !part.is_empty() {
                    line.push_str("  ");
                    line.push_str(&part);
                }
            }
            lines.push(line.trim_end().to_owned());
        }
        for wait in &agent.waits {
            let glyph = if wait.kind == "subagent" {
                "\u{26AD}"
            } else {
                "\u{22EF}"
            };
            let mut what = wait
                .description
                .clone()
                .or_else(|| wait.command.clone())
                .unwrap_or_else(|| wait.id.clone());
            if let Some(command) = wait.command.as_deref() {
                if wait
                    .description
                    .as_deref()
                    .is_some_and(|text| text != command)
                {
                    what.push_str(" \u{00B7} ");
                    what.push_str(command);
                }
            }
            let since = if wait.since_ms > 0 {
                format!(
                    "since {} ({})",
                    clock_text(wait.since_ms, offset_secs),
                    span_text(now_ms.saturating_sub(wait.since_ms))
                )
            } else {
                "since ?".into()
            };
            lines.push(format!(
                "  {glyph} {:<8} {since}  {}",
                wait.kind,
                clean_text(&what, 120).unwrap_or_default()
            ));
        }
    }
    if approx {
        lines.push(APPROX_NOTE.into());
    }
    lines
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 2026-12-13 13:52:00 UTC.
    const NOW: u64 = 1_797_169_920_000;

    fn at(hour: u8, minute: u8, offset: i64) -> u64 {
        let date = time::Date::from_calendar_date(2026, time::Month::December, 13).unwrap();
        let local = date
            .with_hms(hour, minute, 0)
            .unwrap()
            .assume_utc()
            .unix_timestamp();
        u64::try_from(local - offset).unwrap() * 1000
    }

    #[test]
    fn next_fires_follow_the_expression_in_local_time() {
        let utc = 0;
        let next = |expr: &str, offset: i64| CronExpr::parse(expr).unwrap().next_after(NOW, offset);
        assert_eq!(next("*/30 * * * *", utc), Some(at(14, 0, utc)));
        assert_eq!(next("*/10 * * * *", utc), Some(at(14, 0, utc)));
        assert_eq!(next("* * * * *", utc), Some(at(13, 53, utc)));
        assert_eq!(next("5 * * * *", utc), Some(at(14, 5, utc)));
        // Istanbul (UTC+3): 13:52 UTC is 16:52 local.
        let ist = 3 * 3600;
        assert_eq!(next("0 9 * * *", ist), Some(at(9, 0, ist) + 86_400_000));
        assert_eq!(next("6 17 * * *", ist), Some(at(17, 6, ist)));
        // Weekdays: 2026-12-13 is a Sunday, so Monday 09:00.
        assert_eq!(next("0 9 * * 1-5", utc), Some(at(9, 0, utc) + 86_400_000));
        assert_eq!(
            next("0 9 * * MON-FRI", utc),
            Some(at(9, 0, utc) + 86_400_000)
        );
        assert_eq!(next("0 9 * * 7", utc), Some(at(9, 0, utc) + 7 * 86_400_000));
        // Day of month or weekday when both are set.
        assert_eq!(next("0 0 14 * 3", utc), Some(at(0, 0, utc) + 86_400_000));
        assert_eq!(next("0 12 1 jan *", utc).map(|ms| ms > NOW), Some(true));
        // Steps from a start, lists.
        assert_eq!(next("5/20 * * * *", utc), Some(at(14, 5, utc)));
        assert_eq!(next("15,45 13,14 * * *", utc), Some(at(14, 15, utc)));
        // Never: 30 February.
        assert_eq!(next("0 0 30 2 *", utc), None);
        for bad in [
            "",
            "* * * *",
            "60 * * * *",
            "* 24 * * *",
            "*/0 * * * *",
            "a b c d e",
        ] {
            assert!(CronExpr::parse(bad).is_none(), "{bad}");
        }
    }

    #[test]
    fn kinds_and_human_schedules() {
        assert_eq!(
            timer_kind(true, false, "*/10 * * * *"),
            AgentTimerKind::Loop
        );
        assert_eq!(timer_kind(true, false, "0 */2 * * *"), AgentTimerKind::Loop);
        assert_eq!(timer_kind(true, true, "0 9 * * 1-5"), AgentTimerKind::Loop);
        assert_eq!(timer_kind(true, false, "0 9 * * 1-5"), AgentTimerKind::Cron);
        assert_eq!(timer_kind(false, true, "6 15 * * *"), AgentTimerKind::Wake);
        assert_eq!(timer_kind(false, false, "15 4 * * *"), AgentTimerKind::Wake);
        let human = |expr: &str, recurring| human_schedule(expr, recurring);
        assert_eq!(human("*/30 * * * *", true).as_deref(), Some("every 30m"));
        assert_eq!(human("* * * * *", true).as_deref(), Some("every minute"));
        assert_eq!(human("0 */2 * * *", true).as_deref(), Some("every 2h"));
        assert_eq!(human("5 * * * *", true).as_deref(), Some("hourly at :05"));
        assert_eq!(human("0 9 * * *", true).as_deref(), Some("daily 09:00"));
        assert_eq!(
            human("0 9 * * 1-5", true).as_deref(),
            Some("weekdays 09:00")
        );
        assert_eq!(human("6 15 * * *", false).as_deref(), Some("once at 15:06"));
        assert_eq!(human("0 9 1 * *", true), None);
    }

    #[test]
    fn text_is_one_line_and_capped() {
        assert_eq!(clean_text("  a\n\tb  c ", 10).as_deref(), Some("a b c"));
        assert_eq!(clean_text("abcdef", 3).as_deref(), Some("abc"));
        assert_eq!(
            clean_text("ab cd", 3).as_deref(),
            Some("ab"),
            "no trailing space"
        );
        assert_eq!(
            clean_text("a\u{202E}b\u{0007}c\u{2066}", 10).as_deref(),
            Some("ab c"),
            "bidi controls go, other controls are spaces"
        );
        assert_eq!(clean_text(" \n ", 3), None);
    }

    fn cron(
        id: &str,
        schedule: &str,
        recurring: bool,
        prompt: &str,
        is_loop: bool,
    ) -> SessionCronReport {
        SessionCronReport {
            id: id.into(),
            schedule: schedule.into(),
            recurring,
            prompt: Some(prompt.into()),
            is_loop,
        }
    }

    fn job(id: &str, cron: &str, recurring: bool, prompt: &str, next: u64) -> TimerJobReport {
        TimerJobReport {
            id: id.into(),
            cron: Some(cron.into()),
            human: Some("Every 30 minutes".into()),
            prompt: Some(prompt.into()),
            recurring,
            next_fire_at_ms: Some(next),
        }
    }

    // Captured from Claude Code 2.1.346 (times moved to NOW): CronCreate,
    // a one-shot CronCreate, ScheduleWakeup, CronList, CronDelete, then the
    // Stop's session_crons.
    #[test]
    fn a_captured_session_keeps_exact_times_and_matches_the_wake() {
        let offset = 3 * 3600;
        let mut timers = AgentTimers::default();
        let exact = NOW + 8 * 60_000 + 11_699;
        assert!(timers.job_created(&job(
            "ca70578d",
            "*/30 * * * *",
            true,
            "check build status",
            exact
        )));
        assert!(timers.job_created(&job(
            "c8b22cb0",
            "15 4 * * *",
            false,
            "one shot nightly sweep",
            at(4, 15, offset) + 86_400_000
        )));
        let wake_at = at(17, 6, offset);
        assert!(timers.wake_scheduled(
            &TimerWakeReport {
                scheduled_for_ms: wake_at,
                prompt: Some("look at lane R".into()),
                reason: Some("check lane R merge".into()),
            },
            NOW
        ));
        assert_eq!(timers.kind_counts(), (1, 0, 2));
        assert!(timers.job_deleted("c8b22cb0"));
        assert!(!timers.job_deleted("c8b22cb0"));
        // The Stop lists the wake's cron with its id.
        assert!(timers.replace_crons(
            &[
                cron(
                    "ca70578d",
                    "*/30 * * * *",
                    true,
                    "check build status",
                    false
                ),
                cron("9d6441d2", "6 17 * * *", false, "look at lane R", true),
            ],
            offset,
        ));
        assert_eq!(timers.kind_counts(), (1, 0, 1));
        let (ahead, _) = timers.refresh(NOW, offset);
        assert_eq!(ahead, Some(exact));
        let view = timers.crons_view();
        assert_eq!(view[0].id.as_deref(), Some("ca70578d"));
        assert_eq!(view[0].next_fire_at_ms, Some(exact));
        assert!(!view[0].approx);
        assert_eq!(view[0].human.as_deref(), Some("Every 30 minutes"));
        assert_eq!(view[1].id.as_deref(), Some("9d6441d2"));
        assert_eq!(view[1].kind, AgentTimerKind::Wake);
        assert_eq!(view[1].reason.as_deref(), Some("check lane R merge"));
        assert_eq!(view[1].next_fire_at_ms, Some(wake_at));
        assert_eq!(timers.summary.next_fire_at_ms, Some(exact));
        // After the first fire the recurring time is computed (approximate);
        // the due one-shot keeps its time.
        let later = wake_at + 60_000;
        timers.refresh(later, offset);
        let view = timers.crons_view();
        let recurring = view
            .iter()
            .find(|c| c.id.as_deref() == Some("ca70578d"))
            .unwrap();
        assert!(recurring.approx);
        assert!(recurring.next_fire_at_ms.unwrap() > later);
        let wake = view
            .iter()
            .find(|c| c.kind == AgentTimerKind::Wake)
            .unwrap();
        assert_eq!(wake.next_fire_at_ms, Some(wake_at));
        // The next Stop no longer lists the wake: gone.
        timers.replace_crons(
            &[cron(
                "ca70578d",
                "*/30 * * * *",
                true,
                "check build status",
                false,
            )],
            offset,
        );
        assert_eq!(timers.kind_counts(), (1, 0, 0));
        assert!(timers.clear());
        assert!(!timers.clear());
    }

    #[test]
    fn a_list_names_a_pending_wake_by_its_exact_time() {
        let mut timers = AgentTimers::default();
        let wake_at = NOW + 20 * 60_000;
        timers.wake_scheduled(
            &TimerWakeReport {
                scheduled_for_ms: wake_at,
                prompt: Some("p".into()),
                reason: Some("r".into()),
            },
            NOW,
        );
        // A repeat is not a second wake.
        assert!(!timers.wake_scheduled(
            &TimerWakeReport {
                scheduled_for_ms: wake_at,
                prompt: Some("p".into()),
                reason: Some("r".into()),
            },
            NOW
        ));
        timers.jobs_listed(&[TimerJobReport {
            id: "w1".into(),
            cron: Some("12 14 * * *".into()),
            human: None,
            prompt: Some("p".into()),
            recurring: false,
            next_fire_at_ms: Some(wake_at),
        }]);
        timers.refresh(NOW, 0);
        let view = timers.crons_view();
        assert_eq!(view.len(), 1);
        assert_eq!(view[0].reason.as_deref(), Some("r"));
        assert_eq!(view[0].id.as_deref(), Some("w1"));
    }

    #[test]
    fn the_text_lists_agents_soonest_first_with_times_schedules_and_waits() {
        use crate::api::schema::{AgentTimerCron, AgentTimerWait, AgentTimersInfo};
        let info =
            |pane: &str, crons: Vec<AgentTimerCron>, waits: Vec<AgentTimerWait>| AgentTimersInfo {
                pane_id: pane.into(),
                tab_id: "w1:t1".into(),
                workspace_id: "w1".into(),
                name: Some("kr-lead".into()),
                tab_label: Some("kr-lead".into()),
                group_label: Some("Kingdom Road".into()),
                schedules: crons,
                waits,
            };
        let cron = |kind, schedule: &str, at: Option<u64>, approx, prompt: &str| AgentTimerCron {
            id: Some("c".into()),
            kind,
            schedule: schedule.into(),
            human: None,
            next_fire_at_ms: at,
            approx,
            prompt: Some(prompt.into()),
            reason: None,
        };
        let agents = vec![
            info(
                "w1:p2",
                Vec::new(),
                vec![AgentTimerWait {
                    id: "s1".into(),
                    kind: "shell".into(),
                    description: Some("run lane tests".into()),
                    command: Some("cargo nextest run lane_r".into()),
                    since_ms: NOW - 12 * 60_000,
                }],
            ),
            info(
                "w1:p1",
                vec![
                    cron(
                        AgentTimerKind::Loop,
                        "*/30 * * * *",
                        Some(NOW + 23 * 60_000),
                        true,
                        "roll up lane reports",
                    ),
                    cron(
                        AgentTimerKind::Wake,
                        "",
                        Some(NOW - 60_000),
                        false,
                        "check lane R merge",
                    ),
                ],
                Vec::new(),
            ),
        ];
        let lines = timers_text_lines(&agents, NOW, 0);
        assert_eq!(lines[0], "kr-lead \u{00B7} Kingdom Road (w1:p1)");
        assert_eq!(
            lines[1],
            "  \u{27F3} loop  ~14:15  in 23m    every 30m  roll up lane reports"
        );
        assert_eq!(
            lines[2],
            "  \u{29D6} wake     due            check lane R merge"
        );
        assert_eq!(lines[3], "kr-lead \u{00B7} Kingdom Road (w1:p2)");
        assert_eq!(
            lines[4],
            "  \u{22EF} shell    since 13:40 (12m)  run lane tests \u{00B7} cargo nextest run lane_r"
        );
        assert_eq!(lines[5], APPROX_NOTE);
        assert_eq!(span_text(73 * 60_000), "1h13");
        assert_eq!(span_text(3 * 86_400_000 + 3_600_000), "3d1h");
    }

    // Audit: an oversized step parses without overflow; a `*` day field
    // keeps its mask (`*/2`), and both restricted day fields match either.
    #[test]
    fn steps_never_overflow_and_star_day_fields_keep_their_step() {
        let expr = CronExpr::parse("1/4294967295 * * * *").expect("parses");
        assert_eq!(expr.next_after(NOW, 0), Some(at(14, 1, 0)));
        // 2026-12-13 is odd: `*/2` days are 1, 3, …, so the 13th matches,
        // the 14th does not.
        let every_other = CronExpr::parse("0 9 */2 * *").unwrap();
        assert_eq!(
            every_other.next_after(NOW, 0),
            Some(at(9, 0, 0) + 2 * 86_400_000)
        );
        let odd_monday = CronExpr::parse("0 9 */2 * 1").unwrap();
        // Both masks: an odd day that is a Monday (the 21st).
        assert_eq!(
            odd_monday.next_after(NOW, 0),
            Some(at(9, 0, 0) + 8 * 86_400_000)
        );
    }

    // Audit: a one-shot known only from session_crons keeps its first
    // computed fire and shows due once it passed; a new schedule re-pins.
    #[test]
    fn a_one_shot_without_an_exact_time_stays_due_until_it_goes() {
        let mut timers = AgentTimers::default();
        timers.replace_crons(&[cron("w1", "0 14 * * *", false, "p", true)], 0);
        timers.refresh(NOW, 0);
        let first = timers.crons_view()[0].next_fire_at_ms.unwrap();
        assert_eq!(first, at(14, 0, 0));
        let later = first + 5 * 60_000;
        timers.refresh(later, 0);
        let view = timers.crons_view();
        assert_eq!(view[0].next_fire_at_ms, Some(first), "due, not tomorrow");
        assert!(view[0].approx);
        // The same list again keeps the pin; a changed schedule re-pins.
        timers.replace_crons(&[cron("w1", "0 14 * * *", false, "p", true)], 0);
        timers.refresh(later, 0);
        assert_eq!(timers.crons_view()[0].next_fire_at_ms, Some(first));
        timers.replace_crons(&[cron("w1", "30 15 * * *", false, "p", true)], 0);
        timers.refresh(later, 0);
        assert_eq!(timers.crons_view()[0].next_fire_at_ms, Some(at(15, 30, 0)));
    }

    // Audit: a self-paced loop's next iteration: the fired one-shot goes
    // when the new wake arrives, and the soonest fire ahead wins over a
    // due one.
    #[test]
    fn a_loops_next_wake_replaces_the_fired_one_shot() {
        let mut timers = AgentTimers::default();
        let first = NOW - 60_000;
        timers.wake_scheduled(
            &TimerWakeReport {
                scheduled_for_ms: first,
                prompt: Some("tick".into()),
                reason: Some("first".into()),
            },
            first - 60_000,
        );
        timers.replace_crons(&[cron("a1", "51 13 * * *", false, "tick", true)], 0);
        timers.refresh(NOW, 0);
        assert_eq!(timers.kind_counts(), (0, 0, 1));
        let second = NOW + 10 * 60_000;
        assert!(timers.wake_scheduled(
            &TimerWakeReport {
                scheduled_for_ms: second,
                prompt: Some("tick".into()),
                reason: Some("second".into()),
            },
            NOW,
        ));
        assert_eq!(timers.kind_counts(), (0, 0, 1), "no double count");
        timers.refresh(NOW, 0);
        let view = timers.crons_view();
        assert_eq!(view.len(), 1);
        assert_eq!(view[0].reason.as_deref(), Some("second"));
        assert_eq!(timers.summary.next_fire_at_ms, Some(second));
        // Another prompt's one-shot stays; the summary names the soonest
        // fire ahead.
        timers.replace_crons(
            &[
                cron("b1", "50 13 * * *", false, "other", false),
                cron("a2", "2 14 * * *", false, "tick", true),
            ],
            0,
        );
        timers.refresh(NOW, 0);
        assert_eq!(timers.crons_view().len(), 2);
        assert_eq!(timers.summary.next_fire_at_ms, Some(second));
    }

    // Codex pass: another loop's overdue one-shot (another prompt, or none)
    // stays when a wake arrives; only the same prompt's goes.
    #[test]
    fn a_new_wake_drops_only_the_same_loops_fired_one_shot() {
        let mut timers = AgentTimers::default();
        timers.replace_crons(
            &[
                cron("a1", "50 13 * * *", false, "tick", true),
                cron("b1", "51 13 * * *", false, "other loop", true),
                SessionCronReport {
                    id: "c1".into(),
                    schedule: "51 13 * * *".into(),
                    recurring: false,
                    prompt: None,
                    is_loop: true,
                },
            ],
            0,
        );
        // Their fires were pinned before they passed.
        timers.refresh(NOW - 10 * 60_000, 0);
        timers.refresh(NOW, 0);
        timers.wake_scheduled(
            &TimerWakeReport {
                scheduled_for_ms: NOW + 10 * 60_000,
                prompt: Some("tick".into()),
                reason: None,
            },
            NOW,
        );
        let mut ids: Vec<Option<String>> = timers
            .crons_view()
            .into_iter()
            .map(|cron| cron.id)
            .collect();
        ids.sort();
        assert_eq!(ids, [None, Some("b1".into()), Some("c1".into())]);
    }

    // Codex pass: a due one-shot reported again by CronList without a
    // nextFireAt keeps its pinned (or exact) time; a new schedule re-pins.
    #[test]
    fn a_relisted_due_one_shot_keeps_its_time() {
        let mut timers = AgentTimers::default();
        timers.replace_crons(&[cron("w1", "0 14 * * *", false, "p", false)], 0);
        timers.refresh(NOW, 0);
        let pinned = at(14, 0, 0);
        let later = pinned + 5 * 60_000;
        let listed = |cron: &str| TimerJobReport {
            id: "w1".into(),
            cron: Some(cron.into()),
            human: None,
            prompt: Some("p".into()),
            recurring: false,
            next_fire_at_ms: None,
        };
        timers.jobs_listed(&[listed("0 14 * * *")]);
        timers.refresh(later, 0);
        assert_eq!(
            timers.crons_view()[0].next_fire_at_ms,
            Some(pinned),
            "due, not tomorrow"
        );
        timers.job_created(&listed("0 14 * * *"));
        timers.refresh(later, 0);
        assert_eq!(timers.crons_view()[0].next_fire_at_ms, Some(pinned));
        // An exact time a list gave carries over too.
        let mut exact = listed("0 14 * * *");
        exact.next_fire_at_ms = Some(pinned + 1_000);
        timers.jobs_listed(&[exact]);
        timers.jobs_listed(&[listed("0 14 * * *")]);
        timers.refresh(later, 0);
        assert_eq!(timers.crons_view()[0].next_fire_at_ms, Some(pinned + 1_000));
        // A changed schedule computes anew.
        timers.jobs_listed(&[listed("30 15 * * *")]);
        timers.refresh(later, 0);
        assert_eq!(timers.crons_view()[0].next_fire_at_ms, Some(at(15, 30, 0)));
    }

    #[test]
    fn a_wake_matches_its_cron_within_a_minute() {
        let mut timers = AgentTimers::default();
        let wake_at = at(14, 5, 0) + 59_000;
        timers.wake_scheduled(
            &TimerWakeReport {
                scheduled_for_ms: wake_at,
                prompt: Some("p".into()),
                reason: Some("r".into()),
            },
            NOW,
        );
        timers.replace_crons(&[cron("w1", "6 14 * * *", false, "p", true)], 0);
        timers.refresh(NOW, 0);
        assert_eq!(timers.crons_view()[0].reason.as_deref(), Some("r"));
        assert_eq!(timers.crons_view()[0].next_fire_at_ms, Some(wake_at));
    }

    // The hook asset caps text at the lengths the server keeps.
    #[test]
    fn the_hook_caps_match_the_server_limits() {
        let asset = include_str!("integration/assets/claude/herdr-agent-state.sh");
        for (needle, limit) in [
            ("capped(entry.get(\"prompt\"), ", PROMPT_MAX_CHARS),
            ("capped(cron.get(\"prompt\"), ", PROMPT_MAX_CHARS),
            ("capped(tool_input.get(key), ", PROMPT_MAX_CHARS),
            ("(\"description\", ", DESCRIPTION_MAX_CHARS),
            ("(\"command\", ", COMMAND_MAX_CHARS),
            ("capped(cron.get(\"schedule\"), ", SCHEDULE_MAX_CHARS),
            ("capped(entry.get(\"humanSchedule\"), ", SCHEDULE_MAX_CHARS),
        ] {
            assert!(
                asset.contains(&format!("{needle}{limit})")),
                "{needle}{limit}) in the hook asset"
            );
        }
        assert!(asset.contains(&format!("[:{ID_MAX_LEN}]")));
    }

    #[test]
    fn task_details_follow_the_id_set_and_keep_their_first_sighting() {
        let mut timers = AgentTimers::default();
        let ids: Vec<String> = vec!["s1".into(), "cron:c1".into()];
        assert!(timers.sync_task_ids(&ids, 100));
        assert!(timers.task("cron:c1").is_none(), "crons are not waits");
        assert!(timers.apply_task_details(&[BackgroundTaskReport {
            id: "s1".into(),
            kind: Some("shell".into()),
            description: Some("sleep\n300".into()),
            command: Some("sleep 300".into()),
        }]));
        let ids: Vec<String> = vec!["s1".into(), "m1".into()];
        timers.sync_task_ids(&ids, 200);
        assert_eq!(timers.task("s1").unwrap().since_ms, 100);
        assert_eq!(
            timers.task("s1").unwrap().description.as_deref(),
            Some("sleep 300")
        );
        assert_eq!(timers.task("m1").unwrap().since_ms, 200);
        timers.sync_task_ids(&Vec::<String>::new(), 300);
        assert!(timers.task("s1").is_none());
    }
}
