//! Whether Claude Code may answer a chat now, and the sentence for why not
//! (the web's `claim_turn` refusals, in the desktop's words).
//!
//! Fail closed: anything that is not a clear yes is a refusal with a reason
//! and a next action. The verdict reads the last check, never starts a
//! process, and is the one place both the listing's `enabled` and a turn's
//! start ask.

use super::super::discover::EngineState;
use super::super::listing::sign_in_command;
use super::super::probe::{EnvMap, Platform};
use super::super::read::at_least;
use super::super::spec;
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::sync::Arc;

/// No check has answered yet, or the last answer is too old to trust.
pub(crate) const CHECKING: &str =
    "HyperTrade is still checking Claude Code. Try again in a few seconds.";

pub(crate) const NOT_INSTALLED: &str =
    "Claude Code is not installed on this computer. Agent settings, Engines shows how to install it.";

const VERSION_UNKNOWN: &str =
    "HyperTrade could not tell which version of Claude Code is installed. \
     Press Re-check in Agent settings, Engines.";

const SIGN_IN_UNKNOWN: &str = "HyperTrade could not tell whether Claude Code is signed in. \
     Press Re-check in Agent settings, Engines.";

/// Why a turn may not start on this check, or the copy to start.
pub(crate) fn verdict(state: &EngineState, kept_off: bool) -> Result<&Path, String> {
    if !state.installed {
        return Err(NOT_INSTALLED.to_string());
    }
    let reason = |fallback: &str| state.reason.clone().unwrap_or_else(|| fallback.to_string());
    let (Some(path), Some(version)) = (state.path.as_deref(), state.version.as_deref()) else {
        return Err(reason(VERSION_UNKNOWN));
    };
    match at_least(Some(version), spec::MIN_VERSION) {
        Some(true) if !state.outdated => {}
        Some(_) => return Err(reason(VERSION_UNKNOWN)),
        None => return Err(VERSION_UNKNOWN.to_string()),
    }
    match state.sign_in.as_ref().and_then(|s| s.signed_in) {
        Some(true) => {}
        Some(false) => {
            return Err(format!(
                "Claude Code is not signed in. Run `{}` in a terminal, then press Re-check.",
                sign_in_command(path, Platform::current())
            ))
        }
        None => return Err(SIGN_IN_UNKNOWN.to_string()),
    }
    if kept_off {
        return Err(super::super::cli::stream::words::KEPT_OFF.to_string());
    }
    Ok(path)
}

/// What a turn is started from: the copy's command, where it searches, and
/// the environment its own is built from.
pub(crate) struct Ready {
    pub(crate) argv: Vec<OsString>,
    pub(crate) search_path: Arc<Vec<PathBuf>>,
    pub(crate) env: EnvMap,
    pub(crate) platform: Platform,
}
