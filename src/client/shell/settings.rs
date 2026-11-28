use super::*;
use crossterm::event::{KeyCode, KeyModifiers};

pub(super) fn normalized_theme_name(name: &str) -> String {
    name.to_lowercase().replace([' ', '_'], "-")
}

fn theme_index(name: &str) -> usize {
    let normalized = normalized_theme_name(name);
    crate::config::THEME_NAMES
        .iter()
        .position(|candidate| normalized_theme_name(candidate) == normalized)
        .unwrap_or(0)
}

/// Fork (sidebar v2): the Indicators section's row that toggles
/// `ui.sidebar_active_agents` (rows 0 and 1 are the indicator styles).
pub(super) const INDICATORS_ACTIVE_AGENTS_ROW: usize = 2;
/// Fork (sidebar v3): the rows toggling `ui.sidebar_pinned_agents` and
/// `ui.sidebar_scheduled_agents`, under the Active toggle.
pub(super) const INDICATORS_PINNED_AGENTS_ROW: usize = 3;
pub(super) const INDICATORS_SCHEDULED_AGENTS_ROW: usize = 4;
/// Fork: the row toggling `ui.sidebar_collapse_suspended`, under them.
pub(super) const INDICATORS_COLLAPSE_SUSPENDED_ROW: usize = 5;

fn indicator_index(style: crate::config::StatusIndicatorStyle) -> usize {
    usize::from(style == crate::config::StatusIndicatorStyle::Symbols)
}

fn toast_index(delivery: crate::config::ToastDelivery) -> usize {
    match delivery {
        crate::config::ToastDelivery::Off => 0,
        crate::config::ToastDelivery::Herdr => 1,
        crate::config::ToastDelivery::Terminal => 2,
        crate::config::ToastDelivery::System => 3,
    }
}

pub(super) fn integration_needs_install(info: &crate::api::schema::IntegrationInfo) -> bool {
    info.state == crate::api::schema::IntegrationState::Outdated
        || info.available && info.state == crate::api::schema::IntegrationState::NotInstalled
}

impl ClientShellState {
    pub(super) fn open_settings_overlay(&mut self) {
        self.overlay = Some(ClientShellOverlay::Settings(ClientSettingsOverlay {
            section: ClientSettingsSection::Theme,
            selected: theme_index(&self.config.theme_name),
            original_theme_name: self.config.theme_name.clone(),
            original_palette: self.config.palette.clone(),
            theme_preview: None,
            integrations: Vec::new(),
            integration_messages: Vec::new(),
            loading_integrations: false,
            installing_integrations: false,
            transcripts: None,
            closed: Box::default(),
            loading_transcripts: false,
            idle_reminder_minutes: self.config.idle_reminder_minutes,
            sound_picker: None,
            daily_time_picker: None,
            news: Box::default(),
            browser: Box::default(),
            coordinator: Box::default(),
            agents: Box::default(),
        }));
    }

    fn selected_index_for_settings_section(&self, section: ClientSettingsSection) -> usize {
        match section {
            ClientSettingsSection::Theme => theme_index(&self.config.theme_name),
            ClientSettingsSection::Indicators => indicator_index(self.config.status_indicators),
            ClientSettingsSection::Sound => usize::from(!self.config.sound_enabled),
            ClientSettingsSection::Toast => toast_index(self.config.toast_delivery),
            ClientSettingsSection::Integrations
            | ClientSettingsSection::Backups
            | ClientSettingsSection::ClosedSessions
            | ClientSettingsSection::News
            | ClientSettingsSection::Browser
            | ClientSettingsSection::Coordinator
            | ClientSettingsSection::Agents => 0,
            ClientSettingsSection::Reminders => {
                super::idle_reminders::reminder_choice_index(self.config.idle_reminder_minutes)
            }
        }
    }

    pub(super) fn select_settings_section(
        &mut self,
        section: ClientSettingsSection,
        outcome: &mut ClientShellInput,
    ) {
        let selected = self.selected_index_for_settings_section(section);
        let request_integrations = matches!(section, ClientSettingsSection::Integrations)
            && matches!(
                self.overlay,
                Some(ClientShellOverlay::Settings(ClientSettingsOverlay {
                    loading_integrations: false,
                    installing_integrations: false,
                    ..
                }))
            );
        let request_transcripts = matches!(section, ClientSettingsSection::Backups)
            && matches!(
                self.overlay,
                Some(ClientShellOverlay::Settings(ClientSettingsOverlay {
                    loading_transcripts: false,
                    ..
                }))
            );
        let request_closed_sessions = matches!(section, ClientSettingsSection::ClosedSessions)
            && matches!(
                &self.overlay,
                Some(ClientShellOverlay::Settings(settings)) if !settings.closed.loading
            );
        let idle_reminder_minutes = self.config.idle_reminder_minutes;
        if let Some(ClientShellOverlay::Settings(settings)) = self.overlay.as_mut() {
            settings.section = section;
            settings.selected = selected;
            settings.idle_reminder_minutes = idle_reminder_minutes;
            settings.sound_picker = None;
            settings.daily_time_picker = None;
            // leaving (or re-entering) the agents section disarms its [fix]
            settings.agents.armed = false;
        }
        if request_integrations {
            self.queue_integration_list(outcome, true);
        }
        if request_transcripts {
            self.queue_agent_transcripts(outcome);
        }
        if request_closed_sessions {
            self.queue_closed_sessions(outcome);
        }
        if section == ClientSettingsSection::News {
            self.enter_news_section(outcome);
        }
        if section == ClientSettingsSection::Browser {
            self.enter_browser_section(outcome);
        }
        if section == ClientSettingsSection::Coordinator {
            self.enter_coordinator_section();
        }
        if section == ClientSettingsSection::Agents {
            self.enter_agents_section(outcome);
        }
        outcome.repaint = true;
    }

    fn move_settings_section(&mut self, delta: isize, outcome: &mut ClientShellInput) {
        let Some(ClientShellOverlay::Settings(settings)) = self.overlay.as_ref() else {
            return;
        };
        let current = ClientSettingsSection::ALL
            .iter()
            .position(|section| *section == settings.section)
            .unwrap_or(0);
        let next = (current as isize + delta).rem_euclid(ClientSettingsSection::ALL.len() as isize)
            as usize;
        self.select_settings_section(ClientSettingsSection::ALL[next], outcome);
    }

    fn settings_choice_count(&self) -> usize {
        let sound_rows = self.sound_section_rows();
        let reminders_rows = self.reminders_section_rows();
        let news_rows = self.news_section_rows();
        let browser_rows = self.browser_section_rows();
        let coordinator_rows = self.coordinator_section_rows();
        let agents_rows = self.agents_section_rows();
        match self.overlay.as_ref() {
            Some(ClientShellOverlay::Settings(settings)) => match settings.section {
                ClientSettingsSection::Theme => crate::config::THEME_NAMES.len(),
                // Fork (sidebar v2): the two styles, then the Active agents
                // toggle; sidebar v3: the Pinned and Scheduled toggles;
                // then the fold-suspended-runs toggle.
                ClientSettingsSection::Indicators => 6,
                ClientSettingsSection::Sound => sound_rows,
                ClientSettingsSection::Toast => 4,
                ClientSettingsSection::ClosedSessions => {
                    super::settings_closed::filtered_closed_sessions(settings).len()
                }
                ClientSettingsSection::Integrations => settings.integrations.len(),
                ClientSettingsSection::Backups => 0,
                ClientSettingsSection::Reminders => reminders_rows,
                ClientSettingsSection::News => news_rows,
                ClientSettingsSection::Browser => browser_rows,
                ClientSettingsSection::Coordinator => coordinator_rows,
                ClientSettingsSection::Agents => agents_rows,
            },
            _ => 0,
        }
    }

    pub(super) fn move_settings_selection(&mut self, delta: isize) {
        let count = self.settings_choice_count();
        let Some(ClientShellOverlay::Settings(settings)) = self.overlay.as_mut() else {
            return;
        };
        if count == 0 {
            settings.selected = 0;
            return;
        }
        settings.selected = (settings.selected as isize + delta)
            .clamp(0, count.saturating_sub(1) as isize) as usize;
        if settings.section == ClientSettingsSection::Theme {
            self.preview_selected_theme();
        }
    }

    pub(super) fn select_settings_choice(&mut self, index: usize) {
        let count = self.settings_choice_count();
        if let Some(ClientShellOverlay::Settings(settings)) = self.overlay.as_mut() {
            if count > 0 {
                settings.selected = index.min(count - 1);
            }
        }
        if matches!(
            self.overlay,
            Some(ClientShellOverlay::Settings(ClientSettingsOverlay {
                section: ClientSettingsSection::Theme,
                ..
            }))
        ) {
            self.preview_selected_theme();
        }
    }

    fn preview_selected_theme(&mut self) {
        let Some(ClientShellOverlay::Settings(settings)) = self.overlay.as_mut() else {
            return;
        };
        let Some(name) = crate::config::THEME_NAMES.get(settings.selected) else {
            return;
        };
        settings.theme_preview = Some((*name).to_owned());
        self.config.theme_name = (*name).to_owned();
        self.config.palette = crate::app::client_palette_for_theme(
            &self.config.theme_runtime,
            name,
            &self.host_theme,
        );
    }

    pub(super) fn cancel_settings_overlay(&mut self) {
        let Some(ClientShellOverlay::Settings(settings)) = self.overlay.take() else {
            return;
        };
        self.config.theme_name = settings.original_theme_name;
        self.config.palette = settings.original_palette;
    }

    pub(super) fn save_settings_edit(
        &mut self,
        edit: crate::config::ConfigEdit<'_>,
        outcome: &mut ClientShellInput,
    ) -> bool {
        if let Err(error) = crate::config::write_edit(edit) {
            self.set_endpoint_error(error);
            outcome.repaint = true;
            return false;
        }
        self.reload_client_config();
        // Fork (machine tabs): this client's config is Local's server's; a
        // saved machine's server does not read it. Requests reach the shown
        // machine only, so Local's reloads once it is shown.
        self.local_config_reload_due = !self.active_endpoint_id.is_local();
        if !self.local_config_reload_due {
            self.push_endpoint_method_with_kind(
                crate::api::schema::Method::ServerReloadConfig(
                    crate::api::schema::EmptyParams::default(),
                ),
                PendingEndpointKind::ReloadConfig,
                outcome,
            );
        }
        outcome.repaint = true;
        true
    }

    pub(super) fn apply_settings_choice(&mut self, outcome: &mut ClientShellInput) {
        let Some(ClientShellOverlay::Settings(settings)) = self.overlay.as_ref() else {
            return;
        };
        let section = settings.section;
        let selected = settings.selected;
        let listed_reminder_minutes = settings.idle_reminder_minutes;
        match section {
            ClientSettingsSection::Theme => {
                let Some(name) = crate::config::THEME_NAMES.get(selected).copied() else {
                    return;
                };
                if self.save_settings_edit(crate::config::ConfigEdit::Theme(name), outcome) {
                    self.overlay = None;
                }
            }
            // Fork (sidebar v2): row 2 toggles the tabs sidebar's Active
            // agents block; the overlay stays open on it.
            ClientSettingsSection::Indicators if selected == INDICATORS_ACTIVE_AGENTS_ROW => {
                let enabled = !self.config.sidebar_active_agents;
                self.save_settings_edit(
                    crate::config::ConfigEdit::SidebarActiveAgents(enabled),
                    outcome,
                );
                if let Some(ClientShellOverlay::Settings(settings)) = self.overlay.as_mut() {
                    settings.selected = INDICATORS_ACTIVE_AGENTS_ROW;
                }
            }
            // Fork (sidebar v3): rows 3 and 4 toggle the Pinned and
            // Scheduled blocks; the overlay stays open on them.
            ClientSettingsSection::Indicators if selected == INDICATORS_PINNED_AGENTS_ROW => {
                let enabled = !self.config.sidebar_pinned_agents;
                self.save_settings_edit(
                    crate::config::ConfigEdit::SidebarPinnedAgents(enabled),
                    outcome,
                );
                if let Some(ClientShellOverlay::Settings(settings)) = self.overlay.as_mut() {
                    settings.selected = INDICATORS_PINNED_AGENTS_ROW;
                }
            }
            ClientSettingsSection::Indicators if selected == INDICATORS_SCHEDULED_AGENTS_ROW => {
                let enabled = !self.config.sidebar_scheduled_agents;
                self.save_settings_edit(
                    crate::config::ConfigEdit::SidebarScheduledAgents(enabled),
                    outcome,
                );
                if let Some(ClientShellOverlay::Settings(settings)) = self.overlay.as_mut() {
                    settings.selected = INDICATORS_SCHEDULED_AGENTS_ROW;
                }
            }
            // Fork: row 5 toggles folding runs of suspended tabs.
            ClientSettingsSection::Indicators if selected == INDICATORS_COLLAPSE_SUSPENDED_ROW => {
                let enabled = !self.config.sidebar_collapse_suspended;
                self.save_settings_edit(
                    crate::config::ConfigEdit::SidebarCollapseSuspended(enabled),
                    outcome,
                );
                if let Some(ClientShellOverlay::Settings(settings)) = self.overlay.as_mut() {
                    settings.selected = INDICATORS_COLLAPSE_SUSPENDED_ROW;
                }
            }
            ClientSettingsSection::Indicators => {
                let style = if selected == 0 {
                    crate::config::StatusIndicatorStyle::Dots
                } else {
                    crate::config::StatusIndicatorStyle::Symbols
                };
                self.save_settings_edit(
                    crate::config::ConfigEdit::StatusIndicators(style),
                    outcome,
                );
            }
            ClientSettingsSection::Sound => self.apply_sound_choice(selected, outcome),
            ClientSettingsSection::Toast => {
                let delivery = match selected {
                    0 => crate::config::ToastDelivery::Off,
                    1 => crate::config::ToastDelivery::Herdr,
                    2 => crate::config::ToastDelivery::Terminal,
                    _ => crate::config::ToastDelivery::System,
                };
                self.save_settings_edit(
                    crate::config::ConfigEdit::ToastDelivery(delivery),
                    outcome,
                );
            }
            ClientSettingsSection::ClosedSessions => self.reopen_selected_closed_session(outcome),
            ClientSettingsSection::News => self.apply_news_choice(selected, outcome),
            ClientSettingsSection::Browser => self.apply_browser_choice(selected, outcome),
            ClientSettingsSection::Coordinator => self.apply_coordinator_choice(selected, outcome),
            ClientSettingsSection::Agents => self.apply_agents_choice(selected, outcome),
            ClientSettingsSection::Integrations => self.install_recommended_integrations(outcome),
            // Read-only: the store is shown, not edited.
            ClientSettingsSection::Backups => {}
            ClientSettingsSection::Reminders => {
                if self.apply_daily_time_choice(selected, outcome) {
                    return;
                }
                let Some((_, minutes)) =
                    super::idle_reminders::reminder_choices(listed_reminder_minutes)
                        .get(selected)
                        .cloned()
                else {
                    return;
                };
                if self.save_settings_edit(
                    crate::config::ConfigEdit::IdleReminderMinutes(minutes),
                    outcome,
                ) {
                    // The list may have lost its custom row; keep the cursor
                    // on the value now configured.
                    let configured = self.config.idle_reminder_minutes;
                    if let Some(ClientShellOverlay::Settings(settings)) = self.overlay.as_mut() {
                        settings.idle_reminder_minutes = configured;
                        settings.selected =
                            super::idle_reminders::reminder_choice_index(configured);
                    }
                }
            }
        }
    }

    fn queue_agent_transcripts(&mut self, outcome: &mut ClientShellInput) {
        if let Some(ClientShellOverlay::Settings(settings)) = self.overlay.as_mut() {
            settings.loading_transcripts = true;
        }
        if !self.push_endpoint_method_with_kind(
            crate::api::schema::Method::AgentTranscripts(
                crate::api::schema::EmptyParams::default(),
            ),
            PendingEndpointKind::AgentTranscripts,
            outcome,
        ) {
            if let Some(ClientShellOverlay::Settings(settings)) = self.overlay.as_mut() {
                settings.loading_transcripts = false;
            }
        }
    }

    fn queue_integration_list(&mut self, outcome: &mut ClientShellInput, clear_messages: bool) {
        if let Some(ClientShellOverlay::Settings(settings)) = self.overlay.as_mut() {
            settings.loading_integrations = true;
            if clear_messages {
                settings.integration_messages.clear();
            }
        }
        if !self.push_endpoint_method_with_kind(
            crate::api::schema::Method::IntegrationList(crate::api::schema::EmptyParams::default()),
            PendingEndpointKind::IntegrationList,
            outcome,
        ) {
            if let Some(ClientShellOverlay::Settings(settings)) = self.overlay.as_mut() {
                settings.loading_integrations = false;
            }
        }
    }

    fn install_recommended_integrations(&mut self, outcome: &mut ClientShellInput) {
        if self.pending_integration_installs > 0 {
            return;
        }
        let targets = match self.overlay.as_ref() {
            Some(ClientShellOverlay::Settings(settings)) => settings
                .integrations
                .iter()
                .filter(|integration| integration_needs_install(integration))
                .map(|integration| integration.target)
                .collect::<Vec<_>>(),
            _ => return,
        };
        if targets.is_empty() {
            return;
        }
        if let Some(ClientShellOverlay::Settings(settings)) = self.overlay.as_mut() {
            settings.installing_integrations = true;
            settings.integration_messages.clear();
        }
        self.pending_integration_installs = 0;
        for target in targets {
            if self.push_endpoint_method_with_kind(
                crate::api::schema::Method::IntegrationInstall(
                    crate::api::schema::IntegrationInstallParams { target },
                ),
                PendingEndpointKind::IntegrationInstall,
                outcome,
            ) {
                self.pending_integration_installs += 1;
            }
        }
        if self.pending_integration_installs == 0 {
            if let Some(ClientShellOverlay::Settings(settings)) = self.overlay.as_mut() {
                settings.installing_integrations = false;
            }
        }
        outcome.repaint = true;
    }

    pub(super) fn handle_settings_endpoint_result(
        &mut self,
        kind: PendingEndpointKind,
        result: Result<crate::api::schema::ResponseResult, ClientShellEndpointError>,
    ) -> (bool, Vec<ClientShellAction>) {
        match kind {
            PendingEndpointKind::IntegrationList => {
                if let Some(ClientShellOverlay::Settings(settings)) = self.overlay.as_mut() {
                    settings.loading_integrations = false;
                    match result {
                        Ok(crate::api::schema::ResponseResult::IntegrationList {
                            integrations,
                        }) => {
                            settings.integrations = integrations;
                            settings.selected = settings
                                .selected
                                .min(settings.integrations.len().saturating_sub(1));
                        }
                        Ok(_) => {
                            self.set_endpoint_error(
                                "endpoint returned an unexpected integration list result",
                            );
                        }
                        Err(_) => {}
                    }
                }
                (true, Vec::new())
            }
            PendingEndpointKind::IntegrationInstall => {
                let cancelled = result
                    .as_ref()
                    .is_err_and(|error| error.code.as_deref() == Some("endpoint_cancelled"));
                self.pending_integration_installs =
                    self.pending_integration_installs.saturating_sub(1);
                if let Some(ClientShellOverlay::Settings(settings)) = self.overlay.as_mut() {
                    match result {
                        Ok(crate::api::schema::ResponseResult::IntegrationInstall {
                            details,
                            ..
                        }) => settings.integration_messages.extend(details.messages),
                        Ok(_) => settings
                            .integration_messages
                            .push("endpoint returned an unexpected integration result".into()),
                        Err(error) => settings.integration_messages.push(error.message),
                    }
                    settings.installing_integrations = self.pending_integration_installs > 0;
                }
                let actions = if !cancelled
                    && self.pending_integration_installs == 0
                    && matches!(self.overlay, Some(ClientShellOverlay::Settings(_)))
                {
                    let mut deferred = ClientShellInput::default();
                    self.queue_integration_list(&mut deferred, false);
                    deferred.actions
                } else {
                    Vec::new()
                };
                (true, actions)
            }
            PendingEndpointKind::AgentTranscripts => {
                if let Some(ClientShellOverlay::Settings(settings)) = self.overlay.as_mut() {
                    settings.loading_transcripts = false;
                    match result {
                        Ok(crate::api::schema::ResponseResult::AgentTranscripts {
                            store_dir,
                            enabled,
                            sessions,
                            native_missing,
                            transcript_bytes,
                            disk_bytes,
                            last_pass,
                            next_pass_in_ms,
                        }) => {
                            settings.transcripts = Some(ClientTranscriptStore {
                                store_dir,
                                enabled,
                                sessions,
                                native_missing,
                                transcript_bytes,
                                disk_bytes,
                                last_pass,
                                next_pass_in_ms,
                                received_at: std::time::Instant::now(),
                            });
                        }
                        Ok(_) => {
                            self.set_endpoint_error(
                                "endpoint returned an unexpected transcript store result",
                            );
                        }
                        Err(_) => {}
                    }
                }
                (true, Vec::new())
            }
            _ => (false, Vec::new()),
        }
    }

    pub(super) fn route_settings_key(
        &mut self,
        key: &crate::input::TerminalKey,
        outcome: &mut ClientShellInput,
    ) -> bool {
        if !matches!(self.overlay, Some(ClientShellOverlay::Settings(_))) {
            return false;
        }
        let (code, modifiers) = crate::config::normalize_key_combo((key.code, key.modifiers));
        // The agents section's armed [fix] takes ↵ and esc first.
        if self.route_agents_key(code, modifiers, outcome) {
            return true;
        }
        if code == KeyCode::Esc
            && (self.close_sound_picker()
                || self.close_daily_time_picker()
                || self.close_news_picker()
                || self.close_coordinator_picker())
        {
            outcome.repaint = true;
            return true;
        }
        if self.route_closed_sessions_key(code, modifiers, outcome) {
            return true;
        }
        if self.route_news_key(code, modifiers, outcome) {
            return true;
        }
        if self.route_browser_key(code, modifiers, outcome) {
            return true;
        }
        if code == KeyCode::Esc {
            if !matches!(
                self.overlay,
                Some(ClientShellOverlay::Settings(ClientSettingsOverlay {
                    installing_integrations: true,
                    ..
                }))
            ) {
                self.cancel_settings_overlay();
                outcome.repaint = true;
            }
            return true;
        }
        if matches!(code, KeyCode::Tab | KeyCode::Right | KeyCode::Char('l'))
            && modifiers.is_empty()
        {
            self.move_settings_section(1, outcome);
            return true;
        }
        if matches!(code, KeyCode::BackTab | KeyCode::Left | KeyCode::Char('h'))
            && modifiers.difference(KeyModifiers::SHIFT).is_empty()
        {
            self.move_settings_section(-1, outcome);
            return true;
        }
        if matches!(code, KeyCode::Up | KeyCode::Char('k')) && modifiers.is_empty() {
            self.move_settings_selection(-1);
            self.preview_sound_choice(outcome);
            outcome.repaint = true;
            return true;
        }
        if matches!(code, KeyCode::Down | KeyCode::Char('j')) && modifiers.is_empty() {
            self.move_settings_selection(1);
            self.preview_sound_choice(outcome);
            outcome.repaint = true;
            return true;
        }
        if matches!(code, KeyCode::Enter | KeyCode::Char(' ')) && modifiers.is_empty() {
            self.apply_settings_choice(outcome);
            return true;
        }
        true
    }
}
