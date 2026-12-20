use chrono::{NaiveDate, NaiveDateTime};
use rust_decimal::Decimal;

/// Row of `trades`. Nullability follows the live database, not the SQLAlchemy model.
#[derive(Debug, Clone, sqlx::FromRow)]
pub struct Trade {
    pub id: i32,
    pub instrument_id: Option<i32>,
    pub trade_date: NaiveDate,
    pub trade_type: String,
    pub quantity: Decimal,
    pub price: Decimal,
    pub amount: Option<Decimal>,
    pub brokerage: Option<Decimal>,
    pub exchange: Option<String>,
    pub segment: Option<String>,
    pub notes: Option<String>,
    pub source: String,
    pub import_batch_id: Option<String>,
    pub order_id: Option<String>,
    pub created_at: Option<NaiveDateTime>,
}
