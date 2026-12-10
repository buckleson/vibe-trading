//! The turn itself: from the first frame to the stored run.
//!
//! One task owns the stream. It opens the run folder, the bridge and the
//! child, then waits on the child's stdout, the bridge's frames (a waiting
//! approval and how it ended), a stop and the turn's time limit. Whatever
//! ends it, the same sequence runs: the child's whole tree is killed, the
//! bridge is closed (it refuses whatever still waits for the trader and says
//! so), the last frames go out, the run folder is removed, and the run and
//! its words are stored. Only this task writes to the stream, so the order
//! of frames is one order.

use super::history::stdin_text;
use super::EngineTurn;
use crate::agent::contract::frames::{DoneReason, ErrorKind, Frame, WireId};
use crate::agent::contract::tool::ToolCtx;
use crate::agent::engines::bridge::{BridgeTurn, Source};
use crate::agent::engines::cli::folder::RunFolder;
use crate::agent::engines::cli::launch::{prepare, LaunchSpec};
use crate::agent::engines::cli::process::{LineRead, TurnProcess};
use crate::agent::engines::cli::stream::{words, End, Mapper};
use crate::agent::engines::probe::StartError;
use crate::agent::run::output::FrameOut;
use crate::agent::run::{open_run, record_external_turn, CLOSING_MESSAGE, TURN_TOO_LONG_MESSAGE};
use genai::chat::ChatMessage;
use std::time::Duration;
use tokio::sync::mpsc;

/// Frames the bridge may have waiting for this task.
const EVENTS_CAPACITY: usize = 16;

/// How long a child that has said its last word is given to exit by itself.
const EXIT_GRACE: Duration = Duration::from_secs(2);

const FILES_FAILED: &str = "HyperTrade cannot prepare a private folder for Claude Code. \
     Check the disk and the folder permissions on this computer, then try again.";

const BRIDGE_FAILED: &str =
    "HyperTrade could not open the connection Claude Code uses for its tools. Try again.";

/// What a child that never started is told, in the trader's words.
fn start_failure(e: StartError) -> &'static str {
    match e {
        StartError::NotFound => {
            "Claude Code was not found. Press Re-check in Agent settings, then try once more."
        }
        StartError::Permission => {
            "HyperTrade is not allowed to run Claude Code. Check that program's permissions, then try again."
        }
        StartError::Failed => {
            "HyperTrade could not start Claude Code. Check that it starts in a terminal on this computer, then try again."
        }
    }
}

/// Everything alive for one turn. Dropping it ends it.
struct Running {
    folder: RunFolder,
    bridge: BridgeTurn,
    process: TurnProcess,
    mapper: Mapper,
}

/// How the supervising loop ended.
enum Ending {
    /// The CLI's own `result` line ended the turn; its frames went out.
    Finished,
    /// The launch check refused the turn; its frames went out.
    Refused,
    /// The CLI closed its output without a `result`.
    Exited,
    /// The CLI used something that is not HyperTrade's: the reason, for the log.
    Violation(String),
    /// A line or the whole output passed its bound.
    TooMuch,
    TimedOut,
    /// Stop, a sign-out, a lock, a quit, or the client going away.
    Cancelled,
}

/// The stream, with what a turn does to every frame it sends.
struct Sink<'a> {
    out: &'a mut FrameOut,
    ctx: &'a ToolCtx,
    /// The reason of the last `done` sent.
    done: DoneReason,
}

impl Sink<'_> {
    /// Sends a frame; after a successful tool result, the renderings the
    /// tool left for the page (charts, cards, chart commands).
    async fn send(&mut self, frame: Frame) {
        let drain = matches!(frame, Frame::ToolEnd { ok: true, .. });
        if let Frame::Done { reason } = &frame {
            self.done = *reason;
        }
        self.out.send(frame).await;
        if drain {
            for rendering in self.ctx.viz.drain() {
                self.out.send(rendering).await;
            }
        }
    }

    async fn failed(&mut self, message: &str, kind: ErrorKind) {
        self.send(Frame::Error {
            message: message.to_string(),
            kind,
        })
        .await;
        self.send(Frame::Done {
            reason: DoneReason::Incomplete,
        })
        .await;
    }
}

/// Runs one Claude Code turn to its end, sending frames into `out`, then
/// stores the run.
pub(crate) async fn drive(turn: EngineTurn, mut out: FrameOut) {
    let ctx = turn.ctx.clone();
    open_run(&ctx).await;
    out.send(Frame::Start {
        run_id: ctx.run_id.clone(),
        session_id: ctx.session_id.clone(),
        conversation_id: ctx.conversation_id.map(WireId::Number).unwrap_or_default(),
        user_message_id: turn.user_message_id.clone(),
    })
    .await;
    let gone = out.gone();
    let (events_tx, mut events) = mpsc::channel(EVENTS_CAPACITY);
    let started = start_running(&turn, events_tx).await;
    let mut sink = Sink {
        out: &mut out,
        ctx: &ctx,
        done: DoneReason::Incomplete,
    };
    let stored = match started {
        Ok(mut running) => {
            let ending = supervise(&mut running, &mut sink, &mut events, gone).await;
            conclude(ending, running, &mut sink, &mut events).await
        }
        Err(sentence) => {
            sink.failed(sentence, ErrorKind::Config).await;
            DoneReason::Incomplete
        }
    };
    let answer = out.recorder.content().to_string();
    let mut messages = vec![ChatMessage::user(turn.message.clone())];
    if !answer.is_empty() {
        messages.push(ChatMessage::assistant(answer));
    }
    // The permit is held to here: a new turn may start only after this one is gone.
    let permit = turn.permit;
    record_external_turn(&ctx, stored, &messages, out).await;
    drop(permit);
}

/// The run folder, the bridge and the child. The sentence when one fails.
async fn start_running(
    turn: &EngineTurn,
    events: mpsc::Sender<Frame>,
) -> Result<Running, &'static str> {
    let (root, run_id) = (turn.root.clone(), turn.ctx.run_id.clone());
    let folder = tokio::task::spawn_blocking(move || RunFolder::create(&root, &run_id))
        .await
        .map_err(|e| {
            tracing::error!("Creating the Claude Code run folder failed: {}", e);
            FILES_FAILED
        })?
        .map_err(|e| {
            tracing::warn!("The Claude Code run folder could not be created: {}", e);
            FILES_FAILED
        })?;
    let bridge = BridgeTurn::open(
        turn.ctx.clone(),
        turn.tools.clone(),
        turn.pin,
        turn.ctx.app.agent.engines().requests(),
        events,
    )
    .await
    .map_err(|e| {
        tracing::warn!("The Claude Code bridge could not open: {}", e);
        BRIDGE_FAILED
    })?;
    match spawn_child(turn, &folder, &bridge) {
        Ok(process) => {
            let mapper = Mapper::new(bridge.names());
            Ok(Running {
                folder,
                bridge,
                process,
                mapper,
            })
        }
        Err(sentence) => {
            bridge.close(Source::TurnEnd).await;
            Err(sentence)
        }
    }
}

fn spawn_child(
    turn: &EngineTurn,
    folder: &RunFolder,
    bridge: &BridgeTurn,
) -> Result<TurnProcess, &'static str> {
    let search_path = std::env::join_paths(turn.ready.search_path.iter()).unwrap_or_default();
    let launch = prepare(
        &LaunchSpec {
            argv0: &turn.ready.argv,
            search_path: &search_path,
            source_env: &turn.ready.env,
            mount: bridge.mount(),
            system_prompt: &turn.system_prompt,
            effort: turn.effort.as_deref(),
            platform: turn.ready.platform,
        },
        folder,
    )
    .map_err(|e| {
        tracing::warn!("The Claude Code launch files could not be written: {}", e);
        FILES_FAILED
    })?;
    let input = stdin_text(&turn.history, &turn.message);
    TurnProcess::spawn(&launch, &input).map_err(start_failure)
}

/// Waits on the child, the bridge, a stop and the time limit until one ends
/// the turn.
async fn supervise(
    running: &mut Running,
    sink: &mut Sink<'_>,
    events: &mut mpsc::Receiver<Frame>,
    gone: impl std::future::Future<Output = ()>,
) -> Ending {
    let cancel = sink.ctx.cancel.clone();
    let deadline = tokio::time::sleep(sink.ctx.app.agent.turn_limit());
    tokio::pin!(deadline, gone);
    loop {
        tokio::select! {
            biased;
            _ = cancel.cancelled() => return Ending::Cancelled,
            _ = &mut gone => {
                tracing::info!("Agent stream client disconnected; cancelling run {}", sink.ctx.run_id);
                cancel.cancel();
                return Ending::Cancelled;
            }
            _ = &mut deadline => {
                cancel.cancel();
                return Ending::TimedOut;
            }
            Some(frame) = events.recv() => sink.send(frame).await,
            read = running.process.next_line() => {
                if let Some(ending) = on_read(read, &mut running.mapper, sink).await {
                    return ending;
                }
            }
        }
    }
}

async fn on_read(read: LineRead, mapper: &mut Mapper, sink: &mut Sink<'_>) -> Option<Ending> {
    match read {
        LineRead::Line(line) => {
            let step = mapper.on_line(&line);
            for frame in step.frames {
                sink.send(frame).await;
            }
            match step.end? {
                End::Finished => Some(Ending::Finished),
                End::Refused => Some(Ending::Refused),
                End::Violation(why) => Some(Ending::Violation(why)),
            }
        }
        LineRead::Eof => Some(Ending::Exited),
        LineRead::TooLong | LineRead::OverCap => Some(Ending::TooMuch),
    }
}

/// The end sequence, the same for every ending: the child is gone, the
/// bridge refuses what still waits, the last frames go out and the run
/// folder is removed. Returns how the run is stored.
async fn conclude(
    ending: Ending,
    running: Running,
    sink: &mut Sink<'_>,
    events: &mut mpsc::Receiver<Frame>,
) -> DoneReason {
    let Running {
        folder,
        bridge,
        mut process,
        mut mapper,
    } = running;
    tracing::info!(
        "Claude Code turn ending: model={}",
        mapper.model().unwrap_or("not reported")
    );
    let mut exited = Vec::new();
    match &ending {
        Ending::Finished | Ending::Exited => {
            let code = process.finish(EXIT_GRACE).await;
            if matches!(ending, Ending::Exited) {
                if code != Some(0) {
                    tracing::warn!(
                        "Claude Code ended without a result (exit {:?}): {}",
                        code,
                        process.stderr_tail()
                    );
                }
                exited = mapper.on_exit(code);
            }
        }
        _ => process.kill().await,
    }
    close_bridge(bridge, sink, events).await;
    let stored = match ending {
        Ending::Finished | Ending::Refused => sink.done,
        Ending::Exited => {
            for frame in exited {
                sink.send(frame).await;
            }
            sink.done
        }
        Ending::Violation(why) => {
            tracing::warn!(
                "Claude Code left HyperTrade's tools and was kept off: {}",
                why
            );
            sink.ctx.app.agent.engines().keep_off();
            sink.failed(words::KEPT_OFF, ErrorKind::Internal).await;
            DoneReason::Incomplete
        }
        Ending::TooMuch => {
            sink.failed(words::TOO_MUCH_OUTPUT, ErrorKind::Internal)
                .await;
            DoneReason::Incomplete
        }
        Ending::TimedOut => {
            sink.failed(TURN_TOO_LONG_MESSAGE, ErrorKind::Internal)
                .await;
            DoneReason::Incomplete
        }
        Ending::Cancelled => {
            cancelled(sink).await;
            DoneReason::Cancelled
        }
    };
    drop(process);
    drop(folder);
    stored
}

/// A stop says `done`; a quit says why first, as every other turn does.
async fn cancelled(sink: &mut Sink<'_>) {
    if sink.ctx.app.shutdown.is_cancelled() {
        sink.send(Frame::Error {
            message: CLOSING_MESSAGE.into(),
            kind: ErrorKind::Internal,
        })
        .await;
        sink.send(Frame::Done {
            reason: DoneReason::Incomplete,
        })
        .await;
    } else {
        tracing::info!("Agent run was cancelled");
        sink.send(Frame::Done {
            reason: DoneReason::Cancelled,
        })
        .await;
    }
}

/// Closes the bridge while still draining its frames, so a full queue can
/// never hold the close back, then sends whatever is left in it.
async fn close_bridge(bridge: BridgeTurn, sink: &mut Sink<'_>, events: &mut mpsc::Receiver<Frame>) {
    let closing = bridge.close(Source::TurnEnd);
    tokio::pin!(closing);
    loop {
        tokio::select! {
            _ = &mut closing => break,
            Some(frame) = events.recv() => sink.send(frame).await,
        }
    }
    while let Ok(frame) = events.try_recv() {
        sink.send(frame).await;
    }
}
