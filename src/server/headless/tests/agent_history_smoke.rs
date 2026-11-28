//! Fork smoke test for suspended history: `agent.history` through the
//! server's real API dispatch (the deferral to a worker thread), as a CLI
//! caller and the client shell send it.

use super::*;
use crate::agent_session_chain::test_support::Project;
use crate::api::schema::agent_history::AgentHistoryParams;
use crate::api::schema::{Method, Request};

const SESSION: &str = "5b0c1d2e-3333-4333-8333-333333333333";

#[test]
fn fork_smoke_agent_history_is_answered_off_the_loop_for_a_suspended_agent() {
    let project = Project::new("headless-history");
    project.write(
        SESSION,
        &[serde_json::json!({
            "type": "user", "uuid": "u1", "timestamp": "2026-11-28T10:00:00Z",
            "message": {"role": "user", "content": "what was it doing?"},
        })
        .to_string()],
    );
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
