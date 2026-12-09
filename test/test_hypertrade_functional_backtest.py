"""Functional tests: portfolio and SIP backtesters on SYNTHETIC daily prices.

HyperTrade has no market data here (no broker, no internet history), so every
bar below is SYNTHETIC and deterministic:

- ``KNOWN``: grows by exactly 12% a year, compounded every session
  (``100 * 1.12 ** (t / 252)``), so its total return and CAGR can be worked out
  by hand.
- ``RWALKA`` and ``RWALKB``: seeded geometric random walks (numpy seed 7),
  about 1.2% daily volatility.

Two years of weekday sessions (504 bars) are written to a real Historify
DuckDB file created in a pytest temporary directory, through the real
``database.historify_db.upsert_market_data``. The data-injection seam is the
module setting ``database.historify_db.HISTORIFY_DB_PATH``; everything above it
runs unchanged: ``portfolio.data.load_prices`` (its single DuckDB query, the
calendar alignment and the corporate-action check), ``portfolio.engine.run_backtest``,
``portfolio.analytics.summary`` (openstatz), the service facade
``services.portfolio_service.run_portfolio_backtest``, and the SIP engine and
service. Nothing reaches the network.
"""

from __future__ import annotations

import math
from datetime import date

import numpy as np
import pandas as pd
import pytest

SESSIONS = 504  # two years of weekday sessions
START = "2023-01-02"
ANNUAL = 1.12
SEED = 7


def synthetic_closes() -> dict[str, pd.Series]:
    """The SYNTHETIC close series, keyed by symbol."""
    index = pd.bdate_range(START, periods=SESSIONS)
    t = np.arange(SESSIONS)
    rng = np.random.default_rng(SEED)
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


def step_series() -> pd.Series:
    """SYNTHETIC: 100 for the first half of 2024, 200 from 1 July 2024."""
    index = pd.bdate_range("2024-01-01", "2024-12-31")
    return pd.Series(np.where(index < pd.Timestamp("2024-07-01"), 100.0, 200.0), index=index)


def _ohlc_frame(closes: pd.Series) -> pd.DataFrame:
    # 09:15 IST (03:45 UTC), so the session date is the same in UTC and IST
    # whatever timezone DuckDB casts in.
    stamps = (closes.index + pd.Timedelta(hours=3, minutes=45)).astype("int64") // 10**9
    return pd.DataFrame(
        {
            "timestamp": stamps.astype("int64"),
            "open": closes.to_numpy(),
            "high": closes.to_numpy() * 1.005,
            "low": closes.to_numpy() * 0.995,
            "close": closes.to_numpy(),
            "volume": np.full(len(closes), 1000, dtype="int64"),
        }
    )


@pytest.fixture(scope="module")
def historify(tmp_path_factory):
    """A Historify DuckDB in a tmp dir holding only the SYNTHETIC series."""
    import database.historify_db as hdb
    from portfolio.data import clear_price_cache

    folder = tmp_path_factory.mktemp("hypertrade_historify")
    saved = hdb.HISTORIFY_DB_PATH
    hdb.HISTORIFY_DB_PATH = str(folder / "historify.duckdb")
    clear_price_cache()
    try:
        hdb.init_database()
        for symbol, closes in synthetic_closes().items():
            assert hdb.upsert_market_data(_ohlc_frame(closes), symbol, "NSE", "D") == SESSIONS
        hdb.upsert_market_data(_ohlc_frame(step_series()), "STEPUP", "NSE", "D")
        # One session only, for the single-day case.
        one_day = pd.Series([500.0], index=pd.DatetimeIndex(["2023-01-02"]))
        hdb.upsert_market_data(_ohlc_frame(one_day), "ONEDAY", "NSE", "D")
        yield folder
    finally:
        hdb.HISTORIFY_DB_PATH = saved
        clear_price_cache()


@pytest.fixture
def window():
    index = pd.bdate_range(START, periods=SESSIONS)
    return str(index[0].date()), str(index[-1].date())


def _load(symbols, window):
    from portfolio.data import load_prices

    return load_prices(symbols, "NSE", window[0], window[1], source="db", cache=False)


# --------------------------------------------------------------------------
# Loader
# --------------------------------------------------------------------------


def test_loader_reads_the_synthetic_history_from_historify(historify, window):
    prices = _load(["KNOWN", "RWALKA", "RWALKB"], window)

    assert prices.symbols == ["KNOWN", "RWALKA", "RWALKB"]
    assert prices.sessions == SESSIONS
    assert prices.source == "db"
    assert prices.warnings == {}
    expected = synthetic_closes()
    for symbol in prices.symbols:
        np.testing.assert_allclose(prices.closes[symbol].to_numpy(), expected[symbol].to_numpy())


# --------------------------------------------------------------------------
# Hand-computable results
# --------------------------------------------------------------------------


def test_buy_and_hold_of_the_known_series_matches_the_hand_computed_return(historify, window):
    from portfolio.analytics import summary
    from portfolio.engine import run_backtest

    result = run_backtest(_load(["KNOWN"], window), {"KNOWN": 1}, initial_capital=100_000)

    # 503 session-to-session moves of 1.12 ** (1/252) each.
    expected_total = ANNUAL ** ((SESSIONS - 1) / 252.0) - 1.0
    assert result.total_return == pytest.approx(expected_total, rel=1e-12)
    assert result.equity.iloc[-1] == pytest.approx(100_000 * (1 + expected_total), rel=1e-12)
    assert result.cost_drag == 0.0
    assert result.turnover.empty and len(result.rebalance_dates) == 0

    metrics = summary(result.returns)
    # openstatz annualises over len(returns) / 252 years, which for this series
    # gives back the 12% it was built from.
    assert metrics["cagr"] == pytest.approx(ANNUAL - 1.0, abs=1e-12)
    assert metrics["max_drawdown"] == pytest.approx(0.0, abs=1e-12)
    assert metrics["worst_day"] > 0  # never a down day


def test_buy_and_hold_portfolio_return_is_the_weighted_sum_of_holding_returns(historify, window):
    """With no rebalancing, each sleeve just drifts: R = sum(w_i * r_i)."""
    from portfolio.engine import run_backtest

    prices = _load(["KNOWN", "RWALKA", "RWALKB"], window)
    weights = {"KNOWN": 50, "RWALKA": 30, "RWALKB": 20}  # percentages are fine
    result = run_backtest(prices, weights)

    first, last = prices.closes.iloc[0], prices.closes.iloc[-1]
    expected = sum((w / 100.0) * (last[s] / first[s] - 1.0) for s, w in weights.items())
    assert result.total_return == pytest.approx(expected, rel=1e-12)
    # Itemised contributions add back to the portfolio return.
    assert result.items["contribution_pct"].sum() == pytest.approx(expected, rel=1e-12)


def test_monthly_rebalanced_portfolio_metrics_are_finite_and_weights_normalise(historify, window):
    from portfolio.analytics import summary
    from portfolio.engine import Costs, run_backtest
    from portfolio.rebalance import RebalancePolicy

    prices = _load(["KNOWN", "RWALKA", "RWALKB"], window)
    result = run_backtest(
        prices,
        {"KNOWN": 2, "RWALKA": 4, "RWALKB": 4},
        policy=RebalancePolicy(rule="monthly"),
        costs=Costs(bps=10),
    )

    assert result.meta["target_weights"] == pytest.approx(
        {"KNOWN": 0.2, "RWALKA": 0.4, "RWALKB": 0.4}
    )
    np.testing.assert_allclose(result.weights.sum(axis=1).to_numpy(), 1.0, rtol=1e-12)
    # 24 month ends, less the purchase month's own first session.
    assert 22 <= len(result.rebalance_dates) <= 24
    assert (result.turnover > 0).all()
    assert result.cost_drag > 0, "10 bps on every rebalance must cost something"
    assert np.isfinite(result.equity.to_numpy()).all() and (result.equity > 0).all()

    metrics = summary(result.returns)
    for name in ("cagr", "volatility", "sharpe", "sortino", "max_drawdown", "calmar"):
        assert math.isfinite(metrics[name]), name
    assert metrics["volatility"] > 0
    # CAGR agrees with the equity curve: (1 + R) ** (252 / n_returns) - 1.
    n = len(result.returns)
    assert metrics["cagr"] == pytest.approx((1 + result.total_return) ** (252 / n) - 1, rel=1e-9)
    # The drawdown figure is checked against the equity curve in its own tests
    # below, including a portfolio that never ends a day above its start.


def _curve_drawdown(equity: pd.Series) -> float:
    return float((equity / equity.cummax()).min() - 1.0)


def test_max_drawdown_matches_the_equity_curve_when_the_portfolio_rises_first(historify, window):
    """A portfolio that goes above its start before falling: the metric is right."""
    from portfolio.analytics import summary
    from portfolio.engine import run_backtest

    result = run_backtest(_load(["RWALKA"], window), {"RWALKA": 1})
    assert result.equity.max() > result.equity.iloc[0]  # precondition of this case
    expected = _curve_drawdown(result.equity)
    assert expected < -0.05
    assert summary(result.returns)["max_drawdown"] == pytest.approx(expected, rel=1e-9)


def test_max_drawdown_matches_the_equity_curve_when_the_portfolio_only_falls(historify, window):
    """Once reported as 0.0: openstatz.max_drawdown re-compounded a wealth index
    whose maximum was below 1. The metric is now taken from the curve itself."""
    from portfolio.analytics import summary
    from portfolio.engine import run_backtest

    prices = _load(["KNOWN", "RWALKA", "RWALKB"], window)
    result = run_backtest(prices, {"KNOWN": 20, "RWALKA": 40, "RWALKB": 40})
    assert result.equity.iloc[1:].max() < result.equity.iloc[0]  # precondition
    expected = _curve_drawdown(result.equity)
    assert expected < -0.10
    assert summary(result.returns)["max_drawdown"] == pytest.approx(expected, rel=1e-9)


def test_the_service_runs_end_to_end_on_the_synthetic_history(historify, window):
    from services.portfolio_service import run_portfolio_backtest

    ok, payload, status = run_portfolio_backtest(
        [
            {"symbol": "KNOWN", "exchange": "NSE", "weight": 20},
            {"symbol": "RWALKA", "exchange": "NSE", "weight": 40},
            {"symbol": "RWALKB", "exchange": "NSE", "weight": 40},
        ],
        window[0],
        window[1],
        rebalance="quarterly",
        mc_simulations=50,
    )

    assert ok and status == 200, payload
    assert payload["meta"]["sessions"] == SESSIONS
    assert payload["meta"]["source"] == "db"
    assert sum(payload["meta"]["target_weights"].values()) == pytest.approx(1.0)
    for name in ("cagr", "volatility", "sharpe", "max_drawdown"):
        value = payload["metrics"][name]
        assert value is not None and math.isfinite(value), name
    assert len(payload["equity"]) == SESSIONS


# --------------------------------------------------------------------------
# Failing cleanly
# --------------------------------------------------------------------------


def test_a_window_with_no_data_fails_with_missing_history(historify):
    from portfolio.data import MissingHistory, load_prices

    with pytest.raises(MissingHistory):
        load_prices(["KNOWN"], "NSE", "2010-01-01", "2010-12-31", cache=False)


def test_a_single_session_cannot_be_backtested(historify):
    from portfolio.data import MissingHistory, load_prices
    from services.portfolio_service import run_portfolio_backtest

    with pytest.raises(MissingHistory, match="only 1 session"):
        load_prices(["ONEDAY"], "NSE", "2023-01-01", "2023-01-31", cache=False)

    ok, payload, status = run_portfolio_backtest(
        [{"symbol": "ONEDAY", "exchange": "NSE", "weight": 1}], "2023-01-01", "2023-01-31"
    )
    assert not ok and status == 422
    assert "session" in payload["message"]


def test_an_unknown_symbol_fails_and_is_not_silently_dropped(historify, window):
    from portfolio.data import MissingHistory
    from services.portfolio_service import run_portfolio_backtest

    with pytest.raises(MissingHistory, match="NOSUCHSYM"):
        _load(["KNOWN", "NOSUCHSYM"], window)

    ok, payload, status = run_portfolio_backtest(
        [
            {"symbol": "KNOWN", "exchange": "NSE", "weight": 50},
            {"symbol": "NOSUCHSYM", "exchange": "NSE", "weight": 50},
        ],
        *window,
    )
    assert not ok and status == 422
    assert "NOSUCHSYM" in payload["message"]


def test_zero_or_negative_weights_are_refused(historify, window):
    from portfolio.engine import run_backtest
    from services.portfolio_service import run_portfolio_backtest

    prices = _load(["KNOWN", "RWALKA"], window)
    with pytest.raises(ValueError, match="sum to zero"):
        run_backtest(prices, {"KNOWN": 0, "RWALKA": 0})
    with pytest.raises(ValueError, match="negative"):
        run_backtest(prices, {"KNOWN": 1, "RWALKA": -1})
    with pytest.raises(ValueError, match="no weight given"):
        run_backtest(prices, {"KNOWN": 1})

    ok, payload, status = run_portfolio_backtest(
        [
            {"symbol": "KNOWN", "exchange": "NSE", "weight": 0},
            {"symbol": "RWALKA", "exchange": "NSE", "weight": 0},
        ],
        *window,
    )
    assert not ok and status == 400
    assert "sum to zero" in payload["message"]


def test_no_symbols_and_unsupported_exchanges_are_refused(historify, window):
    from portfolio.data import DataError, UnsupportedExchange, load_prices
    from services.portfolio_service import run_portfolio_backtest

    with pytest.raises(DataError, match="no symbols"):
        load_prices([], "NSE", *window)
    with pytest.raises(UnsupportedExchange):
        load_prices(["KNOWN"], "NFO", *window)

    ok, payload, status = run_portfolio_backtest([], *window)
    assert not ok and status == 400


# --------------------------------------------------------------------------
# SIP
# --------------------------------------------------------------------------


def test_sip_on_a_step_series_matches_the_hand_computed_result():
    """1000 a month in 2024: six buys at 100 (60 units), six at 200 (30 units).

    Invested 12,000; 90 units worth 200 each at the end, so 18,000. Average
    cost is 12,000 / 90 = 133.33 against an average price of 150: the
    rupee-cost-averaging effect, by hand.
    """
    from sip.engine import run_sip

    result = run_sip(step_series(), "STEPUP", "NSE", date(2024, 1, 1), date(2024, 12, 31), 1000.0)

    assert result.installment_count == 12
    assert result.total_invested == pytest.approx(12_000.0)
    assert result.total_units == 90
    assert result.cash == pytest.approx(0.0)
    assert result.charges == 0.0
    assert result.final_value == pytest.approx(18_000.0)
    assert result.average_cost == pytest.approx(12_000.0 / 90)
    assert result.average_price == pytest.approx(150.0)
    assert result.cash_flows[-1] == (date(2024, 12, 31), pytest.approx(18_000.0))


def test_sip_service_runs_on_the_synthetic_history(historify):
    """Through the service with the default Indian delivery charges."""
    from services.sip_service import run_sip_backtest

    ok, payload, status = run_sip_backtest(
        "STEPUP", "NSE", "2024-01-01", "2024-12-31", 1000.0, include_grids=False
    )

    assert ok and status == 200, payload
    head = payload["headline"]
    assert head["installments"] == 12
    assert head["invested"] == pytest.approx(12_000.0)
    assert payload["charges"]["total"] > 0
    # Charges can only cost units, never add them.
    assert head["units"] <= 90
    assert head["final_value"] == pytest.approx(head["units"] * 200.0 + head["cash"], abs=0.01)
    assert head["xirr"] is not None and head["xirr"] > 0


def test_sip_service_with_the_flat_bps_cost_model(historify):
    from services.sip_service import run_sip_backtest

    ok, payload, status = run_sip_backtest(
        "STEPUP",
        "NSE",
        "2024-01-01",
        "2024-12-31",
        1000.0,
        cost_model="flat_bps",
        cost_bps=10.0,
        include_grids=False,
    )
    assert ok and status == 200, payload
    assert payload["charges"]["total"] > 0
    # 10 bps on each installment's traded value, nothing else.
    breakdown = payload["charges"]["breakdown"]
    assert breakdown["flat_bps"] == pytest.approx(payload["charges"]["total"], abs=0.02)
    assert breakdown["slippage"] == 0


def _sip_rest_client(monkeypatch):
    """The real /sip/backtest resource on a bare Flask app, key check stubbed."""
    import importlib.util
    from pathlib import Path

    from flask import Flask
    from flask_restx import Api

    from limiter import limiter

    path = Path(__file__).parents[1] / "restx_api" / "sip.py"
    spec = importlib.util.spec_from_file_location("sip_api_functional", path)
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    monkeypatch.setattr(module, "verify_api_key", lambda _k: "user")
    monkeypatch.setattr(limiter, "enabled", False)

    app = Flask(__name__)
    app.config.update(TESTING=True, PROPAGATE_EXCEPTIONS=False)
    Api(app).add_namespace(module.api, path="/sip")
    return app.test_client()


def test_sip_rest_endpoint_with_flat_bps_costs_less_than_zero_cost(historify, monkeypatch):
    """The REST layer once answered cost_model='flat_bps' with a 500."""
    client = _sip_rest_client(monkeypatch)
    body = {
        "apikey": "key", "symbol": "STEPUP", "exchange": "NSE",
        "start_date": "2024-01-01", "end_date": "2024-12-31",
        "amount": 1000, "source": "db", "include_grids": False,
        "cost_model": "flat_bps",
    }

    free = client.post("/sip/backtest", json={**body, "cost_bps": 0.0})
    charged = client.post("/sip/backtest", json={**body, "cost_bps": 50.0})

    assert free.status_code == 200, free.get_json()
    assert charged.status_code == 200, charged.get_json()
    free_head = free.get_json()["headline"]
    charged_head = charged.get_json()["headline"]
    assert free.get_json()["charges"]["total"] == 0
    assert charged.get_json()["charges"]["total"] > 0
    assert charged_head["final_value"] < free_head["final_value"]


def test_sip_with_no_sessions_in_the_window_fails_cleanly():
    from sip.engine import SipError, run_sip

    with pytest.raises(SipError):
        run_sip(step_series(), "STEPUP", "NSE", date(2030, 1, 1), date(2030, 12, 31), 1000.0)
    with pytest.raises(SipError):
        run_sip(pd.Series(dtype=float), "STEPUP", "NSE", date(2024, 1, 1), date(2024, 12, 31), 1)
