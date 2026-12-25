//! Mirrors `app/schemas/manual_assets.py` and `frontend/src/types/manualAssets.ts`.

use serde::Serialize;

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct FdAsset {
    pub id: i32,
    pub label: Option<String>,
    pub principal: f64,
    pub interest_rate: f64,
    pub start_date: Option<String>,
    pub maturity_date: Option<String>,
    pub current_value: f64,
    pub maturity_value: f64,
    pub is_emergency_fund: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct SimpleAsset {
    pub id: i32,
    pub label: Option<String>,
    pub current_value: f64,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct ForeignEquityAsset {
    pub id: i32,
    pub label: String,
    pub value_usd: f64,
    pub invested_usd: f64,
    pub value_inr: f64,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct ManualAssetsSummary {
    pub fds: Vec<FdAsset>,
    pub ppf: Option<SimpleAsset>,
    pub nps: Option<SimpleAsset>,
    pub cash: Option<SimpleAsset>,
    pub usd_cash: Option<SimpleAsset>,
    pub foreign_equities: Vec<ForeignEquityAsset>,
    pub total_fd: f64,
    pub emergency_total: f64,
    pub total_ppf: f64,
    pub total_nps: f64,
    pub total_cash: f64,
    pub usd_cash_value_usd: f64,
    pub total_foreign_equity_usd: f64,
    pub total_foreign_equity_inr: f64,
    pub usdinr_rate: f64,
    pub total_manual: f64,
}

/// `POST /api/v1/usdinr/refresh` and `/manual`: the payload stored under `app_config.usdinr_rate`.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct UsdinrInfo {
    pub rate: f64,
    pub source: String,
    pub fetched_at: String,
}
