//! The agents model's limits (U7): fixed built-in values, deliberately
//! loose. They catch runaway loops, never normal use (a lead driving fifteen
//! members, a fan-out of ten workers). No config keys.
//!
//! Tests that pin a number import it from here.

/// One delivered message per sender→target pair per this many seconds (a
/// reply to a message sent to the replier is exempt).
pub const PAIR_GAP_S: u64 = 2;
/// Delivered messages per sender per hour.
pub const SENDER_PER_HOUR: usize = 200;
/// More than `LOOP_MAX` delivered messages between one pair (both
/// directions) inside the window is a loop.
pub const LOOP_WINDOW_S: u64 = 600;
pub const LOOP_MAX: usize = 30;
/// Agent-opened tabs and reopens outside a user turn, per caller per hour.
pub const SPAWNS_PER_HOUR: usize = 20;
/// Agent-opened tabs and reopens outside a user turn, per team (the
/// opener's team) per rolling [`TEAM_OPENS_WINDOW_S`]. Only opens in the
/// window count; standing tabs, live or suspended, never do.
pub const TEAM_OPENS_PER_DAY: usize = 40;
pub const TEAM_OPENS_WINDOW_S: u64 = 24 * 3600;
/// Soft edits (rename, meta, notes, cosmetic, ...) per caller per hour.
pub const SOFT_EDITS_PER_HOUR: usize = 300;
/// One urgent message (it may interrupt the target's turn) per
/// sender→target pair per this many seconds.
pub const URGENT_GAP_S: u64 = 5 * 60;

use std::collections::{HashMap, VecDeque};

use crate::terminal::TerminalId;

/// Why a message was refused.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LimitRefusal {
    /// `retry_s` seconds until the pair gap passes.
    PairGap {
        retry_s: u64,
    },
    SenderHourly,
    LoopGuard,
    /// `retry_s` seconds until another urgent message to the same agent.
    UrgentGap {
        retry_s: u64,
    },
}

impl LimitRefusal {
    pub fn code(&self) -> &'static str {
        match self {
            Self::PairGap { .. } | Self::SenderHourly | Self::UrgentGap { .. } => {
                crate::api::schema::agents_model::error_code::RATE_LIMITED
            }
            Self::LoopGuard => crate::api::schema::agents_model::error_code::LOOP_GUARD,
        }
    }

    pub fn hint(&self) -> String {
        match self {
            Self::PairGap { retry_s } => format!(
                "one message per {PAIR_GAP_S}s to the same agent; retry in {retry_s}s"
            ),
            Self::SenderHourly => format!("at most {SENDER_PER_HOUR} messages per hour"),
            Self::UrgentGap { retry_s } => format!(
                "one urgent message per {} minutes to the same agent; send it without urgent, or retry in {retry_s}s",
                URGENT_GAP_S / 60
            ),
            Self::LoopGuard => format!(
                "more than {LOOP_MAX} messages with this agent in {} minutes; this looks like a loop; stop and ask your user",
                LOOP_WINDOW_S / 60
            ),
        }
    }
}

/// Why an agent's open or reopen (outside a user turn) was refused.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SpawnRefusal {
    /// The caller's own hourly cap; `retry_s` until its oldest open ages out.
    CallerHourly { used: usize, retry_s: u64 },
    /// The team's rolling 24 h cap; `retry_s` until its oldest open ages out.
    TeamDaily { used: usize, retry_s: u64 },
}

/// The user-turn rule every spawn refusal states.
const USER_TURN_RULE: &str = "opens in a turn your user started are not capped; ask your user for a go, then retry in that turn";

impl SpawnRefusal {
    pub fn hint(&self) -> String {
        match self {
            Self::CallerHourly { used, retry_s } => format!(
                "spawn limit: you opened {used}/{SPAWNS_PER_HOUR} tabs in the last hour without your user (agent opens and reopens; {USER_TURN_RULE}); next slot frees in {}",
                approx_wait(*retry_s)
            ),
            Self::TeamDaily { used, retry_s } => format!(
                "spawn limit: this team opened {used}/{TEAM_OPENS_PER_DAY} tabs in the last 24 h without its user (agent opens and reopens; {USER_TURN_RULE}); next slot frees in {}",
                approx_wait(*retry_s)
            ),
        }
    }
}

/// `~45 s`, `~12 min`, `~3 h`.
pub fn approx_wait(secs: u64) -> String {
    if secs < 120 {
        format!("~{} s", secs.max(1))
    } else if secs < 2 * HOUR_S {
        format!("~{} min", secs.div_ceil(60))
    } else {
        format!("~{} h", (secs + HOUR_S / 2) / HOUR_S)
    }
}

/// One counted open (both caps), given back exactly when the open fails.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OpenCharge {
    caller: TerminalId,
    /// The opener's team (its group's workspace id).
    team: Option<String>,
    at: u64,
}

/// What a caller has used of its spawn caps.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SpawnUsage {
    /// The caller's opens in the last hour.
    pub caller_hour: usize,
    /// Its team's opens in the last 24 h (no team: `None`).
    pub team_day: Option<usize>,
}

/// The in-memory budgets, keyed by terminal (stable across moves) and, for
/// the team window, by the team group's workspace id. Reset by a restart or
/// a handoff (not persisted).
#[derive(Debug, Default)]
pub struct Limiter {
    /// Delivered messages: (sender, target, unix), oldest first, the last
    /// hour.
    messages: VecDeque<(TerminalId, TerminalId, u64)>,
    /// Non-user-turn spawns per caller (unix times, the last hour).
    spawns: HashMap<TerminalId, VecDeque<u64>>,
    /// Non-user-turn spawns per team workspace id (unix times, the last
    /// 24 h).
    team_spawns: HashMap<String, VecDeque<u64>>,
    /// Soft edits per caller (unix times, the last hour).
    soft_edits: HashMap<TerminalId, VecDeque<u64>>,
    /// The last urgent message per sender→target pair (unix).
    urgent: HashMap<(TerminalId, TerminalId), u64>,
}

const HOUR_S: u64 = 3600;

fn prune_hour(times: &mut VecDeque<u64>, now: u64) {
    prune(times, now, HOUR_S);
}

fn prune(times: &mut VecDeque<u64>, now: u64, window: u64) {
    while times
        .front()
        .is_some_and(|at| now.saturating_sub(*at) >= window)
    {
        times.pop_front();
    }
}

/// Entries inside the window, without pruning.
fn count_within(times: Option<&VecDeque<u64>>, now: u64, window: u64) -> usize {
    times.map_or(0, |times| {
        times
            .iter()
            .filter(|at| now.saturating_sub(**at) < window)
            .count()
    })
}

/// Seconds until the oldest entry in the window ages out.
fn retry_after(times: &VecDeque<u64>, now: u64, window: u64) -> u64 {
    times
        .front()
        .map_or(0, |at| window.saturating_sub(now.saturating_sub(*at)))
}

fn remove_one(times: &mut VecDeque<u64>, at: u64) {
    if let Some(index) = times.iter().rposition(|time| *time == at) {
        times.remove(index);
    }
}

impl Limiter {
    fn prune_messages(&mut self, now: u64) {
        while self
            .messages
            .front()
            .is_some_and(|(_, _, at)| now.saturating_sub(*at) >= HOUR_S.max(LOOP_WINDOW_S))
        {
            self.messages.pop_front();
        }
    }

    /// Whether `from` may message `to` now. A reply is exempt from the pair
    /// gap but counts for the loop guard and the hourly cap.
    pub fn check_message(
        &mut self,
        from: &TerminalId,
        to: &TerminalId,
        reply: bool,
        now: u64,
    ) -> Result<(), LimitRefusal> {
        self.prune_messages(now);
        if !reply {
            let last = self
                .messages
                .iter()
                .rev()
                .find(|(sender, target, _)| sender == from && target == to)
                .map(|(_, _, at)| *at);
            if let Some(at) = last {
                let since = now.saturating_sub(at);
                if since < PAIR_GAP_S {
                    return Err(LimitRefusal::PairGap {
                        retry_s: PAIR_GAP_S - since,
                    });
                }
            }
        }
        let hourly = self
            .messages
            .iter()
            .filter(|(sender, _, at)| sender == from && now.saturating_sub(*at) < HOUR_S)
            .count();
        if hourly >= SENDER_PER_HOUR {
            return Err(LimitRefusal::SenderHourly);
        }
        let pair = self
            .messages
            .iter()
            .filter(|(sender, target, at)| {
                now.saturating_sub(*at) < LOOP_WINDOW_S
                    && ((sender == from && target == to) || (sender == to && target == from))
            })
            .count();
        if pair >= LOOP_MAX {
            return Err(LimitRefusal::LoopGuard);
        }
        Ok(())
    }

    /// Count a delivered message.
    pub fn record_message(&mut self, from: &TerminalId, to: &TerminalId, now: u64) {
        self.messages.push_back((from.clone(), to.clone(), now));
    }

    /// Whether `from` may send `to` an urgent message now.
    pub fn check_urgent(
        &self,
        from: &TerminalId,
        to: &TerminalId,
        now: u64,
    ) -> Result<(), LimitRefusal> {
        match self.urgent.get(&(from.clone(), to.clone())) {
            Some(at) if now.saturating_sub(*at) < URGENT_GAP_S => Err(LimitRefusal::UrgentGap {
                retry_s: URGENT_GAP_S - now.saturating_sub(*at),
            }),
            _ => Ok(()),
        }
    }

    /// Count an accepted urgent message.
    pub fn record_urgent(&mut self, from: &TerminalId, to: &TerminalId, now: u64) {
        self.urgent
            .retain(|_, at| now.saturating_sub(*at) < URGENT_GAP_S);
        self.urgent.insert((from.clone(), to.clone()), now);
    }

    /// Count one open (or reopen) by `caller` outside a user turn against
    /// its hourly cap and its team's 24 h window; refused when either is
    /// full (nothing counted then).
    pub fn charge_open(
        &mut self,
        caller: &TerminalId,
        team: Option<&str>,
        now: u64,
    ) -> Result<OpenCharge, SpawnRefusal> {
        let times = self.spawns.entry(caller.clone()).or_default();
        prune_hour(times, now);
        if times.len() >= SPAWNS_PER_HOUR {
            return Err(SpawnRefusal::CallerHourly {
                used: times.len(),
                retry_s: retry_after(times, now, HOUR_S),
            });
        }
        self.team_spawns.retain(|_, times| {
            prune(times, now, TEAM_OPENS_WINDOW_S);
            !times.is_empty()
        });
        if let Some(times) = team.and_then(|team| self.team_spawns.get(team)) {
            if times.len() >= TEAM_OPENS_PER_DAY {
                return Err(SpawnRefusal::TeamDaily {
                    used: times.len(),
                    retry_s: retry_after(times, now, TEAM_OPENS_WINDOW_S),
                });
            }
        }
        self.spawns
            .entry(caller.clone())
            .or_default()
            .push_back(now);
        if let Some(team) = team {
            self.team_spawns
                .entry(team.to_string())
                .or_default()
                .push_back(now);
        }
        Ok(OpenCharge {
            caller: caller.clone(),
            team: team.map(str::to_string),
            at: now,
        })
    }

    /// Give back an open that did not happen (a failed open or reopen).
    pub fn refund_open(&mut self, charge: &OpenCharge) {
        if let Some(times) = self.spawns.get_mut(&charge.caller) {
            remove_one(times, charge.at);
        }
        if let Some(times) = charge
            .team
            .as_deref()
            .and_then(|team| self.team_spawns.get_mut(team))
        {
            remove_one(times, charge.at);
        }
    }

    /// What `caller` (and its team) used of the spawn caps at `now`.
    pub fn spawn_usage(&self, caller: &TerminalId, team: Option<&str>, now: u64) -> SpawnUsage {
        SpawnUsage {
            caller_hour: count_within(self.spawns.get(caller), now, HOUR_S),
            team_day: team
                .map(|team| count_within(self.team_spawns.get(team), now, TEAM_OPENS_WINDOW_S)),
        }
    }

    /// Count a soft edit; `false` when the hourly cap is reached.
    pub fn take_soft_edit(&mut self, caller: &TerminalId, now: u64) -> bool {
        let times = self.soft_edits.entry(caller.clone()).or_default();
        prune_hour(times, now);
        if times.len() >= SOFT_EDITS_PER_HOUR {
            return false;
        }
        times.push_back(now);
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn one_urgent_message_per_pair_per_five_minutes() {
        let (a, b, c) = (
            TerminalId::alloc(),
            TerminalId::alloc(),
            TerminalId::alloc(),
        );
        let mut limiter = Limiter::default();
        assert!(limiter.check_urgent(&a, &b, 100).is_ok());
        limiter.record_urgent(&a, &b, 100);
        assert_eq!(
            limiter.check_urgent(&a, &b, 160),
            Err(LimitRefusal::UrgentGap {
                retry_s: URGENT_GAP_S - 60
            })
        );
        assert_eq!(
            LimitRefusal::UrgentGap { retry_s: 1 }.code(),
            crate::api::schema::agents_model::error_code::RATE_LIMITED
        );
        assert!(limiter.check_urgent(&a, &c, 160).is_ok(), "another target");
        assert!(limiter.check_urgent(&b, &a, 160).is_ok(), "the other way");
        assert!(limiter.check_urgent(&a, &b, 100 + URGENT_GAP_S).is_ok());
    }

    #[test]
    fn the_pair_gap_and_a_reply_exemption() {
        let (a, b) = (TerminalId::alloc(), TerminalId::alloc());
        let mut limiter = Limiter::default();
        assert!(limiter.check_message(&a, &b, false, 100).is_ok());
        limiter.record_message(&a, &b, 100);
        assert_eq!(
            limiter.check_message(&a, &b, false, 100),
            Err(LimitRefusal::PairGap {
                retry_s: PAIR_GAP_S
            })
        );
        assert!(limiter.check_message(&a, &b, true, 100).is_ok());
        assert!(limiter
            .check_message(&a, &b, false, 100 + PAIR_GAP_S)
            .is_ok());
    }

    #[test]
    fn a_lead_fans_out_to_fifteen_members_twice_without_a_refusal() {
        let lead = TerminalId::alloc();
        let members: Vec<TerminalId> = (0..15).map(|_| TerminalId::alloc()).collect();
        let mut limiter = Limiter::default();
        let mut now = 1_000;
        for _ in 0..2 {
            for member in &members {
                assert!(limiter.check_message(&lead, member, false, now).is_ok());
                limiter.record_message(&lead, member, now);
                // and each member answers
                assert!(limiter.check_message(member, &lead, true, now).is_ok());
                limiter.record_message(member, &lead, now);
            }
            now += PAIR_GAP_S;
        }
    }

    #[test]
    fn the_loop_guard_and_the_hourly_cap() {
        let (a, b) = (TerminalId::alloc(), TerminalId::alloc());
        let mut limiter = Limiter::default();
        let mut now = 1_000;
        for i in 0..LOOP_MAX {
            let (from, to) = if i % 2 == 0 { (&a, &b) } else { (&b, &a) };
            limiter.record_message(from, to, now);
            now += 1;
        }
        assert_eq!(
            limiter.check_message(&a, &b, true, now),
            Err(LimitRefusal::LoopGuard)
        );
        let mut limiter = Limiter::default();
        let sender = TerminalId::alloc();
        for _ in 0..SENDER_PER_HOUR {
            limiter.record_message(&sender, &TerminalId::alloc(), 5_000);
        }
        assert_eq!(
            limiter.check_message(&sender, &a, false, 5_001),
            Err(LimitRefusal::SenderHourly)
        );
        assert!(limiter
            .check_message(&sender, &a, false, 5_000 + 3_600)
            .is_ok());
    }

    #[test]
    fn spawns_and_soft_edits_are_capped_per_hour() {
        let caller = TerminalId::alloc();
        let mut limiter = Limiter::default();
        let mut charges = Vec::new();
        for _ in 0..SPAWNS_PER_HOUR {
            charges.push(
                limiter
                    .charge_open(&caller, None, 10)
                    .expect("under the cap"),
            );
        }
        let refusal = limiter.charge_open(&caller, None, 70).unwrap_err();
        assert_eq!(
            refusal,
            SpawnRefusal::CallerHourly {
                used: SPAWNS_PER_HOUR,
                retry_s: 3_600 - 60
            }
        );
        let hint = refusal.hint();
        assert!(hint.contains("20/20"), "{hint}");
        assert!(hint.contains("not capped"), "{hint}");
        assert!(hint.contains("next slot frees in ~59 min"), "{hint}");
        limiter.refund_open(&charges[0]);
        assert!(limiter.charge_open(&caller, None, 10).is_ok());
        assert!(limiter.charge_open(&caller, None, 10 + 3_600).is_ok());
        for _ in 0..SOFT_EDITS_PER_HOUR {
            assert!(limiter.take_soft_edit(&caller, 10));
        }
        assert!(!limiter.take_soft_edit(&caller, 10));
    }

    #[test]
    fn a_team_gets_forty_opens_per_rolling_day_across_its_agents() {
        let mut limiter = Limiter::default();
        let team = "w-team";
        let start = 100_000;
        // Forty openers share the team window, each under its hourly cap.
        for n in 0..TEAM_OPENS_PER_DAY {
            let opener = TerminalId::alloc();
            assert!(
                limiter
                    .charge_open(&opener, Some(team), start + n as u64)
                    .is_ok(),
                "open {n}"
            );
        }
        let now = start + 3_600;
        let refusal = limiter
            .charge_open(&TerminalId::alloc(), Some(team), now)
            .unwrap_err();
        assert_eq!(
            refusal,
            SpawnRefusal::TeamDaily {
                used: TEAM_OPENS_PER_DAY,
                retry_s: TEAM_OPENS_WINDOW_S - 3_600
            }
        );
        let hint = refusal.hint();
        assert!(hint.contains("this team opened 40/40"), "{hint}");
        assert!(hint.contains("last 24 h"), "{hint}");
        assert!(hint.contains("ask your user for a go"), "{hint}");
        assert!(hint.contains("next slot frees in ~23 h"), "{hint}");
        // Another team and a teamless caller are unaffected.
        assert!(limiter
            .charge_open(&TerminalId::alloc(), Some("w-other"), now)
            .is_ok());
        assert!(limiter.charge_open(&TerminalId::alloc(), None, now).is_ok());
        // The oldest open ages out after 24 h: one slot frees.
        let later = start + TEAM_OPENS_WINDOW_S;
        let usage = limiter.spawn_usage(&TerminalId::alloc(), Some(team), later);
        assert_eq!(usage.team_day, Some(TEAM_OPENS_PER_DAY - 1));
        let charge = limiter
            .charge_open(&TerminalId::alloc(), Some(team), later)
            .expect("a slot freed");
        assert!(limiter
            .charge_open(&TerminalId::alloc(), Some(team), later)
            .is_err());
        // A failed open gives its slot back.
        limiter.refund_open(&charge);
        assert!(limiter
            .charge_open(&TerminalId::alloc(), Some(team), later)
            .is_ok());
    }

    #[test]
    fn a_refund_removes_its_own_open_not_a_later_one() {
        let mut limiter = Limiter::default();
        let (a, b) = (TerminalId::alloc(), TerminalId::alloc());
        let first = limiter.charge_open(&a, Some("t"), 10).expect("a");
        limiter.charge_open(&b, Some("t"), 20).expect("b");
        limiter.refund_open(&first);
        // b's open stays, aging out at 20 + 24 h, not at 10 + 24 h.
        let usage = limiter.spawn_usage(&b, Some("t"), 10 + TEAM_OPENS_WINDOW_S);
        assert_eq!(usage.team_day, Some(1));
        assert_eq!(usage.caller_hour, 0);
        assert_eq!(limiter.spawn_usage(&a, Some("t"), 21).caller_hour, 0);
        assert_eq!(limiter.spawn_usage(&b, Some("t"), 21).caller_hour, 1);
    }

    #[test]
    fn waits_read_as_seconds_minutes_or_hours() {
        assert_eq!(approx_wait(0), "~1 s");
        assert_eq!(approx_wait(45), "~45 s");
        assert_eq!(approx_wait(121), "~3 min");
        assert_eq!(approx_wait(3 * 3_600 - 10), "~3 h");
    }
}
