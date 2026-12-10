//! The launch check and the tables the tripwire reads (the web's
//! `claude_stream.py`: `_launch_check`, `unconfined_reason`,
//! `block_violation`).
//!
//! The `init` line must list exactly the tools of the bridge and the bridge
//! as the only MCP server, connected. Anything else is a violation: the CLI
//! has a tool, server, hook, task or subagent HyperTrade did not mount, and
//! the turn is stopped. The bridge missing or short of a tool is not a
//! breach but a refusal: the trader's question must not be answered
//! without the tools it needs.

use super::words;
use super::{BridgeNames, End, Step};
use crate::agent::contract::frames::{DoneReason, ErrorKind, Frame};
use serde_json::{Map, Value};

/// Content blocks a turn may carry besides bridge tool calls.
pub(crate) const TEXT_BLOCKS: [&str; 3] = ["text", "thinking", "redacted_thinking"];
/// Block types that are a tool call of one kind or another.
pub(crate) const TOOL_BLOCKS: [&str; 3] = ["tool_use", "server_tool_use", "mcp_tool_use"];
/// Line types only a tool, a background task or a permission prompt writes.
pub(crate) const TOOL_LINES: [&str; 3] = ["tool_progress", "tool_use_summary", "control_request"];

/// `system` subtypes (as Claude Code 2.1.257 writes them) that only a hook,
/// a background task or agent, a slash command, an MCP server, a tool, or a
/// file or memory read or write produces, with the reason each gives.
pub(crate) const UNCONFINED_SUBTYPES: [(&str, &str); 13] = [
    ("stop_hook_summary", "hook"),
    ("scheduled_task_fire", "task"),
    ("agents_killed", "subagent"),
    ("local_command", "local_command"),
    ("elicitation_complete", "mcp"),
    ("tool_host_result", "tool"),
    ("permission_denied", "tool"),
    ("permission_retry", "tool"),
    ("file_snapshot", "files"),
    ("code_change_published", "files"),
    ("plugin_install", "plugin"),
    ("memory_recall", "memory"),
    ("memory_saved", "memory"),
];
/// Every `system` subtype with one of these prefixes, now or in a later version.
pub(crate) const UNCONFINED_PREFIXES: [(&str, &str); 2] = [("hook_", "hook"), ("task_", "task")];

const MAX_NAMES: usize = 16;
const MAX_NAME_CHARS: usize = 64;
/// `system/init` `mcp_servers[].status` of a server the CLI connected.
const CONNECTED: &str = "connected";

/// A string on one line of at most `limit` characters, control characters
/// turned into spaces and the end cut with `...`.
pub(crate) fn flatten_text(text: &str, limit: usize) -> String {
    let flat = text
        .chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect::<String>()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    if flat.chars().count() <= limit {
        return flat;
    }
    let head: String = flat.chars().take(limit.saturating_sub(3)).collect();
    format!("{}...", head.trim_end())
}

/// Names from a list of names or `{"name": ...}` objects, bounded in number
/// and length.
pub(crate) fn tool_names(items: &[Value]) -> Vec<String> {
    items
        .iter()
        .take(MAX_NAMES)
        .filter_map(|item| match item {
            Value::Object(map) => map.get("name").and_then(Value::as_str),
            other => other.as_str(),
        })
        .filter(|name| !name.trim().is_empty())
        .map(|name| flatten_text(name, MAX_NAME_CHARS))
        .collect()
}

/// A step that ends the turn as a breach, with the reason and the names it
/// is about, for the log and the keep-off.
pub(crate) fn violation(reason: &str, names: &[String]) -> Step {
    let why = if names.is_empty() {
        reason.to_string()
    } else {
        format!("{reason}: {}", names.join(", "))
    };
    Step {
        frames: Vec::new(),
        end: Some(End::Violation(why)),
    }
}

/// The reason of a `system` line that only a tool, hook or task writes.
pub(crate) fn unconfined_reason(message: &Map<String, Value>) -> Option<&'static str> {
    let subtype = message.get("subtype")?.as_str()?;
    if let Some((_, reason)) = UNCONFINED_SUBTYPES
        .iter()
        .find(|(name, _)| *name == subtype)
    {
        return Some(reason);
    }
    if let Some((_, reason)) = UNCONFINED_PREFIXES
        .iter()
        .find(|(prefix, _)| subtype.starts_with(prefix))
    {
        return Some(reason);
    }
    let running = message
        .get("tasks")
        .is_some_and(|t| t.as_array().map_or(!t.is_null(), |a| !a.is_empty()));
    (subtype == "background_tasks_changed" && running).then_some("task")
}

/// A tool block, or any block that is not text or thinking, as a breach.
pub(crate) fn block_violation(blocks: &[&Value]) -> Option<Step> {
    let kind = |b: &&Value| b.get("type").and_then(Value::as_str).map(str::to_string);
    let others: Vec<&Value> = blocks
        .iter()
        .filter(|b| kind(b).is_none_or(|k| !TEXT_BLOCKS.contains(&k.as_str())))
        .copied()
        .collect();
    if others.is_empty() {
        return None;
    }
    let tools: Vec<Value> = others
        .iter()
        .filter(|b| kind(b).is_some_and(|k| TOOL_BLOCKS.contains(&k.as_str())))
        .map(|b| (*b).clone())
        .collect();
    if !tools.is_empty() {
        return Some(violation("tool_use", &tool_names(&tools)));
    }
    let types: Vec<Value> = others.iter().filter_map(kind).map(Value::String).collect();
    Some(violation("content_block", &tool_names(&types)))
}

fn names_of(items: &[Value]) -> Vec<String> {
    items
        .iter()
        .map(|item| {
            match item {
                Value::Object(map) => map.get("name"),
                other => Some(other),
            }
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string()
        })
        .collect()
}

/// The `init` report against the mount: `Ok` when it holds, a violation
/// for anything that is not the bridge's, and a refusal (the sentence and
/// an incomplete end) when the bridge is not connected or not offering
/// exactly its tools.
pub(crate) fn launch_check(
    tools: &Value,
    servers: &Value,
    names: &BridgeNames,
) -> Result<(), Step> {
    let Some(tools) = tools.as_array() else {
        return Err(violation("init_tools", &[]));
    };
    let Some(servers) = servers.as_array() else {
        return Err(violation("init_mcp", &[]));
    };
    let listed = names_of(tools);
    let own: Vec<Value> = listed
        .iter()
        .filter(|name| !names.is_bridge_call(name))
        .map(|name| Value::String(name.clone()))
        .collect();
    if !own.is_empty() {
        return Err(violation("init_tools", &tool_names(&own)));
    }
    let others: Vec<Value> = names_of(servers)
        .into_iter()
        .filter(|name| *name != names.server)
        .map(Value::String)
        .collect();
    if !others.is_empty() {
        return Err(violation("init_mcp", &tool_names(&others)));
    }
    let status = servers
        .iter()
        .find(|s| s.get("name").and_then(Value::as_str) == Some(names.server.as_str()))
        .and_then(|s| s.get("status"))
        .and_then(Value::as_str);
    let mut seen: Vec<&str> = listed.iter().map(String::as_str).collect();
    seen.sort_unstable();
    seen.dedup();
    let mut mounted: Vec<&str> = names.tools.keys().map(String::as_str).collect();
    mounted.sort_unstable();
    if status == Some(CONNECTED) && seen == mounted {
        return Ok(());
    }
    tracing::warn!(
        "Claude Code reported the bridge as {:?} with {} of {} tools; the reply was stopped",
        status,
        seen.len(),
        mounted.len()
    );
    Err(Step {
        frames: vec![
            Frame::Error {
                message: words::TOOLS_MISSING.to_string(),
                kind: ErrorKind::Internal,
            },
            Frame::Done {
                reason: DoneReason::Incomplete,
            },
        ],
        end: Some(End::Refused),
    })
}
