//! The supervisor against a fake `claude`: a shell script that reads the
//! `mcp.json` it was started with, calls the real bridge over loopback with
//! `curl`, and prints the stream-json lines Claude Code would print. It
//! writes its argv, its stdin and its pids into a folder of the test's own,
//! so each test reads what the supervisor really started.

use super::{eventually, script, settled, world, Scripted, BOUND};
use crate::agent::chat::{self, Caller, Refusal, Streaming};
use crate::agent::contract::approval::{ApprovalHook, Decision, DecisionScope};
use crate::agent::contract::frames::{DoneReason, Frame};
use crate::agent::contract::tool::{
    AgentTool, Surfaces, ToolCtx, ToolGroup, ToolOutcome, ToolSpec,
};
use crate::agent::conversations::store;
use crate::agent::engines::cli::folder::default_root;
use crate::agent::engines::cli::stream::words::KEPT_OFF;
use crate::agent::engines::scratch_dir;
use crate::agent::run::TURN_TOO_LONG_MESSAGE;
use crate::agent::stream::Slot;
use crate::brokers::BrokerRegistry;
use crate::services::auth_service::AuthService;
use crate::state::testing::{build, TestCtx};
use crate::state::AppState;
use async_trait::async_trait;
use parking_lot::Mutex;
use serde_json::{json, Map, Value};
use std::fs;
use std::path::PathBuf;
use std::sync::{Arc, LazyLock};
use std::time::Duration;
use tokio::sync::mpsc;

const USER: &str = "trader";
const SESSION: &str = "browser-1";

// ---- the fake claude ----

/// What every fake does first, and the helpers that print Claude Code's
/// lines. `@OUT@` is the test's own folder.
const PRELUDE: &str = r##"
OUT='@OUT@'
echo $$ > "$OUT/pid.$$"
n=1; while [ -e "$OUT/stdin.$n" ]; do n=$((n+1)); done
cat > "$OUT/stdin.$n"
printf '%s\n' "$@" > "$OUT/argv.$n"
MCP=; ALLOWED=
while [ $# -gt 0 ]; do
  case "$1" in --mcp-config) MCP=$2;; --allowedTools) ALLOWED=$2;; esac
  shift
done
URL=$(sed -n 's/.*"url":"\([^"]*\)".*/\1/p' "$MCP")
TOKEN=$(sed -n 's/.*Bearer \([^"]*\)".*/\1/p' "$MCP")
TOOLS=$(printf '%s' "$ALLOWED" | sed 's/[^,][^,]*/"&"/g')
init() {
  printf '{"type":"system","subtype":"init","model":"fake-claude","tools":[%s],"mcp_servers":[{"name":"hypertrade","status":"connected"}]}\n' "$TOOLS"
}
delta() {
  printf '{"type":"stream_event","event":{"type":"content_block_delta","index":0,"delta":{"type":"text_delta","text":"%s"}}}\n' "$1"
}
said() {
  printf '{"type":"assistant","message":{"role":"assistant","content":[{"type":"text","text":"%s"}]}}\n' "$1"
}
callt() {
  printf '{"type":"stream_event","event":{"type":"message_start","message":{"role":"assistant","content":[]}}}\n'
  printf '{"type":"stream_event","event":{"type":"content_block_start","index":0,"content_block":{"type":"tool_use","id":"%s","name":"mcp__hypertrade__%s","input":{}}}}\n' "$1" "$2"
  printf '{"type":"assistant","message":{"role":"assistant","content":[{"type":"tool_use","id":"%s","name":"mcp__hypertrade__%s","input":%s}]}}\n' "$1" "$2" "$3"
}
back() {
  printf '{"type":"user","message":{"role":"user","content":[{"type":"tool_result","tool_use_id":"%s","content":[{"type":"text","text":"%s"}],"is_error":%s}]}}\n' "$1" "$2" "$3"
}
finish() {
  printf '{"type":"result","subtype":"success","is_error":false,"result":"done","usage":{"input_tokens":10,"output_tokens":5},"modelUsage":{"fake-claude":{"contextWindow":1000}}}\n'
}
callrpc() {
  curl -s --max-time 60 --noproxy '*' -H "Authorization: Bearer $TOKEN" \
    -H 'Content-Type: application/json' -H 'Accept: application/json, text/event-stream' \
    -d "{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"tools/call\",\"params\":{\"name\":\"$1\",\"arguments\":$2}}" "$URL"
}
"##;

const TEXT: &str = r#"init; delta Hel; delta lo; said Hello; finish"#;

/// A reply that says what it did, then asks for an order.
const ORDER: &str = r#"
init
callt toolu_1 get_quote '{"symbol":"INFY"}'
callrpc get_quote '{"symbol":"INFY"}' > "$OUT/quote"
back toolu_1 ok false
callt toolu_2 draw '{"symbol":"INFY"}'
callrpc draw '{"symbol":"INFY"}' > "$OUT/draw"
back toolu_2 ok false
callt toolu_3 place_order '{"symbol":"INFY","quantity":1}'
callrpc place_order '{"symbol":"INFY","quantity":1}' > "$OUT/order"
back toolu_3 placed false
said Placed
finish
"#;

/// Asks for an order and then waits, as a CLI waits for its call.
const ORDER_AND_WAIT: &str = r#"
init
callt toolu_1 place_order '{"symbol":"INFY","quantity":1}'
callrpc place_order '{"symbol":"INFY","quantity":1}' > "$OUT/order"
sleep 30
"#;

/// Starts and waits, with a child of its own to be killed with it.
const HANG: &str = r#"
init
sleep 30 &
echo $! > "$OUT/kid.$$"
wait
"#;

/// An `init` that lists a tool of Claude Code's own.
const OWN_TOOL: &str = r#"
printf '{"type":"system","subtype":"init","model":"m","tools":[%s,"Bash"],"mcp_servers":[{"name":"hypertrade","status":"connected"}]}\n' "$TOOLS"
sleep 30 &
echo $! > "$OUT/kid.$$"
wait
"#;

// ---- the tools, the approval trail ----

/// `(run id, tool)` of every call a spy tool ran.
static RAN: LazyLock<Mutex<Vec<(String, String)>>> = LazyLock::new(|| Mutex::new(Vec::new()));

struct Spy(ToolSpec);

#[async_trait]
impl AgentTool for Spy {
    fn spec(&self) -> &ToolSpec {
        &self.0
    }

    async fn call(&self, ctx: &ToolCtx, args: Map<String, Value>) -> ToolOutcome {
        RAN.lock()
            .push((ctx.run_id.clone(), self.0.name.to_string()));
        if self.0.name == "draw" {
            ctx.viz
                .emit("draw", "candles", Map::new(), "INFY", "history_service");
        }
        ToolOutcome::json(&json!({"tool": self.0.name, "args": args}))
    }
}

fn spy(name: &'static str, needs_approval: bool) -> Arc<dyn AgentTool> {
    Arc::new(Spy(ToolSpec {
        name,
        description: format!("{name} things.").into(),
        parameters: json!({
            "type": "object",
            "properties": {"symbol": {"type": "string"}, "quantity": {"type": "integer"}},
            "required": ["symbol"],
            "additionalProperties": false
        }),
        needs_approval,
    }))
}

fn spies(_: &ToolCtx) -> Vec<Arc<dyn AgentTool>> {
    vec![
        spy("get_quote", false),
        spy("draw", false),
        spy("place_order", true),
    ]
}

const TOOLKITS: &[ToolGroup] = &[ToolGroup {
    key: "test",
    surfaces: Surfaces::ALL,
    requires: &[],
    order: 10,
    description: "",
    build: spies,
}];

/// `(request id, tool, approved, actor)` of every decision written.
#[derive(Default)]
struct Trail(Mutex<Vec<(String, String, bool, String)>>);

#[async_trait]
impl ApprovalHook for Trail {
    async fn decided(&self, _app: &Arc<AppState>, scope: &DecisionScope, decisions: &[Decision]) {
        let mut trail = self.0.lock();
        for d in decisions {
            trail.push((
                d.tool_call_id.clone(),
                d.tool_name.clone(),
                d.approved,
                scope.actor.clone(),
            ));
        }
    }

    async fn abandoned(&self, _app: &Arc<AppState>, _run_id: &str) {}
}

// ---- the rig ----

struct Rig {
    t: TestCtx,
    dir: tempfile::TempDir,
    trail: Arc<Trail>,
}

impl Rig {
    /// A signed-in Claude Code whose `claude` runs `body`, found by the real
    /// check and started by the real supervisor.
    async fn new(body: &str) -> Rig {
        let t = build(
            BrokerRegistry::new(),
            crate::agent::tools::testkit::friday_morning(),
        );
        AuthService::setup(&t.ctx, USER, "t@example.com", "Str0ng!Passw0rd").unwrap();
        t.ctx.agent.set_toolkits(TOOLKITS);
        let trail = Arc::new(Trail::default());
        t.ctx.agent.set_approvals(trail.clone());
        let dir = tempfile::tempdir().unwrap();
        fs::create_dir_all(dir.path().join("out")).unwrap();
        let out = dir.path().join("out");
        let text = PRELUDE.replace("@OUT@", &out.to_string_lossy()) + body;
        let inputs = world(dir.path(), false);
        script(&dir.path().join("bin"), "claude", &text);
        t.ctx
            .agent
            .engines()
            .use_seam(inputs, Arc::new(Scripted::SIGNED_IN));
        let rig = Rig { t, dir, trail };
        rig.recheck().await;
        rig
    }

    fn app(&self) -> &Arc<AppState> {
        &self.t.ctx
    }

    fn out(&self) -> PathBuf {
        self.dir.path().join("out")
    }

    async fn recheck(&self) {
        let scratch = scratch_dir(&self.app().data_dir);
        settled(self.app().agent.engines(), &scratch).await;
    }

    fn caller() -> Caller {
        Caller {
            user: USER.into(),
            session: SESSION.into(),
        }
    }

    async fn start(&self, body: Value) -> Result<Streaming, Refusal> {
        let Value::Object(body) = body else {
            panic!("a body is an object");
        };
        chat::start(self.app(), &Rig::caller(), body).await
    }

    async fn send(&self, message: &str) -> Live {
        let s = self
            .start(json!({"message": message, "trading_enabled": true, "engine": "claude_code"}))
            .await
            .unwrap_or_else(|r| panic!("the turn starts: {}", r.message()));
        Live::new(s)
    }

    fn answer(
        &self,
        run_id: &str,
        request_id: &str,
        decision: &str,
        note: Option<&str>,
    ) -> Result<Value, Refusal> {
        let mut body = Map::new();
        body.insert("decision".into(), json!(decision));
        if let Some(note) = note {
            body.insert("note".into(), json!(note));
        }
        chat::answer_request(self.app(), &Rig::caller(), run_id, request_id, &body)
    }

    fn run_dir(&self, run_id: &str) -> PathBuf {
        default_root(&self.app().data_dir).join(run_id)
    }

    /// The pids the fakes and their children wrote, whole lines only.
    fn pids(&self, prefix: &str) -> Vec<i32> {
        let mut pids = Vec::new();
        for entry in fs::read_dir(self.out()).unwrap().flatten() {
            let name = entry.file_name().to_string_lossy().into_owned();
            if !name.starts_with(prefix) {
                continue;
            }
            let text = fs::read_to_string(entry.path()).unwrap_or_default();
            if let Some(pid) = text.strip_suffix('\n').and_then(|t| t.trim().parse().ok()) {
                pids.push(pid);
            }
        }
        pids
    }

    fn file(&self, name: &str) -> String {
        fs::read_to_string(self.out().join(name)).unwrap_or_default()
    }

    fn ran(&self, run_id: &str, tool: &str) -> usize {
        RAN.lock()
            .iter()
            .filter(|(r, t)| r == run_id && t == tool)
            .count()
    }

    /// Everything a finished turn must have let go of.
    async fn assert_clean(&self, run_id: &str) {
        assert!(
            !self.run_dir(run_id).exists(),
            "the run folder is gone once the stream has ended"
        );
        let pids: Vec<i32> = [self.pids("pid."), self.pids("kid.")].concat();
        assert!(!pids.is_empty(), "the fake ran");
        assert!(
            eventually(BOUND, || pids.iter().all(|p| gone(*p))).await,
            "the child and its own children are gone: {pids:?}"
        );
        let app = self.app();
        assert!(
            eventually(BOUND, || app.agent.runs().is_empty()).await,
            "the run left the registry"
        );
        assert_eq!(app.agent.engines().requests().waiting(), 0);
    }
}

/// Whether a process has ended (a zombie counts: nothing of it runs).
fn gone(pid: i32) -> bool {
    #[cfg(target_os = "linux")]
    {
        match fs::read_to_string(format!("/proc/{pid}/stat")) {
            Err(_) => true,
            Ok(stat) => stat
                .rsplit(')')
                .next()
                .is_some_and(|rest| rest.trim_start().starts_with('Z')),
        }
    }
    #[cfg(not(target_os = "linux"))]
    {
        // SAFETY: kill with signal 0 sends nothing; it only asks whether the
        // pid exists. It takes two integers and no pointers.
        unsafe { libc::kill(pid, 0) != 0 }
    }
}

/// A stream read as the page reads it.
struct Live {
    rx: mpsc::Receiver<Frame>,
    _slot: Slot,
    seen: Vec<Value>,
}

impl Live {
    fn new(s: Streaming) -> Live {
        Live {
            rx: s.frames,
            _slot: s.slot,
            seen: Vec::new(),
        }
    }

    async fn next(&mut self) -> Option<Value> {
        let frame = tokio::time::timeout(BOUND, self.rx.recv())
            .await
            .expect("a frame within the bound")?;
        let value = frame.to_value();
        self.seen.push(value.clone());
        Some(value)
    }

    /// Reads up to and including the first frame of this type.
    async fn until(&mut self, kind: &str) -> Value {
        while let Some(frame) = self.next().await {
            if frame["type"] == kind {
                return frame;
            }
        }
        panic!("the stream ended before a {kind} frame: {:?}", self.types());
    }

    /// Reads to the end of the stream.
    async fn rest(&mut self) {
        while self.next().await.is_some() {}
    }

    fn types(&self) -> Vec<String> {
        self.seen
            .iter()
            .map(|f| f["type"].as_str().unwrap_or_default().to_string())
            .collect()
    }

    fn first(&self, kind: &str) -> Value {
        self.seen
            .iter()
            .find(|f| f["type"] == kind)
            .cloned()
            .unwrap_or_else(|| panic!("no {kind} frame in {:?}", self.types()))
    }

    fn position(&self, kind: &str, key: &str, value: &str) -> usize {
        self.seen
            .iter()
            .position(|f| f["type"] == kind && f[key] == value)
            .unwrap_or_else(|| panic!("no {kind} with {key}={value} in {:?}", self.types()))
    }

    fn run_id(&self) -> String {
        self.first("start")["run_id"]
            .as_str()
            .unwrap_or_default()
            .to_string()
    }

    fn last_done(&self) -> Value {
        self.seen.last().cloned().unwrap_or_default()
    }
}

// ---- the turns ----

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_text_turn_streams_start_tokens_usage_done_and_is_stored() {
    let rig = Rig::new(TEXT).await;
    let mut live = rig.send("hi").await;
    live.rest().await;
    assert_eq!(live.types(), ["start", "token", "token", "usage", "done"]);
    assert_eq!(live.seen[1]["delta"], "Hel");
    assert_eq!(live.seen[3]["billing"], "subscription");
    assert_eq!(
        live.seen[3]["cost_usd"],
        Value::Null,
        "a plan turn has no price"
    );
    assert_eq!(live.last_done()["reason"], "stop");
    rig.assert_clean(&live.run_id()).await;

    let conversation = live.seen[0]["conversation_id"].as_i64().unwrap();
    let messages = rig
        .app()
        .blocking(move |c| store::list_messages(&*c.sqlite.conn()?, conversation, 10))
        .await
        .unwrap();
    let said: Vec<(&str, &str)> = messages
        .iter()
        .map(|m| (m.role.as_str(), m.content.as_str()))
        .collect();
    assert_eq!(said, [("user", "hi"), ("assistant", "Hello")]);

    // What Claude Code was started with: the message on stdin, never in argv.
    assert_eq!(rig.file("stdin.1"), "hi");
    let argv = rig.file("argv.1");
    assert!(!argv.lines().any(|l| l == "hi"), "{argv}");
    assert!(argv.contains("--strict-mcp-config") && argv.contains("--tools"));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_order_turn_shows_the_card_and_runs_on_allow() {
    let rig = Rig::new(ORDER).await;
    let mut live = rig.send("buy one INFY").await;
    let request = live.until("engine_request").await;
    let (run_id, request_id) = (
        live.run_id(),
        request["request_id"].as_str().unwrap().to_string(),
    );
    assert_eq!(request["run_id"], json!(run_id));
    assert!(request_id.starts_with("rq_"), "{request_id}");
    assert_eq!(
        (
            request["kind"].clone(),
            request["tool"].clone(),
            request["paper"].clone()
        ),
        (json!("order"), json!("place_order"), json!(false)),
        "a Live order says so"
    );
    assert_eq!(request["args"]["symbol"], "INFY");
    assert_eq!(request["missing"], json!([]));
    assert!(request["expires_at"].as_f64().unwrap_or_default() > 1.0e9);
    assert_eq!(
        rig.ran(&run_id, "place_order"),
        0,
        "nothing runs while the card waits"
    );

    rig.answer(&run_id, &request_id, "allow", None)
        .expect("the answer is taken");
    live.rest().await;

    let resolved = live.first("engine_request_resolved");
    assert_eq!(
        (resolved["decision"].clone(), resolved["source"].clone()),
        (json!("allow"), json!("user"))
    );
    assert!(
        live.position("tool_start", "name", "place_order")
            < live.position("engine_request", "request_id", &request_id)
    );
    assert!(
        live.position("engine_request", "request_id", &request_id)
            < live.position("engine_request_resolved", "request_id", &request_id)
    );
    // The chart the draw tool left goes out right after its result.
    let drawn = live.position("tool_end", "name", "draw");
    assert_eq!(live.seen[drawn + 1]["type"], "viz");
    assert_eq!(live.last_done()["reason"], "stop");
    assert_eq!(rig.ran(&run_id, "get_quote"), 1);
    assert_eq!(
        rig.ran(&run_id, "place_order"),
        1,
        "an allowed order runs once"
    );
    assert!(
        rig.file("order").contains(r#"\"tool\":\"place_order\""#)
            || rig.file("order").contains("place_order")
    );
    let trail = rig.trail.0.lock().clone();
    assert_eq!(
        trail,
        [(
            request_id,
            "place_order".to_string(),
            true,
            USER.to_string()
        )]
    );
    rig.assert_clean(&run_id).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_declined_order_in_sandbox_never_runs_and_the_card_names_the_sandbox() {
    let rig = Rig::new(ORDER).await;
    rig.app().sqlite.set_analyze_mode(true).unwrap();
    let mut live = rig.send("buy one INFY").await;
    let request = live.until("engine_request").await;
    assert_eq!(
        request["paper"],
        json!(true),
        "the card goes to the Sandbox"
    );
    let (run_id, request_id) = (
        live.run_id(),
        request["request_id"].as_str().unwrap().to_string(),
    );
    rig.answer(&run_id, &request_id, "deny", Some("not now"))
        .unwrap();
    live.rest().await;
    assert_eq!(live.first("engine_request_resolved")["decision"], "deny");
    assert_eq!(rig.ran(&run_id, "place_order"), 0);
    let reply = rig.file("order");
    assert!(
        reply.contains("declined") && reply.contains("not now"),
        "{reply}"
    );
    assert!(!rig.trail.0.lock()[0].2);
    rig.assert_clean(&run_id).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn stop_while_waiting_denies_and_kills() {
    let rig = Rig::new(ORDER_AND_WAIT).await;
    let mut live = rig.send("buy one INFY").await;
    let request = live.until("engine_request").await;
    let run_id = live.run_id();
    assert!(
        rig.app().agent.runs().cancel(&run_id, SESSION),
        "Stop finds the run"
    );
    live.rest().await;
    let resolved = live.first("engine_request_resolved");
    assert_eq!(
        (
            resolved["decision"].clone(),
            resolved["source"].clone(),
            resolved["request_id"].clone()
        ),
        (
            json!("deny"),
            json!("turn_end"),
            request["request_id"].clone()
        )
    );
    assert_eq!(live.last_done()["reason"], "cancelled");
    assert_eq!(
        rig.ran(&run_id, "place_order"),
        0,
        "a stopped order never runs"
    );
    let trail = rig.trail.0.lock().clone();
    assert_eq!(trail.len(), 1);
    assert_eq!((trail[0].1.as_str(), trail[0].2), ("place_order", false));
    rig.assert_clean(&run_id).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn client_gone_while_waiting_denies_and_kills() {
    let rig = Rig::new(ORDER_AND_WAIT).await;
    let mut live = rig.send("buy one INFY").await;
    live.until("engine_request").await;
    let run_id = live.run_id();
    drop(live);
    let app = rig.app().clone();
    assert!(
        eventually(BOUND, || app.agent.runs().is_empty()).await,
        "the turn ended when its reader went away"
    );
    assert_eq!(rig.ran(&run_id, "place_order"), 0);
    let trail = rig.trail.0.lock().clone();
    assert_eq!(
        trail.len(),
        1,
        "the waiting request was refused and recorded"
    );
    assert!(!trail[0].2);
    rig.assert_clean(&run_id).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn turn_limit_kills_the_tree_and_says_too_long() {
    let rig = Rig::new(HANG).await;
    rig.app().agent.set_turn_limit(Duration::from_millis(1500));
    let mut live = rig.send("hello").await;
    live.rest().await;
    assert_eq!(live.types(), ["start", "error", "done"]);
    assert_eq!(live.seen[1]["message"], TURN_TOO_LONG_MESSAGE);
    assert_eq!(live.last_done()["reason"], json!(DoneReason::Incomplete));
    assert!(
        !rig.pids("kid.").is_empty(),
        "the fake's own child had started"
    );
    rig.assert_clean(&live.run_id()).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn stop_all_kills_every_engine_turn() {
    let rig = Rig::new(HANG).await;
    let (mut a, mut b) = (rig.send("one").await, rig.send("two").await);
    assert!(
        eventually(BOUND, || rig.pids("kid.").len() == 2).await,
        "both children are running"
    );
    assert_eq!(rig.app().agent.stop_all(), 2);
    a.rest().await;
    b.rest().await;
    for live in [&a, &b] {
        assert_eq!(live.last_done()["reason"], "cancelled");
        assert_eq!(live.types(), ["start", "done"]);
    }
    rig.assert_clean(&a.run_id()).await;
    rig.assert_clean(&b.run_id()).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_third_concurrent_turn_is_refused() {
    let rig = Rig::new(HANG).await;
    let (mut a, mut b) = (rig.send("one").await, rig.send("two").await);
    let refused = rig
        .start(json!({"message": "three", "engine": "claude_code"}))
        .await
        .err()
        .expect("a third is refused");
    assert_eq!(refused.status, 429);
    assert_eq!(
        refused.message(),
        "Claude Code is already answering two chats. Wait for one to finish."
    );
    rig.app().agent.stop_all();
    a.rest().await;
    b.rest().await;
    let app = rig.app().clone();
    assert!(
        eventually(BOUND, || app.agent.engines().admit_turn().is_some()).await,
        "a finished turn frees its place"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_violation_keeps_claude_code_off_until_recheck() {
    let rig = Rig::new(OWN_TOOL).await;
    let mut live = rig.send("hello").await;
    live.rest().await;
    assert_eq!(live.types(), ["start", "error", "done"]);
    assert_eq!(live.seen[1]["message"], KEPT_OFF);
    assert_eq!(live.last_done()["reason"], json!(DoneReason::Incomplete));
    rig.assert_clean(&live.run_id()).await;

    let scratch = scratch_dir(&rig.app().data_dir);
    let engines = rig.app().agent.engines();
    assert_eq!(engines.ready(&scratch).err().as_deref(), Some(KEPT_OFF));
    let refused = rig
        .start(json!({"message": "again", "engine": "claude_code"}))
        .await
        .err()
        .unwrap();
    assert_eq!((refused.status, refused.message()), (409, KEPT_OFF));
    let row = engines.listing(&scratch)["engines"][0].clone();
    assert_eq!(
        (row["enabled"].clone(), row["reason"].clone()),
        (json!(false), json!(KEPT_OFF))
    );

    rig.recheck().await;
    assert!(
        engines.ready(&scratch).is_ok(),
        "Re-check lets chats start again"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn history_of_an_engine_turn_is_replayed_to_the_next_turn() {
    let rig = Rig::new(TEXT).await;
    let mut first = rig.send("first question").await;
    first.rest().await;
    let conversation = first.seen[0]["conversation_id"].as_i64().unwrap();
    let mut second = Live::new(
        rig.start(json!({"message": "second one", "conversation_id": conversation, "engine": "claude_code"}))
            .await
            .unwrap_or_else(|r| panic!("{}", r.message())),
    );
    second.rest().await;
    assert_eq!(
        rig.file("stdin.1"),
        "first question",
        "nothing before the first turn"
    );
    let replayed = rig.file("stdin.2");
    assert!(
        replayed.starts_with("EARLIER IN THIS CONVERSATION (context only)"),
        "{replayed}"
    );
    assert!(replayed.contains("first question") && replayed.contains("Assistant: Hello"));
    assert!(replayed.ends_with("second one"), "{replayed}");
    rig.assert_clean(&second.run_id()).await;
}
