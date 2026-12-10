"""The instruments Demo lists. No I/O: the symbols, their base prices and tokens."""

from dataclasses import dataclass

#: NSE tick size and lot size for every Demo instrument.
TICK_SIZE = 0.05
LOT_SIZE = 1


@dataclass(frozen=True)
class DemoInstrument:
    """One instrument Demo can quote, with the price its made-up series wanders around."""

    symbol: str
    exchange: str
    name: str
    base_price: float
    token: str
    volume_base: int


_NSE_STOCKS: tuple[tuple[str, float], ...] = (
    ("RELIANCE", 1400),
    ("TCS", 3400),
    ("HDFCBANK", 1950),
    ("ICICIBANK", 1400),
    ("INFY", 1550),
    ("SBIN", 820),
    ("BHARTIARTL", 1900),
    ("ITC", 420),
    ("LT", 3700),
    ("KOTAKBANK", 2100),
    ("AXISBANK", 1150),
    ("HINDUNILVR", 2400),
    ("BAJFINANCE", 900),
    ("MARUTI", 12500),
    ("SUNPHARMA", 1700),
    ("TITAN", 3500),
    ("ASIANPAINT", 2400),
    ("HCLTECH", 1600),
    ("NTPC", 340),
    ("POWERGRID", 290),
)

_NSE_INDICES: tuple[tuple[str, float], ...] = (
    ("NIFTY", 26000),
    ("BANKNIFTY", 59000),
)


def _stock(index: int, symbol: str, base_price: float) -> DemoInstrument:
    # Cheaper shares trade in bigger lots of volume, as on the exchange.
    return DemoInstrument(
        symbol=symbol,
        exchange="NSE",
        name=symbol,
        base_price=base_price,
        token=str(1001 + index),
        volume_base=max(5000, int(20_000_000 / base_price)),
    )


def _index(index: int, symbol: str, base_price: float) -> DemoInstrument:
    return DemoInstrument(
        symbol=symbol,
        exchange="NSE_INDEX",
        name=symbol,
        base_price=base_price,
        token=str(2001 + index),
        volume_base=0,
    )


INSTRUMENTS: tuple[DemoInstrument, ...] = tuple(
    [_stock(i, s, p) for i, (s, p) in enumerate(_NSE_STOCKS)]
    + [_index(i, s, p) for i, (s, p) in enumerate(_NSE_INDICES)]
)

_BY_KEY: dict[tuple[str, str], DemoInstrument] = {(i.symbol, i.exchange): i for i in INSTRUMENTS}


def instrument(symbol: str, exchange: str) -> DemoInstrument | None:
    """The instrument for a symbol on an exchange, or None when Demo does not list it."""
    return _BY_KEY.get((symbol, exchange))
