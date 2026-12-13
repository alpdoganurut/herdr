use super::*;

pub(super) const MIN_TAB_WIDTH: u16 = 8;
pub(super) const NEW_TAB_WIDTH: u16 = 3;
pub(super) const WORKSPACE_HEADER_ROWS: u16 = 2;
const ENDPOINT_ERROR_TIMEOUT_SECS: u64 = 5;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ClientShellKeybindingSource {
    Local,
    RemoteLocal,
    Endpoint,
}

pub(crate) struct ClientShellConfig {
    pub(super) sidebar_width: u16,
    pub(super) sidebar_min_width: u16,
    pub(super) sidebar_max_width: u16,
    pub(super) sidebar_start_collapsed: bool,
    pub(super) sidebar_collapsed_mode: SidebarCollapsedModeConfig,
    pub(super) sidebar_layout: crate::config::SidebarLayoutConfig,
    /// Fork: `ui.info_pane_width`, the info dock's width until one is
    /// dragged or stepped.
    pub(super) info_pane_width: u16,
    /// Fork (companion launcher): `ui.browser_dock_width` (percent), the
    /// browser dock's width until one is dragged.
    pub(super) browser_dock_width: u16,
    /// Fork (companion launcher): `ui.browser_view_strip` is `auto`.
    pub(super) browser_view_strip: bool,
    /// Fork (sidebar v2): `ui.sidebar_active_agents`, the tabs sidebar's
    /// Active agents block.
    pub(super) sidebar_active_agents: bool,
    /// Fork (sidebar v3): `ui.sidebar_pinned_agents`, the Pinned block.
    pub(super) sidebar_pinned_agents: bool,
    /// Fork (sidebar v3): `ui.sidebar_scheduled_agents`, the Scheduled block.
    pub(super) sidebar_scheduled_agents: bool,
    /// Fork: `ui.sidebar_collapse_suspended`, runs of suspended tabs fold.
    pub(super) sidebar_collapse_suspended: bool,
    /// Fork: `ui.sidebar_context_usage`, tabs show their agents' context use.
    pub(super) sidebar_context_usage: bool,
    /// Fork (perf watch): `ui.perf_readout`, the corner frame/stall readout.
    pub(super) perf_readout: bool,
    /// Fork (seen on reply): `ui.mark_seen`. In reply mode the client shows
    /// the server's seen state (`done` vs `idle`) instead of acknowledging
    /// the agents it puts on screen (endpoint_agent_state.rs).
    pub(super) mark_seen: crate::config::MarkSeenConfig,
    /// Fork (Active muted): `ui.sidebar_active_muted`, whether the Active
    /// block lists muted tabs until this client toggles it
    /// (`ClientShellState::active_muted`).
    pub(super) sidebar_active_muted: crate::config::SidebarActiveMutedConfig,
    pub(super) tab_agent_glyphs: std::collections::BTreeMap<String, String>,
    pub(super) tab_agent_glyph_colors:
        std::collections::BTreeMap<String, Option<ratatui::style::Color>>,
    pub(super) mobile_width_threshold: u16,
    pub(super) tab_bar_position: TabBarPositionConfig,
    pub(super) hide_tab_bar_when_single_tab: bool,
    pub(super) spaces: SpacesSidebarConfig,
    pub(super) agents: crate::config::AgentsSidebarConfig,
    pub(super) agent_panel_sort: crate::config::AgentPanelSortConfig,
    pub(super) status_indicators: crate::config::StatusIndicatorStyle,
    pub(super) sound_enabled: bool,
    /// `ui.sound.done_path`, `request_path` and `reminder_path`, indexed by
    /// `settings_sounds::SoundTarget`, for the settings overlay's pickers.
    pub(super) sound_files: [Option<std::path::PathBuf>; 3],
    /// Where the settings overlay's sound pickers look for sounds.
    pub(super) system_sounds_dir: std::path::PathBuf,
    pub(super) toast_delivery: crate::config::ToastDelivery,
    pub(super) toast_delay_seconds: u64,
    pub(super) toast_position: crate::config::ToastHerdrPosition,
    pub(super) toast_sticky: bool,
    pub(super) toast_max_stack: usize,
    /// `ui.idle_reminder_minutes`, clamped; 0 turns important reminders off.
    pub(super) idle_reminder_minutes: u32,
    /// `ui.daily_reminder_time` as minutes past local midnight.
    pub(super) daily_reminder_minutes: u32,
    /// `[browser] active_glyph_secs`: the `◎` marker window on tab rows.
    pub(super) browser_active_glyph_secs: u64,
    /// Fork (remote browser): `[browser] remote_machines` and `egress =
    /// "remote"`, this Mac's (live: the client loop reads the first per
    /// poll; a machine's helper reads `egress` when it starts).
    pub(super) browser_remote_machines: bool,
    pub(super) browser_egress_remote: bool,
    pub(super) copy_on_select: bool,
    pub(super) clipboard_toast_enabled: bool,
    pub(super) clipboard_toast_position: crate::config::ToastClipboardPosition,
    pub(super) theme_name: String,
    pub(super) theme_runtime: crate::app::state::ThemeRuntimeConfig,
    pub(super) palette: Palette,
    pub(super) keybinds: LiveKeybindConfig,
    pub(super) local_keys: crate::config::KeysConfig,
    pub(super) keybinding_source: ClientShellKeybindingSource,
    pub(super) prompt_new_tab_name: bool,
    pub(super) prompt_new_workspace_name: bool,
    pub(super) confirm_close: bool,
    pub(super) mouse_capture: bool,
    pub(super) mouse_scroll_lines: usize,
    pub(super) right_click_passthrough_modifiers: Option<crossterm::event::KeyModifiers>,
    pub(super) redraw_on_focus_gained: bool,
    pub(super) switch_ascii_input_source_in_prefix: bool,
    pub(super) local_config_path: std::path::PathBuf,
    pub(super) preferences_path: Option<std::path::PathBuf>,
    pub(super) preferences: preferences::ClientChromePreferences,
    pub(super) startup_config_diagnostic: Option<String>,
    pub(super) startup_onboarding: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct ClientShellLayout {
    pub sidebar: Rect,
    pub tab_bar: Rect,
    pub mobile_header: Rect,
    pub pane_surface: Rect,
    /// Fork: the focused tab's info dock, carved from the right of the pane
    /// surface (empty while closed or when it does not fit).
    pub info_dock: Rect,
    /// Fork (companion launcher): the focused tab's browser band at the
    /// right edge, its divider in column 0 (empty while undocked or when it
    /// does not fit).
    pub browser_band: Rect,
    /// Fork (companion launcher): the focused tab's [Terminal | Browser]
    /// strip, the pane area's top row (empty when not shown).
    pub view_strip: Rect,
    /// Fork (session header): the `tabs` layout's one-row header at the
    /// bottom of the session area, the screen's last row (empty in the
    /// spaces layout, on mobile, or when the area is too short).
    pub session_header: Rect,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum ClientMobileTarget {
    Machine(ClientEndpointId),
    NewWorkspace,
    Workspace {
        endpoint_id: ClientEndpointId,
        workspace_id: String,
    },
    NewTab,
    Tab {
        endpoint_id: ClientEndpointId,
        tab_id: String,
    },
    Agent {
        endpoint_id: ClientEndpointId,
        pane_id: String,
    },
    Menu(usize),
}

#[derive(Default)]
pub(super) struct ShellHitMap {
    pub(super) machines: Vec<MachineHit>,
    pub(super) workspaces: Vec<WorkspaceHit>,
    pub(super) workspace_body: Rect,
    pub(super) workspace_scrollbar: Rect,
    pub(super) workspace_scroll_metrics: Option<crate::pane::ScrollMetrics>,
    pub(super) workspace_max_scroll: usize,
    pub(super) tabs: Vec<(Rect, String)>,
    /// Tab rows drawn by the `tabs` sidebar layout, separate from the tab bar's `tabs`
    /// so tab-bar drag/drop and mode-bar clearing keep their single-row assumptions.
    pub(super) sidebar_tabs: Vec<(Rect, String)>,
    /// Fork: the suspended run rows (rect, the run's first tab id).
    pub(super) sidebar_runs: Vec<(Rect, String)>,
    /// Fork (sidebar filters): the toolbar row (hover reveals the filter
    /// controls), the search field, the recency chip and the
    /// `~ N filtered` row.
    pub(super) sidebar_toolbar: Rect,
    pub(super) sidebar_search: Rect,
    pub(super) sidebar_recency: Rect,
    /// Fork (tab history): the toolbar's `‹` and `›` buttons.
    pub(super) sidebar_history_back: Rect,
    pub(super) sidebar_history_forward: Rect,
    pub(super) sidebar_filtered: Rect,
    /// Fork: the frame drew a breathing agent glyph (`breathe.rs`), so the
    /// client loop schedules the next animation frame.
    pub(super) breathing: bool,
    /// Group header rows of the `tabs` layout (rect, workspace id). Headers are also
    /// registered in `workspaces` so the space drag machinery reorders groups.
    pub(super) sidebar_groups: Vec<(Rect, String)>,
    /// One toggle: folds every group while any is open, expands all once every
    /// group is folded.
    pub(super) group_toggle_all: Rect,
    pub(super) group_new: Rect,
    /// The `tabs` layout's pinned News row (not a `sidebar_tabs` row: no drag).
    pub(super) news_row: Rect,
    /// Fork: the `tabs` layout's pinned coordinator row, the bottom-most.
    pub(super) coordinator_row: Rect,
    /// Fork: the info dock (`info_dock.rs`).
    pub(super) info_dock: super::info_dock::InfoDockHits,
    /// Fork (companion launcher): the browser band (and its title bar),
    /// the view strip and the Browser view placeholder.
    pub(super) browser_dock: super::browser_dock::BrowserDockHits,
    /// Fork (session header): the tabs layout's header row.
    pub(super) session_header: super::session_header::SessionHeaderHits,
    pub(super) panes: Vec<PaneHit>,
    pub(super) popup: Option<PaneHit>,
    pub(super) pane_splits: Vec<PaneSplitHit>,
    pub(super) agents: Vec<(Rect, String)>,
    pub(super) endpoint_agents: Vec<(Rect, ClientEndpointId, String)>,
    pub(super) agent_body: Rect,
    pub(super) agent_scrollbar: Rect,
    pub(super) agent_scroll_metrics: Option<crate::pane::ScrollMetrics>,
    pub(super) agent_max_scroll: usize,
    pub(super) agent_sort_toggle: Rect,
    pub(super) sidebar_divider: Rect,
    pub(super) sidebar_section_divider: Rect,
    pub(super) sidebar_toggle: Rect,
    pub(super) new_workspace: Rect,
    pub(super) new_tab: Rect,
    pub(super) tab_scroll_left: Rect,
    pub(super) tab_scroll_right: Rect,
    pub(super) mobile_switch: Rect,
    pub(super) mobile_close: Rect,
    pub(super) mobile_targets: Vec<(Rect, ClientMobileTarget)>,
    pub(super) mobile_max_scroll: usize,
    pub(super) global_launcher: Rect,
    pub(super) notification_toast: Rect,
    /// Fork (force suspend): the endpoint notice's force button.
    pub(super) notification_toast_action: Rect,
    /// One hit per drawn notification card: the index into `visible_notifications`, or
    /// `None` for the sticky stack's "+N more" line.
    pub(super) notification_toasts: Vec<(Rect, Option<usize>)>,
    /// Fork: one hit per drawn agent card, its `×` first, and the fold line
    /// (`agent_cards.rs`).
    pub(super) agent_cards: Vec<(Rect, super::agent_cards::AgentCardHit)>,
    /// Fork: the Team info overlay's targets (buttons before rows) and its
    /// panel (`team_overlay.rs`).
    pub(super) team_overlay: Vec<(Rect, super::team_overlay::TeamOverlayHit)>,
    pub(super) team_overlay_popup: Rect,
    /// Fork (timers): the timers popover's or overlay's targets and panel
    /// (`timers_overlay.rs`).
    pub(super) timers_overlay: Vec<(Rect, super::timers_overlay::TimersOverlayHit)>,
    pub(super) timers_overlay_popup: Rect,
    /// Fork (timers): the overlay's furthest scroll and its body's height.
    pub(super) timers_overlay_max_scroll: u16,
    pub(super) timers_overlay_page: u16,
    /// Fork (companion launcher): the Browser overlay's targets (the
    /// companion chips, then the rows) and its panel.
    pub(super) browser_overlay: Vec<(Rect, super::browser_overlay::BrowserOverlayHit)>,
    pub(super) browser_overlay_popup: Rect,
    pub(super) global_menu_rows: Vec<(Rect, usize)>,
    pub(super) context_menu_rows: Vec<(Rect, usize)>,
    /// The tab menu's swatch row: one hit per swatch, indexed like `tab_color::picker_choices`.
    pub(super) context_menu_swatches: Vec<(Rect, usize)>,
    /// The tab menu's reminder selector: one hit per option, indexed like
    /// `TabRemindInterval::ALL`.
    pub(super) context_menu_remind_options: Vec<(Rect, usize)>,
    /// Fork (menu design): the open context menu's box; a press on its
    /// rule rows (no item) keeps the menu open.
    pub(super) context_menu_area: Rect,
    pub(super) overlay_primary: Rect,
    pub(super) overlay_clear: Rect,
    pub(super) overlay_cancel: Rect,
    pub(super) navigator_popup: Rect,
    pub(super) navigator_search: Rect,
    pub(super) navigator_rows: Vec<(Rect, ClientNavigatorTarget)>,
    pub(super) navigator_scrollbar: Rect,
    pub(super) navigator_scroll_metrics: Option<crate::pane::ScrollMetrics>,
    pub(super) worktree_search: Rect,
    pub(super) worktree_rows: Vec<(Rect, usize)>,
    pub(super) help_popup: Rect,
    pub(super) help_scrollbar: Rect,
    pub(super) help_scroll_metrics: Option<crate::pane::ScrollMetrics>,
    pub(super) help_max_scroll: usize,
    pub(super) settings_popup: Rect,
    pub(super) settings_tabs: Vec<(Rect, ClientSettingsSection)>,
    pub(super) settings_choices: Vec<(Rect, usize)>,
    pub(super) product_announcement_scrollbar: Rect,
    pub(super) product_announcement_scroll_metrics: Option<crate::pane::ScrollMetrics>,
    pub(super) product_announcement_max_scroll: usize,
    pub(super) release_notes_scrollbar: Rect,
    pub(super) release_notes_scroll_metrics: Option<crate::pane::ScrollMetrics>,
    pub(super) release_notes_max_scroll: usize,
    /// Fork (sidebar v2): the tabs sidebar's Active agents header row.
    pub(super) sidebar_active_header: Rect,
    /// Fork (sidebar v2): the Active agents entry rows (rect, tab id).
    pub(super) sidebar_active_rows: Vec<(Rect, String)>,
    /// Fork (sidebar v2): the Active agents `+N more` / `show fewer` row.
    pub(super) sidebar_active_more: Rect,
    /// Fork (sidebar v2): when a displayed duration next changes its text
    /// (the minute clock's repaint).
    pub(super) sidebar_clock_deadline: Option<std::time::Instant>,
    /// Fork (sidebar v3): the Pinned block's header row.
    pub(super) sidebar_pins_header: Rect,
    /// Fork (sidebar v3): the Pinned entry rows (rect, tab id).
    pub(super) sidebar_pins_rows: Vec<(Rect, String)>,
    /// Fork (sidebar v3): the Pinned `+N more` / `show fewer` row.
    pub(super) sidebar_pins_more: Rect,
    /// Fork (sidebar v3): the Scheduled block's header row.
    pub(super) sidebar_scheduled_header: Rect,
    /// Fork (sidebar v3): the Scheduled entry rows (rect, tab id).
    pub(super) sidebar_scheduled_rows: Vec<(Rect, String)>,
    /// Fork (sidebar v3): the Scheduled `+N more` / `show fewer` row.
    pub(super) sidebar_scheduled_more: Rect,
    /// Fork (timers): the Scheduled header's tab labels (Reminders,
    /// Timers; empty when not drawn) and its `⤢` (the Timers overlay).
    pub(super) sidebar_scheduled_tabs: [Rect; 2],
    pub(super) sidebar_timers_open: Rect,
    /// Fork (timers): the Timers rows (rect, pane id, tab id) and their
    /// `›` buttons (rect, pane id, the row's rect).
    pub(super) sidebar_timers_rows: Vec<(Rect, String, String)>,
    pub(super) sidebar_timers_details: Vec<(Rect, String, Rect)>,
    /// Fork (Active muted): the Active header's muted chip (empty while it
    /// is not drawn).
    pub(super) sidebar_active_muted_chip: Rect,
}

#[derive(Clone)]
pub(super) struct PaneHit {
    pub(super) rect: Rect,
    pub(super) inner_rect: Rect,
    pub(super) scrollbar_rect: Option<Rect>,
    pub(super) scroll: Option<crate::pane::ScrollMetrics>,
    pub(super) pane_id: String,
    pub(super) popup: bool,
    pub(super) mouse_reporting: bool,
    pub(super) sgr_pixel_mouse: bool,
    pub(super) pixel_width: u32,
    pub(super) pixel_height: u32,
}

#[derive(Clone)]
pub(super) struct PaneSplitHit {
    pub(super) direction: crate::protocol::PaneSurfaceSplitDirection,
    pub(super) pos: u16,
    pub(super) area: Rect,
    pub(super) hit_rect: Rect,
    pub(super) path: Vec<bool>,
    pub(super) topology_signature: u64,
}

pub(super) struct ClientPaneMouseGesture {
    pub(super) hit: PaneHit,
    pub(super) button: crossterm::event::MouseButton,
    pub(super) stripped_modifiers: crossterm::event::KeyModifiers,
    pub(super) last_event: crossterm::event::MouseEvent,
    pub(super) last_position: crate::protocol::ClientMousePosition,
}

pub(super) struct ClientWorkspacePress {
    pub(super) endpoint_id: ClientEndpointId,
    pub(super) workspace_id: String,
    pub(super) start_column: u16,
    pub(super) start_row: u16,
}

/// Drop slot for a sidebar tab drag: the group it lands in, the position among
/// that group's tabs (in the pre-removal list), and the indicator row.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct ClientSidebarTabDrop {
    pub(super) workspace_id: String,
    pub(super) insert_index: usize,
    pub(super) row: u16,
}

/// Fold-state key for a space used as a tab group.
pub(super) fn group_key(workspace_id: &str) -> String {
    format!("space:{workspace_id}")
}

pub(super) struct ClientTabPress {
    pub(super) tab_id: String,
    pub(super) workspace_id: String,
    pub(super) start_column: u16,
    pub(super) start_row: u16,
}

pub(super) enum ClientChromeDrag {
    SidebarWidth,
    SidebarSection,
    WorkspaceScrollbar {
        grab_row_offset: u16,
    },
    AgentScrollbar {
        grab_row_offset: u16,
    },
    HelpScrollbar {
        grab_row_offset: u16,
    },
    NavigatorScrollbar {
        grab_row_offset: u16,
    },
    ProductAnnouncementScrollbar {
        grab_row_offset: u16,
    },
    ReleaseNotesScrollbar {
        grab_row_offset: u16,
    },
    Tab {
        tab_id: String,
        workspace_id: String,
        insert_index: Option<usize>,
    },
    Workspace {
        source_workspace_id: String,
        target: Option<(Option<String>, u16)>,
    },
    /// A tab row dragged in the `tabs` sidebar layout: reorder inside its group or
    /// move it to another group.
    SidebarTab {
        tab_id: String,
        workspace_id: String,
        target: Option<ClientSidebarTabDrop>,
    },
    PaneSplit {
        hit: PaneSplitHit,
        tab_id: String,
        grab_offset: i32,
        last_sent_ratio: Option<f32>,
        last_sent_at: Option<std::time::Instant>,
    },
    PaneScrollbar {
        hit: PaneHit,
        grab_row_offset: u16,
        last_sent_offset: Option<usize>,
        last_sent_at: Option<std::time::Instant>,
    },
    /// Fork: the info dock's divider.
    InfoDockWidth,
    /// Fork (companion launcher): the browser band's divider.
    BrowserDockWidth,
}

pub(super) struct WorkspaceHit {
    pub(super) rect: Rect,
    pub(super) endpoint_id: ClientEndpointId,
    pub(super) workspace_id: String,
    pub(super) indented: bool,
    pub(super) group_toggle: Option<(Rect, String)>,
}

#[derive(Debug)]
pub(crate) enum ClientShellAction {
    Endpoint {
        endpoint_id: ClientEndpointId,
        boot_id: String,
        request: Box<crate::api::schema::Request>,
    },
    ClipboardWrite(Vec<u8>),
    OpenSafeWebUrl(String),
    ActivateEndpoint {
        endpoint_id: ClientEndpointId,
        target: Option<ClientEndpointFocusTarget>,
    },
    ReplayMouse(Vec<crossterm::event::MouseEvent>),
    Keybind(crate::input::KeybindAction),
    /// Fork: play a sound once (the settings overlay's sound picker): `path`,
    /// or the built-in `fallback` when it is `None`.
    PreviewSound {
        path: Option<std::path::PathBuf>,
        fallback: crate::sound::Sound,
    },
}

#[derive(Default)]
pub(crate) struct ClientShellInput {
    pub detach: bool,
    pub repaint: bool,
    pub resize: bool,
    pub query_host_appearance: bool,
    pub query_host_theme: bool,
    pub requests: Vec<ClientMessage>,
    pub actions: Vec<ClientShellAction>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum ClientShellMode {
    Terminal,
    Prefix,
    Navigate,
    Resize,
    Copy,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum ClientShellOverlayKind {
    Onboarding,
    ProductAnnouncement,
    ReleaseNotes,
    Rename,
    ConfirmClose,
    Help,
    Navigator,
    WorktreeCreate,
    WorktreeOpen,
    WorktreeRemove,
    ContextMenu,
    GlobalMenu,
    Settings,
    Browser,
    /// Fork: the Team info overlay (`team_overlay.rs`).
    TeamInfo,
    /// Fork (timers): the timers popover or overlay (`timers_overlay.rs`).
    Timers,
}

#[derive(Debug)]
pub(super) enum ClientRenameTarget {
    NewWorkspace {
        source_workspace_id: Option<String>,
        cwd: Option<String>,
        suggested_name: String,
    },
    Workspace {
        workspace_id: String,
    },
    NewTab {
        workspace_id: String,
        default_name: String,
    },
    Tab {
        tab_id: String,
        auto_name: bool,
        original_name: String,
    },
    Pane {
        pane_id: String,
    },
    /// `tabs` layout: type an existing group name to move the tab there, or a new
    /// name to create the group with this tab.
    MoveTabToGroup {
        tab_id: String,
        pane_id: String,
        tab_label: Option<String>,
    },
    /// Fork: a team's purpose; `make` sends `team.make` (the group is not a
    /// team yet), else `team.set_purpose`. `reopen` brings Team info back
    /// when the modal closes (saved or not).
    TeamPurpose {
        workspace_id: String,
        make: bool,
        reopen: bool,
    },
    /// Fork: a member's role (`team.set_role`); empty clears it.
    TeamRole {
        pane_id: String,
        workspace_id: String,
        reopen: bool,
    },
    /// Fork: any agent pane's role (`agents.set_meta`; `team.set_role` for a
    /// member on a server without it). `member` names the team rename rules
    /// in the title. `known`: the prompt opened with the current role (a
    /// member's); a non-member's role is not on the client, so an empty
    /// save there sends nothing rather than clearing a role unseen.
    AgentRole {
        pane_id: String,
        member: bool,
        known: bool,
    },
}

#[derive(Debug)]
pub(super) struct ClientRenameOverlay {
    pub(super) title: &'static str,
    pub(super) input: TextEditor,
    pub(super) target: ClientRenameTarget,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum ClientNavigatorFilter {
    Blocked,
    Working,
    Idle,
    Done,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum ClientNavigatorTarget {
    Machine {
        endpoint_id: ClientEndpointId,
    },
    Workspace {
        endpoint_id: ClientEndpointId,
        workspace_id: String,
    },
    Pane {
        endpoint_id: ClientEndpointId,
        pane_id: String,
    },
}

#[derive(Clone, Debug)]
pub(super) struct ClientNavigatorRow {
    pub(super) depth: u8,
    pub(super) label: String,
    pub(super) meta: String,
    pub(super) detail: String,
    pub(super) agent: Option<String>,
    pub(super) status: Option<crate::api::schema::AgentStatus>,
    pub(super) stale: bool,
    pub(super) current: bool,
    pub(super) target: ClientNavigatorTarget,
}

#[derive(Debug)]
pub(super) struct ClientNavigatorOverlay {
    pub(super) query: TextEditor,
    pub(super) search_focused: bool,
    pub(super) selected: Option<ClientNavigatorTarget>,
    pub(super) scroll: usize,
    pub(super) filter: Option<ClientNavigatorFilter>,
}

#[derive(Debug)]
pub(super) struct ClientHelpOverlay {
    pub(super) query: TextEditor,
    pub(super) search_focused: bool,
    pub(super) scroll: usize,
}

#[derive(Debug)]
pub(super) struct ClientGlobalMenuOverlay {
    pub(super) highlighted: usize,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum ClientSettingsSection {
    Theme,
    Indicators,
    Sound,
    Toast,
    Integrations,
    Backups,
    Reminders,
    ClosedSessions,
    News,
    Browser,
    Coordinator,
    /// Fork: wrapping claude / codex in herdr+ panes (`settings_agents.rs`).
    Agents,
}

impl ClientSettingsSection {
    pub(super) const ALL: &[Self] = &[
        Self::Theme,
        Self::Indicators,
        Self::Sound,
        Self::Toast,
        Self::Integrations,
        Self::Backups,
        Self::Reminders,
        Self::ClosedSessions,
        Self::News,
        Self::Browser,
        Self::Coordinator,
        Self::Agents,
    ];

    pub(super) fn label(self) -> &'static str {
        match self {
            Self::Theme => "theme",
            Self::Indicators => "indicators",
            Self::Sound => "sound",
            Self::Toast => "toasts",
            Self::Integrations => "integrations",
            Self::Backups => "backups",
            Self::Reminders => "reminders",
            Self::ClosedSessions => "closed",
            Self::News => "news",
            Self::Browser => "browser",
            Self::Coordinator => "coordinator",
            Self::Agents => "agents",
        }
    }
}

/// The endpoint's `agent.transcripts` result, shown read-only in the
/// settings overlay.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct ClientTranscriptStore {
    pub(super) store_dir: String,
    pub(super) enabled: bool,
    pub(super) sessions: u64,
    pub(super) native_missing: u64,
    pub(super) transcript_bytes: u64,
    pub(super) disk_bytes: u64,
    pub(super) last_pass: Option<crate::api::schema::AgentTranscriptBackupPass>,
    pub(super) next_pass_in_ms: Option<u64>,
    /// When the result arrived, so the next-pass countdown can tick.
    pub(super) received_at: std::time::Instant,
}

#[derive(Debug)]
pub(super) struct ClientSettingsOverlay {
    pub(super) section: ClientSettingsSection,
    pub(super) selected: usize,
    pub(super) original_theme_name: String,
    pub(super) original_palette: Palette,
    pub(super) theme_preview: Option<String>,
    pub(super) integrations: Vec<crate::api::schema::IntegrationInfo>,
    pub(super) integration_messages: Vec<String>,
    pub(super) loading_integrations: bool,
    pub(super) installing_integrations: bool,
    pub(super) transcripts: Option<ClientTranscriptStore>,
    /// The closed section's list and filter (boxed: the overlay enum stays
    /// small).
    pub(super) closed: Box<super::settings_closed::ClientClosedSessions>,
    pub(super) loading_transcripts: bool,
    /// `ui.idle_reminder_minutes` as the reminders section lists it, refreshed
    /// on entering the section and after applying a choice.
    pub(super) idle_reminder_minutes: u32,
    /// The sound section's open picker, if any.
    /// (boxed: the overlay enum stays small)
    pub(super) sound_picker: Option<Box<super::settings_sounds::ClientSoundPicker>>,
    /// The reminders section's open daily time picker, if any.
    pub(super) daily_time_picker: Option<Vec<super::settings_daily_time::ClientDailyTimeChoice>>,
    /// The news section's record and picker (boxed: the overlay enum stays
    /// small).
    pub(super) news: Box<super::settings_news::ClientNewsSettings>,
    /// The browser section's record and endpoint (boxed: the overlay enum
    /// stays small).
    pub(super) browser: Box<super::settings_browser::ClientBrowserSettings>,
    /// Fork: the coordinator section's record and picker (boxed: the
    /// overlay enum stays small).
    pub(super) coordinator: Box<super::settings_coordinator::ClientCoordinatorSettings>,
    /// Fork: the agents section's record, endpoint and armed `[fix]`
    /// (boxed: the overlay enum stays small).
    pub(super) agents: Box<super::settings_agents::ClientAgentsSettings>,
}

#[derive(Debug)]
pub(super) struct ClientWorktreeCreateOverlay {
    pub(super) source_workspace_id: String,
    pub(super) repo_name: String,
    pub(super) branch: TextEditor,
    pub(super) checkout_path: String,
    pub(super) error: Option<String>,
    pub(super) creating: bool,
}

#[derive(Debug, Clone)]
pub(super) struct ClientWorktreeOpenEntry {
    pub(super) path: String,
    pub(super) branch: Option<String>,
    pub(super) is_linked_worktree: bool,
    pub(super) is_detached: bool,
    pub(super) open_workspace_id: Option<String>,
    pub(super) label: String,
}

impl ClientWorktreeOpenEntry {
    pub(super) fn status_label(&self) -> &'static str {
        if self.open_workspace_id.is_some() {
            "open"
        } else if self.branch.is_some() {
            ""
        } else if self.is_detached && self.is_linked_worktree {
            "detached"
        } else {
            "root"
        }
    }

    pub(super) fn matches_query(&self, query: &str) -> bool {
        let query = query.trim().to_lowercase();
        query.is_empty()
            || format!(
                "{} {} {} {}",
                self.label,
                self.branch.as_deref().unwrap_or_default(),
                self.path,
                self.status_label()
            )
            .to_lowercase()
            .contains(&query)
    }
}

#[derive(Debug)]
pub(super) struct ClientWorktreeOpenOverlay {
    pub(super) source_workspace_id: String,
    pub(super) entries: Vec<ClientWorktreeOpenEntry>,
    pub(super) selected: usize,
    pub(super) query: TextEditor,
    pub(super) search_focused: bool,
    pub(super) error: Option<String>,
    pub(super) opening: bool,
}

impl ClientWorktreeOpenOverlay {
    pub(super) fn filtered_indices(&self) -> Vec<usize> {
        self.entries
            .iter()
            .enumerate()
            .filter_map(|(index, entry)| entry.matches_query(&self.query).then_some(index))
            .collect()
    }

    pub(super) fn selected_entry_index(&self) -> Option<usize> {
        let filtered = self.filtered_indices();
        filtered
            .contains(&self.selected)
            .then_some(self.selected)
            .or_else(|| filtered.first().copied())
    }
}

#[derive(Debug)]
pub(super) struct ClientWorktreeRemoveOverlay {
    pub(super) workspace_id: String,
    pub(super) path: String,
    pub(super) error: Option<String>,
    pub(super) removing: bool,
    pub(super) force_confirmation: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum ClientContextMenuAction {
    Rename,
    Close,
    NewWorktree,
    OpenWorktree,
    RemoveWorktree,
    ToggleGroup,
    NewTab,
    RenamePane,
    ClearPaneName,
    SwapWithFocusedPane,
    SplitRight,
    SplitDown,
    Zoom,
    ToggleRightClickPassthrough,
    ClosePane,
    SuspendAgent,
    ActivateAgent,
    Ungroup,
    CloseGroup,
    RestartAgent,
    /// Tab menu: the swatch row; picking sets the swatch under the cursor.
    Color,
    /// Tab menu: toggle the tab's `important` reminder.
    Important,
    /// Tab menu: the scheduled reminder selector's first row (5m 10m 30m).
    RemindTop,
    /// Tab menu: the selector's second row (1h 6h daily).
    RemindBottom,
    /// News row menu: `news.run`.
    NewsRun,
    /// News row menu: `news.open`.
    NewsOpen,
    /// News row menu: `news.set_enabled` with the opposite of the current value.
    NewsToggleSchedule,
    /// Browser row menu: `browser.focus` on the profile's selected tab.
    BrowserFocusWindow,
    /// Browser row menu: `browser.start` / `browser.stop` for the profile.
    BrowserToggleProfile,
    /// Browser row menu: the Browser overlay.
    BrowserOpenOverlay,
    /// Fork: a coordinator row menu item.
    Coordinator(super::coordinator::CoordinatorMenuAction),
    /// Fork, group menu (`teams.rs`): make the group a team (the purpose
    /// prompt), open Team info, edit the purpose, disband the team.
    MakeTeam,
    TeamInfo,
    EditPurpose,
    DisbandTeam,
    /// Fork, tab menu in a team group: set the role, leave, or join.
    SetTeamRole,
    LeaveTeam,
    JoinTeam,
    /// Fork: tab and pane menus: open or close the tab's info dock.
    ToggleInfoPane,
    /// Fork: tab and pane menus: copy the agent's native session id
    /// (`context_menu_session.rs`).
    CopySessionId,
    /// Fork, tab menu of any agent tab: "Set role…" (`agents.set_meta`).
    SetRole,
    /// Fork (sidebar v3), tab menu: toggle the tab's pin (`tab.set_pinned`).
    Pin,
    /// Fork, tab menu: mute or unmute the tab's notifications
    /// (`tab.set_muted`).
    Mute,
    /// Fork, tab menu of a live Claude agent tab: handoff, then compact
    /// (`agents.handoff`).
    HandoffCompact,
    /// Fork, tab menu: turn the tab's do-not-disturb on or off
    /// (`tab.set_dnd`).
    Dnd,
    /// Fork (companion launcher), Browser row menu: `browser.companion`
    /// (Focus / Start / Restart / Stop companion).
    BrowserCompanion(crate::api::schema::BrowserCompanionAction),
    /// Fork (companion launcher), tab and Browser row menus: dock the
    /// browser on the tab, or undock it.
    BrowserToggleDock,
    /// Fork (companion launcher), tab menu: the tab's Browser view.
    BrowserToggleView,
    /// Fork (tab groups), tab menu: the move-to-group name prompt for the
    /// menu's tab.
    MoveToGroup,
    /// Fork (tab groups), tab menu of a grouped tab: move it to the
    /// ungrouped bucket.
    RemoveFromGroup,
    /// Fork (seen on reply), tab menu: "Mark as read" (`tab.set_seen`).
    MarkRead,
    /// Fork (seen on reply), tab menu: "Mark as unread" (`tab.set_seen`).
    MarkUnread,
    /// Fork (Active muted), Active header menu: show or hide muted tabs in
    /// the block (client-only).
    ToggleActiveMuted,
}

/// The tab menu's swatch row: the tab's color captured when the menu opened
/// (bracketed) and the swatch the keyboard cursor sits on (an index into
/// `tab_color::picker_choices`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(super) struct ClientTabMenuColor {
    pub(super) current: Option<crate::api::schema::TabColor>,
    pub(super) cursor: usize,
}

/// The tab menu's scheduled reminder selector: the tab's interval captured
/// when the menu opened (bracketed) and the option the keyboard cursor sits
/// on (an index into `TabRemindInterval::ALL`; 0-2 on the first row, 3-5 on
/// the second).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(super) struct ClientTabMenuRemind {
    pub(super) current: Option<crate::api::schema::TabRemindInterval>,
    pub(super) cursor: usize,
}

/// The agent pane a tab context menu acts on.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct ClientTabMenuAgent {
    pub(super) pane_id: String,
    pub(super) suspended: bool,
    /// Fork: "Set role…" is offered (the server advertised
    /// `agents.set_meta` when the menu opened).
    pub(super) set_role: bool,
    /// Fork: "Handoff & compact" is offered (a live Claude agent and a
    /// server that advertised `agents.handoff` when the menu opened).
    pub(super) handoff: bool,
}

#[derive(Debug)]
pub(super) enum ClientContextMenuTarget {
    Workspace {
        workspace_id: String,
        is_git: bool,
        is_linked_worktree: bool,
        has_worktree_children: bool,
        close_group: bool,
        collapsed: bool,
    },
    Tab {
        tab_id: String,
        workspace_id: String,
        /// The tab's agent pane, captured when the menu opened, for Suspend/Activate items.
        agent: Option<ClientTabMenuAgent>,
        /// The swatch row: the tab's color when the menu opened and the swatch cursor.
        color: ClientTabMenuColor,
        /// Whether the tab was important when the menu opened.
        important: bool,
        /// The reminder selector: the tab's interval when the menu opened and
        /// the cursor.
        remind: ClientTabMenuRemind,
        /// Fork: the team items, when the tab's agent pane is in a team
        /// group of a server advertising `team.get`.
        team: Option<super::teams::ClientTabTeamMenu>,
        /// Fork: the native session id (Claude session, Codex thread) of the
        /// tab's agent, filled by the `pane.get` reply after the menu opened.
        session_id: Option<String>,
        /// Fork (sidebar v3): whether the tab was pinned when the menu opened.
        pinned: bool,
        /// Fork (sidebar v3): the server advertises `tab.set_pinned` (the
        /// Pin item shows only then).
        pin_supported: bool,
        /// Fork: whether the tab's notifications were muted when the menu
        /// opened.
        muted: bool,
        /// Fork: the server advertises `tab.set_muted` (the Mute item shows
        /// only then).
        mute_supported: bool,
        /// Fork: whether the tab was in do-not-disturb when the menu opened.
        dnd: bool,
        /// Fork: the server advertises `tab.set_dnd` (the Do not disturb
        /// item shows only then).
        dnd_supported: bool,
        /// Fork (seen on reply): the read/unread item when the menu opened:
        /// `Some(true)` "Mark as read", `Some(false)` "Mark as unread",
        /// `None` neither (focus mode, no idle or finished agent, or no
        /// `tab.set_seen` on the server; tab_seen.rs).
        seen_item: Option<bool>,
        /// Fork (companion browser): the tab's browser session when the menu
        /// opened (`browser.get` `sessions`): its active page's title (the
        /// URL without one) and whether a page needs the user.
        browser_page: Option<(String, bool)>,
        /// Fork (tab groups): in the `tabs` layout, whether the tab sits in a
        /// group (not the ungrouped bucket); `None` in another layout, where
        /// the menu has no grouping items.
        grouped: Option<bool>,
        /// Fork (companion launcher): (docked, Browser view) where the
        /// browser docks (the local endpoint of a server that takes
        /// placements).
        browser_dock: Option<(bool, bool)>,
    },
    /// A space shown as a tab group in the `tabs` layout. Fork: `team` is
    /// the team items' state, `None` without `team.get` on the server.
    Group {
        workspace_id: String,
        team: Option<super::teams::ClientGroupTeamMenu>,
    },
    Pane {
        pane_id: String,
        workspace_id: String,
        source_pane_id: Option<String>,
        has_manual_label: bool,
        right_click_passthrough: bool,
        /// Fork: the pane agent's native session id, filled like the Tab
        /// target's.
        session_id: Option<String>,
    },
    /// The `tabs` layout's pinned News row; `enabled` is the schedule state
    /// when the menu opened (the toggle item flips it).
    News { enabled: bool },
    /// Fork: the `tabs` layout's pinned coordinator row, with its items as
    /// they were when the menu opened.
    Coordinator {
        items: Vec<super::coordinator::CoordinatorMenuItem>,
    },
    /// Fork (Active muted): the tabs sidebar's Active header; `muted_shown`
    /// is whether the block listed muted tabs when the menu opened.
    ActiveHeader { muted_shown: bool },
}

#[derive(Debug)]
pub(super) struct ClientContextMenuOverlay {
    pub(super) target: ClientContextMenuTarget,
    pub(super) x: u16,
    pub(super) y: u16,
    pub(super) highlighted: usize,
}

pub(super) struct ClientContextMenuItem {
    /// Fork (companion browser): owned for the tab menu's page title row.
    pub(super) label: std::borrow::Cow<'static, str>,
    pub(super) action: ClientContextMenuAction,
    /// Fork (menu design): the item's glyph, section and kind
    /// (`context_menu_look.rs`).
    pub(super) look: super::context_menu_look::MenuLook,
}

#[derive(Debug)]
pub(super) struct ClientTabCloseConfirmation {
    pub(super) pane_id: Option<String>,
    pub(super) tab_id: String,
    pub(super) workspace: WorkspaceNavigationTarget,
}

#[derive(Debug)]
pub(super) struct ClientConfirmCloseOverlay {
    pub(super) workspace_id: String,
    pub(super) close_group: bool,
    pub(super) tab_target: Option<ClientTabCloseConfirmation>,
    pub(super) title: String,
    pub(super) detail: String,
    /// Fork: the confirmation is for "Ungroup (disbands team)": accepting
    /// ungroups instead of closing.
    pub(super) ungroup: bool,
}

#[derive(Debug)]
pub(super) enum ClientShellOverlay {
    Onboarding,
    ProductAnnouncement(crate::app::state::ProductAnnouncementState),
    ReleaseNotes(crate::app::state::ReleaseNotesState),
    Rename(ClientRenameOverlay),
    ConfirmClose(ClientConfirmCloseOverlay),
    Help(ClientHelpOverlay),
    Navigator(ClientNavigatorOverlay),
    WorktreeCreate(ClientWorktreeCreateOverlay),
    WorktreeOpen(ClientWorktreeOpenOverlay),
    WorktreeRemove(ClientWorktreeRemoveOverlay),
    ContextMenu(ClientContextMenuOverlay),
    GlobalMenu(ClientGlobalMenuOverlay),
    Settings(ClientSettingsOverlay),
    /// The herdr browser's profiles and tabs (`browser.rs`, client-local).
    Browser(super::browser::ClientBrowserOverlay),
    /// Fork: a team group's members, roles and purpose (`team_overlay.rs`).
    TeamInfo(super::team_overlay::ClientTeamOverlay),
    /// Fork (timers): an agent's timers popover, or the machine's Timers
    /// overlay (`timers_overlay.rs`).
    Timers(super::timers_overlay::ClientTimersOverlay),
}

impl ClientShellOverlay {
    pub(super) fn kind(&self) -> ClientShellOverlayKind {
        match self {
            Self::Onboarding => ClientShellOverlayKind::Onboarding,
            Self::ProductAnnouncement(_) => ClientShellOverlayKind::ProductAnnouncement,
            Self::ReleaseNotes(_) => ClientShellOverlayKind::ReleaseNotes,
            Self::Rename(_) => ClientShellOverlayKind::Rename,
            Self::ConfirmClose(_) => ClientShellOverlayKind::ConfirmClose,
            Self::Help(_) => ClientShellOverlayKind::Help,
            Self::Navigator(_) => ClientShellOverlayKind::Navigator,
            Self::WorktreeCreate(_) => ClientShellOverlayKind::WorktreeCreate,
            Self::WorktreeOpen(_) => ClientShellOverlayKind::WorktreeOpen,
            Self::WorktreeRemove(_) => ClientShellOverlayKind::WorktreeRemove,
            Self::ContextMenu(_) => ClientShellOverlayKind::ContextMenu,
            Self::GlobalMenu(_) => ClientShellOverlayKind::GlobalMenu,
            Self::Settings(_) => ClientShellOverlayKind::Settings,
            Self::Browser(_) => ClientShellOverlayKind::Browser,
            Self::TeamInfo(_) => ClientShellOverlayKind::TeamInfo,
            Self::Timers(_) => ClientShellOverlayKind::Timers,
        }
    }
}

#[derive(Debug)]
pub(super) enum PendingEndpointKind {
    Generic,
    ProductAnnouncementDismiss {
        version: String,
        id: String,
    },
    ReleaseNotesDismiss,
    PopupCommand,
    ReloadConfig,
    IntegrationList,
    IntegrationInstall,
    AgentTranscripts,
    SessionClosedList,
    SessionClosedReopen,
    SessionClosedRemove,
    NewsGet,
    NewsRun,
    NewsOpen,
    NewsSetEnabled,
    NewsSetTimes,
    NewsSetQuietHours,
    BrowserGet,
    BrowserFocus,
    BrowserStart,
    BrowserStop,
    BrowserSettings,
    BrowserSettingsSet,
    BrowserFix,
    /// Fork (companion launcher): `browser.companion`.
    BrowserCompanion,
    /// Fork: `agents.settings` / `agents.settings.set` / `agents.fix`
    /// (`settings_agents.rs`).
    AgentsSettings,
    AgentsSettingsSet,
    AgentsFix,
    /// Fork: a `coordinator.*` request.
    Coordinator(super::coordinator::CoordinatorRequestKind),
    /// Fork: a `team.*` request (`teams.rs`).
    Team(super::teams::TeamRequestKind),
    /// Fork: the info dock's `notes.get`.
    InfoNotesGet,
    /// Fork: the info dock's `notes.set` (a save or a task tick).
    InfoNotesWrite,
    /// Fork: the `pane.get` a tab or pane menu sends when it opens, for the
    /// agent's session id (`context_menu_session.rs`).
    ContextMenuSession {
        pane_id: String,
    },
    /// Fork (suspended history): the `agent.history` of a suspended pane
    /// on screen (`suspended_history.rs`); never a notice.
    SuspendedHistory {
        pane_id: String,
    },
    PrepareWorktreeCreate {
        workspace_id: String,
    },
    PrepareWorktreeOpen {
        workspace_id: String,
    },
    PrepareWorktreeRemove {
        workspace_id: String,
    },
    WorktreeCreate,
    WorktreeOpen,
    WorktreeRemove {
        forced: bool,
    },
    SelectionCopy,
    PaneScroll {
        pane_id: String,
        serial: u64,
    },
    WordSelection {
        pane_id: String,
        absolute_row: u32,
        generation: u64,
    },
    PaneLinkResolve {
        target: super::link_hover::LinkHoverTarget,
    },
    PaneLinkActivate {
        pane_id: String,
        inner_rect: Rect,
        fallback_events: Vec<crossterm::event::MouseEvent>,
    },
    CopyMotion {
        pane_id: String,
        origin: crate::api::schema::PaneTextPoint,
        session_generation: u64,
    },
    CopySearch {
        pane_id: String,
        origin: crate::api::schema::PaneTextPoint,
        query: String,
        direction: crate::api::schema::PaneCopySearchDirection,
        repeat: bool,
        generation: u64,
        session_generation: u64,
    },
    /// Fork (force suspend): a plain `agent.suspend` / `agent.restart` of
    /// `target`; a refusal a forced exit overrides offers the force button
    /// (`force_notice.rs`).
    ForceableAgentStop {
        target: String,
        restart: bool,
    },
    /// Fork (toolbar new tab): the toolbar `+`'s loose `tab.create`; its
    /// reply moves the new tab to the top (`sidebar_filter.rs`).
    ToolbarNewTab,
    /// Fork (toolbar new tab): that follow-up `tab.move`; never a notice.
    ToolbarNewTabMove,
    /// Fork (perf watch): the readout's `server.perf_summary` poll; never a
    /// notice (`perf_readout.rs`).
    PerfSummary,
    /// Fork (machine tabs): the `agent.notice_dismiss` of cards dismissed
    /// while `endpoint_id` was not shown; unanswered, they wait again
    /// (`machine_surfaces.rs`), never a notice.
    DeferredNoticeDismiss {
        endpoint_id: ClientEndpointId,
        ids: Vec<String>,
    },
}

pub(super) struct PendingEndpointRequest {
    pub(super) boot_id: String,
    pub(super) method_name: String,
    pub(super) confirmation_workspace_id: Option<String>,
    pub(super) kind: PendingEndpointKind,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(super) enum ClientEndpointNoticeKind {
    Unsupported,
    Rejected,
    Timeout,
    Unavailable,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub(super) struct ClientEndpointNoticeKey {
    pub(super) boot_id: String,
    pub(super) kind: ClientEndpointNoticeKind,
    pub(super) code: String,
}

pub(super) struct ClientVisibleEndpointNotice {
    pub(super) key: ClientEndpointNoticeKey,
    pub(super) title: String,
    pub(super) body: String,
    pub(super) deadline: std::time::Instant,
    /// Fork (force suspend): the notice's force button (`force_notice.rs`).
    pub(super) force: Option<super::force_notice::ClientNoticeForce>,
}

pub(crate) struct ClientShellEndpointError {
    pub code: Option<String>,
    pub message: String,
}

pub(crate) enum ClientShellNotificationEffect {
    Sound {
        sound: crate::sound::Sound,
        agent: Option<String>,
    },
    Terminal {
        title: String,
        body: Option<String>,
    },
    System {
        title: String,
        body: Option<String>,
        #[cfg(windows)]
        target: Option<ClientSystemNotificationTarget>,
    },
}

#[cfg(windows)]
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ClientSystemNotificationTarget {
    pub(crate) endpoint_id: ClientEndpointId,
    pub(crate) boot_id: String,
    pub(crate) pane_id: String,
}

pub(super) struct ClientPendingNotification {
    pub(super) endpoint_id: ClientEndpointId,
    pub(super) event: SemanticNotification,
    pub(super) deadline: std::time::Instant,
    pub(super) expires_at: std::time::Instant,
    pub(super) validate_state: bool,
    /// Fork: the reminder that raised it, if any; plays `Sound::Reminder`.
    pub(super) reminder: Option<super::idle_reminders::ClientReminderKind>,
}

pub(super) struct ClientVisibleNotification {
    pub(super) endpoint_id: ClientEndpointId,
    pub(super) event: SemanticNotification,
    pub(super) deadline: std::time::Instant,
    /// Fork: the reminder that raised it, if any; its card shows the
    /// reminder's marker instead of the dot.
    pub(super) reminder: Option<super::idle_reminders::ClientReminderKind>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum ClientInputTarget {
    Pane(String),
    Popup(String),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct ClientInputContext {
    pub(super) mode: ClientShellMode,
    pub(super) overlay: Option<ClientShellOverlayKind>,
    pub(super) popup_terminal_id: Option<String>,
    pub(super) popup_pending: bool,
    pub(super) retained_selection: bool,
    /// Fork: the info dock has the keyboard.
    pub(super) info_dock_focused: bool,
    /// Fork (sidebar filters): the sidebar's search field has the keyboard.
    pub(super) sidebar_search_focused: bool,
}

type ClientInputLeases = crate::input::InputLeaseTable<u8, ClientInputContext, ClientInputTarget>;

#[derive(Clone, Debug)]
pub(super) struct ClientPaneClick {
    pub(super) pane_id: String,
    pub(super) viewport_row: u16,
    pub(super) col: u16,
    pub(super) at: std::time::Instant,
}

impl ClientPaneClick {
    pub(super) fn is_double_click_for(&self, next: &Self) -> bool {
        self.pane_id == next.pane_id
            && next.at.duration_since(self.at) <= std::time::Duration::from_millis(350)
            && self.viewport_row.abs_diff(next.viewport_row) <= 1
            && self.col.abs_diff(next.col) <= 1
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum ClientSelectionAutoscrollDirection {
    Up,
    Down,
}

#[derive(Clone, Debug)]
pub(super) struct ClientSelectionAutoscroll {
    pub(super) pane_id: String,
    pub(super) direction: ClientSelectionAutoscrollDirection,
    pub(super) last_mouse_column: u16,
    pub(super) last_mouse_row: u16,
    pub(super) inner_rect: Rect,
    pub(super) offset_from_bottom: usize,
    pub(super) max_offset_from_bottom: usize,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum ClientCopySelection {
    Character {
        anchor: crate::api::schema::PaneTextPoint,
    },
    Linewise {
        anchor_row: u32,
    },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct ClientCopySearchPrompt {
    pub(super) direction: crate::api::schema::PaneCopySearchDirection,
    pub(super) query: TextEditor,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum ClientCopyOperation {
    Motion(crate::api::schema::PaneCopyMotion),
    Search {
        query: String,
        direction: crate::api::schema::PaneCopySearchDirection,
        repeat: bool,
    },
}

pub(super) struct ClientCopySearchResult {
    pub(super) content_revision: u64,
    pub(super) matches: Vec<crate::api::schema::PaneTextRange>,
    pub(super) total: u64,
    pub(super) current: Option<usize>,
    pub(super) current_global: Option<u64>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct ClientCopyModeState {
    pub(super) pane_id: String,
    pub(super) content_revision: u64,
    pub(super) geometry: (u16, u16),
    pub(super) alternate_screen_active: bool,
    pub(super) cursor: crate::api::schema::PaneTextPoint,
    pub(super) offset_from_bottom: usize,
    pub(super) max_offset_from_bottom: usize,
    pub(super) entry_offset_from_bottom: usize,
    pub(super) selection: Option<ClientCopySelection>,
    pub(super) search_prompt: Option<ClientCopySearchPrompt>,
    pub(super) search_query: String,
    pub(super) search_direction: Option<crate::api::schema::PaneCopySearchDirection>,
    pub(super) search_matches: Vec<crate::api::schema::PaneTextRange>,
    pub(super) search_total: u64,
    pub(super) search_current: Option<usize>,
    pub(super) search_current_global: Option<u64>,
    pub(super) search_generation: u64,
    pub(super) copy_after_search: bool,
}

pub(crate) struct ClientShellState {
    pub(super) machine_diagnostics: super::machine_diagnostics::MachineDiagnostics,
    pub(super) config: ClientShellConfig,
    pub(super) snapshot: Option<Box<ClientShellSnapshot>>,
    /// Pane ids the active snapshot reports as suspended; refreshed with the snapshot so
    /// per-frame and per-event checks don't rescan `snapshot.agents`.
    pub(super) suspended_pane_ids: HashSet<String>,
    /// Fork (suspended history): the suspended panes' transcript views.
    pub(super) suspended_history: super::suspended_history::SuspendedHistoryState,
    pub(super) active_snapshot_generation: Option<u64>,
    pub(super) pane_surface_generation: Option<u64>,
    pub(super) pane_surface: Option<PaneSurfaceFrame>,
    /// A future projection surface waits here until its matching snapshot arrives. The visible
    /// pane surface always remains an exact snapshot pair.
    pub(super) pending_pane_surface: Option<PaneSurfaceFrame>,
    pub(super) graphics: crate::kitty_graphics::surface::ClientState,
    pub(super) graphics_cell_size: crate::kitty_graphics::HostCellSize,
    pub(super) popup_terminal_id: Option<String>,
    pub(super) sidebar_collapsed: bool,
    pub(super) sidebar_collapsed_manual: bool,
    pub(super) sidebar_width: u16,
    pub(super) sidebar_width_manual: bool,
    pub(super) sidebar_section_split: f32,
    pub(super) sidebar_section_split_manual: bool,
    pub(super) agent_panel_sort_manual: bool,
    pub(super) last_sidebar_divider_click: Option<std::time::Instant>,
    pub(super) chrome_drag: Option<ClientChromeDrag>,
    pub(super) workspace_press: Option<ClientWorkspacePress>,
    pub(super) tab_press: Option<ClientTabPress>,
    pub(super) collapsed_groups: HashSet<String>,
    pub(super) remote_collapsed_groups: HashMap<ClientEndpointId, HashSet<String>>,
    pub(super) workspace_scroll: usize,
    pub(super) agent_scroll: usize,
    pub(super) pending_agent_reveal: Option<(ClientEndpointId, String)>,
    pub(super) tab_scroll: usize,
    pub(super) mobile_switcher_scroll: usize,
    pub(super) reveal_focused_workspace: bool,
    pub(super) reveal_mobile_workspace: bool,
    pub(super) mobile_switcher_suspended: bool,
    pub(super) reveal_focused_tab: bool,
    pub(super) last_tab_bar_width: Option<u16>,
    pub(super) last_composed_size: Option<(u16, u16)>,
    pub(super) last_composed_at: Option<std::time::Instant>,
    /// Fork (dock sync): bumped whenever the active snapshot is replaced, so
    /// a presented frame says which snapshot it showed (`DrawnDock`).
    pub(super) presentation_serial: u64,
    /// Fork: when the breathing glyph animation's cycle started.
    pub(super) breathe_epoch: std::time::Instant,
    /// Fork: test override of the clock the breathing phase is read from.
    pub(super) breathe_clock: Option<std::time::Instant>,
    pub(super) selection_repaint_deadline: Option<std::time::Instant>,
    pub(super) hits: ShellHitMap,
    pub(super) endpoints: Vec<ClientShellEndpoint>,
    pub(super) active_endpoint_id: ClientEndpointId,
    pub(super) collapsed_endpoints: HashSet<ClientEndpointId>,
    pub(super) mode: ClientShellMode,
    pub(super) navigate_workspace_id: Option<WorkspaceNavigationTarget>,
    pub(super) pending_workspace_highlight: Option<PendingWorkspaceHighlight>,
    pub(super) reveal_navigation_workspace: bool,
    pub(super) overlay: Option<ClientShellOverlay>,
    pub(super) previous_pane_id: Option<String>,
    pub(super) pane_mouse_gesture: Option<ClientPaneMouseGesture>,
    pub(super) link_hover: Option<super::link_hover::LinkHover>,
    pub(super) url_click_consumes_until_up: bool,
    /// The host terminal reports key releases (Kitty event types), so text
    /// presses can be tracked until their release arrives.
    pub(super) host_reports_key_releases: bool,
    /// The host tty's erase character is `^H`: a raw 0x08 is Backspace, not
    /// Ctrl+H (MobaXterm, PuTTY-style terminals; tmux reads VERASE the same way).
    pub(super) host_erase_is_ctrl_h: bool,
    /// The focused pane asks for every key as an escape code, so Herdr pushed
    /// report-all to the host; plain text input then reaches it as text.
    pub(super) host_reports_all_keys: bool,
    pub(super) replaying_url_click: bool,
    pub(super) selection: Option<crate::selection::Selection<String>>,
    pub(super) last_pane_click: Option<ClientPaneClick>,
    pub(super) selection_autoscroll: Option<ClientSelectionAutoscroll>,
    pub(super) selection_autoscroll_deadline: Option<std::time::Instant>,
    pub(super) selection_highlight_clear_deadline: Option<std::time::Instant>,
    pub(super) word_selection_gesture: Option<ClientWordSelection>,
    pub(super) word_selection_generation: u64,
    pub(super) copy_mode: Option<ClientCopyModeState>,
    pub(super) copy_session_generation: u64,
    pub(super) copy_operation_in_flight: bool,
    pub(super) copy_operation_queue: VecDeque<ClientCopyOperation>,
    pub(super) copy_input_queue: VecDeque<crate::input::TerminalKey>,
    pub(super) next_scroll_serial: u64,
    pub(super) pane_scroll_in_flight: HashMap<String, u64>,
    pub(super) pane_scroll_queued: HashMap<String, usize>,
    pub(super) pane_scroll_targets: HashMap<String, usize>,
    pub(super) copy_feedback: Option<crate::app::state::CopyFeedback>,
    pub(super) copy_feedback_deadline: Option<std::time::Instant>,
    pub(super) host_mouse_pixels: Option<crate::input::mouse::HostPixels>,
    pub(super) input_leases: ClientInputLeases,
    pub(super) popup_pending: bool,
    pub(super) popup_pending_deadline: Option<std::time::Instant>,
    pub(super) next_request_id: u64,
    pub(super) pending_requests: HashMap<String, PendingEndpointRequest>,
    pub(super) pending_integration_installs: usize,
    pub(super) pending_notifications: Vec<ClientPendingNotification>,
    /// Visible toast cards, oldest first. Timed mode holds at most one (the rest wait in
    /// `queued_notifications`); sticky mode keeps every card until it is cleared.
    pub(super) visible_notifications: VecDeque<ClientVisibleNotification>,
    pub(super) queued_notifications: VecDeque<ClientVisibleNotification>,
    /// Fork: each endpoint's agent cards as its last
    /// `endpoint.agent-notices.v1` payload listed them, with the seen set
    /// that keeps old cards from ringing (`agent_cards.rs`).
    pub(super) agent_cards: super::agent_cards::AgentCardsByEndpoint,
    /// Important tabs waiting in Done/Blocked, keyed by endpoint and tab id
    /// (`idle_reminders.rs`).
    pub(super) idle_reminders:
        HashMap<(ClientEndpointId, String), super::idle_reminders::ClientIdleReminder>,
    /// The news desk as `news.get` last reported it (`news.rs`).
    pub(super) news: super::news::ClientNewsState,
    /// The herdr browser as `browser.get` last reported it (`browser.rs`).
    pub(super) browser: super::browser::ClientBrowserState,
    /// Fork: the coordinator as `coordinator.get` last reported it
    /// (`coordinator.rs`, glue in `coordinator_shell.rs`).
    pub(super) coordinator: super::coordinator::ClientCoordinatorState,
    /// Fork: each endpoint's teams as its last `endpoint.teams.v1` push
    /// listed them (`teams.rs`).
    pub(super) teams: HashMap<ClientEndpointId, super::teams::ClientTeamsState>,
    /// Fork: each endpoint's panes in voice mode as its last
    /// `endpoint.voice.v1` push listed them (`voice.rs`).
    pub(super) voice: HashMap<ClientEndpointId, super::voice::ClientVoiceState>,
    /// Fork: the info dock; `None` until the first toggle (lazy).
    pub(super) info_dock: Option<Box<super::info_dock::ClientInfoDockState>>,
    /// Fork: the info dock's width (`ui.info_pane_width` until dragged).
    pub(super) info_dock_width: u16,
    /// Fork: the width was dragged or stepped; only then it is remembered.
    pub(super) info_dock_width_manual: bool,
    /// Fork (companion launcher): the browser dock and Browser view
    /// (`browser_dock.rs`).
    pub(super) browser_dock: super::browser_dock::ClientBrowserDockState,
    /// Fork (remote browser): the saved machines' browser helpers
    /// (`browser_link.rs`).
    pub(super) browser_link: super::browser_link::ClientBrowserLinkState,
    /// Fork (session header): the hovered header control.
    pub(super) header_hover: Option<super::session_header::HeaderTarget>,
    /// Tabs with a scheduled reminder, keyed like `idle_reminders`.
    pub(super) scheduled_reminders:
        HashMap<(ClientEndpointId, String), super::idle_reminders::ClientScheduledReminder>,
    /// When each endpoint's snapshot was first seen, for scheduled reminders.
    pub(super) reminder_epochs: HashMap<ClientEndpointId, std::time::Instant>,
    /// Test override of the local wall clock daily reminders go by.
    pub(super) reminder_local_time: Option<time::PrimitiveDateTime>,
    /// The daily reminder time the scheduled reminders last went by, to
    /// recompute their next firing when `ui.daily_reminder_time` changes.
    pub(super) reminder_daily_minutes: Option<u32>,
    pub(super) endpoint_notice_seen: HashSet<ClientEndpointNoticeKey>,
    pub(super) visible_endpoint_notice: Option<ClientVisibleEndpointNotice>,
    pub(super) outer_focused: Option<bool>,
    pub(super) ascii_input_source_active: bool,
    pub(super) pending_input_source_changes: Vec<bool>,
    pub(super) host_appearance: Option<crate::terminal_theme::HostAppearance>,
    pub(super) host_appearance_explicit: bool,
    pub(super) host_theme: crate::terminal_theme::TerminalTheme,
    pub(super) local_config_diagnostic: Option<String>,
    pub(super) config_diagnostic: Option<String>,
    pub(super) endpoint_error: Option<String>,
    pub(super) endpoint_error_deadline: Option<std::time::Instant>,
    pub(super) dismissed_product_announcement: Option<(String, String)>,
    /// Fork (sidebar v2): the tabs sidebar's derived state (`sidebar_model.rs`).
    pub(super) sidebar_model: super::sidebar_model::SidebarModel,
    /// Fork (sidebar v2): the hovered tabs sidebar row (mouse motion).
    pub(super) sidebar_hover: Option<super::sidebar_model::SidebarHover>,
    /// Fork (sidebar v2): each endpoint's agent state times as its last
    /// `endpoint.agent-times.v1` push listed them (`agent_times.rs`).
    pub(super) agent_times: HashMap<ClientEndpointId, super::agent_times::ClientAgentTimesState>,
    /// Fork (sidebar v2): the Active agents block folded (`None` until toggled; persisted).
    pub(super) active_agents_folded: Option<bool>,
    /// Fork (sidebar v2): the Active agents block shows past its cap (client-only).
    pub(super) active_agents_expanded: bool,
    /// Fork (sidebar v2): a tab id the tabs sidebar scrolls into view on the
    /// next compose (taken there).
    pub(super) sidebar_reveal_tab: Option<String>,
    /// Fork (sidebar v2): test override of the sidebar's duration clock.
    pub(super) sidebar_clock: Option<std::time::Instant>,
    /// Fork (sidebar v3): each endpoint's pinned tabs as its last
    /// `endpoint.tab-pins.v1` push listed them (`tab_pins.rs`).
    pub(super) tab_pins: HashMap<ClientEndpointId, super::tab_pins::ClientTabPinsState>,
    /// Fork: each endpoint's muted tabs as its last `endpoint.tab-mutes.v1`
    /// push listed them (`tab_mutes.rs`).
    pub(super) tab_mutes: HashMap<ClientEndpointId, super::tab_mutes::ClientTabMutesState>,
    /// Fork: each endpoint's quiet state (do-not-disturb tabs, pending
    /// counts) as its last `endpoint.quiet.v1` push listed it (`quiet.rs`).
    pub(super) quiet: HashMap<ClientEndpointId, super::quiet::ClientQuietState>,
    /// Fork (machine tabs): each machine's News and coordinator tabs as it
    /// last named them (`machine_surfaces.rs`).
    pub(super) fixed_tabs: HashMap<ClientEndpointId, super::machine_surfaces::FixedTabs>,
    /// Fork (machine tabs): the endpoint the last accepted snapshot was of.
    pub(super) shown_endpoint_id: ClientEndpointId,
    /// Fork (machine tabs): settings were saved to this client's config while
    /// a saved machine was shown; Local's server reloads once it is shown.
    pub(super) local_config_reload_due: bool,
    /// Fork (sidebar v3): the Pinned block folded (`None` until toggled; persisted).
    pub(super) pinned_agents_folded: Option<bool>,
    /// Fork (sidebar v3): the Scheduled block folded (`None` until toggled; persisted).
    pub(super) scheduled_agents_folded: Option<bool>,
    /// Fork (timers): the Scheduled block's picked tab (`None` until
    /// picked: Reminders; persisted).
    pub(super) scheduled_tab: Option<super::preferences::ScheduledTabPreference>,
    /// Fork: the suspended runs expanded by a click, by their first tab's id
    /// (persisted). Local's; the saved machines' are `remote_expanded_runs`.
    pub(super) expanded_runs: HashSet<String>,
    /// Fork (machine tabs): the saved machines' `expanded_runs` (persisted).
    pub(super) remote_expanded_runs: HashMap<ClientEndpointId, HashSet<String>>,
    /// Fork (machine tabs): where the user was in the machines not shown
    /// (client-only; `machine_tabs.rs`).
    pub(super) machine_views: HashMap<ClientEndpointId, super::machine_tabs::MachineView>,
    /// Fork (sidebar filters): the tabs sidebar's search and recency
    /// filters (`sidebar_filter.rs`; client-only, never persisted).
    pub(super) sidebar_filter: super::sidebar_filter::SidebarFilter,
    /// Fork (sidebar v3): the Pinned block shows past its cap (client-only).
    pub(super) pins_expanded: bool,
    /// Fork (sidebar v3): the Scheduled block shows past its cap (client-only).
    pub(super) scheduled_expanded: bool,
    /// Fork (sidebar v3): the tabs this client focused, for back/forward
    /// (`tab_history.rs`; client-only, active endpoint only).
    pub(super) tab_history: super::tab_history::TabHistory,
    /// Fork: each endpoint's agent context use as its last
    /// `endpoint.agent-context.v1` push listed it (`agent_context.rs`).
    pub(super) agent_context:
        HashMap<ClientEndpointId, super::agent_context::ClientAgentContextState>,
    /// Fork (timers): each endpoint's agents' schedules and waits as its
    /// last `endpoint.agent-timers.v1` push listed them (`agent_timers.rs`).
    pub(super) agent_timers: HashMap<ClientEndpointId, super::agent_timers::ClientAgentTimersState>,
    /// Fork (perf watch): the `[ui] perf_readout` corner readout
    /// (`perf_readout.rs`; client-only).
    pub(super) perf_readout: super::perf_readout::PerfReadoutState,
    /// Fork (Active muted): this client's show/hide of muted tabs in the
    /// Active block (`None` until toggled: `ui.sidebar_active_muted`
    /// applies; persisted).
    pub(super) active_muted: Option<crate::config::SidebarActiveMutedConfig>,
}

pub(super) fn product_announcement_state(
    announcement: &crate::protocol::ClientShellProductAnnouncement,
) -> crate::app::state::ProductAnnouncementState {
    crate::app::state::ProductAnnouncementState {
        version: announcement.version.clone(),
        id: announcement.id.clone(),
        title: announcement.title.clone(),
        body: announcement.body.clone(),
        scroll: 0,
        preview: announcement.preview,
    }
}

pub(super) fn release_notes_state(
    notes: &crate::protocol::ClientShellReleaseNotes,
) -> crate::app::state::ReleaseNotesState {
    crate::app::state::ReleaseNotesState {
        version: notes.version.clone(),
        body: notes.body.clone(),
        scroll: 0,
        preview: notes.preview,
    }
}

#[derive(Clone, Copy)]
pub(super) struct WorkspaceEntry {
    pub(super) index: usize,
    pub(super) indented: bool,
    pub(super) last_child: bool,
}

impl ClientShellState {
    pub(crate) fn new(mut config: ClientShellConfig) -> Self {
        let breathe_epoch = std::time::Instant::now();
        let preferences = config.preferences.clone();
        let local_config_diagnostic = config.startup_config_diagnostic.take();
        let overlay = config
            .startup_onboarding
            .then_some(ClientShellOverlay::Onboarding);
        let sidebar_collapsed = preferences
            .sidebar_collapsed
            .unwrap_or(config.sidebar_start_collapsed);
        let (min_width, max_width) = crate::config::validated_sidebar_bounds(
            config.sidebar_min_width,
            config.sidebar_max_width,
        )
        .unwrap_or((18, 36));
        let sidebar_width = preferences
            .sidebar_width
            .unwrap_or(config.sidebar_width)
            .clamp(min_width, max_width);
        let sidebar_section_split = preferences
            .sidebar_section_split
            .filter(|split| split.is_finite())
            .map(|split| split.clamp(0.1, 0.9))
            .unwrap_or(0.5);
        let info_dock_width = preferences
            .info_dock_width
            .unwrap_or(config.info_pane_width)
            .max(super::info_dock::DOCK_MIN);
        let info_dock_width_manual = preferences.info_dock_width.is_some();
        let browser_dock_percent = preferences.browser_dock_percent;
        let browser_dock_default = config.browser_dock_width;
        let active_agents_folded = preferences.active_agents_folded;
        let active_muted = preferences.active_muted;
        let pinned_agents_folded = preferences.pinned_agents_folded;
        let scheduled_agents_folded = preferences.scheduled_agents_folded;
        let scheduled_tab = preferences.scheduled_tab;
        let expanded_runs = preferences.expanded_runs.iter().cloned().collect();
        if let Some(sort) = preferences.agent_panel_sort {
            config.agent_panel_sort = sort;
        }
        let mut remote_collapsed_groups = HashMap::<ClientEndpointId, HashSet<String>>::new();
        for saved in preferences.remote_collapsed_groups {
            let Ok(profile_id) = crate::client::endpoint::ProfileId::parse(saved.profile_id) else {
                continue;
            };
            remote_collapsed_groups
                .entry(ClientEndpointId::Ssh(profile_id))
                .or_default()
                .extend(saved.collapsed_groups);
        }
        let mut remote_expanded_runs = HashMap::<ClientEndpointId, HashSet<String>>::new();
        for saved in preferences.remote_expanded_runs {
            let Ok(profile_id) = crate::client::endpoint::ProfileId::parse(saved.profile_id) else {
                continue;
            };
            remote_expanded_runs
                .entry(ClientEndpointId::Ssh(profile_id))
                .or_default()
                .extend(saved.expanded_runs);
        }
        Self {
            machine_diagnostics: Default::default(),
            config,
            snapshot: None,
            suspended_pane_ids: HashSet::new(),
            suspended_history: Default::default(),
            active_snapshot_generation: None,
            pane_surface_generation: None,
            pane_surface: None,
            pending_pane_surface: None,
            graphics: crate::kitty_graphics::surface::ClientState::new(),
            graphics_cell_size: crate::kitty_graphics::HostCellSize {
                width_px: 1,
                height_px: 1,
            },
            popup_terminal_id: None,
            sidebar_collapsed,
            sidebar_collapsed_manual: preferences.sidebar_collapsed.is_some(),
            sidebar_width,
            sidebar_width_manual: preferences.sidebar_width.is_some(),
            sidebar_section_split,
            sidebar_section_split_manual: preferences.sidebar_section_split.is_some(),
            agent_panel_sort_manual: preferences.agent_panel_sort.is_some(),
            last_sidebar_divider_click: None,
            chrome_drag: None,
            workspace_press: None,
            tab_press: None,
            collapsed_groups: preferences.collapsed_groups.into_iter().collect(),
            remote_collapsed_groups,
            workspace_scroll: 0,
            agent_scroll: 0,
            pending_agent_reveal: None,
            tab_scroll: 0,
            mobile_switcher_scroll: 0,
            reveal_focused_workspace: true,
            reveal_mobile_workspace: false,
            mobile_switcher_suspended: false,
            reveal_focused_tab: true,
            last_tab_bar_width: None,
            last_composed_size: None,
            last_composed_at: None,
            presentation_serial: 0,
            breathe_epoch,
            // Tests draw the breath's first frame unless they move the clock.
            breathe_clock: cfg!(test).then_some(breathe_epoch),
            selection_repaint_deadline: None,
            hits: ShellHitMap::default(),
            endpoints: vec![local_endpoint()],
            active_endpoint_id: ClientEndpointId::Local,
            collapsed_endpoints: HashSet::new(),
            mode: ClientShellMode::Terminal,
            navigate_workspace_id: None,
            pending_workspace_highlight: None,
            reveal_navigation_workspace: false,
            overlay,
            previous_pane_id: None,
            pane_mouse_gesture: None,
            link_hover: None,
            url_click_consumes_until_up: false,
            host_reports_key_releases: false,
            host_erase_is_ctrl_h: false,
            host_reports_all_keys: false,
            replaying_url_click: false,
            selection: None,
            last_pane_click: None,
            selection_autoscroll: None,
            selection_autoscroll_deadline: None,
            selection_highlight_clear_deadline: None,
            word_selection_gesture: None,
            word_selection_generation: 0,
            copy_mode: None,
            copy_session_generation: 0,
            copy_operation_in_flight: false,
            copy_operation_queue: VecDeque::new(),
            copy_input_queue: VecDeque::new(),
            next_scroll_serial: 0,
            pane_scroll_in_flight: HashMap::new(),
            pane_scroll_queued: HashMap::new(),
            pane_scroll_targets: HashMap::new(),
            copy_feedback: None,
            copy_feedback_deadline: None,
            host_mouse_pixels: None,
            input_leases: ClientInputLeases::default(),
            popup_pending: false,
            popup_pending_deadline: None,
            next_request_id: 1,
            pending_requests: HashMap::new(),
            pending_integration_installs: 0,
            pending_notifications: Vec::new(),
            visible_notifications: VecDeque::new(),
            agent_cards: HashMap::new(),
            queued_notifications: VecDeque::new(),
            idle_reminders: HashMap::new(),
            scheduled_reminders: HashMap::new(),
            news: super::news::ClientNewsState::default(),
            browser: super::browser::ClientBrowserState::default(),
            coordinator: super::coordinator::ClientCoordinatorState::default(),
            teams: HashMap::new(),
            voice: HashMap::new(),
            info_dock: None,
            info_dock_width,
            info_dock_width_manual,
            browser_dock: super::browser_dock::ClientBrowserDockState::new(
                browser_dock_percent,
                browser_dock_default,
            ),
            browser_link: super::browser_link::ClientBrowserLinkState::new(
                super::super::handshake::is_remote_client_process(),
            ),
            header_hover: None,
            reminder_epochs: HashMap::new(),
            reminder_local_time: None,
            reminder_daily_minutes: None,
            endpoint_notice_seen: HashSet::new(),
            visible_endpoint_notice: None,
            outer_focused: None,
            ascii_input_source_active: false,
            pending_input_source_changes: Vec::new(),
            host_appearance: None,
            host_appearance_explicit: false,
            host_theme: crate::terminal_theme::TerminalTheme::default(),
            config_diagnostic: local_config_diagnostic.clone(),
            local_config_diagnostic,
            endpoint_error: None,
            endpoint_error_deadline: None,
            dismissed_product_announcement: None,
            sidebar_model: super::sidebar_model::SidebarModel::new(),
            sidebar_hover: None,
            agent_times: HashMap::new(),
            active_agents_folded,
            active_agents_expanded: false,
            sidebar_reveal_tab: None,
            sidebar_clock: None,
            tab_pins: HashMap::new(),
            tab_mutes: HashMap::new(),
            quiet: HashMap::new(),
            fixed_tabs: HashMap::new(),
            shown_endpoint_id: ClientEndpointId::Local,
            local_config_reload_due: false,
            pinned_agents_folded,
            scheduled_agents_folded,
            scheduled_tab,
            expanded_runs,
            remote_expanded_runs,
            machine_views: HashMap::new(),
            sidebar_filter: super::sidebar_filter::SidebarFilter::default(),
            pins_expanded: false,
            scheduled_expanded: false,
            tab_history: super::tab_history::TabHistory::default(),
            agent_context: HashMap::new(),
            agent_timers: HashMap::new(),
            perf_readout: super::perf_readout::PerfReadoutState::default(),
            active_muted,
        }
    }

    pub(super) fn resume_mobile_switcher_if_ready(&mut self) -> bool {
        if !self.mobile_switcher_suspended || self.overlay.is_some() {
            return false;
        }
        self.mobile_switcher_suspended = false;
        if self
            .snapshot
            .as_deref()
            .and_then(|snapshot| snapshot.focused_workspace_id.as_ref())
            .is_some()
        {
            self.mode = self.copy_or_terminal_mode();
            self.navigate_workspace_id = None;
        } else {
            self.mode = ClientShellMode::Navigate;
        }
        true
    }

    pub(super) fn mobile_layout_active(&self) -> bool {
        self.last_composed_size
            .is_some_and(|(cols, rows)| !self.layout(cols, rows).mobile_header.is_empty())
    }

    pub(super) fn collapsed_groups_for_endpoint(
        &self,
        endpoint_id: &ClientEndpointId,
    ) -> Option<&HashSet<String>> {
        if endpoint_id.is_local() {
            Some(&self.collapsed_groups)
        } else {
            self.remote_collapsed_groups.get(endpoint_id)
        }
    }

    pub(super) fn group_is_collapsed(&self, endpoint_id: &ClientEndpointId, key: &str) -> bool {
        self.collapsed_groups_for_endpoint(endpoint_id)
            .is_some_and(|groups| groups.contains(key))
    }

    pub(super) fn toggle_collapsed_group(&mut self, endpoint_id: &ClientEndpointId, key: String) {
        let groups = if endpoint_id.is_local() {
            &mut self.collapsed_groups
        } else {
            self.remote_collapsed_groups
                .entry(endpoint_id.clone())
                .or_default()
        };
        if !groups.remove(&key) {
            groups.insert(key);
        }
        // Fork (sidebar v2): the list rows follow fold state.
        self.sidebar_model.mark_dirty();
    }

    pub(super) fn navigation_workspace_entries(
        &self,
        snapshot: &ClientShellSnapshot,
    ) -> Vec<WorkspaceEntry> {
        let empty_collapsed_groups = HashSet::new();
        if self.mobile_layout_active() {
            render::workspace_entries(snapshot, &empty_collapsed_groups)
        } else {
            render::workspace_entries(
                snapshot,
                self.collapsed_groups_for_endpoint(&self.active_endpoint_id)
                    .unwrap_or(&empty_collapsed_groups),
            )
        }
    }

    pub(super) fn reveal_workspace(&mut self, workspace_id: &str) {
        if self
            .hits
            .workspaces
            .iter()
            .any(|hit| hit.workspace_id == workspace_id)
        {
            return;
        }
        let target = self.snapshot.as_deref().and_then(|snapshot| {
            self.navigation_workspace_entries(snapshot)
                .iter()
                .position(|entry| snapshot.workspaces[entry.index].workspace_id == workspace_id)
        });
        if let Some(target) = target {
            self.workspace_scroll = target.min(self.hits.workspace_max_scroll);
        }
    }

    pub(super) fn layout(&self, cols: u16, rows: u16) -> ClientShellLayout {
        // Fork (companion launcher): the browser band and the view strip.
        self.config.layout_with_browser(
            cols,
            rows,
            self.sidebar_collapsed,
            self.focused_tab_count(),
            self.sidebar_width,
            self.info_dock_width_for_focused_tab(),
            self.browser_band_for_focused_tab(),
            self.browser_view_strip_for_focused_tab(),
        )
    }

    pub(crate) fn surface_size(&self, cols: u16, rows: u16) -> ClientSurfaceSize {
        let surface = self.layout(cols, rows).pane_surface;
        ClientSurfaceSize {
            cols: surface.width.max(1),
            rows: surface.height.max(1),
        }
    }

    pub(super) fn reset_endpoint_projection(&mut self) {
        self.hits = ShellHitMap::default();
        self.pane_surface = None;
        self.pending_pane_surface = None;
        self.input_leases = ClientInputLeases::default();
        self.popup_terminal_id = None;
        self.chrome_drag = None;
        self.workspace_press = None;
        self.tab_press = None;
        self.workspace_scroll = 0;
        self.agent_scroll = 0;
        self.tab_scroll = 0;
        self.mobile_switcher_scroll = 0;
        self.reveal_focused_workspace = true;
        self.reveal_mobile_workspace = false;
        self.mobile_switcher_suspended = false;
        self.reveal_focused_tab = true;
        self.last_tab_bar_width = None;
        self.last_composed_size = None;
        self.last_composed_at = None;
        self.selection_repaint_deadline = None;
        // Fork (machine tabs): the dismissals among them wait again.
        self.requeue_pending_dismissals();
        self.pending_requests.clear();
        // Fork (perf watch): the readout's poll in flight went with them.
        self.perf_readout.forget_server();
        self.pane_scroll_in_flight.clear();
        self.pane_scroll_queued.clear();
        self.pane_scroll_targets.clear();
        self.popup_pending = false;
        self.popup_pending_deadline = None;
        self.pending_integration_installs = 0;
        self.endpoint_notice_seen.clear();
        self.visible_endpoint_notice = None;
        self.endpoint_error = None;
        self.endpoint_error_deadline = None;
        self.navigate_workspace_id = None;
        self.pending_workspace_highlight = None;
        self.overlay = self
            .config
            .startup_onboarding
            .then_some(ClientShellOverlay::Onboarding);
        self.previous_pane_id = None;
        self.tab_history.reset();
        self.pane_mouse_gesture = None;
        self.link_hover = None;
        self.url_click_consumes_until_up = false;
        self.replaying_url_click = false;
        self.selection = None;
        self.last_pane_click = None;
        self.selection_autoscroll = None;
        self.selection_autoscroll_deadline = None;
        self.selection_highlight_clear_deadline = None;
        self.word_selection_gesture = None;
        self.copy_mode = None;
        if self.mode == ClientShellMode::Copy {
            self.mode = ClientShellMode::Terminal;
        }
        self.reset_copy_pipeline();
        self.copy_feedback = None;
        self.copy_feedback_deadline = None;
        self.host_mouse_pixels = None;
        self.dismissed_product_announcement = None;
    }

    pub(super) fn apply_active_snapshot(
        &mut self,
        mut snapshot: Box<ClientShellSnapshot>,
        generation: Option<u64>,
    ) {
        // Fork (machine tabs): another machine's notes, toasts.
        self.note_shown_machine();
        snapshot
            .commands
            .retain(|command| command.action != crate::protocol::ClientShellCommandAction::Unknown);
        let graphics_scope = match &self.active_endpoint_id {
            // Local direct uploads use image IDs authored by the server from its boot ID.
            ClientEndpointId::Local => snapshot.boot_id.clone(),
            endpoint_id => format!("{}:{}", endpoint_id.storage_key(), snapshot.boot_id),
        };
        let endpoint_boot_changed =
            self.snapshot.is_some() && self.graphics.scope() != graphics_scope;
        let generation_changed = self.active_snapshot_generation != generation;
        if !endpoint_boot_changed
            && !generation_changed
            && self.snapshot.as_ref().is_some_and(|current| {
                current.boot_id == snapshot.boot_id && snapshot.revision < current.revision
            })
        {
            return;
        }
        // Screen revisions restart per connection. Keep the displayed surface for selection
        // content comparisons, but retire speculative frames from the old connection.
        if generation_changed {
            self.pending_pane_surface = None;
        }
        self.active_snapshot_generation = generation;
        self.graphics.set_scope(&graphics_scope);
        let command_bindings_changed = self.snapshot.as_ref().is_none_or(|current| {
            current.commands.len() != snapshot.commands.len()
                || current
                    .commands
                    .iter()
                    .zip(&snapshot.commands)
                    .any(|(left, right)| {
                        left.binding_labels != right.binding_labels || left.action != right.action
                    })
        });
        let endpoint_profile_changed = self.snapshot.as_ref().is_none_or(|current| {
            current.server_keybindings_toml != snapshot.server_keybindings_toml
        });
        let snapshot_keybindings_changed = match self.config.keybinding_source {
            ClientShellKeybindingSource::Local => self
                .snapshot
                .as_ref()
                .is_none_or(|current| current.commands != snapshot.commands),
            ClientShellKeybindingSource::Endpoint => {
                endpoint_profile_changed
                    || self
                        .snapshot
                        .as_ref()
                        .is_none_or(|current| current.commands != snapshot.commands)
            }
            ClientShellKeybindingSource::RemoteLocal => false,
        };
        let active_keymap_changed = match self.config.keybinding_source {
            ClientShellKeybindingSource::Local => command_bindings_changed,
            ClientShellKeybindingSource::Endpoint => {
                endpoint_profile_changed || command_bindings_changed
            }
            ClientShellKeybindingSource::RemoteLocal => false,
        };
        self.config_diagnostic = super::config::merged_config_diagnostic(
            self.local_config_diagnostic.as_deref(),
            snapshot.config_diagnostic.as_deref(),
        );
        let boot_changed = endpoint_boot_changed
            || self
                .snapshot
                .as_ref()
                .is_some_and(|current| current.boot_id != snapshot.boot_id);
        if boot_changed
            || self
                .pane_surface
                .as_ref()
                .is_none_or(|surface| surface.projection_revision != snapshot.revision)
        {
            self.hits = ShellHitMap::default();
        }
        if boot_changed {
            // A reboot must not turn Enter on a stale preview into focus on a reused ID.
            let preview = (self.mode == ClientShellMode::Navigate)
                .then(|| self.navigate_workspace_id.take())
                .flatten();
            self.reset_endpoint_projection();
            self.navigate_workspace_id = preview;
        } else if let Some(previous) = self
            .snapshot
            .as_deref()
            .and_then(|current| current.focused_pane_id.as_ref())
            .filter(|previous| Some(previous.as_str()) != snapshot.focused_pane_id.as_deref())
        {
            self.previous_pane_id = Some(previous.clone());
        }
        // Fork (sidebar v3): every accepted snapshot reports its focused tab,
        // the first one too; a new boot reset the history above.
        if let Some(tab_id) = snapshot.focused_tab_id.as_deref() {
            let tabs = &snapshot.tabs;
            self.tab_history
                .observe(tab_id, |id| tabs.iter().any(|tab| tab.tab_id == id));
        }
        if snapshot_keybindings_changed {
            if let Err(err) = self.config.apply_snapshot_keybindings(
                snapshot.server_keybindings_toml.as_deref(),
                &snapshot.commands,
            ) {
                self.set_endpoint_error(err);
            } else if active_keymap_changed
                && matches!(
                    self.mode,
                    ClientShellMode::Prefix | ClientShellMode::Navigate | ClientShellMode::Resize
                )
            {
                self.mode = ClientShellMode::Terminal;
            }
        }
        let tab_layout_changed = self.snapshot.as_deref().is_none_or(|current| {
            current.tabs.len() != snapshot.tabs.len()
                || current
                    .tabs
                    .iter()
                    .zip(&snapshot.tabs)
                    .any(|(left, right)| {
                        left.tab_id != right.tab_id
                            || left.workspace_id != right.workspace_id
                            || left.label != right.label
                            || left.zoomed != right.zoomed
                    })
                || render::tab_bar_status_width(current) != render::tab_bar_status_width(&snapshot)
                || tab_sidebar::status_footer_lines(current).len()
                    != tab_sidebar::status_footer_lines(&snapshot).len()
        });
        if self
            .snapshot
            .as_deref()
            .and_then(|current| current.focused_workspace_id.as_deref())
            != snapshot.focused_workspace_id.as_deref()
        {
            self.reveal_focused_workspace = true;
        }
        if tab_layout_changed
            || self
                .snapshot
                .as_deref()
                .and_then(|current| current.focused_tab_id.as_deref())
                != snapshot.focused_tab_id.as_deref()
        {
            self.reveal_focused_tab = true;
        }
        let selection_focus_lost = if let Some(gesture) = self.word_selection_gesture.as_mut() {
            let focused_pane = snapshot.focused_pane_id.as_deref();
            // Remember confirmed focus across intermediate snapshots with no
            // focused pane, without rejecting the gesture's in-flight focus request.
            gesture.focus_confirmed |= focused_pane == Some(gesture.pane_id.as_str());
            !snapshot
                .panes
                .iter()
                .any(|pane| pane.pane_id == gesture.pane_id)
                || (gesture.focus_confirmed
                    && focused_pane.is_some_and(|pane_id| pane_id != gesture.pane_id))
        } else {
            self.selection.as_ref().is_some_and(|selection| {
                snapshot.focused_pane_id.as_deref() != Some(selection.pane_id.as_str())
                    || !snapshot
                        .panes
                        .iter()
                        .any(|pane| pane.pane_id == selection.pane_id)
            })
        };
        if selection_focus_lost {
            self.selection = None;
            self.selection_autoscroll = None;
            self.selection_autoscroll_deadline = None;
            self.selection_highlight_clear_deadline = None;
            self.word_selection_gesture = None;
            self.last_pane_click = None;
        }
        if let Some(copy_pane_id) = self
            .copy_mode
            .as_ref()
            .map(|copy_mode| copy_mode.pane_id.clone())
        {
            let pane_exists = snapshot
                .panes
                .iter()
                .any(|pane| pane.pane_id == copy_pane_id);
            let pane_focused = snapshot.focused_pane_id.as_deref() == Some(copy_pane_id.as_str());
            if !pane_exists {
                self.copy_mode = None;
                self.reset_copy_pipeline();
                if self
                    .selection
                    .as_ref()
                    .is_some_and(|selection| selection.pane_id == copy_pane_id)
                {
                    self.selection = None;
                    self.stop_selection_autoscroll();
                    self.selection_highlight_clear_deadline = None;
                }
                if self.mode == ClientShellMode::Copy {
                    self.mode = ClientShellMode::Terminal;
                }
            } else if pane_focused {
                if self.mode == ClientShellMode::Terminal {
                    self.mode = ClientShellMode::Copy;
                }
                if self.selection.is_none() {
                    self.sync_copy_selection();
                }
            } else {
                if self
                    .selection
                    .as_ref()
                    .is_some_and(|selection| selection.pane_id == copy_pane_id)
                {
                    self.selection = None;
                    self.stop_selection_autoscroll();
                    self.selection_highlight_clear_deadline = None;
                }
                if self.mode == ClientShellMode::Copy {
                    self.mode = ClientShellMode::Terminal;
                }
            }
        }
        if self.mode == ClientShellMode::Navigate && self.navigate_workspace_id.is_none() {
            self.navigate_workspace_id = snapshot
                .focused_workspace_id
                .as_deref()
                .and_then(|id| self.navigation_target(&self.active_endpoint_id, id));
            self.reveal_mobile_workspace = self.mobile_layout_active();
        }
        let pane_exists =
            |pane_id: &String| snapshot.panes.iter().any(|pane| &pane.pane_id == pane_id);
        self.pane_scroll_in_flight
            .retain(|pane_id, _| pane_exists(pane_id));
        self.pane_scroll_queued
            .retain(|pane_id, _| pane_exists(pane_id));
        self.pane_scroll_targets
            .retain(|pane_id, _| pane_exists(pane_id));

        if !self.config.startup_onboarding {
            match snapshot.product_announcement.as_ref() {
                Some(announcement) => {
                    let key = (announcement.version.clone(), announcement.id.clone());
                    let already_open = matches!(
                        self.overlay.as_ref(),
                        Some(ClientShellOverlay::ProductAnnouncement(current))
                            if current.version == announcement.version && current.id == announcement.id
                    );
                    let may_open = self.overlay.is_none()
                        || matches!(
                            self.overlay.as_ref(),
                            Some(ClientShellOverlay::ProductAnnouncement(_))
                        );
                    if self.dismissed_product_announcement.as_ref() != Some(&key)
                        && may_open
                        && !already_open
                    {
                        self.overlay = Some(ClientShellOverlay::ProductAnnouncement(
                            product_announcement_state(announcement),
                        ));
                    }
                }
                None if matches!(
                    self.overlay.as_ref(),
                    Some(ClientShellOverlay::ProductAnnouncement(_))
                ) =>
                {
                    self.overlay = None;
                    self.chrome_drag = None;
                    self.dismissed_product_announcement = None;
                }
                None => {
                    self.dismissed_product_announcement = None;
                }
            }
        }
        if let Some(ClientShellOverlay::ReleaseNotes(current)) = self.overlay.as_ref() {
            match snapshot.release_notes.as_ref() {
                Some(notes)
                    if current.version != notes.version
                        || current.body != notes.body
                        || current.preview != notes.preview =>
                {
                    self.overlay =
                        Some(ClientShellOverlay::ReleaseNotes(release_notes_state(notes)));
                    self.chrome_drag = None;
                }
                None => {
                    self.overlay = None;
                    self.chrome_drag = None;
                }
                Some(_) => {}
            }
        }
        self.prune_info_dock_tabs(&snapshot);
        self.prune_browser_dock_tabs(&snapshot);
        self.snapshot = Some(snapshot);
        self.presentation_serial = self.presentation_serial.wrapping_add(1);
        self.refresh_suspended_pane_ids();
        self.reconcile_pending_workspace_highlight();
        let pending_surface = self.pending_pane_surface.take();
        if let Some(surface) = pending_surface {
            let matching = self.snapshot.as_ref().is_some_and(|snapshot| {
                surface.boot_id == snapshot.boot_id
                    && surface.projection_revision == snapshot.revision
            });
            if matching {
                self.install_pane_surface(surface, false);
            } else if self.snapshot.as_ref().is_some_and(|snapshot| {
                surface.boot_id == snapshot.boot_id
                    && surface.projection_revision > snapshot.revision
            }) {
                self.pending_pane_surface = Some(surface);
            }
        }
        self.resume_mobile_switcher_if_ready();
        self.reconcile_input_source();
    }

    pub(crate) fn has_presented_surface(&self) -> bool {
        self.pane_surface.is_some()
    }

    pub(crate) fn set_pane_surface(&mut self, surface: PaneSurfaceFrame) {
        let Some(snapshot) = self.snapshot.as_ref() else {
            return;
        };
        if surface.boot_id != snapshot.boot_id || surface.projection_revision < snapshot.revision {
            return;
        }
        if self.pane_surface.as_ref().is_some_and(|current| {
            self.pane_surface_generation == self.active_snapshot_generation
                && current.boot_id == surface.boot_id
                && (surface.projection_revision < current.projection_revision
                    || (surface.projection_revision == current.projection_revision
                        && surface.surface_revision < current.surface_revision))
        }) {
            return;
        }
        if surface.projection_revision == snapshot.revision.saturating_add(1) {
            // The next expected surface waits separately for its exact snapshot. Keeping the
            // current pair avoids treating this speculative successor as presentation evidence.
            self.pending_pane_surface = Some(surface);
            self.hits = ShellHitMap::default();
            return;
        }
        // A surface that skips one or more revisions supersedes any retained pair, but is still
        // not rendered until its matching snapshot arrives. Retain it monotonically so delayed
        // intermediate surfaces cannot replace it.
        self.install_pane_surface(surface, true);
    }

    fn install_pane_surface(&mut self, mut surface: PaneSurfaceFrame, retain_future: bool) {
        let Some(snapshot) = self.snapshot.as_ref() else {
            return;
        };
        if surface.boot_id != snapshot.boot_id
            || surface.projection_revision < snapshot.revision
            || (!retain_future && surface.projection_revision != snapshot.revision)
            || self.pane_surface.as_ref().is_some_and(|current| {
                self.pane_surface_generation == self.active_snapshot_generation
                    && current.boot_id == surface.boot_id
                    && (surface.projection_revision < current.projection_revision
                        || (surface.projection_revision == current.projection_revision
                            && surface.surface_revision < current.surface_revision))
            })
        {
            return;
        }
        // A retained future surface is not presentable yet. Clear hit targets immediately; the
        // exact-pair compose guard prevents it from replacing the visible frame.
        if surface.projection_revision != snapshot.revision {
            self.hits = ShellHitMap::default();
        }
        self.acknowledge_active_surface_agents(&surface);
        let previous_popup = self.popup_terminal_id.clone();
        let next_popup = surface
            .popup
            .as_deref()
            .map(|popup| popup.terminal_id.clone());
        if previous_popup != next_popup {
            if next_popup.is_some() && matches!(self.overlay, Some(ClientShellOverlay::Settings(_)))
            {
                self.cancel_settings_overlay();
            }
            if let Some(terminal_id) = previous_popup.as_ref() {
                self.input_leases
                    .remove_target(&ClientInputTarget::Popup(terminal_id.clone()));
            }
            self.mode = ClientShellMode::Terminal;
            self.navigate_workspace_id = None;
            if !matches!(
                self.overlay.as_ref(),
                Some(ClientShellOverlay::Onboarding | ClientShellOverlay::ProductAnnouncement(_))
            ) {
                self.overlay = self
                    .config
                    .startup_onboarding
                    .then_some(ClientShellOverlay::Onboarding);
            }
            self.selection = None;
            self.last_pane_click = None;
            self.selection_autoscroll = None;
            self.selection_autoscroll_deadline = None;
            self.selection_highlight_clear_deadline = None;
            self.word_selection_gesture = None;
            self.copy_mode = None;
            self.reset_copy_pipeline();
            self.chrome_drag = None;
            self.workspace_press = None;
            self.tab_press = None;
            if self.pane_mouse_gesture.as_ref().is_some_and(|gesture| {
                gesture.hit.popup && previous_popup.as_deref() == Some(gesture.hit.pane_id.as_str())
            }) {
                self.pane_mouse_gesture = None;
            }
            self.hits.popup = None;
            self.endpoint_error = None;
            self.endpoint_error_deadline = None;
        }
        if next_popup.is_some() {
            self.popup_pending = false;
            self.popup_pending_deadline = None;
        }
        let selection_pane = match &self.word_selection_gesture {
            Some(gesture) => Some(&gesture.pane_id),
            None => self.selection.as_ref().map(|selection| &selection.pane_id),
        };
        let selection_invalidated = selection_pane.is_some_and(|pane_id| {
            let Some(previous_surface) = self.pane_surface.as_ref() else {
                return false;
            };
            let previous = previous_surface
                .panes
                .iter()
                .find(|pane| &pane.pane_id == pane_id);
            let next = surface.panes.iter().find(|pane| &pane.pane_id == pane_id);
            let (Some(previous), Some(next)) = (previous, next) else {
                return false;
            };
            previous.inner_rect.width != next.inner_rect.width
                || previous.inner_rect.height != next.inner_rect.height
                || previous.alternate_screen_active != next.alternate_screen_active
                // Ordinary selections are live buffer ranges. Only word gestures
                // cache content-dependent boundaries that output can invalidate.
                || (self.word_selection_gesture.is_some()
                    && previous.content_revision != next.content_revision)
        });
        if selection_invalidated {
            self.word_selection_gesture = None;
            self.selection = None;
            self.stop_selection_autoscroll();
            self.selection_highlight_clear_deadline = None;
        }
        for pane in &surface.panes {
            let Some(target) = self.pane_scroll_targets.get(&pane.pane_id).copied() else {
                continue;
            };
            let Some(scroll) = pane.scroll else {
                continue;
            };
            let target =
                target.min(usize::try_from(scroll.max_offset_from_bottom).unwrap_or(usize::MAX));
            if usize::try_from(scroll.offset_from_bottom).unwrap_or(usize::MAX) == target {
                self.pane_scroll_targets.remove(&pane.pane_id);
            }
        }
        let mut invalidated_copy_pane = None;
        if let Some(copy_mode) = self.copy_mode.as_mut() {
            if let Some(pane) = surface
                .panes
                .iter()
                .find(|pane| pane.pane_id == copy_mode.pane_id)
            {
                let geometry = (pane.inner_rect.width, pane.inner_rect.height);
                let coordinates_changed = copy_mode.geometry != geometry
                    || copy_mode.alternate_screen_active != pane.alternate_screen_active;
                if copy_mode.content_revision != pane.content_revision || coordinates_changed {
                    copy_mode.content_revision = pane.content_revision;
                    copy_mode.geometry = geometry;
                    copy_mode.alternate_screen_active = pane.alternate_screen_active;
                    if coordinates_changed {
                        copy_mode.selection = None;
                        invalidated_copy_pane = Some(copy_mode.pane_id.clone());
                    }
                    copy_mode.search_matches.clear();
                    copy_mode.search_total = 0;
                    copy_mode.search_current = None;
                    copy_mode.search_current_global = None;
                    copy_mode.search_generation = copy_mode.search_generation.saturating_add(1);
                    copy_mode.copy_after_search = false;
                }
                if let Some(scroll) = pane.scroll {
                    let actual_offset =
                        usize::try_from(scroll.offset_from_bottom).unwrap_or(usize::MAX);
                    if !self.pane_scroll_targets.contains_key(&pane.pane_id) {
                        copy_mode.offset_from_bottom = actual_offset;
                    }
                    copy_mode.max_offset_from_bottom =
                        usize::try_from(scroll.max_offset_from_bottom).unwrap_or(usize::MAX);
                }
            }
        }
        if invalidated_copy_pane.as_ref().is_some_and(|pane_id| {
            self.selection
                .as_ref()
                .is_some_and(|selection| &selection.pane_id == pane_id)
        }) {
            self.selection = None;
            self.stop_selection_autoscroll();
            self.selection_highlight_clear_deadline = None;
        }
        self.popup_terminal_id = next_popup;
        self.graphics
            .set_scene(std::mem::take(&mut surface.graphics));
        self.pane_surface = Some(surface);
        self.pane_surface_generation = self.active_snapshot_generation;
        self.invalidate_link_hover();
        self.resume_mobile_switcher_if_ready();
        self.reconcile_input_source();
    }

    pub(crate) fn tick_popup_pending(&mut self, now: std::time::Instant) {
        if self
            .popup_pending_deadline
            .is_some_and(|deadline| now >= deadline)
        {
            self.popup_pending = false;
            self.popup_pending_deadline = None;
        }
    }

    pub(crate) fn show_copy_feedback(&mut self, now: std::time::Instant) -> bool {
        if !self.config.clipboard_toast_enabled {
            return false;
        }
        self.copy_feedback = Some(crate::app::state::CopyFeedback {
            message: "copied to clipboard".to_owned(),
        });
        self.copy_feedback_deadline = Some(now + std::time::Duration::from_secs(2));
        true
    }

    pub(crate) fn tick_copy_feedback(&mut self, now: std::time::Instant) -> bool {
        let mut repaint = false;
        if self
            .copy_feedback_deadline
            .is_some_and(|deadline| now >= deadline)
        {
            self.copy_feedback = None;
            self.copy_feedback_deadline = None;
            repaint = true;
        }
        if self
            .selection_highlight_clear_deadline
            .is_some_and(|deadline| now >= deadline)
        {
            self.selection = None;
            self.selection_highlight_clear_deadline = None;
            repaint = true;
        }
        repaint
    }

    /// Show a transient client-side action error, restarting its lifetime.
    ///
    /// Every assignment must go through this setter so a repeated identical
    /// message gets a fresh deadline instead of inheriting the previous one.
    pub(super) fn set_endpoint_error(&mut self, message: impl Into<String>) {
        self.endpoint_error = Some(message.into());
        self.endpoint_error_deadline = Some(
            std::time::Instant::now() + std::time::Duration::from_secs(ENDPOINT_ERROR_TIMEOUT_SECS),
        );
    }

    pub(crate) fn tick_endpoint_error(&mut self, now: std::time::Instant) -> bool {
        if self.endpoint_error.is_none() {
            self.endpoint_error_deadline = None;
            return false;
        }
        if self
            .endpoint_error_deadline
            .is_some_and(|deadline| now >= deadline)
        {
            self.endpoint_error = None;
            self.endpoint_error_deadline = None;
            return true;
        }
        false
    }

    pub(crate) fn timer_delay(&self, now: std::time::Instant) -> std::time::Duration {
        let default = std::time::Duration::from_millis(100);
        self.selection_autoscroll_deadline
            .into_iter()
            .chain(self.selection_repaint_deadline)
            .chain(self.next_idle_reminder_deadline())
            .chain(self.next_news_deadline(now))
            .chain(self.next_breathe_deadline())
            .chain(self.next_browser_deadline(now))
            .chain(self.next_browser_settings_deadline())
            .chain(self.next_info_dock_deadline(now))
            .chain(self.next_browser_dock_deadline(now))
            .chain(self.next_sidebar_clock_deadline())
            .min()
            .map(|deadline| deadline.saturating_duration_since(now).min(default))
            .unwrap_or(default)
    }

    pub(crate) fn invalidate_pane_surface(&mut self) {
        self.pane_surface = None;
        self.pending_pane_surface = None;
        self.hits = ShellHitMap::default();
        self.host_mouse_pixels = None;
    }
}
