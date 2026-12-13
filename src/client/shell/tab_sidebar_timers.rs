//! The Scheduled block's Timers tab (fork, timers): one row per agent with
//! a schedule or a wait (the `endpoint.agent-timers.v1` push), soonest fire
//! first: its status icon, tab label (group dim), count chips (`⟳` loops,
//! `✱` crons, `⧖` one-shot wakes, `⋯` waits; zeros left out), the next fire
//! right-aligned (`14:05`, `in 3m` within five minutes, `due` once passed,
//! `~` for a time herdr computed) and a `›` button that opens the agent's
//! details popover (`timers_overlay.rs`). A click on the row body opens the
//! agent's tab; hovering only highlights.
//!
//! Rows come from `SidebarModel::timers` (built on a push, never per
//! frame). A frame formats at most the shown rows' time labels into stack
//! strings and reads `state.now` only; the soonest text change goes into
//! `hits.sidebar_clock_deadline` (the minute clock repaints then). Narrow
//! sidebars drop the chips from the right before the name falls under
//! `MIN_NAME_CELLS`.

use std::fmt::Write as _;

use ratatui::{
    buffer::Buffer,
    layout::Rect,
    style::{Modifier, Style},
};

use super::agent_timers::{fire_label, ClientAgentTimersState};
use super::render::{display_width, put_text, put_truncated, ShellRenderState};
use super::sidebar_model::{ScheduledView, SidebarHover, SidebarModel, StackStr};
use super::tab_sidebar_active::{hover_band, line_plan, put_group_text, render_overflow_row};
use super::*;

/// The most rows while expanded (also the label array's size).
pub(super) const EXPANDED_CAP: u16 = 12;
/// The narrowest name the chips leave.
const MIN_NAME_CELLS: u16 = 6;
/// The details button.
pub(super) const DETAILS: &str = "\u{203A}"; // ›

/// The kind glyphs, in chip order: loop, cron, wake, wait.
pub(crate) const KIND_GLYPHS: [&str; 4] = ["\u{27F3}", "\u{2731}", "\u{29D6}", "\u{22EF}"];

/// A kind's color (chips, popover, overlay).
pub(crate) fn kind_color(slot: usize, palette: &Palette) -> ratatui::style::Color {
    match slot {
        0 => palette.teal,
        1 => palette.mauve,
        2 => palette.peach,
        _ => palette.overlay1,
    }
}

/// Draws the Timers rows into `lines` lines from `first_y` and registers
/// their hits.
#[allow(clippy::too_many_arguments)] // the block's inputs; a struct would only rename them
pub(super) fn render_timer_rows(
    buffer: &mut Buffer,
    rect: Rect,
    first_y: u16,
    lines: u16,
    snapshot: &ClientShellSnapshot,
    model: &SidebarModel,
    view: ScheduledView,
    timers: Option<&ClientAgentTimersState>,
    config: &ClientShellConfig,
    state: &ShellRenderState<'_>,
    hits: &mut ShellHitMap,
) {
    let Some(timers) = timers else {
        return;
    };
    let palette = &config.palette;
    let hover = state.sidebar_hover;
    let (shown, overflow) = line_plan(model.timers.len(), view.expanded, lines);
    let visible = &model.timers[..shown.min(model.timers.len()).min(usize::from(EXPANDED_CAP))];

    // The shown rows' time labels, one pass.
    let mut labels: [StackStr<12>; EXPANDED_CAP as usize] = Default::default();
    let mut deadline = hits.sidebar_clock_deadline;
    for (slot, row) in visible.iter().enumerate() {
        if let Some(fire) = timers
            .agents
            .get(row.agent as usize)
            .and_then(|agent| agent.next)
        {
            let (text, tick) = fire_label(&fire, state.now);
            labels[slot] = text;
            if let Some(tick) = tick {
                deadline = Some(deadline.map_or(tick, |current| current.min(tick)));
            }
        }
    }
    hits.sidebar_clock_deadline = deadline;
    let time_cells = labels[..visible.len()]
        .iter()
        .map(|label| display_width(label.as_str()))
        .max()
        .unwrap_or(0);

    let width = rect.width;
    // From the right: margin, `›`, gap, time, gap.
    let details_x = width.saturating_sub(2);
    let time_right = details_x.saturating_sub(1);
    let chips_right = if time_cells > 0 {
        time_right.saturating_sub(time_cells + 1)
    } else {
        time_right
    };
    for (slot, row) in visible.iter().enumerate() {
        let (Some(agent), Some(tab), Some(facts)) = (
            timers.agents.get(row.agent as usize),
            snapshot.tabs.get(row.tab as usize),
            model.tab(row.tab),
        ) else {
            continue;
        };
        let pane_id = agent.info.pane_id.as_str();
        let line = Rect::new(rect.x, first_y + slot as u16, width, 1);
        let details_hovered =
            matches!(hover, Some(SidebarHover::TimersDetails(id)) if id == pane_id);
        let hovered = details_hovered
            || matches!(hover, Some(SidebarHover::TimersEntry(id)) if id == pane_id);
        if hovered {
            hover_band(buffer, line, palette);
        }
        let status = row
            .status
            .and_then(|index| snapshot.agents.get(index as usize))
            .map_or(tab.agent_status, |agent| agent.agent_status);
        put_text(
            buffer,
            line.x + 3,
            line.y,
            1,
            status_icon(status, config.status_indicators),
            Style::default().fg(status_color(status, palette)),
        );
        // The `›` button: lit while hovered.
        let details = Rect::new(line.x + details_x, line.y, 1, 1);
        put_text(
            buffer,
            details.x,
            details.y,
            1,
            DETAILS,
            if details_hovered {
                Style::default()
                    .fg(palette.text)
                    .bg(palette.surface1)
                    .add_modifier(Modifier::BOLD)
            } else if hovered {
                Style::default().fg(palette.text)
            } else {
                Style::default().fg(palette.overlay0)
            },
        );
        // The time, right-aligned.
        let label = labels[slot].as_str();
        let label_cells = display_width(label);
        if label_cells > 0 {
            let soon = agent
                .next
                .and_then(|fire| fire.at.checked_duration_since(state.now))
                .is_some_and(|left| left <= super::agent_timers::COUNTDOWN_WINDOW);
            put_text(
                buffer,
                line.x + time_right.saturating_sub(label_cells),
                line.y,
                label_cells,
                label,
                if soon || label == "due" {
                    Style::default()
                        .fg(palette.text)
                        .add_modifier(Modifier::BOLD)
                } else {
                    Style::default().fg(palette.subtext0)
                },
            );
        }
        // The chips, right-aligned before the time; the last ones give way
        // to the name.
        let name_x = 5u16;
        let mut chips: [StackStr<8>; 4] = Default::default();
        let mut chip_slots = [0usize; 4];
        let mut count = 0;
        for (kind, &value) in agent.counts.iter().enumerate() {
            if value == 0 {
                continue;
            }
            let _ = write!(chips[count], "{}{}", KIND_GLYPHS[kind], value.min(99));
            chip_slots[count] = kind;
            count += 1;
        }
        let chips_width = |count: usize| -> u16 {
            chips[..count]
                .iter()
                .map(|chip| display_width(chip.as_str()))
                .sum::<u16>()
                + count.saturating_sub(1) as u16
        };
        while count > 0
            && chips_right.saturating_sub(chips_width(count) + 1) < name_x + MIN_NAME_CELLS
        {
            count -= 1;
        }
        let chips_x = chips_right.saturating_sub(chips_width(count));
        let mut x = chips_x;
        for (chip, kind) in chips[..count].iter().zip(chip_slots) {
            let cells = display_width(chip.as_str());
            put_text(
                buffer,
                line.x + x,
                line.y,
                cells,
                chip.as_str(),
                Style::default().fg(kind_color(kind, palette)),
            );
            x += cells + 1;
        }
        let name_end = if count > 0 {
            chips_x.saturating_sub(1)
        } else {
            chips_right
        };
        let name_width = name_end.saturating_sub(name_x);
        let name_fg = super::tab_color::tab_label_fg(tab.color, palette).unwrap_or(palette.text);
        put_truncated(
            buffer,
            line.x + name_x,
            line.y,
            name_width,
            &tab.label,
            Style::default().fg(name_fg),
        );
        let used = display_width(&tab.label).min(name_width);
        put_group_text(
            buffer,
            line.x + name_x + used + 1,
            line.y,
            name_width.saturating_sub(used + 1),
            snapshot,
            facts,
            state.teams,
            palette,
        );
        hits.sidebar_timers_rows
            .push((line, agent.info.pane_id.clone(), tab.tab_id.clone()));
        hits.sidebar_timers_details
            .push((details, agent.info.pane_id.clone(), line));
    }
    if let Some(hidden) = overflow {
        let row = Rect::new(rect.x, first_y + visible.len() as u16, width, 1);
        let hovered = matches!(hover, Some(SidebarHover::ScheduledMore));
        render_overflow_row(buffer, row, hidden, hovered, palette);
        hits.sidebar_scheduled_more = row;
    }
}

/// The input side of the Timers rows (`tab_sidebar_scheduled.rs` calls in).
impl ClientShellState {
    /// A left press on a Timers row: `›` opens the agent's popover, the row
    /// body its tab. Returns whether the press was a row's.
    pub(super) fn sidebar_timers_press(
        &mut self,
        point: (u16, u16),
        outcome: &mut ClientShellInput,
    ) -> bool {
        if let Some((pane_id, anchor)) = self
            .hits
            .sidebar_timers_details
            .iter()
            .find(|(rect, _, _)| super::contains(*rect, point))
            .map(|(_, pane_id, row)| (pane_id.clone(), *row))
        {
            self.open_timers_popover(pane_id, anchor, outcome);
            return true;
        }
        let Some(pane_id) = self
            .hits
            .sidebar_timers_rows
            .iter()
            .find(|(rect, _, _)| super::contains(*rect, point))
            .map(|(_, pane_id, _)| pane_id.clone())
        else {
            return false;
        };
        let endpoint_id = self.active_endpoint_id.clone();
        self.focus_or_activate(
            endpoint_id,
            ClientEndpointFocusTarget::Pane(pane_id),
            outcome,
        );
        outcome.repaint = true;
        true
    }
}
