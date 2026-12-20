//! FIFO holdings engine, ported from `app/services/holdings_engine.py`.

use std::cmp::{Ordering, Reverse};
use std::collections::{HashMap, VecDeque};

use chrono::{NaiveDate, NaiveDateTime};
use rust_decimal::Decimal;
use sqlx::{PgConnection, PgPool};

use crate::error::{AppError, AppResult};
use crate::models::instrument::Instrument;
use crate::models::trade::Trade;
use crate::num::{exact_decimal, py_round, py_sum, to_f64};
use crate::schemas::portfolio::{
    Compare, DirectHoldingsResponse, HoldingRow, HoldingsQuery, HoldingsSection, Sections, SortDir,
};
use crate::schemas::trades::{QuantityDiscrepancy, Violation};
use crate::services::xirr::compute_holdings_xirr;
use crate::time::{iso_date, now_ist, today};

const TRADE_COLUMNS: &str = "id, instrument_id, trade_date, trade_type, quantity, price, amount, \
     brokerage, exchange, segment, notes, source, import_batch_id, order_id, created_at";
const INSTRUMENT_COLUMNS: &str = "id, isin, tradingsymbol, exchange, instrument_type, name, \
     amfi_scheme_code, kite_instrument_token, created_at, updated_at";

const SORT_FIELDS: [&str; 13] = [
    "symbol",
    "type",
    "qty",
    "avg_price",
    "cost",
    "ltp",
    "as_of",
    "value",
    "pnl",
    "pnl_pct",
    "xirr",
    "day_chg_pct",
    "day_chg_abs",
];

const SECTION_ORDER: [(&str, &[&str]); 3] = [
    ("Equity", &["STOCK", "ETF"]),
    ("Bonds", &["BOND"]),
    ("Mutual Funds", &["MF"]),
];

/// Instrument types whose sells must be covered by earlier buys.
const QUANTITY_CHECK_TYPES: [&str; 2] = ["STOCK", "ETF"];

/// One instrument's trades walked first-in first-out (`_fifo_ledger`). `quantity`,
/// `average_price`, `total_cost` and `realised_pnl` are rounded to 6 places; the rest are raw.
#[derive(Debug, Clone, PartialEq)]
pub struct Ledger {
    pub quantity: f64,
    pub average_price: f64,
    pub total_cost: f64,
    pub realised_pnl: f64,
    pub total_buy: f64,
    pub total_sell: f64,
    /// SELL quantity that found no open lot when it happened.
    pub unmatched_sell: f64,
    pub first_unmatched_sell_date: Option<NaiveDate>,
}

pub fn fifo_ledger(trades: &[Trade]) -> Ledger {
    let mut lots: VecDeque<(f64, f64)> = VecDeque::new();
    let mut realised_pnl = 0.0_f64;
    let mut total_buy = 0.0_f64;
    let mut total_sell = 0.0_f64;
    let mut unmatched_sell = 0.0_f64;
    let mut first_unmatched_sell_date = None;

    for trade in trades {
        let qty = to_f64(trade.quantity);
        let price = to_f64(trade.price);
        match trade.trade_type.as_str() {
            "BUY" => {
                total_buy += qty;
                lots.push_back((qty, price));
            }
            "SELL" => {
                total_sell += qty;
                let mut remaining_sell = qty;
                while remaining_sell > 0.0 {
                    let Some(&(lot_qty, lot_price)) = lots.front() else {
                        break;
                    };
                    if lot_qty <= remaining_sell {
                        realised_pnl += lot_qty * (price - lot_price);
                        remaining_sell -= lot_qty;
                        lots.pop_front();
                    } else {
                        realised_pnl += remaining_sell * (price - lot_price);
                        lots[0] = (lot_qty - remaining_sell, lot_price);
                        remaining_sell = 0.0;
                    }
                }
                if remaining_sell > 1e-9 {
                    unmatched_sell += remaining_sell;
                    first_unmatched_sell_date.get_or_insert(trade.trade_date);
                }
            }
            _ => {}
        }
    }

    let total_qty = py_sum(lots.iter().map(|&(q, _)| q));
    let total_cost = py_sum(lots.iter().map(|&(q, p)| q * p));
    let avg_price = if total_qty > 0.0 {
        total_cost / total_qty
    } else {
        0.0
    };
    Ledger {
        quantity: py_round(total_qty, 6),
        average_price: py_round(avg_price, 6),
        total_cost: py_round(total_cost, 6),
        realised_pnl: py_round(realised_pnl, 6),
        total_buy,
        total_sell,
        unmatched_sell,
        first_unmatched_sell_date,
    }
}

/// Result of `recompute_holdings`.
#[derive(Debug, Clone, PartialEq)]
pub struct Recompute {
    pub count: i64,
    pub violations: Vec<Violation>,
}

#[derive(sqlx::FromRow)]
struct CachedPrice {
    instrument_id: Option<i32>,
    last_price: Option<Decimal>,
    last_price_at: Option<NaiveDateTime>,
    kite_synced: Option<bool>,
    kite_synced_at: Option<NaiveDateTime>,
}

/// Rebuilds every holding from the trades table (`recompute_holdings`), keeping the price
/// fields that Kite/AMFI syncs wrote, and reports instruments whose sells exceed their buys.
/// Runs inside the caller's transaction; the caller commits.
pub async fn recompute_holdings(conn: &mut PgConnection) -> AppResult<Recompute> {
    let cached: Vec<CachedPrice> = sqlx::query_as(
        "SELECT instrument_id, last_price, last_price_at, kite_synced, kite_synced_at FROM holdings",
    )
    .fetch_all(&mut *conn)
    .await?;
    let price_cache: HashMap<Option<i32>, CachedPrice> =
        cached.into_iter().map(|c| (c.instrument_id, c)).collect();
    let trades: Vec<Trade> = sqlx::query_as(sqlx::AssertSqlSafe(format!(
        "SELECT {TRADE_COLUMNS} FROM trades ORDER BY instrument_id, trade_date, id"
    )))
    .fetch_all(&mut *conn)
    .await?;
    let instruments: Vec<Instrument> = sqlx::query_as(sqlx::AssertSqlSafe(format!(
        "SELECT {INSTRUMENT_COLUMNS} FROM instruments"
    )))
    .fetch_all(&mut *conn)
    .await?;
    let instruments: HashMap<i32, Instrument> =
        instruments.into_iter().map(|i| (i.id, i)).collect();

    sqlx::query("DELETE FROM holdings")
        .execute(&mut *conn)
        .await?;

    let mut count = 0;
    let mut violations = Vec::new();
    for group in trades.chunk_by(|a, b| a.instrument_id == b.instrument_id) {
        let instrument_id = group[0].instrument_id;
        let ledger = fifo_ledger(group);
        if ledger.total_sell > ledger.total_buy + 1e-6 {
            let instrument = instrument_id.and_then(|id| instruments.get(&id));
            violations.push(Violation {
                instrument_id,
                tradingsymbol: match instrument {
                    Some(i) => i.tradingsymbol.clone(),
                    None => Some(match instrument_id {
                        Some(id) => format!("#{id}"),
                        None => "#None".to_string(),
                    }),
                },
                isin: instrument.and_then(|i| i.isin.clone()),
                instrument_type: instrument
                    .map_or_else(|| "?".into(), |i| i.instrument_type.clone()),
                total_buy: py_round(ledger.total_buy, 6),
                total_sell: py_round(ledger.total_sell, 6),
                net: py_round(ledger.total_buy - ledger.total_sell, 6),
            });
        }
        if ledger.quantity <= 0.0 {
            continue;
        }

        let cached = price_cache.get(&instrument_id);
        let last_price = cached.and_then(|c| c.last_price);
        let unrealised =
            last_price.map(|p| py_round(ledger.quantity * (to_f64(p) - ledger.average_price), 6));
        sqlx::query(
            "INSERT INTO holdings (instrument_id, quantity, average_price, total_cost, last_price, \
             last_price_at, unrealised_pnl, kite_synced, kite_synced_at, updated_at) \
             VALUES ($1, $2::numeric, $3::numeric, $4::numeric, $5, $6, $7::numeric, $8, $9, $10)",
        )
        .bind(instrument_id)
        .bind(exact_decimal(ledger.quantity))
        .bind(exact_decimal(ledger.average_price))
        .bind(exact_decimal(ledger.total_cost))
        .bind(last_price)
        .bind(cached.and_then(|c| c.last_price_at))
        .bind(unrealised.map(exact_decimal))
        .bind(cached.map_or(Some(false), |c| c.kite_synced))
        .bind(cached.and_then(|c| c.kite_synced_at))
        .bind(now_ist())
        .execute(&mut *conn)
        .await?;
        count += 1;
    }
    Ok(Recompute { count, violations })
}

/// The discrepancy row for one instrument, or `None` when every sell was covered (float noise
/// up to 1e-6 is ignored). Python's response model rejects a NULL `tradingsymbol` (500).
pub fn quantity_discrepancy(
    instrument: &Instrument,
    ledger: &Ledger,
) -> AppResult<Option<QuantityDiscrepancy>> {
    if ledger.unmatched_sell <= 1e-6 {
        return Ok(None);
    }
    let tradingsymbol = instrument.tradingsymbol.clone().ok_or_else(|| {
        AppError::Internal(format!(
            "instrument {} has NULL tradingsymbol",
            instrument.id
        ))
    })?;
    Ok(Some(QuantityDiscrepancy {
        instrument_id: instrument.id,
        tradingsymbol,
        isin: instrument.isin.clone(),
        instrument_type: instrument.instrument_type.clone(),
        total_buy: py_round(ledger.total_buy, 6),
        total_sell: py_round(ledger.total_sell, 6),
        net: py_round(ledger.total_buy - ledger.total_sell, 6),
        unmatched_sell: py_round(ledger.unmatched_sell, 6),
        first_unmatched_sell_date: ledger
            .first_unmatched_sell_date
            .map(iso_date)
            .ok_or_else(|| AppError::Internal("unmatched sell without a date".into()))?,
    }))
}

/// Stocks/ETFs with sells not covered by earlier buys, sorted by symbol. Read-only.
pub async fn list_quantity_discrepancies(pool: &PgPool) -> AppResult<Vec<QuantityDiscrepancy>> {
    let instruments: Vec<Instrument> = sqlx::query_as(sqlx::AssertSqlSafe(format!(
        "SELECT {INSTRUMENT_COLUMNS} FROM instruments WHERE instrument_type = ANY($1)"
    )))
    .bind(&QUANTITY_CHECK_TYPES[..])
    .fetch_all(pool)
    .await?;
    if instruments.is_empty() {
        return Ok(Vec::new());
    }
    let ids: Vec<i32> = instruments.iter().map(|i| i.id).collect();
    let by_id: HashMap<i32, &Instrument> = instruments.iter().map(|i| (i.id, i)).collect();
    let trades: Vec<Trade> = sqlx::query_as(sqlx::AssertSqlSafe(format!(
        "SELECT {TRADE_COLUMNS} FROM trades WHERE instrument_id = ANY($1) \
         ORDER BY instrument_id, trade_date, id"
    )))
    .bind(&ids)
    .fetch_all(pool)
    .await?;

    let mut rows = Vec::new();
    for group in trades.chunk_by(|a, b| a.instrument_id == b.instrument_id) {
        let instrument = group[0]
            .instrument_id
            .and_then(|id| by_id.get(&id))
            .ok_or_else(|| AppError::Internal("trade without its instrument".into()))?;
        if let Some(row) = quantity_discrepancy(instrument, &fifo_ledger(group))? {
            rows.push(row);
        }
    }
    rows.sort_by(|a, b| a.tradingsymbol.cmp(&b.tradingsymbol));
    Ok(rows)
}

/// A holding joined to its instrument, in the order of
/// `select(Holding, Instrument).join(Instrument, ...)` (no `ORDER BY`, like Python).
#[derive(Debug, Clone, sqlx::FromRow)]
pub(crate) struct HeldInstrument {
    pub id: i32,
    pub tradingsymbol: Option<String>,
    pub instrument_type: String,
    pub isin: Option<String>,
    pub name: Option<String>,
    pub quantity: Decimal,
    pub average_price: Option<Decimal>,
    pub total_cost: Option<Decimal>,
    pub last_price: Option<Decimal>,
    pub last_price_at: Option<NaiveDateTime>,
}

pub(crate) async fn held_instruments(pool: &PgPool) -> AppResult<Vec<HeldInstrument>> {
    Ok(sqlx::query_as(
        "SELECT instruments.id, instruments.tradingsymbol, instruments.instrument_type, \
         instruments.isin, instruments.name, holdings.quantity, holdings.average_price, \
         holdings.total_cost, holdings.last_price, holdings.last_price_at \
         FROM holdings JOIN instruments ON holdings.instrument_id = instruments.id",
    )
    .fetch_all(pool)
    .await?)
}

/// Which daily series a price lookup reads.
#[derive(Debug, Clone, Copy)]
pub(crate) enum Series {
    /// `price_history` (Kite OHLC): stocks, ETFs, bonds.
    Prices,
    /// `nav_history`: mutual funds and ETF NAVs.
    Navs,
}

#[derive(Debug, Clone, sqlx::FromRow)]
pub(crate) struct DatedPrice {
    pub instrument_id: i32,
    pub price_date: NaiveDate,
    pub open: Option<Decimal>,
    pub close: Decimal,
}

/// The newest `n` rows per instrument, newest first.
pub(crate) async fn recent_prices(
    pool: &PgPool,
    series: Series,
    ids: &[i32],
    n: i64,
) -> AppResult<HashMap<i32, Vec<DatedPrice>>> {
    let sql = match series {
        Series::Prices => {
            "SELECT instrument_id, price_date, open, close FROM (SELECT instrument_id, \
             price_date, open, close, row_number() OVER (PARTITION BY instrument_id \
             ORDER BY price_date DESC) AS rn FROM price_history \
             WHERE instrument_id = ANY($1)) AS ranked WHERE rn <= $2"
        }
        Series::Navs => {
            "SELECT instrument_id, nav_date AS price_date, NULL::numeric AS open, nav AS close \
             FROM (SELECT instrument_id, nav_date, nav, row_number() OVER \
             (PARTITION BY instrument_id ORDER BY nav_date DESC) AS rn FROM nav_history \
             WHERE instrument_id = ANY($1)) AS ranked WHERE rn <= $2"
        }
    };
    let rows: Vec<DatedPrice> = sqlx::query_as(sql)
        .bind(ids)
        .bind(n)
        .fetch_all(pool)
        .await?;
    let mut by_instrument: HashMap<i32, Vec<DatedPrice>> = HashMap::new();
    for row in rows {
        by_instrument
            .entry(row.instrument_id)
            .or_default()
            .push(row);
    }
    for entries in by_instrument.values_mut() {
        entries.sort_by_key(|e| Reverse(e.price_date));
    }
    Ok(by_instrument)
}

/// The latest NAV of each ETF (`max(nav_date)` per instrument).
async fn latest_etf_navs(pool: &PgPool, ids: &[i32]) -> AppResult<HashMap<i32, (f64, NaiveDate)>> {
    let rows: Vec<(i32, NaiveDate, Decimal)> = sqlx::query_as(
        "SELECT nav_history.instrument_id, nav_history.nav_date, nav_history.nav \
         FROM nav_history JOIN (SELECT instrument_id, max(nav_date) AS max_date \
         FROM nav_history WHERE instrument_id = ANY($1) GROUP BY instrument_id) AS latest \
         ON nav_history.instrument_id = latest.instrument_id \
         AND nav_history.nav_date = latest.max_date",
    )
    .bind(ids)
    .fetch_all(pool)
    .await?;
    Ok(rows
        .into_iter()
        .map(|(id, date, nav)| (id, (to_f64(nav), date)))
        .collect())
}

/// Python's `min()` over the negative values and `max()` over the positive ones (`_range`).
fn value_range(values: impl IntoIterator<Item = Option<f64>>) -> (Option<f64>, Option<f64>) {
    let mut min_neg: Option<f64> = None;
    let mut max_pos: Option<f64> = None;
    for v in values.into_iter().flatten() {
        if v < 0.0 && min_neg.is_none_or(|m| v < m) {
            min_neg = Some(v);
        }
        if v > 0.0 && max_pos.is_none_or(|m| v > m) {
            max_pos = Some(v);
        }
    }
    (min_neg, max_pos)
}

/// `_sort_key`: values sort before `None`; strings compare lowercased.
enum SortKey {
    Text(String),
    Number(f64),
    Missing,
}

fn sort_key(row: &HoldingRow, field: &str) -> SortKey {
    let number = |v: Option<f64>| v.map_or(SortKey::Missing, SortKey::Number);
    match field {
        "symbol" => SortKey::Text(row.symbol.to_lowercase()),
        "type" => SortKey::Text(row.kind.to_lowercase()),
        "as_of" => row
            .as_of
            .as_ref()
            .map_or(SortKey::Missing, |v| SortKey::Text(v.to_lowercase())),
        "qty" => SortKey::Number(row.qty),
        "avg_price" => number(row.avg_price),
        "cost" => SortKey::Number(row.cost),
        "ltp" => number(row.ltp),
        "value" => SortKey::Number(row.value),
        "pnl" => SortKey::Number(row.pnl),
        "pnl_pct" => number(row.pnl_pct),
        "xirr" => number(row.xirr),
        "day_chg_pct" => number(row.day_chg_pct),
        _ => number(row.day_chg_abs),
    }
}

fn compare_keys(a: &SortKey, b: &SortKey) -> Ordering {
    match (a, b) {
        (SortKey::Missing, SortKey::Missing) => Ordering::Equal,
        (SortKey::Missing, _) => Ordering::Greater,
        (_, SortKey::Missing) => Ordering::Less,
        (SortKey::Text(a), SortKey::Text(b)) => a.cmp(b),
        (SortKey::Number(a), SortKey::Number(b)) => a.partial_cmp(b).unwrap_or(Ordering::Equal),
        _ => Ordering::Equal,
    }
}

/// The dashboard holdings table (`get_direct_holdings`).
pub async fn get_direct_holdings(
    pool: &PgPool,
    query: &HoldingsQuery,
) -> AppResult<DirectHoldingsResponse> {
    let sort = if SORT_FIELDS.contains(&query.sort.as_str()) {
        query.sort.as_str()
    } else {
        "symbol"
    };
    let raw = held_instruments(pool).await?;
    let xirrs = compute_holdings_xirr(pool, today()).await?;

    let non_mf_ids: Vec<i32> = raw
        .iter()
        .filter(|h| h.instrument_type != "MF")
        .map(|h| h.id)
        .collect();
    let mf_ids: Vec<i32> = raw
        .iter()
        .filter(|h| h.instrument_type == "MF")
        .map(|h| h.id)
        .collect();
    let mut latest_price_map: HashMap<i32, (f64, NaiveDate)> = HashMap::new();
    let mut prev_close_map: HashMap<i32, (f64, NaiveDate)> = HashMap::new();
    let mut today_open_map: HashMap<i32, f64> = HashMap::new();
    if !non_mf_ids.is_empty() {
        for (id, entries) in recent_prices(pool, Series::Prices, &non_mf_ids, 2).await? {
            latest_price_map.insert(id, (to_f64(entries[0].close), entries[0].price_date));
            if let Some(open) = entries[0].open {
                today_open_map.insert(id, to_f64(open));
            }
            if let Some(prev) = entries.get(1) {
                prev_close_map.insert(id, (to_f64(prev.close), prev.price_date));
            }
        }
    }
    if !mf_ids.is_empty() {
        for (id, entries) in recent_prices(pool, Series::Navs, &mf_ids, 2).await? {
            latest_price_map.insert(id, (to_f64(entries[0].close), entries[0].price_date));
            if let Some(prev) = entries.get(1) {
                prev_close_map.insert(id, (to_f64(prev.close), prev.price_date));
            }
        }
    }
    let etf_ids: Vec<i32> = raw
        .iter()
        .filter(|h| h.instrument_type == "ETF")
        .map(|h| h.id)
        .collect();
    let etf_nav = if etf_ids.is_empty() {
        HashMap::new()
    } else {
        latest_etf_navs(pool, &etf_ids).await?
    };

    let mut enriched: Vec<HoldingRow> = Vec::with_capacity(raw.len());
    for h in &raw {
        let qty = to_f64(h.quantity);
        let cost = h.total_cost.map_or(0.0, to_f64);
        let holding_ltp = h.last_price.filter(|p| !p.is_zero()).map(to_f64);
        let holding_date = h.last_price_at.map(|at| at.date());
        let (ltp, ltp_as_of) = match latest_price_map.get(&h.id) {
            Some(&(close, close_date)) => match (holding_ltp, holding_date) {
                (Some(l), Some(d)) if d >= close_date => (Some(l), holding_date),
                _ => (Some(close), Some(close_date)),
            },
            None => (holding_ltp, holding_date),
        };
        let value = match ltp {
            Some(l) if l != 0.0 => qty * l,
            _ => cost,
        };
        let pnl = value - cost;
        let pnl_pct = (cost > 0.0).then(|| pnl / cost * 100.0);
        let xirr = xirrs.get(&Some(h.id)).map(|x| x * 100.0);
        let (nav, nav_as_of, nav_premium) = match etf_nav.get(&h.id) {
            Some(&(nav, nav_date)) if h.instrument_type == "ETF" => {
                let premium = match ltp {
                    Some(l) if nav > 0.0 => Some((l - nav) / nav * 100.0),
                    _ => None,
                };
                (Some(nav), Some(nav_date), premium)
            }
            _ => (None, None, None),
        };
        let prev = prev_close_map.get(&h.id).copied();
        let ref_price = match query.compare {
            Compare::Open => today_open_map.get(&h.id).copied(),
            Compare::PrevClose => prev.map(|(close, _)| close),
        };
        let (day_chg_pct, day_chg_abs) = match (ltp, ref_price) {
            (Some(l), Some(r)) if r != 0.0 => (Some((l - r) / r * 100.0), Some((l - r) * qty)),
            _ => (None, None),
        };
        enriched.push(HoldingRow {
            instrument_id: h.id,
            symbol: h.tradingsymbol.clone().unwrap_or_default(),
            kind: h.instrument_type.clone(),
            isin: h.isin.clone(),
            name: h.name.clone(),
            qty,
            avg_price: h.average_price.filter(|p| !p.is_zero()).map(to_f64),
            cost,
            ltp,
            as_of: ltp_as_of.map(iso_date),
            value,
            pnl,
            pnl_pct,
            xirr,
            nav,
            nav_as_of: nav_as_of.map(iso_date),
            nav_premium,
            prev_close: prev.map(|(close, _)| close),
            prev_close_date: prev.map(|(_, date)| iso_date(date)),
            day_chg_pct,
            day_chg_abs,
        });
    }

    let total_cost = py_sum(enriched.iter().map(|r| r.cost));
    let total_value = py_sum(enriched.iter().map(|r| r.value));
    let total_day_chg = py_sum(enriched.iter().filter_map(|r| r.day_chg_abs));
    let prev_total = total_value - total_day_chg;
    let total_day_chg_pct = (prev_total != 0.0).then(|| total_day_chg / prev_total * 100.0);
    let (pnl_min, pnl_max) = value_range(enriched.iter().map(|r| Some(r.pnl)));
    let (pnl_pct_min, pnl_pct_max) = value_range(enriched.iter().map(|r| r.pnl_pct));
    let (xirr_min, xirr_max) = value_range(enriched.iter().map(|r| r.xirr));
    let (day_chg_abs_min, day_chg_abs_max) = value_range(enriched.iter().map(|r| r.day_chg_abs));
    let (day_chg_pct_min, day_chg_pct_max) = value_range(enriched.iter().map(|r| r.day_chg_pct));

    enriched.sort_by_cached_key(|r| r.symbol.to_lowercase());
    let reverse = query.dir == SortDir::Desc;
    enriched.sort_by(|a, b| {
        let order = compare_keys(&sort_key(a, sort), &sort_key(b, sort));
        if reverse { order.reverse() } else { order }
    });

    let sections_enabled = query.sections == Sections::On;
    let groups = if sections_enabled {
        SECTION_ORDER
            .iter()
            .filter_map(|(label, types)| {
                let rows: Vec<HoldingRow> = enriched
                    .iter()
                    .filter(|r| types.contains(&r.kind.as_str()))
                    .cloned()
                    .collect();
                if rows.is_empty() {
                    return None;
                }
                let (min, max) = value_range(rows.iter().map(|r| r.day_chg_abs));
                Some(HoldingsSection {
                    label: Some((*label).to_string()),
                    rows,
                    day_chg_abs_min: min,
                    day_chg_abs_max: max,
                })
            })
            .collect()
    } else {
        vec![HoldingsSection {
            label: None,
            rows: enriched,
            day_chg_abs_min,
            day_chg_abs_max,
        }]
    };

    Ok(DirectHoldingsResponse {
        groups,
        sections_enabled,
        current_sort: sort.to_string(),
        current_dir: match query.dir {
            SortDir::Asc => "asc",
            SortDir::Desc => "desc",
        }
        .to_string(),
        total_cost,
        total_value,
        total_day_chg,
        total_day_chg_pct,
        compare: match query.compare {
            Compare::PrevClose => "prev_close",
            Compare::Open => "open",
        }
        .to_string(),
        pnl_min,
        pnl_max,
        pnl_pct_min,
        pnl_pct_max,
        xirr_min,
        xirr_max,
        day_chg_abs_min,
        day_chg_abs_max,
        day_chg_pct_min,
        day_chg_pct_max,
    })
}

#[cfg(test)]
mod tests {
    use rust_decimal::Decimal;

    use super::*;

    fn t(d: &str, kind: &str, qty: &str, price: &str) -> Trade {
        Trade {
            id: 1,
            instrument_id: Some(7),
            trade_date: NaiveDate::parse_from_str(d, "%Y-%m-%d").unwrap(),
            trade_type: kind.into(),
            quantity: qty.parse::<Decimal>().unwrap(),
            price: price.parse::<Decimal>().unwrap(),
            amount: None,
            brokerage: Some(Decimal::ZERO),
            exchange: None,
            segment: None,
            notes: None,
            source: "TEST".into(),
            import_batch_id: None,
            order_id: None,
            created_at: None,
        }
    }

    fn instr() -> Instrument {
        Instrument {
            id: 7,
            isin: Some("INE040A01034".into()),
            tradingsymbol: Some("HDFCBANK".into()),
            exchange: None,
            instrument_type: "STOCK".into(),
            name: None,
            amfi_scheme_code: None,
            kite_instrument_token: None,
            created_at: None,
            updated_at: None,
        }
    }

    fn date(d: &str) -> NaiveDate {
        NaiveDate::parse_from_str(d, "%Y-%m-%d").unwrap()
    }

    // Ported from tests/test_quantity_discrepancies.py.

    #[test]
    fn covered_sells_have_no_unmatched() {
        let ledger = fifo_ledger(&[
            t("2024-01-01", "BUY", "10", "100"),
            t("2024-02-01", "SELL", "10", "100"),
        ]);
        assert_eq!(ledger.unmatched_sell, 0.0);
        assert_eq!(ledger.first_unmatched_sell_date, None);
        assert_eq!(quantity_discrepancy(&instr(), &ledger).unwrap(), None);
    }

    #[test]
    fn oversell_records_excess_and_first_date() {
        let ledger = fifo_ledger(&[
            t("2024-01-01", "BUY", "142", "100"),
            t("2025-09-15", "SELL", "200", "100"),
            t("2025-10-01", "SELL", "84", "100"),
        ]);
        assert!((ledger.unmatched_sell - 142.0).abs() < 1e-9);
        assert_eq!(ledger.first_unmatched_sell_date, Some(date("2025-09-15")));
        assert_eq!(ledger.quantity, 0.0);
    }

    #[test]
    fn credit_dated_after_sell_is_still_flagged() {
        let ledger = fifo_ledger(&[
            t("2024-01-01", "BUY", "10", "100"),
            t("2024-03-01", "SELL", "20", "100"),
            t("2024-04-01", "BUY", "10", "0"),
        ]);
        assert_eq!(ledger.total_buy, ledger.total_sell);
        assert!((ledger.unmatched_sell - 10.0).abs() < 1e-9);
        assert_eq!(ledger.first_unmatched_sell_date, Some(date("2024-03-01")));
    }

    #[test]
    fn credit_dated_before_sell_clears_it() {
        let ledger = fifo_ledger(&[
            t("2024-01-01", "BUY", "10", "100"),
            t("2024-02-01", "BUY", "10", "0"),
            t("2024-03-01", "SELL", "20", "100"),
        ]);
        assert_eq!(ledger.unmatched_sell, 0.0);
    }

    #[test]
    fn float_noise_is_not_a_discrepancy() {
        let ledger = Ledger {
            quantity: 0.0,
            average_price: 0.0,
            total_cost: 0.0,
            realised_pnl: 0.0,
            total_buy: 1.0,
            total_sell: 1.0000001,
            unmatched_sell: 1e-7,
            first_unmatched_sell_date: Some(date("2024-01-01")),
        };
        assert_eq!(quantity_discrepancy(&instr(), &ledger).unwrap(), None);
    }

    #[test]
    fn discrepancy_row_shape() {
        let ledger = fifo_ledger(&[
            t("2024-01-01", "BUY", "142", "100"),
            t("2025-09-15", "SELL", "284", "100"),
        ]);
        let row = quantity_discrepancy(&instr(), &ledger).unwrap().unwrap();
        assert_eq!(
            serde_json::to_string(&row).unwrap(),
            r#"{"instrument_id":7,"tradingsymbol":"HDFCBANK","isin":"INE040A01034","instrument_type":"STOCK","total_buy":142.0,"total_sell":284.0,"net":-142.0,"unmatched_sell":142.0,"first_unmatched_sell_date":"2025-09-15"}"#
        );
    }

    #[test]
    fn ledger_averages_remaining_lots_and_realises_pnl() {
        // Python: _fifo_ledger over these trades.
        let ledger = fifo_ledger(&[
            t("2024-01-01", "BUY", "10", "100.5"),
            t("2024-01-05", "BUY", "5", "120.25"),
            t("2024-02-01", "SELL", "12", "130"),
            t("2024-02-02", "DIVIDEND", "99", "1"),
        ]);
        assert_eq!(ledger.quantity, 3.0);
        assert_eq!(ledger.average_price, 120.25);
        assert_eq!(ledger.total_cost, 360.75);
        assert_eq!(ledger.realised_pnl, 314.5);
        assert_eq!((ledger.total_buy, ledger.total_sell), (15.0, 12.0));
    }

    #[test]
    fn null_tradingsymbol_on_a_discrepancy_is_an_error() {
        let mut instrument = instr();
        instrument.tradingsymbol = None;
        let ledger = fifo_ledger(&[t("2024-01-01", "SELL", "1", "1")]);
        assert!(quantity_discrepancy(&instrument, &ledger).is_err());
    }
}
