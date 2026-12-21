//! Mirrors `app/schemas/mf_changes.py` and the fund-change types in
//! `frontend/src/types/mfBreakdown.ts`.

use serde::Serialize;

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct ChangeBucket {
    pub label: String,
    pub before_pct: f64,
    pub after_pct: f64,
    pub delta_pp: f64,
    pub trade_pp: f64,
    pub drift_pp: f64,
    pub trade_value: f64,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct ChangeDimensions {
    pub asset_class: Vec<ChangeBucket>,
    pub market_cap: Vec<ChangeBucket>,
    pub macro_sector: Vec<ChangeBucket>,
    pub sector: Vec<ChangeBucket>,
    pub industry: Vec<ChangeBucket>,
    pub basic_industry: Vec<ChangeBucket>,
}

impl From<[Vec<ChangeBucket>; 6]> for ChangeDimensions {
    fn from(dims: [Vec<ChangeBucket>; 6]) -> Self {
        let [
            asset_class,
            market_cap,
            macro_sector,
            sector,
            industry,
            basic_industry,
        ] = dims;
        Self {
            asset_class,
            market_cap,
            macro_sector,
            sector,
            industry,
            basic_industry,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct FundChange {
    pub scheme_isin: String,
    pub name: String,
    pub fund_type: Option<String>,
    pub latest_as_of: String,
    pub previous_as_of: Option<String>,
    pub holding_value: f64,
    pub dimensions: Option<ChangeDimensions>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct ChangeRollup {
    pub fund_count: usize,
    pub total_value: f64,
    pub latest_as_of: Vec<String>,
    pub previous_as_of: Vec<String>,
    pub dimensions: ChangeDimensions,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct FundChanges {
    pub funds: Vec<FundChange>,
    pub rollup: Option<ChangeRollup>,
}
