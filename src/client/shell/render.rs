use super::*;

#[path = "../shell/overlays.rs"]
mod overlays;
#[path = "../shell/sidebar.rs"]
pub(in crate::client::shell) mod sidebar;
#[path = "../shell/tabs.rs"]
mod tabs;

pub(super) use super::agent_sidebar::{ordered_agent_pane_ids, render_agent_panel};
pub(super) use super::aggregate_navigation::navigator_rows as client_navigator_rows;
pub(super) use overlays::{render_client_overlay, render_context_menu, render_global_menu};
pub(super) use sidebar::{render_collapsed_sidebar, render_sidebar, workspace_entries};
pub(super) use tabs::{render_tab_bar, tab_bar_status_width};

pub(in crate::client::shell) fn render_sidebar_background(
    buffer: &mut Buffer,
    area: Rect,
    palette: &Palette,
) {
    buffer.set_style(area, Style::default().bg(palette.sidebar_bg));
    let separator_x = area.right().saturating_sub(1);
    for y in area.y..area.bottom() {
        if let Some(cell) = buffer.cell_mut((separator_x, y)) {
            cell.set_symbol("│");
            cell.set_style(Style::default().fg(palette.surface_dim));
        }
    }
}

pub(super) fn render_mode_bar(
    buffer: &mut Buffer,
    pane_area: Rect,
    mode: ClientShellMode,
    copy_mode: Option<&ClientCopyModeState>,
    endpoint_error: Option<&str>,
    update_available: bool,
    keybinds: &LiveKeybindConfig,
    palette: &Palette,
) -> Option<Rect> {
    if (mode == ClientShellMode::Terminal && endpoint_error.is_none()) || pane_area.is_empty() {
        return None;
    }

    let bar = Rect::new(
        pane_area.x,
        pane_area.y + pane_area.height.saturating_sub(1),
        pane_area.width,
        1,
    );
    let base = Style::default().fg(palette.overlay0).bg(palette.panel_bg);
    for x in bar.x..bar.x + bar.width {
        buffer[(x, bar.y)].set_symbol(" ").set_style(base);
    }

    let key = Style::default()
        .fg(palette.accent)
        .bg(palette.panel_bg)
        .add_modifier(Modifier::BOLD);
    let mode_style = Style::default()
        .fg(match palette.panel_bg {
            ratatui::style::Color::Reset => palette.surface_dim,
            color => color,
        })
        .bg(if mode == ClientShellMode::Resize {
            palette.mauve
        } else {
            palette.accent
        })
        .add_modifier(Modifier::BOLD);
    let prefix = keybinds.primary_prefix_label();
    let prefix_rhs = |bindings: &crate::config::ActionKeybinds| {
        bindings
            .prefix_rhs_label()
            .unwrap_or_else(|| "unset".to_owned())
    };

    let mut segments = Vec::<(String, Style)>::new();
    if let Some(error) = endpoint_error {
        segments.extend([
            (" ERROR ".to_owned(), mode_style),
            (format!(" {error}"), base),
        ]);
    } else {
        match mode {
            ClientShellMode::Prefix => {
                segments.extend([
                    (" PREFIX ".to_owned(), mode_style),
                    (" ".to_owned(), base),
                    ("esc".to_owned(), key),
                    (" cancel  ".to_owned(), base),
                    (prefix, key),
                    (" send prefix  ".to_owned(), base),
                    (prefix_rhs(&keybinds.keybinds.workspace_picker), key),
                    (" workspace nav  ".to_owned(), base),
                    (prefix_rhs(&keybinds.keybinds.help), key),
                    (" keybinds".to_owned(), base),
                ]);
            }
            ClientShellMode::Navigate => {
                segments.extend([
                    (" NAVIGATE ".to_owned(), mode_style),
                    (" esc back  ".to_owned(), base),
                    ("↑/↓".to_owned(), key),
                    (" workspace  ".to_owned(), base),
                    ("tab".to_owned(), key),
                    (" pane  ".to_owned(), base),
                    (prefix_rhs(&keybinds.keybinds.help), key),
                    (" keybinds".to_owned(), base),
                ]);
            }
            ClientShellMode::Resize => {
                segments.extend([
                    (" RESIZE ".to_owned(), mode_style),
                    ("  ".to_owned(), base),
                    ("h/l".to_owned(), key),
                    (" width  ".to_owned(), base),
                    ("j/k".to_owned(), key),
                    (" height  ".to_owned(), base),
                    ("esc".to_owned(), key),
                    (" done".to_owned(), base),
                ]);
            }
            ClientShellMode::Copy => {
                let copy_mode = copy_mode?;
                if let Some(prompt) = copy_mode.search_prompt.as_ref() {
                    let marker = match prompt.direction {
                        crate::api::schema::PaneCopySearchDirection::Forward => "/",
                        crate::api::schema::PaneCopySearchDirection::Backward => "?",
                    };
                    buffer.set_stringn(bar.x, bar.y, " COPY ", usize::from(bar.width), mode_style);
                    let prefix = 8.min(bar.width);
                    if bar.width >= 8 {
                        buffer.set_string(bar.x + 7, bar.y, marker, key);
                    }
                    let footer = "  enter search  esc cancel";
                    let footer_width = if bar.width >= 50 {
                        footer.len() as u16
                    } else {
                        0
                    };
                    let field = Rect::new(
                        bar.x + prefix,
                        bar.y,
                        bar.width.saturating_sub(prefix + footer_width),
                        1,
                    );
                    if let Some(cursor) = text_editor::render(
                        buffer,
                        field,
                        &prompt.query,
                        Style::default().fg(palette.text).bg(palette.panel_bg),
                    ) {
                        buffer[(cursor.x, cursor.y)]
                            .set_style(Style::default().fg(palette.panel_bg).bg(palette.text));
                    }
                    if footer_width > 0 {
                        buffer.set_string(bar.right() - footer_width, bar.y, footer, base);
                    }
                    return Some(bar);
                } else {
                    let select = if copy_mode.selection.is_some() {
                        "selecting"
                    } else {
                        "select"
                    };
                    let match_status = copy_mode
                        .search_current_global
                        .map(|current| format!(" {}/{}", current + 1, copy_mode.search_total))
                        .or_else(|| (!copy_mode.search_query.is_empty()).then(|| " 0/0".to_owned()))
                        .unwrap_or_default();
                    let (exit_keys, exit_label) =
                        if copy_mode.search_query.is_empty() && copy_mode.selection.is_none() {
                            ("q/esc", " exit")
                        } else {
                            ("esc", " clear  q exit")
                        };
                    segments.extend([
                        (" COPY ".to_owned(), mode_style),
                        (" ".to_owned(), base),
                        ("h/j/k/l w/b/e { }".to_owned(), key),
                        (" move  ".to_owned(), base),
                        ("/ ?".to_owned(), key),
                        (" search  ".to_owned(), base),
                        ("n/N".to_owned(), key),
                        (format!(" repeat{match_status}  "), base),
                        ("v/space".to_owned(), key),
                        (format!(" {select}  "), base),
                        ("y/enter".to_owned(), key),
                        (" copy  ".to_owned(), base),
                        (exit_keys.to_owned(), key),
                        (exit_label.to_owned(), base),
                    ]);
                }
            }
            ClientShellMode::Terminal => unreachable!(),
        }
    }

    let mut x = bar.x;
    let end = bar.x + bar.width;
    for (text, style) in segments {
        if x >= end {
            break;
        }
        let remaining = end - x;
        buffer.set_stringn(x, bar.y, &text, usize::from(remaining), style);
        x = x.saturating_add(
            u16::try_from(UnicodeWidthStr::width(text.as_str()))
                .unwrap_or(u16::MAX)
                .min(remaining),
        );
    }
    if update_available && mode == ClientShellMode::Navigate {
        let width = 13.min(bar.width);
        let area = Rect::new(bar.right().saturating_sub(width), bar.y, width, 1);
        buffer.set_style(area, Style::default().bg(palette.panel_bg));
        put_right_text(
            buffer,
            area,
            area.y,
            " update ready",
            Style::default()
                .fg(palette.accent)
                .bg(palette.panel_bg)
                .add_modifier(Modifier::BOLD),
        );
    }
    Some(bar)
}

pub(super) struct ShellRenderState<'a> {
    pub(super) machine_diagnostics: &'a super::machine_diagnostics::MachineDiagnostics,
    pub(super) endpoints: &'a [ClientShellEndpoint],
    pub(super) active_endpoint_id: &'a ClientEndpointId,
    pub(super) collapsed_endpoints: &'a HashSet<ClientEndpointId>,
    pub(super) collapsed_groups: &'a HashSet<String>,
    /// Fork (machine tabs): the active endpoint's collapsed groups (the tabs
    /// sidebar's folds; `collapsed_groups` stays Local's).
    pub(super) active_collapsed_groups: &'a HashSet<String>,
    /// Fork: the active endpoint's expanded suspended runs
    /// (`ClientShellState::expanded_runs`).
    pub(super) expanded_runs: &'a HashSet<String>,
    /// Fork: the breathing glyph's phase and the RGB of the terminal's
    /// default background (`breathe.rs`).
    pub(super) breathe_phase: f32,
    pub(super) breathe_reset_rgb: Option<(u8, u8, u8)>,
    /// Reminder clocks, for the `tabs` layout's lit `★` / `◷` markers.
    pub(super) idle_reminders:
        &'a HashMap<(ClientEndpointId, String), super::idle_reminders::ClientIdleReminder>,
    pub(super) scheduled_reminders:
        &'a HashMap<(ClientEndpointId, String), super::idle_reminders::ClientScheduledReminder>,
    /// The `tabs` layout's pinned News row, when there is one.
    pub(super) news_row: Option<super::news::NewsRow>,
    /// Herdr tabs whose panes used the browser recently: the `◎` marker.
    pub(super) browser_marked_tabs: HashSet<String>,
    /// Fork (companion browser): herdr tabs whose browser pages need the
    /// user: the `◉` marker (attention color) instead of `◎`.
    pub(super) browser_attention_tabs: HashSet<String>,
    /// Fork (companion launcher): herdr tabs with browser pages (a dim `◎`
    /// below the lit and `◉` marks), their page count and the tab's view
    /// (`docked`, `browser view`) for the detail chips.
    pub(super) browser_page_tabs: HashMap<String, super::browser_dock::TabBrowserMark>,
    /// Fork: the `tabs` layout's pinned coordinator row (the bottom-most).
    pub(super) coordinator_row: Option<super::coordinator::CoordinatorRow>,
    /// Fork: the active endpoint's teams (group header mark, member rows).
    pub(super) teams: Option<&'a super::teams::ClientTeamsState>,
    /// Fork: the active endpoint's panes in voice mode (tab recording mark).
    pub(super) voice: Option<&'a super::voice::ClientVoiceState>,
    pub(super) remote_collapsed_groups: &'a HashMap<ClientEndpointId, HashSet<String>>,
    pub(super) workspace_scroll: &'a mut usize,
    pub(super) agent_scroll: &'a mut usize,
    pub(super) tab_scroll: &'a mut usize,
    pub(super) reveal_focused_workspace: &'a mut bool,
    pub(super) reveal_focused_tab: &'a mut bool,
    pub(super) sidebar_collapsed: bool,
    pub(super) sidebar_section_split: f32,
    pub(super) tab_drag_insert_index: Option<usize>,
    pub(super) selected_workspace_id: Option<&'a WorkspaceNavigationTarget>,
    pub(super) reveal_navigation_workspace: &'a mut bool,
    pub(super) dragged_workspace_id: Option<&'a str>,
    pub(super) workspace_drop_indicator_row: Option<u16>,
    /// `tabs` layout: indicator row of an in-flight tab drag.
    pub(super) sidebar_tab_drop_row: Option<u16>,
    /// Fork (sidebar v2): the tabs sidebar's derived state, ensured in
    /// compose for the expanded tabs layout (`None` elsewhere: the sidebar
    /// builds a one-off model).
    pub(super) sidebar_model: Option<&'a super::sidebar_model::SidebarModel>,
    /// Fork (sidebar v2): the hovered tabs sidebar row.
    pub(super) sidebar_hover: Option<&'a super::sidebar_model::SidebarHover>,
    /// Fork (sidebar v2): the clock durations are measured against.
    pub(super) now: std::time::Instant,
    /// Fork (sidebar v2): a tab to scroll into view (taken by the tabs sidebar).
    pub(super) sidebar_reveal_tab: &'a mut Option<String>,
    /// Fork (sidebar v2): the Active agents block's view state.
    pub(super) active_view: super::sidebar_model::ActiveView,
    /// Fork (sidebar v3): the Pinned block's view state.
    pub(super) pins_view: super::sidebar_model::PinsView,
    /// Fork (sidebar v3): the Scheduled block's view state.
    pub(super) scheduled_view: super::sidebar_model::ScheduledView,
    /// Fork (timers): the active endpoint's agents' timers (the Timers
    /// rows' times, the one-off model's input).
    pub(super) agent_timers: Option<&'a super::agent_timers::ClientAgentTimersState>,
    /// Fork (sidebar v3): the active endpoint's pinned tabs (the one-off
    /// model's input).
    pub(super) tab_pins: Option<&'a super::tab_pins::ClientTabPinsState>,
    /// Fork: the active endpoint's muted tabs (the one-off model's input).
    pub(super) tab_mutes: Option<&'a super::tab_mutes::ClientTabMutesState>,
    /// Fork (sidebar filters): the search and recency filters (toolbar
    /// controls, the one-off model's input).
    pub(super) sidebar_filter: Option<&'a super::sidebar_filter::SidebarFilter>,
    /// Fork: the active endpoint's quiet state (the one-off model's input).
    pub(super) quiet: Option<&'a super::quiet::ClientQuietState>,
    /// Fork (tab history): the history has a live tab back / forward (the
    /// toolbar's `‹` / `›` are lit).
    pub(super) history_back: bool,
    pub(super) history_forward: bool,
}

/// The sidebar column for the configured `sidebar_layout`, collapse state,
/// and machine count. Shared by the full compose and the healthy-Local
/// pane-surface gap (`compose_unavailable`), so a resize never flashes a
/// different sidebar than the one it settles on.
pub(super) fn render_sidebar_column(
    buffer: &mut Buffer,
    area: Rect,
    snapshot: &ClientShellSnapshot,
    config: &ClientShellConfig,
    state: &mut ShellRenderState<'_>,
    hits: &mut ShellHitMap,
) {
    if area.width == 0 {
        return;
    }
    // Fork (machine tabs): the expanded tabs sidebar shows the active
    // machine, however many there are.
    let tabs_sidebar = !state.sidebar_collapsed
        && config.sidebar_layout == crate::config::SidebarLayoutConfig::Tabs;
    if state.endpoints.len() > 1 && !tabs_sidebar {
        if state.sidebar_collapsed {
            super::endpoint_sidebar::render_collapsed(buffer, area, config, state, hits);
        } else {
            super::endpoint_sidebar::render_expanded(
                buffer,
                area,
                Some(snapshot),
                config,
                state,
                hits,
            );
        }
    } else if tabs_sidebar {
        let coordinator_row = state.coordinator_row.take();
        let teams = state.teams;
        hits.coordinator_row = super::tab_sidebar::render_tab_sidebar_with(
            buffer,
            area,
            snapshot,
            config,
            state,
            hits,
            super::tab_sidebar::TabSidebarCoordinator {
                row: coordinator_row.as_ref(),
                teams,
            },
        );
    } else if state.sidebar_collapsed {
        render_collapsed_sidebar(
            buffer,
            area,
            snapshot,
            config,
            state
                .selected_workspace_id
                .map(|target| target.workspace_id.as_str()),
            hits,
        );
    } else {
        render_sidebar(buffer, area, snapshot, config, state, hits);
    }
}

pub(super) fn render_shell(
    buffer: &mut Buffer,
    layout: ClientShellLayout,
    snapshot: &ClientShellSnapshot,
    config: &ClientShellConfig,
    mut state: ShellRenderState<'_>,
) -> ShellHitMap {
    let mut hits = ShellHitMap::default();
    if layout.mobile_header.height > 0 {
        super::mobile::render_mobile_header(
            buffer,
            layout.mobile_header,
            snapshot,
            config,
            &mut hits,
        );
    }
    render_sidebar_column(
        buffer,
        layout.sidebar,
        snapshot,
        config,
        &mut state,
        &mut hits,
    );
    if layout.tab_bar.height > 0 {
        // Fork: outside the `tabs` layout the coordinator tab carries its
        // row's glyph and status after its label.
        let coordinator_mark = (config.sidebar_layout != crate::config::SidebarLayoutConfig::Tabs)
            .then_some(state.coordinator_row.as_ref())
            .flatten()
            .and_then(|row| Some((row.tab_id.as_deref()?, row.tab_mark())));
        render_tab_bar(
            buffer,
            layout.tab_bar,
            snapshot,
            config,
            coordinator_mark,
            state.tab_scroll,
            state.reveal_focused_tab,
            state.tab_drag_insert_index,
            &mut hits,
        );
    }
    if !config.mouse_capture {
        hits.sidebar_divider = Rect::default();
        hits.sidebar_section_divider = Rect::default();
        hits.workspace_scrollbar = Rect::default();
        hits.agent_scrollbar = Rect::default();
        hits.agent_sort_toggle = Rect::default();
        hits.new_workspace = Rect::default();
        hits.machines.clear();
        hits.workspaces.clear();
        hits.sidebar_tabs.clear();
        hits.sidebar_groups.clear();
        hits.group_toggle_all = Rect::default();
        hits.group_new = Rect::default();
        hits.agents.clear();
        hits.endpoint_agents.clear();
        hits.tab_scroll_left = Rect::default();
        hits.tab_scroll_right = Rect::default();
        hits.new_tab = Rect::default();
        hits.pane_splits.clear();
    }
    hits
}

pub(super) fn put_right_text(buffer: &mut Buffer, area: Rect, y: u16, text: &str, style: Style) {
    let width = display_width(text).min(area.width);
    put_text(
        buffer,
        area.right().saturating_sub(width),
        y,
        width,
        text,
        style,
    );
}

pub(super) fn put_segment(
    buffer: &mut Buffer,
    x: u16,
    y: u16,
    right: u16,
    text: &str,
    style: Style,
) -> u16 {
    let width = display_width(text).min(right.saturating_sub(x));
    put_text(buffer, x, y, width, text, style);
    x.saturating_add(width)
}

pub(super) fn put_text(buffer: &mut Buffer, x: u16, y: u16, width: u16, text: &str, style: Style) {
    if width == 0 || y >= buffer.area.bottom() || x >= buffer.area.right() {
        return;
    }
    buffer.set_stringn(x, y, text, width as usize, style);
}

/// Fork (sidebar v2): `text` in at most `width` cells at (`x`, `y`); text
/// that does not fit keeps `width - 1` cells and ends with `…`. Returns the
/// column after the last written cell (after the `…` when truncated, so a
/// wide character cut short leaves no stray blank before what follows).
/// Allocates nothing.
pub(super) fn put_truncated(
    buffer: &mut Buffer,
    x: u16,
    y: u16,
    width: u16,
    text: &str,
    style: Style,
) -> u16 {
    if width == 0 || y >= buffer.area.bottom() || x >= buffer.area.right() {
        return x;
    }
    let text_width = display_width(text);
    if text_width <= width {
        buffer.set_stringn(x, y, text, usize::from(width), style);
        return x.saturating_add(text_width);
    }
    let (end_x, _) = buffer.set_stringn(x, y, text, usize::from(width - 1), style);
    buffer.set_stringn(end_x, y, "…", 1, style).0
}

pub(super) fn display_width(text: &str) -> u16 {
    UnicodeWidthStr::width(text).min(u16::MAX as usize) as u16
}
