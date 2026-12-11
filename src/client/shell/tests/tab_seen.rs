//! Fork (seen on reply): the tab menu's "Mark as read" / "Mark as unread"
//! and the read/unread keys (src/client/shell/tab_seen.rs).
//!
//! The fixture is sidebar_active.rs's (`t_done` finished, `t_home` idle,
//! `t_focus` working and focused, all on the `boot-1` server).

use super::sidebar_active::{active_state_with, endpoint_methods, tabs_config};
use super::*;
use crate::api::schema::Method;
use crate::input::KeybindAction;

fn state(mark_seen: crate::config::MarkSeenConfig) -> ClientShellState {
    let mut config = tabs_config();
    config.ui.mark_seen = mark_seen;
    active_state_with(ClientShellConfig::from_config(&config))
}

fn open_menu(state: &mut ClientShellState, tab_id: &str) -> Vec<ClientContextMenuItem> {
    state.overlay = None;
    state.open_tab_context_menu(tab_id.into(), 40, 1);
    match state.overlay.as_ref() {
        Some(ClientShellOverlay::ContextMenu(menu)) => menu.items(),
        _ => panic!("tab context menu"),
    }
}

fn seen_items(items: &[ClientContextMenuItem]) -> Vec<String> {
    items
        .iter()
        .filter(|item| {
            matches!(
                item.action,
                ClientContextMenuAction::MarkRead | ClientContextMenuAction::MarkUnread
            )
        })
        .map(|item| item.label.to_string())
        .collect()
}

#[test]
fn reply_mode_menu_offers_whichever_applies_and_sends_tab_set_seen() {
    let mut state = state(crate::config::MarkSeenConfig::Reply);

    let items = open_menu(&mut state, "t_done");
    assert_eq!(seen_items(&items), ["Mark as read"]);
    let index = items
        .iter()
        .position(|item| item.action == ClientContextMenuAction::MarkRead)
        .unwrap();
    let mut outcome = ClientShellInput::default();
    state.activate_context_menu_item(index, &mut outcome);
    assert!(matches!(
        endpoint_methods(&outcome)[..],
        [Method::TabSetSeen(params)] if params.tab_id == "t_done" && params.seen
    ));

    let items = open_menu(&mut state, "t_home");
    assert_eq!(seen_items(&items), ["Mark as unread"]);
    let index = items
        .iter()
        .position(|item| item.action == ClientContextMenuAction::MarkUnread)
        .unwrap();
    let mut outcome = ClientShellInput::default();
    state.activate_context_menu_item(index, &mut outcome);
    assert!(matches!(
        endpoint_methods(&outcome)[..],
        [Method::TabSetSeen(params)] if params.tab_id == "t_home" && !params.seen
    ));

    // A working, blocked or suspended agent has nothing to mark.
    for tab_id in ["t_focus", "t_block", "t_park"] {
        assert!(
            seen_items(&open_menu(&mut state, tab_id)).is_empty(),
            "{tab_id}"
        );
    }

    // A server without `tab.set_seen` gets no item.
    state.set_endpoint_methods(Some(vec!["tab.focus".into()]));
    assert!(seen_items(&open_menu(&mut state, "t_done")).is_empty());
}

#[test]
fn focus_mode_offers_no_seen_items_and_the_keys_send_nothing() {
    let mut state = state(crate::config::MarkSeenConfig::Focus);
    assert!(seen_items(&open_menu(&mut state, "t_done")).is_empty());
    assert!(seen_items(&open_menu(&mut state, "t_home")).is_empty());
    let snapshot = state.snapshot.as_deref().unwrap().clone();
    for action in [
        KeybindAction::MarkTabSeen,
        KeybindAction::MarkTabUnseen,
        KeybindAction::ToggleTabSeen,
    ] {
        assert!(state
            .tab_seen_key_method(&snapshot, "t_done", action)
            .is_none());
    }
}

#[test]
fn reply_mode_keys_mark_read_unread_and_toggle() {
    let state = state(crate::config::MarkSeenConfig::Reply);
    let snapshot = state.snapshot.as_deref().unwrap().clone();
    let seen = |tab_id: &str, action| match state.tab_seen_key_method(&snapshot, tab_id, action) {
        Some(Method::TabSetSeen(params)) => {
            assert_eq!(params.tab_id, tab_id);
            Some(params.seen)
        }
        Some(other) => panic!("unexpected {other:?}"),
        None => None,
    };
    assert_eq!(seen("t_done", KeybindAction::ToggleTabSeen), Some(true));
    assert_eq!(seen("t_home", KeybindAction::ToggleTabSeen), Some(false));
    assert_eq!(seen("t_focus", KeybindAction::ToggleTabSeen), None);
    assert_eq!(seen("t_done", KeybindAction::MarkTabSeen), Some(true));
    assert_eq!(
        seen("t_home", KeybindAction::MarkTabSeen),
        None,
        "nothing unread"
    );
    assert_eq!(seen("t_home", KeybindAction::MarkTabUnseen), Some(false));
    assert_eq!(
        seen("t_done", KeybindAction::MarkTabUnseen),
        None,
        "nothing read"
    );
}
