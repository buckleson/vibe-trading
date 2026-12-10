//! The bridge: the one MCP server a Claude Code turn can reach, inside
//! HyperTrade (the web's `bridge_host.py` and `approvals.py`, over loopback
//! HTTP instead of a stdio child).
//!
//! A turn opens a [`BridgeTurn`] before its process starts: a listener on
//! `127.0.0.1` with a port and a 256-bit token of its own, serving the
//! turn's tools. The tools are the ones the turn was built with, so what
//! Claude Code may call is exactly what an API-model turn may call.
//!
//! - `server`: the router, the Host, Origin and token checks, the JSON-RPC.
//! - `calls`: the call cap, the two-at-once limit, the Sandbox or Live pin,
//!   and a call that waits for the trader.
//! - `requests`: where a waiting call is decided, once.
//!
//! A tool whose spec needs approval is never run when it arrives. The call
//! waits, the stream shows the card, and the request ends exactly one way:
//! the trader answers, [`Limits::expiry`] passes, or the turn ends. Every end
//! but the trader's Approve is a refusal. The decision is audited before the
//! tool runs.
//!
//! Nothing here holds the app except through the turn's context, which the
//! turn's own task owns and which ends with [`BridgeTurn::close`] (or a
//! drop): the server task is aborted then, never left behind.

mod calls;
mod requests;
mod server;

#[cfg(test)]
mod tests;

pub(crate) use crate::agent::engines::spec::SERVER_NAME;
#[cfg(test)]
pub(crate) use calls::pin_holds;
pub(crate) use calls::Limits;
#[cfg(test)]
pub(crate) use requests::Answer;
pub(crate) use requests::{AnswerError, Requests, Source};

use crate::agent::contract::frames::Frame;
use crate::agent::contract::tool::{AgentTool, ToolCtx};
use crate::agent::engines::cli::stream::BridgeNames;
use crate::security::Secret;
use rand::RngCore;
use std::collections::HashMap;
use std::io;
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::mpsc;
use tokio::task::JoinHandle;
use tokio_util::sync::CancellationToken;

/// Where an order goes: the destination the turn started with.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Destination {
    Sandbox,
    Live,
}

impl Destination {
    pub(crate) fn from_analyze(analyze: bool) -> Destination {
        if analyze {
            Destination::Sandbox
        } else {
            Destination::Live
        }
    }

    pub(crate) fn label(self) -> &'static str {
        match self {
            Destination::Sandbox => "Sandbox",
            Destination::Live => "Live",
        }
    }
}

/// What Claude Code is told to connect to.
#[derive(Debug, Clone)]
pub(crate) struct Mount {
    /// The name the tools sit under (`mcp__<server>__<tool>`).
    pub(crate) server: &'static str,
    pub(crate) url: String,
    pub(crate) token: Secret,
    /// Every tool as Claude Code names it, for `--allowedTools`.
    pub(crate) allowed: Vec<String>,
}

/// How long close waits for the server to finish before it aborts it.
const CLOSE_GRACE: Duration = Duration::from_secs(2);

/// One turn's listener, its tools and what is waiting on the trader.
pub(crate) struct BridgeTurn {
    mount: Mount,
    names: BridgeNames,
    shared: Arc<calls::Shared>,
    cancel: CancellationToken,
    join: Option<JoinHandle<()>>,
}

impl BridgeTurn {
    /// Open the listener for one turn with the production limits.
    pub(crate) async fn open(
        ctx: Arc<ToolCtx>,
        tools: Vec<Arc<dyn AgentTool>>,
        pin: Destination,
        requests: Arc<Requests>,
        events: mpsc::Sender<Frame>,
    ) -> io::Result<BridgeTurn> {
        Self::open_with(ctx, tools, pin, requests, events, Limits::PRODUCTION).await
    }

    /// [`BridgeTurn::open`] with limits of the caller's choosing (a test's
    /// short expiry and small caps).
    pub(crate) async fn open_with(
        ctx: Arc<ToolCtx>,
        tools: Vec<Arc<dyn AgentTool>>,
        pin: Destination,
        requests: Arc<Requests>,
        events: mpsc::Sender<Frame>,
        limits: Limits,
    ) -> io::Result<BridgeTurn> {
        let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0)).await?;
        let port = listener.local_addr()?.port();
        let token = new_token();
        // A child of the run's token: Stop ends the bridge too.
        let cancel = ctx.cancel.child_token();
        let qualified: Vec<(String, String)> = tools
            .iter()
            .map(|t| {
                let bare = t.spec().name.to_string();
                (format!("mcp__{}__{}", SERVER_NAME, bare), bare)
            })
            .collect();
        let mount = Mount {
            server: SERVER_NAME,
            url: format!("http://127.0.0.1:{}/mcp", port),
            token: Secret::new(token.clone()),
            allowed: qualified.iter().map(|(q, _)| q.clone()).collect(),
        };
        let names = BridgeNames {
            server: SERVER_NAME.to_string(),
            tools: qualified.into_iter().collect::<HashMap<_, _>>(),
        };
        let shared = Arc::new(calls::Shared::new(
            ctx,
            tools,
            pin,
            requests,
            events,
            limits,
            cancel.clone(),
        ));
        let app = server::router(shared.clone(), token, port);
        let stop = cancel.clone();
        let join = tokio::spawn(async move {
            let served = axum::serve(listener, app)
                .with_graceful_shutdown(stop.cancelled_owned())
                .await;
            if let Err(e) = served {
                tracing::warn!("The Claude Code bridge listener stopped: {}", e);
            }
        });
        Ok(BridgeTurn {
            mount,
            names,
            shared,
            cancel,
            join: Some(join),
        })
    }

    pub(crate) fn mount(&self) -> &Mount {
        &self.mount
    }

    pub(crate) fn names(&self) -> BridgeNames {
        self.names.clone()
    }

    /// End the bridge: refuse everything still waiting for the trader (its
    /// audit row and resolved frame included), stop the listener, and wait
    /// up to two seconds for it before aborting it.
    pub(crate) async fn close(mut self, source: Source) {
        self.cancel.cancel();
        self.shared.end_waiting(source).await;
        if let Some(mut join) = self.join.take() {
            if tokio::time::timeout(CLOSE_GRACE, &mut join).await.is_err() {
                join.abort();
            }
        }
    }
}

impl Drop for BridgeTurn {
    fn drop(&mut self) {
        self.cancel.cancel();
        if let Some(join) = self.join.take() {
            join.abort();
        }
    }
}

fn new_token() -> String {
    let mut bytes = [0u8; 32];
    rand::rngs::OsRng.fill_bytes(&mut bytes);
    hex::encode(bytes)
}
