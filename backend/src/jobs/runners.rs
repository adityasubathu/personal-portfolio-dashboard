//! `app/services/job_runners.py`: the body of each job kind, and the summary line stored with
//! its result.

use std::time::Duration;

use serde_json::{Map, Value, json};
use tokio::time::Instant;

use crate::db::Session;
use crate::error::{AppError, AppResult};
use crate::jobs::manager::JobContext;
use crate::progress::Progress;
use crate::services::kite_client::truthy;
use crate::services::mfapi_nav::{self, Source};
use crate::services::{
    amfi_nav, disclosure_books, kite_historical, kite_sync, mf_ingest, nse_industry, xirr,
};

pub const MF_NAV_HISTORY: &str = "mf_nav_history";
pub const KITE_PRICE_HISTORY: &str = "kite_price_history";
pub const KITE_INDEX_HISTORY: &str = "kite_index_history";
pub const MF_DISCLOSURES: &str = "mf_disclosures";
pub const KITE_LOGIN_TIMEOUT: Duration = Duration::from_secs(600);
pub const KITE_LOGIN_POLL: Duration = Duration::from_secs(2);
/// `NAV_SOURCES`.
pub const NAV_SOURCES: [&str; 3] = ["mfapi", "finapi", "amfi"];

/// The `RUNNERS` key for `kind`, if this process runs it.
pub fn runnable(kind: &str) -> Option<&'static str> {
    [
        MF_NAV_HISTORY,
        KITE_PRICE_HISTORY,
        KITE_INDEX_HISTORY,
        MF_DISCLOSURES,
    ]
    .into_iter()
    .find(|k| *k == kind)
}

/// `kind in GRACEFUL_CANCEL`: both Kite kinds stop between instruments via the Kite cancel flag.
pub fn graceful_cancel(kind: &str) -> bool {
    matches!(kind, KITE_PRICE_HISTORY | KITE_INDEX_HISTORY)
}

/// Runs the job body of `kind` (one of `runnable`'s kinds) and returns its result.
pub async fn run(
    kind: &str,
    ctx: &JobContext,
    params: &Value,
    progress: Progress,
) -> AppResult<Value> {
    match kind {
        MF_NAV_HISTORY => run_mf_nav_history(ctx, params, &progress).await,
        KITE_PRICE_HISTORY => run_kite_price_history(ctx, &progress).await,
        KITE_INDEX_HISTORY => run_kite_index_history(ctx, &progress).await,
        MF_DISCLOSURES => run_mf_disclosures(ctx, &progress).await,
        other => Err(AppError::BadRequest(format!("Unknown job kind: {other}"))),
    }
}

/// The summary line of `kind`'s result.
pub fn summarize(kind: &str, result: &Value) -> String {
    match kind {
        MF_NAV_HISTORY => summarize_mf_nav_history(result),
        KITE_PRICE_HISTORY => summarize_kite_price_history(result),
        KITE_INDEX_HISTORY => summarize_kite_index_history(result),
        MF_DISCLOSURES => summarize_mf_disclosures(result),
        _ => String::new(),
    }
}

/// `run_mf_nav_history`: the AMFI daily feed, or NAV history from mfapi.in / finapi (default
/// mfapi), then XIRR. The result is `{"source": …, **sync result}`.
async fn run_mf_nav_history(
    ctx: &JobContext,
    params: &Value,
    progress: &Progress,
) -> AppResult<Value> {
    let source = match params.get("source") {
        None => "mfapi",
        Some(Value::String(s)) if NAV_SOURCES.contains(&s.as_str()) => s.as_str(),
        other => {
            return Err(AppError::Invalid(format!(
                "Unknown NAV source: {}",
                py_str(other, "mfapi")
            )));
        }
    };
    let state = &ctx.state;
    let result = if source == "amfi" {
        progress.log("Fetching latest NAVs from the AMFI daily feed…");
        serde_json::to_value(amfi_nav::sync_mf_navs(&state.pool, &state.config).await?)
    } else {
        let source = if source == "finapi" {
            Source::Finapi
        } else {
            Source::Mfapi
        };
        progress.log(format!("Syncing NAV history from {}…", source.label()));
        serde_json::to_value(
            mfapi_nav::sync_nav_history(&state.pool, &state.config, source, progress).await?,
        )
    }
    .map_err(|error| AppError::Internal(error.to_string()))?;
    progress.log("Recomputing XIRR…");
    xirr::recompute_and_store_xirr(&state.pool).await?;
    let mut out = Map::new();
    out.insert("source".into(), json!(source));
    if let Value::Object(fields) = result {
        out.extend(fields);
    }
    Ok(Value::Object(out))
}

async fn kite_token_ready(ctx: &JobContext) -> AppResult<bool> {
    let config = kite_sync::find_config(&ctx.state.pool)
        .await?
        .ok_or_else(|| {
            AppError::Invalid("Kite not configured. Add API key and secret first.".into())
        })?;
    Ok(kite_sync::is_token_valid(&config))
}

/// `_wait_for_kite_login`: with no usable token, waits as `waiting_login` for up to
/// `KITE_LOGIN_TIMEOUT`, checking every `KITE_LOGIN_POLL`.
async fn wait_for_kite_login(ctx: &JobContext, progress: &Progress) -> AppResult<()> {
    if kite_token_ready(ctx).await? {
        return Ok(());
    }
    let minutes = KITE_LOGIN_TIMEOUT.as_secs() / 60;
    ctx.set_status("waiting_login").await?;
    progress.log(format!(
        "Kite token expired — waiting up to {minutes} min for login…"
    ));
    let deadline = Instant::now() + KITE_LOGIN_TIMEOUT;
    while Instant::now() < deadline {
        tokio::time::sleep(KITE_LOGIN_POLL).await;
        if kite_token_ready(ctx).await? {
            ctx.set_status("running").await?;
            progress.log("Kite login detected — starting sync.");
            return Ok(());
        }
    }
    Err(AppError::Invalid(format!(
        "Kite login not completed within {minutes} minutes."
    )))
}

async fn run_kite_price_history(ctx: &JobContext, progress: &Progress) -> AppResult<Value> {
    wait_for_kite_login(ctx, progress).await?;
    let state = &ctx.state;
    let result =
        kite_historical::sync_price_history(&state.pool, &state.kite, &state.kite_cancel, progress)
            .await?;
    progress.log("Syncing index price history…");
    let index = match kite_historical::sync_index_history(
        &state.pool,
        &state.kite,
        &state.kite_cancel,
        progress,
    )
    .await
    {
        Ok(index) => {
            progress.log(format!(
                "Indices: {} synced, {} rows",
                index.instruments_synced, index.rows_added
            ));
            Some(index)
        }
        Err(error) => {
            progress.log(format!("Index sync skipped: {error}"));
            None
        }
    };
    let ltp = kite_sync::refresh_ltp_and_xirr(&state.pool, &state.kite, progress).await?;
    Ok(json!({"result": result, "index": index, "ltp": ltp}))
}

async fn run_kite_index_history(ctx: &JobContext, progress: &Progress) -> AppResult<Value> {
    wait_for_kite_login(ctx, progress).await?;
    let state = &ctx.state;
    state.kite_cancel.reset();
    let result =
        kite_historical::sync_index_history(&state.pool, &state.kite, &state.kite_cancel, progress)
            .await?;
    Ok(json!(result))
}

/// `run_mf_disclosures`: AMFI's market-cap list, then (when it loaded) the OpenFin ingest, the
/// disclosure books and the NSE classification, all in one session (each step commits where
/// Python does; whatever is uncommitted at the end is rolled back).
async fn run_mf_disclosures(ctx: &JobContext, progress: &Progress) -> AppResult<Value> {
    let state = &ctx.state;
    let config = &state.config;
    let mut session = Session::begin(&state.pool).await?;
    let amfi = mf_ingest::sync_amfi_market_cap(&mut session, config, progress).await?;
    let (ingest, books, nse) = if amfi.get("error").is_none() {
        let ingest = mf_ingest::ingest_from_openfin(&mut session, config, progress).await?;
        let books = disclosure_books::sync_disclosure_books(&mut session, config, progress).await?;
        let nse =
            nse_industry::refresh_held_classifications(&mut session, config, progress).await?;
        (ingest, books, nse)
    } else {
        let skipped = json!({"error": "Skipped — AMFI classification not loaded"});
        (skipped.clone(), skipped.clone(), skipped)
    };
    Ok(json!({"amfi": amfi, "ingest": ingest, "books": books, "nse": nse}))
}

/// Python's `str(d.get(key, default))` for a JSON value.
fn py_str(value: Option<&Value>, default: &str) -> String {
    match value {
        None => default.to_string(),
        Some(Value::Null) => "None".to_string(),
        Some(Value::Bool(b)) => if *b { "True" } else { "False" }.to_string(),
        Some(Value::String(s)) => s.clone(),
        Some(other) => other.to_string(),
    }
}

/// Python's `d.get(key) or "—"`.
fn or_dash(value: Option<&Value>) -> String {
    match value {
        Some(v) if truthy(v) => py_str(Some(v), ""),
        _ => "—".to_string(),
    }
}

/// Python's `len(d.get(key) or [])`.
fn py_len(value: Option<&Value>) -> usize {
    match value {
        Some(Value::Array(items)) => items.len(),
        Some(Value::Object(map)) => map.len(),
        Some(Value::String(s)) => s.chars().count(),
        _ => 0,
    }
}

/// `summarize_mf_nav_history`.
pub fn summarize_mf_nav_history(result: &Value) -> String {
    let latest = or_dash(result.get("latest_nav_date"));
    if result.get("source").and_then(Value::as_str) == Some("amfi") {
        let missing = py_len(result.get("missing"));
        let mut text = format!(
            "AMFI: {} updated · latest {latest}",
            py_str(result.get("updated"), "0")
        );
        if missing > 0 {
            text.push_str(&format!(" · {missing} missing"));
        }
        return text;
    }
    let failed = py_len(result.get("failed"));
    let mut text = format!(
        "{} funds · {} rows · latest {latest}",
        py_str(result.get("funds_synced"), "0"),
        py_str(result.get("rows_added"), "0")
    );
    if failed > 0 {
        text.push_str(&format!(" · {failed} failed"));
    }
    text
}

/// `summarize_kite_price_history`.
pub fn summarize_kite_price_history(result: &Value) -> String {
    let r = &result["result"];
    let failed = py_len(r.get("failed"));
    let mismatches = py_len(r.get("price_mismatches"));
    let mut text = format!(
        "{} instruments · {} rows · latest {}",
        py_str(r.get("instruments_synced"), "0"),
        py_str(r.get("rows_added"), "0"),
        or_dash(r.get("latest_price_date"))
    );
    if failed > 0 {
        text.push_str(&format!(" · {failed} failed"));
    }
    if mismatches > 0 {
        let plural = if mismatches > 1 { "es" } else { "" };
        text.push_str(&format!(" · {mismatches} price mismatch{plural}"));
    }
    text
}

/// `summarize_kite_index_history`.
pub fn summarize_kite_index_history(result: &Value) -> String {
    match result.get("rows_added") {
        Some(rows) if truthy(rows) => format!(
            "{} indices · {} rows",
            py_str(result.get("instruments_synced"), "0"),
            py_str(Some(rows), "")
        ),
        _ => "No new candles — data is already current".to_string(),
    }
}

/// `summarize_mf_disclosures`.
pub fn summarize_mf_disclosures(result: &Value) -> String {
    let (amfi, ingest) = (&result["amfi"], &result["ingest"]);
    if let Some(error) = amfi.get("error").filter(|e| truthy(e)) {
        return format!("AMFI: {}", py_str(Some(error), ""));
    }
    if let Some(error) = ingest.get("error").filter(|e| truthy(e)) {
        return format!("Ingest: {}", py_str(Some(error), ""));
    }
    let errors = py_len(ingest.get("errors"));
    let mut text = if ingest.get("already_current").is_some_and(truthy) {
        "All schemes up to date".to_string()
    } else {
        format!(
            "{} scheme(s) updated · {} rows",
            py_str(ingest.get("schemes_processed"), "0"),
            py_str(ingest.get("rows_upserted"), "0")
        )
    };
    let mut names: Vec<String> = match ingest.get("unmatched_equities") {
        Some(Value::Array(items)) => items.iter().map(|u| u["name"].to_string()).collect(),
        _ => Vec::new(),
    };
    names.sort();
    names.dedup();
    if !names.is_empty() {
        text.push_str(&format!(" · {} untagged", names.len()));
    }
    if errors > 0 {
        text.push_str(&format!(" · {errors} error(s)"));
    }
    text
}

#[cfg(test)]
mod tests {
    //! `tests/test_job_runners.py`: `TestSummarizeMfNavHistory`, `TestSummarizeKitePriceHistory`,
    //! `TestKiteIndexHistory`.
    use super::*;

    #[test]
    fn mf_nav_history_success() {
        let result = json!({"source": "mfapi", "funds_synced": 12, "rows_added": 340, "latest_nav_date": "2026-11-10", "failed": []});
        assert_eq!(
            summarize_mf_nav_history(&result),
            "12 funds · 340 rows · latest 2026-11-10"
        );
    }

    #[test]
    fn mf_nav_history_with_failures() {
        let result = json!({"source": "finapi", "funds_synced": 10, "rows_added": 0, "latest_nav_date": null, "failed": ["A: x", "B: y"]});
        assert_eq!(
            summarize_mf_nav_history(&result),
            "10 funds · 0 rows · latest — · 2 failed"
        );
    }

    #[test]
    fn mf_nav_amfi_success() {
        let result =
            json!({"source": "amfi", "updated": 9, "missing": [], "latest_nav_date": "2026-11-10"});
        assert_eq!(
            summarize_mf_nav_history(&result),
            "AMFI: 9 updated · latest 2026-11-10"
        );
    }

    #[test]
    fn mf_nav_amfi_missing() {
        let result = json!({"source": "amfi", "updated": 9, "missing": ["X", "Y", "Z"], "latest_nav_date": "2026-11-10"});
        assert_eq!(
            summarize_mf_nav_history(&result),
            "AMFI: 9 updated · latest 2026-11-10 · 3 missing"
        );
    }

    #[test]
    fn price_history_success() {
        let result = json!({"result": {"instruments_synced": 5, "rows_added": 120, "latest_price_date": "2026-11-10", "failed": []}, "index": null, "ltp": null});
        assert_eq!(
            summarize_kite_price_history(&result),
            "5 instruments · 120 rows · latest 2026-11-10"
        );
    }

    #[test]
    fn price_history_failures() {
        let result = json!({"result": {"instruments_synced": 3, "rows_added": 0, "latest_price_date": null, "failed": ["X"]}, "index": null, "ltp": null});
        assert_eq!(
            summarize_kite_price_history(&result),
            "3 instruments · 0 rows · latest — · 1 failed"
        );
    }

    #[test]
    fn price_history_price_mismatches() {
        let result = json!({"result": {"instruments_synced": 5, "rows_added": 120, "latest_price_date": "2026-11-10", "failed": [], "price_mismatches": ["A", "B"]}, "index": null, "ltp": null});
        assert_eq!(
            summarize_kite_price_history(&result),
            "5 instruments · 120 rows · latest 2026-11-10 · 2 price mismatches"
        );
    }

    #[test]
    fn price_history_single_mismatch_with_failure() {
        let result = json!({"result": {"instruments_synced": 3, "rows_added": 0, "latest_price_date": null, "failed": ["X"], "price_mismatches": ["A"]}, "index": null, "ltp": null});
        assert_eq!(
            summarize_kite_price_history(&result),
            "3 instruments · 0 rows · latest — · 1 failed · 1 price mismatch"
        );
    }

    #[test]
    fn index_history_registered_as_haltable_job() {
        assert_eq!(runnable("kite_index_history"), Some(KITE_INDEX_HISTORY));
        assert!(graceful_cancel("kite_index_history"));
    }

    #[test]
    fn index_history_rows_added() {
        assert_eq!(
            summarize_kite_index_history(&json!({"instruments_synced": 6, "rows_added": 6})),
            "6 indices · 6 rows"
        );
    }

    #[test]
    fn index_history_no_new_candles() {
        assert_eq!(
            summarize_kite_index_history(&json!({"instruments_synced": 6, "rows_added": 0})),
            "No new candles — data is already current"
        );
    }

    #[test]
    fn mf_nav_history_runs_here_without_graceful_cancel() {
        assert_eq!(runnable("mf_nav_history"), Some(MF_NAV_HISTORY));
        assert!(!graceful_cancel("mf_nav_history"));
    }

    #[test]
    fn every_kind_runs_here() {
        assert_eq!(runnable("kite_price_history"), Some(KITE_PRICE_HISTORY));
        assert!(graceful_cancel("kite_price_history"));
        assert_eq!(runnable("mf_disclosures"), Some(MF_DISCLOSURES));
        assert!(!graceful_cancel("mf_disclosures"));
        assert_eq!(runnable("bogus"), None);
        assert!(!graceful_cancel("bogus"));
    }

    // `TestSummarizeMfDisclosures` (`tests/test_job_runners.py`).
    #[test]
    fn mf_disclosures_amfi_error_wins() {
        let result =
            json!({"amfi": {"error": "xlsx missing"}, "ingest": {"error": "Skipped"}, "nse": {}});
        assert_eq!(summarize_mf_disclosures(&result), "AMFI: xlsx missing");
    }

    #[test]
    fn mf_disclosures_already_current() {
        let result = json!({"amfi": {}, "ingest": {"already_current": true, "unmatched_equities": []}, "nse": {}});
        assert_eq!(summarize_mf_disclosures(&result), "All schemes up to date");
    }

    #[test]
    fn mf_disclosures_updated_with_untagged_deduped_by_name() {
        let unmatched = json!([{"name": "A", "scheme_isin": "1"}, {"name": "A", "scheme_isin": "2"}, {"name": "B", "scheme_isin": "1"}]);
        let result = json!({"amfi": {}, "ingest": {"schemes_processed": 3, "rows_upserted": 410, "unmatched_equities": unmatched}, "nse": {}});
        assert_eq!(
            summarize_mf_disclosures(&result),
            "3 scheme(s) updated · 410 rows · 2 untagged"
        );
    }

    #[test]
    fn mf_disclosures_catalog_errors() {
        let result = json!({"amfi": {}, "ingest": {"schemes_processed": 0, "rows_upserted": 0, "errors": ["catalog down"]}, "nse": {}});
        assert_eq!(
            summarize_mf_disclosures(&result),
            "0 scheme(s) updated · 0 rows · 1 error(s)"
        );
    }

    #[test]
    fn mf_disclosures_ingest_error_and_skipped_steps() {
        let skipped = json!({"error": "Skipped — AMFI classification not loaded"});
        let result = json!({"amfi": {}, "ingest": skipped, "books": skipped, "nse": skipped});
        assert_eq!(
            summarize_mf_disclosures(&result),
            "Ingest: Skipped — AMFI classification not loaded"
        );
    }

    #[test]
    fn missing_keys_take_python_defaults() {
        assert_eq!(
            summarize_kite_price_history(&json!({"result": {}})),
            "0 instruments · 0 rows · latest —"
        );
        assert_eq!(
            summarize_kite_index_history(&json!({})),
            "No new candles — data is already current"
        );
        assert_eq!(
            summarize_mf_nav_history(&json!({"source": "mfapi"})),
            "0 funds · 0 rows · latest —"
        );
        assert_eq!(
            summarize_mf_nav_history(&json!({"source": "amfi"})),
            "AMFI: 0 updated · latest —"
        );
    }
}
