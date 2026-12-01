"""Instrument pacing for the Kite history sync — no DB, no network."""
import asyncio
import time
from datetime import date

from app.services.kite_historical import INSTRUMENT_INTERVAL_S, LEGACY_SERIES, _restore_legacy_prices, _wait_turn


def test_starts_are_spaced_by_interval():
    async def run() -> list[float]:
        starts, last_start = [], 0.0
        for _ in range(4):
            last_start = await _wait_turn(last_start)
            starts.append(last_start)
        return starts

    starts = asyncio.run(run())
    gaps = [b - a for a, b in zip(starts, starts[1:])]
    assert all(INSTRUMENT_INTERVAL_S - 0.01 <= g < INSTRUMENT_INTERVAL_S + 0.1 for g in gaps)


def test_slow_instrument_does_not_add_extra_wait():
    async def run() -> float:
        last_start = time.monotonic() - INSTRUMENT_INTERVAL_S * 2
        before = time.monotonic()
        await _wait_turn(last_start)
        return time.monotonic() - before

    assert asyncio.run(run()) < 0.05


def _candle(d: date, price: float) -> dict:
    return {"date": d, "open": price, "high": price, "low": price, "close": price, "volume": 1}


def test_legacy_prices_divided_by_kite_factor():
    # Kite's 2024-03-14 TATAMOTORS close; the user's fills that day were 965.40–967.50.
    [c] = _restore_legacy_prices("TATAMOTORS", [_candle(date(2024, 3, 14), 666.3)])
    assert c["close"] == 967.76
    assert c["open"] == c["high"] == c["low"] == 967.76
    assert c["volume"] == 1


def test_legacy_candles_after_last_date_dropped():
    last = LEGACY_SERIES["TATAMOTORS"].last_date
    candles = [_candle(last, 454.95), _candle(date(2025, 10, 14), 395.45)]
    out = _restore_legacy_prices("TATAMOTORS", candles)
    assert [c["date"] for c in out] == [last]


def test_legacy_symbol_match_ignores_case_and_whitespace():
    [c] = _restore_legacy_prices(" tatamotors ", [_candle(date(2024, 3, 14), 666.3)])
    assert c["close"] == 967.76


def test_legacy_missing_ohlc_fields_stay_none():
    candle = {"date": date(2024, 3, 14), "open": None, "high": None, "low": None, "close": 666.3}
    [c] = _restore_legacy_prices("TATAMOTORS", [candle])
    assert c["open"] is None and c["close"] == 967.76


def test_non_legacy_symbol_passes_through_unchanged():
    candles = [_candle(date(2026, 1, 1), 100.0)]
    assert _restore_legacy_prices("RELIANCE", candles) is candles
    assert _restore_legacy_prices(None, candles) is candles


def test_tatamotors_uses_tmpv_token():
    assert LEGACY_SERIES["TATAMOTORS"].token == 884737
