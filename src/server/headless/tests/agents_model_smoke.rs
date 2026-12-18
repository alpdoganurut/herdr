//! Fork smoke tests for the agents model (agents v2). FORK.md section 10
//! lists them by name; the names carry `fork_smoke` so the sync gate's
//! `-E 'test(fork_smoke)'` runs them.

use super::*;
use crate::agents_model::turn::EdgeStatus;
use crate::agents_model::InputSource;
use crate::api::schema::agents_model::{
    AgentsActionOutcome, AgentsCloseTabParams, AgentsSendMessageParams, AgentsSetMetaParams,
};
use crate::api::schema::{Method, Request, TeamMakeParams};
use crate::detect::{Agent, AgentState};
use crate::server::headless::teams::{TeamsPayload, TEAMS_KIND};

/// The bucket, and a team group `crew` with an agent tab (`lead`), an agent
/// tab (`fixer`, with a test runtime that records input) and a shell tab.
fn crew_server() -> (
    HeadlessServer,
    tokio::sync::mpsc::Receiver<Bytes>,
    Vec<crate::layout::PaneId>,
) {
    let mut server = test_headless_server();
    let mut crew = crate::workspace::Workspace::test_new("crew");
    crew.test_add_tab(Some("fixer"));
    crew.test_add_tab(Some("shell"));
    let fixer = crew.tabs[1].root_pane;
    let (runtime, input) = crate::terminal::TerminalRuntime::test_with_channel_and_scrollback_bytes(
        80, 24, 0, b"FIXER", 4,
    );
    // An idle agent's free input box (the typing guard fails closed).
    runtime.test_process_pty_bytes(crate::app::typing_guard::TEST_FREE_INPUT_BOX);
    crew.insert_test_runtime(fixer, runtime);
    crew.switch_tab(1);
    server.app.state.workspaces = vec![crate::workspace::Workspace::test_new("bucket"), crew];
    server.app.state.ensure_test_terminals();
    server.app.state.active = Some(1);
    server.app.state.selected = 1;
    server.app.state.mode = crate::app::Mode::Terminal;
    let panes: Vec<_> = (0..3)
        .map(|tab| server.app.state.workspaces[1].tabs[tab].root_pane)
        .collect();
    for pane in &panes[..2] {
        terminal(&mut server, *pane).set_detected_state(Some(Agent::Claude), AgentState::Idle);
    }
    let workspace_id = server.app.state.workspaces[1].id.clone();
    let made = public_api(
        &mut server,
        Method::TeamMake(TeamMakeParams {
            workspace_id,
            purpose: None,
            caller_pane: None,
        }),
    );
    assert_eq!(made["result"]["type"], "team_reply", "{made}");
    (server, input, panes)
}

fn terminal(
    server: &mut HeadlessServer,
    pane: crate::layout::PaneId,
) -> &mut crate::terminal::TerminalState {
    let id = server.app.state.workspaces[1]
        .pane_state(pane)
        .unwrap()
        .attached_terminal_id
        .clone();
    server.app.state.terminals.get_mut(&id).unwrap()
}

fn public(server: &HeadlessServer, pane: crate::layout::PaneId) -> String {
    server.app.public_pane_id(1, pane).unwrap()
}

fn public_api(server: &mut HeadlessServer, method: Method) -> serde_json::Value {
    let (respond_to, response_rx) = std::sync::mpsc::channel();
    server.handle_api_request_with_shutdown_check(crate::api::ApiRequestMessage {
        request: Request {
            id: "agents-model-smoke".into(),
            method,
        },
        respond_to,
        response_write_complete: None,
        peer_pid: None,
    });
    serde_json::from_str(&response_rx.recv().expect("api response")).expect("json response")
}

fn client_api(server: &mut HeadlessServer, client_id: u64, method: Method) -> serde_json::Value {
    let (respond_to, response_rx) = std::sync::mpsc::channel();
    server.handle_client_shell_api_request(
        client_id,
        crate::api::ApiRequestMessage {
            request: Request {
                id: "agents-model-smoke-client".into(),
                method,
            },
            respond_to,
            response_write_complete: None,
            peer_pid: None,
        },
    );
    serde_json::from_str(&response_rx.recv().expect("client response")).expect("json response")
}

fn temp_dir(name: &str) -> std::path::PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "herdr-agents-model-smoke-{name}-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0)
    ));
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

#[tokio::test]
async fn fork_smoke_agents_set_meta_from_a_client_reaches_the_team_push() {
    let (mut server, _input, panes) = crew_server();
    let (control, _render) = connect_test_shell(&mut server, 61, 80, 23);
    server.render_and_stream();
    let _ = delivered_control_messages(&control);
    let fixer = public(&server, panes[1]);
    let result = client_api(
        &mut server,
        61,
        Method::AgentsSetMeta(AgentsSetMetaParams {
            caller_pane: None,
            target: fixer,
            role: Some("fixer".into()),
            note: Some("owns the bug".into()),
        }),
    );
    assert_eq!(result["result"]["meta"]["role"], "fixer", "{result}");
    server.render_and_stream();
    let mut roles = Vec::new();
    for message in delivered_control_messages(&control) {
        if let ServerMessage::EndpointControl { kind, data } = message {
            if kind == TEAMS_KIND {
                let payload = TeamsPayload::decode(&data).unwrap();
                roles.extend(
                    payload.teams[0]
                        .members
                        .iter()
                        .filter_map(|member| member.role.clone()),
                );
            }
        }
    }
    assert_eq!(roles, ["fixer"]);
    shutdown_test_runtimes(&mut server);
}

/// Fork (agent mute): a team member mutes a teammate's tab through the
/// agents path (`agents.set_quiet`, as the herdr_agents agents_mute tool
/// sends it); every client gets the `endpoint.tab-mutes.v1` push naming the
/// tab, the action log names the member, and an outsider is refused.
#[tokio::test]
async fn fork_smoke_agents_mute_of_a_teammate_tab_reaches_the_mutes_push() {
    use crate::api::schema::agents_model::AgentsSetQuietParams;
    use crate::server::headless::tab_mutes::{TabMutesPayload, TAB_MUTES_KIND};
    let (mut server, _input, panes) = crew_server();
    let dir = temp_dir("mute");
    server.app.agents_model.dir = Some(dir.clone());
    let (control, _render) = connect_test_shell(&mut server, 63, 80, 23);
    server.render_and_stream();
    let _ = delivered_control_messages(&control);
    let (lead, fixer) = (public(&server, panes[0]), public(&server, panes[1]));
    let fixer_tab = server.app.public_tab_id(1, 1).unwrap();
    let result = public_api(
        &mut server,
        Method::AgentsSetQuiet(AgentsSetQuietParams {
            caller_pane: Some(lead.clone()),
            target: fixer,
            muted: Some(true),
            dnd: Some(true),
        }),
    );
    assert_eq!(result["result"]["tab"]["muted"], true, "{result}");
    assert_eq!(result["result"]["tab"]["dnd"], true, "{result}");
    server.render_and_stream();
    // The push can land a moment after the pass: read until the channel
    // stays quiet.
    let mut pushed = Vec::new();
    while let Ok(bytes) = control.recv_timeout(std::time::Duration::from_millis(200)) {
        if let ServerMessage::EndpointControl { kind, data } = read_server_message(bytes) {
            if kind == TAB_MUTES_KIND {
                pushed.push(TabMutesPayload::decode(&data).unwrap().tab_ids);
            }
        }
    }
    assert_eq!(pushed, [vec![fixer_tab.clone()]], "one push naming the tab");
    let log = crate::agents_model::actions_log::read_tail(&dir, 1);
    assert_eq!(log[0].action, "set_quiet");
    assert_eq!(log[0].outcome, AgentsActionOutcome::Ok);
    assert_eq!(log[0].actor_pane.as_deref(), Some(lead.as_str()));
    assert_eq!(log[0].target_tab.as_deref(), Some(fixer_tab.as_str()));
    // A pane outside the team (the bucket's shell is the user; a plain
    // group's agent is not a teammate).
    let mut plain = crate::workspace::Workspace::test_new("plain");
    plain.test_add_tab(Some("other"));
    server.app.state.workspaces.push(plain);
    server.app.state.ensure_test_terminals();
    let outsider = server.app.state.workspaces[2].tabs[0].root_pane;
    let outsider_id = server.app.state.workspaces[2]
        .pane_state(outsider)
        .unwrap()
        .attached_terminal_id
        .clone();
    server
        .app
        .state
        .terminals
        .get_mut(&outsider_id)
        .unwrap()
        .set_detected_state(Some(Agent::Claude), AgentState::Idle);
    let outsider = server.app.public_pane_id(2, outsider).unwrap();
    let refused = public_api(
        &mut server,
        Method::AgentsSetQuiet(AgentsSetQuietParams {
            caller_pane: Some(outsider),
            target: fixer_tab,
            muted: Some(false),
            dnd: None,
        }),
    );
    assert_eq!(refused["error"]["code"], "outside_team", "{refused}");
    assert!(server.app.state.workspaces[1].tabs[1].muted);
    let _ = std::fs::remove_dir_all(dir);
    shutdown_test_runtimes(&mut server);
}

/// Fork (agent mute): a do-not-disturb a team member turned on through
/// `agents.set_quiet` holds other agents' messages but lets the
/// coordinator's (in its user's turn) in as without it; once the user turns
/// it on from a client (`tab.set_dnd`) it holds the coordinator too.
#[tokio::test]
async fn fork_smoke_the_coordinator_gets_through_an_agents_dnd_not_the_users() {
    use crate::api::schema::agents_model::AgentsSetQuietParams;
    let (mut server, mut input, panes) = crew_server();
    let (_control, _render) = connect_test_shell(&mut server, 64, 80, 23);
    server.app.coordinator.dir = temp_dir("dnd-coordinator");
    let coordinator_pane = server.app.state.workspaces[0].tabs[0].root_pane;
    let coordinator_terminal = server.app.state.workspaces[0]
        .pane_state(coordinator_pane)
        .unwrap()
        .attached_terminal_id
        .clone();
    server.app.state.coordinator_terminal_id = Some(coordinator_terminal.clone());
    {
        let terminal = server
            .app
            .state
            .terminals
            .get_mut(&coordinator_terminal)
            .unwrap();
        terminal.set_detected_state(Some(Agent::Claude), AgentState::Idle);
        let now = std::time::Instant::now();
        terminal.turn_mut().note_input(
            &InputSource::Client {
                submit: true,
                attach: false,
            },
            now,
        );
        terminal
            .turn_mut()
            .on_status_edge(EdgeStatus::Idle, EdgeStatus::Working, false, now, 1);
    }
    let coordinator = server.app.public_pane_id(0, coordinator_pane).unwrap();
    let (lead, fixer) = (public(&server, panes[0]), public(&server, panes[1]));
    let fixer_tab = server.app.public_tab_id(1, 1).unwrap();
    let send = |server: &mut HeadlessServer, from: &str, text: &str| {
        public_api(
            server,
            Method::AgentsSendMessage(AgentsSendMessageParams {
                caller_pane: from.to_string(),
                to: fixer.clone(),
                text: text.into(),
                reply_to: None,
                urgent: false,
                quiet: false,
            }),
        )
    };
    // A message is typed from the test pane's own submission thread
    // (`PaneRuntimeIo::queue_user_input_submission`): read until it is quiet.
    let typed = |input: &mut tokio::sync::mpsc::Receiver<Bytes>| {
        let mut out = String::new();
        let mut quiet_since = std::time::Instant::now();
        while quiet_since.elapsed() < std::time::Duration::from_millis(100) {
            match input.try_recv() {
                Ok(bytes) => {
                    out.push_str(&String::from_utf8_lossy(&bytes));
                    quiet_since = std::time::Instant::now();
                }
                Err(_) => std::thread::sleep(std::time::Duration::from_millis(5)),
            }
        }
        out
    };
    let result = public_api(
        &mut server,
        Method::AgentsSetQuiet(AgentsSetQuietParams {
            caller_pane: Some(lead.clone()),
            target: fixer_tab.clone(),
            muted: None,
            dnd: Some(true),
        }),
    );
    assert_eq!(result["result"]["tab"]["dnd"], true, "{result}");
    assert!(server.app.state.workspaces[1].tabs[1].dnd_by_agent);

    let held = send(&mut server, &lead, "from the lead");
    assert_eq!(held["result"]["message"]["quiet"], true, "{held}");
    let through = send(&mut server, &coordinator, "run the tests");
    assert_eq!(through["result"]["message"]["outcome"], "sent", "{through}");
    let text = typed(&mut input);
    assert!(text.contains("run the tests"), "{text:?}");
    assert!(!text.contains("from the lead"), "{text:?}");

    // The user turns it on from a client: now it is the user's.
    let reply = client_api(
        &mut server,
        64,
        Method::TabSetDnd(crate::api::schema::TabSetDndParams {
            tab_id: fixer_tab,
            dnd: true,
        }),
    );
    assert_eq!(reply["result"]["tab"]["dnd"], true, "{reply}");
    assert!(!server.app.state.workspaces[1].tabs[1].dnd_by_agent);
    server.app.agents_model.limiter = Default::default();
    let held = send(&mut server, &coordinator, "and the lints");
    assert_eq!(held["result"]["message"]["quiet"], true, "{held}");
    assert!(!typed(&mut input).contains("and the lints"));
    let _ = std::fs::remove_dir_all(&server.app.coordinator.dir);
    shutdown_test_runtimes(&mut server);
}

#[tokio::test]
async fn fork_smoke_agents_close_of_a_teammate_tab_needs_the_users_turn_and_is_logged() {
    let (mut server, _input, panes) = crew_server();
    let dir = temp_dir("close");
    server.app.agents_model.dir = Some(dir.clone());
    let lead = public(&server, panes[0]);
    let shell_tab = server.app.public_tab_id(1, 2).unwrap();
    let close = |server: &mut HeadlessServer| {
        public_api(
            server,
            Method::AgentsCloseTab(AgentsCloseTabParams {
                caller_pane: lead.clone(),
                target: shell_tab.clone(),
                ..Default::default()
            }),
        )
    };
    let refused = close(&mut server);
    assert_eq!(refused["error"]["code"], "non_user_turn", "{refused}");
    let now = std::time::Instant::now();
    let turn = terminal(&mut server, panes[0]).turn_mut();
    turn.note_input(
        &InputSource::Client {
            submit: true,
            attach: false,
        },
        now,
    );
    turn.on_status_edge(EdgeStatus::Idle, EdgeStatus::Working, false, now, 1);
    let closed = close(&mut server);
    assert_eq!(closed["result"]["close"]["outcome"], "closed", "{closed}");
    assert_eq!(server.app.state.workspaces[1].tabs.len(), 2);
    let log = crate::agents_model::actions_log::read_tail(&dir, 10);
    assert_eq!(log[0].outcome, AgentsActionOutcome::Ok);
    assert_eq!(log[0].action, "close_tab");
    assert_eq!(log[1].outcome, AgentsActionOutcome::Denied);
    // A user action (no caller) is logged as the user's.
    let tab_id = server.app.public_tab_id(1, 1).unwrap();
    let renamed = public_api(
        &mut server,
        Method::TabRename(crate::api::schema::TabRenameParams {
            tab_id,
            label: "fixer-2".into(),
        }),
    );
    assert!(renamed.get("result").is_some(), "{renamed}");
    let log = crate::agents_model::actions_log::read_tail(&dir, 1);
    assert_eq!(log[0].action, "rename_tab");
    assert_eq!(
        log[0].actor,
        crate::api::schema::agents_model::AgentActorKind::User
    );
    let _ = std::fs::remove_dir_all(dir);
    shutdown_test_runtimes(&mut server);
}

#[tokio::test]
async fn fork_smoke_client_typing_in_an_agent_holds_messages_back() {
    let (mut server, mut input, panes) = crew_server();
    let (_control, _render) = connect_test_shell(&mut server, 62, 80, 23);
    let fixer = public(&server, panes[1]);
    server.handle_server_event(ServerEvent::ClientShellPaneInput {
        client_id: 62,
        pane_id: fixer.clone(),
        events: vec![crate::protocol::ClientPaneInputEvent::TextCommit(
            "half a thought".into(),
        )],
    });
    assert_eq!(
        input.try_recv().expect("typed into the pane"),
        Bytes::from_static(b"half a thought")
    );
    let lead = public(&server, panes[0]);
    let held = public_api(
        &mut server,
        Method::AgentsSendMessage(AgentsSendMessageParams {
            caller_pane: lead,
            to: fixer,
            text: "status?".into(),
            reply_to: None,
            urgent: false,
            quiet: false,
        }),
    );
    // Queued, not refused: typed in once the user is quiet (the queue's
    // typing guard).
    let message = &held["result"]["message"];
    assert_eq!(message["outcome"], "queued", "{held}");
    assert_eq!(message["reason"], "its user is typing in it", "{held}");
    assert!(input.try_recv().is_err(), "nothing typed over the draft");
    shutdown_test_runtimes(&mut server);
}

/// A Claude whose title spinner keeps it `working` while background agents
/// run after its turn ended: its Stop hook (`pane.report_turn` end) frees it
/// for a queued message after SETTLE, its next UserPromptSubmit holds the
/// next one back, and the displayed status stays `working` throughout.
#[tokio::test]
async fn fork_smoke_turn_hooks_free_a_working_claude_for_messages() {
    use crate::api::schema::{PaneReportTurnParams, TurnEvent};
    let (mut server, mut input, panes) = crew_server();
    server.app.coordinator.assume_shell_ready = true;
    terminal(&mut server, panes[1]).set_detected_state(Some(Agent::Claude), AgentState::Working);
    let fixer = public(&server, panes[1]);
    let lead = public(&server, panes[0]);
    let report = |server: &mut HeadlessServer, event: TurnEvent, prompt: &str, seq: u64| {
        let fixer = public(server, panes[1]);
        let reply = public_api(
            server,
            Method::PaneReportTurn(PaneReportTurnParams {
                pane_id: fixer,
                agent: "claude".into(),
                event,
                prompt_id: Some(prompt.into()),
                seq,
            }),
        );
        assert!(reply.get("error").is_none(), "{reply}");
    };
    report(&mut server, TurnEvent::Start, "p1", 10);
    let send = |server: &mut HeadlessServer, text: &str| {
        public_api(
            server,
            Method::AgentsSendMessage(AgentsSendMessageParams {
                caller_pane: lead.clone(),
                to: fixer.clone(),
                text: text.into(),
                reply_to: None,
                urgent: false,
                quiet: false,
            }),
        )
    };
    let held = send(&mut server, "status?");
    assert_eq!(held["result"]["message"]["reason"], "working", "{held}");

    // The turn ends; the title still spins for a background agent.
    report(&mut server, TurnEvent::End, "p1", 20);
    let t0 = std::time::Instant::now();
    let now = crate::coordinator::now_unix();
    assert!(!server.app.message_queue_pass(t0, now), "settling");
    assert!(input.try_recv().is_err(), "nothing typed before SETTLE");
    assert!(server
        .app
        .message_queue_pass(t0 + crate::app::message_queue::SETTLE, now));
    let typed = tokio::time::timeout(std::time::Duration::from_secs(2), input.recv()).await;
    assert!(
        matches!(typed, Ok(Some(_))),
        "typed in after its turn ended"
    );
    assert_eq!(terminal(&mut server, panes[1]).state, AgentState::Working);

    // The message starts a turn (herdr's write, then its UserPromptSubmit):
    // the next message waits for that turn's Stop (the per-pair rate
    // limit is not what this test is about).
    server.app.agents_model.limiter = Default::default();
    let next = send(&mut server, "and now?");
    assert_eq!(next["result"]["message"]["outcome"], "queued", "{next}");
    report(&mut server, TurnEvent::Start, "p2", 30);
    let t1 = t0 + crate::app::message_queue::SETTLE * 3;
    server.app.message_queue.mark_due();
    server.app.message_queue_pass(t1, now);
    server
        .app
        .message_queue_pass(t1 + crate::app::message_queue::SETTLE, now);
    assert_eq!(server.app.message_queue.entries.len(), 1, "held for p2");
    shutdown_test_runtimes(&mut server);
}

/// A message queued 11 minutes to a teammate that reads working while the
/// screen above its prompt box stays the same gets its sender one herdr
/// notice through the same delivery path (once per message, once per
/// target per 10 minutes); `agents.queued` shows its age and reason. A
/// screen that keeps changing above the prompt box (a live turn) never
/// does.
#[tokio::test]
async fn fork_smoke_a_stuck_queued_message_notifies_its_sender_once() {
    use crate::app::message_queue::{STUCK_SAMPLE, STUCK_SCREEN};
    let (mut server, _fixer_input, panes) = crew_server();
    server.app.coordinator.assume_shell_ready = true;
    let screen = "\r\n✻ Waiting\r\n─────\r\n❯ \r\n─────\r\n  footer".as_bytes();
    let (fixer_runtime, _fixer_rx) =
        crate::terminal::TerminalRuntime::test_with_channel_and_scrollback_bytes(
            80, 24, 0, screen, 4,
        );
    let fixer_terminal = server.app.state.workspaces[1]
        .pane_state(panes[1])
        .unwrap()
        .attached_terminal_id
        .clone();
    server
        .app
        .terminal_runtimes
        .insert(fixer_terminal, fixer_runtime);
    let (lead_runtime, mut lead_input) =
        crate::terminal::TerminalRuntime::test_with_channel(80, 24);
    // An idle agent's free input box (the typing guard fails closed).
    lead_runtime.test_process_pty_bytes(crate::app::typing_guard::TEST_FREE_INPUT_BOX);
    let lead_terminal = server.app.state.workspaces[1]
        .pane_state(panes[0])
        .unwrap()
        .attached_terminal_id
        .clone();
    server
        .app
        .terminal_runtimes
        .insert(lead_terminal, lead_runtime);
    terminal(&mut server, panes[1]).set_detected_state(Some(Agent::Claude), AgentState::Working);
    let lead = public(&server, panes[0]);
    let fixer = public(&server, panes[1]);
    let sent = public_api(
        &mut server,
        Method::AgentsSendMessage(AgentsSendMessageParams {
            caller_pane: lead.clone(),
            to: fixer,
            text: "status?".into(),
            reply_to: None,
            urgent: false,
            quiet: false,
        }),
    );
    let id = sent["result"]["message"]["id"]
        .as_str()
        .unwrap()
        .to_string();
    assert_eq!(sent["result"]["message"]["queue_age_s"], 0, "{sent}");
    // It has waited 11 minutes.
    server.app.message_queue.entries[0].message.unix -= 11 * 60;
    let now = crate::coordinator::now_unix();
    let t0 = std::time::Instant::now();
    server.app.message_queue.mark_due();
    server.app.message_queue_pass(t0, now);
    assert!(
        lead_input.try_recv().is_err(),
        "nothing before the screen held"
    );
    // Sampled every minute; the screen above the box never changed.
    let mut at = t0;
    while at < t0 + STUCK_SCREEN {
        at += STUCK_SAMPLE;
        server.app.message_queue_pass(at, now);
    }
    let notice = tokio::time::timeout(std::time::Duration::from_secs(2), lead_input.recv())
        .await
        .expect("a notice typed into the sender")
        .expect("bytes");
    let notice = String::from_utf8_lossy(&notice).to_string();
    assert!(notice.contains("herdr"), "{notice}");
    assert!(server.app.message_queue.entries[0].stuck_notified);
    let queued = public_api(
        &mut server,
        Method::AgentsQueued(crate::api::schema::agents_model::AgentsQueuedParams {
            caller_pane: lead.clone(),
        }),
    );
    let mine = &queued["result"]["messages"][0];
    assert_eq!(mine["id"], id.as_str(), "{queued}");
    assert_eq!(mine["reason"], "working", "{queued}");
    assert!(mine["age_s"].as_u64().unwrap() >= 11 * 60, "{queued}");
    assert_eq!(mine["notified"], true, "{queued}");

    // Once per message and per target: another 15 minutes bring nothing.
    while lead_input.try_recv().is_ok() {}
    while at < t0 + STUCK_SCREEN * 3 {
        at += STUCK_SAMPLE;
        server.app.message_queue_pass(at, now);
    }
    assert!(lead_input.try_recv().is_err(), "one notice per message");
    shutdown_test_runtimes(&mut server);
}

/// An urgent message from a lead acting in its user's turn interrupts a
/// working teammate (one Esc, logged as `interrupt`) and goes in, marked
/// URGENT, once the interrupted turn reads idle and settled; without the
/// user's turn it is refused.
#[tokio::test]
async fn fork_smoke_urgent_message_interrupts_a_working_teammate() {
    let (mut server, mut input, panes) = crew_server();
    server.app.coordinator.assume_shell_ready = true;
    terminal(&mut server, panes[1]).set_detected_state(Some(Agent::Claude), AgentState::Working);
    let lead = public(&server, panes[0]);
    let fixer = public(&server, panes[1]);
    let urgent = |server: &mut HeadlessServer| {
        public_api(
            server,
            Method::AgentsSendMessage(AgentsSendMessageParams {
                caller_pane: lead.clone(),
                to: fixer.clone(),
                text: "stop the deploy".into(),
                reply_to: None,
                urgent: true,
                quiet: false,
            }),
        )
    };
    let refused = urgent(&mut server);
    assert_eq!(refused["error"]["code"], "urgent_not_allowed", "{refused}");
    assert!(input.try_recv().is_err());

    // The lead's user asks for it.
    let now = std::time::Instant::now();
    let lead_terminal = terminal(&mut server, panes[0]);
    lead_terminal.turn_mut().note_input(
        &InputSource::Client {
            submit: true,
            attach: false,
        },
        now,
    );
    lead_terminal
        .turn_mut()
        .on_status_edge(EdgeStatus::Idle, EdgeStatus::Working, false, now, 1);
    let sent = urgent(&mut server);
    assert_eq!(sent["result"]["message"]["outcome"], "queued", "{sent}");
    let esc = tokio::time::timeout(std::time::Duration::from_secs(2), input.recv())
        .await
        .expect("an Esc")
        .expect("bytes");
    assert_eq!(&esc[..], b"\x1b");

    // The interrupted turn reads idle: in it goes after SETTLE.
    terminal(&mut server, panes[1]).set_detected_state(Some(Agent::Claude), AgentState::Idle);
    server.app.message_queue.mark_due();
    let t0 = std::time::Instant::now();
    let unix = crate::coordinator::now_unix();
    server.app.message_queue_pass(t0, unix);
    assert!(server
        .app
        .message_queue_pass(t0 + crate::app::message_queue::SETTLE, unix));
    let typed = tokio::time::timeout(std::time::Duration::from_secs(2), input.recv())
        .await
        .expect("typed in")
        .expect("bytes");
    let typed = String::from_utf8_lossy(&typed).to_string();
    assert!(typed.contains("URGENT"), "{typed:?}");
    shutdown_test_runtimes(&mut server);
}

/// A wait the lead started in its user's turn (`agents.report_wait`) that
/// outlived the turn (an async MCP task: the pane went idle) makes the turn
/// its end opens the user's: an urgent message from it is allowed, once.
#[tokio::test]
async fn fork_smoke_a_user_turn_wait_carries_urgent_authority_into_its_continuation() {
    use crate::api::schema::agents_model::AgentsReportWaitParams;
    let (mut server, mut input, panes) = crew_server();
    server.app.coordinator.assume_shell_ready = true;
    terminal(&mut server, panes[1]).set_detected_state(Some(Agent::Claude), AgentState::Working);
    let lead = public(&server, panes[0]);
    let fixer = public(&server, panes[1]);
    let urgent = |server: &mut HeadlessServer| {
        public_api(
            server,
            Method::AgentsSendMessage(AgentsSendMessageParams {
                caller_pane: lead.clone(),
                to: fixer.clone(),
                text: "stop the deploy".into(),
                reply_to: None,
                urgent: true,
                quiet: false,
            }),
        )
    };
    let report = |server: &mut HeadlessServer, started: bool| {
        public_api(
            server,
            Method::AgentsReportWait(AgentsReportWaitParams {
                caller_pane: lead.clone(),
                started,
                seq: 1,
            }),
        )
    };
    // The lead's user asks; the lead starts a wait and its turn ends.
    let t0 = std::time::Instant::now();
    let lead_terminal = terminal(&mut server, panes[0]);
    lead_terminal.turn_mut().note_input(
        &InputSource::Client {
            submit: true,
            attach: false,
        },
        t0,
    );
    lead_terminal
        .turn_mut()
        .on_status_edge(EdgeStatus::Idle, EdgeStatus::Working, false, t0, 1);
    let started = report(&mut server, true);
    assert!(started.get("error").is_none(), "{started}");
    terminal(&mut server, panes[0]).turn_mut().on_status_edge(
        EdgeStatus::Working,
        EdgeStatus::Idle,
        false,
        std::time::Instant::now(),
        2,
    );
    // The wait returns; the lead starts a turn on its own.
    let ended = report(&mut server, false);
    assert!(ended.get("error").is_none(), "{ended}");
    let later = std::time::Instant::now() + std::time::Duration::from_secs(10);
    terminal(&mut server, panes[0]).turn_mut().on_status_edge(
        EdgeStatus::Idle,
        EdgeStatus::Working,
        false,
        later,
        3,
    );
    let sent = urgent(&mut server);
    assert_eq!(sent["result"]["message"]["outcome"], "queued", "{sent}");
    let esc = tokio::time::timeout(std::time::Duration::from_secs(2), input.recv())
        .await
        .expect("an Esc")
        .expect("bytes");
    assert_eq!(&esc[..], b"\x1b");

    // One turn only: the lead's next turn of its own is not its user's.
    let lead_terminal = terminal(&mut server, panes[0]);
    lead_terminal.turn_mut().on_status_edge(
        EdgeStatus::Working,
        EdgeStatus::Idle,
        false,
        later + std::time::Duration::from_secs(10),
        4,
    );
    lead_terminal.turn_mut().on_status_edge(
        EdgeStatus::Idle,
        EdgeStatus::Working,
        false,
        later + std::time::Duration::from_secs(20),
        5,
    );
    let lead_id = terminal(&mut server, panes[0]).id.clone();
    let turn = server.app.effective_turn(&lead_id).expect("a turn");
    assert!(!turn.user_turn(), "{turn:?}");
    shutdown_test_runtimes(&mut server);
}

/// Give a pane a runtime whose process (its shell or agent) is `pid`.
fn set_pane_pid(server: &mut HeadlessServer, pane: crate::layout::PaneId, pid: u32) {
    let id = server.app.state.workspaces[1]
        .pane_state(pane)
        .unwrap()
        .attached_terminal_id
        .clone();
    let runtime = crate::terminal::TerminalRuntime::test_with_screen_bytes(80, 24, b"");
    runtime.test_set_child_pid(pid);
    server.app.terminal_runtimes.insert(id, runtime);
}

/// A request sent over the socket by process `peer`.
fn api_from(server: &mut HeadlessServer, peer: Option<u32>, method: Method) -> serde_json::Value {
    let (respond_to, response_rx) = std::sync::mpsc::channel();
    server.handle_api_request_with_shutdown_check(crate::api::ApiRequestMessage {
        request: Request {
            id: "agents-model-smoke-peer".into(),
            method,
        },
        respond_to,
        response_write_complete: None,
        peer_pid: peer,
    });
    assert_eq!(server.app.agents_model.caller_process, None);
    serde_json::from_str(&response_rx.recv().expect("api response")).expect("json response")
}

fn actor(server: &mut HeadlessServer, peer: Option<u32>, caller_pane: &str) -> serde_json::Value {
    api_from(
        server,
        peer,
        Method::AgentsActor(crate::api::schema::agents_model::AgentsActorParams {
            caller_pane: caller_pane.into(),
            ..Default::default()
        }),
    )
}

/// A pid no live process of the test has (nothing in the test's ancestry).
const UNRELATED_PID: u32 = 0x7fff_fff0;

#[tokio::test]
async fn fork_smoke_agents_stale_caller_pane_is_found_by_its_process() {
    let (mut server, _input, panes) = crew_server();
    let me = std::process::id();
    set_pane_pid(&mut server, panes[0], UNRELATED_PID);
    set_pane_pid(&mut server, panes[1], me);
    let fixer = public(&server, panes[1]);

    // An id that no longer resolves (a tab moved by an older herdr).
    let found = actor(&mut server, Some(me), "w9:p99");
    assert_eq!(
        found["result"]["actor"]["pane_id"],
        fixer.as_str(),
        "{found}"
    );
    assert_eq!(found["result"]["actor"]["kind"], "agent", "{found}");

    // An id that now names another pane: the process wins.
    let lead = public(&server, panes[0]);
    let found = actor(&mut server, Some(me), &lead);
    assert_eq!(
        found["result"]["actor"]["pane_id"],
        fixer.as_str(),
        "{found}"
    );

    // The browser and MCP startup check resolve the same way.
    let resolved = api_from(
        &mut server,
        Some(me),
        Method::BrowserResolveCaller(crate::api::schema::BrowserCaller {
            pane_id: "w9:p99".into(),
        }),
    );
    assert_eq!(
        resolved["result"]["actor"]["pane_id"],
        fixer.as_str(),
        "{resolved}"
    );
    assert_eq!(resolved["result"]["actor"]["shell_pid"], me, "{resolved}");
}

/// Fork (dead subagents): the fixer as a restartable Claude with a running
/// subagent and a runtime that records its input.
fn restartable_fixer(
    server: &mut HeadlessServer,
    pane: crate::layout::PaneId,
) -> tokio::sync::mpsc::Receiver<Bytes> {
    let (runtime, input) = crate::terminal::TerminalRuntime::test_with_channel(80, 24);
    runtime.test_process_pty_bytes(crate::app::typing_guard::TEST_FREE_INPUT_BOX);
    let id = terminal(server, pane).id.clone();
    server.app.terminal_runtimes.insert(id, runtime);
    let fixer = terminal(server, pane);
    fixer
        .set_agent_session_ref(
            "herdr:claude".into(),
            "claude".into(),
            crate::agent_resume::AgentSessionRef::id("s-fixer"),
            Some(1),
        )
        .expect("session ref accepted");
    fixer.set_agent_name("fixer".into());
    fixer.replace_subagents(["bg-1"]);
    input
}

/// Fork (dead subagents): `agent.suspend_force` / `agent.restart_force`
/// from the public socket are admitted only from a plain user shell: a
/// process whose whole chain passes one pane with no live agent, whose
/// last input was its user's own Enter. A shell an agent split off (no one
/// typed in it) or typed the command into (`pane.send_input`) is not.
#[tokio::test]
async fn fork_smoke_force_from_the_socket_is_a_plain_user_shells_only() {
    let (mut server, _crew_input, panes) = crew_server();
    let me = std::process::id();
    let mut input = restartable_fixer(&mut server, panes[1]);
    let fixer = public(&server, panes[1]);
    let shell = public(&server, panes[2]);
    let suspend = |server: &mut HeadlessServer, peer: Option<u32>, force: bool| {
        let params = crate::api::schema::AgentSuspendParams {
            target: fixer.clone(),
        };
        api_from(
            server,
            peer,
            if force {
                Method::AgentSuspendForce(params)
            } else {
                Method::AgentSuspend(params)
            },
        )
    };
    let refused = |server: &mut HeadlessServer, what: &str| {
        let refused = suspend(server, Some(me), true);
        assert_eq!(
            refused["error"]["code"], "force_user_only",
            "{what}: {refused}"
        );
        let message = refused["error"]["message"].as_str().unwrap();
        assert!(!message.contains("--force"), "no way around it: {message}");
    };
    // No socket peer (in-process).
    let none = suspend(&mut server, None, true);
    assert_eq!(none["error"]["code"], "force_user_only", "{none}");
    // A process inside an agent's pane (the lead's).
    set_pane_pid(&mut server, panes[0], me);
    refused(&mut server, "inside an agent's pane");
    // A process outside every pane (an orphan an agent left behind).
    set_pane_pid(&mut server, panes[0], UNRELATED_PID);
    refused(&mut server, "outside every pane");

    // The shell pane's process: a shell no one typed in (what an agent's
    // `herdr pane split` gives it).
    let (runtime, _shell_input) = crate::terminal::TerminalRuntime::test_with_channel(80, 24);
    runtime.test_set_child_pid(me);
    let shell_terminal = terminal(&mut server, panes[2]).id.clone();
    server.app.terminal_runtimes.insert(shell_terminal, runtime);
    refused(&mut server, "a shell no one typed in");
    // The command typed in by an agent (`pane.send_input`).
    let send = |server: &mut HeadlessServer| {
        let sent = public_api(
            server,
            Method::PaneSendInput(crate::api::schema::PaneSendInputParams {
                pane_id: shell.clone(),
                text: format!("herdr agent suspend {fixer} --force"),
                keys: vec!["Enter".into()],
            }),
        );
        assert_eq!(sent["error"], serde_json::Value::Null, "{sent}");
    };
    send(&mut server);
    refused(&mut server, "typed in by an agent");
    let user_enter = |server: &mut HeadlessServer| {
        server.app.note_pane_input(
            1,
            panes[2],
            InputSource::Client {
                submit: true,
                attach: false,
            },
        );
    };
    // The user's Enter, then an agent's write after it.
    user_enter(&mut server);
    send(&mut server);
    refused(&mut server, "an agent's write after the user's Enter");
    assert!(terminal(&mut server, panes[1]).suspended_agent.is_none());
    assert!(input.try_recv().is_err(), "a refused force wrote nothing");

    // The user's own Enter last: a plain suspend still waits for the
    // subagent, a forced one goes through.
    user_enter(&mut server);
    let plain = suspend(&mut server, Some(me), false);
    assert_eq!(plain["error"]["code"], "agent_subagents_running", "{plain}");
    let forced = suspend(&mut server, Some(me), true);
    assert_eq!(forced["result"]["type"], "agent_suspended", "{forced}");
    assert!(terminal(&mut server, panes[1]).suspended_agent.is_some());
    let exit = tokio::time::timeout(std::time::Duration::from_secs(2), input.recv()).await;
    assert!(matches!(exit, Ok(Some(_))), "the exit input was sent");
    // Never leave this test process as a pane's process: shutting the
    // runtimes down would hang it up.
    set_pane_pid(&mut server, panes[2], UNRELATED_PID);
}

/// Fork (dead subagents): the coordinator's `force` needs its user's turn
/// and proof the request came from its own pane's processes.
#[tokio::test]
async fn fork_smoke_coordinator_force_needs_its_users_turn_and_its_own_pane() {
    let (mut server, _crew_input, panes) = crew_server();
    let me = std::process::id();
    server.app.coordinator.dir = temp_dir("force-coordinator");
    let coordinator_pane = server.app.state.workspaces[0].tabs[0].root_pane;
    let coordinator_terminal = server.app.state.workspaces[0]
        .pane_state(coordinator_pane)
        .unwrap()
        .attached_terminal_id
        .clone();
    server.app.state.coordinator_terminal_id = Some(coordinator_terminal.clone());
    server
        .app
        .state
        .terminals
        .get_mut(&coordinator_terminal)
        .unwrap()
        .set_detected_state(Some(Agent::Claude), AgentState::Idle);
    user_turn_on(&mut server, 0, coordinator_pane);
    let coordinator = server.app.public_pane_id(0, coordinator_pane).unwrap();
    let mut input = restartable_fixer(&mut server, panes[1]);
    let fixer_tab = server.app.public_tab_id(1, 1).unwrap();
    let restart = |server: &mut HeadlessServer, peer: Option<u32>| {
        api_from(
            server,
            peer,
            Method::AgentsRestart(crate::api::schema::agents_model::AgentsLifecycleParams {
                caller_pane: coordinator.clone(),
                target: fixer_tab.clone(),
                force: true,
            }),
        )
    };
    // A process outside the coordinator's pane naming it (an orphan, or
    // any process with its pane id).
    let coordinator_runtime = crate::terminal::TerminalRuntime::test_with_screen_bytes(80, 24, b"");
    coordinator_runtime.test_set_child_pid(UNRELATED_PID);
    server
        .app
        .terminal_runtimes
        .insert(coordinator_terminal.clone(), coordinator_runtime);
    let refused = restart(&mut server, Some(me));
    assert_eq!(refused["error"]["code"], "force_user_only", "{refused}");
    let refused = restart(&mut server, None);
    assert_eq!(refused["error"]["code"], "force_user_only", "{refused}");
    assert!(input.try_recv().is_err(), "a refused force wrote nothing");

    // Its own pane's process, in its user's turn: allowed.
    set_pane_pid_in(&mut server, 0, coordinator_pane, me);
    let forced = restart(&mut server, Some(me));
    assert_eq!(forced["result"]["type"], "agent_restarted", "{forced}");
    let exit = tokio::time::timeout(std::time::Duration::from_secs(2), input.recv()).await;
    assert!(matches!(exit, Ok(Some(_))), "the exit input was sent");
    set_pane_pid_in(&mut server, 0, coordinator_pane, UNRELATED_PID);
    let _ = std::fs::remove_dir_all(&server.app.coordinator.dir);
}

/// Fork (dead subagents): a plain restart of an agent whose subagent Claude
/// ended on an API error waits while a worker reads the transcript, then
/// goes through; no transcript I/O on the server loop.
#[tokio::test]
async fn fork_smoke_a_restart_waits_for_its_subagent_transcript_check() {
    let (mut server, _crew_input, panes) = crew_server();
    let mut input = restartable_fixer(&mut server, panes[1]);
    terminal(&mut server, panes[1]).replace_subagents(["dead1"]);
    let root = temp_dir("dead-subagent-check");
    let project = root.join("projects").join("-tmp-project");
    let side = project.join("s-fixer").join("subagents");
    std::fs::create_dir_all(&side).unwrap();
    let transcript = project.join("s-fixer.jsonl");
    std::fs::write(&transcript, "{\"type\":\"user\"}\n").unwrap();
    let dead = side.join("agent-dead1.jsonl");
    std::fs::write(
        &dead,
        "{\"type\":\"assistant\",\"isApiErrorMessage\":true,\"apiError\":\"usage_limit_reached\",\"error\":\"rate_limit\",\"message\":{\"role\":\"assistant\",\"stop_reason\":\"stop_sequence\",\"content\":[{\"type\":\"text\",\"text\":\"You've hit your weekly limit\"}]}}\n",
    )
    .unwrap();
    std::fs::File::options()
        .write(true)
        .open(&dead)
        .unwrap()
        .set_modified(std::time::SystemTime::now() - std::time::Duration::from_secs(600))
        .unwrap();
    terminal(&mut server, panes[1]).remember_agent_transcript_path(
        "herdr:claude",
        "claude",
        &crate::agent_resume::AgentSessionRef::id("s-fixer").unwrap(),
        transcript,
    );

    let (respond_to, response_rx) = std::sync::mpsc::channel();
    server.handle_api_request_with_shutdown_check(crate::api::ApiRequestMessage {
        request: Request {
            id: "dead-subagent-restart".into(),
            method: Method::AgentRestart(crate::api::schema::AgentRestartParams {
                target: public(&server, panes[1]),
            }),
        },
        respond_to,
        response_write_complete: None,
        peer_pid: None,
    });
    assert!(response_rx.try_recv().is_err(), "parked for the check");
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    let response = loop {
        server.process_deferred_subagent_checks(std::time::Instant::now());
        if let Ok(response) = response_rx.try_recv() {
            break response;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "the check never ended"
        );
        std::thread::sleep(std::time::Duration::from_millis(10));
    };
    let response: serde_json::Value = serde_json::from_str(&response).unwrap();
    assert_eq!(response["result"]["type"], "agent_restarted", "{response}");
    assert!(
        input.try_recv().is_ok() || {
            let exit = tokio::time::timeout(std::time::Duration::from_secs(2), input.recv()).await;
            matches!(exit, Ok(Some(_)))
        }
    );
    let _ = std::fs::remove_dir_all(&root);
}

/// [`set_pane_pid`] for a pane of any space.
fn set_pane_pid_in(
    server: &mut HeadlessServer,
    ws_idx: usize,
    pane: crate::layout::PaneId,
    pid: u32,
) {
    let id = server.app.state.workspaces[ws_idx]
        .pane_state(pane)
        .unwrap()
        .attached_terminal_id
        .clone();
    let runtime = crate::terminal::TerminalRuntime::test_with_screen_bytes(80, 24, b"");
    runtime.test_set_child_pid(pid);
    server.app.terminal_runtimes.insert(id, runtime);
}

#[tokio::test]
async fn fork_smoke_agents_backgrounded_claude_session_is_found_by_its_session_id() {
    const OLD: &str = "62766cda-e2c3-4fc3-bb20-0a9094158ef2";
    const NEW: &str = "8ac93ea8-c090-43aa-a1e4-58a2abbee34c";
    let project = crate::agent_session_chain::test_support::Project::new("smoke-bg-session");
    project.session_file(OLD, Some(NEW));
    project.session_file(NEW, None);
    let (mut server, _input, panes) = crew_server();
    let me = std::process::id();
    set_pane_pid(&mut server, panes[0], UNRELATED_PID);
    set_pane_pid(&mut server, panes[1], UNRELATED_PID - 1);
    terminal(&mut server, panes[0]).set_persisted_agent_session(project.session(OLD));
    let lead = public(&server, panes[0]);
    let by_session = |server: &mut HeadlessServer, peer: u32| {
        api_from(
            server,
            Some(peer),
            Method::AgentsActor(crate::api::schema::agents_model::AgentsActorParams {
                claude_session: Some(NEW.into()),
                ..Default::default()
            }),
        )
    };

    // Claude's daemon runs the forked session outside every pane: its
    // session's lineage names the lead's pane, as an agent of its team.
    let found = by_session(&mut server, me);
    let actor = &found["result"]["actor"];
    assert_eq!(actor["pane_id"], lead.as_str(), "{found}");
    assert_eq!(actor["kind"], "agent");
    assert_eq!(actor["by_session"], true);
    assert_eq!(actor["team"]["label"], "crew");

    // A process inside another pane cannot claim the lead by its session.
    set_pane_pid(&mut server, panes[1], me);
    let refused = by_session(&mut server, me);
    assert_eq!(refused["error"]["code"], "caller_unresolved", "{refused}");
}

#[tokio::test]
async fn fork_smoke_agents_stale_caller_without_its_process_is_refused() {
    let (mut server, _input, panes) = crew_server();
    let me = std::process::id();
    set_pane_pid(&mut server, panes[0], UNRELATED_PID);
    set_pane_pid(&mut server, panes[1], UNRELATED_PID + 1);
    let lead = public(&server, panes[0]);

    // No pane runs the caller: refused as before.
    let refused = actor(&mut server, Some(me), "w9:p99");
    assert_eq!(refused["error"]["code"], "caller_unresolved", "{refused}");
    // A resolving id keeps its own pane (the client's ancestry check
    // refuses a process not started there).
    let kept = actor(&mut server, Some(me), &lead);
    assert_eq!(kept["result"]["actor"]["pane_id"], lead.as_str(), "{kept}");

    // No socket peer (a client request, a test): the id alone, as before.
    set_pane_pid(&mut server, panes[1], me);
    let refused = actor(&mut server, None, "w9:p99");
    assert_eq!(refused["error"]["code"], "caller_unresolved", "{refused}");
    let kept = actor(&mut server, None, &lead);
    assert_eq!(kept["result"]["actor"]["pane_id"], lead.as_str(), "{kept}");
}

#[cfg(unix)]
#[tokio::test]
async fn fork_smoke_agents_stale_caller_matching_several_panes_is_refused() {
    let (mut server, _input, panes) = crew_server();
    let me = std::process::id();
    let chain = crate::platform::process_ancestry(me);
    let parent = *chain.get(1).expect("the test process has a parent");
    set_pane_pid(&mut server, panes[0], me);
    set_pane_pid(&mut server, panes[1], parent);

    let refused = actor(&mut server, Some(me), "w9:p99");
    assert_eq!(refused["error"]["code"], "caller_unresolved", "{refused}");
    // An id naming one of them stays that pane.
    let fixer = public(&server, panes[1]);
    let kept = actor(&mut server, Some(me), &fixer);
    assert_eq!(kept["result"]["actor"]["pane_id"], fixer.as_str(), "{kept}");
}

const SESSION: &str = "5b21611c-f122-4167-be9a-d57b522a9979";

/// A Claude `SessionStart` hook report for `pane_id`, sent by `peer`.
fn report_session(
    server: &mut HeadlessServer,
    peer: Option<u32>,
    pane_id: &str,
) -> serde_json::Value {
    api_from(
        server,
        peer,
        Method::PaneReportAgentSession(crate::api::schema::PaneReportAgentSessionParams {
            pane_id: pane_id.into(),
            source: "herdr:claude".into(),
            agent: "claude".into(),
            seq: Some(1),
            agent_session_id: Some(SESSION.into()),
            agent_session_path: None,
            session_start_source: Some("resume".into()),
            resume_argv: None,
            session_kind: None,
            bg_source: None,
        }),
    )
}

fn reported_session(server: &mut HeadlessServer, pane: crate::layout::PaneId) -> Option<String> {
    terminal(server, pane)
        .persistable_agent_session()
        .map(|session| session.session_ref.value)
}

#[tokio::test]
async fn fork_smoke_agents_stale_hook_report_is_found_by_its_process() {
    let (mut server, _input, panes) = crew_server();
    let me = std::process::id();
    set_pane_pid(&mut server, panes[0], UNRELATED_PID);
    set_pane_pid(&mut server, panes[1], me);

    // The hook's HERDR_PANE_ID names no pane any more (a tab moved by an
    // older herdr): the pane running the hook takes the report.
    let landed = report_session(&mut server, Some(me), "w9:p99");
    assert_eq!(landed["result"]["type"], "ok", "{landed}");
    assert_eq!(
        reported_session(&mut server, panes[1]).as_deref(),
        Some(SESSION)
    );
    assert_eq!(reported_session(&mut server, panes[0]), None);

    // Self-heal: the stale id is now an alias of that pane, live and in its
    // meta, so it resolves without a peer and survives a restart.
    assert_eq!(
        server.app.parse_pane_id("w9:p99"),
        Some((1, panes[1])),
        "the stale id resolves directly"
    );
    assert!(terminal(&mut server, panes[1])
        .agent_meta()
        .public_aliases
        .iter()
        .any(|alias| alias == "w9:p99"));
    let metadata = api_from(
        &mut server,
        None,
        Method::PaneReportMetadata(
            serde_json::from_value(serde_json::json!({
                "pane_id": "w9:p99",
                "source": "herdr:claude",
                "agent": "claude",
                "title": "healed",
            }))
            .expect("metadata params"),
        ),
    );
    assert_eq!(metadata["result"]["type"], "ok", "{metadata}");
    let captured = crate::persist::capture(
        &server.app.state.workspaces,
        &server.app.state.terminals,
        &server.app.terminal_runtimes,
        Some(1),
        0,
    );
    let json = serde_json::to_string(&captured).expect("session snapshot encodes");
    let snapshot: crate::persist::SessionSnapshot =
        serde_json::from_str(&json).expect("session snapshot decodes");
    let aliases: Vec<String> = snapshot.workspaces[1]
        .tabs
        .iter()
        .flat_map(|tab| tab.panes.values())
        .filter_map(|pane| pane.agent_meta.as_ref())
        .flat_map(|meta| meta.public_aliases.clone())
        .collect();
    assert_eq!(
        aliases,
        vec!["w9:p99".to_string()],
        "persisted with the pane"
    );
}

#[tokio::test]
async fn fork_smoke_agents_stale_hook_report_without_its_process_is_refused() {
    let (mut server, _input, panes) = crew_server();
    let me = std::process::id();
    set_pane_pid(&mut server, panes[0], UNRELATED_PID);
    set_pane_pid(&mut server, panes[1], UNRELATED_PID + 1);

    // No pane runs the reporter: refused as before, and no alias is made.
    let refused = report_session(&mut server, Some(me), "w9:p99");
    assert_eq!(refused["error"]["code"], "pane_not_found", "{refused}");
    assert_eq!(server.app.parse_pane_id("w9:p99"), None);
    // No socket peer (an in-process or client request): the id alone.
    set_pane_pid(&mut server, panes[1], me);
    let refused = report_session(&mut server, None, "w9:p99");
    assert_eq!(refused["error"]["code"], "pane_not_found", "{refused}");
    // In-process delegation never looks at the peer either.
    server.app.agents_model.caller_process = Some(me);
    server.app.agents_model.delegating = 1;
    assert_eq!(server.app.resolve_reported_pane("w9:p99"), None);
    server.app.agents_model.delegating = 0;
    server.app.agents_model.caller_process = None;
    assert_eq!(reported_session(&mut server, panes[1]), None);
}

#[tokio::test]
async fn fork_smoke_agents_hook_report_with_a_good_id_is_not_redirected() {
    let (mut server, _input, panes) = crew_server();
    let me = std::process::id();
    let lead = public(&server, panes[0]);
    let fixer = public(&server, panes[1]);
    set_pane_pid(&mut server, panes[1], me);

    // The id names the reporter's own pane: kept.
    let kept = report_session(&mut server, Some(me), &fixer);
    assert_eq!(kept["result"]["type"], "ok", "{kept}");
    assert_eq!(
        reported_session(&mut server, panes[1]).as_deref(),
        Some(SESSION)
    );

    // The id names a pane whose process is unknown: nothing proves it is
    // not the reporter's, so it is kept. (Fork, session binding: the
    // fixer's binding is dropped first, as one session id is bound to one
    // pane.)
    terminal(&mut server, panes[1]).release_agent_session(SESSION);
    server.app.terminal_runtimes.remove(
        &server.app.state.workspaces[1]
            .pane_state(panes[0])
            .unwrap()
            .attached_terminal_id
            .clone(),
    );
    let kept = report_session(&mut server, Some(me), &lead);
    assert_eq!(kept["result"]["type"], "ok", "{kept}");
    assert_eq!(
        reported_session(&mut server, panes[0]).as_deref(),
        Some(SESSION)
    );
    // A live id never becomes an alias.
    assert!(server.app.state.public_pane_id_aliases.is_empty());
}

#[tokio::test]
async fn fork_smoke_agents_hook_report_naming_another_process_pane_is_kept() {
    let (mut server, _input, panes) = crew_server();
    let me = std::process::id();
    set_pane_pid(&mut server, panes[0], UNRELATED_PID);
    set_pane_pid(&mut server, panes[1], me);
    let lead = public(&server, panes[0]);

    // An id that names a live pane is used as given, even when that pane
    // runs another known process than the reporter's.
    let landed = report_session(&mut server, Some(me), &lead);
    assert_eq!(landed["result"]["type"], "ok", "{landed}");
    assert_eq!(
        reported_session(&mut server, panes[0]).as_deref(),
        Some(SESSION)
    );
    assert_eq!(reported_session(&mut server, panes[1]), None);
    assert!(server.app.state.public_pane_id_aliases.is_empty());
    assert_eq!(server.app.parse_pane_id(&lead), Some((1, panes[0])));
}

/// The lead's request delegates a method in-process for another pane (as
/// `agents.open_tab` reads `team.context` for the pane it opened): the
/// lead's process proves nothing about that pane, so it stays that pane.
#[tokio::test]
async fn fork_smoke_agents_delegated_caller_is_not_redirected_to_the_requester() {
    let (mut server, _input, panes) = crew_server();
    let me = std::process::id();
    let lead = public(&server, panes[0]);
    let fixer = public(&server, panes[1]);
    // The lead's pane runs the requesting process; the new pane runs its
    // own shell.
    set_pane_pid(&mut server, panes[0], me);
    set_pane_pid(&mut server, panes[1], UNRELATED_PID);

    // Mid-request (the lead's peer is recorded): a delegated call for the
    // new pane.
    server.app.agents_model.caller_process = Some(me);
    let delegated = server.app.call_method(Method::AgentsActor(
        crate::api::schema::agents_model::AgentsActorParams {
            caller_pane: fixer.clone(),
            ..Default::default()
        },
    ));
    let Ok(crate::api::schema::ResponseResult::AgentsActor { actor }) = delegated else {
        panic!("delegated actor: {delegated:?}");
    };
    assert_eq!(actor.pane_id, fixer, "the delegated caller keeps its pane");
    // The outer request still has its own peer after the delegation.
    assert_eq!(server.app.agents_model.caller_process, Some(me));
    let resolved = server.app.resolve_caller_pane(&lead);
    assert_eq!(resolved, Some((1, panes[0])));
    server.app.agents_model.caller_process = None;
}

/// Interleaved requests: the lead's and the new agent's, each from its own
/// process, each resolve to their own pane; a request without a peer after
/// them finds no leftover process.
#[tokio::test]
async fn fork_smoke_agents_interleaved_callers_keep_their_own_panes() {
    let (mut server, _input, panes) = crew_server();
    let me = std::process::id();
    let lead = public(&server, panes[0]);
    let fixer = public(&server, panes[1]);
    set_pane_pid(&mut server, panes[0], me);
    set_pane_pid(&mut server, panes[1], UNRELATED_PID);

    for _ in 0..3 {
        let found = actor(&mut server, Some(me), &lead);
        assert_eq!(
            found["result"]["actor"]["pane_id"],
            lead.as_str(),
            "{found}"
        );
        // The new agent's process is not one this test can be (gone, or
        // not yet known): no proof against its own valid id.
        let found = actor(&mut server, Some(UNRELATED_PID + 7), &fixer);
        assert_eq!(
            found["result"]["actor"]["pane_id"],
            fixer.as_str(),
            "{found}"
        );
        let found = actor(&mut server, None, &fixer);
        assert_eq!(
            found["result"]["actor"]["pane_id"],
            fixer.as_str(),
            "{found}"
        );
    }
    // Deferred work after the lead's request (a launch settling, a queued
    // message) runs with no peer left over: the new pane stays itself.
    let _ = actor(&mut server, Some(me), &lead);
    assert_eq!(server.app.agents_model.caller_process, None);
    assert_eq!(server.app.resolve_caller_pane(&fixer), Some((1, panes[1])));
}

/// A valid id whose pane's process is not known yet (a fresh pane) is kept
/// even when the peer runs under another pane: nothing proves it is not the
/// caller's.
#[tokio::test]
async fn fork_smoke_agents_valid_caller_with_an_unknown_pane_process_is_kept() {
    let (mut server, _input, panes) = crew_server();
    let me = std::process::id();
    let fixer = public(&server, panes[1]);
    set_pane_pid(&mut server, panes[0], me);
    server.app.terminal_runtimes.remove(
        &server.app.state.workspaces[1]
            .pane_state(panes[1])
            .unwrap()
            .attached_terminal_id
            .clone(),
    );
    let kept = actor(&mut server, Some(me), &fixer);
    assert_eq!(kept["result"]["actor"]["pane_id"], fixer.as_str(), "{kept}");
}

/// A freshly opened agent (the server's launch record still pending) whose
/// agent herdr already detects is an agent caller: it may message others
/// during its first turn.
#[tokio::test]
async fn fork_smoke_agents_a_freshly_launched_detected_agent_is_an_agent_caller() {
    let (mut server, _input, panes) = crew_server();
    let fixer = public(&server, panes[1]);
    let now = std::time::Instant::now();
    terminal(&mut server, panes[1]).set_detected_state(None, AgentState::Unknown);
    terminal(&mut server, panes[1]).begin_managed_agent(
        "fixer".into(),
        Agent::Claude,
        now,
        std::time::Duration::from_secs(60),
        std::time::Duration::from_secs(600),
    );
    // Not detected yet: the launch alone does not make it an agent.
    let shell = actor(&mut server, None, &fixer);
    assert_eq!(shell["result"]["actor"]["live"], false, "{shell}");
    // Detected while its kickoff turn runs: an agent.
    terminal(&mut server, panes[1]).set_detected_state(Some(Agent::Claude), AgentState::Working);
    assert!(terminal(&mut server, panes[1]).managed_agent_launch_pending());
    let agent = actor(&mut server, None, &fixer);
    assert_eq!(agent["result"]["actor"]["live"], true, "{agent}");
    assert_eq!(agent["result"]["actor"]["kind"], "agent", "{agent}");
    // Another agent detected than the one launched: not this launch's.
    terminal(&mut server, panes[1]).set_detected_state(Some(Agent::Codex), AgentState::Working);
    let other = actor(&mut server, None, &fixer);
    assert_eq!(other["result"]["actor"]["live"], false, "{other}");
}

fn move_pane_to_new_tab(server: &mut HeadlessServer, pane_id: String, workspace_id: String) {
    let moved = public_api(
        server,
        Method::PaneMove(crate::api::schema::PaneMoveParams {
            pane_id,
            destination: crate::api::schema::PaneMoveDestination::NewTab {
                workspace_id: Some(workspace_id),
                label: None,
            },
            focus: false,
        }),
    );
    assert_eq!(moved["result"]["type"], "pane_move", "{moved}");
}

fn pane_index(server: &HeadlessServer, pane: crate::layout::PaneId) -> usize {
    server
        .app
        .state
        .workspaces
        .iter()
        .position(|ws| ws.pane_state(pane).is_some())
        .expect("live pane")
}

fn meta_aliases(server: &HeadlessServer, pane: crate::layout::PaneId) -> Vec<String> {
    let ws = &server.app.state.workspaces[pane_index(server, pane)];
    let terminal_id = &ws.pane_state(pane).unwrap().attached_terminal_id;
    server.app.state.terminals[terminal_id]
        .agent_meta()
        .public_aliases
        .clone()
}

#[tokio::test]
async fn fork_smoke_a_client_pane_focus_on_a_reused_workspace_id_focuses_the_live_pane() {
    let mut server = test_headless_server();
    let mut old = crate::workspace::Workspace::test_new("old");
    old.test_add_tab(Some("second"));
    let (first, second) = (old.tabs[0].root_pane, old.tabs[1].root_pane);
    let other = crate::workspace::Workspace::test_new("other");
    let stranger = other.tabs[0].root_pane;
    let old_id = old.id.clone();
    let other_id = other.id.clone();
    server.app.state.workspaces = vec![old, other];
    server.app.state.ensure_test_terminals();
    server.app.state.active = Some(1);
    server.app.state.selected = 1;
    server.app.state.mode = crate::app::Mode::Terminal;
    let first_id = server.app.public_pane_id(0, first).unwrap();
    let second_id = server.app.public_pane_id(0, second).unwrap();
    assert_eq!(first_id, format!("{old_id}:p1"));

    // Both panes leave `old`, which closes; their old ids stay aliases.
    move_pane_to_new_tab(&mut server, first_id.clone(), other_id.clone());
    move_pane_to_new_tab(&mut server, second_id.clone(), other_id.clone());
    assert!(server.app.parse_workspace_id(&old_id).is_none());
    assert_eq!(meta_aliases(&server, second), vec![second_id.clone()]);
    // An alias still names its pane while no live pane has the id.
    assert_eq!(
        server.app.parse_pane_id(&first_id).map(|(_, p)| p),
        Some(first)
    );

    // A restart reuses the closed workspace's id for a new group.
    let mut reused = crate::workspace::Workspace::test_new("herd+");
    reused.id = old_id.clone();
    let reused_root = reused.tabs[0].root_pane;
    server.app.state.workspaces.push(reused);
    server.app.state.ensure_test_terminals();
    // The live id wins over the stale alias even before it is dropped.
    assert_eq!(
        server.app.parse_pane_id(&first_id).map(|(_, p)| p),
        Some(reused_root)
    );
    server
        .app
        .state
        .remove_alias_shadowed_by_new_pane(reused_root);
    assert!(meta_aliases(&server, first).is_empty());

    // A pane that arrives in the reused group takes `<old>:p2`: the moved
    // pane's alias goes, live and from its meta.
    let stranger_id = server.app.public_pane_id(0, stranger).unwrap();
    move_pane_to_new_tab(&mut server, stranger_id.clone(), old_id.clone());
    let reused_idx = server.app.parse_workspace_id(&old_id).unwrap();
    assert_eq!(
        server.app.public_pane_id(reused_idx, stranger).as_deref(),
        Some(second_id.as_str())
    );
    assert!(meta_aliases(&server, second).is_empty());
    // Only the stranger's own old id is an alias now.
    assert_eq!(
        server
            .app
            .state
            .public_pane_id_aliases
            .iter()
            .map(|(id, pane)| (id.clone(), *pane))
            .collect::<Vec<_>>(),
        vec![(stranger_id.clone(), stranger)]
    );
    server.app.state.assert_invariants_for_test();

    // A client's PaneFocus on the reused ids focuses the live panes.
    let (control, _) = connect_matching_test_shell(&mut server, 71);
    let _ = control.recv().expect("snapshot");
    for (public_id, pane) in [(&second_id, stranger), (&first_id, reused_root)] {
        let focused = client_api(
            &mut server,
            71,
            Method::PaneFocus(crate::api::schema::PaneTarget {
                pane_id: public_id.clone(),
            }),
        );
        assert!(focused.get("error").is_none(), "{focused}");
        let target = server.shell_focus_target(71).expect("focus target");
        assert_eq!(target.pane_id, pane, "{public_id}");
        assert_eq!(target.workspace_index, reused_idx, "{public_id}");
    }
    shutdown_test_runtimes(&mut server);
}

/// Fork (agents show): a second team group `far` with one Claude agent
/// named `far`; answers its pane.
fn add_far_team(server: &mut HeadlessServer) -> crate::layout::PaneId {
    server
        .app
        .state
        .workspaces
        .push(crate::workspace::Workspace::test_new("far"));
    server.app.state.ensure_test_terminals();
    let far = server.app.state.workspaces[2].tabs[0].root_pane;
    let terminal_id = server.app.state.workspaces[2]
        .pane_state(far)
        .unwrap()
        .attached_terminal_id
        .clone();
    let terminal = server.app.state.terminals.get_mut(&terminal_id).unwrap();
    terminal.set_detected_state(Some(Agent::Claude), AgentState::Idle);
    terminal.set_agent_name("far".into());
    let workspace_id = server.app.state.workspaces[2].id.clone();
    let made = public_api(
        server,
        Method::TeamMake(TeamMakeParams {
            workspace_id,
            purpose: None,
            caller_pane: None,
        }),
    );
    assert_eq!(made["result"]["type"], "team_reply", "{made}");
    far
}

/// The pane's agent starts a turn its user submitted.
fn user_turn_on(server: &mut HeadlessServer, ws_idx: usize, pane: crate::layout::PaneId) {
    let id = server.app.state.workspaces[ws_idx]
        .pane_state(pane)
        .unwrap()
        .attached_terminal_id
        .clone();
    let turn = server.app.state.terminals.get_mut(&id).unwrap().turn_mut();
    let now = std::time::Instant::now();
    turn.note_input(
        &InputSource::Client {
            submit: true,
            attach: false,
        },
        now,
    );
    turn.on_status_edge(EdgeStatus::Idle, EdgeStatus::Working, false, now, 1);
}

/// The focused tab of the newest client shell snapshot sent so far.
fn last_snapshot_tab(control: &std::sync::mpsc::Receiver<Vec<u8>>) -> Option<String> {
    let mut tab = None;
    while let Ok(bytes) = control.recv_timeout(std::time::Duration::from_millis(100)) {
        if let ServerMessage::EndpointControl { kind, data } = read_server_message(bytes) {
            if kind == crate::protocol::endpoint::ENDPOINT_SNAPSHOT_KIND {
                let snapshot: Box<crate::protocol::ClientShellSnapshot> =
                    serde_json::from_str(&data).unwrap();
                tab = snapshot.focused_tab_id;
            }
        }
    }
    tab
}

fn show(server: &mut HeadlessServer, caller: &str, target: &str) -> serde_json::Value {
    public_api(
        server,
        Method::AgentsShow(crate::api::schema::agents_model::AgentsShowParams {
            caller_pane: Some(caller.to_string()),
            target: target.into(),
        }),
    )
}

/// Fork (agents show): in its user's turn, an agent shows the user another
/// team's agent: only the foreground client shell moves there (not the
/// client that connected last), as its own visit, so the tab's agent card
/// clears; the other client stays where it was; the action log names it.
#[tokio::test]
async fn fork_smoke_agents_show_moves_only_the_foreground_client_as_its_visit() {
    let (mut server, _input, panes) = crew_server();
    let far = add_far_team(&mut server);
    let dir = temp_dir("show");
    server.app.agents_model.dir = Some(dir.clone());
    let bucket_tab = server.app.public_tab_id(0, 0).unwrap();
    let far_tab = server.app.public_tab_id(2, 0).unwrap();
    let far_pane = server.app.public_pane_id(2, far).unwrap();
    let (user, _user_render) = connect_test_shell(&mut server, 71, 80, 23);
    let (other, _other_render) = connect_test_shell(&mut server, 72, 80, 23);
    for client in [71, 72] {
        assert!(server.focus_shell_client_on_tab(client, &bucket_tab));
    }
    // The user works in the first window.
    server.promote_client_to_foreground(71);
    assert_eq!(server.foreground_client_id, Some(71));
    let card = public_api(
        &mut server,
        Method::AgentNotify(crate::api::schema::AgentNotifyParams {
            caller_pane: far_pane.clone(),
            kind: crate::api::schema::AgentNoticeKind::Question,
            title: "look at me".into(),
            body: None,
        }),
    );
    assert_eq!(card["result"]["outcome"], "shown", "{card}");
    server.render_and_stream();
    let _ = (last_snapshot_tab(&user), last_snapshot_tab(&other));

    let listed = |server: &mut HeadlessServer| {
        public_api(
            server,
            Method::AgentNotices(crate::api::schema::EmptyParams::default()),
        )["result"]["notices"]
            .clone()
    };
    assert_eq!(listed(&mut server).as_array().map(Vec::len), Some(1));
    let lead = public(&server, panes[0]);
    user_turn_on(&mut server, 1, panes[0]);
    let shown = show(&mut server, &lead, "far");
    assert_eq!(
        shown["result"]["tab"]["tab_id"],
        far_tab.as_str(),
        "{shown}"
    );
    assert_eq!(
        server.shell_tab_id_for_client(71).as_deref(),
        Some(far_tab.as_str())
    );
    assert_eq!(
        server.shell_tab_id_for_client(72).as_deref(),
        Some(bucket_tab.as_str()),
        "the other window stays put"
    );
    assert_eq!(
        server.app.state.active,
        Some(2),
        "the default target follows"
    );
    // The user's own visit: the far tab's card is seen.
    assert_eq!(
        listed(&mut server),
        serde_json::json!([]),
        "the card is seen"
    );
    server.render_and_stream();
    assert_eq!(last_snapshot_tab(&user).as_deref(), Some(far_tab.as_str()));
    assert_ne!(
        last_snapshot_tab(&other).as_deref(),
        Some(far_tab.as_str()),
        "the other window is not sent the far tab"
    );
    assert_eq!(
        server.shell_tab_id_for_client(72).as_deref(),
        Some(bucket_tab.as_str())
    );
    let log = crate::agents_model::actions_log::read_tail(&dir, 1);
    assert_eq!(log[0].action, "show");
    assert_eq!(log[0].outcome, AgentsActionOutcome::Ok);
    assert_eq!(log[0].actor_pane.as_deref(), Some(lead.as_str()));
    assert_eq!(log[0].target_tab.as_deref(), Some(far_tab.as_str()));
    let _ = std::fs::remove_dir_all(dir);
    shutdown_test_runtimes(&mut server);
}

/// Fork (machine tabs): the user's client has this server as one of its
/// machines and shows another one (its surface here is inactive): an agent
/// here moves nothing and is told so (`no_client`), also though that client
/// was the one last used here; shown again, the same request moves it.
#[tokio::test]
async fn fork_smoke_agents_show_never_takes_the_view_off_another_machine() {
    let (mut server, _input, panes) = crew_server();
    add_far_team(&mut server);
    let dir = temp_dir("show-machine");
    server.app.agents_model.dir = Some(dir.clone());
    let bucket_tab = server.app.public_tab_id(0, 0).unwrap();
    let far_tab = server.app.public_tab_id(2, 0).unwrap();
    let (user, _user_render) = connect_test_shell(&mut server, 71, 80, 23);
    assert!(server.focus_shell_client_on_tab(71, &bucket_tab));
    server.promote_client_to_foreground(71);
    let lead = public(&server, panes[0]);
    user_turn_on(&mut server, 1, panes[0]);
    let boot_id = server.client_shell_boot_id.clone();
    let surface = |server: &mut HeadlessServer, active: bool| {
        server.handle_server_event(ServerEvent::ClientShellEndpointRequest {
            client_id: 71,
            boot_id: boot_id.clone(),
            request: Box::new(crate::api::schema::Request {
                id: format!("surface-{active}"),
                method: Method::ClientShellSurfaceSet(
                    crate::api::schema::ClientShellSurfaceSetParams { active },
                ),
            }),
        });
        server.render_and_stream();
    };

    surface(&mut server, false);
    let _ = last_snapshot_tab(&user);
    for foreground in [server.foreground_client_id, Some(71)] {
        server.foreground_client_id = foreground;
        let refused = show(&mut server, &lead, "far");
        assert_eq!(refused["error"]["code"], "no_client", "{refused}");
        assert!(
            refused["error"]["message"]
                .as_str()
                .is_some_and(|message| message.contains("another machine")),
            "{refused}"
        );
        assert_eq!(
            server.shell_tab_id_for_client(71).as_deref(),
            Some(bucket_tab.as_str()),
            "its place here stays too"
        );
        server.render_and_stream();
        assert_ne!(last_snapshot_tab(&user).as_deref(), Some(far_tab.as_str()));
    }

    surface(&mut server, true);
    server.promote_client_to_foreground(71);
    let shown = show(&mut server, &lead, "far");
    assert_eq!(
        shown["result"]["tab"]["tab_id"],
        far_tab.as_str(),
        "{shown}"
    );
    let _ = std::fs::remove_dir_all(dir);
    shutdown_test_runtimes(&mut server);
}

/// Fork (agents show): outside its user's turn an agent moves no view
/// (`non_user_turn`, logged); the coordinator shows a tab in its user's
/// turn; an unknown target is `not_found`; with no client shell attached a
/// show the policy allows answers `no_client`.
#[tokio::test]
async fn fork_smoke_agents_show_needs_the_users_turn_and_a_client() {
    let (mut server, _input, panes) = crew_server();
    let far = add_far_team(&mut server);
    let dir = temp_dir("show-refused");
    server.app.agents_model.dir = Some(dir.clone());
    let lead = public(&server, panes[0]);
    let far_tab = server.app.public_tab_id(2, 0).unwrap();
    let far_pane = server.app.public_pane_id(2, far).unwrap();

    // No client yet: the turn is checked first, then the client.
    let refused = show(&mut server, &lead, &far_pane);
    assert_eq!(refused["error"]["code"], "non_user_turn", "{refused}");
    assert!(
        refused["error"]["message"]
            .as_str()
            .is_some_and(|hint| hint.contains("not your user")),
        "{refused}"
    );
    user_turn_on(&mut server, 1, panes[0]);
    let none = show(&mut server, &lead, &far_pane);
    assert_eq!(none["error"]["code"], "no_client", "{none}");
    let log = crate::agents_model::actions_log::read_tail(&dir, 2);
    assert_eq!(
        log.iter().map(|entry| entry.outcome).collect::<Vec<_>>(),
        [AgentsActionOutcome::Failed, AgentsActionOutcome::Denied],
        "newest first"
    );

    let (_control, _render) = connect_test_shell(&mut server, 73, 80, 23);
    let bucket_tab = server.app.public_tab_id(0, 0).unwrap();
    assert!(server.focus_shell_client_on_tab(73, &bucket_tab));
    let ghost = show(&mut server, &lead, "ghost");
    assert_eq!(ghost["error"]["code"], "not_found", "{ghost}");
    assert_eq!(
        server.shell_tab_id_for_client(73).as_deref(),
        Some(bucket_tab.as_str())
    );

    // The coordinator (the bucket's first pane) acts for its user.
    let coordinator_pane = server.app.state.workspaces[0].tabs[0].root_pane;
    let coordinator_terminal = server.app.state.workspaces[0]
        .pane_state(coordinator_pane)
        .unwrap()
        .attached_terminal_id
        .clone();
    server.app.state.coordinator_terminal_id = Some(coordinator_terminal.clone());
    server
        .app
        .state
        .terminals
        .get_mut(&coordinator_terminal)
        .unwrap()
        .set_detected_state(Some(Agent::Claude), AgentState::Idle);
    let coordinator = server.app.public_pane_id(0, coordinator_pane).unwrap();
    let refused = show(&mut server, &coordinator, "far");
    assert_eq!(refused["error"]["code"], "non_user_turn", "{refused}");
    assert_eq!(
        server.shell_tab_id_for_client(73).as_deref(),
        Some(bucket_tab.as_str())
    );
    user_turn_on(&mut server, 0, coordinator_pane);
    let shown = show(&mut server, &coordinator, "far");
    assert_eq!(
        shown["result"]["tab"]["tab_id"],
        far_tab.as_str(),
        "{shown}"
    );
    assert_eq!(
        server.shell_tab_id_for_client(73).as_deref(),
        Some(far_tab.as_str())
    );
    let _ = std::fs::remove_dir_all(dir);
    shutdown_test_runtimes(&mut server);
}

/// Fork (agents show): while the user types in another pane of the window
/// that would move (the focused pane), a show is refused `user_typing`,
/// logged as denied, and nothing moves; without recent input it goes
/// through; the user's input in the caller's own pane (their "show me X")
/// does not hold it back.
#[tokio::test]
async fn fork_smoke_agents_show_waits_while_the_user_types_in_another_pane() {
    let (mut server, _input, panes) = crew_server();
    add_far_team(&mut server);
    let dir = temp_dir("show-typing");
    server.app.agents_model.dir = Some(dir.clone());
    let (lead, fixer) = (public(&server, panes[0]), public(&server, panes[1]));
    let fixer_tab = server.app.public_tab_id(1, 1).unwrap();
    let far_tab = server.app.public_tab_id(2, 0).unwrap();
    let (_control, _render) = connect_test_shell(&mut server, 81, 80, 23);
    user_turn_on(&mut server, 1, panes[0]);
    user_turn_on(&mut server, 1, panes[1]);

    // No recent input in the focused pane: shown.
    assert!(server.focus_shell_client_on_tab(81, &fixer_tab));
    let shown = show(&mut server, &lead, "far");
    assert_eq!(
        shown["result"]["tab"]["tab_id"],
        far_tab.as_str(),
        "{shown}"
    );
    assert!(server.focus_shell_client_on_tab(81, &fixer_tab));

    // The user types in the fixer's pane, the one the window shows.
    server.handle_server_event(ServerEvent::ClientShellPaneInput {
        client_id: 81,
        pane_id: fixer.clone(),
        events: vec![crate::protocol::ClientPaneInputEvent::TextCommit(
            "half a thought".into(),
        )],
    });
    let refused = show(&mut server, &lead, "far");
    assert_eq!(refused["error"]["code"], "user_typing", "{refused}");
    assert!(
        refused["error"]["message"]
            .as_str()
            .is_some_and(|hint| hint.contains("typing in another pane")),
        "{refused}"
    );
    assert_eq!(
        server.shell_tab_id_for_client(81).as_deref(),
        Some(fixer_tab.as_str()),
        "nothing moved"
    );
    let log = crate::agents_model::actions_log::read_tail(&dir, 1);
    assert_eq!(log[0].action, "show");
    assert_eq!(log[0].outcome, AgentsActionOutcome::Denied);
    assert_eq!(log[0].code.as_deref(), Some("user_typing"));

    // The same input is the fixer's own request when the fixer asks.
    let shown = show(&mut server, &fixer, "far");
    assert_eq!(
        shown["result"]["tab"]["tab_id"],
        far_tab.as_str(),
        "{shown}"
    );
    assert_eq!(
        server.shell_tab_id_for_client(81).as_deref(),
        Some(far_tab.as_str())
    );
    let _ = std::fs::remove_dir_all(dir);
    shutdown_test_runtimes(&mut server);
}

/// External sources: the socket peer decides. A source's process under a
/// herdr pane is refused `from_pane` before its token is looked at; the
/// same call from a process outside every pane is checked as the source.
#[tokio::test]
async fn fork_smoke_an_external_source_inside_a_pane_is_refused_by_its_process() {
    let (mut server, _input, panes) = crew_server();
    let me = std::process::id();
    let dir = std::env::temp_dir().join(format!("herdr-source-smoke-{me}-{}", line!()));
    let path = dir.join("relay.token");
    crate::app::external_messages::token::write_token(&path, true, None).expect("token");
    let token = crate::app::external_messages::token::read_token(&path).expect("token");
    server
        .app
        .external_sources
        .set_config(crate::config::MessagesConfig {
            sources: vec![crate::config::MessageSourceConfig {
                name: "relay".into(),
                targets: vec!["fixer".into()],
                token_file: Some(path.display().to_string()),
                rate_per_10m: None,
            }],
        });
    // The test may run in a herdr pane itself: no ancestor is herdr's here.
    server.app.external_sources.herdr_pids_for_test = Some(Vec::new());
    let send = |server: &mut HeadlessServer, peer: Option<u32>, token: &str| {
        api_from(
            server,
            peer,
            Method::MessagesSendExternal(
                crate::api::schema::messages::MessagesSendExternalParams {
                    source: "relay".into(),
                    token: crate::api::schema::messages::SourceToken(token.into()),
                    to: "nobody".into(),
                    text: "hi".into(),
                    data: None,
                    quiet: false,
                },
            ),
        )
    };
    // No peer (an in-process request): herdr cannot place it.
    assert_eq!(
        send(&mut server, None, &token)["error"]["code"],
        "from_pane"
    );
    // The caller's own process runs a pane.
    set_pane_pid(&mut server, panes[0], me);
    let refused = send(&mut server, Some(me), "wrong");
    assert_eq!(refused["error"]["code"], "from_pane", "{refused}");
    // Outside every pane: the token, then the target, are checked.
    set_pane_pid(&mut server, panes[0], UNRELATED_PID);
    assert_eq!(
        send(&mut server, Some(me), "wrong")["error"]["code"],
        "bad_token"
    );
    let reply = send(&mut server, Some(me), &token);
    assert_eq!(reply["error"]["code"], "target_not_allowed", "{reply}");
    let _ = std::fs::remove_dir_all(&dir);
}

// ----- forked and backgrounded Claude conversations -------------------------

const FORK_OLD: &str = "a1111111-1111-4111-8111-111111111111";
const FORK_NEW: &str = "b2222222-2222-4222-8222-222222222222";

/// A Claude `SessionStart` report of `id` for `pane_id` from `peer`, with
/// the hook's optional fields in `extra` (an older hook sends none).
fn report_claude_session(
    server: &mut HeadlessServer,
    peer: Option<u32>,
    pane_id: &str,
    id: &str,
    start_source: &str,
    extra: serde_json::Value,
) -> serde_json::Value {
    let mut params = serde_json::json!({
        "pane_id": pane_id,
        "source": "herdr:claude",
        "agent": "claude",
        "seq": crate::codex_sessions::now_unix_ms(),
        "agent_session_id": id,
        "session_start_source": start_source,
    });
    if let (Some(params), Some(extra)) = (params.as_object_mut(), extra.as_object()) {
        params.extend(extra.clone());
    }
    let params = serde_json::from_value(params).expect("session report params");
    api_from(server, peer, Method::PaneReportAgentSession(params))
}

/// The fixer pane tracks Claude session `FORK_OLD` of `project`.
fn fixer_tracking_old(
    project: &crate::agent_session_chain::test_support::Project,
) -> (HeadlessServer, Vec<crate::layout::PaneId>, String) {
    let (mut server, _input, panes) = crew_server();
    terminal(&mut server, panes[1]).set_persisted_agent_session(project.session(FORK_OLD));
    let fixer = public(&server, panes[1]);
    (server, panes, fixer)
}

/// Characterization (before the fork fix): what a session report from the
/// pane's own process, or with no socket peer, does to a tracked session.
#[tokio::test]
async fn fork_smoke_agents_claude_session_reports_from_the_pane_rebind_it() {
    let project = crate::agent_session_chain::test_support::Project::new("smoke-own-report");
    project.session_file(FORK_OLD, None);
    project.session_file(FORK_NEW, None);
    let me = std::process::id();
    for (peer, start) in [(Some(me), "resume"), (Some(me), "clear"), (None, "resume")] {
        let (mut server, panes, fixer) = fixer_tracking_old(&project);
        set_pane_pid(&mut server, panes[1], me);
        let landed = report_claude_session(
            &mut server,
            peer,
            &fixer,
            FORK_NEW,
            start,
            Default::default(),
        );
        assert_eq!(landed["result"]["type"], "ok", "{landed}");
        assert_eq!(
            reported_session(&mut server, panes[1]).as_deref(),
            Some(FORK_NEW),
            "{start} from {peer:?} rebinds the pane"
        );
    }
}

/// A `fork` is followed only when the pane's own process made it (before
/// the fix a fork was always ignored); other reports from outside the pane
/// apply as before.
#[tokio::test]
async fn fork_smoke_agents_claude_fork_is_followed_only_from_the_pane() {
    let project = crate::agent_session_chain::test_support::Project::new("smoke-fork-own");
    project.session_file(FORK_OLD, None);
    project.session_file(FORK_NEW, None);
    let me = std::process::id();

    let (mut server, panes, fixer) = fixer_tracking_old(&project);
    set_pane_pid(&mut server, panes[1], me);
    let landed = report_claude_session(
        &mut server,
        Some(me),
        &fixer,
        FORK_NEW,
        "fork",
        Default::default(),
    );
    assert_eq!(landed["result"]["type"], "ok", "{landed}");
    assert_eq!(
        reported_session(&mut server, panes[1]).as_deref(),
        Some(FORK_NEW),
        "a fork the pane's own process made is followed"
    );

    let (mut server, panes, fixer) = fixer_tracking_old(&project);
    set_pane_pid(&mut server, panes[1], UNRELATED_PID);
    let ignored = report_claude_session(
        &mut server,
        Some(me),
        &fixer,
        FORK_NEW,
        "fork",
        Default::default(),
    );
    assert_eq!(ignored["result"]["type"], "ok", "{ignored}");
    assert_eq!(
        reported_session(&mut server, panes[1]).as_deref(),
        Some(FORK_OLD),
        "a fork from outside the pane is ignored"
    );

    // Other reports from outside the pane keep today's rules (a Claude in
    // tmux or screen runs outside the pane's process tree).
    for start in ["resume", "clear"] {
        let (mut server, panes, fixer) = fixer_tracking_old(&project);
        set_pane_pid(&mut server, panes[1], UNRELATED_PID);
        report_claude_session(
            &mut server,
            Some(me),
            &fixer,
            FORK_NEW,
            start,
            Default::default(),
        );
        assert_eq!(
            reported_session(&mut server, panes[1]).as_deref(),
            Some(FORK_NEW),
            "a {start} from outside the pane applies as before"
        );
    }

    // A fork herdr cannot place (no socket peer) is not followed either.
    let (mut server, panes, fixer) = fixer_tracking_old(&project);
    set_pane_pid(&mut server, panes[1], me);
    report_claude_session(
        &mut server,
        None,
        &fixer,
        FORK_NEW,
        "fork",
        Default::default(),
    );
    assert_eq!(
        reported_session(&mut server, panes[1]).as_deref(),
        Some(FORK_OLD)
    );
}

/// Claude's background host reports as whichever pane started its daemon:
/// its reports never move a pane, even from inside it, unless the pane's
/// own transcript says its conversation went on in that session.
#[tokio::test]
async fn fork_smoke_agents_claude_background_host_report_never_moves_the_pane() {
    let project = crate::agent_session_chain::test_support::Project::new("smoke-bg-report");
    project.session_file(FORK_OLD, None);
    project.session_file(FORK_NEW, None);
    let me = std::process::id();
    let background = serde_json::json!({"session_kind": "bg", "bg_source": "spare"});
    for (pane_pid, start) in [(me, "resume"), (me, "fork"), (UNRELATED_PID, "resume")] {
        let (mut server, panes, fixer) = fixer_tracking_old(&project);
        set_pane_pid(&mut server, panes[1], pane_pid);
        let ignored = report_claude_session(
            &mut server,
            Some(me),
            &fixer,
            FORK_NEW,
            start,
            background.clone(),
        );
        assert_eq!(ignored["result"]["type"], "ok", "{ignored}");
        assert_eq!(
            reported_session(&mut server, panes[1]).as_deref(),
            Some(FORK_OLD),
            "a background {start} keeps the pane's conversation"
        );
    }
    // A pane with no conversation yet is not given one either.
    let (mut server, _input, panes) = crew_server();
    set_pane_pid(&mut server, panes[1], me);
    let fixer = public(&server, panes[1]);
    report_claude_session(
        &mut server,
        Some(me),
        &fixer,
        FORK_NEW,
        "resume",
        background,
    );
    assert_eq!(reported_session(&mut server, panes[1]), None);
}

/// The pane's conversation was backgrounded (its transcript ends on a
/// `continued-in` record): the background host's report of the new
/// session is followed, from wherever it came.
#[tokio::test]
async fn fork_smoke_agents_claude_report_of_the_session_a_conversation_went_on_in_is_followed() {
    let project = crate::agent_session_chain::test_support::Project::new("smoke-bg-continued");
    project.session_file(FORK_OLD, Some(FORK_NEW));
    project.session_file(FORK_NEW, None);
    let me = std::process::id();
    let (mut server, panes, fixer) = fixer_tracking_old(&project);
    set_pane_pid(&mut server, panes[1], UNRELATED_PID);
    let landed = report_claude_session(
        &mut server,
        Some(me),
        &fixer,
        FORK_NEW,
        "fork",
        serde_json::json!({"session_kind": "bg", "bg_source": "slash"}),
    );
    assert_eq!(landed["result"]["type"], "ok", "{landed}");
    assert_eq!(
        reported_session(&mut server, panes[1]).as_deref(),
        Some(FORK_NEW)
    );
}

/// A continuation another pane already records is not taken (two panes
/// recording one session make session lookups ambiguous), on the report
/// path and the context reader's alike.
#[tokio::test]
async fn fork_smoke_agents_claude_continuation_another_pane_records_is_refused() {
    let project = crate::agent_session_chain::test_support::Project::new("smoke-dup-follow");
    project.session_file(FORK_OLD, Some(FORK_NEW));
    project.session_file(FORK_NEW, None);
    let me = std::process::id();
    let (mut server, panes, fixer) = fixer_tracking_old(&project);
    terminal(&mut server, panes[0]).set_persisted_agent_session(project.session(FORK_NEW));
    set_pane_pid(&mut server, panes[1], me);
    report_claude_session(
        &mut server,
        Some(me),
        &fixer,
        FORK_NEW,
        "fork",
        serde_json::json!({"session_kind": "bg"}),
    );
    assert_eq!(
        reported_session(&mut server, panes[1]).as_deref(),
        Some(FORK_OLD)
    );
    let terminal_id = server.app.state.workspaces[1]
        .pane_state(panes[1])
        .unwrap()
        .attached_terminal_id
        .clone();
    assert!(!server.app.follow_continued_agent_session(
        &terminal_id,
        FORK_OLD,
        project.session(FORK_NEW)
    ));
    assert_eq!(
        reported_session(&mut server, panes[1]).as_deref(),
        Some(FORK_OLD)
    );
    server.app.state.assert_invariants_for_test();
}

const SERVE: &str = "c3333333-3333-4333-8333-333333333333";
const FOURTH: &str = "d4444444-4444-4444-8444-444444444444";

/// Two Claude panes for the background-host incident: the lead tracks
/// `FORK_OLD`, whose transcript says it went on in `FORK_NEW`; the fixer
/// tracks `SERVE` and its Claude started Claude's background-host daemon,
/// so the daemon's workers (this test process, listed in the roster as the
/// host running `FORK_NEW`) run inside the fixer's pane.
fn background_incident(
    project: &crate::agent_session_chain::test_support::Project,
) -> (HeadlessServer, crate::layout::PaneId, crate::layout::PaneId) {
    project.session_file(SERVE, None);
    project.session_file(FORK_OLD, Some(FORK_NEW));
    project.session_file(FORK_NEW, None);
    let host = HostTree::of_this_process();
    let (mut server, _input, panes) = crew_server();
    let (lead, fixer) = (panes[0], panes[1]);
    terminal(&mut server, lead).set_persisted_agent_session(project.session(FORK_OLD));
    terminal(&mut server, fixer).set_persisted_agent_session(project.session(SERVE));
    set_pane_pid(&mut server, fixer, host.spawner);
    set_pane_pid(&mut server, lead, UNRELATED_PID);
    crate::agent_session_chain::test_support::use_roster(None);
    crate::agent_session_chain::test_support::write_host_roster(
        project,
        host.daemon,
        &[(FORK_NEW, host.host, host.worker)],
    );
    (server, lead, fixer)
}

/// The test process's own chain, read as Claude's background host: this
/// process is a worker, its parent the worker's `--bg-pty-host`, the next
/// the daemon, and the one above that the Claude (pane) that started it.
/// Four distinct live pids, as in the incident.
struct HostTree {
    worker: u32,
    host: u32,
    daemon: u32,
    spawner: u32,
}

impl HostTree {
    fn of_this_process() -> Self {
        let chain = crate::platform::process_ancestry(std::process::id());
        assert!(
            chain.len() >= 4,
            "the test needs four processes in its ancestry: {chain:?}"
        );
        Self {
            worker: chain[0],
            host: chain[1],
            daemon: chain[2],
            spawner: chain[3],
        }
    }
}

/// Incident 2026-12-14 (session binding): the background-host daemon was
/// started by the fixer's Claude, so a worker carries the fixer's
/// HERDR_PANE_ID and runs inside its process tree, and Claude drops
/// CLAUDE_CODE_SESSION_KIND from the hooks it runs. The lead backgrounded
/// its conversation (a claimed spare forked it into `FORK_NEW`; the lead's
/// transcript ends on continued-in `FORK_NEW`). The worker's
/// SessionStart(fork), sent as the fixer with no session_kind from inside
/// its tree, used to move the fixer onto `FORK_NEW` (a fork "from inside
/// the pane"), after which the lead could never follow. The report comes
/// from Claude's background host (its process passes a roster worker): the
/// fixer keeps its conversation and the lead, whose chain names the
/// session, follows it; the worker's later reports and herdr_agents calls
/// are the lead's.
#[tokio::test]
async fn fork_smoke_agents_claude_spare_claimed_for_another_pane_binds_that_pane() {
    let project = crate::agent_session_chain::test_support::Project::new("smoke-bg-claimed");
    let (mut server, lead, fixer) = background_incident(&project);
    let me = std::process::id();
    let fixer_id = public(&server, fixer);
    let lead_id = public(&server, lead);
    let landed = report_claude_session(
        &mut server,
        Some(me),
        &fixer_id,
        FORK_NEW,
        "fork",
        Default::default(),
    );
    assert_eq!(landed["result"]["type"], "ok", "{landed}");
    assert_eq!(
        reported_session(&mut server, fixer).as_deref(),
        Some(SERVE),
        "the daemon's spawner keeps its own conversation"
    );
    assert_eq!(
        reported_session(&mut server, lead).as_deref(),
        Some(FORK_NEW),
        "the pane whose conversation went on in the session follows it"
    );
    server.app.state.assert_invariants_for_test();

    // The worker's next session report (a compaction) is the lead's too.
    report_claude_session(
        &mut server,
        Some(me),
        &fixer_id,
        FORK_NEW,
        "compact",
        Default::default(),
    );
    assert_eq!(reported_session(&mut server, fixer).as_deref(), Some(SERVE));
    assert_eq!(
        reported_session(&mut server, lead).as_deref(),
        Some(FORK_NEW)
    );
    // Its herdr_agents server runs with the fixer's pane id in the same
    // tree: the caller is the lead.
    let found = actor(&mut server, Some(me), &fixer_id);
    assert_eq!(found["result"]["actor"]["pane_id"], lead_id, "{found}");
    server.app.state.assert_invariants_for_test();
    crate::agent_session_chain::test_support::use_roster(None);
}

/// The panes' foreground Claude processes: the lead's was launched with
/// `--resume FORK_OLD`, the fixer's with `--resume SERVE`.
fn incident_argvs(
    server: &mut HeadlessServer,
    lead: crate::layout::PaneId,
    fixer: crate::layout::PaneId,
) {
    for (pane, session) in [(lead, FORK_OLD), (fixer, SERVE)] {
        let id = terminal(server, pane).id.clone();
        server.app.agents_model.test_process_argvs.insert(
            id,
            vec![vec!["claude".into(), "--resume".into(), session.into()]],
        );
    }
}

fn rebind(
    server: &mut HeadlessServer,
    target: &str,
    session: Option<&str>,
    force: bool,
) -> serde_json::Value {
    public_api(
        server,
        Method::AgentRebind(crate::api::schema::agent_rebind::AgentRebindParams {
            target: target.into(),
            session: session.map(str::to_string),
            force,
        }),
    )
}

/// The state the incident left (the fixer bound to the lead's
/// continuation), repaired with `agent.rebind`: the lead's own process and
/// chain name `FORK_NEW`, the fixer's names `SERVE`, so the session moves
/// back and the fixer is re-bound to its own; a session the holder's own
/// process names is taken only with `force`.
#[tokio::test]
async fn fork_smoke_agents_rebind_moves_a_session_back_to_the_pane_whose_process_runs_it() {
    let project = crate::agent_session_chain::test_support::Project::new("smoke-rebind");
    let (mut server, lead, fixer) = background_incident(&project);
    crate::agent_session_chain::test_support::use_roster(None);
    terminal(&mut server, fixer).set_persisted_agent_session(project.session(FORK_NEW));
    incident_argvs(&mut server, lead, fixer);
    let (lead_id, fixer_id) = (public(&server, lead), public(&server, fixer));

    let done = rebind(&mut server, &lead_id, None, false);
    assert_eq!(done["result"]["type"], "agent_rebind", "{done}");
    let result = &done["result"]["rebind"];
    assert_eq!(result["session"], FORK_NEW, "{done}");
    assert_eq!(result["from"], FORK_OLD, "{done}");
    assert_eq!(result["changed"], true, "{done}");
    assert_eq!(result["released"][0]["pane_id"], fixer_id, "{done}");
    assert_eq!(result["released"][0]["session"], SERVE, "{done}");
    assert_eq!(
        reported_session(&mut server, lead).as_deref(),
        Some(FORK_NEW)
    );
    assert_eq!(reported_session(&mut server, fixer).as_deref(), Some(SERVE));
    server.app.state.assert_invariants_for_test();

    // Again: nothing to do.
    let again = rebind(&mut server, &lead_id, None, false);
    assert_eq!(again["result"]["rebind"]["changed"], false, "{again}");

    // The lead's own process names FORK_NEW: not taken without force.
    let held = rebind(&mut server, &fixer_id, Some(FORK_NEW), false);
    assert_eq!(held["error"]["code"], "session_held", "{held}");
    assert_eq!(reported_session(&mut server, fixer).as_deref(), Some(SERVE));
    let forced = rebind(&mut server, &fixer_id, Some(FORK_NEW), true);
    assert_eq!(forced["result"]["rebind"]["session"], FORK_NEW, "{forced}");
    assert_eq!(
        forced["result"]["rebind"]["released"][0]["pane_id"], lead_id,
        "{forced}"
    );
    assert_eq!(reported_session(&mut server, lead), None);
    server.app.state.assert_invariants_for_test();

    let bad = rebind(&mut server, &fixer_id, Some("not a session"), false);
    assert_eq!(bad["error"]["code"], "invalid_session", "{bad}");
}

/// A pane bound to its own session does not move to a session whose
/// reporting process runs in another pane's tree; a report from the
/// pane's own process moves a session another pane recorded to it.
#[tokio::test]
async fn fork_smoke_agents_claude_session_bound_once_moves_only_to_its_own_process() {
    let project = crate::agent_session_chain::test_support::Project::new("smoke-bound-once");
    project.session_file(SERVE, None);
    project.session_file(FORK_OLD, None);
    project.session_file(FORK_NEW, None);
    let me = std::process::id();
    let (mut server, _input, panes) = crew_server();
    let (lead, fixer) = (panes[0], panes[1]);
    terminal(&mut server, lead).set_persisted_agent_session(project.session(FORK_OLD));
    terminal(&mut server, fixer).set_persisted_agent_session(project.session(SERVE));
    set_pane_pid(&mut server, fixer, me);
    set_pane_pid(&mut server, lead, UNRELATED_PID);
    let lead_id = public(&server, lead);
    let fixer_id = public(&server, fixer);

    // A resume naming the lead, sent from inside the fixer's tree.
    report_claude_session(
        &mut server,
        Some(me),
        &lead_id,
        FORK_NEW,
        "resume",
        Default::default(),
    );
    assert_eq!(
        reported_session(&mut server, lead).as_deref(),
        Some(FORK_OLD),
        "a bound pane does not move to another pane's process"
    );

    // The lead recorded SERVE wrongly; the fixer's own process reports it.
    terminal(&mut server, fixer).release_agent_session(SERVE);
    terminal(&mut server, lead).set_persisted_agent_session(project.session(SERVE));
    report_claude_session(
        &mut server,
        Some(me),
        &fixer_id,
        SERVE,
        "resume",
        Default::default(),
    );
    assert_eq!(
        reported_session(&mut server, fixer).as_deref(),
        Some(SERVE),
        "the pane whose process runs the session takes it"
    );
    assert_eq!(reported_session(&mut server, lead), None);
    server.app.state.assert_invariants_for_test();
}

/// A worker of Claude's background host whose session no pane holds (and
/// no pane's chain names) is no pane's: its report binds nothing, and its
/// herdr_agents server is not the daemon-starting pane it inherited.
#[tokio::test]
async fn fork_smoke_agents_an_unheld_background_worker_is_no_panes() {
    let project = crate::agent_session_chain::test_support::Project::new("smoke-bg-unheld");
    let (mut server, lead, fixer) = background_incident(&project);
    let host = HostTree::of_this_process();
    // The worker runs a fourth conversation, nobody's.
    crate::agent_session_chain::test_support::write_host_roster(
        &project,
        host.daemon,
        &[(FOURTH, host.host, host.worker)],
    );
    project.session_file(FOURTH, None);
    let fixer_id = public(&server, fixer);
    let landed = report_claude_session(
        &mut server,
        Some(host.worker),
        &fixer_id,
        FOURTH,
        "resume",
        Default::default(),
    );
    assert_eq!(landed["result"]["type"], "ok", "{landed}");
    assert_eq!(reported_session(&mut server, fixer).as_deref(), Some(SERVE));
    assert_eq!(
        reported_session(&mut server, lead).as_deref(),
        Some(FORK_OLD)
    );
    let refused = actor(&mut server, Some(host.worker), &fixer_id);
    assert_eq!(refused["error"]["code"], "caller_unresolved", "{refused}");
    // By its session it is nobody's either.
    let by_session = api_from(
        &mut server,
        Some(host.worker),
        Method::AgentsActor(crate::api::schema::agents_model::AgentsActorParams {
            claude_session: Some(FOURTH.into()),
            ..Default::default()
        }),
    );
    assert_eq!(
        by_session["error"]["code"], "caller_unresolved",
        "{by_session}"
    );
    server.app.state.assert_invariants_for_test();
}

/// A backgrounded session's herdr_agents server names its Claude session
/// (no pane id): it runs under the pane that started the daemon, which is
/// not proof against it; its own worker session is.
#[tokio::test]
async fn fork_smoke_agents_by_session_actor_under_another_panes_daemon() {
    let project = crate::agent_session_chain::test_support::Project::new("smoke-bg-by-session");
    let (mut server, lead, _fixer) = background_incident(&project);
    let host = HostTree::of_this_process();
    terminal(&mut server, lead).set_persisted_agent_session(project.session(FORK_NEW));
    let by_session = |server: &mut HeadlessServer, session: &str| {
        api_from(
            server,
            Some(host.worker),
            Method::AgentsActor(crate::api::schema::agents_model::AgentsActorParams {
                claude_session: Some(session.into()),
                ..Default::default()
            }),
        )
    };
    let found = by_session(&mut server, FORK_NEW);
    assert_eq!(
        found["result"]["actor"]["pane_id"],
        public(&server, lead),
        "{found}"
    );
    assert_eq!(found["result"]["actor"]["by_session"], true, "{found}");
    // Naming another session than the worker runs is refused.
    let wrong = by_session(&mut server, SERVE);
    assert_eq!(wrong["error"]["code"], "caller_unresolved", "{wrong}");
}

/// Without a roster herdr can read, a fork reported from inside the
/// daemon-starting pane is still checked against every pane's chain
/// first: the pane whose conversation went on there takes it, and the
/// reporting pane is not rebound (it fails toward not rebinding).
#[tokio::test]
async fn fork_smoke_agents_an_unplaced_worker_fork_goes_to_the_continued_pane() {
    let project = crate::agent_session_chain::test_support::Project::new("smoke-bg-no-roster");
    let (mut server, lead, fixer) = background_incident(&project);
    let _ = std::fs::remove_file(project.root.join("daemon").join("roster.json"));
    crate::agent_session_chain::test_support::use_roster(None);
    let me = std::process::id();
    // The worst case: the reporter is placed inside the fixer's pane.
    set_pane_pid(&mut server, fixer, me);
    let fixer_id = public(&server, fixer);
    report_claude_session(
        &mut server,
        Some(me),
        &fixer_id,
        FORK_NEW,
        "fork",
        Default::default(),
    );
    assert_eq!(reported_session(&mut server, fixer).as_deref(), Some(SERVE));
    assert_eq!(
        reported_session(&mut server, lead).as_deref(),
        Some(FORK_NEW)
    );
    server.app.state.assert_invariants_for_test();
}

/// The roster next to the Claude config directory the panes' transcripts
/// live under counts, not only the server's default one.
#[tokio::test]
async fn fork_smoke_agents_the_roster_of_the_panes_config_dir_places_a_worker() {
    let project = crate::agent_session_chain::test_support::Project::new("smoke-bg-other-dir");
    let (mut server, lead, fixer) = background_incident(&project);
    let host = HostTree::of_this_process();
    // The default roster is another config directory's, without the worker.
    let other = crate::agent_session_chain::test_support::Project::new("smoke-bg-default-dir");
    let default = other.root.join("daemon").join("roster.json");
    std::fs::create_dir_all(default.parent().unwrap()).unwrap();
    std::fs::write(&default, r#"{"proto":1,"supervisorPid":1,"workers":{}}"#).unwrap();
    crate::agent_session_chain::test_support::write_host_roster(
        &project,
        host.daemon,
        &[(FORK_NEW, host.host, host.worker)],
    );
    let roles = [
        (host.daemon, crate::agent_session_chain::HostRole::Daemon),
        (host.host, crate::agent_session_chain::HostRole::PtyHost),
    ];
    crate::agent_session_chain::test_support::use_roster(Some(default));
    crate::agent_session_chain::test_support::set_host_roles(&roles);
    // The reporter is placed inside the fixer's pane but for the roster.
    set_pane_pid(&mut server, fixer, host.spawner);
    let fixer_id = public(&server, fixer);
    // A resume (no fork): only placement keeps it off the fixer.
    report_claude_session(
        &mut server,
        Some(host.worker),
        &fixer_id,
        FORK_NEW,
        "resume",
        Default::default(),
    );
    assert_eq!(reported_session(&mut server, fixer).as_deref(), Some(SERVE));
    assert_eq!(
        reported_session(&mut server, lead).as_deref(),
        Some(FORK_NEW)
    );
}

/// `pane.report_agent` (a state report) never binds a session another
/// pane holds; its state still applies.
#[tokio::test]
async fn fork_smoke_agents_a_state_report_never_binds_a_held_session() {
    let project = crate::agent_session_chain::test_support::Project::new("smoke-state-held");
    project.session_file(SERVE, None);
    let (mut server, _input, panes) = crew_server();
    let (lead, fixer) = (panes[0], panes[1]);
    terminal(&mut server, lead).set_persisted_agent_session(project.session(SERVE));
    let fixer_id = public(&server, fixer);
    let reply = api_from(
        &mut server,
        None,
        Method::PaneReportAgent(crate::api::schema::PaneReportAgentParams {
            pane_id: fixer_id,
            source: "herdr:claude".into(),
            agent: "claude".into(),
            state: crate::api::schema::PaneAgentState::Working,
            message: None,
            seq: Some(crate::codex_sessions::now_unix_ms()),
            agent_session_id: Some(SERVE.into()),
            agent_session_path: None,
            resume_argv: None,
        }),
    );
    assert_eq!(reply["result"]["type"], "ok", "{reply}");
    assert_eq!(reported_session(&mut server, lead).as_deref(), Some(SERVE));
    assert_ne!(reported_session(&mut server, fixer).as_deref(), Some(SERVE));
    server.app.state.assert_invariants_for_test();
}

/// A report the setter rejects (older than the pane's last) takes nothing
/// from the pane holding the session.
#[tokio::test]
async fn fork_smoke_agents_a_stale_report_leaves_the_holder_bound() {
    let project = crate::agent_session_chain::test_support::Project::new("smoke-stale-claim");
    project.session_file(SERVE, None);
    project.session_file(FORK_OLD, None);
    crate::agent_session_chain::test_support::use_roster(None);
    let me = std::process::id();
    let (mut server, _input, panes) = crew_server();
    let (lead, fixer) = (panes[0], panes[1]);
    set_pane_pid(&mut server, fixer, me);
    set_pane_pid(&mut server, lead, UNRELATED_PID);
    let fixer_id = public(&server, fixer);
    let report = |server: &mut HeadlessServer, id: &str, seq: u64| {
        api_from(
            server,
            Some(me),
            Method::PaneReportAgentSession(crate::api::schema::PaneReportAgentSessionParams {
                pane_id: fixer_id.clone(),
                source: "herdr:claude".into(),
                agent: "claude".into(),
                seq: Some(seq),
                agent_session_id: Some(id.into()),
                agent_session_path: None,
                session_start_source: Some("resume".into()),
                resume_argv: None,
                session_kind: None,
                bg_source: None,
            }),
        )
    };
    let now = crate::codex_sessions::now_unix_ms();
    report(&mut server, FORK_OLD, now + 1_000);
    assert_eq!(
        reported_session(&mut server, fixer).as_deref(),
        Some(FORK_OLD)
    );
    terminal(&mut server, lead).set_persisted_agent_session(project.session(SERVE));
    report(&mut server, SERVE, now);
    assert_eq!(
        reported_session(&mut server, lead).as_deref(),
        Some(SERVE),
        "a stale report takes nothing"
    );
    assert_eq!(
        reported_session(&mut server, fixer).as_deref(),
        Some(FORK_OLD)
    );
    // A newer one from the fixer's own process takes it.
    report(&mut server, SERVE, now + 2_000);
    assert_eq!(reported_session(&mut server, fixer).as_deref(), Some(SERVE));
    assert_eq!(reported_session(&mut server, lead), None);
    server.app.state.assert_invariants_for_test();
}

/// Two restored panes record the same session; a stale report from one
/// (the setter rejects it) takes nothing from the other, although the
/// reporting pane already names that session.
#[tokio::test]
async fn fork_smoke_agents_a_stale_report_between_restored_holders_takes_nothing() {
    let project = crate::agent_session_chain::test_support::Project::new("smoke-stale-restored");
    project.session_file(SERVE, None);
    crate::agent_session_chain::test_support::use_roster(None);
    let me = std::process::id();
    let (mut server, _input, panes) = crew_server();
    let (lead, fixer) = (panes[0], panes[1]);
    set_pane_pid(&mut server, fixer, me);
    set_pane_pid(&mut server, lead, UNRELATED_PID);
    let fixer_id = public(&server, fixer);
    let report = |server: &mut HeadlessServer, seq: u64| {
        api_from(
            server,
            Some(me),
            Method::PaneReportAgentSession(crate::api::schema::PaneReportAgentSessionParams {
                pane_id: fixer_id.clone(),
                source: "herdr:claude".into(),
                agent: "claude".into(),
                seq: Some(seq),
                agent_session_id: Some(SERVE.into()),
                agent_session_path: None,
                session_start_source: Some("resume".into()),
                resume_argv: None,
                session_kind: None,
                bg_source: None,
            }),
        )
    };
    let now = crate::codex_sessions::now_unix_ms();
    report(&mut server, now + 1_000);
    assert_eq!(reported_session(&mut server, fixer).as_deref(), Some(SERVE));
    // A restore brought the lead back on the same session.
    terminal(&mut server, lead).set_persisted_agent_session(project.session(SERVE));
    report(&mut server, now);
    assert_eq!(
        reported_session(&mut server, lead).as_deref(),
        Some(SERVE),
        "a rejected report releases no holder"
    );
    assert_eq!(reported_session(&mut server, fixer).as_deref(), Some(SERVE));
    // A newer report from the fixer's own process settles it.
    report(&mut server, now + 2_000);
    assert_eq!(reported_session(&mut server, lead), None);
    assert_eq!(reported_session(&mut server, fixer).as_deref(), Some(SERVE));
    server.app.state.assert_invariants_for_test();
}

/// `agent.rebind` from a process inside a pane hosting a live agent is
/// refused (the user's), whatever the CLI did.
#[tokio::test]
async fn fork_smoke_agents_rebind_from_an_agents_pane_is_refused() {
    let project = crate::agent_session_chain::test_support::Project::new("smoke-rebind-gate");
    let (mut server, lead, fixer) = background_incident(&project);
    crate::agent_session_chain::test_support::use_roster(None);
    let me = std::process::id();
    set_pane_pid(&mut server, lead, me);
    incident_argvs(&mut server, lead, fixer);
    let lead_id = public(&server, lead);
    let reply = api_from(
        &mut server,
        Some(me),
        Method::AgentRebind(crate::api::schema::agent_rebind::AgentRebindParams {
            target: lead_id,
            session: None,
            force: true,
        }),
    );
    assert_eq!(reply["error"]["code"], "agent_refused", "{reply}");
    assert_eq!(
        reported_session(&mut server, lead).as_deref(),
        Some(FORK_OLD)
    );
}

/// After a `/clear` the pane's own Claude reported a new session; its
/// command line still names the launch one. Rebind keeps the new one.
#[tokio::test]
async fn fork_smoke_agents_rebind_after_clear_keeps_the_reported_session() {
    let project = crate::agent_session_chain::test_support::Project::new("smoke-rebind-clear");
    project.session_file(FORK_OLD, None);
    project.session_file(FORK_NEW, None);
    crate::agent_session_chain::test_support::use_roster(None);
    let me = std::process::id();
    let (mut server, _input, panes) = crew_server();
    let (lead, fixer) = (panes[0], panes[1]);
    terminal(&mut server, lead).set_persisted_agent_session(project.session(FORK_OLD));
    set_pane_pid(&mut server, lead, me);
    set_pane_pid(&mut server, fixer, UNRELATED_PID);
    incident_argvs(&mut server, lead, fixer);
    let lead_id = public(&server, lead);
    report_claude_session(
        &mut server,
        Some(me),
        &lead_id,
        FORK_NEW,
        "clear",
        Default::default(),
    );
    assert_eq!(
        reported_session(&mut server, lead).as_deref(),
        Some(FORK_NEW)
    );
    let done = rebind(&mut server, &lead_id, None, false);
    assert_eq!(done["result"]["rebind"]["session"], FORK_NEW, "{done}");
    assert_eq!(done["result"]["rebind"]["changed"], false, "{done}");
}

/// Two panes each bound to the other's session swap back in one rebind;
/// every other holder is released (forced), and a parked holder is never
/// taken.
#[tokio::test]
async fn fork_smoke_agents_rebind_settles_swapped_and_multiple_holders() {
    let project = crate::agent_session_chain::test_support::Project::new("smoke-rebind-multi");
    project.session_file(FORK_OLD, None);
    project.session_file(SERVE, None);
    crate::agent_session_chain::test_support::use_roster(None);
    let (mut server, _input, panes) = crew_server();
    let (lead, fixer, third) = (panes[0], panes[1], panes[2]);
    // Swapped: the lead's process runs FORK_OLD, the fixer's SERVE.
    terminal(&mut server, lead).set_persisted_agent_session(project.session(SERVE));
    terminal(&mut server, fixer).set_persisted_agent_session(project.session(FORK_OLD));
    incident_argvs(&mut server, lead, fixer);
    let (lead_id, fixer_id) = (public(&server, lead), public(&server, fixer));
    let done = rebind(&mut server, &lead_id, None, false);
    assert_eq!(done["result"]["rebind"]["session"], FORK_OLD, "{done}");
    assert_eq!(
        done["result"]["rebind"]["released"][0]["pane_id"], fixer_id,
        "{done}"
    );
    assert_eq!(
        done["result"]["rebind"]["released"][0]["session"], SERVE,
        "{done}"
    );
    assert_eq!(
        reported_session(&mut server, lead).as_deref(),
        Some(FORK_OLD)
    );
    assert_eq!(reported_session(&mut server, fixer).as_deref(), Some(SERVE));
    server.app.state.assert_invariants_for_test();

    // Two other panes hold SERVE (a restore brought it back twice).
    terminal(&mut server, third).set_detected_state(Some(Agent::Claude), AgentState::Idle);
    terminal(&mut server, third).set_persisted_agent_session(project.session(SERVE));
    terminal(&mut server, lead).set_persisted_agent_session(project.session(SERVE));
    let third_id = public(&server, third);
    let held = rebind(&mut server, &third_id, Some(SERVE), false);
    assert_eq!(held["error"]["code"], "session_held", "{held}");
    let forced = rebind(&mut server, &third_id, Some(SERVE), true);
    let released = forced["result"]["rebind"]["released"]
        .as_array()
        .cloned()
        .unwrap_or_default();
    assert_eq!(released.len(), 2, "{forced}");
    assert_eq!(reported_session(&mut server, third).as_deref(), Some(SERVE));
    // The lead's own process names FORK_OLD: it is bound to it again.
    assert_eq!(
        reported_session(&mut server, lead).as_deref(),
        Some(FORK_OLD)
    );
    assert_eq!(reported_session(&mut server, fixer), None);
    server.app.state.assert_invariants_for_test();

    // A parked holder is never taken, even forced; nothing changes.
    terminal(&mut server, fixer).set_persisted_agent_session(project.session(FORK_OLD));
    terminal(&mut server, lead).release_agent_session(FORK_OLD);
    let session = project.session(FORK_OLD);
    terminal(&mut server, fixer).begin_agent_suspend(session, std::time::Instant::now());
    let parked = rebind(&mut server, &lead_id, Some(FORK_OLD), true);
    assert_eq!(parked["error"]["code"], "session_parked", "{parked}");
    assert_eq!(reported_session(&mut server, third).as_deref(), Some(SERVE));
}

/// Fork (seen on reply): with `ui.mark_seen = "reply"`, a client's plain
/// Enter delivered to an idle, unread agent's pane marks its tab seen and the
/// next render pushes `idle` to the client shell; a Shift+Enter (a newline)
/// does not; `tab.set_seen` false pushes `done` again. Locks the hook in the
/// server's ClientShellPaneInput path and the snapshot push of a seen-only
/// change (the agent never starts working here, as after a slash command).
#[tokio::test]
async fn fork_smoke_an_enter_in_reply_mode_marks_the_tab_seen_and_reaches_the_client() {
    let mut server = test_headless_server();
    server.app.state.mark_seen = crate::config::MarkSeenConfig::Reply;
    let mut ws = crate::workspace::Workspace::test_new("seen");
    ws.test_add_tab(Some("agent"));
    let pane = ws.tabs[1].root_pane;
    let (runtime, mut input) =
        crate::terminal::TerminalRuntime::test_with_channel_and_scrollback_bytes(
            80, 24, 0, b"AGENT", 4,
        );
    ws.insert_test_runtime(pane, runtime);
    ws.switch_tab(1);
    server.app.state.workspaces = vec![ws];
    server.app.state.ensure_test_terminals();
    server.app.state.active = Some(0);
    server.app.state.selected = 0;
    server.app.state.mode = crate::app::Mode::Terminal;
    let terminal_id = server.app.state.workspaces[0]
        .pane_state(pane)
        .unwrap()
        .attached_terminal_id
        .clone();
    server
        .app
        .state
        .terminals
        .get_mut(&terminal_id)
        .unwrap()
        .set_detected_state(Some(Agent::Claude), AgentState::Idle);
    server.app.state.workspaces[0]
        .pane_state_mut(pane)
        .unwrap()
        .seen = false;
    let (_control, _render) = connect_test_shell(&mut server, 91, 80, 23);
    let pane_id = server.app.public_pane_id(0, pane).unwrap();
    let pushed_status = |server: &mut HeadlessServer| {
        server.render_and_stream();
        server
            .clients
            .get(&91)
            .and_then(|client| client.shell_snapshot.as_ref())
            .and_then(|snapshot| {
                snapshot
                    .agents
                    .iter()
                    .find(|agent| agent.pane_id == pane_id)
                    .map(|agent| agent.agent_status)
            })
            .expect("the agent row reached the client")
    };
    let seen = |server: &HeadlessServer| {
        server.app.state.workspaces[0]
            .pane_state(pane)
            .unwrap()
            .seen
    };
    let enter = |modifiers: u8| crate::protocol::ClientPaneInputEvent::Key {
        code: crate::protocol::ClientKeyCode::Enter,
        modifiers,
        kind: crate::protocol::ClientKeyKind::Press,
        repeat_count: 1,
        shifted_codepoint: None,
        generated_text: None,
        tracks_release: false,
        physical_key_id: None,
        windows_record: None,
    };
    use crate::api::schema::AgentStatus;
    assert_eq!(pushed_status(&mut server), AgentStatus::Done);

    // Shift+Enter is a newline in the prompt, not a reply.
    server.handle_server_event(ServerEvent::ClientShellPaneInput {
        client_id: 91,
        pane_id: pane_id.clone(),
        events: vec![enter(crossterm::event::KeyModifiers::SHIFT.bits())],
    });
    assert!(input.try_recv().is_ok(), "the key reached the pane");
    assert!(!seen(&server));
    assert_eq!(pushed_status(&mut server), AgentStatus::Done);

    assert!(
        server.handle_server_event(ServerEvent::ClientShellPaneInput {
            client_id: 91,
            pane_id: pane_id.clone(),
            events: vec![enter(0)],
        })
    );
    assert!(input.try_recv().is_ok(), "the Enter reached the pane");
    assert!(seen(&server));
    assert_eq!(pushed_status(&mut server), AgentStatus::Idle);

    let tab_id = server.app.public_tab_id(0, 1).unwrap();
    let unread = public_api(
        &mut server,
        Method::TabSetSeen(crate::api::schema::TabSetSeenParams {
            tab_id,
            seen: false,
        }),
    );
    assert_eq!(unread["result"]["type"], "tab_info", "{unread}");
    assert_eq!(pushed_status(&mut server), AgentStatus::Done);
    shutdown_test_runtimes(&mut server);
}
