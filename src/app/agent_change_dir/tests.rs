//! Fork (agent change dir) tests. The app-level ones point `HOME` at a
//! sandbox (nextest runs each test in its own process); nothing reads or
//! writes the real `~/.claude*`.

use std::path::{Path, PathBuf};
use std::time::Instant;

use super::*;
use crate::api::schema::Method;
use crate::app::agents_model::tests::{call, code, model_app, pane, public, terminal_mut};
use crate::detect::{Agent, AgentState};

const SESSION: &str = "1b6f3c2e-0000-4000-8000-000000000001";

/// A temporary root (canonical: macOS keeps temp dirs under `/private`)
/// with `home/`, `old/` and `new dir/` (a space, typed as is); `HOME` is
/// `home/`.
struct Sandbox {
    root: PathBuf,
}

impl Sandbox {
    fn new(name: &str) -> Self {
        let root = std::env::temp_dir().join(format!(
            "herdr-agent-cd-{name}-{}-{}",
            std::process::id(),
            crate::codex_sessions::now_unix_ms()
        ));
        let _ = std::fs::remove_dir_all(&root);
        for dir in ["home", "old", "new dir"] {
            std::fs::create_dir_all(root.join(dir)).unwrap();
        }
        let root = std::fs::canonicalize(&root).unwrap();
        std::env::set_var("HOME", root.join("home"));
        Self { root }
    }

    fn old(&self) -> PathBuf {
        self.root.join("old")
    }

    fn new_dir(&self) -> PathBuf {
        self.root.join("new dir")
    }
}

impl Drop for Sandbox {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.root);
    }
}

fn test_app() -> App {
    let (_api_tx, api_rx) = tokio::sync::mpsc::unbounded_channel();
    let mut app = App::new(
        &crate::config::Config::default(),
        crate::app::AppPolicy::TEST,
        None,
        api_rx,
        crate::api::EventHub::default(),
    );
    app.state.workspaces = vec![crate::workspace::Workspace::test_new("cd")];
    app.state.ensure_test_terminals();
    app.state.active = Some(0);
    app.state.selected = 0;
    app.state.mode = crate::app::Mode::Terminal;
    app.state.default_shell = "/bin/sh".into();
    app
}

fn root_terminal_id(app: &App) -> TerminalId {
    let root = app.state.workspaces[0].tabs[0].root_pane;
    app.state.workspaces[0].tabs[0].panes[&root]
        .attached_terminal_id
        .clone()
}

/// A live idle agent named `reviewer` in `cwd`, with a Claude session and a
/// test runtime whose screen shows a free input box.
fn live_agent(app: &mut App, agent: Agent, cwd: &Path) -> tokio::sync::mpsc::Receiver<Bytes> {
    let terminal_id = root_terminal_id(app);
    let terminal = app.state.terminals.get_mut(&terminal_id).unwrap();
    terminal.cwd = cwd.to_path_buf();
    terminal.set_detected_state(Some(agent), AgentState::Idle);
    let label = crate::detect::agent_label(agent);
    terminal
        .set_agent_session_ref(
            format!("herdr:{label}"),
            label.into(),
            crate::agent_resume::AgentSessionRef::id(SESSION),
            Some(1),
        )
        .expect("session ref accepted");
    terminal.set_agent_name("reviewer".into());
    let (runtime, rx) = crate::terminal::TerminalRuntime::test_with_channel(80, 24);
    runtime.test_process_pty_bytes(crate::app::typing_guard::TEST_FREE_INPUT_BOX);
    app.terminal_runtimes.insert(terminal_id, runtime);
    rx
}

fn change_dir(app: &mut App, cwd: &Path) -> serde_json::Value {
    call(
        app,
        Method::AgentChangeDir(AgentChangeDirParams {
            target: "reviewer".into(),
            cwd: cwd.display().to_string(),
            caller_pane: None,
        }),
    )
}

/// Claude prints `lines` in the pane.
fn screen(app: &App, lines: &str) {
    let runtime = app.terminal_runtimes.get(&root_terminal_id(app)).unwrap();
    let text = lines.replace('\n', "\r\n");
    runtime.test_process_pty_bytes(format!("\r\n{text}\r\n").as_bytes());
}

/// Claude 2.1.x echoes a submitted command as a `❯ <command>` line (padded
/// to the width) and answers under it with `  ⎿  <text>` (a non-breaking
/// space after the corner), as in src/app/typing_guard's captured screens.
fn echo_and_answer(dir: &Path, answer: &str) -> String {
    format!(
        "❯ /cd {}                    \n\n  ⎿ \u{a0}{answer}\n",
        dir.display()
    )
}

fn moved(dir: &Path) -> String {
    echo_and_answer(dir, &format!("Moved to {}", dir.display()))
}

async fn typed(rx: &mut tokio::sync::mpsc::Receiver<Bytes>) -> String {
    let mut out = String::new();
    for _ in 0..2 {
        let bytes = tokio::time::timeout(std::time::Duration::from_secs(2), rx.recv())
            .await
            .expect("input arrives")
            .expect("open");
        out.push_str(&String::from_utf8_lossy(&bytes));
    }
    out
}

fn claude_session() -> crate::agent_resume::PersistedAgentSession {
    crate::agent_resume::PersistedAgentSession {
        source: "herdr:claude".into(),
        agent: "claude".into(),
        session_ref: crate::agent_resume::AgentSessionRef::id(SESSION).unwrap(),
        transcript_path: None,
    }
}

fn exit_observed(app: &mut App) {
    let pane_id = app.state.workspaces[0].tabs[0].root_pane;
    app.handle_internal_event(crate::events::AppEvent::StateChanged {
        pane_id,
        agent: Some(Agent::Claude),
        state: AgentState::Idle,
        visible_blocker: false,
        visible_working: false,
        voice: crate::detect::AgentVoice::Off,
        process_exited: true,
        observed_at: Instant::now(),
    });
}

// ----- pure helpers -------------------------------------------------------

/// [`read_answer`] for a screen that showed no echo before the request.
fn fresh_answer(screen: &str, dir: &Path, home: Option<&Path>) -> Option<DirChangeAnswer> {
    read_answer(screen, dir, home, 0)
}

#[test]
fn a_destination_is_an_absolute_existing_directory_typed_as_one_line() {
    let sandbox = Sandbox::new("target");
    assert!(change_dir_target("").is_err());
    assert!(change_dir_target("relative").is_err());
    assert!(change_dir_target("/nonexistent-herdr-cd-test/gone").is_err());
    let file = sandbox.root.join("file");
    std::fs::write(&file, "x").unwrap();
    assert!(change_dir_target(&file.display().to_string()).is_err());
    let trailing = sandbox.root.join("trailing ");
    std::fs::create_dir_all(&trailing).unwrap();
    assert!(change_dir_target(&trailing.display().to_string()).is_err());
    let dotted = sandbox.new_dir().join(".");
    assert_eq!(
        change_dir_target(&dotted.display().to_string()).unwrap(),
        sandbox.new_dir(),
        "canonical; a space inside is fine"
    );
}

#[test]
fn the_answer_is_read_after_the_echo_of_the_typed_command() {
    let dir = Path::new("/Users/me/work/new");
    let home = Path::new("/Users/me");
    // A realistic screen: an older move elsewhere above, tool output that
    // mentions a directory, then the new echo and Claude's answer.
    let older = echo_and_answer(Path::new("/Users/me/other"), "Moved to ~/other");
    let tool = "⏺ Bash(ls build)\n  ⎿ \u{a0}ls: build isn't a directory. Did you mean x?\n";
    let typing = "❯ /cd /Users/me/work/new\n";
    let screen = format!("{older}{tool}{typing}");
    assert_eq!(
        fresh_answer(&screen, dir, Some(home)),
        None,
        "typed, not answered: the tool output above never counts"
    );
    let answered = format!(
        "{older}{tool}{}",
        echo_and_answer(dir, "Moved to ~/work/new")
    );
    assert_eq!(
        fresh_answer(&answered, dir, Some(home)),
        Some(DirChangeAnswer::Moved)
    );
    // An old answer for this very directory above a new, unanswered echo.
    let stale = format!(
        "{}⏺ ok\n{typing}",
        echo_and_answer(dir, "Moved to /Users/me/work/new")
    );
    assert_eq!(read_answer(&stale, dir, Some(home), 1), None);
    // The next turn ends the answer region.
    let later = "❯ /cd /Users/me/work/new\n\n⏺ Bash(cd x)\n  ⎿ \u{a0}Moved to /Users/me/work/new\n";
    assert_eq!(fresh_answer(later, dir, Some(home)), None);
}

#[test]
fn a_retry_never_reads_the_answers_to_earlier_requests() {
    let dir = Path::new("/Users/me/work/new");
    let home = Path::new("/Users/me");
    // Two earlier tries are on screen: refused, then moved.
    let earlier = format!(
        "{}{}",
        echo_and_answer(dir, "Staying in ~/old"),
        echo_and_answer(dir, "Moved to ~/work/new")
    );
    let before = count_echoes(&earlier, dir);
    assert_eq!(before, 2);
    // The retry is typed but not echoed yet: neither old answer counts.
    assert_eq!(read_answer(&earlier, dir, Some(home), before), None);
    // Its own echo and answer do.
    let answered = format!("{earlier}{}", echo_and_answer(dir, "Staying in ~/old"));
    assert_eq!(
        read_answer(&answered, dir, Some(home), before),
        Some(DirChangeAnswer::Refused("Staying in ~/old".into()))
    );
    // Older echoes scrolled away: fewer than before, never read.
    let scrolled = echo_and_answer(dir, "Moved to ~/work/new");
    assert_eq!(read_answer(&scrolled, dir, Some(home), before), None);
}

#[test]
fn moved_already_in_and_a_second_line_confirm() {
    let dir = Path::new("/Users/me/work/new");
    let home = Path::new("/Users/me");
    for answer in [
        "Moved to /Users/me/work/new",
        "Moved to ~/work/new",
        "Moved to ~/work/new. One or more MCP server choices couldn't be saved (check permissions on .claude/settings.local.json), so you'll be asked again next time.",
    ] {
        assert_eq!(
            fresh_answer(&echo_and_answer(dir, answer), dir, Some(home)),
            Some(DirChangeAnswer::Moved),
            "{answer}"
        );
    }
    assert_eq!(
        fresh_answer(
            &echo_and_answer(dir, "Already in ~/work/new."),
            dir,
            Some(home)
        ),
        Some(DirChangeAnswer::AlreadyThere)
    );
    let two_lines = format!(
        "{}     MCP servers here that aren't approved yet stayed off · run claude here without bypass permissions to approve them\n",
        echo_and_answer(dir, "Moved to ~/work/new")
    );
    assert_eq!(
        fresh_answer(&two_lines, dir, Some(home)),
        Some(DirChangeAnswer::Moved)
    );
    for other in [
        "Moved to /Users/me/work/newer",
        "Moved to /Users/me/work/new/sub",
        "Moved to /Users/me/work/new.d",
    ] {
        assert_eq!(
            fresh_answer(&echo_and_answer(dir, other), dir, Some(home)),
            None,
            "another directory: {other}"
        );
    }
}

#[test]
fn claudes_own_line_wrap_of_a_long_path_is_undone() {
    let long = Path::new("/Users/me/work/a very long folder name/that keeps going");
    // The echo and the answer both broken by Claude, at a space and inside
    // a word, with the continuation indented.
    let screen = "❯ /cd /Users/me/work/a very long\n  folder name/that keeps going\n\n  ⎿ \u{a0}Moved to /Users/me/work/a very\n    long folder name/that ke\n    eps going\n";
    assert_eq!(
        fresh_answer(screen, long, None),
        Some(DirChangeAnswer::Moved)
    );
    // Two directories that differ only in their spaces are not the same.
    let squeezed = Path::new("/Users/me/work/averylong folder name/that keeps going");
    assert_eq!(fresh_answer(screen, squeezed, None), None);
}

#[test]
fn claudes_refusals_are_read_from_its_answer() {
    let dir = Path::new("/Users/me/work/new");
    for answer in [
        "Couldn't find a directory at /Users/me/work/new.",
        "/Users/me/work/new isn't a directory. Did you mean /Users/me/work?",
        "Can't move to ~/work/new — it's excluded by the Cd rule in settings.",
        "Couldn't move to ~/work/new. The directory may no longer exist, or the session couldn't be moved. Staying in ~/old.",
        "Staying in ~/old",
    ] {
        assert_eq!(
            fresh_answer(&echo_and_answer(dir, answer),
                dir,
                Some(Path::new("/Users/me"))
            ),
            Some(DirChangeAnswer::Refused(answer.to_string())),
            "{answer}"
        );
    }
}

/// Claude's `/cd` answers as a live smoke test showed them (Claude Code
/// 2.1.x): the echo, then `  ⎿  ` and the answer on the next line.
fn real_answer(dir: &Path, answer: &str) -> String {
    format!("❯ /cd {}\n  ⎿  {answer}\n", dir.display())
}

/// Claude's trust question for `/cd`, in place of the input box under the
/// echo: the strings a live smoke test showed ("Moving to a new directory:",
/// "❯ No, stay put", "Yes, move here", "Enter to confirm · Esc to cancel");
/// the divider and the explanatory line between them are approximate.
fn trust_question(dir: &Path) -> String {
    format!(
        "❯ /cd {dir}\n\n────────────────────────────────────────\n Moving to a new directory: {dir}\n\n Claude Code will read and run files in this folder from now on.\n\n ❯ No, stay put\n   Yes, move here\n\n Enter to confirm · Esc to cancel\n",
        dir = dir.display()
    )
}

#[test]
fn the_real_moved_already_in_and_staying_in_answers_are_read() {
    let dir = Path::new("/private/tmp/x");
    let old = Path::new("/private/tmp/old");
    let home = Some(Path::new("/Users/me"));
    assert_eq!(
        fresh_answer(&real_answer(dir, "Moved to /private/tmp/x"), dir, home),
        Some(DirChangeAnswer::Moved)
    );
    assert_eq!(
        fresh_answer(&real_answer(dir, "Already in /private/tmp/x."), dir, home),
        Some(DirChangeAnswer::AlreadyThere)
    );
    let staying = format!("Staying in {}", old.display());
    assert_eq!(
        fresh_answer(&real_answer(dir, &staying), dir, home),
        Some(DirChangeAnswer::Refused(staying.clone()))
    );
    // The trust question is no answer (its `❯ No, stay put` choice is not
    // a refusal either), and it is seen as a question.
    let asking = trust_question(dir);
    assert_eq!(fresh_answer(&asking, dir, home), None);
    assert!(asks_trust_question(&asking));
    assert!(!asks_trust_question(&real_answer(
        dir,
        "Moved to /private/tmp/x"
    )));
}

// ----- refusals -----------------------------------------------------------

#[tokio::test]
async fn refusals_type_nothing_and_record_nothing() {
    let sandbox = Sandbox::new("refuse");
    // A missing directory.
    let mut app = test_app();
    let mut rx = live_agent(&mut app, Agent::Claude, &sandbox.old());
    let response = change_dir(&mut app, &sandbox.root.join("missing"));
    assert_eq!(code(&response), change_dir_error::CWD_INVALID, "{response}");
    // Busy.
    for (state, expected) in [
        (AgentState::Working, change_dir_error::WORKING),
        (AgentState::Blocked, error_code::AGENT_BLOCKED),
    ] {
        let terminal_id = root_terminal_id(&app);
        app.state
            .terminals
            .get_mut(&terminal_id)
            .unwrap()
            .set_detected_state(Some(Agent::Claude), state);
        let response = change_dir(&mut app, &sandbox.new_dir());
        assert_eq!(code(&response), expected, "{response}");
    }
    assert!(rx.try_recv().is_err(), "nothing typed");
    assert!(app.agent_dir_changes.pending.is_empty());

    // Not Claude.
    let mut app = test_app();
    let _rx = live_agent(&mut app, Agent::Codex, &sandbox.old());
    let response = change_dir(&mut app, &sandbox.new_dir());
    assert_eq!(code(&response), change_dir_error::NOT_MOVABLE, "{response}");
    assert!(response["error"]["message"]
        .as_str()
        .unwrap()
        .contains("only Claude Code supports a live directory change"));

    // Remote.
    let mut app = test_app();
    let _rx = live_agent(&mut app, Agent::Claude, &sandbox.old());
    let terminal_id = root_terminal_id(&app);
    app.state
        .terminals
        .get_mut(&terminal_id)
        .unwrap()
        .set_agent_remote(
            Agent::Claude,
            Some(crate::detect::remote::RemoteOrigin {
                client: crate::detect::remote::RemoteClient::Ssh,
                via: crate::detect::remote::RemoteVia::ClientCommand,
                client_process: None,
            }),
        );
    let response = change_dir(&mut app, &sandbox.new_dir());
    assert_eq!(code(&response), change_dir_error::NOT_MOVABLE, "{response}");
    assert!(response["error"]["message"]
        .as_str()
        .unwrap()
        .contains("another machine"));

    // Suspended.
    let mut app = test_app();
    let terminal_id = root_terminal_id(&app);
    app.state
        .terminals
        .get_mut(&terminal_id)
        .unwrap()
        .restore_suspended_agent("claude".into(), Some("reviewer".into()), claude_session());
    let response = change_dir(&mut app, &sandbox.new_dir());
    assert_eq!(code(&response), change_dir_error::SUSPENDED, "{response}");
    assert!(response["error"]["message"]
        .as_str()
        .unwrap()
        .contains("activate it first"));
}

#[tokio::test]
async fn the_user_typing_in_the_agent_and_a_pending_change_are_refused() {
    let sandbox = Sandbox::new("refuse-typing");
    let mut app = test_app();
    let mut rx = live_agent(&mut app, Agent::Claude, &sandbox.old());
    let terminal_id = root_terminal_id(&app);
    app.terminal_runtimes
        .get(&terminal_id)
        .unwrap()
        .note_user_input(Instant::now());
    let response = change_dir(&mut app, &sandbox.new_dir());
    assert_eq!(code(&response), error_code::USER_TYPING, "{response}");
    assert!(rx.try_recv().is_err());

    let mut app = test_app();
    let _rx = live_agent(&mut app, Agent::Claude, &sandbox.old());
    let response = change_dir(&mut app, &sandbox.new_dir());
    assert_eq!(
        response["result"]["type"], "agent_change_dir_accepted",
        "{response}"
    );
    let response = change_dir(&mut app, &sandbox.old());
    assert_eq!(code(&response), change_dir_error::PENDING, "{response}");
}

// ----- the change ---------------------------------------------------------

#[tokio::test]
async fn fork_smoke_cd_is_typed_and_claudes_confirmation_moves_the_pane_and_session() {
    let sandbox = Sandbox::new("confirm");
    let mut app = test_app();
    let mut rx = live_agent(&mut app, Agent::Claude, &sandbox.old());
    let terminal_id = root_terminal_id(&app);

    let response = change_dir(&mut app, &sandbox.new_dir());
    assert_eq!(
        response["result"]["type"], "agent_change_dir_accepted",
        "{response}"
    );
    assert_eq!(
        response["result"]["cwd"],
        sandbox.new_dir().display().to_string()
    );
    assert_eq!(
        typed(&mut rx).await,
        format!("/cd {}\r", sandbox.new_dir().display()),
        "the path as is, spaces included"
    );
    assert!(app.agent_dir_changes.next_deadline().is_some());
    // Only the echo so far: nothing changes.
    screen(&app, &format!("❯ /cd {}", sandbox.new_dir().display()));
    let first = Instant::now() + POLL_INTERVAL;
    assert!(!app.poll_agent_dir_changes(first));
    assert_eq!(app.state.terminals[&terminal_id].cwd, sandbox.old());

    screen(&app, &moved(&sandbox.new_dir()));
    assert!(app.poll_agent_dir_changes(first + POLL_INTERVAL));
    let terminal = &app.state.terminals[&terminal_id];
    assert_eq!(terminal.cwd, sandbox.new_dir());
    assert_eq!(terminal.agent_dir(), Some(sandbox.new_dir().as_path()));
    assert!(app.agent_dir_changes.pending.is_empty());
    assert!(app.relaunch_failure_notices.is_empty(), "no toast");
}

#[tokio::test]
async fn a_refusal_leaves_the_directory_with_a_toast() {
    let sandbox = Sandbox::new("fail");
    for answer in [
        "Can't move to ~/x — it's excluded by the Cd rule in settings.",
        "Staying in ~/old",
    ] {
        let mut app = test_app();
        let _rx = live_agent(&mut app, Agent::Claude, &sandbox.old());
        let terminal_id = root_terminal_id(&app);
        change_dir(&mut app, &sandbox.new_dir());
        screen(&app, &echo_and_answer(&sandbox.new_dir(), answer));
        assert!(app.poll_agent_dir_changes(Instant::now() + POLL_INTERVAL));
        assert_eq!(app.state.terminals[&terminal_id].cwd, sandbox.old());
        assert_eq!(app.state.terminals[&terminal_id].agent_dir(), None);
        assert!(app.agent_dir_changes.pending.is_empty(), "free to retry");
        let notice = app.relaunch_failure_notices.pop().expect("a toast");
        assert!(
            notice.title.contains("couldn't change directory") && notice.title.contains(answer),
            "{}",
            notice.title
        );
    }
}

#[tokio::test]
async fn no_answer_is_overdue_then_expires_without_changing_anything() {
    let sandbox = Sandbox::new("expire");
    let mut app = test_app();
    let _rx = live_agent(&mut app, Agent::Claude, &sandbox.old());
    let terminal_id = root_terminal_id(&app);
    let started = Instant::now();
    change_dir(&mut app, &sandbox.new_dir());
    let mut at = started;
    while at < started + CONFIRM_TIMEOUT - POLL_INTERVAL * 2 {
        at += POLL_INTERVAL;
        app.poll_agent_dir_changes(at);
    }
    assert!(app.relaunch_failure_notices.is_empty(), "not yet");
    assert!(app.poll_agent_dir_changes(started + CONFIRM_TIMEOUT + POLL_INTERVAL));
    let notice = app.relaunch_failure_notices.pop().expect("a toast");
    assert!(
        notice.title.contains("not confirmed yet, still watching"),
        "{}",
        notice.title
    );
    assert!(app.agent_dir_changes.pending.contains_key(&terminal_id));
    // Past the watch it is dropped quietly; nothing moved.
    assert!(app.poll_agent_dir_changes(started + WATCH_TIMEOUT + POLL_INTERVAL));
    assert!(app.agent_dir_changes.pending.is_empty());
    assert!(app.relaunch_failure_notices.is_empty());
    assert_eq!(app.state.terminals[&terminal_id].cwd, sandbox.old());
}

#[tokio::test]
async fn a_late_confirmation_after_the_trust_question_still_applies() {
    let sandbox = Sandbox::new("late");
    let mut app = test_app();
    let _rx = live_agent(&mut app, Agent::Claude, &sandbox.old());
    let terminal_id = root_terminal_id(&app);
    let started = Instant::now();
    change_dir(&mut app, &sandbox.new_dir());
    let late = started + CONFIRM_TIMEOUT + POLL_INTERVAL;
    assert!(app.poll_agent_dir_changes(late));
    assert!(
        app.relaunch_failure_notices.pop().is_some(),
        "told it is late"
    );
    screen(&app, &moved(&sandbox.new_dir()));
    assert!(app.poll_agent_dir_changes(late + POLL_INTERVAL * 2));
    assert_eq!(app.state.terminals[&terminal_id].cwd, sandbox.new_dir());
    let notice = app
        .relaunch_failure_notices
        .pop()
        .expect("told it happened");
    assert!(notice.title.contains("after all"), "{}", notice.title);
}

/// Pushes the screen's earlier lines out of the read: Claude's dialog went
/// and its input box is back.
fn dialog_gone(app: &App) {
    let filler = "·\n".repeat(ANSWER_LINES + 10);
    screen(app, &filler);
    let runtime = app.terminal_runtimes.get(&root_terminal_id(app)).unwrap();
    runtime.test_process_pty_bytes(crate::app::typing_guard::TEST_FREE_INPUT_BOX);
}

#[tokio::test]
async fn no_overdue_toast_while_claude_asks_its_trust_question() {
    let sandbox = Sandbox::new("asking");
    let mut app = test_app();
    let _rx = live_agent(&mut app, Agent::Claude, &sandbox.old());
    let terminal_id = root_terminal_id(&app);
    let started = Instant::now();
    change_dir(&mut app, &sandbox.new_dir());
    screen(&app, &trust_question(&sandbox.new_dir()));
    let mut at = started;
    while at < started + CONFIRM_TIMEOUT * 3 {
        at += POLL_INTERVAL;
        app.poll_agent_dir_changes(at);
    }
    assert!(
        app.relaunch_failure_notices.is_empty(),
        "no overdue toast while Claude asks"
    );
    assert!(app.agent_dir_changes.pending.contains_key(&terminal_id));
    assert!(app.agent_dir_changes.pending[&terminal_id].noted_question);
    // Answered: the move applies without an "after all".
    screen(&app, &moved(&sandbox.new_dir()));
    assert!(app.poll_agent_dir_changes(at + POLL_INTERVAL));
    assert_eq!(app.state.terminals[&terminal_id].cwd, sandbox.new_dir());
    assert!(app.relaunch_failure_notices.is_empty(), "no toast");
}

#[tokio::test]
async fn the_overdue_wait_starts_again_once_claudes_question_goes() {
    let sandbox = Sandbox::new("asked");
    let mut app = test_app();
    let _rx = live_agent(&mut app, Agent::Claude, &sandbox.old());
    let terminal_id = root_terminal_id(&app);
    let started = Instant::now();
    change_dir(&mut app, &sandbox.new_dir());
    screen(&app, &trust_question(&sandbox.new_dir()));
    let asked_until = started + CONFIRM_TIMEOUT * 2;
    let mut at = started;
    while at < asked_until {
        at += POLL_INTERVAL;
        app.poll_agent_dir_changes(at);
    }
    // The question went without an answer on screen: a fresh wait, then
    // the toast.
    dialog_gone(&app);
    while at < asked_until + CONFIRM_TIMEOUT - POLL_INTERVAL * 2 {
        at += POLL_INTERVAL;
        app.poll_agent_dir_changes(at);
    }
    assert!(app.relaunch_failure_notices.is_empty(), "not yet");
    assert!(app.poll_agent_dir_changes(asked_until + CONFIRM_TIMEOUT + POLL_INTERVAL));
    let notice = app.relaunch_failure_notices.pop().expect("a toast");
    assert!(
        notice.title.contains("not confirmed yet, still watching"),
        "{}",
        notice.title
    );
    assert!(app.agent_dir_changes.pending.contains_key(&terminal_id));
}

#[tokio::test]
async fn no_overdue_toast_while_the_agent_reads_blocked() {
    let sandbox = Sandbox::new("blocked");
    let mut app = test_app();
    let _rx = live_agent(&mut app, Agent::Claude, &sandbox.old());
    let terminal_id = root_terminal_id(&app);
    let started = Instant::now();
    change_dir(&mut app, &sandbox.new_dir());
    // Its state reads blocked; the screen still shows its input box.
    app.state
        .terminals
        .get_mut(&terminal_id)
        .unwrap()
        .set_detected_state(Some(Agent::Claude), AgentState::Blocked);
    assert!(!app.poll_agent_dir_changes(started + CONFIRM_TIMEOUT + POLL_INTERVAL));
    assert!(app.relaunch_failure_notices.is_empty());
    // Past the watch it still expires.
    assert!(app.poll_agent_dir_changes(started + WATCH_TIMEOUT + POLL_INTERVAL));
    assert!(app.agent_dir_changes.pending.is_empty());
}

#[tokio::test]
async fn already_in_is_told_as_already_there_not_as_a_move() {
    let sandbox = Sandbox::new("already");
    // Claude answers `Already in`, late: the toast says so.
    let mut app = test_app();
    let log_dir = sandbox.root.join("coordinator");
    std::fs::create_dir_all(&log_dir).unwrap();
    app.agents_model.dir = Some(log_dir.clone());
    let _rx = live_agent(&mut app, Agent::Claude, &sandbox.old());
    let terminal_id = root_terminal_id(&app);
    let started = Instant::now();
    change_dir(&mut app, &sandbox.new_dir());
    assert!(app.poll_agent_dir_changes(started + CONFIRM_TIMEOUT + POLL_INTERVAL));
    assert!(
        app.relaunch_failure_notices.pop().is_some(),
        "told it is late"
    );
    let answer = format!("Already in {}.", sandbox.new_dir().display());
    screen(&app, &real_answer(&sandbox.new_dir(), &answer));
    assert!(app.poll_agent_dir_changes(started + CONFIRM_TIMEOUT + POLL_INTERVAL * 2));
    assert_eq!(app.state.terminals[&terminal_id].cwd, sandbox.new_dir());
    let notice = app.relaunch_failure_notices.pop().expect("a toast");
    assert!(
        notice.title.contains("already in") && !notice.title.contains("moved"),
        "{}",
        notice.title
    );
    let already = format!("already in {}", sandbox.new_dir().display());
    let detail = |log_dir: &Path| {
        crate::agents_model::actions_log::read_tail(log_dir, 10)
            .into_iter()
            .find(|entry| entry.action == "change_dir_result")
            .and_then(|entry| entry.detail)
    };
    assert_eq!(detail(&log_dir).as_deref(), Some(already.as_str()));

    // Asked for the directory its process is already in: done at once,
    // told as already there.
    let mut app = test_app();
    let log_dir = sandbox.root.join("coordinator-2");
    std::fs::create_dir_all(&log_dir).unwrap();
    app.agents_model.dir = Some(log_dir.clone());
    let _rx = live_agent(&mut app, Agent::Claude, &sandbox.new_dir());
    let terminal_id = root_terminal_id(&app);
    app.agent_dir_changes
        .test_cwds
        .insert(terminal_id.clone(), (Some(sandbox.new_dir()), None));
    change_dir(&mut app, &sandbox.new_dir());
    assert!(app.poll_agent_dir_changes(Instant::now() + POLL_INTERVAL));
    assert!(app.agent_dir_changes.pending.is_empty());
    assert_eq!(detail(&log_dir).as_deref(), Some(already.as_str()));

    // Its recorded directory is the destination but its process does not
    // follow `/cd` (a move by hand elsewhere herdr did not see): Claude's
    // own `Moved to` is a move.
    let mut app = test_app();
    let log_dir = sandbox.root.join("coordinator-4");
    std::fs::create_dir_all(&log_dir).unwrap();
    app.agents_model.dir = Some(log_dir.clone());
    let _rx = live_agent(&mut app, Agent::Claude, &sandbox.old());
    let terminal_id = root_terminal_id(&app);
    app.state
        .terminals
        .get_mut(&terminal_id)
        .unwrap()
        .set_agent_dir(Some(sandbox.new_dir()), false);
    change_dir(&mut app, &sandbox.new_dir());
    screen(&app, &moved(&sandbox.new_dir()));
    assert!(app.poll_agent_dir_changes(Instant::now() + POLL_INTERVAL));
    assert_eq!(
        detail(&log_dir),
        Some(sandbox.new_dir().display().to_string())
    );

    // A real move still reads as one.
    let mut app = test_app();
    let log_dir = sandbox.root.join("coordinator-3");
    std::fs::create_dir_all(&log_dir).unwrap();
    app.agents_model.dir = Some(log_dir.clone());
    let _rx = live_agent(&mut app, Agent::Claude, &sandbox.old());
    change_dir(&mut app, &sandbox.new_dir());
    screen(&app, &moved(&sandbox.new_dir()));
    assert!(app.poll_agent_dir_changes(Instant::now() + POLL_INTERVAL));
    assert_eq!(
        detail(&log_dir),
        Some(sandbox.new_dir().display().to_string())
    );
}

#[tokio::test]
async fn the_api_reports_a_moved_agents_directory_while_its_shell_stays() {
    let sandbox = Sandbox::new("reported");
    let mut app = test_app();
    let _rx = live_agent(&mut app, Agent::Claude, &sandbox.old());
    let terminal_id = root_terminal_id(&app);
    // The shell the agent runs in reported the old directory (OSC 7).
    app.terminal_runtimes
        .get(&terminal_id)
        .unwrap()
        .test_set_reported_cwd(sandbox.old());
    let pane_id = public(&app, 0, 0);
    let reported = |app: &mut App| {
        let pane = call(
            app,
            Method::PaneGet(crate::api::schema::PaneTarget {
                pane_id: pane_id.clone(),
            }),
        );
        let agent = call(
            app,
            Method::AgentGet(crate::api::schema::AgentTarget {
                target: "reviewer".into(),
            }),
        );
        let list = call(
            app,
            Method::PaneList(crate::api::schema::PaneListParams { workspace_id: None }),
        );
        (
            pane["result"]["pane"]["cwd"].as_str().map(str::to_string),
            agent["result"]["agent"]["cwd"].as_str().map(str::to_string),
            list["result"]["panes"][0]["cwd"]
                .as_str()
                .map(str::to_string),
        )
    };
    let old = Some(sandbox.old().display().to_string());
    assert_eq!(reported(&mut app), (old.clone(), old.clone(), old.clone()));

    change_dir(&mut app, &sandbox.new_dir());
    screen(&app, &moved(&sandbox.new_dir()));
    assert!(app.poll_agent_dir_changes(Instant::now() + POLL_INTERVAL));
    let new = Some(sandbox.new_dir().display().to_string());
    assert_eq!(reported(&mut app), (new.clone(), new.clone(), new));
    // Shells started from the pane still follow the shell, which stayed.
    let root = app.state.workspaces[0].tabs[0].root_pane;
    assert_eq!(
        app.state.workspaces[0].tabs[0].cwd_for_pane(
            root,
            &app.state.terminals,
            &app.terminal_runtimes
        ),
        Some(sandbox.old())
    );
}

#[tokio::test]
async fn final_outcomes_are_written_to_the_actions_log() {
    let sandbox = Sandbox::new("actions");
    let mut app = test_app();
    let log_dir = sandbox.root.join("coordinator");
    std::fs::create_dir_all(&log_dir).unwrap();
    app.agents_model.dir = Some(log_dir.clone());
    let _rx = live_agent(&mut app, Agent::Claude, &sandbox.old());
    change_dir(&mut app, &sandbox.new_dir());
    screen(
        &app,
        &echo_and_answer(&sandbox.new_dir(), "Staying in ~/old"),
    );
    app.poll_agent_dir_changes(Instant::now() + POLL_INTERVAL);
    // The retry: the earlier refusal is still on screen and is not its
    // answer.
    let started = Instant::now();
    change_dir(&mut app, &sandbox.new_dir());
    app.poll_agent_dir_changes(started + POLL_INTERVAL);
    assert_eq!(app.agent_dir_changes.pending.len(), 1, "still waiting");
    app.poll_agent_dir_changes(started + WATCH_TIMEOUT + POLL_INTERVAL);
    change_dir(&mut app, &sandbox.new_dir());
    screen(&app, &moved(&sandbox.new_dir()));
    app.poll_agent_dir_changes(Instant::now() + POLL_INTERVAL);
    let log = crate::agents_model::actions_log::read_tail(&log_dir, 20);
    let results: Vec<(AgentsActionOutcome, Option<String>)> = log
        .iter()
        .filter(|entry| entry.action == "change_dir_result")
        .map(|entry| (entry.outcome, entry.code.clone()))
        .collect();
    assert_eq!(
        results,
        // Newest first.
        [
            (AgentsActionOutcome::Ok, None),
            (AgentsActionOutcome::Failed, Some("expired".to_string())),
            (AgentsActionOutcome::Failed, Some("refused".to_string())),
        ]
    );
}

#[tokio::test]
async fn the_agent_directory_survives_clear_and_goes_with_an_unparked_exit() {
    let sandbox = Sandbox::new("lifetime");
    let mut app = test_app();
    let _rx = live_agent(&mut app, Agent::Claude, &sandbox.old());
    let terminal_id = root_terminal_id(&app);
    change_dir(&mut app, &sandbox.new_dir());
    screen(&app, &moved(&sandbox.new_dir()));
    assert!(app.poll_agent_dir_changes(Instant::now() + POLL_INTERVAL));
    // `/clear`: a new session id from the same agent.
    let cleared = "2c7f0000-0000-4000-8000-000000000002";
    let terminal = app.state.terminals.get_mut(&terminal_id).unwrap();
    terminal.set_agent_session_ref_for_session_start(
        "herdr:claude".into(),
        "claude".into(),
        crate::agent_resume::AgentSessionRef::id(cleared),
        Some(2),
        Some("clear".into()),
    );
    assert_eq!(
        terminal
            .persistable_agent_session()
            .map(|session| session.session_ref.value),
        Some(cleared.to_string()),
        "the session changed"
    );
    assert_eq!(terminal.agent_dir(), Some(sandbox.new_dir().as_path()));
    // The agent exits without being parked: its directory goes with it.
    exit_observed(&mut app);
    assert_eq!(app.state.terminals[&terminal_id].agent_dir(), None);
}

#[tokio::test]
async fn an_agent_gone_before_the_answer_cancels_the_change() {
    let sandbox = Sandbox::new("gone");
    let mut app = test_app();
    let _rx = live_agent(&mut app, Agent::Claude, &sandbox.old());
    let terminal_id = root_terminal_id(&app);
    change_dir(&mut app, &sandbox.new_dir());
    // The agent exits; its screen (and a stale process reading) still say
    // it moved: neither is trusted.
    exit_observed(&mut app);
    screen(&app, &moved(&sandbox.new_dir()));
    app.agent_dir_changes
        .test_cwds
        .insert(terminal_id.clone(), (Some(sandbox.new_dir()), None));
    assert!(app.poll_agent_dir_changes(Instant::now() + POLL_INTERVAL));
    assert!(app.agent_dir_changes.pending.is_empty(), "cancelled");
    let terminal = &app.state.terminals[&terminal_id];
    assert_eq!(terminal.agent_dir(), None);
    assert_eq!(terminal.cwd, sandbox.old());
    let notice = app.relaunch_failure_notices.pop().expect("a toast");
    assert!(
        notice.title.contains("the agent is gone"),
        "{}",
        notice.title
    );
}

#[tokio::test]
async fn a_cd_back_home_by_hand_is_trusted_only_when_claude_follows_cd() {
    let sandbox = Sandbox::new("home-again");
    let (a, b) = (sandbox.old(), sandbox.new_dir());
    let mut app = test_app();
    let _rx = live_agent(&mut app, Agent::Claude, &a);
    let terminal_id = root_terminal_id(&app);
    // herdr moves A -> B; Claude's process is seen in B.
    change_dir(&mut app, &b);
    app.agent_dir_changes
        .test_cwds
        .insert(terminal_id.clone(), (Some(b.clone()), Some(a.clone())));
    assert!(app.poll_agent_dir_changes(Instant::now() + POLL_INTERVAL));
    let terminal = &app.state.terminals[&terminal_id];
    assert_eq!(terminal.agent_dir(), Some(b.as_path()));
    assert!(terminal.agent_dir_follows_process());
    // The user types `/cd <A>` by hand; then a suspend.
    app.agent_dir_changes
        .test_cwds
        .insert(terminal_id.clone(), (Some(a.clone()), Some(a.clone())));
    let revision = app.state.terminals[&terminal_id].revision;
    let suspended = call(
        &mut app,
        Method::AgentSuspend(crate::api::schema::AgentSuspendParams {
            target: "reviewer".into(),
        }),
    );
    assert_eq!(
        suspended["result"]["type"], "agent_suspended",
        "{suspended}"
    );
    let terminal = &app.state.terminals[&terminal_id];
    assert_eq!(
        terminal.agent_dir(),
        None,
        "back home: the move no longer holds"
    );
    assert_eq!(terminal.cwd, a);
    assert!(terminal.revision > revision);
    // The relaunch types into the kept shell in A: nothing is relocated.
    exit_observed(&mut app);
    let activated = call(
        &mut app,
        Method::AgentActivate(crate::api::schema::AgentActivateParams {
            target: "reviewer".into(),
        }),
    );
    assert_eq!(
        activated["result"]["type"], "agent_activated",
        "{activated}"
    );
    assert!(
        app.terminal_release.owed_exits.is_empty(),
        "the shell stays"
    );
    assert_eq!(app.state.terminals[&terminal_id].cwd, a);

    // Unknown whether the process follows `/cd`: its directory equal to the
    // shell's says nothing, the move is kept.
    let mut app = test_app();
    let _rx = live_agent(&mut app, Agent::Claude, &a);
    let terminal_id = root_terminal_id(&app);
    app.state
        .terminals
        .get_mut(&terminal_id)
        .unwrap()
        .set_agent_dir(Some(b.clone()), false);
    app.agent_dir_changes
        .test_cwds
        .insert(terminal_id.clone(), (Some(a.clone()), Some(a.clone())));
    call(
        &mut app,
        Method::AgentSuspend(crate::api::schema::AgentSuspendParams {
            target: "reviewer".into(),
        }),
    );
    assert_eq!(
        app.state.terminals[&terminal_id].agent_dir(),
        Some(b.as_path())
    );
}

#[tokio::test]
async fn a_cd_by_hand_elsewhere_is_picked_up_at_suspend() {
    let sandbox = Sandbox::new("by-hand");
    let mut app = test_app();
    let _rx = live_agent(&mut app, Agent::Claude, &sandbox.old());
    let terminal_id = root_terminal_id(&app);
    app.agent_dir_changes.test_cwds.insert(
        terminal_id.clone(),
        (Some(sandbox.new_dir()), Some(sandbox.old())),
    );
    let revision = app.state.terminals[&terminal_id].revision;
    call(
        &mut app,
        Method::AgentSuspend(crate::api::schema::AgentSuspendParams {
            target: "reviewer".into(),
        }),
    );
    let terminal = &app.state.terminals[&terminal_id];
    assert_eq!(terminal.agent_dir(), Some(sandbox.new_dir().as_path()));
    assert_eq!(terminal.cwd, sandbox.new_dir());
    assert!(
        terminal.revision > revision,
        "clients see the new directory"
    );
}

// Spawns /bin/sh.
#[cfg(unix)]
#[tokio::test]
async fn a_moved_agent_relaunches_in_its_new_directory_and_persists_it() {
    let sandbox = Sandbox::new("relaunch");
    let mut app = test_app();
    let mut rx = live_agent(&mut app, Agent::Claude, &sandbox.old());
    let terminal_id = root_terminal_id(&app);
    change_dir(&mut app, &sandbox.new_dir());
    let _ = typed(&mut rx).await;
    screen(&app, &moved(&sandbox.new_dir()));
    assert!(app.poll_agent_dir_changes(Instant::now() + POLL_INTERVAL));

    // The snapshot records the agent's directory, not the shell's.
    let snapshot = crate::persist::capture(
        &app.state.workspaces,
        &app.state.terminals,
        &app.terminal_runtimes,
        Some(0),
        0,
    );
    let pane = snapshot.workspaces[0].tabs[0]
        .panes
        .values()
        .next()
        .unwrap();
    assert_eq!(pane.cwd, sandbox.new_dir());
    assert_eq!(pane.agent_dir.as_ref(), Some(&sandbox.new_dir()));

    // Suspend, then activate (the session chain is followed first): the
    // kept test shell is replaced by one in the new directory.
    let suspended = call(
        &mut app,
        Method::AgentSuspend(crate::api::schema::AgentSuspendParams {
            target: "reviewer".into(),
        }),
    );
    assert_eq!(
        suspended["result"]["type"], "agent_suspended",
        "{suspended}"
    );
    exit_observed(&mut app);
    assert_eq!(
        app.state.terminals[&terminal_id].agent_dir(),
        Some(sandbox.new_dir().as_path()),
        "a parked agent keeps it"
    );
    app.coordinator.assume_shell_starting = true;
    let activated = call(
        &mut app,
        Method::AgentActivate(crate::api::schema::AgentActivateParams {
            target: "reviewer".into(),
        }),
    );
    assert_eq!(
        activated["result"]["type"], "agent_activated",
        "{activated}"
    );
    assert_eq!(app.state.terminals[&terminal_id].cwd, sandbox.new_dir());
    assert!(
        app.terminal_release.owed_exits.values().sum::<u32>() >= 1,
        "the old shell went"
    );
    let runtime = app
        .terminal_runtimes
        .get(&terminal_id)
        .expect("a new shell");
    assert!(runtime.child_pid().is_some());
    let typed = &app.agents_model.launches.typed;
    assert_eq!(typed.len(), 1);
    assert!(String::from_utf8_lossy(&typed[0].bytes).contains(SESSION));
    for (_, runtime) in app.terminal_runtimes.drain() {
        runtime.shutdown();
    }
}

#[tokio::test]
async fn a_kept_shell_is_never_given_up_for_a_directory_that_is_gone() {
    let sandbox = Sandbox::new("relocate-missing");
    let mut app = test_app();
    let terminal_id = root_terminal_id(&app);
    let terminal = app.state.terminals.get_mut(&terminal_id).unwrap();
    terminal.cwd = sandbox.old();
    terminal.restore_suspended_agent("claude".into(), Some("reviewer".into()), claude_session());
    terminal.set_agent_dir(Some(sandbox.root.join("gone")), false);
    let (runtime, _rx) = crate::terminal::TerminalRuntime::test_with_channel(80, 24);
    app.terminal_runtimes.insert(terminal_id.clone(), runtime);
    let target = app
        .terminal_targets()
        .into_iter()
        .find(|target| target.terminal_id == terminal_id.to_string())
        .unwrap();
    app.relocate_kept_shell_for_agent_dir(&terminal_id, &target);
    assert!(
        app.terminal_runtimes.get(&terminal_id).is_some(),
        "the shell stays"
    );
    assert!(app.terminal_release.owed_exits.is_empty());
}

// ----- the agents' policy -------------------------------------------------

fn ask_as(app: &mut App, caller: &str, target: &str, cwd: &Path) -> serde_json::Value {
    call(
        app,
        Method::AgentChangeDir(AgentChangeDirParams {
            target: target.into(),
            cwd: cwd.display().to_string(),
            caller_pane: Some(caller.into()),
        }),
    )
}

#[tokio::test]
async fn an_agent_changes_a_teammates_directory_and_nothing_outside_its_team() {
    let sandbox = Sandbox::new("policy");
    let mut app = model_app();
    let lead = public(&app, 1, 0);
    let fixer = pane(&app, 1, 1);
    let fixer_tab = app.public_tab_id(1, 1).unwrap();
    let outsider = public(&app, 2, 0);
    let mut rx = crate::app::agents_model::tests::host_suspendable(&mut app, fixer, "fixer");
    let result = ask_as(&mut app, &outsider, &fixer_tab, &sandbox.new_dir());
    assert_eq!(code(&result), "outside_team", "{result}");
    assert!(rx.try_recv().is_err(), "nothing typed");
    let log_dir = sandbox.root.join("coordinator");
    std::fs::create_dir_all(&log_dir).unwrap();
    app.agents_model.dir = Some(log_dir.clone());
    let result = ask_as(&mut app, &lead, &fixer_tab, &sandbox.new_dir());
    assert_eq!(
        result["result"]["type"], "agent_change_dir_accepted",
        "{result}"
    );
    let id = terminal_mut(&mut app, fixer).id.clone();
    assert!(app.agent_dir_changes.pending.contains_key(&id));
    // The outcome is the asking agent's.
    app.agent_dir_changes
        .test_cwds
        .insert(id.clone(), (Some(sandbox.new_dir()), None));
    assert!(app.poll_agent_dir_changes(Instant::now() + POLL_INTERVAL));
    let log = crate::agents_model::actions_log::read_tail(&log_dir, 10);
    let result = log
        .iter()
        .find(|entry| entry.action == "change_dir_result")
        .expect("the outcome is logged");
    assert_eq!(result.outcome, AgentsActionOutcome::Ok);
    assert_eq!(result.actor_pane.as_deref(), Some(lead.as_str()));
}

#[tokio::test]
async fn a_refused_change_spends_no_soft_edit() {
    let sandbox = Sandbox::new("soft-edit");
    let mut app = model_app();
    let lead = public(&app, 1, 0);
    let fixer = pane(&app, 1, 1);
    let fixer_tab = app.public_tab_id(1, 1).unwrap();
    let _rx = crate::app::agents_model::tests::host_suspendable(&mut app, fixer, "fixer");
    let missing = sandbox.root.join("missing");
    for _ in 0..crate::agents_model::limits::SOFT_EDITS_PER_HOUR + 1 {
        let result = ask_as(&mut app, &lead, &fixer_tab, &missing);
        assert_eq!(code(&result), change_dir_error::CWD_INVALID, "{result}");
    }
    let result = ask_as(&mut app, &lead, &fixer_tab, &sandbox.new_dir());
    assert_eq!(
        result["result"]["type"], "agent_change_dir_accepted",
        "the budget is untouched: {result}"
    );
}
