"""Instrument pacing for the Kite history sync — no DB, no network."""
import asyncio
import time

from app.services.kite_historical import INSTRUMENT_INTERVAL_S, _wait_turn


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
