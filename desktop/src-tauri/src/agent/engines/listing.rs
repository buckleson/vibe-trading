//! The listing the routes send: the web's `EnginesListing` and
//! `EngineSnapshot` (`frontend/src/api/agentEngines.ts`), for Claude Code
//! alone, so the web's panel can be carried over by diff.

use super::discover::EngineState;
use super::probe::Platform;
use super::spec;
use super::turn::ready;
use serde_json::{json, Value};
use std::path::Path;
use std::time::SystemTime;

/// A word as PowerShell reads it without quotes.
fn is_powershell_bare(word: &str) -> bool {
    !word.is_empty()
        && word
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '/' | ':' | '=' | '-'))
}

/// A word as `shlex.quote` writes it for a POSIX shell.
fn posix_word(word: &str) -> String {
    let bare = !word.is_empty()
        && word.chars().all(|c| {
            c.is_ascii_alphanumeric()
                || matches!(c, '@' | '%' | '+' | '=' | ':' | ',' | '.' | '/' | '_' | '-')
        });
    if bare {
        word.to_string()
    } else {
        format!("'{}'", word.replace('\'', "'\"'\"'"))
    }
}

/// A word single-quoted for PowerShell. It reads the typographic single
/// quotes as quote marks too, so each is doubled like the ASCII one.
fn powershell_quoted(word: &str) -> String {
    let mut out = String::from("'");
    for c in word.chars() {
        out.push(c);
        if matches!(c, '\'' | '\u{2018}' | '\u{2019}' | '\u{201a}' | '\u{201b}') {
            out.push(c);
        }
    }
    out.push('\'');
    out
}

/// The sign-in command as a trader types it in their own terminal, with the
/// absolute path of the copy in use. Windows gets PowerShell's call operator:
/// PowerShell reads a quoted path at the start of a line as a string, not as
/// a command. No `sudo` prefix: the desktop runs as the trader.
pub(crate) fn sign_in_command(path: &Path, platform: Platform) -> String {
    let path = path.to_string_lossy();
    match platform {
        Platform::Windows => {
            let args = spec::SIGN_IN_ARGS.map(|a| {
                if is_powershell_bare(a) {
                    a.to_string()
                } else {
                    powershell_quoted(a)
                }
            });
            format!("& {} {}", powershell_quoted(&path), args.join(" "))
        }
        Platform::Posix => {
            let args = spec::SIGN_IN_ARGS.map(posix_word);
            format!("{} {}", posix_word(&path), args.join(" "))
        }
    }
}

fn unix_seconds(at: SystemTime) -> Option<u64> {
    at.duration_since(SystemTime::UNIX_EPOCH)
        .ok()
        .map(|d| d.as_secs())
}

/// The one engine's row. With no check finished yet it is installed with
/// nothing known, as the web's is: the panel shows it checking, and
/// `checked_at` stays null until the first answer. `enabled` means Claude
/// Code can answer a chat now, and `reason` says why when it cannot.
fn row(state: Option<&EngineState>, platform: Platform, kept_off: bool) -> Value {
    let sign_in = state.and_then(|s| s.sign_in.as_ref());
    let signed_in = sign_in.and_then(|s| s.signed_in);
    let answered = state.is_some_and(|s| s.version.is_some());
    let account = sign_in.and_then(|s| s.email.as_ref().or(s.organization.as_ref()));
    let method = sign_in
        .filter(|s| s.signed_in == Some(true))
        .and_then(|s| s.method)
        .map(|m| m.as_str());
    let path = state.and_then(|s| s.path.as_deref());
    let verdict = state.map(|s| ready::verdict(s, kept_off));
    let enabled = matches!(verdict, Some(Ok(_)));
    let reason = state
        .and_then(|s| {
            s.reason
                .clone()
                .or_else(|| s.sign_in.as_ref().and_then(|i| i.detail.clone()))
        })
        .or_else(|| verdict.and_then(Result::err));
    json!({
        "kind": spec::KIND,
        "title": spec::TITLE,
        "available": true,
        "unavailable_reason": null,
        "installed": state.is_none_or(|s| s.installed),
        "path": path.map(|p| p.to_string_lossy()),
        "candidates": state.map(|s| s.candidates.iter().map(|c| c.to_string_lossy()).collect::<Vec<_>>()).unwrap_or_default(),
        "cli_path": null,
        "version": state.and_then(|s| s.version.as_deref()),
        "needs_update": state.is_some_and(|s| s.outdated),
        "signed_in": signed_in,
        "account": account,
        "sign_in_method": method,
        "confinement": "untested",
        "changed_since_test": false,
        "confinement_reason": null,
        "loads_personal_instructions": false,
        "reason": reason,
        "install_command": spec::INSTALL_COMMAND,
        "sign_in_kind": "terminal",
        "sign_in_command": path.filter(|_| answered).map(|p| sign_in_command(p, platform)),
        "can_sign_out": false,
        "link_hosts": [],
        "docs_url": spec::DOCS_URL,
        "models": null,
        "models_note": null,
        "checked_at": state.and_then(|s| unix_seconds(s.checked_at)),
        "enabled": enabled,
    })
}

/// `EnginesListing`: the engine, whether a check is running, who runs the
/// commands (nobody else: the desktop is the trader's own) and which shell
/// the shown commands are written for.
pub(crate) fn listing_json(
    state: Option<&EngineState>,
    refreshing: bool,
    platform: Platform,
    kept_off: bool,
) -> Value {
    json!({
        "engines": [row(state, platform, kept_off)],
        "refreshing": refreshing,
        "run_as": null,
        "command_shell": platform.command_shell(),
    })
}
