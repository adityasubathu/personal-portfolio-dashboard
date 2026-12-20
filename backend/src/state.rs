use std::sync::Arc;

use sqlx::PgPool;

use crate::config::Config;
use crate::{db, proxy};

#[derive(Clone)]
pub struct AppState {
    pub pool: PgPool,
    pub config: Arc<Config>,
    pub proxy_client: reqwest::Client,
}

impl AppState {
    pub fn new(config: Config) -> anyhow::Result<Self> {
        Ok(Self {
            pool: db::pool(&config.database_url)?,
            proxy_client: proxy::client()?,
            config: Arc::new(config),
        })
    }
}
