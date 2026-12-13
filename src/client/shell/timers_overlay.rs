//! The timers popover and the Timers overlay (fork, timers).
//!
//! - The popover opens from a Timers row's `›` (click only, never on
//!   hover), anchored beside the row: the agent's schedules (kind, schedule,
//!   what it runs, next fire) and waits (kind, what, since), with `open tab`
//!   and `open in overlay`. Esc or a click outside closes it.
//! - The overlay (`keys.open_timers`, the launcher menu's `timers`, the
//!   Scheduled header's `⤢`, a popover's `open in overlay`) lists the whole
//!   machine's: Next 2 h in hour bands, Later, Waiting (by agent, oldest
//!   first) and Services (empty until a service reports here). Opened from
//!   a popover it is filtered to that agent; the chip's `✕` clears the
//!   filter. A click on a row opens its agent's tab; the wheel and Up / Down
//!   / Page keys scroll; Esc closes.
//!
//! Both read the client's last `endpoint.agent-timers.v1` push of the
//! overlay's endpoint (`agent_timers.rs`): no request, no loading state;
//! a new push repaints them. Render is pure: it draws from that state and
//! the frame's `now` and returns the mouse targets.

use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::style::{Modifier, Style};

use super::agent_timers::{age_text, fire_label, ClientAgentTimersState, ClientTimerAgent};
use super::render::{display_width, put_text, put_truncated};
use super::tab_sidebar_timers::{kind_color, KIND_GLYPHS};
use super::*;
use crate::api::schema::{AgentTimerCron, AgentTimerKind, AgentTimerWait};

/// The popover's widest panel.
const POPOVER_WIDTH: u16 = 58;
/// The most schedules and waits the popover lists (then `+N more`).
const POPOVER_ROWS: usize = 6;
/// The overlay's widest panel.
const OVERLAY_WIDTH: u16 = 112;
/// The window of the overlay's first section.
const NEXT_WINDOW: Duration = Duration::from_secs(2 * 3600);
/// The subagent glyph of a wait.
const SUBAGENT_GLYPH: &str = "\u{26AD}"; // ⚭
const CLOSE: &str = "\u{2715}"; // ✕
const SERVICES_EMPTY: &str = "no services report here yet";

use std::time::{Duration, Instant};

/// Which surface is open.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum TimersOverlayMode {
    /// One agent's details beside its Timers row (`anchor`).
    Popover { pane_id: String, anchor: Rect },
    /// The machine-wide overlay, optionally filtered to one agent.
    Full { filter: Option<String> },
}

/// The open popover or overlay.
#[derive(Debug, Clone)]
pub(crate) struct ClientTimersOverlay {
    pub(crate) endpoint_id: ClientEndpointId,
    pub(crate) mode: TimersOverlayMode,
    /// The overlay's first shown line.
    pub(crate) scroll: u16,
}

/// A mouse target.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum TimersOverlayHit {
    /// Focus the agent's pane (a row, `open tab`).
    OpenTab {
        pane_id: String,
    },
    /// The popover's `open in overlay`.
    OpenOverlay {
        pane_id: String,
    },
    /// The filter chip's `✕`.
    ClearFilter,
    Close,
}

/// What a render registers.
#[derive(Debug, Default)]
pub(crate) struct TimersOverlayRender {
    pub(crate) area: Rect,
    /// Buttons first, then rows.
    pub(crate) hits: Vec<(Rect, TimersOverlayHit)>,
    /// The overlay's most useful scroll (its lines past the panel).
    pub(crate) max_scroll: u16,
    /// The overlay body's height (a Page key's step).
    pub(crate) page: u16,
    /// When a shown time next changes its text.
    pub(crate) deadline: Option<Instant>,
}

/// A kind's chip slot (`KIND_GLYPHS`): loop, cron, wake.
fn kind_slot(kind: AgentTimerKind) -> usize {
    match kind {
        AgentTimerKind::Loop => 0,
        AgentTimerKind::Cron => 1,
        AgentTimerKind::Wake | AgentTimerKind::Unknown => 2,
    }
}

fn kind_name(kind: AgentTimerKind) -> &'static str {
    match kind {
        AgentTimerKind::Loop => "loop",
        AgentTimerKind::Cron => "cron",
        AgentTimerKind::Wake | AgentTimerKind::Unknown => "wake",
    }
}

/// A schedule's short form: `every 30m`, `daily 09:00`, the expression.
fn short_schedule(cron: &AgentTimerCron) -> String {
    crate::agent_timers::human_schedule(&cron.schedule, cron.kind != AgentTimerKind::Wake)
        .map(|human| human.replace("every ", ""))
        .or_else(|| (!cron.schedule.is_empty()).then(|| cron.schedule.clone()))
        .unwrap_or_default()
}

/// What a schedule runs: the wake's reason, else the prompt.
fn what(cron: &AgentTimerCron) -> &str {
    cron.reason
        .as_deref()
        .or(cron.prompt.as_deref())
        .unwrap_or("")
}

/// What a wait is: its description, else its command, else its id.
fn wait_what(wait: &AgentTimerWait) -> &str {
    wait.description
        .as_deref()
        .or(wait.command.as_deref())
        .unwrap_or(wait.id.as_str())
}

fn wait_glyph(wait: &AgentTimerWait) -> &'static str {
    if wait.kind == "subagent" {
        SUBAGENT_GLYPH
    } else {
        KIND_GLYPHS[3]
    }
}

/// The agent's display name: its tab label (and group).
fn agent_name(agent: &ClientTimerAgent, snapshot: Option<&ClientShellSnapshot>) -> String {
    let Some(snapshot) = snapshot else {
        return agent
            .info
            .name
            .clone()
            .unwrap_or_else(|| agent.info.pane_id.clone());
    };
    let tab = snapshot
        .tabs
        .iter()
        .find(|tab| tab.tab_id == agent.info.tab_id);
    let group = snapshot
        .workspaces
        .iter()
        .find(|workspace| workspace.workspace_id == agent.info.workspace_id)
        .map(|workspace| workspace.label.as_str());
    match (tab, group) {
        (Some(tab), Some(group)) if !group.is_empty() => format!("{} · {group}", tab.label),
        (Some(tab), _) => tab.label.clone(),
        _ => agent
            .info
            .name
            .clone()
            .unwrap_or_else(|| agent.info.pane_id.clone()),
    }
}

fn agent_status(
    agent: &ClientTimerAgent,
    snapshot: Option<&ClientShellSnapshot>,
) -> crate::api::schema::AgentStatus {
    snapshot
        .and_then(|snapshot| {
            snapshot
                .agents
                .iter()
                .find(|candidate| candidate.pane_id == agent.info.pane_id)
        })
        .map_or(crate::api::schema::AgentStatus::Unknown, |candidate| {
            candidate.agent_status
        })
}

/// Paint a bordered panel; returns its inner area.
fn panel(b: &mut Buffer, outer: Rect, p: &Palette, border_fg: ratatui::style::Color) -> Rect {
    let bg = Style::default().bg(p.panel_bg);
    let border = Style::default().fg(border_fg).bg(p.panel_bg);
    for y in outer.y..outer.bottom() {
        for x in outer.x..outer.right() {
            b[(x, y)].set_symbol(" ").set_style(bg);
        }
    }
    for x in outer.x..outer.right() {
        b[(x, outer.y)].set_symbol("─").set_style(border);
        b[(x, outer.bottom() - 1)].set_symbol("─").set_style(border);
    }
    for y in outer.y..outer.bottom() {
        b[(outer.x, y)].set_symbol("│").set_style(border);
        b[(outer.right() - 1, y)].set_symbol("│").set_style(border);
    }
    b[(outer.x, outer.y)].set_symbol("╭");
    b[(outer.right() - 1, outer.y)].set_symbol("╮");
    b[(outer.x, outer.bottom() - 1)].set_symbol("╰");
    b[(outer.right() - 1, outer.bottom() - 1)].set_symbol("╯");
    Rect::new(
        outer.x + 2,
        outer.y + 1,
        outer.width.saturating_sub(4),
        outer.height.saturating_sub(2),
    )
}

/// Text at `x` ending before `right`; returns the next column.
fn text_at(b: &mut Buffer, x: u16, y: u16, right: u16, text: &str, style: Style) -> u16 {
    put_truncated(b, x, y, right.saturating_sub(x), text, style)
}

/// Text right-aligned to end at `right` (exclusive).
fn text_right(b: &mut Buffer, right: u16, y: u16, text: &str, style: Style) -> Rect {
    let width = display_width(text);
    let x = right.saturating_sub(width);
    put_text(b, x, y, width, text, style);
    Rect::new(x, y, width, 1)
}

/// The popover or the overlay. Pure: draws and returns the mouse targets.
#[allow(clippy::too_many_arguments)] // the surface's inputs; a struct would only rename them
pub(crate) fn render_timers_overlay(
    b: &mut Buffer,
    overlay: &ClientTimersOverlay,
    timers: Option<&ClientAgentTimersState>,
    snapshot: Option<&ClientShellSnapshot>,
    now: Instant,
    p: &Palette,
    indicators: crate::config::StatusIndicatorStyle,
) -> Option<TimersOverlayRender> {
    match &overlay.mode {
        TimersOverlayMode::Popover { pane_id, anchor } => {
            render_popover(b, pane_id, *anchor, timers, snapshot, now, p, indicators)
        }
        TimersOverlayMode::Full { filter } => render_full(
            b,
            filter.as_deref(),
            overlay.scroll,
            timers,
            snapshot,
            now,
            p,
        ),
    }
}

#[allow(clippy::too_many_arguments)] // the popover's inputs
fn render_popover(
    b: &mut Buffer,
    pane_id: &str,
    anchor: Rect,
    timers: Option<&ClientAgentTimersState>,
    snapshot: Option<&ClientShellSnapshot>,
    now: Instant,
    p: &Palette,
    indicators: crate::config::StatusIndicatorStyle,
) -> Option<TimersOverlayRender> {
    let agent = timers.and_then(|timers| timers.agent(pane_id));
    let screen = b.area;
    let crons = agent.map_or(&[][..], |agent| agent.info.schedules.as_slice());
    let waits = agent.map_or(&[][..], |agent| agent.info.waits.as_slice());
    let mut shown_crons = crons.len().min(POPOVER_ROWS);
    let mut shown_waits = waits.len().min(POPOVER_ROWS);
    let section = |count: usize, shown: usize| -> usize {
        if count == 0 {
            0
        } else {
            1 + shown + usize::from(count > shown)
        }
    };
    // Title, sections, blank, buttons; borders. A short terminal shows
    // fewer rows (`+N more`): waits give way first, then schedules.
    let body_rows = |crons_shown: usize, waits_shown: usize| {
        1 + section(crons.len(), crons_shown)
            + section(waits.len(), waits_shown)
            + usize::from(agent.is_none())
            + 2
    };
    let room = usize::from(screen.height).saturating_sub(2);
    while body_rows(shown_crons, shown_waits) > room && shown_crons + shown_waits > 0 {
        if shown_waits > 0 {
            shown_waits -= 1;
        } else {
            shown_crons -= 1;
        }
    }
    let body = body_rows(shown_crons, shown_waits);
    let height = u16::try_from(body + 2).unwrap_or(u16::MAX);
    let width = POPOVER_WIDTH.min(screen.width.saturating_sub(2));
    if width < 30 || screen.height < 6 {
        return None;
    }
    let height = height.min(screen.height);
    // Beside the row (right of the sidebar), else over it.
    let x = if anchor.right() + width < screen.right() {
        anchor.right()
    } else {
        screen.right().saturating_sub(width + 1)
    };
    let y = anchor
        .y
        .saturating_sub(1)
        .min(screen.bottom().saturating_sub(height));
    let outer = Rect::new(x, y, width, height);
    let inner = panel(b, outer, p, p.overlay0);
    let right = inner.right();
    let mut render = TimersOverlayRender {
        area: outer,
        ..TimersOverlayRender::default()
    };
    let mut deadline: Option<Instant> = None;
    let mut row = inner.y;
    // Title: status, name, ✕.
    let close = text_right(b, right, row, CLOSE, Style::default().fg(p.overlay1));
    render.hits.push((close, TimersOverlayHit::Close));
    if let Some(agent) = agent {
        let status = agent_status(agent, snapshot);
        put_text(
            b,
            inner.x,
            row,
            1,
            status_icon(status, indicators),
            Style::default().fg(status_color(status, p)),
        );
        text_at(
            b,
            inner.x + 2,
            row,
            close.x.saturating_sub(1),
            &agent_name(agent, snapshot),
            Style::default().fg(p.text).add_modifier(Modifier::BOLD),
        );
    } else {
        text_at(
            b,
            inner.x,
            row,
            close.x.saturating_sub(1),
            "no schedules or waits now",
            Style::default().fg(p.overlay1),
        );
    }
    row += 1;
    let dim = Style::default().fg(p.overlay0);
    if let Some(agent) = agent {
        if !crons.is_empty() {
            text_at(b, inner.x, row, right, "scheduled", dim);
            text_right(b, right, row, "next", dim);
            row += 1;
            for (index, cron) in crons.iter().take(shown_crons).enumerate() {
                let slot = kind_slot(cron.kind);
                put_text(
                    b,
                    inner.x,
                    row,
                    1,
                    KIND_GLYPHS[slot],
                    Style::default().fg(kind_color(slot, p)),
                );
                let mut head = String::from(kind_name(cron.kind));
                let schedule = short_schedule(cron);
                if !schedule.is_empty() && cron.kind != AgentTimerKind::Wake {
                    head.push(' ');
                    head.push_str(&schedule);
                }
                let label = agent
                    .fires
                    .get(index)
                    .copied()
                    .flatten()
                    .map(|fire| {
                        let (text, tick) = fire_label(&fire, now);
                        if let Some(tick) = tick {
                            deadline = Some(deadline.map_or(tick, |d: Instant| d.min(tick)));
                        }
                        text
                    })
                    .unwrap_or_default();
                let time = text_right(
                    b,
                    right,
                    row,
                    label.as_str(),
                    Style::default().fg(p.subtext0),
                );
                text_at(
                    b,
                    inner.x + 2,
                    row,
                    (inner.x + 2 + 14).min(time.x.saturating_sub(1)),
                    &head,
                    Style::default().fg(p.subtext0),
                );
                text_at(
                    b,
                    inner.x + 17,
                    row,
                    time.x.saturating_sub(1),
                    what(cron),
                    Style::default().fg(p.text),
                );
                row += 1;
            }
            if crons.len() > shown_crons {
                text_at(
                    b,
                    inner.x + 2,
                    row,
                    right,
                    &format!("+{} more in the overlay", crons.len() - shown_crons),
                    dim,
                );
                row += 1;
            }
        }
        if !waits.is_empty() {
            text_at(b, inner.x, row, right, "waiting", dim);
            text_right(b, right, row, "since", dim);
            row += 1;
            for (index, wait) in waits.iter().take(shown_waits).enumerate() {
                put_text(
                    b,
                    inner.x,
                    row,
                    1,
                    wait_glyph(wait),
                    Style::default().fg(kind_color(3, p)),
                );
                let since = agent
                    .since
                    .get(index)
                    .map(|(_, clock)| *clock)
                    .unwrap_or_default();
                let time = text_right(
                    b,
                    right,
                    row,
                    since.as_str(),
                    Style::default().fg(p.subtext0),
                );
                text_at(
                    b,
                    inner.x + 2,
                    row,
                    (inner.x + 2 + 14).min(time.x.saturating_sub(1)),
                    &wait.kind,
                    Style::default().fg(p.subtext0),
                );
                text_at(
                    b,
                    inner.x + 17,
                    row,
                    time.x.saturating_sub(1),
                    wait_what(wait),
                    Style::default().fg(p.text),
                );
                row += 1;
            }
            if waits.len() > shown_waits {
                text_at(
                    b,
                    inner.x + 2,
                    row,
                    right,
                    &format!("+{} more in the overlay", waits.len() - shown_waits),
                    dim,
                );
                row += 1;
            }
        }
    } else {
        row += 1;
    }
    // The buttons.
    // The buttons take the last inner row; a row past it was never drawn
    // (the sizing above leaves them room).
    row = (row + 1).min(inner.bottom().saturating_sub(1));
    let button = Style::default().fg(p.subtext0);
    let primary = Style::default().fg(p.accent);
    let mut x = inner.x;
    for (text, hit, style) in [
        (
            "[ open tab ]",
            TimersOverlayHit::OpenTab {
                pane_id: pane_id.to_owned(),
            },
            button,
        ),
        (
            "[ open in overlay \u{2922} ]",
            TimersOverlayHit::OpenOverlay {
                pane_id: pane_id.to_owned(),
            },
            primary,
        ),
    ] {
        let width = display_width(text);
        if x + width > right {
            break;
        }
        put_text(b, x, row, width, text, style);
        render.hits.push((Rect::new(x, row, width, 1), hit));
        x += width + 2;
    }
    render.deadline = deadline;
    Some(render)
}

/// One line of the overlay's body.
enum Line<'a> {
    Blank,
    Section {
        title: &'static str,
        count: usize,
        hint: &'static str,
    },
    Columns(&'static [&'static str]),
    Band(String),
    Fire {
        agent: &'a ClientTimerAgent,
        cron: &'a AgentTimerCron,
        index: usize,
    },
    Wait {
        agent: &'a ClientTimerAgent,
        wait: &'a AgentTimerWait,
        index: usize,
        first: bool,
    },
    Separator,
    Note(&'static str),
}

const FIRE_COLUMNS: &[&str] = &["time", "in", "agent", "kind", "what"];
const WAIT_COLUMNS: &[&str] = &["agent", "since", "for", "kind", "on"];
/// Column offsets from the body's left (time, in, agent, kind, what).
const FIRE_X: [u16; 5] = [3, 11, 19, 37, 54];
/// Column offsets (agent, since, for, kind, on).
const WAIT_X: [u16; 5] = [3, 21, 29, 37, 54];

#[allow(clippy::too_many_arguments)] // the overlay's inputs
fn render_full(
    b: &mut Buffer,
    filter: Option<&str>,
    scroll: u16,
    timers: Option<&ClientAgentTimersState>,
    snapshot: Option<&ClientShellSnapshot>,
    now: Instant,
    p: &Palette,
) -> Option<TimersOverlayRender> {
    // Dim what is under the panel, like the other modal overlays.
    for y in b.area.y..b.area.bottom() {
        for x in b.area.x..b.area.right() {
            let cell = &mut b[(x, y)];
            cell.set_style(cell.style().add_modifier(Modifier::DIM));
        }
    }
    let screen = b.area;
    let width = OVERLAY_WIDTH.min(screen.width.saturating_sub(4));
    let height = screen.height.saturating_sub(2);
    if width < 40 || height < 8 {
        return None;
    }
    let outer = Rect::new(
        screen.x + (screen.width - width) / 2,
        screen.y + (screen.height - height) / 2,
        width,
        height,
    );
    let inner = panel(b, outer, p, p.accent);
    let mut render = TimersOverlayRender {
        area: outer,
        ..TimersOverlayRender::default()
    };
    // Title and close.
    put_text(
        b,
        outer.x + 2,
        outer.y,
        display_width(" \u{27F3} Timers "),
        " \u{27F3} Timers ",
        Style::default()
            .fg(p.text)
            .bg(p.panel_bg)
            .add_modifier(Modifier::BOLD),
    );
    let close = text_right(
        b,
        outer.right().saturating_sub(2),
        outer.y,
        " esc \u{2715} ",
        Style::default().fg(p.overlay1).bg(p.panel_bg),
    );
    render.hits.push((close, TimersOverlayHit::Close));

    let agents: Vec<&ClientTimerAgent> = timers
        .map(|timers| {
            timers
                .agents
                .iter()
                .filter(|agent| filter.is_none_or(|pane| agent.info.pane_id == pane))
                .collect()
        })
        .unwrap_or_default();
    // The head line: the filter chip, the clock.
    let head = inner.y;
    if let Some(pane) = filter {
        let name = timers
            .and_then(|timers| timers.agent(pane))
            .map(|agent| agent_name(agent, snapshot))
            .unwrap_or_else(|| pane.to_owned());
        let chip = format!(" agent: {name} {CLOSE} ");
        let chip_width = display_width(&chip).min(inner.width.saturating_sub(14));
        put_truncated(
            b,
            inner.x,
            head,
            chip_width,
            &chip,
            Style::default().fg(p.accent).bg(p.surface0),
        );
        render.hits.push((
            Rect::new(inner.x, head, chip_width, 1),
            TimersOverlayHit::ClearFilter,
        ));
    } else {
        text_at(
            b,
            inner.x,
            head,
            inner.right(),
            "every agent on this machine",
            Style::default().fg(p.overlay1),
        );
    }
    if let Some(timers) = timers {
        let (clock, _) = timers.clock_at(now);
        text_right(
            b,
            inner.right(),
            head,
            &format!("now {}", clock.as_str()),
            Style::default().fg(p.overlay1),
        );
    }

    // The fires, soonest first.
    let mut fires: Vec<(Instant, &ClientTimerAgent, &AgentTimerCron, usize)> = Vec::new();
    let mut unknown: Vec<(&ClientTimerAgent, &AgentTimerCron, usize)> = Vec::new();
    for agent in &agents {
        for (index, cron) in agent.info.schedules.iter().enumerate() {
            match agent.fires.get(index).copied().flatten() {
                Some(fire) => fires.push((fire.at, agent, cron, index)),
                None => unknown.push((agent, cron, index)),
            }
        }
    }
    fires.sort_by_key(|(at, ..)| *at);
    let horizon = now + NEXT_WINDOW;
    let next: Vec<_> = fires.iter().filter(|(at, ..)| *at <= horizon).collect();
    let later: Vec<_> = fires.iter().filter(|(at, ..)| *at > horizon).collect();
    let wait_count: usize = agents.iter().map(|agent| agent.info.waits.len()).sum();

    let mut lines: Vec<Line<'_>> = Vec::new();
    lines.push(Line::Section {
        title: "Next 2 h",
        count: next.len(),
        hint: "",
    });
    if next.is_empty() {
        lines.push(Line::Note("nothing fires in the next two hours"));
    } else {
        lines.push(Line::Columns(FIRE_COLUMNS));
        // Due fires first in their own band, then one band per hour.
        let mut band: Option<i64> = None;
        for (at, agent, cron, index) in &next {
            if let Some(timers) = timers {
                let (_, minutes) = timers.clock_at(*at);
                let hour = minutes / 60;
                let key = if *at <= now { -1 } else { hour };
                if band != Some(key) {
                    let (_, now_minutes) = timers.clock_at(now);
                    let label = if key == -1 {
                        "due".to_owned()
                    } else if hour == now_minutes / 60 {
                        format!("before {:02}:00", (hour + 1) % 24)
                    } else {
                        format!("{:02}:00 \u{2013} {:02}:00", hour, (hour + 1) % 24)
                    };
                    lines.push(Line::Band(label));
                    band = Some(key);
                }
            }
            lines.push(Line::Fire {
                agent,
                cron,
                index: *index,
            });
        }
    }
    if !later.is_empty() || !unknown.is_empty() {
        lines.push(Line::Blank);
        lines.push(Line::Section {
            title: "Later",
            count: later.len() + unknown.len(),
            hint: "",
        });
        lines.push(Line::Columns(FIRE_COLUMNS));
        for (_, agent, cron, index) in &later {
            lines.push(Line::Fire {
                agent,
                cron,
                index: *index,
            });
        }
        for (agent, cron, index) in &unknown {
            lines.push(Line::Fire {
                agent,
                cron,
                index: *index,
            });
        }
    }
    lines.push(Line::Blank);
    lines.push(Line::Section {
        title: "Waiting",
        count: wait_count,
        hint: "grouped by agent, oldest first",
    });
    if wait_count == 0 {
        lines.push(Line::Note("no agent waits on background work"));
    } else {
        lines.push(Line::Columns(WAIT_COLUMNS));
        let mut first_group = true;
        for agent in agents.iter().filter(|agent| !agent.info.waits.is_empty()) {
            if !first_group {
                lines.push(Line::Separator);
            }
            first_group = false;
            for (index, wait) in agent.info.waits.iter().enumerate() {
                lines.push(Line::Wait {
                    agent,
                    wait,
                    index,
                    first: index == 0,
                });
            }
        }
    }
    lines.push(Line::Blank);
    lines.push(Line::Section {
        title: "Services",
        count: 0,
        hint: "",
    });
    lines.push(Line::Note(SERVICES_EMPTY));

    // The body: below the head line, above the hint line.
    let body = Rect::new(
        inner.x,
        inner.y + 2,
        inner.width,
        inner.height.saturating_sub(4),
    );
    let total = u16::try_from(lines.len()).unwrap_or(u16::MAX);
    render.max_scroll = total.saturating_sub(body.height);
    render.page = body.height;
    let scroll = scroll.min(render.max_scroll);
    let right = body.right();
    let dim = Style::default().fg(p.overlay0);
    let mut deadline: Option<Instant> = None;
    for (offset, line) in lines.iter().skip(usize::from(scroll)).enumerate() {
        let Ok(offset) = u16::try_from(offset) else {
            break;
        };
        if offset >= body.height {
            break;
        }
        let y = body.y + offset;
        let col = |x: u16| (body.x + x).min(right);
        match line {
            Line::Blank => {}
            Line::Section { title, count, hint } => {
                let x = text_at(
                    b,
                    body.x,
                    y,
                    right,
                    title,
                    Style::default().fg(p.text).add_modifier(Modifier::BOLD),
                );
                let x = text_at(
                    b,
                    x + 2,
                    y,
                    right,
                    &count.to_string(),
                    Style::default().fg(p.overlay1),
                );
                let mut x = x + 2;
                if !hint.is_empty() {
                    x = text_at(b, x, y, right, hint, dim) + 2;
                }
                for column in x..right {
                    put_text(b, column, y, 1, "─", Style::default().fg(p.surface1));
                }
            }
            Line::Columns(names) => {
                let xs = if names[0] == "time" { FIRE_X } else { WAIT_X };
                for (index, name) in names.iter().enumerate() {
                    let end = xs.get(index + 1).map_or(right, |next| col(*next));
                    text_at(b, col(xs[index]), y, end, &name.to_uppercase(), dim);
                }
            }
            Line::Band(label) => {
                text_at(b, col(3), y, right, label, dim);
            }
            Line::Fire { agent, cron, index } => {
                let fire = agent.fires.get(*index).copied().flatten();
                let style = Style::default().fg(p.subtext0);
                if let Some(fire) = fire {
                    let mut clock = String::new();
                    if fire.approx {
                        clock.push('~');
                    }
                    clock.push_str(fire.clock.as_str());
                    text_at(b, col(FIRE_X[0]), y, col(FIRE_X[1]), &clock, style);
                    let in_text = match fire.at.checked_duration_since(now) {
                        Some(left) if !left.is_zero() => {
                            let countdown = super::sidebar_model::format_countdown(left);
                            countdown.as_str().trim_start_matches("in ").to_owned()
                        }
                        _ => "due".to_owned(),
                    };
                    if let Some(tick) = super::sidebar_model::next_countdown_tick(fire.at, now) {
                        deadline = Some(deadline.map_or(tick, |d: Instant| d.min(tick)));
                    }
                    let soon = fire
                        .at
                        .checked_duration_since(now)
                        .is_none_or(|left| left <= super::agent_timers::COUNTDOWN_WINDOW);
                    text_at(
                        b,
                        col(FIRE_X[1]),
                        y,
                        col(FIRE_X[2]),
                        &in_text,
                        if soon {
                            Style::default().fg(p.text).add_modifier(Modifier::BOLD)
                        } else {
                            style
                        },
                    );
                }
                text_at(
                    b,
                    col(FIRE_X[2]),
                    y,
                    col(FIRE_X[3]).saturating_sub(1),
                    &agent_name(agent, snapshot),
                    Style::default().fg(p.text),
                );
                let slot = kind_slot(cron.kind);
                let mut kind = format!("{} {}", KIND_GLYPHS[slot], kind_name(cron.kind));
                let schedule = short_schedule(cron);
                if cron.kind != AgentTimerKind::Wake && !schedule.is_empty() {
                    kind.push(' ');
                    kind.push_str(&schedule);
                }
                text_at(
                    b,
                    col(FIRE_X[3]),
                    y,
                    col(FIRE_X[4]).saturating_sub(1),
                    &kind,
                    Style::default().fg(kind_color(slot, p)),
                );
                text_at(b, col(FIRE_X[4]), y, right, what(cron), style);
                render.hits.push((
                    Rect::new(body.x, y, body.width, 1),
                    TimersOverlayHit::OpenTab {
                        pane_id: agent.info.pane_id.clone(),
                    },
                ));
            }
            Line::Wait {
                agent,
                wait,
                index,
                first,
            } => {
                let style = Style::default().fg(p.subtext0);
                if *first {
                    text_at(
                        b,
                        col(WAIT_X[0]),
                        y,
                        col(WAIT_X[1]).saturating_sub(1),
                        &agent_name(agent, snapshot),
                        Style::default().fg(p.text),
                    );
                }
                if let Some((since, clock)) = agent.since.get(*index) {
                    text_at(b, col(WAIT_X[1]), y, col(WAIT_X[2]), clock.as_str(), style);
                    text_at(
                        b,
                        col(WAIT_X[2]),
                        y,
                        col(WAIT_X[3]),
                        age_text(*since, now).as_str(),
                        style,
                    );
                    let tick = super::sidebar_model::next_age_tick(*since, now);
                    deadline = Some(deadline.map_or(tick, |d: Instant| d.min(tick)));
                }
                text_at(
                    b,
                    col(WAIT_X[3]),
                    y,
                    col(WAIT_X[4]).saturating_sub(1),
                    &format!("{} {}", wait_glyph(wait), wait.kind),
                    Style::default().fg(kind_color(3, p)),
                );
                let mut on = wait_what(wait).to_owned();
                if let Some(command) = wait.command.as_deref() {
                    if wait
                        .description
                        .as_deref()
                        .is_some_and(|text| text != command)
                    {
                        on.push_str(" · ");
                        on.push_str(command);
                    }
                }
                text_at(b, col(WAIT_X[4]), y, right, &on, style);
                render.hits.push((
                    Rect::new(body.x, y, body.width, 1),
                    TimersOverlayHit::OpenTab {
                        pane_id: agent.info.pane_id.clone(),
                    },
                ));
            }
            Line::Separator => {
                for column in (col(3)..right).step_by(2) {
                    put_text(b, column, y, 1, "\u{2504}", Style::default().fg(p.surface0));
                }
            }
            Line::Note(text) => {
                text_at(b, col(3), y, right, text, dim);
            }
        }
    }
    // The hint line.
    let hint_y = inner.bottom().saturating_sub(1);
    for column in inner.x..inner.right() {
        put_text(
            b,
            column,
            hint_y.saturating_sub(1),
            1,
            " ",
            Style::default(),
        );
    }
    text_at(
        b,
        inner.x,
        hint_y,
        inner.right(),
        "click a row: open its tab \u{00B7} \u{2191}\u{2193} scroll \u{00B7} Esc close",
        dim,
    );
    if render.max_scroll > 0 {
        text_right(
            b,
            inner.right(),
            hint_y,
            &format!("{}/{}", scroll + 1, render.max_scroll + 1),
            dim,
        );
    }
    render.deadline = deadline;
    Some(render)
}

impl ClientShellState {
    /// A Timers row's `›`: the agent's popover beside the row.
    pub(super) fn open_timers_popover(
        &mut self,
        pane_id: String,
        anchor: Rect,
        outcome: &mut ClientShellInput,
    ) {
        self.overlay = Some(ClientShellOverlay::Timers(ClientTimersOverlay {
            endpoint_id: self.active_endpoint_id.clone(),
            mode: TimersOverlayMode::Popover { pane_id, anchor },
            scroll: 0,
        }));
        outcome.repaint = true;
    }

    /// The Timers overlay, filtered to one agent's pane or not.
    pub(super) fn open_timers_overlay(
        &mut self,
        filter: Option<String>,
        outcome: &mut ClientShellInput,
    ) {
        self.overlay = Some(ClientShellOverlay::Timers(ClientTimersOverlay {
            endpoint_id: self.active_endpoint_id.clone(),
            mode: TimersOverlayMode::Full { filter },
            scroll: 0,
        }));
        outcome.repaint = true;
    }

    fn timers_overlay_mut(&mut self) -> Option<&mut ClientTimersOverlay> {
        match self.overlay.as_mut() {
            Some(ClientShellOverlay::Timers(overlay)) => Some(overlay),
            _ => None,
        }
    }

    /// Scroll the overlay by `delta` lines (clamped by the last render).
    fn scroll_timers_overlay(&mut self, delta: i32, outcome: &mut ClientShellInput) {
        let max = self.hits.timers_overlay_max_scroll;
        if let Some(overlay) = self.timers_overlay_mut() {
            if !matches!(overlay.mode, TimersOverlayMode::Full { .. }) {
                return;
            }
            let next = (i32::from(overlay.scroll) + delta).clamp(0, i32::from(max));
            let next = u16::try_from(next).unwrap_or(0);
            if next != overlay.scroll {
                overlay.scroll = next;
                outcome.repaint = true;
            }
        }
    }

    fn activate_timers_overlay_hit(
        &mut self,
        hit: TimersOverlayHit,
        outcome: &mut ClientShellInput,
    ) {
        outcome.repaint = true;
        match hit {
            TimersOverlayHit::Close => self.overlay = None,
            TimersOverlayHit::ClearFilter => {
                if let Some(overlay) = self.timers_overlay_mut() {
                    overlay.mode = TimersOverlayMode::Full { filter: None };
                    overlay.scroll = 0;
                }
            }
            TimersOverlayHit::OpenOverlay { pane_id } => {
                if let Some(overlay) = self.timers_overlay_mut() {
                    overlay.mode = TimersOverlayMode::Full {
                        filter: Some(pane_id),
                    };
                    overlay.scroll = 0;
                }
            }
            TimersOverlayHit::OpenTab { pane_id } => {
                let Some(endpoint_id) = self
                    .timers_overlay_mut()
                    .map(|overlay| overlay.endpoint_id.clone())
                else {
                    return;
                };
                if self.focus_or_activate(
                    endpoint_id,
                    ClientEndpointFocusTarget::Pane(pane_id),
                    outcome,
                ) {
                    self.overlay = None;
                }
            }
        }
    }

    /// A left press while the popover or overlay is open: a target acts, a
    /// press outside the panel closes it.
    pub(super) fn route_timers_overlay_click(
        &mut self,
        point: (u16, u16),
        outcome: &mut ClientShellInput,
    ) {
        if let Some((_, hit)) = self
            .hits
            .timers_overlay
            .iter()
            .find(|(rect, _)| super::contains(*rect, point))
            .cloned()
        {
            self.activate_timers_overlay_hit(hit, outcome);
            return;
        }
        if !super::contains(self.hits.timers_overlay_popup, point) {
            self.overlay = None;
            outcome.repaint = true;
        }
    }

    /// The wheel over the overlay.
    pub(super) fn route_timers_overlay_scroll(
        &mut self,
        down: bool,
        outcome: &mut ClientShellInput,
    ) {
        self.scroll_timers_overlay(if down { 3 } else { -3 }, outcome);
    }

    /// Keys while the popover or overlay is open.
    pub(super) fn route_timers_overlay_key(
        &mut self,
        key: &crate::input::TerminalKey,
        outcome: &mut ClientShellInput,
    ) {
        let page = i32::from(self.hits.timers_overlay_page.max(1));
        match key.code {
            KeyCode::Esc | KeyCode::Char('q') => {
                self.overlay = None;
                outcome.repaint = true;
            }
            KeyCode::Up => self.scroll_timers_overlay(-1, outcome),
            KeyCode::Down => self.scroll_timers_overlay(1, outcome),
            KeyCode::PageUp => self.scroll_timers_overlay(-page, outcome),
            KeyCode::PageDown => self.scroll_timers_overlay(page, outcome),
            KeyCode::Home => self.scroll_timers_overlay(-i32::from(u16::MAX), outcome),
            KeyCode::End => self.scroll_timers_overlay(i32::from(u16::MAX), outcome),
            KeyCode::Enter => {
                // The popover's agent: its tab.
                let pane_id = match self.timers_overlay_mut().map(|overlay| &overlay.mode) {
                    Some(TimersOverlayMode::Popover { pane_id, .. }) => Some(pane_id.clone()),
                    _ => None,
                };
                if let Some(pane_id) = pane_id {
                    self.activate_timers_overlay_hit(
                        TimersOverlayHit::OpenTab { pane_id },
                        outcome,
                    );
                }
            }
            _ => {}
        }
    }
}
