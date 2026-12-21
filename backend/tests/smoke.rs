//! The regression net that replaced the Rust-vs-Python parity harness. On a demo-seeded database,
//! every GET route answers 200 with the right kind of body (`every_get_route_answers`). That test
//! is ignored by default: it applies the migrations, **resets the demo data** and serves the app
//! in-process, so it needs a PostgreSQL that is empty or already holds demo data, and refuses any
//! other database:
//!
//! ```text
//! docker run -d --rm --name portfolio-smoke-db -e POSTGRES_USER=portfolio \
//!   -e POSTGRES_PASSWORD=portfolio -e POSTGRES_DB=portfolio -p 25432:5432 postgres:19-alpine
//! cd backend && TZ=UTC SMOKE_DATABASE_URL=postgres://portfolio:portfolio@localhost:25432/portfolio \
//!   cargo test --test smoke -- --ignored
//! docker stop portfolio-smoke-db
//! ```
//!
//! The other tests need no database: unknown paths and CORS.

mod common;

use std::path::Path;

use backend::db;
use backend::services::demo_seed;
use backend::state::AppState;
use reqwest::{StatusCode, header};
use serde_json::{Value, json};
use sqlx::PgPool;

/// Every JSON GET route, with the query strings the UI sends.
const JSON_PATHS: &[&str] = &[
    "status",
    "settings/db-info",
    "charts/instruments",
    "charts/nav-instruments",
    "trades?page=1&q=",
    "trades/imports",
    "trades/discrepancies",
    "market-sentiment/summary?index=nifty50",
    "market-sentiment/summary?index=nifty500",
    "market-sentiment/series?days=252&index=nifty50",
    "market-sentiment/series?days=0&index=nifty500",
    "market-sentiment/breadth",
    "market-sentiment/sector-trends",
    "capital-gains/years",
    "portfolio/nav-history",
    "portfolio/direct?sort=symbol&dir=asc&sections=on&compare=prev_close",
    "portfolio/summary-cards",
    "portfolio/instruments",
    "manual-assets",
    "kite/status",
    "jobs",
    "mf/nav-tracked",
    "mf-breakdown/chart-data",
    "mf-breakdown/allocation-comparison?mode=anchored",
    "mf-breakdown/allocation-comparison?mode=free_float",
    "mf-breakdown/asset-class-comparison",
    "mf-breakdown/rebalance-plan?mode=anchored",
    "mf-breakdown/rebalance-plan?mode=free_float&cash=50000",
    "mf-breakdown/category-composition",
    "mf-breakdown/sector-composition?level=macro_sector",
    "mf-breakdown/sector-composition?level=sector",
    "mf-breakdown/sector-composition?level=industry",
    "mf-breakdown/sector-composition?level=basic_industry",
    "mf-breakdown/sector-stock-breakdown?level=sector",
    "mf-breakdown/sector-stock-breakdown?level=basic_industry",
    "mf-breakdown/sector-list?level=sector",
    "mf-breakdown/sector-list?level=industry",
    "mf-breakdown/schemes",
    "mf-breakdown/unclassified-equities",
    "mf-breakdown/changes",
    "policy-tracker",
];

#[tokio::test]
#[ignore = "needs SMOKE_DATABASE_URL: an empty or demo-only PostgreSQL that it resets"]
async fn every_get_route_answers() {
    let url = std::env::var("SMOKE_DATABASE_URL").expect("set SMOKE_DATABASE_URL");
    let pool = db::pool(&url).unwrap();
    refuse_unless_disposable(&pool).await;
    db::migrate(&pool).await.unwrap();
    let mut config = common::test_config();
    config.database_url = url;
    config.demo_mode = true;
    demo_seed::reset_demo(&pool, Path::new(&config.demo_data_dir))
        .await
        .unwrap();
    let job_id: i32 = sqlx::query_scalar(
        "INSERT INTO background_job (kind, status, started_at, finished_at) \
         VALUES ('mf_nav_history', 'done', now(), now()) RETURNING id",
    )
    .fetch_one(&pool)
    .await
    .unwrap();

    let state = AppState::new(config).unwrap();
    let base = format!("http://{}/api/v1", common::spawn(backend::app(state)).await);
    let client = common::http_client();
    let mut failures = Vec::new();

    let mut paths: Vec<String> = JSON_PATHS.iter().map(|p| p.to_string()).collect();
    paths.push(format!("jobs/{job_id}"));
    let instruments = get_json(&client, &base, "charts/instruments").await;
    paths.push(format!("charts/price/{}", first(&instruments, "id")));
    let navs = get_json(&client, &base, "charts/nav-instruments").await;
    paths.push(format!("charts/nav/{}", first(&navs, "id")));
    let schemes = get_json(&client, &base, "mf-breakdown/schemes").await;
    paths.push(format!(
        "mf-breakdown/scheme/{}",
        first(&schemes, "scheme_isin")
    ));
    let years = get_json(&client, &base, "capital-gains/years").await;
    let fys = years["fys"].as_array().expect("capital-gains/years: fys");
    assert!(!fys.is_empty(), "the demo data has no sell trades");
    for fy in fys {
        paths.push(format!("capital-gains/{}", fy.as_str().unwrap()));
    }

    for path in &paths {
        let res = client.get(format!("{base}/{path}")).send().await.unwrap();
        let status = res.status();
        let text = res.text().await.unwrap();
        if status != StatusCode::OK {
            failures.push(format!("{path}: {status} {text}"));
        } else if let Err(error) = serde_json::from_str::<Value>(&text) {
            failures.push(format!("{path}: invalid JSON ({error})"));
        }
    }

    let res = client
        .get(format!("{base}/trades/template"))
        .send()
        .await
        .unwrap();
    let csv_ok = res.status() == StatusCode::OK
        && res.headers()[header::CONTENT_TYPE]
            .to_str()
            .unwrap()
            .starts_with("text/csv");
    if !csv_ok {
        failures.push(format!("trades/template: {} not a CSV", res.status()));
    }

    let res = client
        .get(format!(
            "{base}/portfolio/fetch-ohlc/stream?ticker=X&start_date=bad&end_date=bad"
        ))
        .send()
        .await
        .unwrap();
    let status = res.status();
    let text = res.text().await.unwrap();
    if status != StatusCode::OK || !text.contains("event: done") {
        failures.push(format!("portfolio/fetch-ohlc/stream: {status} {text}"));
    }

    let res = client
        .get(format!("{base}/kite/auth/callback"))
        .send()
        .await
        .unwrap();
    let location = res
        .headers()
        .get(header::LOCATION)
        .map(|value| value.to_str().unwrap().to_string());
    if res.status() != StatusCode::TEMPORARY_REDIRECT
        || location.as_deref() != Some("http://localhost:5173/kite?error=login_failed")
    {
        failures.push(format!("kite/auth/callback: {} {location:?}", res.status()));
    }

    assert!(
        failures.is_empty(),
        "{} of {} GETs failed:\n{}",
        failures.len(),
        paths.len() + 3,
        failures.join("\n")
    );
}

/// Only an empty database or one already holding demo data may be reset.
async fn refuse_unless_disposable(pool: &PgPool) {
    let tables: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM pg_tables WHERE schemaname = 'public' \
         AND tablename <> '_sqlx_migrations'",
    )
    .fetch_one(pool)
    .await
    .unwrap();
    if tables == 0 {
        return;
    }
    let demo: bool = sqlx::query_scalar(
        "SELECT to_regclass('app_config') IS NOT NULL AND EXISTS \
         (SELECT 1 FROM app_config WHERE key = 'demo_seeded')",
    )
    .fetch_one(pool)
    .await
    .unwrap_or(false);
    assert!(
        demo,
        "refusing to reset SMOKE_DATABASE_URL: it has {tables} tables and no demo_seeded flag"
    );
}

async fn get_json(client: &reqwest::Client, base: &str, path: &str) -> Value {
    let res = client.get(format!("{base}/{path}")).send().await.unwrap();
    assert_eq!(res.status(), StatusCode::OK, "{path}");
    res.json().await.unwrap()
}

fn first(list: &Value, key: &str) -> String {
    let item = &list.as_array().expect("a list")[0];
    match &item[key] {
        Value::String(text) => text.clone(),
        other => other.to_string(),
    }
}

#[tokio::test]
async fn unknown_paths_are_404() {
    let base = common::spawn_backend().await;
    for path in ["/docs", "/openapi.json", "/api/v1/not-a-route"] {
        let res = common::http_client()
            .get(format!("{base}{path}"))
            .send()
            .await
            .unwrap();
        assert_eq!(res.status(), StatusCode::NOT_FOUND, "{path}");
        let body: Value = res.json().await.unwrap();
        assert_eq!(body, json!({"detail": "Not Found"}), "{path}");
    }
}

#[tokio::test]
async fn preflight_is_answered() {
    let base = common::spawn_backend().await;
    let res = common::http_client()
        .request(reqwest::Method::OPTIONS, format!("{base}/api/v1/jobs"))
        .header(header::ORIGIN, common::FRONTEND_URL)
        .header(header::ACCESS_CONTROL_REQUEST_METHOD, "POST")
        .header(header::ACCESS_CONTROL_REQUEST_HEADERS, "content-type")
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::OK);
    assert_eq!(
        res.headers()[header::ACCESS_CONTROL_ALLOW_ORIGIN],
        common::FRONTEND_URL
    );
}

#[tokio::test]
async fn responses_carry_one_cors_origin() {
    let base = common::spawn_backend().await;
    let res = common::http_client()
        .get(format!("{base}/api/v1/not-a-route"))
        .header(header::ORIGIN, common::FRONTEND_URL)
        .send()
        .await
        .unwrap();
    let allow_origin: Vec<_> = res
        .headers()
        .get_all(header::ACCESS_CONTROL_ALLOW_ORIGIN)
        .iter()
        .collect();
    assert_eq!(allow_origin, vec![common::FRONTEND_URL]);
}
