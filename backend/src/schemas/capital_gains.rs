use serde::Serialize;

use crate::num::PyNumber;

/// `GET /api/v1/capital-gains/years` (`AvailableFYsResponse` in `frontend/src/types/capitalGains.ts`).
#[derive(Debug, Serialize)]
pub struct AvailableFys {
    pub fys: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct GainBucket {
    pub key: String,
    pub label: String,
    pub gross_gain: f64,
    pub setoff_applied: f64,
    pub exemption_applied: f64,
    pub taxable: f64,
    pub rate: Option<f64>,
    pub est_tax: Option<f64>,
}

#[derive(Debug, Serialize)]
pub struct RealizedLotOut {
    pub symbol: String,
    pub name: Option<String>,
    pub asset_category: String,
    pub buy_date: String,
    pub sell_date: String,
    pub qty: f64,
    pub buy_value: f64,
    pub sell_value: f64,
    pub expenses: f64,
    pub gain: f64,
    pub holding_days: i64,
    pub tax_bucket: String,
    pub flags: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct AttentionItem {
    pub symbol: String,
    pub name: Option<String>,
    pub asset_category: String,
    pub sell_date: String,
    pub qty: f64,
    pub sell_value: f64,
    pub flags: Vec<String>,
    pub reason: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize)]
pub struct IntradayInfo {
    pub trades: i64,
    pub pnl: f64,
}

#[derive(Debug, Serialize)]
pub struct CgTotals {
    pub gross_gain: PyNumber,
    pub est_tax: PyNumber,
}

/// `GET /api/v1/capital-gains/{fy}` (`CapitalGainsResponse`).
#[derive(Debug, Serialize)]
pub struct CapitalGainsResponse {
    pub fy: String,
    pub buckets: Vec<GainBucket>,
    pub lots: Vec<RealizedLotOut>,
    pub intraday: IntradayInfo,
    pub attention: Vec<AttentionItem>,
    pub totals: CgTotals,
}
