"""Instrument pacing for the Kite history sync — no DB, no network."""
import asyncio
import time
from datetime import date

from app.services.kite_historical import INSTRUMENT_INTERVAL_S, KITE_ADJUSTMENTS, LEGACY_SERIES, _restore_traded_prices, _wait_turn, describe_price_mismatches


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
    [c] = _restore_traded_prices("TATAMOTORS", [_candle(date(2024, 3, 14), 666.3)])
    assert c["close"] == 967.76
    assert c["open"] == c["high"] == c["low"] == 967.76
    assert c["volume"] == 1


def test_legacy_candles_after_last_date_dropped():
    last = LEGACY_SERIES["TATAMOTORS"].last_date
    candles = [_candle(last, 454.95), _candle(date(2025, 10, 14), 395.45)]
    out = _restore_traded_prices("TATAMOTORS", candles)
    assert [c["date"] for c in out] == [last]


def test_legacy_symbol_match_ignores_case_and_whitespace():
    [c] = _restore_traded_prices(" tatamotors ", [_candle(date(2024, 3, 14), 666.3)])
    assert c["close"] == 967.76


def test_legacy_missing_ohlc_fields_stay_none():
    candle = {"date": date(2024, 3, 14), "open": None, "high": None, "low": None, "close": 666.3}
    [c] = _restore_traded_prices("TATAMOTORS", [candle])
    assert c["open"] is None and c["close"] == 967.76


def test_non_legacy_symbol_passes_through_unchanged():
    candles = [_candle(date(2026, 1, 1), 100.0)]
    assert _restore_traded_prices("INFY", candles) is candles
    assert _restore_traded_prices(None, candles) is candles


def test_tatamotors_uses_tmpv_token():
    assert LEGACY_SERIES["TATAMOTORS"].token == 884737


def test_bonus_before_ex_date_restored():
    [c] = _restore_traded_prices("RELIANCE", [_candle(date(2024, 10, 25), 1316.0)])
    assert c["close"] == 2632.0


def test_candle_on_ex_date_untouched():
    [c] = _restore_traded_prices("RELIANCE", [_candle(date(2024, 10, 28), 1334.35)])
    assert c["close"] == 1334.35


def test_multiple_actions_compound():
    early, late = _restore_traded_prices("VEDL", [_candle(date(2024, 8, 1), 225.0), _candle(date(2025, 9, 1), 225.0)])
    assert early["close"] == round(225.0 / (0.95655 * 0.96445 * 0.5234), 2)
    assert late["close"] == round(225.0 / 0.5234, 2)


def test_split_restored():
    [c] = _restore_traded_prices("ADANIPOWER", [_candle(date(2025, 6, 10), 119.2)])
    assert c["close"] == 596.0


def test_adjustments_keyed_upper_case():
    assert all(k == k.strip().upper() for k in KITE_ADJUSTMENTS)
    assert all(actions == sorted(actions, key=lambda a: a.ex_date) for actions in KITE_ADJUSTMENTS.values())


def test_fills_inside_range_not_reported():
    fills = [("INFY", date(2024, 1, 2), 1500.0, 1490.0, 1510.0), ("INFY", date(2024, 1, 3), 1490.0, 1490.0, 1510.0)]
    assert describe_price_mismatches(fills) == []


def test_fill_within_tolerance_not_reported():
    assert describe_price_mismatches([("INFY", date(2024, 1, 2), 1510.0 * 1.009, 1490.0, 1510.0)]) == []


def test_fill_outside_range_reported():
    fills = [
        ("RELIANCE", date(2024, 4, 12), 2959.5, 1450.0, 1480.0),
        ("RELIANCE", date(2024, 11, 11), 1275.0, 1260.0, 1290.0),
    ]
    [line] = describe_price_mismatches(fills)
    assert line.startswith("RELIANCE: 1 of 2 fills outside Kite's day range (e.g. 2024-04-12 fill 2959.50 vs 1450.00–1480.00)")


def test_one_line_per_symbol_in_input_order():
    fills = [
        ("HDFCBANK", date(2025, 1, 2), 1700.0, 850.0, 860.0),
        ("HDFCBANK", date(2025, 1, 3), 1710.0, 855.0, 865.0),
        ("VEDL", date(2024, 8, 1), 450.0, 225.0, 230.0),
    ]
    lines = describe_price_mismatches(fills)
    assert len(lines) == 2
    assert lines[0].startswith("HDFCBANK: 2 of 2")
    assert lines[1].startswith("VEDL: 1 of 1")
