use chrono::NaiveDateTime;

/// Row of `instruments`. Nullability follows the live database, not the SQLAlchemy model.
#[derive(Debug, Clone, sqlx::FromRow)]
pub struct Instrument {
    pub id: i32,
    pub isin: Option<String>,
    pub tradingsymbol: Option<String>,
    pub exchange: Option<String>,
    pub instrument_type: String,
    pub name: Option<String>,
    pub amfi_scheme_code: Option<String>,
    pub kite_instrument_token: Option<i32>,
    pub created_at: Option<NaiveDateTime>,
    pub updated_at: Option<NaiveDateTime>,
}
