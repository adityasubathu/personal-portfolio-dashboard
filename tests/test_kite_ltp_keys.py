"""Tests for the Kite quote request keys built by update_ltp — pure function, no DB required."""
from app.models.holding import Holding
from app.models.instrument import Instrument
from app.services.kite_sync import ltp_request_keys


def row(symbol, *, exchange="NSE", token=None, instrument_type="STOCK"):
    instr = Instrument(tradingsymbol=symbol, exchange=exchange, kite_instrument_token=token, instrument_type=instrument_type)
    return Holding(instrument_id=1, quantity=1), instr


class TestLtpRequestKeys:
    def test_resolved_token_used_for_bond_whose_nse_symbol_differs(self):
        h, instr = row("SGBFEB32IV", token=204954884, instrument_type="BOND")
        assert ltp_request_keys([(h, instr)]) == {"204954884": h}

    def test_falls_back_to_exchange_symbol_without_token(self):
        h, instr = row("INFY")
        assert ltp_request_keys([(h, instr)]) == {"NSE:INFY": h}

    def test_mutual_funds_skipped(self):
        assert ltp_request_keys([row("SOME FUND", token=123, instrument_type="MF")]) == {}

    def test_rows_without_token_or_symbol_skipped(self):
        assert ltp_request_keys([row(None), row("X", exchange=None)]) == {}
