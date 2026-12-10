//! Every sentence a trader reads from a Claude Code turn, and the patterns
//! that decide which one (the web's `claude_stream.py` sentences and
//! `limits.py`). Nothing here names a status code or a protocol.

use crate::agent::engines::spec;
use chrono::{DateTime, FixedOffset};
use regex::Regex;
use std::sync::LazyLock;

/// The launch check found HyperTrade's tools missing or not connected.
pub(crate) const TOOLS_MISSING: &str =
    "HyperTrade's tools did not start for Claude Code, so this reply was stopped. Try again.";

/// A turn used something of Claude Code's own. `Re-check` clears the hold.
pub(crate) const KEPT_OFF: &str = "Claude Code used one of its own tools, which HyperTrade does \
     not allow, so this reply was stopped. HyperTrade keeps it off for chats until you press \
     Re-check in Agent settings.";

/// Stdout grew past what one reply may carry.
pub(crate) const TOO_MUCH_OUTPUT: &str =
    "Claude Code sent more than HyperTrade reads for one reply, so it was stopped.";

/// The sentence for a child that exited before its `result` line.
pub(crate) fn stopped_early(code: Option<i32>) -> String {
    let code = code
        .map(|c| format!(" (exit code {c})"))
        .unwrap_or_default();
    format!("Claude Code stopped before it finished the reply{code}. Try again.")
}

/// Claude Code says it is signed out or its sign-in expired.
pub(crate) fn sign_in() -> String {
    format!(
        "Claude Code is not signed in. Run `{} {}` in a terminal, then send your message again.",
        spec::CLI_NAME,
        spec::SIGN_IN_ARGS.join(" ")
    )
}

/// The plan refused the turn; `resets_at` is epoch seconds, 0 or absent when
/// it named no time. IST, as every time in HyperTrade.
pub(crate) fn limit_reached(resets_at: Option<f64>) -> String {
    let when = resets_at
        .filter(|at| *at > 0.0)
        .and_then(|at| DateTime::from_timestamp(at as i64, 0))
        .and_then(|utc| {
            let ist = FixedOffset::east_opt(5 * 3600 + 30 * 60)?;
            Some(utc.with_timezone(&ist))
        })
        .map(|at| {
            format!(
                " It resets at {} IST on {}.",
                at.format("%H:%M"),
                at.format("%d %b")
            )
        })
        .unwrap_or_default();
    format!("Claude Code has reached its plan's usage limit, so it cannot answer now.{when}")
}

/// Claude Code reported a failure that is none of the above. Its own text
/// goes to the log, never to the trader.
pub(crate) const CLI_FAILED: &str = "Claude Code could not answer this message. Try again. If it \
     keeps happening, run `claude` in a terminal to see what it reports.";

fn pattern(text: &str) -> Option<Regex> {
    Regex::new(text).ok()
}

static USAGE_LIMIT: LazyLock<Option<Regex>> = LazyLock::new(|| {
    pattern(
        r"(?i)\busage limit\b|\breached your (?:specified )?(?:API )?usage limits\b|\b(?:weekly|daily|monthly|subscription|usage|session|5-hour) limit reached\b|\bout of (?:usage(?: credits)?|extra usage|credits)\b",
    )
});
/// `hit your <up to three words> limit|budget`, unless one of the words is
/// `rate` (a request rate limit is not the plan's usage limit).
static HIT_LIMIT: LazyLock<Option<Regex>> =
    LazyLock::new(|| pattern(r"(?i)\bhit your ((?:[\w'\u{2019}-]+ ){0,3})(?:limit|budget)\b"));
static AUTH_TEXT: LazyLock<Option<Regex>> = LazyLock::new(|| {
    pattern(
        r"(?i)\b(?:40[13]|unauthorized|forbidden|invalid api key|missing bearer|authentication required|not logged in|logged out)\b",
    )
});
static SIGNED_OUT: LazyLock<Option<Regex>> =
    LazyLock::new(|| pattern(r"(?i)\bnot logged in\b|\blogged out\b"));
static OAUTH_WORD: LazyLock<Option<Regex>> = LazyLock::new(|| pattern(r"(?i)\boauth\b"));
static NOT_WORD: LazyLock<Option<Regex>> = LazyLock::new(|| pattern(r"(?i)\bnot\b"));
static EXPIRED_SOON: LazyLock<Option<Regex>> =
    LazyLock::new(|| pattern(r"(?i)^.{0,40}\b(?:expired|revoked)\b"));

fn is_match(re: &LazyLock<Option<Regex>>, text: &str) -> bool {
    re.as_ref().is_some_and(|re| re.is_match(text))
}

/// The text says the plan's usage limit was reached.
pub(crate) fn mentions_usage_limit(text: &str) -> bool {
    if is_match(&USAGE_LIMIT, text) {
        return true;
    }
    HIT_LIMIT.as_ref().is_some_and(|re| {
        re.captures_iter(text).any(|c| {
            let words = c.get(1).map(|m| m.as_str()).unwrap_or_default();
            !words
                .split_whitespace()
                .any(|w| w.eq_ignore_ascii_case("rate"))
        })
    })
}

/// The text says the sign-in is gone: "not logged in", or an OAuth token
/// that expired or was revoked.
pub(crate) fn mentions_signed_out(text: &str) -> bool {
    is_match(&SIGNED_OUT, text) || mentions_oauth_expired(text)
}

/// A refusal that reads as a failed sign-in or an authorisation error.
pub(crate) fn mentions_auth_failure(text: &str) -> bool {
    is_match(&AUTH_TEXT, text) || mentions_oauth_expired(text)
}

/// `oauth ... expired|revoked` within 40 characters, with no "not" in the
/// 43 characters after "oauth" ("OAuth is not expired" is no sign-out).
fn mentions_oauth_expired(text: &str) -> bool {
    let (Some(word), Some(not), Some(expired)) = (
        OAUTH_WORD.as_ref(),
        NOT_WORD.as_ref(),
        EXPIRED_SOON.as_ref(),
    ) else {
        return false;
    };
    word.find_iter(text).any(|m| {
        let rest = &text[m.end()..];
        let window: String = rest.chars().take(43).collect();
        !not.is_match(&window) && expired.is_match(rest)
    })
}
