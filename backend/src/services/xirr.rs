//! XIRR, like `app/services/xirr.py`: the annualised rate `r` that solves
//! `sum(cf_i / (1 + r) ** ((d_i - d_0) / 365)) = 0`, by Newton-Raphson with a bisection fallback.
//! Outflows (buys) are negative, inflows (sells, terminal value) positive.

use std::collections::HashMap;

use chrono::{Datelike, NaiveDate};
use sqlx::{PgConnection, PgPool};

use crate::error::{AppError, AppResult};
use crate::models::holding::Holding;
use crate::models::trade::Trade;
use crate::num::{py_sum, to_f64};
use crate::time::{now_ist, today};

pub type Cashflow = (NaiveDate, f64);

pub const RESTART_FLAT_TRADING_DAYS: i64 = 5;
const QTY_EPSILON: f64 = 1e-6;

/// CPython raising `OverflowError` or `ZeroDivisionError` inside `npv`/`dnpv`.
struct FloatError;

/// Python's `base ** exp` for floats: a finite base and exponent with an infinite result raise
/// `OverflowError`; underflow to zero does not.
fn py_pow(base: f64, exp: f64) -> Result<f64, FloatError> {
    let p = base.powf(exp);
    if p.is_infinite() && base.is_finite() && exp.is_finite() {
        Err(FloatError)
    } else {
        Ok(p)
    }
}

/// Python's `a / b` for floats: dividing by zero raises `ZeroDivisionError`.
fn py_div(a: f64, b: f64) -> Result<f64, FloatError> {
    if b == 0.0 { Err(FloatError) } else { Ok(a / b) }
}

fn npv(amounts: &[f64], years: &[f64], rate: f64) -> Result<f64, FloatError> {
    let mut terms = Vec::with_capacity(amounts.len());
    for (a, y) in amounts.iter().zip(years) {
        terms.push(py_div(*a, py_pow(1.0 + rate, *y)?)?);
    }
    Ok(py_sum(terms))
}

fn dnpv(amounts: &[f64], years: &[f64], rate: f64) -> Result<f64, FloatError> {
    let mut terms = Vec::with_capacity(amounts.len());
    for (a, y) in amounts.iter().zip(years) {
        terms.push(py_div(-y * a, py_pow(1.0 + rate, y + 1.0)?)?);
    }
    Ok(py_sum(terms))
}

/// `None` when the cashflows cannot support a rate: fewer than two, all one sign, or no root.
pub fn xirr(cashflows: &[Cashflow]) -> Option<f64> {
    if cashflows.len() < 2 {
        return None;
    }
    if !(cashflows.iter().any(|(_, a)| *a > 0.0) && cashflows.iter().any(|(_, a)| *a < 0.0)) {
        return None;
    }

    let mut sorted = cashflows.to_vec();
    sorted.sort_by_key(|(d, _)| *d);
    let d0 = sorted[0].0;
    let years: Vec<f64> = sorted
        .iter()
        .map(|(d, _)| (*d - d0).num_days() as f64 / 365.0)
        .collect();
    let amounts: Vec<f64> = sorted.iter().map(|(_, a)| *a).collect();

    let mut r = 0.1_f64;
    for _ in 0..80 {
        let (Ok(f), Ok(df)) = (npv(&amounts, &years, r), dnpv(&amounts, &years, r)) else {
            break;
        };
        if f.abs() < 1e-7 {
            return Some(r);
        }
        if df == 0.0 {
            break;
        }
        let step = f / df;
        let mut r_new = r - step;
        if r_new <= -0.999999 {
            r_new = (r + -0.99) / 2.0;
        }
        if (r_new - r).abs() < 1e-9 {
            return Some(r_new);
        }
        r = r_new;
    }

    let (mut lo, mut hi) = (-0.99_f64, 10.0_f64);
    let (Ok(mut flo), Ok(fhi)) = (npv(&amounts, &years, lo), npv(&amounts, &years, hi)) else {
        return None;
    };
    if flo * fhi > 0.0 {
        return None;
    }
    for _ in 0..200 {
        let mid = (lo + hi) / 2.0;
        // Cannot fail: `1 + mid` lies between the two bracket bases that just evaluated.
        let Ok(fmid) = npv(&amounts, &years, mid) else {
            return None;
        };
        if fmid.abs() < 1e-7 {
            return Some(mid);
        }
        if flo * fmid < 0.0 {
            hi = mid;
        } else {
            lo = mid;
            flo = fmid;
        }
    }
    Some((lo + hi) / 2.0)
}

/// Weekdays in `[start, end)`.
fn trading_days_between(start: NaiveDate, end: NaiveDate) -> i64 {
    start
        .iter_days()
        .take_while(|d| *d < end)
        .filter(|d| d.weekday().num_days_from_monday() < 5)
        .count() as i64
}

/// Trades since the position last sat at zero for `RESTART_FLAT_TRADING_DAYS` trading days
/// before being bought again. `trades` must be ordered by `trade_date, id`.
pub fn current_cycle_trades(trades: &[Trade]) -> &[Trade] {
    let mut start = 0;
    let mut position = 0.0_f64;
    let mut flat_since: Option<NaiveDate> = None;
    for (i, t) in trades.iter().enumerate() {
        if let Some(since) = flat_since
            && t.trade_type == "BUY"
        {
            if trading_days_between(since, t.trade_date) >= RESTART_FLAT_TRADING_DAYS {
                start = i;
            }
            flat_since = None;
        }
        let qty = to_f64(t.quantity);
        position += if t.trade_type == "BUY" { qty } else { -qty };
        if position.abs() < QTY_EPSILON {
            position = 0.0;
            flat_since = Some(t.trade_date);
        }
    }
    &trades[start..]
}

/// Python's `Decimal(float)`: the exact binary value in decimal. Eighty places are exact for
/// every `|x| >= 2**-28`; below that the digits cut off cannot change a 6-place rounding.
fn exact_decimal(x: f64) -> String {
    format!("{x:.80}")
}

/// One instrument's current holding cycle: BUY negative, SELL positive, plus the terminal value
/// `quantity * last_price` dated `as_of` when the holding has a price and a positive quantity.
/// `instrument_id` NULL matches NULL, as SQLAlchemy's `== None` does.
pub async fn holding_cashflows(
    conn: &mut PgConnection,
    instrument_id: Option<i32>,
    as_of: NaiveDate,
) -> AppResult<Vec<Cashflow>> {
    let trades: Vec<Trade> = sqlx::query_as(
        "SELECT id, instrument_id, trade_date, trade_type, quantity, price, amount, brokerage, \
         exchange, segment, notes, source, import_batch_id, order_id, created_at \
         FROM trades WHERE instrument_id IS NOT DISTINCT FROM $1 ORDER BY trade_date, id",
    )
    .bind(instrument_id)
    .fetch_all(&mut *conn)
    .await?;
    let holdings: Vec<Holding> = sqlx::query_as(
        "SELECT id, instrument_id, quantity, average_price, total_cost, last_price, \
         last_price_at, unrealised_pnl, kite_synced, kite_synced_at, updated_at, xirr, xirr_as_of \
         FROM holdings WHERE instrument_id IS NOT DISTINCT FROM $1",
    )
    .bind(instrument_id)
    .fetch_all(&mut *conn)
    .await?;
    if holdings.len() > 1 {
        return Err(AppError::Internal(
            "Multiple rows were found when one or none was required".into(),
        ));
    }

    let mut flows = Vec::new();
    for t in current_cycle_trades(&trades) {
        let amt = to_f64(t.quantity) * to_f64(t.price);
        match t.trade_type.as_str() {
            "BUY" => flows.push((t.trade_date, -amt)),
            "SELL" => flows.push((t.trade_date, amt)),
            _ => {}
        }
    }
    if let Some(h) = holdings.first()
        && let Some(last_price) = h.last_price.filter(|p| !p.is_zero())
        && to_f64(h.quantity) > 0.0
    {
        flows.push((as_of, to_f64(h.quantity) * to_f64(last_price)));
    }
    Ok(flows)
}

async fn all_holdings(conn: &mut PgConnection) -> AppResult<Vec<Holding>> {
    Ok(sqlx::query_as(
        "SELECT id, instrument_id, quantity, average_price, total_cost, last_price, \
         last_price_at, unrealised_pnl, kite_synced, kite_synced_at, updated_at, xirr, xirr_as_of \
         FROM holdings",
    )
    .fetch_all(conn)
    .await?)
}

/// Recompute every holding's XIRR as of today and store it. Called after LTP updates, trade
/// imports and price syncs.
pub async fn recompute_and_store_xirr(pool: &PgPool) -> AppResult<()> {
    recompute_and_store_xirr_as_of(pool, today()).await
}

/// `recompute_and_store_xirr` with an explicit date. The new value is sent as the float's exact
/// decimal expansion, as asyncpg does, so PostgreSQL rounds it into `numeric(10, 6)` the same
/// way. Rows whose values do not change are left alone, as the ORM does, so `updated_at` moves
/// only on a real change.
pub async fn recompute_and_store_xirr_as_of(pool: &PgPool, as_of: NaiveDate) -> AppResult<()> {
    let mut tx = pool.begin().await?;
    let updated_at = now_ist();
    for h in all_holdings(&mut tx).await? {
        let flows = holding_cashflows(&mut tx, h.instrument_id, as_of).await?;
        let rate = xirr(&flows).map(exact_decimal);
        sqlx::query(
            "UPDATE holdings SET xirr = $2::numeric, xirr_as_of = $3, updated_at = $4 \
             WHERE id = $1 \
             AND (xirr IS DISTINCT FROM $2::numeric OR xirr_as_of IS DISTINCT FROM $3)",
        )
        .bind(h.id)
        .bind(rate)
        .bind(as_of)
        .bind(updated_at)
        .execute(&mut *tx)
        .await?;
    }
    tx.commit().await?;
    Ok(())
}

/// `{instrument_id: XIRR}` for every holding: the stored value when there is one, otherwise
/// computed on the fly (holdings with no rate are left out).
pub async fn compute_holdings_xirr(
    pool: &PgPool,
    as_of: NaiveDate,
) -> AppResult<HashMap<Option<i32>, f64>> {
    let mut conn = pool.acquire().await?;
    let mut out = HashMap::new();
    for h in all_holdings(&mut conn).await? {
        if let Some(stored) = h.xirr {
            out.insert(h.instrument_id, to_f64(stored));
        } else if let Some(rate) =
            xirr(&holding_cashflows(&mut conn, h.instrument_id, as_of).await?)
        {
            out.insert(h.instrument_id, rate);
        }
    }
    Ok(out)
}

/// XIRR over every trade plus the total current value of all holdings, dated `as_of`.
pub async fn portfolio_xirr(pool: &PgPool, as_of: NaiveDate) -> AppResult<Option<f64>> {
    let mut conn = pool.acquire().await?;
    let trades: Vec<Trade> = sqlx::query_as(
        "SELECT id, instrument_id, trade_date, trade_type, quantity, price, amount, brokerage, \
         exchange, segment, notes, source, import_batch_id, order_id, created_at \
         FROM trades ORDER BY trade_date, id",
    )
    .fetch_all(&mut *conn)
    .await?;
    let mut flows: Vec<Cashflow> = trades
        .iter()
        .map(|t| {
            let amt = to_f64(t.quantity) * to_f64(t.price);
            (t.trade_date, if t.trade_type == "BUY" { -amt } else { amt })
        })
        .collect();

    let mut terminal = 0.0_f64;
    for h in all_holdings(&mut conn).await? {
        if let Some(last_price) = h.last_price.filter(|p| !p.is_zero())
            && to_f64(h.quantity) > 0.0
        {
            terminal += to_f64(h.quantity) * to_f64(last_price);
        }
    }
    if terminal > 0.0 {
        flows.push((as_of, terminal));
    }
    Ok(xirr(&flows))
}

#[cfg(test)]
mod tests {
    use rust_decimal::Decimal;

    use super::*;

    fn date(raw: &str) -> NaiveDate {
        NaiveDate::parse_from_str(raw, "%Y-%m-%d").unwrap()
    }

    fn trade(trade_date: &str, trade_type: &str, qty: i64) -> Trade {
        Trade {
            id: 1,
            instrument_id: Some(1),
            trade_date: date(trade_date),
            trade_type: trade_type.into(),
            quantity: Decimal::from(qty),
            price: Decimal::ONE,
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

    fn dates(trades: &[Trade]) -> Vec<String> {
        trades.iter().map(|t| t.trade_date.to_string()).collect()
    }

    // Ported from tests/test_xirr.py.

    #[test]
    fn no_exit_keeps_all_trades() {
        let trades = [
            trade("2024-01-01", "BUY", 10),
            trade("2024-02-01", "SELL", 4),
            trade("2024-03-01", "BUY", 5),
        ];
        assert_eq!(current_cycle_trades(&trades).len(), 3);
    }

    #[test]
    fn rebuy_after_five_flat_trading_days_restarts() {
        // Sold out Mon 2024-01-08; flat Mon–Fri (5 trading days); rebought Mon 2024-01-15.
        let trades = [
            trade("2024-01-01", "BUY", 10),
            trade("2024-01-08", "SELL", 10),
            trade("2024-01-15", "BUY", 7),
        ];
        assert_eq!(dates(current_cycle_trades(&trades)), ["2024-01-15"]);
    }

    #[test]
    fn rebuy_after_four_flat_trading_days_keeps_history() {
        let trades = [
            trade("2024-01-01", "BUY", 10),
            trade("2024-01-08", "SELL", 10),
            trade("2024-01-12", "BUY", 7),
        ];
        assert_eq!(current_cycle_trades(&trades).len(), 3);
    }

    #[test]
    fn weekends_do_not_count_as_trading_days() {
        // Sold out Thu 2024-01-11; flat Thu, Fri, Mon, Tue = 4 trading days.
        let trades = [
            trade("2024-01-01", "BUY", 10),
            trade("2024-01-11", "SELL", 10),
            trade("2024-01-17", "BUY", 7),
        ];
        assert_eq!(current_cycle_trades(&trades).len(), 3);
    }

    #[test]
    fn restarts_from_latest_qualifying_gap() {
        let trades = [
            trade("2022-01-03", "BUY", 10),
            trade("2022-06-01", "SELL", 10),
            trade("2023-01-02", "BUY", 5),
            trade("2023-06-01", "SELL", 5),
            trade("2024-01-01", "BUY", 3),
            trade("2024-02-01", "BUY", 2),
        ];
        assert_eq!(
            dates(current_cycle_trades(&trades)),
            ["2024-01-01", "2024-02-01"]
        );
    }

    #[test]
    fn partial_sells_reaching_zero_restart() {
        let trades = [
            trade("2024-01-01", "BUY", 10),
            trade("2024-02-01", "SELL", 6),
            trade("2024-03-01", "SELL", 4),
            trade("2024-06-03", "BUY", 8),
        ];
        assert_eq!(dates(current_cycle_trades(&trades)), ["2024-06-03"]);
    }

    #[test]
    fn fully_exited_position_keeps_last_cycle() {
        let trades = [
            trade("2022-01-03", "BUY", 10),
            trade("2022-06-01", "SELL", 10),
            trade("2023-01-02", "BUY", 5),
            trade("2023-06-01", "SELL", 5),
        ];
        assert_eq!(
            dates(current_cycle_trades(&trades)),
            ["2023-01-02", "2023-06-01"]
        );
    }

    #[test]
    fn trading_days_count_weekdays_in_half_open_range() {
        assert_eq!(
            trading_days_between(date("2024-01-08"), date("2024-01-15")),
            5
        );
        assert_eq!(
            trading_days_between(date("2024-01-13"), date("2024-01-15")),
            0
        );
        assert_eq!(
            trading_days_between(date("2024-01-15"), date("2024-01-08")),
            0
        );
    }

    #[test]
    fn exact_decimal_is_the_binary_value() {
        assert_eq!(
            exact_decimal(0.1),
            format!(
                "0.1000000000000000055511151231257827021181583404541015625{}",
                "0".repeat(25)
            )
        );
        assert_eq!(
            exact_decimal(0.0078125),
            format!("0.0078125{}", "0".repeat(73))
        );
        assert_eq!(exact_decimal(-2.5), format!("-2.5{}", "0".repeat(79)));
    }

    #[test]
    fn same_day_flows_that_cancel_return_the_guess() {
        let flows = [(date("2024-01-01"), -100.0), (date("2024-01-01"), 100.0)];
        assert_eq!(xirr(&flows), Some(0.1));
    }
}
