"""Functional tests: Sandbox (simulated) trading end to end, on SYNTHETIC prices.

HyperTrade has no market data in CI or in this environment (no broker login,
no internet quotes), so every price here is SYNTHETIC: a deterministic quote
the test sets per symbol. Nothing is stubbed below the quote. Orders go through
the real ``sandbox.order_manager.OrderManager``, fills through the real
``sandbox.execution_engine.ExecutionEngine``, money through the real
``sandbox.fund_manager.FundManager`` and positions through the real
``sandbox.position_manager.PositionManager``, against a sandbox database and a
symbol master created in a pytest temporary directory for this module only.

The two seams, the same ones the ``test_gthread_sandbox_*`` suites use:

- ``ExecutionEngine._fetch_quote`` answers from ``SyntheticMarket`` instead of
  a broker.
- ``ExecutionEngine._fetch_quotes_batch`` does the same for the polling
  engine's ``check_and_execute_pending_orders``.

Only what the code promises is asserted. Where the engine has no guard (a
second MIS SELL after a close simply opens a short, as intraday short selling
is allowed), the test does not pretend it has one.
"""

from __future__ import annotations

from datetime import datetime as RealDatetime
from datetime import time as dt_time
from decimal import Decimal

import pytest
import pytz

#: Synthetic instruments. Deliberately not real underlyings, so nothing here
#: can be mistaken for a real price. Cash equity, lot size 1.
SYNTHETIC_SYMBOLS = [
    {
        "symbol": "SYNTHA",
        "brsymbol": "SYNTHA-EQ",
        "name": "SYNTHETIC A",
        "exchange": "NSE",
        "brexchange": "NSE",
        "token": "990001",
        "lotsize": 1,
        "instrumenttype": "EQ",
        "tick_size": 0.05,
        "contract_value": 1.0,
    },
    {
        "symbol": "SYNTHB",
        "brsymbol": "SYNTHB-EQ",
        "name": "SYNTHETIC B",
        "exchange": "NSE",
        "brexchange": "NSE",
        "token": "990002",
        "lotsize": 1,
        "instrumenttype": "EQ",
        "tick_size": 0.05,
        "contract_value": 1.0,
    },
]

CAPITAL = Decimal("10000000.00")  # the sandbox default, 1 crore
USER = "hypertrade_functional"
IST = pytz.timezone("Asia/Kolkata")


class SyntheticMarket:
    """SYNTHETIC quotes, set by the test. A symbol with no price has no quote."""

    def __init__(self):
        self.prices: dict[str, float] = {}
        self.spread = 0.0

    def set(self, symbol: str, ltp: float, spread: float = 0.0) -> None:
        self.prices[symbol] = float(ltp)
        self.spread = spread

    def quote(self, symbol: str):
        if symbol not in self.prices:
            return None
        ltp = self.prices[symbol]
        return {
            "ltp": ltp,
            "bid": ltp - self.spread,
            "ask": ltp + self.spread,
            "open": ltp,
            "high": ltp * 1.1,
            "low": ltp * 0.9,
            "prev_close": ltp,
            "volume": 0,
        }


# --------------------------------------------------------------------------
# Isolated databases in a temporary directory
# --------------------------------------------------------------------------


def _release_sessions() -> None:
    from database.sandbox_db import db_session as sandbox_session
    from database.symbol import db_session as symbol_session

    sandbox_session.remove()
    symbol_session.remove()


@pytest.fixture(scope="module")
def isolated_sandbox_db(tmp_path_factory):
    """Point the sandbox database and the symbol master at files in a tmp dir.

    The engines are module globals created at import, so they are swapped and
    the scoped sessions rebound to them; both are put back afterwards. This
    keeps the run off ``db/sandbox-test.db`` (shared with the rest of the
    suite) and off any real database.
    """
    import database.sandbox_db as sandbox_db
    import database.symbol as symbol_db
    from database.engine_factory import create_db_engine

    folder = tmp_path_factory.mktemp("hypertrade_sandbox")
    _release_sessions()
    saved = (sandbox_db.engine, symbol_db.engine)

    sandbox_engine = create_db_engine(f"sqlite:///{folder / 'sandbox.db'}")
    symbol_engine = create_db_engine(f"sqlite:///{folder / 'openalgo.db'}")
    sandbox_db.engine = sandbox_engine
    sandbox_db.db_session.configure(bind=sandbox_engine)
    symbol_db.engine = symbol_engine
    symbol_db.db_session.configure(bind=symbol_engine)
    try:
        symbol_db.init_db()
        sandbox_db.init_db()
        for spec in SYNTHETIC_SYMBOLS:
            symbol_db.db_session.add(symbol_db.SymToken(**spec))
        symbol_db.db_session.commit()
        _release_sessions()
        yield folder
    finally:
        _release_sessions()
        sandbox_db.engine, symbol_db.engine = saved
        sandbox_db.db_session.configure(bind=saved[0])
        symbol_db.db_session.configure(bind=saved[1])
        sandbox_engine.dispose()
        symbol_engine.dispose()


def _reset_user(capital: Decimal = CAPITAL) -> None:
    from database.sandbox_db import (
        SandboxFunds,
        SandboxHoldings,
        SandboxOrders,
        SandboxPositions,
        SandboxTrades,
        db_session,
    )

    for model in (SandboxOrders, SandboxTrades, SandboxPositions, SandboxHoldings):
        model.query.filter_by(user_id=USER).delete()
    SandboxFunds.query.filter_by(user_id=USER).delete()
    db_session.add(
        SandboxFunds(
            user_id=USER,
            total_capital=capital,
            available_balance=capital,
            used_margin=Decimal("0.00"),
            realized_pnl=Decimal("0.00"),
            today_realized_pnl=Decimal("0.00"),
            unrealized_pnl=Decimal("0.00"),
            total_pnl=Decimal("0.00"),
            total_charges=Decimal("0.00"),
            today_charges=Decimal("0.00"),
            last_reset_date=RealDatetime.now(IST),
            reset_count=0,
        )
    )
    db_session.commit()
    db_session.remove()


def _set_charges(enabled: bool) -> None:
    from database.sandbox_db import set_configs
    from sandbox.charges import CHARGES_ENABLED_KEY

    assert set_configs({CHARGES_ENABLED_KEY: "true" if enabled else "false"})
    _release_sessions()


@pytest.fixture
def market(isolated_sandbox_db, monkeypatch):
    """A fresh account, charges off, and a SYNTHETIC market the engine reads."""
    from sandbox import order_manager
    from sandbox.execution_engine import ExecutionEngine

    _reset_user()
    _set_charges(False)

    synthetic = SyntheticMarket()
    monkeypatch.setattr(
        ExecutionEngine, "_fetch_quote", lambda self, symbol, exchange: synthetic.quote(symbol)
    )

    def batch(self, symbols_list):
        out = {}
        for symbol, exchange in symbols_list:
            q = synthetic.quote(symbol)
            if q is not None:
                out[(symbol, exchange)] = q
        return out

    monkeypatch.setattr(ExecutionEngine, "_fetch_quotes_batch", batch)
    # The MARKET path retries a missing quote with real sleeps; the retries
    # still run, only the waiting is skipped.
    monkeypatch.setattr(order_manager.time, "sleep", lambda _s: None)

    # MIS orders are refused outside market hours (after square-off, before
    # 09:00 IST). Pin the order manager's clock to 14:00 IST today so the MIS
    # cases do not depend on when the suite runs.
    today = RealDatetime.now(IST).date()

    class MarketHours(RealDatetime):
        @classmethod
        def now(cls, tz=None):
            fixed = RealDatetime.combine(today, dt_time(14, 0))
            return tz.localize(fixed) if tz else fixed

    monkeypatch.setattr(order_manager, "datetime", MarketHours)

    yield synthetic
    _release_sessions()


# --------------------------------------------------------------------------
# Helpers
# --------------------------------------------------------------------------


def _place(action, quantity, *, symbol="SYNTHA", price_type="MARKET", product="CNC", price=None):
    from sandbox.order_manager import OrderManager

    order = {
        "symbol": symbol,
        "exchange": "NSE",
        "action": action,
        "quantity": quantity,
        "price_type": price_type,
        "product": product,
    }
    if price is not None:
        order["price"] = price
    result = OrderManager(USER).place_order(order)
    _release_sessions()
    return result


def _funds() -> dict:
    from database.sandbox_db import SandboxFunds

    _release_sessions()
    row = SandboxFunds.query.filter_by(user_id=USER).first()
    out = {
        "available": row.available_balance,
        "used": row.used_margin,
        "realized": row.realized_pnl,
        "charges": row.total_charges or Decimal("0"),
    }
    _release_sessions()
    return out


def _order(orderid):
    from database.sandbox_db import SandboxOrders

    _release_sessions()
    o = SandboxOrders.query.filter_by(orderid=orderid).first()
    out = {
        "status": o.order_status,
        "average_price": o.average_price,
        "filled": o.filled_quantity,
        "pending": o.pending_quantity,
        "rejection": o.rejection_reason,
    }
    _release_sessions()
    return out


def _position(symbol="SYNTHA", product="CNC"):
    from database.sandbox_db import SandboxPositions

    _release_sessions()
    p = SandboxPositions.query.filter_by(
        user_id=USER, symbol=symbol, exchange="NSE", product=product
    ).first()
    out = (
        None
        if p is None
        else {
            "quantity": p.quantity,
            "average_price": p.average_price,
            "margin": p.margin_blocked,
            "today_realized": p.today_realized_pnl,
        }
    )
    _release_sessions()
    return out


def _trades(orderid=None):
    from database.sandbox_db import SandboxTrades

    _release_sessions()
    query = SandboxTrades.query.filter_by(user_id=USER)
    if orderid is not None:
        query = query.filter_by(orderid=orderid)
    out = [
        {
            "orderid": t.orderid,
            "action": t.action,
            "quantity": t.quantity,
            "price": t.price,
            "charges": t.total_charges or Decimal("0"),
        }
        for t in query.all()
    ]
    _release_sessions()
    return out


def _counts():
    from database.sandbox_db import SandboxOrders, SandboxPositions, SandboxTrades

    _release_sessions()
    out = (
        SandboxOrders.query.filter_by(user_id=USER).count(),
        SandboxPositions.query.filter_by(user_id=USER).count(),
        SandboxTrades.query.filter_by(user_id=USER).count(),
    )
    _release_sessions()
    return out


def _run_polling_engine():
    from sandbox.execution_engine import ExecutionEngine

    ExecutionEngine().check_and_execute_pending_orders()
    _release_sessions()


# --------------------------------------------------------------------------
# Happy paths
# --------------------------------------------------------------------------


def test_market_buy_fills_at_the_synthetic_quote_and_opens_a_position(market):
    market.set("SYNTHA", 100.0)

    ok, response, status = _place("BUY", 10)

    assert ok and status == 200, response
    order = _order(response["orderid"])
    assert order["status"] == "complete"
    assert order["average_price"] == Decimal("100")
    assert order["filled"] == 10 and order["pending"] == 0
    (trade,) = _trades(response["orderid"])
    assert trade["price"] == Decimal("100") and trade["quantity"] == 10
    position = _position()
    assert position["quantity"] == 10
    assert position["average_price"] == Decimal("100")
    # CNC equity leverage is 1, so the full 10 x 100 is blocked.
    funds = _funds()
    assert funds["used"] == Decimal("1000")
    assert funds["available"] == CAPITAL - Decimal("1000")


def test_market_orders_cross_the_spread(market):
    """A MARKET BUY pays the ask and a MARKET SELL receives the bid."""
    market.set("SYNTHA", 100.0, spread=0.5)

    ok, buy, _ = _place("BUY", 4)
    assert ok, buy
    assert _order(buy["orderid"])["average_price"] == Decimal("100.5")

    ok, sell, _ = _place("SELL", 4)
    assert ok, sell
    assert _order(sell["orderid"])["average_price"] == Decimal("99.5")
    # Bought at 100.5, sold at 99.5: the spread is a realised loss of 4 x 1.
    assert _funds()["realized"] == Decimal("-4")


def test_long_round_trip_realises_sell_minus_buy_times_qty_net_of_charges(market):
    """BUY 10 @ 100, SELL 10 @ 110. Gross P&L 100; the balance pays the charges."""
    _set_charges(True)
    market.set("SYNTHA", 100.0)
    ok, buy, _ = _place("BUY", 10)
    assert ok, buy
    market.set("SYNTHA", 110.0)
    ok, sell, _ = _place("SELL", 10)
    assert ok, sell

    expected_pnl = (Decimal("110") - Decimal("100")) * 10
    trades = _trades()
    charges = sum(t["charges"] for t in trades)
    assert len(trades) == 2
    assert charges > 0, "Indian delivery equity pays STT and stamp duty in the sandbox"

    funds = _funds()
    # Realised P&L is reported gross, as a broker reports it ...
    assert funds["realized"] == expected_pnl
    assert funds["charges"] == charges
    # ... and the cash balance is net of every rupee of charges.
    assert funds["used"] == Decimal("0")
    assert funds["available"] == CAPITAL + expected_pnl - charges
    position = _position()
    assert position["quantity"] == 0
    assert position["today_realized"] == expected_pnl


@pytest.mark.parametrize(
    ("cover_price", "expected_pnl"),
    [(90.0, Decimal("100")), (105.0, Decimal("-50"))],
    ids=["short-wins-when-price-falls", "short-loses-when-price-rises"],
)
def test_mis_short_then_cover_realises_pnl_with_the_right_sign(market, cover_price, expected_pnl):
    market.set("SYNTHA", 100.0)
    ok, short, _ = _place("SELL", 10, product="MIS")
    assert ok, short
    position = _position(product="MIS")
    assert position["quantity"] == -10
    # MIS equity leverage defaults to 5: 10 x 100 / 5.
    assert position["margin"] == Decimal("200")
    assert _funds()["used"] == Decimal("200")

    market.set("SYNTHA", cover_price)
    ok, cover, _ = _place("BUY", 10, product="MIS")
    assert ok, cover

    assert _position(product="MIS")["quantity"] == 0
    funds = _funds()
    assert funds["realized"] == expected_pnl
    assert funds["used"] == Decimal("0")
    assert funds["available"] == CAPITAL + expected_pnl


def test_limit_buy_rests_until_the_price_crosses_then_fills_at_the_limit(market):
    market.set("SYNTHA", 100.0)
    ok, response, _ = _place("BUY", 10, price_type="LIMIT", price=95)
    assert ok, response
    orderid = response["orderid"]

    order = _order(orderid)
    assert order["status"] == "open" and order["pending"] == 10
    assert _trades(orderid) == []
    assert _position() is None
    # The limit's notional is reserved while it rests.
    assert _funds()["used"] == Decimal("950")

    market.set("SYNTHA", 97.0)  # above the limit: still no fill
    _run_polling_engine()
    assert _order(orderid)["status"] == "open"

    market.set("SYNTHA", 94.0)  # crossed
    _run_polling_engine()
    order = _order(orderid)
    assert order["status"] == "complete"
    # A resting limit fills at its limit price when the market trades through.
    assert order["average_price"] == Decimal("95")
    assert _position()["quantity"] == 10
    assert len(_trades(orderid)) == 1


def test_cancel_an_open_order_releases_its_margin_and_cannot_cancel_twice(market):
    from sandbox.order_manager import OrderManager

    market.set("SYNTHA", 100.0)
    ok, response, _ = _place("BUY", 10, price_type="LIMIT", price=90)
    assert ok, response
    orderid = response["orderid"]
    assert _funds()["used"] == Decimal("900")

    ok, cancelled, _ = OrderManager(USER).cancel_order(orderid)
    _release_sessions()
    assert ok, cancelled
    assert _order(orderid)["status"] == "cancelled"
    funds = _funds()
    assert funds["used"] == Decimal("0")
    assert funds["available"] == CAPITAL

    ok, again, status = OrderManager(USER).cancel_order(orderid)
    _release_sessions()
    assert not ok and status == 400
    assert "cancelled" in again["message"]

    # A cancelled order is not filled later, even when the price crosses.
    market.set("SYNTHA", 80.0)
    _run_polling_engine()
    assert _order(orderid)["status"] == "cancelled"
    assert _position() is None


# --------------------------------------------------------------------------
# Edge cases
# --------------------------------------------------------------------------


@pytest.mark.parametrize("quantity", [0, -5, "abc", None])
def test_zero_negative_or_garbage_quantity_is_refused_with_nothing_recorded(market, quantity):
    market.set("SYNTHA", 100.0)

    ok, response, status = _place("BUY", quantity)

    assert not ok and status == 400, response
    assert _counts() == (0, 0, 0)
    assert _funds()["available"] == CAPITAL


def test_unknown_symbol_is_refused_with_no_position(market):
    market.set("NOSUCHSYM", 100.0)  # even with a quote, the symbol master decides

    ok, response, status = _place("BUY", 1, symbol="NOSUCHSYM")

    assert not ok and status == 400
    assert "not found" in response["message"]
    assert _counts() == (0, 0, 0)


def test_market_order_without_a_quote_is_refused_with_no_position(market):
    # SYNTHB is in the symbol master but the synthetic market has no price for it.
    ok, response, status = _place("BUY", 1, symbol="SYNTHB")

    assert not ok and status == 400
    assert "unable to fetch current price" in response["message"]
    assert _counts() == (0, 0, 0)
    funds = _funds()
    assert funds["available"] == CAPITAL and funds["used"] == Decimal("0")


def test_order_larger_than_the_balance_is_refused(market):
    _reset_user(capital=Decimal("500.00"))
    market.set("SYNTHA", 100.0)

    ok, response, status = _place("BUY", 10)  # needs 1000

    assert not ok and status == 400
    assert response["message"].startswith("Insufficient funds")
    assert _counts() == (0, 0, 0)
    funds = _funds()
    assert funds["available"] == Decimal("500") and funds["used"] == Decimal("0")


def test_cnc_sell_without_holdings_is_rejected_and_opens_no_short(market):
    """The engine's rule: CNC (delivery) can only sell shares held; MIS may short.

    The refusal is recorded as a rejected order for the audit trail, and no
    position or trade is created.
    """
    market.set("SYNTHA", 100.0)

    ok, response, status = _place("SELL", 5, product="CNC")

    assert not ok and status == 400
    assert "Use MIS for intraday short selling" in response["message"]
    assert _order(response["orderid"])["status"] == "rejected"
    orders, positions, trades = _counts()
    assert (orders, positions, trades) == (1, 0, 0)
    assert _funds()["available"] == CAPITAL


def test_repeating_a_cnc_close_does_not_sell_the_same_shares_twice(market):
    market.set("SYNTHA", 100.0)
    assert _place("BUY", 10)[0]

    ok, first, _ = _place("SELL", 10)
    assert ok, first
    ok, second, status = _place("SELL", 10)

    assert not ok and status == 400, second
    assert _order(second["orderid"])["status"] == "rejected"
    assert _position()["quantity"] == 0
    assert [t["action"] for t in _trades()] == ["BUY", "SELL"]


def test_closing_a_position_twice_closes_it_once(market):
    """PositionManager.close_position on an already-flat position places nothing."""
    from sandbox.position_manager import PositionManager

    market.set("SYNTHA", 100.0)
    assert _place("BUY", 10, product="MIS")[0]
    market.set("SYNTHA", 102.0)

    ok, first, _ = PositionManager(USER).close_position("SYNTHA", "NSE", "MIS")
    _release_sessions()
    assert ok, first
    ok, second, status = PositionManager(USER).close_position("SYNTHA", "NSE", "MIS")
    _release_sessions()

    assert not ok and status == 400, second
    assert _position(product="MIS")["quantity"] == 0
    assert [t["action"] for t in _trades()] == ["BUY", "SELL"]
    assert _funds()["realized"] == Decimal("20")


def test_executing_an_already_filled_order_again_is_a_no_op(market):
    """The fill is claimed on the order row, so a second fill attempt does nothing."""
    from database.sandbox_db import SandboxOrders
    from sandbox.execution_engine import ExecutionEngine

    market.set("SYNTHA", 100.0)
    ok, response, _ = _place("BUY", 10)
    assert ok, response

    _release_sessions()
    order = SandboxOrders.query.filter_by(orderid=response["orderid"]).first()
    ExecutionEngine()._execute_order(order, Decimal("101"))
    _release_sessions()

    assert len(_trades(response["orderid"])) == 1
    assert _position()["quantity"] == 10
    assert _funds()["used"] == Decimal("1000")


def test_order_book_positions_and_funds_views_agree(market):
    """The read views a trader sees report the same synthetic session."""
    from sandbox.fund_manager import FundManager
    from sandbox.order_manager import OrderManager
    from sandbox.position_manager import PositionManager

    market.set("SYNTHA", 100.0)
    assert _place("BUY", 10)[0]
    market.set("SYNTHB", 50.0)
    assert _place("SELL", 4, symbol="SYNTHB", product="MIS")[0]

    ok, book, _ = OrderManager(USER).get_orderbook()
    _release_sessions()
    assert ok
    assert len(book["data"]["orders"]) == 2
    assert {o["order_status"] for o in book["data"]["orders"]} == {"complete"}

    ok, positions, _ = PositionManager(USER).get_open_positions(update_mtm=False)
    _release_sessions()
    assert ok
    by_symbol = {p["symbol"]: p for p in positions["data"]}
    assert by_symbol["SYNTHA"]["quantity"] == 10
    assert by_symbol["SYNTHB"]["quantity"] == -4

    funds = FundManager(USER).get_funds()
    _release_sessions()
    # 1000 CNC + 4 x 50 / 5 MIS margin.
    assert funds["utiliseddebits"] == pytest.approx(1040.0)
    assert funds["availablecash"] == pytest.approx(float(CAPITAL) - 1040.0)
