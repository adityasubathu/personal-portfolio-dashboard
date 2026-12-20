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
pub struct KiteDiscrepancy {
    /// `new_on_kite`, `missing_from_kite` or `quantity_mismatch`.
    pub kind: &'static str,
    pub symbol: String,
    pub isin: String,
    pub kite_qty: Option<String>,
    pub local_qty: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct KiteSyncResult {
    pub synced_at: String,
    pub status: String,
    pub holdings_count: usize,
    pub positions_count: usize,
    pub error_message: Option<String>,
    pub discrepancies: Vec<KiteDiscrepancy>,
}

/// `POST /api/v1/portfolio/update-ltp`.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct LtpUpdate {
    pub updated: usize,
    pub timestamp: String,
    pub errors: Vec<String>,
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
