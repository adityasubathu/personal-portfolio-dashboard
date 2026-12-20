use chrono::NaiveDateTime;

/// Row of `kite_config` (a singleton: `id = 1`).
#[derive(Debug, Clone, sqlx::FromRow)]
pub struct KiteConfig {
    pub id: i32,
    pub api_key: String,
    pub api_secret: String,
    pub access_token: Option<String>,
    pub access_token_expiry: Option<NaiveDateTime>,
    pub redirect_url: Option<String>,
    pub updated_at: Option<NaiveDateTime>,
}

/// Row of `kite_sync_log` (the legacy `mf_holdings_count` column is never read or written).
#[derive(Debug, Clone, sqlx::FromRow)]
pub struct KiteSyncLog {
    pub id: i32,
    pub synced_at: Option<NaiveDateTime>,
    pub status: String,
    pub holdings_count: Option<i32>,
    pub positions_count: Option<i32>,
    pub error_message: Option<String>,
    pub access_token_hint: Option<String>,
}
