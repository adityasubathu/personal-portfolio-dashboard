use serde::{Deserialize, Serialize};

use crate::num::PyNumber;

/// One day of `GET /api/v1/portfolio/nav-history` (`NavPoint` in `frontend/src/types/portfolio.ts`).
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct NavPoint {
    pub date: String,
    pub value: f64,
    pub invested: PyNumber,
    pub unit_nav: Option<f64>,
    pub nifty50: Option<f64>,
    pub nifty500: Option<f64>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct HoldingRow {
    pub instrument_id: i32,
    pub symbol: String,
    #[serde(rename = "type")]
    pub kind: String,
    pub isin: Option<String>,
    pub name: Option<String>,
    pub qty: f64,
    pub avg_price: Option<f64>,
    pub cost: f64,
    pub ltp: Option<f64>,
    pub as_of: Option<String>,
    pub value: f64,
    pub pnl: f64,
    pub pnl_pct: Option<f64>,
    pub xirr: Option<f64>,
    pub nav: Option<f64>,
    pub nav_as_of: Option<String>,
    pub nav_premium: Option<f64>,
    pub prev_close: Option<f64>,
    pub prev_close_date: Option<String>,
    pub day_chg_pct: Option<f64>,
    pub day_chg_abs: Option<f64>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct HoldingsSection {
    pub label: Option<String>,
    pub rows: Vec<HoldingRow>,
    pub day_chg_abs_min: Option<f64>,
    pub day_chg_abs_max: Option<f64>,
}

/// `GET /api/v1/portfolio/direct` (`DirectHoldingsResponse` in `frontend/src/types/portfolio.ts`).
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct DirectHoldingsResponse {
    pub groups: Vec<HoldingsSection>,
    pub sections_enabled: bool,
    pub current_sort: String,
    pub current_dir: String,
    pub total_cost: f64,
    pub total_value: f64,
    pub total_day_chg: f64,
    pub total_day_chg_pct: Option<f64>,
    pub compare: String,
    pub pnl_min: Option<f64>,
    pub pnl_max: Option<f64>,
    pub pnl_pct_min: Option<f64>,
    pub pnl_pct_max: Option<f64>,
    pub xirr_min: Option<f64>,
    pub xirr_max: Option<f64>,
    pub day_chg_abs_min: Option<f64>,
    pub day_chg_abs_max: Option<f64>,
    pub day_chg_pct_min: Option<f64>,
    pub day_chg_pct_max: Option<f64>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum SortDir {
    Asc,
    Desc,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Sections {
    On,
    Off,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Compare {
    PrevClose,
    Open,
}

/// Query string of `GET /api/v1/portfolio/direct`; an unknown `dir`, `sections` or `compare`
/// is a 422, an unknown `sort` falls back to `symbol` in the service.
#[derive(Debug, Deserialize)]
pub struct HoldingsQuery {
    #[serde(default = "default_sort")]
    pub sort: String,
    #[serde(default = "default_dir")]
    pub dir: SortDir,
    #[serde(default = "default_sections")]
    pub sections: Sections,
    #[serde(default = "default_compare")]
    pub compare: Compare,
}

fn default_sort() -> String {
    "symbol".into()
}

fn default_dir() -> SortDir {
    SortDir::Asc
}

fn default_sections() -> Sections {
    Sections::On
}

fn default_compare() -> Compare {
    Compare::PrevClose
}

/// `GET /api/v1/portfolio/summary-cards` (`SummaryCards` in `frontend/src/types/portfolio.ts`).
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct SummaryCards {
    pub total_cost: f64,
    pub total_value: f64,
    pub total_pnl: f64,
    pub last_ltp_update: Option<String>,
    pub xirr: Option<f64>,
}

/// One row of `GET /api/v1/portfolio/instruments` (`InstrumentListItem`).
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct InstrumentListItem {
    pub id: i32,
    pub symbol: Option<String>,
    pub isin: Option<String>,
    pub name: Option<String>,
    #[serde(rename = "type")]
    pub kind: String,
    pub n_prices: i64,
}
