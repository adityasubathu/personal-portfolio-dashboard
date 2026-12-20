//! Logic `app/routers/portfolio.py` keeps inline: the summary cards and the traded-instruments list.

use std::collections::HashMap;

use chrono::{NaiveDate, NaiveDateTime};
use sqlx::PgPool;

use crate::error::AppResult;
use crate::models::instrument::Instrument;
use crate::num::{py_sum, to_f64};
use crate::schemas::portfolio::{InstrumentListItem, SummaryCards};
use crate::services::holdings_engine::{Series, held_instruments, recent_prices};
use crate::services::xirr::portfolio_xirr;
use crate::time::{iso_datetime, today};

/// `GET /api/v1/portfolio/summary-cards`.
pub async fn summary_cards(pool: &PgPool) -> AppResult<SummaryCards> {
    let rows = held_instruments(pool).await?;
    let mut latest_price_map: HashMap<i32, (f64, NaiveDate)> = HashMap::new();
    let non_mf_ids: Vec<i32> = rows
        .iter()
        .filter(|h| h.instrument_type != "MF")
        .map(|h| h.id)
        .collect();
    if !non_mf_ids.is_empty() {
        for (id, entries) in recent_prices(pool, Series::Prices, &non_mf_ids, 1).await? {
            latest_price_map.insert(id, (to_f64(entries[0].close), entries[0].price_date));
        }
    }
    let mf_ids: Vec<i32> = rows
        .iter()
        .filter(|h| h.instrument_type == "MF")
        .map(|h| h.id)
        .collect();
    if !mf_ids.is_empty() {
        for (id, entries) in recent_prices(pool, Series::Navs, &mf_ids, 1).await? {
            latest_price_map.insert(id, (to_f64(entries[0].close), entries[0].price_date));
        }
    }

    let total_cost = py_sum(rows.iter().map(|h| h.total_cost.map_or(0.0, to_f64)));
    let mut total_value = 0.0_f64;
    for h in &rows {
        let cost = h.total_cost.map_or(0.0, to_f64);
        let holding_ltp = h.last_price.filter(|p| !p.is_zero()).map(to_f64);
        let ltp = match latest_price_map.get(&h.id) {
            Some(&(close, close_date)) => {
                match (holding_ltp, h.last_price_at.map(|at| at.date())) {
                    (Some(l), Some(d)) if d >= close_date => Some(l),
                    _ => Some(close),
                }
            }
            None => holding_ltp,
        };
        total_value += match ltp {
            Some(l) if l != 0.0 => to_f64(h.quantity) * l,
            _ => cost,
        };
    }

    let (last_ltp,): (Option<NaiveDateTime>,) = sqlx::query_as(
        "SELECT max(holdings.last_price_at) FROM holdings \
         JOIN instruments ON holdings.instrument_id = instruments.id \
         WHERE instruments.instrument_type != 'MF'",
    )
    .fetch_one(pool)
    .await?;

    Ok(SummaryCards {
        total_cost,
        total_value,
        total_pnl: total_value - total_cost,
        last_ltp_update: last_ltp.map(iso_datetime),
        xirr: portfolio_xirr(pool, today()).await?,
    })
}

#[derive(sqlx::FromRow)]
struct InstrumentWithCounts {
    #[sqlx(flatten)]
    instrument: Instrument,
    n_prices: i64,
    n_navs: i64,
}

/// `GET /api/v1/portfolio/instruments`: instruments ever traded, fewest price+NAV rows first.
pub async fn traded_instruments(pool: &PgPool) -> AppResult<Vec<InstrumentListItem>> {
    let rows: Vec<InstrumentWithCounts> = sqlx::query_as(
        "SELECT instruments.id, instruments.isin, instruments.tradingsymbol, instruments.exchange, \
         instruments.instrument_type, instruments.name, instruments.amfi_scheme_code, \
         instruments.kite_instrument_token, instruments.created_at, instruments.updated_at, \
         coalesce(anon_1.n, 0) AS n_prices, coalesce(anon_2.n, 0) AS n_navs \
         FROM instruments LEFT OUTER JOIN (SELECT price_history.instrument_id AS instrument_id, \
         count(price_history.id) AS n FROM price_history GROUP BY price_history.instrument_id) \
         AS anon_1 ON anon_1.instrument_id = instruments.id LEFT OUTER JOIN \
         (SELECT nav_history.instrument_id AS instrument_id, count(nav_history.id) AS n \
         FROM nav_history GROUP BY nav_history.instrument_id) AS anon_2 \
         ON anon_2.instrument_id = instruments.id \
         WHERE instruments.id IN (SELECT DISTINCT trades.instrument_id FROM trades) \
         ORDER BY coalesce(anon_1.n, 0) + coalesce(anon_2.n, 0) ASC, instruments.tradingsymbol",
    )
    .fetch_all(pool)
    .await?;
    Ok(rows
        .into_iter()
        .map(|r| InstrumentListItem {
            id: r.instrument.id,
            symbol: r.instrument.tradingsymbol,
            isin: r.instrument.isin,
            name: r.instrument.name,
            kind: r.instrument.instrument_type,
            n_prices: r.n_prices + r.n_navs,
        })
        .collect())
}
