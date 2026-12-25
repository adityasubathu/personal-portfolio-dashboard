use chrono::{NaiveDate, NaiveDateTime};
use rust_decimal::Decimal;

/// Row of `nav_history` (MF/ETF daily NAV).
#[derive(Debug, Clone, sqlx::FromRow)]
pub struct NavHistory {
    pub id: i32,
    pub instrument_id: Option<i32>,
    pub nav_date: NaiveDate,
    pub nav: Decimal,
    pub created_at: Option<NaiveDateTime>,
}
