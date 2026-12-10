"""Demo's made-up prices: deterministic, inside sessions only, and self-consistent.

Pure tests: the market calendar is a stub (weekdays 09:15 to 15:30 IST, with
Friday 25 December 2026 a holiday) and the clock is frozen through
``market._now``. Nothing reads a database or the network.

The golden values below were computed once from the implementation (with this
stub calendar) and pinned as literals, so a change to the price formula, the
seed or the rounding fails here instead of silently moving every Demo chart.
"""

import os
import time
from datetime import UTC, date, datetime, timedelta
from typing import Any
from zoneinfo import ZoneInfo

import pytest

from broker.demo.api import market
from broker.demo.api.data import BrokerData, DemoDataError
from broker.demo.mapping.instruments import INSTRUMENTS, DemoInstrument, instrument

IST = ZoneInfo("Asia/Kolkata")
HOLIDAY = date(2026, 12, 25)

#: Wednesday 9 December 2026, 11:07:30 IST: inside the session.
NOW = datetime(2026, 12, 9, 11, 7, 30, tzinfo=IST)


def _listed(symbol: str, exchange: str) -> DemoInstrument:
    found = instrument(symbol, exchange)
    assert found is not None, (symbol, exchange)
    return found


RELIANCE = _listed("RELIANCE", "NSE")
NIFTY = _listed("NIFTY", "NSE_INDEX")

INTRADAY = {"1m": 1, "3m": 3, "5m": 5, "10m": 10, "15m": 15, "30m": 30, "1h": 60}


def _ist(day, hour, minute, second=0):
    return datetime(day.year, day.month, day.day, hour, minute, second, tzinfo=IST)


def _epoch(day, hour, minute):
    return int(_ist(day, hour, minute).timestamp())


@pytest.fixture(autouse=True)
def calendar(monkeypatch):
    """The stub calendar, with a fresh session cache; records who asked for which exchange."""
    asked = []

    def window(day, exchange):
        asked.append((day, exchange))
        if day.weekday() >= 5 or day == HOLIDAY:
            return None
        return {
            "start_ms": _epoch(day, 9, 15) * 1000,
            "end_ms": _epoch(day, 15, 30) * 1000,
            "is_special": False,
        }

    monkeypatch.setattr(market, "get_effective_session_window", window)
    market._sessions.clear()
    yield asked
    market._sessions.clear()


@pytest.fixture
def frozen(monkeypatch):
    """Freeze Demo's clock; returns a setter for moving it."""

    def at(moment):
        monkeypatch.setattr(market, "_now", lambda: moment)
        return moment

    at(NOW)
    return at


def _rows(frame):
    return frame.to_dict("records")


# --------------------------------------------------------------------------
# Golden values
# --------------------------------------------------------------------------


def test_the_seed_is_stable_across_processes():
    # sha256, never hash(): these literals hold in every process.
    assert market._seed("RELIANCE", "NSE") == 8894098075712504843
    assert market._seed("NIFTY", "NSE_INDEX") == 3933919891533074992
    assert market._seed("RELIANCE", "NSE") != market._seed("RELIANCE", "BSE")


def test_golden_reliance_quote():
    assert market.quote(RELIANCE, NOW) == {
        "ask": 1421.8,
        "bid": 1421.7,
        "ask_qty": 664,
        "bid_qty": 860,
        "high": 1423.5,
        "low": 1415.6,
        "ltp": 1421.75,
        "open": 1423.2,
        "prev_close": 1383.1,
        "volume": 1657925,
        "oi": 0,
    }


def test_golden_nifty_quote_has_no_volume_or_sizes():
    assert market.quote(NIFTY, NOW) == {
        "ask": 25816.3,
        "bid": 25816.2,
        "ask_qty": 0,
        "bid_qty": 0,
        "high": 25895.6,
        "low": 25803.95,
        "ltp": 25816.25,
        "open": 25859.2,
        "prev_close": 25649.6,
        "volume": 0,
        "oi": 0,
    }


def test_golden_reliance_minute_bars():
    bars = _rows(market.history(RELIANCE, "1m", date(2026, 12, 9), date(2026, 12, 9), NOW))

    assert len(bars) == 113
    assert bars[:3] == [
        {"timestamp": 1796787900, "open": 1423.2, "high": 1423.5, "low": 1422.2,
         "close": 1422.55, "volume": 15534, "oi": 0},
        {"timestamp": 1796787960, "open": 1422.55, "high": 1422.65, "low": 1421.2,
         "close": 1421.55, "volume": 11507, "oi": 0},
        {"timestamp": 1796788020, "open": 1421.55, "high": 1421.9, "low": 1420.4,
         "close": 1420.5, "volume": 9628, "oi": 0},
    ]  # fmt: skip
    # The bar still forming (11:07) closes at the price now.
    assert bars[-1] == {
        "timestamp": 1796794620,
        "open": 1421.85,
        "high": 1422.0,
        "low": 1421.65,
        "close": 1421.75,
        "volume": 11401,
        "oi": 0,
    }


def test_golden_reliance_daily_and_hourly_bars():
    daily = _rows(market.history(RELIANCE, "D", date(2026, 12, 7), date(2026, 12, 9), NOW))
    hourly = _rows(market.history(RELIANCE, "1h", date(2026, 12, 8), date(2026, 12, 8), NOW))

    assert daily == [
        {"timestamp": 1796601600, "open": 1398.7, "high": 1404.4, "low": 1390.8,
         "close": 1391.25, "volume": 5248154, "oi": 0},
        {"timestamp": 1796688000, "open": 1381.6, "high": 1389.95, "low": 1378.45,
         "close": 1383.1, "volume": 5382567, "oi": 0},
        {"timestamp": 1796774400, "open": 1423.2, "high": 1423.5, "low": 1415.6,
         "close": 1421.75, "volume": 1657925, "oi": 0},
    ]  # fmt: skip
    assert [b["timestamp"] for b in hourly] == [
        1796701500, 1796705100, 1796708700, 1796712300, 1796715900, 1796719500, 1796723100,
    ]  # fmt: skip
    assert [b["close"] for b in hourly] == [
        1382.65, 1382.15, 1384.15, 1384.75, 1389.6, 1385.45, 1383.1,
    ]  # fmt: skip
    assert hourly[-1]["volume"] == 232298


# --------------------------------------------------------------------------
# Shape of the series
# --------------------------------------------------------------------------


def test_every_instrument_stays_near_its_base_on_the_tick_over_a_year():
    end = datetime(2027, 1, 1, 9, 0, tzinfo=IST)
    for inst in INSTRUMENTS:
        daily = market.history(inst, "D", date(2026, 1, 1), date(2026, 12, 31), end)

        # 2026 weekdays less the stub's one holiday.
        assert len(daily) == 260, inst.symbol
        lows = daily["low"].min() / inst.base_price
        highs = daily["high"].max() / inst.base_price
        assert 0.85 <= lows and highs <= 1.15, (inst.symbol, lows, highs)
        # It moves: a flat series is no market.
        assert highs - lows > 0.02, inst.symbol
        for column in ("open", "high", "low", "close"):
            ticks = daily[column] / 0.05
            assert ((ticks - ticks.round()).abs() < 1e-6).all(), (inst.symbol, column)


def test_every_bar_is_well_formed():
    for inst in (RELIANCE, NIFTY, _listed("POWERGRID", "NSE")):
        for interval in ("1m", "5m", "1h", "D"):
            frame = market.history(inst, interval, date(2026, 12, 1), date(2026, 12, 9), NOW)
            assert list(frame.columns) == [
                "timestamp",
                "open",
                "high",
                "low",
                "close",
                "volume",
                "oi",
            ]
            assert len(frame) > 0
            assert frame["timestamp"].is_monotonic_increasing
            assert frame["timestamp"].is_unique
            assert (frame["high"] >= frame[["open", "close"]].max(axis=1)).all()
            assert (frame["low"] <= frame[["open", "close"]].min(axis=1)).all()
            assert (frame["low"] > 0).all()
            assert (frame["oi"] == 0).all()
            if inst.exchange == "NSE_INDEX":
                assert (frame["volume"] == 0).all()
            else:
                assert (frame["volume"] > 0).all()


# --------------------------------------------------------------------------
# Sessions
# --------------------------------------------------------------------------


def test_no_bar_outside_a_session_weekend_or_holiday():
    after = datetime(2026, 12, 31, 18, 0, tzinfo=IST)
    frame = market.history(RELIANCE, "1m", date(2026, 12, 7), date(2026, 12, 29), after)

    days: dict[date, int] = {}
    for stamp in frame["timestamp"]:
        moment = datetime.fromtimestamp(int(stamp), IST)
        assert (9, 15) <= (moment.hour, moment.minute) <= (15, 29), moment
        days[moment.date()] = days.get(moment.date(), 0) + 1

    weekdays = [
        date(2026, 12, 7) + timedelta(days=n)
        for n in range(23)
        if (date(2026, 12, 7) + timedelta(days=n)).weekday() < 5
    ]
    expected_days = [d for d in weekdays if d != HOLIDAY]
    assert sorted(days) == expected_days
    assert set(days.values()) == {375}


def test_the_calendar_is_asked_about_nse_for_an_index(calendar):
    market.history(NIFTY, "D", date(2026, 12, 7), date(2026, 12, 9), NOW)

    assert calendar
    assert {exchange for _, exchange in calendar} == {"NSE"}


def test_a_session_is_read_from_the_calendar_once(calendar):
    market.history(RELIANCE, "D", date(2026, 12, 7), date(2026, 12, 9), NOW)
    market.history(NIFTY, "5m", date(2026, 12, 7), date(2026, 12, 9), NOW)
    market.quote(RELIANCE, NOW)

    assert len(calendar) > 0
    assert len(calendar) == len(set(calendar))


def test_bars_stop_at_now():
    early = _ist(date(2026, 12, 9), 9, 15, 10)

    one = _rows(market.history(RELIANCE, "1m", date(2026, 12, 9), date(2026, 12, 9), early))
    before_open = market.history(
        RELIANCE, "1m", date(2026, 12, 9), date(2026, 12, 9), _ist(date(2026, 12, 9), 9, 14, 59)
    )

    assert [b["timestamp"] for b in one] == [_epoch(date(2026, 12, 9), 9, 15)]
    assert len(before_open) == 0


def test_a_future_range_has_no_bars():
    frame = market.history(RELIANCE, "D", date(2026, 12, 10), date(2026, 12, 18), NOW)

    assert len(frame) == 0
    assert list(frame.columns) == ["timestamp", "open", "high", "low", "close", "volume", "oi"]


# --------------------------------------------------------------------------
# Intervals
# --------------------------------------------------------------------------


@pytest.mark.parametrize("interval", ["3m", "5m", "10m", "15m", "30m", "1h"])
def test_every_interval_aggregates_the_minute_bars_from_0915(interval):
    day = date(2026, 12, 8)
    after = datetime(2026, 12, 8, 20, 0, tzinfo=IST)
    minutes = _rows(market.history(RELIANCE, "1m", day, day, after))
    bars = _rows(market.history(RELIANCE, interval, day, day, after))
    size = INTRADAY[interval]
    open_epoch = _epoch(day, 9, 15)

    groups: dict[int, list[dict[str, Any]]] = {}
    for bar in minutes:
        groups.setdefault((bar["timestamp"] - open_epoch) // (size * 60), []).append(bar)
    expected = [
        {
            "timestamp": open_epoch + index * size * 60,
            "open": group[0]["open"],
            "high": max(b["high"] for b in group),
            "low": min(b["low"] for b in group),
            "close": group[-1]["close"],
            "volume": sum(b["volume"] for b in group),
            "oi": 0,
        }
        for index, group in sorted(groups.items())
    ]

    assert bars == expected
    assert bars[0]["timestamp"] == open_epoch
    assert len(bars) == -(-375 // size)


def test_the_hourly_bars_start_at_0915_not_on_the_hour():
    day = date(2026, 12, 8)
    bars = _rows(market.history(RELIANCE, "1h", day, day, NOW))

    starts = [datetime.fromtimestamp(b["timestamp"], IST).strftime("%H:%M") for b in bars]
    assert starts == ["09:15", "10:15", "11:15", "12:15", "13:15", "14:15", "15:15"]


def test_a_daily_bar_is_one_per_session_stamped_at_its_dates_midnight():
    # The platform's daily convention (Zerodha's): the IST date at 00:00, as UTC.
    daily = _rows(market.history(RELIANCE, "D", date(2026, 12, 7), date(2026, 12, 13), NOW))
    minutes = _rows(market.history(RELIANCE, "1m", date(2026, 12, 8), date(2026, 12, 8), NOW))

    assert [b["timestamp"] for b in daily] == [
        int(datetime(2026, 12, 7, tzinfo=UTC).timestamp()),
        int(datetime(2026, 12, 8, tzinfo=UTC).timestamp()),
        int(datetime(2026, 12, 9, tzinfo=UTC).timestamp()),
    ]
    monday = daily[1]
    assert monday["open"] == minutes[0]["open"]
    assert monday["close"] == minutes[-1]["close"]
    assert monday["high"] == max(b["high"] for b in minutes)
    assert monday["low"] == min(b["low"] for b in minutes)
    assert monday["volume"] == sum(b["volume"] for b in minutes)


def test_the_result_does_not_depend_on_the_hosts_timezone():
    expected = (
        _rows(market.history(RELIANCE, "D", date(2026, 12, 7), date(2026, 12, 9), NOW)),
        _rows(market.history(RELIANCE, "15m", date(2026, 12, 9), date(2026, 12, 9), NOW)),
        market.quote(RELIANCE, NOW),
    )
    previous = os.environ.get("TZ")
    try:
        for zone in ("America/New_York", "Pacific/Kiritimati", "UTC"):
            os.environ["TZ"] = zone
            time.tzset()
            market._sessions.clear()
            got = (
                _rows(market.history(RELIANCE, "D", date(2026, 12, 7), date(2026, 12, 9), NOW)),
                _rows(market.history(RELIANCE, "15m", date(2026, 12, 9), date(2026, 12, 9), NOW)),
                market.quote(RELIANCE, NOW.astimezone(ZoneInfo(zone))),
            )
            assert got == expected, zone
    finally:
        if previous is None:
            os.environ.pop("TZ", None)
        else:
            os.environ["TZ"] = previous
        time.tzset()


# --------------------------------------------------------------------------
# Quotes and depth
# --------------------------------------------------------------------------


def test_the_quote_agrees_with_the_history():
    today = _rows(market.history(RELIANCE, "1m", date(2026, 12, 9), date(2026, 12, 9), NOW))
    yesterday = _rows(market.history(RELIANCE, "D", date(2026, 12, 8), date(2026, 12, 8), NOW))
    q = market.quote(RELIANCE, NOW)

    assert q["ltp"] == today[-1]["close"]
    assert q["open"] == today[0]["open"]
    assert q["high"] == max(b["high"] for b in today)
    assert q["low"] == min(b["low"] for b in today)
    assert q["volume"] == sum(b["volume"] for b in today)
    assert q["prev_close"] == yesterday[0]["close"]
    assert (q["bid"], q["ask"]) == (round(q["ltp"] - 0.05, 2), round(q["ltp"] + 0.05, 2))


def test_the_ltp_moves_within_the_minute():
    start = market.quote(RELIANCE, _ist(date(2026, 12, 9), 11, 7, 0))["ltp"]
    later = market.quote(RELIANCE, _ist(date(2026, 12, 9), 11, 8, 0))["ltp"]
    middle = market.quote(RELIANCE, _ist(date(2026, 12, 9), 11, 7, 30))["ltp"]

    assert min(start, later) - 0.05 <= middle <= max(start, later) + 0.05


@pytest.mark.parametrize(
    ("moment", "close_of"),
    [
        (datetime(2026, 12, 9, 18, 0, tzinfo=IST), date(2026, 12, 9)),  # evening
        (datetime(2026, 12, 10, 8, 0, tzinfo=IST), date(2026, 12, 9)),  # before the open
        (datetime(2026, 12, 12, 12, 0, tzinfo=IST), date(2026, 12, 11)),  # Saturday
        (datetime(2026, 12, 14, 9, 0, tzinfo=IST), date(2026, 12, 11)),  # Monday pre-open
        (datetime(2026, 12, 25, 12, 0, tzinfo=IST), date(2026, 12, 24)),  # holiday
    ],
)
def test_outside_a_session_the_quote_holds_the_last_close(moment, close_of):
    settled = datetime(2026, 12, 31, 18, 0, tzinfo=IST)
    last = _rows(market.history(RELIANCE, "D", close_of, close_of, settled))[0]

    q = market.quote(RELIANCE, moment)
    later = market.quote(RELIANCE, moment + timedelta(minutes=7))

    assert q["ltp"] == last["close"]
    assert later["ltp"] == q["ltp"]
    assert q["open"] == last["open"] and q["high"] == last["high"] and q["low"] == last["low"]
    assert q["volume"] == last["volume"]


def test_prev_close_skips_the_weekend_and_the_holiday():
    settled = datetime(2026, 12, 31, 18, 0, tzinfo=IST)
    thursday = _rows(market.history(RELIANCE, "D", date(2026, 12, 24), date(2026, 12, 24), settled))

    monday = market.quote(RELIANCE, datetime(2026, 12, 28, 10, 0, tzinfo=IST))

    assert monday["prev_close"] == thursday[0]["close"]


def test_the_best_depth_is_the_quote():
    d: Any = market.depth(RELIANCE, NOW)
    q = market.quote(RELIANCE, NOW)

    assert [level["price"] for level in d["bids"]] == [1421.7, 1421.65, 1421.6, 1421.55, 1421.5]
    assert [level["price"] for level in d["asks"]] == [1421.8, 1421.85, 1421.9, 1421.95, 1422.0]
    assert d["bids"][0]["price"] == q["bid"]
    assert d["asks"][0]["price"] == q["ask"]
    assert all(level["quantity"] > 0 for level in d["bids"] + d["asks"])
    assert d["totalbuyqty"] == sum(level["quantity"] for level in d["bids"])
    assert d["totalsellqty"] == sum(level["quantity"] for level in d["asks"])
    assert (d["ltp"], d["open"], d["high"], d["low"]) == (q["ltp"], q["open"], q["high"], q["low"])
    assert (d["prev_close"], d["volume"], d["oi"]) == (q["prev_close"], q["volume"], 0)


def test_index_depth_has_prices_and_no_sizes():
    d: Any = market.depth(NIFTY, NOW)

    assert [level["price"] for level in d["bids"]] == [
        25816.2,
        25816.15,
        25816.1,
        25816.05,
        25816.0,
    ]
    assert all(level["quantity"] == 0 for level in d["bids"] + d["asks"])
    assert d["ltq"] == 0


# --------------------------------------------------------------------------
# BrokerData: the plugin's shapes, and plain refusals
# --------------------------------------------------------------------------


def test_broker_data_answers_with_the_frozen_clock(frozen):
    data = BrokerData("demo:token")

    assert data.get_quotes("RELIANCE", "NSE") == market.quote(RELIANCE, NOW)
    assert data.get_depth("RELIANCE", "NSE") == market.depth(RELIANCE, NOW)
    assert data.get_multiquotes(
        [{"symbol": "RELIANCE", "exchange": "NSE"}, {"symbol": "NIFTY", "exchange": "NSE_INDEX"}]
    ) == [
        {"symbol": "RELIANCE", "exchange": "NSE", "data": market.quote(RELIANCE, NOW)},
        {"symbol": "NIFTY", "exchange": "NSE_INDEX", "data": market.quote(NIFTY, NOW)},
    ]
    assert set(data.timeframe_map) == {"1m", "3m", "5m", "10m", "15m", "30m", "1h", "D"}


def test_an_end_date_of_today_includes_today(frozen):
    frame = BrokerData("t").get_history("RELIANCE", "NSE", "1m", "2026-12-09", "2026-12-09")

    assert len(frame) == 113
    assert int(frame["timestamp"].iloc[-1]) == 1796794620


@pytest.mark.parametrize(
    ("symbol", "exchange"),
    [("ZZZNOTLISTED", "NSE"), ("RELIANCE", "BSE"), ("NIFTY", "NSE"), ("RELIANCE", "NFO")],
)
def test_an_unknown_instrument_is_refused_in_plain_words(frozen, symbol, exchange):
    data = BrokerData("t")

    for call in (
        lambda: data.get_quotes(symbol, exchange),
        lambda: data.get_depth(symbol, exchange),
        lambda: data.get_history(symbol, exchange, "D", "2026-12-01", "2026-12-09"),
        lambda: data.get_multiquotes(
            [{"symbol": "RELIANCE", "exchange": "NSE"}, {"symbol": symbol, "exchange": exchange}]
        ),
    ):
        with pytest.raises(DemoDataError) as refused:
            call()
        assert f"Demo does not list {symbol} on {exchange}" in str(refused.value)


@pytest.mark.parametrize("interval", ["2m", "W", "M", "1d", "", "60m"])
def test_an_unknown_interval_is_refused(frozen, interval):
    with pytest.raises(DemoDataError) as refused:
        BrokerData("t").get_history("RELIANCE", "NSE", interval, "2026-12-01", "2026-12-09")

    assert f"Demo has no {interval} candles" in str(refused.value)


def test_an_unknown_interval_is_refused_by_the_series_too():
    with pytest.raises(ValueError):
        market.history(RELIANCE, "2m", date(2026, 12, 1), date(2026, 12, 9), NOW)


@pytest.mark.parametrize(
    ("start", "end"), [("not-a-date", "2026-12-09"), ("2026-12-09", "2026-12-01")]
)
def test_bad_dates_are_refused(frozen, start, end):
    with pytest.raises(DemoDataError):
        BrokerData("t").get_history("RELIANCE", "NSE", "D", start, end)
