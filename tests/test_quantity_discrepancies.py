"""Tests for FIFO unmatched-sell tracking and quantity_discrepancy — pure functions, no DB."""
from datetime import date
from types import SimpleNamespace

import pytest

from app.services.holdings_engine import _fifo_ledger, quantity_discrepancy


def t(d, kind, qty, price=100.0):
    return SimpleNamespace(trade_date=date.fromisoformat(d), trade_type=kind, quantity=qty, price=price)


INSTR = SimpleNamespace(id=7, tradingsymbol="HDFCBANK", isin="INE040A01034", instrument_type="STOCK")


def test_covered_sells_have_no_unmatched():
    ledger = _fifo_ledger([t("2024-01-01", "BUY", 10), t("2024-02-01", "SELL", 10)])
    assert ledger["unmatched_sell"] == 0
    assert ledger["first_unmatched_sell_date"] is None
    assert quantity_discrepancy(INSTR, ledger) is None


def test_oversell_records_excess_and_first_date():
    ledger = _fifo_ledger([
        t("2024-01-01", "BUY", 142),
        t("2025-09-15", "SELL", 200),
        t("2025-10-01", "SELL", 84),
    ])
    assert ledger["unmatched_sell"] == pytest.approx(142)
    assert ledger["first_unmatched_sell_date"] == date(2025, 9, 15)
    assert ledger["quantity"] == 0


def test_credit_dated_after_sell_is_still_flagged():
    ledger = _fifo_ledger([
        t("2024-01-01", "BUY", 10),
        t("2024-03-01", "SELL", 20),
        t("2024-04-01", "BUY", 10, price=0),
    ])
    assert ledger["total_buy"] == ledger["total_sell"]
    assert ledger["unmatched_sell"] == pytest.approx(10)
    assert ledger["first_unmatched_sell_date"] == date(2024, 3, 1)


def test_credit_dated_before_sell_clears_it():
    ledger = _fifo_ledger([
        t("2024-01-01", "BUY", 10),
        t("2024-02-01", "BUY", 10, price=0),
        t("2024-03-01", "SELL", 20),
    ])
    assert ledger["unmatched_sell"] == 0


def test_float_noise_is_not_a_discrepancy():
    ledger = {"unmatched_sell": 1e-7, "first_unmatched_sell_date": date(2024, 1, 1), "total_buy": 1.0, "total_sell": 1.0000001}
    assert quantity_discrepancy(INSTR, ledger) is None


def test_discrepancy_row_shape():
    ledger = _fifo_ledger([t("2024-01-01", "BUY", 142), t("2025-09-15", "SELL", 284)])
    row = quantity_discrepancy(INSTR, ledger)
    assert row == {
        "instrument_id": 7,
        "tradingsymbol": "HDFCBANK",
        "isin": "INE040A01034",
        "instrument_type": "STOCK",
        "total_buy": 142.0,
        "total_sell": 284.0,
        "net": -142.0,
        "unmatched_sell": 142.0,
        "first_unmatched_sell_date": "2025-09-15",
    }
