//! One `tools/call` the bridge accepted: counted against the turn's cap,
//! run two at a time, and, for a tool that needs the trader's approval,
//! held until the trader answers.
//!
//! The order of a gated call is fixed: its arguments are checked, the
//! Sandbox or Live pin is checked, the request is parked and the card
//! shown, then the call waits. When the request ends the decision is
//! audited before anything else, the resolved frame is sent, the pin is
//! checked again, and only an Approve runs the tool. The risk guard still
//! runs inside the order tool.

use super::requests::{Answer, Requests, Source};
use super::Destination;
use crate::agent::contract::approval::{Decision, DecisionScope};
use crate::agent::contract::frames::Frame;
use crate::agent::contract::tool::{AgentTool, ToolCtx, ToolOutcome};
use crate::agent::run::calls::run_checked;
use crate::agent::tool_guard::{self, missing_arguments, read_arguments};
use crate::agent::tools::orders::MUTATING_TOOLS;
use crate::services::core::{analyze_mode, ANALYZE_MODE_UNREADABLE};
use crate::state::AppState;
use parking_lot::Mutex;
use serde_json::{Map, Value};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::{mpsc, Semaphore};
use tokio_util::sync::CancellationToken;

/// What one turn's bridge allows. Injectable so a test can shorten it.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Limits {
    /// Calls accepted in one turn.
    pub(crate) max_calls: usize,
    /// Calls running at once.
    pub(crate) in_flight: usize,
    /// How long a request waits for the trader.
    pub(crate) expiry: Duration,
    /// The largest request body.
    pub(crate) max_body: usize,
    /// Requests the listener serves at once.
    pub(crate) connections: usize,
}

impl Limits {
    pub(crate) const PRODUCTION: Limits = Limits {
        max_calls: crate::agent::run::TOOL_CALL_LIMIT,
        in_flight: 2,
        expiry: Duration::from_secs(300),
        max_body: 1024 * 1024,
        connections: 8,
    };
}

const CALL_LIMIT_TEXT: &str = "This reply has used all {limit} of its tool calls, so {name} was not run. Answer from what the earlier calls returned, and say what is missing.";
const CLOSED_TEXT: &str = "This reply has ended, so {name} was not run.";
const MISSING_TEXT: &str = "{name} is missing {missing}, so the trader was not asked. Call it again with every required argument.";
const ONE_AT_A_TIME_TEXT: &str = "Wait for the trader to answer the order already waiting.";

/// What a call answers: the text and whether it is an error.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Reply {
    pub(crate) text: String,
    pub(crate) is_error: bool,
}

impl Reply {
    fn refused(text: impl Into<String>) -> Reply {
        Reply {
            text: text.into(),
            is_error: true,
        }
    }
}

impl From<ToolOutcome> for Reply {
    fn from(o: ToolOutcome) -> Reply {
        Reply {
            is_error: !o.is_ok(),
            text: o.text().to_string(),
        }
    }
}

/// The request a turn has waiting on the trader, kept so the turn's end can
/// still audit and report it if its call is gone.
struct Waiting {
    request_id: String,
    tool: String,
    args: Map<String, Value>,
}

/// Everything the listener's handlers share for one turn.
pub(crate) struct Shared {
    pub(super) ctx: Arc<ToolCtx>,
    pub(super) tools: Vec<Arc<dyn AgentTool>>,
    pub(super) limits: Limits,
    pin: Destination,
    requests: Arc<Requests>,
    events: mpsc::Sender<Frame>,
    cancel: CancellationToken,
    made: AtomicUsize,
    running: Arc<Semaphore>,
    waiting: Mutex<Option<Waiting>>,
}

/// How a parked call ended, as its own task sees it.
enum Ended {
    Decided(Answer, Source),
    Refused(Source),
    /// The turn's end took the request and answers for it.
    Handled,
}

fn named(text: &str, name: &str) -> String {
    let short: String = name.chars().take(80).collect();
    text.replace("{name}", &short)
}

/// Whether the Sandbox switch is still where the turn found it.
pub(crate) fn pin_holds(app: &AppState, pin: Destination) -> Result<(), String> {
    let now = match analyze_mode(app) {
        Ok(on) => Destination::from_analyze(on),
        Err(_) => return Err(ANALYZE_MODE_UNREADABLE.to_string()),
    };
    if now == pin {
        return Ok(());
    }
    Err(format!(
        "The Sandbox switch moved from {} to {} after this reply started, so nothing was sent. Tell the trader, and ask before sending it again.",
        pin.label(),
        now.label()
    ))
}

fn unit(n: u64, word: &str) -> String {
    format!("{n} {word}{}", if n == 1 { "" } else { "s" })
}

/// A duration the way a trader says it: whole minutes, else seconds.
fn span_text(d: Duration) -> String {
    let secs = d.as_secs();
    if secs >= 60 && secs.is_multiple_of(60) {
        unit(secs / 60, "minute")
    } else {
        unit(secs, "second")
    }
}

fn denial_text(source: Source, note: Option<&str>, expiry: Duration, mutating: bool) -> String {
    let target = if mutating {
        "nothing was sent to the broker"
    } else {
        "nothing was changed"
    };
    match source {
        Source::User => {
            let mut text = format!(
                "The trader declined this request, so {target}. Do not ask again unless the trader asks you to."
            );
            if let Some(note) = note {
                text.push_str(&format!(" The trader added: \"{note}\""));
            }
            text
        }
        Source::Timeout => {
            let span = span_text(expiry);
            format!("The trader did not answer within {span}, so the request expired and {target}. Say that it expired; do not ask again unless the trader asks you to.")
        }
        Source::TurnEnd => format!("This reply ended before the trader answered, so {target}."),
    }
}

impl Shared {
    pub(super) fn new(
        ctx: Arc<ToolCtx>,
        tools: Vec<Arc<dyn AgentTool>>,
        pin: Destination,
        requests: Arc<Requests>,
        events: mpsc::Sender<Frame>,
        limits: Limits,
        cancel: CancellationToken,
    ) -> Shared {
        Shared {
            ctx,
            tools,
            pin,
            requests,
            events,
            cancel,
            made: AtomicUsize::new(0),
            running: Arc::new(Semaphore::new(limits.in_flight.max(1))),
            waiting: Mutex::new(None),
            limits,
        }
    }

    /// Run one `tools/call`.
    pub(crate) async fn call(self: &Arc<Self>, name: &str, raw: &Value) -> Reply {
        if self.cancel.is_cancelled() {
            return Reply::refused(named(CLOSED_TEXT, name));
        }
        let made = self.made.fetch_add(1, Ordering::SeqCst) + 1;
        if made > self.limits.max_calls {
            let text = CALL_LIMIT_TEXT.replace("{limit}", &self.limits.max_calls.to_string());
            return Reply::refused(named(&text, name));
        }
        let Some(tool) = self.tools.iter().find(|t| t.spec().name == name).cloned() else {
            return Reply::refused(tool_guard::UNKNOWN_TOOL);
        };
        let args = match read_arguments(raw) {
            Ok(a) => a,
            Err(message) => return Reply::refused(message),
        };
        if tool.spec().needs_approval {
            self.gated(&tool, args).await
        } else {
            self.run(&tool, args).await
        }
    }

    async fn run(&self, tool: &Arc<dyn AgentTool>, args: Map<String, Value>) -> Reply {
        let permit = tokio::select! {
            p = self.running.clone().acquire_owned() => p,
            _ = self.cancel.cancelled() => return Reply::refused(named(CLOSED_TEXT, tool.spec().name)),
        };
        let Ok(_permit) = permit else {
            return Reply::refused(named(CLOSED_TEXT, tool.spec().name));
        };
        // Closing the bridge drops a running call, so its connection ends
        // with it; a call allowed just as the turn ended never starts.
        tokio::select! {
            biased;
            _ = self.cancel.cancelled() => Reply::refused(named(CLOSED_TEXT, tool.spec().name)),
            outcome = run_checked(&self.ctx, tool, args) => outcome.into(),
        }
    }

    async fn gated(self: &Arc<Self>, tool: &Arc<dyn AgentTool>, args: Map<String, Value>) -> Reply {
        let spec = tool.spec();
        let missing = missing_arguments(&spec.parameters, &args);
        if !missing.is_empty() {
            let text = named(MISSING_TEXT, spec.name).replace("{missing}", &missing.join(", "));
            return Reply::refused(text);
        }
        let mutating = MUTATING_TOOLS.contains(&spec.name);
        if mutating {
            if let Err(text) = pin_holds(&self.ctx.app, self.pin) {
                return Reply::refused(text);
            }
        }
        let card = tool.card_args(&args);
        let request_id = format!("rq_{}", uuid::Uuid::new_v4().simple());
        {
            let mut slot = self.waiting.lock();
            if slot.is_some() {
                return Reply::refused(ONE_AT_A_TIME_TEXT);
            }
            *slot = Some(Waiting {
                request_id: request_id.clone(),
                tool: spec.name.to_string(),
                args: card.clone(),
            });
        }
        let rx = self
            .requests
            .park(&self.ctx.run_id, &self.ctx.user_id, &request_id);
        let shown = self.show(spec.name, &request_id, card, mutating).await;
        if !shown {
            self.requests.take(&request_id);
            self.release(&request_id);
            return Reply::refused(named(CLOSED_TEXT, spec.name));
        }
        let mut guard = WaitGuard {
            shared: self.clone(),
            request_id: request_id.clone(),
            armed: true,
        };
        let ended = self.wait(&request_id, rx).await;
        guard.armed = false;
        self.finish(tool, args, &request_id, ended, mutating).await
    }

    /// Send the card's frame. False when nobody can see it, which ends the
    /// request on the spot.
    async fn show(
        &self,
        tool: &str,
        request_id: &str,
        args: Map<String, Value>,
        mutating: bool,
    ) -> bool {
        let expires_at = chrono::Utc::now().timestamp_millis() as f64 / 1000.0
            + self.limits.expiry.as_secs_f64();
        self.emit(Frame::EngineRequest {
            run_id: self.ctx.run_id.clone(),
            request_id: request_id.to_string(),
            kind: if mutating { "order" } else { "action" }.into(),
            tool: tool.to_string(),
            server: None,
            args,
            summary: String::new(),
            missing: Vec::new(),
            expires_at,
            paper: mutating && self.pin == Destination::Sandbox,
            answered_by: None,
        })
        .await
    }

    async fn wait(
        &self,
        request_id: &str,
        mut rx: tokio::sync::oneshot::Receiver<Answer>,
    ) -> Ended {
        let ended = tokio::select! {
            r = &mut rx => return Self::answered(r),
            _ = tokio::time::sleep(self.limits.expiry) => Source::Timeout,
            _ = self.cancel.cancelled() => Source::TurnEnd,
        };
        if self.requests.take(request_id) {
            return Ended::Refused(ended);
        }
        // Lost the race: the trader's answer is already there.
        Self::answered(rx.await)
    }

    fn answered(r: Result<Answer, tokio::sync::oneshot::error::RecvError>) -> Ended {
        match r {
            Ok(answer) => Ended::Decided(answer, Source::User),
            Err(_) => Ended::Handled,
        }
    }

    /// Audit the decision, report it, and run or refuse the call.
    async fn finish(
        &self,
        tool: &Arc<dyn AgentTool>,
        args: Map<String, Value>,
        request_id: &str,
        ended: Ended,
        mutating: bool,
    ) -> Reply {
        let (allow, source, note) = match ended {
            // The turn's end took the request and audits it itself.
            Ended::Handled => {
                return Reply::refused(denial_text(
                    Source::TurnEnd,
                    None,
                    self.limits.expiry,
                    mutating,
                ));
            }
            Ended::Decided(a, s) => (a.allow, s, a.note),
            Ended::Refused(s) => (false, s, None),
        };
        // An Approve for a switch that has moved is audited as such, so the
        // trail never reads as approved and sent.
        let moved = if allow && mutating {
            pin_holds(&self.ctx.app, self.pin).err()
        } else {
            None
        };
        let audit_note = match &moved {
            Some(why) => Some(format!("not sent: {why}")),
            None => note.clone(),
        };
        let waiting = self.waiting.lock().take();
        if let Some(w) = waiting.filter(|w| w.request_id == request_id) {
            self.settle(&w, allow, source, audit_note.as_deref()).await;
        }
        if !allow {
            let text = denial_text(source, note.as_deref(), self.limits.expiry, mutating);
            return Reply::refused(text);
        }
        if let Some(why) = moved {
            return Reply::refused(why);
        }
        if mutating {
            if let Err(text) = pin_holds(&self.ctx.app, self.pin) {
                return Reply::refused(text);
            }
        }
        self.run(tool, args).await
    }

    fn release(&self, request_id: &str) {
        let mut slot = self.waiting.lock();
        if slot.as_ref().is_some_and(|w| w.request_id == request_id) {
            *slot = None;
        }
    }

    /// The audit row first, then the frame that clears the card.
    async fn settle(&self, w: &Waiting, allow: bool, source: Source, note: Option<&str>) {
        let scope = DecisionScope {
            conversation_id: self.ctx.conversation_id,
            run_id: self.ctx.run_id.clone(),
            actor: match source {
                Source::User => self.ctx.user_id.clone(),
                other => other.as_str().to_string(),
            },
            note: note.map(str::to_string),
        };
        let decision = Decision {
            tool_call_id: w.request_id.clone(),
            tool_name: w.tool.clone(),
            args: w.args.clone(),
            approved: allow,
        };
        let hook = self.ctx.app.agent.approvals();
        hook.decided(&self.ctx.app, &scope, &[decision]).await;
        self.emit(Frame::EngineRequestResolved {
            run_id: self.ctx.run_id.clone(),
            request_id: w.request_id.clone(),
            decision: if allow { "allow" } else { "deny" }.into(),
            source: source.as_str().into(),
        })
        .await;
    }

    /// The turn is ending: refuse a request whose call is no longer there
    /// to do it (its connection closed with the process).
    pub(super) async fn end_waiting(&self, source: Source) {
        let ended = self.requests.end_run(&self.ctx.run_id);
        if ended.is_empty() {
            return;
        }
        let waiting = self.waiting.lock().take();
        if let Some(w) = waiting.filter(|w| ended.contains(&w.request_id)) {
            self.settle(&w, false, source, None).await;
        }
    }

    async fn emit(&self, frame: Frame) -> bool {
        matches!(
            tokio::time::timeout(Duration::from_secs(2), self.events.send(frame)).await,
            Ok(Ok(()))
        )
    }
}

/// Settles a waiting call whose connection went away before it was decided:
/// the request ends as the turn's, is audited and reported once, and the
/// turn's one waiting place is freed.
struct WaitGuard {
    shared: Arc<Shared>,
    request_id: String,
    armed: bool,
}

impl Drop for WaitGuard {
    fn drop(&mut self) {
        if !self.armed {
            return;
        }
        let shared = self.shared.clone();
        shared.requests.take(&self.request_id);
        let waiting = shared.waiting.lock().take();
        let Some(w) = waiting.filter(|w| w.request_id == self.request_id) else {
            return;
        };
        if let Ok(runtime) = tokio::runtime::Handle::try_current() {
            // Short and bounded: one audit write and one frame with a timeout.
            runtime.spawn(async move { shared.settle(&w, false, Source::TurnEnd, None).await });
        }
    }
}
