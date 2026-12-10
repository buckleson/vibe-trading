"""Demo's market-data feed: once a second, a tick per subscription, from the REST series.

The adapter is a ZeroMQ publisher like every broker adapter: it connects to the
proxy's SUB and never binds. Its feed thread copies the subscriptions under the
lock and publishes outside it, so a subscribe never waits on a publish and a
change made mid-publish applies from the next second.

Ticks are captured by replacing ``publish_market_data`` on the instance; the
calendar is a stub and the clock is frozen, so expected prices are the ones
pinned in test_demo_market_data.py.
"""

import threading
from datetime import datetime
from typing import Any
from zoneinfo import ZoneInfo

import pytest

# Imported first, as the proxy does: every broker adapter and websocket_proxy
# import each other, and only this order resolves.
import websocket_proxy  # noqa: F401

# isort: split
import broker.demo.streaming.demo_adapter as demo_adapter
from broker.demo.api import market
from broker.demo.streaming.demo_adapter import DemoWebSocketAdapter

IST = ZoneInfo("Asia/Kolkata")
NOW = datetime(2026, 12, 9, 11, 7, 30, tzinfo=IST)
NOW_MS = int(NOW.timestamp() * 1000)


@pytest.fixture(autouse=True)
def calendar(monkeypatch):
    def window(day, exchange):
        if day.weekday() >= 5:
            return None
        start = datetime(day.year, day.month, day.day, 9, 15, tzinfo=IST)
        end = datetime(day.year, day.month, day.day, 15, 30, tzinfo=IST)
        return {
            "start_ms": int(start.timestamp() * 1000),
            "end_ms": int(end.timestamp() * 1000),
            "is_special": False,
        }

    monkeypatch.setattr(market, "get_effective_session_window", window)
    monkeypatch.setattr(market, "_now", lambda: NOW)
    market._sessions.clear()
    yield
    market._sessions.clear()


class _Recording(DemoWebSocketAdapter):
    """The adapter, with its ticks landing in ``published`` instead of on the bus."""

    def __init__(self) -> None:
        super().__init__()
        self.published: list[tuple[str, dict[str, Any]]] = []
        self.ticked = threading.Event()

    def publish_market_data(self, topic: str, data: dict[str, Any]) -> None:
        self.published.append((topic, data))
        self.ticked.set()


@pytest.fixture
def adapter():
    made = _Recording()
    try:
        yield made
    finally:
        made.disconnect()


def _topics(adapter):
    return [topic for topic, _ in adapter.published]


# --------------------------------------------------------------------------
# Initialising
# --------------------------------------------------------------------------


def test_initialize_needs_a_stored_demo_session(monkeypatch, adapter):
    asked = []

    def token(user_id, bypass_cache=False):
        asked.append((user_id, bypass_cache))
        return "demo:token" if user_id == "trader" else None

    monkeypatch.setattr(demo_adapter, "get_auth_token", token)

    assert adapter.initialize("demo", "trader")["status"] == "success"
    assert adapter.initialize("demo", "nobody")["status"] == "error"
    assert asked == [("trader", True), ("nobody", True)]


def test_initialize_refuses_another_brokers_name(monkeypatch, adapter):
    monkeypatch.setattr(demo_adapter, "get_auth_token", lambda *a, **k: "demo:token")

    assert adapter.initialize("zerodha", "trader")["status"] == "error"


def test_the_adapter_is_registered_for_demo():
    from websocket_proxy.broker_factory import BROKER_ADAPTERS

    assert BROKER_ADAPTERS["demo"] is DemoWebSocketAdapter


def test_the_adapter_never_binds_the_bus(monkeypatch):
    import zmq

    def refuse_bind(self, *args, **kwargs):
        raise AssertionError("a publisher must connect to the bus, never bind it")

    monkeypatch.setattr(zmq.Socket, "bind", refuse_bind)
    made = DemoWebSocketAdapter()
    try:
        assert made.socket is not None
    finally:
        made.disconnect()


# --------------------------------------------------------------------------
# Subscribing
# --------------------------------------------------------------------------


@pytest.mark.parametrize(
    ("symbol", "exchange", "mode", "depth"),
    [
        ("ZZZNOTLISTED", "NSE", 1, 5),
        ("RELIANCE", "BSE", 2, 5),
        ("NIFTY", "NSE", 1, 5),
        ("RELIANCE", "NSE", 3, 20),
        ("RELIANCE", "NSE", 3, 6),
        ("RELIANCE", "NSE", 4, 5),
    ],
)
def test_a_subscription_demo_cannot_serve_is_refused(adapter, symbol, exchange, mode, depth):
    answer = adapter.subscribe(symbol, exchange, mode=mode, depth_level=depth)
    adapter._publish_once(NOW)

    assert answer["status"] == "error"
    assert answer["message"]
    assert adapter.published == []


def test_depth_of_five_is_served(adapter):
    assert adapter.subscribe("RELIANCE", "NSE", mode=3, depth_level=5)["status"] == "success"


def test_unsubscribing_stops_the_ticks(adapter):
    adapter.subscribe("RELIANCE", "NSE", mode=1)
    adapter.subscribe("RELIANCE", "NSE", mode=2)

    assert adapter.unsubscribe("RELIANCE", "NSE", 1)["status"] == "success"
    adapter._publish_once(NOW)

    assert _topics(adapter) == ["NSE_RELIANCE_QUOTE"]
    assert adapter.unsubscribe("TCS", "NSE", 1)["status"] == "error"


# --------------------------------------------------------------------------
# Publishing
# --------------------------------------------------------------------------


def test_one_publish_sends_each_subscription_in_the_tick_format(adapter):
    adapter.subscribe("RELIANCE", "NSE", mode=1)
    adapter.subscribe("RELIANCE", "NSE", mode=2)
    adapter.subscribe("NIFTY", "NSE_INDEX", mode=3, depth_level=5)

    adapter._publish_once(NOW)

    ticks = dict(adapter.published)
    assert sorted(ticks) == ["NSE_INDEX_NIFTY_DEPTH", "NSE_RELIANCE_LTP", "NSE_RELIANCE_QUOTE"]
    assert ticks["NSE_RELIANCE_LTP"] == {
        "symbol": "RELIANCE",
        "exchange": "NSE",
        "timestamp": NOW_MS,
        "mode": "ltp",
        "ltp": 1421.75,
        "ltt": NOW_MS,
    }
    quote = ticks["NSE_RELIANCE_QUOTE"]
    assert (quote["mode"], quote["symbol"], quote["exchange"]) == ("quote", "RELIANCE", "NSE")
    assert (quote["ltp"], quote["open"], quote["high"], quote["low"]) == (
        1421.75,
        1423.2,
        1423.5,
        1415.6,
    )
    assert (quote["close"], quote["volume"]) == (1383.1, 1657925)
    depth = ticks["NSE_INDEX_NIFTY_DEPTH"]
    assert (depth["mode"], depth["exchange"], depth["ltp"]) == ("full", "NSE_INDEX", 25816.25)
    assert [level["price"] for level in depth["depth"]["buy"]] == [
        25816.2,
        25816.15,
        25816.1,
        25816.05,
        25816.0,
    ]
    assert [level["price"] for level in depth["depth"]["sell"]] == [
        25816.3,
        25816.35,
        25816.4,
        25816.45,
        25816.5,
    ]
    assert all(level["quantity"] == 0 for level in depth["depth"]["buy"])


def test_a_streamed_price_agrees_with_the_rest_quote(adapter):
    from broker.demo.api.data import BrokerData

    adapter.subscribe("TCS", "NSE", mode=2)

    adapter._publish_once(NOW)

    rest = BrokerData("demo:token").get_quotes("TCS", "NSE")
    ((topic, tick),) = adapter.published
    assert topic == "NSE_TCS_QUOTE"
    assert (tick["ltp"], tick["volume"], tick["close"]) == (
        rest["ltp"],
        rest["volume"],
        rest["prev_close"],
    )


def test_one_bad_tick_does_not_stop_the_others(adapter, monkeypatch):
    real_tick = DemoWebSocketAdapter._tick

    def tick(inst, mode, now):
        if inst.symbol == "TCS":
            raise ValueError("no price yet")
        return real_tick(inst, mode, now)

    monkeypatch.setattr(adapter, "_tick", tick)
    adapter.subscribe("TCS", "NSE", mode=1)
    adapter.subscribe("INFY", "NSE", mode=1)

    adapter._publish_once(NOW)

    assert _topics(adapter) == ["NSE_INFY_LTP"]


# --------------------------------------------------------------------------
# The feed thread
# --------------------------------------------------------------------------


def _feed_threads():
    return [t for t in threading.enumerate() if t.name == "DemoFeed" and t.is_alive()]


def test_connect_starts_one_feed_and_disconnect_stops_and_joins_it(adapter):
    adapter.subscribe("RELIANCE", "NSE", mode=1)
    before = len(_feed_threads())

    adapter.connect()
    adapter.connect()
    thread = adapter._thread

    assert len(_feed_threads()) == before + 1
    assert thread is not None and thread.daemon is True
    assert adapter.ticked.wait(5), "the feed published nothing"

    answer = adapter.disconnect()

    assert answer["status"] == "success"
    assert not thread.is_alive()
    assert len(_feed_threads()) == before
    assert adapter.running is False
    count = len(adapter.published)
    adapter._stop_event.wait(1.2)
    assert len(adapter.published) == count


def test_disconnect_releases_the_bus_socket(monkeypatch):
    made = DemoWebSocketAdapter()
    released = []
    real_cleanup = made.cleanup_zmq

    def cleanup():
        released.append(True)
        real_cleanup()

    monkeypatch.setattr(made, "cleanup_zmq", cleanup)

    made.connect()
    made.disconnect()

    assert released == [True]


def test_a_change_made_while_publishing_applies_from_the_next_second(adapter, monkeypatch):
    """The competing writer lands between the copy and the publish.

    The first tick waits until the main thread has unsubscribed RELIANCE and
    subscribed TCS. If the feed held the lock while publishing, those calls
    would block until the tick gave up; they must return at once, and the tick
    already under way finishes on its copy.
    """
    real_tick = DemoWebSocketAdapter._tick
    in_publish = threading.Event()
    changed = threading.Event()

    def tick(inst, mode, now):
        if not in_publish.is_set():
            in_publish.set()
            assert changed.wait(5), "the competing subscribe never ran"
        return real_tick(inst, mode, now)

    monkeypatch.setattr(adapter, "_tick", tick)
    adapter.subscribe("RELIANCE", "NSE", mode=1)
    publisher = threading.Thread(target=adapter._publish_once, args=(NOW,), name="demo-test-pub")
    publisher.start()
    assert in_publish.wait(5)

    answers = []
    writer = threading.Thread(
        target=lambda: answers.extend(
            [adapter.unsubscribe("RELIANCE", "NSE", 1), adapter.subscribe("TCS", "NSE", mode=1)]
        ),
        name="demo-test-writer",
    )
    writer.start()
    writer.join(2)
    writer_finished = not writer.is_alive()
    changed.set()
    publisher.join(5)
    writer.join(5)

    assert writer_finished, "subscribe waited on a publish in progress"
    assert [a["status"] for a in answers] == ["success", "success"]
    assert _topics(adapter) == ["NSE_RELIANCE_LTP"]

    adapter._publish_once(NOW)

    assert _topics(adapter) == ["NSE_RELIANCE_LTP", "NSE_TCS_LTP"]
