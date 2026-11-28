//! Fork smoke test for suspended history: `agent.history` through the
//! server's real API dispatch (the deferral to a worker thread), as a CLI
//! caller and the client shell send it.

use super::*;
use crate::agent_session_chain::test_support::Project;
use crate::api::schema::agent_history::AgentHistoryParams;
use crate::api::schema::{Method, Request};

const SESSION: &str = "5b0c1d2e-3333-4333-8333-333333333333";

fn write_transcript(project: &Project) {
    project.write(
        SESSION,
        &[serde_json::json!({
            "type": "user", "uuid": "u1", "timestamp": "2026-11-28T10:00:00Z",
            "message": {"role": "user", "content": "what was it doing?"},
        })
        .to_string()],
    );
}

fn parked_server(project: &Project) -> HeadlessServer {
    let mut server = test_headless_server();
    server.app.state.workspaces = vec![crate::workspace::Workspace::test_new("history")];
    server.app.state.ensure_test_terminals();
    server.app.state.active = Some(0);
    server.app.state.selected = 0;
    let pane = server.app.state.workspaces[0].tabs[0].root_pane;
    let terminal_id = server.app.state.workspaces[0].tabs[0].panes[&pane]
        .attached_terminal_id
        .clone();
    server
        .app
        .state
        .terminals
        .get_mut(&terminal_id)
        .unwrap()
        .restore_suspended_agent(
            "claude".into(),
            Some("parked".into()),
            project.session(SESSION),
        );
    server
}

#[test]
fn fork_smoke_agent_history_is_answered_off_the_loop_for_a_suspended_agent() {
    let project = Project::new("headless-history");
    write_transcript(&project);
    let mut server = parked_server(&project);
    let (respond_to, response_rx) = std::sync::mpsc::channel();
    server.handle_api_request_with_shutdown_check(api::ApiRequestMessage {
        request: Request {
            id: "history".into(),
            method: Method::AgentHistory(AgentHistoryParams {
                target: "parked".into(),
                limit: None,
            }),
        },
        respond_to,
        response_write_complete: None,
        peer_pid: None,
    });
    let response: serde_json::Value = serde_json::from_str(
        &response_rx
            .recv_timeout(std::time::Duration::from_secs(10))
            .expect("answered"),
    )
    .unwrap();
    assert_eq!(response["result"]["type"], "agent_history", "{response}");
    let history = &response["result"]["history"];
    assert_eq!(history["session_id"], SESSION);
    assert_eq!(history["suspended"], true);
    assert_eq!(history["entries"][0]["text"], "what was it doing?");
}

/// The client shell's background read: answered on the lane like any
/// endpoint command, but it never takes the foreground from the client the
/// user is working in.
#[tokio::test]
async fn fork_smoke_a_background_history_read_never_takes_the_foreground() {
    let project = Project::new("headless-history-fg");
    write_transcript(&project);
    let mut server = parked_server(&project);
    let (_user, _user_render) = connect_test_shell(&mut server, 71, 80, 23);
    let (_idle, _idle_render) = connect_test_shell(&mut server, 72, 80, 23);
    server.promote_client_to_foreground(71);
    let pane = server.app.state.workspaces[0].tabs[0].root_pane;
    let pane_id = server.app.public_pane_id(0, pane).unwrap();
    let boot_id = server.client_shell_boot_id.clone();
    let changed = server.handle_server_event(ServerEvent::ClientShellEndpointRequest {
        client_id: 72,
        boot_id,
        request: Box::new(Request {
            id: "history".into(),
            method: Method::AgentHistory(AgentHistoryParams {
                target: pane_id,
                limit: None,
            }),
        }),
    });
    assert!(!changed, "a read changes nothing");
    assert_eq!(
        server.foreground_client_id,
        Some(71),
        "the user's client keeps it"
    );
    assert!(
        server.clients[&72].shell_endpoint_command_in_flight,
        "it holds the idle client's lane until its reply"
    );
    shutdown_test_runtimes(&mut server);
}
