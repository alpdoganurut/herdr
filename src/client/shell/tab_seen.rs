//! Fork (seen on reply): the client side of `ui.mark_seen = "reply"`, the
//! `mark_tab_seen` / `mark_tab_unseen` / `toggle_tab_seen` keys and the tab
//! menu's "Mark as read" / "Mark as unread" (both send `tab.set_seen`; the
//! server side is src/app/tab_seen.rs).
//!
//! Only in reply mode, and only against a server that advertises
//! `tab.set_seen`: in focus mode this client acknowledges whatever it puts on
//! screen (endpoint_agent_state.rs), so a read/unread mark from the server
//! would not show; the keys then send nothing and the menu offers neither
//! item.
//!
//! What applies to a tab is read from its agents in the snapshot (the
//! server's status in reply mode): a `done` agent makes "read" the action;
//! otherwise an `idle` agent makes "unread" the action; a tab whose agents all
//! work, wait on a question, are suspended or that has none offers nothing.

use super::*;
use crate::api::schema::AgentStatus;
use crate::input::KeybindAction;

/// The `seen` value marking the tab would set: `Some(true)` while it shows a
/// finished, unread agent, `Some(false)` while it has a read idle agent,
/// `None` otherwise.
pub(super) fn tab_seen_toggle_target(snapshot: &ClientShellSnapshot, tab_id: &str) -> Option<bool> {
    let statuses = || {
        snapshot
            .agents
            .iter()
            .filter(move |agent| agent.tab_id == tab_id)
            .map(|agent| agent.agent_status)
    };
    if statuses().any(|status| status == AgentStatus::Done) {
        Some(true)
    } else if statuses().any(|status| status == AgentStatus::Idle) {
        Some(false)
    } else {
        None
    }
}

fn tab_seen_method(tab_id: &str, seen: bool) -> crate::api::schema::Method {
    crate::api::schema::Method::TabSetSeen(crate::api::schema::TabSetSeenParams {
        tab_id: tab_id.to_owned(),
        seen,
    })
}

impl ClientShellState {
    /// Reply mode and a server with `tab.set_seen`.
    pub(super) fn tab_seen_offered(&self) -> bool {
        !self.config.mark_seen.on_focus()
            && self.supports_endpoint_method(&tab_seen_method("", true))
    }

    /// The tab menu's read/unread item for `tab_id`: the `seen` value it
    /// sets, `None` for no item.
    pub(super) fn tab_menu_seen_target(&self, tab_id: &str) -> Option<bool> {
        if !self.tab_seen_offered() {
            return None;
        }
        tab_seen_toggle_target(self.snapshot.as_deref()?, tab_id)
    }

    /// `tab.set_seen` for a read/unread key on the focused tab; `None` when
    /// the key does not apply (see the module docs).
    pub(super) fn tab_seen_key_method(
        &self,
        snapshot: &ClientShellSnapshot,
        tab_id: &str,
        action: KeybindAction,
    ) -> Option<crate::api::schema::Method> {
        if !self.tab_seen_offered() {
            return None;
        }
        let has = |status| {
            snapshot
                .agents
                .iter()
                .any(|agent| agent.tab_id == tab_id && agent.agent_status == status)
        };
        // Marking read a tab with nothing unread (or unread one without a
        // read idle agent) changes nothing: send nothing.
        let seen = match action {
            KeybindAction::MarkTabSeen => has(AgentStatus::Done).then_some(true)?,
            KeybindAction::MarkTabUnseen => has(AgentStatus::Idle).then_some(false)?,
            KeybindAction::ToggleTabSeen => tab_seen_toggle_target(snapshot, tab_id)?,
            _ => return None,
        };
        Some(tab_seen_method(tab_id, seen))
    }

    /// The tab menu's "Mark as read" / "Mark as unread", without focusing
    /// the tab. The dot follows with the next snapshot.
    pub(super) fn tab_menu_set_seen(
        &mut self,
        tab_id: &str,
        seen: bool,
        outcome: &mut ClientShellInput,
    ) {
        self.push_endpoint_method(tab_seen_method(tab_id, seen), outcome);
    }
}
