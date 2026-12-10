"""Demo's quotes, depth and history, in the shapes every broker plugin returns."""

import pandas as pd

from broker.demo.api import market
from broker.demo.mapping.instruments import DemoInstrument, instrument
from utils.logging import get_logger

logger = get_logger(__name__)


class DemoDataError(Exception):
    """A request Demo cannot answer. ``str(exc)`` is written for a trader."""


def _instrument_or_refuse(symbol: str, exchange: str) -> DemoInstrument:
    found = instrument(symbol, exchange)
    if found is None:
        raise DemoDataError(
            f"Demo does not list {symbol} on {exchange}. It lists about 20 large NSE "
            "stocks with NIFTY and BANKNIFTY."
        )
    return found


class BrokerData:
    """Market data for Demo. It needs no token: the prices are made up."""

    def __init__(self, auth_token: str | None = None) -> None:
        self.auth_token = auth_token
        self.timeframe_map: dict[str, str] = {name: name for name in market.INTERVAL_MINUTES}

    def get_quotes(self, symbol: str, exchange: str) -> dict:
        """The quote for one symbol."""
        return market.quote(_instrument_or_refuse(symbol, exchange), market._now())

    def get_multiquotes(self, symbols: list[dict]) -> list[dict]:
        """Quotes for several symbols, each as ``{"symbol", "exchange", "data"}``."""
        now = market._now()
        return [
            {
                "symbol": item["symbol"],
                "exchange": item["exchange"],
                "data": market.quote(_instrument_or_refuse(item["symbol"], item["exchange"]), now),
            }
            for item in symbols
        ]

    def get_depth(self, symbol: str, exchange: str) -> dict:
        """Five levels of depth for one symbol."""
        return market.depth(_instrument_or_refuse(symbol, exchange), market._now())

    def get_history(
        self, symbol: str, exchange: str, timeframe: str, from_date: str, to_date: str
    ) -> pd.DataFrame:
        """Candles between two YYYY-MM-DD dates, inclusive."""
        inst = _instrument_or_refuse(symbol, exchange)
        if timeframe not in self.timeframe_map:
            raise DemoDataError(
                f"Demo has no {timeframe} candles. Choose one of: {', '.join(self.timeframe_map)}."
            )
        try:
            start = pd.to_datetime(from_date).date()
            end = pd.to_datetime(to_date).date()
        except (ValueError, TypeError) as exc:
            raise DemoDataError("Dates must be written as YYYY-MM-DD.") from exc
        try:
            return market.history(inst, timeframe, start, end, market._now())
        except ValueError as exc:
            raise DemoDataError(str(exc)) from exc

    def get_market_depth(self, symbol: str, exchange: str) -> dict:
        """Alias of get_depth, as the other plugins offer."""
        return self.get_depth(symbol, exchange)
