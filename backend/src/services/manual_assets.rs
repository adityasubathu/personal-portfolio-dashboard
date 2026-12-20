//! Manual assets, ported from `app/services/manual_assets.py`.

use chrono::NaiveDate;
use rust_decimal::Decimal;
use sqlx::PgPool;

use crate::error::{AppError, AppResult};
use crate::models::manual_asset::ManualAsset;
use crate::num::{exact_decimal, py_round, py_sum, to_f64};
use crate::schemas::manual_assets::{
    FdAsset, ForeignEquityAsset, ManualAssetsSummary, SimpleAsset,
};
use crate::services::usdinr::get_usdinr_rate;
use crate::time::{iso_date, now_ist, today};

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

/// The fields of `POST /api/v1/manual-assets/fd`.
pub struct NewFd {
    pub label: String,
    pub principal: f64,
    pub interest_rate: f64,
    pub start_date: NaiveDate,
    pub maturity_date: NaiveDate,
    pub is_emergency_fund: bool,
}

/// `add_fd`. Floats are bound as `exact_decimal` text like asyncpg's `Decimal(float)`.
pub async fn add_fd(pool: &PgPool, fd: &NewFd) -> AppResult<()> {
    let now = now_ist();
    sqlx::query(
        "INSERT INTO manual_assets (asset_type, label, principal, interest_rate, start_date, \
         maturity_date, is_emergency_fund, created_at, updated_at) \
         VALUES ('FD', $1, $2::numeric, $3::numeric, $4, $5, $6, $7, $7)",
    )
    .bind(&fd.label)
    .bind(exact_decimal(fd.principal))
    .bind(exact_decimal(fd.interest_rate))
    .bind(fd.start_date)
    .bind(fd.maturity_date)
    .bind(fd.is_emergency_fund)
    .bind(now)
    .execute(pool)
    .await?;
    Ok(())
}

/// `set_fd_emergency_fund`: no-op unless `asset_id` is an FD.
pub async fn set_fd_emergency_fund(
    pool: &PgPool,
    asset_id: i32,
    is_emergency_fund: bool,
) -> AppResult<()> {
    sqlx::query(
        "UPDATE manual_assets SET is_emergency_fund = $2, updated_at = $3 \
         WHERE id = $1 AND asset_type = 'FD'",
    )
    .bind(asset_id)
    .bind(is_emergency_fund)
    .bind(now_ist())
    .execute(pool)
    .await?;
    Ok(())
}

/// The PPF, NPS, cash and USD cash routes: update the one row of `asset_type`, or create it.
/// More than one such row is a 500, like SQLAlchemy's `scalar_one_or_none()`.
pub async fn upsert_single(
    pool: &PgPool,
    asset_type: &str,
    label: &str,
    current_value: f64,
) -> AppResult<()> {
    let mut tx = pool.begin().await?;
    let ids: Vec<i32> = sqlx::query_scalar("SELECT id FROM manual_assets WHERE asset_type = $1")
        .bind(asset_type)
        .fetch_all(&mut *tx)
        .await?;
    let now = now_ist();
    match ids.as_slice() {
        [] => {
            sqlx::query(
                "INSERT INTO manual_assets (asset_type, label, current_value, \
                 is_emergency_fund, created_at, updated_at) \
                 VALUES ($1, $2, $3::numeric, false, $4, $4)",
            )
            .bind(asset_type)
            .bind(label)
            .bind(exact_decimal(current_value))
            .bind(now)
            .execute(&mut *tx)
            .await?;
        }
        [id] => {
            sqlx::query(
                "UPDATE manual_assets SET current_value = $2::numeric, label = $3, \
                 updated_at = $4 WHERE id = $1",
            )
            .bind(id)
            .bind(exact_decimal(current_value))
            .bind(label)
            .bind(now)
            .execute(&mut *tx)
            .await?;
        }
        _ => {
            return Err(AppError::Internal(
                "Multiple rows were found when one or none was required".into(),
            ));
        }
    }
    tx.commit().await?;
    Ok(())
}

/// Python's `invested_value or None`.
fn invested(value: f64) -> Option<String> {
    (value != 0.0).then(|| exact_decimal(value))
}

/// `add_foreign_equity`.
pub async fn add_foreign_equity(
    pool: &PgPool,
    label: &str,
    current_value: f64,
    invested_value: f64,
) -> AppResult<()> {
    sqlx::query(
        "INSERT INTO manual_assets (asset_type, label, current_value, principal, \
         is_emergency_fund, created_at, updated_at) \
         VALUES ('FOREIGN_EQ', $1, $2::numeric, $3::numeric, false, $4, $4)",
    )
    .bind(label)
    .bind(exact_decimal(current_value))
    .bind(invested(invested_value))
    .bind(now_ist())
    .execute(pool)
    .await?;
    Ok(())
}

/// `update_foreign_equity`: no-op unless `asset_id` is a foreign equity.
pub async fn update_foreign_equity(
    pool: &PgPool,
    asset_id: i32,
    label: &str,
    current_value: f64,
    invested_value: f64,
) -> AppResult<()> {
    sqlx::query(
        "UPDATE manual_assets SET label = $2, current_value = $3::numeric, \
         principal = $4::numeric, updated_at = $5 WHERE id = $1 AND asset_type = 'FOREIGN_EQ'",
    )
    .bind(asset_id)
    .bind(label)
    .bind(exact_decimal(current_value))
    .bind(invested(invested_value))
    .bind(now_ist())
    .execute(pool)
    .await?;
    Ok(())
}

/// `delete_asset`: any type; an unknown id is a no-op.
pub async fn delete_asset(pool: &PgPool, asset_id: i32) -> AppResult<()> {
    sqlx::query("DELETE FROM manual_assets WHERE id = $1")
        .bind(asset_id)
        .execute(pool)
        .await?;
    Ok(())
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
