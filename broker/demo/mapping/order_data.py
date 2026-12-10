"""Demo has no Live books, so the mappers take empty data and return empty results.

The names and result keys match the other plugins; the services call them on
whatever ``api.order_api`` returned, which for Demo is always empty.
"""

from typing import Any


def map_order_data(order_data: dict[str, Any]) -> list:
    """Orders from an order-book reply: none."""
    return []


def calculate_order_statistics(order_data: list | None) -> dict[str, int]:
    """Order counts: all zero."""
    return {
        "total_buy_orders": 0,
        "total_sell_orders": 0,
        "total_completed_orders": 0,
        "total_open_orders": 0,
        "total_rejected_orders": 0,
    }


def transform_order_data(orders: Any) -> list:
    """Orders in OpenAlgo's shape: none."""
    return []


def map_trade_data(trade_data: dict[str, Any]) -> list:
    """Trades from a trade-book reply: none."""
    return []


def transform_tradebook_data(tradebook_data: Any) -> list:
    """Trades in OpenAlgo's shape: none."""
    return []


def map_position_data(position_data: dict[str, Any]) -> list:
    """Positions from a position-book reply: none."""
    return []


def transform_positions_data(positions_data: Any) -> list:
    """Positions in OpenAlgo's shape: none."""
    return []


def map_portfolio_data(portfolio_data: dict[str, Any]) -> list:
    """Holdings from a holdings reply: none."""
    return []


def calculate_portfolio_statistics(holdings_data: list | None) -> dict[str, float]:
    """Holdings totals: all zero."""
    return {
        "totalholdingvalue": 0.0,
        "totalinvvalue": 0.0,
        "totalprofitandloss": 0.0,
        "totalpnlpercentage": 0.0,
    }


def transform_holdings_data(holdings_data: Any) -> list:
    """Holdings in OpenAlgo's shape: none."""
    return []
