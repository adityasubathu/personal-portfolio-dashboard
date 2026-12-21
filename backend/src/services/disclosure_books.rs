//! `app/services/disclosure_books.py`: the raw OpenFin holdings books of every held active
//! equity fund, kept for the last `RETENTION_MONTHS` calendar months of each fund's newest
//! disclosure (missing books fetched, older ones pruned).

use std::collections::HashSet;

use chrono::{Datelike, NaiveDate};
use indexmap::IndexMap;
use serde_json::{Value, json};

use crate::config::Config;
use crate::db::Session;
use crate::error::{AppError, AppResult};
use crate::progress::Progress;
use crate::pyjson::{py_get, py_iter, py_len, py_str};
use crate::services::amfi_nav;
use crate::services::kite_client::{truthy, type_name};
use crate::services::mf_ingest::{
    OpenfinError, catalog_by_isin, catalog_entry, fetch_catalog, fetch_fund_holdings, fund_name,
    held_funds, key, py_fromisoformat,
};
use crate::time::{iso_date, now_ist};

pub const RETENTION_MONTHS: i32 = 3;
pub const ACTIVE_EQUITY_MARKER: &str = "Equity Scheme";

/// `is_active_equity`: an AMFI category naming an equity scheme (ETFs, arbitrage and hybrid
/// funds are not).
pub fn is_active_equity(amfi_category: Option<&str>) -> bool {
    amfi_category.unwrap_or("").contains(ACTIVE_EQUITY_MARKER)
}

/// `months_apart`: calendar months between two dates, ignoring the day.
pub fn months_apart(later: NaiveDate, earlier: NaiveDate) -> i32 {
    (later.year() - earlier.year()) * 12 + later.month() as i32 - earlier.month() as i32
}

/// `dates_to_keep`: the distinct dates within `RETENTION_MONTHS` calendar months of the newest,
/// newest first.
pub fn dates_to_keep(available: &[NaiveDate]) -> Vec<NaiveDate> {
    let mut dates: Vec<NaiveDate> = available.to_vec();
    dates.sort_unstable_by(|a, b| b.cmp(a));
    dates.dedup();
    let Some(&newest) = dates.first() else {
        return dates;
    };
    dates
        .into_iter()
        .filter(|d| months_apart(newest, *d) < RETENTION_MONTHS)
        .collect()
}

/// `is_active_equity(entry.get("category"))`, which raises for a non-string category.
fn entry_is_active_equity(entry: &Value) -> AppResult<bool> {
    match py_get(entry, "category").map_err(AppError::Internal)? {
        Some(Value::String(s)) => Ok(is_active_equity(Some(s))),
        Some(v) if truthy(v) => Err(AppError::Internal(format!(
            "argument of type '{}' is not a container or iterable",
            type_name(v)
        ))),
        _ => Ok(false),
    }
}

/// `dates_to_keep(entry.get("available_as_of") or [])`.
fn entry_dates(entry: &Value) -> AppResult<Vec<NaiveDate>> {
    let available = match py_get(entry, "available_as_of").map_err(AppError::Internal)? {
        Some(v) if truthy(v) => py_iter(v).map_err(AppError::Internal)?,
        _ => Vec::new(),
    };
    let dates = available
        .iter()
        .map(py_fromisoformat)
        .collect::<AppResult<Vec<_>>>()?;
    Ok(dates_to_keep(&dates))
}

/// `sync_disclosure_books`: fetches each missing book of each held active equity fund, prunes
/// books older than the retention window and books of funds no longer targeted, and commits. A
/// failed catalog fetch returns `{"error": …}` without committing.
pub async fn sync_disclosure_books(
    session: &mut Session,
    config: &Config,
    progress: &Progress,
) -> AppResult<Value> {
    let held = held_funds(session.conn(), true).await?;
    let mut names: std::collections::HashMap<String, String> = Default::default();
    for fund in &held {
        names.insert(fund.isin.clone().unwrap_or_default(), fund_name(fund));
    }
    let http = amfi_nav::http_client()?;
    let base = &config.openfin_base_url;
    let catalog = match fetch_catalog(&http, base).await {
        Ok(catalog) => catalog,
        Err(OpenfinError::Http(error)) => {
            return Ok(json!({ "error": format!("OpenFin catalog fetch failed: {error}") }));
        }
        Err(OpenfinError::Fatal(error)) => return Err(error),
    };
    let by_isin = catalog_by_isin(&catalog)?;

    let mut targets: IndexMap<String, (Value, Vec<NaiveDate>)> = IndexMap::new();
    for fund in &held {
        let Some(entry) = catalog_entry(&catalog, &by_isin, fund) else {
            continue;
        };
        if entry_is_active_equity(entry)? {
            let keep = entry_dates(entry)?;
            targets.insert(fund.isin.clone().unwrap_or_default(), (entry.clone(), keep));
        }
    }

    let stored: HashSet<(String, NaiveDate)> = sqlx::query_as::<_, (String, NaiveDate)>(
        "SELECT mf_disclosure_book.scheme_isin, mf_disclosure_book.as_of FROM mf_disclosure_book",
    )
    .fetch_all(session.conn())
    .await?
    .into_iter()
    .collect();

    let mut fetched = 0;
    let mut errors: Vec<String> = Vec::new();
    for (isin, (entry, keep)) in &targets {
        let name = &names[isin];
        for as_of in keep {
            if stored.contains(&(isin.clone(), *as_of)) {
                continue;
            }
            let amfi_code = py_str(key(entry, "amfi_code")?);
            let Some(book) =
                fetch_fund_holdings(&http, base, &amfi_code, &iso_date(*as_of)).await?
            else {
                errors.push(format!("{name}: no holdings for {}", iso_date(*as_of)));
                continue;
            };
            let meta = key(&book, "meta")?;
            let served = py_fromisoformat(key(meta, "as_of")?)?;
            if served != *as_of {
                errors.push(format!(
                    "{name}: asked for {}, server served {} — not stored",
                    iso_date(*as_of),
                    iso_date(served)
                ));
                continue;
            }
            let empty = json!([]);
            let holdings = py_get(&book, "holdings")
                .map_err(AppError::Internal)?
                .unwrap_or(&empty);
            let category = py_get(entry, "category")
                .map_err(AppError::Internal)?
                .filter(|v| !v.is_null())
                .map(py_str);
            sqlx::query(
                "INSERT INTO mf_disclosure_book (scheme_isin, amfi_code, amfi_category, as_of, \
                 meta, holdings, fetched_at) VALUES ($1, $2, $3, $4, $5, $6, $7) \
                 ON CONFLICT ON CONSTRAINT uq_mf_disclosure_book_scheme_as_of DO NOTHING",
            )
            .bind(isin)
            .bind(&amfi_code)
            .bind(category)
            .bind(as_of)
            .bind(meta)
            .bind(holdings)
            .bind(now_ist())
            .execute(session.conn())
            .await?;
            fetched += 1;
            progress.log(format!(
                "Disclosure history: {name} {} ({} holdings)",
                iso_date(*as_of),
                py_len(holdings).map_err(AppError::Internal)?
            ));
        }
    }

    let mut pruned = 0;
    for (isin, (_, keep)) in &targets {
        if let Some(oldest) = keep.iter().min() {
            pruned += sqlx::query(
                "DELETE FROM mf_disclosure_book WHERE mf_disclosure_book.scheme_isin = $1 \
                 AND mf_disclosure_book.as_of < $2",
            )
            .bind(isin)
            .bind(oldest)
            .execute(session.conn())
            .await?
            .rows_affected();
        }
    }
    let target_isins: Vec<&String> = targets.keys().collect();
    pruned += sqlx::query(
        "DELETE FROM mf_disclosure_book WHERE NOT (mf_disclosure_book.scheme_isin = ANY($1))",
    )
    .bind(&target_isins)
    .execute(session.conn())
    .await?
    .rows_affected();
    session.commit().await?;

    progress.log(format!(
        "Disclosure history: {} active equity fund(s), {fetched} book(s) fetched, {pruned} pruned",
        targets.len()
    ));
    errors.truncate(30);
    Ok(json!({
        "funds": targets.len(),
        "fetched": fetched,
        "pruned": pruned,
        "errors": errors,
    }))
}

#[cfg(test)]
mod tests {
    //! `tests/test_disclosure_books.py`.
    use super::*;

    fn d(y: i32, m: u32, day: u32) -> NaiveDate {
        NaiveDate::from_ymd_opt(y, m, day).unwrap()
    }

    fn parse(dates: &[&str]) -> Vec<NaiveDate> {
        dates.iter().map(|s| s.parse().unwrap()).collect()
    }

    #[test]
    fn months_apart_same_month() {
        assert_eq!(months_apart(d(2026, 10, 31), d(2026, 10, 15)), 0);
    }

    #[test]
    fn months_apart_across_year() {
        assert_eq!(months_apart(d(2027, 1, 31), d(2026, 11, 30)), 2);
    }

    #[test]
    fn monthly_keeps_three() {
        let available = parse(&[
            "2026-10-31",
            "2026-09-30",
            "2026-08-31",
            "2026-07-31",
            "2026-06-30",
        ]);
        assert_eq!(
            dates_to_keep(&available),
            vec![d(2026, 10, 31), d(2026, 9, 30), d(2026, 8, 31)]
        );
    }

    #[test]
    fn fortnightly_keeps_both_halves_of_each_month() {
        let available = parse(&[
            "2026-11-15",
            "2026-10-31",
            "2026-10-15",
            "2026-09-30",
            "2026-09-15",
            "2026-08-31",
            "2026-08-15",
            "2026-07-31",
        ]);
        assert_eq!(
            dates_to_keep(&available),
            vec![
                d(2026, 11, 15),
                d(2026, 10, 31),
                d(2026, 10, 15),
                d(2026, 9, 30),
                d(2026, 9, 15)
            ]
        );
    }

    #[test]
    fn unsorted_and_duplicate_input() {
        let available = parse(&["2026-08-31", "2026-10-31", "2026-10-31"]);
        assert_eq!(
            dates_to_keep(&available),
            vec![d(2026, 10, 31), d(2026, 8, 31)]
        );
    }

    #[test]
    fn empty() {
        assert!(dates_to_keep(&[]).is_empty());
    }

    #[test]
    fn active_equity_categories() {
        assert!(is_active_equity(Some(
            "Open Ended Schemes ( Equity Scheme - Small Cap Fund )"
        )));
        assert!(is_active_equity(Some(
            "Open Ended Schemes ( Equity Scheme - ELSS )"
        )));
        assert!(!is_active_equity(Some(
            "Open Ended Schemes ( Hybrid Scheme - Arbitrage Fund )"
        )));
        assert!(!is_active_equity(Some(
            "Open Ended Schemes ( Exchange Traded Funds (ETFs) - Equity ETF )"
        )));
        assert!(!is_active_equity(Some(
            "Open Ended Schemes ( Other Scheme - Other  ETFs )"
        )));
        assert!(!is_active_equity(None));
    }
}
