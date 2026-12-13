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

/// `text` on one line (whitespace runs become one space), trimmed, at most
/// `max` characters; `None` when empty.
pub(crate) fn clean_text(text: &str, max: usize) -> Option<String> {
    let mut out = String::new();
    let mut count = 0;
    for word in text.split_whitespace() {
        for (index, character) in std::iter::once(' ').chain(word.chars()).enumerate() {
            if index == 0 && out.is_empty() {
                continue;
            }
            if count == max {
                return Some(out);
            }
            out.push(character);
            count += 1;
        }
    }
    (!out.is_empty()).then_some(out)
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
    /// The cached next fire (`refresh`): time and whether approximate.
    next: Option<(u64, bool)>,
}

impl CronState {
    fn kind(&self) -> AgentTimerKind {
        timer_kind(self.recurring, self.is_loop, &self.schedule)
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
        let Some(entry) = job_state(job, None) else {
            return false;
        };
        match self.crons.iter().position(|cron| cron.id == entry.id) {
            Some(index) => {
                let reason = self.crons[index].reason.take();
                self.crons[index] = CronState { reason, ..entry };
            }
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
        self.crons = next;
        self.touch();
        true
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

    /// ScheduleWakeup: a one-shot whose cron id is not known yet.
    pub(crate) fn wake_scheduled(&mut self, wake: &TimerWakeReport) -> bool {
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
        // A cron already listed for it (a CronList ran first) takes it.
        if let Some(cron) = self.crons.iter_mut().find(|cron| {
            !cron.recurring
                && cron.exact_ms == Some(pending.at_ms)
                && prompts_match(&cron.prompt, &pending.prompt)
        }) {
            if cron.reason == pending.reason {
                return false;
            }
            cron.reason = pending.reason;
            self.touch();
            return true;
        }
        if self.wakes.contains(&pending) {
            return false;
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
    /// local UTC offset) and the soonest one; returns the soonest fire that
    /// lies ahead (the next time a refresh changes something).
    pub(crate) fn refresh(&mut self, now_ms: u64, offset_secs: i64) -> Option<u64> {
        let mut soonest: Option<(u64, bool)> = None;
        let mut ahead: Option<u64> = None;
        for cron in &mut self.crons {
            cron.next = next_fire(cron, now_ms, offset_secs);
            if let Some((at, approx)) = cron.next {
                if soonest.is_none_or(|(best, _)| at < best) {
                    soonest = Some((at, approx));
                }
                if at > now_ms {
                    ahead = Some(ahead.map_or(at, |best| best.min(at)));
                }
            }
        }
        for wake in &self.wakes {
            if soonest.is_none_or(|(best, _)| wake.at_ms < best) {
                soonest = Some((wake.at_ms, false));
            }
            if wake.at_ms > now_ms {
                ahead = Some(ahead.map_or(wake.at_ms, |best| best.min(wake.at_ms)));
            }
        }
        self.summary.next_fire_at_ms = soonest.map(|(at, _)| at);
        self.summary.next_fire_approx = soonest.is_some_and(|(_, approx)| approx);
        ahead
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
                next_fire_at_ms: cron.next.map(|(at, _)| at),
                approx: cron.next.is_some_and(|(_, approx)| approx),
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
    Some(CronState {
        id: id.to_owned(),
        schedule: job
            .cron
            .as_deref()
            .and_then(|cron| clean_text(cron, SCHEDULE_MAX_CHARS))
            .or_else(|| previous.map(|cron| cron.schedule.clone()))
            .unwrap_or_default(),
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
            .and_then(|human| clean_text(human, SCHEDULE_MAX_CHARS)),
        exact_ms: job.next_fire_at_ms,
        reason: previous.and_then(|cron| cron.reason.clone()),
        next: None,
    })
}

/// Whether a pending wake is the one-shot `entry` (same prompt when both
/// have one, the expression's minute and hour equal to the wake's local
/// time).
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
    minute_of_day == hour * 60 + minute
}

/// An entry's next fire at `now_ms`: Claude's exact time while it lies
/// ahead (a one-shot keeps it once due: it has not run yet), else computed
/// from the expression (approximate).
fn next_fire(cron: &CronState, now_ms: u64, offset_secs: i64) -> Option<(u64, bool)> {
    match cron.exact_ms {
        Some(exact) if exact > now_ms || !cron.recurring => return Some((exact, false)),
        _ => {}
    }
    let expression = CronExpr::parse(&cron.schedule)?;
    expression
        .next_after(now_ms, offset_secs)
        .map(|at| (at, true))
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

    fn day_matches(&self, date: time::Date) -> bool {
        let day = self.days & (1 << date.day()) != 0;
        let weekday = self.weekdays & (1 << date.weekday().number_days_from_sunday()) != 0;
        match (self.days_any, self.weekdays_any) {
            (true, true) => true,
            (true, false) => weekday,
            (false, true) => day,
            // Both restricted: either one (cron's rule).
            (false, false) => day || weekday,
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
            current += step;
        }
    }
    Some((mask, any))
}

/// The local UTC offset now, in whole minutes (as seconds).
pub(crate) fn local_offset_secs() -> i64 {
    let now_ms = unix_now_ms();
    crate::platform::local_datetime()
        .map(|local| local.assume_utc().unix_timestamp() - (now_ms / 1000) as i64)
        .map(|seconds| (seconds as f64 / 60.0).round() as i64 * 60)
        .unwrap_or(0)
}

/// Unix milliseconds now.
pub(crate) fn unix_now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|elapsed| u64::try_from(elapsed.as_millis()).unwrap_or(u64::MAX))
        .unwrap_or(0)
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
        assert_eq!(clean_text("ab cd", 3).as_deref(), Some("ab "));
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
        assert!(timers.wake_scheduled(&TimerWakeReport {
            scheduled_for_ms: wake_at,
            prompt: Some("look at lane R".into()),
            reason: Some("check lane R merge".into()),
        }));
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
        let ahead = timers.refresh(NOW, offset);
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
        timers.wake_scheduled(&TimerWakeReport {
            scheduled_for_ms: wake_at,
            prompt: Some("p".into()),
            reason: Some("r".into()),
        });
        // A repeat is not a second wake.
        assert!(!timers.wake_scheduled(&TimerWakeReport {
            scheduled_for_ms: wake_at,
            prompt: Some("p".into()),
            reason: Some("r".into()),
        }));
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
