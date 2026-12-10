"""Demo's made-up prices never reach Historify.

Historify keeps real candles for backtests and charts. Demo generates its
prices, so a download while Demo is the logged-in broker would put invented
candles beside real ones with nothing to tell them apart. The download is
refused before the history request is made, and every bulk path (the
watchlist download, the download jobs) goes through the same function.
"""

import pytest

import services.historify_service as historify
import utils.broker_keys as broker_keys

REFUSAL = (
    "Demo prices are made up, so they are not saved to Historify. "
    "Sign in to your broker to download history."
)


@pytest.fixture
def history_calls(monkeypatch):
    """Record every history request instead of reaching a broker."""
    calls = []

    def fake_history(**kwargs):
        calls.append(kwargs)
        return True, {"status": "success", "data": []}, 200

    monkeypatch.setattr(historify, "get_history", fake_history)
    return calls


def _logged_in(monkeypatch, broker):
    monkeypatch.setattr(broker_keys, "live_broker", lambda: broker)


@pytest.mark.parametrize("interval", ["1m", "D"])
def test_a_download_is_refused_while_demo_is_logged_in(monkeypatch, history_calls, interval):
    _logged_in(monkeypatch, "demo")

    ok, body, status = historify.download_data(
        "RELIANCE", "NSE", interval, "2026-12-01", "2026-12-09", "key"
    )

    assert ok is False
    assert status == 400
    assert body == {"status": "error", "message": REFUSAL}
    assert history_calls == []


def test_the_demo_refusal_comes_before_the_interval_check(monkeypatch, history_calls):
    """A trader on Demo learns why nothing downloads, not that 5m is computed."""
    _logged_in(monkeypatch, "demo")

    ok, body, status = historify.download_data(
        "RELIANCE", "NSE", "5m", "2026-12-01", "2026-12-09", "key"
    )

    assert (ok, status, body["message"]) == (False, 400, REFUSAL)
    assert history_calls == []


@pytest.mark.parametrize("broker", ["zerodha", None])
def test_another_broker_still_downloads(monkeypatch, history_calls, broker):
    _logged_in(monkeypatch, broker)

    ok, body, status = historify.download_data(
        "RELIANCE", "NSE", "D", "2026-12-01", "2026-12-09", "key"
    )

    assert (ok, status) == (True, 200)
    assert body["records"] == 0
    assert len(history_calls) == 1
    assert history_calls[0]["symbol"] == "RELIANCE"


def test_the_watchlist_download_is_refused_item_by_item(monkeypatch, history_calls):
    _logged_in(monkeypatch, "demo")
    monkeypatch.setattr(
        historify,
        "db_get_watchlist",
        lambda: [{"symbol": "RELIANCE", "exchange": "NSE"}, {"symbol": "TCS", "exchange": "NSE"}],
    )

    _, body, _ = historify.download_watchlist_data("D", "2026-12-01", "2026-12-09", "key")

    assert history_calls == []
    results = body["results"]
    assert [r["symbol"] for r in results] == ["RELIANCE", "TCS"]
    assert [(r["success"], r["error"]) for r in results] == [(False, REFUSAL), (False, REFUSAL)]
    assert body["successful"] == 0
