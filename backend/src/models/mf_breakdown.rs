//! Rows of the MF breakdown tables (`app/models/mf_breakdown.py`) that the Rust services read.
//! Nullability follows the live database (`amfi_market_cap.name_normalized` is nullable there).

/// Row of `amfi_market_cap` (AMFI's market-cap list with the NSE levels learned for each ISIN).
#[derive(Debug, Clone, sqlx::FromRow)]
#[cfg_attr(test, derive(serde::Deserialize))]
pub struct AmfiMarketCap {
    pub id: i32,
    pub company_name: String,
    pub isin: Option<String>,
    pub aliases: Option<String>,
    pub categorization: String,
    pub sector: Option<String>,
    pub macro_sector: Option<String>,
    pub industry: Option<String>,
    pub basic_industry: Option<String>,
    pub name_normalized: Option<String>,
}

/// Row of `equity_category_override` (a manual market-cap category per normalised name).
#[derive(Debug, Clone, sqlx::FromRow)]
pub struct EquityCategoryOverride {
    pub name_normalized: String,
    pub category: String,
}

/// Row of `equity_sector_override` (manual NSE levels per normalised name).
#[derive(Debug, Clone, sqlx::FromRow)]
pub struct EquitySectorOverride {
    pub id: i32,
    pub name_normalized: String,
    pub raw_name: String,
    pub macro_sector: Option<String>,
    pub sector: Option<String>,
    pub industry: Option<String>,
    pub basic_industry: Option<String>,
}

impl EquitySectorOverride {
    /// The four levels in `CLASSIFICATION_LEVELS` order.
    pub fn levels(&self) -> crate::services::nse_industry::Levels {
        [
            self.macro_sector.clone(),
            self.sector.clone(),
            self.industry.clone(),
            self.basic_industry.clone(),
        ]
    }
}

/// Row of `nse_industry_classification` (NSE's levels per ISIN; never deleted).
#[derive(Debug, Clone, sqlx::FromRow)]
pub struct NseIndustryClassification {
    pub isin: String,
    pub status: String,
}

pub const AMFI_MARKET_CAP_COLUMNS: &str = "amfi_market_cap.id, amfi_market_cap.company_name, \
     amfi_market_cap.isin, amfi_market_cap.aliases, amfi_market_cap.categorization, \
     amfi_market_cap.sector, amfi_market_cap.macro_sector, amfi_market_cap.industry, \
     amfi_market_cap.basic_industry, amfi_market_cap.name_normalized";

pub const EQUITY_SECTOR_OVERRIDE_COLUMNS: &str = "equity_sector_override.id, \
     equity_sector_override.name_normalized, equity_sector_override.raw_name, \
     equity_sector_override.macro_sector, equity_sector_override.sector, \
     equity_sector_override.industry, equity_sector_override.basic_industry";

/// Row of `mf_scheme_breakdown` (one holding of a fund's latest disclosure, as a % of NAV).
#[derive(Debug, Clone, sqlx::FromRow)]
pub struct MfSchemeBreakdown {
    pub id: i32,
    pub scheme_isin: String,
    pub name: String,
    pub holding_type: String,
    pub holdings_pct: rust_decimal::Decimal,
    pub category: String,
    pub isin: Option<String>,
    pub macro_sector: Option<String>,
    pub sector: Option<String>,
    pub industry: Option<String>,
    pub basic_industry: Option<String>,
    pub as_of: Option<chrono::NaiveDate>,
    pub updated_at: Option<chrono::NaiveDateTime>,
}

impl MfSchemeBreakdown {
    /// The four levels in `CLASSIFICATION_LEVELS` order.
    pub fn levels(&self) -> crate::services::nse_industry::Levels {
        [
            self.macro_sector.clone(),
            self.sector.clone(),
            self.industry.clone(),
            self.basic_industry.clone(),
        ]
    }
}

pub const MF_SCHEME_BREAKDOWN_COLUMNS: &str = "mf_scheme_breakdown.id, \
     mf_scheme_breakdown.scheme_isin, mf_scheme_breakdown.name, mf_scheme_breakdown.holding_type, \
     mf_scheme_breakdown.holdings_pct, mf_scheme_breakdown.category, mf_scheme_breakdown.isin, \
     mf_scheme_breakdown.macro_sector, mf_scheme_breakdown.sector, mf_scheme_breakdown.industry, \
     mf_scheme_breakdown.basic_industry, mf_scheme_breakdown.as_of, mf_scheme_breakdown.updated_at";

/// Row of `mf_disclosure_book` (one raw OpenFin holdings book per fund and disclosure date).
#[derive(Debug, Clone, sqlx::FromRow)]
pub struct MfDisclosureBook {
    pub scheme_isin: String,
    pub amfi_category: Option<String>,
    pub as_of: chrono::NaiveDate,
    pub meta: serde_json::Value,
    pub holdings: serde_json::Value,
}
