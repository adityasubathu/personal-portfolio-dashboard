use axum::extract::State;
use axum::routing::{delete, get, post, put};
use axum::{Json, Router};

use crate::error::AppResult;
use crate::extract::{FormFields, Path};
use crate::schemas::manual_assets::ManualAssetsSummary;
use crate::services::manual_assets::{self, NewFd};
use crate::state::AppState;

pub fn router() -> Router<AppState> {
    Router::new()
        .route("/api/v1/manual-assets", get(list_assets))
        .route("/api/v1/manual-assets/fd", post(add_fd))
        .route(
            "/api/v1/manual-assets/fd/{asset_id}/emergency-fund",
            put(set_fd_emergency_fund),
        )
        .route("/api/v1/manual-assets/ppf", post(add_ppf))
        .route("/api/v1/manual-assets/nps", post(add_nps))
        .route("/api/v1/manual-assets/cash", post(add_cash))
        .route("/api/v1/manual-assets/usd-cash", post(upsert_usd_cash))
        .route(
            "/api/v1/manual-assets/foreign-equity",
            post(add_foreign_equity),
        )
        .route(
            "/api/v1/manual-assets/foreign-equity/{asset_id}",
            put(update_foreign_equity),
        )
        .route("/api/v1/manual-assets/{asset_id}", delete(delete_asset))
}

type Summary = AppResult<Json<ManualAssetsSummary>>;

async fn summary(state: &AppState) -> Summary {
    Ok(Json(
        manual_assets::get_manual_assets_summary(&state.pool).await?,
    ))
}

async fn list_assets(State(state): State<AppState>) -> Summary {
    summary(&state).await
}

async fn add_fd(State(state): State<AppState>, form: FormFields) -> Summary {
    let fd = NewFd {
        label: form.text("label")?,
        principal: form.float("principal")?,
        interest_rate: form.float("interest_rate")?,
        start_date: form.date("start_date")?,
        maturity_date: form.date("maturity_date")?,
        is_emergency_fund: form.bool_or("is_emergency_fund", false)?,
    };
    manual_assets::add_fd(&state.pool, &fd).await?;
    summary(&state).await
}

async fn set_fd_emergency_fund(
    State(state): State<AppState>,
    Path(asset_id): Path<i32>,
    form: FormFields,
) -> Summary {
    let flag = form.bool("is_emergency_fund")?;
    manual_assets::set_fd_emergency_fund(&state.pool, asset_id, flag).await?;
    summary(&state).await
}

/// PPF, NPS, cash and USD cash share one shape: an optional label and a required value.
async fn upsert_single(
    state: &AppState,
    form: &FormFields,
    asset_type: &str,
    default_label: &str,
) -> Summary {
    let current_value = form.float("current_value")?;
    let label = form.text_or("label", default_label);
    manual_assets::upsert_single(&state.pool, asset_type, &label, current_value).await?;
    summary(state).await
}

async fn add_ppf(State(state): State<AppState>, form: FormFields) -> Summary {
    upsert_single(&state, &form, "PPF", "PPF").await
}

async fn add_nps(State(state): State<AppState>, form: FormFields) -> Summary {
    upsert_single(&state, &form, "NPS", "NPS").await
}

async fn add_cash(State(state): State<AppState>, form: FormFields) -> Summary {
    upsert_single(&state, &form, "CASH", "Savings / Current").await
}

async fn upsert_usd_cash(State(state): State<AppState>, form: FormFields) -> Summary {
    upsert_single(&state, &form, "USD_CASH", "INDMoney Wallet").await
}

async fn add_foreign_equity(State(state): State<AppState>, form: FormFields) -> Summary {
    let label = form.text("label")?;
    let current_value = form.float("current_value")?;
    let invested_value = form.float_or("invested_value", 0.0)?;
    manual_assets::add_foreign_equity(&state.pool, &label, current_value, invested_value).await?;
    summary(&state).await
}

async fn update_foreign_equity(
    State(state): State<AppState>,
    Path(asset_id): Path<i32>,
    form: FormFields,
) -> Summary {
    let label = form.text("label")?;
    let current_value = form.float("current_value")?;
    let invested_value = form.float_or("invested_value", 0.0)?;
    manual_assets::update_foreign_equity(
        &state.pool,
        asset_id,
        &label,
        current_value,
        invested_value,
    )
    .await?;
    summary(&state).await
}

async fn delete_asset(State(state): State<AppState>, Path(asset_id): Path<i32>) -> Summary {
    manual_assets::delete_asset(&state.pool, asset_id).await?;
    summary(&state).await
}
