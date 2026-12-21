//! `app/routers/mf_breakdown.py`: the allocation routes (stage 11). The composition and fund
//! change routes are still served by Python through the proxy.

use axum::extract::State;
use axum::routing::{get, post};
use axum::{Json, Router};
use indexmap::IndexMap;
use serde::Deserialize;
use serde_json::{Value, json};

use crate::error::AppResult;
use crate::extract::{FormItems, Query};
use crate::num::py_float;
use crate::services::allocation;
use crate::state::AppState;

pub fn router() -> Router<AppState> {
    Router::new()
        .route("/api/v1/mf-breakdown/chart-data", get(chart_data))
        .route(
            "/api/v1/mf-breakdown/allocation-comparison",
            get(allocation_comparison),
        )
        .route(
            "/api/v1/mf-breakdown/allocation-targets",
            post(update_allocation_targets),
        )
        .route(
            "/api/v1/mf-breakdown/asset-class-comparison",
            get(asset_class_comparison),
        )
        .route(
            "/api/v1/mf-breakdown/asset-class-targets",
            post(update_asset_class_targets),
        )
}

#[derive(Deserialize)]
struct ModeQuery {
    mode: Option<String>,
}

impl ModeQuery {
    fn mode(&self) -> &str {
        self.mode.as_deref().unwrap_or("anchored")
    }
}

async fn chart_data(State(state): State<AppState>) -> AppResult<Json<Value>> {
    Ok(Json(
        allocation::get_breakdown_chart_data(&state.pool).await?,
    ))
}

async fn allocation_comparison(
    State(state): State<AppState>,
    Query(query): Query<ModeQuery>,
) -> AppResult<Json<Value>> {
    Ok(Json(
        allocation::get_allocation_comparison(&state.pool, query.mode()).await?,
    ))
}

/// `target_<category>` fields that parse as floats (others are skipped) and `mode`.
async fn update_allocation_targets(
    State(state): State<AppState>,
    FormItems(form): FormItems,
) -> AppResult<Json<Value>> {
    let mode = form.get("mode").map_or("anchored", String::as_str);
    let mut targets = IndexMap::new();
    for (key, value) in &form {
        if let Some(category) = key.strip_prefix("target_")
            && let Some(pct) = py_float(value)
        {
            targets.insert(category.to_string(), pct);
        }
    }
    allocation::save_allocation_targets(&state.pool, &targets, mode).await?;
    Ok(Json(json!({"ok": true})))
}

async fn asset_class_comparison(State(state): State<AppState>) -> AppResult<Json<Value>> {
    Ok(Json(
        allocation::get_asset_class_comparison(&state.pool).await?,
    ))
}

/// `target_<Asset_Class>` fields (`_` → space); `target_Equity_-_Foreign` is the anchored foreign
/// target, saved in `allocation_targets`.
async fn update_asset_class_targets(
    State(state): State<AppState>,
    FormItems(form): FormItems,
) -> AppResult<Json<Value>> {
    let mut targets = IndexMap::new();
    let mut foreign_pct = None;
    for (key, value) in &form {
        let Some(name) = key.strip_prefix("target_") else {
            continue;
        };
        let Some(pct) = py_float(value) else {
            continue;
        };
        let asset_class = name.replace('_', " ");
        if asset_class == "Equity - Foreign" {
            foreign_pct = Some(pct);
        } else {
            targets.insert(asset_class, pct);
        }
    }
    allocation::save_asset_class_targets(&state.pool, &targets, foreign_pct).await?;
    Ok(Json(json!({"ok": true})))
}
