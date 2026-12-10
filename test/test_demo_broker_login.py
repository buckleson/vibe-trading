"""Logging in to Demo, the broker that needs no account and no keys.

Demo has no broker site: starting its login sends the browser to its own
callback with the state the server issued, and the callback completes only a
login that state belongs to, exactly as for a broker that echoes its state.
Nothing is written for its keys, because it has none. A login that commits
turns Sandbox mode on, since Demo has no exchange to send a Live order to.

The fixtures and helpers are those of test/test_broker_keys.py: each test runs
on its own SQLite file and its own .env file.
"""

import os
import re
import sys
from datetime import datetime
from pathlib import Path
from types import SimpleNamespace
from typing import Any

import pytest
from test_broker_keys import (
    ENV_ZERODHA,
    IST,
    USER,
    _app,
    _commit,
    _logged_in,
    _probe,
    _signed_in,
    _state_of,
    _swap_store,
)

import database.auth_db as auth_db
import database.broker_keys_db as keys_db
import utils.broker_keys as broker_keys
import utils.broker_login as broker_login
import utils.broker_switch as broker_switch
from blueprints import brlogin
from database.engine_factory import create_db_engine

pytestmark = pytest.mark.usefixtures("rollover_half_a_day_away")

ROOT = Path(__file__).resolve().parents[1]

DEMO_BANNER = (
    "Login with Demo signs you in at once. Demo needs no account and no keys: its "
    "prices are made up, it lists about 20 large NSE stocks with NIFTY and BANKNIFTY, "
    "and every order runs in Sandbox mode. To trade for real, sign in to your broker "
    "on this page."
)
NOT_STARTED = "/broker?error=login_not_started&broker=demo"


# --------------------------------------------------------------------------
# Fixtures, as in test/test_broker_keys.py
# --------------------------------------------------------------------------


@pytest.fixture
def stores(tmp_path, monkeypatch):
    engine = create_db_engine(f"sqlite:///{(tmp_path / 'openalgo.db').as_posix()}")
    auth_session, auth_query = _swap_store(monkeypatch, auth_db, engine)
    keys_session, keys_query = _swap_store(monkeypatch, keys_db, engine)
    auth_db._session_revocation_cache.invalidate()
    auth_db.auth_cache.clear()
    broker_keys.forget_logged_in_broker()
    broker_login.clear_pending_logins()
    try:
        yield engine
    finally:
        auth_db._session_revocation_cache.invalidate()
        auth_db.auth_cache.clear()
        broker_keys.forget_logged_in_broker()
        broker_login.clear_pending_logins()
        auth_db.Base.query = auth_query
        keys_db.Base.query = keys_query
        auth_session.remove()
        keys_session.remove()
        engine.dispose()


class _Env:
    def __init__(self, file):
        self.file = file

    def write(self, values):
        self.file.write_text("".join(f"{k} = '{v}'\n" for k, v in values.items()), encoding="utf-8")
        for var, value in values.items():
            os.environ[var] = value


@pytest.fixture
def environment(tmp_path, monkeypatch):
    for var in broker_keys.ENV_VARS.values():
        monkeypatch.delenv(var, raising=False)
    monkeypatch.setenv("VALID_BROKERS", "zerodha,fyers,demo")
    monkeypatch.setenv("HOST_SERVER", "http://127.0.0.1:5000")
    env_file = tmp_path / ".env"
    monkeypatch.setattr(broker_keys, "env_file_path", lambda: env_file)
    monkeypatch.setattr(
        broker_keys, "_STARTUP_VALUES", dict.fromkeys(broker_keys.ENV_VARS.values())
    )
    return _Env(env_file)


@pytest.fixture(autouse=True)
def _nothing_runs(monkeypatch):
    monkeypatch.setattr(broker_switch, "_blockers", lambda username: (0, 0, 0, 0))


@pytest.fixture
def sandbox_switch(monkeypatch):
    """Record every request to change the analyzer mode instead of making it.

    Returns a list of the modes asked for; ``raises`` makes the next call raise.
    """
    import services.analyzer_service as analyzer_service

    switch = SimpleNamespace(calls=[], raises=None)

    def fake_apply(new_mode=None, **kwargs):
        switch.calls.append(new_mode)
        if switch.raises is not None:
            raise switch.raises
        return bool(new_mode)

    monkeypatch.setattr(analyzer_service, "apply_analyze_mode", fake_apply)
    # In case the blueprint holds its own reference to it.
    monkeypatch.setattr(brlogin, "apply_analyze_mode", fake_apply, raising=False)
    return switch


@pytest.fixture
def completed(monkeypatch):
    """Record completed logins instead of running the real session setup."""
    calls = []

    def fake_success(auth_token, user, broker, **kwargs):
        from flask import g

        calls.append((auth_token, user, broker))
        g.broker_login_completed = True
        return "logged in"

    monkeypatch.setattr(brlogin, "handle_auth_success", fake_success)
    return calls


@pytest.fixture
def commit(monkeypatch):
    """The real handle_auth_success, with what reaches outside the test stubbed."""
    from extensions import socketio
    from utils import auth_utils

    monkeypatch.setattr(auth_utils, "should_download_master_contract", lambda b: (False, "test"))
    monkeypatch.setattr(auth_utils, "try_start_cached_master_contract_load", lambda b: False)
    monkeypatch.setattr(auth_utils, "try_start_master_contract_download", lambda b, **k: False)
    monkeypatch.setattr(auth_utils, "start_master_contract_for_login", lambda b: "stubbed")
    emitted = []
    monkeypatch.setattr(socketio, "emit", lambda *a, **k: emitted.append(a[0]))
    noop = lambda *a, **k: None  # noqa: E731
    monkeypatch.setitem(
        sys.modules,
        "database.cache_invalidation",
        SimpleNamespace(publish_all_cache_invalidation=noop),
    )
    monkeypatch.setitem(
        sys.modules, "websocket_proxy.broker_factory", SimpleNamespace(cleanup_pools_for_user=noop)
    )
    monkeypatch.setitem(
        sys.modules,
        "services.order_update_service",
        SimpleNamespace(start_order_update_adapter=noop, stop_order_update_adapter=noop),
    )
    return emitted


def _demo_app():
    """The app with Demo's real authenticate_broker, counting its calls."""
    from broker.demo.api.auth_api import authenticate_broker

    calls = []

    def demo_auth(*args, **kwargs):
        calls.append(args)
        return authenticate_broker(*args, **kwargs)

    app = _app()
    app.broker_auth_functions = {"demo_auth": demo_auth}
    app.demo_auth_calls = calls
    return app


def _start_demo(client):
    response = client.post("/auth/broker/login", json={"broker": "demo"})
    assert response.status_code == 200, response.get_json()
    return response.get_json()["url"]


def _refused(response):
    return response.status_code == 302 and response.headers["Location"] == NOT_STARTED


def _stored():
    auth_db.db_session.remove()
    row = auth_db.Auth.query.filter_by(name=USER).one()
    return row.broker, row.is_revoked, auth_db.decrypt_token(row.auth)


# --------------------------------------------------------------------------
# Keys: there are none, and none are written
# --------------------------------------------------------------------------


def test_demo_resolves_to_no_keys(stores, environment):
    keys = broker_keys.resolve("demo")

    assert keys == broker_keys.BrokerKeys(
        broker="demo",
        source="none",
        api_key="",
        api_secret="",
        api_key_market="",
        api_secret_market="",
        redirect_url="http://127.0.0.1:5000/demo/callback",
    )
    assert broker_keys.is_keyless("demo") is True
    assert broker_keys.is_keyless("zerodha") is False
    assert broker_keys.keys_for_login("demo").source == "none"


def test_demo_resolves_to_no_keys_even_while_env_names_another_broker(stores, environment):
    environment.write(ENV_ZERODHA)

    assert broker_keys.resolve("demo").api_key == ""
    assert broker_keys.resolve("zerodha").api_key == "zkey123"


def test_starting_a_demo_login_goes_to_its_own_callback_and_writes_nothing(stores, environment):
    client = _signed_in(_demo_app())

    url = _start_demo(client)

    state = _state_of(client)
    assert url == f"/demo/callback?state={state}"
    assert re.fullmatch(r"/demo/callback\?state=[A-Za-z0-9_\-]{16,}", url)
    assert not environment.file.exists()
    assert keys_db.BrokerKey.query.count() == 0
    assert keys_db.get_broker_keys("demo") is None
    for var in broker_keys.ENV_VARS.values():
        assert var not in os.environ
    with client.session_transaction() as sess:
        assert sess["broker_login"]["broker"] == "demo"


def test_demo_is_not_a_callback_start_or_a_site_post_broker():
    assert "demo" in broker_login.STATE_BROKERS
    assert "demo" not in broker_login.CALLBACK_START_BROKERS
    assert "demo" not in broker_login.BROKER_SITE_POST_BROKERS


# --------------------------------------------------------------------------
# Select Broker and Broker Configuration
# --------------------------------------------------------------------------


def test_the_list_shows_demo_configured_with_no_fields(stores, environment):
    data = _signed_in(_app()).get("/api/broker/list").get_json()["data"]
    demo = {b["id"]: b for b in data["brokers"]}["demo"]

    assert demo["name"] == "Demo"
    assert demo["configured"] is True
    assert demo["active"] is False
    assert demo["sign_in"] == "saved_keys"
    assert demo["fields"] == []
    assert demo["banner"] == DEMO_BANNER
    assert demo["redirect_url"] is None
    assert demo["exchanges"] == ["NSE", "NSE_INDEX"]


def test_demo_is_listed_configured_beside_an_env_broker(stores, environment):
    environment.write(ENV_ZERODHA)

    data = _signed_in(_app()).get("/api/broker/list").get_json()["data"]
    brokers = {b["id"]: b for b in data["brokers"]}

    assert brokers["demo"]["configured"] is True
    assert brokers["zerodha"]["configured"] is True
    assert brokers["fyers"]["configured"] is False


def test_the_setup_guide_lists_demo():
    from utils.broker_setup_guide import GUIDES, guide

    entry: Any = GUIDES["demo"]
    assert entry["name"] == "Demo"
    assert entry["sign_in"] == "saved_keys"
    assert tuple(entry["fields"]) == ()
    assert entry["banner"] == DEMO_BANNER
    assert guide("demo")["name"] == "Demo"


def test_trader_facing_names_say_demo():
    from utils.position_read import BROKER_DISPLAY_NAMES

    assert broker_keys.broker_title("demo") == "Demo"
    assert BROKER_DISPLAY_NAMES["demo"] == "Demo"


def _valid_brokers(text, pattern):
    match = re.search(pattern, text)
    assert match, pattern
    return match.group(1).split(",")


def test_the_sample_env_and_start_sh_list_demo_in_the_same_list():
    sample = (ROOT / ".sample.env").read_text(encoding="utf-8")
    start = (ROOT / "start.sh").read_text(encoding="utf-8")

    from_sample = _valid_brokers(sample, r"(?m)^VALID_BROKERS\s*=\s*'([^']*)'")
    from_start = _valid_brokers(start, r"VALID_BROKERS:-([^}]*)\}")

    assert "demo" in from_sample
    assert "demo" in from_start
    assert sorted(from_sample) == sorted(from_start)
    assert len(from_sample) == len(set(from_sample))


# --------------------------------------------------------------------------
# The callback: only the state this login was given completes it
# --------------------------------------------------------------------------


def test_the_right_state_completes_the_demo_login_once(stores, environment, completed):
    app = _demo_app()
    client = _signed_in(app)
    url = _start_demo(client)

    first = client.get(url)
    replay = client.get(url)

    assert first.get_data(as_text=True) == "logged in"
    assert len(completed) == 1
    token, user, broker = completed[0]
    assert (user, broker) == (USER, "demo")
    assert token.startswith("demo:")
    assert len(token) > len("demo:") + 20
    assert _refused(replay)
    assert len(app.demo_auth_calls) == 1


@pytest.mark.parametrize(
    "query",
    ["", "?state=", "?state=guessed-state-value", "?code=x"],
    ids=["no-state", "empty-state", "wrong-state", "no-state-other-param"],
)
def test_a_demo_answer_without_its_state_is_refused(stores, environment, completed, query):
    app = _demo_app()
    client = _signed_in(app)
    _start_demo(client)

    response = client.get(f"/demo/callback{query}")

    assert _refused(response)
    assert completed == []
    assert app.demo_auth_calls == []


def test_a_demo_callback_no_login_started_is_refused(stores, environment, completed):
    app = _demo_app()

    response = _signed_in(app).get("/demo/callback?state=anything")

    assert _refused(response)
    assert completed == []
    assert app.demo_auth_calls == []


def test_a_state_issued_for_another_broker_does_not_complete_demo(stores, environment, completed):
    environment.write(ENV_ZERODHA)
    app = _demo_app()
    app.broker_auth_functions["zerodha_auth"] = lambda code: ("access", None)
    client = _signed_in(app)
    client.post("/auth/broker/login", json={"broker": "zerodha"})
    zerodha_state = _state_of(client)

    response = client.get(f"/demo/callback?state={zerodha_state}")

    assert _refused(response)
    assert completed == []
    assert app.demo_auth_calls == []


def test_another_browsers_demo_state_completes_nothing_here(stores, environment, completed):
    """The state is the match; a browser that did not start the login has its own marker."""
    app = _demo_app()
    starter = _signed_in(app)
    url = _start_demo(starter)
    thief = _signed_in(app)

    response = thief.get(url.replace(url.rsplit("=", 1)[1], "x" + url.rsplit("=", 1)[1]))

    assert _refused(response)
    assert completed == []


def test_a_demo_callback_without_a_sign_in_goes_to_the_login_page(stores, environment, completed):
    app = _demo_app()
    url = _start_demo(_signed_in(app))

    response = app.test_client().get(url)

    assert response.status_code == 302
    assert "/broker?" not in response.headers["Location"]
    assert completed == []
    assert app.demo_auth_calls == []


def test_every_demo_login_gets_a_fresh_token():
    from broker.demo.api.auth_api import authenticate_broker

    first, first_error = authenticate_broker()
    second, second_error = authenticate_broker(None)

    assert (first_error, second_error) == (None, None)
    assert first is not None and second is not None
    assert first.startswith("demo:") and second.startswith("demo:")
    assert first != second


# --------------------------------------------------------------------------
# Sandbox mode after a Demo login
# --------------------------------------------------------------------------


def test_a_demo_login_turns_sandbox_on_once(stores, environment, completed, sandbox_switch):
    client = _signed_in(_demo_app())
    url = _start_demo(client)

    client.get(url)

    assert sandbox_switch.calls == [True]


def test_a_demo_login_that_does_not_commit_leaves_the_mode_alone(
    stores, environment, monkeypatch, sandbox_switch
):
    def refused_commit(auth_token, user, broker, **kwargs):
        return "refused"

    monkeypatch.setattr(brlogin, "handle_auth_success", refused_commit)
    client = _signed_in(_demo_app())
    url = _start_demo(client)

    answer = client.get(url)

    assert answer.get_data(as_text=True) == "refused"
    assert sandbox_switch.calls == []


def test_a_refused_demo_answer_leaves_the_mode_alone(
    stores, environment, completed, sandbox_switch
):
    client = _signed_in(_demo_app())
    _start_demo(client)

    client.get("/demo/callback?state=wrong")

    assert sandbox_switch.calls == []


def test_a_real_demo_login_commits_and_lands_on_the_dashboard_in_sandbox(
    stores, environment, commit, sandbox_switch
):
    client = _signed_in(_demo_app())
    url = _start_demo(client)

    answer = client.get(url)

    assert answer.status_code == 302
    assert answer.headers["Location"].endswith("/dashboard")
    broker, revoked, token = _stored()
    assert (broker, revoked) == ("demo", False)
    assert token.startswith("demo:")
    assert broker_keys.live_broker() == "demo"
    assert sandbox_switch.calls == [True]
    with client.session_transaction() as sess:
        assert sess["broker"] == "demo"
        assert sess.get("logged_in") is True


def test_a_demo_login_refused_at_the_commit_leaves_the_mode_alone(
    stores, environment, commit, sandbox_switch, monkeypatch
):
    """The live broker still runs Live automation: the commit refuses the switch."""
    environment.write(ENV_ZERODHA)
    _logged_in("zerodha")
    broker_keys.use_broker_keys("zerodha")
    client = _signed_in(_demo_app())
    url = _start_demo(client)
    monkeypatch.setattr(broker_switch, "_blockers", lambda username: (1, 0, 0, 0))

    answer = client.get(url)

    assert answer.headers["Location"] == "/broker?error=switch_refused&broker=demo"
    assert sandbox_switch.calls == []
    assert _stored()[0] == "zerodha"
    assert os.environ["BROKER_API_KEY"] == "zkey123"


def test_sandbox_still_busy_keeps_the_demo_login(stores, environment, commit, sandbox_switch):
    from utils.keyed_locks import LockBusy

    sandbox_switch.raises = LockBusy("analyze_mode", name="analyzer-mode", timeout=1)
    client = _signed_in(_demo_app())
    url = _start_demo(client)

    answer = client.get(url)

    assert answer.status_code == 302
    assert answer.headers["Location"].endswith("/dashboard")
    assert sandbox_switch.calls == [True]
    assert _stored()[:2] == ("demo", False)


def test_a_failing_sandbox_switch_keeps_the_demo_login(stores, environment, commit, sandbox_switch):
    sandbox_switch.raises = RuntimeError("settings table unreadable")
    client = _signed_in(_demo_app())
    url = _start_demo(client)

    answer = client.get(url)

    assert answer.headers["Location"].endswith("/dashboard")
    assert _stored()[:2] == ("demo", False)


# --------------------------------------------------------------------------
# Switching between Demo and a real broker
# --------------------------------------------------------------------------


def test_the_env_broker_keeps_its_keys_after_a_demo_login(
    stores, environment, commit, sandbox_switch
):
    environment.write(ENV_ZERODHA)
    before = environment.file.read_text(encoding="utf-8")
    client = _signed_in(_demo_app())

    client.get(_start_demo(client))

    assert _stored()[0] == "demo"
    assert environment.file.read_text(encoding="utf-8") == before
    assert broker_keys.resolve("zerodha").api_key == "zkey123"
    assert broker_keys.resolve("zerodha").source == "env"
    assert keys_db.BrokerKey.query.count() == 0


def test_a_demo_login_ends_the_live_zerodha_session(stores, environment, commit, sandbox_switch):
    environment.write(ENV_ZERODHA)
    _logged_in("zerodha")
    broker_keys.use_broker_keys("zerodha")
    other_device = _signed_in(_app(), logged_in=True, login_time=datetime.now(IST).isoformat())
    client = _signed_in(_demo_app())

    client.get(_start_demo(client))

    assert _stored()[:2] == ("demo", False)
    assert broker_keys.live_broker() == "demo"
    assert _probe(other_device) == 401
    # Demo's keys are none: the process no longer carries Zerodha's.
    assert os.environ.get("BROKER_API_KEY", "") == ""


def test_switching_from_demo_to_zerodha_ends_demo(stores, environment, commit):
    environment.write(ENV_ZERODHA)
    _logged_in("demo")
    broker_keys.use_broker_keys("demo")
    demo_device = _signed_in(_app(), logged_in=True, login_time=datetime.now(IST).isoformat())

    answer, this_session = _commit("zerodha", "zkey123:z-token")

    assert answer.status_code == 302
    assert _stored() == ("zerodha", False, "zkey123:z-token")
    assert broker_keys.live_broker() == "zerodha"
    assert os.environ["BROKER_API_KEY"] == "zkey123"
    assert _probe(demo_device) == 401
    assert this_session["broker"] == "zerodha"


def test_a_switch_from_demo_is_refused_while_demo_runs_live_automation(
    stores, environment, monkeypatch
):
    environment.write(ENV_ZERODHA)
    _logged_in("demo")
    monkeypatch.setattr(broker_switch, "_blockers", lambda username: (1, 0, 0, 0))

    response = _signed_in(_app()).post("/auth/broker/login", json={"broker": "zerodha"})

    assert response.status_code == 409
    assert response.get_json()["message"].startswith("Demo still has 1 running Live strategy.")
