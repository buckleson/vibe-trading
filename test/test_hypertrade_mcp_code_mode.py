"""Code mode for the stdio MCP server (mcp/code_mode.py and mcp/code_runner.py).

Code mode advertises two tools instead of the full registry: one that
searches the API and one that runs a short Python script in a child process
whose tool calls are dispatched back to the parent. These tests drive the
public functions against a fake server module whose tools only record their
calls, so no broker, network or API key is involved. One test loads the real
mcp/mcpserver.py to check that code mode sees exactly the registered tools.

Run: uv run pytest test/test_hypertrade_mcp_code_mode.py -o addopts="" -q
"""

from __future__ import annotations

import asyncio
import importlib.util
import inspect
import json
import os
import subprocess
import sys
import time
import types
from pathlib import Path

import pytest

PROJECT_ROOT = Path(__file__).resolve().parent.parent
CODE_MODE_PATH = PROJECT_ROOT / "mcp" / "code_mode.py"

# mcp/mcpserver.py raises at import time unless it sees stdio argv or this flag.
os.environ.setdefault("OPENALGO_MCP_HTTP_BOOT", "1")
if str(PROJECT_ROOT) not in sys.path:
    sys.path.insert(0, str(PROJECT_ROOT))

SECURITY_KEY = "_openalgo_mcp_security"
DATA_KEY = "data"
RISK_BROKER = "broker_structured"
RISK_EXTERNAL_TEXT = "external_text"
SECRET_SENTINEL = "SENTINEL-API-KEY-4c1e9b77"
PRICES = {"SBIN": 800.5, "INFY": 1500.25, "TCS": 3900.0}


def _load_code_mode():
    # The repo's mcp/ folder is not a package and the installed mcp SDK owns
    # the name, so the module is loaded by path, as mcpserver.py is.
    spec = importlib.util.spec_from_file_location("hypertrade_mcp_code_mode", CODE_MODE_PATH)
    assert spec is not None and spec.loader is not None
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


@pytest.fixture(scope="module")
def code_mode():
    if not CODE_MODE_PATH.exists():
        pytest.fail("mcp/code_mode.py does not exist")
    return _load_code_mode()


# ------------------------------------------------------------------ fake server


class FakeMeta:
    def __init__(self, name, title, toolset, read_only, destructive, registered):
        self.name = name
        self.title = title
        self.toolset = toolset
        self.read_only = read_only
        self.destructive = destructive
        self.registered = registered
        self.risk = RISK_BROKER


def _fake_tools(server):
    """Tool functions that record each call on the fake server."""

    def _wrap(name, payload):
        if not server.TRUST_ENVELOPE_ENABLED:
            return payload
        return server._envelope(name, RISK_BROKER, payload)

    def get_quote(symbol: str, exchange: str = "NSE") -> str:
        """Fetch the last traded price for one symbol.

        Args:
            symbol: Trading symbol such as SBIN.
            exchange: Exchange code.
        """
        server.calls.append(("get_quote", {"symbol": symbol, "exchange": exchange}))
        return _wrap(
            "get_quote",
            json.dumps({"status": "success", "data": {"symbol": symbol, "ltp": PRICES[symbol]}}),
        )

    def place_order(symbol: str, quantity: int, action: str = "BUY") -> str:
        """Place an order at the broker.

        Sends a real order in Live mode.
        """
        server.calls.append(
            ("place_order", {"symbol": symbol, "quantity": quantity, "action": action})
        )
        return _wrap("place_order", json.dumps({"status": "success", "orderid": "ORD-1"}))

    def broker_login_status() -> str:
        """Report which broker holds a live session."""
        server.calls.append(("broker_login_status", {}))
        # The envelope's data is itself a JSON string: call_tool parses it again.
        inner = json.dumps({"status": "success", "logged_in": True, "broker": "fakebroker"})
        return json.dumps({SECURITY_KEY: {"tool": "broker_login_status"}, DATA_KEY: inner})

    def plain_text_tool() -> str:
        """Return broker prose that is not JSON."""
        server.calls.append(("plain_text_tool", {}))
        return "hello from the broker"

    def plain_list_tool() -> str:
        """Return a plain JSON list without an envelope."""
        server.calls.append(("plain_list_tool", {}))
        return "[1, 2, 3]"

    def data_dict_tool() -> str:
        """Return a plain JSON object that happens to have a data field."""
        server.calls.append(("data_dict_tool", {}))
        return json.dumps({"data": {"x": 1}, "status": "success"})

    def failing_tool() -> str:
        """A tool whose broker call fails."""
        server.calls.append(("failing_tool", {}))
        raise ValueError("broker unreachable right now")

    def secret_admin() -> str:
        """Quote internals: registered nowhere, must stay hidden."""
        server.calls.append(("secret_admin", {}))
        return "{}"

    return {
        "get_quote": get_quote,
        "place_order": place_order,
        "broker_login_status": broker_login_status,
        "plain_text_tool": plain_text_tool,
        "plain_list_tool": plain_list_tool,
        "data_dict_tool": data_dict_tool,
        "failing_tool": failing_tool,
        "secret_admin": secret_admin,
    }


def make_fake_server(*, read_only=False, envelope=True):
    """A stand-in for mcp/mcpserver.py: same attribute names, recording tools.

    A SimpleNamespace, not a module, so the attributes are typed for mypy;
    code mode reads the server only through getattr.
    """
    server = types.SimpleNamespace()
    server.SECURITY_KEY = SECURITY_KEY
    server.DATA_KEY = DATA_KEY
    server.TRUST_ENVELOPE_ENABLED = envelope
    server.READ_ONLY = read_only
    server.RISK_EXTERNAL_TEXT = RISK_EXTERNAL_TEXT
    server.api_key = SECRET_SENTINEL
    server.calls = []
    server.envelope_calls = []

    def _envelope(tool_name, risk, payload):
        server.envelope_calls.append((tool_name, risk))
        try:
            data = json.loads(payload)
        except (TypeError, ValueError):
            data = {"text": payload}
        return json.dumps(
            {
                SECURITY_KEY: {"trust": "untrusted_tool_output", "tool": tool_name, "risk": risk},
                DATA_KEY: data,
            }
        )

    tools = _fake_tools(server)
    table = {
        "get_quote": ("Get Quote", "market_data", True, False),
        "place_order": ("Place Order", "orders", False, False),
        "broker_login_status": ("Broker Login Status", "account", True, False),
        "plain_text_tool": ("Plain Text", "misc", True, False),
        "plain_list_tool": ("Plain List", "misc", True, False),
        "data_dict_tool": ("Data Dict", "misc", True, False),
        "failing_tool": ("Failing", "misc", True, False),
        "secret_admin": ("Secret Admin", "admin", True, False),
    }
    server.TOOL_META = {}
    active = set()
    for name, (title, toolset, ro, destructive) in table.items():
        registered = name != "secret_admin" and not (read_only and not ro)
        server.TOOL_META[name] = FakeMeta(name, title, toolset, ro, destructive, registered)
        setattr(server, name, tools[name])
        if registered:
            active.add(name)
    server.ACTIVE_TOOL_NAMES = frozenset(active)
    server._envelope = _envelope
    return server


@pytest.fixture
def fake():
    return make_fake_server()


def run(code_mode, server, code, **kwargs):
    raw = code_mode.run_code(server, code, **kwargs)
    assert isinstance(raw, str)
    return json.loads(raw)


# ------------------------------------------------------------------ available_tools


def test_available_tools_are_exactly_the_active_names(code_mode, fake):
    tools = code_mode.available_tools(fake)
    assert set(tools) == set(fake.ACTIVE_TOOL_NAMES)
    assert "secret_admin" not in tools
    assert tools["get_quote"] is fake.get_quote


def test_read_only_server_hides_write_tools_from_code_mode(code_mode):
    server = make_fake_server(read_only=True)
    assert "place_order" not in code_mode.available_tools(server)
    assert "get_quote" in code_mode.available_tools(server)


# ------------------------------------------------------------------ search_tools


def _search(code_mode, server, query=""):
    reply = json.loads(code_mode.search_tools(server, query))
    assert reply["status"] == "success"
    return reply["tools"]


def test_search_with_empty_query_lists_every_available_tool_sorted(code_mode, fake):
    tools = _search(code_mode, fake)
    names = [t["name"] for t in tools]
    assert names == sorted(fake.ACTIVE_TOOL_NAMES)
    assert "secret_admin" not in names


def test_search_entry_carries_meta_signature_and_first_doc_paragraph(code_mode, fake):
    (entry,) = [t for t in _search(code_mode, fake, "place_order") if t["name"] == "place_order"]
    assert entry["title"] == "Place Order"
    assert entry["toolset"] == "orders"
    assert entry["write"] is True
    assert entry["signature"] == str(inspect.signature(fake.place_order))
    assert entry["signature"].startswith("(symbol:")
    assert entry["doc"] == "Place an order at the broker."
    (quote,) = [t for t in _search(code_mode, fake, "get_quote") if t["name"] == "get_quote"]
    assert quote["write"] is False


def test_search_is_case_insensitive_across_name_title_and_doc(code_mode, fake):
    by_title = {t["name"] for t in _search(code_mode, fake, "BROKER LOGIN")}
    assert by_title == {"broker_login_status"}
    by_doc = {t["name"] for t in _search(code_mode, fake, "LAST TRADED PRICE")}
    assert by_doc == {"get_quote"}
    by_name = {t["name"] for t in _search(code_mode, fake, "Plain_")}
    assert by_name == {"plain_text_tool", "plain_list_tool"}


def test_search_with_no_match_returns_an_empty_list(code_mode, fake):
    assert _search(code_mode, fake, "no-such-tool-xyz") == []


def test_search_never_finds_a_hidden_tool_even_when_its_doc_matches(code_mode, fake):
    names = {t["name"] for t in _search(code_mode, fake, "internals")}
    assert names == set()


def test_search_under_read_only_omits_write_tools(code_mode):
    server = make_fake_server(read_only=True)
    names = {t["name"] for t in _search(code_mode, server, "order")}
    assert "place_order" not in names


# ------------------------------------------------------------------ call_tool


def test_call_tool_unwraps_an_enveloped_payload(code_mode, fake):
    result = code_mode.call_tool(fake, "get_quote", {"symbol": "SBIN"})
    assert result == {"status": "success", "data": {"symbol": "SBIN", "ltp": 800.5}}
    assert fake.calls == [("get_quote", {"symbol": "SBIN", "exchange": "NSE"})]


def test_call_tool_parses_enveloped_data_that_is_a_json_string(code_mode, fake):
    result = code_mode.call_tool(fake, "broker_login_status", {})
    assert result == {"status": "success", "logged_in": True, "broker": "fakebroker"}


def test_call_tool_returns_plain_json_as_parsed_data(code_mode, fake):
    assert code_mode.call_tool(fake, "plain_list_tool", {}) == [1, 2, 3]


def test_call_tool_does_not_unwrap_a_dict_without_the_security_key(code_mode, fake):
    assert code_mode.call_tool(fake, "data_dict_tool", {}) == {
        "data": {"x": 1},
        "status": "success",
    }


def test_call_tool_returns_non_json_text_unchanged(code_mode, fake):
    assert code_mode.call_tool(fake, "plain_text_tool", {}) == "hello from the broker"


def test_call_tool_without_envelope_returns_parsed_payload(code_mode):
    server = make_fake_server(envelope=False)
    result = code_mode.call_tool(server, "get_quote", {"symbol": "INFY"})
    assert result == {"status": "success", "data": {"symbol": "INFY", "ltp": 1500.25}}


def test_call_tool_refuses_a_write_tool_hidden_by_read_only(code_mode):
    server = make_fake_server(read_only=True)
    with pytest.raises(ValueError, match="place_order") as excinfo:
        code_mode.call_tool(server, "place_order", {"symbol": "SBIN", "quantity": 1})
    assert "not available" in str(excinfo.value)
    assert server.calls == []


def test_call_tool_refuses_an_unregistered_or_unknown_name(code_mode, fake):
    with pytest.raises(ValueError, match="secret_admin"):
        code_mode.call_tool(fake, "secret_admin", {})
    with pytest.raises(ValueError, match="__import__"):
        code_mode.call_tool(fake, "__import__", {})
    assert fake.calls == []


# ------------------------------------------------------------------ run_code


def test_run_code_returns_result_print_output_and_call_count(code_mode, fake):
    code = (
        "import json, math, statistics, datetime\n"
        "q = tools.get_quote(symbol='SBIN')\n"
        "print('ltp is', q['data']['ltp'])\n"
        "result = {'ltp': q['data']['ltp'], 'floor': math.floor(q['data']['ltp'])}\n"
    )
    reply = run(code_mode, fake, code)
    assert reply["status"] == "success", reply
    assert reply["result"] == {"ltp": 800.5, "floor": 800}
    assert "ltp is 800.5" in reply["output"]
    assert reply["calls"] == 1
    assert fake.calls == [("get_quote", {"symbol": "SBIN", "exchange": "NSE"})]


def test_run_code_without_result_variable_returns_null(code_mode, fake):
    reply = run(code_mode, fake, "x = 1 + 1\n")
    assert reply["status"] == "success", reply
    assert reply["result"] is None
    assert reply["calls"] == 0


def test_run_code_chains_calls_in_a_loop_and_returns_only_the_final_value(code_mode, fake):
    code = (
        "total = 0\n"
        "for s in ['SBIN', 'INFY', 'TCS']:\n"
        "    total += tools.get_quote(symbol=s, exchange='NSE')['data']['ltp']\n"
        "result = round(total, 2)\n"
    )
    reply = run(code_mode, fake, code)
    assert reply["status"] == "success", reply
    assert reply["result"] == 6200.75
    assert reply["calls"] == 3
    assert [c[1]["symbol"] for c in fake.calls] == ["SBIN", "INFY", "TCS"]


def test_run_code_reports_a_script_exception_with_output_so_far(code_mode, fake):
    reply = run(
        code_mode, fake, "print('before the failure')\nraise ValueError('boom in script')\n"
    )
    assert reply["status"] == "error"
    assert "boom in script" in reply["message"]
    assert not reply["message"].startswith("ValueError")
    assert "before the failure" in reply["output"]


def test_tool_error_reaches_the_script_as_an_exception_it_can_catch(code_mode, fake):
    code = "try:\n    tools.failing_tool()\n    result = 'no error'\nexcept RuntimeError as exc:\n    result = str(exc)\n"
    reply = run(code_mode, fake, code)
    assert reply["status"] == "success", reply
    assert "broker unreachable" in reply["result"]
    assert fake.calls == [("failing_tool", {})]


def test_hidden_tool_called_from_a_script_is_refused_by_the_parent(code_mode):
    server = make_fake_server(read_only=True)
    code = (
        "try:\n"
        "    tools.place_order(symbol='SBIN', quantity=1)\n"
        "    result = 'sent'\n"
        "except RuntimeError as exc:\n"
        "    result = str(exc)\n"
    )
    reply = run(code_mode, server, code)
    assert reply["status"] == "success", reply
    assert "not available" in reply["result"]
    assert "place_order" in reply["result"]
    assert server.calls == []


def test_uncaught_tool_error_stops_the_script_with_an_error(code_mode, fake):
    reply = run(code_mode, fake, "tools.failing_tool()\nresult = 1\n")
    assert reply["status"] == "error"
    assert "broker unreachable" in reply["message"]


def test_positional_arguments_are_refused_without_calling_the_tool(code_mode, fake):
    reply = run(code_mode, fake, "result = tools.get_quote('SBIN')\n")
    assert reply["status"] == "error"
    assert "keyword" in reply["message"].lower()
    assert fake.calls == []
    assert reply["calls"] == 0


def test_the_101st_tool_call_is_refused_and_the_run_continues(code_mode, fake):
    code = (
        "refused = []\n"
        "for i in range(101):\n"
        "    try:\n"
        "        tools.plain_list_tool()\n"
        "    except RuntimeError:\n"
        "        refused.append(i)\n"
        "result = refused\n"
    )
    reply = run(code_mode, fake, code)
    assert reply["status"] == "success", reply
    assert reply["result"] == [100]
    assert len(fake.calls) == 100
    assert reply["calls"] in (100, 101)


def test_a_script_past_its_timeout_is_killed_and_reaped(code_mode, fake, monkeypatch):
    started = []

    class RecordingPopen(subprocess.Popen):
        def __init__(self, *args, **kwargs):
            super().__init__(*args, **kwargs)
            started.append(self)

    monkeypatch.setattr(code_mode.subprocess, "Popen", RecordingPopen)
    t0 = time.monotonic()
    reply = run(code_mode, fake, "print('spinning')\nwhile True:\n    pass\n", timeout=2)
    elapsed = time.monotonic() - t0
    assert reply["status"] == "error"
    assert "seconds" in reply["message"]
    assert "split" in reply["message"].lower()
    assert elapsed < 8, f"timeout run took {elapsed:.1f}s"
    assert len(started) == 1
    # returncode is set only by wait()/poll(): None would mean a zombie left behind.
    assert started[0].returncode is not None
    with pytest.raises(ProcessLookupError):
        os.kill(started[0].pid, 0)


def test_output_is_truncated_at_twenty_thousand_characters(code_mode, fake):
    reply = run(code_mode, fake, "print('x' * 30000)\nresult = 'done'\n")
    assert reply["status"] == "success", reply
    assert reply["result"] == "done"
    output = reply["output"]
    assert 19000 <= output.count("x") <= 20000
    assert len(output) <= 20500
    assert output.startswith("x" * 1000)


@pytest.mark.parametrize("code", ["", None, 42, b"result = 1"])
def test_empty_or_non_text_code_is_refused_without_starting_a_child(
    code_mode, fake, monkeypatch, code
):
    def no_child(*args, **kwargs):
        raise AssertionError("a child process was started")

    monkeypatch.setattr(code_mode.subprocess, "Popen", no_child)
    reply = run(code_mode, fake, code)
    assert reply["status"] == "error"
    assert reply["message"]
    assert reply["calls"] == 0


def test_child_environment_carries_no_api_key(code_mode, fake, monkeypatch):
    monkeypatch.setenv("OPENALGO_API_KEY", SECRET_SENTINEL)
    monkeypatch.setenv("HYPERTRADE_TEST_SECRET", SECRET_SENTINEL)
    code = "import os\nresult = dict(os.environ)\n"
    raw = code_mode.run_code(fake, code)
    reply = json.loads(raw)
    assert reply["status"] == "success", reply
    assert isinstance(reply["result"], dict)
    assert "PATH" in reply["result"]
    assert "OPENALGO_API_KEY" not in reply["result"]
    assert SECRET_SENTINEL not in raw


def test_child_runs_in_a_temporary_directory_that_is_removed(code_mode, fake):
    reply = run(code_mode, fake, "import os\nresult = os.getcwd()\n")
    assert reply["status"] == "success", reply
    cwd = Path(reply["result"])
    assert cwd.resolve() != PROJECT_ROOT
    assert not cwd.exists()


def test_non_serialisable_result_is_returned_as_text(code_mode, fake):
    reply = run(code_mode, fake, "result = {3}\n")
    assert reply["status"] == "success", reply
    assert reply["result"] == "{3}"


def test_direct_stdout_write_does_not_corrupt_the_protocol(code_mode, fake):
    # Expected behaviour: a script writing to sys.stdout itself (not through
    # print) must not break the JSON line channel. The run completes, the
    # tool call still round-trips, and the result arrives intact.
    code = (
        "import sys\n"
        "sys.stdout.write('stray text without a newline')\n"
        "sys.stdout.write('\\nmore stray text\\n')\n"
        "sys.stdout.flush()\n"
        "q = tools.get_quote(symbol='TCS')\n"
        "result = q['data']['ltp']\n"
    )
    reply = run(code_mode, fake, code, timeout=10)
    assert reply["status"] == "success", reply
    assert reply["result"] == 3900.0
    assert reply["calls"] == 1


# ------------------------------------------------------------------ build_server


def _tools_by_name(server):
    return {t.name: t for t in asyncio.run(server.list_tools())}


@pytest.mark.parametrize("read_only", [False, True])
def test_build_server_registers_exactly_two_tools_with_annotations(code_mode, read_only):
    server = code_mode.build_server(make_fake_server(read_only=read_only))
    assert server.name == "hypertrade"
    assert server.instructions
    tools = _tools_by_name(server)
    assert set(tools) == {"search_tools", "run_code"}
    assert tools["search_tools"].annotations.readOnlyHint is True
    assert tools["run_code"].annotations.readOnlyHint is read_only
    assert tools["run_code"].annotations.destructiveHint is (not read_only)


def _call_text(server, name, arguments):
    reply = asyncio.run(server.call_tool(name, arguments))
    content = reply[0] if isinstance(reply, tuple) else reply
    return content[0].text


def test_run_code_output_is_enveloped_when_trust_envelope_is_on(code_mode):
    fake = make_fake_server(envelope=True)
    server = code_mode.build_server(fake)
    text = _call_text(server, "run_code", {"code": "result = 7\n"})
    payload = json.loads(text)
    assert SECURITY_KEY in payload
    assert payload[DATA_KEY]["status"] == "success"
    assert payload[DATA_KEY]["result"] == 7
    assert ("run_code", RISK_EXTERNAL_TEXT) in fake.envelope_calls


def test_run_code_output_is_plain_when_trust_envelope_is_off(code_mode):
    fake = make_fake_server(envelope=False)
    server = code_mode.build_server(fake)
    payload = json.loads(_call_text(server, "run_code", {"code": "result = 7\n"}))
    assert SECURITY_KEY not in payload
    assert payload["result"] == 7
    assert fake.envelope_calls == []


def test_search_tools_through_the_server_finds_a_tool(code_mode, fake):
    server = code_mode.build_server(fake)
    payload = json.loads(_call_text(server, "search_tools", {"query": "quote"}))
    if SECURITY_KEY in payload:
        payload = payload[DATA_KEY]
    assert [t["name"] for t in payload["tools"]] == ["get_quote"]


# ------------------------------------------------------------------ real server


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


def test_real_server_tools_match_active_names_and_include_login_status(code_mode):
    _ensure_sdk_openalgo()
    from utils.mcp_tool_registry import _load_mcpserver_module

    real = _load_mcpserver_module()
    assert real is not None, "could not load mcp/mcpserver.py"
    tools = code_mode.available_tools(real)
    assert set(tools) == set(real.ACTIVE_TOOL_NAMES)
    assert len(tools) > 2
    assert all(callable(fn) for fn in tools.values())
    found = [
        t["name"] for t in json.loads(code_mode.search_tools(real, "broker_login_status"))["tools"]
    ]
    assert "broker_login_status" in found


@pytest.mark.parametrize(
    "code",
    [
        # Unterminated stray text right before a tool call's protocol line.
        "import sys\nsys.stdout.write('partial')\nsys.stdout.flush()\nresult = tools.get_quote(symbol='TCS')['data']['ltp']\n",
        # Unterminated stray text right before the final done line.
        "import sys\nsys.stdout.write('partial')\nresult = 3900.0\n",
    ],
    ids=["before-a-call", "before-done"],
)
def test_unterminated_stdout_write_does_not_swallow_a_protocol_line(code_mode, fake, code):
    # Same expected behaviour as above: text the script writes to sys.stdout
    # must never merge into the next protocol line, or the parent loses the
    # call (the child then waits until the timeout) or the final result.
    t0 = time.monotonic()
    reply = run(code_mode, fake, code, timeout=4)
    assert time.monotonic() - t0 < 3.5, "the run waited for its timeout"
    assert reply["status"] == "success", reply
    assert reply["result"] == 3900.0
