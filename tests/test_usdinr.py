"""Tests for picking the USDINR futures contract — pure function, no DB, no network."""
from datetime import date

from app.services.usdinr import pick_near_month_symbol


def fut(symbol, expiry, exchange="CDS"):
    return {"tradingsymbol": symbol, "expiry": expiry, "instrument_type": "FUT", "exchange": exchange}


DUMP = [
    fut("USDINR26D24FUT", "2026-12-24"),
    fut("USDINR26DECFUT", "2026-12-29"),
    fut("USDINR27101FUT", "2027-01-01"),
    fut("USDINR27JANFUT", "2027-01-27"),
    fut("USDINR26NOVFUT", "2026-11-26"),
    fut("USDINR26DECFUT", "2026-12-29", exchange="BCD"),
]


def test_skips_weekly_contracts_for_the_monthly():
    assert pick_near_month_symbol(DUMP, date(2026, 12, 20)) == "USDINR26DECFUT"


def test_rolls_to_next_month_after_expiry():
    assert pick_near_month_symbol(DUMP, date(2026, 12, 29)) == "USDINR26DECFUT"
    assert pick_near_month_symbol(DUMP, date(2026, 12, 30)) == "USDINR27JANFUT"


def test_none_when_nothing_matches():
    assert pick_near_month_symbol([fut("USDINR26D24FUT", "2026-12-24")], date(2026, 12, 20)) is None
