//! A chat answered by Claude Code, at its HTTP edge: what the stream route
//! refuses before anything streams, and the route that answers a request
//! waiting for the trader. The turn itself is tested where it runs
//! (`agent::engines::turn::tests`).

use super::*;
use crate::agent::chat::{REQUEST_ANSWERED, REQUEST_NOT_FOUND};
use crate::agent::engines::scratch_dir;
use crate::agent::engines::turn::ready::{CHECKING, NOT_INSTALLED};
use crate::agent::engines::turn::tests::{settled, world, Scripted};
use crate::security::Unlocked;

const STREAM: &str = "/agent/api/chat/stream";

fn harness() -> (H, String, String) {
    let h = H::new();
    h.ctx().security.install(&Unlocked::random().unwrap());
    let (cookie, csrf) = h.session(true);
    (h, cookie, csrf)
}

fn post(path: &str, body: Option<&str>, cookie: &str, csrf: &str) -> Request<Body> {
    let r = Request::builder()
        .method(Method::POST)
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

fn answer_path(run_id: &str, request_id: &str) -> String {
    format!("/agent/api/chat/{run_id}/requests/{request_id}")
}

/// These engines search a folder of the test's own, with a `claude` in it or
/// not, and are asked once.
async fn with_world(h: &H, with_claude: bool) {
    let engines = h.ctx().agent.engines();
    engines.use_seam(
        world(h.t.dir.path(), with_claude),
        Arc::new(Scripted::SIGNED_IN),
    );
    settled(engines, &scratch_dir(&h.ctx().data_dir)).await;
}

// ---- the answer route ----

#[tokio::test]
async fn answer_route_needs_the_signed_in_user() {
    let h = H::new();
    let anonymous = Request::builder()
        .method(Method::POST)
        .uri(answer_path("r1", "rq_1"))
        .header(header::ACCEPT, "application/json")
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from(r#"{"decision":"allow"}"#))
        .unwrap();
    let (s, v) = h.json(anonymous).await;
    // The CSRF check runs ahead of the sign-in check, so a request with
    // neither is turned away by the first; neither lets it through.
    assert!(
        s == StatusCode::UNAUTHORIZED || s == StatusCode::BAD_REQUEST,
        "{s} {v}"
    );
}

#[tokio::test]
async fn answer_route_needs_csrf() {
    let (h, cookie, csrf) = harness();
    let rx = h.ctx().agent.engines().requests().park("r1", USER, "rq_1");
    let path = answer_path("r1", "rq_1");
    let body = r#"{"decision":"allow"}"#;
    for token in [None, Some("not-the-token")] {
        let mut r = post(&path, Some(body), &cookie, &csrf);
        r.headers_mut().remove("x-csrftoken");
        if let Some(t) = token {
            r.headers_mut().insert("x-csrftoken", t.parse().unwrap());
        }
        let (s, _) = h.json(r).await;
        assert!(
            !s.is_success(),
            "an answer without the session's token: {s}"
        );
    }
    assert_eq!(
        h.ctx().agent.engines().requests().waiting(),
        1,
        "still waiting"
    );
    let (s, _) = h.json(post(&path, Some(body), &cookie, &csrf)).await;
    assert_eq!(s, StatusCode::OK, "the same answer with the token");
    assert!(rx.await.is_ok_and(|a| a.allow));
}

#[tokio::test]
async fn answer_route_400_on_bad_decision() {
    let (h, cookie, csrf) = harness();
    let _rx = h.ctx().agent.engines().requests().park("r1", USER, "rq_1");
    let path = answer_path("r1", "rq_1");
    for (body, message) in [
        (r#"{}"#, "decision must be allow or deny"),
        (r#"{"decision":"yes"}"#, "decision must be allow or deny"),
        (r#"{"decision":true}"#, "decision must be allow or deny"),
        (r#"{"decision":"ALLOW"}"#, "decision must be allow or deny"),
        (r#"{"decision":"allow","note":5}"#, "note must be text"),
        (r#"{"decision":"allow","note":["x"]}"#, "note must be text"),
    ] {
        let (s, v) = h.json(post(&path, Some(body), &cookie, &csrf)).await;
        assert_eq!(s, StatusCode::BAD_REQUEST, "{body}: {v}");
        assert_eq!(v["message"], message, "{body}");
    }
    let (s, _) = h.json(post(&path, Some("[]"), &cookie, &csrf)).await;
    assert_eq!(s, StatusCode::BAD_REQUEST, "a body that is not an object");
    assert_eq!(
        h.ctx().agent.engines().requests().waiting(),
        1,
        "no bad answer decided it"
    );
}

#[tokio::test]
async fn answer_route_404_unknown() {
    let (h, cookie, csrf) = harness();
    let requests = h.ctx().agent.engines().requests();
    let _theirs = requests.park("r2", "someone-else", "rq_theirs");
    for path in [
        answer_path("r1", "rq_missing"),
        answer_path("r2", "rq_theirs"),
        answer_path("r1", "rq_theirs"),
    ] {
        let (s, v) = h
            .json(post(&path, Some(r#"{"decision":"allow"}"#), &cookie, &csrf))
            .await;
        assert_eq!(s, StatusCode::NOT_FOUND, "{path}: {v}");
        assert_eq!(v["message"], REQUEST_NOT_FOUND);
    }
    assert_eq!(
        requests.waiting(),
        1,
        "another trader's request is still waiting"
    );
}

#[tokio::test]
async fn answer_route_409_answered() {
    let (h, cookie, csrf) = harness();
    let requests = h.ctx().agent.engines().requests();
    let _rx = requests.park("r1", USER, "rq_1");
    let path = answer_path("r1", "rq_1");
    let (s, _) = h
        .json(post(&path, Some(r#"{"decision":"deny"}"#), &cookie, &csrf))
        .await;
    assert_eq!(s, StatusCode::OK);
    let (s, v) = h
        .json(post(&path, Some(r#"{"decision":"allow"}"#), &cookie, &csrf))
        .await;
    assert_eq!(s, StatusCode::CONFLICT, "{v}");
    assert_eq!(v["message"], REQUEST_ANSWERED);
    assert_eq!(v["message"], "This request was already answered");
}

#[tokio::test]
async fn answer_route_200_resolves_a_parked_request() {
    let (h, cookie, csrf) = harness();
    let rx = h.ctx().agent.engines().requests().park("r1", USER, "rq_1");
    let body = r#"{"decision":"allow","note":"  go ahead  "}"#;
    let (s, v) = h
        .json(post(&answer_path("r1", "rq_1"), Some(body), &cookie, &csrf))
        .await;
    assert_eq!(s, StatusCode::OK, "{v}");
    assert_eq!(v, json!({"status": "success"}));
    let answer = rx.await.expect("the waiting call is answered");
    assert!(answer.allow);
    assert_eq!(answer.note.as_deref(), Some("go ahead"));
}

// ---- the stream route's refusals ----

#[tokio::test]
async fn stream_with_unknown_engine_is_400() {
    let (h, cookie, csrf) = harness();
    for engine in [
        json!("codex"),
        json!(""),
        json!(5),
        json!(true),
        json!(["claude_code"]),
    ] {
        let body = json!({"message": "hi", "engine": engine}).to_string();
        let (s, v) = h.json(post(STREAM, Some(&body), &cookie, &csrf)).await;
        assert_eq!(s, StatusCode::BAD_REQUEST, "{engine}: {v}");
        assert_eq!(v["message"], "engine must be claude_code");
    }
}

#[tokio::test]
async fn stream_with_engine_on_voice_or_chart_is_400() {
    let (h, cookie, csrf) = harness();
    for surface in ["voice", "chart"] {
        let body =
            json!({"message": "hi", "engine": "claude_code", "surface": surface}).to_string();
        let (s, v) = h.json(post(STREAM, Some(&body), &cookie, &csrf)).await;
        assert_eq!(s, StatusCode::BAD_REQUEST, "{surface}: {v}");
        assert_eq!(
            v["message"],
            "Claude Code answers in the Agent chat. Choose a model for voice and the chart panel."
        );
    }
}

#[tokio::test]
async fn stream_with_engine_and_attachment_is_400() {
    let (h, cookie, csrf) = harness();
    let files = json!([{"name": "a.txt", "mime": "text/plain", "data": "aGk="}]);
    let body = json!({"message": "hi", "engine": "claude_code", "attachments": files}).to_string();
    let (s, v) = h.json(post(STREAM, Some(&body), &cookie, &csrf)).await;
    assert_eq!(s, StatusCode::BAD_REQUEST, "{v}");
    assert_eq!(
        v["message"],
        "Claude Code chats in HyperTrade take text only. Remove the file, or choose another model."
    );
    let body = json!({"message": "", "engine": "claude_code"}).to_string();
    let (s, v) = h.json(post(STREAM, Some(&body), &cookie, &csrf)).await;
    assert_eq!(
        (s, v["message"].as_str()),
        (StatusCode::BAD_REQUEST, Some("A message is required"))
    );
}

#[tokio::test]
async fn stream_with_engine_when_not_ready_is_409_with_sentence() {
    let (h, cookie, csrf) = harness();
    let body = json!({"message": "hi", "engine": "claude_code"}).to_string();

    // Nothing has been checked yet: a check starts and the trader is asked to wait.
    h.ctx()
        .agent
        .engines()
        .use_seam(world(h.t.dir.path(), false), Arc::new(Scripted::SIGNED_IN));
    let (s, v) = h.json(post(STREAM, Some(&body), &cookie, &csrf)).await;
    assert_eq!(s, StatusCode::CONFLICT, "{v}");
    assert_eq!(
        (v["kind"].clone(), v["message"].clone()),
        (json!("config"), json!(CHECKING))
    );

    // Checked, and Claude Code is not there.
    settled(h.ctx().agent.engines(), &scratch_dir(&h.ctx().data_dir)).await;
    let (s, v) = h.json(post(STREAM, Some(&body), &cookie, &csrf)).await;
    assert_eq!(s, StatusCode::CONFLICT, "{v}");
    assert_eq!(
        (v["kind"].clone(), v["message"].clone()),
        (json!("config"), json!(NOT_INSTALLED))
    );
    assert!(
        h.ctx().agent.slots().open() == 0,
        "a refused chat holds no stream slot"
    );
}

#[tokio::test]
async fn stream_with_engine_needs_the_hypertrade_api_key() {
    let (h, cookie, csrf) = harness();
    with_world(&h, true).await;
    let body = json!({"message": "hi", "engine": "claude_code"}).to_string();
    let (s, v) = h.json(post(STREAM, Some(&body), &cookie, &csrf)).await;
    assert_eq!(s, StatusCode::CONFLICT, "{v}");
    assert_eq!(v["kind"], "config");
    assert!(
        v["message"]
            .as_str()
            .is_some_and(|m| m.contains("no HyperTrade API key")),
        "{v}"
    );
}
