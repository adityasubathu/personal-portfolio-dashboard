//! `app/services/job_runners.py`: the body of each job kind this process runs, and the summary
//! line stored with its result. Stage 8 runs the two Kite kinds; the MF kinds stay in Python
//! (`jobs::PYTHON_OWNED_KINDS`) until stages 9 and 10.

use std::time::Duration;

use serde_json::{Value, json};
use tokio::time::Instant;

use crate::error::{AppError, AppResult};
use crate::jobs::manager::JobContext;
use crate::progress::Progress;
use crate::services::kite_client::truthy;
use crate::services::{kite_historical, kite_sync};

pub const KITE_PRICE_HISTORY: &str = "kite_price_history";
pub const KITE_INDEX_HISTORY: &str = "kite_index_history";
pub const KITE_LOGIN_TIMEOUT: Duration = Duration::from_secs(600);
pub const KITE_LOGIN_POLL: Duration = Duration::from_secs(2);

/// The `RUNNERS` key for `kind`, if this process runs it.
pub fn runnable(kind: &str) -> Option<&'static str> {
    [KITE_PRICE_HISTORY, KITE_INDEX_HISTORY]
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
    _params: &Value,
    progress: Progress,
) -> AppResult<Value> {
    match kind {
        KITE_PRICE_HISTORY => run_kite_price_history(ctx, &progress).await,
        KITE_INDEX_HISTORY => run_kite_index_history(ctx, &progress).await,
        other => Err(AppError::BadRequest(format!("Unknown job kind: {other}"))),
    }
}

/// The summary line of `kind`'s result.
pub fn summarize(kind: &str, result: &Value) -> String {
    match kind {
        KITE_PRICE_HISTORY => summarize_kite_price_history(result),
        KITE_INDEX_HISTORY => summarize_kite_index_history(result),
        _ => String::new(),
    }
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

#[cfg(test)]
mod tests {
    //! `tests/test_job_runners.py`: `TestSummarizeKitePriceHistory`, `TestKiteIndexHistory`.
    use super::*;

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
    fn only_the_kite_kinds_run_here() {
        assert_eq!(runnable("kite_price_history"), Some(KITE_PRICE_HISTORY));
        assert!(graceful_cancel("kite_price_history"));
        for kind in ["mf_nav_history", "mf_disclosures", "bogus"] {
            assert_eq!(runnable(kind), None, "{kind}");
            assert!(!graceful_cancel(kind), "{kind}");
        }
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
    }
}
