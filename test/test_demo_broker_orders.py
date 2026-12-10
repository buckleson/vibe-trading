"""Demo refuses every Live order, keeps empty Live books, and its prices fill Sandbox orders.

Demo has no exchange. Its order functions refuse a Live order always, never
reading the analyzer switch, so a run that forces Live (the strategy module's
``force_live``) is refused too instead of reporting a fill nobody made. In
Sandbox mode the plugin is never called for orders: the Sandbox engine fills
them at Demo's quotes.
"""

from datetime import date, datetime
from datetime import datetime as RealDatetime
from decimal import Decimal
from zoneinfo import ZoneInfo

import pytest

# Imported before any order service: services.place_order_service and restx_api
# import each other, and only this order resolves.
import restx_api  # noqa: F401

# isort: split
from broker.demo.api import funds, order_api
from broker.demo.mapping import order_data

REFUSAL = (
    "Demo has no exchange. Orders run in Sandbox mode. "
    "To trade for real, sign in to your broker on the Broker page."
)
IST = ZoneInfo("Asia/Kolkata")
TOKEN = "demo:token"

ORDER = {
    "apikey": "k",
    "strategy": "test",
    "symbol": "RELIANCE",
    "exchange": "NSE",
    "action": "BUY",
    "quantity": "10",
    "pricetype": "MARKET",
    "product": "MIS",
    "price": "0",
    "trigger_price": "0",
    "disclosed_quantity": "0",
}


@pytest.fixture
def events(monkeypatch):
    """Record what the order services publish instead of reaching the bus's subscribers."""
    from utils.event_bus import bus

    published = []
    monkeypatch.setattr(bus, "publish", lambda event: published.append(event))
    return published


def _analyzer(monkeypatch, module, on):
    import database.settings_db as settings_db

    monkeypatch.setattr(settings_db, "get_analyze_mode", lambda: on)
    monkeypatch.setattr(module, "get_analyze_mode", lambda: on, raising=False)


# --------------------------------------------------------------------------
# The plugin refuses Live, whatever the switch says
# --------------------------------------------------------------------------


def test_the_refusal_names_the_cause_and_the_next_action():
    assert order_api.DEMO_LIVE_REFUSAL == REFUSAL


@pytest.mark.parametrize("call", ["place_order_api", "place_smartorder_api"])
def test_a_live_order_is_refused_with_the_sentence(call):
    response, body, orderid = getattr(order_api, call)(dict(ORDER), TOKEN)

    assert response.status == 400
    assert body == {"status": "error", "message": REFUSAL}
    assert orderid is None


@pytest.mark.parametrize(
    ("call", "argument"),
    [("modify_order", {"orderid": "1", "quantity": "5"}), ("cancel_order", "1")],
)
def test_a_live_modify_or_cancel_is_refused_with_the_sentence(call, argument):
    body, status = getattr(order_api, call)(argument, TOKEN)

    assert status == 400
    assert body == {"status": "error", "message": REFUSAL}


def test_the_order_functions_never_read_the_analyzer_switch(monkeypatch):
    import database.settings_db as settings_db

    def forbidden():
        raise AssertionError("Demo's order functions must not read the analyzer switch")

    monkeypatch.setattr(settings_db, "get_analyze_mode", forbidden)

    assert order_api.place_order_api(dict(ORDER), TOKEN)[1]["message"] == REFUSAL
    assert order_api.place_smartorder_api(dict(ORDER), TOKEN)[1]["message"] == REFUSAL
    assert order_api.modify_order({"orderid": "1"}, TOKEN) == (
        {"status": "error", "message": REFUSAL},
        400,
    )
    assert order_api.cancel_order("1", TOKEN)[1] == 400


def test_bulk_actions_have_nothing_to_do():
    assert order_api.cancel_all_orders_api({"apikey": "k"}, TOKEN) == ([], [])
    assert order_api.close_all_positions("k", TOKEN) == (
        {"status": "success", "message": "No open positions to close."},
        200,
    )
    assert order_api.get_open_position("RELIANCE", "NSE", "MIS", TOKEN) == "0"


@pytest.mark.parametrize(
    "book", ["get_order_book", "get_trade_book", "get_positions", "get_holdings"]
)
def test_the_live_books_are_empty_successes(book):
    first = getattr(order_api, book)(TOKEN)
    first["data"].append("mutated by a caller")

    assert getattr(order_api, book)(TOKEN) == {"status": "success", "data": []}


def test_the_funds_are_a_fixed_balance():
    assert funds.get_margin_data(TOKEN) == {
        "availablecash": "1000000.00",
        "collateral": "0.00",
        "m2munrealized": "0.00",
        "m2mrealized": "0.00",
        "utiliseddebits": "0.00",
    }


def test_the_mappers_return_empty_books_and_zeroed_statistics():
    assert order_data.map_order_data({"status": "success", "data": []}) == []
    assert order_data.transform_order_data([]) == []
    assert order_data.map_trade_data({"data": []}) == []
    assert order_data.transform_tradebook_data([]) == []
    assert order_data.map_position_data({"data": []}) == []
    assert order_data.transform_positions_data([]) == []
    assert order_data.map_portfolio_data({"data": []}) == []
    assert order_data.transform_holdings_data([]) == []
    assert order_data.calculate_order_statistics([]) == {
        "total_buy_orders": 0,
        "total_sell_orders": 0,
        "total_completed_orders": 0,
        "total_open_orders": 0,
        "total_rejected_orders": 0,
    }
    assert order_data.calculate_portfolio_statistics([]) == {
        "totalholdingvalue": 0.0,
        "totalinvvalue": 0.0,
        "totalprofitandloss": 0.0,
        "totalpnlpercentage": 0.0,
    }


def test_the_module_offers_what_the_other_plugins_offer():
    from broker.zerodha.api import order_api as zerodha_orders
    from broker.zerodha.mapping import order_data as zerodha_mapping

    for name in (
        "get_order_book",
        "get_trade_book",
        "get_positions",
        "get_holdings",
        "get_open_position",
        "place_order_api",
        "place_smartorder_api",
        "close_all_positions",
        "cancel_order",
        "modify_order",
        "cancel_all_orders_api",
    ):
        assert callable(getattr(zerodha_orders, name))
        assert callable(getattr(order_api, name)), name
    for name in (
        "map_order_data",
        "calculate_order_statistics",
        "transform_order_data",
        "map_trade_data",
        "transform_tradebook_data",
        "map_position_data",
        "transform_positions_data",
        "transform_holdings_data",
        "map_portfolio_data",
        "calculate_portfolio_statistics",
    ):
        assert callable(getattr(zerodha_mapping, name))
        assert callable(getattr(order_data, name)), name


# --------------------------------------------------------------------------
# Through the services, as a Live request reaches them
# --------------------------------------------------------------------------


def test_place_order_with_the_analyzer_off_returns_the_refusal(monkeypatch, events):
    from services import place_order_service

    _analyzer(monkeypatch, place_order_service, False)

    ok, body, status = place_order_service.place_order_with_auth(
        dict(ORDER), TOKEN, "demo", dict(ORDER)
    )

    assert ok is False
    assert body == {"status": "error", "message": REFUSAL}
    assert status == 400
    assert [type(e).__name__ for e in events] == ["OrderFailedEvent"]


def test_a_forced_live_order_is_refused_even_with_sandbox_on(monkeypatch, events):
    """A strategy run that already decided Live must not be told it filled."""
    from services import place_order_service

    _analyzer(monkeypatch, place_order_service, True)

    def no_sandbox(*args, **kwargs):
        raise AssertionError("force_live must not reach the sandbox")

    monkeypatch.setattr("services.sandbox_service.sandbox_place_order", no_sandbox)

    ok, body, status = place_order_service.place_order_with_auth(
        dict(ORDER), TOKEN, "demo", dict(ORDER), force_live=True
    )

    assert (ok, status, body["message"]) == (False, 400, REFUSAL)


def test_a_smart_order_with_the_analyzer_off_returns_the_refusal(monkeypatch, events):
    from services import place_smart_order_service

    _analyzer(monkeypatch, place_smart_order_service, False)
    order = dict(ORDER, position_size="10")

    ok, body, status = place_smart_order_service.place_smart_order_with_auth(
        order, TOKEN, "demo", dict(order)
    )

    assert ok is False
    assert body == {"status": "error", "message": REFUSAL}
    assert status == 400


def test_a_modify_with_the_analyzer_off_returns_the_refusal(monkeypatch, events):
    from services import modify_order_service

    _analyzer(monkeypatch, modify_order_service, False)
    order = dict(ORDER, orderid="123")

    ok, body, status = modify_order_service.modify_order_with_auth(
        order, TOKEN, "demo", dict(order)
    )

    assert (ok, status) == (False, 400)
    assert body == {"status": "error", "message": REFUSAL}


def test_a_cancel_with_the_analyzer_off_returns_the_refusal(monkeypatch, events):
    from services import cancel_order_service

    _analyzer(monkeypatch, cancel_order_service, False)

    ok, body, status = cancel_order_service.cancel_order_with_auth(
        "123", TOKEN, "demo", {"apikey": "k", "orderid": "123"}
    )

    assert ok is False
    assert status != 200
    assert body["status"] == "error"
    assert body["message"] == REFUSAL


@pytest.mark.parametrize(
    ("service", "function", "key"),
    [
        ("orderbook_service", "get_orderbook_with_auth", "orders"),
        ("tradebook_service", "get_tradebook_with_auth", None),
        ("positionbook_service", "get_positionbook_with_auth", None),
        ("holdings_service", "get_holdings_with_auth", "holdings"),
    ],
)
def test_the_live_books_read_as_empty_successes_through_the_services(
    monkeypatch, service, function, key
):
    import importlib

    module = importlib.import_module(f"services.{service}")
    _analyzer(monkeypatch, module, False)

    ok, body, status = getattr(module, function)(TOKEN, "demo")

    assert (ok, status, body["status"]) == (True, 200, "success")
    data = body["data"]
    assert (data[key] if key else data) == []


def test_the_funds_read_through_the_service(monkeypatch):
    from services import funds_service

    _analyzer(monkeypatch, funds_service, False)
    ok, body, status = funds_service.get_funds_with_auth(TOKEN, "demo")

    assert (ok, status) == (True, 200)
    assert body["data"]["availablecash"] == "1000000.00"
    assert body["data"]["utiliseddebits"] == "0.00"


# --------------------------------------------------------------------------
# A Sandbox market order fills at Demo's ask
# --------------------------------------------------------------------------


SANDBOX_USER = "demo_broker_sandbox_fill"


@pytest.fixture
def demo_quotes(monkeypatch):
    """The Sandbox engine's quotes come from Demo, at 11:07:30 IST on 9 December 2026."""
    from broker.demo.api import market
    from broker.demo.api.data import BrokerData
    from sandbox.execution_engine import ExecutionEngine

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
    market._sessions.clear()
    monkeypatch.setattr(market, "_now", lambda: datetime(2026, 12, 9, 11, 7, 30, tzinfo=IST))
    monkeypatch.setattr(
        ExecutionEngine,
        "_fetch_quote",
        lambda self, symbol, exchange: BrokerData(TOKEN).get_quotes(symbol, exchange),
    )
    yield
    market._sessions.clear()


@pytest.fixture
def sandbox_account(monkeypatch):
    from test_gthread_sandbox_support import prepare_databases, release_sessions, reset_user

    from sandbox import order_manager

    class MarketHours(RealDatetime):
        @classmethod
        def now(cls, tz=None):
            fixed = RealDatetime(2026, 12, 9, 11, 7)
            return tz.localize(fixed) if tz else fixed

    monkeypatch.setattr(order_manager, "datetime", MarketHours)
    prepare_databases()
    reset_user(SANDBOX_USER)
    release_sessions()
    yield
    reset_user(SANDBOX_USER)
    release_sessions()


@pytest.mark.parametrize(("action", "expected"), [("BUY", "1421.80"), ("SELL", "1421.70")])
def test_a_sandbox_market_order_fills_at_the_demo_quote(
    demo_quotes, sandbox_account, action, expected
):
    """Demo's quote at the frozen moment is bid 1421.70, ask 1421.80 (pinned in
    test_demo_market_data.py): a buy pays the ask, a sell receives the bid."""
    from test_gthread_sandbox_support import release_sessions, run_in_thread

    from database.sandbox_db import SandboxTrades, db_session
    from sandbox.order_manager import OrderManager

    order = {
        "symbol": "RELIANCE",
        "exchange": "NSE",
        "action": action,
        "quantity": 10,
        "price": 0,
        "price_type": "MARKET",
        "product": "MIS",
    }

    ok, response, _ = run_in_thread(lambda: OrderManager(SANDBOX_USER).place_order(order))

    assert ok, response
    db_session.remove()
    trade = SandboxTrades.query.filter_by(orderid=response["orderid"]).one()
    assert trade.price == Decimal(expected)
    assert trade.quantity == 10
    assert (trade.symbol, trade.exchange, trade.action) == ("RELIANCE", "NSE", action)
    release_sessions()


def test_the_frozen_demo_quote_is_the_one_the_fill_test_expects(demo_quotes):
    from broker.demo.api.data import BrokerData

    q = BrokerData(TOKEN).get_quotes("RELIANCE", "NSE")

    assert (q["bid"], q["ltp"], q["ask"]) == (1421.7, 1421.75, 1421.8)
    assert date(2026, 12, 9).weekday() == 2
