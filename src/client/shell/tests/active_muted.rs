//! Fork (Active muted): showing or hiding muted tabs in the tabs sidebar's
//! Active block. The header's chip (the mute mark and the muted count), its
//! right-click menu and `keys.toggle_active_muted` flip it for this client;
//! `ui.sidebar_active_muted` is the starting value and the choice is saved
//! with the client's sidebar state.
//!
//! The fixture is sidebar_active.rs's: Active lists `t_block`, `t_voice`,
//! `t_work`, `t_focus` and `t_done`; here `t_work` and `t_done` are muted.

use super::sidebar_active::{
    active_ids, active_state_with, cell, mouse, row_text, tabs_config, COLS, ROWS,
};
use super::*;
use crate::client::shell::tab_mutes::MUTED_MARK;
use crate::config::{Config, SidebarActiveMutedConfig};
use crate::server::headless::tab_mutes::TabMutesPayload;
use crossterm::event::{MouseButton, MouseEventKind};

fn mutes(revision: u64, tab_ids: &[&str]) -> TabMutesPayload {
    TabMutesPayload {
        boot_id: "boot-1".into(),
        revision,
        tab_ids: tab_ids.iter().map(|id| (*id).to_string()).collect(),
    }
}

fn muted_state_with(config: &Config, preferences: Option<&std::path::Path>) -> ClientShellState {
    let mut shell = ClientShellConfig::from_config(config);
    if let Some(path) = preferences {
        shell = shell.with_preferences_path(path.to_path_buf());
    }
    let mut state = active_state_with(shell);
    assert!(state.receive_tab_mutes(&ClientEndpointId::Local, mutes(1, &["t_work", "t_done"])));
    state
}

fn muted_state() -> ClientShellState {
    muted_state_with(&tabs_config(), None)
}

fn temp_preferences(name: &str) -> std::path::PathBuf {
    let path = std::env::temp_dir().join(format!(
        "herdr-active-muted-{name}-{}.json",
        std::process::id()
    ));
    let _ = std::fs::remove_file(&path);
    path
}

/// The chip's text and its first cell's colour.
fn chip(frame: &FrameData, state: &ClientShellState) -> (String, u32) {
    let rect = state.hits.sidebar_active_muted_chip;
    assert!(!rect.is_empty(), "the chip is drawn");
    (row_text(frame, rect), cell(frame, rect.x, rect.y).fg)
}

fn color(color: ratatui::style::Color) -> u32 {
    crate::protocol::color_to_u32(color)
}

#[test]
fn shown_muted_tabs_stay_listed_and_the_dim_chip_counts_them() {
    let mut state = muted_state();
    let frame = state.compose(COLS, ROWS).expect("composed frame");
    assert_eq!(
        active_ids(&state),
        ["t_block", "t_voice", "t_work", "t_focus", "t_done"]
    );
    assert_eq!(state.sidebar_model.active_muted, 2);
    let (text, fg) = chip(&frame, &state);
    assert_eq!(text, format!("{MUTED_MARK}2"));
    assert_eq!(fg, color(state.config.palette.overlay0), "dim while shown");
    // The chip ends at cw - 2; the count sits left of it, one blank between.
    let header = state.hits.sidebar_active_header;
    let rect = state.hits.sidebar_active_muted_chip;
    assert_eq!(rect.right(), header.right() - 1);
    assert_eq!(cell(&frame, rect.x - 1, header.y).symbol, " ");
    assert_eq!(cell(&frame, rect.x - 2, header.y).symbol, "5");
    assert!(row_text(&frame, header).contains("Active"));
}

#[test]
fn fork_smoke_a_chip_click_hides_muted_tabs_rebuilds_once_and_keeps_the_fold() {
    let mut state = muted_state();
    state.compose(COLS, ROWS).expect("composed frame");
    let builds = state.sidebar_model.builds;
    let rect = state.hits.sidebar_active_muted_chip;
    let outcome = mouse(
        &mut state,
        MouseEventKind::Down(MouseButton::Left),
        rect.x,
        rect.y,
    );
    assert!(outcome.repaint);
    assert_eq!(state.active_muted, Some(SidebarActiveMutedConfig::Hide));
    assert_eq!(state.active_agents_folded, None, "the chip does not fold");
    let frame = state.compose(COLS, ROWS).expect("composed frame");
    assert_eq!(state.sidebar_model.builds, builds + 1, "one rebuild");
    assert_eq!(active_ids(&state), ["t_block", "t_voice", "t_focus"]);
    assert_eq!(state.sidebar_model.active_muted, 2, "still counted");
    let (text, fg) = chip(&frame, &state);
    assert_eq!(text, format!("{MUTED_MARK}2"), "the hidden count");
    assert_eq!(fg, color(state.config.palette.accent), "lit while hidden");
    let header = state.hits.sidebar_active_header;
    let rect = state.hits.sidebar_active_muted_chip;
    assert_eq!(
        cell(&frame, rect.x - 2, header.y).symbol,
        "3",
        "shown count"
    );
    for _ in 0..3 {
        state.compose(COLS, ROWS).expect("composed frame");
    }
    assert_eq!(state.sidebar_model.builds, builds + 1, "frames reuse it");

    // A click on the title still folds; the folded header keeps the chip.
    mouse(
        &mut state,
        MouseEventKind::Down(MouseButton::Left),
        header.x + 4,
        header.y,
    );
    assert_eq!(state.active_agents_folded, Some(true));
    let frame = state.compose(COLS, ROWS).expect("composed frame");
    assert!(state.hits.sidebar_active_rows.is_empty());
    let (text, _) = chip(&frame, &state);
    assert_eq!(text, format!("{MUTED_MARK}2"));

    // Clicking the chip again shows them.
    let rect = state.hits.sidebar_active_muted_chip;
    mouse(
        &mut state,
        MouseEventKind::Down(MouseButton::Left),
        rect.x + 1,
        rect.y,
    );
    assert_eq!(state.active_muted, Some(SidebarActiveMutedConfig::Show));
    assert_eq!(state.active_agents_folded, Some(true), "still folded");
}

#[test]
fn every_active_tab_muted_and_hidden_keeps_the_header_and_its_chip() {
    let mut state = muted_state();
    assert!(state.receive_tab_mutes(
        &ClientEndpointId::Local,
        mutes(2, &["t_block", "t_voice", "t_work", "t_focus", "t_done"])
    ));
    state.active_muted = Some(SidebarActiveMutedConfig::Hide);
    state.sidebar_model.mark_dirty();
    let frame = state.compose(COLS, ROWS).expect("composed frame");
    assert!(state.sidebar_model.active.is_empty());
    assert!(state.hits.sidebar_active_rows.is_empty());
    assert_eq!(state.hits.sidebar_active_more, Rect::default());
    let header = state.hits.sidebar_active_header;
    assert!(!header.is_empty(), "the header stays");
    assert!(row_text(&frame, header).contains("Active"));
    let (text, fg) = chip(&frame, &state);
    assert_eq!(text, format!("{MUTED_MARK}5"));
    assert_eq!(fg, color(state.config.palette.accent));
    let rect = state.hits.sidebar_active_muted_chip;
    assert_eq!(cell(&frame, rect.x - 2, header.y).symbol, "0");
    mouse(
        &mut state,
        MouseEventKind::Down(MouseButton::Left),
        rect.x,
        rect.y,
    );
    state.compose(COLS, ROWS).expect("composed frame");
    assert_eq!(active_ids(&state).len(), 5, "back again");
}

#[test]
fn no_muted_tab_draws_no_chip() {
    let mut state = muted_state();
    assert!(state.receive_tab_mutes(&ClientEndpointId::Local, mutes(2, &[])));
    state.compose(COLS, ROWS).expect("composed frame");
    assert_eq!(state.sidebar_model.active_muted, 0);
    assert_eq!(state.hits.sidebar_active_muted_chip, Rect::default());
    // A muted tab outside Active (the idle `t_home`) is not counted.
    assert!(state.receive_tab_mutes(&ClientEndpointId::Local, mutes(3, &["t_home"])));
    state.compose(COLS, ROWS).expect("composed frame");
    assert_eq!(state.sidebar_model.active_muted, 0);
    assert_eq!(state.hits.sidebar_active_muted_chip, Rect::default());
}

#[test]
fn fork_smoke_the_config_starts_hidden_and_the_toggle_is_saved_and_wins_after_a_restart() {
    let path = temp_preferences("persist");
    let mut config = tabs_config();
    config.ui.sidebar_active_muted = SidebarActiveMutedConfig::Hide;
    let mut state = muted_state_with(&config, Some(&path));
    state.compose(COLS, ROWS).expect("composed frame");
    assert_eq!(active_ids(&state), ["t_block", "t_voice", "t_focus"]);
    assert_eq!(state.active_muted, None, "the config's starting value");

    let mut outcome = ClientShellInput::default();
    state.record_binding(
        crate::input::KeybindMatch::Action(crate::input::KeybindAction::ToggleActiveMuted),
        &mut outcome,
    );
    assert!(outcome.repaint);
    assert!(endpoint_methods_empty(&outcome), "client-only");
    state.compose(COLS, ROWS).expect("composed frame");
    assert_eq!(active_ids(&state).len(), 5);
    let saved = preferences::load(&path).expect("saved");
    assert_eq!(saved.active_muted, Some(SidebarActiveMutedConfig::Show));
    let raw = std::fs::read_to_string(&path).expect("preferences file");
    assert!(raw.contains("\"active_muted\": \"show\""), "{raw}");

    // A new client with the same config starts from the saved choice.
    let mut restored = muted_state_with(&config, Some(&path));
    assert_eq!(restored.active_muted, Some(SidebarActiveMutedConfig::Show));
    restored.compose(COLS, ROWS).expect("composed frame");
    assert_eq!(active_ids(&restored).len(), 5);
    std::fs::remove_file(path).expect("remove preferences");
}

fn endpoint_methods_empty(outcome: &ClientShellInput) -> bool {
    super::sidebar_active::endpoint_methods(outcome).is_empty()
}

#[test]
fn the_header_menu_offers_show_muted_tabs_and_flips_it() {
    let mut state = muted_state();
    state.compose(COLS, ROWS).expect("composed frame");
    let header = state.hits.sidebar_active_header;
    mouse(
        &mut state,
        MouseEventKind::Down(MouseButton::Right),
        header.x + 4,
        header.y,
    );
    let items = match state.overlay.as_ref() {
        Some(ClientShellOverlay::ContextMenu(menu)) => {
            assert!(matches!(
                menu.target,
                ClientContextMenuTarget::ActiveHeader { muted_shown: true }
            ));
            menu.items()
        }
        _ => panic!("the Active header menu"),
    };
    assert_eq!(items.len(), 1);
    assert_eq!(items[0].label, "Show muted tabs");
    // The open menu draws its item.
    let frame = state.compose(COLS, ROWS).expect("composed frame");
    let drawn = (0..ROWS)
        .map(|y| row_text(&frame, Rect::new(0, y, COLS, 1)))
        .collect::<Vec<_>>()
        .join("\n");
    assert!(drawn.contains("Show muted tabs"), "{drawn}");
    assert_eq!(items[0].action, ClientContextMenuAction::ToggleActiveMuted);
    let mut outcome = ClientShellInput::default();
    state.activate_context_menu_item(0, &mut outcome);
    assert!(state.overlay.is_none());
    assert_eq!(state.active_muted, Some(SidebarActiveMutedConfig::Hide));
    assert!(endpoint_methods_empty(&outcome));
    state.compose(COLS, ROWS).expect("composed frame");
    assert_eq!(active_ids(&state), ["t_block", "t_voice", "t_focus"]);

    // Reopened, the toggle shows the hidden state (the shorter block moved
    // the header).
    let header = state.hits.sidebar_active_header;
    mouse(
        &mut state,
        MouseEventKind::Down(MouseButton::Right),
        header.x + 4,
        header.y,
    );
    match state.overlay.as_ref() {
        Some(ClientShellOverlay::ContextMenu(menu)) => assert!(matches!(
            menu.target,
            ClientContextMenuTarget::ActiveHeader { muted_shown: false }
        )),
        _ => panic!("the Active header menu"),
    }
}

#[test]
fn a_config_reload_keeps_the_clients_choice() {
    let mut state = muted_state();
    let mut outcome = ClientShellInput::default();
    state.toggle_active_muted(&mut outcome);
    assert!(state.active_muted_hidden());
    // The config default changes under it: the client's choice still wins.
    state.config.sidebar_active_muted = SidebarActiveMutedConfig::Show;
    assert!(state.active_muted_hidden());
    state.active_muted = None;
    assert!(!state.active_muted_hidden(), "untoggled follows the config");
}
