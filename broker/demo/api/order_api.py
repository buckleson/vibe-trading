"""Demo has no exchange: every Live order, modify and cancel is refused.

Orders reach these functions only in Live mode. Sandbox mode never calls a
broker plugin, so a trader practising on Demo runs in Sandbox. These functions
never read the analyzer switch: they refuse Live always.
"""

from dataclasses import dataclass

from utils.logging import get_logger

logger = get_logger(__name__)

DEMO_LIVE_REFUSAL = (
    "Demo has no exchange. Orders run in Sandbox mode. "
    "To trade for real, sign in to your broker on the Broker page."
)


@dataclass(frozen=True)
class _Refused:
    """Response-shaped refusal: callers read ``.status``."""

    status: int = 400


def _refusal() -> dict[str, str]:
    return {"status": "error", "message": DEMO_LIVE_REFUSAL}


def get_order_book(auth: str | None = None) -> dict:
    """No Live orders exist."""
    return _empty_book()


def get_trade_book(auth: str | None = None) -> dict:
    """No Live trades exist."""
    return _empty_book()


def get_positions(auth: str | None = None) -> dict:
    """No Live positions exist."""
    return _empty_book()


def get_holdings(auth: str | None = None) -> dict:
    """No Live holdings exist."""
    return _empty_book()


def get_open_position(
    tradingsymbol: str, exchange: str, product: str, auth: str | None = None
) -> str:
    """Net Live quantity, as a string: always flat."""
    return "0"


def place_order_api(data: dict, auth: str | None = None) -> tuple[_Refused, dict, None]:
    """Refuse a Live order."""
    return _Refused(status=400), _refusal(), None


def place_smartorder_api(data: dict, auth: str | None = None) -> tuple[_Refused, dict, None]:
    """Refuse a Live smart order."""
    return _Refused(status=400), _refusal(), None


def modify_order(data: dict, auth: str | None = None) -> tuple[dict, int]:
    """Refuse to modify a Live order."""
    return _refusal(), 400


def cancel_order(orderid: str, auth: str | None = None) -> tuple[dict, int]:
    """Refuse to cancel a Live order."""
    return _refusal(), 400


def cancel_all_orders_api(data: dict, auth: str | None = None) -> tuple[list, list]:
    """Nothing to cancel, nothing failed."""
    return [], []


def close_all_positions(current_api_key: str, auth: str | None = None) -> tuple[dict, int]:
    """Nothing to close."""
    return {"status": "success", "message": "No open positions to close."}, 200


def _empty_book() -> dict[str, object]:
    """A new empty book per call: a shared list would let one caller's append reach every book."""
    return {"status": "success", "data": []}
