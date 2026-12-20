//! Mirrors `app/schemas/kite.py` and `frontend/src/types/kite.ts`.

use serde::Serialize;

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct KiteLastSync {
    pub synced_at: String,
    pub status: String,
    pub holdings_count: Option<i32>,
    pub positions_count: Option<i32>,
    pub error_message: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct KiteStatus {
    pub configured: bool,
    pub api_key: Option<String>,
    pub token_valid: bool,
    pub token_expiry: Option<String>,
    pub last_sync: Option<KiteLastSync>,
    pub login_url: Option<String>,
}
