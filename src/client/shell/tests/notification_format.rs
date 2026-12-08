//! Agent notification text in the `tabs` sidebar layout
//! (`notification_format.rs`): "<tab> finished", body "<agent> · <directory>",
//! or "<group> · <role>" for a tab in a group.

use super::*;
use crate::config::{Config, SidebarLayoutConfig};

fn agent(pane_id: &str, tab_id: &str, status: AgentStatus) -> ClientShellAgent {
    ClientShellAgent {
        pane_id: pane_id.into(),
        workspace_id: "ws_1".into(),
        tab_id: tab_id.into(),
        name: None,
        display_agent: Some("claude".into()),
        agent: Some("claude".into()),
        title: None,
        terminal_title: None,
        terminal_title_stripped: None,
        agent_status: status,
        state_change_seq: 2,
        state_labels: Vec::new(),
        tokens: Vec::new(),
        focused: false,
        subagents: 0,
    }
}

/// tab_1 focused; tab_2 "level plan" in the background, its pane_2 in
/// /home/me/leap-bi-4 hosting a blocked claude.
fn background_snapshot() -> ClientShellSnapshot {
    let mut snapshot = snapshot();
    snapshot.workspaces[0].label = "leap-bi-4".into();
    let mut tab = snapshot.tabs[0].clone();
    tab.tab_id = "tab_2".into();
    tab.label = "level plan".into();
    tab.focused = false;
    tab.agent_status = AgentStatus::Blocked;
    snapshot.tabs.push(tab);
    let mut pane = snapshot.panes[0].clone();
    pane.pane_id = "pane_2".into();
    pane.tab_id = "tab_2".into();
    pane.cwd = Some("/home/me/leap-bi-4".into());
    pane.focused = false;
    snapshot.panes.push(pane);
    snapshot.agents = vec![agent("pane_2", "tab_2", AgentStatus::Blocked)];
    snapshot
}

fn state(layout: SidebarLayoutConfig, delivery: crate::config::ToastDelivery) -> ClientShellState {
    let mut config = Config::default();
    config.ui.sidebar_layout = layout;
    let mut config = ClientShellConfig::from_config(&config);
    config.toast_delivery = delivery;
    config.toast_delay_seconds = 0;
    let mut state = ClientShellState::new(config);
    state.set_snapshot(Box::new(background_snapshot()));
    state
}

fn server_event(pane_id: Option<&str>, tab_id: Option<&str>) -> SemanticNotification {
    SemanticNotification {
        kind: SemanticNotificationKind::NeedsAttention,
        title: "claude needs attention".into(),
        body: Some("leap-bi-4 · 1 · level plan".into()),
        sound: None,
        agent: Some("claude".into()),
        workspace_id: Some("ws_1".into()),
        tab_id: tab_id.map(str::to_owned),
        pane_id: pane_id.map(str::to_owned),
        position: None,
    }
}

fn delivered(
    state: &mut ClientShellState,
    event: SemanticNotification,
) -> (String, Option<String>) {
    state.receive_notification(&ClientEndpointId::Local, event, std::time::Instant::now());
    let card = state.visible_notifications.back().expect("card");
    (card.event.title.clone(), card.event.body.clone())
}

#[test]
fn tabs_layout_names_the_tab_then_agent_and_directory() {
    let mut state = state(
        SidebarLayoutConfig::Tabs,
        crate::config::ToastDelivery::Herdr,
    );
    assert_eq!(
        delivered(&mut state, server_event(Some("pane_2"), Some("tab_2"))),
        (
            "level plan needs attention".to_string(),
            Some("claude · leap-bi-4".to_string())
        )
    );

    // The pane alone resolves the tab too (no workspace id either, or the
    // focused space would suppress the card).
    let mut state = self::state(
        SidebarLayoutConfig::Tabs,
        crate::config::ToastDelivery::Herdr,
    );
    let mut event = server_event(Some("pane_2"), None);
    event.workspace_id = None;
    assert_eq!(delivered(&mut state, event).0, "level plan needs attention");
}

#[test]
fn tab_it_cannot_resolve_keeps_the_server_text() {
    let mut state = state(
        SidebarLayoutConfig::Tabs,
        crate::config::ToastDelivery::Herdr,
    );
    let mut event = server_event(Some("pane_2"), Some("tab_gone"));
    event.pane_id = Some("pane_2".into());
    assert_eq!(
        delivered(&mut state, event),
        (
            "claude needs attention".to_string(),
            Some("leap-bi-4 · 1 · level plan".to_string())
        )
    );
}

#[test]
fn spaces_layout_keeps_the_server_text() {
    let mut state = state(
        SidebarLayoutConfig::Spaces,
        crate::config::ToastDelivery::Herdr,
    );
    assert_eq!(
        delivered(&mut state, server_event(Some("pane_2"), Some("tab_2"))),
        (
            "claude needs attention".to_string(),
            Some("leap-bi-4 · 1 · level plan".to_string())
        )
    );
}

#[test]
fn directory_falls_back_to_the_space_label() {
    let mut state = state(
        SidebarLayoutConfig::Tabs,
        crate::config::ToastDelivery::Herdr,
    );
    let mut snapshot = background_snapshot();
    snapshot.workspaces[0].label = "backend".into();
    snapshot.panes[1].cwd = None;
    state.set_snapshot(Box::new(snapshot));
    assert_eq!(
        delivered(&mut state, server_event(Some("pane_2"), Some("tab_2"))).1,
        Some("claude · backend".to_string())
    );
}

#[test]
fn terminal_and_system_effects_carry_the_same_text() {
    use crate::config::ToastDelivery;
    for delivery in [ToastDelivery::Terminal, ToastDelivery::System] {
        let mut state = state(SidebarLayoutConfig::Tabs, delivery);
        let (effects, _) = state.receive_notification(
            &ClientEndpointId::Local,
            server_event(Some("pane_2"), Some("tab_2")),
            std::time::Instant::now(),
        );
        let texts = effects
            .iter()
            .filter_map(|effect| match effect {
                ClientShellNotificationEffect::Terminal { title, body }
                | ClientShellNotificationEffect::System { title, body } => {
                    Some((title.clone(), body.clone()))
                }
                ClientShellNotificationEffect::Sound { .. } => None,
            })
            .collect::<Vec<_>>();
        assert_eq!(
            texts,
            [(
                "level plan needs attention".to_string(),
                Some("claude · leap-bi-4".to_string())
            )],
            "{delivery:?}"
        );
    }
}

#[test]
fn mobile_banner_shows_the_rewritten_title() {
    let mut state = state(
        SidebarLayoutConfig::Tabs,
        crate::config::ToastDelivery::Herdr,
    );
    delivered(&mut state, server_event(Some("pane_2"), Some("tab_2")));
    let palette = state.config.palette.clone();
    let area = Rect::new(0, 0, 60, 10);
    let mut buffer = Buffer::empty(area);
    let card = state.visible_notifications.back().expect("card");
    super::super::notifications::render_mobile_notification_banner(
        &mut buffer,
        area,
        card,
        false,
        &palette,
    );
    let text = buffer
        .content
        .iter()
        .map(|cell| cell.symbol())
        .collect::<String>();
    assert!(text.contains("level plan waiting"), "{text}");
    assert!(text.contains("claude · leap-bi-4"), "{text}");
}

/// Fork: `background_snapshot` with tab_2 (and pane_2) moved into a second
/// space, the group "Marla".
fn grouped_snapshot() -> ClientShellSnapshot {
    let mut snapshot = background_snapshot();
    let mut group = snapshot.workspaces[0].clone();
    group.workspace_id = "ws_2".into();
    group.label = "Marla".into();
    group.number = 2;
    group.focused = false;
    snapshot.workspaces.push(group);
    snapshot.tabs[1].workspace_id = "ws_2".into();
    snapshot.panes[1].workspace_id = "ws_2".into();
    snapshot.agents[0].workspace_id = "ws_2".into();
    snapshot
}

fn team(purpose: Option<&str>, role: Option<&str>) -> crate::api::schema::team::TeamInfo {
    crate::api::schema::team::TeamInfo {
        workspace_id: "ws_2".into(),
        workspace_label: "Marla".into(),
        purpose: purpose.map(str::to_owned),
        purpose_by: None,
        created_unix: 0,
        revision: 1,
        members: vec![crate::api::schema::team::TeamMemberInfo {
            pane_id: "pane_2".into(),
            tab_id: Some("tab_2".into()),
            name: None,
            agent: Some("claude".into()),
            role: role.map(str::to_owned),
            status: None,
            status_since_unix: None,
            joined_unix: 0,
        }],
        excluded: Vec::new(),
    }
}

fn teams_state(
    boot_id: &str,
    team: crate::api::schema::team::TeamInfo,
) -> super::super::teams::ClientTeamsState {
    super::super::teams::ClientTeamsState::from_payload(
        crate::server::headless::teams::TeamsPayload {
            boot_id: boot_id.into(),
            revision: 1,
            teams: vec![team],
        },
    )
}

fn grouped_state(team: Option<crate::api::schema::team::TeamInfo>) -> ClientShellState {
    let mut state = state(
        SidebarLayoutConfig::Tabs,
        crate::config::ToastDelivery::Herdr,
    );
    let snapshot = grouped_snapshot();
    let boot_id = snapshot.boot_id.clone();
    state.set_snapshot(Box::new(snapshot));
    if let Some(team) = team {
        state
            .teams
            .insert(ClientEndpointId::Local, teams_state(&boot_id, team));
    }
    state
}

fn grouped_event() -> SemanticNotification {
    let mut event = server_event(Some("pane_2"), Some("tab_2"));
    event.workspace_id = Some("ws_2".into());
    event
}

#[test]
fn fork_smoke_grouped_tab_names_the_group_and_role() {
    let mut state = grouped_state(Some(team(None, Some("lead"))));
    assert_eq!(
        delivered(&mut state, grouped_event()),
        (
            "level plan needs attention".to_string(),
            Some("Marla · lead".to_string())
        )
    );
}

#[test]
fn grouped_tab_without_a_role_names_only_the_group() {
    // A team member without a role.
    let mut state = grouped_state(Some(team(None, None)));
    assert_eq!(
        delivered(&mut state, grouped_event()).1,
        Some("Marla".to_string())
    );
    // A group that is not a team.
    let mut state = grouped_state(None);
    assert_eq!(
        delivered(&mut state, grouped_event()).1,
        Some("Marla".to_string())
    );
}

#[test]
fn grouped_tab_names_the_team_as_agent_cards_do() {
    // The group label names it, as on agent cards; the purpose stays out.
    let mut state = grouped_state(Some(team(Some("ship v3"), Some("lead"))));
    assert_eq!(
        delivered(&mut state, grouped_event()).1,
        Some("Marla · lead".to_string())
    );
}

#[test]
fn teams_of_another_boot_are_ignored() {
    let mut state = grouped_state(None);
    state.teams.insert(
        ClientEndpointId::Local,
        teams_state("old-boot", team(None, Some("lead"))),
    );
    assert_eq!(
        delivered(&mut state, grouped_event()).1,
        Some("Marla".to_string())
    );
}
