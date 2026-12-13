//! Agents' schedules and waits on the client (fork, timers): the
//! endpoint's last `endpoint.agent-timers.v1` push (server side:
//! src/server/headless/agent_timers.rs).
//!
//! Every time is placed once, at receipt: a fire's `Instant` is `received +
//! (fire - server_now)`, measured on the server's clock so the clock skew of
//! an SSH server never enters, and its wall-clock text (`14:05`, this
//! machine's local time) is formatted then. Rendering reads these and the
//! frame's `now` only: the Timers rows show `in Nm` within
//! [`COUNTDOWN_WINDOW`] of a fire, else the clock text. A state is used only
//! while its `boot_id` is the active snapshot's; a push marks the sidebar
//! model dirty (the Timers rows are built there, never per frame).

use std::collections::HashMap;
use std::fmt::Write as _;
use std::time::{Duration, Instant};

use super::sidebar_model::StackStr;
use super::*;
use crate::api::schema::{AgentTimerKind, AgentTimersInfo};
use crate::server::headless::agent_timers::AgentTimersPayload;

/// Within this of a fire the rows count down (`in 3m`) instead of the
/// clock.
pub(crate) const COUNTDOWN_WINDOW: Duration = Duration::from_secs(5 * 60);

/// A fire placed on this client's clocks.
#[derive(Debug, Clone, Copy)]
pub(crate) struct ClientFire {
    pub(crate) at: Instant,
    /// `HH:MM` in this machine's local time.
    pub(crate) clock: StackStr<8>,
    pub(crate) approx: bool,
}

/// One agent of the push, with its times placed.
#[derive(Debug, Clone)]
pub(crate) struct ClientTimerAgent {
    pub(crate) info: AgentTimersInfo,
    /// Aligned with `info.schedules`.
    pub(crate) fires: Vec<Option<ClientFire>>,
    /// Aligned with `info.waits`: when each started, and its local clock.
    pub(crate) since: Vec<(Instant, StackStr<8>)>,
    /// Loops, crons, wakes and waits.
    pub(crate) counts: [u16; 4],
    /// The soonest fire (`fires` is soonest first).
    pub(crate) next: Option<ClientFire>,
}

/// One endpoint's agents' timers, as its last push listed them.
#[derive(Debug, Clone, Default)]
pub(crate) struct ClientAgentTimersState {
    pub(crate) boot_id: String,
    pub(crate) revision: u64,
    pub(crate) agents: Vec<ClientTimerAgent>,
    /// When the push arrived, this machine's wall clock then and its local
    /// offset: the overlay's clock texts for any instant (`clock_at`).
    pub(crate) received: Option<Instant>,
    pub(crate) received_unix_ms: u64,
    pub(crate) offset_secs: i64,
}

/// `HH:MM` for Unix milliseconds `unix_ms` at a local offset.
fn clock_text(unix_ms: i64, offset_secs: i64) -> StackStr<8> {
    let minutes = (unix_ms.div_euclid(1000) + offset_secs).rem_euclid(86_400) / 60;
    let mut text = StackStr::new();
    let _ = write!(text, "{:02}:{:02}", minutes / 60, minutes % 60);
    text
}

/// The `Instant` of server time `server_ms` (the server's clock read
/// `server_now` when this client's clock read `received`).
fn place(received: Instant, server_now: u64, server_ms: u64) -> Instant {
    if server_ms >= server_now {
        received + Duration::from_millis(server_ms - server_now)
    } else {
        received
            .checked_sub(Duration::from_millis(server_now - server_ms))
            .unwrap_or(received)
    }
}

impl ClientAgentTimersState {
    /// Place a push's times at `received` (this client's wall clock then:
    /// `client_now_ms`, its local offset: `offset_secs`).
    pub(crate) fn from_payload(
        payload: AgentTimersPayload,
        received: Instant,
        client_now_ms: u64,
        offset_secs: i64,
    ) -> Self {
        let server_now = payload.server_now_unix_ms;
        // Server milliseconds on this client's wall clock.
        let skew = client_now_ms as i64 - server_now as i64;
        let agents = payload
            .agents
            .into_iter()
            .map(|info| {
                let fires: Vec<Option<ClientFire>> = info
                    .schedules
                    .iter()
                    .map(|cron| {
                        cron.next_fire_at_ms.map(|at| ClientFire {
                            at: place(received, server_now, at),
                            clock: clock_text(at as i64 + skew, offset_secs),
                            approx: cron.approx,
                        })
                    })
                    .collect();
                let since = info
                    .waits
                    .iter()
                    .map(|wait| {
                        (
                            place(received, server_now, wait.since_ms),
                            clock_text(wait.since_ms as i64 + skew, offset_secs),
                        )
                    })
                    .collect();
                let mut counts = [0u16; 4];
                for cron in &info.schedules {
                    let slot = match cron.kind {
                        AgentTimerKind::Loop => 0,
                        AgentTimerKind::Cron => 1,
                        AgentTimerKind::Wake | AgentTimerKind::Unknown => 2,
                    };
                    counts[slot] = counts[slot].saturating_add(1);
                }
                counts[3] = u16::try_from(info.waits.len()).unwrap_or(u16::MAX);
                // The soonest fire ahead; a due one only when none is.
                let next = fires
                    .iter()
                    .flatten()
                    .filter(|fire| fire.at > received)
                    .min_by_key(|fire| fire.at)
                    .or_else(|| fires.iter().flatten().min_by_key(|fire| fire.at))
                    .copied();
                ClientTimerAgent {
                    info,
                    fires,
                    since,
                    counts,
                    next,
                }
            })
            .collect();
        Self {
            boot_id: payload.boot_id,
            revision: payload.revision,
            agents,
            received: Some(received),
            received_unix_ms: client_now_ms,
            offset_secs,
        }
    }

    /// The local `HH:MM` of `at` and its minutes since local midnight
    /// (arithmetic on the receipt's clocks; no clock read).
    pub(crate) fn clock_at(&self, at: Instant) -> (StackStr<8>, i64) {
        let received = self.received.unwrap_or(at);
        let unix_ms = if at >= received {
            self.received_unix_ms as i64 + at.duration_since(received).as_millis() as i64
        } else {
            self.received_unix_ms as i64 - received.duration_since(at).as_millis() as i64
        };
        let minutes = (unix_ms.div_euclid(1000) + self.offset_secs).rem_euclid(86_400) / 60;
        (clock_text(unix_ms, self.offset_secs), minutes)
    }

    pub(crate) fn agent(&self, pane_id: &str) -> Option<&ClientTimerAgent> {
        self.agents
            .iter()
            .find(|agent| agent.info.pane_id == pane_id)
    }
}

/// The active endpoint's timers, while they belong to the active snapshot's
/// server.
pub(crate) fn active_agent_timers_of<'a>(
    timers: &'a HashMap<ClientEndpointId, ClientAgentTimersState>,
    endpoint_id: &ClientEndpointId,
    snapshot: Option<&ClientShellSnapshot>,
) -> Option<&'a ClientAgentTimersState> {
    let snapshot = snapshot?;
    timers
        .get(endpoint_id)
        .filter(|timers| timers.boot_id == snapshot.boot_id)
}

/// What a fire's time column shows at `now`: `in Nm` within
/// [`COUNTDOWN_WINDOW`], `due` once passed, else the clock; and when that
/// text next changes (`None`: not before the next push).
pub(crate) fn fire_label(fire: &ClientFire, now: Instant) -> (StackStr<12>, Option<Instant>) {
    let mut text = StackStr::<12>::new();
    match fire.at.checked_duration_since(now) {
        None => {
            let _ = text.write_str("due");
            (text, None)
        }
        Some(left) if left.is_zero() => {
            let _ = text.write_str("due");
            (text, None)
        }
        Some(left) if left <= COUNTDOWN_WINDOW => {
            let countdown = super::sidebar_model::format_countdown(left);
            let _ = text.write_str(countdown.as_str());
            (
                text,
                super::sidebar_model::next_countdown_tick(fire.at, now).or(Some(fire.at)),
            )
        }
        Some(_) => {
            if fire.approx {
                let _ = text.write_char('~');
            }
            let _ = text.write_str(fire.clock.as_str());
            (text, fire.at.checked_sub(COUNTDOWN_WINDOW))
        }
    }
}

/// `4m`, `2h05`, `3d` since `since` at `now` (the waits' "for" column).
pub(crate) fn age_text(since: Instant, now: Instant) -> StackStr<8> {
    super::sidebar_model::format_age(now.saturating_duration_since(since))
}

impl ClientShellState {
    /// An `endpoint.agent-timers.v1` push. Returns whether to repaint. An
    /// older or equal revision of the same server is ignored; a new server
    /// replaces the state.
    pub(crate) fn receive_agent_timers(
        &mut self,
        endpoint_id: &ClientEndpointId,
        payload: AgentTimersPayload,
    ) -> bool {
        if self.agent_timers.get(endpoint_id).is_some_and(|current| {
            current.boot_id == payload.boot_id && current.revision >= payload.revision
        }) {
            return false;
        }
        let now_ms = crate::agent_timers::unix_now_ms();
        let state = ClientAgentTimersState::from_payload(
            payload,
            Instant::now(),
            now_ms,
            crate::agent_timers::local_offset_secs(),
        );
        self.agent_timers.insert(endpoint_id.clone(), state);
        // An open timers popover or overlay follows the push.
        self.endpoint_push_shown(endpoint_id)
            || matches!(self.overlay, Some(ClientShellOverlay::Timers(_)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::api::schema::{AgentTimerCron, AgentTimerWait};

    pub(crate) fn payload(server_now: u64) -> AgentTimersPayload {
        AgentTimersPayload {
            boot_id: "boot".into(),
            revision: 1,
            server_now_unix_ms: server_now,
            agents: vec![AgentTimersInfo {
                pane_id: "w1:p1".into(),
                tab_id: "w1:t1".into(),
                workspace_id: "w1".into(),
                name: None,
                tab_label: None,
                group_label: None,
                schedules: vec![
                    AgentTimerCron {
                        id: Some("a".into()),
                        kind: AgentTimerKind::Loop,
                        schedule: "*/30 * * * *".into(),
                        human: None,
                        next_fire_at_ms: Some(server_now + 3 * 60_000),
                        approx: false,
                        prompt: None,
                        reason: None,
                    },
                    AgentTimerCron {
                        id: Some("b".into()),
                        kind: AgentTimerKind::Wake,
                        schedule: String::new(),
                        human: None,
                        next_fire_at_ms: Some(server_now + 73 * 60_000),
                        approx: true,
                        prompt: None,
                        reason: None,
                    },
                ],
                waits: vec![AgentTimerWait {
                    id: "s1".into(),
                    kind: "shell".into(),
                    description: None,
                    command: None,
                    since_ms: server_now - 12 * 60_000,
                }],
            }],
        }
    }

    #[test]
    fn times_are_placed_on_the_servers_clock_and_labelled() {
        // The server's clock runs an hour ahead of this one.
        let server_now = 1_797_169_920_000; // 13:52 UTC
        let received = Instant::now();
        let state = ClientAgentTimersState::from_payload(
            payload(server_now),
            received,
            server_now - 3_600_000,
            0,
        );
        let agent = &state.agents[0];
        assert_eq!(agent.counts, [1, 0, 1, 1]);
        let soon = agent.fires[0].unwrap();
        assert_eq!(soon.at, received + Duration::from_secs(180));
        assert_eq!(agent.next.unwrap().at, soon.at);
        // In this machine's time: 12:52 + 73m = 14:05.
        let later = agent.fires[1].unwrap();
        assert_eq!(later.clock.as_str(), "14:05");
        assert_eq!(agent.since[0].1.as_str(), "12:40");
        let (text, tick) = fire_label(&soon, received);
        assert_eq!(text.as_str(), "in 3m");
        assert!(tick.is_some());
        let (text, tick) = fire_label(&later, received);
        assert_eq!(text.as_str(), "~14:05");
        assert_eq!(tick, Some(later.at - COUNTDOWN_WINDOW));
        let (text, tick) = fire_label(&soon, received + Duration::from_secs(181));
        assert_eq!(text.as_str(), "due");
        assert!(tick.is_none());
        assert_eq!(age_text(agent.since[0].0, received).as_str(), "12m");
    }
}
