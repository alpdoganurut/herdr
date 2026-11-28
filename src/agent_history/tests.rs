//! Synthetic transcripts only: the line shapes follow the formats described
//! in the module docs; no real conversation text.

use std::io::Cursor;

use serde_json::json;

use super::*;

const T0: &str = "2026-11-28T10:00:00.000Z";
const T0_MS: u64 = 1_795_860_000_000;

fn ts(minute: u32) -> String {
    format!("2026-11-28T10:{minute:02}:00.000Z")
}

fn claude_user(text: &str, minute: u32) -> String {
    json!({
        "type": "user", "uuid": format!("u{minute}"), "isSidechain": false,
        "timestamp": ts(minute),
        "message": { "role": "user", "content": text },
    })
    .to_string()
}

fn claude_text(id: &str, text: &str, minute: u32) -> String {
    json!({
        "type": "assistant", "isSidechain": false, "timestamp": ts(minute),
        "message": { "id": id, "model": "claude-test", "role": "assistant",
            "content": [{ "type": "text", "text": text }] },
    })
    .to_string()
}

fn claude_tool_use(id: &str, call: &str, name: &str, input: serde_json::Value) -> String {
    json!({
        "type": "assistant", "isSidechain": false, "timestamp": ts(1),
        "message": { "id": id, "model": "claude-test", "role": "assistant",
            "content": [{ "type": "tool_use", "id": call, "name": name, "input": input }] },
    })
    .to_string()
}

fn claude_result(call: &str, content: &str, is_error: bool) -> String {
    json!({
        "type": "user", "isSidechain": false, "timestamp": ts(2),
        "message": { "role": "user", "content": [
            { "type": "tool_result", "tool_use_id": call, "content": content, "is_error": is_error }
        ] },
        "toolUseResult": { "stdout": content },
    })
    .to_string()
}

fn read(agent: ContextAgent, lines: &[String], limit: usize, chunk: u64) -> HistoryRead {
    let text = lines.join("\n") + "\n";
    let len = text.len() as u64;
    read_history_from(
        &mut Cursor::new(text.into_bytes()),
        len,
        agent,
        limit,
        chunk,
        MAX_READ_BYTES,
    )
    .unwrap()
}

#[test]
fn claude_turns_group_text_and_tool_calls() {
    let lines = vec![
        json!({"type": "permission-mode", "permissionMode": "default"}).to_string(),
        claude_user("first question", 0),
        json!({"type": "assistant", "isSidechain": false, "timestamp": ts(1),
            "message": {"id": "m1", "model": "claude-test", "content": [
                {"type": "thinking", "thinking": "hidden"}]}})
        .to_string(),
        claude_text("m1", "first answer", 1),
        claude_tool_use("m1", "c1", "Read", json!({"file_path": "src/a.rs"})),
        claude_tool_use(
            "m1",
            "c2",
            "Bash",
            json!({"command": "cargo test -p x\n--more", "description": "run"}),
        ),
        claude_result("c1", "file body", false),
        claude_result("c2", "running\ntest result: ok. 12 passed; 0 failed", false),
        json!({"type": "system", "subtype": "turn_duration", "timestamp": ts(2)}).to_string(),
        claude_text("m2", "done now", 3),
        claude_text("m2", "second paragraph", 3),
        claude_user("second question", 4),
    ];
    let history = read(ContextAgent::Claude, &lines, 30, CHUNK_BYTES);
    assert!(!history.more_before);
    let entries = history.entries;
    assert_eq!(entries.len(), 4, "{entries:#?}");
    assert_eq!(entries[0].role, AgentHistoryRole::User);
    assert_eq!(entries[0].text, "first question");
    assert_eq!(entries[0].at_unix_ms, Some(T0_MS));
    assert_eq!(entries[1].role, AgentHistoryRole::Assistant);
    assert_eq!(entries[1].text, "first answer");
    assert_eq!(entries[1].tools.len(), 2);
    assert_eq!(tool_line(&entries[1].tools[0]), "⚙ Read  src/a.rs");
    assert_eq!(
        tool_line(&entries[1].tools[1]),
        "⚙ Bash  cargo test -p x…  ✓ 12 passed"
    );
    assert_eq!(entries[2].text, "done now\n\nsecond paragraph");
    assert!(entries[2].tools.is_empty());
    assert_eq!(entries[3].text, "second question");
}

#[test]
fn claude_skips_meta_sidechain_harness_and_synthetic_lines() {
    let meta = json!({"type": "user", "isMeta": true, "timestamp": T0,
        "message": {"role": "user", "content": "skill body"}})
    .to_string();
    let sidechain = json!({"type": "user", "isSidechain": true, "timestamp": T0,
        "message": {"role": "user", "content": "subagent prompt"}})
    .to_string();
    let compact = json!({"type": "user", "isCompactSummary": true, "timestamp": T0,
        "message": {"role": "user", "content": "summary of the conversation"}})
    .to_string();
    let synthetic = json!({"type": "assistant", "timestamp": T0,
        "message": {"model": "<synthetic>", "content": [{"type": "text", "text": "No response requested."}]}})
    .to_string();
    let api_error = json!({"type": "assistant", "isApiErrorMessage": true, "timestamp": T0,
        "message": {"model": "claude-test", "content": [{"type": "text", "text": "API Error"}]}})
    .to_string();
    let lines = vec![
        meta,
        sidechain,
        compact,
        claude_user("<task-notification>\n<status>done</status>\n</task-notification>", 0),
        claude_user("<system-reminder>x</system-reminder>", 0),
        claude_user("<bash-stdout>ok</bash-stdout><bash-stderr></bash-stderr>", 0),
        claude_user(
            "<command-message>leap:plan</command-message>\n<command-name>/leap:plan</command-name>\n<command-args>do it</command-args>",
            0,
        ),
        synthetic,
        api_error,
        claude_user("<b>bold</b> is fine inside a sentence", 0),
        claude_user("<pasted_content>a paste</pasted_content>", 0),
        claude_user("red \u{1b}[31mtext\u{7}\r\tdone", 0),
    ];
    let entries = read(ContextAgent::Claude, &lines, 30, CHUNK_BYTES).entries;
    let texts: Vec<&str> = entries.iter().map(|entry| entry.text.as_str()).collect();
    assert_eq!(
        texts,
        [
            "/leap:plan do it",
            "<b>bold</b> is fine inside a sentence",
            "<pasted_content>a paste</pasted_content>",
            "red [31mtext done",
        ]
    );
}

#[test]
fn claude_edits_count_lines_from_the_patch_or_the_strings() {
    let edit = claude_tool_use(
        "m1",
        "e1",
        "Edit",
        json!({"file_path": "src/b.rs", "old_string": "a\nb", "new_string": "a\nb\nc"}),
    );
    let patched =
        json!({"type": "user", "timestamp": ts(2), "message": {"role": "user", "content": [
        {"type": "tool_result", "tool_use_id": "e1", "content": "updated"}]},
        "toolUseResult": {"structuredPatch": [{"lines": [" a", "-b", "+b2", "+c"]}]}})
        .to_string();
    let write = claude_tool_use(
        "m1",
        "w1",
        "Write",
        json!({"file_path": "src/c.rs", "content": "1\n2\n3\n"}),
    );
    let failed = claude_tool_use("m1", "x1", "Bash", json!({"command": "false"}));
    let lines = vec![
        claude_user("go", 0),
        edit,
        patched,
        write,
        failed,
        claude_result("x1", "boom", true),
    ];
    let entries = read(ContextAgent::Claude, &lines, 30, CHUNK_BYTES).entries;
    let tools = &entries[1].tools;
    assert_eq!(tool_line(&tools[0]), "✎ Edit  src/b.rs  +2 −1");
    assert_eq!(tool_line(&tools[1]), "✎ Write  src/c.rs  +3");
    assert_eq!(tool_line(&tools[2]), "⚙ Bash  false  ✗ error");
    assert_eq!(tools[2].failed, Some(true));
}

fn codex(kind: &str, payload: serde_json::Value, minute: u32) -> String {
    json!({"timestamp": ts(minute), "type": kind, "payload": payload}).to_string()
}

#[test]
fn codex_rollouts_read_messages_and_tool_calls() {
    let exec =
        "text(await tools.exec_command({cmd: \"cargo build -p herdr\", yield_time_ms: 1000}))";
    let lines = vec![
        codex("session_meta", json!({"id": "t1", "cwd": "/tmp"}), 0),
        codex(
            "response_item",
            json!({"type": "message", "role": "developer",
                "content": [{"type": "input_text", "text": "rules"}]}),
            0,
        ),
        codex(
            "response_item",
            json!({"type": "message", "role": "user",
                "content": [{"type": "input_text", "text": "<environment_context>\n<cwd>/tmp</cwd>\n</environment_context>"}]}),
            0,
        ),
        codex(
            "response_item",
            json!({"type": "message", "role": "user",
                "content": [{"type": "input_text", "text": "bump the pin"}]}),
            1,
        ),
        codex(
            "event_msg",
            json!({"type": "user_message", "message": "bump the pin"}),
            1,
        ),
        codex(
            "response_item",
            json!({"type": "reasoning", "summary": [], "encrypted_content": "x"}),
            2,
        ),
        codex(
            "response_item",
            json!({"type": "message", "role": "assistant",
                "content": [{"type": "output_text", "text": "Bumping, then building."}]}),
            2,
        ),
        codex(
            "response_item",
            json!({"type": "custom_tool_call", "name": "exec", "call_id": "k1", "input": exec}),
            2,
        ),
        codex(
            "response_item",
            json!({"type": "custom_tool_call_output", "call_id": "k1",
                "output": [{"type": "input_text", "text": "Script failed\nWall time 0.1 seconds\nOutput:\n {\"chunk_id\":\"a1\",\"wall_time_seconds\":0.1,\"exit_code\":101,\"original_token_count\":3,\"output\":\"error\"}"}]}),
            2,
        ),
        codex(
            "response_item",
            json!({"type": "custom_tool_call", "name": "apply_patch", "call_id": "k2",
                "input": "*** Begin Patch\n*** Update File: src/ui/render.rs\n@@\n-old\n+new\n+more\n*** End Patch"}),
            3,
        ),
        codex(
            "response_item",
            json!({"type": "function_call", "name": "shell", "call_id": "k3",
                "arguments": "{\"command\":[\"bash\",\"-lc\",\"cargo test\"]}"}),
            3,
        ),
        codex(
            "response_item",
            json!({"type": "function_call_output", "call_id": "k3",
                "output": "{\"output\":\"test result: ok. 418 passed\",\"metadata\":{\"exit_code\":0}}"}),
            3,
        ),
        codex("event_msg", json!({"type": "token_count", "info": null}), 3),
        codex(
            "response_item",
            json!({"type": "message", "role": "assistant",
                "content": [{"type": "output_text", "text": "Built and tested."}]}),
            4,
        ),
    ];
    let entries = read(ContextAgent::Codex, &lines, 30, CHUNK_BYTES).entries;
    assert_eq!(entries.len(), 3, "{entries:#?}");
    assert_eq!(entries[0].role, AgentHistoryRole::User);
    assert_eq!(entries[0].text, "bump the pin");
    assert_eq!(entries[1].text, "Bumping, then building.");
    let lines: Vec<String> = entries[1].tools.iter().map(tool_line).collect();
    assert_eq!(
        lines,
        [
            "⚙ exec_command  cargo build -p herdr  ✗ exit 101",
            "✎ apply_patch  src/ui/render.rs  +2 −1",
            "⚙ shell  cargo test  ✓ 418 passed",
        ]
    );
    assert_eq!(entries[2].text, "Built and tested.");
}

/// Twenty user/assistant pairs, each assistant reply with a tool call.
fn long_claude_transcript() -> Vec<String> {
    let mut lines = Vec::new();
    for turn in 0..20u32 {
        lines.push(claude_user(&format!("question {turn}"), turn % 60));
        lines.push(claude_text(
            &format!("m{turn}"),
            &format!("answer {turn}"),
            turn % 60,
        ));
        lines.push(claude_tool_use(
            &format!("m{turn}"),
            &format!("c{turn}"),
            "Read",
            json!({"file_path": format!("f{turn}.rs")}),
        ));
        lines.push(json!({"type": "api-request-blob", "blob": "x".repeat(97)}).to_string());
    }
    lines
}

#[test]
fn fork_smoke_tail_reads_across_chunk_boundaries_match_a_whole_read() {
    let lines = long_claude_transcript();
    let whole = read(ContextAgent::Claude, &lines, 1_000, CHUNK_BYTES);
    assert_eq!(whole.entries.len(), 40);
    assert!(!whole.more_before);
    for chunk in [1, 7, 37, 200, 1_000] {
        let tail = read(ContextAgent::Claude, &lines, 5, chunk);
        assert!(tail.more_before, "chunk {chunk}");
        assert_eq!(tail.entries, whole.entries[35..], "chunk {chunk}");
        let all = read(ContextAgent::Claude, &lines, 1_000, chunk);
        assert_eq!(all, whole, "chunk {chunk}");
    }
}

#[test]
fn an_over_long_line_is_skipped_across_many_chunks() {
    let huge = json!({"type": "user", "timestamp": T0,
        "message": {"role": "user", "content": "y".repeat(MAX_LINE_BYTES + 10)}})
    .to_string();
    let lines = vec![claude_user("before", 0), huge, claude_user("after", 1)];
    // A chunk a quarter of the cap: the line spans five or more chunks.
    let history = read(
        ContextAgent::Claude,
        &lines,
        30,
        (MAX_LINE_BYTES / 4) as u64,
    );
    let texts: Vec<&str> = history
        .entries
        .iter()
        .map(|entry| entry.text.as_str())
        .collect();
    assert_eq!(texts, ["before", "after"]);
}

#[test]
fn the_byte_cap_stops_the_read_and_says_so() {
    let lines = long_claude_transcript();
    let text = lines.join("\n") + "\n";
    let len = text.len() as u64;
    let history = read_history_from(
        &mut Cursor::new(text.into_bytes()),
        len,
        ContextAgent::Claude,
        1_000,
        64,
        1_500,
    )
    .unwrap();
    assert!(history.more_before);
    assert!(!history.entries.is_empty());
    assert!(history.entries.len() < 40);
    // Whatever was read is the newest part, complete.
    let whole = read(ContextAgent::Claude, &lines, 1_000, CHUNK_BYTES).entries;
    let first = history.entries.first().unwrap();
    let at = whole.iter().position(|entry| entry == first);
    assert!(at.is_some(), "a partial message slipped in: {first:#?}");
}

#[test]
fn long_texts_are_capped_per_message() {
    let lines = vec![claude_user(&"z".repeat(MAX_TEXT_CHARS + 50), 0)];
    let entries = read(ContextAgent::Claude, &lines, 30, CHUNK_BYTES).entries;
    assert!(entries[0].text_truncated);
    assert_eq!(entries[0].text.chars().count(), MAX_TEXT_CHARS);
}

#[test]
fn a_file_without_a_trailing_newline_keeps_its_last_line() {
    let text = [claude_user("one", 0), claude_user("two", 1)].join("\n");
    let len = text.len() as u64;
    let history = read_history_from(
        &mut Cursor::new(text.into_bytes()),
        len,
        ContextAgent::Claude,
        30,
        5,
        MAX_READ_BYTES,
    )
    .unwrap();
    let texts: Vec<&str> = history
        .entries
        .iter()
        .map(|entry| entry.text.as_str())
        .collect();
    assert_eq!(texts, ["one", "two"]);
}

#[test]
fn read_history_reads_a_file_from_disk() {
    let dir = std::env::temp_dir().join(format!(
        "herdr-agent-history-{}-{}",
        std::process::id(),
        crate::codex_sessions::now_unix_ms()
    ));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("session.jsonl");
    std::fs::write(&path, long_claude_transcript().join("\n") + "\n").unwrap();
    let history = read_history(ContextAgent::Claude, &path, 3).unwrap();
    let _ = std::fs::remove_dir_all(&dir);
    assert!(history.more_before);
    let texts: Vec<&str> = history
        .entries
        .iter()
        .map(|entry| entry.text.as_str())
        .collect();
    assert_eq!(texts, ["answer 18", "question 19", "answer 19"]);
}

#[test]
fn plain_rendering_names_roles_ages_and_tools() {
    let lines = vec![
        claude_user("hello\nthere", 0),
        claude_text("m1", "hi", 1),
        claude_tool_use("m1", "c1", "Read", json!({"file_path": "a.rs"})),
    ];
    let entries = read(ContextAgent::Claude, &lines, 30, CHUNK_BYTES).entries;
    let text = render_plain(&entries, "claude", T0_MS + 3 * 3_600_000, usize::MAX);
    assert_eq!(
        text,
        "user · 3h ago\n  hello\n  there\n\nclaude · 2h 59m ago\n  hi\n  ⚙ Read  a.rs\n"
    );
}

#[test]
fn compact_ages() {
    assert_eq!(compact_age(0), "now");
    assert_eq!(compact_age(45_000), "45s");
    assert_eq!(compact_age(12 * 60_000), "12m");
    assert_eq!(compact_age(2 * 3_600_000 + 40 * 60_000), "2h 40m");
    assert_eq!(compact_age(3 * 86_400_000), "3d");
}

#[test]
fn codex_exec_patches_count_their_lines() {
    let script = "text(await tools.apply_patch(`*** Begin Patch\n*** Update File: src/a.rs\n@@\n-x\n+y\n+z\n*** End Patch`))";
    let lines = vec![codex(
        "response_item",
        json!({"type": "custom_tool_call", "name": "exec", "call_id": "k", "input": script}),
        1,
    )];
    let entries = read(ContextAgent::Codex, &lines, 30, CHUNK_BYTES).entries;
    assert_eq!(
        tool_line(&entries[0].tools[0]),
        "✎ apply_patch  src/a.rs  +2 −1"
    );
}

#[test]
fn tool_details_lose_control_characters() {
    let lines = vec![
        claude_user("go", 0),
        claude_tool_use(
            "m1",
            "c1",
            "Bash",
            json!({"command": "printf '\u{1b}]52;c;x\u{7}'"}),
        ),
    ];
    let entries = read(ContextAgent::Claude, &lines, 30, CHUNK_BYTES).entries;
    let detail = entries[1].tools[0].detail.as_deref().unwrap();
    assert!(!detail.chars().any(char::is_control), "{detail:?}");
}

#[test]
fn the_byte_cap_drops_a_message_that_lost_its_start() {
    let tool = claude_tool_use("m1", "c1", "Read", json!({"file_path": "a.rs"}));
    let lines = [
        claude_user("q1", 0),
        claude_text("m1", "a1", 1),
        tool.clone(),
        claude_user("q2", 2),
        claude_text("m2", "a2", 3),
    ];
    let text = lines.join("\n") + "\n";
    let len = text.len() as u64;
    // Room for the tool line of the first reply and the second turn only.
    let cap = (1 + tool.len() + 1 + lines[3].len() + 1 + lines[4].len() + 1) as u64;
    let history = read_history_from(
        &mut Cursor::new(text.into_bytes()),
        len,
        ContextAgent::Claude,
        30,
        16,
        cap,
    )
    .unwrap();
    assert!(history.more_before);
    let texts: Vec<&str> = history
        .entries
        .iter()
        .map(|entry| entry.text.as_str())
        .collect();
    assert_eq!(
        texts,
        ["q2", "a2"],
        "no tool-only fragment of the first reply"
    );
}

#[test]
fn harness_and_herdr_text_is_not_the_users() {
    let lines = vec![
        claude_user("[Request interrupted by user]", 0),
        claude_user("[herdr+ message m1 from lead — teammate] do the thing", 0),
        claude_user(
            "herdr+ 2 messages: read them with agents_messages id=a,b",
            0,
        ),
        claude_user(
            "herdr+ message m2 from lead: read it with agents_messages id=m2",
            0,
        ),
        claude_user("herdr+ is a fork, right?", 0),
    ];
    let entries = read(ContextAgent::Claude, &lines, 30, CHUNK_BYTES).entries;
    let texts: Vec<&str> = entries.iter().map(|entry| entry.text.as_str()).collect();
    assert_eq!(texts, ["herdr+ is a fork, right?"]);
}

#[test]
fn only_command_tools_read_exit_codes_and_test_counts() {
    let lines = vec![
        claude_user("go", 0),
        claude_tool_use("m1", "r1", "Read", json!({"file_path": "notes.md"})),
        claude_result("r1", "3 failed, 9 passed\nexit code: 2", false),
        claude_tool_use("m1", "g1", "Grep", json!({"pattern": "x"})),
        claude_result("g1", "no matches", true),
    ];
    let entries = read(ContextAgent::Claude, &lines, 30, CHUNK_BYTES).entries;
    let tools = &entries[1].tools;
    assert_eq!(tools[0].failed, None, "a file's text is not a test run");
    assert_eq!(tools[0].result, None);
    assert_eq!(
        tool_line(&tools[1]),
        "⚙ Grep  \"x\"  ✗ error",
        "is_error holds for any tool"
    );
}
