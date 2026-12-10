//! Claude Code detection (the discovery routes of the web's
//! `blueprints/agent.py`): what was found and a re-check. Both share the
//! 240-a-minute limit; the POST carries the session's CSRF token like every
//! write.

use super::{answer, ApiCaller, Caller};
use crate::agent::engines::scratch_dir;
use crate::agent::models::success;
use crate::server::routes::{Access, RouteSpec};
use crate::state::AppState;
use axum::{
    extract::State,
    http::{Method, StatusCode},
    response::Response,
    routing::{get, post, MethodRouter},
};
use serde_json::json;
use std::sync::Arc;

type Ctx = State<Arc<AppState>>;

/// `GET /agent/api/engines`: never waits on a check.
pub async fn list(State(ctx): Ctx, Caller(_): ApiCaller) -> Response {
    let listing = ctx.agent.engines().listing(&scratch_dir(&ctx.data_dir));
    answer(Ok(success(json!({"data": listing}))), StatusCode::OK)
}

/// `POST /agent/api/engines/refresh`: starts a check that rebuilds the
/// search path. One already running is answered the same way, as the web
/// does: the page polls until `refreshing` is false.
pub async fn refresh(State(ctx): Ctx, Caller(_): ApiCaller) -> Response {
    ctx.agent
        .engines()
        .request_refresh(&scratch_dir(&ctx.data_dir), true);
    answer(
        Ok(success(json!({"data": {"refreshing": true}}))),
        StatusCode::ACCEPTED,
    )
}

pub fn table() -> Vec<RouteSpec> {
    let spec =
        |path: &'static str, method: Method, make: fn() -> MethodRouter<Arc<AppState>>| RouteSpec {
            path,
            method,
            access: Access::User,
            make,
        };
    vec![
        spec("/agent/api/engines", Method::GET, || get(list)),
        spec("/agent/api/engines/refresh", Method::POST, || post(refresh)),
    ]
}
