//! How one chat turn is started: the arguments, the environment and the
//! three files in its `conf` folder (the web's `claude_stream.turn_args`,
//! `settings_for` and `ClaudeStream.launch`).
//!
//! Every lever that keeps the CLI inside HyperTrade's tools is here, once:
//! `--tools ""` (no built-in tool), `--strict-mcp-config` with a config that
//! holds only the bridge, `--allowedTools` (exactly the bridge's tools, so
//! none asks for permission), `--disable-slash-commands`, hooks and skill
//! shell off in `settings.json`, the trader's personal CLAUDE.md left out,
//! and the turn's environment switches. The message goes in on stdin, never
//! in the arguments, and the bridge's token is only in `mcp.json`.

use super::folder::{write_private, RunFolder};
use crate::agent::engines::bridge::Mount;
use crate::agent::engines::probe::{child_env, env_get, user_home, EnvMap, Platform};
use crate::agent::engines::spec;
use serde_json::{json, Value};
use std::ffi::{OsStr, OsString};
use std::io;
use std::path::PathBuf;

const MCP_FILE: &str = "mcp.json";
const SETTINGS_FILE: &str = "settings.json";
const SYSTEM_FILE: &str = "system.md";

/// What a turn is started from.
pub(crate) struct LaunchSpec<'a> {
    /// The program and the arguments that start it (a shim already resolved).
    pub(crate) argv0: &'a [OsString],
    pub(crate) search_path: &'a OsStr,
    /// The environment the child's is built from; only the allowlist is kept.
    pub(crate) source_env: &'a EnvMap,
    pub(crate) mount: &'a Mount,
    pub(crate) system_prompt: &'a str,
    /// `low`, `medium` or `high`; anything else sends no `--effort`.
    pub(crate) effort: Option<&'a str>,
    pub(crate) platform: Platform,
}

/// A turn ready to start.
#[derive(Debug)]
pub(crate) struct Launch {
    pub(crate) argv: Vec<OsString>,
    pub(crate) env: EnvMap,
    pub(crate) cwd: PathBuf,
}

/// `settings.json`: hooks off, skill shell off, and the trader's personal
/// CLAUDE.md and rules left out, so only HyperTrade's prompt instructs the turn.
pub(crate) fn settings_json(env: &EnvMap, platform: Platform) -> Value {
    let mut folders: Vec<PathBuf> = user_home(env, platform)
        .map(|home| home.join(".claude"))
        .into_iter()
        .collect();
    if let Some(dir) = env_get(env, spec::HOME_ENV, platform).filter(|d| !d.is_empty()) {
        folders.push(PathBuf::from(dir));
    }
    let mut excludes: Vec<String> = Vec::new();
    for folder in &folders {
        let patterns = [folder.join("CLAUDE.md"), folder.join("rules").join("**")];
        for pattern in patterns {
            let text = pattern.to_string_lossy().into_owned();
            if !excludes.contains(&text) {
                excludes.push(text);
            }
        }
    }
    json!({
        "disableAllHooks": true,
        "disableSkillShellExecution": true,
        "claudeMdExcludes": excludes,
    })
}

/// `mcp.json`: the bridge and nothing else. `alwaysLoad` sends its tools
/// whole instead of deferring them behind a search the turn does not have.
pub(crate) fn mcp_json(mount: &Mount) -> Value {
    json!({
        "mcpServers": {
            mount.server: {
                "type": "http",
                "url": mount.url,
                "headers": {"Authorization": format!("Bearer {}", mount.token.expose())},
                "alwaysLoad": true,
            }
        }
    })
}

fn effort_of(effort: Option<&str>) -> Option<&'static str> {
    spec::EFFORTS.iter().copied().find(|e| Some(*e) == effort)
}

fn arguments(s: &LaunchSpec<'_>, conf: &std::path::Path) -> Vec<OsString> {
    let mut args: Vec<OsString> = [
        "-p",
        "--output-format",
        "stream-json",
        "--verbose",
        "--include-partial-messages",
        "--permission-mode",
        "default",
        "--tools",
        "",
        "--disable-slash-commands",
        "--include-hook-events",
        "--strict-mcp-config",
        "--mcp-config",
    ]
    .iter()
    .map(OsString::from)
    .collect();
    args.push(conf.join(MCP_FILE).into_os_string());
    if !s.mount.allowed.is_empty() {
        args.push("--allowedTools".into());
        args.push(s.mount.allowed.join(",").into());
    }
    args.push("--settings".into());
    args.push(conf.join(SETTINGS_FILE).into_os_string());
    args.push("--append-system-prompt-file".into());
    args.push(conf.join(SYSTEM_FILE).into_os_string());
    if let Some(effort) = effort_of(s.effort) {
        args.push("--effort".into());
        args.push(effort.into());
    }
    args
}

/// Writes the turn's three files, owner-only, and returns what to start.
pub(crate) fn prepare(s: &LaunchSpec<'_>, folder: &RunFolder) -> io::Result<Launch> {
    let conf = folder.conf();
    write_private(&conf.join(MCP_FILE), &mcp_json(s.mount).to_string())?;
    write_private(
        &conf.join(SETTINGS_FILE),
        &settings_json(s.source_env, s.platform).to_string(),
    )?;
    write_private(&conf.join(SYSTEM_FILE), s.system_prompt)?;
    let mut argv = s.argv0.to_vec();
    argv.extend(arguments(s, &conf));
    let mut env = child_env(s.source_env, s.search_path, &folder.tmp(), s.platform);
    for (name, value) in spec::TURN_ENV {
        env.insert(name.into(), value.into());
    }
    Ok(Launch {
        argv,
        env,
        cwd: folder.work(),
    })
}
