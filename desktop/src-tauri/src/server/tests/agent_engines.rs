//! The Engines routes against the web's `blueprints/agent.py`: paths and
//! methods, the session and CSRF checks, and the envelope the carried-over
//! panel reads (`frontend/src/api/agentEngines.ts`). Detection only: the
//! desktop serves the GET and the refresh, nothing else of the web's engines.

use super::*;
use crate::security::Unlocked;

fn harness() -> (H, String, String) {
    let h = H::new();
    h.ctx().security.install(&Unlocked::random().unwrap());
    let (cookie, csrf) = h.session(true);
    (h, cookie, csrf)
}

fn call(method: Method, path: &str, body: Option<&str>, cookie: &str, csrf: &str) -> Request<Body> {
    let r = Request::builder()
        .method(method)
        .uri(path)
        .header(header::ACCEPT, "application/json")
        .header(header::CONTENT_TYPE, "application/json")
        .body(
            body.map(|b| Body::from(b.to_string()))
                .unwrap_or_else(Body::empty),
        )
        .unwrap();
    with_session(r, cookie, Some(csrf))
}

const LIST: &str = "/agent/api/engines";
const REFRESH: &str = "/agent/api/engines/refresh";

#[tokio::test]
async fn engines_routes_are_the_webs() {
    let table = routes::table();
    let agent: Vec<String> = table
        .iter()
        .filter(|r| r.path.starts_with("/agent/api/engines"))
        .map(|r| format!("{} {}", r.method, r.path))
        .collect();
    for route in [format!("GET {LIST}"), format!("POST {REFRESH}")] {
        assert!(agent.contains(&route), "{route} is not routed: {agent:?}");
    }
    assert_eq!(agent.len(), 2, "only detection is served: {agent:?}");
}

#[tokio::test]
async fn engines_routes_need_the_signed_in_user() {
    let h = H::new();
    let anonymous = Request::builder()
        .method(Method::GET)
        .uri(LIST)
        .header(header::ACCEPT, "application/json")
        .body(Body::empty())
        .unwrap();
    let (s, v) = h.json(anonymous).await;
    assert_eq!(s, StatusCode::UNAUTHORIZED);
    assert!(v.get("data").is_none(), "a stranger is told nothing: {v}");
    let anonymous = Request::builder()
        .method(Method::POST)
        .uri(REFRESH)
        .header(header::ACCEPT, "application/json")
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from("{}"))
        .unwrap();
    let (s, _) = h.json(anonymous).await;
    assert!(!s.is_success(), "a refresh answers a stranger: {s}");
}

#[tokio::test]
async fn refresh_needs_the_csrf_token() {
    let (h, cookie, csrf) = harness();
    let no_token = with_session(
        Request::builder()
            .method(Method::POST)
            .uri(REFRESH)
            .header(header::CONTENT_TYPE, "application/json")
            .body(Body::from("{}"))
            .unwrap(),
        &cookie,
        None,
    );
    let (s, _) = h.json(no_token).await;
    assert!(!s.is_success(), "a refresh without the CSRF token: {s}");
    let wrong = with_session(
        Request::builder()
            .method(Method::POST)
            .uri(REFRESH)
            .header(header::CONTENT_TYPE, "application/json")
            .body(Body::from("{}"))
            .unwrap(),
        &cookie,
        Some("not-the-token"),
    );
    let (s, _) = h.json(wrong).await;
    assert!(!s.is_success(), "a refresh with another token: {s}");
    let (s, _) = h
        .json(call(Method::POST, REFRESH, Some("{}"), &cookie, &csrf))
        .await;
    assert_eq!(s, StatusCode::ACCEPTED, "the same request with the token");
}

#[tokio::test]
async fn get_answers_the_listing_envelope() {
    let (h, c, t) = harness();
    let (s, v) = h.json(call(Method::GET, LIST, None, &c, &t)).await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert_eq!(v["status"], "success");
    let data = &v["data"];
    let engines = data["engines"].as_array().expect("engines is a list");
    assert_eq!(engines.len(), 1, "Claude Code only");
    assert_eq!(engines[0]["kind"], "claude_code");
    assert_eq!(engines[0]["title"], "Claude Code");
    let shell = data["command_shell"].as_str().unwrap_or_default();
    assert!(shell == "sh" || shell == "powershell", "{shell:?}");
    let expected = if cfg!(windows) { "powershell" } else { "sh" };
    assert_eq!(shell, expected);
    assert!(data["refreshing"].is_boolean());
    assert_eq!(data["run_as"], Value::Null);
    // Before a check has answered, the sign-in is unknown, never signed out.
    let signed_in = &engines[0]["signed_in"];
    assert!(signed_in.is_null() || signed_in.is_boolean());
    if engines[0]["checked_at"].is_null() {
        assert!(
            signed_in.is_null(),
            "no check yet must not read as signed out"
        );
    }
}

#[tokio::test]
async fn the_first_read_starts_a_check_without_waiting_for_it() {
    let (h, c, t) = harness();
    let started = std::time::Instant::now();
    let (s, v) = h.json(call(Method::GET, LIST, None, &c, &t)).await;
    assert_eq!(s, StatusCode::OK);
    assert!(
        started.elapsed() < std::time::Duration::from_secs(3),
        "a read never waits on a probe: {:?}",
        started.elapsed()
    );
    if v["data"]["engines"][0]["checked_at"].is_null() {
        assert_eq!(v["data"]["refreshing"], json!(true), "{v}");
    }
}

#[tokio::test]
async fn refresh_answers_202_refreshing_true() {
    let (h, c, t) = harness();
    for _ in 0..2 {
        let (s, v) = h
            .json(call(Method::POST, REFRESH, Some("{}"), &c, &t))
            .await;
        assert_eq!(s, StatusCode::ACCEPTED, "{v}");
        assert_eq!(
            v,
            json!({"status": "success", "data": {"refreshing": true}}),
            "a second refresh while one runs answers the same"
        );
    }
}
