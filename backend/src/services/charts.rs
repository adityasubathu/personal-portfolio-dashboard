use std::collections::BTreeMap;

use sqlx::PgPool;

use crate::error::{AppError, AppResult};
use crate::models::instrument::Instrument;
use crate::models::nav_history::NavHistory;
use crate::models::price_history::PriceHistory;
use crate::models::trade::Trade;
use crate::num::{py_round, py_sum, to_f64};
use crate::schemas::charts::{
    Candle, ChartInstrument, NavChartData, NavPoint, PriceChartData, TradeMarker,
};
use crate::time::iso_date;

/// Instruments with OHLC price history, for the price chart dropdown.
pub async fn price_instruments(pool: &PgPool) -> AppResult<Vec<ChartInstrument>> {
    let rows: Vec<Instrument> = sqlx::query_as(
        "SELECT DISTINCT instruments.id, instruments.isin, instruments.tradingsymbol, \
         instruments.exchange, instruments.instrument_type, instruments.name, \
         instruments.amfi_scheme_code, instruments.kite_instrument_token, \
         instruments.created_at, instruments.updated_at \
         FROM instruments JOIN price_history ON price_history.instrument_id = instruments.id \
         WHERE instruments.instrument_type != 'MF' \
         ORDER BY instruments.tradingsymbol",
    )
    .fetch_all(pool)
    .await?;
    Ok(rows.into_iter().map(instrument_option).collect())
}

/// Instruments with NAV history, for the fund NAV chart dropdown.
pub async fn nav_instruments(pool: &PgPool) -> AppResult<Vec<ChartInstrument>> {
    let rows: Vec<Instrument> = sqlx::query_as(
        "SELECT DISTINCT instruments.id, instruments.isin, instruments.tradingsymbol, \
         instruments.exchange, instruments.instrument_type, instruments.name, \
         instruments.amfi_scheme_code, instruments.kite_instrument_token, \
         instruments.created_at, instruments.updated_at \
         FROM instruments JOIN nav_history ON nav_history.instrument_id = instruments.id \
         WHERE instruments.instrument_type IN ('MF', 'ETF') \
         ORDER BY instruments.instrument_type, instruments.name",
    )
    .fetch_all(pool)
    .await?;
    Ok(rows.into_iter().map(instrument_option).collect())
}

pub async fn price_chart(pool: &PgPool, instrument_id: i32) -> AppResult<PriceChartData> {
    let candles = price_rows(pool, instrument_id)
        .await?
        .into_iter()
        .map(|r| {
            let or_close = |v: Option<rust_decimal::Decimal>| {
                to_f64(v.filter(|d| !d.is_zero()).unwrap_or(r.close))
            };
            Candle {
                time: iso_date(r.price_date),
                open: or_close(r.open),
                high: or_close(r.high),
                low: or_close(r.low),
                close: to_f64(r.close),
            }
        })
        .collect();
    Ok(PriceChartData {
        candles,
        markers: trade_markers(pool, instrument_id).await?,
    })
}

pub async fn nav_chart(pool: &PgPool, instrument_id: i32) -> AppResult<NavChartData> {
    let instrument_type: Option<(String,)> =
        sqlx::query_as("SELECT instrument_type FROM instruments WHERE id = $1")
            .bind(instrument_id)
            .fetch_optional(pool)
            .await?;
    let navs: Vec<NavHistory> = sqlx::query_as(
        "SELECT id, instrument_id, nav_date, nav, created_at FROM nav_history \
         WHERE instrument_id = $1 ORDER BY nav_date",
    )
    .bind(instrument_id)
    .fetch_all(pool)
    .await?;
    let nav = navs
        .into_iter()
        .map(|r| NavPoint {
            time: iso_date(r.nav_date),
            value: to_f64(r.nav),
        })
        .collect();

    let mut prices = Vec::new();
    if matches!(&instrument_type, Some((t,)) if t == "ETF") {
        prices = price_rows(pool, instrument_id)
            .await?
            .into_iter()
            .map(|r| NavPoint {
                time: iso_date(r.price_date),
                value: to_f64(r.close),
            })
            .collect();
    }

    Ok(NavChartData {
        nav,
        prices,
        instrument_type: instrument_type.map_or_else(|| "MF".to_string(), |(t,)| t),
        markers: trade_markers(pool, instrument_id).await?,
    })
}

fn instrument_option(i: Instrument) -> ChartInstrument {
    ChartInstrument {
        id: i.id,
        symbol: i.tradingsymbol,
        isin: i.isin,
        name: i.name,
        instrument_type: i.instrument_type,
    }
}

pub(crate) async fn price_rows(pool: &PgPool, instrument_id: i32) -> AppResult<Vec<PriceHistory>> {
    Ok(sqlx::query_as(
        "SELECT id, instrument_id, price_date, open, high, low, close, created_at \
         FROM price_history WHERE instrument_id = $1 ORDER BY price_date",
    )
    .bind(instrument_id)
    .fetch_all(pool)
    .await?)
}

async fn trade_markers(pool: &PgPool, instrument_id: i32) -> AppResult<Vec<TradeMarker>> {
    let trades: Vec<Trade> = sqlx::query_as(
        "SELECT id, instrument_id, trade_date, trade_type, quantity, price, amount, brokerage, \
         exchange, segment, notes, source, import_batch_id, order_id, created_at \
         FROM trades WHERE instrument_id = $1 ORDER BY trade_date",
    )
    .bind(instrument_id)
    .fetch_all(pool)
    .await?;
    group_markers(&trades)
}

/// One marker per (date, BUY/SELL): summed quantity and quantity-weighted average price.
fn group_markers(trades: &[Trade]) -> AppResult<Vec<TradeMarker>> {
    let mut grouped: BTreeMap<(String, String), Vec<(f64, f64)>> = BTreeMap::new();
    for t in trades {
        grouped
            .entry((iso_date(t.trade_date), t.trade_type.clone()))
            .or_default()
            .push((to_f64(t.quantity), to_f64(t.price)));
    }
    grouped
        .into_iter()
        .map(|((time, trade_type), group)| {
            let total_qty = py_sum(group.iter().map(|(qty, _)| *qty));
            if total_qty == 0.0 {
                return Err(AppError::Internal("float division by zero".into()));
            }
            let avg_price = py_sum(group.iter().map(|(qty, price)| price * qty)) / total_qty;
            Ok(TradeMarker {
                time,
                trade_type,
                qty: py_round(total_qty, 4),
                price: py_round(avg_price, 2),
            })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use chrono::NaiveDate;
    use rust_decimal::Decimal;

    use super::*;

    fn trade(date: &str, trade_type: &str, qty: &str, price: &str) -> Trade {
        Trade {
            id: 1,
            instrument_id: Some(1),
            trade_date: NaiveDate::parse_from_str(date, "%Y-%m-%d").unwrap(),
            trade_type: trade_type.into(),
            quantity: qty.parse::<Decimal>().unwrap(),
            price: price.parse::<Decimal>().unwrap(),
            amount: None,
            brokerage: Some(Decimal::ZERO),
            exchange: None,
            segment: None,
            notes: None,
            source: "CSV_IMPORT".into(),
            import_batch_id: None,
            order_id: None,
            created_at: None,
        }
    }

    fn marker(time: &str, trade_type: &str, qty: f64, price: f64) -> TradeMarker {
        TradeMarker {
            time: time.into(),
            trade_type: trade_type.into(),
            qty,
            price,
        }
    }

    #[test]
    fn markers_group_by_date_and_side_sorted() {
        let trades = [
            trade("2024-03-01", "SELL", "2", "110"),
            trade("2024-01-15", "BUY", "10", "100"),
            trade("2024-01-15", "BUY", "5", "106"),
            trade("2024-01-15", "SELL", "1", "120"),
        ];
        assert_eq!(
            group_markers(&trades).unwrap(),
            vec![
                marker("2024-01-15", "BUY", 15.0, 102.0),
                marker("2024-01-15", "SELL", 1.0, 120.0),
                marker("2024-03-01", "SELL", 2.0, 110.0),
            ]
        );
    }

    #[test]
    fn markers_round_qty_to_4_and_price_to_2() {
        let trades = [
            trade("2024-01-15", "BUY", "0.333333", "10.005"),
            trade("2024-01-15", "BUY", "0.333334", "10.115"),
        ];
        let markers = group_markers(&trades).unwrap();
        assert_eq!(markers[0].qty, 0.6667);
        assert_eq!(markers[0].price, 10.06);
    }

    #[test]
    fn zero_total_quantity_is_an_error_like_python() {
        let trades = [trade("2024-01-15", "BUY", "0", "10")];
        assert!(group_markers(&trades).is_err());
    }
}
