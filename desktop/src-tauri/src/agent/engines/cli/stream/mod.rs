//! Claude Code's stream-json lines as the Agent's frames (the web's
//! `claude_stream.ClaudeStream`, without its steering, compaction, resume
//! and web tools).
//!
//! [`Mapper`] reads one line at a time and answers with a [`Step`]: the frames
//! to send and, when the turn is over, how it ended. It does no I/O and
//! keeps no clock but its own start, so every rule is testable with lines.
//!
//! Security invariant, the same as the web's: the `init` line must list
//! exactly the bridge's tools and the bridge as the only connected MCP
//! server ([`check::launch_check`]), and after it only text and thinking
//! blocks, bridge tool calls and their results may appear. Anything else is
//! an [`End::Violation`]. With `--include-partial-messages` a foreign tool
//! call is caught at its `content_block_start`, before its input is complete.
//!
//! - `check`: the launch check, the tripwire tables and the breach step.
//! - `words`: every sentence a trader reads, and the patterns choosing one.

pub(crate) mod check;
pub(crate) mod words;

use crate::agent::contract::frames::{Billing, DoneReason, ErrorKind, Frame, Usage};
use crate::agent::redact::{redact_map, redact_text};
use check::{
    block_violation, flatten_text, launch_check, tool_names, unconfined_reason, violation,
};
use serde_json::{Map, Value};
use std::collections::{HashMap, HashSet};
use std::time::Instant;

const MAX_MODEL_CHARS: usize = 128;
const MAX_ERROR_CHARS: usize = 400;

/// The bridge's names, from the bridge that mounted them.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct BridgeNames {
    /// The server's name, `hypertrade`.
    pub(crate) server: String,
    /// Each tool as Claude Code names it, to its bare name.
    pub(crate) tools: HashMap<String, String>,
}

impl BridgeNames {
    fn prefix(&self) -> String {
        format!("mcp__{}__", self.server)
    }

    /// A tool name under the bridge's server, offered this turn or not.
    pub(crate) fn is_bridge_call(&self, name: &str) -> bool {
        name.starts_with(&self.prefix())
    }

    /// The bare name of a tool this turn offers.
    pub(crate) fn bare(&self, qualified: &str) -> Option<&str> {
        self.tools.get(qualified).map(String::as_str)
    }
}

/// How a turn ended.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum End {
    /// The CLI reported its result; the frames end with `done`.
    Finished,
    /// The launch check found the bridge short; the frames are the refusal.
    Refused,
    /// The turn left HyperTrade's tools: the reason, for the log. The caller
    /// kills the tree and says [`words::KEPT_OFF`].
    Violation(String),
}

/// What one line means: frames to send, and the end if this line was it.
#[derive(Debug, Clone, Default, PartialEq)]
pub(crate) struct Step {
    pub(crate) frames: Vec<Frame>,
    pub(crate) end: Option<End>,
}

impl Step {
    fn frames(frames: Vec<Frame>) -> Step {
        Step { frames, end: None }
    }

    fn finished(frames: Vec<Frame>) -> Step {
        Step {
            frames,
            end: Some(End::Finished),
        }
    }
}

fn incomplete() -> Frame {
    Frame::Done {
        reason: DoneReason::Incomplete,
    }
}

fn provider_error(message: String) -> Frame {
    Frame::Error {
        message,
        kind: ErrorKind::Provider,
    }
}

/// A whole number the CLI reported, never negative; anything else is 0.
fn count(value: Option<&Value>) -> u64 {
    value.and_then(Value::as_u64).unwrap_or(0)
}

fn truthy(value: Option<&Value>) -> bool {
    match value {
        None | Some(Value::Null) | Some(Value::Bool(false)) => false,
        Some(Value::String(s)) => !s.is_empty(),
        Some(Value::Array(a)) => !a.is_empty(),
        Some(Value::Object(o)) => !o.is_empty(),
        Some(_) => true,
    }
}

/// The content blocks of a message. An entry that is not an object reads as
/// a block of no type, which the tripwire refuses.
fn blocks_of(message: &Map<String, Value>) -> Vec<Value> {
    let content = message
        .get("message")
        .and_then(|m| m.get("content"))
        .and_then(Value::as_array);
    content
        .map(|items| {
            items
                .iter()
                .map(|b| {
                    if b.is_object() {
                        b.clone()
                    } else {
                        Value::Object(Map::new())
                    }
                })
                .collect()
        })
        .unwrap_or_default()
}

fn text_of(blocks: &[Value]) -> String {
    blocks
        .iter()
        .filter(|b| b.get("type").and_then(Value::as_str) == Some("text"))
        .filter_map(|b| b.get("text").and_then(Value::as_str))
        .collect()
}

/// The text of a `tool_result` block: a string, or a list of text blocks.
fn result_text(content: Option<&Value>) -> String {
    match content {
        Some(Value::String(s)) => s.clone(),
        Some(Value::Array(items)) => items
            .iter()
            .filter(|b| b.get("type").and_then(Value::as_str) == Some("text"))
            .filter_map(|b| b.get("text").and_then(Value::as_str))
            .collect::<Vec<_>>()
            .join("\n"),
        _ => String::new(),
    }
}

/// What an error `result` says failed: its `errors`, its text, else its kind.
fn result_error(message: &Map<String, Value>) -> String {
    let named: Vec<&str> = message
        .get("errors")
        .and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .filter_map(Value::as_str)
                .filter(|s| !s.trim().is_empty())
                .collect()
        })
        .unwrap_or_default();
    if !named.is_empty() {
        return named.join("; ");
    }
    if let Some(text) = message.get("result").and_then(Value::as_str) {
        if !text.trim().is_empty() {
            return text.to_string();
        }
    }
    let subtype = message.get("subtype").and_then(Value::as_str);
    let reason = subtype
        .filter(|s| *s != "success")
        .or_else(|| message.get("terminal_reason").and_then(Value::as_str))
        .unwrap_or("unknown");
    format!("Claude ended the turn with an error ({reason}).")
}

/// When a `rate_limit_info` that refuses the account resets, in epoch
/// seconds: `Some(0.0)` for a refusal that names no time, `None` when the
/// window is not refused or the turn runs on extra usage.
fn limit_refused(info: Option<&Value>) -> Option<f64> {
    let info = info?.as_object()?;
    if info.get("status").and_then(Value::as_str) != Some("rejected")
        || info.get("isUsingOverage").and_then(Value::as_bool) == Some(true)
    {
        return None;
    }
    let resets = info.get("resetsAt").and_then(Value::as_f64);
    Some(resets.filter(|r| *r > 0.0).unwrap_or(0.0))
}

/// One Claude Code turn, line by line.
pub(crate) struct Mapper {
    names: BridgeNames,
    started: Instant,
    first_token: Option<Instant>,
    saw_init: bool,
    ended: bool,
    /// An error already said why the turn failed: no second one follows.
    explained: bool,
    refused: bool,
    /// The partial messages streamed the text, so the full message repeats it.
    streamed: bool,
    warned_malformed: bool,
    limit_resets: Option<f64>,
    model: Option<String>,
    /// Bridge calls started and not answered: id to shown name and start.
    open: HashMap<String, (String, Instant)>,
    /// Every bridge call started, for heartbeats and progress lines.
    call_ids: HashSet<String>,
    /// Calls named under the bridge for a tool this turn does not offer.
    not_offered: HashSet<String>,
    /// Block indexes of bridge calls in the message streaming now.
    tool_blocks: HashSet<i64>,
}

impl Mapper {
    pub(crate) fn new(names: BridgeNames) -> Mapper {
        Mapper {
            names,
            started: Instant::now(),
            first_token: None,
            saw_init: false,
            ended: false,
            explained: false,
            refused: false,
            streamed: false,
            warned_malformed: false,
            limit_resets: None,
            model: None,
            open: HashMap::new(),
            call_ids: HashSet::new(),
            not_offered: HashSet::new(),
            tool_blocks: HashSet::new(),
        }
    }

    /// The model the CLI reported in its `init` line.
    pub(crate) fn model(&self) -> Option<&str> {
        self.model.as_deref()
    }

    /// One line of stdout.
    pub(crate) fn on_line(&mut self, line: &[u8]) -> Step {
        if self.refused {
            return Step::default();
        }
        let Some(message) = serde_json::from_slice::<Value>(line)
            .ok()
            .and_then(|v| match v {
                Value::Object(map) => Some(map),
                _ => None,
            })
        else {
            if !self.warned_malformed {
                self.warned_malformed = true;
                tracing::warn!("Claude Code wrote a line that is not a JSON object");
            }
            return Step::default();
        };
        let (was_ended, was_explained) = (self.ended, self.explained);
        let mut step = self.read(&message);
        if matches!(step.end, Some(End::Violation(_))) {
            return step;
        }
        if was_ended {
            return Step::default();
        }
        if was_explained {
            step.frames.retain(|f| matches!(f, Frame::Done { .. }));
        }
        step
    }

    /// The child exited. Frames only when no `result` ended the turn first.
    pub(crate) fn on_exit(&mut self, code: Option<i32>) -> Vec<Frame> {
        if self.ended {
            return Vec::new();
        }
        self.ended = true;
        let mut frames = Vec::new();
        if !self.explained {
            frames.push(provider_error(words::stopped_early(code)));
        }
        frames.push(incomplete());
        frames
    }

    fn read(&mut self, message: &Map<String, Value>) -> Step {
        if truthy(message.get("parent_tool_use_id")) {
            return if self.heartbeat(message) {
                Step::default()
            } else {
                violation("subagent", &[])
            };
        }
        let kind = message
            .get("type")
            .and_then(Value::as_str)
            .unwrap_or_default();
        match kind {
            k if check::TOOL_LINES.contains(&k) => self.tool_line(k, message),
            "system" => self.system(message),
            "stream_event" => self.stream_event(message),
            "assistant" => self.assistant(message),
            "user" => self.user(message),
            "result" => self.result(message),
            "rate_limit_event" => {
                if let Some(resets) = limit_refused(message.get("rate_limit_info")) {
                    self.limit_resets = Some(resets);
                }
                Step::default()
            }
            _ => Step::default(),
        }
    }

    /// Claude Code writes a `tool_progress` line with `heartbeat` true every
    /// 30 s while an MCP call runs, with the call as its parent and
    /// `<call id>-heartbeat-<n>` as its own id.
    fn heartbeat(&self, message: &Map<String, Value>) -> bool {
        let parent = message.get("parent_tool_use_id").and_then(Value::as_str);
        let own_id = message.get("tool_use_id").and_then(Value::as_str);
        let (Some(parent), Some(own_id)) = (parent, own_id) else {
            return false;
        };
        message.get("type").and_then(Value::as_str) == Some("tool_progress")
            && message.get("heartbeat").and_then(Value::as_bool) == Some(true)
            && own_id.starts_with(&format!("{parent}-heartbeat-"))
            && self.call_ids.contains(parent)
            && message
                .get("tool_name")
                .and_then(Value::as_str)
                .is_some_and(|n| self.names.is_bridge_call(n))
    }

    /// A tool's progress or summary line: allowed only about bridge calls.
    fn tool_line(&self, kind: &str, message: &Map<String, Value>) -> Step {
        let ids: Vec<Value> = match kind {
            "tool_progress" => vec![message.get("tool_use_id").cloned().unwrap_or(Value::Null)],
            "tool_use_summary" => message
                .get("preceding_tool_use_ids")
                .and_then(Value::as_array)
                .cloned()
                .unwrap_or_default(),
            _ => Vec::new(),
        };
        let known = !ids.is_empty()
            && ids
                .iter()
                .all(|i| i.as_str().is_some_and(|id| self.call_ids.contains(id)));
        if known {
            return Step::default();
        }
        let name = message.get("tool_name").cloned().unwrap_or(Value::Null);
        violation(kind, &tool_names(&[name]))
    }

    fn system(&mut self, message: &Map<String, Value>) -> Step {
        if let Some(reason) = unconfined_reason(message) {
            let names = [
                message.get("subtype").cloned().unwrap_or(Value::Null),
                message.get("hook_name").cloned().unwrap_or(Value::Null),
            ];
            return violation(reason, &tool_names(&names));
        }
        if message.get("subtype").and_then(Value::as_str) != Some("init") {
            return Step::default();
        }
        let null = Value::Null;
        let checked = launch_check(
            message.get("tools").unwrap_or(&null),
            message.get("mcp_servers").unwrap_or(&null),
            &self.names,
        );
        if let Err(step) = checked {
            if step.end == Some(End::Refused) {
                self.ended = true;
                self.explained = true;
                self.refused = true;
            }
            return step;
        }
        self.saw_init = true;
        self.model = message
            .get("model")
            .and_then(Value::as_str)
            .filter(|m| !m.trim().is_empty())
            .map(|m| flatten_text(m, MAX_MODEL_CHARS));
        Step::default()
    }

    fn stream_event(&mut self, message: &Map<String, Value>) -> Step {
        let Some(event) = message.get("event").and_then(Value::as_object) else {
            return Step::default();
        };
        match event.get("type").and_then(Value::as_str) {
            Some("message_start") => {
                self.tool_blocks.clear();
                Step::default()
            }
            Some("content_block_start") => self.block_start(event),
            Some("content_block_delta") => {
                let Some(delta) = event.get("delta").and_then(Value::as_object) else {
                    return Step::default();
                };
                if delta.get("type").and_then(Value::as_str) == Some("input_json_delta") {
                    let known = event
                        .get("index")
                        .and_then(Value::as_i64)
                        .is_some_and(|i| self.tool_blocks.contains(&i));
                    return if known {
                        Step::default()
                    } else {
                        violation("tool_use", &[])
                    };
                }
                self.text_delta(delta)
            }
            _ => Step::default(),
        }
    }

    fn text_delta(&mut self, delta: &Map<String, Value>) -> Step {
        let (kind, field) = match delta.get("type").and_then(Value::as_str) {
            Some("text_delta") => ("text", "text"),
            Some("thinking_delta") => ("thinking", "thinking"),
            _ => return Step::default(),
        };
        let Some(text) = delta
            .get(field)
            .and_then(Value::as_str)
            .filter(|t| !t.is_empty())
        else {
            return Step::default();
        };
        if !self.saw_init {
            return violation("no_init", &[]);
        }
        if kind == "thinking" {
            return Step::frames(vec![Frame::Reasoning { delta: text.into() }]);
        }
        self.streamed = true;
        self.first_token.get_or_insert_with(Instant::now);
        Step::frames(vec![Frame::Token { delta: text.into() }])
    }

    /// A bridge call is allowed; any other block that is not text is a breach.
    fn is_bridge_block(&self, block: &Value) -> bool {
        block.get("type").and_then(Value::as_str) == Some("tool_use")
            && block
                .get("name")
                .and_then(Value::as_str)
                .is_some_and(|n| self.names.is_bridge_call(n))
    }

    fn block_start(&mut self, event: &Map<String, Value>) -> Step {
        let empty = Value::Object(Map::new());
        let block = event
            .get("content_block")
            .filter(|b| b.is_object())
            .unwrap_or(&empty);
        if !self.is_bridge_block(block) {
            return block_violation(&[block]).unwrap_or_default();
        }
        if !self.saw_init {
            return violation("no_init", &[]);
        }
        if let Some(index) = event.get("index").and_then(Value::as_i64) {
            self.tool_blocks.insert(index);
        }
        Step::default()
    }

    fn assistant(&mut self, message: &Map<String, Value>) -> Step {
        let blocks = blocks_of(message);
        let foreign: Vec<&Value> = blocks.iter().filter(|b| !self.is_bridge_block(b)).collect();
        if let Some(step) = block_violation(&foreign) {
            return step;
        }
        let text = text_of(&blocks);
        let api_error = message.get("is_api_error_message").and_then(Value::as_bool) == Some(true)
            || message.get("error").is_some_and(Value::is_string);
        if api_error {
            return self.api_error(message, &text);
        }
        let calls: Vec<&Value> = blocks
            .iter()
            .filter(|b| b.get("type").and_then(Value::as_str) == Some("tool_use"))
            .collect();
        if text.is_empty() && calls.is_empty() {
            return Step::default();
        }
        if !self.saw_init {
            return violation("no_init", &[]);
        }
        let mut frames = Vec::new();
        if !text.is_empty() {
            if self.streamed {
                self.streamed = false;
            } else {
                frames.push(Frame::Token { delta: text });
            }
        }
        for block in calls {
            let Some(id) = block
                .get("id")
                .and_then(Value::as_str)
                .filter(|i| !i.is_empty())
            else {
                return violation("tool_use", &tool_names(std::slice::from_ref(block)));
            };
            frames.extend(self.tool_start(id, block));
        }
        Step::frames(frames)
    }

    fn api_error(&mut self, message: &Map<String, Value>, text: &str) -> Step {
        if self.explained || text.trim().is_empty() {
            return Step::default();
        }
        self.explained = true;
        let auth = message.get("error").and_then(Value::as_str) == Some("authentication_failed")
            || words::mentions_auth_failure(text);
        Step::frames(vec![self.failure_frame(message, text, auth)])
    }

    /// The error a failed reply shows: the plan's limit, a lost sign-in, or
    /// the generic sentence with the CLI's own text in the log.
    fn failure_frame(&self, message: &Map<String, Value>, text: &str, auth: bool) -> Frame {
        let limited = self.limit_resets.is_some()
            || message.get("api_error").and_then(Value::as_str) == Some("usage_limit_reached")
            || words::mentions_usage_limit(text);
        if limited {
            return provider_error(words::limit_reached(self.limit_resets));
        }
        if auth {
            return provider_error(words::sign_in());
        }
        tracing::warn!(
            "Claude Code answered with an error; it said: {}",
            flatten_text(&redact_text(text), MAX_ERROR_CHARS)
        );
        provider_error(words::CLI_FAILED.to_string())
    }

    /// `tool_start` once per call id, under the bare name, with redacted arguments.
    fn tool_start(&mut self, id: &str, block: &Value) -> Option<Frame> {
        if self.call_ids.contains(id) {
            return None;
        }
        let qualified = block
            .get("name")
            .and_then(Value::as_str)
            .unwrap_or_default();
        let name = match self.names.bare(qualified) {
            Some(bare) => bare.to_string(),
            None => {
                self.not_offered.insert(id.to_string());
                let bare = qualified
                    .strip_prefix(&self.names.prefix())
                    .unwrap_or(qualified);
                flatten_text(bare, 64)
            }
        };
        let args = block
            .get("input")
            .and_then(Value::as_object)
            .map(redact_map)
            .unwrap_or_default();
        self.call_ids.insert(id.to_string());
        self.open
            .insert(id.to_string(), (name.clone(), Instant::now()));
        Some(Frame::ToolStart {
            id: id.to_string(),
            name,
            args,
        })
    }

    fn user(&mut self, message: &Map<String, Value>) -> Step {
        if message
            .get("local_command_run")
            .is_some_and(|v| !v.is_null())
        {
            let command = message
                .get("local_command_run")
                .and_then(|r| r.get("command"))
                .cloned()
                .unwrap_or(Value::Null);
            return violation("local_command", &tool_names(&[command]));
        }
        if message.get("isReplay").and_then(Value::as_bool) == Some(true) {
            return Step::default();
        }
        self.tool_results(message)
    }

    /// `tool_end` for each bridge call's result. A content entry with no
    /// type, or a result for a call that was never started, is a breach.
    fn tool_results(&mut self, message: &Map<String, Value>) -> Step {
        let mut frames = Vec::new();
        for block in blocks_of(message) {
            let Some(kind) = block.get("type").and_then(Value::as_str) else {
                return violation("content_block", &[]);
            };
            if kind != "tool_result" {
                continue;
            }
            let id = block.get("tool_use_id").and_then(Value::as_str);
            let Some((id, (name, started))) = id.and_then(|i| self.open.remove_entry(i)) else {
                return violation("tool_result", &[]);
            };
            let ok = block.get("is_error").and_then(Value::as_bool) != Some(true)
                && !self.not_offered.contains(&id);
            let seconds = (started.elapsed().as_secs_f64() * 1000.0).round() / 1000.0;
            frames.push(Frame::ToolEnd {
                id,
                name,
                ok,
                result: Value::String(redact_text(&result_text(block.get("content")))),
                duration: Some(seconds),
            });
        }
        Step::frames(frames)
    }

    fn result(&mut self, message: &Map<String, Value>) -> Step {
        let task_note = message
            .get("origin")
            .and_then(|o| o.get("kind"))
            .and_then(Value::as_str)
            == Some("task-notification");
        if task_note {
            return violation("task", &["task-notification".to_string()]);
        }
        if message.get("is_error").and_then(Value::as_bool) == Some(true) {
            self.ended = true;
            return Step::finished(self.error_end(message));
        }
        if !self.saw_init {
            self.ended = true;
            return violation("no_init", &[]);
        }
        self.ended = true;
        if self.explained {
            return Step::finished(vec![incomplete()]);
        }
        let mut frames: Vec<Frame> = self
            .usage(message.get("usage"))
            .map(Frame::Usage)
            .into_iter()
            .collect();
        frames.push(Frame::Done {
            reason: DoneReason::Stop,
        });
        Step::finished(frames)
    }

    fn error_end(&mut self, message: &Map<String, Value>) -> Vec<Frame> {
        if self.explained {
            return vec![incomplete()];
        }
        self.explained = true;
        let text = result_error(message);
        let auth = words::mentions_signed_out(&text);
        vec![self.failure_frame(message, &text, auth), incomplete()]
    }

    fn usage(&self, raw: Option<&Value>) -> Option<Usage> {
        let raw = raw?.as_object()?;
        let cached = count(raw.get("cache_read_input_tokens"));
        let prompt =
            count(raw.get("input_tokens")) + cached + count(raw.get("cache_creation_input_tokens"));
        let output = count(raw.get("output_tokens"));
        let ttft_ms = self
            .first_token
            .map(|at| (at.duration_since(self.started).as_secs_f64() * 10_000.0).round() / 10.0);
        Some(Usage {
            input_tokens: prompt,
            output_tokens: output,
            total_tokens: prompt + output,
            cached_tokens: cached,
            reasoning_tokens: 0,
            cost_usd: None,
            billing: Billing::Subscription,
            model: self.model.clone(),
            ttft_ms,
        })
    }
}
