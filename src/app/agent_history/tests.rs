use super::*;
use crate::agent_session_chain::test_support::{record, Project};
use crate::workspace::Workspace;

const ID: &str = "7f3a9c10-1111-4111-8111-111111111111";
const NEXT: &str = "8ac93ea8-2222-4222-8222-222222222222";

fn test_app() -> App {
    let (_api_tx, api_rx) = tokio::sync::mpsc::unbounded_channel();
    let mut app = App::new(
        &crate::config::Config::default(),
        crate::app::AppPolicy::TEST,
        None,
        api_rx,
        crate::api::EventHub::default(),
    );
    app.state.workspaces = vec![Workspace::test_new("history")];
    app.state.ensure_test_terminals();
    app.state.active = Some(0);
    app.state.selected = 0;
    app
}

fn root_terminal_id(app: &App) -> crate::terminal::TerminalId {
    let root = app.state.workspaces[0].tabs[0].root_pane;
    app.state.workspaces[0].tabs[0].panes[&root]
        .attached_terminal_id
        .clone()
}

fn park(app: &mut App, session: PersistedAgentSession) {
    let terminal_id = root_terminal_id(app);
    app.state
        .terminals
        .get_mut(&terminal_id)
        .unwrap()
        .restore_suspended_agent("claude".into(), Some("reviewer".into()), session);
}

fn user_line(text: &str) -> String {
    serde_json::json!({
        "type": "user", "uuid": format!("u-{text}"), "timestamp": "2026-11-28T10:00:00Z",
        "message": {"role": "user", "content": text},
    })
    .to_string()
}

fn ask(app: &mut App, target: &str, limit: Option<u32>) -> serde_json::Value {
    let (tx, rx) = std::sync::mpsc::channel();
    let changed = app.handle_deferred_agent_history(
        Request {
            id: "h".into(),
            method: Method::AgentHistory(AgentHistoryParams {
                target: target.into(),
                limit,
            }),
        },
        tx,
    );
    assert!(!changed, "a read changes nothing");
    let response = rx
        .recv_timeout(std::time::Duration::from_secs(10))
        .expect("an answer");
    serde_json::from_str(&response).unwrap()
}

#[test]
fn fork_smoke_a_suspended_agent_answers_with_its_transcript_tail() {
    let project = Project::new("history-parked");
    project.write(
        ID,
        &[user_line("one"), user_line("two"), user_line("three")],
    );
    let mut app = test_app();
    park(&mut app, project.session(ID));
    let response = ask(&mut app, "reviewer", Some(2));
    let history = &response["result"]["history"];
    assert_eq!(response["result"]["type"], "agent_history", "{response}");
    assert_eq!(history["agent"], "claude");
    assert_eq!(history["session_id"], ID);
    assert_eq!(history["suspended"], true);
    assert_eq!(history["more_before"], true);
    // A restored record has no suspend time.
    assert!(history.get("suspended_since_unix_ms").is_none());
    assert!(history["server_now_unix_ms"].as_u64().unwrap() > 0);
    let texts: Vec<&str> = history["entries"]
        .as_array()
        .unwrap()
        .iter()
        .map(|entry| entry["text"].as_str().unwrap())
        .collect();
    assert_eq!(texts, ["two", "three"]);
    // The pane id works too.
    let pane_id = app.public_pane_id(0, app.state.workspaces[0].tabs[0].root_pane);
    let by_pane = ask(&mut app, &pane_id.unwrap(), None);
    assert_eq!(
        by_pane["result"]["history"]["entries"]
            .as_array()
            .unwrap()
            .len(),
        3
    );
}

/// Fork (suspended release + history): a released pane (suspended, no
/// shell or pty) still answers with its transcript, and the agents directory
/// still reports it suspended, which is what makes agents_read ask for the
/// history instead of the screen (`terminal_released`).
#[test]
fn fork_smoke_a_released_suspended_pane_still_answers_its_history() {
    let project = Project::new("history-released");
    project.write(ID, &[user_line("before the release")]);
    let mut app = test_app();
    park(&mut app, project.session(ID));
    let root = app.state.workspaces[0].tabs[0].root_pane;
    assert!(app.pane_terminal_released(0, root), "no runtime: released");
    let pane = app.public_pane_id(0, root).unwrap();

    let response = ask(&mut app, &pane, None);
    let history = &response["result"]["history"];
    assert_eq!(history["suspended"], true, "{response}");
    assert_eq!(history["entries"][0]["text"], "before the release");

    let directory: serde_json::Value = serde_json::from_str(&app.handle_api_request(Request {
        id: "d".into(),
        method: Method::AgentsDirectory(crate::api::schema::agents_model::AgentsDirectoryParams {
            all: true,
            ..Default::default()
        }),
    }))
    .unwrap();
    let listed = directory["result"]["directory"]["tabs"]
        .as_array()
        .unwrap()
        .iter()
        .flat_map(|tab| tab["panes"].as_array().cloned().unwrap_or_default())
        .find(|row| row["pane_id"] == pane.as_str())
        .unwrap_or_else(|| panic!("{directory}"));
    assert_eq!(listed["suspended"], true, "{listed}");
}

#[test]
fn a_suspend_records_when_it_happened() {
    let mut app = test_app();
    let terminal_id = root_terminal_id(&app);
    let before = crate::codex_sessions::now_unix_ms();
    let terminal = app.state.terminals.get_mut(&terminal_id).unwrap();
    terminal.begin_agent_suspend(
        crate::agent_session_chain::test_support::Project::new("history-at").session(ID),
        std::time::Instant::now(),
    );
    let at = terminal
        .suspended_agent
        .as_ref()
        .and_then(|record| record.suspended_at_unix_ms)
        .expect("stamped");
    assert!(at >= before);
    let pane = app
        .public_pane_id(0, app.state.workspaces[0].tabs[0].root_pane)
        .unwrap();
    let job = app
        .agent_history_job(&AgentHistoryParams {
            target: pane,
            limit: None,
        })
        .unwrap_or_else(|err| panic!("{}", err.message));
    assert_eq!(job.suspended_since_unix_ms, Some(at));
    assert_eq!(job.limit, DEFAULT_LIMIT as usize);
}

#[test]
fn the_history_follows_a_continued_session() {
    let project = Project::new("history-chain");
    project.write(ID, &[user_line("old"), record(ID, NEXT)]);
    project.write(NEXT, &[user_line("new")]);
    let mut app = test_app();
    park(&mut app, project.session(ID));
    let response = ask(&mut app, "reviewer", None);
    let history = &response["result"]["history"];
    assert_eq!(history["session_id"], NEXT, "{response}");
    assert_eq!(history["entries"][0]["text"], "new");
}

#[test]
fn errors_name_a_missing_session_or_transcript() {
    let mut app = test_app();
    let pane = app
        .public_pane_id(0, app.state.workspaces[0].tabs[0].root_pane)
        .unwrap();
    let response = ask(&mut app, &pane, None);
    assert_eq!(response["error"]["code"], "no_session", "{response}");

    let project = Project::new("history-missing");
    park(&mut app, project.session(ID));
    let mut job = app
        .agent_history_job(&AgentHistoryParams {
            target: "reviewer".into(),
            limit: None,
        })
        .unwrap_or_else(|err| panic!("{}", err.message));
    job.home = Some(project.dir.clone());
    job.backup_store = None;
    let err = run_history_job(&job).unwrap_err();
    assert_eq!(err.code, "transcript_not_found");
    assert!(err.message.contains("7f3a9c10"), "{}", err.message);

    let response = ask(&mut app, "nobody", None);
    assert_eq!(response["error"]["code"], "agent_not_found", "{response}");
}

#[test]
fn a_deleted_transcript_is_read_from_the_backup() {
    let project = Project::new("history-backup");
    let mut app = test_app();
    park(&mut app, project.session(ID));
    let mut job = app
        .agent_history_job(&AgentHistoryParams {
            target: "reviewer".into(),
            limit: None,
        })
        .unwrap_or_else(|err| panic!("{}", err.message));
    let store = project.dir.join("store");
    let dir = crate::persist::agent_transcripts::backup_dir(&store, "claude", ID).unwrap();
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("transcript.jsonl"), user_line("kept") + "\n").unwrap();
    job.home = Some(project.dir.clone());
    job.backup_store = Some(store);
    let history = run_history_job(&job).unwrap_or_else(|err| panic!("{}", err.message));
    assert!(history.from_backup);
    assert_eq!(history.entries[0].text, "kept");
}

#[test]
fn the_sync_api_path_points_at_the_runtime() {
    let mut app = test_app();
    let response: serde_json::Value = serde_json::from_str(&app.handle_api_request(Request {
        id: "h".into(),
        method: Method::AgentHistory(AgentHistoryParams {
            target: "reviewer".into(),
            limit: None,
        }),
    }))
    .unwrap();
    assert_eq!(response["error"]["code"], "invalid_request");
}

#[test]
fn short_ids_cut_at_eight_characters() {
    assert_eq!(short_id(ID), "7f3a9c10");
    assert_eq!(short_id("abc"), "abc");
}
