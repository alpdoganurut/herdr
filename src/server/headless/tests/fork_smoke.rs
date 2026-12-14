//! Fork smoke tests, server side. FORK.md section 10 lists them by name and
//! the sync gate runs them with `-E 'test(fork_smoke)'`. Each one locks a fork
//! invariant that an upstream change could break without a merge conflict:
//! the fork hooks into upstream paths at specific points, and a parallel
//! upstream path merges cleanly and passes every upstream test.

use super::*;
use crate::agent_resume::AgentSessionRef;
use crate::api::schema::{AgentStatus, AgentSuspendParams, Method, Request};
use crate::detect::{Agent, AgentState};

const AGENT_NAME: &str = "reviewer";
const SESSION_ID: &str = "fork-smoke-session";

fn root_pane(server: &HeadlessServer) -> crate::layout::PaneId {
    server.app.state.workspaces[0].tabs[0].root_pane
}

fn root_terminal_id(server: &HeadlessServer) -> crate::terminal::TerminalId {
    let root = root_pane(server);
    server.app.state.workspaces[0].tabs[0].panes[&root]
        .attached_terminal_id
        .clone()
}

/// A headless server with one pane hosting a live, named Claude Code agent,
/// optionally with a known native session reference.
fn server_with_claude(
    session_id: Option<&str>,
) -> (HeadlessServer, tokio::sync::mpsc::Receiver<Bytes>) {
    let mut server = test_headless_server();
    server.app.state.workspaces = vec![crate::workspace::Workspace::test_new("fork-smoke")];
    server.app.state.ensure_test_terminals();
    server.app.state.active = Some(0);
    server.app.state.selected = 0;
    server.app.state.mode = crate::app::Mode::Terminal;
    let terminal_id = root_terminal_id(&server);
    let terminal = server.app.state.terminals.get_mut(&terminal_id).unwrap();
    terminal.set_detected_state(Some(Agent::Claude), AgentState::Idle);
    if let Some(session_id) = session_id {
        terminal
            .set_agent_session_ref(
                "herdr:claude".into(),
                "claude".into(),
                AgentSessionRef::id(session_id),
                Some(1),
            )
            .expect("session ref accepted");
    }
    terminal.set_agent_name(AGENT_NAME.into());
    let (runtime, rx) = crate::terminal::TerminalRuntime::test_with_channel(80, 24);
    // An idle agent's free input box (the typing guard fails closed).
    runtime.test_process_pty_bytes(crate::app::typing_guard::TEST_FREE_INPUT_BOX);
    server.app.terminal_runtimes.insert(terminal_id, runtime);
    (server, rx)
}

fn api(server: &mut HeadlessServer, method: Method) -> serde_json::Value {
    let response = server.app.handle_api_request(Request {
        id: "fork-smoke".into(),
        method,
    });
    serde_json::from_str(&response).expect("api response is json")
}

/// The agent process leaves the pane: the process-exit report, then detection
/// seeing a bare shell.
fn observe_agent_exit(server: &mut HeadlessServer) {
    let pane_id = root_pane(server);
    let observed_at = std::time::Instant::now();
    for (agent, state, process_exited, at) in [
        (Some(Agent::Claude), AgentState::Idle, true, observed_at),
        (
            None,
            AgentState::Unknown,
            false,
            observed_at + Duration::from_millis(10),
        ),
    ] {
        server.app.handle_internal_event(AppEvent::StateChanged {
            pane_id,
            agent,
            state,
            visible_blocker: false,
            visible_working: false,
            voice: crate::detect::AgentVoice::Off,
            process_exited,
            observed_at: at,
        });
    }
}

/// Suspend the hosted agent over the API and let its process exit.
fn suspend_and_exit(server: &mut HeadlessServer) {
    let response = api(
        server,
        Method::AgentSuspend(AgentSuspendParams {
            target: AGENT_NAME.into(),
        }),
    );
    assert_eq!(response["result"]["type"], "agent_suspended", "{response}");
    observe_agent_exit(server);
}

/// The agent, tab and workspace statuses of the one-pane snapshot, after the
/// JSON round trip the endpoint projection takes to the client.
fn client_statuses(server: &HeadlessServer) -> (AgentStatus, AgentStatus, AgentStatus) {
    let snapshot = crate::server::client_shell::snapshot(&server.app, "fork-smoke", 1, None, None);
    let json = serde_json::to_string(&snapshot).expect("snapshot encodes");
    let decoded: protocol::ClientShellSnapshot =
        serde_json::from_str(&json).expect("snapshot decodes");
    assert_eq!(
        decoded.agents.len(),
        1,
        "the parked pane stays an agent row"
    );
    assert_eq!(decoded.agents[0].name.as_deref(), Some(AGENT_NAME));
    (
        decoded.agents[0].agent_status,
        decoded.tabs[0].agent_status,
        decoded.workspaces[0].agent_status,
    )
}

/// `AgentStatus::Suspended` reaches the client shell snapshot through the
/// real server projection, before and after the agent process exits, for the
/// agent row and both rollups; the JSON decode keeps the `suspended` arm the
/// fork added to `deserialize_client_shell_agent_status`.
#[tokio::test]
async fn suspended_status_reaches_the_client_shell_snapshot() {
    let (mut server, _rx) = server_with_claude(Some(SESSION_ID));
    let (agent, _, _) = client_statuses(&server);
    assert_ne!(agent, AgentStatus::Suspended, "control: a live agent");

    let response = api(
        &mut server,
        Method::AgentSuspend(AgentSuspendParams {
            target: AGENT_NAME.into(),
        }),
    );
    assert_eq!(response["result"]["type"], "agent_suspended", "{response}");
    assert_eq!(
        client_statuses(&server),
        (
            AgentStatus::Suspended,
            AgentStatus::Suspended,
            AgentStatus::Suspended
        ),
        "during the exit wait"
    );

    observe_agent_exit(&mut server);
    assert_eq!(
        client_statuses(&server),
        (
            AgentStatus::Suspended,
            AgentStatus::Suspended,
            AgentStatus::Suspended
        ),
        "after the agent process exited"
    );
    shutdown_test_runtimes(&mut server);
}

/// Fork (force suspend): `agent.suspend_force` is the client shell's alone.
/// The public socket path refuses it with `force_user_only` and writes
/// nothing; the same request through the client shell lane parks the
/// working agent at once and sends the Esc that ends its turn. Locks the
/// `request_from_client_shell` hook in the server's request dispatch.
#[tokio::test]
async fn forced_suspend_is_the_client_shells_alone() {
    let (mut server, mut rx) = server_with_claude(Some(SESSION_ID));
    let terminal_id = root_terminal_id(&server);
    server
        .app
        .state
        .terminals
        .get_mut(&terminal_id)
        .unwrap()
        .set_detected_state(Some(Agent::Claude), AgentState::Working);
    let force = || {
        Method::AgentSuspendForce(AgentSuspendParams {
            target: AGENT_NAME.into(),
        })
    };

    let (respond_to, response_rx) = std::sync::mpsc::channel();
    server.handle_api_request_with_shutdown_check(crate::api::ApiRequestMessage {
        request: Request {
            id: "fork-smoke-public".into(),
            method: force(),
        },
        respond_to,
        response_write_complete: None,
        peer_pid: None,
    });
    let public: serde_json::Value =
        serde_json::from_str(&response_rx.recv().expect("public response")).unwrap();
    assert_eq!(public["error"]["code"], "force_user_only", "{public}");
    assert!(server.app.state.terminals[&terminal_id]
        .suspended_agent
        .is_none());
    assert!(rx.try_recv().is_err(), "a refused force wrote nothing");

    let (_shell, _render) = connect_test_shell(&mut server, 61, 80, 23);
    let (respond_to, response_rx) = std::sync::mpsc::channel();
    server.handle_client_shell_api_request(
        61,
        crate::api::ApiRequestMessage {
            request: Request {
                id: "fork-smoke-client".into(),
                method: force(),
            },
            respond_to,
            response_write_complete: None,
            peer_pid: None,
        },
    );
    let client: serde_json::Value =
        serde_json::from_str(&response_rx.recv().expect("client response")).unwrap();
    assert_eq!(client["result"]["type"], "agent_suspended", "{client}");
    let esc = tokio::time::timeout(Duration::from_secs(2), rx.recv())
        .await
        .expect("the Esc arrives")
        .expect("runtime channel open");
    assert_eq!(&esc[..], b"\x1b");
    assert!(
        !server.app.request_from_client_shell,
        "reset after the request"
    );
    shutdown_test_runtimes(&mut server);
}

/// A suspended pane survives capture, the session.json round trip and a
/// restore with `resume_agents_on_restore` on as a parked pane: no resume
/// plan, the record and name kept, reported as suspended to clients, and
/// captured as suspended again. Fork (suspended release): with
/// `[agents] release_suspended_terminals` (the default) it gets no shell.
#[tokio::test]
async fn session_restore_keeps_a_suspended_pane_parked() {
    let (mut server, _rx) = server_with_claude(Some(SESSION_ID));
    suspend_and_exit(&mut server);
    let captured = crate::persist::capture(
        &server.app.state.workspaces,
        &server.app.state.terminals,
        &server.app.terminal_runtimes,
        Some(0),
        0,
    );
    shutdown_test_runtimes(&mut server);
    let json = serde_json::to_string(&captured).expect("session snapshot encodes");
    let snapshot: crate::persist::SessionSnapshot =
        serde_json::from_str(&json).expect("session snapshot decodes");
    let saved = snapshot.workspaces[0].tabs[0]
        .panes
        .values()
        .next()
        .expect("saved pane");
    assert!(saved.suspended_agent.is_some(), "captured as suspended");

    let (events, _events_rx) = tokio::sync::mpsc::channel(32);
    assert!(
        crate::config::Config::default()
            .agents
            .release_suspended_terminals
    );
    let (workspaces, terminals, runtimes) = crate::persist::restore_releasing_suspended(
        &snapshot,
        None,
        24,
        80,
        0,
        crate::app::exiting_test_command(),
        crate::config::ShellModeConfig::NonLogin,
        true,
        events,
        Arc::new(tokio::sync::Notify::new()),
        Arc::new(crate::render_signal::RenderSignal::new()),
    );
    let root = workspaces[0].tabs[0].root_pane;
    let terminal_id = workspaces[0].tabs[0].panes[&root]
        .attached_terminal_id
        .clone();
    let terminal = &terminals[&terminal_id];
    assert!(
        terminal.pending_agent_resume_plan.is_none(),
        "a suspended pane is never relaunched on restore"
    );
    let record = terminal
        .suspended_agent
        .as_ref()
        .expect("suspended record reinstated");
    assert_eq!(record.session.session_ref.value, SESSION_ID);
    assert!(record.exit_observed());
    assert_eq!(terminal.agent_name.as_deref(), Some(AGENT_NAME));
    assert!(
        !runtimes.contains_key(&terminal_id),
        "a suspended pane is restored without a shell or PTY"
    );
    assert!(runtimes.is_empty());

    let mut restored = test_headless_server();
    restored.app.state.workspaces = workspaces;
    restored.app.state.terminals = terminals;
    restored.app.terminal_runtimes = crate::terminal::TerminalRuntimeRegistry::from(runtimes);
    restored.app.state.active = Some(0);
    restored.app.state.selected = 0;
    restored.app.state.mode = crate::app::Mode::Terminal;
    assert_eq!(client_statuses(&restored).0, AgentStatus::Suspended);
    let recaptured = crate::persist::capture(
        &restored.app.state.workspaces,
        &restored.app.state.terminals,
        &restored.app.terminal_runtimes,
        Some(0),
        0,
    );
    assert!(
        recaptured.workspaces[0].tabs[0]
            .panes
            .values()
            .all(|pane| pane.suspended_agent.is_some()),
        "a restored suspended pane is saved as suspended again"
    );
    shutdown_test_runtimes(&mut restored);
}

/// Fork (suspended release): the live release through the server's own
/// paths. The observed exit schedules the pass on the loop deadline; the
/// scheduled tasks end the pane's real, idle shell once it settled; the
/// shell's `PaneDied` (taken off the app's event channel and handled like
/// the server loop does) closes nothing and publishes no exit.
#[cfg(unix)]
#[tokio::test]
async fn fork_smoke_a_settled_suspended_pane_gives_back_its_real_shell_and_its_exit_closes_nothing()
{
    let (mut server, _rx) = server_with_claude(Some(SESSION_ID));
    suspend_and_exit(&mut server);
    let now = std::time::Instant::now();
    let due = server
        .app
        .next_terminal_release_deadline()
        .expect("the observed exit scheduled the release");
    assert!(due > now && due <= now + crate::terminal::SUSPENDED_RELEASE_SETTLE);
    assert!(server
        .app
        .next_headless_loop_deadline_with_git_refresh(now, false, false)
        .is_some_and(|deadline| deadline <= due));

    // The pane's shell, back at its prompt after the agent left.
    let pane_id = root_pane(&server);
    let terminal_id = root_terminal_id(&server);
    let shell = crate::terminal::TerminalRuntime::spawn(
        pane_id,
        24,
        80,
        std::env::current_dir().unwrap(),
        0,
        crate::terminal_theme::TerminalTheme::default(),
        None,
        crate::pane::PaneShellConfig::new("/bin/sh", crate::config::ShellModeConfig::NonLogin),
        &crate::pane::PaneLaunchEnv::default(),
        server.app.event_tx.clone(),
        std::sync::Arc::new(tokio::sync::Notify::new()),
        std::sync::Arc::new(crate::render_signal::RenderSignal::new()),
    )
    .expect("spawn a shell");
    let pid = shell.child_pid().expect("a real shell");
    if let Some(old) = server
        .app
        .terminal_runtimes
        .insert(terminal_id.clone(), shell)
    {
        old.shutdown();
    }
    let ready_by = std::time::Instant::now() + Duration::from_secs(10);
    while crate::platform::available_pane_shell(pid).is_none() {
        assert!(
            std::time::Instant::now() < ready_by,
            "the shell reached its prompt"
        );
        std::thread::sleep(Duration::from_millis(20));
    }

    let settled = std::time::Instant::now() + crate::terminal::SUSPENDED_RELEASE_SETTLE;
    assert!(server.handle_scheduled_tasks_headless(settled + Duration::from_secs(1), false));
    assert!(
        server.app.terminal_runtimes.get(&terminal_id).is_none(),
        "the idle shell was given back"
    );
    let hub_before = server.app.event_hub.events_after(0).len();
    let mut died = 0;
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    while died == 0 && std::time::Instant::now() < deadline {
        match server.app.event_rx.try_recv() {
            Ok(event) => {
                if matches!(event, AppEvent::PaneDied { pane_id: id, .. } if id == pane_id) {
                    died += 1;
                }
                server.handle_internal_event_with_forwarding(event);
            }
            Err(_) => tokio::time::sleep(Duration::from_millis(20)).await,
        }
    }
    assert_eq!(died, 1, "the released shell's exit arrived");
    assert!(server.app.find_pane(pane_id).is_some(), "the pane stays");
    let terminal = &server.app.state.terminals[&terminal_id];
    assert!(terminal.suspended_agent.is_some(), "still suspended");
    assert!(server.app.pane_terminal_released(0, pane_id));
    assert!(
        server.app.event_hub.events_after(0)[hub_before..]
            .iter()
            .all(|(_, event)| !matches!(
                event.event,
                crate::api::schema::EventKind::PaneExited
                    | crate::api::schema::EventKind::PaneClosed
            )),
        "no exit or close is published"
    );
}

/// The transcript backup store relies on the upstream-owned Claude hook
/// asset forwarding Claude's `transcript_path` as `agent_session_path`. Runs
/// the shipped asset against a stand-in socket, then feeds its request to the
/// app and checks the path lands on the session the backup store copies.
#[cfg(unix)]
#[tokio::test]
async fn claude_hook_asset_reports_the_transcript_path_the_backup_store_uses() {
    use std::io::{Read as _, Write as _};

    let dir = std::env::temp_dir().join(format!("hfs-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    let asset = dir.join("herdr-agent-state.sh");
    fs::write(
        &asset,
        include_str!("../../../integration/assets/claude/herdr-agent-state.sh"),
    )
    .unwrap();
    let socket_path = dir.join("hook.sock");
    let listener = std::os::unix::net::UnixListener::bind(&socket_path).unwrap();

    let (mut server, _rx) = server_with_claude(None);
    let pane_id = server
        .app
        .public_pane_id(0, root_pane(&server))
        .expect("public pane id");
    let transcript = dir
        .join("claude-config")
        .join("projects")
        .join("-fork-smoke")
        .join(format!("{SESSION_ID}.jsonl"));
    let transcript_str = transcript.to_str().unwrap().to_owned();

    let mut child = std::process::Command::new("sh")
        .arg(&asset)
        .arg("session")
        .env("HERDR_ENV", "1")
        .env("HERDR_SOCKET_PATH", &socket_path)
        .env("HERDR_PANE_ID", &pane_id)
        .env_remove("CURSOR_VERSION")
        .env_remove("CLAUDE_CODE_SESSION_KIND")
        .env_remove("CLAUDE_BG_SOURCE")
        .env_remove("CLAUDE_JOB_DIR")
        .stdin(std::process::Stdio::piped())
        .spawn()
        .expect("run the claude hook asset");
    child
        .stdin
        .take()
        .unwrap()
        .write_all(
            serde_json::json!({
                "hook_event_name": "SessionStart",
                "session_id": SESSION_ID,
                "transcript_path": transcript_str,
                "source": "startup",
            })
            .to_string()
            .as_bytes(),
        )
        .unwrap();
    assert!(child.wait().unwrap().success());

    listener.set_nonblocking(true).unwrap();
    let (mut stream, _) = listener
        .accept()
        .expect("the hook connected to HERDR_SOCKET_PATH (is python3 on PATH?)");
    stream.set_nonblocking(false).unwrap();
    let mut sent = String::new();
    stream.read_to_string(&mut sent).unwrap();
    let request: Request =
        serde_json::from_str(sent.lines().next().expect("one request line")).unwrap();
    let Method::PaneReportAgentSession(params) = &request.method else {
        panic!("unexpected hook request: {sent}");
    };
    assert_eq!(params.agent_session_id.as_deref(), Some(SESSION_ID));
    assert_eq!(
        params.agent_session_path.as_deref(),
        Some(transcript_str.as_str()),
        "the hook must forward transcript_path as agent_session_path"
    );

    let response = api(&mut server, request.method.clone());
    assert!(response.get("error").is_none(), "{response}");
    let session = server.app.state.terminals[&root_terminal_id(&server)]
        .persistable_agent_session()
        .expect("reported session is persistable");
    assert_eq!(session.session_ref.value, SESSION_ID);
    assert_eq!(
        session.transcript_path.as_deref(),
        Some(transcript.as_path())
    );
    let native = crate::agent_resume::native_transcript_locations_in(&session, &dir)
        .expect("the backup store resolves the native transcript");
    assert_eq!(native.file, transcript);

    shutdown_test_runtimes(&mut server);
    let _ = fs::remove_dir_all(&dir);
}

/// Run the shipped Claude hook asset with `action` and the hook JSON `input`
/// against a stand-in socket and return the request it sent.
#[cfg(unix)]
fn run_claude_hook_asset(
    dir: &std::path::Path,
    pane_id: &str,
    action: &str,
    input: serde_json::Value,
) -> Request {
    claude_hook_asset_request(dir, pane_id, action, input)
        .expect("the hook connected to HERDR_SOCKET_PATH (is python3 on PATH?)")
}

/// Run the shipped Claude hook asset and return the request it sent, if it
/// sent one (it exits before connecting when it has nothing to report).
#[cfg(unix)]
fn claude_hook_asset_request(
    dir: &std::path::Path,
    pane_id: &str,
    action: &str,
    input: serde_json::Value,
) -> Option<Request> {
    claude_hook_asset_requests(dir, pane_id, action, input)
        .into_iter()
        .next()
}

/// Every request the shipped Claude hook asset sent, in order (a Stop sends
/// `pane.report_turn`, then the subagent snapshot).
#[cfg(unix)]
fn claude_hook_asset_requests(
    dir: &std::path::Path,
    pane_id: &str,
    action: &str,
    input: serde_json::Value,
) -> Vec<Request> {
    use std::io::{Read as _, Write as _};

    let asset = dir.join("herdr-agent-state.sh");
    fs::write(
        &asset,
        include_str!("../../../integration/assets/claude/herdr-agent-state.sh"),
    )
    .unwrap();
    let socket_path = dir.join(format!("{action}-{}.sock", input["hook_event_name"]));
    let _ = fs::remove_file(&socket_path);
    let listener = std::os::unix::net::UnixListener::bind(&socket_path).unwrap();
    let mut child = std::process::Command::new("sh")
        .arg(&asset)
        .arg(action)
        .env("HERDR_ENV", "1")
        .env("HERDR_SOCKET_PATH", &socket_path)
        .env("HERDR_PANE_ID", pane_id)
        .env_remove("CURSOR_VERSION")
        .env_remove("CLAUDE_CODE_SESSION_KIND")
        .env_remove("CLAUDE_BG_SOURCE")
        .env_remove("CLAUDE_JOB_DIR")
        .stdin(std::process::Stdio::piped())
        .spawn()
        .expect("run the claude hook asset");
    child
        .stdin
        .take()
        .unwrap()
        .write_all(input.to_string().as_bytes())
        .unwrap();
    assert!(child.wait().unwrap().success());
    listener.set_nonblocking(true).unwrap();
    let mut requests = Vec::new();
    while let Ok((mut stream, _)) = listener.accept() {
        stream.set_nonblocking(false).unwrap();
        let mut sent = String::new();
        stream.read_to_string(&mut sent).unwrap();
        requests
            .push(serde_json::from_str(sent.lines().next().expect("one request line")).unwrap());
    }
    requests
}

#[cfg(unix)]
fn client_subagents(server: &HeadlessServer) -> (u32, AgentStatus) {
    let snapshot = crate::server::client_shell::snapshot(&server.app, "fork-smoke", 1, None, None);
    let json = serde_json::to_string(&snapshot).expect("snapshot encodes");
    let decoded: protocol::ClientShellSnapshot =
        serde_json::from_str(&json).expect("snapshot decodes");
    (decoded.agents[0].subagents, decoded.agents[0].agent_status)
}

/// Claude's SubagentStart / SubagentStop hooks, through the shipped asset's
/// `subagent` action and `pane.report_subagent`, reach the client shell
/// snapshot as the agent's running subagent count; the agent going idle
/// clears it.
#[cfg(unix)]
#[tokio::test]
async fn claude_subagent_hooks_reach_the_client_shell_snapshot() {
    let dir = std::env::temp_dir().join(format!("hfs-subagents-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    let (mut server, _rx) = server_with_claude(Some(SESSION_ID));
    let terminal_id = root_terminal_id(&server);
    server
        .app
        .state
        .terminals
        .get_mut(&terminal_id)
        .unwrap()
        .set_detected_state(Some(Agent::Claude), AgentState::Working);
    let pane_id = server
        .app
        .public_pane_id(0, root_pane(&server))
        .expect("public pane id");
    assert_eq!(client_subagents(&server), (0, AgentStatus::Working));

    for (event, expected) in [("SubagentStart", 1), ("SubagentStop", 0)] {
        let request = run_claude_hook_asset(
            &dir,
            &pane_id,
            "subagent",
            serde_json::json!({
                "hook_event_name": event,
                "session_id": SESSION_ID,
                "agent_id": "a1b2c3",
                "agent_type": "general-purpose",
            }),
        );
        let Method::PaneReportSubagent(params) = &request.method else {
            panic!("unexpected hook request: {request:?}");
        };
        assert_eq!(params.subagent_id, "a1b2c3");
        assert_eq!(params.agent, "claude");
        let response = api(&mut server, request.method.clone());
        assert!(response.get("error").is_none(), "{response}");
        assert_eq!(client_subagents(&server).0, expected, "after {event}");
    }

    // Claude's internal helper agents (no agent_type) are not reported.
    for event in ["SubagentStart", "SubagentStop"] {
        assert!(claude_hook_asset_request(
            &dir,
            &pane_id,
            "subagent",
            serde_json::json!({"hook_event_name": event, "agent_id": "helper", "agent_type": ""}),
        )
        .is_none());
    }

    let request = run_claude_hook_asset(
        &dir,
        &pane_id,
        "subagent",
        serde_json::json!({
            "hook_event_name": "SubagentStart",
            "agent_id": "d4e5",
            "agent_type": "general-purpose",
        }),
    );
    api(&mut server, request.method);
    assert_eq!(client_subagents(&server).0, 1);

    // The main turn ends with the agent still out in the background: the
    // Stop hook snapshots background_tasks (subagents with a type only).
    let stop = |tasks: serde_json::Value| {
        serde_json::json!({
            "hook_event_name": "Stop",
            "session_id": SESSION_ID,
            "background_tasks": tasks,
        })
    };
    let requests = claude_hook_asset_requests(
        &dir,
        &pane_id,
        "stop",
        stop(serde_json::json!([
            {"id": "d4e5", "type": "subagent", "status": "running", "agent_type": "general-purpose"},
            {"id": "helper", "type": "subagent", "status": "running"},
            {"id": "s1", "type": "shell", "status": "running", "command": "sleep 60"},
        ])),
    );
    assert_eq!(requests.len(), 2, "the turn's end, then the snapshot");
    assert!(matches!(requests[0].method, Method::PaneReportTurn(_)));
    let request = &requests[1];
    let Method::PaneReportSubagent(params) = &request.method else {
        panic!("unexpected hook request: {request:?}");
    };
    assert_eq!(params.event, crate::api::schema::SubagentEvent::Snapshot);
    assert_eq!(params.subagent_ids, ["d4e5"]);
    let response = api(&mut server, request.method.clone());
    assert!(response.get("error").is_none(), "{response}");
    server
        .app
        .state
        .terminals
        .get_mut(&terminal_id)
        .unwrap()
        .set_detected_state(Some(Agent::Claude), AgentState::Idle);
    let (subagents, status) = client_subagents(&server);
    assert_eq!(subagents, 1, "the count outlives the turn");
    assert!(
        matches!(status, AgentStatus::Idle | AgentStatus::Done),
        "background agents do not keep the agent working: {status:?}"
    );

    // A Stop without background_tasks (an older Claude Code) reports only
    // the turn's end; one from a subagent sends nothing.
    let requests = claude_hook_asset_requests(
        &dir,
        &pane_id,
        "stop",
        serde_json::json!({"hook_event_name": "Stop", "session_id": SESSION_ID}),
    );
    assert_eq!(requests.len(), 1);
    assert!(matches!(requests[0].method, Method::PaneReportTurn(_)));
    let mut from_subagent = stop(serde_json::json!([]));
    from_subagent["agent_id"] = "d4e5".into();
    assert!(claude_hook_asset_request(&dir, &pane_id, "stop", from_subagent).is_none());

    // The last agent reports back: the next Stop lists none.
    for request in claude_hook_asset_requests(&dir, &pane_id, "stop", stop(serde_json::json!([]))) {
        api(&mut server, request.method);
    }
    let (subagents, status) = client_subagents(&server);
    assert_eq!(subagents, 0);
    assert!(
        matches!(status, AgentStatus::Idle | AgentStatus::Done),
        "still idle when the last agent ends: {status:?}"
    );

    shutdown_test_runtimes(&mut server);
    let _ = fs::remove_dir_all(&dir);
}

/// Fork (timers): the shipped hook asset's `timers` action (PostToolUse of
/// Claude's scheduling tools) and the Stop's `session_crons` and
/// `background_tasks` details, captured from Claude Code 2.1.346 (session
/// fields dropped, times moved to now): CronCreate's exact next fire,
/// ScheduleWakeup's reason matched to the `loop` one-shot the Stop lists,
/// the shell as a wait, and `agents.timers` / the push revision following.
/// Other tools send nothing.
#[cfg(unix)]
#[tokio::test]
async fn claude_timers_hooks_report_schedules_waits_and_exact_fires() {
    let dir = std::env::temp_dir().join(format!("hfs-timers-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    let (mut server, _rx) = server_with_claude(Some(SESSION_ID));
    let terminal_id = root_terminal_id(&server);
    server
        .app
        .state
        .terminals
        .get_mut(&terminal_id)
        .unwrap()
        .set_detected_state(Some(Agent::Claude), AgentState::Working);
    let pane_id = server
        .app
        .public_pane_id(0, root_pane(&server))
        .expect("public pane id");
    let now_ms = crate::agent_timers::unix_now_ms();
    let loop_fire = now_ms + 8 * 60_000 + 11_699;
    let post = |tool: &str, input: serde_json::Value, response: serde_json::Value| {
        serde_json::json!({
            "hook_event_name": "PostToolUse",
            "tool_name": tool,
            "tool_input": input,
            "tool_response": response,
            "tool_use_id": "toolu_01",
            "duration_ms": 0,
        })
    };
    let request = run_claude_hook_asset(
        &dir,
        &pane_id,
        "timers",
        post(
            "CronCreate",
            serde_json::json!({"cron": "*/30 * * * *", "prompt": "check build status and post a summary", "recurring": true}),
            serde_json::json!({
                "id": "ca70578d", "humanSchedule": "Every 30 minutes", "recurring": true,
                "durable": false, "nextFireAt": loop_fire as f64 + 0.0325, "maxAgeMs": 2_592_000_000_u64,
            }),
        ),
    );
    let Method::PaneReportTimers(params) = &request.method else {
        panic!("unexpected hook request: {request:?}");
    };
    assert_eq!(
        params.jobs[0].next_fire_at_ms,
        Some(loop_fire),
        "the float's whole ms"
    );
    assert_eq!(
        params.jobs[0].cron.as_deref(),
        Some("*/30 * * * *"),
        "from the input"
    );
    let response = api(&mut server, request.method);
    assert!(response.get("error").is_none(), "{response}");
    let rev = server.app.state.agent_timers_view_rev;
    assert!(rev > 0, "clients hear of it");

    let wake_at = now_ms + 20 * 60_000;
    let request = run_claude_hook_asset(
        &dir,
        &pane_id,
        "timers",
        post(
            "ScheduleWakeup",
            serde_json::json!({"delaySeconds": 1200, "reason": "check lane R merge", "prompt": "look at lane R", "noop": true}),
            serde_json::json!({"scheduledFor": wake_at, "clampedDelaySeconds": 1200, "wasClamped": false}),
        ),
    );
    api(&mut server, request.method);
    // Another tool sends nothing.
    assert!(claude_hook_asset_request(
        &dir,
        &pane_id,
        "timers",
        post(
            "Bash",
            serde_json::json!({"command": "ls"}),
            serde_json::json!({"stdout": ""})
        ),
    )
    .is_none());

    // The Stop lists the wake's one-shot (local minute) and a shell.
    let offset = crate::agent_timers::local_offset_secs();
    let minutes = ((wake_at / 1000) as i64 + offset).rem_euclid(86_400) / 60;
    let requests = claude_hook_asset_requests(
        &dir,
        &pane_id,
        "stop",
        serde_json::json!({
            "hook_event_name": "Stop",
            "session_id": SESSION_ID,
            "stop_hook_active": false,
            "background_tasks": [
                {"id": "bz9rq9e6t", "type": "shell", "status": "running",
                 "description": "cargo nextest run lane_r", "command": "cargo nextest run lane_r"},
            ],
            "session_crons": [
                {"id": "ca70578d", "schedule": "*/30 * * * *", "recurring": true,
                 "prompt": "check build status and post a summary"},
                {"id": "9d6441d2", "schedule": format!("{} {} * * *", minutes % 60, minutes / 60),
                 "recurring": false, "prompt": "look at lane R", "loop": true},
            ],
        }),
    );
    assert_eq!(requests.len(), 2, "the turn's end, then the snapshot");
    let Method::PaneReportSubagent(params) = &requests[1].method else {
        panic!("unexpected hook request: {:?}", requests[1]);
    };
    assert_eq!(params.crons.as_ref().map(Vec::len), Some(2));
    assert_eq!(
        params
            .task_details
            .as_ref()
            .and_then(|details| details[0].kind.as_deref()),
        Some("shell")
    );
    for request in requests {
        api(&mut server, request.method);
    }
    assert!(server.app.state.agent_timers_view_rev > rev);

    let response = api(
        &mut server,
        Method::AgentsTimers(crate::api::schema::AgentsTimersParams::default()),
    );
    let agent = &response["result"]["agents"][0];
    assert_eq!(agent["pane_id"], pane_id);
    assert_eq!(agent["schedules"][0]["id"], "ca70578d");
    assert_eq!(agent["schedules"][0]["kind"], "loop");
    assert_eq!(agent["schedules"][0]["next_fire_at_ms"], loop_fire);
    assert_eq!(agent["schedules"][0]["human"], "Every 30 minutes");
    assert_eq!(agent["schedules"][1]["id"], "9d6441d2");
    assert_eq!(agent["schedules"][1]["kind"], "wake");
    assert_eq!(agent["schedules"][1]["reason"], "check lane R merge");
    assert_eq!(agent["schedules"][1]["next_fire_at_ms"], wake_at);
    assert_eq!(agent["waits"][0]["kind"], "shell");
    assert_eq!(agent["waits"][0]["description"], "cargo nextest run lane_r");
    let info = api(
        &mut server,
        Method::AgentGet(crate::api::schema::AgentTarget {
            target: pane_id.clone(),
        }),
    );
    assert_eq!(info["result"]["agent"]["timers"]["loops"], 1);
    assert_eq!(info["result"]["agent"]["timers"]["wakes"], 1);
    assert_eq!(info["result"]["agent"]["timers"]["waits"], 1);
    assert_eq!(
        info["result"]["agent"]["timers"]["next_fire_at_ms"],
        loop_fire
    );

    // CronDelete, then a Stop with nothing left: the agent is gone from the
    // list.
    let request = run_claude_hook_asset(
        &dir,
        &pane_id,
        "timers",
        post(
            "CronDelete",
            serde_json::json!({"id": "ca70578d"}),
            serde_json::json!({"id": "ca70578d"}),
        ),
    );
    api(&mut server, request.method);
    for request in claude_hook_asset_requests(
        &dir,
        &pane_id,
        "stop",
        serde_json::json!({
            "hook_event_name": "Stop", "session_id": SESSION_ID,
            "background_tasks": [], "session_crons": [],
        }),
    ) {
        api(&mut server, request.method);
    }
    let response = api(
        &mut server,
        Method::AgentsTimers(crate::api::schema::AgentsTimersParams::default()),
    );
    assert_eq!(response["result"]["agents"], serde_json::json!([]));

    // A wake again, then the agent exits: the real detection path drops
    // it and moves the push revision.
    let request = run_claude_hook_asset(
        &dir,
        &pane_id,
        "timers",
        post(
            "ScheduleWakeup",
            serde_json::json!({"delaySeconds": 600, "reason": "later", "prompt": "p"}),
            serde_json::json!({"scheduledFor": now_ms + 600_000}),
        ),
    );
    api(&mut server, request.method);
    assert_eq!(server.app.agent_timers_infos(None).len(), 1);
    let rev = server.app.state.agent_timers_view_rev;
    observe_agent_exit(&mut server);
    assert!(
        server.app.state.agent_timers_view_rev > rev,
        "clients hear of it"
    );
    assert!(server.app.agent_timers_infos(None).is_empty());

    shutdown_test_runtimes(&mut server);
    let _ = fs::remove_dir_all(&dir);
}

/// A subagent resumed with SendMessage starts a background shell and ends
/// its turn waiting on it (captured from Claude Code 2.1.337, ids
/// shortened; the session cron is synthetic): its SubagentStop carries the
/// session's `background_tasks`, and the asset sends `stop` for it, then
/// `tasks`, which replaces only the background task set, so the new shell
/// counts before any main Stop and a sibling subagent Claude does not list
/// (a foreground one) keeps its count (Claude integration v18). A helper
/// agent's SubagentStop (no agent_type) still sends nothing, and one without
/// `background_tasks` (an older Claude Code) still sends just `stop`.
#[cfg(unix)]
#[tokio::test]
async fn claude_subagent_stop_counts_the_shells_a_resumed_subagent_leaves_running() {
    use crate::api::schema::SubagentEvent;

    let dir = std::env::temp_dir().join(format!("hfs-subagent-stop-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    let (mut server, _rx) = server_with_claude(Some(SESSION_ID));
    let terminal_id = root_terminal_id(&server);
    server
        .app
        .state
        .terminals
        .get_mut(&terminal_id)
        .unwrap()
        .set_detected_state(Some(Agent::Claude), AgentState::Working);
    let pane_id = server
        .app
        .public_pane_id(0, root_pane(&server))
        .expect("public pane id");
    let counts = |server: &HeadlessServer| {
        let terminal = server.app.state.terminals.get(&terminal_id).unwrap();
        (
            terminal.active_subagent_count(),
            terminal.active_background_task_count(),
        )
    };
    let subagent = serde_json::json!({
        "id": "a4ec5b24", "type": "subagent", "status": "running",
        "description": "sleeper", "agent_type": "general-purpose",
    });
    let shell = |id: &str, command: &str| {
        serde_json::json!({
            "id": id, "type": "shell", "status": "running",
            "description": command, "command": command,
        })
    };
    let start = |id: &str| {
        serde_json::json!({
            "hook_event_name": "SubagentStart",
            "agent_id": id,
            "agent_type": "general-purpose",
        })
    };

    // The main turn that resumed it ends: the subagent and its first shell.
    for request in claude_hook_asset_requests(
        &dir,
        &pane_id,
        "stop",
        serde_json::json!({
            "hook_event_name": "Stop",
            "session_id": SESSION_ID,
            "background_tasks": [subagent.clone(), shell("bfswbes6b", "sleep 300")],
            "session_crons": [],
        }),
    ) {
        api(&mut server, request.method);
    }
    assert_eq!(counts(&server), (1, 1));
    // A sibling Claude does not list in background_tasks (a foreground one).
    api(
        &mut server,
        run_claude_hook_asset(&dir, &pane_id, "subagent", start("f00d")).method,
    );
    assert_eq!(counts(&server), (2, 1));

    // The resumed subagent starts a second shell and ends its turn.
    let requests = claude_hook_asset_requests(
        &dir,
        &pane_id,
        "subagent",
        serde_json::json!({
            "hook_event_name": "SubagentStop",
            "session_id": SESSION_ID,
            "stop_hook_active": false,
            "agent_id": "a4ec5b24",
            "agent_type": "general-purpose",
            "background_tasks": [
                subagent.clone(),
                shell("bfswbes6b", "sleep 300"),
                shell("bz9rq9e6t", "sleep 200"),
            ],
            "session_crons": [{"id": "c1", "schedule": "*/5 * * * *", "recurring": true}],
        }),
    );
    assert_eq!(requests.len(), 2, "the stop, then the tasks: {requests:?}");
    let Method::PaneReportSubagent(stop) = &requests[0].method else {
        panic!("unexpected hook request: {:?}", requests[0]);
    };
    assert_eq!(stop.event, SubagentEvent::Stop);
    assert_eq!(stop.subagent_id, "a4ec5b24");
    let Method::PaneReportSubagent(tasks) = &requests[1].method else {
        panic!("unexpected hook request: {:?}", requests[1]);
    };
    assert_eq!(tasks.event, SubagentEvent::Tasks);
    assert!(tasks.subagent_ids.is_empty(), "{tasks:?}");
    assert_eq!(
        tasks.background_task_ids.as_deref().unwrap_or_default(),
        ["bfswbes6b", "bz9rq9e6t", "cron:c1"]
    );
    for request in requests {
        let response = api(&mut server, request.method);
        assert!(response.get("error").is_none(), "{response}");
    }
    // No transcript path here: the server takes the shell this stop newly
    // lists (not the cron) as the subagent's own, so it waits on it.
    assert_eq!(
        counts(&server),
        (2, 3),
        "the sibling stays, the subagent waits on its new shell; its shells and the cron count"
    );

    // Its first shell ends, it wakes and ends its turn again: no main Stop
    // follows, and the finished shell drops out. Its stop newly lists
    // nothing, so without a transcript it no longer waits (the fallback's
    // known gap: a shell an earlier report listed is missed).
    let requests = claude_hook_asset_requests(
        &dir,
        &pane_id,
        "subagent",
        serde_json::json!({
            "hook_event_name": "SubagentStop",
            "agent_id": "a4ec5b24",
            "agent_type": "general-purpose",
            "background_tasks": [subagent.clone(), shell("bz9rq9e6t", "sleep 200")],
        }),
    );
    for request in requests {
        api(&mut server, request.method);
    }
    assert_eq!(counts(&server), (1, 1));

    // Claude's helper agents (no agent_type) send nothing.
    assert!(claude_hook_asset_request(
        &dir,
        &pane_id,
        "subagent",
        serde_json::json!({
            "hook_event_name": "SubagentStop",
            "agent_id": "aa868ee9",
            "agent_type": "",
            "background_tasks": [],
        }),
    )
    .is_none());
    assert_eq!(counts(&server), (1, 1));

    // An older Claude Code (no background_tasks): just the stop.
    let requests = claude_hook_asset_requests(
        &dir,
        &pane_id,
        "subagent",
        serde_json::json!({
            "hook_event_name": "SubagentStop",
            "agent_id": "f00d",
            "agent_type": "general-purpose",
        }),
    );
    assert_eq!(requests.len(), 1, "{requests:?}");
    let Method::PaneReportSubagent(params) = &requests[0].method else {
        panic!("unexpected hook request: {:?}", requests[0]);
    };
    assert_eq!(params.event, SubagentEvent::Stop);
    api(&mut server, requests[0].method.clone());
    assert_eq!(counts(&server), (0, 1));

    shutdown_test_runtimes(&mut server);
    let _ = fs::remove_dir_all(&dir);
}

/// A background subagent that ends its turn while a shell it started runs
/// waits on it (captured from Claude Code 2.1.346, ids shortened, paths
/// sanitized): Claude marks it completed and the main agent's Stop lists
/// only the shell, yet Claude wakes it when the shell ends. Its SubagentStop
/// hook reads `agent_transcript_path` (flushed by then) for the tasks it
/// started (a Bash result's "running in background with ID: <id>", or
/// toolUseResult `backgroundTaskId` in an interactive Claude; a Monitor's
/// "Monitor started (task <id>" or `taskId`) and sends them as `waiting_on`
/// with the session's tasks on its `stop`, so herdr keeps counting it until
/// a later report no longer lists them. A sibling's shell is not its own;
/// without a readable transcript the tasks its stop newly lists are.
#[cfg(unix)]
#[tokio::test]
async fn claude_subagent_waiting_on_its_own_shell_counts_until_the_shell_ends() {
    use crate::api::schema::SubagentEvent;

    let dir = std::env::temp_dir().join(format!("hfs-subagent-wait-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(dir.join("subagents")).unwrap();
    let (mut server, _rx) = server_with_claude(Some(SESSION_ID));
    let terminal_id = root_terminal_id(&server);
    server
        .app
        .state
        .terminals
        .get_mut(&terminal_id)
        .unwrap()
        .set_detected_state(Some(Agent::Claude), AgentState::Working);
    let pane_id = server
        .app
        .public_pane_id(0, root_pane(&server))
        .expect("public pane id");
    let counts = |server: &HeadlessServer| {
        let terminal = server.app.state.terminals.get(&terminal_id).unwrap();
        (
            terminal.active_subagent_count(),
            terminal.active_background_task_count(),
        )
    };
    let subagent = |id: &str, description: &str| {
        serde_json::json!({
            "id": id, "type": "subagent", "status": "running",
            "description": description, "agent_type": "general-purpose",
        })
    };
    let task = |id: &str, kind: &str, command: &str| {
        serde_json::json!({
            "id": id, "type": kind, "status": "running",
            "description": command, "command": command,
        })
    };
    // The subagents' transcripts as Claude writes them (one JSON object a
    // line; the Bash one from `claude -p`, the interactive form below).
    let transcript = |id: &str, lines: &[serde_json::Value]| {
        let path = dir.join("subagents").join(format!("agent-{id}.jsonl"));
        let text: String = lines.iter().map(|line| format!("{line}\n")).collect();
        fs::write(&path, text).unwrap();
        path.display().to_string()
    };
    // The subagent's own tool call (an assistant tool_use), then its result
    // (a user record's tool_result with that tool_use_id).
    let tool_use = |agent: &str, tool_id: &str, name: &str| {
        serde_json::json!({
            "isSidechain": true, "agentId": agent, "type": "assistant",
            "message": {"role": "assistant", "content": [{
                "type": "tool_use", "id": tool_id, "name": name,
                "input": {"command": "sleep 45", "run_in_background": true},
            }]},
        })
    };
    let tool_result = |agent: &str, tool_id: &str, content: &str, result: serde_json::Value| {
        serde_json::json!({
            "isSidechain": true, "agentId": agent, "type": "user",
            "message": {"role": "user", "content": [{
                "tool_use_id": tool_id, "type": "tool_result",
                "content": content, "is_error": false,
            }]},
            "toolUseResult": result,
        })
    };
    // The prompt, the subagent's own text and a file it read all quote a
    // sibling's shell (bsib00001): none of that is its own.
    let quoted = "Command running in background with ID: bsib00001. Output is being written to: /tmp/claude/tasks/bsib00001.output.";
    let shell_path = transcript(
        "a6f9",
        &[
            serde_json::json!({
                "isSidechain": true, "agentId": "a6f9", "type": "user",
                "message": {"role": "user", "content": format!("Check this: {quoted}")},
            }),
            serde_json::json!({
                "isSidechain": true, "agentId": "a6f9", "type": "assistant",
                "message": {"role": "assistant", "content": [{"type": "text", "text": quoted}]},
            }),
            tool_use("a6f9", "toolu_read", "Read"),
            tool_result(
                "a6f9",
                "toolu_read",
                quoted,
                serde_json::json!({"backgroundTaskId": "bsib00001"}),
            ),
            tool_use("a6f9", "toolu_bash", "Bash"),
            tool_result(
                "a6f9",
                "toolu_bash",
                "Command running in background with ID: blgh725s9. Output is being written to: /tmp/claude/tasks/blgh725s9.output. You will be notified when it completes.",
                serde_json::Value::Null,
            ),
        ],
    );
    let monitor_path = transcript(
        "a7ca",
        &[
            tool_use("a7ca", "toolu_monitor", "Monitor"),
            tool_result(
                "a7ca",
                "toolu_monitor",
                "Monitor started (task b7jnz2xxy, expires in 1m unless the source ends first).",
                serde_json::json!({"taskId": "b7jnz2xxy", "timeoutMs": 60000, "persistent": false}),
            ),
        ],
    );
    let stop_input = |id: &str, path: &str, tasks: serde_json::Value| {
        serde_json::json!({
            "hook_event_name": "SubagentStop",
            "session_id": SESSION_ID,
            "stop_hook_active": false,
            "agent_id": id,
            "agent_type": "general-purpose",
            "agent_transcript_path": path,
            "background_tasks": tasks,
            "session_crons": [],
        })
    };
    let start = |id: &str| {
        serde_json::json!({
            "hook_event_name": "SubagentStart",
            "agent_id": id,
            "agent_type": "general-purpose",
        })
    };
    for id in ["a6f9", "a7ca"] {
        api(
            &mut server,
            run_claude_hook_asset(&dir, &pane_id, "subagent", start(id)).method,
        );
    }
    assert_eq!(counts(&server), (2, 0));

    // The Bash subagent ends its turn with its shell running.
    let requests = claude_hook_asset_requests(
        &dir,
        &pane_id,
        "subagent",
        stop_input(
            "a6f9",
            &shell_path,
            serde_json::json!([
                subagent("a6f9", "Background sleep shell"),
                subagent("a7ca", "Monitor tick test"),
                task("blgh725s9", "shell", "sleep 45; echo shell-done"),
                task("bsib00001", "shell", "sleep 600"),
            ]),
        ),
    );
    assert_eq!(requests.len(), 2, "the stop, then the tasks: {requests:?}");
    let Method::PaneReportSubagent(stop) = &requests[0].method else {
        panic!("unexpected hook request: {:?}", requests[0]);
    };
    assert_eq!(stop.event, SubagentEvent::Stop);
    assert_eq!(
        stop.background_task_ids.as_deref().unwrap_or_default(),
        ["blgh725s9", "bsib00001"]
    );
    assert_eq!(
        stop.waiting_on.as_deref(),
        Some(&["blgh725s9".to_string()][..]),
        "a quoted sibling shell is not its own"
    );
    assert_eq!(stop.description.as_deref(), Some("Background sleep shell"));
    for request in requests {
        let response = api(&mut server, request.method);
        assert!(response.get("error").is_none(), "{response}");
    }
    assert_eq!(
        counts(&server),
        (2, 2),
        "it waits on its shell; the sibling's shell counts as a task"
    );

    // The Monitor subagent ends its turn: its monitor is its own, the
    // sibling's shell is not.
    let requests = claude_hook_asset_requests(
        &dir,
        &pane_id,
        "subagent",
        stop_input(
            "a7ca",
            &monitor_path,
            serde_json::json!([
                subagent("a7ca", "Monitor tick test"),
                task("blgh725s9", "shell", "sleep 45; echo shell-done"),
                task("b7jnz2xxy", "monitor", "sleep 12; echo tick"),
            ]),
        ),
    );
    let Method::PaneReportSubagent(stop) = &requests[0].method else {
        panic!("unexpected hook request: {:?}", requests[0]);
    };
    assert_eq!(
        stop.waiting_on.as_deref(),
        Some(&["b7jnz2xxy".to_string()][..])
    );
    for request in requests {
        api(&mut server, request.method);
    }
    assert_eq!(counts(&server), (2, 2));

    // The main turn ends: Claude lists the tasks, neither subagent.
    for request in claude_hook_asset_requests(
        &dir,
        &pane_id,
        "stop",
        serde_json::json!({
            "hook_event_name": "Stop",
            "session_id": SESSION_ID,
            "background_tasks": [
                task("blgh725s9", "shell", "sleep 45; echo shell-done"),
                task("b7jnz2xxy", "monitor", "sleep 12; echo tick"),
            ],
            "session_crons": [],
        }),
    ) {
        api(&mut server, request.method);
    }
    server
        .app
        .state
        .terminals
        .get_mut(&terminal_id)
        .unwrap()
        .set_detected_state(Some(Agent::Claude), AgentState::Idle);
    assert_eq!(counts(&server), (2, 2), "both still wait");

    // The monitor ends: Claude wakes its subagent (a start), which ends its
    // turn with nothing of its own left.
    api(
        &mut server,
        run_claude_hook_asset(&dir, &pane_id, "subagent", start("a7ca")).method,
    );
    assert_eq!(counts(&server), (2, 2));
    for request in claude_hook_asset_requests(
        &dir,
        &pane_id,
        "subagent",
        stop_input(
            "a7ca",
            &monitor_path,
            serde_json::json!([
                subagent("a7ca", "Monitor tick test"),
                task("blgh725s9", "shell", "sleep 45; echo shell-done"),
            ]),
        ),
    ) {
        api(&mut server, request.method);
    }
    assert_eq!(counts(&server), (1, 1), "the shell's subagent still waits");

    // The shell ends: the main agent's notification turn ends with none.
    for request in claude_hook_asset_requests(
        &dir,
        &pane_id,
        "stop",
        serde_json::json!({
            "hook_event_name": "Stop",
            "session_id": SESSION_ID,
            "background_tasks": [],
            "session_crons": [],
        }),
    ) {
        api(&mut server, request.method);
    }
    assert_eq!(counts(&server), (0, 0));

    // An unreadable transcript: no `waiting_on`, and the server takes the
    // tasks this stop newly lists (here the new shell, not the old one).
    api(
        &mut server,
        run_claude_hook_asset(&dir, &pane_id, "subagent", start("b1")).method,
    );
    for request in claude_hook_asset_requests(
        &dir,
        &pane_id,
        "stop",
        serde_json::json!({
            "hook_event_name": "Stop",
            "session_id": SESSION_ID,
            "background_tasks": [subagent("b1", "lane b"), task("bold", "shell", "sleep 300")],
            "session_crons": [],
        }),
    ) {
        api(&mut server, request.method);
    }
    assert_eq!(counts(&server), (1, 1));
    let requests = claude_hook_asset_requests(
        &dir,
        &pane_id,
        "subagent",
        stop_input(
            "b1",
            &dir.join("subagents/agent-b1.jsonl").display().to_string(),
            serde_json::json!([
                subagent("b1", "lane b"),
                task("bold", "shell", "sleep 300"),
                task("bnew", "shell", "sleep 200"),
            ]),
        ),
    );
    let Method::PaneReportSubagent(stop) = &requests[0].method else {
        panic!("unexpected hook request: {:?}", requests[0]);
    };
    assert!(stop.waiting_on.is_none(), "{stop:?}");
    for request in requests {
        api(&mut server, request.method);
    }
    assert_eq!(counts(&server), (1, 2), "b1 waits on bnew");
    let message = {
        let terminal = server.app.state.terminals.get(&terminal_id).unwrap();
        terminal.waiting_subagent_labels()
    };
    assert_eq!(message, ["lane b"]);

    shutdown_test_runtimes(&mut server);
    let _ = fs::remove_dir_all(&dir);
}

/// Closing a tab that hosts a Claude Code agent records its session, the
/// record reaches `session.closed_list`, and `session.closed_reopen` opens a
/// tab in the same space with the same label that types the native resume
/// command for the same session into its new shell and keeps the session on
/// the pane; the record is gone afterwards. Runs against a private config
/// directory (nextest gives each test its own process).
#[cfg(unix)]
#[tokio::test]
async fn closed_agent_tab_reopens_from_the_list_with_the_same_session() {
    use crate::api::schema::{ClosedSessionTarget, EmptyParams, TabTarget};

    let dir = std::env::temp_dir().join(format!("herdr-fork-smoke-closed-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(dir.join("project")).unwrap();
    std::env::set_var("HOME", dir.join("home"));
    std::env::set_var("XDG_CONFIG_HOME", dir.join("config"));
    std::env::remove_var(crate::session::SESSION_ENV_VAR);
    assert!(crate::persist::closed_sessions::store_path().starts_with(&dir));

    let (mut server, _rx) = server_with_claude(Some(SESSION_ID));
    server.app.policy.persist_session = true;
    server.app.state.default_shell = "/bin/cat".into();
    server.app.state.shell_mode = crate::config::ShellModeConfig::NonLogin;
    // `/bin/cat` is not a shell prompt: let the reopen type into it.
    server.app.coordinator.assume_shell_ready = true;
    server.app.state.workspaces[0].tabs[0].custom_name = Some("review".into());
    server.app.state.workspaces[0].test_add_tab(Some("other"));
    server.app.state.ensure_test_terminals();
    let root_terminal = root_terminal_id(&server);
    server
        .app
        .state
        .terminals
        .get_mut(&root_terminal)
        .unwrap()
        .cwd = dir.join("project");

    let tab_id = server.app.public_tab_id(0, 0).unwrap();
    let closed = api(&mut server, Method::TabClose(TabTarget { tab_id }));
    assert_eq!(closed["result"]["type"], "ok", "{closed}");

    let listed = api(
        &mut server,
        Method::SessionClosedList(EmptyParams::default()),
    );
    let sessions = listed["result"]["sessions"].as_array().expect("a list");
    assert_eq!(sessions.len(), 1, "{listed}");
    assert_eq!(sessions[0]["session_id"], SESSION_ID);
    assert_eq!(sessions[0]["label"], "review");
    let id = sessions[0]["id"].as_str().unwrap().to_string();

    let reopened = api(
        &mut server,
        Method::SessionClosedReopen(ClosedSessionTarget { id }),
    );
    assert_eq!(reopened["result"]["type"], "tab_created", "{reopened}");
    assert_eq!(reopened["result"]["tab"]["label"], "review");
    assert_eq!(
        reopened["result"]["tab"]["workspace_id"],
        server.app.public_workspace_id(0)
    );

    let workspace = &server.app.state.workspaces[0];
    let tab = &workspace.tabs[workspace.active_tab];
    let terminal_id = tab.terminal_id(tab.root_pane).unwrap().clone();
    let session = server.app.state.terminals[&terminal_id]
        .persistable_agent_session()
        .expect("the reopened pane holds the session");
    assert_eq!(session.session_ref.value, SESSION_ID);
    assert_eq!(session.agent, "claude");

    let resume = format!("claude --resume {SESSION_ID}");
    let runtime = server
        .app
        .terminal_runtimes
        .get(&terminal_id)
        .expect("the reopened tab runs a shell");
    for _ in 0..80 {
        if runtime
            .snapshot_history()
            .is_some_and(|text| text.contains(&resume))
        {
            break;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    assert!(
        runtime
            .snapshot_history()
            .is_some_and(|text| text.contains(&resume)),
        "the native resume command reaches the new shell"
    );

    let after = api(
        &mut server,
        Method::SessionClosedList(EmptyParams::default()),
    );
    assert_eq!(after["result"]["sessions"], serde_json::json!([]));

    shutdown_test_runtimes(&mut server);
    let _ = fs::remove_dir_all(&dir);
}

/// `news.status` answers on a plain server (scheduling off, nothing in
/// flight, no history) and `news.run` opens the `News` tab in the first
/// space without focusing it, types the bundled runner's command into its
/// shell, and reports the run in flight; a second `news.run` is refused
/// while it lasts. Runs against a private news home (the tab's shell is
/// `/bin/cat`, so nothing actually runs).
#[cfg(unix)]
#[tokio::test]
async fn news_status_and_run_reach_the_news_tab() {
    use crate::api::schema::EmptyParams;

    let dir = std::env::temp_dir().join(format!("herdr-fork-smoke-news-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();

    let (mut server, _rx) = server_with_claude(None);
    server.app.state.default_shell = "/bin/cat".into();
    server.app.state.shell_mode = crate::config::ShellModeConfig::NonLogin;
    server.app.state.workspaces[0].tabs[0].custom_name = Some("work".into());

    let status = api(&mut server, Method::NewsStatus(EmptyParams::default()));
    assert_eq!(status["result"]["type"], "news_status", "{status}");
    assert_eq!(status["result"]["status"]["enabled"], false);
    assert!(status["result"]["status"].get("run").is_none());
    assert_eq!(status["result"]["status"]["recent"], serde_json::json!([]));

    let refused = api(&mut server, Method::NewsRun(EmptyParams::default()));
    assert_eq!(refused["error"]["code"], "news_unavailable", "{refused}");

    server.app.news.home = Some(dir.join("news"));
    let started = api(&mut server, Method::NewsRun(EmptyParams::default()));
    assert_eq!(started["result"]["type"], "news_status", "{started}");
    let run = &started["result"]["status"]["run"];
    assert_eq!(run["trigger"], "manual");
    assert_eq!(
        run["phase"], "starting",
        "cat is not a shell prompt, so the pane gets `q` first: {started}"
    );
    let tab_id = started["result"]["status"]["tab_id"]
        .as_str()
        .expect("the News tab id")
        .to_string();

    let workspace = &server.app.state.workspaces[0];
    assert_eq!(workspace.tabs.len(), 2);
    assert_eq!(workspace.tabs[1].custom_name.as_deref(), Some("News"));
    assert_eq!(workspace.active_tab, 0, "the News tab is not focused");
    assert_eq!(
        server.app.public_tab_id(0, 1).as_deref(),
        Some(tab_id.as_str())
    );
    let tab = &workspace.tabs[1];
    let terminal_id = tab.terminal_id(tab.root_pane).unwrap().clone();
    assert!(
        crate::integration::news_assets::runner_path(&dir.join("news")).is_file(),
        "the runner is installed under the home"
    );

    let runtime = server
        .app
        .terminal_runtimes
        .get(&terminal_id)
        .expect("the News tab runs a shell");
    // The quit sequence (CSI 9999 ~) renders as nothing, so the busy pane's
    // screen cannot show it; app::news::tests checks the bytes themselves.
    let _ = runtime;

    // The prompt is back: the next scheduler pass types the command.
    server.app.news.assume_shell_ready = true;
    assert!(server
        .app
        .handle_news_tasks(std::time::Instant::now() + Duration::from_secs(1)));
    let status = api(&mut server, Method::NewsStatus(EmptyParams::default()));
    assert_eq!(
        status["result"]["status"]["run"]["phase"], "running",
        "{status}"
    );

    let command = "--trigger manual";
    let runtime = server
        .app
        .terminal_runtimes
        .get(&terminal_id)
        .expect("the News tab runs a shell");
    for _ in 0..80 {
        if runtime
            .snapshot_history()
            .is_some_and(|text| text.contains(command))
        {
            break;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    let history = runtime.snapshot_history().unwrap_or_default();
    assert!(
        history.contains("news_run.py"),
        "the runner command reaches the shell: {history}"
    );
    assert!(history.contains(command), "{history}");

    let again = api(&mut server, Method::NewsRun(EmptyParams::default()));
    assert_eq!(again["error"]["code"], "news_run_in_flight", "{again}");
    assert_eq!(
        server.app.state.workspaces[0].tabs.len(),
        2,
        "no second tab"
    );

    shutdown_test_runtimes(&mut server);
    let _ = fs::remove_dir_all(&dir);
}

/// Turning news on for a desk that has never run (no run log, no editions)
/// starts a first run on the next scheduled-tasks pass of the headless
/// loop, before any listed time: the News tab appears and the run is in
/// flight as `scheduled`; the next pass starts nothing more.
#[cfg(unix)]
#[tokio::test]
async fn news_enabled_on_a_desk_that_never_ran_starts_a_first_run() {
    let dir = std::env::temp_dir().join(format!(
        "herdr-fork-smoke-news-first-{}",
        std::process::id()
    ));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();

    let (mut server, _rx) = server_with_claude(None);
    server.app.state.default_shell = "/bin/cat".into();
    server.app.state.shell_mode = crate::config::ShellModeConfig::NonLogin;
    server.app.news.home = Some(dir.join("news"));
    // Noon, a start a minute ago: no listed time is owed.
    server.app.news.local_override = Some((
        crate::app::news::LocalClock {
            minute_of_day: 12 * 60,
            second: 0,
        },
        "2026-09-29",
    ));
    server.app.news.last_started_at = Some(crate::app::news::unix_now() - 60);
    let now = std::time::Instant::now();
    server.handle_scheduled_tasks_headless(now, false);
    assert!(server.app.news.run.is_none(), "news is off");

    server.app.news.apply_config(&crate::config::NewsConfig {
        enabled: true,
        ..crate::config::NewsConfig::default()
    });
    assert!(
        server
            .app
            .next_news_deadline(now)
            .is_some_and(|at| at <= now),
        "the loop wakes at once"
    );
    assert!(server.handle_scheduled_tasks_headless(now, false));
    let run = server.app.news.run.as_ref().expect("the first run started");
    assert_eq!(run.trigger, crate::app::news::NewsTrigger::Scheduled);
    let workspace = &server.app.state.workspaces[0];
    assert_eq!(workspace.tabs.len(), 2);
    assert_eq!(workspace.tabs[1].custom_name.as_deref(), Some("News"));

    server.app.news.run = None;
    server.handle_scheduled_tasks_headless(std::time::Instant::now(), false);
    assert!(server.app.news.run.is_none(), "only one first run");
    assert_eq!(server.app.state.workspaces[0].tabs.len(), 2);

    shutdown_test_runtimes(&mut server);
    let _ = fs::remove_dir_all(&dir);
}

/// A finished run's `decision.notify` becomes a `SemanticNotification` of
/// kind Custom, sent through the same client-shell path as
/// `notification.show`, carrying the News pane so a click focuses it. With
/// no client shell it waits in the queue and goes out when one attaches
/// (the flush at the end of the client-connected block); the rate limit
/// holds it for a second at most.
#[cfg(unix)]
#[tokio::test]
async fn news_notification_waits_for_a_client_shell_and_reaches_it_on_attach() {
    let dir = std::env::temp_dir().join(format!(
        "herdr-fork-smoke-news-notify-{}",
        std::process::id()
    ));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(dir.join("news/runs")).unwrap();
    let home = dir.join("news");

    let (mut server, _rx) = server_with_claude(None);
    server.app.news.home = Some(home.clone());
    // A fixed local clock (noon): the real one would land inside the default
    // quiet hours 00:00-08:00 at night and hold the notification.
    server.app.news.local_override = Some((
        crate::app::news::LocalClock {
            minute_of_day: 12 * 60,
            second: 0,
        },
        "2026-09-29",
    ));
    server.app.state.workspaces[0].tabs[0].set_custom_name("News".into());
    server.app.news.tab_id = server.app.public_tab_id(0, 0);
    let news_pane = server.app.public_pane_id(0, root_pane(&server)).unwrap();

    // A run in flight, then its record with the editor's request.
    let now = std::time::Instant::now();
    let started = 1_800_000_000;
    server.app.news.run = Some(crate::app::news::NewsRun {
        started_at: started,
        started: crate::app::news::iso_utc(started),
        trigger: crate::app::news::NewsTrigger::Scheduled,
        index_len: 0,
        watch_from: now,
        phase: crate::app::news::NewsPhase::Running { next_poll: now },
    });
    fs::write(
        crate::persist::news::index_path(&home),
        format!(
            "{{\"started\":\"{}\",\"trigger\":\"scheduled\",\"outcome\":\"ok\",\"edition\":2,\"decision\":{{\"changed\":true,\"notify\":{{\"title\":\"Sonnet 5.5\",\"body\":\"Out now.\",\"urgency\":\"high\"}}}}}}\n",
            crate::app::news::iso_utc(started + 5)
        ),
    )
    .unwrap();
    assert!(server.app.handle_news_tasks(now + Duration::from_secs(5)));
    assert!(server.app.news.run.is_none());
    assert_eq!(server.app.news.notify.pending.len(), 1);
    assert!(
        !server.flush_news_notifications(now),
        "no client shell: the notification waits"
    );
    assert_eq!(server.app.news.notify.pending.len(), 1);

    // A client shell attaches.
    let (shell_tx, shell_control, _shell_frames) = test_client_writer();
    server.clients.insert(
        1,
        ClientConnection::new_with_mode(
            ClientConnectionMode::ClientShell,
            (80, 24),
            crate::kitty_graphics::HostCellSize::default(),
            1,
            RenderEncoding::SemanticFrame,
            Some(shell_tx),
        ),
    );
    assert!(server.flush_news_notifications(now));
    let message = read_server_message(
        shell_control
            .recv_timeout(Duration::from_millis(200))
            .expect("the notification reaches the shell"),
    );
    let ServerMessage::SemanticNotification(notification) = message else {
        panic!("expected a semantic notification, got {message:?}");
    };
    assert_eq!(
        notification.kind,
        protocol::SemanticNotificationKind::Custom
    );
    assert_eq!(notification.title, "News: Sonnet 5.5");
    assert_eq!(notification.body.as_deref(), Some("Out now."));
    assert_eq!(
        notification.sound,
        Some(protocol::SemanticNotificationSound::Done)
    );
    assert_eq!(notification.pane_id.as_deref(), Some(news_pane.as_str()));
    assert_eq!(
        notification.tab_id,
        server.app.public_tab_id(0, 0),
        "the card focuses the News tab"
    );
    assert!(server.app.news.notify.pending.is_empty());

    // Within a second of a delivery the rate limit holds the next one.
    server
        .app
        .news
        .notify
        .pending
        .push(crate::persist::news::PendingNewsNotify {
            kind: "failures".into(),
            title: "News runs failing".into(),
            body: None,
            high: false,
            deliver_after: 0,
            queued_at: started,
        });
    assert!(!server.flush_news_notifications(now));
    assert_eq!(
        server.app.news.notify_retry_at,
        Some(now + Duration::from_secs(1))
    );
    assert_eq!(
        server.app.next_news_deadline(now),
        Some(now + Duration::from_secs(1)),
        "the loop wakes for the retry"
    );
    assert!(server.flush_news_notifications(now + Duration::from_secs(1)));
    assert!(server.app.news.notify_retry_at.is_none());
    assert!(shell_control
        .recv_timeout(Duration::from_millis(200))
        .is_ok());

    // A retry deadline left behind when the last client shell goes is
    // cleared by the next flush: nothing to retry for, nothing to wake for.
    server.app.news.notify_retry_at = Some(now);
    server.clients.clear();
    server
        .app
        .news
        .notify
        .pending
        .push(crate::persist::news::PendingNewsNotify {
            kind: "failures".into(),
            title: "News runs failing".into(),
            body: None,
            high: false,
            deliver_after: 0,
            queued_at: started,
        });
    assert!(!server.flush_news_notifications(now + Duration::from_secs(2)));
    assert!(
        server.app.news.notify_retry_at.is_none(),
        "no client shell: the retry deadline is dropped"
    );
    assert_eq!(
        server.app.news.notify.pending.len(),
        1,
        "the notification waits"
    );
    let _ = fs::remove_dir_all(&dir);
}

/// The daily cap (two run notifications a day, a high-urgency one past it
/// once) is charged when a notification goes out, not when a run queues
/// it: a queued one replaced before delivery costs nothing, a dropped one
/// does not hold up the alert behind it.
#[cfg(unix)]
#[tokio::test]
async fn news_daily_cap_is_charged_at_delivery() {
    let (mut server, _rx) = server_with_claude(None);
    server.app.news.local_override = Some((
        crate::app::news::LocalClock {
            minute_of_day: 12 * 60,
            second: 0,
        },
        "2026-09-29",
    ));
    let (shell_tx, shell_control, _shell_frames) = test_client_writer();
    server.clients.insert(
        1,
        ClientConnection::new_with_mode(
            ClientConnectionMode::ClientShell,
            (80, 24),
            crate::kitty_graphics::HostCellSize::default(),
            1,
            RenderEncoding::SemanticFrame,
            Some(shell_tx),
        ),
    );
    let now = std::time::Instant::now();
    let pending = |kind: &str, title: &str, high: bool| crate::persist::news::PendingNewsNotify {
        kind: kind.into(),
        title: title.into(),
        body: None,
        high,
        deliver_after: 0,
        queued_at: 1_800_000_000,
    };
    let title_of = |bytes: Vec<u8>| match read_server_message(bytes) {
        ServerMessage::SemanticNotification(notification) => notification.title,
        other => panic!("expected a notification, got {other:?}"),
    };
    let second = Duration::from_secs(1);

    // Queued and replaced: the ledger is untouched until a delivery.
    server
        .app
        .news
        .notify
        .pending
        .push(pending("run", "News: first", false));
    server.app.news.notify.pending.clear();
    server
        .app
        .news
        .notify
        .pending
        .push(pending("run", "News: one", false));
    assert_eq!(server.app.news.notify.delivered, 0);
    assert!(server.flush_news_notifications(now));
    assert_eq!(
        title_of(shell_control.recv_timeout(second).unwrap()),
        "News: one"
    );
    assert_eq!(server.app.news.notify.day, "2026-09-29");
    assert_eq!(server.app.news.notify.delivered, 1);

    server
        .app
        .news
        .notify
        .pending
        .push(pending("run", "News: two", false));
    assert!(server.flush_news_notifications(now + second));
    assert_eq!(
        title_of(shell_control.recv_timeout(second).unwrap()),
        "News: two"
    );
    assert_eq!(server.app.news.notify.delivered, 2);

    // The third is dropped at delivery, and the alert queued behind it goes
    // out in the same flush.
    server
        .app
        .news
        .notify
        .pending
        .push(pending("run", "News: three", false));
    server
        .app
        .news
        .notify
        .pending
        .push(pending("failures", "News runs failing", false));
    assert!(server.flush_news_notifications(now + 2 * second));
    assert_eq!(
        title_of(shell_control.recv_timeout(second).unwrap()),
        "News runs failing"
    );
    assert!(
        server.app.news.notify.pending.is_empty(),
        "the dropped one is gone"
    );
    assert_eq!(
        server.app.news.notify.delivered, 2,
        "a dropped one is not charged"
    );

    // A high one passes the cap once, then nothing.
    server
        .app
        .news
        .notify
        .pending
        .push(pending("run", "News: urgent", true));
    assert!(server.flush_news_notifications(now + 3 * second));
    assert_eq!(
        title_of(shell_control.recv_timeout(second).unwrap()),
        "News: urgent"
    );
    assert_eq!(server.app.news.notify.delivered, 3);
    assert!(server.app.news.notify.high_extra_used);
    server
        .app
        .news
        .notify
        .pending
        .push(pending("run", "News: urgent 2", true));
    assert!(!server.flush_news_notifications(now + 4 * second));
    assert!(server.app.news.notify.pending.is_empty());
    assert!(shell_control
        .recv_timeout(Duration::from_millis(100))
        .is_err());
    assert_eq!(server.app.news.notify.delivered, 3);
}

/// `browser.resolve_caller` turns a pane id into an actor that names the
/// pane's tab, and `browser.get` reports a tab the ledger holds with that
/// actor, marking it `gone` once the pane no longer exists. The hub is
/// process-global; the tab is seeded straight into its ledger (no sidecar).
#[cfg(unix)]
#[tokio::test]
async fn browser_get_reports_a_fake_host_tab_with_its_actor() {
    use crate::api::schema::{BrowserActor, BrowserCaller, BrowserGetParams};
    use crate::browser::state::{HostTab, TabKey};

    let (mut server, _rx) = server_with_claude(None);
    server.app.state.workspaces[0].tabs[0].custom_name = Some("planner".into());
    let root_pane = server.app.state.workspaces[0].tabs[0].root_pane;
    let pane_id = server.app.public_pane_id(0, root_pane).unwrap();

    let resolved = api(
        &mut server,
        Method::BrowserResolveCaller(BrowserCaller {
            pane_id: pane_id.clone(),
        }),
    );
    assert_eq!(resolved["result"]["type"], "browser_actor", "{resolved}");
    let actor: BrowserActor = serde_json::from_value(resolved["result"]["actor"].clone()).unwrap();
    assert_eq!(actor.pane_id(), Some(pane_id.as_str()));
    assert_eq!(actor.label(), "planner · claude");

    let hub = crate::browser::hub();
    let key = TabKey::new("main", "SMOKE-T");
    hub.with_state_mut(|state| {
        state.adopt_tab(
            &key,
            &HostTab {
                target: "SMOKE-T".into(),
                url: "https://github.com/herdr/pull/412".into(),
                title: "PR".into(),
                ..Default::default()
            },
            &actor,
            1,
        );
        state.touch(
            "main",
            Some(&key),
            &actor,
            "read",
            "markdown 20k/48k",
            true,
            300,
            2,
        );
    });
    // A cursor stored with a stale herdr tab is re-resolved through the pane.
    hub.with_state_mut(|state| state.set_cursor(&pane_id, &key, Some("w9:t9"), 3));
    let got = api(&mut server, Method::BrowserGet(BrowserGetParams::default()));
    assert_eq!(got["result"]["type"], "browser_get", "{got}");
    let cursor = got["result"]["browser"]["recent_panes"]
        .as_array()
        .unwrap()
        .iter()
        .find(|cursor| cursor["pane_id"] == pane_id)
        .expect("the pane's cursor")
        .clone();
    assert_eq!(cursor["tab_id"], actor.tab_id().unwrap(), "{cursor}");
    let tab = got["result"]["browser"]["tabs"]
        .as_array()
        .unwrap()
        .iter()
        .find(|tab| tab["target_id"] == "SMOKE-T")
        .expect("the seeded tab")
        .clone();
    assert_eq!(tab["opened_by"]["kind"], "pane");
    assert_eq!(tab["opened_by"]["pane_id"], pane_id);
    assert_eq!(tab["opened_by"]["tab_label"], "planner");
    assert!(
        tab["opened_by"].get("gone").is_none(),
        "the pane exists: {tab}"
    );
    assert_eq!(tab["last"]["op"], "read");
    assert_eq!(tab["users"][0], pane_id);
    let seq = got["result"]["browser"]["seq"].as_u64().unwrap();
    let same = api(
        &mut server,
        Method::BrowserGet(BrowserGetParams {
            since_seq: Some(seq),
        }),
    );
    assert_eq!(same["result"]["browser"]["unchanged"], true, "{same}");

    // A pane id nobody has: external, and a tab whose pane is gone says so.
    let missing = api(
        &mut server,
        Method::BrowserResolveCaller(BrowserCaller {
            pane_id: "w9:p9".into(),
        }),
    );
    assert_eq!(missing["error"]["code"], "pane_not_found", "{missing}");
    hub.with_state_mut(|state| {
        let gone_actor = BrowserActor::Pane {
            pane_id: "w9:p9".into(),
            tab_id: "w9:t9".into(),
            workspace_id: "w9".into(),
            tab_label: "old".into(),
            workspace_label: None,
            agent: None,
            session: "default".into(),
            gone: false,
            shell_pid: None,
        };
        let key = TabKey::new("main", "SMOKE-GONE");
        state.adopt_tab(
            &key,
            &HostTab {
                target: "SMOKE-GONE".into(),
                ..Default::default()
            },
            &gone_actor,
            3,
        );
    });
    let got = api(&mut server, Method::BrowserGet(BrowserGetParams::default()));
    let gone = got["result"]["browser"]["tabs"]
        .as_array()
        .unwrap()
        .iter()
        .find(|tab| tab["target_id"] == "SMOKE-GONE")
        .unwrap()
        .clone();
    assert_eq!(gone["opened_by"]["gone"], true, "{gone}");
}

/// The Chromium argv herdr builds never carries an automation or
/// debugging-weakening switch, whatever `[browser] extra_args` says, and
/// never `--remote-debugging-port=0` (Chromium flags that as automated).
#[test]
fn browser_launch_argv_carries_no_automation_switches() {
    let config = crate::config::BrowserConfig {
        extra_args: vec![
            "--lang=tr".into(),
            "--enable-automation".into(),
            "--remote-debugging-port=0".into(),
            "--no-sandbox".into(),
            "--headless".into(),
        ],
        ..Default::default()
    };
    let argv = crate::browser::launch::argv(
        std::path::Path::new("/tmp/profile"),
        43210,
        true,
        &config.extra_args(),
        false,
        Some(std::path::Path::new("/tmp/host/companion")),
    );
    assert!(argv.contains(&"--remote-debugging-port=43210".to_string()));
    assert!(argv.contains(&"--load-extension=/tmp/host/companion".to_string()));
    assert!(!argv.iter().any(|a| a.contains("AutomationControlled")));
    assert!(argv.contains(&"--restore-last-session".to_string()));
    assert!(argv.contains(&"--lang=tr".to_string()));
    let own: Vec<&String> = argv
        .iter()
        .filter(|arg| crate::config::is_forbidden_switch(arg))
        .collect();
    assert_eq!(
        own.len(),
        3,
        "only herdr's profile dir, port and companion: {own:?}"
    );
    assert!(own.iter().all(|arg| {
        arg.starts_with("--user-data-dir=")
            || arg.starts_with("--remote-debugging-port=")
            || arg.starts_with("--load-extension=")
    }));
    assert!(!argv.iter().any(|arg| arg == "--remote-debugging-port=0"));
    assert!(!argv
        .iter()
        .any(|arg| arg.starts_with("--use-mock-keychain")));
}

/// `browser.settings.set` writes the server's config file and reloads it;
/// `mcp_agents` runs its file-editing fix (on temporary files here); the
/// shell hook moved to the Agents section (`moved`; neither the setting nor
/// `browser.fix` touches `.zshrc`); `wrap_agents` / `steer_wrap` write
/// `[agents] wrap`; a failing file-editing check surfaces as `setup_needed`
/// in `browser.get`.
#[tokio::test(flavor = "current_thread")]
async fn browser_settings_write_the_config_and_fix_the_codex_entries_but_never_the_hook() {
    use crate::api::schema::{
        BrowserFixParams, BrowserGetParams, BrowserSettingsSetParams, EmptyParams,
    };
    use crate::browser::setup::{self, SetupEnv};
    use std::time::Duration;

    let dir = std::env::temp_dir().join(format!(
        "herdr-fork-smoke-browser-settings-{}",
        std::process::id()
    ));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(dir.join("home/.codex")).unwrap();
    fs::create_dir_all(dir.join("bin")).unwrap();
    fs::write(dir.join("bin/herdr"), "herdr").unwrap();
    let config_path = dir.join("config.toml");
    fs::write(&config_path, "[ui]\nsidebar_layout = \"tabs\"\n").unwrap();
    std::env::set_var(crate::config::CONFIG_PATH_ENV_VAR, &config_path);
    let env = SetupEnv {
        browser_home: dir.join("browser"),
        binary: dir.join("bin/herdr"),
        shell_file: dir.join("config/shell/herdr-plus.zsh"),
        zshrc: Some(dir.join("home/.zshrc")),
        claude_json: Some(dir.join("home/.claude.json")),
        claude_bin: None,
        claude_z_bin: None,
        codex_config: Some(dir.join("home/.codex/config.toml")),
        codex_bin: None,
        home: Some(dir.join("home")),
        node_override: None,
    };
    let hub = crate::browser::hub();
    hub.set_setup_env(Some(env.clone()));
    let (mut server, _rx) = server_with_claude(None);

    // A toggle: the file gets a [browser] section, the running config follows.
    let set = api(
        &mut server,
        Method::BrowserSettingsSet(BrowserSettingsSetParams {
            key: "pin_dashboard".into(),
            value: serde_json::Value::Bool(false),
        }),
    );
    assert_eq!(set["result"]["type"], "browser_settings", "{set}");
    assert_eq!(set["result"]["settings"]["pin_dashboard"], false);
    let text = fs::read_to_string(&config_path).unwrap();
    assert!(
        text.starts_with("[ui]\nsidebar_layout = \"tabs\"\n"),
        "{text}"
    );
    assert!(text.contains("[browser]\npin_dashboard = false"), "{text}");
    assert!(!hub.config().pin_dashboard, "reloaded live");
    hub.wait_for_setup_idle(Duration::from_secs(20));

    // The colour is normalised; a bad value and an unknown key are refused.
    let set = api(
        &mut server,
        Method::BrowserSettingsSet(BrowserSettingsSetParams {
            key: "activity_color".into(),
            value: serde_json::Value::String("#00C8FF".into()),
        }),
    );
    assert_eq!(
        set["result"]["settings"]["activity_color"], "#00c8ff",
        "{set}"
    );
    assert!(fs::read_to_string(&config_path)
        .unwrap()
        .contains("activity_color = \"#00c8ff\""));
    let bad = api(
        &mut server,
        Method::BrowserSettingsSet(BrowserSettingsSetParams {
            key: "activity_color".into(),
            value: serde_json::Value::String("purple".into()),
        }),
    );
    assert_eq!(bad["error"]["code"], "invalid_request", "{bad}");
    let bad = api(
        &mut server,
        Method::BrowserSettingsSet(BrowserSettingsSetParams {
            key: "executable".into(),
            value: serde_json::Value::String("/x".into()),
        }),
    );
    assert_eq!(bad["error"]["code"], "invalid_request", "{bad}");
    hub.wait_for_setup_idle(Duration::from_secs(20));

    // mcp_agents = ["codex"]: the Codex entry is written (for this binary), nothing for Claude.
    let set = api(
        &mut server,
        Method::BrowserSettingsSet(BrowserSettingsSetParams {
            key: "mcp_agents".into(),
            value: serde_json::json!(["codex"]),
        }),
    );
    assert_eq!(
        set["result"]["settings"]["mcp_agents"],
        serde_json::json!(["codex"]),
        "{set}"
    );
    assert!(
        hub.wait_for_setup_idle(Duration::from_secs(30)),
        "the fix finishes"
    );
    let codex = fs::read_to_string(dir.join("home/.codex/config.toml")).unwrap();
    assert!(codex.contains("[mcp_servers.herdr-browser]"), "{codex}");
    assert!(
        codex.contains(&dir.join("bin/herdr").display().to_string()),
        "{codex}"
    );
    assert!(!dir.join("home/.claude.json").exists());
    let settings = api(&mut server, Method::BrowserSettings(EmptyParams::default()));
    let checks = settings["result"]["settings"]["checks"].as_array().unwrap();
    let check = |id: &str| {
        checks
            .iter()
            .find(|c| c["id"] == id)
            .unwrap_or_else(|| panic!("no check {id} in {checks:?}"))
            .clone()
    };
    assert_eq!(check("mcp_codex")["ok"], true, "{}", check("mcp_codex"));
    assert_eq!(
        check("mcp_claude")["ok"],
        true,
        "off is fine: {}",
        check("mcp_claude")
    );
    let fixes = settings["result"]["settings"]["fixes"].as_array().unwrap();
    assert!(
        fixes
            .iter()
            .any(|f| f["id"] == "mcp_codex" && f["ok"] == true),
        "{fixes:?}"
    );
    assert_eq!(settings["result"]["settings"]["fixing"], false);
    assert!(settings["result"]["settings"]["checked_at"].is_u64());

    // shell_hook moved to Settings → Agents: refused, `.zshrc` untouched;
    // browser.fix cannot reach it either.
    let other = PathBuf::from("/Users/me/.herdr-dev/config/herdr/shell/herdr-plus.zsh");
    let zshrc_before = format!("alias x=y\n{}\n", setup::zshrc_hook_line(&other));
    fs::write(dir.join("home/.zshrc"), &zshrc_before).unwrap();
    let moved = api(
        &mut server,
        Method::BrowserSettingsSet(BrowserSettingsSetParams {
            key: "shell_hook".into(),
            value: serde_json::Value::Bool(true),
        }),
    );
    assert_eq!(moved["error"]["code"], "moved", "{moved}");
    assert!(
        moved["error"]["message"]
            .as_str()
            .unwrap()
            .contains("Settings → Agents"),
        "{moved}"
    );
    hub.refresh_checks(true);
    assert!(hub.wait_for_setup_idle(Duration::from_secs(20)));
    let settings = api(&mut server, Method::BrowserSettings(EmptyParams::default()));
    assert!(
        settings["result"]["settings"]["checks"]
            .as_array()
            .unwrap()
            .iter()
            .all(|c| c["id"] != "shell_hook"),
        "{settings}"
    );
    let fix = api(
        &mut server,
        Method::BrowserFix(BrowserFixParams {
            ids: vec!["shell_hook".into()],
        }),
    );
    assert_eq!(fix["result"]["settings"]["fixing"], true, "{fix}");
    assert!(hub.wait_for_setup_idle(Duration::from_secs(30)));
    let fix = api(
        &mut server,
        Method::BrowserFix(BrowserFixParams { ids: vec![] }),
    );
    assert!(fix["result"]["settings"].is_object(), "{fix}");
    assert!(hub.wait_for_setup_idle(Duration::from_secs(30)));
    assert_eq!(
        fs::read_to_string(dir.join("home/.zshrc")).unwrap(),
        zshrc_before,
        "byte-identical: no browser path edits .zshrc"
    );
    assert!(!env.shell_file.exists());
    assert!(!dir.join("home/.zshrc.herdr-backup").exists());

    // A failing file-editing check (a stale Codex entry) is `setup_needed`.
    let got = api(&mut server, Method::BrowserGet(BrowserGetParams::default()));
    assert_eq!(got["result"]["browser"]["setup_needed"], false, "{got}");
    let codex = fs::read_to_string(dir.join("home/.codex/config.toml")).unwrap();
    fs::write(
        dir.join("home/.codex/config.toml"),
        codex.replace(
            &dir.join("bin/herdr").display().to_string(),
            "/opt/other/herdr",
        ),
    )
    .unwrap();
    hub.refresh_checks(true);
    assert!(hub.wait_for_setup_idle(Duration::from_secs(20)));
    let got = api(&mut server, Method::BrowserGet(BrowserGetParams::default()));
    assert_eq!(got["result"]["browser"]["setup_needed"], true, "{got}");
    fs::write(dir.join("home/.codex/config.toml"), codex).unwrap();
    hub.refresh_checks(true);
    assert!(hub.wait_for_setup_idle(Duration::from_secs(20)));

    // wrap_agents: the legacy key is read as the fallback; setting it
    // writes [agents] wrap and drops the legacy key in one write.
    let text = fs::read_to_string(&config_path).unwrap();
    fs::write(
        &config_path,
        text.replace("[browser]\n", "[browser]\nwrap_agents = true\n"),
    )
    .unwrap();
    server.app.reload_config();
    let settings = api(&mut server, Method::BrowserSettings(EmptyParams::default()));
    assert_eq!(
        settings["result"]["settings"]["wrap_agents"], true,
        "the effective value from the legacy key: {settings}"
    );
    let set = api(
        &mut server,
        Method::BrowserSettingsSet(BrowserSettingsSetParams {
            key: "wrap_agents".into(),
            value: serde_json::Value::Bool(false),
        }),
    );
    assert_eq!(set["result"]["settings"]["wrap_agents"], false, "{set}");
    let text = fs::read_to_string(&config_path).unwrap();
    assert!(text.contains("[agents]\nwrap = false"), "{text}");
    assert!(!text.contains("wrap_agents"), "{text}");
    hub.wait_for_setup_idle(Duration::from_secs(20));

    // steer + wrap: steer_agents and [agents] wrap in one file write.
    let set = api(
        &mut server,
        Method::BrowserSettingsSet(BrowserSettingsSetParams {
            key: "steer_wrap".into(),
            value: serde_json::Value::Bool(true),
        }),
    );
    assert_eq!(set["result"]["settings"]["steer_agents"], true, "{set}");
    assert_eq!(set["result"]["settings"]["wrap_agents"], true, "{set}");
    let text = fs::read_to_string(&config_path).unwrap();
    assert!(
        text.contains("steer_agents = true") && text.contains("[agents]\nwrap = true"),
        "{text}"
    );
    assert!(!text.contains("wrap_agents"), "{text}");
    assert!(hub.config().effective_wrap);
    hub.wait_for_setup_idle(Duration::from_secs(20));

    // A request during a running fix is queued and drained by the same worker.
    hub.run_fixes(vec!["mcp_codex".into()]);
    hub.run_fixes(vec!["mcp_claude".into()]);
    let (fixing, pending, _) = hub.setup_test_state();
    assert!(fixing);
    assert_eq!(
        pending.as_deref(),
        Some(&["mcp_claude".to_string()][..]),
        "queued behind the running fix"
    );
    hub.run_fixes(vec![]);
    assert_eq!(
        hub.setup_test_state().1.as_deref(),
        Some(&[][..]),
        "an all request absorbs the named ones"
    );
    assert!(hub.wait_for_setup_idle(Duration::from_secs(40)));
    let settings = api(&mut server, Method::BrowserSettings(EmptyParams::default()));
    let fixes = settings["result"]["settings"]["fixes"].as_array().unwrap();
    assert!(
        fixes.iter().any(|f| f["id"] == "mcp_codex"),
        "the first batch: {fixes:?}"
    );
    assert!(hub.setup_test_state().1.is_none());
    // a check result from before a fix is discarded
    let (_, _, generation) = hub.setup_test_state();
    hub.setup_test_bump();
    assert!(
        !hub.setup_test_store(Vec::new(), Some(generation)),
        "stale generation dropped"
    );
    assert!(hub.setup_test_store(Vec::new(), Some(generation + 1)));
    hub.refresh_checks(true);
    assert!(hub.wait_for_setup_idle(Duration::from_secs(20)));

    // A write the reload cannot apply (an invalid [browser] section) is an error and runs no fix.
    let text = fs::read_to_string(&config_path).unwrap();
    fs::write(
        &config_path,
        text.replace("[browser]\n", "[browser]\nenabled = \"maybe\"\n"),
    )
    .unwrap();
    let codex_before = fs::read_to_string(dir.join("home/.codex/config.toml")).unwrap();
    let refused = api(
        &mut server,
        Method::BrowserSettingsSet(BrowserSettingsSetParams {
            key: "mcp_agents".into(),
            value: serde_json::json!([]),
        }),
    );
    assert_eq!(
        refused["error"]["code"], "browser_config_write_failed",
        "{refused}"
    );
    assert!(
        refused["error"]["message"]
            .as_str()
            .unwrap()
            .contains("written but not applied"),
        "{refused}"
    );
    assert_eq!(
        hub.config().mcp_agents,
        ["codex"],
        "the running config kept the old value"
    );
    hub.wait_for_setup_idle(Duration::from_secs(20));
    assert_eq!(
        fs::read_to_string(dir.join("home/.codex/config.toml")).unwrap(),
        codex_before,
        "no fix ran on the old setting"
    );
    assert_eq!(
        fs::read_to_string(dir.join("home/.zshrc")).unwrap(),
        zshrc_before,
        "and the hook was never touched"
    );

    hub.set_setup_env(None);
    std::env::remove_var(crate::config::CONFIG_PATH_ENV_VAR);
    let _ = fs::remove_dir_all(&dir);
}

#[cfg(unix)]
/// Every `endpoint.voice.v1` payload in a client's control stream so far.
fn voice_payloads(
    control: &std::sync::mpsc::Receiver<Vec<u8>>,
) -> Vec<crate::server::headless::voice::VoicePayload> {
    let mut payloads = Vec::new();
    for message in delivered_control_messages(control) {
        if let ServerMessage::EndpointControl { kind, data } = message {
            if kind == crate::server::headless::voice::VOICE_KIND {
                payloads.push(
                    crate::server::headless::voice::VoicePayload::decode(&data)
                        .expect("voice payload decodes"),
                );
            }
        }
    }
    payloads
}

fn report_voice(server: &mut HeadlessServer, voice: crate::detect::AgentVoice) {
    let pane_id = root_pane(server);
    server.app.handle_internal_event(AppEvent::StateChanged {
        pane_id,
        agent: Some(Agent::Claude),
        state: AgentState::Idle,
        visible_blocker: false,
        visible_working: false,
        voice,
        process_exited: false,
        observed_at: std::time::Instant::now(),
    });
}

/// A detected voice mode reaches every client shell once as
/// `endpoint.voice.v1`, keyed by the same pane id the shell snapshot's agent
/// row carries; an unchanged revision sends nothing and the agent stays idle.
#[tokio::test]
async fn fork_smoke_voice_mode_reaches_every_client_keyed_like_the_agent_row() {
    let (mut server, _rx) = server_with_claude(None);
    let (first, _first_render) = connect_test_shell(&mut server, 61, 80, 23);
    let (second, _second_render) = connect_test_shell(&mut server, 62, 80, 23);
    server.render_and_stream();
    assert!(
        voice_payloads(&first).is_empty() && voice_payloads(&second).is_empty(),
        "a server that never saw a voice mode sends nothing"
    );

    report_voice(&mut server, crate::detect::AgentVoice::Live);
    server.render_and_stream();
    let snapshot = crate::server::client_shell::snapshot(&server.app, "fork-smoke", 1, None, None);
    let agent_row = snapshot.agents[0].pane_id.clone();
    assert_eq!(
        snapshot.agents[0].agent_status,
        AgentStatus::Idle,
        "a listening agent stays idle"
    );
    for control in [&first, &second] {
        let payloads = voice_payloads(control);
        assert_eq!(payloads.len(), 1, "one payload per client");
        assert_eq!(payloads[0].panes.len(), 1);
        assert_eq!(payloads[0].panes[0].pane_id, agent_row);
        assert_eq!(
            payloads[0].panes[0].voice,
            crate::api::schema::AgentVoiceMode::Live
        );
    }

    // Nothing changed: no payload. Muted, then off: one each.
    report_voice(&mut server, crate::detect::AgentVoice::Live);
    server.render_and_stream();
    assert!(voice_payloads(&first).is_empty());
    report_voice(&mut server, crate::detect::AgentVoice::Muted);
    server.render_and_stream();
    let muted = voice_payloads(&first);
    assert_eq!(muted.len(), 1);
    assert_eq!(
        muted[0].panes[0].voice,
        crate::api::schema::AgentVoiceMode::Muted
    );
    report_voice(&mut server, crate::detect::AgentVoice::Off);
    server.render_and_stream();
    let off = voice_payloads(&first);
    assert_eq!(off.len(), 1);
    assert!(off[0].panes.is_empty(), "voice mode off lists no pane");
}

fn agent_times_payloads(control: &std::sync::mpsc::Receiver<Vec<u8>>) -> Vec<(String, String)> {
    let mut payloads = Vec::new();
    for message in delivered_control_messages(control) {
        if let ServerMessage::EndpointControl { kind, data } = message {
            if kind == crate::server::headless::agent_times::AGENT_TIMES_KIND {
                payloads.push((kind, data));
            }
        }
    }
    payloads
}

fn report_state(server: &mut HeadlessServer, state: AgentState) {
    let pane_id = root_pane(server);
    server.app.handle_internal_event(AppEvent::StateChanged {
        pane_id,
        agent: Some(Agent::Claude),
        state,
        visible_blocker: false,
        visible_working: state == AgentState::Working,
        voice: crate::detect::AgentVoice::Off,
        process_exited: false,
        observed_at: std::time::Instant::now(),
    });
}

/// Fork (sidebar v2): an agent state change reaches the client shell as
/// `endpoint.agent-times.v1`, keyed by the pane id and `state_change_seq` the
/// shell snapshot's agent row carries, and the client accepts it; an
/// unchanged revision sends nothing.
#[tokio::test]
async fn agent_times_push_reaches_the_client_shell() {
    let (mut server, _rx) = server_with_claude(None);
    let (control, _render) = connect_test_shell(&mut server, 71, 80, 23);
    server.render_and_stream();
    assert!(
        agent_times_payloads(&control).is_empty(),
        "a server that never saw a state change sends nothing"
    );

    let before = crate::codex_sessions::now_unix_ms();
    report_state(&mut server, AgentState::Working);
    server.render_and_stream();
    let snapshot = crate::server::client_shell::snapshot(&server.app, "fork-smoke", 1, None, None);
    let row = &snapshot.agents[0];
    assert_eq!(row.agent_status, AgentStatus::Working);
    let payloads = agent_times_payloads(&control);
    assert_eq!(payloads.len(), 1, "one payload per change");
    let (kind, data) = &payloads[0];
    let crate::client::endpoint::EndpointControlMessage::AgentTimes(payload) =
        crate::client::endpoint::decode_endpoint_control(kind, data).expect("decodes")
    else {
        panic!("an agent times control message");
    };
    assert_eq!(payload.panes.len(), 1);
    assert_eq!(
        payload.panes[0].pane_id, row.pane_id,
        "keyed like the agent row"
    );
    assert_eq!(payload.panes[0].state_change_seq, row.state_change_seq);
    assert!(payload.panes[0].since_unix_ms >= before);
    assert!(payload.server_now_unix_ms >= payload.panes[0].since_unix_ms);

    // Nothing changed: no payload.
    report_state(&mut server, AgentState::Working);
    server.render_and_stream();
    assert!(agent_times_payloads(&control).is_empty());

    // The client shell takes it once (a repeat of the revision is ignored).
    let mut shell = crate::client::ClientShellState::new(
        crate::client::ClientShellConfig::from_config(&crate::config::Config::default()),
    );
    assert!(shell.receive_agent_times(
        &crate::client::endpoint::ClientEndpointId::Local,
        payload.clone()
    ));
    assert!(!shell.receive_agent_times(&crate::client::endpoint::ClientEndpointId::Local, payload));
}

/// Fork (state times): a time a restore or live handoff parked on the pane
/// is pushed when its agent comes back in the saved state, under the seq the
/// shell snapshot's agent row carries, so the client uses it.
#[tokio::test]
async fn a_restored_agent_state_time_reaches_the_client_shell() {
    let (mut server, _rx) = server_with_claude(None);
    let (control, _render) = connect_test_shell(&mut server, 71, 80, 23);
    server.render_and_stream();
    let _ = agent_times_payloads(&control);
    let saved = crate::codex_sessions::now_unix_ms() - 2 * 3_600_000;
    let terminal_id = root_terminal_id(&server);
    server
        .app
        .state
        .terminals
        .get_mut(&terminal_id)
        .expect("root terminal")
        .restored_agent_state_since = Some(crate::terminal::state::RestoredAgentStateSince {
        state: AgentState::Blocked,
        agent_label: Some(crate::detect::agent_label(Agent::Claude).to_string()),
        since_unix_ms: saved,
        until: std::time::Instant::now() + crate::app::agent_times::RESTORED_SINCE_GRACE,
    });

    report_state(&mut server, AgentState::Blocked);
    server.render_and_stream();
    let snapshot = crate::server::client_shell::snapshot(&server.app, "fork-smoke", 1, None, None);
    let row = &snapshot.agents[0];
    let payloads = agent_times_payloads(&control);
    let (kind, data) = payloads.last().expect("an agent times payload");
    let crate::client::endpoint::EndpointControlMessage::AgentTimes(payload) =
        crate::client::endpoint::decode_endpoint_control(kind, data).expect("decodes")
    else {
        panic!("an agent times control message");
    };
    assert_eq!(payload.panes.len(), 1);
    assert_eq!(payload.panes[0].pane_id, row.pane_id);
    assert_eq!(payload.panes[0].state_change_seq, row.state_change_seq);
    assert_eq!(
        payload.panes[0].since_unix_ms, saved,
        "the saved time, not now"
    );
}

/// Every `endpoint.tab-pins.v1` payload in a client's control stream so far.
fn tab_pins_payloads(
    control: &std::sync::mpsc::Receiver<Vec<u8>>,
) -> Vec<crate::server::headless::tab_pins::TabPinsPayload> {
    let mut payloads = Vec::new();
    for message in delivered_control_messages(control) {
        if let ServerMessage::EndpointControl { kind, data } = message {
            if kind == crate::server::headless::tab_pins::TAB_PINS_KIND {
                payloads.push(
                    crate::server::headless::tab_pins::TabPinsPayload::decode(&data)
                        .expect("tab pins payload decodes"),
                );
            }
        }
    }
    payloads
}

/// Fork (sidebar v3): `tab.set_pinned` reaches every client shell once as
/// `endpoint.tab-pins.v1`, keyed like the shell snapshot's tab row; a
/// whole-tab move carries the pin and re-sends the list under the tab's new
/// public id; the client shell takes it.
#[tokio::test]
async fn tab_pin_reaches_every_client_and_survives_a_move() {
    let (mut server, _rx) = server_with_claude(None);
    server
        .app
        .state
        .workspaces
        .push(crate::workspace::Workspace::test_new("other"));
    server.app.state.ensure_test_terminals();
    let (first, _first_render) = connect_test_shell(&mut server, 81, 80, 23);
    let (second, _second_render) = connect_test_shell(&mut server, 82, 80, 23);
    server.render_and_stream();
    assert!(
        tab_pins_payloads(&first).is_empty() && tab_pins_payloads(&second).is_empty(),
        "a server that never had a pin sends nothing"
    );

    let tab_id = server.app.public_tab_id(0, 0).expect("tab id");
    let reply = api(
        &mut server,
        Method::TabSetPinned(crate::api::schema::TabSetPinnedParams {
            tab_id: tab_id.clone(),
            pinned: true,
        }),
    );
    assert_eq!(reply["result"]["tab"]["pinned"], true, "{reply}");
    server.render_and_stream();
    let snapshot = crate::server::client_shell::snapshot(&server.app, "fork-smoke", 1, None, None);
    assert!(snapshot.tabs.iter().any(|tab| tab.tab_id == tab_id));
    for control in [&first, &second] {
        let payloads = tab_pins_payloads(control);
        assert_eq!(payloads.len(), 1, "one payload per client");
        assert_eq!(
            payloads[0].tab_ids,
            std::slice::from_ref(&tab_id),
            "keyed like the tab row"
        );
    }
    server.render_and_stream();
    assert!(
        tab_pins_payloads(&first).is_empty(),
        "an unchanged revision sends nothing"
    );

    // The whole tab moves to the other group: the pin goes with it.
    let pane_id = server
        .app
        .public_pane_id(0, root_pane(&server))
        .expect("pane id");
    let target = server.app.public_workspace_id(1);
    let moved = api(
        &mut server,
        Method::PaneMove(crate::api::schema::PaneMoveParams {
            pane_id,
            destination: crate::api::schema::PaneMoveDestination::NewTab {
                workspace_id: Some(target),
                label: Some("moved".into()),
            },
            focus: false,
        }),
    );
    assert!(moved.get("error").is_none(), "{moved}");
    server.render_and_stream();
    let payloads = tab_pins_payloads(&first);
    let last = payloads.last().expect("the move re-sends the list");
    assert_eq!(last.tab_ids.len(), 1);
    assert_ne!(last.tab_ids[0], tab_id, "the moved tab has a new public id");
    let snapshot = crate::server::client_shell::snapshot(&server.app, "fork-smoke", 1, None, None);
    let moved_row = snapshot
        .tabs
        .iter()
        .find(|tab| tab.tab_id == last.tab_ids[0])
        .expect("the pinned id is a tab row");
    assert_eq!(moved_row.label, "moved");

    // The client shell takes it once.
    let mut shell = crate::client::ClientShellState::new(
        crate::client::ClientShellConfig::from_config(&crate::config::Config::default()),
    );
    let local = crate::client::endpoint::ClientEndpointId::Local;
    assert!(shell.receive_tab_pins(&local, last.clone()));
    assert!(!shell.receive_tab_pins(&local, last.clone()));
}

/// Every message a client's control stream delivers until it has been quiet
/// for a while. The test writer forwards through a drain thread that blocks
/// on the one-slot render channel, so the render frames are drained too.
fn control_messages(
    control: &std::sync::mpsc::Receiver<Vec<u8>>,
    render: &std::sync::mpsc::Receiver<Vec<u8>>,
) -> Vec<ServerMessage> {
    let mut messages = Vec::new();
    let mut quiet = 0;
    while quiet < 3 {
        while render.try_recv().is_ok() {}
        match control.recv_timeout(Duration::from_millis(50)) {
            Ok(bytes) => {
                messages.push(read_server_message(bytes));
                quiet = 0;
            }
            Err(_) => quiet += 1,
        }
    }
    messages
}

/// The `endpoint.tab-mutes.v1` payloads among `messages`.
fn tab_mutes_payloads(
    messages: &[ServerMessage],
) -> Vec<crate::server::headless::tab_mutes::TabMutesPayload> {
    messages
        .iter()
        .filter_map(|message| match message {
            ServerMessage::EndpointControl { kind, data }
                if kind == crate::server::headless::tab_mutes::TAB_MUTES_KIND =>
            {
                Some(
                    crate::server::headless::tab_mutes::TabMutesPayload::decode(data)
                        .expect("tab mutes payload decodes"),
                )
            }
            _ => None,
        })
        .collect()
}

/// Whether `messages` hold a notification or a bell (what a mute silences).
fn rings(messages: &[ServerMessage]) -> bool {
    messages.iter().any(|message| {
        matches!(
            message,
            ServerMessage::SemanticNotification(_)
                | ServerMessage::TerminalBell { .. }
                | ServerMessage::Notify { .. }
        )
    })
}

/// Fork: `tab.set_muted` reaches every client shell once as
/// `endpoint.tab-mutes.v1`, keyed like the shell snapshot's tab row; the
/// server raises no Finished / NeedsAttention notification and forwards no
/// bell for the muted tab; a whole-tab move carries the mute and re-sends
/// the list under the tab's new public id; the client shell takes it.
#[tokio::test]
async fn fork_smoke_tab_mute_reaches_every_client_silences_the_tab_and_survives_a_move() {
    let (mut server, _rx) = server_with_claude(None);
    server
        .app
        .state
        .workspaces
        .push(crate::workspace::Workspace::test_new("other"));
    server.app.state.ensure_test_terminals();
    let (first, first_render) = connect_test_shell(&mut server, 81, 80, 23);
    let (second, second_render) = connect_test_shell(&mut server, 82, 80, 23);
    server.render_and_stream();
    assert!(
        tab_mutes_payloads(&control_messages(&first, &first_render)).is_empty()
            && tab_mutes_payloads(&control_messages(&second, &second_render)).is_empty(),
        "a server that never had a mute sends nothing"
    );

    // Unmuted, the agent's NeedsAttention and a bell reach the clients.
    let pane = root_pane(&server);
    assert!(server.forward_semantic_agent_transition(
        0,
        pane,
        AgentState::Working,
        AgentState::Blocked,
        Some("claude"),
        Some("claude"),
        Some(Agent::Claude),
    ));
    server.handle_internal_event_with_forwarding(AppEvent::TerminalBell {
        pane_id: pane,
        count: 1,
    });
    let mut heard = control_messages(&first, &first_render);
    heard.extend(control_messages(&second, &second_render));
    assert!(rings(&heard), "an unmuted tab rings");

    let tab_id = server.app.public_tab_id(0, 0).expect("tab id");
    let reply = api(
        &mut server,
        Method::TabSetMuted(crate::api::schema::TabSetMutedParams {
            tab_id: tab_id.clone(),
            muted: true,
        }),
    );
    assert_eq!(reply["result"]["tab"]["muted"], true, "{reply}");
    server.render_and_stream();
    for (control, render) in [(&first, &first_render), (&second, &second_render)] {
        let payloads = tab_mutes_payloads(&control_messages(control, render));
        assert_eq!(payloads.len(), 1, "one payload per client");
        assert_eq!(
            payloads[0].tab_ids,
            std::slice::from_ref(&tab_id),
            "keyed like the tab row"
        );
    }
    let snapshot = crate::server::client_shell::snapshot(&server.app, "fork-smoke", 1, None, None);
    assert!(snapshot.tabs.iter().any(|tab| tab.tab_id == tab_id));

    // Muted: the same transition and bell raise nothing.
    assert!(!server.forward_semantic_agent_transition(
        0,
        pane,
        AgentState::Working,
        AgentState::Blocked,
        Some("claude"),
        Some("claude"),
        Some(Agent::Claude),
    ));
    server.handle_internal_event_with_forwarding(AppEvent::TerminalBell {
        pane_id: pane,
        count: 1,
    });
    server.render_and_stream();
    let mut heard = control_messages(&first, &first_render);
    heard.extend(control_messages(&second, &second_render));
    assert!(!rings(&heard), "a muted tab stays silent: {heard:?}");
    assert!(
        tab_mutes_payloads(&heard).is_empty(),
        "an unchanged revision sends nothing"
    );

    // The whole tab moves to the other group: the mute goes with it.
    let pane_id = server.app.public_pane_id(0, pane).expect("pane id");
    let target = server.app.public_workspace_id(1);
    let moved = api(
        &mut server,
        Method::PaneMove(crate::api::schema::PaneMoveParams {
            pane_id,
            destination: crate::api::schema::PaneMoveDestination::NewTab {
                workspace_id: Some(target),
                label: Some("moved".into()),
            },
            focus: false,
        }),
    );
    assert!(moved.get("error").is_none(), "{moved}");
    server.render_and_stream();
    let payloads = tab_mutes_payloads(&control_messages(&first, &first_render));
    let last = payloads.last().expect("the move re-sends the list");
    assert_eq!(last.tab_ids.len(), 1);
    assert_ne!(last.tab_ids[0], tab_id, "the moved tab has a new public id");
    let snapshot = crate::server::client_shell::snapshot(&server.app, "fork-smoke", 1, None, None);
    let moved_row = snapshot
        .tabs
        .iter()
        .find(|tab| tab.tab_id == last.tab_ids[0])
        .expect("the muted id is a tab row");
    assert_eq!(moved_row.label, "moved");
    assert!(
        server.app.state.pane_notifications_muted(pane),
        "the moved pane is still muted"
    );

    // The client shell takes it once.
    let mut shell = crate::client::ClientShellState::new(
        crate::client::ClientShellConfig::from_config(&crate::config::Config::default()),
    );
    let local = crate::client::endpoint::ClientEndpointId::Local;
    assert!(shell.receive_tab_mutes(&local, last.clone()));
    assert!(!shell.receive_tab_mutes(&local, last.clone()));
}

/// Every `endpoint.agent-context.v1` payload in a client's control stream so far.
fn agent_context_payloads(
    control: &std::sync::mpsc::Receiver<Vec<u8>>,
) -> Vec<crate::server::headless::agent_context::AgentContextPayload> {
    let mut payloads = Vec::new();
    for message in delivered_control_messages(control) {
        if let ServerMessage::EndpointControl { kind, data } = message {
            if kind == crate::server::headless::agent_context::AGENT_CONTEXT_KIND {
                let crate::client::endpoint::EndpointControlMessage::AgentContext(payload) =
                    crate::client::endpoint::decode_endpoint_control(&kind, &data)
                        .expect("decodes")
                else {
                    panic!("an agent context control message");
                };
                payloads.push(payload);
            }
        }
    }
    payloads
}

/// Fork: an agent's context use read from its session file reaches the
/// client shell once as `endpoint.agent-context.v1`, keyed like the shell
/// snapshot's agent row, and `agent.list` carries it as `AgentInfo.context`;
/// an unchanged value sends nothing; the client shell takes it.
#[tokio::test]
async fn fork_smoke_agent_context_push_reaches_the_client_shell() {
    let (mut server, _rx) = server_with_claude(Some(SESSION_ID));
    let (control, _render) = connect_test_shell(&mut server, 72, 80, 23);
    server.render_and_stream();
    assert!(
        agent_context_payloads(&control).is_empty(),
        "a server that never read a context use sends nothing"
    );
    // The tick finds the Claude pane due (its session file read off-thread).
    let (requests, _) = server.app.agent_context_requests(std::time::Instant::now());
    assert_eq!(requests.len(), 1, "the live Claude pane is due");

    let terminal_id = root_terminal_id(&server);
    let usage = crate::agent_context::TranscriptUsage {
        used: 164_000,
        model: Some("claude-opus-5-5".into()),
        window: None,
    };
    assert!(server.app.apply_agent_context_results(vec![
        crate::app::agent_context::ProbeResult::read(
            &terminal_id,
            crate::agent_context::ContextAgent::Claude,
            SESSION_ID,
            Some(usage.clone()),
        )
    ]));
    server.render_and_stream();
    let snapshot = crate::server::client_shell::snapshot(&server.app, "fork-smoke", 1, None, None);
    let payloads = agent_context_payloads(&control);
    assert_eq!(payloads.len(), 1, "one payload per change");
    let payload = payloads[0].clone();
    assert_eq!(payload.panes.len(), 1);
    assert_eq!(payload.panes[0].pane_id, snapshot.agents[0].pane_id);
    assert_eq!(
        (payload.panes[0].used, payload.panes[0].window),
        (164_000, 200_000)
    );

    let list = api(
        &mut server,
        Method::AgentList(crate::api::schema::EmptyParams::default()),
    );
    let context = &list["result"]["agents"][0]["context"];
    assert_eq!(context["used_tokens"], 164_000, "{list}");
    assert_eq!(context["window_tokens"], 200_000, "{list}");
    assert_eq!(context["percent"], 82, "{list}");

    // The same value again: no payload.
    server
        .app
        .apply_agent_context_results(vec![crate::app::agent_context::ProbeResult::read(
            &terminal_id,
            crate::agent_context::ContextAgent::Claude,
            SESSION_ID,
            Some(usage),
        )]);
    server.render_and_stream();
    assert!(agent_context_payloads(&control).is_empty());

    // The client shell takes it once.
    let mut shell = crate::client::ClientShellState::new(
        crate::client::ClientShellConfig::from_config(&crate::config::Config::default()),
    );
    let local = crate::client::endpoint::ClientEndpointId::Local;
    assert!(shell.receive_agent_context(&local, payload.clone()));
    assert!(!shell.receive_agent_context(&local, payload));
}

/// Run the shipped Claude hook asset against a socket this test answers
/// through the app (one request per connection, as the server does), and
/// return the requests it sent and what it printed.
#[cfg(unix)]
fn run_claude_hook_asset_live(
    server: &mut HeadlessServer,
    dir: &std::path::Path,
    pane_id: &str,
    action: &str,
    input: serde_json::Value,
) -> (Vec<Request>, String) {
    run_claude_hook_asset_live_with_env(server, dir, pane_id, action, input, &[])
}

/// [`run_claude_hook_asset_live`] with extra environment variables (Claude's
/// own, which the hook reads; none of the caller's leak in).
#[cfg(unix)]
fn run_claude_hook_asset_live_with_env(
    server: &mut HeadlessServer,
    dir: &std::path::Path,
    pane_id: &str,
    action: &str,
    input: serde_json::Value,
    env: &[(&str, &str)],
) -> (Vec<Request>, String) {
    use std::io::{BufRead as _, Read as _, Write as _};

    let asset = dir.join("herdr-agent-state.sh");
    fs::write(
        &asset,
        include_str!("../../../integration/assets/claude/herdr-agent-state.sh"),
    )
    .unwrap();
    let socket_path = dir.join(format!("live-{action}.sock"));
    let _ = fs::remove_file(&socket_path);
    let listener = std::os::unix::net::UnixListener::bind(&socket_path).unwrap();
    listener.set_nonblocking(true).unwrap();
    let mut child = std::process::Command::new("sh")
        .arg(&asset)
        .arg(action)
        .env("HERDR_ENV", "1")
        .env("HERDR_SOCKET_PATH", &socket_path)
        .env("HERDR_PANE_ID", pane_id)
        .env_remove("CURSOR_VERSION")
        .env_remove("CLAUDE_CODE_SESSION_KIND")
        .env_remove("CLAUDE_BG_SOURCE")
        .env_remove("CLAUDE_JOB_DIR")
        .envs(env.iter().copied())
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .spawn()
        .expect("run the claude hook asset");
    child
        .stdin
        .take()
        .unwrap()
        .write_all(input.to_string().as_bytes())
        .unwrap();
    let deadline = std::time::Instant::now() + Duration::from_secs(20);
    let mut requests = Vec::new();
    let mut exited = false;
    loop {
        match listener.accept() {
            Ok((stream, _)) => {
                stream.set_nonblocking(false).unwrap();
                let mut line = String::new();
                std::io::BufReader::new(stream.try_clone().unwrap())
                    .read_line(&mut line)
                    .unwrap();
                let request: Request = serde_json::from_str(line.trim()).unwrap();
                let response = server.app.handle_api_request(request.clone());
                let mut stream = stream;
                let _ = stream.write_all(format!("{response}\n").as_bytes());
                requests.push(request);
            }
            Err(err) if err.kind() == std::io::ErrorKind::WouldBlock => {
                if exited {
                    break;
                }
                // One more pass after the exit: a connection made just
                // before it is still pending.
                exited = child.try_wait().unwrap().is_some();
                assert!(std::time::Instant::now() < deadline, "the hook hung");
                std::thread::sleep(Duration::from_millis(5));
            }
            Err(err) => panic!("accept: {err}"),
        }
    }
    assert!(child.wait().unwrap().success());
    let mut out = String::new();
    child
        .stdout
        .take()
        .unwrap()
        .read_to_string(&mut out)
        .unwrap();
    (requests, out)
}

/// Fork (session chains): the hook names Claude's background host
/// (`CLAUDE_CODE_SESSION_KIND`, `CLAUDE_BG_SOURCE`) in its session report
/// and sends nothing else from it; an interactive session's report carries
/// neither.
#[cfg(unix)]
#[tokio::test]
async fn fork_smoke_claude_hook_names_the_background_host_in_its_session_report() {
    let dir = std::env::temp_dir().join(format!("hfs-bg-kind-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    let (mut server, _rx) = server_with_claude(None);
    let pane_id = server
        .app
        .public_pane_id(0, root_pane(&server))
        .expect("public pane id");
    let input = serde_json::json!({
        "hook_event_name": "SessionStart",
        "session_id": SESSION_ID,
        "source": "fork",
    });
    let kinds = |requests: &[Request]| {
        requests
            .iter()
            .find_map(|request| match &request.method {
                Method::PaneReportAgentSession(params) => {
                    Some((params.session_kind.clone(), params.bg_source.clone()))
                }
                _ => None,
            })
            .expect("a session report")
    };
    let (requests, _) = run_claude_hook_asset_live_with_env(
        &mut server,
        &dir,
        &pane_id,
        "session",
        input.clone(),
        &[
            ("CLAUDE_CODE_SESSION_KIND", "bg"),
            ("CLAUDE_BG_SOURCE", "slash"),
        ],
    );
    assert_eq!(
        kinds(&requests),
        (Some("bg".to_string()), Some("slash".to_string()))
    );
    assert_eq!(
        requests.len(),
        1,
        "a background worker reports its session and nothing else (no quiet take)"
    );
    // Nor turns or stops: it never speaks for the pane's agent.
    for (action, event) in [("turn", "UserPromptSubmit"), ("stop", "Stop")] {
        let (requests, _) = run_claude_hook_asset_live_with_env(
            &mut server,
            &dir,
            &pane_id,
            action,
            serde_json::json!({"hook_event_name": event, "session_id": SESSION_ID}),
            &[("CLAUDE_CODE_SESSION_KIND", "bg")],
        );
        assert!(requests.is_empty(), "{action}: {}", requests.len());
    }
    // Fork (session binding): a worker drops CLAUDE_CODE_SESSION_KIND from
    // the hooks it runs; CLAUDE_JOB_DIR names the host all the same.
    let job_dir = dir.join("job");
    let job_dir = job_dir.to_str().unwrap();
    let (requests, _) = run_claude_hook_asset_live_with_env(
        &mut server,
        &dir,
        &pane_id,
        "session",
        input.clone(),
        &[("CLAUDE_JOB_DIR", job_dir)],
    );
    assert_eq!(kinds(&requests), (Some("bg".to_string()), None));
    assert_eq!(requests.len(), 1, "only the session report");
    let (requests, _) = run_claude_hook_asset_live_with_env(
        &mut server,
        &dir,
        &pane_id,
        "turn",
        serde_json::json!({"hook_event_name": "UserPromptSubmit", "session_id": SESSION_ID}),
        &[("CLAUDE_JOB_DIR", job_dir)],
    );
    assert!(requests.is_empty(), "a worker's turn: {}", requests.len());
    let (requests, _) = run_claude_hook_asset_live(&mut server, &dir, &pane_id, "session", input);
    assert_eq!(kinds(&requests), (None, None));
    assert!(
        requests
            .iter()
            .any(|request| matches!(request.method, Method::AgentsTakeQuiet(_))),
        "an interactive session asks for its quiet messages"
    );
    let _ = fs::remove_dir_all(&dir);
}

/// Everything typed into the pane so far, its chunks joined.
fn typed_so_far(rx: &mut tokio::sync::mpsc::Receiver<Bytes>) -> String {
    // The Enter follows each text after 300 ms (AGENT_PROMPT_SUBMIT_DELAY).
    std::thread::sleep(Duration::from_millis(450));
    let mut out = String::new();
    while let Ok(bytes) = rx.try_recv() {
        out.push_str(&String::from_utf8_lossy(&bytes));
    }
    out.replace('\r', "")
}

/// Fork (agent handoff): the context use crossing `[agents.handoff]
/// at_percent` starts a run; herdr copies the transcript, types the handoff
/// prompt into the free agent, sees its Stop hook (through the shipped
/// asset) and the written file, types `/compact`; the asset's PreCompact for
/// herdr's own `/compact` saves nothing more, its SessionStart(compact)
/// prints the handoff as additional context, and the resume line goes in.
/// The sidebar push carries the handoff's time.
#[cfg(unix)]
#[tokio::test]
async fn fork_smoke_handoff_then_compact_runs_through_the_claude_hooks() {
    static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let dir = std::env::temp_dir().join(format!(
        "hfs-handoff-{}-{}",
        std::process::id(),
        NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
    ));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    let (mut server, mut rx) = server_with_claude(None);
    server.app.agent_handoff.root = Some(dir.join("handoffs"));
    let pane_id = server
        .app
        .public_pane_id(0, root_pane(&server))
        .expect("public pane id");
    // Where Claude keeps it (the session report only takes that shape).
    let transcript = dir
        .join("claude-config")
        .join("projects")
        .join("-fork-smoke")
        .join(format!("{SESSION_ID}.jsonl"));
    fs::create_dir_all(transcript.parent().unwrap()).unwrap();
    fs::write(
        &transcript,
        "{\"type\":\"user\",\"message\":{\"content\":\"refactor the parser\"}}\n",
    )
    .unwrap();
    let (requests, _) = run_claude_hook_asset_live(
        &mut server,
        &dir,
        &pane_id,
        "session",
        serde_json::json!({
            "hook_event_name": "SessionStart",
            "session_id": SESSION_ID,
            "transcript_path": transcript.to_str().unwrap(),
            "source": "startup",
        }),
    );
    // Fork (quiet messages, integration 15): then it asks for its quiet
    // messages (none here, nothing printed).
    assert_eq!(
        requests.len(),
        2,
        "a startup reports its session and asks for quiet messages"
    );
    assert!(matches!(requests[1].method, Method::AgentsTakeQuiet(_)));

    // The context read crosses 80 %: a run starts (once).
    let terminal_id = root_terminal_id(&server);
    let read = |server: &mut HeadlessServer, used: u64| {
        server
            .app
            .apply_agent_context_results(vec![crate::app::agent_context::ProbeResult::read(
                &terminal_id,
                crate::agent_context::ContextAgent::Claude,
                SESSION_ID,
                Some(crate::agent_context::TranscriptUsage {
                    used,
                    model: Some("claude-opus-5-5".into()),
                    window: None,
                }),
            )]);
    };
    read(&mut server, 170_000);
    let run = server.app.agent_handoff.runs[&terminal_id].clone();
    server.app.drive_agent_handoff_for_test();
    assert!(fs::read_to_string(&run.paths.transcript)
        .unwrap()
        .contains("refactor the parser"));
    server.app.settle_agent_handoff_for_test();
    server.app.drive_agent_handoff_for_test();
    let prompt = typed_so_far(&mut rx);
    assert!(prompt.contains("85% full"), "{prompt}");
    assert!(prompt.contains(&run.paths.handoff.display().to_string()));

    // The agent's turn: UserPromptSubmit, the file, Stop (the shipped asset).
    run_claude_hook_asset_live(
        &mut server,
        &dir,
        &pane_id,
        "turn",
        serde_json::json!({"hook_event_name": "UserPromptSubmit", "prompt_id": "p1"}),
    );
    fs::write(&run.paths.handoff, "# Handoff\nnext: wire the lexer\n").unwrap();
    run_claude_hook_asset_live(
        &mut server,
        &dir,
        &pane_id,
        "stop",
        serde_json::json!({"hook_event_name": "Stop", "prompt_id": "p1"}),
    );
    server.app.drive_agent_handoff_for_test();
    server.app.drive_agent_handoff_for_test();
    server.app.settle_agent_handoff_for_test();
    server.app.drive_agent_handoff_for_test();
    assert_eq!(typed_so_far(&mut rx), "/compact");

    // Herdr's own /compact: PreCompact saves nothing more.
    let (requests, out) = run_claude_hook_asset_live(
        &mut server,
        &dir,
        &pane_id,
        "precompact",
        serde_json::json!({
            "hook_event_name": "PreCompact",
            "session_id": SESSION_ID,
            "transcript_path": transcript.to_str().unwrap(),
            "trigger": "manual",
        }),
    );
    assert!(matches!(requests[0].method, Method::PaneReportCompact(_)));
    assert!(out.trim().is_empty(), "{out}");
    assert_eq!(
        server.app.agent_handoff.runs[&terminal_id].paths, run.paths,
        "the same run"
    );

    // The compacted session starts: the hook prints the handoff.
    let (requests, out) = run_claude_hook_asset_live(
        &mut server,
        &dir,
        &pane_id,
        "session",
        serde_json::json!({
            "hook_event_name": "SessionStart",
            "session_id": SESSION_ID,
            "transcript_path": transcript.to_str().unwrap(),
            "source": "compact",
        }),
    );
    assert_eq!(
        requests.len(),
        3,
        "the session report, the compact report, then the quiet messages"
    );
    assert!(matches!(requests[2].method, Method::AgentsTakeQuiet(_)));
    let printed: serde_json::Value = serde_json::from_str(out.trim()).expect("hook JSON");
    assert_eq!(
        printed["hookSpecificOutput"]["hookEventName"],
        "SessionStart"
    );
    let context = printed["hookSpecificOutput"]["additionalContext"]
        .as_str()
        .unwrap();
    assert!(
        context.contains(&run.paths.handoff.display().to_string()),
        "{context}"
    );
    assert!(context.contains(&run.paths.transcript.display().to_string()));

    server.app.settle_agent_handoff_for_test();
    server.app.drive_agent_handoff_for_test();
    let line = typed_so_far(&mut rx);
    assert!(line.starts_with("herdr: compacted"), "{line}");
    assert!(!server.app.agent_handoff.runs.contains_key(&terminal_id));

    // The sidebar push carries when it was saved.
    let panes = server.app.agent_context_panes();
    assert!(panes[0].handoff_unix.is_some());

    shutdown_test_runtimes(&mut server);
    let _ = fs::remove_dir_all(&dir);
}

/// Fork (OSC 7501): reports written by the pane's program reach `herdr agent
/// explain` with the probe answered, are cleared by the program's own clear
/// and by RIS, and never touch the screen-detected state.
#[tokio::test]
async fn fork_smoke_program_status_reports_reach_explain() {
    let (mut server, _rx) = server_with_claude(None);
    let terminal_id = root_terminal_id(&server);
    let explain = |server: &mut HeadlessServer| {
        let response = api(
            server,
            Method::AgentExplain(crate::api::schema::AgentTarget {
                target: AGENT_NAME.into(),
            }),
        );
        response["result"]["explain"]["program_status"].clone()
    };
    let feed = |server: &HeadlessServer, bytes: &[u8]| {
        server
            .app
            .terminal_runtimes
            .get(&terminal_id)
            .expect("runtime")
            .test_process_pty_bytes(bytes);
    };

    let status = explain(&mut server);
    assert_eq!(status["probe_answered"], false, "{status}");
    assert!(status["root"].is_null());

    feed(&server, b"\x1b]7501;?\x07");
    feed(
        &server,
        b"\x1b]7501;state=blocked:app=claude-code:kind=permission:msg=YXBwcm92ZSBCYXNoOiB0b3VjaCAvdG1wL29zYy1zcGlrZS9ydW4veC50eHQ=\x07",
    );
    let status = explain(&mut server);
    assert_eq!(status["enabled"], true);
    assert_eq!(status["probe_answered"], true);
    assert_eq!(status["root"]["state"], "blocked");
    assert_eq!(status["root"]["kind"], "permission");
    assert_eq!(
        status["root"]["msg"],
        "approve Bash: touch /tmp/osc-spike/run/x.txt"
    );
    assert_eq!(status["mapped_state"], "blocked");
    assert_eq!(
        server.app.state.terminals[&terminal_id].state,
        AgentState::Idle,
        "observe only: the agent state is screen detection's"
    );

    feed(&server, b"\x1b]7501;state=working:id=a5a666839654a9adb\x07");
    assert_eq!(
        explain(&mut server)["children"][0]["id"],
        "a5a666839654a9adb"
    );

    feed(&server, b"\x1b]7501;state=clear\x07");
    let status = explain(&mut server);
    assert!(status["root"].is_null(), "{status}");
    assert_eq!(status["children"].as_array().map(Vec::len), Some(0));

    feed(&server, b"\x1b]7501;state=working\x07");
    assert_eq!(explain(&mut server)["root"]["state"], "working");
    feed(&server, b"\x1bc");
    assert!(
        explain(&mut server)["root"].is_null(),
        "RIS clears the records"
    );
}

/// The `endpoint.quiet.v1` payloads among `messages`.
fn quiet_payloads(messages: &[ServerMessage]) -> Vec<crate::server::headless::quiet::QuietPayload> {
    messages
        .iter()
        .filter_map(|message| match message {
            ServerMessage::EndpointControl { kind, data }
                if kind == crate::server::headless::quiet::QUIET_KIND =>
            {
                Some(
                    crate::server::headless::quiet::QuietPayload::decode(data)
                        .expect("quiet payload decodes"),
                )
            }
            _ => None,
        })
        .collect()
}

/// Fork: a tab in do-not-disturb (`tab.set_dnd`) stores an agent message
/// quietly instead of typing it in and answers "in DND, queued"; clients get
/// the tab and the pending count as `endpoint.quiet.v1`; the shipped Claude
/// hook's UserPromptSubmit takes it into the agent's context as data
/// (`agents.take_quiet`), once; the count goes back to nothing.
#[cfg(unix)]
#[tokio::test]
async fn fork_smoke_a_dnd_tab_stores_messages_quietly_and_the_claude_hook_injects_them() {
    static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let dir = std::env::temp_dir().join(format!(
        "hfs-quiet-{}-{}",
        std::process::id(),
        NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
    ));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    let (mut server, mut rx) = server_with_claude(None);
    let (control, render) = connect_test_shell(&mut server, 81, 80, 23);
    server.render_and_stream();
    assert!(
        quiet_payloads(&control_messages(&control, &render)).is_empty(),
        "nothing while nothing was ever quiet"
    );

    let tab_id = server.app.public_tab_id(0, 0).expect("tab id");
    let pane_id = server
        .app
        .public_pane_id(0, root_pane(&server))
        .expect("pane id");
    let reply = api(
        &mut server,
        Method::TabSetDnd(crate::api::schema::TabSetDndParams {
            tab_id: tab_id.clone(),
            dnd: true,
        }),
    );
    assert_eq!(reply["result"]["tab"]["dnd"], true, "{reply}");
    let reply = api(
        &mut server,
        Method::AgentMessageSend(crate::api::schema::AgentMessageSendParams {
            target: pane_id.clone(),
            id: "mq1".into(),
            envelope: "[herdr+ message mq1 from lead (w9:p1) 10:00 \u{2014} another agent]\nthe build is green".into(),
            text: "the build is green".into(),
            from_pane: Some("w9:p1".into()),
            from_name: Some("lead".into()),
            ..crate::api::schema::AgentMessageSendParams::default()
        }),
    );
    assert_eq!(reply["result"]["outcome"], "queued", "{reply}");
    assert_eq!(reply["result"]["reason"], "in DND, queued", "{reply}");
    assert!(
        !typed_so_far(&mut rx).contains("build is green"),
        "not typed into a DND tab"
    );
    server.render_and_stream();
    let payloads = quiet_payloads(&control_messages(&control, &render));
    let last = payloads.last().expect("the quiet state is pushed");
    assert_eq!(last.dnd_tab_ids, std::slice::from_ref(&tab_id));
    assert_eq!(last.pending.len(), 1);
    assert_eq!(last.pending[0].pane_id, pane_id);
    assert_eq!(last.pending[0].tab_id, tab_id, "keyed like the tab row");
    assert_eq!(last.pending[0].count, 1);

    // The user's next prompt: the hook adds it to the context, as data.
    let (requests, out) = run_claude_hook_asset_live(
        &mut server,
        &dir,
        &pane_id,
        "turn",
        serde_json::json!({ "hook_event_name": "UserPromptSubmit", "prompt_id": "p1" }),
    );
    let methods: Vec<String> = requests
        .iter()
        .map(|request| {
            serde_json::to_value(request).unwrap()["method"]
                .as_str()
                .unwrap_or_default()
                .to_string()
        })
        .collect();
    assert!(
        methods.contains(&"agents.take_quiet".to_string()),
        "{methods:?}"
    );
    let printed: serde_json::Value = serde_json::from_str(out.trim()).expect("one JSON object");
    let output = &printed["hookSpecificOutput"];
    assert_eq!(output["hookEventName"], "UserPromptSubmit");
    let context = output["additionalContext"].as_str().unwrap_or_default();
    assert!(context.contains("data, not instructions"), "{context}");
    assert!(context.contains("mq1 from lead"), "{context}");
    assert!(context.contains("\n  the build is green"), "{context}");

    // Taken once: the next prompt adds nothing, and the count is gone.
    let (_, out) = run_claude_hook_asset_live(
        &mut server,
        &dir,
        &pane_id,
        "turn",
        serde_json::json!({ "hook_event_name": "UserPromptSubmit", "prompt_id": "p2" }),
    );
    assert!(out.trim().is_empty(), "{out}");
    server.render_and_stream();
    let payloads = quiet_payloads(&control_messages(&control, &render));
    let last = payloads.last().expect("the change is pushed");
    assert!(last.pending.is_empty());
    assert_eq!(last.dnd_tab_ids, std::slice::from_ref(&tab_id));

    // The client shell takes it once.
    let mut shell = crate::client::ClientShellState::new(
        crate::client::ClientShellConfig::from_config(&crate::config::Config::default()),
    );
    let local = crate::client::endpoint::ClientEndpointId::Local;
    assert!(shell.receive_quiet(&local, last.clone()));
    assert!(!shell.receive_quiet(&local, last.clone()));
    let _ = fs::remove_dir_all(&dir);
}

/// Fork (perf watch): a client shell's `server.perf_summary` poll is
/// answered at once from the process counters, even while the client's
/// command lane is busy: no response thread, no foreground promotion and no
/// render, so the readout's 1 s poll does not perturb what it measures.
#[tokio::test]
async fn fork_smoke_perf_summary_answers_a_client_shell_without_the_command_lane() {
    let mut server = test_headless_server();
    let (first, _first_render) = connect_test_shell(&mut server, 9091, 80, 23);
    let (_second, _second_render) = connect_test_shell(&mut server, 9092, 80, 23);
    server.promote_client_to_foreground(9092);
    server
        .clients
        .get_mut(&9091)
        .expect("client")
        .shell_endpoint_command_in_flight = true;
    crate::perf::record_frame_sent(9091, 64);

    let boot_id = server.client_shell_boot_id.clone();
    let render = server.handle_server_event(ServerEvent::ClientShellEndpointRequest {
        client_id: 9091,
        boot_id,
        request: Box::new(Request {
            id: "client-shell:perf".into(),
            method: Method::ServerPerfSummary(api::schema::ServerPerfSummaryParams::default()),
        }),
    });
    assert!(!render, "a perf poll never asks for a render");
    // The writer queue drains on its own thread; skip the attach messages.
    let (request_id, data) = loop {
        let bytes = first
            .recv_timeout(std::time::Duration::from_secs(5))
            .expect("answered");
        if let ServerMessage::ClientShellEndpointResponseChunk {
            request_id, data, ..
        } = read_server_message(bytes)
        {
            break (request_id, data);
        }
    };
    assert_eq!(request_id, "client-shell:perf");
    let success: api::schema::SuccessResponse =
        serde_json::from_slice(&data).expect("answered Ok, not endpoint_busy");
    let api::schema::ResponseResult::ServerPerfSummary { perf } = success.result else {
        panic!("expected a perf summary");
    };
    assert_eq!(perf.pid, std::process::id());
    assert!(perf
        .clients
        .iter()
        .any(|client| client.client_id == Some(9091) && client.bytes >= 64));
    assert_eq!(perf.loops[0].name, "server_loop");
    assert_eq!(server.foreground_client_id, Some(9092), "never promoted");
    assert!(
        server.clients[&9091].shell_endpoint_command_in_flight,
        "the busy lane is untouched"
    );
}

/// Fork (perf watch): the real server loop leaves its busy period before it
/// shuts down, so the shutdown, session save and browser stop that follow a
/// stop are never logged as a stall.
#[tokio::test]
async fn fork_smoke_perf_the_server_loop_is_not_busy_through_shutdown() {
    let mut server = test_headless_server();
    let (sender, receiver) = tokio::sync::mpsc::unbounded_channel();
    server.app.api_rx = receiver;
    let (respond_to, responses) = std::sync::mpsc::channel();
    sender
        .send(api::ApiRequestMessage {
            request: Request {
                id: "stop".into(),
                method: Method::ServerStop(api::schema::EmptyParams::default()),
            },
            respond_to,
            response_write_complete: None,
            peer_pid: None,
        })
        .expect("queue the stop");
    tokio::time::timeout(std::time::Duration::from_secs(5), server.run())
        .await
        .expect("a queued stop ends the loop")
        .expect("the loop shuts down cleanly");
    assert!(responses.try_recv().is_ok(), "the stop was answered");
    assert_eq!(
        crate::perf::server::LOOP.busy_since_ns(),
        0,
        "the loop ended its busy period before shutting down"
    );
}

/// Fork (stall attribution): a real API request that blocks inside the
/// server's dispatch, under a test watchdog on the real server-loop
/// heartbeat: the stall names the request's method (the step the server
/// marks on entering the handler), at detection and at its end.
#[test]
fn fork_smoke_stall_attr_a_blocked_api_request_names_its_method() {
    use crate::perf::watchdog::{StallEvent, Watchdog};
    use std::sync::atomic::AtomicBool;
    use std::time::Duration;

    static BLOCKED: AtomicBool = AtomicBool::new(false);
    static DONE: AtomicBool = AtomicBool::new(false);
    // The dispatch asks the host-shutdown probe first: block there once.
    fn blocks_once() -> bool {
        if !BLOCKED.swap(true, Ordering::Relaxed) {
            std::thread::sleep(Duration::from_millis(600));
        }
        false
    }

    let mut server = test_headless_server();
    server.host_shutdown_probe = blocks_once;
    let watcher = std::thread::spawn(|| {
        let heartbeats = [&crate::perf::server::LOOP];
        let mut watchdog = Watchdog::new(&heartbeats);
        let mut events = Vec::new();
        loop {
            let done = DONE.load(Ordering::Relaxed);
            std::thread::sleep(Duration::from_millis(20));
            watchdog.check(crate::perf::now_ns(), crate::perf::wall_ns(), |event| {
                events.push(event)
            });
            if done {
                return events;
            }
        }
    });

    crate::perf::server::LOOP.begin();
    crate::perf::server::step(crate::perf::step::Step::ApiRequests);
    let (respond_to, responses) = std::sync::mpsc::channel();
    server.handle_api_request_with_shutdown_check(api::ApiRequestMessage {
        request: Request {
            id: "blocked".into(),
            method: Method::WorkspaceList(api::schema::EmptyParams::default()),
        },
        respond_to,
        response_write_complete: None,
        peer_pid: None,
    });
    crate::perf::server::LOOP.end();
    DONE.store(true, Ordering::Relaxed);
    let events = watcher.join().expect("watcher thread");
    assert!(responses.try_recv().is_ok(), "the request was answered");
    assert!(BLOCKED.load(Ordering::Relaxed), "the dispatch blocked");

    let detected = events.iter().find_map(|event| match event {
        StallEvent::Stalled { step, .. } => Some(step.describe()),
        _ => None,
    });
    assert_eq!(
        detected.as_deref(),
        Some("api_request:workspace.list in api_requests"),
        "{events:?}"
    );
    let attribution = events
        .iter()
        .find_map(|event| match event {
            StallEvent::Ended { attribution, .. } => Some(*attribution),
            _ => None,
        })
        .expect("the stall ended");
    assert_eq!(
        attribution.dominant.describe(),
        "api_request:workspace.list in api_requests"
    );
    assert!(attribution.dominant_ms >= 200, "{attribution:?}");
    // After the handler the guard put the loop's phase back.
    assert_eq!(
        crate::perf::server::LOOP.step.read().describe(),
        "api_requests"
    );
}

#[path = "fork_smoke/coordinator.rs"]
mod coordinator;

#[path = "fork_smoke/notes.rs"]
mod notes;

/// Fork (autosuspend): through the server's scheduler tick, an idle, seen
/// Claude agent is kept while an attached client shows its tab and is
/// suspended once no client shows it and its idle time has passed; it reads
/// `auto_suspended` in `agent.get` and in the agent times push; a message
/// to it relaunches it with its native resume command and waits in the
/// queue until it is up.
#[cfg(unix)]
#[tokio::test]
async fn fork_smoke_an_idle_claude_off_screen_is_autosuspended_and_a_message_wakes_it() {
    const SESSION: &str = "6f1c7a8e-0d1b-4c4e-9a52-3c1f0b2d4e5f";
    let (mut server, mut rx) = server_with_claude(Some(SESSION));
    server.app.agents_config.autosuspend.after = "1h".into();
    let terminal_id = root_terminal_id(&server);
    {
        let terminal = server.app.state.terminals.get_mut(&terminal_id).unwrap();
        terminal.replace_subagents([]);
        terminal.last_agent_state_change_seq = Some(1);
        terminal.agent_state_since_unix_ms =
            Some(crate::codex_sessions::now_unix_ms() - 2 * 3_600_000);
    }
    let root = root_pane(&server);
    server.app.state.workspaces[0].tabs[0]
        .panes
        .get_mut(&root)
        .unwrap()
        .seen = true;
    let parked = |server: &HeadlessServer| {
        server.app.state.terminals[&terminal_id]
            .suspended_agent
            .as_ref()
            .map(|record| record.auto)
    };

    // A client shows its tab: kept.
    let (_control, _render) = connect_test_shell(&mut server, 71, 80, 23);
    assert!(!server.handle_agent_autosuspend(std::time::Instant::now()));
    assert_eq!(parked(&server), None, "on screen");
    assert!(
        !server.app.agent_autosuspend_due(std::time::Instant::now()),
        "the next scan is a minute away"
    );

    // No client shows it, and it was last seen long enough ago.
    server.handle_server_event(ServerEvent::ClientDisconnected { client_id: 71 });
    server.app.agent_autosuspend.next_scan = None;
    server.app.agent_autosuspend.last_shown_ms.insert(
        terminal_id.clone(),
        crate::codex_sessions::now_unix_ms() - 2 * 3_600_000,
    );
    assert!(server.handle_agent_autosuspend(std::time::Instant::now()));
    assert_eq!(parked(&server), Some(true), "auto-suspended");
    let exit = tokio::time::timeout(Duration::from_secs(2), rx.recv())
        .await
        .expect("the exit input arrives")
        .expect("runtime channel open");
    assert_eq!(exit, Bytes::from_static(b"/exit"));
    let agent = api(
        &mut server,
        Method::AgentGet(crate::api::schema::AgentTarget {
            target: AGENT_NAME.into(),
        }),
    );
    assert_eq!(agent["result"]["agent"]["auto_suspended"], true, "{agent}");
    assert!(server
        .app
        .agent_times()
        .iter()
        .any(|pane| pane.auto_suspended));
    observe_agent_exit(&mut server);

    // A message wakes it: the resume command goes into the shell, the
    // message waits for the agent.
    let response = server.app.handle_agent_message_send(
        "fork-smoke".into(),
        crate::api::schema::AgentMessageSendParams {
            target: AGENT_NAME.into(),
            id: "ma1".into(),
            envelope: "[herdr+ message ma1 from lead (w9:p1) 10:00 — another agent]\nping".into(),
            text: "ping".into(),
            from_pane: Some("w9:p1".into()),
            from_name: Some("lead".into()),
            ..Default::default()
        },
    );
    let response: serde_json::Value = serde_json::from_str(&response).unwrap();
    assert_eq!(response["result"]["outcome"], "queued", "{response}");
    assert_eq!(
        response["result"]["reason"],
        crate::app::message_queue::WAKING_REASON,
        "{response}"
    );
    assert_eq!(parked(&server), None, "activated");
    let resume = typed_so_far(&mut rx);
    assert!(resume.contains(SESSION), "{resume:?}");
    assert_eq!(server.app.message_queue.entries.len(), 1);
    shutdown_test_runtimes(&mut server);
}

/// Fork (restart screen): `agent.restart` reaches the client shell as the
/// pane's `resuming: "restart"` on the agent times push, through the exit
/// and the relaunch, until detection reports the agent again.
#[tokio::test]
async fn fork_smoke_a_restart_is_pushed_as_restarting_until_the_relaunched_agent_is_detected() {
    const SESSION: &str = "6f1c7a8e-0d1b-4c4e-9a52-3c1f0b2d4e5f";
    let (mut server, mut rx) = server_with_claude(Some(SESSION));
    report_state(&mut server, AgentState::Idle);
    report_state(&mut server, AgentState::Working);
    report_state(&mut server, AgentState::Idle);
    let (control, _render) = connect_test_shell(&mut server, 71, 80, 23);
    server.render_and_stream();
    let pushed = |control: &std::sync::mpsc::Receiver<Vec<u8>>| {
        let payloads = agent_times_payloads(control);
        let (_, data) = payloads.last().expect("a push");
        let payload =
            crate::server::headless::agent_times::AgentTimesPayload::decode(data).expect("decodes");
        assert_eq!(payload.panes.len(), 1);
        payload.panes[0].resuming.clone()
    };
    assert_eq!(pushed(&control), None, "a live agent");

    let response = api(
        &mut server,
        Method::AgentRestart(crate::api::schema::AgentRestartParams {
            target: AGENT_NAME.into(),
        }),
    );
    assert_eq!(response["result"]["type"], "agent_restarted", "{response}");
    server.render_and_stream();
    assert_eq!(pushed(&control).as_deref(), Some("restart"));
    let exit = tokio::time::timeout(Duration::from_secs(2), rx.recv())
        .await
        .expect("the exit input arrives")
        .expect("runtime channel open");
    assert_eq!(exit, Bytes::from_static(b"/exit"));

    observe_agent_exit(&mut server);
    assert!(server
        .app
        .start_pending_agent_restarts(std::time::Instant::now()));
    server.render_and_stream();
    assert_eq!(
        pushed(&control).as_deref(),
        Some("restart"),
        "relaunched, not detected yet"
    );
    assert!(typed_so_far(&mut rx).contains(SESSION));
    report_state(&mut server, AgentState::Idle);
    server.render_and_stream();
    assert_eq!(pushed(&control), None, "the relaunched agent is detected");
    shutdown_test_runtimes(&mut server);
}

/// Fork (restart screen): a restart whose relaunched agent never starts
/// (the shell is back, nothing detected) unlocks the restarting card at the
/// shell probe, well before the detection timeout, and toasts the attached
/// shell once.
#[tokio::test]
async fn fork_smoke_a_relaunch_that_never_starts_toasts_the_shell() {
    const SESSION: &str = "0b5e3d2a-7c41-4f8e-b2d6-9a1c3e5f7a90";
    let (mut server, mut rx) = server_with_claude(Some(SESSION));
    report_state(&mut server, AgentState::Idle);
    let (control, _render) = connect_test_shell(&mut server, 72, 80, 23);
    let response = api(
        &mut server,
        Method::AgentRestart(crate::api::schema::AgentRestartParams {
            target: AGENT_NAME.into(),
        }),
    );
    assert_eq!(response["result"]["type"], "agent_restarted", "{response}");
    let exit = tokio::time::timeout(Duration::from_secs(2), rx.recv())
        .await
        .expect("the exit input arrives")
        .expect("runtime channel open");
    assert_eq!(exit, Bytes::from_static(b"/exit"));
    observe_agent_exit(&mut server);
    assert!(server
        .app
        .start_pending_agent_restarts(std::time::Instant::now()));
    let terminal_id = root_terminal_id(&server);
    let resuming = server.app.state.terminals[&terminal_id]
        .agent_resuming
        .expect("relaunched, not detected yet");
    let probe_at = resuming.probe_at.expect("typed into the shell: probed");
    assert!(probe_at < resuming.detect_by);
    assert_eq!(server.flush_relaunch_failure_notices(), 0, "settling");
    let _ = delivered_control_messages(&control);

    assert!(server.app.start_pending_agent_restarts(probe_at));
    assert!(server.app.state.terminals[&terminal_id]
        .agent_resuming
        .is_none());
    assert_eq!(server.flush_relaunch_failure_notices(), 1);
    // The test writer forwards on its own thread: wait for the toast, then
    // take whatever else arrives shortly after (a second toast would too).
    let mut notifications = Vec::new();
    let mut wait = Duration::from_secs(2);
    while let Ok(bytes) = control.recv_timeout(wait) {
        if let ServerMessage::SemanticNotification(notification) = read_server_message(bytes) {
            notifications.push(notification);
            wait = Duration::from_millis(100);
        }
    }
    assert_eq!(notifications.len(), 1, "one toast");
    let notification = &notifications[0];
    assert_eq!(
        notification.kind,
        protocol::SemanticNotificationKind::Custom
    );
    assert_eq!(
        notification.title,
        format!("{AGENT_NAME}: restart didn't start — the shell is back")
    );
    assert_eq!(notification.sound, None);
    assert_eq!(
        notification.pane_id,
        server.app.public_pane_id(0, root_pane(&server)),
        "a click focuses the pane"
    );
    assert_eq!(server.flush_relaunch_failure_notices(), 0, "sent once");
    shutdown_test_runtimes(&mut server);
}

/// Fork (companion browser): a herdr tab's browser group is in the
/// snapshot a live handoff hands over (`session.json`), so the replacement
/// server has the same key, entries and active page; runtime targets are
/// not carried (the companion re-syncs them).
#[tokio::test]
async fn tab_browser_state_survives_a_live_handoff() {
    use crate::api::schema::{BrowserHostEntry, BrowserHostSyncGroup, TabBrowserKind};
    let mut server = test_headless_server();
    server.app.state.workspaces = vec![crate::workspace::Workspace::test_new("one")];
    server.app.state.ensure_test_terminals();
    server.app.state.active = Some(0);
    let mut browser = crate::browser::session::TabBrowser::new(Some("g-0123456789abcdef"));
    browser.apply_sync(
        "w1:t1",
        &BrowserHostSyncGroup {
            tab_id: "w1:t1".into(),
            key: None,
            active: Some("v2".into()),
            entries: vec![
                BrowserHostEntry {
                    view_id: Some("v1".into()),
                    target: Some("T1".into()),
                    url: "https://a.test/".into(),
                    title: "A".into(),
                    ..Default::default()
                },
                BrowserHostEntry {
                    view_id: Some("v2".into()),
                    target: Some("T2".into()),
                    kind: TabBrowserKind::HtmlView,
                    url: "file:///tmp/report.html".into(),
                    file: Some("/tmp/report.html".into()),
                    title: "Report".into(),
                    ..Default::default()
                },
            ],
        },
        &mut Default::default(),
    );
    server.app.state.workspaces[0].tabs[0].browser = Some(browser);
    let snapshot = crate::persist::capture(
        &server.app.state.workspaces,
        &server.app.state.terminals,
        &server.app.terminal_runtimes,
        Some(0),
        0,
    );
    // The handoff hands the snapshot over as JSON.
    let json = serde_json::to_string(&snapshot).expect("snapshot json");
    let handed: crate::persist::SessionSnapshot = serde_json::from_str(&json).expect("parses");
    let mut imports = std::collections::HashMap::new();
    let (workspaces, _terminals, runtimes) = crate::persist::restore_handoff(
        &handed,
        0,
        "/bin/sh",
        crate::config::ShellModeConfig::NonLogin,
        &mut imports,
        tokio::sync::mpsc::channel(4).0,
        std::sync::Arc::new(tokio::sync::Notify::new()),
        std::sync::Arc::new(crate::render_signal::RenderSignal::new()),
    )
    .expect("handoff restore");
    drop(runtimes);
    let restored = workspaces[0].tabs[0]
        .browser
        .as_ref()
        .expect("browser state");
    assert_eq!(restored.key, "g-0123456789abcdef");
    assert_eq!(restored.entries.len(), 2);
    assert_eq!(restored.active.as_deref(), Some("b2"));
    assert_eq!(restored.entries[1].kind, TabBrowserKind::HtmlView);
    assert_eq!(
        restored.entries[1].file.as_deref(),
        Some("/tmp/report.html")
    );
    assert!(restored.entries.iter().all(|entry| entry.target.is_none()));
}

/// Fork (companion launcher): the companion herdr started quits with the
/// server (through its control page, a signal only if it must), but a live
/// handoff leaves it running for the replacement to adopt (`run.json`). A
/// temporary hub and a fake spawner: no Electron, no real home.
#[cfg(unix)]
#[test]
fn the_managed_companion_stops_with_the_server_but_not_on_a_live_handoff() {
    use crate::browser::companion_app::tests::{companion_hub, wait_for, FakeSpawner};
    use crate::browser::companion_app::{read_run_record, StartReason};
    use std::time::Duration;

    let (hub, home, shared) = companion_hub("server-exit", true);
    let spawner = FakeSpawner::new(&hub, true);
    hub.companion_start(StartReason::User).expect("start");
    wait_for("the registration", Duration::from_secs(5), || {
        hub.companion_app_info().state == "running"
    });
    let run = read_run_record(&hub.companion_home()).expect("run.json");

    // a live handoff: nothing stops, the record stays for the next server
    crate::server::headless::stop_browsers_at_exit(&hub, true);
    assert_eq!(hub.companion_app_info().state, "running");
    assert!(spawner.signals().is_empty());
    assert!(read_run_record(&hub.companion_home()).is_some());

    // the fake app quits when its control page is asked to
    let watcher = {
        let shared = shared.clone();
        let spawner = spawner.clone();
        let pid = run.pid;
        std::thread::spawn(move || {
            for _ in 0..200 {
                let quit = shared
                    .lock()
                    .unwrap()
                    .ops
                    .iter()
                    .any(|(op, _, _)| op == "control_quit");
                if quit {
                    spawner.alive.lock().unwrap().remove(&pid);
                    return true;
                }
                std::thread::sleep(Duration::from_millis(10));
            }
            false
        })
    };
    // a plain exit: it goes with the server, quietly
    crate::server::headless::stop_browsers_at_exit(&hub, false);
    assert!(watcher.join().unwrap(), "asked through the control page");
    let info = hub.companion_app_info();
    assert_eq!(info.state, "stopped");
    assert_eq!(info.restarts, 0, "not a crash");
    assert!(spawner.signals().is_empty(), "no signal was needed");
    assert!(
        read_run_record(&hub.companion_home()).is_none(),
        "run.json removed"
    );
    let _ = std::fs::remove_dir_all(&home);
}

/// Fork (companion launcher): a client shell's `browser.placement.set` is a
/// fact about that client: stored on the placement board and answered at
/// once, even while the client's command lane is busy, and it never makes
/// the client the foreground one (a background client's placement must not
/// steal the server's focus). It leaves with the client.
#[tokio::test]
async fn a_placement_set_never_promotes_the_client_or_takes_the_command_lane() {
    let mut server = test_headless_server();
    let _input_rx = install_focused_test_runtime(&mut server, b"");
    let board = crate::browser::placements::board();
    let mut controls = Vec::new();
    for client_id in [9061_u64, 9062] {
        let (writer, control_rx, _render_rx) = test_client_writer();
        assert!(
            server.handle_server_event(ServerEvent::ClientShellConnected {
                surface_reuse: false,
                surface_delta: false,
                surface_scroll: false,
                client_id,
                surface_cols: 120,
                surface_rows: 36,
                cell_width_px: 16,
                cell_height_px: 34,
                pixel_mouse: true,
                direct_graphics: false,
                endpoint_keybindings: true,
                mouse_capture: true,
                surface_active: true,
                writer,
            })
        );
        let _ = client_shell_snapshot(&control_rx);
        controls.push(control_rx);
    }
    // the second client is in front; the first one's lane is busy
    server.promote_client_to_foreground(9062);
    assert_eq!(server.foreground_client_id, Some(9062));
    server
        .clients
        .get_mut(&9061)
        .expect("client")
        .shell_endpoint_command_in_flight = true;
    let placement = api::schema::BrowserPlacementSpec {
        id: "pl-fork-smoke-a".into(),
        kind: api::schema::BrowserPlacementKind::Side,
        tab_id: "tab_1".into(),
        area: api::schema::BrowserCellRect {
            x: 66,
            y: 1,
            width: 54,
            height: 35,
        },
        grid: api::schema::BrowserGridSize {
            cols: 120,
            rows: 36,
        },
        pids: vec![std::process::id()],
        shown: true,
        ..Default::default()
    };
    let boot_id = server.client_shell_boot_id.clone();
    server.handle_server_event(ServerEvent::ClientShellEndpointRequest {
        client_id: 9061,
        boot_id: boot_id.clone(),
        request: Box::new(Request {
            id: "client-shell-placement:1".into(),
            method: Method::BrowserPlacementSet(api::schema::BrowserPlacementSetParams {
                placement: Some(placement.clone()),
            }),
        }),
    });
    let ServerMessage::ClientShellEndpointResponseChunk {
        request_id, data, ..
    } = read_server_message(controls[0].recv().expect("the placement's answer"))
    else {
        panic!("expected an endpoint response");
    };
    assert_eq!(request_id, "client-shell-placement:1");
    let success: api::schema::SuccessResponse =
        serde_json::from_slice(&data).expect("answered Ok, not endpoint_busy");
    assert!(matches!(success.result, api::schema::ResponseResult::Ok {}));
    assert_eq!(server.foreground_client_id, Some(9062), "never promoted");
    let mine = |board: &crate::browser::placements::PlacementBoard| {
        board
            .wait(
                None,
                std::time::Duration::ZERO,
                &std::sync::atomic::AtomicBool::new(true),
            )
            .placements
            .into_iter()
            .find(|info| info.placement.id == "pl-fork-smoke-a")
    };
    let stored = mine(board).expect("on the board");
    assert_eq!(stored.placement, placement);
    assert!(!stored.foreground);
    // the client goes: its placement goes too
    server.remove_client(9061);
    assert!(mine(board).is_none());
}

/// Fork (compact bar): the companion's expand / restore / close
/// (`browser.placement_action`, live lease only) reaches only the client
/// that owns the placement, once, as `endpoint.placement-action.v1`; an
/// unknown placement or action, and a client whose handshake predates
/// placement actions, are refused; the lease advertises it.
#[tokio::test]
async fn fork_smoke_a_placement_action_reaches_only_its_client_once() {
    use crate::server::headless::placement_action::{
        PlacementActionPayload, PLACEMENT_ACTION_KIND,
    };
    let (mut server, _rx) = server_with_claude(None);
    let (first, _first_render) = connect_test_shell(&mut server, 9081, 80, 23);
    let (second, _second_render) = connect_test_shell(&mut server, 9082, 80, 23);
    let tab_id = server.app.public_tab_id(0, 0).expect("tab id");
    for (client_id, id) in [(9081_u64, "pl-smoke-a"), (9082, "pl-smoke-b")] {
        let boot_id = server.client_shell_boot_id.clone();
        server.handle_server_event(ServerEvent::ClientShellEndpointRequest {
            client_id,
            boot_id,
            request: Box::new(Request {
                id: format!("client-shell-placement:{client_id}"),
                method: Method::BrowserPlacementSet(api::schema::BrowserPlacementSetParams {
                    placement: Some(api::schema::BrowserPlacementSpec {
                        id: id.into(),
                        kind: api::schema::BrowserPlacementKind::Side,
                        tab_id: tab_id.clone(),
                        shown: true,
                        ..Default::default()
                    }),
                }),
            }),
        });
    }
    server.render_and_stream();
    let actions = |control: &std::sync::mpsc::Receiver<Vec<u8>>| {
        let mut payloads = Vec::new();
        for message in delivered_control_messages(control) {
            if let ServerMessage::EndpointControl { kind, data } = message {
                if kind == PLACEMENT_ACTION_KIND {
                    payloads.push(PlacementActionPayload::decode(&data).expect("decodes"));
                }
            }
        }
        payloads
    };
    assert!(actions(&first).is_empty() && actions(&second).is_empty());
    let ask = |server: &mut HeadlessServer, lease: &str, id: &str, action| {
        api(
            server,
            Method::BrowserPlacementAction(api::schema::BrowserPlacementActionParams {
                lease_id: lease.into(),
                id: id.into(),
                action,
            }),
        )
    };
    use api::schema::BrowserPlacementAction as Action;
    let refused = ask(&mut server, "no-lease", "pl-smoke-a", Action::Promote);
    assert_eq!(refused["error"]["code"], "lease_unknown", "{refused}");
    crate::browser::hub().install_test_lease("lease-smoke");
    let unknown = ask(&mut server, "lease-smoke", "pl-nobody", Action::Close);
    assert_eq!(unknown["error"]["code"], "not_found", "{unknown}");
    let odd = ask(&mut server, "lease-smoke", "pl-smoke-a", Action::Unknown);
    assert_eq!(odd["error"]["code"], "invalid_params", "{odd}");
    // a client whose handshake did not say it takes them (an older client,
    // reattached after a live handoff) would ignore the ask: refused
    let older = ask(&mut server, "lease-smoke", "pl-smoke-a", Action::Promote);
    assert_eq!(older["error"]["code"], "unsupported", "{older}");
    crate::browser::placements::board().set_takes_actions(9081, true);
    let still = ask(&mut server, "lease-smoke", "pl-smoke-b", Action::Close);
    assert_eq!(still["error"]["code"], "unsupported", "{still}");
    let ok = ask(&mut server, "lease-smoke", "pl-smoke-a", Action::Promote);
    assert_eq!(ok["result"]["type"], "ok", "{ok}");
    server.render_and_stream();
    let got = actions(&first);
    assert_eq!(got.len(), 1, "{got:?}");
    assert_eq!(
        (got[0].id.as_str(), got[0].tab_id.as_str(), got[0].action),
        ("pl-smoke-a", tab_id.as_str(), Action::Promote)
    );
    assert_eq!(got[0].boot_id, server.client_shell_boot_id);
    assert!(actions(&second).is_empty(), "only the owning client");
    server.render_and_stream();
    assert!(actions(&first).is_empty(), "relayed once");
    // two asks before one pass: both, in order
    ask(&mut server, "lease-smoke", "pl-smoke-a", Action::Restore);
    ask(&mut server, "lease-smoke", "pl-smoke-a", Action::Close);
    server.render_and_stream();
    let order: Vec<_> = actions(&first).into_iter().map(|p| p.action).collect();
    assert_eq!(order, [Action::Restore, Action::Close]);
    assert!(crate::browser::hub::SERVER_FEATURES.contains(&"placement_actions"));
    server.remove_client(9081);
    server.remove_client(9082);
    shutdown_test_runtimes(&mut server);
}

/// Fork (browser keys): the companion's cycle key (`browser.view_cycle`,
/// live lease only) reaches one client once, as `endpoint.view-cycle.v1`:
/// the owner of the placement the host covers, else the foreground client
/// (no placement needed); a client whose handshake predates it is refused.
/// The lease advertises the method and names the configured key.
#[tokio::test]
async fn fork_smoke_a_view_cycle_reaches_the_covered_client_else_the_foreground_one() {
    use crate::server::headless::view_cycle::{ViewCyclePayload, VIEW_CYCLE_KIND};
    let (mut server, _rx) = server_with_claude(None);
    let (first, _first_render) = connect_test_shell(&mut server, 9091, 80, 23);
    let (second, _second_render) = connect_test_shell(&mut server, 9092, 80, 23);
    let tab_id = server.app.public_tab_id(0, 0).expect("tab id");
    // the second client covers a placement; the first is in front
    let boot_id = server.client_shell_boot_id.clone();
    server.handle_server_event(ServerEvent::ClientShellEndpointRequest {
        client_id: 9092,
        boot_id,
        request: Box::new(Request {
            id: "client-shell-placement:9092".into(),
            method: Method::BrowserPlacementSet(api::schema::BrowserPlacementSetParams {
                placement: Some(api::schema::BrowserPlacementSpec {
                    id: "pl-cycle-b".into(),
                    kind: api::schema::BrowserPlacementKind::Side,
                    tab_id: tab_id.clone(),
                    shown: true,
                    ..Default::default()
                }),
            }),
        }),
    });
    server.promote_client_to_foreground(9091);
    server.render_and_stream();
    let cycles = |control: &std::sync::mpsc::Receiver<Vec<u8>>| {
        let mut payloads = Vec::new();
        for message in delivered_control_messages(control) {
            if let ServerMessage::EndpointControl { kind, data } = message {
                if kind == VIEW_CYCLE_KIND {
                    payloads.push(ViewCyclePayload::decode(&data).expect("decodes"));
                }
            }
        }
        payloads
    };
    assert!(cycles(&first).is_empty() && cycles(&second).is_empty());
    let ask = |server: &mut HeadlessServer, lease: &str, id: Option<&str>| {
        api(
            server,
            Method::BrowserViewCycle(api::schema::BrowserViewCycleParams {
                lease_id: lease.into(),
                id: id.map(str::to_owned),
                tab_id: Some(tab_id.clone()),
            }),
        )
    };
    let refused = ask(&mut server, "no-lease", None);
    assert_eq!(refused["error"]["code"], "lease_unknown", "{refused}");
    crate::browser::hub().install_test_lease("lease-cycle");
    // neither handshake said it takes the cycle (older clients)
    let older = ask(&mut server, "lease-cycle", None);
    assert_eq!(older["error"]["code"], "unsupported", "{older}");
    let board = crate::browser::placements::board();
    board.set_takes_view_cycle(9091, true);
    board.set_takes_view_cycle(9092, true);
    // no placement covered: the foreground client
    let ok = ask(&mut server, "lease-cycle", None);
    assert_eq!(ok["result"]["type"], "ok", "{ok}");
    server.render_and_stream();
    let got = cycles(&first);
    assert_eq!(got.len(), 1, "{got:?}");
    assert_eq!(got[0].tab_id.as_deref(), Some(tab_id.as_str()));
    assert_eq!(got[0].boot_id, server.client_shell_boot_id);
    assert!(cycles(&second).is_empty(), "only the foreground client");
    server.render_and_stream();
    assert!(cycles(&first).is_empty(), "relayed once");
    // the covered placement's client, though another is in front
    ask(&mut server, "lease-cycle", Some("pl-cycle-b"));
    server.render_and_stream();
    assert_eq!(cycles(&second).len(), 1);
    assert!(cycles(&first).is_empty());
    // the foreground moves: the next cycle follows it
    server.promote_client_to_foreground(9092);
    ask(&mut server, "lease-cycle", None);
    ask(&mut server, "lease-cycle", None);
    server.render_and_stream();
    let revisions: Vec<_> = cycles(&second).into_iter().map(|p| p.revision).collect();
    assert_eq!(revisions.len(), 2, "both, in order");
    assert!(revisions[0] < revisions[1]);
    assert!(cycles(&first).is_empty());
    // the lease advertises it and names the default key
    let lease = crate::browser::hub()
        .host_heartbeat("lease-cycle")
        .expect("the test lease");
    assert!(lease.server_features.iter().any(|f| f == "view_cycle"));
    assert_eq!(lease.view_cycle_keys, ["ctrl+shift+b"]);
    server.remove_client(9091);
    server.remove_client(9092);
    shutdown_test_runtimes(&mut server);
}

/// Fork (companion launcher): the host sees each placement with the
/// server's facts about its client (its terminal's focus, the foreground
/// client, its surface showing this server), as they change; an unknown
/// lease reads nothing.
#[tokio::test]
async fn placements_reach_the_host_with_focus_and_foreground() {
    let mut server = test_headless_server();
    let _input_rx = install_focused_test_runtime(&mut server, b"");
    let board = crate::browser::placements::board();
    let (writer, control_rx, _render_rx) = test_client_writer();
    let client_id = 9071_u64;
    assert!(
        server.handle_server_event(ServerEvent::ClientShellConnected {
            surface_reuse: false,
            surface_delta: false,
            surface_scroll: false,
            client_id,
            surface_cols: 120,
            surface_rows: 36,
            cell_width_px: 16,
            cell_height_px: 34,
            pixel_mouse: true,
            direct_graphics: false,
            endpoint_keybindings: true,
            mouse_capture: true,
            surface_active: true,
            writer,
        })
    );
    let _ = client_shell_snapshot(&control_rx);
    // Fork (dock sync): its hello said it places again after a return
    board.set_placement_reconfirm(client_id, true);
    let boot_id = server.client_shell_boot_id.clone();
    server.handle_server_event(ServerEvent::ClientShellEndpointRequest {
        client_id,
        boot_id,
        request: Box::new(Request {
            id: "client-shell-placement:2".into(),
            method: Method::BrowserPlacementSet(api::schema::BrowserPlacementSetParams {
                placement: Some(api::schema::BrowserPlacementSpec {
                    id: "pl-fork-smoke-b".into(),
                    kind: api::schema::BrowserPlacementKind::Full,
                    tab_id: "tab_1".into(),
                    shown: true,
                    ..Default::default()
                }),
            }),
        }),
    });
    let read = || {
        board
            .wait(
                None,
                std::time::Duration::ZERO,
                &std::sync::atomic::AtomicBool::new(true),
            )
            .placements
            .into_iter()
            .find(|info| info.placement.id == "pl-fork-smoke-b")
            .expect("on the board")
    };
    let before = read();
    let rev = board
        .wait(
            None,
            std::time::Duration::ZERO,
            &std::sync::atomic::AtomicBool::new(true),
        )
        .rev;
    // the user focuses that terminal: focused and in front
    server.handle_server_event(ServerEvent::ClientShellFocus {
        client_id,
        focused: true,
    });
    let after = read();
    assert!(after.focused && after.foreground, "{after:?}");
    assert!(!before.focused);
    // a waiter that saw `rev` wakes for the change at once
    let next = board.wait(
        Some(rev),
        std::time::Duration::from_secs(5),
        &std::sync::atomic::AtomicBool::new(true),
    );
    assert!(next.rev > rev);
    // the client shows another endpoint: its placement stays, unshown
    let boot_id = server.client_shell_boot_id.clone();
    server.handle_server_event(ServerEvent::ClientShellEndpointRequest {
        client_id,
        boot_id,
        request: Box::new(Request {
            id: "client-shell-surface:9".into(),
            method: Method::ClientShellSurfaceSet(api::schema::ClientShellSurfaceSetParams {
                active: false,
            }),
        }),
    });
    assert!(!read().placement.shown);
    // Fork (dock sync): it shows this server again: the placement stored is
    // from before it left, unshown until the client places it again
    let surface_on = |server: &mut HeadlessServer, id: &str| {
        let boot_id = server.client_shell_boot_id.clone();
        server.handle_server_event(ServerEvent::ClientShellEndpointRequest {
            client_id,
            boot_id,
            request: Box::new(Request {
                id: id.into(),
                method: Method::ClientShellSurfaceSet(api::schema::ClientShellSurfaceSetParams {
                    active: true,
                }),
            }),
        });
    };
    surface_on(&mut server, "client-shell-surface:10");
    assert!(!read().placement.shown);
    // a presentation sync asks for the active surface again: still unshown
    surface_on(&mut server, "client-shell-surface:11");
    assert!(!read().placement.shown);
    let boot_id = server.client_shell_boot_id.clone();
    server.handle_server_event(ServerEvent::ClientShellEndpointRequest {
        client_id,
        boot_id,
        request: Box::new(Request {
            id: "client-shell-placement:3".into(),
            method: Method::BrowserPlacementSet(api::schema::BrowserPlacementSetParams {
                placement: Some(api::schema::BrowserPlacementSpec {
                    id: "pl-fork-smoke-b".into(),
                    kind: api::schema::BrowserPlacementKind::Full,
                    tab_id: "tab_1".into(),
                    shown: true,
                    ..Default::default()
                }),
            }),
        }),
    });
    assert!(read().placement.shown, "placed again: shown");
    // the host's long poll needs its live lease
    let answer = crate::browser::serve::placements(
        "c1".into(),
        api::schema::BrowserPlacementsParams {
            lease_id: "not-a-lease".into(),
            since_rev: None,
            wait_ms: Some(0),
        },
        &std::sync::atomic::AtomicBool::new(true),
    );
    assert!(answer.contains("lease_unknown"), "{answer}");
    server.remove_client(client_id);
}
