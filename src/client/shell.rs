use std::collections::{HashMap, HashSet, VecDeque};

mod actions;
mod agent_cards;
mod agent_sidebar;
/// Fork (sidebar v2): agent state times (`endpoint.agent-times.v1`).
mod agent_times;
mod aggregate_navigation;
/// Fork: the overlays' cancelled pulls.
mod background_polls;
mod machine_diagnostics;
mod workspace_navigation;
use workspace_navigation::{PendingWorkspaceHighlight, WorkspaceNavigationTarget};
mod breathe;
mod composition;
mod config;
mod context_menu;
mod context_menu_look;
mod context_menu_session;
mod coordinator;
mod coordinator_shell;
mod copy_mode;
mod endpoint_agent_state;
mod endpoint_agents;
mod endpoint_navigation;
mod endpoint_notices;
mod endpoint_sidebar;
mod endpoints;
mod force_notice;
mod info_dock;
mod info_dock_model;
mod info_dock_render;
pub(super) use endpoints::*;
/// Fork: agents' context use (`endpoint.agent-context.v1`).
mod agent_context;
/// Fork (timers): agents' schedules and waits (`endpoint.agent-timers.v1`).
mod agent_timers;
mod browser;
// Fork (companion launcher): the browser dock and Browser view.
mod browser_dock;
mod browser_dock_render;
mod browser_link;
pub(crate) use browser_dock::DrawnDock;
pub(crate) use browser_dock::PLACEMENT_REQUEST_PREFIX as BROWSER_PLACEMENT_REQUEST_PREFIX;
#[cfg(all(test, unix))]
pub(crate) use browser_link::LinkPlacement;
#[cfg(unix)]
pub(crate) use browser_link::{LinkIntent, LinkedBrowser, REMOTE_BROWSER_HERE};
mod browser_overlay;
mod global_menu;
mod graphics;
mod idle_reminders;
mod input;
mod input_source;
mod link_hover;
/// Fork (machine tabs): the machine row.
mod machine_row;
/// Fork (machine tabs): the surfaces beside the sidebar, per machine.
mod machine_surfaces;
/// Fork (machine tabs): the tabs layout with several endpoints.
mod machine_tabs;
mod mobile;
mod mouse;
mod news;
mod notification_format;
mod notification_policy;
mod notifications;
mod overlay_input;
/// Fork (perf watch): the opt-in `[ui] perf_readout` corner readout.
mod perf_readout;
mod preferences;
/// Fork: quiet messages and do-not-disturb tabs (`endpoint.quiet.v1`).
mod quiet;
mod render;
mod scroll;
/// Fork (session header): the tabs layout's header row.
mod session_header;
mod settings;
mod settings_agents;
mod settings_browser;
mod settings_closed;
mod settings_coordinator;
mod settings_daily_time;
mod settings_news;
mod settings_sounds;
/// Fork (sidebar filters): the tabs sidebar's search and recency filters.
mod sidebar_filter;
/// Fork (sidebar v2): the tabs sidebar's derived state.
mod sidebar_model;
mod state;
mod surface_patch;
/// Fork (suspended history): a suspended pane shows its agent's last messages.
mod suspended_history;
mod suspended_pane;
mod tab_color;
/// Fork (sidebar v3): browser-style tab history (`keys.tab_history_back` / `_forward`).
mod tab_history;
/// Fork: muted tabs (`endpoint.tab-mutes.v1`).
mod tab_mutes;
/// Fork (sidebar v3): pinned tabs (`endpoint.tab-pins.v1`).
mod tab_pins;
mod tab_remind_menu;
/// Fork (seen on reply): read/unread keys and tab menu items (`tab.set_seen`).
mod tab_seen;
mod tab_sidebar;
/// Fork (sidebar v2): the tabs sidebar's Active agents block.
mod tab_sidebar_active;
/// Fork (sidebar v3): the tabs sidebar's Pinned block.
mod tab_sidebar_pins;
/// Fork (sidebar v3): the tabs sidebar's Scheduled block.
mod tab_sidebar_scheduled;
/// Fork (timers): the Scheduled block's Timers tab.
mod tab_sidebar_timers;
mod team_overlay;
mod teams;
mod text_editor;
/// Fork (timers): the timers popover and the Timers overlay.
mod timers_overlay;
/// Fork: panes in voice mode (`endpoint.voice.v1`), the tab recording mark.
mod voice;
mod word_selection;
mod worktrees;
use text_editor::TextEditor;
use word_selection::ClientWordSelection;

pub(in crate::client::shell) use render::sidebar;
pub(crate) use state::*;
#[cfg(test)]
pub(super) use surface_patch::apply_composed_surface_patch;
pub(super) use surface_patch::{ClientComposedSurfacePatch, ClientPaneSurfacePatchOutcome};

use crossterm::event::KeyCode;
#[cfg(test)]
use crossterm::event::{KeyModifiers, MouseButton, MouseEventKind};
use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::style::{Modifier, Style};
use unicode_width::UnicodeWidthStr;

use super::endpoint::{ClientEndpointId, ClientEndpointStatus, SavedSshEndpoint};
use crate::app::state::Palette;
use crate::config::{
    Config, LiveKeybindConfig, SidebarCollapsedModeConfig, SpacesSidebarConfig,
    TabBarPositionConfig,
};
use crate::protocol::{
    ClientMessage, ClientMousePosition, ClientPaneInputEvent, ClientShellSnapshot, ClientShellTab,
    ClientShellWorkspace, ClientSurfaceSize, FrameData, PaneSurfaceFrame, SemanticNotification,
    SemanticNotificationKind, SemanticNotificationSound,
};
#[cfg(test)]
use crate::raw_input::RawInputEvent;

fn target_event_message(target: ClientInputTarget, event: ClientPaneInputEvent) -> ClientMessage {
    match target {
        ClientInputTarget::Pane(pane_id) => ClientMessage::ClientShellPaneInput {
            pane_id,
            events: vec![event],
        },
        ClientInputTarget::Popup(terminal_id) => ClientMessage::ClientShellPopupInput {
            terminal_id,
            events: vec![event],
        },
    }
}

fn push_target_event(
    target: ClientInputTarget,
    event: ClientPaneInputEvent,
    outcome: &mut ClientShellInput,
) {
    match target {
        ClientInputTarget::Pane(pane_id) => {
            if let Some(ClientMessage::ClientShellPaneInput {
                pane_id: pending_pane,
                events,
            }) = outcome.requests.last_mut()
            {
                if *pending_pane == pane_id {
                    events.push(event);
                    return;
                }
            }
            outcome.requests.push(target_event_message(
                ClientInputTarget::Pane(pane_id),
                event,
            ));
        }
        ClientInputTarget::Popup(terminal_id) => {
            if let Some(ClientMessage::ClientShellPopupInput {
                terminal_id: pending_terminal,
                events,
            }) = outcome.requests.last_mut()
            {
                if *pending_terminal == terminal_id {
                    events.push(event);
                    return;
                }
            }
            outcome.requests.push(target_event_message(
                ClientInputTarget::Popup(terminal_id),
                event,
            ));
        }
    }
}

fn contains(rect: Rect, point: (u16, u16)) -> bool {
    rect.width > 0
        && rect.height > 0
        && point.0 >= rect.x
        && point.0 < rect.right()
        && point.1 >= rect.y
        && point.1 < rect.bottom()
}

fn pane_surface_topology_signature(surface: &PaneSurfaceFrame) -> u64 {
    const OFFSET: u64 = 0xcbf2_9ce4_8422_2325;
    const PRIME: u64 = 0x0000_0100_0000_01b3;

    fn write(hash: &mut u64, bytes: &[u8]) {
        for byte in bytes {
            *hash ^= u64::from(*byte);
            *hash = hash.wrapping_mul(PRIME);
        }
        *hash ^= 0xff;
        *hash = hash.wrapping_mul(PRIME);
    }

    let mut pane_ids = surface
        .panes
        .iter()
        .map(|pane| pane.pane_id.as_bytes())
        .collect::<Vec<_>>();
    pane_ids.sort_unstable();
    let mut hash = OFFSET;
    for pane_id in pane_ids {
        write(&mut hash, pane_id);
    }
    let mut splits = surface.splits.iter().collect::<Vec<_>>();
    splits.sort_by(|left, right| left.path.cmp(&right.path));
    for split in splits {
        write(
            &mut hash,
            &[match split.direction {
                crate::protocol::PaneSurfaceSplitDirection::Horizontal => 0,
                crate::protocol::PaneSurfaceSplitDirection::Vertical => 1,
            }],
        );
        write(
            &mut hash,
            &split
                .path
                .iter()
                .map(|right| u8::from(*right))
                .collect::<Vec<_>>(),
        );
    }
    hash
}

fn status_icon(
    status: crate::api::schema::AgentStatus,
    style: crate::config::StatusIndicatorStyle,
) -> &'static str {
    use crate::api::schema::AgentStatus;
    use crate::config::StatusIndicatorStyle;
    match (style, status) {
        (
            StatusIndicatorStyle::Dots,
            AgentStatus::Working | AgentStatus::Blocked | AgentStatus::Done,
        ) => "●",
        (StatusIndicatorStyle::Dots, AgentStatus::Idle) => "○",
        (StatusIndicatorStyle::Dots, AgentStatus::Unknown) => "·",
        (StatusIndicatorStyle::Dots, AgentStatus::Suspended) => "◌",
        (StatusIndicatorStyle::Symbols, AgentStatus::Blocked) => "×",
        (StatusIndicatorStyle::Symbols, AgentStatus::Working) => "◐",
        (StatusIndicatorStyle::Symbols, AgentStatus::Done) => "✓",
        (StatusIndicatorStyle::Symbols, AgentStatus::Idle) => "○",
        (StatusIndicatorStyle::Symbols, AgentStatus::Unknown) => "·",
        (StatusIndicatorStyle::Symbols, AgentStatus::Suspended) => "⏸",
    }
}

fn status_dot(status: crate::api::schema::AgentStatus) -> &'static str {
    status_icon(status, crate::config::StatusIndicatorStyle::Dots)
}

fn status_priority(status: crate::api::schema::AgentStatus) -> u8 {
    use crate::api::schema::AgentStatus;
    match status {
        AgentStatus::Blocked => 5,
        AgentStatus::Done => 4,
        AgentStatus::Working => 3,
        AgentStatus::Idle => 2,
        AgentStatus::Unknown => 1,
        AgentStatus::Suspended => 0,
    }
}

fn status_text(status: crate::api::schema::AgentStatus) -> &'static str {
    use crate::api::schema::AgentStatus;
    match status {
        AgentStatus::Working => "working",
        AgentStatus::Blocked => "blocked",
        AgentStatus::Done => "done",
        AgentStatus::Idle => "idle",
        AgentStatus::Unknown => "unknown",
        AgentStatus::Suspended => "suspended",
    }
}

fn status_color(
    status: crate::api::schema::AgentStatus,
    palette: &Palette,
) -> ratatui::style::Color {
    use crate::api::schema::AgentStatus;
    match status {
        AgentStatus::Working => palette.yellow,
        AgentStatus::Blocked => palette.red,
        AgentStatus::Done => palette.teal,
        AgentStatus::Idle => palette.green,
        AgentStatus::Unknown | AgentStatus::Suspended => palette.overlay0,
    }
}

fn blit_pane_surface(target: &mut FrameData, source: &FrameData, area: Rect) {
    let copy_width = source.width.min(area.width);
    let copy_height = source.height.min(area.height);
    let hyperlink_base = target.hyperlinks.len() as u32;
    target.hyperlinks.extend(source.hyperlinks.iter().cloned());

    for row in 0..copy_height {
        for col in 0..copy_width {
            let source_index = row as usize * source.width as usize + col as usize;
            let target_x = area.x + col;
            let target_y = area.y + row;
            let target_index = target_y as usize * target.width as usize + target_x as usize;
            let (Some(source_cell), Some(target_cell)) = (
                source.cells.get(source_index),
                target.cells.get_mut(target_index),
            ) else {
                continue;
            };
            *target_cell = source_cell.clone();
            target_cell.hyperlink = source_cell.hyperlink.and_then(|index| {
                ((index as usize) < source.hyperlinks.len()).then_some(hyperlink_base + index)
            });
        }
    }

    target.cursor = source.cursor.as_ref().and_then(|cursor| {
        (cursor.x < copy_width && cursor.y < copy_height).then(|| crate::protocol::CursorState {
            x: area.x + cursor.x,
            y: area.y + cursor.y,
            visible: cursor.visible,
            shape: cursor.shape,
        })
    });
    target.graphics.clear();
}

#[cfg(test)]
mod tests;
