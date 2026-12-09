"""Before the first broker login: the API key page opens, and /api/v1 says why it refuses.

HyperTrade's connect flow (docs/hypertrade/CONNECT.md) is: sign in, copy the
API key, connect the AI client, then ask it for the broker login link. So:

- The API Key page (GET /apikey, POST /apikey, POST /apikey/mode) admits an
  owner signed in to HyperTrade with no broker login (check_signed_in), and
  still refuses a visitor who is not signed in, or whose sign-in a sign-out
  ended.
- A valid API key with no broker session is told "no broker is connected"
  on every /api/v1 endpoint (restx_api.api_key_errors), not "invalid key";
  a key that really is unknown is told "Invalid API key". With a broker
  session the answers are unchanged.
"""

from __future__ import annotations

from datetime import datetime

import pytest
import pytz
from flask import Flask
from sqlalchemy import create_engine
from sqlalchemy.orm import scoped_session, sessionmaker
from sqlalchemy.pool import NullPool

import database.auth_db as auth_db
import utils.session as session_utils
from blueprints.apikey import api_key_bp
from restx_api.api_key_errors import INVALID_API_KEY_MESSAGE, NO_BROKER_MESSAGE

USER = "trader"
API_KEY = "cd" * 32  # obviously fake test key
UNKNOWN_KEY = "ef" * 32
ORDER = {
    "strategy": "Test",
    "symbol": "SBIN",
    "action": "BUY",
    "exchange": "NSE",
    "pricetype": "MARKET",
    "product": "MIS",
    "quantity": "1",
}


def _clear_auth_caches():
    for cache in (
        auth_db.auth_cache,
        auth_db.feed_token_cache,
        auth_db.broker_cache,
        auth_db.verified_api_key_cache,
        auth_db.invalid_api_key_cache,
        auth_db.order_mode_cache,
        auth_db._session_revocation_cache,
    ):
        cache.clear()


@pytest.fixture(autouse=True)
def auth_store(monkeypatch, tmp_path):
    """The API key, the broker session and the sign-outs in a scratch database."""
    engine = create_engine(
        f"sqlite:///{(tmp_path / 'auth.db').as_posix()}",
        poolclass=NullPool,
        connect_args={"check_same_thread": False},
    )
    session = scoped_session(sessionmaker(autocommit=False, autoflush=False, bind=engine))
    original_query = auth_db.Base.__dict__["query"]
    monkeypatch.setattr(auth_db, "engine", engine)
    monkeypatch.setattr(auth_db, "db_session", session)
    auth_db.Base.query = session.query_property()
    auth_db.Base.metadata.create_all(bind=engine)
    # A sign-out also cancels started broker logins, kept in another database.
    monkeypatch.setattr("database.broker_keys_db.clear_login_states", lambda: None)
    _clear_auth_caches()
    auth_db.upsert_api_key(USER, API_KEY)
    try:
        yield session
    finally:
        session.remove()
        engine.dispose()
        auth_db.Base.query = original_query
        _clear_auth_caches()


# --- the API Key page before a broker login ------------------------------------------


def _page_client(cookie: dict | None):
    app = Flask(__name__)
    app.secret_key = "hypertrade-prebroker-tests"
    app.config["WTF_CSRF_ENABLED"] = False
    app.register_blueprint(api_key_bp)
    client = app.test_client()
    if cookie is not None:
        with client.session_transaction() as stored:
            stored.update(cookie)
    return client


def _signed_in_without_broker() -> dict:
    """What a password sign-in leaves in the cookie before any broker login."""
    return {"user": USER, "auth_at": datetime.now(pytz.UTC).isoformat()}


JSON = {"Accept": "application/json"}


def test_signed_in_owner_without_a_broker_sees_the_api_key():
    response = _page_client(_signed_in_without_broker()).get("/apikey", headers=JSON)

    assert response.status_code == 200, response.get_data(as_text=True)
    body = response.get_json()
    assert body["api_key"] == API_KEY
    assert body["has_api_key"] is True
    assert body["login_username"] == USER


def test_signed_in_owner_without_a_broker_can_regenerate_the_key_and_set_its_mode():
    client = _page_client(_signed_in_without_broker())

    regenerated = client.post("/apikey", json={})
    mode = client.post("/apikey/mode", json={"mode": "semi_auto"})

    assert regenerated.status_code == 200, regenerated.get_data(as_text=True)
    new_key = regenerated.get_json()["api_key"]
    assert new_key != API_KEY
    assert auth_db.get_api_key_for_tradingview(USER) == new_key
    assert mode.status_code == 200, mode.get_data(as_text=True)
    assert auth_db.get_order_mode(USER).value == "semi_auto"


@pytest.mark.parametrize("cookie", [None, {}, {"auth_at": datetime.now(pytz.UTC).isoformat()}])
def test_a_visitor_who_is_not_signed_in_is_refused(cookie):
    client = _page_client(cookie)

    read = client.get("/apikey", headers=JSON)
    regenerate = client.post("/apikey", json={})

    assert read.status_code == 401
    assert regenerate.status_code == 401
    assert auth_db.get_api_key_for_tradingview(USER) == API_KEY


@pytest.mark.parametrize("revoke", ["revoke_pre_broker_sessions", "revoke_all_sessions"])
def test_a_sign_in_ended_by_a_sign_out_is_refused(revoke):
    client = _page_client(_signed_in_without_broker())
    assert client.get("/apikey", headers=JSON).status_code == 200

    assert getattr(auth_db, revoke)(USER)

    read = client.get("/apikey", headers=JSON)
    regenerate = client.post("/apikey", json={})
    assert read.status_code == 401
    assert regenerate.status_code == 401
    assert auth_db.get_api_key_for_tradingview(USER) == API_KEY


def test_a_sign_in_without_a_sign_in_time_is_refused():
    """A cookie from before sign-in times were stamped has to sign in again."""
    response = _page_client({"user": USER}).get("/apikey", headers=JSON)

    assert response.status_code == 401


def test_the_trading_pages_still_need_a_broker_login():
    """Only the key page opened: a route on check_session_validity still refuses."""
    app = Flask(__name__)
    app.secret_key = "hypertrade-prebroker-tests"

    @app.route("/needs-broker")
    @session_utils.check_session_validity
    def needs_broker():
        return "ok"

    client = app.test_client()
    with client.session_transaction() as stored:
        stored.update(_signed_in_without_broker())

    assert client.get("/needs-broker", headers=JSON).status_code == 401


# --- /api/v1 with and without a broker session -----------------------------------------


@pytest.fixture
def api_client():
    from limiter import limiter
    from restx_api import api_v1_bp

    enabled = limiter.enabled
    app = Flask(__name__)
    app.config["TESTING"] = True
    app.config["RATELIMIT_ENABLED"] = False
    limiter.init_app(app)
    app.register_blueprint(api_v1_bp)
    yield app.test_client()
    limiter.enabled = enabled


ENDPOINTS = (
    ("/api/v1/ping", {}),
    ("/api/v1/analyzer", {}),
    ("/api/v1/analyzer/toggle", {"mode": True}),
    ("/api/v1/placeorder", ORDER),
    ("/api/v1/funds", {}),
)


@pytest.mark.parametrize(("path", "body"), ENDPOINTS)
def test_a_valid_key_with_no_broker_session_is_told_to_connect_a_broker(api_client, path, body):
    response = api_client.post(path, json={**body, "apikey": API_KEY})

    assert response.status_code == 403, response.get_data(as_text=True)
    assert response.get_json() == {"status": "error", "message": NO_BROKER_MESSAGE}


def test_the_key_in_the_header_is_recognised_too(api_client):
    response = api_client.post(
        "/api/v1/ping", json={"apikey": API_KEY}, headers={"X-API-KEY": API_KEY}
    )

    assert response.get_json()["message"] == NO_BROKER_MESSAGE


@pytest.mark.parametrize(("path", "body"), ENDPOINTS)
def test_an_unknown_key_is_called_invalid(api_client, path, body):
    response = api_client.post(path, json={**body, "apikey": UNKNOWN_KEY})

    assert response.status_code == 403, response.get_data(as_text=True)
    message = response.get_json()["message"]
    assert message == INVALID_API_KEY_MESSAGE
    assert message.startswith("Invalid API key")
    assert "openalgo" not in message.lower()


def test_with_a_broker_session_ping_answers_as_before(api_client, monkeypatch):
    import services.ping_service as ping_service

    monkeypatch.setattr(
        ping_service,
        "get_auth_token_broker",
        lambda key: ("token", "zerodha") if key == API_KEY else (None, None),
    )

    response = api_client.post("/api/v1/ping", json={"apikey": API_KEY})

    assert response.status_code == 200
    assert response.get_json() == {
        "status": "success",
        "data": {"message": "pong", "broker": "zerodha"},
    }


def test_a_stored_broker_session_reaches_the_service(api_client, auth_store):
    """The real token read: with a stored, unrevoked session the key gets pong."""
    auth_store.add(
        auth_db.Auth(
            name=USER, auth=auth_db.encrypt_token("token"), broker="zerodha", is_revoked=False
        )
    )
    auth_store.commit()

    response = api_client.post("/api/v1/ping", json={"apikey": API_KEY})

    assert response.status_code == 200, response.get_data(as_text=True)
    assert response.get_json()["data"]["broker"] == "zerodha"


def test_other_403_answers_are_left_alone():
    """Only the bad-key sentence is reworded: a semi-auto refusal, say, is not."""
    from restx_api.api_key_errors import reword_api_key_refusal

    app = Flask(__name__)
    with app.test_request_context("/api/v1/ping", method="POST", json={"apikey": API_KEY}):
        from flask import jsonify

        refusal = jsonify({"status": "error", "message": "Orders need your approval."})
        refusal.status_code = 403
        assert reword_api_key_refusal(refusal).get_json()["message"] == (
            "Orders need your approval."
        )

        ok = jsonify({"status": "error", "message": "Invalid openalgo apikey"})
        ok.status_code = 400
        assert reword_api_key_refusal(ok).get_json()["message"] == "Invalid openalgo apikey"
