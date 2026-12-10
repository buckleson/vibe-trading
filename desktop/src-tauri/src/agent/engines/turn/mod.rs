//! One chat turn answered by Claude Code (the web's `engines/run.py`, made
//! a task the app owns).
//!
//! - `ready`: whether Claude Code may answer now, and the sentence if not.
//! - `history`: the conversation so far, as text at the head of the message.
//! - `drive`: the turn itself: the run folder, the bridge, the child, the
//!   frames, and the end sequence every way a turn can finish.
//!
//! [`start`] does everything that can answer as an HTTP error before the
//! stream opens (the request's fields, readiness, the folder, the place for
//! one more turn, the conversation, the tools, the Sandbox or Live pin) and
//! then hands the turn to [`drive::drive`] as a task registered with the
//! run registry, so Stop, a sign-out, a lock and a quit end it like any
//! other turn.
//!
//! The turn is built from the same reads as an API-model turn
//! (`chat::build::turn_parts`): the same tools, system prompt and history.
//! Only the model is Claude Code's own.

mod drive;
pub(crate) mod history;
pub(crate) mod ready;

#[cfg(test)]
pub(crate) mod tests;

use super::bridge::Destination;
use super::cli::folder::{scratch_root, sweep_left_behind, LEFT_BEHIND_AGE};
use super::probe::user_home;
use super::scratch_dir;
use crate::agent::chat::build::{self, Turnkey};
use crate::agent::chat::request;
use crate::agent::chat::{Caller, Refusal, Streaming};
use crate::agent::contract::frames::WireId;
use crate::agent::contract::tool::{AgentTool, Surface, ToolCtx};
use crate::agent::run::output::{FrameOut, QUEUE_CAPACITY};
use crate::agent::stream::Slot;
use crate::services::core::{analyze_mode, ANALYZE_MODE_UNREADABLE};
use crate::state::AppState;
use genai::chat::ChatMessage;
use ready::Ready;
use serde_json::{json, Map, Value};
use std::path::PathBuf;
use std::sync::Arc;
use tokio::sync::{mpsc, OwnedSemaphorePermit};

/// What a text-only engine says to a surface it does not serve.
const CHAT_ONLY: &str =
    "Claude Code answers in the Agent chat. Choose a model for voice and the chart panel.";

/// What an attachment is told.
const TEXT_ONLY: &str =
    "Claude Code chats in HyperTrade take text only. Remove the file, or choose another model.";

/// A third chat while two are being answered.
const TWO_AT_ONCE: &str = "Claude Code is already answering two chats. Wait for one to finish.";

/// Everything one Claude Code turn needs, built before its stream opens.
pub(crate) struct EngineTurn {
    pub(crate) ctx: Arc<ToolCtx>,
    pub(crate) tools: Vec<Arc<dyn AgentTool>>,
    pub(crate) system_prompt: String,
    /// Earlier turns, replayed; only their words reach Claude Code.
    pub(crate) history: Vec<ChatMessage>,
    /// The trader's message.
    pub(crate) message: String,
    pub(crate) effort: Option<String>,
    pub(crate) ready: Ready,
    /// Where an order goes: the destination when the message was sent.
    pub(crate) pin: Destination,
    pub(crate) user_message_id: WireId,
    pub(crate) root: PathBuf,
    /// One of the two places for a running turn; released when the turn ends.
    pub(crate) permit: OwnedSemaphorePermit,
}

fn config_refusal(message: impl Into<String>) -> Refusal {
    Refusal::new(409, message, Some(json!({"kind": "config"})))
}

/// The request's own fields: refused (400) before anything else is looked at.
struct Input {
    message: String,
    effort: Option<String>,
    web_search: bool,
}

fn input_of(body: &Map<String, Value>) -> Result<Input, Refusal> {
    let message = request::message_of(body)?;
    if request::surface_of(body)? != Surface::Chat {
        return Err(Refusal::bad_request(CHAT_ONLY));
    }
    let has_files = match body.get("attachments") {
        None | Some(Value::Null) => false,
        Some(Value::Array(files)) => !files.is_empty(),
        Some(_) => true,
    };
    if has_files {
        return Err(Refusal::bad_request(TEXT_ONLY));
    }
    Ok(Input {
        message,
        effort: request::effort_of(body)?,
        web_search: request::web_search_of(body),
    })
}

/// The Sandbox or Live switch as it is now. An unreadable switch refuses a
/// turn that may trade, and leaves one that cannot on Live, where no order
/// can be sent anyway.
fn pin_of(app: &AppState, trading: bool) -> Result<Destination, Refusal> {
    match analyze_mode(app) {
        Ok(analyze) => Ok(Destination::from_analyze(analyze)),
        Err(_) if trading => Err(config_refusal(ANALYZE_MODE_UNREADABLE)),
        Err(_) => Ok(Destination::Live),
    }
}

/// A place to run, found: the copy to start, the private root and a turn slot.
struct Admitted {
    ready: Ready,
    root: PathBuf,
    permit: OwnedSemaphorePermit,
}

async fn admit(app: &Arc<AppState>) -> Result<Admitted, Refusal> {
    let engines = app.agent.engines();
    let ready = engines
        .ready(&scratch_dir(&app.data_dir))
        .map_err(config_refusal)?;
    let home = user_home(&ready.env, ready.platform);
    let data_dir = app.data_dir.clone();
    let root = tokio::task::spawn_blocking(move || {
        let root = scratch_root(&data_dir, home.as_deref())?;
        sweep_left_behind(&root, LEFT_BEHIND_AGE);
        Ok(root)
    })
    .await
    .map_err(|e| {
        tracing::error!("Preparing the Claude Code folder failed: {}", e);
        Refusal::new(500, "Could not start the agent", None)
    })?
    .map_err(|refused: super::shim::Refused| config_refusal(refused.sentence))?;
    let permit = engines
        .admit_turn()
        .ok_or_else(|| Refusal::new(429, TWO_AT_ONCE, Some(json!({"kind": "busy"}))))?;
    Ok(Admitted {
        ready,
        root,
        permit,
    })
}

/// `POST /agent/api/chat/stream` with `engine: "claude_code"`: one turn
/// answered by Claude Code, as the frames of any other turn plus the
/// requests that wait for the trader's approval.
pub(crate) async fn start(
    app: &Arc<AppState>,
    caller: &Caller,
    body: Map<String, Value>,
    slot: Slot,
) -> Result<Streaming, Refusal> {
    let input = input_of(&body)?;
    let admitted = admit(app).await?;
    let api_key = build::api_key_only(app).await?;
    let (conversation, opened_here) =
        build::conversation_for(app, caller, &body, &input.message, Surface::Chat).await?;
    let lines = request::runtime_lines(body.get("chart_context"));
    let key = Turnkey {
        caller: caller.clone(),
        conversation: conversation.clone(),
        surface: Surface::Chat,
        api_key,
        operator_message: input.message.clone(),
        trading_asked: request::trading_asked(&body),
        web_search: input.web_search,
        chart_context: body
            .get("chart_context")
            .and_then(Value::as_object)
            .cloned(),
        runtime_lines: lines.clone(),
        model_id: None,
        effort: input.effort.clone(),
        require_vision: false,
        resuming: false,
    };
    let built = match build::turn_parts(app, &key).await {
        Ok(parts) => pin_of(app, parts.ctx.caps.trading_enabled).map(|pin| (parts, pin)),
        Err(r) => Err(r),
    };
    let (parts, pin) = match built {
        Ok(built) => built,
        Err(r) => {
            if opened_here {
                build::discard_conversation(app, conversation.id, &caller.user).await;
            }
            return Err(r);
        }
    };
    let notices = request::run_options_notice(
        input.effort.as_deref(),
        &lines,
        input.web_search,
        Vec::new(),
    );
    let user_row = build::store_user_message(app, conversation.id, &input.message, notices).await;
    let turn = EngineTurn {
        ctx: Arc::new(parts.ctx),
        tools: parts.tools,
        system_prompt: parts.system_prompt,
        history: parts.history,
        message: input.message,
        effort: input.effort,
        ready: admitted.ready,
        pin,
        user_message_id: user_row.map(WireId::Number).unwrap_or_default(),
        root: admitted.root,
        permit: admitted.permit,
    };
    Ok(launch(app, turn, &caller.session, slot))
}

/// Spawn the turn as a task the app owns; the route streams its frames.
fn launch(app: &Arc<AppState>, turn: EngineTurn, session: &str, slot: Slot) -> Streaming {
    let (tx, rx) = mpsc::channel(QUEUE_CAPACITY);
    let guard = app
        .agent
        .runs()
        .register(&turn.ctx.run_id, session, turn.ctx.cancel.clone());
    let out = FrameOut::new(tx, turn.ctx.cancel.clone());
    app.spawn(async move {
        let _registered = guard;
        drive::drive(turn, out).await;
    });
    Streaming { frames: rx, slot }
}
