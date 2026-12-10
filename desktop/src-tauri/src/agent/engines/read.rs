//! Pure readers of what Claude Code printed: its version and its sign-in.
//! Ported from the web's `status.py` and `discovery.probe_version`; nothing
//! here starts a process or logs, because a status answer can carry an email.

use super::probe::{ProbeOutput, StartError};
use super::spec;
use regex::Regex;
use serde_json::Value;
use std::path::Path;
use std::sync::LazyLock;

/// How Claude Code says it is signed in. `ApiKey` means what it runs is
/// billed to that API account, never to a subscription.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Method {
    Subscription,
    ApiKey,
}

impl Method {
    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Method::Subscription => "subscription",
            Method::ApiKey => "api_key",
        }
    }
}

/// What the CLI said about its sign-in. `signed_in` is `Some(true)`,
/// `Some(false)` or `None` for unknown: a timeout, a crash or an answer
/// nobody can read is unknown, never "signed out". `detail` is the trader
/// sentence that goes with an unknown answer.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct SignIn {
    pub(crate) signed_in: Option<bool>,
    pub(crate) method: Option<Method>,
    pub(crate) email: Option<String>,
    pub(crate) organization: Option<String>,
    pub(crate) detail: Option<String>,
}

/// The first `major.minor.patch` of a version, as integers.
fn triple(text: &str) -> Option<(u64, u64, u64)> {
    static TRIPLE: LazyLock<Option<Regex>> =
        LazyLock::new(|| Regex::new(r"(\d+)\.(\d+)\.(\d+)").ok());
    let caps = TRIPLE.as_ref()?.captures(text)?;
    let part = |i: usize| caps.get(i)?.as_str().parse::<u64>().ok();
    Some((part(1)?, part(2)?, part(3)?))
}

/// The version in a `--version` answer, or `None` when another program
/// answered.
pub(crate) fn version_from(text: &str) -> Option<String> {
    let caps = spec::version_pattern()?.captures(text)?;
    Some(caps.name("version")?.as_str().to_string())
}

/// Whether `version` meets `floor`; `None` when either cannot be read. Only
/// the first `major.minor.patch` counts, as on the web: a pre-release suffix
/// does not lower a version (the `semver` crate would order it before).
pub(crate) fn at_least(version: Option<&str>, floor: &str) -> Option<bool> {
    Some(triple(version?)? >= triple(floor)?)
}

/// The outcome of asking one copy for its version. Each carries the sentence
/// a trader reads when there is one to read.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum VersionCheck {
    Ok(String),
    NotFound(String),
    Permission(String),
    Timeout(String),
    WrongProgram(String),
    Failed(String),
}

/// Reads the answer of `<claude> --version`. Trimmed stdout stands in
/// for the first line of stderr when it is empty, and only a clean exit
/// that was not cut short counts. A timeout is unknown, never "not installed".
pub(crate) fn read_version(out: &ProbeOutput, path: &Path) -> VersionCheck {
    let title = spec::TITLE;
    let shown = path.display();
    match out.error {
        Some(StartError::NotFound) => {
            return VersionCheck::NotFound(format!("{title} was not found at {shown}."))
        }
        Some(StartError::Permission) => {
            return VersionCheck::Permission(format!(
                "HyperTrade found {title} at {shown} but is not allowed to run it. Check that \
                 file's permissions, then check again."
            ))
        }
        Some(StartError::Failed) => {
            return VersionCheck::Failed(format!(
                "HyperTrade could not start {title} at {shown}. Check that it starts in a \
                 terminal, then check again."
            ))
        }
        None => {}
    }
    if out.timed_out {
        return VersionCheck::Timeout(format!(
            "{title} took longer than {} seconds to report its version. The machine may be \
             busy; check again.",
            spec::VERSION_TIMEOUT.as_secs()
        ));
    }
    let mut text = out.stdout.trim();
    if text.is_empty() {
        text = out.stderr.lines().next().unwrap_or("").trim();
    }
    if out.code == Some(0) && !out.truncated {
        if let Some(version) = version_from(text) {
            return VersionCheck::Ok(version);
        }
        if !text.is_empty() {
            return VersionCheck::WrongProgram(format!(
                "{shown} is not {title}: it answered as another program. Check the path, then \
                 check again."
            ));
        }
    }
    VersionCheck::Failed(format!(
        "{title} at {shown} could not report its version. Check that it starts in a terminal, \
         then check again."
    ))
}

/// A string of at most `limit` characters with no control or direction
/// character, trimmed; anything else is `None`. For what the CLI reports.
pub(crate) fn bounded_text(v: &Value, limit: usize) -> Option<String> {
    let text = v.as_str()?.trim();
    if text.is_empty() || text.chars().count() > limit || text.chars().any(is_hidden) {
        return None;
    }
    Some(text.to_string())
}

/// Control characters and the invisible ones that reorder or hide text.
fn is_hidden(c: char) -> bool {
    matches!(c,
        '\u{0}'..='\u{1f}' | '\u{7f}' | '\u{200b}'..='\u{200f}'
        | '\u{202a}'..='\u{202e}' | '\u{2060}'..='\u{2069}' | '\u{feff}')
}

fn is_email(text: &str) -> bool {
    static EMAIL: LazyLock<Option<Regex>> =
        LazyLock::new(|| Regex::new(r"^[^\s@]+@[^\s@]+\.[^\s@]+$").ok());
    EMAIL.as_ref().is_some_and(|re| re.is_match(text))
}

/// `claude auth status --json`: only a boolean `loggedIn` decides. The CLI
/// exits non-zero when signed out, so the exit code is not asked. `false` is
/// signed out; anything that is not a JSON object with that boolean is unknown.
pub(crate) fn parse_auth_status(stdout: &str) -> SignIn {
    let Ok(Value::Object(payload)) = serde_json::from_str::<Value>(stdout) else {
        return SignIn::default();
    };
    let Some(logged_in) = payload.get("loggedIn").and_then(Value::as_bool) else {
        return SignIn::default();
    };
    if !logged_in {
        return SignIn {
            signed_in: Some(false),
            ..SignIn::default()
        };
    }
    let field = |key: &str, limit: usize| payload.get(key).and_then(|v| bounded_text(v, limit));
    let api_key = payload.get("authMethod").and_then(Value::as_str) == Some("api_key");
    SignIn {
        signed_in: Some(true),
        method: Some(if api_key {
            Method::ApiKey
        } else {
            Method::Subscription
        }),
        email: field("email", 254).filter(|e| is_email(e)),
        organization: field("orgName", 160),
        detail: None,
    }
}

/// An unknown sign-in with the sentence for why: a timeout, a start error
/// or an answer that could not be read. Never "signed out".
pub(crate) fn unknown_sign_in(out: &ProbeOutput) -> SignIn {
    let title = spec::TITLE;
    let detail = if out.timed_out {
        format!(
            "{title} took longer than {} seconds to report its sign-in. The machine may be \
             busy; check again.",
            spec::STATUS_TIMEOUT.as_secs()
        )
    } else if out.error.is_some() {
        format!("HyperTrade could not ask {title} about its sign-in. Check again.")
    } else {
        format!(
            "{title} gave an answer about its sign-in that HyperTrade could not read. Update \
             {title}, then check again."
        )
    };
    SignIn {
        detail: Some(detail),
        ..SignIn::default()
    }
}
