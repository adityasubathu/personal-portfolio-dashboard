use axum::extract::State;
use axum::response::Redirect;
use axum::routing::{get, post, put};
use axum::{Json, Router};
use serde::Deserialize;

use crate::error::AppResult;
use crate::extract::{FormFields, Query};
use crate::schemas::kite::{KiteStatus, KiteSyncResult};
use crate::services::kite_sync;
use crate::state::AppState;
use crate::time::{iso_datetime, now_ist};

pub fn router() -> Router<AppState> {
    Router::new()
        .route(
            "/api/v1/kite/config",
            put(save_config).delete(delete_config),
        )
        .route("/api/v1/kite/auth/callback", get(auth_callback))
        .route("/api/v1/kite/sync", post(trigger_sync))
        .route("/api/v1/kite/status", get(kite_status))
}

async fn save_config(
    State(state): State<AppState>,
    form: FormFields,
) -> AppResult<Json<KiteStatus>> {
    let api_key = form.text("api_key")?;
    let api_secret = form.text("api_secret")?;
    kite_sync::save_config(
        &state.pool,
        &api_key,
        &api_secret,
        &state.config.kite_redirect_url,
    )
    .await?;
    Ok(Json(kite_sync::status(&state.pool).await?))
}

async fn delete_config(State(state): State<AppState>) -> AppResult<Json<KiteStatus>> {
    kite_sync::delete_config(&state.pool).await?;
    Ok(Json(kite_sync::status(&state.pool).await?))
}

/// Always 200: any failure becomes a `FAILED` result carrying the error text.
async fn trigger_sync(State(state): State<AppState>) -> Json<KiteSyncResult> {
    Json(match kite_sync::sync(&state.pool, &state.kite).await {
        Ok(result) => result,
        Err(error) => KiteSyncResult {
            synced_at: iso_datetime(now_ist()),
            status: "FAILED".into(),
            holdings_count: 0,
            positions_count: 0,
            error_message: Some(error.to_string()),
            discrepancies: Vec::new(),
        },
    })
}

async fn kite_status(State(state): State<AppState>) -> AppResult<Json<KiteStatus>> {
    Ok(Json(kite_sync::status(&state.pool).await?))
}

/// Kite also sends `action` and `type`, which Python accepts and ignores.
#[derive(Deserialize)]
struct CallbackQuery {
    #[serde(default)]
    status: String,
    #[serde(default)]
    request_token: String,
}

/// Always a 307 to the frontend, like Starlette's `RedirectResponse`.
async fn auth_callback(
    State(state): State<AppState>,
    Query(query): Query<CallbackQuery>,
) -> AppResult<Redirect> {
    let url = kite_sync::complete_login(
        &state.pool,
        &state.kite,
        &state.config.frontend_url,
        &query.status,
        &query.request_token,
    )
    .await?;
    Ok(Redirect::temporary(&redirect_quote(&url)))
}

/// Starlette's `quote(url, safe=":/%#?=@[]!$&'()*+,;")`: UTF-8 bytes outside the safe set
/// (letters, digits, `_.-~` and those characters) are percent-encoded in upper-case hex.
fn redirect_quote(url: &str) -> String {
    const SAFE: &[u8] = b":/%#?=@[]!$&'()*+,;_.-~";
    let mut out = String::with_capacity(url.len());
    for &byte in url.as_bytes() {
        if byte.is_ascii_alphanumeric() || SAFE.contains(&byte) {
            out.push(byte as char);
        } else {
            out.push_str(&format!("%{byte:02X}"));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn redirect_quote_matches_starlette() {
        // Location header Starlette 1.11 sent for this URL.
        assert_eq!(
            redirect_quote(
                "http://localhost:5173/kite?error=Client error '403 Forbidden' for url 'x'\nFor é ~%20 \"<>{}|\\^`"
            ),
            "http://localhost:5173/kite?error=Client%20error%20'403%20Forbidden'%20for%20url%20'x'%0AFor%20%C3%A9%20~%20%20%22%3C%3E%7B%7D%7C%5C%5E%60"
        );
        assert_eq!(
            redirect_quote("http://localhost:5173/kite?login=success"),
            "http://localhost:5173/kite?login=success"
        );
    }
}
