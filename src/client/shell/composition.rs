use super::*;

fn restore_mode_bar(
    frame: &mut FrameData,
    bar: Option<Rect>,
    cells: Option<&[crate::protocol::CellData]>,
) {
    let (Some(bar), Some(cells)) = (bar, cells) else {
        return;
    };
    let start = usize::from(bar.y) * usize::from(frame.width) + usize::from(bar.x);
    frame.cells[start..start + usize::from(bar.width)].clone_from_slice(cells);
    if frame
        .cursor
        .as_ref()
        .is_some_and(|cursor| cursor.y == bar.y)
    {
        frame.cursor = None;
    }
}

impl ClientShellState {
    /// Fork (sidebar v2): the Active agents block's view state.
    fn active_view(&self) -> super::sidebar_model::ActiveView {
        super::sidebar_model::ActiveView {
            enabled: self.config.sidebar_active_agents,
            folded: self.active_agents_folded.unwrap_or(false),
            expanded: self.active_agents_expanded,
            hide_muted: self.active_muted_hidden(),
        }
    }

    /// Fork (sidebar v3): the Pinned block's view state.
    fn pins_view(&self) -> super::sidebar_model::PinsView {
        super::sidebar_model::PinsView {
            enabled: self.config.sidebar_pinned_agents,
            folded: self.pinned_agents_folded.unwrap_or(false),
            expanded: self.pins_expanded,
            hide_muted: false,
        }
    }

    /// Fork (sidebar v3): the Scheduled block's view state.
    fn scheduled_view(&self) -> super::sidebar_model::ScheduledView {
        super::sidebar_model::ScheduledView {
            enabled: self.config.sidebar_scheduled_agents,
            folded: self.scheduled_agents_folded.unwrap_or(false),
            expanded: self.scheduled_expanded,
            timers: self.scheduled_tab == Some(super::preferences::ScheduledTabPreference::Timers),
        }
    }

    /// Fork (sidebar v2): whether the expanded tabs sidebar draws
    /// (`sidebar_layout = "tabs"`, not collapsed; the active machine's with
    /// several), ensuring its derived model when it does. Shared by `compose`
    /// and the pane-surface gap in `compose_unavailable`.
    pub(super) fn ensure_tabs_sidebar_model(
        &mut self,
        news_row: Option<&super::news::NewsRow>,
        coordinator_row: Option<&super::coordinator::CoordinatorRow>,
    ) -> bool {
        if !self.tabs_sidebar_active() {
            return false;
        }
        let none = HashSet::new();
        let Some(snapshot) = self.snapshot.as_deref() else {
            return false;
        };
        self.sidebar_model
            .ensure(super::sidebar_model::ModelInputs {
                snapshot,
                collapsed_groups: super::machine_tabs::endpoint_set(
                    &self.active_endpoint_id,
                    &self.collapsed_groups,
                    &self.remote_collapsed_groups,
                    &none,
                ),
                expanded_runs: Some(super::machine_tabs::endpoint_set(
                    &self.active_endpoint_id,
                    &self.expanded_runs,
                    &self.remote_expanded_runs,
                    &none,
                )),
                voice: super::voice::active_voice_of(
                    &self.voice,
                    &self.active_endpoint_id,
                    Some(snapshot),
                ),
                times: super::agent_times::active_agent_times_of(
                    &self.agent_times,
                    &self.active_endpoint_id,
                    Some(snapshot),
                ),
                pins: super::tab_pins::active_tab_pins_of(
                    &self.tab_pins,
                    &self.active_endpoint_id,
                    Some(snapshot),
                ),
                mutes: super::tab_mutes::active_tab_mutes_of(
                    &self.tab_mutes,
                    &self.active_endpoint_id,
                    Some(snapshot),
                ),
                quiet: super::quiet::active_quiet_of(
                    &self.quiet,
                    &self.active_endpoint_id,
                    Some(snapshot),
                ),
                fixed_ids: (
                    news_row.and_then(|row| row.tab_id.as_deref()),
                    coordinator_row.and_then(|row| row.tab_id.as_deref()),
                ),
                sections: super::tab_sidebar::sidebar_sections(&self.config, self.active_view()),
                context: super::agent_context::active_agent_context_of(
                    &self.agent_context,
                    &self.active_endpoint_id,
                    Some(snapshot),
                ),
                timers: super::agent_timers::active_agent_timers_of(
                    &self.agent_timers,
                    &self.active_endpoint_id,
                    Some(snapshot),
                ),
                filter: Some(&self.sidebar_filter),
                now: self.sidebar_clock,
            });
        true
    }

    fn compose_unavailable(&mut self, cols: u16, rows: u16) -> FrameData {
        let layout = self.layout(cols, rows);
        let mut buffer = Buffer::empty(Rect::new(0, 0, cols, rows));
        buffer.set_style(
            buffer.area,
            Style::default()
                .fg(self.config.palette.text)
                .bg(self.config.palette.panel_bg),
        );
        self.hits = ShellHitMap::default();
        let sidebar = if layout.sidebar.width > 0 {
            layout.sidebar
        } else {
            Rect::new(0, 1, cols, rows.saturating_sub(2))
        };
        let valid_navigation_target = self.mode == ClientShellMode::Navigate
            && self
                .navigate_workspace_id
                .as_ref()
                .is_some_and(|target| self.navigation_target_valid(target));
        // A resize invalidates pane geometry, not the healthy Local workspace chrome.
        // Fork: that chrome is the sidebar the full compose draws (any
        // `sidebar_layout`, collapsed or not), never the machine list.
        let online =
            self.endpoint_status(&self.active_endpoint_id) == Some(ClientEndpointStatus::Online);
        let local_healthy = self.snapshot.is_some() && self.endpoints.len() == 1 && online;
        // Fork (machine tabs): with several machines the `tabs` layout keeps
        // the column of the one shown, from its last snapshot while it is
        // not online (a hidden sidebar then leaves the machine list as the
        // way out; the phone layout keeps it too).
        let own_column = local_healthy
            || (self.snapshot.is_some()
                && self.multi_endpoint_active()
                && self.tabs_layout()
                && layout.mobile_header.is_empty()
                && (online || layout.sidebar.width > 0));
        let news_row = self.news_row();
        let coordinator_row = self.coordinator_row();
        let tabs_sidebar = own_column
            && self.ensure_tabs_sidebar_model(news_row.as_ref(), coordinator_row.as_ref());
        let local_snapshot = self.snapshot.as_deref().filter(|_| own_column);
        let none = HashSet::new();
        let pending_workspace_highlight =
            self.pending_workspace_highlight.as_ref().filter(|pending| {
                self.mode != ClientShellMode::Navigate
                    && pending.target.endpoint_id == self.active_endpoint_id
                    && self.navigation_target_valid(&pending.target)
            });
        let breathe_phase = self.breathe_phase();
        let breathe_reset_rgb = self.breathe_reset_rgb();
        let browser_marked_tabs = self.browser_marked_tabs();
        let browser_attention_tabs = self.browser_attention_tabs();
        // Fork (companion launcher): tabs with browser pages (one map, O(sessions)).
        let browser_page_tabs = self.browser_page_tabs();
        let active_view = self.active_view();
        let pins_view = self.pins_view();
        let scheduled_view = self.scheduled_view();
        // Fork (tab history): the toolbar's back / forward buttons.
        let (history_back, history_forward) = self.tab_history_available();
        let mut render_state = render::ShellRenderState {
            machine_diagnostics: &self.machine_diagnostics,
            endpoints: &self.endpoints,
            active_endpoint_id: &self.active_endpoint_id,
            collapsed_endpoints: &self.collapsed_endpoints,
            collapsed_groups: &self.collapsed_groups,
            active_collapsed_groups: super::machine_tabs::endpoint_set(
                &self.active_endpoint_id,
                &self.collapsed_groups,
                &self.remote_collapsed_groups,
                &none,
            ),
            expanded_runs: super::machine_tabs::endpoint_set(
                &self.active_endpoint_id,
                &self.expanded_runs,
                &self.remote_expanded_runs,
                &none,
            ),
            breathe_phase,
            breathe_reset_rgb,
            idle_reminders: &self.idle_reminders,
            scheduled_reminders: &self.scheduled_reminders,
            news_row,
            browser_marked_tabs,
            browser_attention_tabs,
            browser_page_tabs,
            coordinator_row,
            teams: super::teams::active_teams_of(
                &self.teams,
                &self.active_endpoint_id,
                self.snapshot.as_deref(),
            ),
            voice: super::voice::active_voice_of(
                &self.voice,
                &self.active_endpoint_id,
                self.snapshot.as_deref(),
            ),
            remote_collapsed_groups: &self.remote_collapsed_groups,
            workspace_scroll: &mut self.workspace_scroll,
            agent_scroll: &mut self.agent_scroll,
            tab_scroll: &mut self.tab_scroll,
            reveal_focused_workspace: &mut self.reveal_focused_workspace,
            reveal_focused_tab: &mut self.reveal_focused_tab,
            sidebar_collapsed: local_snapshot.is_some() && self.sidebar_collapsed,
            sidebar_section_split: self.sidebar_section_split,
            tab_drag_insert_index: None,
            selected_workspace_id: self
                .navigate_workspace_id
                .as_ref()
                .filter(|_| valid_navigation_target)
                .or_else(|| pending_workspace_highlight.map(|pending| &pending.target)),
            reveal_navigation_workspace: &mut self.reveal_navigation_workspace,
            dragged_workspace_id: None,
            workspace_drop_indicator_row: None,
            sidebar_tab_drop_row: None,
            sidebar_model: tabs_sidebar.then_some(&self.sidebar_model),
            sidebar_hover: self.sidebar_hover.as_ref(),
            now: self.sidebar_clock.unwrap_or_else(std::time::Instant::now),
            sidebar_reveal_tab: &mut self.sidebar_reveal_tab,
            active_view,
            pins_view,
            scheduled_view,
            agent_timers: super::agent_timers::active_agent_timers_of(
                &self.agent_timers,
                &self.active_endpoint_id,
                self.snapshot.as_deref(),
            ),
            tab_pins: super::tab_pins::active_tab_pins_of(
                &self.tab_pins,
                &self.active_endpoint_id,
                self.snapshot.as_deref(),
            ),
            tab_mutes: super::tab_mutes::active_tab_mutes_of(
                &self.tab_mutes,
                &self.active_endpoint_id,
                self.snapshot.as_deref(),
            ),
            sidebar_filter: Some(&self.sidebar_filter),
            quiet: super::quiet::active_quiet_of(
                &self.quiet,
                &self.active_endpoint_id,
                self.snapshot.as_deref(),
            ),
            history_back,
            history_forward,
        };
        if let Some(snapshot) = local_snapshot {
            if layout.mobile_header.height > 0 {
                super::mobile::render_mobile_header(
                    &mut buffer,
                    layout.mobile_header,
                    snapshot,
                    &self.config,
                    &mut self.hits,
                );
            }
            render::render_sidebar_column(
                &mut buffer,
                layout.sidebar,
                snapshot,
                &self.config,
                &mut render_state,
                &mut self.hits,
            );
        } else {
            super::endpoint_sidebar::render_expanded(
                &mut buffer,
                sidebar,
                self.snapshot.as_deref(),
                &self.config,
                &mut render_state,
                &mut self.hits,
            );
        }
        if !self.config.mouse_capture {
            self.hits = ShellHitMap::default();
        }
        let message = self.endpoint_error.clone().unwrap_or_else(|| {
            let status = self
                .endpoint_status(&self.active_endpoint_id)
                .unwrap_or(ClientEndpointStatus::Connecting);
            let (_, label, _) = endpoint_status_presentation(status, &self.config.palette);
            format!(
                "{}: {label}. Select a connected machine.",
                self.active_endpoint_label()
            )
        });
        let message_area = if layout.sidebar.width > 0 {
            layout.pane_surface
        } else {
            Rect::new(0, 0, cols, 1)
        };
        if local_snapshot.is_none() || !online || self.endpoint_error.is_some() {
            render::put_text(
                &mut buffer,
                message_area.x,
                message_area.y,
                message_area.width,
                &message,
                Style::default().fg(self.config.palette.overlay0),
            );
        }
        render::render_mode_bar(
            &mut buffer,
            Rect::new(0, 0, cols, rows),
            self.mode,
            None,
            self.endpoint_error.as_deref(),
            false,
            &self.config.keybinds,
            &self.config.palette,
        );
        self.hits.notification_toast_action = Rect::default();
        if let Some(notice) = &self.visible_endpoint_notice {
            self.hits.notification_toast = endpoint_notices::render_notice(
                &mut buffer,
                Rect::new(0, 0, cols, rows),
                Rect::default(),
                notice,
                1,
                &self.config.palette,
                &mut self.hits.notification_toast_action,
            );
        }
        FrameData::from_ratatui_buffer_with_hyperlinks(&buffer, None, &[])
    }

    pub(crate) fn compose(
        &mut self,
        cols: u16,
        rows: u16,
    ) -> Option<crate::client::frame_output::ComposedFrame> {
        self.last_composed_at = Some(std::time::Instant::now());
        self.selection_repaint_deadline = None;
        // Fork (sidebar filters): a hidden sidebar's field lets go.
        self.blur_hidden_sidebar_search();
        if self.last_composed_size != Some((cols, rows)) && self.mode == ClientShellMode::Navigate {
            self.reveal_navigation_workspace = true;
            self.reveal_mobile_workspace = true;
        }
        self.last_composed_size = Some((cols, rows));
        let valid_navigation_target = self.mode == ClientShellMode::Navigate
            && self
                .navigate_workspace_id
                .as_ref()
                .is_some_and(|target| self.navigation_target_valid(target));
        if self.snapshot.is_none() || self.pane_surface.is_none() {
            return Some(self.compose_unavailable(cols, rows).into());
        }
        let snapshot = self.snapshot.as_deref()?;
        // Do not compose a retained surface while waiting for its matching snapshot or
        // connection generation.
        if self.pending_pane_surface.is_some()
            || self.pane_surface_generation != self.active_snapshot_generation
        {
            return None;
        }
        let surface = self.pane_surface.as_ref()?;
        if snapshot.revision != surface.projection_revision {
            return None;
        }
        let news_row = self.news_row();
        let coordinator_row = self.coordinator_row();
        // Fork (sidebar v2): the tabs sidebar's derived state, rebuilt only
        // after a data change (`sidebar_model.rs`).
        let tabs_sidebar =
            self.ensure_tabs_sidebar_model(news_row.as_ref(), coordinator_row.as_ref());
        let snapshot = self.snapshot.as_deref()?;
        let surface = self.pane_surface.as_ref()?;
        let surface_size = (surface.frame.width, surface.frame.height);
        let layout = self.layout(cols, rows);
        if self.last_tab_bar_width != Some(layout.tab_bar.width) {
            self.last_tab_bar_width = Some(layout.tab_bar.width);
            self.reveal_focused_tab = true;
        }
        let tab_drag_insert_index = match &self.chrome_drag {
            Some(ClientChromeDrag::Tab { insert_index, .. }) => *insert_index,
            _ => None,
        };
        let (dragged_workspace_id, workspace_drop_indicator_row) = match &self.chrome_drag {
            Some(ClientChromeDrag::Workspace {
                source_workspace_id,
                target,
            }) => (
                Some(source_workspace_id.as_str()),
                target.as_ref().map(|(_, row)| *row),
            ),
            _ => (None, None),
        };
        let breathe_phase = self.breathe_phase();
        let breathe_reset_rgb = self.breathe_reset_rgb();
        let browser_marked_tabs = self.browser_marked_tabs();
        let browser_attention_tabs = self.browser_attention_tabs();
        // Fork (companion launcher): tabs with browser pages (one map, O(sessions)).
        let browser_page_tabs = self.browser_page_tabs();
        let pending_workspace_highlight =
            self.pending_workspace_highlight.as_ref().filter(|pending| {
                self.mode != ClientShellMode::Navigate
                    && pending.target.endpoint_id == self.active_endpoint_id
                    && self.navigation_target_valid(&pending.target)
            });
        let active_view = self.active_view();
        let pins_view = self.pins_view();
        let scheduled_view = self.scheduled_view();
        // Fork (tab history): the toolbar's back / forward buttons.
        let (history_back, history_forward) = self.tab_history_available();
        let none = HashSet::new();
        let mut buffer = Buffer::empty(Rect::new(0, 0, cols, rows));
        self.hits = render::render_shell(
            &mut buffer,
            layout,
            snapshot,
            &self.config,
            render::ShellRenderState {
                machine_diagnostics: &self.machine_diagnostics,
                endpoints: &self.endpoints,
                active_endpoint_id: &self.active_endpoint_id,
                collapsed_endpoints: &self.collapsed_endpoints,
                collapsed_groups: &self.collapsed_groups,
                active_collapsed_groups: super::machine_tabs::endpoint_set(
                    &self.active_endpoint_id,
                    &self.collapsed_groups,
                    &self.remote_collapsed_groups,
                    &none,
                ),
                expanded_runs: super::machine_tabs::endpoint_set(
                    &self.active_endpoint_id,
                    &self.expanded_runs,
                    &self.remote_expanded_runs,
                    &none,
                ),
                breathe_phase,
                breathe_reset_rgb,
                idle_reminders: &self.idle_reminders,
                scheduled_reminders: &self.scheduled_reminders,
                news_row,
                browser_marked_tabs,
                browser_attention_tabs,
                browser_page_tabs,
                coordinator_row,
                teams: super::teams::active_teams_of(
                    &self.teams,
                    &self.active_endpoint_id,
                    self.snapshot.as_deref(),
                ),
                voice: super::voice::active_voice_of(
                    &self.voice,
                    &self.active_endpoint_id,
                    self.snapshot.as_deref(),
                ),
                remote_collapsed_groups: &self.remote_collapsed_groups,
                workspace_scroll: &mut self.workspace_scroll,
                agent_scroll: &mut self.agent_scroll,
                tab_scroll: &mut self.tab_scroll,
                reveal_focused_workspace: &mut self.reveal_focused_workspace,
                reveal_focused_tab: &mut self.reveal_focused_tab,
                sidebar_collapsed: self.sidebar_collapsed,
                sidebar_section_split: self.sidebar_section_split,
                tab_drag_insert_index,
                selected_workspace_id: self
                    .navigate_workspace_id
                    .as_ref()
                    .filter(|_| valid_navigation_target)
                    .or_else(|| pending_workspace_highlight.map(|pending| &pending.target)),
                reveal_navigation_workspace: &mut self.reveal_navigation_workspace,
                dragged_workspace_id,
                workspace_drop_indicator_row,
                sidebar_tab_drop_row: match &self.chrome_drag {
                    Some(ClientChromeDrag::SidebarTab {
                        target: Some(target),
                        ..
                    }) => Some(target.row),
                    _ => None,
                },
                sidebar_model: tabs_sidebar.then_some(&self.sidebar_model),
                sidebar_hover: self.sidebar_hover.as_ref(),
                now: self.sidebar_clock.unwrap_or_else(std::time::Instant::now),
                sidebar_reveal_tab: &mut self.sidebar_reveal_tab,
                active_view,
                pins_view,
                scheduled_view,
                agent_timers: super::agent_timers::active_agent_timers_of(
                    &self.agent_timers,
                    &self.active_endpoint_id,
                    self.snapshot.as_deref(),
                ),
                tab_pins: super::tab_pins::active_tab_pins_of(
                    &self.tab_pins,
                    &self.active_endpoint_id,
                    Some(snapshot),
                ),
                tab_mutes: super::tab_mutes::active_tab_mutes_of(
                    &self.tab_mutes,
                    &self.active_endpoint_id,
                    Some(snapshot),
                ),
                sidebar_filter: Some(&self.sidebar_filter),
                quiet: super::quiet::active_quiet_of(
                    &self.quiet,
                    &self.active_endpoint_id,
                    Some(snapshot),
                ),
                history_back,
                history_forward,
            },
        );
        // Fork: the info dock, into the chrome buffer; the pane surface blit
        // is clipped to `layout.pane_surface`, which excludes the dock.
        if !layout.info_dock.is_empty() {
            let tab_label = snapshot
                .focused_tab_id
                .as_deref()
                .and_then(|tab_id| snapshot.tabs.iter().find(|tab| tab.tab_id == tab_id))
                .map_or("", |tab| tab.label.as_str());
            let dragging = matches!(self.chrome_drag, Some(ClientChromeDrag::InfoDockWidth));
            if let Some(dock) = self.info_dock.as_deref_mut() {
                dock.dragging = dragging;
                self.hits.info_dock = dock.compose(
                    &mut buffer,
                    layout.info_dock,
                    &super::info_dock::DockComposeInput {
                        tab_label,
                        sized_elsewhere: surface.frame.width != layout.pane_surface.width,
                        title_bar: !layout.session_header.is_empty(),
                    },
                );
            }
        }
        // Fork (companion launcher): the view strip, the browser band and
        // the Browser view's area, into the chrome buffer (the companion
        // covers the band and the area; the placeholder shows when it does
        // not). Browser view hides the panes and the info dock.
        let browser_dock_view = self.browser_dock_view(&layout);
        let browser_view = super::browser_dock::compose(
            &mut buffer,
            &layout,
            &browser_dock_view,
            &self.config.palette,
            &mut self.hits.browser_dock,
        );
        if browser_view && super::browser_dock::full_area(&layout).intersects(layout.info_dock) {
            // The info dock is under the browser too.
            self.hits.info_dock = super::info_dock::InfoDockHits::default();
        }
        // Fork (session header): the tabs layout's header row.
        if !layout.session_header.is_empty() {
            // The row keeps its chrome even without a focused tab to describe.
            buffer.set_style(
                layout.session_header.intersection(buffer.area),
                Style::default().bg(self.config.palette.sidebar_chrome()),
            );
            let hits = self.session_header_view().map(|header| {
                super::session_header::render(
                    &mut buffer,
                    layout.session_header,
                    &header,
                    &self.config.palette,
                )
            });
            self.hits.session_header = hits.unwrap_or_default();
        }
        self.hits.panes = surface
            .panes
            .iter()
            .map(|pane| PaneHit {
                rect: Rect::new(
                    layout.pane_surface.x.saturating_add(pane.rect.x),
                    layout.pane_surface.y.saturating_add(pane.rect.y),
                    pane.rect.width,
                    pane.rect.height,
                ),
                inner_rect: Rect::new(
                    layout.pane_surface.x.saturating_add(pane.inner_rect.x),
                    layout.pane_surface.y.saturating_add(pane.inner_rect.y),
                    pane.inner_rect.width,
                    pane.inner_rect.height,
                ),
                scrollbar_rect: pane.scrollbar_rect.map(|rect| {
                    Rect::new(
                        layout.pane_surface.x.saturating_add(rect.x),
                        layout.pane_surface.y.saturating_add(rect.y),
                        rect.width,
                        rect.height,
                    )
                }),
                scroll: pane.scroll.map(|metrics| crate::pane::ScrollMetrics {
                    offset_from_bottom: usize::try_from(metrics.offset_from_bottom)
                        .unwrap_or(usize::MAX),
                    max_offset_from_bottom: usize::try_from(metrics.max_offset_from_bottom)
                        .unwrap_or(usize::MAX),
                    viewport_rows: usize::try_from(metrics.viewport_rows).unwrap_or(usize::MAX),
                }),
                pane_id: pane.pane_id.clone(),
                popup: false,
                mouse_reporting: pane.mouse_reporting,
                sgr_pixel_mouse: pane.sgr_pixel_mouse,
                pixel_width: pane.pixel_width,
                pixel_height: pane.pixel_height,
            })
            .collect();
        let topology_signature = pane_surface_topology_signature(surface);
        self.hits.pane_splits = surface
            .splits
            .iter()
            .map(|split| PaneSplitHit {
                direction: split.direction,
                pos: match split.direction {
                    crate::protocol::PaneSurfaceSplitDirection::Horizontal => {
                        layout.pane_surface.x.saturating_add(split.pos)
                    }
                    crate::protocol::PaneSurfaceSplitDirection::Vertical => {
                        layout.pane_surface.y.saturating_add(split.pos)
                    }
                },
                area: Rect::new(
                    layout.pane_surface.x.saturating_add(split.area.x),
                    layout.pane_surface.y.saturating_add(split.area.y),
                    split.area.width,
                    split.area.height,
                ),
                hit_rect: Rect::new(
                    layout.pane_surface.x.saturating_add(split.hit_rect.x),
                    layout.pane_surface.y.saturating_add(split.hit_rect.y),
                    split.hit_rect.width,
                    split.hit_rect.height,
                ),
                path: split.path.clone(),
                topology_signature,
            })
            .collect();
        if !self.config.mouse_capture || browser_view {
            self.hits.pane_splits.clear();
        }
        if browser_view {
            // Fork (companion launcher): the panes are under the browser.
            self.hits.panes.clear();
        }
        let mode_bar_area = if layout.mobile_header.is_empty()
            && self.config.tab_bar_position == TabBarPositionConfig::Bottom
            && !layout.tab_bar.is_empty()
        {
            layout.tab_bar
        } else {
            layout.pane_surface
        };
        let mobile_navigate_panel = !layout.mobile_header.is_empty()
            && self.mode == ClientShellMode::Navigate
            && self.endpoint_error.is_none();
        let mode_bar = if mobile_navigate_panel || self.overlay.is_some() {
            None
        } else {
            render::render_mode_bar(
                &mut buffer,
                mode_bar_area,
                self.mode,
                self.copy_mode.as_ref(),
                self.endpoint_error.as_deref(),
                snapshot.update_available.is_some(),
                &self.config.keybinds,
                &self.config.palette,
            )
        };
        if mode_bar == Some(layout.tab_bar) {
            self.hits.tabs.clear();
            self.hits.new_tab = Rect::default();
            self.hits.tab_scroll_left = Rect::default();
            self.hits.tab_scroll_right = Rect::default();
        }
        let mut frame = FrameData::from_ratatui_buffer_with_hyperlinks(&buffer, None, &[]);
        let mode_bar_cells = mode_bar.map(|bar| {
            let start = usize::from(bar.y) * usize::from(frame.width) + usize::from(bar.x);
            frame.cells[start..start + usize::from(bar.width)].to_vec()
        });
        if !browser_view {
            blit_pane_surface(&mut frame, &surface.frame, layout.pane_surface);
        }
        if self.info_dock_focused() || self.sidebar_search_focused() || browser_view {
            // Fork: the keyboard is in the info dock or the sidebar's
            // search field, not the pane.
            frame.cursor = None;
        }
        let suspended_cards = self.paint_suspended_panes(&mut frame, snapshot);
        restore_mode_bar(&mut frame, mode_bar, mode_bar_cells.as_deref());
        let mut occlusion = crate::kitty_graphics::surface::Occlusion::default();
        for card in suspended_cards {
            occlusion.cover(card);
        }
        let has_selection = self
            .selection
            .as_ref()
            .is_some_and(|selection| selection.is_visible());
        let has_search = self
            .copy_mode
            .as_ref()
            .is_some_and(|copy_mode| !copy_mode.search_matches.is_empty());
        if has_selection || has_search {
            let cursor = frame.cursor.clone();
            let mut composed = frame.to_ratatui_buffer()?;
            for hit in &self.hits.panes {
                let copy_surface_coherent =
                    client_copy_surface_coherent(self.copy_mode.as_ref(), hit);
                if copy_surface_coherent {
                    render_client_copy_search_highlights(
                        &mut composed,
                        self.copy_mode.as_ref(),
                        hit,
                        &self.config.palette,
                        false,
                        &mut occlusion,
                    );
                }
                let selection_is_stale_copy_projection = !copy_surface_coherent
                    && self.copy_mode.as_ref().is_some_and(|copy_mode| {
                        copy_mode.pane_id == hit.pane_id
                            && self
                                .selection
                                .as_ref()
                                .is_some_and(|selection| selection.pane_id == hit.pane_id)
                    });
                if !selection_is_stale_copy_projection {
                    if let Some(selection) =
                        self.selection.as_ref().filter(|s| s.pane_id == hit.pane_id)
                    {
                        for rect in selection.visible_rects(hit.inner_rect, hit.scroll) {
                            occlusion.cover(rect);
                        }
                    }
                    crate::ui::render_selection_highlight(
                        self.selection.as_ref(),
                        &mut composed,
                        &hit.pane_id,
                        hit.inner_rect,
                        hit.scroll,
                        &self.config.palette,
                        crate::terminal_theme::TerminalTheme {
                            background: self.host_theme.background,
                            ..Default::default()
                        },
                    );
                }
                if copy_surface_coherent {
                    render_client_copy_search_highlights(
                        &mut composed,
                        self.copy_mode.as_ref(),
                        hit,
                        &self.config.palette,
                        true,
                        &mut occlusion,
                    );
                }
            }
            frame.replace_from_ratatui_buffer_preserving_effects(&composed, cursor);
        }
        self.render_link_hover(&mut frame, &mut occlusion);
        if self.mode == ClientShellMode::Copy {
            frame.cursor = None;
            if let Some(copy_mode) = self.copy_mode.as_ref() {
                if let Some(hit) = self.hits.panes.iter().find(|hit| {
                    hit.pane_id == copy_mode.pane_id
                        && client_copy_surface_coherent(Some(copy_mode), hit)
                }) {
                    let viewport_top = copy_mode
                        .max_offset_from_bottom
                        .saturating_sub(copy_mode.offset_from_bottom)
                        .min(u32::MAX as usize) as u32;
                    let viewport_row = copy_mode.cursor.row.saturating_sub(viewport_top);
                    let x = hit.inner_rect.x.saturating_add(copy_mode.cursor.col);
                    let y = hit.inner_rect.y.saturating_add(viewport_row as u16);
                    if viewport_row < u32::from(hit.inner_rect.height)
                        && copy_mode.cursor.col < hit.inner_rect.width
                        && x < frame.width
                        && y < frame.height
                    {
                        let mut composed = frame.to_ratatui_buffer()?;
                        occlusion.cover(Rect::new(x, y, 1, 1));
                        composed[(x, y)].set_style(
                            Style::default()
                                .fg(match self.config.palette.panel_bg {
                                    ratatui::style::Color::Reset => self.config.palette.surface_dim,
                                    color => color,
                                })
                                .bg(self.config.palette.accent)
                                .add_modifier(Modifier::BOLD),
                        );
                        frame.replace_from_ratatui_buffer_preserving_effects(&composed, None);
                    } else {
                        frame.cursor = None;
                    }
                }
            }
        }
        restore_mode_bar(&mut frame, mode_bar, mode_bar_cells.as_deref());
        self.hits.notification_toast = Rect::default();
        self.hits.notification_toast_action = Rect::default();
        self.hits.notification_toasts.clear();
        let mut notification_stack_bounds = Rect::default();
        // Fork (companion launcher): in Browser view the companion covers
        // the tab; the notice, a toast or the agent cards show as one line
        // on the view strip instead (else the tab bar).
        let mut browser_banner = super::browser_dock::banner_area(
            &layout,
            browser_view,
            &self.hits.browser_dock,
            &self.hits.session_header,
        );
        // Fork (session header): bottom-anchored toasts end above the header.
        let toast_area = super::session_header::toast_area(&layout, cols, rows);
        // The config diagnostic and the endpoint status banner keep clear of
        // the browser (beside the dock, or in Browser view on the header's
        // banner slot, side by side, the notice or toast left of them).
        let status_area =
            super::session_header::status_banner_area(&layout, toast_area, browser_banner);
        let status_in_slot = !layout.session_header.is_empty() && browser_banner.is_some();
        let mut status_left = status_area.right();
        let has_config_diagnostic = self.config_diagnostic.is_some();
        let active_lifecycle = self
            .endpoints
            .iter()
            .find(|endpoint| endpoint.endpoint_id == self.active_endpoint_id)
            .filter(|endpoint| endpoint.status != ClientEndpointStatus::Online)
            .map(|endpoint| (endpoint.label.clone(), endpoint.status));
        if has_config_diagnostic
            || active_lifecycle.is_some()
            || self.visible_endpoint_notice.is_some()
            || !self.visible_notifications.is_empty()
        {
            let cursor = frame.cursor.clone();
            let mut composed = frame.to_ratatui_buffer()?;
            if let Some(diagnostic) = self.config_diagnostic.as_deref() {
                let diagnostic_area = if layout.mobile_header.is_empty() {
                    status_area
                } else {
                    layout.pane_surface
                };
                crate::ui::render_config_diagnostic_buffer(
                    &mut composed,
                    diagnostic_area,
                    diagnostic,
                    &self.config.palette,
                    |rect| {
                        occlusion.cover(rect);
                        status_left = status_left.min(rect.x);
                    },
                );
            }
            let (lifecycle_area, lifecycle_top) = if status_in_slot {
                // left of the diagnostic, one blank column between
                let end = if status_left < status_area.right() {
                    status_left.saturating_sub(1)
                } else {
                    status_left
                };
                (
                    Rect::new(
                        status_area.x,
                        status_area.y,
                        end.saturating_sub(status_area.x),
                        status_area.height,
                    ),
                    0,
                )
            } else {
                (
                    status_area,
                    u16::from(has_config_diagnostic) + layout.mobile_header.height,
                )
            };
            let lifecycle_offset = active_lifecycle.as_ref().map_or(0, |(label, status)| {
                let rect = endpoint_notices::render_lifecycle_banner(
                    &mut composed,
                    lifecycle_area,
                    label,
                    *status,
                    lifecycle_top,
                    &self.config.palette,
                );
                occlusion.cover(rect);
                if !rect.is_empty() {
                    status_left = status_left.min(rect.x);
                }
                1
            });
            if status_in_slot && status_left < status_area.right() {
                browser_banner = Some(super::session_header::slot_left_of(
                    status_area,
                    status_left,
                ));
            }
            if let Some(notice) = self.visible_endpoint_notice.as_ref() {
                self.hits.notification_toast = if let Some(banner) = browser_banner {
                    endpoint_notices::render_mobile_banner(
                        &mut composed,
                        banner,
                        notice,
                        false,
                        &self.config.palette,
                    )
                } else if layout.mobile_header.is_empty() {
                    endpoint_notices::render_notice(
                        &mut composed,
                        toast_area,
                        super::browser_dock::toast_dock(&layout),
                        notice,
                        u16::from(has_config_diagnostic) + lifecycle_offset,
                        &self.config.palette,
                        &mut self.hits.notification_toast_action,
                    )
                } else {
                    endpoint_notices::render_mobile_banner(
                        &mut composed,
                        Rect::new(0, 0, cols, rows),
                        notice,
                        has_config_diagnostic || lifecycle_offset > 0,
                        &self.config.palette,
                    )
                };
            } else if self.config.toast_sticky
                && layout.mobile_header.is_empty()
                && browser_banner.is_none()
            {
                self.hits.notification_toasts = notifications::render_notification_stack(
                    &mut composed,
                    toast_area,
                    super::browser_dock::toast_dock(&layout),
                    &self.visible_notifications,
                    self.config.toast_position,
                    self.config.toast_max_stack,
                    u16::from(has_config_diagnostic) + lifecycle_offset,
                    &self.config.palette,
                );
                for (rect, _) in &self.hits.notification_toasts {
                    occlusion.cover(*rect);
                    notification_stack_bounds = notification_stack_bounds.union(*rect);
                }
            } else if let Some(index) = self.primary_notification_index() {
                let notification = &self.visible_notifications[index];
                self.hits.notification_toast = if let Some(banner) = browser_banner {
                    notifications::render_mobile_notification_banner(
                        &mut composed,
                        banner,
                        notification,
                        false,
                        &self.config.palette,
                    )
                } else if layout.mobile_header.is_empty() {
                    notifications::render_visible_notification(
                        &mut composed,
                        toast_area,
                        super::browser_dock::toast_dock(&layout),
                        notification,
                        self.config.toast_position,
                        u16::from(has_config_diagnostic) + lifecycle_offset,
                        &self.config.palette,
                    )
                } else {
                    notifications::render_mobile_notification_banner(
                        &mut composed,
                        Rect::new(0, 0, cols, rows),
                        notification,
                        has_config_diagnostic || lifecycle_offset > 0,
                        &self.config.palette,
                    )
                };
                self.hits
                    .notification_toasts
                    .push((self.hits.notification_toast, Some(index)));
            }
            occlusion.cover(self.hits.notification_toast);
            frame.replace_from_ratatui_buffer_preserving_effects(&composed, cursor);
        }
        // Fork: agent cards (`agent_cards.rs`), at the pane area's top
        // right, below a top-right toast stack. No cards: no work.
        self.hits.agent_cards.clear();
        if self.has_agent_cards() {
            let cursor = frame.cursor.clone();
            let mut composed = frame.to_ratatui_buffer()?;
            let now_unix = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |elapsed| elapsed.as_secs());
            let cards = self.agent_card_views();
            let hits = if let Some(banner) = browser_banner {
                // Browser view: the strip's line, once no notice or toast holds it
                if self.hits.notification_toast.is_empty() {
                    agent_cards::render_agent_card_banner(
                        &mut composed,
                        banner,
                        &cards,
                        false,
                        &self.config.palette,
                    )
                } else {
                    Vec::new()
                }
            } else if layout.mobile_header.is_empty() {
                let area = layout.pane_surface;
                let toasts = if notification_stack_bounds.is_empty() {
                    self.hits.notification_toast
                } else {
                    notification_stack_bounds
                };
                let below_toasts = self.config.toast_position
                    == crate::config::ToastHerdrPosition::TopRight
                    && !toasts.is_empty()
                    && toasts.right() > area.right().saturating_sub(agent_cards::CARD_WIDTH);
                let top_offset = if below_toasts {
                    toasts.bottom().saturating_sub(area.y)
                } else {
                    0
                };
                agent_cards::render_agent_cards(
                    &mut composed,
                    area,
                    top_offset,
                    &cards,
                    now_unix,
                    &self.config.palette,
                )
            } else {
                // one banner line, above a toast banner when one is up
                let full = Rect::new(0, 0, cols, rows);
                let area = if self.hits.notification_toast.is_empty() {
                    full
                } else {
                    Rect::new(0, 0, cols, self.hits.notification_toast.y)
                };
                agent_cards::render_agent_card_banner(
                    &mut composed,
                    area,
                    &cards,
                    self.hits.notification_toast.is_empty()
                        && (has_config_diagnostic || active_lifecycle.is_some()),
                    &self.config.palette,
                )
            };
            for (rect, _) in &hits {
                occlusion.cover(*rect);
            }
            self.hits.agent_cards = hits;
            frame.replace_from_ratatui_buffer_preserving_effects(&composed, cursor);
        }
        if let Some(feedback) = self.copy_feedback.as_ref() {
            let cursor = frame.cursor.clone();
            let mut composed = frame.to_ratatui_buffer()?;
            let base_offset = u16::from(has_config_diagnostic);
            let feedback_area = if layout.mobile_header.is_empty() {
                layout.pane_surface
            } else {
                Rect::new(0, 0, cols, rows)
            };
            let offset = crate::ui::copy_feedback_offset_for_toast(
                feedback_area,
                feedback,
                base_offset,
                self.config.clipboard_toast_position,
                if notification_stack_bounds.is_empty() {
                    self.hits.notification_toast
                } else {
                    notification_stack_bounds
                },
            );
            occlusion.cover(crate::ui::render_copy_feedback_buffer(
                &mut composed,
                feedback_area,
                feedback,
                offset,
                self.config.clipboard_toast_position,
                &self.config.palette,
            ));
            frame.replace_from_ratatui_buffer_preserving_effects(&composed, cursor);
        }
        self.hits.popup = None;
        if let Some(popup) = surface.popup.as_deref() {
            let width = popup.width.map(client_popup_size);
            let height = popup.height.map(client_popup_size);
            if let Some(geometry) =
                crate::popup_size::resolve_popup_geometry(width, height, layout.pane_surface)
            {
                occlusion.start_popup(geometry.outer);
                let mut composed = frame.to_ratatui_buffer()?;
                let block = ratatui::widgets::Block::default()
                    .borders(ratatui::widgets::Borders::ALL)
                    .border_style(ratatui::style::Style::default().fg(self.config.palette.accent))
                    .title(popup.title.clone())
                    .style(ratatui::style::Style::default().bg(self.config.palette.panel_bg));
                ratatui::widgets::Widget::render(
                    ratatui::widgets::Clear,
                    geometry.outer,
                    &mut composed,
                );
                ratatui::widgets::Widget::render(block, geometry.outer, &mut composed);
                frame.replace_from_ratatui_buffer_preserving_effects(&composed, None);
                blit_pane_surface(&mut frame, &popup.frame, geometry.inner);
                self.hits.popup = Some(PaneHit {
                    rect: geometry.outer,
                    inner_rect: geometry.inner,
                    scrollbar_rect: None,
                    scroll: None,
                    pane_id: popup.terminal_id.clone(),
                    popup: true,
                    mouse_reporting: popup.mouse_reporting,
                    sgr_pixel_mouse: popup.sgr_pixel_mouse,
                    pixel_width: popup.pixel_width,
                    pixel_height: popup.pixel_height,
                });
            }
        }
        if !layout.mobile_header.is_empty()
            && self.mode == ClientShellMode::Navigate
            && self.overlay.is_none()
        {
            let mut composed = frame.to_ratatui_buffer()?;
            occlusion.cover(composed.area);
            super::mobile::render_mobile_switcher(
                &mut composed,
                Rect::new(0, 0, cols, rows),
                snapshot,
                &self.endpoints,
                &self.active_endpoint_id,
                &self.config,
                self.navigate_workspace_id
                    .as_ref()
                    .filter(|_| valid_navigation_target),
                &mut self.mobile_switcher_scroll,
                &mut self.reveal_mobile_workspace,
                &mut self.hits,
            );
            if let Some((label, status)) = active_lifecycle.as_ref() {
                let _ = endpoint_notices::render_lifecycle_banner(
                    &mut composed,
                    Rect::new(0, 0, cols, rows),
                    label,
                    *status,
                    2,
                    &self.config.palette,
                );
            }
            if let Some(notice) = self.visible_endpoint_notice.as_ref() {
                self.hits.notification_toast = endpoint_notices::render_mobile_banner(
                    &mut composed,
                    Rect::new(0, 0, cols, rows),
                    notice,
                    active_lifecycle.is_some(),
                    &self.config.palette,
                );
            }
            frame.replace_from_ratatui_buffer_preserving_effects(&composed, None);
            self.hits.panes.clear();
            self.hits.pane_splits.clear();
            self.hits.popup = None;
            // Fork: the switcher covers the agent cards too.
            self.hits.agent_cards.clear();
        }
        restore_mode_bar(&mut frame, mode_bar, mode_bar_cells.as_deref());
        if let Some(bar) = mode_bar {
            occlusion.cover(bar);
        }
        if let Some(overlay) = self.overlay.as_ref() {
            let mut composed = frame.to_ratatui_buffer()?;
            let cursor = if let ClientShellOverlay::ContextMenu(menu) = overlay {
                let rendered = render::render_context_menu(
                    &mut composed,
                    menu,
                    &self.config.palette,
                    &self.config.keybinds,
                )?;
                occlusion.cover(rendered.area);
                self.hits.context_menu_rows = rendered.menu_rows;
                self.hits.context_menu_swatches = rendered.menu_swatches;
                self.hits.context_menu_remind_options = rendered.menu_remind_options;
                self.hits.context_menu_area = rendered.area;
                None
            } else if let ClientShellOverlay::GlobalMenu(menu) = overlay {
                let rendered = render::render_global_menu(
                    &mut composed,
                    self.hits.global_launcher,
                    menu,
                    snapshot,
                    &self.config.palette,
                )?;
                occlusion.cover(rendered.area);
                self.hits.global_menu_rows = rendered.menu_rows;
                None
            } else if let ClientShellOverlay::Browser(browser) = overlay {
                // Fork (companion launcher): the Browser overlay and its chips.
                let rendered = super::browser_overlay::render_browser_overlay(
                    &mut composed,
                    browser,
                    &self.config.palette,
                )?;
                occlusion.cover(rendered.area);
                self.hits.browser_overlay_popup = rendered.area;
                self.hits.browser_overlay = rendered.hits;
                None
            } else if let ClientShellOverlay::Timers(timers) = overlay {
                // Fork (timers): the popover or the overlay (`timers_overlay.rs`).
                let rendered = super::timers_overlay::render_timers_overlay(
                    &mut composed,
                    timers,
                    // Only while the timers belong to the shown server's
                    // boot (like the sidebar).
                    super::agent_timers::active_agent_timers_of(
                        &self.agent_timers,
                        &timers.endpoint_id,
                        Some(snapshot),
                    ),
                    Some(snapshot),
                    self.sidebar_clock.unwrap_or_else(std::time::Instant::now),
                    &self.config.palette,
                    self.config.status_indicators,
                )?;
                occlusion.cover(rendered.area);
                self.hits.timers_overlay_popup = rendered.area;
                self.hits.timers_overlay = rendered.hits;
                self.hits.timers_overlay_max_scroll = rendered.max_scroll;
                self.hits.timers_overlay_page = rendered.page;
                if let Some(deadline) = rendered.deadline {
                    self.hits.sidebar_clock_deadline = Some(
                        self.hits
                            .sidebar_clock_deadline
                            .map_or(deadline, |current| current.min(deadline)),
                    );
                }
                None
            } else if let ClientShellOverlay::TeamInfo(team) = overlay {
                // Fork: the Team info overlay (`team_overlay.rs`).
                let rendered = super::team_overlay::render_team_overlay(
                    &mut composed,
                    team,
                    &self.config.palette,
                    self.config.status_indicators,
                )?;
                occlusion.cover(rendered.area);
                self.hits.team_overlay_popup = rendered.area;
                self.hits.overlay_cancel = rendered.cancel;
                self.hits.team_overlay = rendered.hits;
                None
            } else {
                let rendered = render::render_client_overlay(
                    &mut composed,
                    overlay,
                    snapshot,
                    &self.endpoints,
                    &self.active_endpoint_id,
                    &self.config.keybinds,
                    &self.config,
                    &self.config.palette,
                )?;
                occlusion.cover(rendered.area);
                self.hits.overlay_primary = rendered.primary;
                self.hits.overlay_clear = rendered.clear;
                self.hits.overlay_cancel = rendered.cancel;
                self.hits.navigator_popup = rendered.navigator_popup;
                self.hits.navigator_search = rendered.navigator_search;
                self.hits.navigator_rows = rendered.navigator_rows;
                self.hits.navigator_scrollbar = rendered.navigator_scrollbar;
                self.hits.navigator_scroll_metrics = rendered.navigator_scroll_metrics;
                self.hits.worktree_search = rendered.worktree_search;
                self.hits.worktree_rows = rendered.worktree_rows;
                self.hits.help_popup = rendered.help_popup;
                self.hits.help_scrollbar = rendered.help_scrollbar;
                self.hits.help_scroll_metrics = rendered.help_scroll_metrics;
                self.hits.help_max_scroll = rendered.help_max_scroll;
                self.hits.settings_popup = rendered.settings_popup;
                self.hits.settings_tabs = rendered.settings_tabs;
                self.hits.settings_choices = rendered.settings_choices;
                self.hits.product_announcement_scrollbar = rendered.product_announcement_scrollbar;
                self.hits.product_announcement_scroll_metrics =
                    rendered.product_announcement_scroll_metrics;
                self.hits.product_announcement_max_scroll =
                    rendered.product_announcement_max_scroll;
                self.hits.release_notes_scrollbar = rendered.release_notes_scrollbar;
                self.hits.release_notes_scroll_metrics = rendered.release_notes_scroll_metrics;
                self.hits.release_notes_max_scroll = rendered.release_notes_max_scroll;
                rendered.cursor
            };
            frame.replace_from_ratatui_buffer_preserving_effects(&composed, cursor);
        }
        if let Some(ClientShellOverlay::Help(help)) = self.overlay.as_mut() {
            help.scroll = help.scroll.min(self.hits.help_max_scroll);
        }
        if let Some(ClientShellOverlay::ProductAnnouncement(announcement)) = self.overlay.as_mut() {
            announcement.scroll = announcement
                .scroll
                .min(u16::try_from(self.hits.product_announcement_max_scroll).unwrap_or(u16::MAX));
        }
        if let Some(ClientShellOverlay::ReleaseNotes(notes)) = self.overlay.as_mut() {
            notes.scroll = notes
                .scroll
                .min(u16::try_from(self.hits.release_notes_max_scroll).unwrap_or(u16::MAX));
        }
        if self.endpoint_status(&self.active_endpoint_id) != Some(ClientEndpointStatus::Online) {
            frame.cursor = None;
            self.hits.panes.clear();
            self.hits.pane_splits.clear();
            self.hits.popup = None;
        }
        // Fork (perf watch): the `[ui] perf_readout` corner, last on top
        // (above the session header, like the bottom toasts). Off: no work.
        if self.config.perf_readout {
            if let Some(rect) = self.paint_perf_readout(&mut frame, toast_area.bottom()) {
                occlusion.cover(rect);
            }
        } else {
            self.perf_readout.drawn = None;
        }
        // Fork (dock sync): what this frame shows of the dock and the panes.
        let drawn = super::browser_dock::DrawnDock {
            serial: self.presentation_serial,
            band: layout.browser_band,
            full: if browser_view {
                super::browser_dock::full_area(&layout)
            } else {
                Rect::default()
            },
            pane: layout.pane_surface,
            surface: surface_size,
            #[cfg(test)]
            tab_id: self
                .snapshot
                .as_deref()
                .and_then(|snapshot| snapshot.focused_tab_id.clone()),
        };
        let graphics = self.compose_graphics(layout, &occlusion);
        // Fork (scrollback scroll): the panes' content the blit may scroll on
        // the host, unless a host image is placed (images do not follow).
        let scroll_regions = if self.graphics.has_host_placements() {
            Vec::new()
        } else {
            self.hits
                .panes
                .iter()
                .map(|pane| crate::protocol::SurfaceRect {
                    x: pane.inner_rect.x,
                    y: pane.inner_rect.y,
                    width: pane.inner_rect.width,
                    height: pane.inner_rect.height,
                })
                .collect()
        };
        Some(crate::client::frame_output::ComposedFrame {
            frame,
            graphics,
            scroll_regions,
            drawn: Some(drawn),
        })
    }
}

fn client_copy_surface_coherent(copy_mode: Option<&ClientCopyModeState>, hit: &PaneHit) -> bool {
    copy_mode
        .filter(|copy_mode| copy_mode.pane_id == hit.pane_id)
        .is_none_or(|copy_mode| {
            copy_mode.geometry == (hit.inner_rect.width, hit.inner_rect.height)
                && hit.scroll.is_some_and(|scroll| {
                    scroll.offset_from_bottom == copy_mode.offset_from_bottom
                        && scroll.max_offset_from_bottom == copy_mode.max_offset_from_bottom
                })
        })
}

fn render_client_copy_search_highlights(
    buffer: &mut Buffer,
    copy_mode: Option<&ClientCopyModeState>,
    hit: &PaneHit,
    palette: &Palette,
    current_only: bool,
    occlusion: &mut crate::kitty_graphics::surface::Occlusion,
) {
    let Some(copy_mode) = copy_mode.filter(|copy_mode| copy_mode.pane_id == hit.pane_id) else {
        return;
    };
    if hit.inner_rect.is_empty() {
        return;
    }
    let top = copy_mode
        .max_offset_from_bottom
        .saturating_sub(copy_mode.offset_from_bottom)
        .min(u32::MAX as usize) as u32;
    let bottom = top.saturating_add(u32::from(hit.inner_rect.height.saturating_sub(1)));
    let style = if current_only {
        Style::default()
            .fg(palette.accent_foreground())
            .bg(palette.accent)
            .add_modifier(Modifier::BOLD)
    } else {
        Style::default().fg(palette.text).bg(palette.surface1)
    };
    for (index, text_match) in copy_mode.search_matches.iter().enumerate() {
        if (copy_mode.search_current == Some(index)) != current_only
            || text_match.end.row < top
            || text_match.start.row > bottom
        {
            continue;
        }
        let start_row = text_match.start.row.max(top);
        let end_row = text_match.end.row.min(bottom);
        for absolute_row in start_row..=end_row {
            let viewport_row = absolute_row.saturating_sub(top) as u16;
            let start_col = if absolute_row == text_match.start.row {
                text_match.start.col
            } else {
                0
            };
            let end_col = if absolute_row == text_match.end.row {
                text_match.end.col
            } else {
                hit.inner_rect.width.saturating_sub(1)
            };
            let end_col = end_col.min(hit.inner_rect.width.saturating_sub(1));
            occlusion.cover(Rect::new(
                hit.inner_rect.x.saturating_add(start_col),
                hit.inner_rect.y.saturating_add(viewport_row),
                end_col.saturating_add(1).saturating_sub(start_col),
                1,
            ));
            for col in start_col..=end_col {
                buffer[(
                    hit.inner_rect.x.saturating_add(col),
                    hit.inner_rect.y.saturating_add(viewport_row),
                )]
                    .set_style(style);
            }
        }
    }
}

fn client_popup_size(size: crate::protocol::ClientShellPopupSize) -> crate::popup_size::PopupSize {
    match size {
        crate::protocol::ClientShellPopupSize::Cells(cells) => {
            crate::popup_size::PopupSize::Cells(cells)
        }
        crate::protocol::ClientShellPopupSize::Percent(percent) => {
            crate::popup_size::PopupSize::Percent(percent)
        }
    }
}
