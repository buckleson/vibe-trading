//! The bridge's HTTP side: one `POST /mcp` of stateless JSON-RPC, behind
//! the Host, Origin and token checks.
//!
//! Any program on this computer can reach the port, so before a body is
//! read: the `Host` header must name this listener, any `Origin` header
//! (a browser) is refused, and the bearer token must match, compared in
//! constant time. At most [`super::Limits::connections`] requests are
//! served at once and a body is at most [`super::Limits::max_body`].

use super::calls::{Reply, Shared};
use axum::body::Bytes;
use axum::extract::{DefaultBodyLimit, Request, State};
use axum::http::{header, HeaderMap, StatusCode};
use axum::middleware::{self, Next};
use axum::response::{IntoResponse, Response};
use axum::routing::post;
use axum::{Json, Router};
use serde_json::{json, Value};
use std::sync::Arc;
use subtle::ConstantTimeEq;
use tokio::sync::Semaphore;

const LATEST_PROTOCOL: &str = "2025-06-18";
const PROTOCOLS: [&str; 3] = ["2025-06-18", "2025-03-26", "2024-11-05"];

struct Gate {
    shared: Arc<Shared>,
    token: String,
    host: String,
    served: Semaphore,
}

/// The router for one turn's listener.
pub(super) fn router(shared: Arc<Shared>, token: String, port: u16) -> Router {
    let max_body = shared.limits.max_body;
    let gate = Arc::new(Gate {
        served: Semaphore::new(shared.limits.connections.max(1)),
        shared,
        token,
        host: format!("127.0.0.1:{}", port),
    });
    Router::new()
        .route("/mcp", post(rpc))
        .layer(DefaultBodyLimit::max(max_body))
        .layer(middleware::from_fn_with_state(gate.clone(), check))
        .with_state(gate)
}

fn refuse(status: StatusCode) -> Response {
    status.into_response()
}

fn token_matches(headers: &HeaderMap, expected: &str) -> bool {
    let given = headers
        .get(header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.strip_prefix("Bearer "))
        .unwrap_or("");
    given.as_bytes().ct_eq(expected.as_bytes()).into()
}

async fn check(State(gate): State<Arc<Gate>>, req: Request, next: Next) -> Response {
    let headers = req.headers();
    let host_ok = headers
        .get(header::HOST)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|h| h == gate.host);
    if !host_ok || headers.contains_key(header::ORIGIN) {
        return refuse(StatusCode::FORBIDDEN);
    }
    if !token_matches(headers, &gate.token) {
        return refuse(StatusCode::UNAUTHORIZED);
    }
    let Ok(_slot) = gate.served.try_acquire() else {
        return refuse(StatusCode::TOO_MANY_REQUESTS);
    };
    next.run(req).await
}

fn error(id: &Value, code: i64, message: &str) -> Value {
    json!({"jsonrpc": "2.0", "id": id, "error": {"code": code, "message": message}})
}

fn result(id: &Value, result: Value) -> Value {
    json!({"jsonrpc": "2.0", "id": id, "result": result})
}

async fn rpc(State(gate): State<Arc<Gate>>, body: Bytes) -> Response {
    let Ok(Value::Object(message)) = serde_json::from_slice::<Value>(&body) else {
        let reply = error(&Value::Null, -32600, "Invalid request");
        return (StatusCode::BAD_REQUEST, Json(reply)).into_response();
    };
    // No id: a notification, which gets no reply.
    let Some(id) = message.get("id").cloned() else {
        return refuse(StatusCode::ACCEPTED);
    };
    let method = message.get("method").and_then(Value::as_str).unwrap_or("");
    let params = message.get("params").cloned().unwrap_or(Value::Null);
    Json(answer(&gate.shared, &id, method, &params).await).into_response()
}

async fn answer(shared: &Arc<Shared>, id: &Value, method: &str, params: &Value) -> Value {
    match method {
        "initialize" => {
            let asked = params.get("protocolVersion").and_then(Value::as_str);
            let version = asked
                .filter(|v| PROTOCOLS.contains(v))
                .unwrap_or(LATEST_PROTOCOL);
            result(
                id,
                json!({
                    "protocolVersion": version,
                    "capabilities": {"tools": {}},
                    "serverInfo": {"name": super::SERVER_NAME, "version": env!("CARGO_PKG_VERSION")},
                }),
            )
        }
        "ping" => result(id, json!({})),
        "tools/list" => result(id, json!({"tools": listing(shared)})),
        "tools/call" => call(shared, id, params).await,
        _ => error(id, -32601, "Method not found"),
    }
}

fn listing(shared: &Shared) -> Vec<Value> {
    shared
        .tools
        .iter()
        .map(|t| {
            let spec = t.spec();
            json!({
                "name": spec.name,
                "description": spec.description,
                "inputSchema": spec.parameters,
            })
        })
        .collect()
}

async fn call(shared: &Arc<Shared>, id: &Value, params: &Value) -> Value {
    let Some(name) = params.get("name").and_then(Value::as_str) else {
        return error(id, -32602, "A tool call needs a name");
    };
    let arguments = params.get("arguments").cloned().unwrap_or(Value::Null);
    let Reply { text, is_error } = shared.call(name, &arguments).await;
    result(
        id,
        json!({"content": [{"type": "text", "text": text}], "isError": is_error}),
    )
}
