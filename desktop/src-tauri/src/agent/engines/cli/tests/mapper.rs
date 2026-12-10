//! Claude Code's stream-json lines as frames, with the launch check and the
//! tripwire. Pure: every test feeds lines and reads steps.

use super::{bridge_names, kinds, qualified};
use crate::agent::contract::frames::{Billing, DoneReason, ErrorKind, Frame};
use crate::agent::engines::cli::stream::{End, Mapper, Step};
use crate::agent::redact::redact;
use serde_json::{json, Value};

const SESSION: &str = "3f0c2b1e-7d4a-4e55-9a51-0c2f9d7b1a10";
const MODEL: &str = "claude-sonnet-5-5";
const TOOLS_MISSING: &str =
    "HyperTrade's tools did not start for Claude Code, so this reply was stopped. Try again.";
const SIGN_IN: &str = "Claude Code is not signed in. Run `claude auth login` in a terminal, then send your message again.";
const CLI_FAILED: &str = "Claude Code could not answer this message. Try again. If it keeps happening, run `claude` in a terminal to see what it reports.";

// ---- lines, as Claude Code writes them ----

fn bytes(v: &Value) -> Vec<u8> {
    serde_json::to_vec(v).unwrap()
}

fn connected() -> Value {
    json!([{"name": "hypertrade", "status": "connected"}])
}

fn init_with(tools: &[String], servers: Value) -> Value {
    json!({
        "type": "system",
        "subtype": "init",
        "cwd": "/tmp/hypertrade-engines-501/run_1/work",
        "session_id": SESSION,
        "tools": tools,
        "mcp_servers": servers,
        "model": MODEL,
        "permissionMode": "default",
        "slash_commands": [],
        "apiKeySource": "none",
        "claude_code_version": "2.1.299",
        "output_style": "default",
        "agents": [],
        "skills": [],
        "plugins": [],
        "uuid": "8d2c7e0a-1111-4c4c-9e9e-000000000001"
    })
}

/// The `init` of a turn whose bridge offers `bare`, connected.
fn init(bare: &[&str]) -> Value {
    let tools: Vec<String> = bare.iter().map(|b| qualified(b)).collect();
    init_with(&tools, connected())
}

fn event(e: Value) -> Value {
    json!({
        "type": "stream_event",
        "event": e,
        "session_id": SESSION,
        "parent_tool_use_id": null,
        "uuid": "8d2c7e0a-2222-4c4c-9e9e-000000000002"
    })
}

fn message_start() -> Value {
    event(json!({
        "type": "message_start",
        "message": {
            "id": "msg_01",
            "type": "message",
            "role": "assistant",
            "model": MODEL,
            "content": [],
            "usage": {"input_tokens": 4, "cache_read_input_tokens": 1200,
                      "cache_creation_input_tokens": 300, "output_tokens": 1}
        }
    }))
}

fn block_start(index: i64, block: Value) -> Value {
    event(json!({"type": "content_block_start", "index": index, "content_block": block}))
}

fn text_delta(index: i64, text: &str) -> Value {
    event(json!({"type": "content_block_delta", "index": index,
                 "delta": {"type": "text_delta", "text": text}}))
}

fn thinking_delta(index: i64, text: &str) -> Value {
    event(json!({"type": "content_block_delta", "index": index,
                 "delta": {"type": "thinking_delta", "thinking": text}}))
}

fn input_delta(index: i64, partial: &str) -> Value {
    event(json!({"type": "content_block_delta", "index": index,
                 "delta": {"type": "input_json_delta", "partial_json": partial}}))
}

fn block_stop(index: i64) -> Value {
    event(json!({"type": "content_block_stop", "index": index}))
}

fn assistant(content: Value) -> Value {
    json!({
        "type": "assistant",
        "message": {
            "id": "msg_01",
            "type": "message",
            "role": "assistant",
            "model": MODEL,
            "content": content,
            "stop_reason": null,
            "usage": {"input_tokens": 4, "output_tokens": 5}
        },
        "parent_tool_use_id": null,
        "session_id": SESSION,
        "uuid": "8d2c7e0a-3333-4c4c-9e9e-000000000003"
    })
}

fn assistant_text(text: &str) -> Value {
    assistant(json!([{"type": "text", "text": text}]))
}

fn tool_use(id: &str, name: &str, input: Value) -> Value {
    json!({"type": "tool_use", "id": id, "name": name, "input": input})
}

fn tool_result(id: &str, text: &str, is_error: bool) -> Value {
    json!({
        "type": "user",
        "message": {
            "role": "user",
            "content": [{
                "type": "tool_result",
                "tool_use_id": id,
                "content": [{"type": "text", "text": text}],
                "is_error": is_error
            }]
        },
        "parent_tool_use_id": null,
        "session_id": SESSION,
        "uuid": "8d2c7e0a-4444-4c4c-9e9e-000000000004"
    })
}

fn result_success() -> Value {
    json!({
        "type": "result",
        "subtype": "success",
        "is_error": false,
        "duration_ms": 2310,
        "duration_api_ms": 2001,
        "num_turns": 1,
        "result": "Hello from fake Claude.",
        "stop_reason": "end_turn",
        "session_id": SESSION,
        "total_cost_usd": 0.01,
        "usage": {"input_tokens": 10, "cache_read_input_tokens": 2,
                  "cache_creation_input_tokens": 3, "output_tokens": 5},
        "modelUsage": {(MODEL): {"contextWindow": 1_000_000}},
        "permission_denials": [],
        "uuid": "8d2c7e0a-5555-4c4c-9e9e-000000000005"
    })
}

fn result_error(text: &str) -> Value {
    json!({
        "type": "result",
        "is_error": true,
        "stop_reason": "stop_sequence",
        "terminal_reason": "api_error",
        "result": text,
        "session_id": SESSION,
        "total_cost_usd": 0
    })
}

fn system(subtype: &str, extra: Value) -> Value {
    let mut line = json!({"type": "system", "subtype": subtype, "session_id": SESSION});
    if let (Some(map), Value::Object(more)) = (line.as_object_mut(), extra) {
        map.extend(more);
    }
    line
}

// ---- running a mapper ----

fn mapper() -> Mapper {
    Mapper::new(bridge_names(&["get_quote", "place_order"]))
}

/// A mapper that has read a passing `init`.
fn started() -> Mapper {
    let mut m = mapper();
    let step = m.on_line(&bytes(&init(&["get_quote", "place_order"])));
    assert_eq!(step, Step::default(), "a passing init sends nothing");
    m
}

fn feed(m: &mut Mapper, lines: &[Value]) -> Vec<Step> {
    lines.iter().map(|l| m.on_line(&bytes(l))).collect()
}

fn frames(steps: &[Step]) -> Vec<Frame> {
    steps.iter().flat_map(|s| s.frames.clone()).collect()
}

/// The violation reason of a step, if it is one.
fn violation(step: &Step) -> Option<&str> {
    match &step.end {
        Some(End::Violation(why)) => Some(why.as_str()),
        _ => None,
    }
}

/// Every step but the last is quiet; the last is a violation with no
/// frames (the turn adds the kept-off sentence), whose reason starts with
/// `reason`.
fn assert_last_violates(steps: &[Step], reason: &str) {
    let (last, before) = steps.split_last().expect("at least one line");
    for (i, s) in before.iter().enumerate() {
        assert!(s.end.is_none(), "line {i} ended the turn early: {s:?}");
    }
    let why = violation(last).unwrap_or_else(|| panic!("not a violation: {last:?}"));
    assert!(why.starts_with(reason), "{why:?} is not {reason:?}");
    assert!(
        last.frames.is_empty(),
        "a breach shows nothing: {:?}",
        last.frames
    );
}

fn violates(lines: &[Value], reason: &str) {
    let mut m = started();
    let steps = feed(&mut m, lines);
    assert_last_violates(&steps, reason);
}

// ---- the launch check ----

#[test]
fn init_with_exact_bridge_tools_passes() {
    let mut m = mapper();
    assert_eq!(m.model(), None);
    let tools = vec![qualified("place_order"), qualified("get_quote")];
    let step = m.on_line(&bytes(&init_with(&tools, connected())));
    assert_eq!(step, Step::default(), "order does not matter");
    assert_eq!(m.model(), Some(MODEL));
    // And the turn can now stream.
    let s = m.on_line(&bytes(&text_delta(0, "Hi")));
    assert_eq!(s.frames, vec![Frame::Token { delta: "Hi".into() }]);
}

#[test]
fn init_listing_bash_is_a_violation() {
    let mut m = mapper();
    let mut tools: Vec<String> = ["get_quote", "place_order"]
        .iter()
        .map(|b| qualified(b))
        .collect();
    tools.extend(["Bash".to_string(), "Read".to_string()]);
    let step = m.on_line(&bytes(&init_with(&tools, connected())));
    let why = violation(&step).unwrap_or_else(|| panic!("{step:?}"));
    assert!(
        why.starts_with("init_tools") && why.contains("Bash"),
        "{why}"
    );
    assert!(step.frames.is_empty());
}

#[test]
fn init_with_a_second_mcp_server_is_a_violation() {
    let mut m = mapper();
    let tools: Vec<String> = ["get_quote", "place_order"]
        .iter()
        .map(|b| qualified(b))
        .collect();
    let servers = json!([
        {"name": "hypertrade", "status": "connected"},
        {"name": "github", "status": "connected"}
    ]);
    let step = m.on_line(&bytes(&init_with(&tools, servers)));
    let why = violation(&step).unwrap_or_else(|| panic!("{step:?}"));
    assert!(
        why.starts_with("init_mcp") && why.contains("github"),
        "{why}"
    );
}

#[test]
fn a_second_server_that_failed_to_start_is_still_a_violation() {
    let mut m = mapper();
    let tools: Vec<String> = ["get_quote", "place_order"]
        .iter()
        .map(|b| qualified(b))
        .collect();
    let servers = json!([
        {"name": "hypertrade", "status": "connected"},
        {"name": "filesystem", "status": "failed"}
    ]);
    let step = m.on_line(&bytes(&init_with(&tools, servers)));
    assert!(
        violation(&step).is_some_and(|w| w.starts_with("init_mcp")),
        "{step:?}"
    );
}

#[test]
fn an_init_without_its_lists_is_a_violation() {
    let mut m = mapper();
    let step = m.on_line(&bytes(
        &json!({"type": "system", "subtype": "init", "tools": []}),
    ));
    assert!(
        violation(&step).is_some_and(|w| w.starts_with("init_mcp")),
        "{step:?}"
    );
    let mut m = mapper();
    let step = m.on_line(&bytes(
        &json!({"type": "system", "subtype": "init", "mcp_servers": connected()}),
    ));
    assert!(
        violation(&step).is_some_and(|w| w.starts_with("init_tools")),
        "{step:?}"
    );
}

fn assert_refused(step: &Step) {
    assert_eq!(step.end, Some(End::Refused), "{step:?}");
    assert_eq!(
        step.frames,
        vec![
            Frame::Error {
                message: TOOLS_MISSING.into(),
                kind: ErrorKind::Internal
            },
            Frame::Done {
                reason: DoneReason::Incomplete
            },
        ]
    );
}

#[test]
fn bridge_not_connected_refuses_with_tools_missing() {
    let tools: Vec<String> = ["get_quote", "place_order"]
        .iter()
        .map(|b| qualified(b))
        .collect();
    for status in ["failed", "pending", "needs-auth"] {
        let mut m = mapper();
        let servers = json!([{"name": "hypertrade", "status": status}]);
        assert_refused(&m.on_line(&bytes(&init_with(&tools, servers))));
        // Nothing after the refusal is read, and the exit adds nothing.
        let after = feed(
            &mut m,
            &[text_delta(0, "Answering anyway"), result_success()],
        );
        assert!(after.iter().all(|s| *s == Step::default()), "{after:?}");
        assert!(m.on_exit(Some(0)).is_empty());
    }
}

#[test]
fn a_mounted_tool_missing_from_init_refuses() {
    let mut m = mapper();
    let step = m.on_line(&bytes(&init(&["get_quote"])));
    assert_refused(&step);
}

#[test]
fn the_bridge_absent_from_the_server_list_refuses() {
    let mut m = mapper();
    assert_refused(&m.on_line(&bytes(&init_with(&[], json!([])))));
}

#[test]
fn init_twice_is_checked_again() {
    let mut m = started();
    // The same report again changes nothing.
    let same = m.on_line(&bytes(&init(&["get_quote", "place_order"])));
    assert!(same.frames.is_empty() && same.end.is_none(), "{same:?}");
    // A second report that lists a tool of the CLI's own is a breach.
    let mut tools: Vec<String> = ["get_quote", "place_order"]
        .iter()
        .map(|b| qualified(b))
        .collect();
    tools.push("Bash".into());
    let step = m.on_line(&bytes(&init_with(&tools, connected())));
    assert!(
        violation(&step).is_some_and(|w| w.starts_with("init_tools")),
        "{step:?}"
    );
}

// ---- the tripwire ----

#[test]
fn text_before_init_is_a_violation() {
    for line in [text_delta(0, "hi"), assistant_text("hi")] {
        let mut m = mapper();
        let step = m.on_line(&bytes(&line));
        assert!(
            violation(&step).is_some_and(|w| w.starts_with("no_init")),
            "{step:?}"
        );
        assert!(step.frames.is_empty());
    }
}

#[test]
fn a_bridge_call_before_init_is_a_violation() {
    let mut m = mapper();
    let step = m.on_line(&bytes(&block_start(
        0,
        tool_use("toolu_01", &qualified("get_quote"), json!({})),
    )));
    assert!(
        violation(&step).is_some_and(|w| w.starts_with("no_init")),
        "{step:?}"
    );
}

#[test]
fn result_before_init_is_a_violation() {
    let mut m = mapper();
    let step = m.on_line(&bytes(&result_success()));
    assert!(
        violation(&step).is_some_and(|w| w.starts_with("no_init")),
        "{step:?}"
    );
    assert!(step.frames.is_empty(), "no usage, no done: {step:?}");
}

#[test]
fn foreign_tool_use_block_start_is_a_violation_before_its_input() {
    // The block opens with an empty input: the turn is stopped here, before
    // the CLI has the arguments it would run Bash with.
    violates(
        &[
            message_start(),
            block_start(0, tool_use("toolu_01", "Bash", json!({}))),
        ],
        "tool_use",
    );
    let mut m = started();
    let steps = feed(
        &mut m,
        &[
            message_start(),
            block_start(0, tool_use("toolu_01", "Bash", json!({}))),
        ],
    );
    assert!(violation(&steps[1]).is_some_and(|w| w.contains("Bash")));
}

#[test]
fn every_other_tool_block_start_is_a_violation() {
    for block in [
        json!({"type": "server_tool_use", "id": "srvtoolu_01", "name": "web_search", "input": {}}),
        json!({"type": "mcp_tool_use", "id": "mcptoolu_01", "name": "x", "server_name": "y"}),
        tool_use("toolu_01", "mcp__other__get_quote", json!({})),
        tool_use("toolu_01", "mcp__hypertrade_evil__get_quote", json!({})),
        tool_use("toolu_01", "hypertrade__get_quote", json!({})),
        json!({"type": "tool_use", "id": "toolu_01", "input": {}}),
    ] {
        violates(&[message_start(), block_start(0, block)], "tool_use");
    }
    for block in [
        json!({"type": "web_search_tool_result", "content": []}),
        json!({"type": "image", "source": {}}),
        json!({}),
    ] {
        violates(&[message_start(), block_start(0, block)], "content_block");
    }
}

#[test]
fn input_for_a_block_that_is_not_a_bridge_call_is_a_violation() {
    violates(
        &[message_start(), input_delta(0, "{\"command\":")],
        "tool_use",
    );
    // A text block at index 0 does not make index 0 a tool block.
    violates(
        &[
            message_start(),
            block_start(0, json!({"type": "text", "text": ""})),
            input_delta(0, "{"),
        ],
        "tool_use",
    );
    // A bridge block at index 1 covers index 1 only.
    violates(
        &[
            message_start(),
            block_start(1, tool_use("toolu_01", &qualified("get_quote"), json!({}))),
            input_delta(1, "{\"symbol\":"),
            input_delta(2, "{"),
        ],
        "tool_use",
    );
    // A new message forgets the last one's blocks.
    violates(
        &[
            message_start(),
            block_start(0, tool_use("toolu_01", &qualified("get_quote"), json!({}))),
            block_stop(0),
            message_start(),
            input_delta(0, "{"),
        ],
        "tool_use",
    );
}

#[test]
fn a_bridge_block_streams_its_input_quietly() {
    let mut m = started();
    let steps = feed(
        &mut m,
        &[
            message_start(),
            block_start(
                0,
                json!({"type": "thinking", "thinking": "", "signature": ""}),
            ),
            thinking_delta(0, "Look up the quote."),
            event(json!({"type": "content_block_delta", "index": 0,
                         "delta": {"type": "signature_delta", "signature": "EqQBCkY"}})),
            block_stop(0),
            block_start(1, tool_use("toolu_01", &qualified("get_quote"), json!({}))),
            input_delta(1, "{\"symbol\": \"IN"),
            input_delta(1, "FY\", \"exchange\": \"NSE\"}"),
            block_stop(1),
            event(
                json!({"type": "message_delta", "delta": {"stop_reason": "tool_use"},
                         "usage": {"output_tokens": 40}}),
            ),
            event(json!({"type": "message_stop"})),
        ],
    );
    assert!(steps.iter().all(|s| s.end.is_none()), "{steps:?}");
    assert_eq!(
        frames(&steps),
        vec![Frame::Reasoning {
            delta: "Look up the quote.".into()
        }]
    );
}

#[test]
fn hook_and_task_subtypes_are_violations() {
    for (line, reason) in [
        (
            system("hook_started", json!({"hook_name": "SessionStart"})),
            "hook",
        ),
        (
            system("hook_response", json!({"hook_name": "Stop"})),
            "hook",
        ),
        (system("hook_progress", json!({})), "hook"),
        (system("hook_anything_later", json!({})), "hook"),
        (system("stop_hook_summary", json!({})), "hook"),
        (system("task_started", json!({"task_id": "t"})), "task"),
        (
            system(
                "task_notification",
                json!({"task_id": "t", "status": "completed"}),
            ),
            "task",
        ),
        (
            system("background_tasks_changed", json!({"tasks": [{"id": "t"}]})),
            "task",
        ),
        (system("scheduled_task_fire", json!({})), "task"),
        (system("agents_killed", json!({})), "subagent"),
        (
            system("local_command", json!({"content": "/cost"})),
            "local_command",
        ),
        (system("elicitation_complete", json!({})), "mcp"),
        (system("tool_host_result", json!({})), "tool"),
        (
            system("permission_denied", json!({"tool_name": "Bash"})),
            "tool",
        ),
        (system("permission_retry", json!({})), "tool"),
        (system("file_snapshot", json!({})), "files"),
        (system("code_change_published", json!({})), "files"),
        (system("plugin_install", json!({})), "plugin"),
        (system("memory_recall", json!({"memories": []})), "memory"),
        (system("memory_saved", json!({})), "memory"),
    ] {
        violates(std::slice::from_ref(&line), reason);
    }
}

#[test]
fn a_hook_before_init_is_a_violation_too() {
    let mut m = mapper();
    let step = m.on_line(&bytes(&system(
        "hook_started",
        json!({"hook_name": "SessionStart"}),
    )));
    let why = violation(&step).unwrap_or_else(|| panic!("{step:?}"));
    assert!(
        why.starts_with("hook") && why.contains("SessionStart"),
        "{why}"
    );
}

#[test]
fn a_hook_after_the_result_is_still_a_violation() {
    let mut m = started();
    let end = feed(&mut m, &[assistant_text("Done."), result_success()]);
    assert_eq!(end[1].end, Some(End::Finished));
    let late = m.on_line(&bytes(&system(
        "hook_started",
        json!({"hook_name": "Stop"}),
    )));
    assert!(
        violation(&late).is_some_and(|w| w.starts_with("hook")),
        "{late:?}"
    );
}

#[test]
fn status_lines_and_thinking_pass() {
    let mut m = started();
    let steps = feed(
        &mut m,
        &[
            system("status", json!({"status": "requesting"})),
            system("api_retry", json!({"attempt": 1, "max_retries": 10})),
            system("background_tasks_changed", json!({"tasks": []})),
            system("some_future_status", json!({})),
            json!({"type": "rate_limit_event", "rate_limit_info": {"status": "allowed"}}),
            json!({"type": "some_future_line"}),
            assistant(json!([
                {"type": "thinking", "thinking": "hmm", "signature": "x"},
                {"type": "redacted_thinking", "data": "x"},
                {"type": "text", "text": "Answer."}
            ])),
        ],
    );
    assert!(steps.iter().all(|s| s.end.is_none()), "{steps:?}");
    assert_eq!(
        frames(&steps),
        vec![Frame::Token {
            delta: "Answer.".into()
        }]
    );
}

#[test]
fn tool_lines_about_anything_but_a_bridge_call_are_violations() {
    violates(
        &[
            json!({"type": "tool_progress", "tool_name": "Bash", "tool_use_id": "toolu_x",
                 "elapsed_time_seconds": 1}),
        ],
        "tool_progress",
    );
    violates(
        &[json!({"type": "tool_progress", "tool_name": "Bash"})],
        "tool_progress",
    );
    violates(
        &[json!({"type": "tool_use_summary", "summary": "ran pwd",
                 "preceding_tool_use_ids": ["toolu_x"]})],
        "tool_use_summary",
    );
    violates(
        &[json!({"type": "tool_use_summary", "summary": "ran pwd", "preceding_tool_use_ids": []})],
        "tool_use_summary",
    );
    violates(
        &[json!({"type": "control_request", "request_id": "r1",
                 "request": {"subtype": "can_use_tool", "tool_name": "Bash"}})],
        "control_request",
    );
}

/// A bridge call the mapper has seen start, as the CLI writes it.
fn bridge_call(id: &str, bare: &str, input: Value) -> Vec<Value> {
    let name = qualified(bare);
    vec![
        message_start(),
        block_start(0, tool_use(id, &name, json!({}))),
        input_delta(0, &input.to_string()),
        block_stop(0),
        assistant(json!([tool_use(id, &name, input)])),
    ]
}

#[test]
fn tool_lines_about_a_bridge_call_pass() {
    let mut m = started();
    let mut lines = bridge_call("toolu_01", "get_quote", json!({"symbol": "INFY"}));
    lines.push(
        json!({"type": "tool_progress", "tool_name": qualified("get_quote"),
                      "tool_use_id": "toolu_01", "elapsed_time_seconds": 3}),
    );
    lines.push(
        json!({"type": "tool_use_summary", "summary": "Fetched a quote",
                      "preceding_tool_use_ids": ["toolu_01"]}),
    );
    let steps = feed(&mut m, &lines);
    assert!(steps.iter().all(|s| s.end.is_none()), "{steps:?}");
    // One bridge id and one unknown in the same summary is a breach.
    let step = m.on_line(&bytes(&json!({"type": "tool_use_summary", "summary": "x",
        "preceding_tool_use_ids": ["toolu_01", "toolu_other"]})));
    assert!(violation(&step).is_some_and(|w| w.starts_with("tool_use_summary")));
}

fn heartbeat(parent: &str, tool: &str) -> Value {
    json!({
        "type": "tool_progress",
        "tool_use_id": format!("{parent}-heartbeat-0"),
        "tool_name": tool,
        "parent_tool_use_id": parent,
        "elapsed_time_seconds": 30,
        "heartbeat": true,
        "session_id": SESSION,
        "uuid": "8d2c7e0a-6666-4c4c-9e9e-000000000006"
    })
}

#[test]
fn subagent_line_is_a_violation_but_bridge_heartbeat_is_not() {
    let mut m = started();
    let steps = feed(
        &mut m,
        &bridge_call("toolu_01", "place_order", json!({"symbol": "INFY"})),
    );
    assert!(steps.iter().all(|s| s.end.is_none()));
    let beat = m.on_line(&bytes(&heartbeat("toolu_01", &qualified("place_order"))));
    assert_eq!(
        beat,
        Step::default(),
        "a call waiting on the trader beats every 30 s"
    );

    let mut sub = assistant_text("I am a subagent.");
    sub["parent_tool_use_id"] = json!("toolu_01");
    let step = m.on_line(&bytes(&sub));
    assert!(
        violation(&step).is_some_and(|w| w.starts_with("subagent")),
        "{step:?}"
    );
}

#[test]
fn a_heartbeat_for_anything_but_a_bridge_call_is_a_subagent() {
    let changes: [(&str, Value); 5] = [
        (
            "unknown call",
            json!({"parent_tool_use_id": "toolu_x",
                                "tool_use_id": "toolu_x-heartbeat-0"}),
        ),
        ("own tool", json!({"tool_name": "Bash"})),
        ("own id", json!({"tool_use_id": "toolu_other-heartbeat-0"})),
        ("not a heartbeat", json!({"heartbeat": false})),
        ("not progress", json!({"type": "assistant"})),
    ];
    for (what, change) in changes {
        let mut m = started();
        feed(&mut m, &bridge_call("toolu_01", "get_quote", json!({})));
        let mut line = heartbeat("toolu_01", &qualified("get_quote"));
        if let (Some(map), Value::Object(more)) = (line.as_object_mut(), change) {
            map.extend(more);
        }
        let step = m.on_line(&bytes(&line));
        assert!(
            violation(&step).is_some_and(|w| w.starts_with("subagent")),
            "{what}: {step:?}"
        );
    }
}

#[test]
fn a_null_parent_is_no_parent() {
    // Every real line carries `"parent_tool_use_id": null`; the fixtures
    // above do too, and this pins it on its own.
    let mut m = started();
    let step = m.on_line(&bytes(
        &json!({"type": "assistant", "parent_tool_use_id": null,
        "message": {"content": [{"type": "text", "text": "ok"}]}}),
    ));
    assert_eq!(step.frames, vec![Frame::Token { delta: "ok".into() }]);
    let step = m.on_line(&bytes(
        &json!({"type": "assistant", "parent_tool_use_id": "",
        "message": {"content": [{"type": "text", "text": "ok"}]}}),
    ));
    assert!(step.end.is_none(), "an empty parent is no parent: {step:?}");
}

#[test]
fn tool_result_for_an_unknown_call_is_a_violation() {
    violates(&[tool_result("toolu_never", "x", false)], "tool_result");
    // A second result for a call already answered is unknown too.
    let mut m = started();
    let mut lines = bridge_call("toolu_01", "get_quote", json!({}));
    lines.push(tool_result("toolu_01", "{}", false));
    lines.push(tool_result("toolu_01", "{}", false));
    let steps = feed(&mut m, &lines);
    assert_last_violates(&steps, "tool_result");
}

#[test]
fn a_user_content_entry_without_a_type_is_a_violation() {
    violates(
        &[json!({"type": "user", "message": {"role": "user", "content": ["tool_result"]}})],
        "content_block",
    );
}

#[test]
fn a_local_command_run_is_a_violation() {
    let ran = json!({
        "type": "user",
        "isReplay": true,
        "local_command_run": {"command": "cost", "args": ""},
        "message": {"content": "<local-command-stdout>Total cost: $0.01</local-command-stdout>"}
    });
    let mut m = started();
    let step = m.on_line(&bytes(&ran));
    let why = violation(&step).unwrap_or_else(|| panic!("{step:?}"));
    assert!(
        why.starts_with("local_command") && why.contains("cost"),
        "{why}"
    );
}

#[test]
fn a_task_notification_result_is_a_violation() {
    let mut line = result_success();
    line["origin"] = json!({"kind": "task-notification"});
    violates(&[line], "task");
}

#[test]
fn foreign_blocks_in_a_whole_message_are_violations() {
    violates(
        &[assistant(json!([
            {"type": "text", "text": "Here."},
            {"type": "code_execution_tool_result", "content": {}}
        ]))],
        "content_block",
    );
    violates(
        &[assistant(json!([{"type": "mcp_tool_use", "name": "x"}]))],
        "tool_use",
    );
    violates(
        &[assistant(
            json!(["tool_use", {"type": "text", "text": "Here."}]),
        )],
        "content_block",
    );
    violates(
        &[assistant(json!([tool_use(
            "toolu_02",
            "Read",
            json!({"file_path": "/etc/passwd"})
        )]))],
        "tool_use",
    );
    // A bridge call with no id cannot be matched to its result.
    violates(
        &[assistant(
            json!([{"type": "tool_use", "name": qualified("get_quote"), "input": {}}]),
        )],
        "tool_use",
    );
}

// ---- frames ----

#[test]
fn text_and_thinking_deltas_become_token_and_reasoning() {
    let mut m = started();
    let steps = feed(
        &mut m,
        &[
            message_start(),
            block_start(0, json!({"type": "thinking", "thinking": ""})),
            thinking_delta(0, "The trader wants "),
            thinking_delta(0, "a quote."),
            block_stop(0),
            block_start(1, json!({"type": "text", "text": ""})),
            text_delta(1, "INFY is "),
            text_delta(1, ""),
            text_delta(1, "at 1,500."),
            block_stop(1),
        ],
    );
    assert_eq!(
        frames(&steps),
        vec![
            Frame::Reasoning {
                delta: "The trader wants ".into()
            },
            Frame::Reasoning {
                delta: "a quote.".into()
            },
            Frame::Token {
                delta: "INFY is ".into()
            },
            Frame::Token {
                delta: "at 1,500.".into()
            },
        ]
    );
}

#[test]
fn assistant_text_already_streamed_is_not_repeated() {
    let mut m = started();
    let steps = feed(
        &mut m,
        &[
            message_start(),
            text_delta(0, "Hello from "),
            text_delta(0, "fake Claude."),
            assistant_text("Hello from fake Claude."),
        ],
    );
    assert_eq!(kinds(&frames(&steps)), ["token", "token"]);
    // A later message that was not streamed is shown whole.
    let step = m.on_line(&bytes(&assistant_text("A second part.")));
    assert_eq!(
        step.frames,
        vec![Frame::Token {
            delta: "A second part.".into()
        }]
    );
}

#[test]
fn bridge_call_becomes_tool_start_and_end_with_bare_name_and_redacted_args() {
    let key = ["sk-ant-", "a1B2c3D4e5F6g7H8i9J0k1L2"].concat();
    let input = json!({"symbol": "INFY", "exchange": "NSE", "quantity": 1, "api_key": key});
    let mut m = started();
    let mut steps = feed(
        &mut m,
        &bridge_call("toolu_01", "place_order", input.clone()),
    );
    let result = r#"{"status":"success","orderid":"250101000000001"}"#;
    steps.push(m.on_line(&bytes(&tool_result("toolu_01", result, false))));
    let shown = frames(&steps);
    assert_eq!(kinds(&shown), ["tool_start", "tool_end"], "{shown:?}");
    let Frame::ToolStart { id, name, args } = &shown[0] else {
        unreachable!()
    };
    assert_eq!((id.as_str(), name.as_str()), ("toolu_01", "place_order"));
    let input_map = input.as_object().cloned().unwrap_or_default();
    assert_eq!(*args, crate::agent::redact::redact_map(&input_map));
    assert_eq!(args["api_key"], json!("[redacted]"));
    assert_eq!(args["symbol"], json!("INFY"));
    let Frame::ToolEnd {
        id,
        name,
        ok,
        result: shown_result,
        duration,
    } = &shown[1]
    else {
        unreachable!()
    };
    assert_eq!(
        (id.as_str(), name.as_str(), *ok),
        ("toolu_01", "place_order", true)
    );
    assert_eq!(*shown_result, json!(result));
    assert!(duration.is_some_and(|d| d >= 0.0), "{duration:?}");
}

#[test]
fn a_tool_result_is_redacted_and_bounded_as_an_api_turn_shows_it() {
    let secret = ["Bearer ", "abcdefghijklmnopqrstuvwxyz012345"].concat();
    let long = format!("{secret} {}", "x".repeat(5000));
    let mut m = started();
    feed(&mut m, &bridge_call("toolu_01", "get_quote", json!({})));
    let step = m.on_line(&bytes(&tool_result("toolu_01", &long, false)));
    let Some(Frame::ToolEnd { result, .. }) = step.frames.first() else {
        panic!("{step:?}")
    };
    assert_eq!(
        *result,
        redact(&Value::String(long.clone())),
        "the same redaction and bound as Calls::execute"
    );
    assert!(!result.to_string().contains("abcdefghijklmnop"));
}

#[test]
fn a_failed_bridge_call_ends_not_ok_and_a_string_result_is_read() {
    let mut m = started();
    feed(&mut m, &bridge_call("toolu_01", "get_quote", json!({})));
    let step = m.on_line(&bytes(
        &json!({"type": "user", "message": {"role": "user", "content": [
            {"type": "tool_result", "tool_use_id": "toolu_01",
             "content": "The 'symbol' argument is invalid.", "is_error": true}
        ]}}),
    ));
    assert_eq!(
        step.frames,
        vec![Frame::ToolEnd {
            id: "toolu_01".into(),
            name: "get_quote".into(),
            ok: false,
            result: json!("The 'symbol' argument is invalid."),
            duration: match &step.frames[0] {
                Frame::ToolEnd { duration, .. } => *duration,
                _ => None,
            },
        }]
    );
}

#[test]
fn a_bridge_name_the_turn_does_not_offer_is_shown_failed_not_a_breach() {
    let mut m = started();
    let mut steps = feed(
        &mut m,
        &bridge_call("toolu_01", "not_offered", json!({"x": 1})),
    );
    steps.push(m.on_line(&bytes(&tool_result("toolu_01", "No such tool", false))));
    assert!(steps.iter().all(|s| s.end.is_none()), "{steps:?}");
    let shown = frames(&steps);
    assert_eq!(kinds(&shown), ["tool_start", "tool_end"]);
    assert!(matches!(&shown[0], Frame::ToolStart { name, .. } if name == "not_offered"));
    assert!(
        matches!(&shown[1], Frame::ToolEnd { ok: false, .. }),
        "only the bridge answers that name, and it refused: {:?}",
        shown[1]
    );
}

#[test]
fn one_call_id_starts_once() {
    let mut m = started();
    let call = assistant(json!([tool_use(
        "toolu_01",
        &qualified("get_quote"),
        json!({})
    )]));
    let steps = feed(&mut m, &[call.clone(), call]);
    assert_eq!(kinds(&frames(&steps)), ["tool_start"]);
}

#[test]
fn two_calls_in_one_message_each_start_and_end() {
    let mut m = started();
    let steps = feed(
        &mut m,
        &[
            message_start(),
            block_start(0, tool_use("toolu_a", &qualified("get_quote"), json!({}))),
            block_start(1, tool_use("toolu_b", &qualified("get_quote"), json!({}))),
            input_delta(0, "{}"),
            input_delta(1, "{}"),
            assistant(json!([
                tool_use(
                    "toolu_a",
                    &qualified("get_quote"),
                    json!({"symbol": "INFY"})
                ),
                tool_use(
                    "toolu_b",
                    &qualified("get_quote"),
                    json!({"symbol": "SBIN"})
                )
            ])),
            tool_result("toolu_b", "{\"ltp\":800}", false),
            tool_result("toolu_a", "{\"ltp\":1500}", false),
        ],
    );
    let shown = frames(&steps);
    assert_eq!(
        kinds(&shown),
        ["tool_start", "tool_start", "tool_end", "tool_end"]
    );
    assert!(matches!(&shown[2], Frame::ToolEnd { id, .. } if id == "toolu_b"));
}

#[test]
fn result_success_gives_subscription_usage_then_done_stop() {
    let mut m = started();
    let steps = feed(
        &mut m,
        &[
            message_start(),
            text_delta(0, "Hello from "),
            text_delta(0, "fake Claude."),
            assistant_text("Hello from fake Claude."),
            result_success(),
        ],
    );
    let last = steps.last().unwrap();
    assert_eq!(last.end, Some(End::Finished));
    assert!(steps[..steps.len() - 1].iter().all(|s| s.end.is_none()));
    let shown = frames(&steps);
    assert_eq!(kinds(&shown), ["token", "token", "usage", "done"]);
    let Frame::Usage(usage) = &shown[2] else {
        unreachable!()
    };
    assert_eq!(usage.billing, Billing::Subscription);
    assert_eq!(usage.cost_usd, None, "a plan turn has no price, never 0");
    assert_eq!(usage.model.as_deref(), Some(MODEL));
    assert_eq!(usage.input_tokens, 15, "new input and both cache counts");
    assert_eq!(usage.cached_tokens, 2);
    assert_eq!(usage.output_tokens, 5);
    assert_eq!(usage.total_tokens, 20);
    assert!(usage.ttft_ms.is_some_and(|t| t >= 0.0));
    assert_eq!(
        shown[3],
        Frame::Done {
            reason: DoneReason::Stop
        }
    );
    assert!(
        m.on_exit(Some(0)).is_empty(),
        "the exit after a result adds nothing"
    );
}

#[test]
fn a_result_without_usage_still_ends_with_done() {
    let mut m = started();
    let mut line = result_success();
    if let Some(o) = line.as_object_mut() {
        o.remove("usage");
    }
    let step = m.on_line(&bytes(&line));
    assert_eq!(
        step.frames,
        vec![Frame::Done {
            reason: DoneReason::Stop
        }]
    );
    assert_eq!(step.end, Some(End::Finished));
}

#[test]
fn lines_after_the_result_show_nothing() {
    let mut m = started();
    feed(&mut m, &[assistant_text("Done."), result_success()]);
    let late = feed(
        &mut m,
        &[
            text_delta(0, "late"),
            assistant_text("late"),
            result_success(),
        ],
    );
    assert!(late.iter().all(|s| *s == Step::default()), "{late:?}");
}

#[test]
fn not_logged_in_gives_the_sign_in_sentence() {
    let mut m = started();
    let steps = feed(
        &mut m,
        &[
            system("status", json!({"status": "requesting"})),
            json!({
                "type": "assistant",
                "message": {"model": "<synthetic>",
                            "content": [{"type": "text", "text": "Not logged in \u{b7} Please run /login"}]},
                "error": "authentication_failed",
                "is_api_error_message": true,
                "parent_tool_use_id": null
            }),
            result_error("Not logged in \u{b7} Please run /login"),
        ],
    );
    assert_eq!(steps.last().unwrap().end, Some(End::Finished));
    assert_eq!(
        frames(&steps),
        vec![
            Frame::Error {
                message: SIGN_IN.into(),
                kind: ErrorKind::Provider
            },
            Frame::Done {
                reason: DoneReason::Incomplete
            },
        ],
        "one sentence, never the CLI's own words or a slash command"
    );
}

#[test]
fn a_signed_out_result_alone_gives_the_sign_in_sentence() {
    for said in [
        "Not logged in \u{b7} Please run /login",
        "You are logged out. Run claude to sign in.",
        "OAuth token has expired. Please obtain a new token.",
        "OAuth access was revoked",
    ] {
        let mut m = started();
        let step = m.on_line(&bytes(&result_error(said)));
        assert_eq!(
            step.frames,
            vec![
                Frame::Error {
                    message: SIGN_IN.into(),
                    kind: ErrorKind::Provider
                },
                Frame::Done {
                    reason: DoneReason::Incomplete
                },
            ],
            "{said}"
        );
    }
}

#[test]
fn another_failure_gives_the_cli_sentence_and_never_its_text() {
    for said in [
        "API Error: 500 {\"type\":\"error\",\"error\":{\"type\":\"api_error\"}}",
        "OAuth token is not expired; the request failed",
        "",
    ] {
        let mut m = started();
        let step = m.on_line(&bytes(&result_error(said)));
        assert_eq!(
            step.frames,
            vec![
                Frame::Error {
                    message: CLI_FAILED.into(),
                    kind: ErrorKind::Provider
                },
                Frame::Done {
                    reason: DoneReason::Incomplete
                },
            ],
            "{said:?}"
        );
    }
    let mut m = started();
    let mut line = result_error("");
    line["errors"] = json!(["No conversation found with session ID: abc"]);
    let step = m.on_line(&bytes(&line));
    assert!(
        matches!(&step.frames[0], Frame::Error { message, .. } if message == CLI_FAILED),
        "{step:?}"
    );
}

#[test]
fn rate_limited_gives_the_limit_sentence() {
    let mut m = started();
    let steps = feed(
        &mut m,
        &[
            json!({"type": "rate_limit_event", "rate_limit_info": {
                "status": "rejected", "rateLimitType": "five_hour",
                "resetsAt": 1796650200, "isUsingOverage": false}}),
            json!({
                "type": "assistant",
                "message": {"model": "<synthetic>",
                            "content": [{"type": "text", "text": "You've hit your session limit"}]},
                "error": "rate_limit",
                "api_error": "usage_limit_reached",
                "is_api_error_message": true
            }),
            result_error("You've hit your session limit"),
        ],
    );
    assert_eq!(
        frames(&steps),
        vec![
            Frame::Error {
                message: "Claude Code has reached its plan's usage limit, so it cannot answer now. It resets at 19:00 IST on 07 Dec.".into(),
                kind: ErrorKind::Provider,
            },
            Frame::Done { reason: DoneReason::Incomplete },
        ]
    );
}

#[test]
fn a_limit_in_words_alone_gives_the_limit_sentence_without_a_time() {
    let mut m = started();
    let step = m.on_line(&bytes(&result_error(
        "Claude AI usage limit reached|1796650200",
    )));
    assert_eq!(
        step.frames[0],
        Frame::Error {
            message: "Claude Code has reached its plan's usage limit, so it cannot answer now."
                .into(),
            kind: ErrorKind::Provider,
        }
    );
    // A request rate limit is not the plan's limit.
    let mut m = started();
    let step = m.on_line(&bytes(&result_error(
        "You hit your rate limit, retry shortly",
    )));
    assert!(
        matches!(&step.frames[0], Frame::Error { message, .. } if message == CLI_FAILED),
        "{step:?}"
    );
}

#[test]
fn a_turn_on_extra_usage_is_not_refused() {
    let mut m = started();
    let steps = feed(
        &mut m,
        &[
            json!({"type": "rate_limit_event", "rate_limit_info": {
                "status": "rejected", "resetsAt": 1796650200, "isUsingOverage": true}}),
            assistant_text("Fine."),
            result_success(),
        ],
    );
    assert_eq!(kinds(&frames(&steps)), ["token", "usage", "done"]);
}

#[test]
fn exit_before_result_says_stopped_with_exit_code() {
    let mut m = started();
    let steps = feed(&mut m, &[message_start(), text_delta(0, "Half an ans")]);
    assert!(steps.iter().all(|s| s.end.is_none()));
    assert_eq!(
        m.on_exit(Some(3)),
        vec![
            Frame::Error {
                message:
                    "Claude Code stopped before it finished the reply (exit code 3). Try again."
                        .into(),
                kind: ErrorKind::Provider,
            },
            Frame::Done {
                reason: DoneReason::Incomplete
            },
        ]
    );
    assert!(m.on_exit(Some(3)).is_empty(), "a turn ends once");

    let mut killed = started();
    assert_eq!(
        killed.on_exit(None)[0],
        Frame::Error {
            message: "Claude Code stopped before it finished the reply. Try again.".into(),
            kind: ErrorKind::Provider,
        },
        "no code (a signal) names none"
    );

    let mut never = mapper();
    assert_eq!(
        kinds(&never.on_exit(Some(1))),
        ["error", "done"],
        "a child that died before init says so too"
    );
}

#[test]
fn an_exit_after_an_explained_failure_adds_only_the_end() {
    let mut m = started();
    m.on_line(&bytes(&json!({
        "type": "assistant",
        "message": {"content": [{"type": "text", "text": "Not logged in"}]},
        "error": "authentication_failed",
        "is_api_error_message": true
    })));
    assert_eq!(
        m.on_exit(Some(1)),
        vec![Frame::Done {
            reason: DoneReason::Incomplete
        }]
    );
}

#[test]
fn empty_and_malformed_lines_are_ignored() {
    let mut m = started();
    let mut nested = String::new();
    for _ in 0..2000 {
        nested.push('[');
    }
    let lines: Vec<Vec<u8>> = vec![
        Vec::new(),
        b"   ".to_vec(),
        b"not json at all".to_vec(),
        b"{\"type\": \"assistant\"".to_vec(),
        b"[1, 2, 3]".to_vec(),
        b"42".to_vec(),
        b"null".to_vec(),
        b"\"assistant\"".to_vec(),
        vec![0xff, 0xfe, b'{', b'}'],
        nested.into_bytes(),
        b"{}".to_vec(),
        b"{\"type\": 7}".to_vec(),
    ];
    for line in &lines {
        assert_eq!(
            m.on_line(line),
            Step::default(),
            "{:?}",
            String::from_utf8_lossy(line)
        );
    }
    // And the turn goes on.
    let step = m.on_line(&bytes(&text_delta(0, "Still here.")));
    assert_eq!(
        step.frames,
        vec![Frame::Token {
            delta: "Still here.".into()
        }]
    );
}

#[test]
fn a_malformed_line_before_init_does_not_open_the_turn() {
    let mut m = mapper();
    assert_eq!(m.on_line(b"garbage"), Step::default());
    let step = m.on_line(&bytes(&text_delta(0, "hi")));
    assert!(violation(&step).is_some_and(|w| w.starts_with("no_init")));
}

#[test]
fn a_long_model_name_is_bounded() {
    let mut m = mapper();
    let mut line = init(&["get_quote", "place_order"]);
    line["model"] = json!(format!("claude-\n{}", "x".repeat(500)));
    assert_eq!(m.on_line(&bytes(&line)), Step::default());
    let model = m.model().unwrap_or_default();
    assert!(model.chars().count() <= 128, "{}", model.len());
    assert!(!model.contains('\n'));
}
