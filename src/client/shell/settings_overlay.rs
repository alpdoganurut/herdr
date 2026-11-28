use super::*;

fn choice_style(selected: bool, palette: &Palette) -> Style {
    if selected {
        Style::default()
            .fg(palette.accent_foreground())
            .bg(palette.accent)
            .add_modifier(Modifier::BOLD)
    } else {
        Style::default().fg(palette.text).bg(palette.panel_bg)
    }
}

fn draw_choice(
    buffer: &mut Buffer,
    rect: Rect,
    label: &str,
    selected: bool,
    current: bool,
    palette: &Palette,
) {
    let style = choice_style(selected, palette);
    buffer.set_style(rect, style);
    let marker = if selected { "▸" } else { " " };
    let current = if current { " ✓" } else { "" };
    put_text(
        buffer,
        rect.x,
        rect.y,
        rect.width,
        &format!(" {marker} {label}{current}"),
        style,
    );
}

pub(super) fn render_settings_overlay(
    buffer: &mut Buffer,
    settings: &ClientSettingsOverlay,
    integration_updates_available: bool,
    machine: Option<&str>,
    remote: bool,
    config: &ClientShellConfig,
    palette: &Palette,
) -> Option<OverlayRender> {
    let integration_height = 14u16
        .saturating_add(settings.integrations.len().max(1) as u16)
        .saturating_add(settings.integration_messages.len().min(6) as u16);
    let height = if settings.section == ClientSettingsSection::Integrations {
        integration_height.max(22)
    } else if settings.section == ClientSettingsSection::Browser {
        // ten rows, a rule and up to six facts (clamped to the terminal);
        // fork (session header): the live rows and the live state's fact
        30u16
            .saturating_add(settings.browser.actions.len() as u16)
            .saturating_add(u16::from(settings.browser.live.is_some()))
    } else if settings.section == ClientSettingsSection::Coordinator {
        // up to nine rows and nine facts (clamped to the terminal)
        30
    } else if settings.section == ClientSettingsSection::Agents {
        // six rows, the armed [fix] (preview and buttons), the fork's three
        // handoff / program status rows and two facts, a rule, the checks
        // and three hint lines (clamped to the terminal)
        37
    } else {
        22
    };
    // 104 columns: twelve section tabs (the fork's news, browser,
    // coordinator and agents) in one row.
    let popup = popup(buffer.area, 104, height)?;
    let inner = panel(buffer, popup, palette.accent, palette.panel_bg)?;
    if inner.width < 20 || inner.height < 8 {
        return None;
    }

    put_text(
        buffer,
        inner.x,
        inner.y,
        inner.width,
        " settings",
        Style::default()
            .fg(palette.text)
            .bg(palette.panel_bg)
            .add_modifier(Modifier::BOLD),
    );
    if let Some(machine) = machine {
        // Fork (machine tabs): ` settings · on Build`.
        let title = display_width(" settings");
        let scope = super::super::machine_surfaces::settings_scope(settings.section, machine);
        put_text(
            buffer,
            inner.x.saturating_add(title),
            inner.y,
            inner.width.saturating_sub(title),
            &format!(" · {scope}"),
            Style::default().fg(palette.subtext0).bg(palette.panel_bg),
        );
    }

    let integration_badge = integration_updates_available
        || settings
            .integrations
            .iter()
            .any(|integration| integration.state == crate::api::schema::IntegrationState::Outdated);
    // Tabs sit one cell apart; when that does not fit (the integrations badge
    // on, with every section shown) they close up, since each label already
    // carries its own padding; when even that does not fit they drop the
    // padding and keep the gap.
    let padded_width = ClientSettingsSection::ALL
        .iter()
        .map(|section| {
            usize::from(display_width(&settings_tab_label(
                *section,
                integration_badge,
                true,
            )))
        })
        .sum::<usize>();
    let gaps = ClientSettingsSection::ALL.len().saturating_sub(1);
    // Fork: the bare labels are two cells narrower per tab; when even they
    // and their gaps do not fit (a narrow terminal with the badge on), the
    // gaps go too, so no tab is clipped.
    let bare_width = padded_width.saturating_sub(2 * ClientSettingsSection::ALL.len());
    let (padded, tab_gap) = if padded_width + gaps <= usize::from(inner.width) {
        (true, 1)
    } else if padded_width <= usize::from(inner.width) {
        (true, 0)
    } else if bare_width + gaps <= usize::from(inner.width) {
        (false, 1)
    } else {
        (false, 0)
    };
    let section_label =
        |section: ClientSettingsSection| settings_tab_label(section, integration_badge, padded);
    let mut tab_x = inner.x;
    let mut tab_hits = Vec::new();
    for section in ClientSettingsSection::ALL {
        let badge = *section == ClientSettingsSection::Integrations && integration_badge;
        let label = section_label(*section);
        let width = display_width(&label).min(inner.right().saturating_sub(tab_x));
        let rect = Rect::new(tab_x, inner.y + 1, width, 1);
        let active = *section == settings.section;
        let style = if active {
            Style::default()
                .fg(palette.accent_foreground())
                .bg(palette.accent)
                .add_modifier(Modifier::BOLD)
        } else {
            Style::default().fg(palette.overlay1).bg(palette.panel_bg)
        };
        buffer.set_style(rect, style);
        put_text(buffer, rect.x, rect.y, rect.width, &label, style);
        if badge && !active {
            let badge_offset = u16::from(padded);
            put_text(
                buffer,
                rect.x.saturating_add(badge_offset),
                rect.y,
                rect.width.saturating_sub(badge_offset).min(2),
                "● ",
                Style::default()
                    .fg(palette.accent)
                    .bg(palette.panel_bg)
                    .add_modifier(Modifier::BOLD),
            );
        }
        tab_hits.push((rect, *section));
        tab_x = tab_x.saturating_add(width.saturating_add(tab_gap));
        if tab_x >= inner.right() {
            break;
        }
    }
    put_text(
        buffer,
        inner.x,
        inner.y + 2,
        inner.width,
        &"─".repeat(inner.width as usize),
        Style::default().fg(palette.surface0).bg(palette.panel_bg),
    );

    let content = Rect::new(
        inner.x,
        inner.y + 4,
        inner.width,
        inner.height.saturating_sub(7),
    );
    let mut choice_hits = Vec::new();
    match settings.section {
        ClientSettingsSection::Theme => {
            let visible = usize::from(content.height);
            let scroll = settings.selected.saturating_sub(visible.saturating_sub(1));
            for (visible_index, (index, name)) in crate::config::THEME_NAMES
                .iter()
                .enumerate()
                .skip(scroll)
                .take(visible)
                .enumerate()
            {
                let rect = Rect::new(
                    content.x,
                    content.y + visible_index as u16,
                    content.width,
                    1,
                );
                draw_choice(
                    buffer,
                    rect,
                    name,
                    index == settings.selected,
                    super::super::settings::normalized_theme_name(name)
                        == super::super::settings::normalized_theme_name(
                            &settings.original_theme_name,
                        ),
                    palette,
                );
                choice_hits.push((rect, index));
            }
        }
        ClientSettingsSection::Indicators => {
            render_choice_section(
                buffer,
                content,
                "agent status indicators",
                "choose color dots or distinct symbols for each state",
                &["color dots  ● ● ● ○ ·", "distinct symbols  × ◐ ✓ ○ ·"],
                settings.selected,
                palette,
                &mut choice_hits,
            );
            // Fork (sidebar v2): the tabs sidebar's Active agents block;
            // sidebar v3: the Pinned and Scheduled blocks under it.
            use super::super::settings::{
                INDICATORS_ACTIVE_AGENTS_ROW, INDICATORS_COLLAPSE_SUSPENDED_ROW,
                INDICATORS_PINNED_AGENTS_ROW, INDICATORS_SCHEDULED_AGENTS_ROW,
            };
            // On a popup too short for the dim lines the toggles stack one
            // per row right under the radio rows, so no selectable row is
            // left undrawn (spaced, the fourth toggle sits at offset 12).
            let spaced = content.height >= 13;
            for (index, (row, enabled, label, about)) in [
                (
                    INDICATORS_ACTIVE_AGENTS_ROW,
                    config.sidebar_active_agents,
                    "active agents block",
                    "blocked, voice, working and finished agents under the list",
                ),
                (
                    INDICATORS_PINNED_AGENTS_ROW,
                    config.sidebar_pinned_agents,
                    "pinned agents block",
                    "tabs you pinned (tab menu \u{2192} Pin), under the list",
                ),
                (
                    INDICATORS_SCHEDULED_AGENTS_ROW,
                    config.sidebar_scheduled_agents,
                    "scheduled agents block",
                    "tabs with a scheduled reminder and the time to the next",
                ),
                (
                    INDICATORS_COLLAPSE_SUSPENDED_ROW,
                    config.sidebar_collapse_suspended,
                    "fold suspended runs",
                    "three or more suspended tabs in a row fold into one row",
                ),
            ]
            .into_iter()
            .enumerate()
            {
                let index = index as u16;
                render_sidebar_section_toggle(
                    buffer,
                    content,
                    SectionToggle {
                        row,
                        offset: if spaced { 6 + 2 * index } else { 5 + index },
                        enabled,
                        label,
                        about: spaced.then_some(about),
                    },
                    settings.selected,
                    palette,
                    &mut choice_hits,
                );
            }
        }
        ClientSettingsSection::Sound => {
            render_sound_section(buffer, content, settings, config, palette, &mut choice_hits);
        }
        ClientSettingsSection::Toast => {
            render_choice_section(
                buffer,
                content,
                "notification popups",
                "choose where background popup notifications should appear",
                &["off", "inside herdr", "via terminal", "via system"],
                settings.selected,
                palette,
                &mut choice_hits,
            );
        }
        ClientSettingsSection::ClosedSessions => {
            super::super::settings_closed::render_closed_sessions(
                buffer,
                content,
                settings,
                palette,
                &mut choice_hits,
            );
        }
        ClientSettingsSection::Integrations => {
            render_integrations(buffer, content, settings, palette);
        }
        ClientSettingsSection::Backups => {
            render_backups(buffer, content, settings, palette);
        }
        ClientSettingsSection::Reminders => {
            render_reminders(buffer, content, settings, config, palette, &mut choice_hits);
        }
        ClientSettingsSection::News => {
            super::super::settings_news::render_news_section(
                buffer,
                content,
                settings,
                palette,
                &mut choice_hits,
            );
        }
        ClientSettingsSection::Browser => {
            super::super::settings_browser::render_browser_section(
                buffer,
                content,
                settings,
                palette,
                &mut choice_hits,
            );
        }
        ClientSettingsSection::Agents => {
            super::super::settings_agents::render_agents_section(
                buffer,
                content,
                settings,
                palette,
                &mut choice_hits,
            );
        }
        ClientSettingsSection::Coordinator => {
            super::super::settings_coordinator::render_coordinator_section(
                buffer,
                content,
                &settings.coordinator,
                settings.selected,
                config.sidebar_layout != crate::config::SidebarLayoutConfig::Tabs,
                remote,
                palette,
                &mut choice_hits,
            );
        }
    }

    let installable = settings
        .integrations
        .iter()
        .any(super::super::settings::integration_needs_install);
    let show_primary = match settings.section {
        ClientSettingsSection::ClosedSessions => {
            !super::super::settings_closed::filtered_closed_sessions(settings).is_empty()
        }
        ClientSettingsSection::Integrations => installable,
        ClientSettingsSection::Backups => false,
        ClientSettingsSection::News => settings.news.info.is_some(),
        ClientSettingsSection::Browser => settings.browser.info.is_some(),
        ClientSettingsSection::Coordinator => settings.coordinator.info.is_some(),
        // the armed [fix] draws its own confirm button
        ClientSettingsSection::Agents => settings.agents.info.is_some() && !settings.agents.armed,
        _ => true,
    };
    let labels = if show_primary { vec![10, 12] } else { vec![12] };
    let buttons = row(inner, &labels, 2, inner.height.saturating_sub(1));
    let (primary, close) = if show_primary {
        let primary = buttons[0];
        button(
            buffer,
            primary,
            match settings.section {
                ClientSettingsSection::ClosedSessions => " ↵ reopen ",
                ClientSettingsSection::Integrations => " ↵ install ",
                _ => " ↵ apply ",
            },
            Style::default()
                .fg(palette.accent_foreground())
                .bg(palette.accent)
                .add_modifier(Modifier::BOLD),
        );
        (primary, buttons[1])
    } else {
        (Rect::default(), buttons[0])
    };
    button(
        buffer,
        close,
        " esc close ",
        Style::default()
            .fg(palette.text)
            .bg(palette.surface0)
            .add_modifier(Modifier::BOLD),
    );
    put_text(
        buffer,
        inner.x,
        inner.bottom().saturating_sub(2),
        inner.width,
        " ↑↓ select  tab section",
        Style::default().fg(palette.overlay1).bg(palette.panel_bg),
    );

    Some(OverlayRender {
        area: popup,
        primary,
        cancel: close,
        settings_popup: popup,
        settings_tabs: tab_hits,
        settings_choices: choice_hits,
        ..OverlayRender::default()
    })
}

/// A section's tab label: padded with a space on each side unless the strip
/// is too narrow; integrations carries the update badge.
fn settings_tab_label(section: ClientSettingsSection, badge: bool, padded: bool) -> String {
    let label = if section == ClientSettingsSection::Integrations && badge {
        format!("● {}", section.label())
    } else {
        section.label().to_string()
    };
    if padded {
        format!(" {label} ")
    } else {
        label
    }
}

fn render_choice_section(
    buffer: &mut Buffer,
    area: Rect,
    title: &str,
    description: &str,
    choices: &[&str],
    selected: usize,
    palette: &Palette,
    hits: &mut Vec<(Rect, usize)>,
) {
    put_text(
        buffer,
        area.x,
        area.y,
        area.width,
        title,
        Style::default()
            .fg(palette.text)
            .bg(palette.panel_bg)
            .add_modifier(Modifier::BOLD),
    );
    put_text(
        buffer,
        area.x,
        area.y + 1,
        area.width,
        description,
        Style::default().fg(palette.overlay1).bg(palette.panel_bg),
    );
    let row_gap = u16::from(choices.len() > 2);
    for (index, choice) in choices.iter().enumerate() {
        let y = area.y + 3 + index as u16 * (1 + row_gap);
        if y >= area.bottom() {
            break;
        }
        let rect = Rect::new(area.x, y, area.width, 1);
        draw_choice(buffer, rect, choice, index == selected, false, palette);
        hits.push((rect, index));
    }
}

/// One sidebar block toggle row of the Indicators section.
struct SectionToggle {
    /// The settings row it selects.
    row: usize,
    /// Its y offset in the section.
    offset: u16,
    enabled: bool,
    label: &'static str,
    /// The dim line under it (none on a short popup).
    about: Option<&'static str>,
}

/// Fork (sidebar v2/v3): an Indicators row under the two styles: `<label>:
/// on|off` and a dim line saying what it is (Active, Pinned, Scheduled).
fn render_sidebar_section_toggle(
    buffer: &mut Buffer,
    area: Rect,
    toggle: SectionToggle,
    selected: usize,
    palette: &Palette,
    hits: &mut Vec<(Rect, usize)>,
) {
    let y = area.y + toggle.offset;
    if y >= area.bottom() {
        return;
    }
    let rect = Rect::new(area.x, y, area.width, 1);
    let mut label = super::super::sidebar_model::StackStr::<40>::new();
    let _ = std::fmt::Write::write_fmt(
        &mut label,
        format_args!(
            "{}: {}",
            toggle.label,
            if toggle.enabled { "on" } else { "off" }
        ),
    );
    draw_choice(
        buffer,
        rect,
        label.as_str(),
        selected == toggle.row,
        false,
        palette,
    );
    hits.push((rect, toggle.row));
    if let Some(about) = toggle.about.filter(|_| y + 1 < area.bottom()) {
        put_text(
            buffer,
            area.x + 3,
            y + 1,
            area.width.saturating_sub(3),
            about,
            Style::default().fg(palette.overlay1).bg(palette.panel_bg),
        );
    }
}

/// The sound section: on/off and one row per sound, or an open picker
/// (scrolled like the theme list, the configured sound checked).
fn render_sound_section(
    buffer: &mut Buffer,
    area: Rect,
    settings: &ClientSettingsOverlay,
    config: &ClientShellConfig,
    palette: &Palette,
    hits: &mut Vec<(Rect, usize)>,
) {
    use super::super::settings_sounds::{SoundTarget, ON_OFF_ROWS};
    let title = Style::default()
        .fg(palette.text)
        .bg(palette.panel_bg)
        .add_modifier(Modifier::BOLD);
    let dim = Style::default().fg(palette.overlay1).bg(palette.panel_bg);
    if let Some(picker) = settings.sound_picker.as_ref() {
        put_text(
            buffer,
            area.x,
            area.y,
            area.width,
            &format!("{} sound", picker.target.label()),
            title,
        );
        put_text(
            buffer,
            area.x,
            area.y + 1,
            area.width,
            "moving plays the sound; ↵ keeps it, esc goes back",
            dim,
        );
        let list = Rect::new(
            area.x,
            area.y + 3,
            area.width,
            area.height.saturating_sub(3),
        );
        let configured = config.sound_files[SoundTarget::ALL
            .iter()
            .position(|target| *target == picker.target)
            .unwrap_or(0)]
        .clone();
        let visible = usize::from(list.height);
        let scroll = settings.selected.saturating_sub(visible.saturating_sub(1));
        for (row, (index, choice)) in picker
            .choices
            .iter()
            .enumerate()
            .skip(scroll)
            .take(visible)
            .enumerate()
        {
            let rect = Rect::new(list.x, list.y + row as u16, list.width, 1);
            draw_choice(
                buffer,
                rect,
                &choice.label,
                index == settings.selected,
                choice.path == configured,
                palette,
            );
            hits.push((rect, index));
        }
        return;
    }
    put_text(buffer, area.x, area.y, area.width, "sound alerts", title);
    put_text(
        buffer,
        area.x,
        area.y + 1,
        area.width,
        "play sounds when agents change state in background; ↵ on a sound picks it",
        dim,
    );
    let rows = ["on".to_string(), "off".to_string()].into_iter().chain(
        SoundTarget::ALL
            .iter()
            .map(|target| config.sound_row_label(*target)),
    );
    for (index, label) in rows.enumerate() {
        let y = area.y + 3 + index as u16 * 2;
        if y >= area.bottom() {
            break;
        }
        let rect = Rect::new(area.x, y, area.width, 1);
        let current = index < ON_OFF_ROWS && (index == 0) == config.sound_enabled;
        draw_choice(
            buffer,
            rect,
            &label,
            index == settings.selected,
            current,
            palette,
        );
        hits.push((rect, index));
    }
}

/// Idle reminder interval: one row per choice, without the gap other choice
/// sections use, so the whole list (and a custom value) fits; the configured
/// value is checked.
fn render_reminders(
    buffer: &mut Buffer,
    area: Rect,
    settings: &ClientSettingsOverlay,
    config: &ClientShellConfig,
    palette: &Palette,
    hits: &mut Vec<(Rect, usize)>,
) {
    let selected = settings.selected;
    let configured = settings.idle_reminder_minutes;
    let daily = config.daily_reminder_minutes;
    if let Some(choices) = settings.daily_time_picker.as_ref() {
        put_text(
            buffer,
            area.x,
            area.y,
            area.width,
            "daily reminder time",
            Style::default()
                .fg(palette.text)
                .bg(palette.panel_bg)
                .add_modifier(Modifier::BOLD),
        );
        put_text(
            buffer,
            area.x,
            area.y + 1,
            area.width,
            "when a tab's daily reminder fires (24-hour); ↵ keeps it, esc goes back",
            Style::default().fg(palette.overlay1).bg(palette.panel_bg),
        );
        let list = Rect::new(
            area.x,
            area.y + 3,
            area.width,
            area.height.saturating_sub(3),
        );
        let visible = usize::from(list.height);
        let scroll = selected.saturating_sub(visible.saturating_sub(1));
        for (row, (index, (label, minutes))) in choices
            .iter()
            .enumerate()
            .skip(scroll)
            .take(visible)
            .enumerate()
        {
            let rect = Rect::new(list.x, list.y + row as u16, list.width, 1);
            draw_choice(
                buffer,
                rect,
                label,
                index == selected,
                *minutes == daily,
                palette,
            );
            hits.push((rect, index));
        }
        return;
    }
    put_text(
        buffer,
        area.x,
        area.y,
        area.width,
        "idle reminders",
        Style::default()
            .fg(palette.text)
            .bg(palette.panel_bg)
            .add_modifier(Modifier::BOLD),
    );
    put_text(
        buffer,
        area.x,
        area.y + 1,
        area.width,
        "how often to remind about an important tab whose agent waits unseen",
        Style::default().fg(palette.overlay1).bg(palette.panel_bg),
    );
    for (index, (label, minutes)) in super::super::idle_reminders::reminder_choices(configured)
        .iter()
        .enumerate()
    {
        let y = area.y + 3 + index as u16;
        if y >= area.bottom() {
            break;
        }
        let rect = Rect::new(area.x, y, area.width, 1);
        draw_choice(
            buffer,
            rect,
            label,
            index == selected,
            *minutes == configured,
            palette,
        );
        hits.push((rect, index));
    }
    // The daily time, one blank row below the choices.
    let row = super::super::idle_reminders::reminder_choices(configured).len();
    let y = area.y + 4 + row as u16;
    if y < area.bottom() {
        let rect = Rect::new(area.x, y, area.width, 1);
        draw_choice(
            buffer,
            rect,
            &super::super::settings_daily_time::daily_time_row_label(daily),
            row == selected,
            false,
            palette,
        );
        hits.push((rect, row));
    }
}

/// The transcript backup store: one label/value row per fact.
fn render_backups(
    buffer: &mut Buffer,
    area: Rect,
    settings: &ClientSettingsOverlay,
    palette: &Palette,
) {
    put_text(
        buffer,
        area.x,
        area.y,
        area.width,
        "transcript backups",
        Style::default()
            .fg(palette.text)
            .bg(palette.panel_bg)
            .add_modifier(Modifier::BOLD),
    );
    put_text(
        buffer,
        area.x,
        area.y + 1,
        area.width,
        "copies of the native transcripts behind open and suspended agents",
        Style::default().fg(palette.overlay1).bg(palette.panel_bg),
    );
    let dim = Style::default().fg(palette.overlay1).bg(palette.panel_bg);
    let Some(store) = settings.transcripts.as_ref() else {
        let message = if settings.loading_transcripts {
            " loading backup status…"
        } else {
            " backup status unavailable"
        };
        put_text(buffer, area.x, area.y + 3, area.width, message, dim);
        return;
    };

    let schedule = if !store.enabled {
        "off (session.backup_agent_transcripts)".to_string()
    } else if let Some(next) = store.next_pass_in_ms {
        let elapsed = u64::try_from(store.received_at.elapsed().as_millis()).unwrap_or(u64::MAX);
        format!(
            "on · next pass in {}",
            format_duration_ms(next.saturating_sub(elapsed))
        )
    } else {
        "on".to_string()
    };
    let sessions = match store.native_missing {
        0 => store.sessions.to_string(),
        1 => format!("{} (1 whose native transcript is gone)", store.sessions),
        missing => format!(
            "{} ({missing} whose native transcripts are gone)",
            store.sessions
        ),
    };
    let size = format!(
        "{} on disk · {} of transcripts",
        format_bytes(store.disk_bytes),
        format_bytes(store.transcript_bytes)
    );
    let (last_pass, last_pass_counts) = match store.last_pass.as_ref() {
        Some(pass) => (
            format!(
                "{} · took {}",
                format_age(pass.finished_unix),
                format_duration_ms(pass.duration_ms)
            ),
            format!(
                "{} copied, {} unchanged, {} skipped, {} failed",
                pass.updated, pass.unchanged, pass.skipped, pass.failed
            ),
        ),
        None => ("none since the server started".to_string(), String::new()),
    };
    let rows = [
        ("backups", schedule),
        ("sessions", sessions),
        ("size", size),
        ("last pass", last_pass),
        ("", last_pass_counts),
        ("store", store.store_dir.clone()),
    ];
    const LABEL_WIDTH: u16 = 12;
    let value_width = area.width.saturating_sub(LABEL_WIDTH);
    for (index, (label, value)) in rows.iter().enumerate() {
        let y = area.y + 3 + index as u16;
        if y >= area.bottom() {
            break;
        }
        put_text(
            buffer,
            area.x,
            y,
            LABEL_WIDTH.min(area.width),
            &format!(" {label}"),
            Style::default().fg(palette.subtext0).bg(palette.panel_bg),
        );
        let value = if *label == "store" {
            fit_tail(value, value_width as usize)
        } else {
            value.clone()
        };
        put_text(
            buffer,
            area.x + LABEL_WIDTH,
            y,
            value_width,
            &value,
            Style::default().fg(palette.text).bg(palette.panel_bg),
        );
    }
}

/// Keep the end of a path when it does not fit, since the tail is the part
/// that tells the store apart.
fn fit_tail(text: &str, width: usize) -> String {
    let length = text.chars().count();
    if width == 0 || length <= width {
        return text.to_string();
    }
    let keep = width.saturating_sub(1);
    let tail: String = text.chars().skip(length - keep).collect();
    format!("…{tail}")
}

fn format_bytes(bytes: u64) -> String {
    const UNITS: [&str; 5] = ["B", "KB", "MB", "GB", "TB"];
    let mut value = bytes as f64;
    let mut unit = 0;
    while value >= 1024.0 && unit < UNITS.len() - 1 {
        value /= 1024.0;
        unit += 1;
    }
    if unit == 0 {
        format!("{bytes} B")
    } else {
        format!("{value:.1} {}", UNITS[unit])
    }
}

fn format_duration_ms(ms: u64) -> String {
    match ms {
        0..=999 => format!("{ms} ms"),
        1_000..=59_999 => format!("{}s", ms / 1_000),
        60_000..=3_599_999 => format!("{}m {}s", ms / 60_000, (ms % 60_000) / 1_000),
        _ => format!("{}h {}m", ms / 3_600_000, (ms % 3_600_000) / 60_000),
    }
}

/// How long ago a Unix timestamp was, by this client's clock.
fn format_age(finished_unix: u64) -> String {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|age| age.as_secs())
        .unwrap_or(0);
    let seconds = now.saturating_sub(finished_unix);
    match seconds {
        0..=4 => "just now".to_string(),
        5..=59 => format!("{seconds}s ago"),
        60..=3_599 => format!("{}m ago", seconds / 60),
        _ => format!("{}h {}m ago", seconds / 3_600, (seconds % 3_600) / 60),
    }
}

fn render_integrations(
    buffer: &mut Buffer,
    area: Rect,
    settings: &ClientSettingsOverlay,
    palette: &Palette,
) {
    put_text(
        buffer,
        area.x,
        area.y,
        area.width,
        "agent integrations",
        Style::default()
            .fg(palette.text)
            .bg(palette.panel_bg)
            .add_modifier(Modifier::BOLD),
    );
    put_text(
        buffer,
        area.x,
        area.y + 1,
        area.width,
        "enable session restore and, where supported, direct status updates",
        Style::default().fg(palette.overlay1).bg(palette.panel_bg),
    );
    if settings.loading_integrations {
        put_text(
            buffer,
            area.x,
            area.y + 3,
            area.width,
            " loading integrations…",
            Style::default().fg(palette.overlay1).bg(palette.panel_bg),
        );
        return;
    }
    if settings.integrations.is_empty() {
        put_text(
            buffer,
            area.x,
            area.y + 3,
            area.width,
            " no integration targets available",
            Style::default().fg(palette.overlay1).bg(palette.panel_bg),
        );
        return;
    }
    for (index, integration) in settings.integrations.iter().enumerate() {
        let y = area.y + 3 + index as u16;
        if y >= area.bottom() {
            break;
        }
        let (marker, color, status) = match integration.state {
            crate::api::schema::IntegrationState::Current => ("✓", palette.green, "installed"),
            crate::api::schema::IntegrationState::Outdated => {
                ("↻", palette.yellow, "update available")
            }
            crate::api::schema::IntegrationState::NotInstalled if integration.available => {
                ("+", palette.accent, "available")
            }
            crate::api::schema::IntegrationState::NotInstalled => {
                ("–", palette.overlay0, "not found")
            }
        };
        put_text(
            buffer,
            area.x,
            y,
            3,
            &format!(" {marker}"),
            Style::default().fg(color).bg(palette.panel_bg),
        );
        put_text(
            buffer,
            area.x + 3,
            y,
            11.min(area.width.saturating_sub(3)),
            &format!("{:<9}", integration.label),
            Style::default().fg(palette.subtext0).bg(palette.panel_bg),
        );
        put_text(
            buffer,
            area.x + 14,
            y,
            area.width.saturating_sub(14),
            status,
            Style::default().fg(palette.overlay1).bg(palette.panel_bg),
        );
    }
    let message_y = area
        .y
        .saturating_add(4)
        .saturating_add(settings.integrations.len() as u16);
    for (offset, message) in settings.integration_messages.iter().take(6).enumerate() {
        let y = message_y.saturating_add(offset as u16);
        if y >= area.bottom() {
            break;
        }
        put_text(
            buffer,
            area.x,
            y,
            area.width,
            &format!(" {message}"),
            Style::default().fg(palette.overlay1).bg(palette.panel_bg),
        );
    }
    if settings.installing_integrations && message_y < area.bottom() {
        put_text(
            buffer,
            area.x,
            message_y,
            area.width,
            " installing…",
            Style::default().fg(palette.overlay1).bg(palette.panel_bg),
        );
    }
}

#[cfg(test)]
mod tests {
    use super::{fit_tail, format_bytes, format_duration_ms};

    #[test]
    fn backup_size_and_duration_formats() {
        assert_eq!(format_bytes(0), "0 B");
        assert_eq!(format_bytes(1023), "1023 B");
        assert_eq!(format_bytes(1536), "1.5 KB");
        assert_eq!(format_bytes(532_984_110), "508.3 MB");
        assert_eq!(format_bytes(3_221_225_472), "3.0 GB");
        assert_eq!(format_duration_ms(145), "145 ms");
        assert_eq!(format_duration_ms(12_000), "12s");
        assert_eq!(format_duration_ms(150_000), "2m 30s");
        assert_eq!(format_duration_ms(3_660_000), "1h 1m");
    }

    #[test]
    fn store_path_keeps_its_tail_when_narrow() {
        assert_eq!(fit_tail("/a/b/c", 10), "/a/b/c");
        assert_eq!(
            fit_tail("/home/me/.config/herdr/agent-transcripts", 12),
            "…transcripts"
        );
        assert_eq!(fit_tail("/a/b/c", 0), "/a/b/c");
    }
}
