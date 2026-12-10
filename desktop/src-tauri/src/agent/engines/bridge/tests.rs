//! Bridge tests: a real listener on 127.0.0.1, reached with reqwest (no
//! proxy: the sandbox's HTTPS_PROXY must not carry loopback) and, where a
//! header has to be exactly what a test says, with raw TCP. A spy approval
//! hook and spy tools write one journal, so the order "decided, then ran"
//! is read off it rather than assumed.

use super::{AnswerError, BridgeTurn, Destination, Limits, Requests, Source, SERVER_NAME};
use crate::agent::contract::approval::{ApprovalHook, Decision, DecisionScope};
use crate::agent::contract::frames::Frame;
use crate::agent::contract::tool::{
    AgentTool, Capabilities, Surface, ToolCtx, ToolOutcome, ToolSpec,
};
use crate::agent::contract::viz::VizSink;
use crate::agent::tool_guard::UNKNOWN_TOOL;
use crate::brokers::BrokerRegistry;
use crate::security::Secret;
use crate::state::testing::{build, TestCtx};
use crate::state::AppState;
use async_trait::async_trait;
use parking_lot::Mutex;
use serde_json::{json, Map, Value};
use std::borrow::Cow;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;

const RUN: &str = "run-1";
const USER: &str = "trader";
const LONG: Duration = Duration::from_secs(30);

// ---- the journal, the spy hook and the spy tools ----

#[derive(Debug, Clone, PartialEq)]
enum Entry {
    Decided {
        request_id: String,
        tool: String,
        approved: bool,
        actor: String,
        note: Option<String>,
        run_id: String,
        conversation_id: Option<i64>,
        args: Map<String, Value>,
    },
    Abandoned(String),
    Ran {
        tool: String,
        args: Map<String, Value>,
    },
    Finished(String),
    Dropped(String),
}

type Journal = Arc<Mutex<Vec<Entry>>>;

struct SpyHook(Journal);

#[async_trait]
impl ApprovalHook for SpyHook {
    async fn decided(&self, _app: &Arc<AppState>, scope: &DecisionScope, decisions: &[Decision]) {
        let mut journal = self.0.lock();
        for d in decisions {
            journal.push(Entry::Decided {
                request_id: d.tool_call_id.clone(),
                tool: d.tool_name.clone(),
                approved: d.approved,
                actor: scope.actor.clone(),
                note: scope.note.clone(),
                run_id: scope.run_id.clone(),
                conversation_id: scope.conversation_id,
                args: d.args.clone(),
            });
        }
    }

    async fn abandoned(&self, _app: &Arc<AppState>, run_id: &str) {
        self.0.lock().push(Entry::Abandoned(run_id.to_string()));
    }
}

#[derive(Default)]
struct Gauge {
    now: AtomicUsize,
    most: AtomicUsize,
}

#[derive(Clone, Copy)]
enum Act {
    Echo,
    Retry,
    Panic,
    Slow(Duration),
    Count,
}

struct Spy {
    spec: ToolSpec,
    act: Act,
    journal: Journal,
    gauge: Arc<Gauge>,
}

/// Writes `Dropped` unless the slow tool reached its end.
struct Watch {
    journal: Journal,
    name: &'static str,
    done: bool,
}

impl Drop for Watch {
    fn drop(&mut self) {
        let entry = if self.done {
            Entry::Finished(self.name.into())
        } else {
            Entry::Dropped(self.name.into())
        };
        self.journal.lock().push(entry);
    }
}

#[async_trait]
impl AgentTool for Spy {
    fn spec(&self) -> &ToolSpec {
        &self.spec
    }

    async fn call(&self, _ctx: &ToolCtx, args: Map<String, Value>) -> ToolOutcome {
        self.journal.lock().push(Entry::Ran {
            tool: self.spec.name.into(),
            args: args.clone(),
        });
        match self.act {
            Act::Echo => ToolOutcome::json(&Value::Object(args)),
            Act::Retry => ToolOutcome::Retry("The 'symbol' argument is invalid: use INFY.".into()),
            Act::Panic => panic!("a spy tool that fails on purpose"),
            Act::Slow(d) => {
                let mut watch = Watch {
                    journal: self.journal.clone(),
                    name: self.spec.name,
                    done: false,
                };
                tokio::time::sleep(d).await;
                watch.done = true;
                ToolOutcome::Ok("slept".into())
            }
            Act::Count => {
                let n = self.gauge.now.fetch_add(1, Ordering::SeqCst) + 1;
                self.gauge.most.fetch_max(n, Ordering::SeqCst);
                tokio::time::sleep(Duration::from_millis(150)).await;
                self.gauge.now.fetch_sub(1, Ordering::SeqCst);
                ToolOutcome::Ok("counted".into())
            }
        }
    }
}

fn spec(name: &'static str, needs_approval: bool, parameters: Value) -> ToolSpec {
    ToolSpec {
        name,
        description: Cow::Owned(format!("The {name} spy.")),
        parameters,
        needs_approval,
    }
}

fn object(props: Value, required: &[&str]) -> Value {
    json!({"type": "object", "properties": props, "required": required})
}

fn quote_spec() -> ToolSpec {
    spec(
        "get_quote",
        false,
        object(json!({"symbol": {"type": "string"}}), &[]),
    )
}

/// `place_order` is one of the mutating tools, so the pin applies to it.
fn order_spec() -> ToolSpec {
    spec(
        "place_order",
        true,
        object(
            json!({
                "symbol": {"type": "string"},
                "quantity": {"type": "integer"},
                "api_key": {"type": "string"}
            }),
            &["symbol", "quantity"],
        ),
    )
}

/// An approved tool that is not an order: no pin, kind `action`.
fn flow_spec() -> ToolSpec {
    spec(
        "save_flow",
        true,
        object(json!({"name": {"type": "string"}}), &["name"]),
    )
}

fn plain(name: &'static str) -> ToolSpec {
    spec(name, false, object(json!({}), &[]))
}

// ---- a turn ----

struct Harness {
    t: TestCtx,
    journal: Journal,
    requests: Arc<Requests>,
    gauge: Arc<Gauge>,
}

impl Harness {
    fn new() -> Harness {
        let t = build(BrokerRegistry::new(), chrono::Utc::now());
        let journal: Journal = Arc::new(Mutex::new(Vec::new()));
        t.ctx
            .agent
            .set_approvals(Arc::new(SpyHook(journal.clone())));
        Harness {
            t,
            journal,
            requests: Arc::new(Requests::new()),
            gauge: Arc::new(Gauge::default()),
        }
    }

    fn app(&self) -> &Arc<AppState> {
        &self.t.ctx
    }

    fn analyzer(&self, on: bool) {
        self.app()
            .sqlite
            .set_analyze_mode(on)
            .unwrap_or_else(|e| panic!("analyzer: {e:?}"));
    }

    fn tool(&self, spec: ToolSpec, act: Act) -> Arc<dyn AgentTool> {
        Arc::new(Spy {
            spec,
            act,
            journal: self.journal.clone(),
            gauge: self.gauge.clone(),
        })
    }

    /// Every spy: a quote, an order, a flow save, a refusal, a failure, a
    /// slow call and a counted one.
    fn tools(&self) -> Vec<Arc<dyn AgentTool>> {
        vec![
            self.tool(quote_spec(), Act::Echo),
            self.tool(order_spec(), Act::Echo),
            self.tool(flow_spec(), Act::Echo),
            self.tool(plain("find_symbol"), Act::Retry),
            self.tool(plain("broken_tool"), Act::Panic),
            self.tool(plain("slow_tool"), Act::Slow(Duration::from_secs(4))),
            self.tool(plain("count_tool"), Act::Count),
        ]
    }

    fn ctx(&self, cancel: CancellationToken) -> ToolCtx {
        ToolCtx {
            app: self.app().clone(),
            surface: Surface::Chat,
            conversation_id: Some(7),
            run_id: RUN.into(),
            session_id: "session-1".into(),
            user_id: USER.into(),
            api_key: Secret::new("<APIKEY>"),
            caps: Capabilities::default(),
            analyzer_mode: false,
            operator_message: String::new(),
            operator_history: String::new(),
            chart_context: None,
            viz: VizSink::new(),
            cancel,
        }
    }

    async fn open(&self, pin: Destination, limits: Limits) -> Turn {
        self.open_tools(pin, limits, self.tools()).await
    }

    async fn open_tools(
        &self,
        pin: Destination,
        limits: Limits,
        tools: Vec<Arc<dyn AgentTool>>,
    ) -> Turn {
        let run_cancel = CancellationToken::new();
        let (tx, frames) = mpsc::channel(64);
        let bridge = BridgeTurn::open_with(
            Arc::new(self.ctx(run_cancel.clone())),
            tools,
            pin,
            self.requests.clone(),
            tx,
            limits,
        )
        .await
        .unwrap_or_else(|e| panic!("open: {e}"));
        let mount = bridge.mount().clone();
        let port = mount
            .url
            .rsplit(':')
            .next()
            .and_then(|tail| tail.trim_end_matches("/mcp").parse::<u16>().ok())
            .unwrap_or_else(|| panic!("no port in {}", mount.url));
        Turn {
            caller: Caller {
                client: client(),
                url: mount.url.clone(),
                token: mount.token.expose().to_string(),
            },
            port,
            frames,
            run_cancel,
            bridge: Some(bridge),
        }
    }

    fn decided(&self, request_id: &str) -> Vec<Entry> {
        self.journal
            .lock()
            .iter()
            .filter(|e| matches!(e, Entry::Decided { request_id: r, .. } if r == request_id))
            .cloned()
            .collect()
    }

    fn ran(&self, tool: &str) -> usize {
        self.journal
            .lock()
            .iter()
            .filter(|e| matches!(e, Entry::Ran { tool: t, .. } if t == tool))
            .count()
    }

    fn entries(&self) -> Vec<Entry> {
        self.journal.lock().clone()
    }
}

fn client() -> reqwest::Client {
    reqwest::Client::builder()
        .no_proxy()
        .pool_max_idle_per_host(0)
        .timeout(LONG)
        .build()
        .unwrap_or_else(|e| panic!("client: {e}"))
}

fn limits(expiry: Duration) -> Limits {
    Limits {
        expiry,
        ..Limits::PRODUCTION
    }
}

/// What a test needs to send a call from a task of its own.
#[derive(Clone)]
struct Caller {
    client: reqwest::Client,
    url: String,
    token: String,
}

impl Caller {
    async fn post(&self, token: Option<&str>, body: Value) -> reqwest::Response {
        let mut req = self.client.post(&self.url).json(&body);
        if let Some(token) = token {
            req = req.bearer_auth(token);
        }
        req.send().await.unwrap_or_else(|e| panic!("post: {e}"))
    }

    async fn rpc(&self, method: &str, params: Value) -> Value {
        let body = json!({"jsonrpc": "2.0", "id": 1, "method": method, "params": params});
        let resp = self.post(Some(&self.token), body).await;
        assert_eq!(resp.status(), 200);
        resp.json().await.unwrap_or_else(|e| panic!("json: {e}"))
    }

    /// A `tools/call`: its text and whether it is an error.
    async fn call(&self, name: &str, arguments: Value) -> (String, bool) {
        let reply = self
            .rpc("tools/call", json!({"name": name, "arguments": arguments}))
            .await;
        let result = &reply["result"];
        let text = result["content"][0]["text"]
            .as_str()
            .unwrap_or_else(|| panic!("no text: {reply}"))
            .to_string();
        assert_eq!(result["content"][0]["type"], "text");
        let is_error = result["isError"]
            .as_bool()
            .unwrap_or_else(|| panic!("no isError: {reply}"));
        (text, is_error)
    }
}

struct Turn {
    caller: Caller,
    port: u16,
    frames: mpsc::Receiver<Frame>,
    run_cancel: CancellationToken,
    bridge: Option<BridgeTurn>,
}

/// The parts of an `engine_request` a test reads.
#[derive(Debug)]
struct Card {
    request_id: String,
    kind: String,
    tool: String,
    args: Map<String, Value>,
    expires_at: f64,
    paper: bool,
}

impl Turn {
    async fn frame(&mut self) -> Frame {
        tokio::time::timeout(Duration::from_secs(10), self.frames.recv())
            .await
            .unwrap_or_else(|_| panic!("no frame within 10 s"))
            .unwrap_or_else(|| panic!("the frame channel closed"))
    }

    /// The card of the request a call just parked.
    async fn card(&mut self) -> Card {
        match self.frame().await {
            Frame::EngineRequest {
                run_id,
                request_id,
                kind,
                tool,
                server,
                args,
                summary,
                missing,
                expires_at,
                paper,
                answered_by,
            } => {
                assert_eq!(run_id, RUN);
                assert_eq!(server, None);
                assert_eq!(summary, "");
                assert!(missing.is_empty());
                assert_eq!(answered_by, None);
                Card {
                    request_id,
                    kind,
                    tool,
                    args,
                    expires_at,
                    paper,
                }
            }
            other => panic!("not a request: {other:?}"),
        }
    }

    /// The resolved frame: its decision and source.
    async fn resolved(&mut self, request_id: &str) -> (String, String) {
        match self.frame().await {
            Frame::EngineRequestResolved {
                run_id,
                request_id: id,
                decision,
                source,
            } => {
                assert_eq!((run_id.as_str(), id.as_str()), (RUN, request_id));
                (decision, source)
            }
            other => panic!("not a resolution: {other:?}"),
        }
    }

    fn no_frame(&mut self) {
        if let Ok(frame) = self.frames.try_recv() {
            panic!("an unexpected frame: {frame:?}");
        }
    }

    /// Send a call from a task, so the test can answer it meanwhile.
    fn spawn_call(&self, name: &str, arguments: Value) -> tokio::task::JoinHandle<(String, bool)> {
        let caller = self.caller.clone();
        let name = name.to_string();
        tokio::spawn(async move { caller.call(&name, arguments).await })
    }

    async fn close(&mut self, source: Source) {
        if let Some(bridge) = self.bridge.take() {
            bridge.close(source).await;
        }
    }
}

async fn joined(handle: tokio::task::JoinHandle<(String, bool)>) -> (String, bool) {
    tokio::time::timeout(LONG, handle)
        .await
        .unwrap_or_else(|_| panic!("the call did not end"))
        .unwrap_or_else(|e| panic!("the call task failed: {e}"))
}

fn args(v: Value) -> Map<String, Value> {
    v.as_object().cloned().unwrap_or_default()
}

fn order_args() -> Value {
    json!({"symbol": "INFY", "quantity": 1})
}

fn now_secs() -> f64 {
    chrono::Utc::now().timestamp_millis() as f64 / 1000.0
}

/// One HTTP/1.1 request on a fresh connection, exactly as written; the
/// status the listener answered, 0 when it answered nothing readable.
async fn raw(port: u16, request: Vec<u8>) -> u16 {
    let mut stream = TcpStream::connect(("127.0.0.1", port))
        .await
        .unwrap_or_else(|e| panic!("connect: {e}"));
    let _ = stream.write_all(&request).await;
    let mut buf = Vec::new();
    let _ = tokio::time::timeout(Duration::from_secs(10), stream.read_to_end(&mut buf)).await;
    String::from_utf8_lossy(&buf)
        .split_whitespace()
        .nth(1)
        .and_then(|code| code.parse().ok())
        .unwrap_or(0)
}

fn http(host: &str, headers: &[(&str, &str)], body: &[u8]) -> Vec<u8> {
    let mut head = format!(
        "POST /mcp HTTP/1.1\r\nHost: {host}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n",
        body.len()
    );
    for (name, value) in headers {
        head.push_str(&format!("{name}: {value}\r\n"));
    }
    head.push_str("\r\n");
    let mut bytes = head.into_bytes();
    bytes.extend_from_slice(body);
    bytes
}

const PING: &[u8] = br#"{"jsonrpc":"2.0","id":1,"method":"ping"}"#;

// ---- the listener's checks ----

#[tokio::test]
async fn missing_or_wrong_token_is_401() {
    let h = Harness::new();
    let turn = h.open(Destination::Live, limits(LONG)).await;
    let c = &turn.caller;
    let ping = json!({"jsonrpc": "2.0", "id": 1, "method": "ping"});
    assert_eq!(c.post(None, ping.clone()).await.status(), 401);
    let wrong = "0".repeat(64);
    assert_eq!(c.post(Some(&wrong), ping.clone()).await.status(), 401);
    let short = &c.token[..63];
    assert_eq!(c.post(Some(short), ping.clone()).await.status(), 401);
    let longer = format!("{}0", c.token);
    assert_eq!(c.post(Some(&longer), ping.clone()).await.status(), 401);
    // The scheme is part of the check.
    let bearer = format!("bearer {}", c.token);
    let host = format!("127.0.0.1:{}", turn.port);
    assert_eq!(
        raw(
            turn.port,
            http(&host, &[("Authorization", bearer.as_str())], PING)
        )
        .await,
        401
    );
    let basic = format!("Basic {}", c.token);
    assert_eq!(
        raw(
            turn.port,
            http(&host, &[("Authorization", basic.as_str())], PING)
        )
        .await,
        401
    );
    assert_eq!(c.post(Some(&c.token), ping).await.status(), 200);
    assert!(h.entries().is_empty(), "nothing ran or was decided");
}

#[tokio::test]
async fn origin_header_is_403() {
    let h = Harness::new();
    let turn = h.open(Destination::Live, limits(LONG)).await;
    let host = format!("127.0.0.1:{}", turn.port);
    let auth = format!("Bearer {}", turn.caller.token);
    for origin in ["http://127.0.0.1:5000", "https://example.com", "null"] {
        let with_token = http(
            &host,
            &[("Authorization", auth.as_str()), ("Origin", origin)],
            PING,
        );
        assert_eq!(raw(turn.port, with_token).await, 403, "{origin}");
        // Refused before the token is read.
        let without = http(&host, &[("Origin", origin)], PING);
        assert_eq!(raw(turn.port, without).await, 403, "{origin}");
    }
}

#[tokio::test]
async fn foreign_host_header_is_403() {
    let h = Harness::new();
    let turn = h.open(Destination::Live, limits(LONG)).await;
    let auth = format!("Bearer {}", turn.caller.token);
    let other_port = format!("127.0.0.1:{}", turn.port.wrapping_add(1));
    let localhost = format!("localhost:{}", turn.port);
    let bare = "127.0.0.1".to_string();
    let rebound = format!("attacker.example:{}", turn.port);
    for host in [other_port, localhost, bare, rebound] {
        let req = http(&host, &[("Authorization", auth.as_str())], PING);
        assert_eq!(raw(turn.port, req).await, 403, "{host}");
    }
    let ok = http(
        &format!("127.0.0.1:{}", turn.port),
        &[("Authorization", auth.as_str())],
        PING,
    );
    assert_eq!(raw(turn.port, ok).await, 200);
}

#[tokio::test]
async fn a_body_at_the_limit_is_read_and_one_byte_over_is_413() {
    let h = Harness::new();
    let max_body = 4096;
    let turn = h
        .open(
            Destination::Live,
            Limits {
                max_body,
                ..limits(LONG)
            },
        )
        .await;
    let host = format!("127.0.0.1:{}", turn.port);
    let auth = format!("Bearer {}", turn.caller.token);
    let mut at_limit = PING.to_vec();
    at_limit.pop();
    let pad = max_body - at_limit.len() - 1;
    at_limit.extend(vec![b' '; pad]);
    at_limit.push(b'}');
    assert_eq!(at_limit.len(), max_body);
    assert_eq!(
        raw(
            turn.port,
            http(&host, &[("Authorization", auth.as_str())], &at_limit)
        )
        .await,
        200
    );
    let mut over = at_limit.clone();
    over.insert(over.len() - 1, b' ');
    assert_eq!(
        raw(
            turn.port,
            http(&host, &[("Authorization", auth.as_str())], &over)
        )
        .await,
        413
    );
}

#[test]
fn production_limits_are_the_plans() {
    let p = Limits::PRODUCTION;
    assert_eq!(p.max_calls, 25);
    assert_eq!(p.max_calls, crate::agent::run::TOOL_CALL_LIMIT);
    assert_eq!(p.in_flight, 2);
    assert_eq!(p.expiry, Duration::from_secs(300));
    assert_eq!(p.max_body, 1024 * 1024);
    assert_eq!(p.connections, 8);
}

#[tokio::test]
async fn get_is_405_and_another_path_404() {
    let h = Harness::new();
    let turn = h.open(Destination::Live, limits(LONG)).await;
    let c = &turn.caller;
    let get = c
        .client
        .get(&c.url)
        .bearer_auth(&c.token)
        .send()
        .await
        .unwrap_or_else(|e| panic!("{e}"));
    assert_eq!(get.status(), 405);
    let other = c.url.replace("/mcp", "/sse");
    let resp = c
        .client
        .post(other)
        .bearer_auth(&c.token)
        .json(&json!({}))
        .send()
        .await
        .unwrap_or_else(|e| panic!("{e}"));
    assert_eq!(resp.status(), 404);
}

#[tokio::test]
async fn the_json_rpc_answers() {
    let h = Harness::new();
    let turn = h.open(Destination::Live, limits(LONG)).await;
    let c = &turn.caller;

    let init = c
        .rpc(
            "initialize",
            json!({"protocolVersion": "2025-03-26", "capabilities": {},
                   "clientInfo": {"name": "claude-code", "version": "2.1.299"}}),
        )
        .await;
    assert_eq!(init["jsonrpc"], "2.0");
    assert_eq!(init["id"], 1);
    assert_eq!(init["result"]["protocolVersion"], "2025-03-26");
    assert_eq!(init["result"]["serverInfo"]["name"], SERVER_NAME);
    assert!(init["result"]["capabilities"]["tools"].is_object());
    let later = c
        .rpc("initialize", json!({"protocolVersion": "2099-01-01"}))
        .await;
    assert_eq!(later["result"]["protocolVersion"], "2025-06-18");

    assert_eq!(c.rpc("ping", Value::Null).await["result"], json!({}));

    let unknown = c.rpc("resources/list", json!({})).await;
    assert_eq!(unknown["error"]["code"], -32601);
    let nameless = c.rpc("tools/call", json!({"arguments": {}})).await;
    assert_eq!(nameless["error"]["code"], -32602);

    // A notification gets no body.
    let note = c
        .post(
            Some(&c.token),
            json!({"jsonrpc": "2.0", "method": "notifications/initialized"}),
        )
        .await;
    assert_eq!(note.status(), 202);
    assert!(note.bytes().await.map(|b| b.is_empty()).unwrap_or(false));

    // A batch or a stray value is not one request.
    for body in [
        json!([{"jsonrpc": "2.0", "id": 1, "method": "ping"}]),
        json!("ping"),
    ] {
        let resp = c.post(Some(&c.token), body).await;
        assert_eq!(resp.status(), 400);
        let reply: Value = resp.json().await.unwrap_or(Value::Null);
        assert_eq!(reply["error"]["code"], -32600);
    }
    let host = format!("127.0.0.1:{}", turn.port);
    let auth = format!("Bearer {}", c.token);
    assert_eq!(
        raw(
            turn.port,
            http(&host, &[("Authorization", auth.as_str())], b"{not json")
        )
        .await,
        400
    );
}

// ---- tools ----

#[tokio::test]
async fn tools_list_is_exactly_the_turns_tools_with_their_schemas() {
    let h = Harness::new();
    let tools = vec![
        h.tool(quote_spec(), Act::Echo),
        h.tool(order_spec(), Act::Echo),
    ];
    let turn = h.open_tools(Destination::Live, limits(LONG), tools).await;
    let list = turn.caller.rpc("tools/list", json!({})).await;
    assert_eq!(
        list["result"]["tools"],
        json!([
            {"name": "get_quote", "description": "The get_quote spy.",
             "inputSchema": quote_spec().parameters},
            {"name": "place_order", "description": "The place_order spy.",
             "inputSchema": order_spec().parameters},
        ])
    );

    let bridge = turn.bridge.as_ref().unwrap_or_else(|| panic!("open"));
    let mount = bridge.mount();
    assert_eq!(mount.server, "hypertrade");
    assert_eq!(mount.url, format!("http://127.0.0.1:{}/mcp", turn.port));
    assert_eq!(
        mount.allowed,
        ["mcp__hypertrade__get_quote", "mcp__hypertrade__place_order"]
    );
    let token = mount.token.expose();
    assert_eq!(token.len(), 64);
    assert!(token.chars().all(|c| c.is_ascii_hexdigit()));
    let names = bridge.names();
    assert_eq!(names.server, "hypertrade");
    assert_eq!(names.tools.len(), 2);
    assert_eq!(
        names.bare("mcp__hypertrade__place_order"),
        Some("place_order")
    );
}

#[tokio::test]
async fn two_turns_have_their_own_port_and_token() {
    let h = Harness::new();
    let a = h.open(Destination::Live, limits(LONG)).await;
    let b = h.open(Destination::Live, limits(LONG)).await;
    assert_ne!(a.port, b.port);
    assert_ne!(a.caller.token, b.caller.token);
    let ping = json!({"jsonrpc": "2.0", "id": 1, "method": "ping"});
    let crossed = Caller {
        token: a.caller.token.clone(),
        ..b.caller.clone()
    };
    assert_eq!(
        crossed.post(Some(&a.caller.token), ping).await.status(),
        401
    );
}

#[tokio::test]
async fn ungated_tool_runs_and_answers_text() {
    let h = Harness::new();
    let mut turn = h.open(Destination::Live, limits(LONG)).await;
    let (text, is_error) = turn
        .caller
        .call("get_quote", json!({"symbol": "INFY"}))
        .await;
    assert!(!is_error);
    assert_eq!(
        serde_json::from_str::<Value>(&text).ok(),
        Some(json!({"symbol": "INFY"}))
    );
    assert_eq!(h.ran("get_quote"), 1);
    // Arguments sent as a JSON string, as some clients do, read the same.
    let (text, _) = turn
        .caller
        .call("get_quote", json!("{\"symbol\": \"SBIN\"}"))
        .await;
    assert!(text.contains("SBIN"), "{text}");
    assert!(!h
        .entries()
        .iter()
        .any(|e| matches!(e, Entry::Decided { .. })));
    turn.no_frame();
}

#[tokio::test]
async fn retry_outcome_is_is_error() {
    let h = Harness::new();
    let turn = h.open(Destination::Live, limits(LONG)).await;
    let (text, is_error) = turn.caller.call("find_symbol", json!({})).await;
    assert!(is_error);
    assert_eq!(text, "The 'symbol' argument is invalid: use INFY.");
}

#[tokio::test]
async fn a_panicking_tool_answers_the_platform_failure_text() {
    let h = Harness::new();
    let turn = h.open(Destination::Live, limits(LONG)).await;
    let (text, is_error) = turn.caller.call("broken_tool", json!({})).await;
    assert!(is_error);
    assert!(
        text.starts_with("broken_tool failed inside HyperTrade. This is a platform failure"),
        "{text}"
    );
    // The listener is still there.
    let (_, is_error) = turn.caller.call("get_quote", json!({})).await;
    assert!(!is_error);
}

#[tokio::test]
async fn an_unknown_tool_is_refused_without_running_anything() {
    let h = Harness::new();
    let turn = h.open(Destination::Live, limits(LONG)).await;
    for name in ["Bash", "mcp__hypertrade__get_quote", "", "get_quote "] {
        let (text, is_error) = turn.caller.call(name, json!({})).await;
        assert!(is_error, "{name:?}");
        assert_eq!(text, UNKNOWN_TOOL, "{name:?}");
    }
    assert!(h.entries().is_empty());
}

#[tokio::test]
async fn the_26th_call_gets_the_limit_text() {
    let h = Harness::new();
    let mut turn = h.open(Destination::Live, limits(LONG)).await;
    for i in 0..25 {
        let (_, is_error) = turn.caller.call("get_quote", json!({})).await;
        assert!(!is_error, "call {i}");
    }
    let (text, is_error) = turn.caller.call("get_quote", json!({})).await;
    assert!(is_error);
    assert!(
        text.starts_with("This reply has used all 25 of its tool calls, so get_quote was not run."),
        "{text}"
    );
    assert_eq!(h.ran("get_quote"), 25);
    // A gated call past the cap never shows a card.
    let (_, is_error) = turn.caller.call("place_order", order_args()).await;
    assert!(is_error);
    turn.no_frame();
    assert_eq!(h.requests.waiting(), 0);
}

#[tokio::test]
async fn only_two_calls_run_at_once() {
    let h = Harness::new();
    let turn = h.open(Destination::Live, limits(LONG)).await;
    let calls: Vec<_> = (0..6)
        .map(|_| turn.spawn_call("count_tool", json!({})))
        .collect();
    for call in calls {
        let (text, is_error) = joined(call).await;
        assert_eq!((text.as_str(), is_error), ("counted", false));
    }
    assert_eq!(h.gauge.most.load(Ordering::SeqCst), 2);
}

#[tokio::test]
async fn a_full_listener_answers_429_and_a_waiting_call_holds_a_place() {
    let h = Harness::new();
    let mut turn = h
        .open(
            Destination::Live,
            Limits {
                connections: 1,
                ..limits(LONG)
            },
        )
        .await;
    let call = turn.spawn_call("place_order", order_args());
    let card = turn.card().await;
    let ping = json!({"jsonrpc": "2.0", "id": 2, "method": "ping"});
    let busy = turn
        .caller
        .post(Some(&turn.caller.token), ping.clone())
        .await;
    assert_eq!(busy.status(), 429);
    h.requests
        .answer(RUN, &card.request_id, USER, false, None)
        .unwrap_or_else(|e| panic!("{e:?}"));
    joined(call).await;
    let free = turn.caller.post(Some(&turn.caller.token), ping).await;
    assert_eq!(free.status(), 200);
}

// ---- requests that wait for the trader ----

#[tokio::test]
async fn gated_call_parks_and_sends_engine_request_with_paper_from_the_pin() {
    let h = Harness::new();
    let mut turn = h.open(Destination::Live, limits(LONG)).await;
    let key = ["sk-ant-", "api03-", "Zx9Qw8Er7Ty6Ui5Op4As3Df2"].concat();
    let sent = json!({"symbol": "INFY", "quantity": 1, "api_key": key});
    let call = turn.spawn_call("place_order", sent.clone());
    let card = turn.card().await;
    let before = now_secs();
    assert!(card.request_id.starts_with("rq_"), "{}", card.request_id);
    assert_eq!(card.request_id.len(), 3 + 32);
    assert_eq!(
        (card.kind.as_str(), card.tool.as_str()),
        ("order", "place_order")
    );
    assert!(!card.paper, "a Live turn's order is not a Sandbox one");
    assert_eq!(card.args["api_key"], json!("[redacted]"));
    assert_eq!(card.args["symbol"], json!("INFY"));
    assert!(
        (card.expires_at - before - LONG.as_secs_f64()).abs() < 5.0,
        "{} vs {}",
        card.expires_at,
        before
    );
    assert_eq!(h.requests.waiting(), 1);
    assert!(h.entries().is_empty(), "nothing runs or is decided yet");

    h.requests
        .answer(RUN, &card.request_id, USER, true, None)
        .unwrap_or_else(|e| panic!("{e:?}"));
    let (_, is_error) = joined(call).await;
    assert!(!is_error);
    // The tool ran on the arguments as sent, the card showed them redacted.
    let ran = h
        .entries()
        .into_iter()
        .find_map(|e| match e {
            Entry::Ran { args, .. } => Some(args),
            _ => None,
        })
        .unwrap_or_else(|| panic!("never ran"));
    assert_eq!(ran["api_key"], json!(key));
    let decided = h.decided(&card.request_id);
    let Entry::Decided { args: shown, .. } = &decided[0] else {
        unreachable!()
    };
    assert_eq!(*shown, card.args, "the audit row has the card's arguments");

    // A Sandbox turn marks its order as Sandbox.
    h.analyzer(true);
    let mut sandbox = h.open(Destination::Sandbox, limits(LONG)).await;
    let call = sandbox.spawn_call("place_order", order_args());
    let card = sandbox.card().await;
    assert!(card.paper);
    sandbox.close(Source::TurnEnd).await;
    joined(call).await;
}

#[tokio::test]
async fn allow_runs_the_tool_once_and_audits_before_it_runs() {
    let h = Harness::new();
    let mut turn = h.open(Destination::Live, limits(LONG)).await;
    let call = turn.spawn_call("place_order", order_args());
    let card = turn.card().await;
    h.requests
        .answer(RUN, &card.request_id, USER, true, Some("  go  "))
        .unwrap_or_else(|e| panic!("{e:?}"));
    let (text, is_error) = joined(call).await;
    assert!(!is_error, "{text}");
    assert_eq!(
        h.entries(),
        vec![
            Entry::Decided {
                request_id: card.request_id.clone(),
                tool: "place_order".into(),
                approved: true,
                actor: USER.into(),
                note: Some("go".into()),
                run_id: RUN.into(),
                conversation_id: Some(7),
                args: card.args.clone(),
            },
            Entry::Ran {
                tool: "place_order".into(),
                args: args(order_args()),
            },
        ]
    );
    assert_eq!(
        turn.resolved(&card.request_id).await,
        ("allow".into(), "user".into())
    );
    assert_eq!(h.requests.waiting(), 0);
    turn.no_frame();
}

#[tokio::test]
async fn deny_answers_the_denial_text_and_never_runs() {
    let h = Harness::new();
    let mut turn = h.open(Destination::Live, limits(LONG)).await;
    let call = turn.spawn_call("place_order", order_args());
    let card = turn.card().await;
    // A note of 600 characters, each two bytes in UTF-8, with spaces around.
    let long_note = format!("  {}  ", "\u{e9}".repeat(600));
    h.requests
        .answer(RUN, &card.request_id, USER, false, Some(&long_note))
        .unwrap_or_else(|e| panic!("{e:?}"));
    let (text, is_error) = joined(call).await;
    assert!(is_error);
    let kept = "\u{e9}".repeat(500);
    assert_eq!(
        text,
        format!(
            "The trader declined this request, so nothing was sent to the broker. Do not ask again unless the trader asks you to. The trader added: \"{kept}\""
        )
    );
    assert_eq!(h.ran("place_order"), 0);
    let decided = h.decided(&card.request_id);
    assert_eq!(decided.len(), 1);
    let Entry::Decided {
        approved,
        actor,
        note,
        ..
    } = &decided[0]
    else {
        unreachable!()
    };
    assert!(!approved);
    assert_eq!(actor, USER);
    assert_eq!(note.as_deref(), Some(kept.as_str()));
    assert_eq!(
        turn.resolved(&card.request_id).await,
        ("deny".into(), "user".into())
    );
    assert_eq!(h.requests.waiting(), 0);
}

#[tokio::test]
async fn a_blank_note_is_no_note_and_an_action_is_told_nothing_changed() {
    let h = Harness::new();
    let mut turn = h.open(Destination::Live, limits(LONG)).await;
    let call = turn.spawn_call("save_flow", json!({"name": "Breakout"}));
    let card = turn.card().await;
    assert_eq!((card.kind.as_str(), card.paper), ("action", false));
    h.requests
        .answer(RUN, &card.request_id, USER, false, Some("   "))
        .unwrap_or_else(|e| panic!("{e:?}"));
    let (text, _) = joined(call).await;
    assert_eq!(
        text,
        "The trader declined this request, so nothing was changed. Do not ask again unless the trader asks you to."
    );
}

#[tokio::test]
async fn expiry_denies_with_source_timeout() {
    let h = Harness::new();
    let mut turn = h
        .open(Destination::Live, limits(Duration::from_secs(1)))
        .await;
    let started = Instant::now();
    let call = turn.spawn_call("place_order", order_args());
    let card = turn.card().await;
    let (text, is_error) = joined(call).await;
    assert!(started.elapsed() >= Duration::from_secs(1));
    assert!(is_error);
    assert!(
        text.starts_with("The trader did not answer within ")
            && text.contains("so the request expired and nothing was sent to the broker."),
        "{text}"
    );
    assert_eq!(h.ran("place_order"), 0);
    let decided = h.decided(&card.request_id);
    assert_eq!(decided.len(), 1);
    assert!(
        matches!(&decided[0], Entry::Decided { approved: false, actor, .. } if actor == "timeout")
    );
    assert_eq!(
        turn.resolved(&card.request_id).await,
        ("deny".into(), "timeout".into())
    );
    assert_eq!(
        h.requests.answer(RUN, &card.request_id, USER, true, None),
        Err(AnswerError::Answered),
        "a late Approve is told it came too late"
    );
    assert_eq!(h.ran("place_order"), 0);
    assert_eq!(h.requests.waiting(), 0);
}

#[tokio::test]
async fn answer_and_expiry_together_decide_once() {
    let h = Harness::new();
    let expiry = Duration::from_millis(200);
    let (mut allowed, mut expired) = (0, 0);
    for i in 0..40u64 {
        let mut turn = h.open(Destination::Live, limits(expiry)).await;
        let call = turn.spawn_call("place_order", order_args());
        let card = turn.card().await;
        // Land the answer around the moment the expiry fires.
        tokio::time::sleep(expiry - Duration::from_millis(10) + Duration::from_millis(i % 20))
            .await;
        let answered = h.requests.answer(RUN, &card.request_id, USER, true, None);
        let (text, is_error) = joined(call).await;
        let decided = h.decided(&card.request_id);
        assert_eq!(decided.len(), 1, "iteration {i}: {decided:?}");
        let (decision, source) = turn.resolved(&card.request_id).await;
        turn.no_frame();
        match answered {
            Ok(()) => {
                allowed += 1;
                assert!(!is_error, "iteration {i}: {text}");
                assert!(matches!(&decided[0], Entry::Decided { approved: true, .. }));
                assert_eq!((decision.as_str(), source.as_str()), ("allow", "user"));
            }
            Err(AnswerError::Answered) => {
                expired += 1;
                assert!(is_error, "iteration {i}: {text}");
                assert!(matches!(
                    &decided[0],
                    Entry::Decided {
                        approved: false,
                        ..
                    }
                ));
                assert_eq!((decision.as_str(), source.as_str()), ("deny", "timeout"));
            }
            Err(other) => panic!("iteration {i}: {other:?}"),
        }
        turn.close(Source::TurnEnd).await;
        assert_eq!(h.requests.waiting(), 0);
    }
    assert_eq!(h.ran("place_order"), allowed);
    assert_eq!(allowed + expired, 40);
}

#[tokio::test]
async fn second_answer_is_already_answered() {
    let h = Harness::new();
    let mut turn = h.open(Destination::Live, limits(LONG)).await;
    let call = turn.spawn_call("place_order", order_args());
    let card = turn.card().await;
    assert_eq!(
        h.requests.answer(RUN, &card.request_id, USER, false, None),
        Ok(())
    );
    assert_eq!(
        h.requests.answer(RUN, &card.request_id, USER, true, None),
        Err(AnswerError::Answered)
    );
    joined(call).await;
    assert_eq!(h.ran("place_order"), 0);
    assert_eq!(h.decided(&card.request_id).len(), 1);
}

#[tokio::test]
async fn another_users_or_runs_answer_is_unknown() {
    let h = Harness::new();
    let mut turn = h.open(Destination::Live, limits(LONG)).await;
    let call = turn.spawn_call("place_order", order_args());
    let card = turn.card().await;
    let id = card.request_id.as_str();
    assert_eq!(
        h.requests.answer(RUN, id, "someone-else", true, None),
        Err(AnswerError::Unknown)
    );
    assert_eq!(
        h.requests.answer("run-2", id, USER, true, None),
        Err(AnswerError::Unknown)
    );
    assert_eq!(
        h.requests.answer(RUN, "rq_0000", USER, true, None),
        Err(AnswerError::Unknown)
    );
    assert_eq!(h.requests.waiting(), 1, "a wrong answer leaves it waiting");
    assert!(h.entries().is_empty());
    h.requests
        .answer(RUN, id, USER, false, None)
        .unwrap_or_else(|e| panic!("{e:?}"));
    joined(call).await;
    // After it ended, the wrong run is still not told anything about it.
    assert_eq!(
        h.requests.answer("run-2", id, USER, true, None),
        Err(AnswerError::Unknown)
    );
}

#[tokio::test]
async fn close_denies_the_parked_call_with_turn_end() {
    let h = Harness::new();
    let mut turn = h.open(Destination::Live, limits(LONG)).await;
    let call = turn.spawn_call("place_order", order_args());
    let card = turn.card().await;
    turn.close(Source::TurnEnd).await;
    let (text, is_error) = joined(call).await;
    assert!(is_error);
    assert_eq!(
        text,
        "This reply ended before the trader answered, so nothing was sent to the broker."
    );
    let decided = h.decided(&card.request_id);
    assert_eq!(decided.len(), 1, "{decided:?}");
    assert!(
        matches!(&decided[0], Entry::Decided { approved: false, actor, .. } if actor == "turn_end")
    );
    assert_eq!(
        turn.resolved(&card.request_id).await,
        ("deny".into(), "turn_end".into())
    );
    turn.no_frame();
    assert_eq!(h.ran("place_order"), 0);
    assert_eq!(h.requests.waiting(), 0);
    assert_eq!(
        h.requests.answer(RUN, &card.request_id, USER, true, None),
        Err(AnswerError::Answered)
    );
    assert!(!h.entries().iter().any(|e| matches!(e, Entry::Abandoned(_))));
}

#[tokio::test]
async fn stopping_the_run_ends_a_waiting_request_once() {
    let h = Harness::new();
    let mut turn = h.open(Destination::Live, limits(LONG)).await;
    let call = turn.spawn_call("place_order", order_args());
    let card = turn.card().await;
    turn.run_cancel.cancel();
    let (text, is_error) = joined(call).await;
    assert!(is_error);
    assert!(
        text.starts_with("This reply ended before the trader answered"),
        "{text}"
    );
    assert_eq!(h.decided(&card.request_id).len(), 1);
    turn.close(Source::TurnEnd).await;
    assert_eq!(
        h.decided(&card.request_id).len(),
        1,
        "close decides nothing twice"
    );
    assert_eq!(h.requests.waiting(), 0);
}

#[tokio::test]
async fn a_second_waiting_request_is_refused_while_one_waits() {
    let h = Harness::new();
    let mut turn = h.open(Destination::Live, limits(LONG)).await;
    let first = turn.spawn_call("place_order", order_args());
    let card = turn.card().await;
    for (name, arguments) in [
        ("place_order", json!({"symbol": "SBIN", "quantity": 2})),
        ("save_flow", json!({"name": "x"})),
    ] {
        let (text, is_error) = turn.caller.call(name, arguments).await;
        assert!(is_error);
        assert_eq!(
            text,
            "Wait for the trader to answer the order already waiting."
        );
    }
    turn.no_frame();
    assert_eq!(h.requests.waiting(), 1);
    // An ungated call still runs meanwhile.
    let (_, is_error) = turn.caller.call("get_quote", json!({})).await;
    assert!(!is_error);
    h.requests
        .answer(RUN, &card.request_id, USER, false, None)
        .unwrap_or_else(|e| panic!("{e:?}"));
    joined(first).await;
    turn.resolved(&card.request_id).await;
    // The place is free again.
    let next = turn.spawn_call("place_order", order_args());
    let card = turn.card().await;
    h.requests
        .answer(RUN, &card.request_id, USER, false, None)
        .unwrap_or_else(|e| panic!("{e:?}"));
    joined(next).await;
}

#[tokio::test]
async fn missing_arguments_answer_without_asking() {
    let h = Harness::new();
    let mut turn = h.open(Destination::Live, limits(LONG)).await;
    let (text, is_error) = turn
        .caller
        .call("place_order", json!({"symbol": "INFY"}))
        .await;
    assert!(is_error);
    assert_eq!(
        text,
        "place_order is missing quantity, so the trader was not asked. Call it again with every required argument."
    );
    let (text, _) = turn.caller.call("place_order", json!({})).await;
    assert!(
        text.contains("symbol") && text.contains("quantity"),
        "{text}"
    );
    turn.no_frame();
    assert_eq!(h.requests.waiting(), 0);
    assert!(h.entries().is_empty());
}

#[tokio::test]
async fn a_dropped_connection_while_waiting_still_settles_once() {
    let h = Harness::new();
    let mut turn = h.open(Destination::Live, limits(LONG)).await;
    let call = turn.spawn_call("place_order", order_args());
    let card = turn.card().await;
    // Claude Code went away: its connection closes with the call waiting.
    call.abort();
    let _ = call.await;
    tokio::time::sleep(Duration::from_millis(200)).await;
    let answered = h.requests.answer(RUN, &card.request_id, USER, true, None);
    // Whatever the answer says, the request is decided once and reported.
    let deadline = Instant::now() + Duration::from_secs(5);
    while h.decided(&card.request_id).is_empty() && Instant::now() < deadline {
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    if answered.is_ok() {
        assert_eq!(
            h.decided(&card.request_id).len(),
            1,
            "an Approve taken for a call nobody waits on was never audited"
        );
    }
    // And the turn can still ask the trader about the next order.
    let next = turn.spawn_call("place_order", json!({"symbol": "SBIN", "quantity": 1}));
    let mut parked = None;
    let deadline = Instant::now() + Duration::from_secs(10);
    while parked.is_none() && !next.is_finished() {
        assert!(
            Instant::now() < deadline,
            "the next call neither parked nor ended"
        );
        match tokio::time::timeout(Duration::from_millis(100), turn.frames.recv()).await {
            Ok(Some(Frame::EngineRequest { request_id, .. })) => parked = Some(request_id),
            Ok(Some(_)) | Err(_) => {}
            Ok(None) => panic!("the frame channel closed"),
        }
    }
    turn.close(Source::TurnEnd).await;
    let (text, _) = joined(next).await;
    assert!(
        !text.starts_with("Wait for the trader"),
        "the gone call still holds the one waiting place: {text}"
    );
    assert!(parked.is_some_and(|id| id != card.request_id));
    assert_eq!(h.requests.waiting(), 0);
}

// ---- the Sandbox or Live pin ----

#[tokio::test]
async fn pin_moved_before_parking_refuses_without_a_card() {
    let h = Harness::new();
    let mut turn = h.open(Destination::Live, limits(LONG)).await;
    h.analyzer(true);
    let (text, is_error) = turn.caller.call("place_order", order_args()).await;
    assert!(is_error);
    assert_eq!(
        text,
        "The Sandbox switch moved from Live to Sandbox after this reply started, so nothing was sent. Tell the trader, and ask before sending it again."
    );
    turn.no_frame();
    assert_eq!(h.requests.waiting(), 0);
    assert!(h.entries().is_empty());
    // An action is not held to the pin.
    let call = turn.spawn_call("save_flow", json!({"name": "Breakout"}));
    let card = turn.card().await;
    assert_eq!(card.kind, "action");
    h.requests
        .answer(RUN, &card.request_id, USER, true, None)
        .unwrap_or_else(|e| panic!("{e:?}"));
    let (_, is_error) = joined(call).await;
    assert!(!is_error);
    assert_eq!(h.ran("save_flow"), 1);
}

#[tokio::test]
async fn pin_moved_after_allow_refuses_without_sending() {
    let h = Harness::new();
    h.analyzer(true);
    let mut turn = h.open(Destination::Sandbox, limits(LONG)).await;
    let call = turn.spawn_call("place_order", order_args());
    let card = turn.card().await;
    assert!(card.paper);
    h.analyzer(false);
    h.requests
        .answer(RUN, &card.request_id, USER, true, None)
        .unwrap_or_else(|e| panic!("{e:?}"));
    let (text, is_error) = joined(call).await;
    assert!(is_error);
    assert_eq!(
        text,
        "The Sandbox switch moved from Sandbox to Live after this reply started, so nothing was sent. Tell the trader, and ask before sending it again."
    );
    assert_eq!(h.ran("place_order"), 0, "nothing went to the broker");
    assert_eq!(h.decided(&card.request_id).len(), 1);
    assert_eq!(h.requests.waiting(), 0);
}

#[test]
fn a_destination_reads_from_the_switch() {
    assert_eq!(Destination::from_analyze(true), Destination::Sandbox);
    assert_eq!(Destination::from_analyze(false), Destination::Live);
    assert_eq!(Destination::Sandbox.label(), "Sandbox");
    assert_eq!(Destination::Live.label(), "Live");
}

#[tokio::test]
async fn pin_holds_reads_the_switch_now() {
    let h = Harness::new();
    assert_eq!(super::pin_holds(h.app(), Destination::Live), Ok(()));
    assert!(super::pin_holds(h.app(), Destination::Sandbox).is_err());
    h.analyzer(true);
    assert_eq!(super::pin_holds(h.app(), Destination::Sandbox), Ok(()));
}

// ---- the bridge's end ----

#[tokio::test]
async fn close_stops_the_listener_and_frees_the_port() {
    let h = Harness::new();
    let mut turn = h.open(Destination::Live, limits(LONG)).await;
    turn.caller.rpc("ping", json!({})).await;
    let started = Instant::now();
    turn.close(Source::TurnEnd).await;
    assert!(
        started.elapsed() < Duration::from_secs(2),
        "close waited out its grace with nothing running"
    );
    assert!(
        TcpStream::connect(("127.0.0.1", turn.port)).await.is_err(),
        "the port still answers"
    );
    let rebound = tokio::net::TcpListener::bind(("127.0.0.1", turn.port)).await;
    assert!(rebound.is_ok(), "the port is still held");
}

#[tokio::test]
async fn a_dropped_bridge_stops_listening() {
    let h = Harness::new();
    let mut turn = h.open(Destination::Live, limits(LONG)).await;
    drop(turn.bridge.take());
    let deadline = Instant::now() + Duration::from_secs(5);
    while TcpStream::connect(("127.0.0.1", turn.port)).await.is_ok() {
        assert!(Instant::now() < deadline, "still listening after a drop");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

#[tokio::test]
async fn close_while_a_call_runs_returns_and_stops_the_call() {
    let h = Harness::new();
    let mut turn = h.open(Destination::Live, limits(LONG)).await;
    let call = turn.spawn_call("slow_tool", json!({}));
    let deadline = Instant::now() + Duration::from_secs(5);
    while h.ran("slow_tool") == 0 {
        assert!(Instant::now() < deadline, "the slow call never started");
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    let started = Instant::now();
    turn.close(Source::TurnEnd).await;
    assert!(
        started.elapsed() < Duration::from_secs(3),
        "close took {:?}",
        started.elapsed()
    );
    let _ = tokio::time::timeout(Duration::from_secs(10), call).await;
    // The slow tool sleeps 4 s; by 6 s it has either finished or been dropped.
    tokio::time::sleep(Duration::from_secs(6).saturating_sub(started.elapsed())).await;
    let ends: Vec<Entry> = h
        .entries()
        .into_iter()
        .filter(|e| matches!(e, Entry::Finished(_) | Entry::Dropped(_)))
        .collect();
    assert_eq!(
        ends,
        vec![Entry::Dropped("slow_tool".into())],
        "a call still running after its turn closed"
    );
}

#[tokio::test]
async fn a_previous_turns_token_is_rejected() {
    let h = Harness::new();
    let mut first = h.open(Destination::Live, limits(LONG)).await;
    let old = first.caller.clone();
    first.close(Source::TurnEnd).await;
    let second = h.open(Destination::Live, limits(LONG)).await;
    let ping = json!({"jsonrpc": "2.0", "id": 1, "method": "ping"});
    let replayed = Caller {
        token: old.token.clone(),
        ..second.caller.clone()
    };
    assert_eq!(
        replayed.post(Some(&old.token), ping.clone()).await.status(),
        401
    );
    assert_eq!(
        second
            .caller
            .post(Some(&second.caller.token), ping)
            .await
            .status(),
        200
    );
    // The old address answers nothing at all (unless the system handed the
    // second turn the same port).
    if old.url != second.caller.url {
        assert!(old.client.post(&old.url).send().await.is_err());
    }
}

// ---- the request book alone ----

#[test]
fn a_request_is_decided_by_whoever_removes_it() {
    let r = Requests::new();
    let mut rx = r.park(RUN, USER, "rq_a");
    assert!(r.take("rq_a"));
    assert!(!r.take("rq_a"), "only one remover");
    assert!(rx.try_recv().is_err(), "a taken request gets no answer");
    assert_eq!(
        r.answer(RUN, "rq_a", USER, true, None),
        Err(AnswerError::Answered)
    );

    let mut rx = r.park(RUN, USER, "rq_b");
    assert_eq!(r.answer(RUN, "rq_b", USER, true, Some(" ok ")), Ok(()));
    assert!(!r.take("rq_b"), "the answer won");
    assert_eq!(
        rx.try_recv().ok(),
        Some(super::Answer {
            allow: true,
            note: Some("ok".into())
        })
    );
    assert_eq!(r.waiting(), 0);
}

#[test]
fn ending_a_run_ends_only_its_requests() {
    let r = Requests::new();
    let _a = r.park(RUN, USER, "rq_a");
    let _b = r.park("run-2", USER, "rq_b");
    assert_eq!(r.end_run(RUN), vec!["rq_a".to_string()]);
    assert_eq!(r.waiting(), 1);
    assert_eq!(
        r.answer(RUN, "rq_a", USER, true, None),
        Err(AnswerError::Answered)
    );
    assert_eq!(r.answer("run-2", "rq_b", USER, false, None), Ok(()));
    assert!(r.end_run("run-3").is_empty());
}

#[test]
fn only_the_last_32_answered_requests_are_remembered() {
    let r = Requests::new();
    for i in 0..33 {
        let id = format!("rq_{i}");
        let _rx = r.park(RUN, USER, &id);
        assert!(r.take(&id));
    }
    assert_eq!(
        r.answer(RUN, "rq_0", USER, true, None),
        Err(AnswerError::Unknown),
        "the oldest was forgotten"
    );
    assert_eq!(
        r.answer(RUN, "rq_1", USER, true, None),
        Err(AnswerError::Answered)
    );
    assert_eq!(
        r.answer(RUN, "rq_1", "someone-else", true, None),
        Err(AnswerError::Unknown)
    );
}

#[test]
fn a_note_is_trimmed_and_cut_to_500_characters() {
    let r = Requests::new();
    for (given, kept) in [
        (Some("  ".to_string()), None),
        (Some("x".repeat(500)), Some("x".repeat(500))),
        (Some("x".repeat(501)), Some("x".repeat(500))),
        (
            Some(format!(" {} ", "\u{e9}".repeat(501))),
            Some("\u{e9}".repeat(500)),
        ),
        (None, None),
    ] {
        let mut rx = r.park(RUN, USER, "rq_n");
        assert_eq!(r.answer(RUN, "rq_n", USER, false, given.as_deref()), Ok(()));
        assert_eq!(rx.try_recv().ok().and_then(|a| a.note), kept);
    }
    assert_eq!(Source::User.as_str(), "user");
    assert_eq!(Source::Timeout.as_str(), "timeout");
    assert_eq!(Source::TurnEnd.as_str(), "turn_end");
}
