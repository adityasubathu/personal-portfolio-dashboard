use chrono::{NaiveDate, NaiveDateTime};
use rust_decimal::Decimal;

/// Row of `price_history` (Kite daily OHLC).
#[derive(Debug, Clone, sqlx::FromRow)]
pub struct PriceHistory {
    pub id: i32,
    pub instrument_id: Option<i32>,
    pub price_date: NaiveDate,
    pub open: Option<Decimal>,
    pub high: Option<Decimal>,
    pub low: Option<Decimal>,
    pub close: Decimal,
    pub created_at: Option<NaiveDateTime>,
}
