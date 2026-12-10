"""Demo's master contract: the symbols it lists, written into the shared symtoken table."""

import os

import pandas as pd
from sqlalchemy import Column, Float, Index, Integer, Sequence, String
from sqlalchemy.orm import DeclarativeBase, scoped_session, sessionmaker

from broker.demo.mapping.instruments import INSTRUMENTS, LOT_SIZE, TICK_SIZE
from database.engine_factory import create_db_engine
from extensions import socketio
from utils.logging import get_logger

logger = get_logger(__name__)

DATABASE_URL = os.getenv("DATABASE_URL")

engine = create_db_engine(DATABASE_URL)
db_session = scoped_session(sessionmaker(autocommit=False, autoflush=False, bind=engine))


class Base(DeclarativeBase):
    """Declarative base for the symtoken table."""


class SymToken(Base):
    """A row of the shared symtoken table."""

    __tablename__ = "symtoken"
    id = Column(Integer, Sequence("symtoken_id_seq"), primary_key=True)
    symbol = Column(String, nullable=False, index=True)
    brsymbol = Column(String, nullable=False, index=True)
    name = Column(String)
    exchange = Column(String, index=True)
    brexchange = Column(String, index=True)
    token = Column(String, index=True)
    expiry = Column(String)
    strike = Column(Float)
    lotsize = Column(Integer)
    instrumenttype = Column(String)
    tick_size = Column(Float)
    # In the canonical schema (database/symbol.py); declared so a fresh
    # install's create_all() matches the table other modules query.
    contract_value = Column(Float)

    __table_args__ = (Index("idx_symbol_exchange", "symbol", "exchange"),)


def init_db() -> None:
    """Create the symtoken table if it does not exist."""
    logger.info("Initializing Master Contract DB")
    Base.metadata.create_all(bind=engine)


def build_rows() -> pd.DataFrame:
    """One row per Demo instrument, in the columns of the symtoken table."""
    return pd.DataFrame(
        [
            {
                "symbol": i.symbol,
                "brsymbol": i.symbol,
                "name": i.name,
                "exchange": i.exchange,
                "brexchange": i.exchange,
                "token": i.token,
                "expiry": "",
                "strike": 0.0,
                "lotsize": LOT_SIZE,
                "instrumenttype": "EQ",
                "tick_size": TICK_SIZE,
            }
            for i in INSTRUMENTS
        ]
    )


def replace_symtoken_table(df: pd.DataFrame) -> None:
    """Swap the master contract in one transaction.

    A failed insert rolls the delete back, so the old symbols stay.
    """
    records = df.to_dict(orient="records")
    try:
        db_session.query(SymToken).delete()
        db_session.bulk_insert_mappings(SymToken, records)
        db_session.commit()
        logger.info(f"Replaced symtoken table with {len(records)} records")
    except Exception:
        db_session.rollback()
        raise


def master_contract_download() -> None:
    """Write Demo's symbols. Nothing is downloaded: the list is in the plugin."""
    logger.info("Building the Demo master contract")
    try:
        replace_symtoken_table(build_rows())
        socketio.emit(
            "master_contract_download", {"status": "success", "message": "Successfully Downloaded"}
        )
    except Exception:
        logger.exception("Could not build the Demo master contract")
        socketio.emit(
            "master_contract_download",
            {
                "status": "error",
                "message": "Demo could not build its symbol list. Sign in to Demo again.",
            },
        )
        raise
    finally:
        db_session.remove()
