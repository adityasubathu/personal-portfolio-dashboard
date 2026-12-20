//! Manual assets, ported from `app/services/manual_assets.py`.

use chrono::NaiveDate;
use rust_decimal::Decimal;
use sqlx::PgPool;

use crate::error::{AppError, AppResult};
use crate::models::manual_asset::ManualAsset;
use crate::num::{py_round, py_sum, to_f64};
use crate::schemas::manual_assets::{
    FdAsset, ForeignEquityAsset, ManualAssetsSummary, SimpleAsset,
};
use crate::services::usdinr::get_usdinr_rate;
use crate::time::{iso_date, today};

/// `compute_fd_value`: future value with quarterly compounding, `P * (1 + r/4)^(4t)`.
pub fn compute_fd_value(
    principal: f64,
    annual_rate: f64,
    start: NaiveDate,
    as_of: NaiveDate,
) -> f64 {
    let days = (as_of - start).num_days();
    if days <= 0 {
        return principal;
    }
    let years = days as f64 / 365.25;
    let n = 4.0;
    principal * (1.0 + annual_rate / (100.0 * n)).powf(n * years)
}

/// Python's truthiness of a `Decimal | None` column.
fn nonzero(value: Option<Decimal>) -> Option<Decimal> {
    value.filter(|d| !d.is_zero())
}

fn simple(asset: &ManualAsset) -> SimpleAsset {
    SimpleAsset {
        id: asset.id,
        label: Some(asset.label.clone()),
        current_value: asset.current_value.map_or(0.0, to_f64),
    }
}

/// `get_manual_assets_summary`: every asset grouped by type, valued in INR, with totals. Of
/// PPF, NPS, cash and USD cash the last row of each type (by id) wins.
pub async fn get_manual_assets_summary(pool: &PgPool) -> AppResult<ManualAssetsSummary> {
    let rows: Vec<ManualAsset> = sqlx::query_as(
        "SELECT id, asset_type, label, principal, interest_rate, start_date, maturity_date, \
         current_value, is_emergency_fund, created_at, updated_at \
         FROM manual_assets ORDER BY manual_assets.asset_type, manual_assets.id",
    )
    .fetch_all(pool)
    .await?;
    let today = today();
    let usdinr_rate = get_usdinr_rate(pool).await?;

    let mut fds = Vec::new();
    let mut ppf = None;
    let mut nps = None;
    let mut cash = None;
    let mut usd_cash = None;
    let mut usd_cash_usd = 0.0_f64;
    let mut foreign_equities = Vec::new();
    for a in &rows {
        match a.asset_type.as_str() {
            "FD" => {
                let principal = nonzero(a.principal);
                let rate = nonzero(a.interest_rate);
                let current = match (principal, rate, a.start_date) {
                    (Some(p), Some(r), Some(start)) => {
                        compute_fd_value(to_f64(p), to_f64(r), start, today)
                    }
                    _ => a.principal.map_or(0.0, to_f64),
                };
                let maturity_value = match (principal, rate, a.start_date, a.maturity_date) {
                    (Some(p), Some(r), Some(start), Some(maturity)) => {
                        compute_fd_value(to_f64(p), to_f64(r), start, maturity)
                    }
                    _ => current,
                };
                let is_emergency_fund = a.is_emergency_fund.ok_or_else(|| {
                    AppError::Internal(format!("manual asset {}: is_emergency_fund is NULL", a.id))
                })?;
                fds.push(FdAsset {
                    id: a.id,
                    label: Some(a.label.clone()),
                    principal: a.principal.map_or(0.0, to_f64),
                    interest_rate: a.interest_rate.map_or(0.0, to_f64),
                    start_date: a.start_date.map(iso_date),
                    maturity_date: a.maturity_date.map(iso_date),
                    current_value: py_round(current, 2),
                    maturity_value: py_round(maturity_value, 2),
                    is_emergency_fund,
                });
            }
            "PPF" => ppf = Some(simple(a)),
            "NPS" => nps = Some(simple(a)),
            "CASH" => cash = Some(simple(a)),
            "USD_CASH" => {
                usd_cash_usd = a.current_value.map_or(0.0, to_f64);
                usd_cash = Some(SimpleAsset {
                    id: a.id,
                    label: Some(a.label.clone()),
                    current_value: py_round(usd_cash_usd * usdinr_rate, 2),
                });
            }
            "FOREIGN_EQ" => {
                let value_usd = a.current_value.map_or(0.0, to_f64);
                foreign_equities.push(ForeignEquityAsset {
                    id: a.id,
                    label: a.label.clone(),
                    value_usd,
                    invested_usd: a.principal.map_or(0.0, to_f64),
                    value_inr: py_round(value_usd * usdinr_rate, 2),
                });
            }
            _ => {}
        }
    }

    let value = |asset: &Option<SimpleAsset>| asset.as_ref().map_or(0.0, |a| a.current_value);
    let total_fd = py_sum(fds.iter().map(|f| f.current_value));
    let emergency_total = py_sum(
        fds.iter()
            .filter(|f| f.is_emergency_fund)
            .map(|f| f.current_value),
    );
    let total_ppf = value(&ppf);
    let total_nps = value(&nps);
    let total_cash = value(&cash) + value(&usd_cash);
    let total_foreign_usd = py_sum(foreign_equities.iter().map(|f| f.value_usd));
    let total_foreign_inr = py_sum(foreign_equities.iter().map(|f| f.value_inr));
    let total_manual = total_fd + total_ppf + total_nps + total_cash + total_foreign_inr;

    Ok(ManualAssetsSummary {
        fds,
        ppf,
        nps,
        cash,
        usd_cash,
        foreign_equities,
        total_fd,
        emergency_total,
        total_ppf,
        total_nps,
        total_cash,
        usd_cash_value_usd: py_round(usd_cash_usd, 2),
        total_foreign_equity_usd: py_round(total_foreign_usd, 2),
        total_foreign_equity_inr: py_round(total_foreign_inr, 2),
        usdinr_rate,
        total_manual,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn date(raw: &str) -> NaiveDate {
        NaiveDate::parse_from_str(raw, "%Y-%m-%d").unwrap()
    }

    #[test]
    fn fd_value_matches_python() {
        // Expected values from `app.services.manual_assets.compute_fd_value` (CPython 3.14).
        for (principal, rate, start, as_of, expected) in [
            (500000.0, 7.1, "2025-01-15", "2026-12-20", 572639.5624774374),
            (
                1000000.0,
                6.5,
                "2025-06-01",
                "2026-06-01",
                1066554.5380748238,
            ),
            (100.0, 7.0, "2025-01-01", "2026-01-01", 107.18081213559567),
            (100.0, 7.0, "2025-01-01", "2025-01-01", 100.0),
            (100.0, 7.0, "2025-01-01", "2024-06-01", 100.0),
            (
                250000.0,
                7.25,
                "2024-03-31",
                "2029-03-31",
                358047.53114612785,
            ),
        ] {
            let got = compute_fd_value(principal, rate, date(start), date(as_of));
            assert!(
                (got - expected).abs() <= 1e-12 * expected,
                "{principal} {rate} {start} {as_of}: {got} vs {expected}"
            );
        }
    }
}
