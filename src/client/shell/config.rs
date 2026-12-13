use super::*;

pub(super) fn merged_config_diagnostic(
    local: Option<&str>,
    endpoint: Option<&str>,
) -> Option<String> {
    match (local, endpoint) {
        (Some(local), Some(endpoint)) if local == endpoint => {
            Some(format!("client + endpoint: {local}"))
        }
        (Some(local), Some(endpoint)) => Some(format!("client: {local}\nendpoint: {endpoint}")),
        (Some(local), None) => Some(local.to_owned()),
        (None, Some(endpoint)) => Some(endpoint.to_owned()),
        (None, None) => None,
    }
}

impl ClientShellState {
    pub(super) fn refresh_host_palette(&mut self) -> bool {
        let effective = crate::app::client_palette_for_appearance(
            &self.config.theme_runtime,
            self.host_appearance,
            &self.host_theme,
        );
        let preview = if let Some(ClientShellOverlay::Settings(settings)) = self.overlay.as_mut() {
            settings
                .original_theme_name
                .clone_from(&self.config.theme_runtime.manual_name);
            settings.original_palette = effective.clone();
            settings.theme_preview.as_deref()
        } else {
            None
        };
        let palette = if let Some(name) = preview {
            self.config.theme_name = name.to_owned();
            crate::app::client_palette_for_theme(&self.config.theme_runtime, name, &self.host_theme)
        } else {
            effective
        };
        if self.config.palette == palette {
            return false;
        }
        self.config.palette = palette;
        true
    }

    pub(super) fn set_local_config_diagnostic(&mut self, diagnostic: Option<String>) {
        self.local_config_diagnostic = diagnostic;
        self.config_diagnostic = merged_config_diagnostic(
            self.local_config_diagnostic.as_deref(),
            self.snapshot
                .as_deref()
                .and_then(|snapshot| snapshot.config_diagnostic.as_deref()),
        );
    }

    pub(super) fn persist_chrome_preferences(&mut self, outcome: &mut ClientShellInput) {
        let Some(path) = self.config.preferences_path.as_deref() else {
            return;
        };
        let mut collapsed_groups = self.collapsed_groups.iter().cloned().collect::<Vec<_>>();
        collapsed_groups.sort();
        let mut remote_collapsed_groups = self
            .remote_collapsed_groups
            .iter()
            .filter_map(|(endpoint_id, groups)| {
                let ClientEndpointId::Ssh(profile_id) = endpoint_id else {
                    return None;
                };
                let mut collapsed_groups = groups.iter().cloned().collect::<Vec<_>>();
                collapsed_groups.sort();
                (!collapsed_groups.is_empty()).then(|| preferences::ClientRemoteCollapsedGroups {
                    profile_id: profile_id.to_string(),
                    collapsed_groups,
                })
            })
            .collect::<Vec<_>>();
        remote_collapsed_groups.sort_by(|left, right| left.profile_id.cmp(&right.profile_id));
        let mut remote_expanded_runs = self
            .remote_expanded_runs
            .iter()
            .filter_map(|(endpoint_id, runs)| {
                let ClientEndpointId::Ssh(profile_id) = endpoint_id else {
                    return None;
                };
                let mut expanded_runs = runs.iter().cloned().collect::<Vec<_>>();
                expanded_runs.sort();
                (!expanded_runs.is_empty()).then(|| preferences::ClientRemoteExpandedRuns {
                    profile_id: profile_id.to_string(),
                    expanded_runs,
                })
            })
            .collect::<Vec<_>>();
        remote_expanded_runs.sort_by(|left, right| left.profile_id.cmp(&right.profile_id));
        let preferences = preferences::ClientChromePreferences {
            sidebar_width: self.sidebar_width_manual.then_some(self.sidebar_width),
            sidebar_section_split: self
                .sidebar_section_split_manual
                .then_some(self.sidebar_section_split),
            sidebar_collapsed: self
                .sidebar_collapsed_manual
                .then_some(self.sidebar_collapsed),
            agent_panel_sort: self
                .agent_panel_sort_manual
                .then_some(self.config.agent_panel_sort),
            collapsed_groups,
            remote_collapsed_groups,
            info_dock_width: self.info_dock_width_manual.then_some(self.info_dock_width),
            browser_dock_percent: self
                .browser_dock
                .percent_manual
                .then_some(self.browser_dock.percent),
            active_agents_folded: self.active_agents_folded,
            pinned_agents_folded: self.pinned_agents_folded,
            scheduled_agents_folded: self.scheduled_agents_folded,
            scheduled_tab: self.scheduled_tab,
            expanded_runs: {
                let mut runs = self.expanded_runs.iter().cloned().collect::<Vec<_>>();
                runs.sort();
                runs
            },
            remote_expanded_runs,
            active_muted: self.active_muted,
        };
        if let Err(error) = preferences::store(path, preferences) {
            self.set_endpoint_error(error);
            outcome.repaint = true;
        }
    }

    pub(crate) fn reload_client_config(&mut self) {
        match crate::config::load_live_config() {
            Ok(loaded) => {
                // Fork (sidebar v2): `ui.sidebar_active_agents` and the
                // pinned rows' config feed the sidebar model.
                self.sidebar_model.mark_dirty();
                let agent_panel_sort = self.config.agent_panel_sort;
                let diagnostics = self.config.apply_live_config(
                    &loaded.config,
                    &loaded.diagnostics,
                    &loaded.invalid_sections,
                );
                self.refresh_host_palette();
                if !self.sidebar_width_manual {
                    self.sidebar_width = self.config.sidebar_width;
                }
                if !self.info_dock_width_manual {
                    self.info_dock_width = self.config.info_pane_width;
                }
                if !self.browser_dock.percent_manual {
                    self.browser_dock.percent = self.config.browser_dock_width;
                }
                // Fork (session header): a switch to the tabs layout leaves
                // one dock per tab.
                self.reconcile_dock_slot();
                self.rebalance_notification_cards(std::time::Instant::now());
                if self.agent_panel_sort_manual {
                    self.config.agent_panel_sort = agent_panel_sort;
                }
                self.set_local_config_diagnostic(self.config.local_config_diagnostic(&diagnostics));
                if let Some(snapshot) = self.snapshot.as_deref() {
                    let profile = snapshot.server_keybindings_toml.clone();
                    let commands = snapshot.commands.clone();
                    if let Err(err) = self
                        .config
                        .apply_snapshot_keybindings(profile.as_deref(), &commands)
                    {
                        self.set_endpoint_error(err);
                    }
                }
            }
            Err(diagnostics) => {
                self.set_local_config_diagnostic(self.config.local_config_diagnostic(&diagnostics));
            }
        }
        self.reconcile_input_source();
    }
}

impl ClientShellConfig {
    pub(crate) fn from_config(config: &Config) -> Self {
        let theme_runtime = crate::app::client_theme_runtime_from_config(config);
        Self {
            sidebar_width: config.ui.sidebar_width,
            sidebar_min_width: config.ui.sidebar_min_width,
            sidebar_max_width: config.ui.sidebar_max_width,
            sidebar_start_collapsed: config.ui.sidebar_start_collapsed,
            sidebar_collapsed_mode: config.ui.sidebar_collapsed_mode,
            sidebar_layout: config.ui.sidebar_layout,
            info_pane_width: config.ui.effective_info_pane_width(),
            browser_dock_width: config.ui.effective_browser_dock_width(),
            browser_view_strip: config.ui.browser_view_strip_auto(),
            sidebar_active_agents: config.ui.sidebar_active_agents,
            sidebar_pinned_agents: config.ui.sidebar_pinned_agents,
            sidebar_scheduled_agents: config.ui.sidebar_scheduled_agents,
            sidebar_collapse_suspended: config.ui.sidebar_collapse_suspended,
            sidebar_context_usage: config.ui.sidebar_context_usage,
            perf_readout: config.ui.perf_readout,
            mark_seen: config.ui.mark_seen,
            sidebar_active_muted: config.ui.sidebar_active_muted,
            tab_agent_glyphs: config.ui.tab_agent_glyphs.clone(),
            tab_agent_glyph_colors: crate::config::resolve_tab_agent_glyph_colors(
                &config.ui.tab_agent_glyph_colors,
            ),
            mobile_width_threshold: config.ui.mobile_width_threshold,
            tab_bar_position: config.ui.tab_bar_position,
            hide_tab_bar_when_single_tab: config.ui.hide_tab_bar_when_single_tab,
            spaces: config.ui.sidebar.spaces.clone(),
            agents: config.ui.sidebar.agents.clone(),
            agent_panel_sort: config.ui.agent_panel_sort,
            status_indicators: config.ui.status_indicators,
            sound_enabled: config.ui.sound.enabled,
            sound_files: super::settings_sounds::sound_files(&config.ui.sound),
            system_sounds_dir: std::path::PathBuf::from(super::settings_sounds::SYSTEM_SOUNDS_DIR),
            toast_delivery: config.ui.toast.delivery,
            toast_delay_seconds: config.ui.toast.delay_seconds,
            toast_position: config.ui.toast.herdr.position,
            toast_sticky: config.ui.toast.herdr.sticky,
            toast_max_stack: config.ui.toast.herdr.effective_max_stack(),
            idle_reminder_minutes: config.ui.effective_idle_reminder_minutes(),
            daily_reminder_minutes: config.ui.effective_daily_reminder_minutes(),
            browser_active_glyph_secs: config.browser.active_glyph_secs,
            browser_remote_machines: config.browser.remote_machines,
            browser_egress_remote: config.browser.egress_remote(),
            copy_on_select: config.ui.copy_on_select,
            clipboard_toast_enabled: config.ui.toast.clipboard.enabled,
            clipboard_toast_position: config.ui.toast.clipboard.position,
            theme_name: theme_runtime.manual_name.clone(),
            theme_runtime,
            palette: crate::app::client_palette_from_config(config),
            keybinds: config
                .live_keybinds_with_diagnostics()
                .map(|(keybinds, _diagnostics)| keybinds)
                .unwrap_or_else(|_diagnostics| LiveKeybindConfig {
                    prefix: config.prefix_keys(),
                    keybinds: config.keybinds(),
                }),
            local_keys: config.keys.clone(),
            keybinding_source: ClientShellKeybindingSource::Local,
            prompt_new_tab_name: config.ui.prompt_new_tab_name,
            prompt_new_workspace_name: config.ui.prompt_new_workspace_name,
            confirm_close: config.ui.confirm_close,
            mouse_capture: config.ui.mouse_capture,
            mouse_scroll_lines: config.ui.mouse_scroll_lines(),
            right_click_passthrough_modifiers: config.ui.right_click_passthrough_modifiers(),
            redraw_on_focus_gained: config.ui.redraw_on_focus_gained,
            switch_ascii_input_source_in_prefix: config
                .experimental
                .switch_ascii_input_source_in_prefix,
            local_config_path: crate::config::config_path(),
            preferences_path: None,
            preferences: preferences::ClientChromePreferences::default(),
            startup_config_diagnostic: None,
            startup_onboarding: false,
        }
    }

    pub(crate) fn with_startup_config_diagnostic(mut self, diagnostic: Option<String>) -> Self {
        self.startup_config_diagnostic = diagnostic;
        self
    }

    pub(crate) fn with_startup_onboarding(mut self, show: bool) -> Self {
        self.startup_onboarding = show;
        self
    }

    pub(crate) fn with_keybinding_source(mut self, source: ClientShellKeybindingSource) -> Self {
        self.keybinding_source = source;
        self.keybinds.keybinds.custom_commands.clear();
        self
    }

    pub(crate) fn uses_endpoint_keybindings(&self) -> bool {
        self.keybinding_source == ClientShellKeybindingSource::Endpoint
    }

    pub(super) fn local_config_diagnostic(&self, diagnostics: &[String]) -> Option<String> {
        if self.uses_endpoint_keybindings() {
            crate::config::config_diagnostic_summary_without_keybindings(diagnostics)
        } else {
            crate::config::config_diagnostic_summary(diagnostics)
        }
    }

    pub(crate) fn with_local_endpoint(self, socket_path: &std::path::Path) -> Self {
        self.with_preferences_path(preferences::path_for_local_endpoint(socket_path))
    }

    pub(crate) fn with_process_endpoint_preferences(self, socket_path: &std::path::Path) -> Self {
        self.with_endpoint_preferences(
            socket_path,
            std::env::var(crate::remote::REMOTE_PREFERENCES_ENV_VAR)
                .ok()
                .as_deref(),
        )
    }

    pub(crate) fn with_endpoint_preferences(
        self,
        socket_path: &std::path::Path,
        remote_identity: Option<&str>,
    ) -> Self {
        let identity = remote_identity
            .and_then(|value| serde_json::from_str::<(String, String)>(value).ok())
            .filter(|(target, session)| !target.is_empty() && !session.is_empty());
        match identity {
            Some((target, session)) => {
                self.with_preferences_path(preferences::path_for_remote_endpoint(&target, &session))
            }
            None => self.with_local_endpoint(socket_path),
        }
    }

    pub(super) fn with_preferences_path(mut self, path: std::path::PathBuf) -> Self {
        self.preferences = preferences::load(&path).unwrap_or_default();
        self.preferences_path = Some(path);
        self
    }

    pub(super) fn apply_snapshot_keybindings(
        &mut self,
        profile: Option<&str>,
        commands: &[crate::protocol::ClientShellCommand],
    ) -> Result<(), String> {
        let mut keybinds = match self.keybinding_source {
            ClientShellKeybindingSource::Endpoint => crate::config::keybindings_from_profile_toml(
                profile.ok_or("endpoint did not publish its keybindings")?,
            )?,
            ClientShellKeybindingSource::RemoteLocal => return Ok(()),
            ClientShellKeybindingSource::Local => {
                let mut config = crate::config::Config {
                    keys: self.local_keys.clone(),
                    ..Default::default()
                };
                config.keys.command = commands
                    .iter()
                    .filter_map(|command| {
                        let action_type = match command.action {
                            crate::protocol::ClientShellCommandAction::Shell => {
                                crate::config::CommandKeybindType::Shell
                            }
                            crate::protocol::ClientShellCommandAction::Pane => {
                                crate::config::CommandKeybindType::Pane
                            }
                            crate::protocol::ClientShellCommandAction::Popup => {
                                crate::config::CommandKeybindType::Popup
                            }
                            crate::protocol::ClientShellCommandAction::PluginAction => {
                                crate::config::CommandKeybindType::PluginAction
                            }
                            crate::protocol::ClientShellCommandAction::Unknown => return None,
                        };
                        Some(crate::config::CommandKeybindConfig {
                            key: if command.binding_labels.len() == 1 {
                                crate::config::BindingConfig::One(command.binding_labels[0].clone())
                            } else {
                                crate::config::BindingConfig::Many(command.binding_labels.clone())
                            },
                            // The client never executes this field; preserve the opaque endpoint ID
                            // through the shared config collision resolver.
                            command: command.command_id.clone(),
                            action_type,
                            description: command.description.clone(),
                            width: None,
                            height: None,
                        })
                    })
                    .collect();
                config
                    .live_keybinds_with_diagnostics()
                    .map(|(keybinds, _diagnostics)| keybinds)
                    .map_err(|diagnostics| diagnostics.join("; "))?
            }
        };
        if self.keybinding_source == ClientShellKeybindingSource::Endpoint {
            for command in commands {
                let Ok(action) = command.action.try_into() else {
                    continue;
                };
                keybinds
                    .keybinds
                    .custom_commands
                    .push(crate::config::CustomCommandKeybind {
                        bindings: crate::config::ActionKeybinds::from_labels(
                            &command.binding_labels,
                        )?,
                        label: command.binding_label.clone(),
                        command: command.command_id.clone(),
                        action,
                        description: command.description.clone(),
                        width: None,
                        height: None,
                    });
            }
        }
        self.keybinds = keybinds;
        Ok(())
    }

    pub(super) fn apply_live_config(
        &mut self,
        config: &Config,
        load_diagnostics: &[String],
        invalid_sections: &[String],
    ) -> Vec<String> {
        let mut diagnostics = load_diagnostics.to_vec();
        let invalid_section =
            |section: &str| invalid_sections.iter().any(|invalid| invalid == section);

        if !invalid_section("keys")
            && self.keybinding_source != ClientShellKeybindingSource::Endpoint
        {
            match config.live_keybinds_with_diagnostics() {
                Ok((mut keybinds, keybind_diagnostics)) => {
                    self.local_keys = config.keys.clone();
                    if self.keybinding_source == ClientShellKeybindingSource::RemoteLocal {
                        keybinds.keybinds.custom_commands.clear();
                    }
                    self.keybinds = keybinds;
                    diagnostics.extend(keybind_diagnostics);
                }
                Err(keybind_diagnostics) => diagnostics.extend(
                    keybind_diagnostics
                        .into_iter()
                        .map(|diagnostic| format!("{diagnostic}; kept current keybinds")),
                ),
            }
        }

        if !invalid_section("ui") {
            if let Some(diagnostic) = config.invalid_sidebar_bounds_diagnostic() {
                diagnostics.push(format!("{diagnostic}; keeping previous [ui] settings"));
            } else {
                let ui = &config.ui;
                diagnostics.extend(ui.sound.diagnostics());
                self.sidebar_width = ui.sidebar_width;
                self.sidebar_min_width = ui.sidebar_min_width;
                self.sidebar_max_width = ui.sidebar_max_width;
                self.sidebar_collapsed_mode = ui.sidebar_collapsed_mode;
                self.sidebar_layout = ui.sidebar_layout;
                self.info_pane_width = ui.effective_info_pane_width();
                self.browser_dock_width = ui.effective_browser_dock_width();
                self.browser_view_strip = ui.browser_view_strip_auto();
                self.sidebar_active_agents = ui.sidebar_active_agents;
                self.sidebar_pinned_agents = ui.sidebar_pinned_agents;
                self.sidebar_scheduled_agents = ui.sidebar_scheduled_agents;
                self.sidebar_collapse_suspended = ui.sidebar_collapse_suspended;
                self.sidebar_context_usage = ui.sidebar_context_usage;
                self.perf_readout = ui.perf_readout;
                self.mark_seen = ui.mark_seen;
                self.sidebar_active_muted = ui.sidebar_active_muted;
                self.tab_agent_glyphs = ui.tab_agent_glyphs.clone();
                diagnostics.extend(crate::config::tab_agent_glyph_color_diagnostics(
                    &ui.tab_agent_glyph_colors,
                ));
                self.tab_agent_glyph_colors =
                    crate::config::resolve_tab_agent_glyph_colors(&ui.tab_agent_glyph_colors);
                self.mobile_width_threshold = ui.mobile_width_threshold;
                self.tab_bar_position = ui.tab_bar_position;
                self.hide_tab_bar_when_single_tab = ui.hide_tab_bar_when_single_tab;
                self.spaces = ui.sidebar.spaces.clone();
                self.agents = ui.sidebar.agents.clone();
                self.agent_panel_sort = ui.agent_panel_sort;
                self.status_indicators = ui.status_indicators;
                self.sound_enabled = ui.sound.enabled;
                self.sound_files = super::settings_sounds::sound_files(&ui.sound);
                self.toast_delivery = ui.toast.delivery;
                self.toast_delay_seconds = ui.toast.delay_seconds;
                self.toast_position = ui.toast.herdr.position;
                self.toast_sticky = ui.toast.herdr.sticky;
                self.toast_max_stack = ui.toast.herdr.effective_max_stack();
                self.idle_reminder_minutes = ui.effective_idle_reminder_minutes();
                self.daily_reminder_minutes = ui.effective_daily_reminder_minutes();
                self.browser_active_glyph_secs = config.browser.active_glyph_secs;
                self.copy_on_select = ui.copy_on_select;
                self.clipboard_toast_enabled = ui.toast.clipboard.enabled;
                self.clipboard_toast_position = ui.toast.clipboard.position;
                self.prompt_new_tab_name = ui.prompt_new_tab_name;
                self.prompt_new_workspace_name = ui.prompt_new_workspace_name;
                self.confirm_close = ui.confirm_close;
                self.mouse_capture = ui.mouse_capture;
                self.mouse_scroll_lines = ui.mouse_scroll_lines();
                self.right_click_passthrough_modifiers = ui.right_click_passthrough_modifiers();
                self.redraw_on_focus_gained = ui.redraw_on_focus_gained;
            }
        }

        if !invalid_section("theme") {
            self.theme_runtime = crate::app::client_theme_runtime_from_config(config);
            self.theme_name = self.theme_runtime.manual_name.clone();
            self.palette = crate::app::client_palette_from_config(config);
        }
        // Fork (remote browser): this Mac's side of saved machines' browsers.
        if !invalid_section("browser") {
            self.browser_remote_machines = config.browser.remote_machines;
            self.browser_egress_remote = config.browser.egress_remote();
        }
        if !invalid_section("experimental") {
            self.switch_ascii_input_source_in_prefix =
                config.experimental.switch_ascii_input_source_in_prefix;
        }

        diagnostics
    }

    pub(super) fn layout(
        &self,
        cols: u16,
        rows: u16,
        sidebar_collapsed: bool,
        tab_count: usize,
        sidebar_width: u16,
        info_dock_width: Option<u16>,
    ) -> ClientShellLayout {
        self.layout_with_browser(
            cols,
            rows,
            sidebar_collapsed,
            tab_count,
            sidebar_width,
            info_dock_width,
            None,
            false,
        )
    }

    /// Fork (companion launcher): [`Self::layout`] with the browser band
    /// (`browser_band`: the dock's width in percent of the area right of
    /// the sidebar) and the view strip. The strip is the pane area's top
    /// row; the band is carved from the right edge of what remains, before
    /// the info dock, and only while the terminal keeps its minimum width.
    #[allow(clippy::too_many_arguments)] // the upstream layout's inputs plus the two fork ones
    pub(super) fn layout_with_browser(
        &self,
        cols: u16,
        rows: u16,
        sidebar_collapsed: bool,
        tab_count: usize,
        sidebar_width: u16,
        info_dock_width: Option<u16>,
        browser_band: Option<u16>,
        view_strip: bool,
    ) -> ClientShellLayout {
        if cols <= self.mobile_width_threshold {
            let header_height = rows.min(2);
            return ClientShellLayout {
                sidebar: Rect::default(),
                tab_bar: Rect::default(),
                mobile_header: Rect::new(0, 0, cols, header_height),
                pane_surface: Rect::new(0, header_height, cols, rows.saturating_sub(header_height)),
                info_dock: Rect::default(),
                browser_band: Rect::default(),
                view_strip: Rect::default(),
                session_header: Rect::default(),
            };
        }

        let sidebar_width = if sidebar_collapsed {
            match self.sidebar_collapsed_mode {
                SidebarCollapsedModeConfig::Compact => 4,
                SidebarCollapsedModeConfig::Hidden => 0,
            }
        } else {
            let (min, max) = crate::config::validated_sidebar_bounds(
                self.sidebar_min_width,
                self.sidebar_max_width,
            )
            .unwrap_or((18, 36));
            sidebar_width.clamp(min, max)
        }
        .min(cols.saturating_sub(1));
        let main = Rect::new(sidebar_width, 0, cols.saturating_sub(sidebar_width), rows);
        // The tabs sidebar layout already lists every tab; the horizontal bar would
        // duplicate it, so it is dropped and the pane surface takes the row.
        let show_tab_bar = rows > 1
            && self.sidebar_layout != crate::config::SidebarLayoutConfig::Tabs
            && !(self.hide_tab_bar_when_single_tab && tab_count == 1);
        let tab_height = u16::from(show_tab_bar);
        let (tab_bar, mut pane_surface) = match self.tab_bar_position {
            TabBarPositionConfig::Top => (
                Rect::new(main.x, 0, main.width, tab_height),
                Rect::new(
                    main.x,
                    tab_height,
                    main.width,
                    rows.saturating_sub(tab_height),
                ),
            ),
            TabBarPositionConfig::Bottom => (
                Rect::new(
                    main.x,
                    rows.saturating_sub(tab_height),
                    main.width,
                    tab_height,
                ),
                Rect::new(main.x, 0, main.width, rows.saturating_sub(tab_height)),
            ),
        };

        // Fork (session header): the tabs layout's header takes the pane
        // area's bottom row (the screen's last row: the tabs layout has no
        // tab bar), in place of the view strip (whose controls it carries);
        // the spaces layout keeps the strip. The docks and the band start on
        // the pane area's top row and end above the header.
        let tabs_layout = self.sidebar_layout == crate::config::SidebarLayoutConfig::Tabs;
        let session_header = if tabs_layout && pane_surface.height > 2 {
            pane_surface.height -= 1;
            Rect::new(pane_surface.x, pane_surface.bottom(), pane_surface.width, 1)
        } else {
            Rect::default()
        };
        // Fork (companion launcher): the view strip takes the pane area's
        // top row; the browser band the right edge of what remains.
        let view_strip = if view_strip && !tabs_layout && pane_surface.height > 2 {
            let strip = Rect::new(pane_surface.x, pane_surface.y, pane_surface.width, 1);
            pane_surface.y += 1;
            pane_surface.height -= 1;
            strip
        } else {
            Rect::default()
        };
        let browser_band = match browser_band {
            Some(percent)
                if pane_surface.width
                    >= super::browser_dock::BAND_MIN + super::browser_dock::TERM_MIN =>
            {
                let wanted = u32::from(main.width) * u32::from(percent) / 100;
                let width = u16::try_from(wanted).unwrap_or(u16::MAX).clamp(
                    super::browser_dock::BAND_MIN,
                    pane_surface.width - super::browser_dock::TERM_MIN,
                );
                pane_surface.width -= width;
                Rect::new(
                    pane_surface.right(),
                    pane_surface.y,
                    width,
                    pane_surface.height,
                )
            }
            _ => Rect::default(),
        };

        // Fork: the info dock is carved from the right of the pane surface,
        // and only when both it and the terminal keep their minimum width.
        // Fork (session header): the tabs layout has one dock slot; a
        // browser band holds it.
        let info_dock_width = info_dock_width.filter(|_| !tabs_layout || browser_band.is_empty());
        let info_dock = match info_dock_width {
            Some(width)
                if pane_surface.width
                    >= super::info_dock::DOCK_MIN + super::info_dock::TERM_MIN =>
            {
                let max = (cols.saturating_mul(7) / 10)
                    .min(pane_surface.width - super::info_dock::TERM_MIN)
                    .max(super::info_dock::DOCK_MIN);
                let width = width.clamp(super::info_dock::DOCK_MIN, max);
                pane_surface.width -= width;
                Rect::new(
                    pane_surface.right(),
                    pane_surface.y,
                    width,
                    pane_surface.height,
                )
            }
            _ => Rect::default(),
        };

        ClientShellLayout {
            sidebar: Rect::new(0, 0, sidebar_width, rows),
            tab_bar,
            mobile_header: Rect::default(),
            pane_surface,
            info_dock,
            browser_band,
            view_strip,
            session_header,
        }
    }

    pub(crate) fn initial_surface_size(&self, cols: u16, rows: u16) -> ClientSurfaceSize {
        let sidebar_collapsed = self
            .preferences
            .sidebar_collapsed
            .unwrap_or(self.sidebar_start_collapsed);
        let (min_width, max_width) =
            crate::config::validated_sidebar_bounds(self.sidebar_min_width, self.sidebar_max_width)
                .unwrap_or((18, 36));
        let sidebar_width = self
            .preferences
            .sidebar_width
            .unwrap_or(self.sidebar_width)
            .clamp(min_width, max_width);
        let surface = self
            .layout(cols, rows, sidebar_collapsed, 0, sidebar_width, None)
            .pane_surface;
        ClientSurfaceSize {
            cols: surface.width.max(1),
            rows: surface.height.max(1),
        }
    }
}

#[cfg(test)]
mod tests {
    use crossterm::event::{KeyCode, KeyModifiers};

    use super::*;

    #[test]
    fn live_reload_applies_client_owned_sections() {
        let mut shell = ClientShellConfig::from_config(&Config::default());
        let mut next = Config::default();
        next.ui.sidebar_width = 31;
        next.ui.tab_bar_position = TabBarPositionConfig::Bottom;
        next.ui.agent_panel_sort = crate::config::AgentPanelSortConfig::Priority;
        next.ui.status_indicators = crate::config::StatusIndicatorStyle::Symbols;
        next.ui.sidebar.agents = toml::from_str("rows = [[{ token = 'machine', rules = [{ equals = 'Local', bold = true }] }]]\nrow_gap = 2").unwrap();
        next.keys.prefix = crate::config::BindingConfig::one("ctrl+a");

        let diagnostics = shell.apply_live_config(&next, &[], &[]);

        assert!(diagnostics.is_empty());
        assert_eq!(shell.sidebar_width, 31);
        assert_eq!(shell.tab_bar_position, TabBarPositionConfig::Bottom);
        assert_eq!(
            shell.agent_panel_sort,
            crate::config::AgentPanelSortConfig::Priority
        );
        assert_eq!(
            shell.status_indicators,
            crate::config::StatusIndicatorStyle::Symbols
        );
        assert_eq!(shell.agents.row_gap, 2);
        assert_eq!(
            shell.agents.rows[0][0]
                .style_for_value("Local")
                .unwrap()
                .bold,
            Some(true)
        );
        let previous = shell.agents.clone();
        shell.apply_live_config(
            &Config::default(),
            &[],
            &["ui".to_owned(), "keys".to_owned()],
        );
        assert_eq!(shell.agents, previous);
        assert_eq!(
            shell.keybinds.prefix,
            vec![(KeyCode::Char('a'), KeyModifiers::CONTROL)]
        );
    }

    #[test]
    fn initial_surface_size_uses_persisted_endpoint_chrome() {
        let path = std::env::temp_dir().join(format!(
            "herdr-initial-shell-preferences-{}.json",
            std::process::id()
        ));
        let _ = std::fs::remove_file(&path);
        preferences::store(
            &path,
            preferences::ClientChromePreferences {
                sidebar_width: Some(31),
                sidebar_collapsed: Some(true),
                ..preferences::ClientChromePreferences::default()
            },
        )
        .expect("persist endpoint chrome");
        let config =
            ClientShellConfig::from_config(&Config::default()).with_preferences_path(path.clone());
        let initial = config.initial_surface_size(100, 30);
        let state = ClientShellState::new(config);
        assert_eq!(initial, state.surface_size(100, 30));
        std::fs::remove_file(path).expect("remove endpoint chrome");
    }

    #[test]
    fn live_reload_preserves_invalid_client_owned_sections() {
        let mut initial = Config::default();
        initial.ui.sidebar_width = 29;
        initial.keys.prefix = crate::config::BindingConfig::one("ctrl+x");
        let mut shell = ClientShellConfig::from_config(&initial);

        let mut invalid = Config::default();
        invalid.ui.sidebar_width = 35;
        invalid.keys.prefix = crate::config::BindingConfig::one("ctrl+a");
        let invalid_sections = vec!["ui".to_owned(), "keys".to_owned()];
        shell.apply_live_config(&invalid, &[], &invalid_sections);

        assert_eq!(shell.sidebar_width, 29);
        assert_eq!(
            shell.keybinds.prefix,
            vec![(KeyCode::Char('x'), KeyModifiers::CONTROL)]
        );
    }
}
