use chrono::{NaiveDate, NaiveDateTime};
use rust_decimal::Decimal;

/// Row of `manual_assets`. Nullability follows the live database, not the SQLAlchemy model.
#[derive(Debug, Clone, sqlx::FromRow)]
pub struct ManualAsset {
    pub id: i32,
    pub asset_type: String,
    pub label: String,
    pub principal: Option<Decimal>,
    pub interest_rate: Option<Decimal>,
    pub start_date: Option<NaiveDate>,
    pub maturity_date: Option<NaiveDate>,
    pub current_value: Option<Decimal>,
    pub is_emergency_fund: Option<bool>,
    pub created_at: Option<NaiveDateTime>,
    pub updated_at: Option<NaiveDateTime>,
}
