"""Demo's master contract: the instruments it lists, written into symtoken in one swap.

Each test runs on its own SQLite file. A failed write must leave the symbols
that were there before: nothing is deleted before its replacement is complete.
"""

import pandas as pd
import pytest
from sqlalchemy.orm import scoped_session, sessionmaker

import broker.demo.database.master_contract_db as contract
from broker.demo.mapping.instruments import INSTRUMENTS, instrument
from database.engine_factory import create_db_engine

STOCKS = [
    "RELIANCE", "TCS", "HDFCBANK", "ICICIBANK", "INFY", "SBIN", "BHARTIARTL", "ITC", "LT",
    "KOTAKBANK", "AXISBANK", "HINDUNILVR", "BAJFINANCE", "MARUTI", "SUNPHARMA", "TITAN",
    "ASIANPAINT", "HCLTECH", "NTPC", "POWERGRID",
]  # fmt: skip
BASE_PRICES = {
    "RELIANCE": 1400, "TCS": 3400, "HDFCBANK": 1950, "ICICIBANK": 1400, "INFY": 1550,
    "SBIN": 820, "BHARTIARTL": 1900, "ITC": 420, "LT": 3700, "KOTAKBANK": 2100,
    "AXISBANK": 1150, "HINDUNILVR": 2400, "BAJFINANCE": 900, "MARUTI": 12500,
    "SUNPHARMA": 1700, "TITAN": 3500, "ASIANPAINT": 2400, "HCLTECH": 1600, "NTPC": 340,
    "POWERGRID": 290, "NIFTY": 26000, "BANKNIFTY": 59000,
}  # fmt: skip

OLD_ROW = {
    "symbol": "OLDSYMBOL",
    "brsymbol": "OLDSYMBOL-EQ",
    "name": "OLD",
    "exchange": "NSE",
    "brexchange": "NSE",
    "token": "999999",
    "expiry": "",
    "strike": 0.0,
    "lotsize": 1,
    "instrumenttype": "EQ",
    "tick_size": 0.05,
}


@pytest.fixture
def store(tmp_path, monkeypatch):
    engine = create_db_engine(f"sqlite:///{(tmp_path / 'openalgo.db').as_posix()}")
    session = scoped_session(sessionmaker(autocommit=False, autoflush=False, bind=engine))
    monkeypatch.setattr(contract, "engine", engine)
    monkeypatch.setattr(contract, "db_session", session)
    contract.Base.metadata.create_all(engine)
    session.add(contract.SymToken(**OLD_ROW))
    session.commit()
    session.remove()
    try:
        yield session
    finally:
        session.remove()
        engine.dispose()


@pytest.fixture
def emitted(monkeypatch):
    calls = []
    monkeypatch.setattr(contract.socketio, "emit", lambda *a, **k: calls.append(a))
    return calls


def _symbols(session):
    session.remove()
    rows = session.query(contract.SymToken).order_by(contract.SymToken.id).all()
    return [(r.symbol, r.exchange) for r in rows]


def test_the_instruments_are_the_planned_twenty_two():
    assert [i.symbol for i in INSTRUMENTS if i.exchange == "NSE"] == STOCKS
    assert [i.symbol for i in INSTRUMENTS if i.exchange == "NSE_INDEX"] == ["NIFTY", "BANKNIFTY"]
    assert {i.symbol: i.base_price for i in INSTRUMENTS} == BASE_PRICES
    assert instrument("RELIANCE", "NSE") is not None
    assert instrument("RELIANCE", "BSE") is None
    assert instrument("NIFTY", "NSE") is None
    assert instrument("UNLISTED", "NSE") is None


def test_the_rows_are_one_per_instrument_on_the_tick_with_lot_one():
    rows = contract.build_rows().to_dict("records")

    assert len(rows) == 22
    assert len({r["token"] for r in rows}) == 22
    assert len({(r["symbol"], r["exchange"]) for r in rows}) == 22
    for row in rows:
        assert row["brsymbol"] == row["symbol"]
        assert row["brexchange"] == row["exchange"]
        assert row["exchange"] in ("NSE", "NSE_INDEX")
        assert isinstance(row["token"], str) and row["token"].strip()
        assert isinstance(row["name"], str) and row["name"].strip()
        assert (row["expiry"], row["strike"]) == ("", 0.0)
        assert (row["lotsize"], row["tick_size"], row["instrumenttype"]) == (1, 0.05, "EQ")
        # Every row is one Demo can quote.
        assert instrument(row["symbol"], row["exchange"]) is not None
    assert sum(r["exchange"] == "NSE_INDEX" for r in rows) == 2


def test_the_rows_are_the_same_every_time():
    pd.testing.assert_frame_equal(contract.build_rows(), contract.build_rows())


def test_the_download_replaces_the_table_and_says_so(store, emitted):
    contract.master_contract_download()

    symbols = _symbols(store)
    assert len(symbols) == 22
    assert ("OLDSYMBOL", "NSE") not in symbols
    assert ("NIFTY", "NSE_INDEX") in symbols and ("POWERGRID", "NSE") in symbols
    assert emitted == [
        ("master_contract_download", {"status": "success", "message": "Successfully Downloaded"})
    ]


def test_running_it_twice_leaves_one_copy(store, emitted):
    contract.master_contract_download()
    contract.master_contract_download()

    assert len(_symbols(store)) == 22


def test_a_failed_insert_keeps_the_old_rows(store, emitted, monkeypatch):
    broken = contract.build_rows()
    broken.loc[5, "symbol"] = None  # symbol is NOT NULL: the insert fails part way
    monkeypatch.setattr(contract, "build_rows", lambda: broken)

    with pytest.raises(Exception):  # noqa: B017 (whatever the database raises must propagate)
        contract.master_contract_download()

    assert _symbols(store) == [("OLDSYMBOL", "NSE")]
    assert len(emitted) == 1
    event, payload = emitted[0]
    assert event == "master_contract_download"
    assert payload["status"] == "error"


def test_replace_rolls_back_so_the_session_stays_usable(store, monkeypatch):
    broken = contract.build_rows()
    broken.loc[0, "brsymbol"] = None

    with pytest.raises(Exception):  # noqa: B017 (whatever the database raises must propagate)
        contract.replace_symtoken_table(broken)
    contract.replace_symtoken_table(contract.build_rows())

    assert len(_symbols(store)) == 22
