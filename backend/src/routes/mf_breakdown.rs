//! `app/routers/mf_breakdown.py`: the allocation routes (stage 11) and the composition, manual
//! classification and fund change routes (stage 12).

use axum::body::Bytes;
use axum::extract::State;
use axum::routing::{get, patch, post};
use axum::{Json, Router};
use indexmap::IndexMap;
use serde::Deserialize;
use serde_json::{Value, json};

use crate::error::{AppError, AppResult};
use crate::extract::{Form, FormItems, Path, Query};
use crate::num::py_float;
use crate::schemas::mf_changes::FundChanges;
use crate::services::composition::SchemeListItem;
use crate::services::{allocation, composition, disclosure_changes};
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
        .route("/api/v1/mf-breakdown/rebalance-plan", get(rebalance_plan))
        .route(
            "/api/v1/mf-breakdown/asset-class-comparison",
            get(asset_class_comparison),
        )
        .route(
            "/api/v1/mf-breakdown/asset-class-targets",
            post(update_asset_class_targets),
        )
        .route("/api/v1/mf-breakdown/classify-batch", patch(classify_batch))
        .route(
            "/api/v1/mf-breakdown/unclassified-equities",
            get(unclassified_equities),
        )
        .route(
            "/api/v1/mf-breakdown/sector-classify-batch",
            patch(sector_classify_batch),
        )
        .route("/api/v1/mf-breakdown/sector-list", get(sector_list))
        .route(
            "/api/v1/mf-breakdown/category-composition",
            get(category_composition),
        )
        .route(
            "/api/v1/mf-breakdown/sector-composition",
            get(sector_composition),
        )
        .route(
            "/api/v1/mf-breakdown/sector-stock-breakdown",
            get(sector_stock_breakdown),
        )
        .route("/api/v1/mf-breakdown/schemes", get(schemes))
        .route("/api/v1/mf-breakdown/changes", get(fund_changes))
        .route(
            "/api/v1/mf-breakdown/scheme/{scheme_isin}",
            get(scheme_detail),
        )
}

/// `level: str = "sector"`.
#[derive(Deserialize)]
struct LevelQuery {
    level: Option<String>,
}

impl LevelQuery {
    fn level(&self) -> &str {
        self.level.as_deref().unwrap_or("sector")
    }
}

#[derive(Deserialize)]
struct ModeQuery {
    mode: Option<String>,
    cash: Option<String>,
}

impl ModeQuery {
    fn mode(&self) -> &str {
        self.mode.as_deref().unwrap_or("anchored")
    }

    /// FastAPI's `cash: float | None`: 422 when it does not parse. Python accepts `inf` and `nan`,
    /// and the plan then cannot be serialised (500).
    fn cash(&self) -> AppResult<Option<f64>> {
        let Some(raw) = &self.cash else {
            return Ok(None);
        };
        let cash = py_float(raw).ok_or_else(|| {
            AppError::Unprocessable("cash: Input should be a valid number".into())
        })?;
        if !cash.is_finite() {
            return Err(AppError::Internal(
                "Out of range float values are not JSON compliant".into(),
            ));
        }
        Ok(Some(cash))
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

async fn rebalance_plan(
    State(state): State<AppState>,
    Query(query): Query<ModeQuery>,
) -> AppResult<Json<Value>> {
    let cash = query.cash()?;
    Ok(Json(
        allocation::get_rebalance_plan(&state.pool, query.mode(), cash).await?,
    ))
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

/// The urlencoded `name` / `category` pairs, every value kept (Starlette's `form.getlist`).
async fn classify_batch(
    State(state): State<AppState>,
    Form(form): Form<Vec<(String, String)>>,
) -> AppResult<Json<Value>> {
    Ok(Json(composition::classify_batch(&state.pool, &form).await?))
}

/// `await request.json()`: any JSON body, whatever the content type; invalid JSON is a 500.
async fn sector_classify_batch(
    State(state): State<AppState>,
    body: Bytes,
) -> AppResult<Json<Value>> {
    let body: Value =
        serde_json::from_slice(&body).map_err(|err| AppError::Internal(err.to_string()))?;
    Ok(Json(
        composition::save_sector_overrides(&state.pool, &body).await?,
    ))
}

async fn unclassified_equities(State(state): State<AppState>) -> AppResult<Json<Vec<String>>> {
    Ok(Json(
        composition::get_unclassified_equity_names(&state.pool).await?,
    ))
}

async fn sector_list(
    State(state): State<AppState>,
    Query(query): Query<LevelQuery>,
) -> AppResult<Json<Vec<String>>> {
    Ok(Json(
        composition::get_sector_list(&state.pool, query.level()).await?,
    ))
}

async fn category_composition(State(state): State<AppState>) -> AppResult<Json<Vec<Value>>> {
    Ok(Json(
        composition::get_category_composition(&state.pool).await?,
    ))
}

async fn sector_composition(
    State(state): State<AppState>,
    Query(query): Query<LevelQuery>,
) -> AppResult<Json<Vec<Value>>> {
    Ok(Json(
        composition::get_sector_composition(&state.pool, query.level()).await?,
    ))
}

async fn sector_stock_breakdown(
    State(state): State<AppState>,
    Query(query): Query<LevelQuery>,
) -> AppResult<Json<Vec<Value>>> {
    Ok(Json(
        composition::get_sector_stock_breakdown(&state.pool, query.level()).await?,
    ))
}

async fn schemes(State(state): State<AppState>) -> AppResult<Json<Vec<SchemeListItem>>> {
    Ok(Json(composition::get_available_schemes(&state.pool).await?))
}

async fn fund_changes(State(state): State<AppState>) -> AppResult<Json<FundChanges>> {
    Ok(Json(
        disclosure_changes::get_fund_changes(&state.pool).await?,
    ))
}

async fn scheme_detail(
    State(state): State<AppState>,
    Path(scheme_isin): Path<String>,
) -> AppResult<Json<Value>> {
    Ok(Json(
        composition::get_scheme_breakdown(&state.pool, &scheme_isin).await?,
    ))
}
