//! FIFO holdings engine, ported from `app/services/holdings_engine.py`.

use std::collections::{HashMap, VecDeque};

use chrono::NaiveDate;
use sqlx::PgPool;

use crate::error::{AppError, AppResult};
use crate::models::instrument::Instrument;
use crate::models::trade::Trade;
use crate::num::{py_round, py_sum, to_f64};
use crate::schemas::trades::QuantityDiscrepancy;
use crate::time::iso_date;

const TRADE_COLUMNS: &str = "id, instrument_id, trade_date, trade_type, quantity, price, amount, \
     brokerage, exchange, segment, notes, source, import_batch_id, order_id, created_at";
const INSTRUMENT_COLUMNS: &str = "id, isin, tradingsymbol, exchange, instrument_type, name, \
     amfi_scheme_code, kite_instrument_token, created_at, updated_at";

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
