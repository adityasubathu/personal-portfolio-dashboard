//! Kite historical prices, ported from `app/services/kite_historical.py`: resolves Kite
//! instrument tokens, pulls day candles into `price_history` (traded equities, indices, or one
//! ticker for the Fetch OHLC stream) and undoes Kite's corporate-action scaling.

use std::collections::HashMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use chrono::NaiveDate;
use rust_decimal::Decimal;
use serde::Serialize;
use serde_json::{Value, json};
use sqlx::{Connection, PgConnection, PgPool};
use tokio::time::Instant;

use crate::error::{AppError, AppResult};
use crate::models::instrument::Instrument;
use crate::num::{exact_decimal, py_round, to_f64};
use crate::progress::Progress;
use crate::services::kite_client::{Candle, InstrumentsDump, KiteClient};
use crate::services::kite_sync::usable_config;
use crate::services::usdinr::refresh_usdinr_rate;
use crate::time::{iso_date, now_ist, today};

/// Kite caps the `day` interval at 2000 candles per request; leave headroom.
pub const KITE_DAY_CANDLE_CAP: i64 = 1800;
/// Start at most 2 instruments a second; Kite historical allows 3 requests a second.
pub const INSTRUMENT_INTERVAL: Duration = Duration::from_millis(500);
/// asyncpg allows at most 32767 bind parameters per statement (7 per row in Python).
const UPSERT_BATCH_ROWS: usize = 2000;
/// A fill may sit 1% outside the day's low–high before it counts as a mismatch.
const FILL_RANGE_TOLERANCE: f64 = 0.01;
pub const HISTORY_START: NaiveDate = date(2000, 1, 1);

const INSTRUMENT_COLUMNS: &str = "instruments.id, instruments.isin, instruments.tradingsymbol, \
     instruments.exchange, instruments.instrument_type, instruments.name, \
     instruments.amfi_scheme_code, instruments.kite_instrument_token, instruments.created_at, \
     instruments.updated_at";

const fn date(year: i32, month: u32, day: u32) -> NaiveDate {
    match NaiveDate::from_ymd_opt(year, month, day) {
        Some(d) => d,
        None => panic!("invalid date"),
    }
}

/// `INDEX_INSTRUMENTS`: (tradingsymbol, exchange, name), in Python's order.
pub const INDEX_INSTRUMENTS: [(&str, &str, &str); 21] = [
    ("NIFTY 50", "NSE", "Nifty 50"),
    ("NIFTY NEXT 50", "NSE", "Nifty Next 50"),
    ("NIFTY 100", "NSE", "Nifty 100"),
    ("NIFTY MIDCAP 150", "NSE", "Nifty Midcap 150"),
    ("NIFTY SMLCAP 250", "NSE", "Nifty Smallcap 250"),
    ("INDIA VIX", "NSE", "India VIX"),
    ("NIFTY 500", "NSE", "Nifty 500"),
    ("NIFTY AUTO", "NSE", "Nifty Auto"),
    ("NIFTY BANK", "NSE", "Nifty Bank"),
    ("NIFTY FIN SERVICE", "NSE", "Nifty Financial Services"),
    ("NIFTY FMCG", "NSE", "Nifty FMCG"),
    ("NIFTY HEALTHCARE", "NSE", "Nifty Healthcare"),
    ("NIFTY IT", "NSE", "Nifty IT"),
    ("NIFTY MEDIA", "NSE", "Nifty Media"),
    ("NIFTY METAL", "NSE", "Nifty Metal"),
    ("NIFTY PHARMA", "NSE", "Nifty Pharma"),
    ("NIFTY PVT BANK", "NSE", "Nifty Private Bank"),
    ("NIFTY PSU BANK", "NSE", "Nifty PSU Bank"),
    ("NIFTY REALTY", "NSE", "Nifty Realty"),
    ("NIFTY CONSR DURBL", "NSE", "Nifty Consumer Durables"),
    ("NIFTY OIL AND GAS", "NSE", "Nifty Oil & Gas"),
];

/// A symbol that no longer trades but whose history Kite still serves under a successor's
/// token. Candles after `last_date` belong to the successor and are dropped; Kite's scaling of
/// the rest is undone through `KITE_ADJUSTMENTS`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct LegacySeries {
    pub token: i64,
    pub last_date: NaiveDate,
}

/// `LEGACY_SERIES`, keyed by upper-case symbol.
pub const LEGACY_SERIES: [(&str, LegacySeries); 1] = [
    // Demerger, ex-date 2025-10-14: renamed TMPV (same token), CV arm listed as TMCV.
    (
        "TATAMOTORS",
        LegacySeries {
            token: 884737,
            last_date: date(2025, 10, 13),
        },
    ),
];

/// Kite multiplies every candle dated before `ex_date` by `kite_factor`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct CorporateAction {
    pub ex_date: NaiveDate,
    pub kite_factor: f64,
}

const fn action(ex_date: NaiveDate, kite_factor: f64) -> CorporateAction {
    CorporateAction {
        ex_date,
        kite_factor,
    }
}

/// `KITE_ADJUSTMENTS`: Kite back-adjusts history for bonuses, splits, demergers and large
/// dividends, but trades are stored at real quantities, so stored prices must be as traded.
/// Keyed by upper-case symbol; actions sorted by ex-date.
pub const KITE_ADJUSTMENTS: [(&str, &[CorporateAction]); 10] = [
    ("ADANIENT", &[action(date(2025, 11, 17), 0.96949)]),
    ("ADANIPOWER", &[action(date(2025, 9, 22), 0.2)]),
    ("HDFCBANK", &[action(date(2025, 8, 26), 0.5)]),
    ("INDUSTOWER", &[action(date(2026, 8, 10), 0.96373)]),
    (
        "ITC",
        &[
            action(date(2025, 1, 6), 0.86491),
            action(date(2026, 2, 4), 0.97946),
            action(date(2026, 5, 27), 0.97349),
        ],
    ),
    (
        "LICI",
        &[
            action(date(2026, 5, 29), 0.5),
            action(date(2026, 6, 25), 0.97709),
        ],
    ),
    ("MOTHERSON", &[action(date(2025, 7, 18), 0.66667)]),
    ("RELIANCE", &[action(date(2024, 10, 28), 0.5)]),
    ("TATAMOTORS", &[action(date(2025, 10, 14), 0.6885)]),
    (
        "VEDL",
        &[
            action(date(2024, 9, 10), 0.95655),
            action(date(2025, 8, 26), 0.96445),
            action(date(2026, 4, 30), 0.5234),
        ],
    ),
];

pub fn legacy_series(key: &str) -> Option<LegacySeries> {
    LEGACY_SERIES
        .iter()
        .find(|(symbol, _)| *symbol == key)
        .map(|(_, series)| *series)
}

fn adjustments(key: &str) -> &'static [CorporateAction] {
    KITE_ADJUSTMENTS
        .iter()
        .find(|(symbol, _)| *symbol == key)
        .map_or(&[], |(_, actions)| *actions)
}

/// Python's `(symbol or "").strip().upper()`.
fn symbol_key(symbol: Option<&str>) -> String {
    symbol.unwrap_or("").trim().to_uppercase()
}

/// `_restore_traded_prices`: undoes Kite's corporate-action scaling so stored prices match what
/// traded, and drops a `LEGACY_SERIES` symbol's candles after its last day. Symbols in neither
/// table pass through unchanged.
pub fn restore_traded_prices(symbol: Option<&str>, candles: Vec<Candle>) -> Vec<Candle> {
    let key = symbol_key(symbol);
    let legacy = legacy_series(&key);
    let actions = adjustments(&key);
    if legacy.is_none() && actions.is_empty() {
        return candles;
    }
    candles
        .into_iter()
        .filter(|c| legacy.is_none_or(|l| c.date <= l.last_date))
        .map(|c| unscale(c, actions))
        .collect()
}

/// `_unscale`: divides open/high/low/close by the product of the factors of every action
/// after the candle's date, rounded to 2 places.
fn unscale(candle: Candle, actions: &[CorporateAction]) -> Candle {
    let divisor = actions
        .iter()
        .filter(|a| candle.date < a.ex_date)
        .fold(1.0_f64, |product, a| product * a.kite_factor);
    if divisor == 1.0 {
        return candle;
    }
    Candle {
        open: py_round(candle.open / divisor, 2),
        high: py_round(candle.high / divisor, 2),
        low: py_round(candle.low / divisor, 2),
        close: py_round(candle.close / divisor, 2),
        ..candle
    }
}

/// The graceful-cancel flag of the two Kite job kinds (Python's module-level `_cancel_event`).
#[derive(Clone, Debug, Default)]
pub struct CancelFlag(Arc<AtomicBool>);

impl CancelFlag {
    /// `cancel_sync`.
    pub fn cancel(&self) {
        self.0.store(true, Ordering::SeqCst);
    }

    /// `reset_cancel`.
    pub fn reset(&self) {
        self.0.store(false, Ordering::SeqCst);
    }

    pub fn is_set(&self) -> bool {
        self.0.load(Ordering::SeqCst)
    }
}

/// `_wait_turn`: sleeps until `INSTRUMENT_INTERVAL` has passed since `last_start` (`None` =
/// never started) and returns the new start time.
pub async fn wait_turn(last_start: Option<Instant>) -> Instant {
    if let Some(last) = last_start {
        tokio::time::sleep_until(last + INSTRUMENT_INTERVAL).await;
    }
    Instant::now()
}

/// One trade fill and that day's stored price range: (symbol, date, price, low, high).
pub type Fill = (Option<String>, NaiveDate, f64, f64, f64);

/// `describe_price_mismatches`: one line per symbol with at least one fill outside
/// `[low, high]` widened by `FILL_RANGE_TOLERANCE`, in order of each symbol's first miss.
pub fn describe_price_mismatches(fills: &[Fill]) -> Vec<String> {
    let mut total: HashMap<Option<&str>, usize> = HashMap::new();
    let mut misses: Vec<(Option<&str>, Vec<&Fill>)> = Vec::new();
    for fill in fills {
        let (symbol, _, price, low, high) = fill;
        let symbol = symbol.as_deref();
        *total.entry(symbol).or_default() += 1;
        let inside = low * (1.0 - FILL_RANGE_TOLERANCE) <= *price
            && *price <= high * (1.0 + FILL_RANGE_TOLERANCE);
        if !inside {
            match misses.iter_mut().find(|(s, _)| *s == symbol) {
                Some((_, outside)) => outside.push(fill),
                None => misses.push((symbol, vec![fill])),
            }
        }
    }
    misses
        .into_iter()
        .map(|(symbol, outside)| {
            let (_, d, price, low, high) = outside[0];
            format!(
                "{}: {} of {} fills outside Kite's day range (e.g. {} fill {price:.2} vs \
                 {low:.2}–{high:.2}) — Kite likely rescaled history for a corporate action; \
                 add it to KITE_ADJUSTMENTS",
                symbol.unwrap_or("None"),
                outside.len(),
                total[&symbol],
                iso_date(*d),
            )
        })
        .collect()
}

/// `resolve_instrument_tokens` / `resolve_index_tokens`: `{resolved, already_had, unresolved}`.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct TokenResolution {
    pub resolved: usize,
    pub already_had: usize,
    pub unresolved: Vec<String>,
}

/// One entry of `per_instrument` in the price-history result.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct InstrumentSync {
    pub symbol: String,
    pub rows_added: u64,
    pub latest_price_date: Option<String>,
}

/// `sync_price_history`'s result.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct PriceHistorySync {
    pub instruments_synced: usize,
    pub rows_added: u64,
    pub latest_price_date: Option<String>,
    pub resolved_tokens: usize,
    pub unresolved: Vec<String>,
    pub failed: Vec<String>,
    pub no_data: Vec<String>,
    pub per_instrument: Vec<InstrumentSync>,
    pub price_mismatches: Vec<String>,
}

/// `sync_index_history`'s result.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct IndexHistorySync {
    pub instruments_synced: usize,
    pub rows_added: u64,
}

/// `_sync_one`'s result: `{rows_added, latest_price_date, error?, no_data?}`.
#[derive(Debug, Default)]
struct SyncOutcome {
    rows_added: u64,
    latest_price_date: Option<NaiveDate>,
    error: Option<String>,
    no_data: bool,
}

/// Python's truthiness of `kite_instrument_token` (NULL and 0 both mean "no token").
fn has_token(instrument: &Instrument) -> bool {
    instrument.kite_instrument_token.is_some_and(|t| t != 0)
}

/// Python's `tradingsymbol or "?"`.
fn display_symbol(instrument: &Instrument) -> &str {
    instrument
        .tradingsymbol
        .as_deref()
        .filter(|s| !s.is_empty())
        .unwrap_or("?")
}

/// Python's `a or b or …` over optional tokens: the first non-zero one, else the last.
fn first_truthy(candidates: &[Option<i64>]) -> Option<i64> {
    candidates
        .iter()
        .copied()
        .find(|t| t.is_some_and(|t| t != 0))
        .unwrap_or(candidates[candidates.len() - 1])
}

/// `{(tradingsymbol, exchange): instrument_token}` over the dump, the last row winning, as the
/// Python dict comprehension builds it. Rows missing a field or with a non-integer token are
/// skipped.
fn tokens_by_symbol_and_exchange(dump: &InstrumentsDump) -> HashMap<(String, String), i64> {
    let mut by_key = HashMap::new();
    for row in &dump.rows {
        let symbol = dump.get(row, "tradingsymbol").unwrap_or("").trim();
        let exchange = dump.get(row, "exchange").unwrap_or("").trim();
        let token = dump.get(row, "instrument_token").unwrap_or("");
        if symbol.is_empty() || exchange.is_empty() || token.is_empty() {
            continue;
        }
        if let Ok(token) = token.trim().parse::<i64>() {
            by_key.insert((symbol.to_string(), exchange.to_string()), token);
        }
    }
    by_key
}

/// `_traded_equity_instruments`: every STOCK/BOND/ETF/INDEX instrument ever traded, including
/// sold-out ones, in the database's order (no `ORDER BY`, like Python).
async fn traded_equity_instruments(conn: &mut PgConnection) -> AppResult<Vec<Instrument>> {
    Ok(sqlx::query_as(sqlx::AssertSqlSafe(format!(
        "SELECT {INSTRUMENT_COLUMNS} FROM instruments \
         WHERE instruments.id IN (SELECT DISTINCT trades.instrument_id FROM trades) \
         AND instruments.instrument_type IN ('STOCK', 'BOND', 'ETF', 'INDEX')"
    )))
    .fetch_all(conn)
    .await?)
}

/// Writes resolved tokens in one transaction, in primary-key order as the ORM flushes them.
async fn store_tokens(conn: &mut PgConnection, mut tokens: Vec<(i32, i64)>) -> AppResult<()> {
    tokens.sort_by_key(|(id, _)| *id);
    let mut tx = conn.begin().await?;
    let updated_at = now_ist();
    for (id, token) in tokens {
        let token = i32::try_from(token)
            .map_err(|_| AppError::Internal(format!("value out of int32 range: {token}")))?;
        sqlx::query(
            "UPDATE instruments SET kite_instrument_token = $2, updated_at = $3 \
             WHERE instruments.id = $1",
        )
        .bind(id)
        .bind(token)
        .bind(updated_at)
        .execute(&mut *tx)
        .await?;
    }
    tx.commit().await?;
    Ok(())
}

/// `resolve_instrument_tokens`: fills `kite_instrument_token` for every traded equity that
/// lacks one, from Kite's instruments dump by (symbol, exchange — default NSE), falling back to
/// BSE; a `LEGACY_SERIES` symbol takes its fixed token. The dump is fetched only when needed.
pub async fn resolve_instrument_tokens(
    conn: &mut PgConnection,
    kite: &KiteClient,
) -> AppResult<TokenResolution> {
    let instruments = traded_equity_instruments(conn).await?;
    let needed: Vec<&Instrument> = instruments.iter().filter(|i| !has_token(i)).collect();
    let already_had = instruments.len() - needed.len();
    if needed.is_empty() {
        return Ok(TokenResolution {
            resolved: 0,
            already_had,
            unresolved: Vec::new(),
        });
    }

    let dump = kite
        .get_instruments_dump()
        .await
        .map_err(AppError::Upstream)?;
    let by_key = tokens_by_symbol_and_exchange(&dump);
    let mut tokens = Vec::new();
    let mut unresolved = Vec::new();
    for instrument in needed {
        let symbol = instrument.tradingsymbol.as_deref().unwrap_or("").trim();
        let exchange = instrument.exchange.as_deref().unwrap_or("NSE").trim();
        let token = match legacy_series(&symbol.to_uppercase()) {
            Some(legacy) => Some(legacy.token),
            None => first_truthy(&[
                by_key
                    .get(&(symbol.to_string(), exchange.to_string()))
                    .copied(),
                by_key
                    .get(&(symbol.to_string(), "BSE".to_string()))
                    .copied(),
            ]),
        };
        match token {
            Some(token) => tokens.push((instrument.id, token)),
            None => unresolved.push(format!(
                "{} ({exchange})",
                if symbol.is_empty() { "?" } else { symbol }
            )),
        }
    }
    let resolved = tokens.len();
    store_tokens(conn, tokens).await?;
    Ok(TokenResolution {
        resolved,
        already_had,
        unresolved,
    })
}

/// `ensure_index_instruments`: finds or creates the `INDEX_INSTRUMENTS` rows, in that order.
/// More than one match for an entry is an error, like `scalar_one_or_none()`.
pub async fn ensure_index_instruments(conn: &mut PgConnection) -> AppResult<Vec<Instrument>> {
    let mut tx = conn.begin().await?;
    let mut instruments = Vec::new();
    for (symbol, exchange, name) in INDEX_INSTRUMENTS {
        let mut found: Vec<Instrument> = sqlx::query_as(sqlx::AssertSqlSafe(format!(
            "SELECT {INSTRUMENT_COLUMNS} FROM instruments \
             WHERE instruments.tradingsymbol = $1 AND instruments.exchange = $2 \
             AND instruments.instrument_type = $3"
        )))
        .bind(symbol)
        .bind(exchange)
        .bind("INDEX")
        .fetch_all(&mut *tx)
        .await?;
        if found.len() > 1 {
            return Err(AppError::Internal(
                "Multiple rows were found when one or none was required".into(),
            ));
        }
        let instrument = match found.pop() {
            Some(instrument) => instrument,
            None => {
                let now = now_ist();
                sqlx::query_as(sqlx::AssertSqlSafe(format!(
                    "INSERT INTO instruments (isin, tradingsymbol, exchange, instrument_type, \
                     name, created_at, updated_at) VALUES (NULL, $1, $2, 'INDEX', $3, $4, $4) \
                     RETURNING {INSTRUMENT_COLUMNS}"
                )))
                .bind(symbol)
                .bind(exchange)
                .bind(name)
                .bind(now)
                .fetch_one(&mut *tx)
                .await?
            }
        };
        instruments.push(instrument);
    }
    tx.commit().await?;
    Ok(instruments)
}

/// `resolve_index_tokens`: fills `kite_instrument_token` for the index rows from the dump's
/// `INDICES` segment, matched on the exact tradingsymbol (any exchange, the last row winning).
pub async fn resolve_index_tokens(
    conn: &mut PgConnection,
    kite: &KiteClient,
) -> AppResult<TokenResolution> {
    let instruments = ensure_index_instruments(conn).await?;
    let needed: Vec<&Instrument> = instruments.iter().filter(|i| !has_token(i)).collect();
    let already_had = instruments.len() - needed.len();
    if needed.is_empty() {
        return Ok(TokenResolution {
            resolved: 0,
            already_had,
            unresolved: Vec::new(),
        });
    }

    let dump = kite
        .get_instruments_dump()
        .await
        .map_err(AppError::Upstream)?;
    let mut index_tokens: HashMap<&str, i64> = HashMap::new();
    for row in &dump.rows {
        let segment = dump.get(row, "segment").unwrap_or("").trim();
        let symbol = dump.get(row, "tradingsymbol").unwrap_or("").trim();
        let token = dump.get(row, "instrument_token").unwrap_or("");
        if segment == "INDICES"
            && !symbol.is_empty()
            && !token.is_empty()
            && let Ok(token) = token.trim().parse::<i64>()
        {
            index_tokens.insert(symbol, token);
        }
    }

    let mut tokens = Vec::new();
    let mut unresolved = Vec::new();
    for instrument in needed {
        let symbol = instrument.tradingsymbol.as_deref().unwrap_or("").trim();
        match index_tokens.get(symbol) {
            Some(token) => tokens.push((instrument.id, *token)),
            None => unresolved.push(symbol.to_string()),
        }
    }
    let resolved = tokens.len();
    store_tokens(conn, tokens).await?;
    Ok(TokenResolution {
        resolved,
        already_had,
        unresolved,
    })
}

async fn earliest_trade_date(
    conn: &mut PgConnection,
    instrument_id: i32,
) -> AppResult<Option<NaiveDate>> {
    Ok(sqlx::query_scalar(
        "SELECT min(trades.trade_date) FROM trades WHERE trades.instrument_id = $1",
    )
    .bind(instrument_id)
    .fetch_one(conn)
    .await?)
}

/// The earliest and latest stored `price_date` of an instrument.
async fn stored_price_range(
    conn: &mut PgConnection,
    instrument_id: i32,
) -> AppResult<(Option<NaiveDate>, Option<NaiveDate>)> {
    Ok(sqlx::query_as(
        "SELECT min(price_history.price_date), max(price_history.price_date) \
         FROM price_history WHERE price_history.instrument_id = $1",
    )
    .bind(instrument_id)
    .fetch_one(conn)
    .await?)
}

/// `_upsert_candles`: writes day candles to `price_history`, overwriting any row for the date.
/// Returns the rows written. Duplicate dates in one batch are a database error, as in Python.
async fn upsert_candles(
    conn: &mut PgConnection,
    instrument_id: i32,
    candles: &[Candle],
) -> AppResult<u64> {
    let mut rows_written = 0;
    for batch in candles.chunks(UPSERT_BATCH_ROWS) {
        let dates: Vec<NaiveDate> = batch.iter().map(|c| c.date).collect();
        let column = |field: fn(&Candle) -> f64| -> Vec<String> {
            batch.iter().map(|c| exact_decimal(field(c))).collect()
        };
        rows_written += sqlx::query(
            "INSERT INTO price_history (instrument_id, price_date, open, high, low, close, created_at) \
             SELECT $1, d, o, h, l, c, $7 \
             FROM UNNEST($2::date[], $3::numeric[], $4::numeric[], $5::numeric[], $6::numeric[]) \
             AS v(d, o, h, l, c) \
             ON CONFLICT (instrument_id, price_date) DO UPDATE SET open = excluded.open, \
             high = excluded.high, low = excluded.low, close = excluded.close",
        )
        .bind(instrument_id)
        .bind(&dates)
        .bind(column(|c| c.open))
        .bind(column(|c| c.high))
        .bind(column(|c| c.low))
        .bind(column(|c| c.close))
        .bind(now_ist())
        .execute(&mut *conn)
        .await?
        .rows_affected();
    }
    Ok(rows_written)
}

/// `_fetch_range`: candles for `[start, end]` in `KITE_DAY_CANDLE_CAP`-day windows. `Err` is the
/// raw Kite message of the first failed window.
async fn fetch_range(
    kite: &KiteClient,
    api_key: &str,
    access_token: &str,
    token: i64,
    start: NaiveDate,
    end: NaiveDate,
    progress: &Progress,
) -> Result<Vec<Candle>, String> {
    let mut candles = Vec::new();
    let mut cursor = start;
    let n_windows = ((end - start).num_days().div_euclid(KITE_DAY_CANDLE_CAP) + 1).max(1);
    let mut win_idx = 0;
    while cursor <= end {
        win_idx += 1;
        let window_end = (cursor + chrono::Duration::days(KITE_DAY_CANDLE_CAP - 1)).min(end);
        progress.log(format!(
            "Fetching window {win_idx}/{n_windows}: {} → {}…",
            iso_date(cursor),
            iso_date(window_end)
        ));
        let chunk = kite
            .get_historical_candles(api_key, access_token, token, cursor, window_end, "day")
            .await?;
        progress.log(format!("  → {} candle(s) received", chunk.len()));
        candles.extend(chunk);
        cursor = window_end + chrono::Duration::days(1);
    }
    Ok(candles)
}

/// `_sync_one`: fetches an instrument's candles from 4 days before its latest stored price
/// (or from `backfill_start`, else 10 days before its first trade) to today, plus the gap back
/// to `backfill_start` (default `HISTORY_START`), and upserts them.
async fn sync_one(
    conn: &mut PgConnection,
    kite: &KiteClient,
    api_key: &str,
    access_token: &str,
    instrument: &Instrument,
    backfill_start: Option<NaiveDate>,
) -> AppResult<SyncOutcome> {
    let (earliest_stored, latest_stored) = stored_price_range(conn, instrument.id).await?;
    let today = today();
    let floor = backfill_start.unwrap_or(HISTORY_START);

    let forward_start = match (latest_stored, backfill_start) {
        (Some(latest), _) => latest - chrono::Duration::days(4),
        (None, Some(start)) => start,
        (None, None) => match earliest_trade_date(conn, instrument.id).await? {
            Some(first) => (first - chrono::Duration::days(10)).min(floor),
            None => return Ok(SyncOutcome::default()),
        },
    };
    if forward_start > today {
        return Ok(SyncOutcome {
            latest_price_date: latest_stored,
            ..SyncOutcome::default()
        });
    }

    let token = instrument.kite_instrument_token.map_or(0, i64::from);
    let silent = Progress::silent();
    let mut candles = match fetch_range(
        kite,
        api_key,
        access_token,
        token,
        forward_start,
        today,
        &silent,
    )
    .await
    {
        Ok(candles) => candles,
        Err(error) => {
            return Ok(SyncOutcome {
                error: Some(format!("kite: {error}")),
                ..SyncOutcome::default()
            });
        }
    };
    if let Some(earliest) = earliest_stored
        && earliest > floor
    {
        let backward_end = earliest - chrono::Duration::days(1);
        if backward_end >= floor {
            match fetch_range(
                kite,
                api_key,
                access_token,
                token,
                floor,
                backward_end,
                &silent,
            )
            .await
            {
                Ok(back) => candles.extend(back),
                Err(error) => {
                    return Ok(SyncOutcome {
                        error: Some(format!("kite: {error}")),
                        ..SyncOutcome::default()
                    });
                }
            }
        }
    }

    let candles = restore_traded_prices(instrument.tradingsymbol.as_deref(), candles);
    if candles.is_empty() {
        // Common for G-secs and illiquid bonds; reported apart from failures.
        return Ok(SyncOutcome {
            latest_price_date: latest_stored,
            no_data: latest_stored.is_none(),
            ..SyncOutcome::default()
        });
    }

    // Forward candles come first and win; the forward and backward ranges can overlap.
    let mut seen = std::collections::HashSet::new();
    let candles: Vec<Candle> = candles
        .into_iter()
        .filter(|c| seen.insert(c.date))
        .collect();
    let rows_added = upsert_candles(conn, instrument.id, &candles).await?;
    Ok(SyncOutcome {
        rows_added,
        latest_price_date: candles.iter().map(|c| c.date).max(),
        ..SyncOutcome::default()
    })
}

/// `find_price_mismatches`: symbols where a fill lies outside that day's stored price range —
/// the sign that Kite rescaled history for a corporate action missing from `KITE_ADJUSTMENTS`.
pub async fn find_price_mismatches(pool: &PgPool) -> AppResult<Vec<String>> {
    let rows: Vec<(Option<String>, NaiveDate, Decimal, Decimal, Decimal)> = sqlx::query_as(
        "SELECT instruments.tradingsymbol, trades.trade_date, trades.price, price_history.low, \
         price_history.high \
         FROM trades JOIN instruments ON instruments.id = trades.instrument_id \
         JOIN price_history ON price_history.instrument_id = trades.instrument_id \
         AND price_history.price_date = trades.trade_date \
         WHERE instruments.instrument_type IN ('STOCK', 'BOND', 'ETF') AND trades.price > 0 \
         AND price_history.low IS NOT NULL AND price_history.high IS NOT NULL \
         ORDER BY instruments.tradingsymbol, trades.trade_date",
    )
    .fetch_all(pool)
    .await?;
    let fills: Vec<Fill> = rows
        .into_iter()
        .map(|(symbol, d, price, low, high)| (symbol, d, to_f64(price), to_f64(low), to_f64(high)))
        .collect();
    Ok(describe_price_mismatches(&fills))
}

/// `sync_price_history`: resolves missing tokens, then pulls history for every equity ever
/// traded, one instrument per `INSTRUMENT_INTERVAL`, until done or cancelled. The upserts
/// commit together at the end; then the USD/INR rate is refreshed (best effort) and fills
/// outside the stored day range are reported.
pub async fn sync_price_history(
    pool: &PgPool,
    kite: &KiteClient,
    cancel: &CancelFlag,
    progress: &Progress,
) -> AppResult<PriceHistorySync> {
    cancel.reset();
    let (config, access_token) = usable_config(pool).await?;
    progress.log("Resolving instrument tokens…");
    let mut conn = pool.acquire().await?;
    let resolved = resolve_instrument_tokens(&mut conn, kite).await?;
    if resolved.resolved > 0 {
        progress.log(format!("Resolved {} new token(s)", resolved.resolved));
    }
    let instruments = traded_equity_instruments(&mut conn).await?;
    let total = instruments.len();
    progress.log(format!("Syncing {total} instrument(s)…"));

    let mut per_instrument = Vec::new();
    let mut failed = Vec::new();
    let mut no_data = Vec::new();
    let mut rows_added = 0;
    let mut latest_price_date: Option<NaiveDate> = None;
    let mut last_start = None;
    let mut tx = conn.begin().await?;
    for (idx, instrument) in instruments.iter().enumerate() {
        let idx = idx + 1;
        if cancel.is_set() {
            progress.log("⏹ Sync halted by user.");
            break;
        }
        let symbol = display_symbol(instrument);
        if !has_token(instrument) {
            failed.push(format!(
                "{symbol}: no Kite token (not found in instruments dump)"
            ));
            progress.log(format!("[{idx}/{total}] {symbol} — skipped (no token)"));
            continue;
        }

        last_start = Some(wait_turn(last_start).await);
        let outcome = sync_one(
            &mut tx,
            kite,
            &config.api_key,
            &access_token,
            instrument,
            Some(HISTORY_START),
        )
        .await?;
        if let Some(error) = outcome.error {
            failed.push(format!("{symbol}: {error}"));
            progress.log(format!("[{idx}/{total}] {symbol} — error: {error}"));
            continue;
        }
        if outcome.no_data {
            no_data.push(format!("{symbol} ({})", instrument.instrument_type));
            progress.log(format!("[{idx}/{total}] {symbol} — no data from Kite"));
            continue;
        }

        rows_added += outcome.rows_added;
        per_instrument.push(InstrumentSync {
            symbol: symbol.to_string(),
            rows_added: outcome.rows_added,
            latest_price_date: outcome.latest_price_date.map(iso_date),
        });
        let mut message = format!("[{idx}/{total}] {symbol} — +{} row(s)", outcome.rows_added);
        if let Some(latest) = outcome.latest_price_date {
            if latest_price_date.is_none_or(|current| latest > current) {
                latest_price_date = Some(latest);
            }
            message.push_str(&format!(" (latest: {})", iso_date(latest)));
        }
        progress.log(message);
    }
    tx.commit().await?;
    drop(conn);

    if let Err(error) = refresh_usdinr_rate(pool, kite).await {
        tracing::info!(%error, "USD/INR refresh after price sync skipped");
    }
    let price_mismatches = find_price_mismatches(pool).await?;
    for line in &price_mismatches {
        progress.log(format!("⚠ {line}"));
    }

    Ok(PriceHistorySync {
        instruments_synced: per_instrument.len(),
        rows_added,
        latest_price_date: latest_price_date.map(iso_date),
        resolved_tokens: resolved.resolved,
        unresolved: resolved.unresolved,
        failed,
        no_data,
        per_instrument,
        price_mismatches,
    })
}

/// `sync_index_history`: daily history for every `INDEX_INSTRUMENTS` row, apart from the traded
/// instruments. Does not reset the cancel flag (the job runner does).
pub async fn sync_index_history(
    pool: &PgPool,
    kite: &KiteClient,
    cancel: &CancelFlag,
    progress: &Progress,
) -> AppResult<IndexHistorySync> {
    let (config, access_token) = usable_config(pool).await?;
    let mut conn = pool.acquire().await?;
    let tokens = resolve_index_tokens(&mut conn, kite).await?;
    if tokens.resolved > 0 {
        progress.log(format!("Index tokens resolved: {} new", tokens.resolved));
    }
    if !tokens.unresolved.is_empty() {
        progress.log(format!(
            "Index tokens unresolved: {}",
            tokens.unresolved.join(", ")
        ));
    }
    let instruments = ensure_index_instruments(&mut conn).await?;
    let total = instruments.len();

    let mut rows_added = 0;
    let mut instruments_synced = 0;
    let mut last_start = None;
    let mut tx = conn.begin().await?;
    for (idx, instrument) in instruments.iter().enumerate() {
        let idx = idx + 1;
        if cancel.is_set() {
            progress.log("⏹ Index sync halted by user.");
            break;
        }
        let symbol = display_symbol(instrument);
        if !has_token(instrument) {
            progress.log(format!("[{idx}/{total}] {symbol} — skipped (no token)"));
            continue;
        }

        last_start = Some(wait_turn(last_start).await);
        let outcome = sync_one(
            &mut tx,
            kite,
            &config.api_key,
            &access_token,
            instrument,
            Some(HISTORY_START),
        )
        .await?;
        if let Some(error) = outcome.error {
            progress.log(format!("[{idx}/{total}] {symbol} — error: {error}"));
            continue;
        }

        rows_added += outcome.rows_added;
        instruments_synced += 1;
        let latest = outcome
            .latest_price_date
            .map_or(String::new(), |d| format!(" (latest: {})", iso_date(d)));
        progress.log(format!(
            "[{idx}/{total}] {symbol} — +{} row(s){latest}",
            outcome.rows_added
        ));
    }
    tx.commit().await?;
    Ok(IndexHistorySync {
        instruments_synced,
        rows_added,
    })
}

/// `_resolve_ticker_token`: the instrument's cached token, else its `LEGACY_SERIES` token, else
/// the dump's token for (symbol, exchange — default NSE), then NSE, then BSE. `Ok(Err(..))` is
/// the "not found" message; a failed dump download is an error.
async fn resolve_ticker_token(
    kite: &KiteClient,
    instrument: &Instrument,
) -> AppResult<Result<i64, String>> {
    if let Some(token) = instrument.kite_instrument_token.filter(|t| *t != 0) {
        return Ok(Ok(i64::from(token)));
    }
    if let Some(legacy) = legacy_series(&symbol_key(instrument.tradingsymbol.as_deref())) {
        return Ok(Ok(legacy.token));
    }

    let dump = kite
        .get_instruments_dump()
        .await
        .map_err(AppError::Upstream)?;
    let symbol = instrument.tradingsymbol.as_deref().unwrap_or("").trim();
    let preferred = instrument.exchange.as_deref().unwrap_or("NSE").trim();
    let by_key = tokens_by_symbol_and_exchange(&dump);
    let lookup = |exchange: &str| {
        by_key
            .get(&(symbol.to_string(), exchange.to_string()))
            .copied()
    };
    Ok(
        first_truthy(&[lookup(preferred), lookup("NSE"), lookup("BSE")])
            .ok_or_else(|| format!("'{symbol}' not found in Kite's instruments dump")),
    )
}

/// `fetch_ohlc_for_ticker`: day candles from Kite for one traded ticker between `start_date`
/// and `end_date` (default today), written to `price_history`. Problems the user can fix come
/// back as `{"error": …}` results; a missing config or token, or a failed dump download, is an
/// error. The result is a JSON object because its shape varies, as in Python.
pub async fn fetch_ohlc_for_ticker(
    pool: &PgPool,
    kite: &KiteClient,
    ticker: &str,
    start_date: NaiveDate,
    end_date: Option<NaiveDate>,
    skip_token_check: bool,
    progress: &Progress,
) -> AppResult<Value> {
    let ticker_clean = ticker.trim().to_uppercase();
    if ticker_clean.is_empty() {
        return Ok(json!({"error": "Ticker is required"}));
    }
    let end = end_date.unwrap_or_else(today);
    if end < start_date {
        return Ok(json!({
            "error": format!("End date {} is before start date {}", iso_date(end), iso_date(start_date))
        }));
    }

    // The ticker must belong to an instrument with at least one trade.
    let mut candidates: Vec<Instrument> = sqlx::query_as(sqlx::AssertSqlSafe(format!(
        "SELECT {INSTRUMENT_COLUMNS} FROM instruments \
         WHERE instruments.id IN (SELECT DISTINCT trades.instrument_id FROM trades) \
         AND upper(instruments.tradingsymbol) = $1"
    )))
    .bind(&ticker_clean)
    .fetch_all(pool)
    .await?;
    if candidates.is_empty() {
        return Ok(json!({
            "error": format!(
                "No traded instrument found with ticker '{ticker_clean}'. \
                 Add a trade for this symbol first, or use manual CSV upload."
            )
        }));
    }
    // Several listings (e.g. NSE and BSE): the one with the most trades, ties in database order.
    if candidates.len() > 1 {
        let ids: Vec<i32> = candidates.iter().map(|c| c.id).collect();
        let counts: HashMap<Option<i32>, i64> = sqlx::query_as(
            "SELECT trades.instrument_id, count(*) AS count_1 FROM trades \
             WHERE trades.instrument_id = ANY($1) GROUP BY trades.instrument_id",
        )
        .bind(&ids)
        .fetch_all(pool)
        .await?
        .into_iter()
        .collect();
        candidates
            .sort_by_key(|c| std::cmp::Reverse(counts.get(&Some(c.id)).copied().unwrap_or(0)));
    }
    let instrument = &candidates[0];
    let symbol = instrument.tradingsymbol.as_deref();
    progress.log(format!(
        "Instrument: {} (id={})",
        symbol.unwrap_or("None"),
        instrument.id
    ));

    let (config, access_token) = usable_config(pool).await?;
    let token = match instrument.kite_instrument_token.filter(|t| *t != 0) {
        Some(token) if skip_token_check => {
            progress.log(format!("Using cached token {token} (dump check skipped)"));
            i64::from(token)
        }
        _ => {
            progress.log(if skip_token_check {
                "No cached token — falling back to Kite dump resolution…"
            } else {
                "Resolving instrument token from Kite dump…"
            });
            let token = match resolve_ticker_token(kite, instrument).await? {
                Ok(token) => token,
                Err(error) => return Ok(json!({"error": error, "symbol": symbol})),
            };
            if !has_token(instrument) {
                store_tokens(&mut *pool.acquire().await?, vec![(instrument.id, token)]).await?;
            }
            progress.log(format!("Token resolved: {token}"));
            token
        }
    };

    let candles = match fetch_range(
        kite,
        &config.api_key,
        &access_token,
        token,
        start_date,
        end,
        progress,
    )
    .await
    {
        Ok(candles) => candles,
        Err(error) => {
            return Ok(json!({
                "error": format!("Kite fetch failed: {error}"),
                "symbol": symbol,
                "requested_start": iso_date(start_date),
                "requested_end": iso_date(end),
            }));
        }
    };

    let candles = restore_traded_prices(symbol, candles);
    if candles.is_empty() {
        return Ok(json!({
            "symbol": symbol,
            "isin": instrument.isin,
            "requested_start": iso_date(start_date),
            "requested_end": iso_date(end),
            "rows_added": 0,
            "rows_in_response": 0,
            "actual_start": null,
            "actual_end": null,
            "no_data": true,
        }));
    }

    let mut tx = pool.begin().await?;
    let rows_added = upsert_candles(&mut tx, instrument.id, &candles).await?;
    tx.commit().await?;
    let first = candles.iter().map(|c| c.date).min().map(iso_date);
    let last = candles.iter().map(|c| c.date).max().map(iso_date);
    Ok(json!({
        "symbol": symbol,
        "isin": instrument.isin,
        "requested_start": iso_date(start_date),
        "requested_end": iso_date(end),
        "rows_added": rows_added,
        "rows_in_response": candles.len(),
        "actual_start": first,
        "actual_end": last,
        "no_data": false,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn candle(d: NaiveDate, price: f64) -> Candle {
        Candle {
            date: d,
            open: price,
            high: price,
            low: price,
            close: price,
            volume: 1,
        }
    }

    fn fill(symbol: &str, d: NaiveDate, price: f64, low: f64, high: f64) -> Fill {
        (Some(symbol.to_string()), d, price, low, high)
    }

    #[tokio::test]
    async fn starts_are_spaced_by_interval() {
        let mut starts = Vec::new();
        let mut last_start = None;
        for _ in 0..4 {
            let start = wait_turn(last_start).await;
            starts.push(start);
            last_start = Some(start);
        }
        for pair in starts.windows(2) {
            let gap = (pair[1] - pair[0]).as_secs_f64();
            assert!((0.49..0.6).contains(&gap), "gap {gap}");
        }
    }

    #[tokio::test]
    async fn slow_instrument_does_not_add_extra_wait() {
        let last_start = Instant::now() - INSTRUMENT_INTERVAL * 2;
        let before = Instant::now();
        wait_turn(Some(last_start)).await;
        assert!(before.elapsed() < Duration::from_millis(50));
    }

    #[test]
    fn legacy_prices_divided_by_kite_factor() {
        // Kite's 2024-03-14 TATAMOTORS close; the user's fills that day were 965.40–967.50.
        let out = restore_traded_prices(Some("TATAMOTORS"), vec![candle(date(2024, 3, 14), 666.3)]);
        assert_eq!(out.len(), 1);
        assert_eq!(out[0].close, 967.76);
        assert_eq!(
            (out[0].open, out[0].high, out[0].low),
            (967.76, 967.76, 967.76)
        );
        assert_eq!(out[0].volume, 1);
    }

    #[test]
    fn legacy_candles_after_last_date_dropped() {
        let last = legacy_series("TATAMOTORS").unwrap().last_date;
        let candles = vec![candle(last, 454.95), candle(date(2025, 10, 14), 395.45)];
        let out = restore_traded_prices(Some("TATAMOTORS"), candles);
        assert_eq!(out.iter().map(|c| c.date).collect::<Vec<_>>(), vec![last]);
    }

    #[test]
    fn legacy_symbol_match_ignores_case_and_whitespace() {
        let out =
            restore_traded_prices(Some(" tatamotors "), vec![candle(date(2024, 3, 14), 666.3)]);
        assert_eq!(out[0].close, 967.76);
    }

    #[test]
    fn non_legacy_symbol_passes_through_unchanged() {
        let candles = vec![candle(date(2026, 1, 1), 100.0)];
        assert_eq!(
            restore_traded_prices(Some("INFY"), candles.clone()),
            candles
        );
        assert_eq!(restore_traded_prices(None, candles.clone()), candles);
    }

    #[test]
    fn tatamotors_uses_tmpv_token() {
        assert_eq!(legacy_series("TATAMOTORS").unwrap().token, 884737);
    }

    #[test]
    fn bonus_before_ex_date_restored() {
        let out = restore_traded_prices(Some("RELIANCE"), vec![candle(date(2024, 10, 25), 1316.0)]);
        assert_eq!(out[0].close, 2632.0);
    }

    #[test]
    fn candle_on_ex_date_untouched() {
        let out =
            restore_traded_prices(Some("RELIANCE"), vec![candle(date(2024, 10, 28), 1334.35)]);
        assert_eq!(out[0].close, 1334.35);
    }

    #[test]
    fn multiple_actions_compound() {
        let out = restore_traded_prices(
            Some("VEDL"),
            vec![
                candle(date(2024, 8, 1), 225.0),
                candle(date(2025, 9, 1), 225.0),
            ],
        );
        assert_eq!(
            out[0].close,
            py_round(225.0 / (0.95655 * 0.96445 * 0.5234), 2)
        );
        assert_eq!(out[1].close, py_round(225.0 / 0.5234, 2));
    }

    #[test]
    fn split_restored() {
        let out = restore_traded_prices(Some("ADANIPOWER"), vec![candle(date(2025, 6, 10), 119.2)]);
        assert_eq!(out[0].close, 596.0);
    }

    #[test]
    fn adjustments_keyed_upper_case() {
        for (key, actions) in KITE_ADJUSTMENTS {
            assert_eq!(key, key.trim().to_uppercase());
            assert!(
                actions
                    .windows(2)
                    .all(|pair| pair[0].ex_date <= pair[1].ex_date)
            );
        }
    }

    #[test]
    fn fills_inside_range_not_reported() {
        let fills = [
            fill("INFY", date(2024, 1, 2), 1500.0, 1490.0, 1510.0),
            fill("INFY", date(2024, 1, 3), 1490.0, 1490.0, 1510.0),
        ];
        assert!(describe_price_mismatches(&fills).is_empty());
    }

    #[test]
    fn fill_within_tolerance_not_reported() {
        let fills = [fill(
            "INFY",
            date(2024, 1, 2),
            1510.0 * 1.009,
            1490.0,
            1510.0,
        )];
        assert!(describe_price_mismatches(&fills).is_empty());
    }

    #[test]
    fn fill_outside_range_reported() {
        let fills = [
            fill("RELIANCE", date(2024, 4, 12), 2959.5, 1450.0, 1480.0),
            fill("RELIANCE", date(2024, 11, 11), 1275.0, 1260.0, 1290.0),
        ];
        let lines = describe_price_mismatches(&fills);
        assert_eq!(lines.len(), 1);
        assert!(lines[0].starts_with(
            "RELIANCE: 1 of 2 fills outside Kite's day range (e.g. 2024-04-12 fill 2959.50 vs 1450.00–1480.00)"
        ));
    }

    #[test]
    fn one_line_per_symbol_in_input_order() {
        let fills = [
            fill("HDFCBANK", date(2025, 1, 2), 1700.0, 850.0, 860.0),
            fill("HDFCBANK", date(2025, 1, 3), 1710.0, 855.0, 865.0),
            fill("VEDL", date(2024, 8, 1), 450.0, 225.0, 230.0),
        ];
        let lines = describe_price_mismatches(&fills);
        assert_eq!(lines.len(), 2);
        assert!(lines[0].starts_with("HDFCBANK: 2 of 2"));
        assert!(lines[1].starts_with("VEDL: 1 of 1"));
    }

    #[test]
    fn mismatch_line_matches_python_text() {
        // describe_price_mismatches([("X", date(2024, 1, 2), 100.125, 50.0, 60.005)])
        let lines =
            describe_price_mismatches(&[fill("X", date(2024, 1, 2), 100.125, 50.0, 60.005)]);
        assert_eq!(
            lines,
            vec![
                "X: 1 of 1 fills outside Kite's day range (e.g. 2024-01-02 fill 100.12 vs \
                 50.00–60.01) — Kite likely rescaled history for a corporate action; add it to \
                 KITE_ADJUSTMENTS"
                    .to_string()
            ]
        );
        // describe_price_mismatches([(None, date(2024, 1, 2), 0.125, 50.0, 60.015)])
        let lines = describe_price_mismatches(&[(None, date(2024, 1, 2), 0.125, 50.0, 60.015)]);
        assert!(lines[0].starts_with(
            "None: 1 of 1 fills outside Kite's day range (e.g. 2024-01-02 fill 0.12 vs 50.00–60.02)"
        ));
    }

    #[test]
    fn cancel_flag_sets_and_resets() {
        let flag = CancelFlag::default();
        let clone = flag.clone();
        assert!(!flag.is_set());
        clone.cancel();
        assert!(flag.is_set());
        flag.reset();
        assert!(!clone.is_set());
    }
}
