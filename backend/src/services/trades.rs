use std::collections::HashMap;

use sqlx::PgPool;

use crate::error::{AppError, AppResult};
use crate::models::import_log::CsvImportLog;
use crate::models::trade::Trade;
use crate::num::{exact_decimal, py_sum, to_f64};
use crate::schemas::trades::{
    ImportBatch, ImportResponse, ImportViolation, RollbackResponse, SplitCreditForm,
    SplitCreditResponse, TradeOrderRow, TradeRow, TradesListResponse,
};
use crate::services::csv_importer::import_csv;
use crate::services::holdings_engine::recompute_holdings;
use crate::services::xirr::recompute_and_store_xirr;
use crate::time::{iso_date, iso_datetime, now_ist};

pub const TEMPLATE_CSV: &str =
    "date,type,symbol,isin,exchange,segment,quantity,price,brokerage,notes
2024-01-15,BUY,RELIANCE,INE002A01018,NSE,EQ,10,2450.00,20.00,Initial buy
2024-03-10,BUY,NIFTYBEES,INF204KB14I2,NSE,EQ,50,230.50,0.00,
2024-06-01,SELL,RELIANCE,INE002A01018,NSE,EQ,5,2800.00,20.00,Partial exit
2024-08-20,BUY,PPFCF,INF879O01019,BSE,MF,100.000,65.23,0.00,MF at NAV
";

#[derive(sqlx::FromRow)]
struct TradeWithInstrument {
    #[sqlx(flatten)]
    trade: Trade,
    instrument_symbol: Option<String>,
    instrument_isin: Option<String>,
}

/// All matching trades grouped by `order_id` (one row per order), paginated in memory
/// like `app/services/trades.py:list_trades_grouped`.
pub async fn list_trades_grouped(
    pool: &PgPool,
    page: i64,
    per_page: i64,
    q: &str,
) -> AppResult<TradesListResponse> {
    let q = q.trim();
    let mut query = sqlx::QueryBuilder::new(
        "SELECT trades.id, trades.instrument_id, trades.trade_date, trades.trade_type, \
         trades.quantity, trades.price, trades.amount, trades.brokerage, trades.exchange, \
         trades.segment, trades.notes, trades.source, trades.import_batch_id, trades.order_id, \
         trades.created_at, instruments.tradingsymbol AS instrument_symbol, \
         instruments.isin AS instrument_isin \
         FROM trades JOIN instruments ON trades.instrument_id = instruments.id",
    );
    if !q.is_empty() {
        let like = format!("%{q}%");
        query
            .push(" WHERE instruments.tradingsymbol ILIKE ")
            .push_bind(like.clone())
            .push(" OR instruments.isin ILIKE ")
            .push_bind(like);
    }
    query.push(" ORDER BY trades.trade_date DESC, trades.id DESC");
    let rows: Vec<TradeWithInstrument> = query.build_query_as().fetch_all(pool).await?;
    let (total, rows) = group_orders(rows, page, per_page)?;

    Ok(TradesListResponse {
        rows,
        page,
        per_page,
        total,
        total_pages: (total + per_page - 1) / per_page,
        q: q.to_string(),
    })
}

/// Groups rows (already in display order) by `order_id`, or `trade_<id>` when it is NULL,
/// keeping first-seen order, and returns the total group count plus the requested page.
fn group_orders(
    rows: Vec<TradeWithInstrument>,
    page: i64,
    per_page: i64,
) -> AppResult<(i64, Vec<TradeOrderRow>)> {
    let mut groups: Vec<(String, Vec<TradeWithInstrument>)> = Vec::new();
    let mut index: HashMap<String, usize> = HashMap::new();
    for row in rows {
        let key = row
            .trade
            .order_id
            .clone()
            .unwrap_or_else(|| format!("trade_{}", row.trade.id));
        match index.get(&key) {
            Some(&i) => groups[i].1.push(row),
            None => {
                index.insert(key.clone(), groups.len());
                groups.push((key, vec![row]));
            }
        }
    }

    let total = groups.len() as i64;
    let offset = usize::try_from((page - 1).saturating_mul(per_page)).unwrap_or(usize::MAX);
    let rows = groups
        .into_iter()
        .skip(offset)
        .take(usize::try_from(per_page).unwrap_or(0))
        .map(|(key, members)| order_row(key, members))
        .collect::<AppResult<Vec<_>>>()?;
    Ok((total, rows))
}

fn order_row(key: String, members: Vec<TradeWithInstrument>) -> AppResult<TradeOrderRow> {
    let total_qty = py_sum(members.iter().map(|m| to_f64(m.trade.quantity)));
    let total_amount = py_sum(members.iter().map(|m| match m.trade.amount {
        Some(amount) => to_f64(amount),
        None => to_f64(m.trade.quantity) * to_f64(m.trade.price),
    }));
    let first = &members[0];
    let head = &first.trade;
    Ok(TradeOrderRow {
        order_id: key,
        instrument_id: instrument_id(head)?,
        symbol: first.instrument_symbol.clone(),
        isin: first.instrument_isin.clone(),
        trade_date: iso_date(head.trade_date),
        trade_type: head.trade_type.clone(),
        quantity: total_qty,
        price: if total_qty != 0.0 {
            total_amount / total_qty
        } else {
            0.0
        },
        amount: total_amount,
        exchange: head.exchange.clone(),
        segment: head.segment.clone(),
        source: head.source.clone(),
        trades: members
            .iter()
            .map(trade_row)
            .collect::<AppResult<Vec<_>>>()?,
    })
}

fn trade_row(m: &TradeWithInstrument) -> AppResult<TradeRow> {
    let t = &m.trade;
    Ok(TradeRow {
        id: t.id,
        instrument_id: instrument_id(t)?,
        symbol: m.instrument_symbol.clone(),
        isin: m.instrument_isin.clone(),
        trade_date: iso_date(t.trade_date),
        trade_type: t.trade_type.clone(),
        quantity: to_f64(t.quantity),
        price: to_f64(t.price),
        amount: t.amount.map(to_f64),
        brokerage: to_f64(
            t.brokerage
                .ok_or_else(|| AppError::Internal(format!("trade {} has NULL brokerage", t.id)))?,
        ),
        exchange: t.exchange.clone(),
        segment: t.segment.clone(),
        notes: t.notes.clone(),
        source: t.source.clone(),
        import_batch_id: t.import_batch_id.clone(),
        order_id: t.order_id.clone(),
    })
}

fn instrument_id(t: &Trade) -> AppResult<i32> {
    t.instrument_id
        .ok_or_else(|| AppError::Internal(format!("trade {} has NULL instrument_id", t.id)))
}

/// The 20 most recent import batches.
pub async fn list_imports(pool: &PgPool) -> AppResult<Vec<ImportBatch>> {
    let logs: Vec<CsvImportLog> = sqlx::query_as(
        "SELECT id, batch_id, filename, imported_at, row_count, success_count, error_count, \
         errors_json FROM csv_import_log ORDER BY imported_at DESC LIMIT 20",
    )
    .fetch_all(pool)
    .await?;
    logs.into_iter()
        .map(|log| {
            let missing = |column: &str| {
                AppError::Internal(format!("csv_import_log {} has NULL {column}", log.id))
            };
            Ok(ImportBatch {
                id: log.id,
                batch_id: log.batch_id.clone().ok_or_else(|| missing("batch_id"))?,
                filename: log.filename.clone(),
                imported_at: iso_datetime(log.imported_at.ok_or_else(|| missing("imported_at"))?),
                row_count: log.row_count,
                success_count: log.success_count,
                error_count: log.error_count,
            })
        })
        .collect()
}

/// `POST /trades/import`: each file is imported and committed on its own (a failing file fails
/// the request but keeps the files before it), then the holdings are rebuilt and the XIRR
/// refreshed.
pub async fn import_trades(
    pool: &PgPool,
    files: &[(String, Vec<u8>)],
) -> AppResult<ImportResponse> {
    let mut results = Vec::with_capacity(files.len());
    for (filename, content) in files {
        results.push(import_csv(pool, content, filename).await?);
    }
    let mut tx = pool.begin().await?;
    let recompute = recompute_holdings(&mut tx).await?;
    tx.commit().await?;
    recompute_and_store_xirr(pool).await?;
    let violations = recompute
        .violations
        .into_iter()
        .map(|v| match (v.instrument_id, v.tradingsymbol) {
            (Some(instrument_id), Some(tradingsymbol)) => Ok(ImportViolation {
                instrument_id,
                tradingsymbol,
                isin: v.isin,
                instrument_type: v.instrument_type,
                total_buy: v.total_buy,
                total_sell: v.total_sell,
                net: v.net,
            }),
            _ => Err(AppError::Internal(
                "violation without an instrument id or symbol".into(),
            )),
        })
        .collect::<AppResult<Vec<_>>>()?;
    Ok(ImportResponse {
        results,
        holdings_count: recompute.count,
        violations,
    })
}

/// `POST /trades/split-credit`: a zero-cost BUY that restores quantity lost to a split, bonus or
/// consolidation, then a holdings rebuild and an XIRR refresh.
pub async fn add_split_credit(
    pool: &PgPool,
    form: &SplitCreditForm,
) -> AppResult<SplitCreditResponse> {
    if !form.quantity.is_finite() {
        return Err(AppError::Unprocessable(
            "quantity: Input should be a finite number".into(),
        ));
    }
    if form.quantity <= 0.0 {
        return Err(AppError::BadRequest("quantity must be > 0".into()));
    }
    let mut tx = pool.begin().await?;
    let found: Option<(i32,)> = sqlx::query_as("SELECT id FROM instruments WHERE id = $1")
        .bind(form.instrument_id)
        .fetch_optional(&mut *tx)
        .await?;
    if found.is_none() {
        return Err(AppError::NotFound(format!(
            "instrument {} not found",
            form.instrument_id
        )));
    }
    sqlx::query(
        "INSERT INTO trades (instrument_id, trade_date, trade_type, quantity, price, amount, \
         brokerage, source, notes, created_at) VALUES ($1, $2, 'BUY', $3::numeric, 0, 0, 0, \
         'SPLIT_CREDIT', 'Stock split / bonus / consolidation credit', $4)",
    )
    .bind(form.instrument_id)
    .bind(form.trade_date)
    .bind(exact_decimal(form.quantity))
    .bind(now_ist())
    .execute(&mut *tx)
    .await?;
    let recompute = recompute_holdings(&mut tx).await?;
    tx.commit().await?;
    recompute_and_store_xirr(pool).await?;
    Ok(SplitCreditResponse {
        violations: recompute.violations,
    })
}

/// `DELETE /trades/import/{batch_id}`: removes the batch's trades and log row and rebuilds the
/// holdings (without an XIRR refresh, as in Python).
pub async fn rollback_import(pool: &PgPool, batch_id: &str) -> AppResult<RollbackResponse> {
    let mut tx = pool.begin().await?;
    sqlx::query("DELETE FROM trades WHERE import_batch_id = $1")
        .bind(batch_id)
        .execute(&mut *tx)
        .await?;
    sqlx::query("DELETE FROM csv_import_log WHERE batch_id = $1")
        .bind(batch_id)
        .execute(&mut *tx)
        .await?;
    recompute_holdings(&mut tx).await?;
    tx.commit().await?;
    Ok(RollbackResponse {
        ok: true,
        batch_id: batch_id.to_string(),
    })
}

#[cfg(test)]
mod tests {
    use chrono::NaiveDate;
    use rust_decimal::Decimal;

    use super::*;

    fn row(
        id: i32,
        order_id: Option<&str>,
        qty: &str,
        price: &str,
        amount: Option<&str>,
    ) -> TradeWithInstrument {
        TradeWithInstrument {
            trade: Trade {
                id,
                instrument_id: Some(7),
                trade_date: NaiveDate::from_ymd_opt(2024, 1, 15).unwrap(),
                trade_type: "BUY".into(),
                quantity: qty.parse::<Decimal>().unwrap(),
                price: price.parse::<Decimal>().unwrap(),
                amount: amount.map(|a| a.parse::<Decimal>().unwrap()),
                brokerage: Some(Decimal::ZERO),
                exchange: Some("NSE".into()),
                segment: Some("EQ".into()),
                notes: None,
                source: "CSV_IMPORT".into(),
                import_batch_id: None,
                order_id: order_id.map(String::from),
                created_at: None,
            },
            instrument_symbol: Some("INFY".into()),
            instrument_isin: Some("INE009A01021".into()),
        }
    }

    #[test]
    fn groups_by_order_id_in_first_seen_order() {
        let rows = vec![
            row(5, Some("A"), "2", "100", Some("200")),
            row(4, None, "1", "50", Some("50")),
            row(3, Some("A"), "3", "110", Some("330")),
        ];
        let (total, orders) = group_orders(rows, 1, 50).unwrap();
        assert_eq!(total, 2);
        assert_eq!(orders[0].order_id, "A");
        assert_eq!(orders[0].quantity, 5.0);
        assert_eq!(orders[0].amount, 530.0);
        assert_eq!(orders[0].price, 106.0);
        assert_eq!(
            orders[0].trades.iter().map(|t| t.id).collect::<Vec<_>>(),
            vec![5, 3]
        );
        assert_eq!(orders[1].order_id, "trade_4");
    }

    #[test]
    fn missing_amount_falls_back_to_quantity_times_price() {
        let (_, orders) = group_orders(vec![row(1, None, "4", "2.5", None)], 1, 50).unwrap();
        assert_eq!(orders[0].amount, 10.0);
        assert_eq!(orders[0].trades[0].amount, None);
    }

    #[test]
    fn zero_quantity_order_has_zero_price() {
        let (_, orders) = group_orders(vec![row(1, None, "0", "2.5", Some("0"))], 1, 50).unwrap();
        assert_eq!(orders[0].price, 0.0);
    }

    #[test]
    fn pages_slice_groups_and_past_the_end_is_empty() {
        let rows: Vec<_> = (1..=5)
            .map(|id| row(id, None, "1", "1", Some("1")))
            .collect();
        let (total, orders) = group_orders(rows, 2, 2).unwrap();
        assert_eq!(total, 5);
        assert_eq!(
            orders
                .iter()
                .map(|o| o.order_id.as_str())
                .collect::<Vec<_>>(),
            vec!["trade_3", "trade_4"]
        );
        let rows: Vec<_> = (1..=5)
            .map(|id| row(id, None, "1", "1", Some("1")))
            .collect();
        assert!(group_orders(rows, 999, 50).unwrap().1.is_empty());
    }

    #[test]
    fn null_brokerage_is_an_error_like_python() {
        let mut r = row(1, None, "1", "1", Some("1"));
        r.trade.brokerage = None;
        assert!(group_orders(vec![r], 1, 50).is_err());
    }
}
