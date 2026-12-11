//! Fork (seen on reply): `tab.set_seen` and the reply hook behind
//! `ui.mark_seen = "reply"`.
//!
//! A finished agent's pane is unseen (`PaneState.seen == false`, status
//! `done`, the teal dot) until something marks it seen. Upstream (and the
//! default `"focus"` mode) marks a tab seen whenever it is focused. In
//! `"reply"` mode focusing never does (src/app/actions.rs gates
//! `mark_active_tab_seen`, `switch_workspace` / `switch_workspace_tab` and the
//! completion in the tab on screen); a tab becomes seen only when
//!
//! - the user submits input to one of its panes: an unmodified Enter key
//!   press from a client shell, or a CR typed through a terminal attach,
//!   outside a bracketed paste (src/server/pane_input.rs `client_input_replies`
//!   / `attach_input_replies`, hooked where the server writes client input to
//!   the pane in src/server/headless.rs), or
//! - `tab.set_seen { seen: true }` (tab menu "Mark as read",
//!   `keys.mark_tab_seen`, `keys.toggle_tab_seen`).
//!
//! `tab.set_seen { seen: false }` (tab menu "Mark as unread",
//! `keys.mark_tab_unseen`, `keys.toggle_tab_seen`) makes the tab's idle agents
//! unseen again. Only an idle, live (not suspended) agent can be unseen: a
//! working or blocked agent shows its own status whatever `seen` says, and
//! its next turn decides `seen` anew, so they are left alone; a pane with no
//! agent has nothing to read.
//!
//! `seen` is runtime state (not persisted). Everything that reads it follows:
//! the API's `done` status, the sidebar dot, important-tab reminders (which
//! fire while a tab is `done` and unfocused), autosuspend (which parks only
//! idle-and-seen agents) and the coordinator / message queue status words.

use crate::api::schema::{ResponseResult, TabSetSeenParams};
use crate::layout::PaneId;

use super::api::responses::{encode_error, encode_success};
use super::App;

impl App {
    pub(super) fn handle_tab_set_seen(&mut self, id: String, params: TabSetSeenParams) -> String {
        let tab_id = params.tab_id.as_str();
        let Some((ws_idx, tab_idx)) = self.parse_tab_id(tab_id) else {
            return encode_error(id, "tab_not_found", format!("tab {tab_id} not found"));
        };
        let Some(changed) = self.set_tab_seen(ws_idx, tab_idx, params.seen) else {
            return encode_error(id, "tab_not_found", format!("tab {tab_id} not found"));
        };
        if changed {
            tracing::info!(
                event = "tab.set_seen",
                tab_id = %tab_id,
                seen = params.seen,
                "tab seen set"
            );
        }
        let Some(tab) = self.tab_info(ws_idx, tab_idx) else {
            return encode_error(id, "tab_not_found", format!("tab {tab_id} not found"));
        };
        encode_success(id, ResponseResult::TabInfo { tab })
    }

    /// Mark the tab's panes seen, or its idle live agents unseen (see the
    /// module docs). `Some(changed)`, `None` when the tab is gone. Asks for a
    /// render when anything changed, so clients get the new status.
    pub(crate) fn set_tab_seen(
        &mut self,
        ws_idx: usize,
        tab_idx: usize,
        seen: bool,
    ) -> Option<bool> {
        let tab = self
            .state
            .workspaces
            .get_mut(ws_idx)?
            .tabs
            .get_mut(tab_idx)?;
        let terminals = &self.state.terminals;
        let mut changed = false;
        for pane in tab.panes.values_mut() {
            if pane.seen == seen {
                continue;
            }
            if !seen {
                let Some(terminal) = terminals.get(&pane.attached_terminal_id) else {
                    continue;
                };
                // The same panes clients list as agents (`agent_info`), so a
                // "Mark as unread" the menu offers always applies.
                if !terminal.is_agent_terminal()
                    || terminal.suspended_agent.is_some()
                    || terminal.state != crate::detect::AgentState::Idle
                {
                    continue;
                }
            }
            pane.seen = seen;
            changed = true;
        }
        if changed {
            self.render_dirty.request_generic();
            self.render_notify.notify_one();
        }
        Some(changed)
    }

    /// The user submitted input (see the module docs) to `pane_id`: in reply
    /// mode its tab becomes seen. Every pane of the tab, like a focus in
    /// `"focus"` mode: the dot is the tab's. `true` when anything changed.
    /// Nothing in `"focus"` mode, where the tab is already seen by being
    /// focused.
    pub(crate) fn mark_pane_tab_replied(&mut self, ws_idx: usize, pane_id: PaneId) -> bool {
        if self.state.mark_seen.on_focus() {
            return false;
        }
        let Some(tab_idx) = self
            .state
            .workspaces
            .get(ws_idx)
            .and_then(|ws| ws.find_tab_index_for_pane(pane_id))
        else {
            return false;
        };
        self.set_tab_seen(ws_idx, tab_idx, true).unwrap_or(false)
    }

    /// [`Self::mark_pane_tab_replied`] for a terminal-attach client's
    /// terminal.
    pub(crate) fn mark_terminal_tab_replied(
        &mut self,
        terminal_id: &crate::terminal::TerminalId,
    ) -> bool {
        if self.state.mark_seen.on_focus() {
            return false;
        }
        let found = self
            .state
            .workspaces
            .iter()
            .enumerate()
            .find_map(|(ws_idx, ws)| {
                ws.tabs.iter().find_map(|tab| {
                    tab.panes
                        .iter()
                        .find(|(_, pane)| &pane.attached_terminal_id == terminal_id)
                        .map(|(pane_id, _)| (ws_idx, *pane_id))
                })
            });
        let Some((ws_idx, pane_id)) = found else {
            return false;
        };
        self.mark_pane_tab_replied(ws_idx, pane_id)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::api::schema::{Method, Request, SuccessResponse};
    use crate::config::{Config, MarkSeenConfig};
    use crate::detect::{Agent, AgentState};
    use crate::workspace::Workspace;

    fn app(mode: MarkSeenConfig) -> App {
        let (_api_tx, api_rx) = tokio::sync::mpsc::unbounded_channel();
        let mut config = Config::default();
        config.ui.mark_seen = mode;
        let mut app = App::new(
            &config,
            crate::app::AppPolicy::TEST,
            None,
            api_rx,
            crate::api::EventHub::default(),
        );
        let mut ws = Workspace::test_new("seen");
        ws.test_add_tab(Some("second"));
        ws.switch_tab(0);
        app.state.workspaces = vec![ws];
        app.state.active = Some(0);
        app.state.selected = 0;
        app.state.ensure_test_terminals();
        app
    }

    fn root(app: &App, tab_idx: usize) -> PaneId {
        app.state.workspaces[0].tabs[tab_idx].root_pane
    }

    fn pane_seen(app: &App, tab_idx: usize) -> bool {
        app.state.workspaces[0].tabs[tab_idx].panes[&root(app, tab_idx)].seen
    }

    /// The tab's root pane runs a finished, unseen Claude agent.
    fn finish_agent(app: &mut App, tab_idx: usize) {
        let pane_id = root(app, tab_idx);
        let pane = app.state.workspaces[0].tabs[tab_idx]
            .panes
            .get_mut(&pane_id)
            .unwrap();
        pane.seen = false;
        let terminal_id = pane.attached_terminal_id.clone();
        let terminal = app.state.terminals.get_mut(&terminal_id).unwrap();
        terminal.detected_agent = Some(Agent::Claude);
        terminal.state = AgentState::Idle;
    }

    fn set_seen(app: &mut App, tab_idx: usize, seen: bool) -> String {
        let tab_id = app.public_tab_id(0, tab_idx).unwrap();
        app.handle_api_request(Request {
            id: "req".into(),
            method: Method::TabSetSeen(TabSetSeenParams { tab_id, seen }),
        })
    }

    #[test]
    fn focus_mode_switching_tabs_marks_seen() {
        let mut app = app(MarkSeenConfig::Focus);
        finish_agent(&mut app, 1);
        assert!(app.state.switch_workspace_tab(0, 1));
        assert!(pane_seen(&app, 1));
    }

    #[test]
    fn fork_smoke_reply_mode_focus_paths_leave_the_tab_unseen() {
        let mut app = app(MarkSeenConfig::Reply);
        finish_agent(&mut app, 1);
        assert!(app.state.switch_workspace_tab(0, 1));
        assert!(!pane_seen(&app, 1), "next/previous tab must not mark seen");
        app.state.switch_workspace(0);
        assert!(!pane_seen(&app, 1), "workspace focus must not mark seen");
        assert!(
            !app.state.mark_active_tab_seen(),
            "pane / agent / outer focus"
        );
        assert!(!pane_seen(&app, 1));
    }

    #[test]
    fn fork_smoke_reply_marks_the_whole_tab_seen_only_in_reply_mode() {
        let mut focus = app(MarkSeenConfig::Focus);
        finish_agent(&mut focus, 1);
        let pane = root(&focus, 1);
        assert!(!focus.mark_pane_tab_replied(0, pane));
        assert!(!pane_seen(&focus, 1));

        let mut app = app(MarkSeenConfig::Reply);
        finish_agent(&mut app, 1);
        let pane = root(&app, 1);
        assert!(app.mark_pane_tab_replied(0, pane));
        assert!(pane_seen(&app, 1));
        // Already seen: nothing changes.
        assert!(!app.mark_pane_tab_replied(0, pane));

        finish_agent(&mut app, 1);
        let terminal_id = app.state.workspaces[0].tabs[1].panes[&pane]
            .attached_terminal_id
            .clone();
        assert!(app.mark_terminal_tab_replied(&terminal_id));
        assert!(pane_seen(&app, 1));
    }

    #[test]
    fn set_seen_marks_read_and_unread_and_reports_the_tab() {
        let mut app = app(MarkSeenConfig::Reply);
        finish_agent(&mut app, 1);
        let response = set_seen(&mut app, 1, true);
        let success: SuccessResponse = serde_json::from_str(&response).unwrap();
        assert!(matches!(success.result, ResponseResult::TabInfo { .. }));
        assert!(pane_seen(&app, 1));

        set_seen(&mut app, 1, false);
        assert!(!pane_seen(&app, 1), "an idle agent becomes unread again");
    }

    #[test]
    fn unseen_leaves_working_suspended_and_agentless_panes_alone() {
        let mut app = app(MarkSeenConfig::Reply);
        // Tab 0: no agent at all.
        set_seen(&mut app, 0, false);
        assert!(pane_seen(&app, 0));

        // Tab 1: a working agent.
        finish_agent(&mut app, 1);
        set_seen(&mut app, 1, true);
        let terminal_id = app.state.workspaces[0].tabs[1].panes[&root(&app, 1)]
            .attached_terminal_id
            .clone();
        app.state.terminals.get_mut(&terminal_id).unwrap().state = AgentState::Working;
        assert_eq!(app.set_tab_seen(0, 1, false), Some(false));
        assert!(pane_seen(&app, 1));
    }

    #[test]
    fn unknown_tab_is_tab_not_found() {
        let mut app = app(MarkSeenConfig::Reply);
        let response = app.handle_api_request(Request {
            id: "req".into(),
            method: Method::TabSetSeen(TabSetSeenParams {
                tab_id: "t_missing_9".into(),
                seen: true,
            }),
        });
        assert!(response.contains("tab_not_found"), "{response}");
    }
}
