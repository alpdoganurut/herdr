//! Fork (suspended history): the suspended pane's transcript view in the
//! tabs layout (src/client/shell/suspended_history.rs).

use super::*;
use crate::api::schema::agent_history::{
    AgentHistoryEntry, AgentHistoryInfo, AgentHistoryRole, AgentHistoryTool, AgentHistoryToolKind,
};
use crate::api::schema::{Method, ResponseResult};
use crate::config::{Config, SidebarLayoutConfig};
use crossterm::event::{KeyCode, KeyModifiers, MouseButton, MouseEventKind};

const NOW: u64 = 1_795_860_000_000;
const HOUR: u64 = 3_600_000;

fn tabs_config() -> Config {
    let mut config = Config::default();
    config.ui.sidebar_layout = SidebarLayoutConfig::Tabs;
    config.ui.sidebar_active_agents = false;
    config
}

fn parked_agent() -> ClientShellAgent {
    ClientShellAgent {
        pane_id: "pane_1".into(),
        workspace_id: "ws_1".into(),
        tab_id: "tab_1".into(),
        name: Some("reviewer".into()),
        display_agent: Some("claude".into()),
        agent: Some("claude".into()),
        title: None,
        terminal_title: None,
        terminal_title_stripped: None,
        agent_status: AgentStatus::Suspended,
        state_change_seq: 4,
        state_labels: Vec::new(),
        tokens: Vec::new(),
        focused: true,
        subagents: 0,
    }
}

fn tall_surface() -> PaneSurfaceFrame {
    sized_surface(70, 22)
}

fn sized_surface(width: u16, height: u16) -> PaneSurfaceFrame {
    let mut frame = surface();
    let lines = vec![
        format!("{:<width$}", "SHELL SCROLLBACK", width = usize::from(width));
        usize::from(height)
    ];
    frame.frame = FrameData::from_ratatui_buffer_with_hyperlinks(
        &ratatui::buffer::Buffer::with_lines(lines),
        Some(crate::protocol::CursorState {
            x: 3,
            y: 5,
            visible: true,
            shape: 2,
        }),
        &[],
    );
    let rect = SurfaceRect {
        x: 0,
        y: 0,
        width,
        height,
    };
    frame.panes[0].rect = rect;
    frame.panes[0].inner_rect = rect;
    frame
}

fn parked_state(config: Config) -> ClientShellState {
    let mut projected = snapshot();
    projected.agents = vec![parked_agent()];
    let mut state = ClientShellState::new(ClientShellConfig::from_config(&config));
    state.set_snapshot(Box::new(projected));
    state.set_pane_surface(tall_surface());
    state.compose(110, 30).expect("composed frame");
    state
}

fn text(role: AgentHistoryRole, text: &str, hours_ago: u64) -> AgentHistoryEntry {
    AgentHistoryEntry {
        role,
        text: text.into(),
        text_truncated: false,
        at_unix_ms: Some(NOW - hours_ago * HOUR),
        tools: Vec::new(),
    }
}

fn history(entries: Vec<AgentHistoryEntry>) -> AgentHistoryInfo {
    AgentHistoryInfo {
        pane_id: "pane_1".into(),
        agent: "claude".into(),
        session_id: "7f3a9c10-1111-4111-8111-111111111111".into(),
        suspended: true,
        suspended_since_unix_ms: Some(NOW - 2 * HOUR),
        transcript_modified_unix_ms: Some(NOW - 2 * HOUR),
        server_now_unix_ms: NOW,
        entries,
        more_before: false,
        from_backup: false,
    }
}

fn short_history() -> AgentHistoryInfo {
    let mut reply = text(
        AgentHistoryRole::Assistant,
        "Yes, reading the transcript tail.",
        3,
    );
    reply.tools = vec![AgentHistoryTool {
        name: "Bash".into(),
        kind: AgentHistoryToolKind::Run,
        detail: Some("cargo test -p herdr suspended_pane".into()),
        added: None,
        removed: None,
        result: Some("12 passed".into()),
        failed: Some(false),
    }];
    history(vec![
        text(
            AgentHistoryRole::User,
            "can the tab show its last messages?",
            3,
        ),
        reply,
    ])
}

/// The `agent.history` requests among `outcome`'s actions.
fn history_requests(outcome: &ClientShellInput) -> Vec<String> {
    outcome
        .actions
        .iter()
        .filter_map(|action| match action {
            ClientShellAction::Endpoint { request, .. } => match &request.method {
                Method::AgentHistory(_) => Some(request.id.clone()),
                _ => None,
            },
            _ => None,
        })
        .collect()
}

fn activations(outcome: &ClientShellInput) -> Vec<String> {
    outcome
        .actions
        .iter()
        .filter_map(|action| match action {
            ClientShellAction::Endpoint { request, .. } => match &request.method {
                Method::AgentActivate(params) => Some(params.target.clone()),
                _ => None,
            },
            _ => None,
        })
        .collect()
}

/// Tick, answer the read with `reply`, compose; the pane's text.
fn load(state: &mut ClientShellState, reply: Result<ResponseResult, ClientShellEndpointError>) {
    let mut outcome = ClientShellInput::default();
    state.tick_suspended_history(std::time::Instant::now(), &mut outcome);
    let requests = history_requests(&outcome);
    let [request_id] = &requests[..] else {
        panic!("one agent.history, got {requests:?}");
    };
    let (repaint, _) = state.handle_endpoint_result("boot-1", request_id, reply);
    assert!(repaint);
}

fn pane_text(state: &mut ClientShellState) -> String {
    let frame = state.compose(110, 30).expect("composed frame");
    let rect = state.hits.panes[0].inner_rect;
    (rect.y..rect.bottom())
        .map(|y| {
            (rect.x..rect.right())
                .map(|x| frame.cells[(y * frame.width + x) as usize].symbol.as_str())
                .collect::<String>()
        })
        .collect::<Vec<_>>()
        .join("\n")
}

fn press(state: &mut ClientShellState, column: u16, row: u16) -> ClientShellInput {
    state.handle_raw_events(vec![crate::raw_input::RawInputEvent::Mouse(MouseEvent {
        kind: MouseEventKind::Down(MouseButton::Left),
        column,
        row,
        modifiers: KeyModifiers::empty(),
    })])
}

fn key(state: &mut ClientShellState, code: KeyCode) -> ClientShellInput {
    state.handle_raw_events(vec![crate::raw_input::RawInputEvent::Key(
        crate::input::TerminalKey::new(code, KeyModifiers::empty()),
    )])
}

fn activate_hit(state: &ClientShellState) -> Rect {
    state
        .suspended_history_hits()
        .into_iter()
        .find(|hit| hit.action == super::super::suspended_history::HistoryHitAction::Activate)
        .map(|hit| hit.rect)
        .expect("an Activate button")
}

#[test]
fn fork_smoke_a_shown_suspended_pane_reads_its_history_once_and_paints_it() {
    let mut state = parked_state(tabs_config());
    load(
        &mut state,
        Ok(ResponseResult::AgentHistory {
            history: short_history(),
        }),
    );
    let text = pane_text(&mut state);
    assert!(!text.contains("SHELL SCROLLBACK"), "{text}");
    for expected in [
        "┆  you",
        "3h ago",
        "    can the tab show its last messages?",
        "┆  claude",
        "⚙ Bash   cargo test -p herdr suspended_pane",
        "✓ 12 passed",
        "── agent exited 2h ago · claude session 7f3a9c10 ──",
        "◌ suspended · read-only",
        "❯ agent exited 2h ago — Activate to continue",
        "▸ Activate",
        "wheel · ↑↓ · PgUp PgDn · Home oldest · End newest",
        "2 of 2 · newest",
    ] {
        assert!(text.contains(expected), "missing {expected:?} in\n{text}");
    }
    // Cached: the next tick asks nothing.
    let mut outcome = ClientShellInput::default();
    state.tick_suspended_history(std::time::Instant::now(), &mut outcome);
    assert!(history_requests(&outcome).is_empty());
    assert!(state.compose(110, 30).unwrap().cursor.is_none());
}

#[test]
fn fork_smoke_activate_click_activates_and_typing_never_does() {
    let mut state = parked_state(tabs_config());
    load(
        &mut state,
        Ok(ResponseResult::AgentHistory {
            history: short_history(),
        }),
    );
    pane_text(&mut state);
    // Typing and Enter reach neither the shell nor the activation.
    for code in [KeyCode::Char('l'), KeyCode::Enter] {
        let outcome = key(&mut state, code);
        assert!(activations(&outcome).is_empty());
        assert!(!outcome
            .requests
            .iter()
            .any(|request| matches!(request, ClientMessage::ClientShellPaneInput { .. })));
    }
    // A click in the transcript only focuses.
    let pane = state.hits.panes[0].inner_rect;
    assert!(activations(&press(&mut state, pane.x + 5, pane.y + 1)).is_empty());
    let button = activate_hit(&state);
    let outcome = press(&mut state, button.x + 1, button.y);
    assert_eq!(activations(&outcome), ["pane_1"]);
}

#[test]
fn scroll_keys_and_the_wheel_move_the_history() {
    let entries = (0..12)
        .map(|index| text(AgentHistoryRole::User, &format!("message {index}"), 1))
        .collect();
    let mut state = parked_state(tabs_config());
    load(
        &mut state,
        Ok(ResponseResult::AgentHistory {
            history: history(entries),
        }),
    );
    let newest = pane_text(&mut state);
    assert!(newest.contains("message 11"), "{newest}");
    assert!(newest.contains("earlier messages"), "{newest}");
    assert!(!newest.contains("message 0\n"), "{newest}");
    key(&mut state, KeyCode::Home);
    assert!(state.suspended_history_scroll("pane_1").unwrap() > 0);
    let oldest = pane_text(&mut state);
    assert!(oldest.contains("message 0"), "{oldest}");
    assert!(!oldest.contains("· newest"), "{oldest}");
    key(&mut state, KeyCode::End);
    assert_eq!(state.suspended_history_scroll("pane_1"), Some(0));
    key(&mut state, KeyCode::Up);
    assert_eq!(state.suspended_history_scroll("pane_1"), Some(1));
    key(&mut state, KeyCode::Down);
    assert_eq!(state.suspended_history_scroll("pane_1"), Some(0));
    let pane = state.hits.panes[0].inner_rect;
    let outcome =
        state.handle_raw_events(vec![crate::raw_input::RawInputEvent::Mouse(MouseEvent {
            kind: MouseEventKind::ScrollUp,
            column: pane.x + 4,
            row: pane.y + 3,
            modifiers: KeyModifiers::empty(),
        })]);
    assert!(state.suspended_history_scroll("pane_1").unwrap() > 0);
    assert!(!outcome
        .requests
        .iter()
        .any(|request| matches!(request, ClientMessage::ClientShellPaneInput { .. })));
}

#[test]
fn long_messages_fold_and_a_click_expands_them() {
    let long = (1..=7)
        .map(|line| format!("line {line}"))
        .collect::<Vec<_>>()
        .join("\n");
    let mut state = parked_state(tabs_config());
    load(
        &mut state,
        Ok(ResponseResult::AgentHistory {
            history: history(vec![text(AgentHistoryRole::Assistant, &long, 1)]),
        }),
    );
    let folded = pane_text(&mut state);
    assert!(folded.contains("line 3"), "{folded}");
    assert!(!folded.contains("line 4"), "{folded}");
    assert!(folded.contains("… 4 more lines  ▸ expand"), "{folded}");
    let toggle = state
        .suspended_history_hits()
        .into_iter()
        .find(|hit| {
            matches!(
                hit.action,
                super::super::suspended_history::HistoryHitAction::Toggle(0)
            )
        })
        .expect("a toggle");
    press(&mut state, toggle.rect.x + 1, toggle.rect.y);
    let open = pane_text(&mut state);
    assert!(open.contains("line 7"), "{open}");
    assert!(open.contains("▴ collapse"), "{open}");
}

#[test]
fn without_a_history_the_card_says_why_and_keeps_the_button() {
    let mut state = parked_state(tabs_config());
    load(
        &mut state,
        Err(ClientShellEndpointError {
            code: Some("no_session".into()),
            message: "no history: herdr has no session id for the agent in pane_1".into(),
        }),
    );
    let text = pane_text(&mut state);
    assert!(text.contains("◌ suspended"), "{text}");
    assert!(text.contains("reviewer"), "{text}");
    assert!(
        text.contains("no history: herdr has no session id for this agent"),
        "{text}"
    );
    assert!(text.contains("▸ Activate"), "{text}");
    assert!(state.visible_endpoint_notice.is_none(), "never a notice");
    let button = activate_hit(&state);
    assert_eq!(
        activations(&press(&mut state, button.x + 1, button.y)),
        ["pane_1"]
    );
}

fn tick(state: &mut ClientShellState, after_secs: u64) -> Vec<String> {
    let mut outcome = ClientShellInput::default();
    state.tick_suspended_history(
        std::time::Instant::now() + std::time::Duration::from_secs(after_secs),
        &mut outcome,
    );
    history_requests(&outcome)
}

fn bump_seq(state: &mut ClientShellState) {
    let mut snapshot = state.snapshot.as_deref().unwrap().clone();
    snapshot.agents[0].state_change_seq += 1;
    state.set_snapshot(Box::new(snapshot));
}

fn refused(code: &str) -> Result<ResponseResult, ClientShellEndpointError> {
    Err(ClientShellEndpointError {
        code: Some(code.into()),
        message: format!("{code} message"),
    })
}

#[test]
fn permanent_refusals_ask_again_only_for_a_new_agent_state() {
    for code in ["no_session", "history_unsupported"] {
        let mut state = parked_state(tabs_config());
        load(&mut state, refused(code));
        assert!(tick(&mut state, 0).is_empty());
        assert!(
            tick(&mut state, 3_600).is_empty(),
            "{code}: never on a timer"
        );
        bump_seq(&mut state);
        assert_eq!(tick(&mut state, 0).len(), 1, "{code}: a new state asks");
    }
}

#[test]
fn a_missing_transcript_is_asked_again_after_a_while() {
    let mut state = parked_state(tabs_config());
    load(&mut state, refused("transcript_not_found"));
    assert!(tick(&mut state, 0).is_empty());
    assert!(tick(&mut state, 30).is_empty());
    assert_eq!(tick(&mut state, 61).len(), 1);
}

#[test]
fn a_read_waits_for_a_command_already_on_the_wire() {
    let mut state = parked_state(tabs_config());
    pane_text(&mut state);
    // The user's click is in flight: the read waits.
    let button = activate_hit(&state);
    assert_eq!(
        activations(&press(&mut state, button.x + 1, button.y)),
        ["pane_1"]
    );
    assert!(tick(&mut state, 0).is_empty());
    state.pending_requests.clear();
    assert_eq!(tick(&mut state, 0).len(), 1);
}

#[test]
fn a_cancelled_read_is_asked_again_at_the_next_tick() {
    let mut state = parked_state(tabs_config());
    let requests = tick(&mut state, 0);
    state.handle_endpoint_result("boot-1", &requests[0], refused("endpoint_cancelled"));
    assert_eq!(tick(&mut state, 0).len(), 1);
}

#[test]
fn a_failed_refresh_keeps_the_history_and_retries_later() {
    let mut state = parked_state(tabs_config());
    load(
        &mut state,
        Ok(ResponseResult::AgentHistory {
            history: short_history(),
        }),
    );
    bump_seq(&mut state);
    let requests = tick(&mut state, 0);
    assert_eq!(requests.len(), 1, "a new state refreshes");
    assert!(
        tick(&mut state, 1).is_empty(),
        "not every tick while it runs"
    );
    state.handle_endpoint_result("boot-1", &requests[0], refused("transcript_not_found"));
    assert!(
        pane_text(&mut state).contains("can the tab show its last messages?"),
        "the history stays"
    );
    assert!(tick(&mut state, 30).is_empty(), "backs off");
    let retry = tick(&mut state, 61);
    assert_eq!(retry.len(), 1, "then asks again");
    state.handle_endpoint_result(
        "boot-1",
        &retry[0],
        Ok(ResponseResult::AgentHistory {
            history: short_history(),
        }),
    );
    assert!(tick(&mut state, 3_600).is_empty(), "current now");
}

#[test]
fn a_refresh_with_other_messages_drops_folds_and_scroll() {
    let long = (1..=7)
        .map(|line| format!("line {line}"))
        .collect::<Vec<_>>()
        .join("\n");
    let many = |count: usize| {
        let mut entries: Vec<_> = (0..count)
            .map(|index| text(AgentHistoryRole::User, &format!("m{index}"), 1))
            .collect();
        entries.push(text(AgentHistoryRole::Assistant, &long, 1));
        history(entries)
    };
    let mut state = parked_state(tabs_config());
    load(
        &mut state,
        Ok(ResponseResult::AgentHistory { history: many(8) }),
    );
    pane_text(&mut state);
    let toggle = state
        .suspended_history_hits()
        .into_iter()
        .find(|hit| {
            matches!(
                hit.action,
                super::super::suspended_history::HistoryHitAction::Toggle(_)
            )
        })
        .expect("a toggle");
    press(&mut state, toggle.rect.x + 1, toggle.rect.y);
    key(&mut state, KeyCode::Up);
    assert!(pane_text(&mut state).contains("▴ collapse"));
    // The click's pane.focus was answered.
    state.pending_requests.clear();
    bump_seq(&mut state);
    let requests = tick(&mut state, 0);
    state.handle_endpoint_result(
        "boot-1",
        &requests[0],
        Ok(ResponseResult::AgentHistory { history: many(9) }),
    );
    assert_eq!(state.suspended_history_scroll("pane_1"), Some(0));
    assert!(!pane_text(&mut state).contains("▴ collapse"), "folds reset");
}

#[test]
fn a_reply_for_a_view_that_is_gone_is_ignored() {
    let mut state = parked_state(tabs_config());
    let requests = tick(&mut state, 0);
    // The agent was activated meanwhile: the view goes.
    let mut snapshot = state.snapshot.as_deref().unwrap().clone();
    snapshot.agents[0].agent_status = AgentStatus::Idle;
    state.set_snapshot(Box::new(snapshot));
    assert!(tick(&mut state, 0).is_empty());
    let (repaint, _) = state.handle_endpoint_result(
        "boot-1",
        &requests[0],
        Ok(ResponseResult::AgentHistory {
            history: short_history(),
        }),
    );
    assert!(!repaint);
    assert_eq!(state.suspended_history_scroll("pane_1"), None);
}

#[test]
fn a_missing_transcript_shows_the_servers_reason() {
    let mut state = parked_state(tabs_config());
    load(
        &mut state,
        Err(ClientShellEndpointError {
            code: Some("transcript_not_found".into()),
            message: "no transcript found for claude session 7f3a9c10".into(),
        }),
    );
    let text = pane_text(&mut state);
    assert!(
        text.contains("no transcript found for claude session 7f3a9c10"),
        "{text}"
    );
}

#[test]
fn a_waking_agent_shows_the_lock_and_no_button() {
    let mut state = parked_state(tabs_config());
    load(
        &mut state,
        Ok(ResponseResult::AgentHistory {
            history: short_history(),
        }),
    );
    state.receive_agent_times(
        &ClientEndpointId::Local,
        crate::server::headless::agent_times::AgentTimesPayload {
            boot_id: "boot-1".into(),
            revision: 1,
            server_now_unix_ms: 10,
            panes: vec![crate::app::agent_times::AgentTimePane {
                pane_id: "pane_1".into(),
                state_change_seq: 4,
                since_unix_ms: 1,
                resuming: Some("wake".into()),
                ..Default::default()
            }],
        },
    );
    let text = pane_text(&mut state);
    assert!(text.contains("↻ waking"), "{text}");
    assert!(text.contains("input locked until ready"), "{text}");
    assert!(!text.contains("▸ Activate"), "{text}");
    assert!(
        text.contains("can the tab show its last messages?"),
        "{text}"
    );
}

#[test]
fn the_spaces_layout_never_asks() {
    let mut config = tabs_config();
    config.ui.sidebar_layout = SidebarLayoutConfig::Spaces;
    let mut state = parked_state(config);
    let mut outcome = ClientShellInput::default();
    state.tick_suspended_history(std::time::Instant::now(), &mut outcome);
    assert!(history_requests(&outcome).is_empty());
}

#[test]
fn a_narrow_pane_keeps_the_short_box_and_hints() {
    let mut projected = snapshot();
    projected.agents = vec![parked_agent()];
    let mut state = ClientShellState::new(ClientShellConfig::from_config(&tabs_config()));
    state.set_snapshot(Box::new(projected));
    state.set_pane_surface(sized_surface(44, 16));
    state.compose(110, 30).expect("composed frame");
    load(
        &mut state,
        Ok(ResponseResult::AgentHistory {
            history: short_history(),
        }),
    );
    let text = pane_text(&mut state);
    assert!(text.contains("◌ suspended"), "{text}");
    assert!(!text.contains("read-only"), "{text}");
    assert!(text.contains("▸ Activate"), "{text}");
    assert!(text.contains("↑↓ wheel"), "{text}");
    assert!(text.contains("2 of 2"), "{text}");
}

#[test]
fn without_a_suspend_time_the_view_says_last_active() {
    let mut state = parked_state(tabs_config());
    let mut reply = short_history();
    reply.suspended_since_unix_ms = None;
    load(
        &mut state,
        Ok(ResponseResult::AgentHistory { history: reply }),
    );
    let text = pane_text(&mut state);
    assert!(text.contains("❯ last active 2h ago"), "{text}");
    assert!(
        text.contains("── last active 2h ago · claude session"),
        "{text}"
    );
    assert!(!text.contains("exited"), "{text}");
}
