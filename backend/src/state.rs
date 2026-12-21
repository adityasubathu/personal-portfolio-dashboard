use std::sync::Arc;

use sqlx::PgPool;

use crate::config::Config;
use crate::jobs::manager::JobManager;
use crate::services::kite_client::KiteClient;
use crate::services::kite_historical::CancelFlag;
use crate::{db, proxy};

#[derive(Clone)]
pub struct AppState {
    pub pool: PgPool,
    pub config: Arc<Config>,
    pub proxy_client: reqwest::Client,
    pub kite: KiteClient,
    /// Graceful cancel of the Kite price/index sync (stage 8's jobs set it).
    pub kite_cancel: CancelFlag,
    /// The background job running for each kind.
    pub jobs: JobManager,
}

impl AppState {
    pub fn new(config: Config) -> anyhow::Result<Self> {
        Ok(Self {
            pool: db::pool(&config.database_url)?,
            proxy_client: proxy::client()?,
            kite: KiteClient::new(&config.kite_base_url)?,
            kite_cancel: CancelFlag::default(),
            jobs: JobManager::default(),
            config: Arc::new(config),
        })
    }
}
