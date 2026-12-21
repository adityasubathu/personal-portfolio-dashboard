use backend::config::Config;
use backend::jobs::manager;
use backend::state::AppState;
use backend::{app, db};
use tokio::net::TcpListener;

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    tracing_subscriber::fmt()
        .with_max_level(tracing::Level::INFO)
        .init();
    dotenvy::dotenv().ok();

    let config = Config::from_env()?;
    let state = AppState::new(config)?;
    db::ping(&state.pool).await?;
    manager::mark_interrupted_jobs(&state.pool).await?;

    let listener = TcpListener::bind(&state.config.bind_addr).await?;
    tracing::info!(
        addr = %state.config.bind_addr,
        python = %state.config.python_backend_url,
        "listening"
    );
    axum::serve(listener, app(state)).await?;
    Ok(())
}
