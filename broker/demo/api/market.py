"""Demo's made-up prices: deterministic, no network, no clock except `_now`.

Every price is a pure function of the instrument and the epoch minute, so a
quote, a history bar and a depth ladder asked for the same moment agree, and a
restart changes nothing. The series is value noise: five octaves of smoothed
random lattice values (spacings from a week down to five minutes) summed in
log space around the instrument's base price, so it stays near the base over a
year and still looks like a market at every interval.

Bars exist only inside the exchange's sessions (the market calendar decides:
weekends and holidays have none) and stop at "now". Outside a session the
price holds still at the last session close.
"""

import hashlib
from dataclasses import dataclass
from datetime import UTC, date, datetime, timedelta
from zoneinfo import ZoneInfo

import numpy as np
import pandas as pd

from broker.demo.mapping.instruments import TICK_SIZE, DemoInstrument
from database.market_calendar_db import get_effective_session_window
from utils.logging import get_logger
from utils.thread_safe_cache import LockedTTLCache

logger = get_logger(__name__)

IST = ZoneInfo("Asia/Kolkata")

#: Interval name to minutes per bar. "D" is one bar per session.
INTERVAL_MINUTES: dict[str, int] = {
    "1m": 1,
    "3m": 3,
    "5m": 5,
    "10m": 10,
    "15m": 15,
    "30m": 30,
    "1h": 60,
    "D": 0,
}

COLUMNS = ["timestamp", "open", "high", "low", "close", "volume", "oi"]

#: (spacing in minutes, amplitude as a fraction of the price) per octave.
_OCTAVES: tuple[tuple[int, float], ...] = (
    (7 * 1440, 0.05),
    (1440, 0.02),
    (240, 0.008),
    (30, 0.003),
    (5, 0.0012),
)

# Random stream ids that do not collide with the octave numbers 0 to 4.
_STREAM_HIGH = 10
_STREAM_LOW = 11
_STREAM_VOLUME = 12
_STREAM_LAST_QTY = 13
_STREAM_BID_QTY = 20
_STREAM_ASK_QTY = 40

_WIGGLE = 0.0004
_MASK = (1 << 64) - 1
_GOLDEN = 0x9E3779B97F4A7C15
_LOOKBACK_DAYS = 15
_DEPTH_LEVELS = 5

#: (day, exchange) to the session window, or None when the exchange is closed.
_sessions = LockedTTLCache(maxsize=1024, ttl=3600)


@dataclass(frozen=True)
class _Window:
    """A trading session as epoch minutes; the close minute is exclusive."""

    open_minute: int
    close_minute: int


def _now() -> datetime:
    """The current time in IST. Tests patch this to freeze the clock."""
    return datetime.now(IST)


def _seed(symbol: str, exchange: str) -> int:
    # Never hash(): it is salted per process and would change every restart.
    digest = hashlib.sha256(f"demo:{exchange}:{symbol}".encode()).digest()
    return int.from_bytes(digest[:8], "big")


def _unit(seed: int, stream: int, k: np.ndarray) -> np.ndarray:
    """splitmix64 of (seed, stream, k) as floats in [-1, 1)."""
    offset = np.uint64((seed + (stream + 1) * _GOLDEN) & _MASK)
    with np.errstate(over="ignore"):
        z = k.astype(np.uint64) + offset
        z = z + np.uint64(_GOLDEN)
        z = (z ^ (z >> np.uint64(30))) * np.uint64(0xBF58476D1CE4E5B9)
        z = (z ^ (z >> np.uint64(27))) * np.uint64(0x94D049BB133111EB)
        z = z ^ (z >> np.uint64(31))
    return (z >> np.uint64(11)).astype(np.float64) / float(1 << 53) * 2.0 - 1.0


def _unit01(inst: DemoInstrument, stream: int, k: np.ndarray) -> np.ndarray:
    return (_unit(_seed(inst.symbol, inst.exchange), stream, k) + 1.0) / 2.0


def _round_tick(x: np.ndarray) -> np.ndarray:
    return np.round(np.round(x / TICK_SIZE) * TICK_SIZE, 2)


def _price(inst: DemoInstrument, minutes: np.ndarray) -> np.ndarray:
    """The price at the start of each epoch minute."""
    seed = _seed(inst.symbol, inst.exchange)
    total = np.zeros(minutes.shape, dtype=np.float64)
    for octave, (spacing, amplitude) in enumerate(_OCTAVES):
        k = minutes // spacing
        f = (minutes - k * spacing) / spacing
        smooth = f * f * (3.0 - 2.0 * f)
        a = _unit(seed, octave, k)
        b = _unit(seed, octave, k + 1)
        total += amplitude * (a + (b - a) * smooth)
    return _round_tick(inst.base_price * np.exp(total))


def _session(day: date, exchange: str) -> _Window | None:
    """The exchange's session on a day, or None when it is closed."""
    calendar_exchange = "NSE" if exchange == "NSE_INDEX" else exchange

    def load() -> _Window | None:
        window = get_effective_session_window(day, calendar_exchange)
        if window is None:
            return None
        return _Window(
            open_minute=int(window["start_ms"]) // 60_000,
            close_minute=int(window["end_ms"]) // 60_000,
        )

    return _sessions.get_or_load((day, calendar_exchange), load)


def _day_bars(inst: DemoInstrument, window: _Window, now: datetime) -> dict[str, np.ndarray] | None:
    """One session's 1-minute bars up to now, or None when it has not started."""
    now_ts = now.timestamp()
    now_minute = int(now_ts // 60)
    last = min(window.close_minute, now_minute + 1)
    if last <= window.open_minute:
        return None
    minutes = np.arange(window.open_minute, last, dtype=np.int64)
    prices = _price(inst, np.arange(window.open_minute, last + 1, dtype=np.int64))
    open_ = prices[:-1]
    close = prices[1:].copy()
    if now_minute < window.close_minute:
        # The bar still forming closes at the price now, between its two lattice points.
        seconds = now_ts - now_minute * 60
        close[-1] = _round_tick(np.array([open_[-1] + (close[-1] - open_[-1]) * seconds / 60.0]))[0]
    wiggle = inst.base_price * _WIGGLE
    high = _round_tick(np.maximum(open_, close) + wiggle * _unit01(inst, _STREAM_HIGH, minutes))
    low = _round_tick(np.minimum(open_, close) - wiggle * _unit01(inst, _STREAM_LOW, minutes))
    if inst.volume_base:
        volume = (inst.volume_base * (0.5 + _unit01(inst, _STREAM_VOLUME, minutes))).astype(
            np.int64
        )
    else:
        volume = np.zeros(minutes.shape, dtype=np.int64)
    return {
        "minute": minutes,
        "open": open_,
        "high": high,
        "low": low,
        "close": close,
        "volume": volume,
    }


def _aggregate(bars: dict[str, np.ndarray], per_bar: int) -> dict[str, np.ndarray]:
    """Group a session's 1-minute bars into bars of `per_bar` minutes from the open."""
    count = len(bars["minute"])
    starts = np.arange(0, count, per_bar)
    ends = np.minimum(starts + per_bar, count) - 1
    return {
        "timestamp": bars["minute"][starts] * 60,
        "open": bars["open"][starts],
        "high": np.maximum.reduceat(bars["high"], starts),
        "low": np.minimum.reduceat(bars["low"], starts),
        "close": bars["close"][ends],
        "volume": np.add.reduceat(bars["volume"], starts),
    }


def _ist_day(now: datetime) -> date:
    return now.astimezone(IST).date()


def history(
    inst: DemoInstrument, interval: str, from_date: date, to_date: date, now: datetime
) -> pd.DataFrame:
    """Candles between two dates, inclusive, up to now.

    Args:
        inst: The instrument.
        interval: A key of INTERVAL_MINUTES.
        from_date: First IST date.
        to_date: Last IST date.
        now: The current time, which no bar passes.

    Returns:
        pd.DataFrame: COLUMNS, epoch seconds, sorted. Intraday bars are
        stamped at their true start and anchored at the session open; a daily
        bar is stamped at its date's UTC midnight.

    Raises:
        ValueError: For an unknown interval or an end before the start.
    """
    if interval not in INTERVAL_MINUTES:
        raise ValueError(
            f"Demo has no {interval} candles. Choose one of: {', '.join(INTERVAL_MINUTES)}."
        )
    if to_date < from_date:
        raise ValueError("The end date is before the start date.")
    per_bar = INTERVAL_MINUTES[interval]
    parts: list[pd.DataFrame] = []
    day = from_date
    while day <= to_date:
        window = _session(day, inst.exchange)
        bars = _day_bars(inst, window, now) if window is not None else None
        if bars is not None:
            if per_bar:
                agg = _aggregate(bars, per_bar)
            else:
                agg = _aggregate(bars, len(bars["minute"]))
                midnight = datetime(day.year, day.month, day.day, tzinfo=UTC)
                agg["timestamp"] = np.array([int(midnight.timestamp())], dtype=np.int64)
            frame = pd.DataFrame(agg)
            frame["oi"] = 0
            parts.append(frame[COLUMNS])
        day += timedelta(days=1)
    if not parts:
        return pd.DataFrame(columns=COLUMNS)
    out = pd.concat(parts, ignore_index=True)
    out = out.sort_values("timestamp").drop_duplicates(subset=["timestamp"])
    return out.reset_index(drop=True)


def _latest_session(inst: DemoInstrument, now: datetime) -> tuple[date, _Window]:
    today = _ist_day(now)
    for back in range(_LOOKBACK_DAYS):
        day = today - timedelta(days=back)
        window = _session(day, inst.exchange)
        if window is not None and window.open_minute * 60 <= now.timestamp():
            return day, window
    raise ValueError("Demo could not find a recent trading day for its prices.")


def _previous_close(inst: DemoInstrument, day: date) -> float:
    for back in range(1, _LOOKBACK_DAYS):
        window = _session(day - timedelta(days=back), inst.exchange)
        if window is not None:
            return float(_price(inst, np.array([window.close_minute], dtype=np.int64))[0])
    raise ValueError("Demo could not find the previous trading day for its prices.")


def _level_qty(inst: DemoInstrument, minute: int, stream: int) -> int:
    if not inst.volume_base:
        return 0
    return int(100 + 900 * _unit01(inst, stream, np.array([minute], dtype=np.int64))[0])


def quote(inst: DemoInstrument, now: datetime) -> dict[str, float | int]:
    """The quote at `now`; outside a session it holds the last session's close."""
    day, window = _latest_session(inst, now)
    bars = _day_bars(inst, window, now)
    if bars is None:
        raise ValueError("Demo has no prices for this session yet.")
    ltp = float(bars["close"][-1])
    minute = int(now.timestamp() // 60)
    bid = round(ltp - TICK_SIZE, 2)
    ask = round(ltp + TICK_SIZE, 2)
    return {
        "ask": ask,
        "bid": bid,
        "ask_qty": _level_qty(inst, minute, _STREAM_ASK_QTY),
        "bid_qty": _level_qty(inst, minute, _STREAM_BID_QTY),
        "high": float(bars["high"].max()),
        "low": float(bars["low"].min()),
        "ltp": ltp,
        "open": float(bars["open"][0]),
        "prev_close": _previous_close(inst, day),
        "volume": int(bars["volume"].sum()),
        "oi": 0,
    }


def depth(inst: DemoInstrument, now: datetime) -> dict[str, object]:
    """Five levels a tick apart on each side; the best ones are the quote's."""
    q = quote(inst, now)
    minute = int(now.timestamp() // 60)
    bids = []
    asks = []
    for level in range(_DEPTH_LEVELS):
        bids.append(
            {
                "price": round(float(q["bid"]) - level * TICK_SIZE, 2),
                "quantity": _level_qty(inst, minute, _STREAM_BID_QTY + level),
            }
        )
        asks.append(
            {
                "price": round(float(q["ask"]) + level * TICK_SIZE, 2),
                "quantity": _level_qty(inst, minute, _STREAM_ASK_QTY + level),
            }
        )
    last_qty = 0
    if inst.volume_base:
        last_qty = int(1 + 99 * _unit01(inst, _STREAM_LAST_QTY, np.array([minute]))[0])
    return {
        "asks": asks,
        "bids": bids,
        "high": q["high"],
        "low": q["low"],
        "ltp": q["ltp"],
        "ltq": last_qty,
        "oi": 0,
        "open": q["open"],
        "prev_close": q["prev_close"],
        "totalbuyqty": sum(int(b["quantity"]) for b in bids),
        "totalsellqty": sum(int(a["quantity"]) for a in asks),
        "volume": q["volume"],
    }
