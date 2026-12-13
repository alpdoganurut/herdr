//! Fork (timers): the Scheduled block's Timers tab (rows, chips, times,
//! narrow widths, tab switching), the `›` popover (click only) and the
//! Timers overlay, over sidebar_active.rs's fixture.

use std::time::{Duration, Instant};

use super::sidebar_active::{
    active_snapshot, active_state, active_state_with, endpoint_methods, mouse, row_text,
    tabs_config, COLS, ROWS,
};
use super::*;
use crate::api::schema::{
    AgentTimerCron, AgentTimerKind, AgentTimerWait, AgentTimersInfo, Method, TabRemindInterval,
};
use crate::server::headless::agent_timers::AgentTimersPayload;
use crossterm::event::{MouseButton, MouseEventKind};

const SERVER_NOW: u64 = 1_797_169_920_000;

fn cron(
    id: &str,
    kind: AgentTimerKind,
    schedule: &str,
    minutes: u64,
    what: &str,
) -> AgentTimerCron {
    AgentTimerCron {
        id: Some(id.into()),
        kind,
        schedule: schedule.into(),
        human: None,
        next_fire_at_ms: Some(SERVER_NOW + minutes * 60_000),
        approx: false,
        prompt: Some(what.into()),
        reason: None,
    }
}

fn wait(id: &str, kind: &str, what: &str, minutes_ago: u64) -> AgentTimerWait {
    AgentTimerWait {
        id: id.into(),
        kind: kind.into(),
        description: Some(what.into()),
        command: None,
        since_ms: SERVER_NOW - minutes_ago * 60_000,
    }
}

fn info(tab: &str, crons: Vec<AgentTimerCron>, waits: Vec<AgentTimerWait>) -> AgentTimersInfo {
    AgentTimersInfo {
        pane_id: tab.replacen("t_", "p_", 1),
        tab_id: tab.into(),
        workspace_id: String::new(),
        name: None,
        tab_label: None,
        group_label: None,
        schedules: crons,
        waits,
    }
}

/// `t_work`: a loop in 3 minutes and a shell; `t_home`: a wake in 73
/// minutes; `t_done`: two waits only; `t_block`: a cron in 3 hours.
fn payload(revision: u64) -> AgentTimersPayload {
    AgentTimersPayload {
        boot_id: "boot-1".into(),
        revision,
        server_now_unix_ms: SERVER_NOW,
        agents: vec![
            info(
                "t_done",
                Vec::new(),
                vec![
                    wait("w1", "workflow", "review-round-4 3/5", 54),
                    wait("a1", "subagent", "lane-R reviewer", 46),
                ],
            ),
            info(
                "t_home",
                vec![cron(
                    "9d64",
                    AgentTimerKind::Wake,
                    "5 15 * * *",
                    73,
                    "check lane R merge",
                )],
                Vec::new(),
            ),
            info(
                "t_work",
                vec![cron(
                    "ca70",
                    AgentTimerKind::Loop,
                    "*/30 * * * *",
                    3,
                    "roll up lane reports",
                )],
                vec![wait("bz9", "shell", "cargo nextest run lane_r", 12)],
            ),
            info(
                "t_block",
                vec![cron(
                    "c1",
                    AgentTimerKind::Cron,
                    "0 9 * * 1-5",
                    180,
                    "release sweep",
                )],
                Vec::new(),
            ),
        ],
    }
}

fn timers_state() -> ClientShellState {
    let mut state = active_state();
    // Past the block's line cap (`+N more`).
    state.scheduled_expanded = true;
    assert!(state.receive_agent_timers(&ClientEndpointId::Local, payload(1)));
    state
}

fn timer_row(state: &ClientShellState, pane: &str) -> Rect {
    state
        .hits
        .sidebar_timers_rows
        .iter()
        .find(|(_, id, _)| id == pane)
        .map(|(rect, _, _)| *rect)
        .unwrap_or_else(|| panic!("a Timers row for {pane}"))
}

fn timer_panes(state: &ClientShellState) -> Vec<&str> {
    state
        .hits
        .sidebar_timers_rows
        .iter()
        .map(|(_, id, _)| id.as_str())
        .collect()
}

#[test]
fn timers_rows_sort_by_next_fire_with_chips_times_and_details_buttons() {
    let mut state = timers_state();
    let now = Instant::now();
    state.sidebar_clock = Some(now);
    let frame = state.compose(COLS, ROWS).expect("composed frame");
    // Without reminders the block shows its Timers tab; the header names
    // both.
    let header = row_text(&frame, state.hits.sidebar_scheduled_header);
    assert!(
        header.contains("Reminders 0")
            && header.contains("Timers 4")
            && header.contains("\u{2922}"),
        "{header:?}"
    );
    assert_eq!(
        timer_panes(&state),
        ["p_work", "p_home", "p_block", "p_done"],
        "soonest first, waits only last"
    );
    let work = row_text(&frame, timer_row(&state, "p_work"));
    assert!(
        work.contains("old work") && work.contains("\u{27F3}1") && work.contains("\u{22EF}1"),
        "{work:?}"
    );
    assert!(
        work.contains("in 3m") && work.trim_end().ends_with('\u{203A}'),
        "{work:?}"
    );
    let home = row_text(&frame, timer_row(&state, "p_home"));
    assert!(home.contains("\u{29D6}1"), "{home:?}");
    assert!(
        !home.contains("in "),
        "beyond five minutes: the clock {home:?}"
    );
    let done = row_text(&frame, timer_row(&state, "p_done"));
    assert!(
        done.contains("\u{22EF}2") && !done.contains(':'),
        "{done:?}"
    );
    // The countdown wakes the minute clock.
    assert!(state.hits.sidebar_clock_deadline.is_some());
    assert_eq!(state.hits.sidebar_timers_details.len(), 4);
}

#[test]
fn narrow_sidebars_drop_the_chips_before_the_name() {
    let mut state = timers_state();
    state.sidebar_width = 22;
    state.sidebar_clock = Some(Instant::now());
    let frame = state.compose(COLS, ROWS).expect("composed frame");
    let row = timer_row(&state, "p_work");
    let text = row_text(&frame, row);
    assert!(text.contains("old w"), "the name keeps its cells: {text:?}");
    assert!(
        text.contains("in 3m") && text.contains('\u{203A}'),
        "{text:?}"
    );
    let header = row_text(&frame, state.hits.sidebar_scheduled_header);
    assert!(header.contains("Tim"), "{header:?}");
}

#[test]
fn the_header_tabs_switch_and_the_pick_is_persisted() {
    let path = std::env::temp_dir().join(format!(
        "herdr-sidebar-timers-preferences-{}.json",
        std::process::id()
    ));
    let _ = std::fs::remove_file(&path);
    let mut state = active_state_with(
        ClientShellConfig::from_config(&tabs_config()).with_preferences_path(path.clone()),
    );
    let mut snapshot = active_snapshot();
    snapshot.tabs[0].remind_every = Some(TabRemindInterval::M5);
    state.set_snapshot(Box::new(snapshot));
    state.scheduled_expanded = true;
    assert!(state.receive_agent_timers(&ClientEndpointId::Local, payload(1)));
    state.compose(COLS, ROWS).expect("composed frame");
    // Reminders first: the reminder row, no Timers rows.
    assert_eq!(state.hits.sidebar_scheduled_rows.len(), 1);
    assert!(state.hits.sidebar_timers_rows.is_empty());
    let timers_tab = state.hits.sidebar_scheduled_tabs[1];
    assert!(!timers_tab.is_empty());
    let outcome = mouse(
        &mut state,
        MouseEventKind::Down(MouseButton::Left),
        timers_tab.x + 1,
        timers_tab.y,
    );
    assert!(outcome.repaint);
    assert_eq!(
        state.scheduled_tab,
        Some(preferences::ScheduledTabPreference::Timers)
    );
    assert_eq!(
        state.scheduled_agents_folded, None,
        "a tab pick never folds"
    );
    state.compose(COLS, ROWS).expect("composed frame");
    assert!(state.hits.sidebar_scheduled_rows.is_empty());
    assert_eq!(state.hits.sidebar_timers_rows.len(), 4);
    let saved = preferences::load(&path).expect("saved");
    assert_eq!(
        saved.scheduled_tab,
        Some(preferences::ScheduledTabPreference::Timers)
    );
    // The rest of the header still folds.
    let header = state.hits.sidebar_scheduled_header;
    mouse(
        &mut state,
        MouseEventKind::Down(MouseButton::Left),
        header.x + 1,
        header.y,
    );
    assert_eq!(state.scheduled_agents_folded, Some(true));
    // Picking Reminders back.
    state.compose(COLS, ROWS).expect("composed frame");
    let reminders_tab = state.hits.sidebar_scheduled_tabs[0];
    mouse(
        &mut state,
        MouseEventKind::Down(MouseButton::Left),
        reminders_tab.x,
        reminders_tab.y,
    );
    assert_eq!(
        state.scheduled_agents_folded,
        Some(false),
        "a pick opens it"
    );
    state.compose(COLS, ROWS).expect("composed frame");
    assert_eq!(state.hits.sidebar_scheduled_rows.len(), 1);
    std::fs::remove_file(path).expect("remove preferences");
}

#[test]
fn fork_smoke_hovering_never_opens_the_popover_and_a_click_on_details_does() {
    let mut state = timers_state();
    state.compose(COLS, ROWS).expect("composed frame");
    let row = timer_row(&state, "p_work");
    let details = state.hits.sidebar_timers_details[0].0;
    mouse(&mut state, MouseEventKind::Moved, details.x, details.y);
    assert!(state.overlay.is_none(), "hover highlights only");
    assert!(matches!(
        state.sidebar_hover,
        Some(super::super::sidebar_model::SidebarHover::TimersDetails(ref pane)) if pane == "p_work"
    ));
    // The row body opens the agent's pane.
    let outcome = mouse(
        &mut state,
        MouseEventKind::Down(MouseButton::Left),
        row.x + 6,
        row.y,
    );
    assert!(state.overlay.is_none());
    assert!(
        matches!(endpoint_methods(&outcome)[..], [Method::PaneFocus(ref target)] if target.pane_id == "p_work"),
        "{:?}",
        endpoint_methods(&outcome)
    );
    // `›` opens the popover beside the row.
    state.compose(COLS, ROWS).expect("composed frame");
    let details = state.hits.sidebar_timers_details[0].0;
    mouse(
        &mut state,
        MouseEventKind::Down(MouseButton::Left),
        details.x,
        details.y,
    );
    assert!(matches!(
        state.overlay,
        Some(ClientShellOverlay::Timers(ref overlay))
            if matches!(overlay.mode, super::super::timers_overlay::TimersOverlayMode::Popover { ref pane_id, .. } if pane_id == "p_work")
    ));
    let frame = state.compose(COLS, ROWS).expect("composed frame");
    let popup = state.hits.timers_overlay_popup;
    assert!(popup.x >= row.right(), "beside the sidebar row");
    let text: String = (popup.y..popup.bottom())
        .map(|y| row_text(&frame, Rect::new(popup.x, y, popup.width, 1)) + "\n")
        .collect();
    assert!(
        text.contains("scheduled") && text.contains("roll up lane reports"),
        "{text}"
    );
    assert!(
        text.contains("waiting") && text.contains("cargo nextest run lane_r"),
        "{text}"
    );
    assert!(
        text.contains("open tab") && text.contains("open in overlay"),
        "{text}"
    );
    // `open in overlay`: the overlay filtered to the agent.
    let open = state
        .hits
        .timers_overlay
        .iter()
        .find(|(_, hit)| {
            matches!(
                hit,
                super::super::timers_overlay::TimersOverlayHit::OpenOverlay { .. }
            )
        })
        .map(|(rect, _)| *rect)
        .expect("the overlay button");
    mouse(
        &mut state,
        MouseEventKind::Down(MouseButton::Left),
        open.x,
        open.y,
    );
    let frame = state.compose(COLS, ROWS).expect("composed frame");
    let popup = state.hits.timers_overlay_popup;
    let text: String = (popup.y..popup.bottom())
        .map(|y| row_text(&frame, Rect::new(popup.x, y, popup.width, 1)) + "\n")
        .collect();
    assert!(text.contains("agent: old work"), "{text}");
    assert!(!text.contains("release sweep"), "filtered: {text}");
    // The chip's ✕ clears the filter.
    let chip = state
        .hits
        .timers_overlay
        .iter()
        .find(|(_, hit)| *hit == super::super::timers_overlay::TimersOverlayHit::ClearFilter)
        .map(|(rect, _)| *rect)
        .expect("the filter chip");
    mouse(
        &mut state,
        MouseEventKind::Down(MouseButton::Left),
        chip.x,
        chip.y,
    );
    let frame = state.compose(COLS, ROWS).expect("composed frame");
    let popup = state.hits.timers_overlay_popup;
    let text: String = (popup.y..popup.bottom())
        .map(|y| row_text(&frame, Rect::new(popup.x, y, popup.width, 1)) + "\n")
        .collect();
    assert!(text.contains("release sweep"), "{text}");
    // A click outside closes it.
    mouse(&mut state, MouseEventKind::Down(MouseButton::Left), 0, 0);
    assert!(state.overlay.is_none());
}

#[test]
fn fork_smoke_the_overlay_lists_next_two_hours_by_hour_later_waiting_and_services() {
    let mut state = timers_state();
    let mut outcome = ClientShellInput::default();
    state.open_timers_overlay(None, &mut outcome);
    assert!(outcome.repaint);
    let frame = state.compose(COLS, ROWS).expect("composed frame");
    let popup = state.hits.timers_overlay_popup;
    let lines: Vec<String> = (popup.y..popup.bottom())
        .map(|y| row_text(&frame, Rect::new(popup.x, y, popup.width, 1)))
        .collect();
    let text = lines.join("\n");
    for expected in [
        "Timers",
        "Next 2 h",
        "TIME",
        "Later",
        "release sweep",
        "Waiting",
        "grouped by agent, oldest first",
        "review-round-4 3/5",
        "Services",
        "no services report here yet",
        "now ",
    ] {
        assert!(text.contains(expected), "{expected:?} in\n{text}");
    }
    let position = |needle: &str| lines.iter().position(|line| line.contains(needle)).unwrap();
    assert!(position("roll up lane reports") < position("check lane R merge"));
    assert!(position("check lane R merge") < position("Later"));
    assert!(position("Later") < position("release sweep"));
    assert!(
        text.contains("before ") || text.contains(":00 \u{2013} "),
        "hour bands\n{text}"
    );
    // A row opens its agent's tab and closes the overlay.
    let (rect, _) = state
        .hits
        .timers_overlay
        .iter()
        .find(|(_, hit)| {
            matches!(hit, super::super::timers_overlay::TimersOverlayHit::OpenTab { pane_id } if pane_id == "p_block")
        })
        .cloned()
        .expect("a row for p_block");
    mouse(
        &mut state,
        MouseEventKind::Down(MouseButton::Left),
        rect.x + 4,
        rect.y,
    );
    assert!(state.overlay.is_none());
}

#[test]
fn the_open_timers_key_and_esc() {
    let mut config = tabs_config();
    config.keys.open_timers = crate::config::BindingConfig::one("alt+t");
    let mut state = active_state_with(ClientShellConfig::from_config(&config));
    state.receive_agent_timers(&ClientEndpointId::Local, payload(1));
    let outcome =
        state.handle_raw_events(vec![RawInputEvent::Key(crate::input::TerminalKey::new(
            crossterm::event::KeyCode::Char('t'),
            crossterm::event::KeyModifiers::ALT,
        ))]);
    assert!(outcome.repaint);
    assert!(matches!(state.overlay, Some(ClientShellOverlay::Timers(_))));
    state.handle_raw_events(vec![RawInputEvent::Key(crate::input::TerminalKey::new(
        crossterm::event::KeyCode::Esc,
        crossterm::event::KeyModifiers::empty(),
    ))]);
    assert!(state.overlay.is_none());
}

#[test]
fn the_model_rebuilds_on_a_push_only_and_an_older_push_is_ignored() {
    let mut state = timers_state();
    state.compose(COLS, ROWS).expect("composed frame");
    let builds = state.sidebar_model.builds;
    state.sidebar_clock = Some(Instant::now() + Duration::from_secs(120));
    state.compose(COLS, ROWS).expect("composed frame");
    assert_eq!(
        state.sidebar_model.builds, builds,
        "a clock tick never rebuilds"
    );
    assert!(!state.receive_agent_timers(&ClientEndpointId::Local, payload(1)));
    let mut next = payload(2);
    next.agents.truncate(1);
    assert!(state.receive_agent_timers(&ClientEndpointId::Local, next));
    state.compose(COLS, ROWS).expect("composed frame");
    assert_eq!(state.sidebar_model.builds, builds + 1);
    assert_eq!(timer_panes(&state), ["p_done"]);
}

// Audit: the popover and overlay show only the shown server boot's timers.
#[test]
fn the_overlay_ignores_timers_of_another_boot() {
    let mut state = timers_state();
    let mut stale = payload(7);
    stale.boot_id = "boot-old".into();
    state.agent_timers.insert(
        ClientEndpointId::Local,
        super::super::agent_timers::ClientAgentTimersState::from_payload(
            stale,
            Instant::now(),
            SERVER_NOW,
            0,
        ),
    );
    let mut outcome = ClientShellInput::default();
    state.open_timers_overlay(None, &mut outcome);
    let frame = state.compose(COLS, ROWS).expect("composed frame");
    let popup = state.hits.timers_overlay_popup;
    let text: String = (popup.y..popup.bottom())
        .map(|y| row_text(&frame, Rect::new(popup.x, y, popup.width, 1)) + "\n")
        .collect();
    assert!(!text.contains("roll up lane reports"), "{text}");
    assert!(
        text.contains("nothing fires in the next two hours"),
        "{text}"
    );
}

// Audit: due fires get their own band before the hour bands.
#[test]
fn due_fires_have_their_own_band_first() {
    let mut state = active_state();
    let mut due = payload(1);
    due.agents[2].schedules[0].next_fire_at_ms = Some(SERVER_NOW - 60_000);
    due.agents[2]
        .schedules
        .push(cron("soon", AgentTimerKind::Wake, "", 2, "soon after"));
    assert!(state.receive_agent_timers(&ClientEndpointId::Local, due));
    let mut outcome = ClientShellInput::default();
    state.open_timers_overlay(None, &mut outcome);
    let frame = state.compose(COLS, ROWS).expect("composed frame");
    let popup = state.hits.timers_overlay_popup;
    let lines: Vec<String> = (popup.y..popup.bottom())
        .map(|y| row_text(&frame, Rect::new(popup.x, y, popup.width, 1)))
        .collect();
    let position = |needle: &str| {
        lines
            .iter()
            .position(|line| line.contains(needle))
            .unwrap_or_else(|| panic!("{needle} in\n{}", lines.join("\n")))
    };
    let due_band = lines
        .iter()
        .position(|line| {
            line.trim_start_matches('\u{2502}')
                .trim()
                .starts_with("due")
        })
        .expect("a due band");
    assert!(due_band < position("roll up lane reports"));
    assert!(position("roll up lane reports") < position("soon after"));
    let hour_band = lines
        .iter()
        .position(|line| line.contains("before ") || line.contains(":00 \u{2013} "))
        .expect("an hour band");
    assert!(position("roll up lane reports") < hour_band && hour_band < position("soon after"));
}

// Audit: on a short terminal the popover shows fewer rows (`+N more`) and
// its buttons never overwrite one.
#[test]
fn a_short_terminal_clamps_the_popover() {
    let mut state = timers_state();
    let mut many = payload(2);
    for index in 0..6 {
        many.agents[2].schedules.push(cron(
            &format!("x{index}"),
            AgentTimerKind::Cron,
            "0 9 * * 1-5",
            200 + index,
            &format!("row {index}"),
        ));
    }
    assert!(state.receive_agent_timers(&ClientEndpointId::Local, many));
    let rows = 12;
    state.compose(COLS, rows).expect("composed frame");
    let anchor = Rect::new(0, rows - 3, 30, 1);
    let mut outcome = ClientShellInput::default();
    state.open_timers_popover("p_work".into(), anchor, &mut outcome);
    let frame = state.compose(COLS, rows).expect("composed frame");
    let popup = state.hits.timers_overlay_popup;
    assert!(popup.bottom() <= rows, "{popup:?}");
    let lines: Vec<String> = (popup.y..popup.bottom())
        .map(|y| row_text(&frame, Rect::new(popup.x, y, popup.width, 1)))
        .collect();
    let text = lines.join("\n");
    assert!(text.contains("more in the overlay"), "{text}");
    let buttons = lines
        .iter()
        .position(|line| line.contains("open tab"))
        .expect("the buttons");
    assert_eq!(buttons, lines.len() - 2, "the last inner row\n{text}");
    assert!(!lines[buttons].contains("row "), "{text}");
}
