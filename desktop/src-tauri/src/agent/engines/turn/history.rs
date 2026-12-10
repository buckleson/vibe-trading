//! The conversation so far, as text for a Claude Code turn.
//!
//! There is no `--resume`: every turn is a fresh process, so what was said
//! before goes in at the head of its message. It is context only, never put
//! in the system prompt, and holds text alone (tool calls and their results
//! stay out), newest last, cut to a bound from its oldest end.

use genai::chat::{ChatMessage, ChatRole};

/// The most characters of earlier conversation a turn carries.
pub(crate) const MAX_TRANSCRIPT_CHARS: usize = 24_000;

/// The label that tells the CLI the lines below it are not an instruction.
pub(crate) const HEADING: &str = "EARLIER IN THIS CONVERSATION (context only)";

/// The words of `history`, one `Trader:` or `Assistant:` line group per
/// message, at most `max_chars` of them, keeping the newest. Empty when
/// there is nothing to say.
pub(crate) fn transcript(history: &[ChatMessage], max_chars: usize) -> String {
    let mut kept: Vec<String> = Vec::new();
    let mut used = 0usize;
    for message in history.iter().rev() {
        let who = match message.role {
            ChatRole::User => "Trader",
            ChatRole::Assistant => "Assistant",
            _ => continue,
        };
        let Some(text) = message
            .content
            .joined_texts()
            .filter(|t| !t.trim().is_empty())
        else {
            continue;
        };
        let entry = format!("{who}: {}", text.trim());
        let size = entry.chars().count();
        if used + size <= max_chars {
            used += size;
            kept.push(entry);
            continue;
        }
        if kept.is_empty() {
            // One message alone is longer than the room: its end is what
            // the next question most likely follows.
            let tail: String = entry.chars().skip(size - max_chars).collect();
            kept.push(tail);
        }
        break;
    }
    kept.reverse();
    kept.join("\n\n")
}

/// What goes to the CLI's stdin: the earlier conversation under its
/// heading, when there is one, then the trader's message.
pub(crate) fn stdin_text(history: &[ChatMessage], message: &str) -> String {
    let earlier = transcript(history, MAX_TRANSCRIPT_CHARS);
    if earlier.is_empty() {
        return message.to_string();
    }
    format!("{HEADING}\n{earlier}\n\nTHE TRADER'S MESSAGE NOW\n{message}")
}
