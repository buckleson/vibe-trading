"""Broker login status over REST and MCP, and the login link tool.

Covers:

* ``POST /api/v1/brokerstatus/`` (restx_api/broker_status.py): which broker
  holds a live session, whether one does, and Live or analyze mode. It must
  check the API key before reading anything, refuse a malformed body with a
  400, hide internal failures behind a generic 500, and never return a token,
  key or secret.
* ``broker_login_status`` and ``broker_login_link`` in mcp/mcpserver.py: the
  first relays the endpoint through the server's HTTP helper, the second only
  builds the address of the Select Broker page and touches no network.
* Their registration in utils/mcp_tool_registry.py with a read-only scope.

Run: uv run pytest test/test_hypertrade_mcp_login.py -q -o addopts=""
"""

from __future__ import annotations

import json
import os
import sys
import types
from pathlib import Path

import httpx
import pytest

PROJECT_ROOT = Path(__file__).resolve().parent.parent

# mcp/mcpserver.py raises at import time unless it sees stdio argv or this flag.
os.environ.setdefault("OPENALGO_MCP_HTTP_BOOT", "1")
if str(PROJECT_ROOT) not in sys.path:
    sys.path.insert(0, str(PROJECT_ROOT))

from flask import Flask  # noqa: E402
from flask_restx import Api  # noqa: E402

from limiter import limiter  # noqa: E402
from restx_api import broker_status as endpoint  # noqa: E402

GOOD_KEY = "good-hypertrade-api-key"
FAKE_TOKEN = "FAKE-ACCESS-TOKEN-7f3a9c"
FAKE_FEED_TOKEN = "FAKE-FEED-TOKEN-1b2c3d"
FAKE_API_KEY = "FAKE-BROKER-API-KEY-55aa"
FAKE_API_SECRET = "FAKE-BROKER-API-SECRET-66bb"
SECRET_VALUES = (GOOD_KEY, FAKE_TOKEN, FAKE_FEED_TOKEN, FAKE_API_KEY, FAKE_API_SECRET)
SECRET_WORDS = ("token", "secret", "apikey", "api_key", "password", "auth")


# ------------------------------------------------------------------ fixtures


@pytest.fixture
def calls():
    return {"verify": [], "live_broker": 0}


@pytest.fixture
def client(monkeypatch, calls):
    """A minimal app carrying only the brokerstatus namespace."""
    monkeypatch.setattr(limiter, "enabled", False)

    def fake_verify(key):
        calls["verify"].append(key)
        return "owner" if key == GOOD_KEY else None

    monkeypatch.setattr(endpoint, "verify_api_key", fake_verify)
    monkeypatch.setattr(endpoint, "get_analyze_mode", lambda: False)
    set_live_broker(monkeypatch, calls, "zerodha")

    app = Flask(__name__)
    app.config.update(TESTING=True, PROPAGATE_EXCEPTIONS=False)
    rest = Api(app, prefix="/api/v1")
    rest.add_namespace(endpoint.api, path="/brokerstatus")
    return app.test_client()


def set_live_broker(monkeypatch, calls, value=None, exc=None):
    def fake_live_broker():
        calls["live_broker"] += 1
        if exc is not None:
            raise exc
        return value

    monkeypatch.setattr(endpoint, "live_broker", fake_live_broker)


def post(client, path="/api/v1/brokerstatus/", **kwargs):
    if not kwargs:
        kwargs = {"json": {"apikey": GOOD_KEY}}
    return client.post(path, **kwargs)


def assert_no_secrets(text):
    for value in SECRET_VALUES:
        assert value not in text, f"secret value {value!r} leaked into the reply"


# ------------------------------------------------------------------ endpoint


def test_logged_in_zerodha_live(client, calls):
    resp = post(client)
    assert resp.status_code == 200
    body = resp.get_json()
    assert body == {
        "status": "success",
        "data": {"broker": "zerodha", "logged_in": True, "mode": "live"},
    }
    assert calls["verify"] == [GOOD_KEY]
    assert calls["live_broker"] == 1


def test_no_live_broker(client, monkeypatch, calls):
    set_live_broker(monkeypatch, calls, None)
    resp = post(client)
    assert resp.status_code == 200
    data = resp.get_json()["data"]
    assert data["broker"] is None
    assert data["logged_in"] is False
    assert data["mode"] == "live"


@pytest.mark.parametrize("analyze, expected", [(True, "analyze"), (False, "live")])
def test_mode_follows_analyze_setting(client, monkeypatch, analyze, expected):
    monkeypatch.setattr(endpoint, "get_analyze_mode", lambda: analyze)
    resp = post(client)
    assert resp.status_code == 200
    assert resp.get_json()["data"]["mode"] == expected


def test_analyze_mode_with_no_broker(client, monkeypatch, calls):
    set_live_broker(monkeypatch, calls, None)
    monkeypatch.setattr(endpoint, "get_analyze_mode", lambda: True)
    data = post(client).get_json()["data"]
    assert data == {"broker": None, "logged_in": False, "mode": "analyze"}


@pytest.mark.parametrize("key", ["wrong-key", "x", GOOD_KEY + "x", " " + GOOD_KEY])
def test_invalid_key_is_refused_before_reading_state(client, monkeypatch, calls, key):
    analyze_reads = []
    monkeypatch.setattr(endpoint, "get_analyze_mode", lambda: analyze_reads.append(1) or False)
    resp = post(client, json={"apikey": key})
    assert resp.status_code == 403
    body = resp.get_json()
    assert body["status"] == "error"
    assert "data" not in body
    assert calls["live_broker"] == 0, "live_broker was read for an invalid key"
    assert analyze_reads == []


@pytest.mark.parametrize(
    "payload",
    [
        {},
        {"apikey": ""},
        {"apikey": None},
        {"apikey": 12345},
        {"apikey": "k" * 257},
        {"key": GOOD_KEY},
        [GOOD_KEY],
        "just a string",
    ],
    ids=[
        "empty-object",
        "empty-key",
        "null-key",
        "int-key",
        "too-long",
        "wrong-field",
        "list",
        "string",
    ],
)
def test_bad_body_is_400(client, calls, payload):
    resp = post(client, json=payload)
    assert resp.status_code == 400
    assert resp.get_json()["status"] == "error"
    assert calls["verify"] == []
    assert calls["live_broker"] == 0


def test_json_null_body_is_400(client, calls):
    resp = post(client, data="null", content_type="application/json")
    assert resp.status_code == 400
    assert calls["live_broker"] == 0


# A non-JSON, malformed or empty body is a 400, never a 415 or a generic 500.


def test_malformed_json_is_400(client, calls):
    resp = post(client, data="{not json", content_type="application/json")
    assert resp.status_code == 400
    assert calls["live_broker"] == 0


def test_form_body_is_400(client, calls):
    resp = post(client, data={"apikey": GOOD_KEY})
    assert resp.status_code == 400
    assert calls["live_broker"] == 0


def test_empty_body_is_400(client, calls):
    resp = post(client, data=b"")
    assert resp.status_code == 400
    assert calls["live_broker"] == 0


def test_empty_json_body_is_400(client, calls):
    resp = post(client, data=b"", content_type="application/json")
    assert resp.status_code == 400
    assert calls["live_broker"] == 0


@pytest.mark.parametrize(
    "data, content_type",
    [("{not json", "application/json"), ({"apikey": GOOD_KEY}, None), (b"", None)],
    ids=["malformed", "form", "empty"],
)
def test_non_json_body_never_reaches_state_or_leaks(client, calls, data, content_type):
    """A non-JSON body is a 400; nothing is read and nothing leaks."""
    kwargs = {"data": data}
    if content_type:
        kwargs["content_type"] = content_type
    resp = post(client, **kwargs)
    assert resp.status_code == 400
    assert calls["live_broker"] == 0
    assert_no_secrets(resp.get_data(as_text=True))


@pytest.mark.parametrize(
    "exc",
    [
        RuntimeError(f"db exploded with token {FAKE_TOKEN}"),
        KeyError(FAKE_API_SECRET),
        ValueError("sqlite3.OperationalError: no such table: auth"),
    ],
)
def test_live_broker_failure_is_generic_500(client, monkeypatch, calls, exc):
    set_live_broker(monkeypatch, calls, exc=exc)
    resp = post(client)
    assert resp.status_code == 500
    body = resp.get_json()
    assert body == {"status": "error", "message": "An unexpected error occurred"}
    text = resp.get_data(as_text=True)
    assert str(exc) not in text
    assert type(exc).__name__ not in text
    assert "sqlite" not in text.lower()
    assert_no_secrets(text)


def test_analyze_mode_failure_is_generic_500(client, monkeypatch):
    def boom():
        raise RuntimeError("settings table missing " + FAKE_TOKEN)

    monkeypatch.setattr(endpoint, "get_analyze_mode", boom)
    resp = post(client)
    assert resp.status_code == 500
    assert resp.get_json()["message"] == "An unexpected error occurred"
    assert_no_secrets(resp.get_data(as_text=True))


def test_reply_carries_no_secret_through_the_real_live_broker(client, monkeypatch):
    """Seed a stored session row and broker keys, run the real live_broker."""
    import database.auth_db as auth_db
    import utils.broker_keys as broker_keys

    row = types.SimpleNamespace(
        name="owner",
        broker="zerodha",
        auth=FAKE_TOKEN,
        feed_token=FAKE_FEED_TOKEN,
        is_revoked=False,
        user_id="AB1234",
    )

    class _Query:
        def filter_by(self, **kwargs):
            assert kwargs == {"is_revoked": False}
            return self

        def all(self):
            return [row]

    monkeypatch.setattr(auth_db, "Auth", types.SimpleNamespace(query=_Query()))
    monkeypatch.setattr(broker_keys, "token_still_current", lambda name, broker: True)
    monkeypatch.setattr(endpoint, "live_broker", broker_keys.live_broker)
    monkeypatch.setenv("BROKER_API_KEY", FAKE_API_KEY)
    monkeypatch.setenv("BROKER_API_SECRET", FAKE_API_SECRET)

    resp = post(client)
    assert resp.status_code == 200
    body = resp.get_json()
    assert body["data"] == {"broker": "zerodha", "logged_in": True, "mode": "live"}
    assert set(body) == {"status", "data"}
    assert set(body["data"]) == {"broker", "logged_in", "mode"}
    for field in body["data"]:
        assert not any(word in field.lower() for word in SECRET_WORDS)
    text = resp.get_data(as_text=True)
    assert_no_secrets(text)
    assert "AB1234" not in text


def test_stale_session_is_not_logged_in(client, monkeypatch):
    import database.auth_db as auth_db
    import utils.broker_keys as broker_keys

    row = types.SimpleNamespace(name="owner", broker="zerodha", auth=FAKE_TOKEN, is_revoked=False)
    query = types.SimpleNamespace(filter_by=lambda **k: types.SimpleNamespace(all=lambda: [row]))
    monkeypatch.setattr(auth_db, "Auth", types.SimpleNamespace(query=query))
    monkeypatch.setattr(broker_keys, "token_still_current", lambda name, broker: False)
    monkeypatch.setattr(endpoint, "live_broker", broker_keys.live_broker)

    data = post(client).get_json()["data"]
    assert data == {"broker": None, "logged_in": False, "mode": "live"}


@pytest.mark.parametrize("path", ["/api/v1/brokerstatus/", "/api/v1/brokerstatus"])
def test_both_slash_forms_route(client, path):
    resp = post(client, path=path)
    assert resp.status_code == 200, resp.get_data(as_text=True)
    assert resp.get_json()["data"]["broker"] == "zerodha"


@pytest.mark.parametrize("method", ["get", "put", "delete"])
def test_only_post_is_served(client, calls, method):
    resp = getattr(client, method)("/api/v1/brokerstatus/")
    assert resp.status_code == 405
    assert calls["live_broker"] == 0


def test_namespace_is_mounted_in_the_real_api():
    import restx_api

    assert endpoint.api in restx_api.api.namespaces


# ------------------------------------------------------------------ MCP tools


def _ensure_sdk_openalgo() -> None:
    """Keep the repo root from masking the installed openalgo SDK.

    Same reasoning as test/test_mcp_integrity.py.
    """
    parent = str(PROJECT_ROOT.parent)
    while parent in sys.path:
        sys.path.remove(parent)
    shadow = sys.modules.get("openalgo")
    if shadow is not None and not hasattr(shadow, "api"):
        for name in [n for n in sys.modules if n == "openalgo" or n.startswith("openalgo.")]:
            del sys.modules[name]
    import openalgo

    assert hasattr(openalgo, "api")


@pytest.fixture(scope="module")
def server():
    _ensure_sdk_openalgo()
    from utils.mcp_tool_registry import _load_mcpserver_module

    module = _load_mcpserver_module()
    assert module is not None, "could not load mcp/mcpserver.py"
    return module


MCP_KEY = "mcp-owner-api-key-9d8e7f"
MCP_HOST = "http://127.0.0.1:5000"


@pytest.fixture
def wired(server, monkeypatch):
    """Server globals set as init_for_http would, without building an SDK client."""
    monkeypatch.setattr(server, "api_key", MCP_KEY)
    monkeypatch.setattr(server, "host", MCP_HOST)
    monkeypatch.delenv("HYPERTRADE_PUBLIC_URL", raising=False)
    return server


def unwrap(server, out: str):
    payload = json.loads(out)
    if server.SECURITY_KEY in payload:
        return payload[server.DATA_KEY]
    return payload


@pytest.fixture
def no_network(wired, monkeypatch):
    """Every way the server could reach the network raises."""

    def refuse(*a, **k):
        raise AssertionError("broker_login_link made a network call")

    monkeypatch.setattr(httpx.Client, "send", refuse)
    monkeypatch.setattr(httpx.Client, "request", refuse)
    monkeypatch.setattr(httpx, "post", refuse)
    monkeypatch.setattr(httpx, "get", refuse)
    monkeypatch.setattr(wired, "_post_openalgo", refuse)

    class _Exploding:
        def __getattr__(self, name):
            raise AssertionError(f"broker_login_link used the SDK client ({name})")

    monkeypatch.setattr(wired, "client", _Exploding())
    return wired


# --- broker_login_link


@pytest.mark.parametrize(
    "public, expected",
    [
        ("https://trade.example.in", "https://trade.example.in/broker"),
        ("https://trade.example.in/", "https://trade.example.in/broker"),
        ("https://trade.example.in///", "https://trade.example.in/broker"),
        ("https://example.in/hypertrade", "https://example.in/hypertrade/broker"),
    ],
)
def test_link_uses_public_url(no_network, monkeypatch, public, expected):
    monkeypatch.setenv("HYPERTRADE_PUBLIC_URL", public)
    data = unwrap(no_network, no_network.broker_login_link())
    assert data["status"] == "success"
    assert data["url"] == expected
    assert "127.0.0.1" not in data["url"]


@pytest.mark.parametrize("public", [None, ""])
def test_link_falls_back_to_configured_host(no_network, monkeypatch, public):
    if public is not None:
        monkeypatch.setenv("HYPERTRADE_PUBLIC_URL", public)
    data = unwrap(no_network, no_network.broker_login_link())
    assert data["url"] == f"{MCP_HOST}/broker"


@pytest.mark.parametrize("empty_host", [None, "", "/"])
def test_link_without_any_base_is_a_clean_error(no_network, monkeypatch, empty_host):
    """No public URL and no host: never a relative '/broker' reported as success."""
    monkeypatch.setattr(no_network, "host", empty_host)
    out = no_network.broker_login_link(broker="zerodha")
    data = unwrap(no_network, out)
    assert "url" not in data
    assert data.get("status") != "success"
    assert "HYPERTRADE_PUBLIC_URL" in data["error"]["message"]
    assert MCP_KEY not in out


def test_link_host_trailing_slash_is_trimmed(no_network, monkeypatch):
    monkeypatch.setattr(no_network, "host", MCP_HOST + "/")
    data = unwrap(no_network, no_network.broker_login_link())
    assert data["url"] == f"{MCP_HOST}/broker"


def test_link_shape(no_network):
    data = unwrap(no_network, no_network.broker_login_link())
    assert set(data) == {"status", "url", "instruction"}
    assert isinstance(data["instruction"], str) and data["instruction"]


@pytest.mark.parametrize(
    "broker, label",
    [
        (None, "your broker"),
        ("", "your broker"),
        ("   ", "your broker"),
        ("zerodha", "Zerodha"),
        ("ZERODHA", "Zerodha"),
        ("  Zerodha ", "Zerodha"),
        ("notabroker", "Notabroker"),
    ],
)
def test_link_broker_only_changes_instruction(no_network, broker, label):
    data = unwrap(no_network, no_network.broker_login_link(broker=broker))
    assert data["status"] == "success"
    assert data["url"] == f"{MCP_HOST}/broker", "the broker must never be put in the URL"
    assert label in data["instruction"]


def test_link_with_hostile_broker_string_keeps_url_fixed(no_network):
    nasty = "zerodha/../../auth?next=https://evil.example"
    data = unwrap(no_network, no_network.broker_login_link(broker=nasty))
    assert data["url"] == f"{MCP_HOST}/broker"
    assert "evil.example" not in data["url"]


def test_link_carries_no_secret(no_network, monkeypatch):
    monkeypatch.setenv("BROKER_API_KEY", FAKE_API_KEY)
    monkeypatch.setenv("BROKER_API_SECRET", FAKE_API_SECRET)
    out = no_network.broker_login_link(broker="zerodha")
    assert MCP_KEY not in out
    for value in (FAKE_API_KEY, FAKE_API_SECRET, FAKE_TOKEN):
        assert value not in out
    data = unwrap(no_network, out)
    for word in ("apikey", "api_key", "token", "secret", "state", "request_token"):
        assert word not in data["url"].lower()


def test_link_is_enveloped_and_read_only(no_network):
    payload = json.loads(no_network.broker_login_link())
    if no_network.TRUST_ENVELOPE_ENABLED:
        meta = payload[no_network.SECURITY_KEY]
        assert meta["tool"] == "broker_login_link"


# --- broker_login_status


class _Resp:
    def __init__(self, body=None, text=None, status_code=200):
        self._body = body
        self._text = text
        self.status_code = status_code

    def json(self):
        if self._text is not None:
            return json.loads(self._text)
        return self._body


@pytest.fixture
def posted(wired, monkeypatch):
    record = {"calls": [], "reply": None, "exc": None}

    def fake_post(path, payload):
        record["calls"].append((path, payload))
        if record["exc"] is not None:
            raise record["exc"]
        return record["reply"]

    monkeypatch.setattr(wired, "_post_openalgo", fake_post)
    return record


def test_status_passes_success_through(wired, posted):
    reply = {"status": "success", "data": {"broker": "zerodha", "logged_in": True, "mode": "live"}}
    posted["reply"] = _Resp(reply)
    data = unwrap(wired, wired.broker_login_status())
    assert data == reply
    assert posted["calls"] == [("brokerstatus", {"apikey": MCP_KEY})]


def test_status_passes_not_logged_in_through(wired, posted):
    reply = {"status": "success", "data": {"broker": None, "logged_in": False, "mode": "analyze"}}
    posted["reply"] = _Resp(reply)
    assert unwrap(wired, wired.broker_login_status()) == reply


@pytest.mark.parametrize(
    "reply, code",
    [
        ({"status": "error", "message": "Invalid HyperTrade API key"}, 403),
        ({"status": "error", "message": {"apikey": ["Missing data for required field."]}}, 400),
        ({"status": "error", "message": "An unexpected error occurred"}, 500),
    ],
)
def test_status_passes_error_replies_through(wired, posted, reply, code):
    posted["reply"] = _Resp(reply, status_code=code)
    out = wired.broker_login_status()
    assert unwrap(wired, out) == reply
    assert MCP_KEY not in out


@pytest.mark.parametrize("text", ["<html>502 Bad Gateway</html>", "", "not json at all"])
def test_status_non_json_reply_is_clean_error(wired, posted, text):
    posted["reply"] = _Resp(text=text, status_code=502)
    data = unwrap(wired, wired.broker_login_status())
    assert data == {"status": "error", "message": "Unexpected reply from HyperTrade"}


@pytest.mark.parametrize("body", [[1, 2, 3], "a string", None, 42])
def test_status_unexpected_json_shape_does_not_crash(wired, posted, body):
    posted["reply"] = _Resp(body)
    out = wired.broker_login_status()
    json.loads(out)  # always a JSON string


@pytest.mark.parametrize(
    "exc, error_type",
    [
        (httpx.ConnectError("connection refused"), "transport"),
        (httpx.ReadTimeout("timed out"), "timeout"),
        (OSError("network unreachable"), "OSError"),
    ],
)
def test_status_network_failure_is_tool_error(wired, posted, exc, error_type):
    posted["exc"] = exc
    out = wired.broker_login_status()
    payload = unwrap(wired, out)
    assert "error" in payload
    assert payload["error"]["error_type"] == error_type
    assert "checking broker login status" in payload["error"]["message"]
    assert MCP_KEY not in out
    if error_type == "timeout":
        assert payload["error"]["retry_safe"] is True


def test_status_goes_through_the_real_http_helper(wired, monkeypatch):
    """_post_openalgo uses the SDK's own httpx client and the right URL."""
    seen = []

    def handler(request: httpx.Request):
        seen.append(request)
        return httpx.Response(
            200,
            json={
                "status": "success",
                "data": {"broker": "zerodha", "logged_in": True, "mode": "live"},
            },
        )

    http = httpx.Client(transport=httpx.MockTransport(handler))
    monkeypatch.setattr(wired, "client", types.SimpleNamespace(client=http))
    try:
        data = unwrap(wired, wired.broker_login_status())
    finally:
        http.close()
    assert data["data"]["broker"] == "zerodha"
    assert len(seen) == 1
    req = seen[0]
    assert req.method == "POST"
    assert str(req.url) == f"{MCP_HOST}/api/v1/brokerstatus"
    assert json.loads(req.content) == {"apikey": MCP_KEY}


def test_status_real_helper_connect_error_is_tool_error(wired, monkeypatch):
    def handler(request):
        raise httpx.ConnectError("refused", request=request)

    http = httpx.Client(transport=httpx.MockTransport(handler))
    monkeypatch.setattr(wired, "client", types.SimpleNamespace(client=http))
    try:
        payload = unwrap(wired, wired.broker_login_status())
    finally:
        http.close()
    assert payload["error"]["error_type"] == "transport"


def test_status_real_helper_html_reply_is_clean_error(wired, monkeypatch):
    http = httpx.Client(
        transport=httpx.MockTransport(
            lambda r: httpx.Response(502, text="<html>bad gateway</html>")
        )
    )
    monkeypatch.setattr(wired, "client", types.SimpleNamespace(client=http))
    try:
        data = unwrap(wired, wired.broker_login_status())
    finally:
        http.close()
    assert data == {"status": "error", "message": "Unexpected reply from HyperTrade"}


# --- registry


TOOLS = ("broker_login_status", "broker_login_link")


@pytest.mark.parametrize("name", TOOLS)
def test_tool_has_read_account_scope(name):
    from utils.mcp_tool_registry import SCOPE_READ_ACCOUNT, TOOL_SCOPES, required_scope

    assert TOOL_SCOPES[name] == SCOPE_READ_ACCOUNT
    assert required_scope(name) == SCOPE_READ_ACCOUNT


@pytest.mark.parametrize("name", TOOLS)
def test_tool_is_registered_and_read_only(server, name):
    from utils.mcp_tool_registry import (
        SCOPE_READ_ACCOUNT,
        list_tools_for_scopes,
        registered_tool_names,
    )

    assert name in registered_tool_names()
    assert name in server.mcp._tool_manager._tools
    meta = server.TOOL_META[name]
    assert meta.read_only is True
    assert meta.destructive is False
    assert meta.registered is True
    ann = server.mcp._tool_manager._tools[name].annotations
    assert ann.readOnlyHint is True
    assert ann.destructiveHint is False
    assert name in list_tools_for_scopes({SCOPE_READ_ACCOUNT})
    assert server.TOOL_META[name].toolset == "account"


def test_login_link_is_closed_world(server):
    ann = server.mcp._tool_manager._tools["broker_login_link"].annotations
    assert ann.openWorldHint is False


def test_tools_are_callable_through_the_registry(server):
    from utils.mcp_tool_registry import get_tool_callable

    for name in TOOLS:
        assert callable(get_tool_callable(name))
