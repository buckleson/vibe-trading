"""HyperTrade offline demo: a portfolio backtest and a Sandbox session on SYNTHETIC prices.

Run with::

    uv run python scripts/hypertrade_demo.py

No network, no broker, no login. Every price is SYNTHETIC and deterministic,
and every order goes to the Sandbox engine (simulated trading), never to a
broker. All databases live in a temporary directory that is removed at the end,
so the demo never touches db/ or the operator's .env.

What it exercises, unchanged, is the real code:

- Backtest: synthetic daily bars are written to a Historify DuckDB file through
  ``database.historify_db.upsert_market_data``; ``portfolio.data.load_prices``
  reads them back, ``portfolio.engine.run_backtest`` simulates, and
  ``portfolio.analytics.summary`` computes the metrics. A SIP is run through
  ``sip.engine.run_sip``.
- Sandbox: ``sandbox.order_manager.OrderManager`` places orders,
  ``sandbox.execution_engine.ExecutionEngine`` fills them against a synthetic
  quote (its ``_fetch_quote`` is the only thing replaced), and the funds,
  positions, order book and trade book are the engine's own views.

The output is printed and also written to docs/hypertrade/demo-output.txt.
"""

from __future__ import annotations

import os
import shutil
import sys
import tempfile
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
OUTPUT_FILE = ROOT / "docs" / "hypertrade" / "demo-output.txt"
LABEL = "SYNTHETIC PRICES - Sandbox mode"

# --------------------------------------------------------------------------
# Isolation, before anything from the platform is imported
# --------------------------------------------------------------------------

WORK = Path(tempfile.mkdtemp(prefix="hypertrade_demo_"))

# Never read the operator's .env: it would point the engines at real databases.
import dotenv  # noqa: E402

dotenv.load_dotenv = lambda *args, **kwargs: False
dotenv.main.load_dotenv = dotenv.load_dotenv

os.environ.update(
    {
        "DATABASE_URL": f"sqlite:///{WORK / 'openalgo.db'}",
        "SANDBOX_DATABASE_URL": f"sqlite:///{WORK / 'sandbox.db'}",
        "LOGS_DATABASE_URL": f"sqlite:///{WORK / 'logs.db'}",
        "LATENCY_DATABASE_URL": f"sqlite:///{WORK / 'latency.db'}",
        "HISTORIFY_DATABASE_PATH": str(WORK / "historify.duckdb"),
        "LOG_DIR": str(WORK / "log"),
        "LOG_LEVEL": "CRITICAL",
        "LOG_COLORS": "False",
        # Placeholders for an offline run; nothing is encrypted or hashed that
        # outlives the temporary directory.
        "API_KEY_PEPPER": "0" * 64,
        "APP_KEY": "hypertrade-demo-only",
        "FERNET_SALT": "ab" * 32,
    }
)
sys.path.insert(0, str(ROOT))

import logging  # noqa: E402
import warnings  # noqa: E402
from datetime import date  # noqa: E402
from datetime import datetime as RealDatetime  # noqa: E402
from datetime import time as dt_time  # noqa: E402

import numpy as np  # noqa: E402
import pandas as pd  # noqa: E402
import pytz  # noqa: E402

IST = pytz.timezone("Asia/Kolkata")
_lines: list[str] = []


def out(text: str = "") -> None:
    print(text)
    _lines.append(text)


def table(headers: list[str], rows: list[list], title: str | None = None) -> None:
    """Print a plain fixed-width table."""
    cells = [[str(h) for h in headers]] + [[_fmt(v) for v in row] for row in rows]
    widths = [max(len(r[i]) for r in cells) for i in range(len(headers))]
    if title:
        out(title)
    rule = "+-" + "-+-".join("-" * w for w in widths) + "-+"
    out(rule)
    out("| " + " | ".join(h.ljust(w) for h, w in zip(cells[0], widths, strict=True)) + " |")
    out(rule)
    for row in cells[1:]:
        out(
            "| "
            + " | ".join(
                v.rjust(w) if _numeric(v) else v.ljust(w) for v, w in zip(row, widths, strict=True)
            )
            + " |"
        )
    out(rule)
    out()


def _fmt(value) -> str:
    if value is None:
        return "-"
    if isinstance(value, float):
        return f"{value:,.2f}"
    return str(value)


def _numeric(text: str) -> bool:
    return text.replace(",", "").replace(".", "").replace("-", "").replace("%", "").isdigit()


def pct(value: float) -> str:
    return f"{value * 100:.2f}%"


# --------------------------------------------------------------------------
# Synthetic prices
# --------------------------------------------------------------------------

SESSIONS = 504
START = "2023-01-02"
ANNUAL = 1.12


def synthetic_closes() -> dict[str, pd.Series]:
    """KNOWN grows exactly 12% a year; RWALKA and RWALKB are seeded random walks."""
    index = pd.bdate_range(START, periods=SESSIONS)
    t = np.arange(SESSIONS)
    rng = np.random.default_rng(7)
    walks = {}
    for name, drift in (("RWALKA", 0.0004), ("RWALKB", 0.0001)):
        shocks = rng.normal(drift, 0.012, SESSIONS)
        shocks[0] = 0.0
        walks[name] = 250.0 * np.exp(np.cumsum(shocks))
    return {
        "KNOWN": pd.Series(100.0 * ANNUAL ** (t / 252.0), index=index),
        "RWALKA": pd.Series(walks["RWALKA"], index=index),
        "RWALKB": pd.Series(walks["RWALKB"], index=index),
    }


def ohlc_frame(closes: pd.Series) -> pd.DataFrame:
    stamps = (closes.index + pd.Timedelta(hours=3, minutes=45)).astype("int64") // 10**9
    values = closes.to_numpy()
    return pd.DataFrame(
        {
            "timestamp": stamps.astype("int64"),
            "open": values,
            "high": values * 1.005,
            "low": values * 0.995,
            "close": values,
            "volume": np.full(len(values), 1000, dtype="int64"),
        }
    )


# --------------------------------------------------------------------------
# Part 1: backtests
# --------------------------------------------------------------------------


def run_backtests() -> None:
    import database.historify_db as hdb
    from portfolio.analytics import summary
    from portfolio.data import load_prices
    from portfolio.engine import Costs, run_backtest
    from portfolio.rebalance import RebalancePolicy
    from sip.engine import run_sip

    hdb.init_database()
    for symbol, closes in synthetic_closes().items():
        hdb.upsert_market_data(ohlc_frame(closes), symbol, "NSE", "D")

    index = pd.bdate_range(START, periods=SESSIONS)
    first, last = str(index[0].date()), str(index[-1].date())

    out(f"PART 1 - PORTFOLIO BACKTEST ({LABEL})")
    out(f"Window {first} to {last}, {SESSIONS} sessions, initial capital 1,00,000.")
    out("KNOWN grows exactly 12% a year; RWALKA and RWALKB are seeded random walks.")
    out()

    runs = [
        ("KNOWN buy and hold", ["KNOWN"], {"KNOWN": 1}, RebalancePolicy(), Costs()),
        (
            "3-asset buy and hold 20/40/40",
            ["KNOWN", "RWALKA", "RWALKB"],
            {"KNOWN": 20, "RWALKA": 40, "RWALKB": 40},
            RebalancePolicy(),
            Costs(),
        ),
        (
            "3-asset monthly rebalance, 10 bps",
            ["KNOWN", "RWALKA", "RWALKB"],
            {"KNOWN": 20, "RWALKA": 40, "RWALKB": 40},
            RebalancePolicy(rule="monthly"),
            Costs(bps=10),
        ),
    ]
    rows = []
    for name, symbols, weights, policy, costs in runs:
        prices = load_prices(symbols, "NSE", first, last, cache=False)
        result = run_backtest(prices, weights, policy=policy, costs=costs)
        m = summary(result.returns)
        rows.append(
            [
                name,
                pct(result.total_return),
                pct(m["cagr"]),
                pct(m["volatility"]),
                "-" if m["volatility"] < 1e-9 else f"{m['sharpe']:.2f}",
                pct(m["max_drawdown"]),
                pct(float((result.equity / result.equity.cummax()).min() - 1.0)),
                len(result.rebalance_dates),
                pct(result.cost_drag),
                float(result.equity.iloc[-1]),
            ]
        )
    table(
        [
            "Run",
            "Total return",
            "CAGR",
            "Volatility",
            "Sharpe",
            "Max DD (reported)",
            "Max DD (equity curve)",
            "Rebalances",
            "Cost drag",
            "Final equity",
        ],
        rows,
        title=f"Backtest metrics ({LABEL})",
    )
    expected = ANNUAL ** ((SESSIONS - 1) / 252.0) - 1.0
    out(f"Hand check: KNOWN total return 1.12^(503/252) - 1 = {pct(expected)}, CAGR 12.00%.")
    out("Sharpe is shown as '-' where volatility is zero (the constant-growth series).")
    out("Known issue: 'Max DD (reported)' is portfolio.analytics.summary's figure. It reads")
    out("0.00% for a portfolio that never closes above its starting value; the equity-curve")
    out("column is the drawdown computed directly from the backtest's own equity curve.")
    out()

    # SIP, hand-computable: 1,000 a month in 2024, price 100 then 200 from July.
    sip_index = pd.bdate_range("2024-01-01", "2024-12-31")
    step = pd.Series(
        np.where(sip_index < pd.Timestamp("2024-07-01"), 100.0, 200.0), index=sip_index
    )
    sip = run_sip(step, "STEPUP", "NSE", date(2024, 1, 1), date(2024, 12, 31), 1000.0)
    table(
        ["Installments", "Invested", "Units", "Final value", "Average cost", "Average price"],
        [
            [
                sip.installment_count,
                sip.total_invested,
                sip.total_units,
                sip.final_value,
                sip.average_cost,
                sip.average_price,
            ]
        ],
        title=f"SIP backtest: 1,000 monthly, price 100 then 200 ({LABEL})",
    )
    out("Hand check: 6 x 10 units + 6 x 5 units = 90 units; 90 x 200 = 18,000.")
    out()


# --------------------------------------------------------------------------
# Part 2: Sandbox trades
# --------------------------------------------------------------------------

USER = "hypertrade_demo"
SYMBOLS = [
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


def run_sandbox() -> None:
    import database.symbol as symbol_db
    from database.sandbox_db import db_session as sandbox_session
    from database.sandbox_db import init_db as init_sandbox_db
    from sandbox import order_manager
    from sandbox.execution_engine import ExecutionEngine
    from sandbox.fund_manager import FundManager
    from sandbox.order_manager import OrderManager
    from sandbox.position_manager import PositionManager

    symbol_db.init_db()
    init_sandbox_db()
    for spec in SYMBOLS:
        symbol_db.db_session.add(symbol_db.SymToken(**spec))
    symbol_db.db_session.commit()

    prices: dict[str, float] = {}

    def synthetic_quote(_engine, symbol, _exchange):
        ltp = prices.get(symbol)
        if ltp is None:
            return None
        return {
            "ltp": ltp,
            "bid": ltp,
            "ask": ltp,
            "open": ltp,
            "high": ltp * 1.1,
            "low": ltp * 0.9,
            "prev_close": ltp,
            "volume": 0,
        }

    ExecutionEngine._fetch_quote = synthetic_quote
    order_manager.time.sleep = lambda _s: None

    # MIS (intraday) orders are refused outside market hours. Pin the order
    # manager's clock to 14:00 IST today so the demo runs at any hour.
    today = RealDatetime.now(IST).date()

    class MarketHours(RealDatetime):
        @classmethod
        def now(cls, tz=None):
            fixed = RealDatetime.combine(today, dt_time(14, 0))
            return tz.localize(fixed) if tz else fixed

    order_manager.datetime = MarketHours

    def release():
        sandbox_session.remove()
        symbol_db.db_session.remove()

    FundManager(USER).initialize_funds()
    release()

    out(f"PART 2 - SANDBOX TRADING ({LABEL})")
    out("Starting Sandbox capital 1,00,00,000. Brokerage and statutory charges on (default).")
    out()

    steps = [
        ("SYNTHA", 100.0, "BUY", 10, "CNC", "MARKET", None, "Buy 10 SYNTHA delivery"),
        ("SYNTHA", 110.0, "SELL", 10, "CNC", "MARKET", None, "Sell 10 SYNTHA (close long)"),
        ("SYNTHB", 250.0, "SELL", 20, "MIS", "MARKET", None, "Short 20 SYNTHB intraday"),
        ("SYNTHB", 240.0, "BUY", 20, "MIS", "MARKET", None, "Cover 20 SYNTHB"),
        ("SYNTHA", 110.0, "BUY", 5, "CNC", "LIMIT", 100.0, "Limit buy 5 SYNTHA @ 100 (rests)"),
    ]
    log_rows = []
    resting = None
    placed: list[str] = []  # order ids in placement order, for a stable order book
    for symbol, ltp, action, qty, product, price_type, limit, note in steps:
        prices[symbol] = ltp
        order = {
            "symbol": symbol,
            "exchange": "NSE",
            "action": action,
            "quantity": qty,
            "price_type": price_type,
            "product": product,
        }
        if limit is not None:
            order["price"] = limit
        ok, response, _ = OrderManager(USER).place_order(order)
        release()
        if response.get("orderid"):
            placed.append(response["orderid"])
        log_rows.append(
            [
                note,
                ltp,
                "accepted" if ok else "refused",
                response.get("message", "") if not ok else "",
            ]
        )
        if ok and price_type == "LIMIT":
            resting = response["orderid"]

    # A refused order, to show the guard: delivery sell with no shares held.
    ok, response, _ = OrderManager(USER).place_order(
        {
            "symbol": "SYNTHB",
            "exchange": "NSE",
            "action": "SELL",
            "quantity": 5,
            "price_type": "MARKET",
            "product": "CNC",
        }
    )
    release()
    if response.get("orderid"):
        placed.append(response["orderid"])
    log_rows.append(
        [
            "Delivery sell 5 SYNTHB with none held",
            prices["SYNTHB"],
            "accepted" if ok else "refused",
            "no shares held" if not ok else "",
        ]
    )

    if resting:
        ok, _resp, _ = OrderManager(USER).cancel_order(resting)
        release()
        log_rows.append(
            [
                "Cancel the resting limit order",
                prices["SYNTHA"],
                "accepted" if ok else "refused",
                "",
            ]
        )

    table(["Step", "Synthetic LTP", "Result", "Reason"], log_rows, title=f"Order log ({LABEL})")

    ok, book, _ = OrderManager(USER).get_orderbook()
    release()
    table(
        ["#", "Symbol", "Action", "Qty", "Type", "Product", "Status", "Avg price"],
        [
            [
                i,
                o["symbol"],
                o["action"],
                o["quantity"],
                o["pricetype"],
                o["product"],
                o["order_status"],
                o["average_price"],
            ]
            for i, o in enumerate(
                sorted(
                    book["data"]["orders"],
                    key=lambda o: placed.index(o["orderid"]) if o["orderid"] in placed else 99,
                ),
                start=1,
            )
        ],
        title=f"Order book ({LABEL})",
    )

    ok, trades, _ = PositionManager(USER).get_tradebook()
    release()
    trade_rows = trades["data"] if isinstance(trades.get("data"), list) else []
    table(
        ["#", "Symbol", "Action", "Qty", "Price", "Product"],
        [
            [
                i,
                t.get("symbol"),
                t.get("action"),
                t.get("quantity"),
                float(t.get("average_price", t.get("price", 0)) or 0),
                t.get("product"),
            ]
            for i, t in enumerate(reversed(trade_rows), start=1)
        ],
        title=f"Trade book ({LABEL})",
    )

    ok, positions, _ = PositionManager(USER).get_open_positions(update_mtm=False)
    release()
    table(
        ["Symbol", "Product", "Qty", "Avg price", "LTP", "Realised today"],
        [
            [
                p["symbol"],
                p["product"],
                p["quantity"],
                p["average_price"],
                p["ltp"],
                p["today_realized_pnl"],
            ]
            for p in positions["data"]
        ],
        title=f"Positions ({LABEL})",
    )

    funds = FundManager(USER).get_funds()
    release()
    table(
        [
            "Available cash",
            "Used margin",
            "Realised P&L (gross)",
            "Charges paid",
            "Net P&L after charges",
        ],
        [
            [
                funds["availablecash"],
                funds["utiliseddebits"],
                funds["total_realized_pnl"],
                funds["total_charges"],
                funds["total_realized_pnl"] - funds["total_charges"],
            ]
        ],
        title=f"Funds ({LABEL})",
    )
    out("Hand check: SYNTHA (110 - 100) x 10 = 100; SYNTHB short (250 - 240) x 20 = 200;")
    out("gross realised P&L 300, and available cash = 1,00,00,000 + 300 - charges.")
    out()


def main() -> int:
    logging.disable(logging.CRITICAL)
    # Ratio metrics divide by zero on the constant-growth series; the table
    # shows those as "-" instead of printing numpy's warning.
    warnings.filterwarnings("ignore", category=RuntimeWarning)
    try:
        out("=" * 78)
        out(f"HyperTrade offline demo - {LABEL}")
        out("No market data, broker or network was used. All prices are synthetic.")
        out("=" * 78)
        out()
        run_backtests()
        run_sandbox()
        out(f"End of demo - {LABEL}")
    finally:
        try:
            from database.sandbox_db import db_session as sandbox_session
            from database.sandbox_db import engine as sandbox_engine
            from database.symbol import db_session as symbol_session
            from database.symbol import engine as symbol_engine

            sandbox_session.remove()
            symbol_session.remove()
            sandbox_engine.dispose()
            symbol_engine.dispose()
        except Exception:
            pass
        shutil.rmtree(WORK, ignore_errors=True)

    OUTPUT_FILE.parent.mkdir(parents=True, exist_ok=True)
    OUTPUT_FILE.write_text("\n".join(_lines) + "\n", encoding="utf-8")
    print(f"(written to {OUTPUT_FILE.relative_to(ROOT)})")
    return 0


if __name__ == "__main__":
    sys.exit(main())
