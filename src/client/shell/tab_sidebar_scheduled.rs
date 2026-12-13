//! The tabs sidebar's Scheduled block (fork, sidebar v3): the tabs with a
//! scheduled reminder (`tab.set_reminder` every 5m … daily, the `◷ ◑ ☼`
//! row marks), under the Pinned block, with each interval and the time to
//! its next reminder (a countdown, or the daily time), or `fired` while a
//! reminder waits for the tab to be looked at. Hidden while no reminder is
//! set or when `ui.sidebar_scheduled_agents = false`. No new scheduling:
//! the reminders are the client's (`idle_reminders.rs`).
//!
//! The entries come from `SidebarModel::scheduled` (rebuilt on data change
//! only). The reminder clocks move without a snapshot change, so they are
//! read live per frame: one pass over the client's reminder map for the
//! active endpoint, matched against the shown entries (at most the expanded
//! cap) into a stack array; no allocation beyond one tab id clone per entry
//! for the hit map. A countdown records when its text next changes
//! (`hits.sidebar_clock_deadline`), so the client repaints at most once a
//! minute and only while a countdown shows.
//!
//! Fork (timers): the block has two tabs, `Reminders N │ Timers N` in its
//! header (a click on a name picks that tab, persisted in the chrome
//! preferences; the rest of the header folds the block, `⤢` opens the
//! Timers overlay). The Timers tab lists the agents with a schedule or a
//! wait (`tab_sidebar_timers.rs`). The block shows while either tab has
//! entries, and shows the other tab while the picked one is empty.

use ratatui::{
    buffer::Buffer,
    layout::Rect,
    style::{Modifier, Style},
};

use super::render::{display_width, put_text, put_truncated, ShellRenderState};
use super::sidebar_model::{
    format_countdown, interval_rank, next_countdown_tick, ScheduledView, SidebarHover,
    SidebarModel, StackStr, KIND_DAILY, KIND_HOURS, KIND_MINUTES,
};
use super::tab_sidebar_active::{
    hover_band, line_plan, put_group_text, render_overflow_row, render_section_header,
    section_frame, section_rows, HeaderMarks, HeaderRight,
};
use super::*;
use crate::api::schema::TabRemindInterval;
use std::fmt::Write as _;

/// The block title.
pub(super) const SCHEDULED_TITLE: &str = "Scheduled";
/// Fork (timers): the tab names, and the short forms for narrow sidebars.
pub(super) const REMINDERS_TAB: &str = "Reminders";
pub(super) const TIMERS_TAB: &str = "Timers";
const REMINDERS_SHORT: &str = "Rem";
const TIMERS_SHORT: &str = "Tim";
/// Fork (timers): the header's Timers overlay button.
pub(super) const OPEN_OVERLAY: &str = "\u{2922}"; // ⤢
/// A reminder that fired and waits for its tab to be looked at.
pub(super) const FIRED: &str = "fired";
/// The most entry lines while expanded (also the live-clock array's size).
const EXPANDED_CAP: u16 = 12;
/// The interval column's widest text (`daily`); the column takes the
/// widest shown entry's width.
const INTERVAL_CELLS: u16 = 5;
/// The when column's widest text (`in 5h59`); the column takes the widest
/// shown entry's width.
const WHEN_CELLS: u16 = 7;

/// The most entry lines the block shows (folded past it into `+N more`) at
/// a sidebar content height.
pub(super) fn scheduled_cap(content_height: u16) -> u16 {
    if content_height >= 36 {
        3
    } else {
        2
    }
}

/// The rows the block takes (rule, header, entry lines, `+N more`); 0
/// while disabled or empty.
pub(super) fn scheduled_block_rows(model: &SidebarModel, view: ScheduledView, cap: u16) -> u16 {
    let entries = if view.shows_timers(model) {
        model.timers.len()
    } else {
        model.scheduled.len()
    };
    let expanded_cap = if view.shows_timers(model) {
        super::tab_sidebar_timers::EXPANDED_CAP
    } else {
        EXPANDED_CAP
    };
    section_rows(entries, view.section(), cap, expanded_cap)
}

/// One entry's live reminder clock, read once per frame.
#[derive(Debug, Clone, Copy, Default)]
struct Clock {
    /// The reminder is in the client's map (its clock started).
    known: bool,
    lit: bool,
    next_fire: Option<std::time::Instant>,
}

/// What an entry's when column shows.
enum When {
    Nothing,
    Fired,
    Countdown(StackStr<12>),
    Daily(StackStr<8>),
}

impl When {
    fn text(&self) -> &str {
        match self {
            When::Nothing => "",
            When::Fired => FIRED,
            When::Countdown(text) => text.as_str(),
            When::Daily(text) => text.as_str(),
        }
    }
}

/// Draws the block into `rect` (already painted with the chrome background)
/// and registers its hits.
#[allow(clippy::too_many_arguments)] // the block's inputs; a struct would only rename them
pub(super) fn render_scheduled_block(
    buffer: &mut Buffer,
    rect: Rect,
    snapshot: &ClientShellSnapshot,
    model: &SidebarModel,
    view: ScheduledView,
    config: &ClientShellConfig,
    state: &ShellRenderState<'_>,
    hits: &mut ShellHitMap,
) {
    if rect.is_empty() || !view.enabled || (model.scheduled.is_empty() && model.timers.is_empty()) {
        return;
    }
    let palette = &config.palette;
    let hover = state.sidebar_hover;
    let lit_color = super::idle_reminders::ClientReminderLit::Scheduled.color(palette);
    let Some((header, lines)) = section_frame(buffer, rect, view.folded, palette) else {
        return;
    };
    // Fork (timers): the two-tab header, and the Timers rows.
    let timers_tab = view.shows_timers(model);
    if timers_tab || !model.timers.is_empty() {
        render_tabs_header(
            buffer, header, model, view, timers_tab, state, palette, hits,
        );
        if lines == 0 {
            return;
        }
        if timers_tab {
            super::tab_sidebar_timers::render_timer_rows(
                buffer,
                rect,
                header.bottom(),
                lines,
                snapshot,
                model,
                view,
                state.agent_timers,
                config,
                state,
                hits,
            );
            return;
        }
        render_reminder_rows(
            buffer, rect, header, lines, snapshot, model, view, config, state, hits,
        );
        return;
    }
    let right = if view.folded {
        // One marker per present interval kind, lit while a reminder of
        // that kind waits (one pass over the reminder map).
        let mut lit_kinds = 0u8;
        for ((endpoint_id, tab_id), reminder) in state.scheduled_reminders.iter() {
            // The focused tab's reminder is not shown as fired (as in the
            // open rows).
            if reminder.lit
                && endpoint_id == state.active_endpoint_id
                && !snapshot
                    .tabs
                    .iter()
                    .any(|tab| tab.focused && tab.tab_id == *tab_id)
            {
                if let Some((kind, _)) = interval_rank(reminder.every()) {
                    lit_kinds |= 1 << kind;
                }
            }
        }
        let mut marks = HeaderMarks::default();
        for (kind, every) in [
            (KIND_MINUTES, TabRemindInterval::M5),
            (KIND_HOURS, TabRemindInterval::H1),
            (KIND_DAILY, TabRemindInterval::Daily),
        ] {
            if model.scheduled_kinds & (1 << kind) != 0 {
                let color = if lit_kinds & (1 << kind) != 0 {
                    lit_color
                } else {
                    palette.overlay0
                };
                marks.push(super::tab_sidebar::remind_marker(every), color);
            }
        }
        HeaderRight::Marks(marks, model.scheduled.len())
    } else {
        HeaderRight::Count(model.scheduled.len())
    };
    render_section_header(
        buffer,
        header,
        SCHEDULED_TITLE,
        view.folded,
        right,
        None,
        matches!(hover, Some(SidebarHover::ScheduledHeader)),
        palette,
    );
    hits.sidebar_scheduled_header = header;
    if lines == 0 {
        return;
    }
    render_reminder_rows(
        buffer, rect, header, lines, snapshot, model, view, config, state, hits,
    );
}

/// Fork (timers): the header with both tabs: ` ▾ Reminders 2 │ Timers 5  ⤢`
/// (short names, then the shown tab alone, when narrower). The shown tab
/// is bold, the other dim; `⤢` while some agent has timers.
#[allow(clippy::too_many_arguments)] // the header's inputs; a struct would only rename them
fn render_tabs_header(
    buffer: &mut Buffer,
    row: Rect,
    model: &SidebarModel,
    view: ScheduledView,
    timers_tab: bool,
    state: &ShellRenderState<'_>,
    palette: &Palette,
    hits: &mut ShellHitMap,
) {
    let hovered = matches!(state.sidebar_hover, Some(SidebarHover::ScheduledHeader));
    if hovered {
        put_text(
            buffer,
            row.x,
            row.y,
            1,
            super::tab_sidebar_active::HOVER_BAR,
            Style::default().fg(palette.accent),
        );
    }
    let fold = if view.folded { "\u{25B8}" } else { "\u{25BE}" }; // ▸ ▾
    put_text(
        buffer,
        row.x + 1,
        row.y,
        1,
        fold,
        Style::default().fg(palette.overlay1),
    );
    hits.sidebar_scheduled_header = row;
    let mut right = row.width.saturating_sub(1);
    if !model.timers.is_empty() && row.width > 8 {
        let x = row.width.saturating_sub(2);
        put_text(
            buffer,
            row.x + x,
            row.y,
            1,
            OPEN_OVERLAY,
            Style::default().fg(palette.overlay1),
        );
        hits.sidebar_timers_open = Rect::new(row.x + x, row.y, 1, 1);
        right = x.saturating_sub(1);
    }
    let room = right.saturating_sub(3);
    let mut reminders = StackStr::<24>::new();
    let mut timers = StackStr::<24>::new();
    let counts = (model.scheduled.len().min(999), model.timers.len().min(999));
    let mut fits = |long: bool| {
        reminders = StackStr::new();
        timers = StackStr::new();
        let (r, t) = if long {
            (REMINDERS_TAB, TIMERS_TAB)
        } else {
            (REMINDERS_SHORT, TIMERS_SHORT)
        };
        let _ = write!(reminders, "{r} {}", counts.0);
        let _ = write!(timers, "{t} {}", counts.1);
        display_width(reminders.as_str()) + 3 + display_width(timers.as_str()) <= room
    };
    let both = fits(true) || fits(false);
    let shown_style = Style::default()
        .fg(if hovered {
            palette.text
        } else {
            palette.subtext0
        })
        .add_modifier(Modifier::BOLD);
    let other_style = Style::default().fg(palette.overlay1);
    let mut x = row.x + 3;
    hits.sidebar_scheduled_tabs = [Rect::default(); 2];
    for (index, (text, shown)) in [
        (reminders.as_str(), !timers_tab),
        (timers.as_str(), timers_tab),
    ]
    .into_iter()
    .enumerate()
    {
        if !both && !shown {
            continue;
        }
        let cells = display_width(text).min(room.saturating_sub(x - row.x - 3));
        put_truncated(
            buffer,
            x,
            row.y,
            cells,
            text,
            if shown { shown_style } else { other_style },
        );
        hits.sidebar_scheduled_tabs[index] = Rect::new(x, row.y, cells, 1);
        x += cells;
        if both && index == 0 {
            put_text(
                buffer,
                x + 1,
                row.y,
                1,
                "\u{2502}",
                Style::default().fg(palette.surface1),
            );
            x += 3;
        }
    }
}

/// The reminder rows (the Reminders tab).
#[allow(clippy::too_many_arguments)] // the block's inputs; a struct would only rename them
fn render_reminder_rows(
    buffer: &mut Buffer,
    rect: Rect,
    header: Rect,
    lines: u16,
    snapshot: &ClientShellSnapshot,
    model: &SidebarModel,
    view: ScheduledView,
    config: &ClientShellConfig,
    state: &ShellRenderState<'_>,
    hits: &mut ShellHitMap,
) {
    let palette = &config.palette;
    let hover = state.sidebar_hover;
    let lit_color = super::idle_reminders::ClientReminderLit::Scheduled.color(palette);
    let (shown, overflow) = line_plan(model.scheduled.len(), view.expanded, lines);
    let visible = &model.scheduled[..shown
        .min(model.scheduled.len())
        .min(usize::from(EXPANDED_CAP))];

    // The live clocks of the shown entries: one pass over the map.
    let mut clocks = [Clock::default(); EXPANDED_CAP as usize];
    for ((endpoint_id, tab_id), reminder) in state.scheduled_reminders.iter() {
        if endpoint_id != state.active_endpoint_id {
            continue;
        }
        let Some(slot) = visible.iter().position(|index| {
            snapshot
                .tabs
                .get(*index as usize)
                .is_some_and(|tab| tab.tab_id == *tab_id)
        }) else {
            continue;
        };
        clocks[slot] = Clock {
            known: true,
            lit: reminder.lit,
            next_fire: reminder.next_fire(),
        };
    }

    let mut deadline = hits.sidebar_clock_deadline;
    let mut whens: [When; EXPANDED_CAP as usize] = std::array::from_fn(|_| When::Nothing);
    for (slot, &index) in visible.iter().enumerate() {
        let Some(tab) = snapshot.tabs.get(index as usize) else {
            continue;
        };
        let clock = clocks[slot];
        whens[slot] = if !clock.known {
            When::Nothing
        } else if clock.lit && !tab.focused {
            When::Fired
        } else if tab.remind_every == Some(TabRemindInterval::Daily) {
            let mut text = StackStr::new();
            let minutes = config.daily_reminder_minutes;
            let _ = std::fmt::Write::write_fmt(
                &mut text,
                format_args!("{:02}:{:02}", (minutes / 60) % 24, minutes % 60),
            );
            When::Daily(text)
        } else {
            match clock.next_fire {
                Some(next_fire) => match next_countdown_tick(next_fire, state.now) {
                    Some(tick) => {
                        deadline = Some(deadline.map_or(tick, |current| current.min(tick)));
                        When::Countdown(format_countdown(
                            next_fire.saturating_duration_since(state.now),
                        ))
                    }
                    // Due: the reminder's own tick repaints.
                    None => When::Nothing,
                },
                None => When::Nothing,
            }
        };
    }
    hits.sidebar_clock_deadline = deadline;
    // Both columns are as wide as their widest shown text, so the label
    // keeps its cells at the default sidebar width.
    let when_cells = whens[..visible.len()]
        .iter()
        .map(|when| display_width(when.text()).min(WHEN_CELLS))
        .max()
        .unwrap_or(0);
    let interval_cells = visible
        .iter()
        .filter_map(|index| snapshot.tabs.get(*index as usize))
        .map(|tab| {
            let every = tab.remind_every.unwrap_or(TabRemindInterval::Unknown);
            display_width(every.name()).min(INTERVAL_CELLS)
        })
        .max()
        .unwrap_or(0);

    // Columns from the right: margin, when, gap, interval, gap.
    let width = rect.width;
    let mut right_edge = width.saturating_sub(1);
    let when_x = (when_cells > 0).then(|| {
        right_edge = right_edge.saturating_sub(when_cells);
        let x = right_edge;
        right_edge = right_edge.saturating_sub(1);
        x
    });
    right_edge = right_edge.saturating_sub(interval_cells);
    let interval_x = right_edge;
    let name_end = right_edge.saturating_sub(1);

    let first_y = header.bottom();
    for (slot, &index) in visible.iter().enumerate() {
        let (Some(tab), Some(facts)) = (snapshot.tabs.get(index as usize), model.tab(index)) else {
            continue;
        };
        let row = Rect::new(rect.x, first_y + slot as u16, width, 1);
        let hovered = matches!(hover, Some(SidebarHover::ScheduledEntry(id)) if *id == tab.tab_id);
        if hovered {
            hover_band(buffer, row, palette);
        }
        let every = tab.remind_every.unwrap_or(TabRemindInterval::Unknown);
        let fired = matches!(whens[slot], When::Fired);
        put_text(
            buffer,
            row.x + 3,
            row.y,
            1,
            super::tab_sidebar::remind_marker(every),
            Style::default().fg(if fired { lit_color } else { palette.overlay0 }),
        );
        let name_x = 5;
        let name_width = name_end.saturating_sub(name_x);
        let name_fg = super::tab_color::tab_label_fg(tab.color, palette).unwrap_or(palette.text);
        put_truncated(
            buffer,
            row.x + name_x,
            row.y,
            name_width,
            &tab.label,
            Style::default().fg(name_fg),
        );
        let used = display_width(&tab.label).min(name_width);
        put_group_text(
            buffer,
            row.x + name_x + used + 1,
            row.y,
            name_width.saturating_sub(used + 1),
            snapshot,
            facts,
            state.teams,
            palette,
        );
        let name = every.name();
        let name_cells = display_width(name).min(interval_cells);
        put_text(
            buffer,
            row.x + interval_x + (interval_cells - name_cells),
            row.y,
            name_cells,
            name,
            Style::default().fg(palette.overlay0),
        );
        if let Some(x) = when_x {
            let (text, style) = match &whens[slot] {
                When::Nothing => ("", Style::default()),
                When::Fired => (
                    FIRED,
                    Style::default().fg(lit_color).add_modifier(Modifier::BOLD),
                ),
                When::Countdown(text) => (text.as_str(), Style::default().fg(palette.subtext0)),
                When::Daily(text) => (text.as_str(), Style::default().fg(palette.subtext0)),
            };
            let cells = display_width(text).min(when_cells);
            put_text(
                buffer,
                row.x + x + (when_cells - cells),
                row.y,
                cells,
                text,
                style,
            );
        }
        hits.sidebar_scheduled_rows.push((row, tab.tab_id.clone()));
    }
    if let Some(hidden) = overflow {
        let row = Rect::new(rect.x, first_y + visible.len() as u16, width, 1);
        let hovered = matches!(hover, Some(SidebarHover::ScheduledMore));
        render_overflow_row(buffer, row, hidden, hovered, palette);
        hits.sidebar_scheduled_more = row;
    }
}

/// The input side of the block (`mouse.rs` calls in).
impl ClientShellState {
    /// A left press on the Scheduled block: the header folds it
    /// (persisted), the overflow row expands or shrinks it, an entry jumps
    /// to its tab. Never starts a drag. Returns whether the press was the
    /// block's.
    pub(super) fn sidebar_scheduled_press(
        &mut self,
        point: (u16, u16),
        outcome: &mut ClientShellInput,
    ) -> bool {
        // Fork (timers): `⤢` opens the Timers overlay; a tab name picks the
        // tab (persisted) and opens a folded block.
        if super::contains(self.hits.sidebar_timers_open, point) {
            self.open_timers_overlay(None, outcome);
            return true;
        }
        if let Some(index) = self
            .hits
            .sidebar_scheduled_tabs
            .iter()
            .position(|rect| super::contains(*rect, point))
        {
            use super::preferences::ScheduledTabPreference;
            self.scheduled_tab = Some(if index == 1 {
                ScheduledTabPreference::Timers
            } else {
                ScheduledTabPreference::Reminders
            });
            if self.scheduled_agents_folded == Some(true) {
                self.scheduled_agents_folded = Some(false);
            }
            outcome.repaint = true;
            self.persist_chrome_preferences(outcome);
            return true;
        }
        if self.sidebar_timers_press(point, outcome) {
            return true;
        }
        if super::contains(self.hits.sidebar_scheduled_header, point) {
            self.scheduled_agents_folded = Some(!self.scheduled_agents_folded.unwrap_or(false));
            outcome.repaint = true;
            self.persist_chrome_preferences(outcome);
            return true;
        }
        if super::contains(self.hits.sidebar_scheduled_more, point) {
            self.scheduled_expanded = !self.scheduled_expanded;
            outcome.repaint = true;
            return true;
        }
        let Some(tab_id) = self
            .hits
            .sidebar_scheduled_rows
            .iter()
            .find(|(rect, _)| super::contains(*rect, point))
            .map(|(_, tab_id)| tab_id.clone())
        else {
            return false;
        };
        self.jump_to_sidebar_tab(tab_id, outcome);
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn caps_step_down_with_height() {
        assert_eq!(scheduled_cap(45), 3);
        assert_eq!(scheduled_cap(30), 2);
        assert_eq!(scheduled_cap(12), 2);
    }
}
