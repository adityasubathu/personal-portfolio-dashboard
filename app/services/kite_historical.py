"""
Kite historical-data sync for STOCK / BOND instruments.

Two phases:
  1. resolve_instrument_tokens — downloads Kite's public instruments CSV
     once per call and fills Instrument.kite_instrument_token by matching
     on (tradingsymbol, exchange).

  2. sync_price_history — for each STOCK/BOND holding, pulls day candles
     from Kite (incremental after first backfill) and writes close prices
     into price_history. Idempotent via INSERT OR IGNORE.

ETFs are intentionally routed through mfapi.in (via mfapi_nav.py) instead of
Kite historical: we reuse the daily AMFI NAV for both the ETF-premium display
on the holdings table and the NAV-chart's daily price. NAV typically tracks
the exchange close within ~1%, which is accurate enough for the chart and
avoids a (instrument_id, price_date) unique-constraint collision with the
NAV rows we already store for the premium.
"""
import asyncio
import time
from collections import defaultdict
from math import prod
from typing import NamedTuple
from datetime import date, timedelta

import httpx
from sqlalchemy import func, select
from sqlalchemy.dialects.postgresql import insert as pg_insert
from sqlalchemy.ext.asyncio import AsyncSession

from app.models.instrument import Instrument
from app.models.kite import KiteConfig
from app.models.price_history import PriceHistory
from app.models.trade import Trade
from app.services import kite_client
from app.services.kite_sync import assert_token_valid, get_config

EQUITY_TYPES = ("STOCK", "BOND", "ETF", "INDEX")
KITE_DAY_CANDLE_CAP = 1800  # Kite caps `day` interval at 2000; leave headroom.
INSTRUMENT_INTERVAL_S = 0.5  # start at most 2 instruments/s; Kite historical allows 3 req/s.
UPSERT_BATCH_ROWS = 2000  # asyncpg allows at most 32767 bind params per statement (7 per row here).

INDEX_INSTRUMENTS = [
    {"tradingsymbol": "NIFTY 50",          "exchange": "NSE", "name": "Nifty 50"},
    {"tradingsymbol": "NIFTY NEXT 50",     "exchange": "NSE", "name": "Nifty Next 50"},
    # Large-cap universe (Nifty 50 + Next 50) — denominator for the breadth ratio chart
    {"tradingsymbol": "NIFTY 100",         "exchange": "NSE", "name": "Nifty 100"},
    {"tradingsymbol": "NIFTY MIDCAP 150",  "exchange": "NSE", "name": "Nifty Midcap 150"},
    {"tradingsymbol": "NIFTY SMLCAP 250",  "exchange": "NSE", "name": "Nifty Smallcap 250"},
    {"tradingsymbol": "INDIA VIX",         "exchange": "NSE", "name": "India VIX"},
    # Broad benchmark
    {"tradingsymbol": "NIFTY 500",         "exchange": "NSE", "name": "Nifty 500"},
    # Sectoral indices (tradingsymbols verified against Kite NSE instruments dump)
    {"tradingsymbol": "NIFTY AUTO",        "exchange": "NSE", "name": "Nifty Auto"},
    {"tradingsymbol": "NIFTY BANK",        "exchange": "NSE", "name": "Nifty Bank"},
    {"tradingsymbol": "NIFTY FIN SERVICE", "exchange": "NSE", "name": "Nifty Financial Services"},
    {"tradingsymbol": "NIFTY FMCG",        "exchange": "NSE", "name": "Nifty FMCG"},
    {"tradingsymbol": "NIFTY HEALTHCARE",  "exchange": "NSE", "name": "Nifty Healthcare"},
    {"tradingsymbol": "NIFTY IT",          "exchange": "NSE", "name": "Nifty IT"},
    {"tradingsymbol": "NIFTY MEDIA",       "exchange": "NSE", "name": "Nifty Media"},
    {"tradingsymbol": "NIFTY METAL",       "exchange": "NSE", "name": "Nifty Metal"},
    {"tradingsymbol": "NIFTY PHARMA",      "exchange": "NSE", "name": "Nifty Pharma"},
    {"tradingsymbol": "NIFTY PVT BANK",    "exchange": "NSE", "name": "Nifty Private Bank"},
    {"tradingsymbol": "NIFTY PSU BANK",    "exchange": "NSE", "name": "Nifty PSU Bank"},
    {"tradingsymbol": "NIFTY REALTY",      "exchange": "NSE", "name": "Nifty Realty"},
    {"tradingsymbol": "NIFTY CONSR DURBL", "exchange": "NSE", "name": "Nifty Consumer Durables"},
    {"tradingsymbol": "NIFTY OIL AND GAS", "exchange": "NSE", "name": "Nifty Oil & Gas"},
]
HISTORY_START = date(2000, 1, 1)


class LegacySeries(NamedTuple):
    """A symbol that no longer trades but whose history Kite still serves under
    a successor's token. Candles after `last_date` belong to the successor and
    are dropped; Kite's scaling of the rest is undone via KITE_ADJUSTMENTS."""
    token: int
    last_date: date


LEGACY_SERIES: dict[str, LegacySeries] = {
    # Demerger, ex-date 2025-10-14: renamed TMPV (same token), CV arm listed as TMCV.
    "TATAMOTORS": LegacySeries(token=884737, last_date=date(2025, 10, 13)),
}


class CorporateAction(NamedTuple):
    """Kite multiplies every candle dated before `ex_date` by `kite_factor`."""
    ex_date: date
    kite_factor: float


# Kite back-adjusts history for bonuses, splits, demergers and large dividends,
# but trades are stored at real quantities (bonuses as SPLIT_CREDIT buys), so
# stored prices must be as-traded. Only actions after the user's first trade in
# the symbol are listed. Factors verified 2026-12-03 against NSE bhavcopy closes;
# TATAMOTORS against every fill from 2022-02 to 2025-04.
KITE_ADJUSTMENTS: dict[str, list[CorporateAction]] = {
    "ADANIENT": [CorporateAction(date(2025, 11, 17), 0.96949)],
    "ADANIPOWER": [CorporateAction(date(2025, 9, 22), 0.2)],
    "HDFCBANK": [CorporateAction(date(2025, 8, 26), 0.5)],
    "INDUSTOWER": [CorporateAction(date(2026, 8, 10), 0.96373)],
    "ITC": [
        CorporateAction(date(2025, 1, 6), 0.86491),
        CorporateAction(date(2026, 2, 4), 0.97946),
        CorporateAction(date(2026, 5, 27), 0.97349),
    ],
    "LICI": [
        CorporateAction(date(2026, 5, 29), 0.5),
        CorporateAction(date(2026, 6, 25), 0.97709),
    ],
    "MOTHERSON": [CorporateAction(date(2025, 7, 18), 0.66667)],
    "RELIANCE": [CorporateAction(date(2024, 10, 28), 0.5)],
    "TATAMOTORS": [CorporateAction(date(2025, 10, 14), 0.6885)],
    "VEDL": [
        CorporateAction(date(2024, 9, 10), 0.95655),
        CorporateAction(date(2025, 8, 26), 0.96445),
        CorporateAction(date(2026, 4, 30), 0.5234),
    ],
}


def _restore_traded_prices(symbol: str | None, candles: list[dict]) -> list[dict]:
    """Undo Kite's corporate-action scaling so stored prices match what actually
    traded, and drop a LEGACY_SERIES symbol's candles after its last day.
    Symbols in neither table pass through unchanged (same list object)."""
    key = (symbol or "").strip().upper()
    legacy = LEGACY_SERIES.get(key)
    actions = KITE_ADJUSTMENTS.get(key, [])
    if legacy is None and not actions:
        return candles
    if legacy is not None:
        candles = [c for c in candles if c["date"] <= legacy.last_date]
    return [_unscale(c, actions) for c in candles]


def _unscale(candle: dict, actions: list[CorporateAction]) -> dict:
    divisor = prod(a.kite_factor for a in actions if candle["date"] < a.ex_date)
    if divisor == 1:
        return candle
    return {
        **candle,
        **{
            k: round(candle[k] / divisor, 2)
            for k in ("open", "high", "low", "close")
            if candle.get(k) is not None
        },
    }


_cancel_event = asyncio.Event()


async def _wait_turn(last_start: float) -> float:
    """Sleep until INSTRUMENT_INTERVAL_S has passed since `last_start`; return the new start time."""
    await asyncio.sleep(max(0.0, last_start + INSTRUMENT_INTERVAL_S - time.monotonic()))
    return time.monotonic()


def cancel_sync() -> None:
    _cancel_event.set()


def reset_cancel() -> None:
    _cancel_event.clear()



async def _traded_equity_instruments(db: AsyncSession) -> list[Instrument]:
    """Every STOCK/BOND instrument the user has ever traded, including sold-out ones."""
    traded_ids = select(Trade.instrument_id).distinct()
    result = await db.execute(
        select(Instrument)
        .where(Instrument.id.in_(traded_ids))
        .where(Instrument.instrument_type.in_(EQUITY_TYPES))
    )
    return list(result.scalars().all())


async def resolve_instrument_tokens(db: AsyncSession) -> dict:
    """Populate Instrument.kite_instrument_token for every STOCK/BOND instrument
    the user has ever traded (including sold-out positions) whose
    (tradingsymbol, exchange) appears in Kite's instruments dump.
    Returns {resolved, already_had, unresolved: [names]}."""
    instruments = await _traded_equity_instruments(db)
    if not instruments:
        return {"resolved": 0, "already_had": 0, "unresolved": []}

    needed = [i for i in instruments if not i.kite_instrument_token]
    already_had = len(instruments) - len(needed)
    if not needed:
        return {"resolved": 0, "already_had": already_had, "unresolved": []}

    dump = await kite_client.get_instruments_dump()
    # Index by (tradingsymbol, exchange) for O(1) lookup.
    by_key: dict[tuple[str, str], int] = {}
    for row in dump:
        sym = (row.get("tradingsymbol") or "").strip()
        exch = (row.get("exchange") or "").strip()
        tok = row.get("instrument_token")
        if not (sym and exch and tok):
            continue
        try:
            by_key[(sym, exch)] = int(tok)
        except ValueError:
            continue

    resolved = 0
    unresolved: list[str] = []
    for instr in needed:
        sym = (instr.tradingsymbol or "").strip()
        exch = (instr.exchange or "NSE").strip()
        legacy = LEGACY_SERIES.get(sym.upper())
        tok = legacy.token if legacy else by_key.get((sym, exch)) or by_key.get((sym, "BSE"))
        if tok is None:
            unresolved.append(f"{sym or '?'} ({exch})")
            continue
        instr.kite_instrument_token = tok
        resolved += 1

    await db.commit()
    return {"resolved": resolved, "already_had": already_had, "unresolved": unresolved}


async def ensure_index_instruments(db: AsyncSession) -> list[Instrument]:
    """Find-or-create Instrument rows for each entry in INDEX_INSTRUMENTS."""
    instruments: list[Instrument] = []
    for entry in INDEX_INSTRUMENTS:
        result = await db.execute(
            select(Instrument).where(
                Instrument.tradingsymbol == entry["tradingsymbol"],
                Instrument.exchange == entry["exchange"],
                Instrument.instrument_type == "INDEX",
            )
        )
        instr = result.scalar_one_or_none()
        if instr is None:
            instr = Instrument(
                tradingsymbol=entry["tradingsymbol"],
                exchange=entry["exchange"],
                name=entry["name"],
                instrument_type="INDEX",
                isin=None,
            )
            db.add(instr)
        instruments.append(instr)
    await db.commit()
    # Refresh to get IDs for any newly inserted rows.
    for instr in instruments:
        await db.refresh(instr)
    return instruments


async def resolve_index_tokens(db: AsyncSession) -> dict:
    """Populate kite_instrument_token for INDEX instruments from the Kite dump.
    Index rows appear in the dump with segment=NSE_INDICES."""
    instruments = await ensure_index_instruments(db)
    needed = [i for i in instruments if not i.kite_instrument_token]
    already_had = len(instruments) - len(needed)
    if not needed:
        return {"resolved": 0, "already_had": already_had, "unresolved": []}

    dump = await kite_client.get_instruments_dump()
    # Index rows use segment=NSE_INDICES; tradingsymbol matches exactly.
    index_tokens: dict[str, int] = {}
    for row in dump:
        seg = (row.get("segment") or "").strip()
        sym = (row.get("tradingsymbol") or "").strip()
        tok = row.get("instrument_token")
        if seg == "INDICES" and sym and tok:
            try:
                index_tokens[sym] = int(tok)
            except ValueError:
                continue

    resolved = 0
    unresolved: list[str] = []
    for instr in needed:
        sym = (instr.tradingsymbol or "").strip()
        tok = index_tokens.get(sym)
        if tok is None:
            unresolved.append(sym)
            continue
        instr.kite_instrument_token = tok
        resolved += 1

    await db.commit()
    return {"resolved": resolved, "already_had": already_had, "unresolved": unresolved}


async def _earliest_trade_date(db: AsyncSession, instrument_id: int) -> date | None:
    return (
        await db.execute(
            select(func.min(Trade.trade_date)).where(Trade.instrument_id == instrument_id)
        )
    ).scalar_one_or_none()


async def _latest_stored_price_date(db: AsyncSession, instrument_id: int) -> date | None:
    return (
        await db.execute(
            select(func.max(PriceHistory.price_date)).where(
                PriceHistory.instrument_id == instrument_id
            )
        )
    ).scalar_one_or_none()


async def _earliest_stored_price_date(db: AsyncSession, instrument_id: int) -> date | None:
    return (
        await db.execute(
            select(func.min(PriceHistory.price_date)).where(
                PriceHistory.instrument_id == instrument_id
            )
        )
    ).scalar_one_or_none()


async def _upsert_candles(db: AsyncSession, instrument_id: int, candles: list[dict]) -> int:
    """Write day candles to price_history, overwriting any existing row for the date."""
    rows_written = 0
    for i in range(0, len(candles), UPSERT_BATCH_ROWS):
        stmt = pg_insert(PriceHistory).values(
            [
                {
                    "instrument_id": instrument_id,
                    "price_date": c["date"],
                    "open": c.get("open"),
                    "high": c.get("high"),
                    "low": c.get("low"),
                    "close": c["close"],
                }
                for c in candles[i : i + UPSERT_BATCH_ROWS]
            ]
        )
        stmt = stmt.on_conflict_do_update(
            index_elements=["instrument_id", "price_date"],
            set_={
                "open": stmt.excluded.open,
                "high": stmt.excluded.high,
                "low": stmt.excluded.low,
                "close": stmt.excluded.close,
            },
        )
        result = await db.execute(stmt)
        rows_written += result.rowcount or 0
    return rows_written


async def _fetch_range(
    config: KiteConfig,
    token: int,
    start: date,
    end: date,
    on_progress=None,
) -> tuple[list[dict], str | None]:
    """Fetch candles for [start, end] in KITE_DAY_CANDLE_CAP-day windows.
    Returns (candles, error_str | None) where the error is the raw Kite message."""
    candles: list[dict] = []
    cursor = start
    n_windows = max(1, (end - start).days // KITE_DAY_CANDLE_CAP + 1)
    win_idx = 0
    while cursor <= end:
        win_idx += 1
        window_end = min(cursor + timedelta(days=KITE_DAY_CANDLE_CAP - 1), end)
        if on_progress:
            await on_progress(f"Fetching window {win_idx}/{n_windows}: {cursor} → {window_end}…")
        try:
            chunk = await kite_client.get_historical_candles(
                config.api_key,
                config.access_token,
                token,
                cursor,
                window_end,
            )
        except (httpx.HTTPError, ValueError) as e:
            return [], str(e)
        if on_progress:
            await on_progress(f"  → {len(chunk)} candle(s) received")
        candles.extend(chunk)
        cursor = window_end + timedelta(days=1)
    return candles, None


async def _sync_one(
    db: AsyncSession,
    config: KiteConfig,
    instrument: Instrument,
    backfill_start: date | None = None,
) -> dict:
    """Sync history for a single instrument. Returns {rows_added, latest_price_date, error?}.

    `backfill_start`: floor date for initial and backward-gap fills.
    Defaults to HISTORY_START for instruments with no trades, or
    10 days before the earliest trade date (whichever is earlier)."""
    latest_stored = await _latest_stored_price_date(db, instrument.id)
    earliest_stored = await _earliest_stored_price_date(db, instrument.id)
    today = date.today()
    floor = backfill_start if backfill_start is not None else HISTORY_START

    # ── Determine forward fetch start ─────────────────────────────────────────
    if latest_stored:
        forward_start = latest_stored - timedelta(days=4)
    else:
        if backfill_start is not None:
            forward_start = backfill_start
        else:
            earliest_trade = await _earliest_trade_date(db, instrument.id)
            if earliest_trade is None:
                return {"rows_added": 0, "latest_price_date": None}
            forward_start = min(earliest_trade - timedelta(days=10), floor)

    if forward_start > today:
        return {"rows_added": 0, "latest_price_date": latest_stored.isoformat() if latest_stored else None}

    # ── Fetch forward (recent data) ───────────────────────────────────────────
    all_candles, err = await _fetch_range(config, instrument.kite_instrument_token, forward_start, today)
    if err:
        return {"rows_added": 0, "latest_price_date": None, "error": f"kite: {err}"}

    # ── Fetch backward gap if existing data doesn't reach the floor ───────────
    if earliest_stored is not None and earliest_stored > floor:
        backward_end = earliest_stored - timedelta(days=1)
        if backward_end >= floor:
            back_candles, err = await _fetch_range(
                config, instrument.kite_instrument_token, floor, backward_end
            )
            if err:
                return {"rows_added": 0, "latest_price_date": None, "error": f"kite: {err}"}
            all_candles.extend(back_candles)

    all_candles = _restore_traded_prices(instrument.tradingsymbol, all_candles)
    if not all_candles:
        # Kite returned zero candles across the requested window. Common for
        # G-secs and illiquid bonds — surface that explicitly so the caller can
        # list them separately from outright failures.
        return {
            "rows_added": 0,
            "latest_price_date": latest_stored.isoformat() if latest_stored else None,
            "no_data": latest_stored is None,
        }

    # Deduplicate by date — forward candles are added first so they take
    # precedence (they're the most recently fetched / corrected). The forward
    # range goes 4 days before latest_stored; if earliest_stored is nearby it
    # can overlap with the backward range, producing duplicate dates that would
    # cause "ON CONFLICT DO UPDATE command cannot affect row a second time".
    seen: dict = {}
    for c in all_candles:
        if c["date"] not in seen:
            seen[c["date"]] = c
    all_candles = list(seen.values())

    rows_added = await _upsert_candles(db, instrument.id, all_candles)

    newest = max(all_candles, key=lambda c: c["date"])
    return {"rows_added": rows_added, "latest_price_date": newest["date"].isoformat()}


FILL_RANGE_TOLERANCE = 0.01  # a fill may sit 1% outside the day's low–high before it counts


async def find_price_mismatches(db: AsyncSession) -> list[str]:
    """Symbols where a fill lies outside that day's stored price range — the sign
    that Kite rescaled history for a corporate action missing from KITE_ADJUSTMENTS."""
    rows = (
        await db.execute(
            select(Instrument.tradingsymbol, Trade.trade_date, Trade.price, PriceHistory.low, PriceHistory.high)
            .join(Instrument, Instrument.id == Trade.instrument_id)
            .join(
                PriceHistory,
                (PriceHistory.instrument_id == Trade.instrument_id)
                & (PriceHistory.price_date == Trade.trade_date),
            )
            .where(
                Instrument.instrument_type.in_(("STOCK", "BOND", "ETF")),
                Trade.price > 0,
                PriceHistory.low.is_not(None),
                PriceHistory.high.is_not(None),
            )
            .order_by(Instrument.tradingsymbol, Trade.trade_date)
        )
    ).all()
    return describe_price_mismatches(
        [(symbol, d, float(price), float(low), float(high)) for symbol, d, price, low, high in rows]
    )


def describe_price_mismatches(fills: list[tuple[str, date, float, float, float]]) -> list[str]:
    """One line per symbol with at least one (symbol, date, price, low, high) fill
    outside [low, high] widened by FILL_RANGE_TOLERANCE, in input order."""
    total: dict[str, int] = defaultdict(int)
    misses: dict[str, list[tuple[date, float, float, float]]] = defaultdict(list)
    for symbol, d, price, low, high in fills:
        total[symbol] += 1
        if not low * (1 - FILL_RANGE_TOLERANCE) <= price <= high * (1 + FILL_RANGE_TOLERANCE):
            misses[symbol].append((d, price, low, high))
    lines = []
    for symbol, outside in misses.items():
        d, price, low, high = outside[0]
        lines.append(
            f"{symbol}: {len(outside)} of {total[symbol]} fills outside Kite's day range "
            f"(e.g. {d.isoformat()} fill {price:.2f} vs {low:.2f}–{high:.2f}) — "
            "Kite likely rescaled history for a corporate action; add it to KITE_ADJUSTMENTS"
        )
    return lines


async def sync_price_history(db: AsyncSession, on_progress=None) -> dict:
    """Main entry point. Covers every STOCK/BOND the user has ever traded (not
    just current holdings). Resolves any missing tokens, then fetches history
    sequentially (Kite historical = 3 req/s).

    If `on_progress` is provided, it's called with a string message after each
    instrument completes — used for SSE streaming."""
    reset_cancel()
    config = await get_config(db)
    assert_token_valid(config)

    if on_progress:
        await on_progress("Resolving instrument tokens…")

    resolved = await resolve_instrument_tokens(db)

    if on_progress and resolved["resolved"]:
        await on_progress(f"Resolved {resolved['resolved']} new token(s)")

    instruments = await _traded_equity_instruments(db)

    if on_progress:
        await on_progress(f"Syncing {len(instruments)} instrument(s)…")

    per_instrument: list[dict] = []
    failed: list[str] = []
    no_data: list[str] = []
    total_rows_added = 0
    latest_price_date: date | None = None

    last_start = 0.0
    for idx, instr in enumerate(instruments, 1):
        if _cancel_event.is_set():
            if on_progress:
                await on_progress("⏹ Sync halted by user.")
            break

        sym = instr.tradingsymbol or "?"
        if not instr.kite_instrument_token:
            failed.append(f"{sym}: no Kite token (not found in instruments dump)")
            if on_progress:
                await on_progress(f"[{idx}/{len(instruments)}] {sym} — skipped (no token)")
            continue

        last_start = await _wait_turn(last_start)
        outcome = await _sync_one(db, config, instr, backfill_start=HISTORY_START)

        if outcome.get("error"):
            failed.append(f"{sym}: {outcome['error']}")
            if on_progress:
                await on_progress(f"[{idx}/{len(instruments)}] {sym} — error: {outcome['error']}")
            continue
        if outcome.get("no_data"):
            no_data.append(f"{sym} ({instr.instrument_type})")
            if on_progress:
                await on_progress(f"[{idx}/{len(instruments)}] {sym} — no data from Kite")
            continue

        total_rows_added += outcome["rows_added"]
        per_instrument.append({
            "symbol": sym,
            "rows_added": outcome["rows_added"],
            "latest_price_date": outcome["latest_price_date"],
        })
        if outcome["latest_price_date"]:
            d = date.fromisoformat(outcome["latest_price_date"])
            if latest_price_date is None or d > latest_price_date:
                latest_price_date = d

        if on_progress:
            msg = f"[{idx}/{len(instruments)}] {sym} — +{outcome['rows_added']} row(s)"
            if outcome["latest_price_date"]:
                msg += f" (latest: {outcome['latest_price_date']})"
            await on_progress(msg)

    await db.commit()

    try:
        from app.services.usdinr import refresh_usdinr_rate
        await refresh_usdinr_rate(db)
    except Exception:
        pass

    price_mismatches = await find_price_mismatches(db)
    if on_progress:
        for line in price_mismatches:
            await on_progress(f"⚠ {line}")

    return {
        "instruments_synced": len(per_instrument),
        "rows_added": total_rows_added,
        "latest_price_date": latest_price_date.isoformat() if latest_price_date else None,
        "resolved_tokens": resolved["resolved"],
        "unresolved": resolved["unresolved"],
        "failed": failed,
        "no_data": no_data,
        "per_instrument": per_instrument,
        "price_mismatches": price_mismatches,
    }


async def sync_index_history(db: AsyncSession, on_progress=None) -> dict:
    """Sync daily OHLC history for all INDEX instruments (Nifty 50, etc.).
    Separate from sync_price_history which only covers traded instruments."""
    config = await get_config(db)
    assert_token_valid(config)

    token_result = await resolve_index_tokens(db)
    if on_progress and token_result["resolved"]:
        await on_progress(f"Index tokens resolved: {token_result['resolved']} new")
    if on_progress and token_result["unresolved"]:
        await on_progress(f"Index tokens unresolved: {', '.join(token_result['unresolved'])}")

    instruments = await ensure_index_instruments(db)

    total_rows = 0
    instruments_synced = 0
    last_start = 0.0
    for idx, instr in enumerate(instruments, 1):
        if _cancel_event.is_set():
            if on_progress:
                await on_progress("⏹ Index sync halted by user.")
            break

        sym = instr.tradingsymbol or "?"
        if not instr.kite_instrument_token:
            if on_progress:
                await on_progress(f"[{idx}/{len(instruments)}] {sym} — skipped (no token)")
            continue

        last_start = await _wait_turn(last_start)
        outcome = await _sync_one(db, config, instr, backfill_start=HISTORY_START)

        if outcome.get("error"):
            if on_progress:
                await on_progress(f"[{idx}/{len(instruments)}] {sym} — error: {outcome['error']}")
            continue

        total_rows += outcome["rows_added"]
        instruments_synced += 1
        if on_progress:
            await on_progress(
                f"[{idx}/{len(instruments)}] {sym} — +{outcome['rows_added']} row(s)"
                + (f" (latest: {outcome['latest_price_date']})" if outcome.get("latest_price_date") else "")
            )

    await db.commit()
    return {"instruments_synced": instruments_synced, "rows_added": total_rows}


async def _resolve_ticker_token(
    instrument: Instrument,
) -> tuple[int | None, str | None]:
    """Return (token, error). If the instrument already has a cached token,
    use it; otherwise fetch Kite's dump and look up by (tradingsymbol, exchange)."""
    if instrument.kite_instrument_token:
        return instrument.kite_instrument_token, None

    legacy = LEGACY_SERIES.get((instrument.tradingsymbol or "").strip().upper())
    if legacy:
        return legacy.token, None

    dump = await kite_client.get_instruments_dump()
    sym = (instrument.tradingsymbol or "").strip()
    exch_pref = (instrument.exchange or "NSE").strip()
    by_key: dict[tuple[str, str], int] = {}
    for row in dump:
        tok = row.get("instrument_token")
        rsym = (row.get("tradingsymbol") or "").strip()
        rexch = (row.get("exchange") or "").strip()
        if not (tok and rsym and rexch):
            continue
        try:
            by_key[(rsym, rexch)] = int(tok)
        except ValueError:
            continue
    tok = by_key.get((sym, exch_pref)) or by_key.get((sym, "NSE")) or by_key.get((sym, "BSE"))
    if tok is None:
        return None, f"'{sym}' not found in Kite's instruments dump"
    return tok, None


async def fetch_ohlc_for_ticker(
    db: AsyncSession,
    *,
    ticker: str,
    start_date: date,
    end_date: date | None = None,
    skip_token_check: bool = False,
    on_progress=None,
) -> dict:
    """Fetch day candles from Kite for a single ticker between start_date and
    end_date (defaults to today) and write them to price_history. The ticker
    must belong to an Instrument the user has traded. Returns a result dict
    shaped for the kite_ohlc_fetch_status partial."""

    async def _progress(msg: str):
        if on_progress:
            await on_progress(msg)

    ticker_clean = (ticker or "").strip().upper()
    if not ticker_clean:
        return {"error": "Ticker is required"}
    end = end_date or date.today()
    if end < start_date:
        return {"error": f"End date {end} is before start date {start_date}"}

    # Pick the Instrument row: ticker must match, and it must have at least
    # one trade (so we don't build price history for random untracked symbols).
    traded_ids = select(Trade.instrument_id).distinct()
    candidates = list(
        (
            await db.execute(
                select(Instrument)
                .where(Instrument.id.in_(traded_ids))
                .where(func.upper(Instrument.tradingsymbol) == ticker_clean)
            )
        ).scalars().all()
    )
    if not candidates:
        return {
            "error": (
                f"No traded instrument found with ticker '{ticker_clean}'. "
                "Add a trade for this symbol first, or use manual CSV upload."
            )
        }
    # If multiple (e.g. NSE + BSE listings), pick the one with more trades.
    if len(candidates) > 1:
        trade_counts = {
            iid: n for iid, n in (
                await db.execute(
                    select(Trade.instrument_id, func.count())
                    .where(Trade.instrument_id.in_([c.id for c in candidates]))
                    .group_by(Trade.instrument_id)
                )
            ).all()
        }
        candidates.sort(key=lambda i: trade_counts.get(i.id, 0), reverse=True)
    instrument = candidates[0]
    await _progress(f"Instrument: {instrument.tradingsymbol} (id={instrument.id})")

    config = await get_config(db)
    assert_token_valid(config)

    # Resolve + cache the instrument_token.
    if instrument.kite_instrument_token and skip_token_check:
        token = instrument.kite_instrument_token
        await _progress(f"Using cached token {token} (dump check skipped)")
    else:
        if skip_token_check:
            await _progress("No cached token — falling back to Kite dump resolution…")
        else:
            await _progress("Resolving instrument token from Kite dump…")
        token, tok_err = await _resolve_ticker_token(instrument)
        if tok_err:
            return {"error": tok_err, "symbol": instrument.tradingsymbol}
        if not instrument.kite_instrument_token:
            instrument.kite_instrument_token = token
            await db.commit()
        await _progress(f"Token resolved: {token}")

    # Windowed fetch.
    all_candles, err = await _fetch_range(config, token, start_date, end, on_progress=_progress)
    if err:
        return {
            "error": f"Kite fetch failed: {err}",
            "symbol": instrument.tradingsymbol,
            "requested_start": start_date.isoformat(),
            "requested_end": end.isoformat(),
        }

    all_candles = _restore_traded_prices(instrument.tradingsymbol, all_candles)
    if not all_candles:
        return {
            "symbol": instrument.tradingsymbol,
            "isin": instrument.isin,
            "requested_start": start_date.isoformat(),
            "requested_end": end.isoformat(),
            "rows_added": 0,
            "rows_in_response": 0,
            "actual_start": None,
            "actual_end": None,
            "no_data": True,
        }

    rows_added = await _upsert_candles(db, instrument.id, all_candles)
    await db.commit()

    dates = [c["date"] for c in all_candles]
    return {
        "symbol": instrument.tradingsymbol,
        "isin": instrument.isin,
        "requested_start": start_date.isoformat(),
        "requested_end": end.isoformat(),
        "rows_added": rows_added,
        "rows_in_response": len(all_candles),
        "actual_start": min(dates).isoformat(),
        "actual_end": max(dates).isoformat(),
        "no_data": False,
    }
