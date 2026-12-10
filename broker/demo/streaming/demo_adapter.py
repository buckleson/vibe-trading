"""Demo market-data feed: made-up ticks published once a second for what is subscribed.

The ticks come from the same series the Demo REST quotes read (api/market.py),
so a streamed price and a polled one agree. The adapter is a publisher on the
ZeroMQ bus: it connects through the base class and never binds.
"""

import threading
from datetime import datetime
from typing import Any, cast

from broker.demo.api import market
from broker.demo.mapping.instruments import DemoInstrument, instrument
from database.auth_db import get_auth_token
from utils.logging import get_logger
from websocket_proxy.base_adapter import BaseBrokerWebSocketAdapter

logger = get_logger(__name__)

MODE_LTP = 1
MODE_QUOTE = 2
MODE_DEPTH = 3
_MODE_NAMES = {MODE_LTP: "LTP", MODE_QUOTE: "QUOTE", MODE_DEPTH: "DEPTH"}
_MAX_DEPTH_LEVEL = 5
_TICK_INTERVAL_SECONDS = 1.0
_JOIN_TIMEOUT_SECONDS = 5.0


class DemoWebSocketAdapter(BaseBrokerWebSocketAdapter):
    """Publishes Demo LTP, quote and depth ticks for the symbols a client subscribed."""

    def __init__(self) -> None:
        super().__init__()
        self.logger = get_logger("demo_websocket")
        self.broker_name = "demo"
        self.user_id: str | None = None
        self.running = False
        self._lock = threading.Lock()
        self._subscriptions: dict[tuple[str, str, int], DemoInstrument] = {}
        self._stop_event = threading.Event()
        self._thread: threading.Thread | None = None

    def initialize(
        self, broker_name: str, user_id: str, auth_data: dict[str, str] | None = None
    ) -> dict[str, Any]:
        """Check the broker name and that a Demo session is stored, then remember the user."""
        if broker_name != self.broker_name:
            return {"status": "error", "message": f"Invalid broker name: {broker_name}"}
        # bypass_cache: the proxy process keeps its own auth cache, which may lag a new login.
        if not get_auth_token(user_id, bypass_cache=True):
            return {"status": "error", "message": "Authentication token not found"}
        self.user_id = user_id
        return {"status": "success", "message": "Adapter initialized successfully"}

    def connect(self) -> dict[str, Any]:
        """Start the feed thread. Calling it again while it runs does nothing."""
        with self._lock:
            if self._thread is not None and self._thread.is_alive():
                return {"status": "success", "message": "Already connected"}
            self._stop_event.clear()
            self._thread = threading.Thread(target=self._run, name="DemoFeed", daemon=True)
            self.running = True
            self.connected = True
            self._thread.start()
        return {"status": "success", "message": "Connected successfully"}

    def subscribe(
        self, symbol: str, exchange: str, mode: int = 2, depth_level: int = 5
    ) -> dict[str, Any]:
        """Record a subscription; refuses an instrument Demo does not list and depth above 5."""
        inst = instrument(symbol, exchange)
        if inst is None:
            return {
                "status": "error",
                "message": f"Demo does not list {symbol} on {exchange}.",
            }
        if mode not in _MODE_NAMES:
            return {"status": "error", "message": f"Demo has no market data mode {mode}."}
        if depth_level > _MAX_DEPTH_LEVEL:
            return {
                "status": "error",
                "message": f"Demo market depth has {_MAX_DEPTH_LEVEL} levels at most.",
            }
        with self._lock:
            self._subscriptions[(symbol, exchange, mode)] = inst
        return {
            "status": "success",
            "message": f"Subscribed to {symbol}",
            "actual_depth": _MAX_DEPTH_LEVEL,
        }

    def unsubscribe(self, symbol: str, exchange: str, mode: int | None = None) -> dict[str, Any]:
        """Drop one mode of a symbol, or every mode when mode is None."""
        with self._lock:
            keys = [
                key
                for key in self._subscriptions
                if key[:2] == (symbol, exchange) and (mode is None or key[2] == mode)
            ]
            for key in keys:
                del self._subscriptions[key]
        if not keys:
            return {"status": "error", "message": f"Not subscribed to {symbol}"}
        return {"status": "success", "message": f"Unsubscribed from {symbol}"}

    def disconnect(self) -> dict[str, Any]:
        """Stop the feed thread, wait for it briefly, and release the bus socket."""
        self._stop_event.set()
        thread = self._thread
        if thread is not None and thread is not threading.current_thread():
            thread.join(timeout=_JOIN_TIMEOUT_SECONDS)
            if thread.is_alive():
                self.logger.warning("Demo feed thread did not stop within the timeout")
        with self._lock:
            self._subscriptions.clear()
            self._thread = None
        self.running = False
        self.connected = False
        self.cleanup_zmq()
        return {"status": "success", "message": "Disconnected successfully"}

    def _run(self) -> None:
        while not self._stop_event.is_set():
            try:
                self._publish_once(market._now())
            except Exception:  # feed boundary: one bad tick must not end the feed
                self.logger.exception("Demo feed could not publish a tick")
            self._stop_event.wait(_TICK_INTERVAL_SECONDS)

    def _publish_once(self, now: datetime) -> None:
        """Publish one tick per subscription, from a copy so subscribe never waits on us."""
        with self._lock:
            subscriptions = list(self._subscriptions.items())
        for (symbol, exchange, mode), inst in subscriptions:
            try:
                tick = self._tick(inst, mode, now)
            except ValueError:
                # No price yet for the session (see market.quote); try again next second.
                self.logger.debug("Demo has no tick for %s:%s yet", exchange, symbol)
                continue
            self.publish_market_data(f"{exchange}_{symbol}_{_MODE_NAMES[mode]}", tick)

    @staticmethod
    def _tick(inst: DemoInstrument, mode: int, now: datetime) -> dict[str, Any]:
        timestamp = int(now.timestamp() * 1000)
        base = {"symbol": inst.symbol, "exchange": inst.exchange, "timestamp": timestamp}
        if mode == MODE_LTP:
            q = market.quote(inst, now)
            return {**base, "mode": "ltp", "ltp": q["ltp"], "ltt": timestamp}
        if mode == MODE_QUOTE:
            q = market.quote(inst, now)
            return {
                **base,
                "mode": "quote",
                "ltp": q["ltp"],
                "volume": q["volume"],
                "open": q["open"],
                "high": q["high"],
                "low": q["low"],
                "close": q["prev_close"],
                "total_buy_quantity": q["bid_qty"],
                "total_sell_quantity": q["ask_qty"],
                "ltt": timestamp,
            }
        d = market.depth(inst, now)
        return {
            **base,
            "mode": "full",
            "ltp": d["ltp"],
            "volume": d["volume"],
            "open": d["open"],
            "high": d["high"],
            "low": d["low"],
            "close": d["prev_close"],
            "last_quantity": d["ltq"],
            "total_buy_quantity": d["totalbuyqty"],
            "total_sell_quantity": d["totalsellqty"],
            "depth": {
                "buy": [{**level, "orders": 0} for level in cast(list[dict[str, Any]], d["bids"])],
                "sell": [{**level, "orders": 0} for level in cast(list[dict[str, Any]], d["asks"])],
            },
            "ltt": timestamp,
        }
