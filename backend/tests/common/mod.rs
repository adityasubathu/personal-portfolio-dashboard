#![allow(dead_code)]

use std::net::SocketAddr;

use axum::Router;
use backend::config::Config;
use backend::state::AppState;
use tokio::net::TcpListener;

pub const FRONTEND_URL: &str = "http://localhost:5173";

pub fn test_config(python_backend_url: &str) -> Config {
    Config {
        database_url: "postgres://portfolio:portfolio@127.0.0.1:1/unused".to_string(),
        frontend_url: FRONTEND_URL.to_string(),
        kite_redirect_url: "http://localhost:8000/api/v1/kite/auth/callback".to_string(),
        demo_mode: false,
        kite_base_url: "http://127.0.0.1:1".to_string(),
        amfi_nav_url: "http://127.0.0.1:1/spages/NAVAll.txt".to_string(),
        mfapi_base_url: "http://127.0.0.1:1/mf".to_string(),
        finapi_base_url: "http://127.0.0.1:1/api/mf".to_string(),
        openfin_base_url: "http://127.0.0.1:1/api/v1".to_string(),
        nse_equity_master_url: "http://127.0.0.1:1/content/equities/EQUITY_L.csv".to_string(),
        nse_quote_url: "http://127.0.0.1:1/api/NextApi/apiClient/GetQuoteApi".to_string(),
        mf_breakdown_dir: "/nonexistent/mf_portfolio_breakdown".to_string(),
        demo_data_dir: concat!(env!("CARGO_MANIFEST_DIR"), "/../data/demo").to_string(),
        python_backend_url: python_backend_url.to_string(),
        bind_addr: "127.0.0.1:0".to_string(),
    }
}

pub async fn spawn(router: Router) -> SocketAddr {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
    addr
}

pub async fn spawn_backend(python_backend_url: &str) -> String {
    let state = AppState::new(test_config(python_backend_url)).unwrap();
    let addr = spawn(backend::app(state)).await;
    format!("http://{addr}")
}

pub fn http_client() -> reqwest::Client {
    reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .no_gzip()
        .build()
        .unwrap()
}
