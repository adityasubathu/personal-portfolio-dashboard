use chrono::{NaiveDate, NaiveDateTime};
use rust_decimal::Decimal;

/// Row of `holdings`. Nullability follows the live database, not the SQLAlchemy model.
#[derive(Debug, Clone, sqlx::FromRow)]
pub struct Holding {
    pub id: i32,
    pub instrument_id: Option<i32>,
    pub quantity: Decimal,
    pub average_price: Option<Decimal>,
    pub total_cost: Option<Decimal>,
    pub last_price: Option<Decimal>,
    pub last_price_at: Option<NaiveDateTime>,
    pub unrealised_pnl: Option<Decimal>,
    pub kite_synced: Option<bool>,
    pub kite_synced_at: Option<NaiveDateTime>,
    pub updated_at: Option<NaiveDateTime>,
    pub xirr: Option<Decimal>,
    pub xirr_as_of: Option<NaiveDate>,
}
