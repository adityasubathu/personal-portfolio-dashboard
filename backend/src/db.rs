use sqlx::postgres::PgPoolOptions;
use sqlx::{PgConnection, PgPool, Postgres, Transaction};

pub fn pool(database_url: &str) -> Result<PgPool, sqlx::Error> {
    PgPoolOptions::new()
        .max_connections(10)
        .connect_lazy(database_url)
}

pub async fn ping(pool: &PgPool) -> Result<(), sqlx::Error> {
    let (_one,): (i32,) = sqlx::query_as("SELECT 1").fetch_one(pool).await?;
    Ok(())
}

/// TRANSITIONAL (stage 13, replaced by sqlx migrations in stage 14): waits, polling once a
/// second for up to `attempts` seconds, until every listed table exists. Python's Alembic
/// creates the schema in one transaction, so all tables appear at once.
pub async fn wait_for_schema(pool: &PgPool, tables: &[&str], attempts: u32) -> anyhow::Result<()> {
    let names: Vec<String> = tables.iter().map(|t| t.to_string()).collect();
    for _ in 0..attempts {
        let (present,): (i64,) = sqlx::query_as(
            "SELECT count(*) FROM pg_tables WHERE schemaname = current_schema() \
             AND tablename = ANY($1)",
        )
        .bind(&names)
        .fetch_one(pool)
        .await?;
        if present == names.len() as i64 {
            return Ok(());
        }
        tracing::info!(present, expected = names.len(), "waiting for the schema");
        tokio::time::sleep(std::time::Duration::from_secs(1)).await;
    }
    anyhow::bail!("the database schema is not ready after {attempts} s; is Alembic running?")
}

/// A SQLAlchemy `AsyncSession` shared by several Python service calls: one open transaction,
/// committed where Python calls `db.commit()` (a new one begins right after). Dropping the
/// session rolls back whatever was not committed, as closing the Python session does.
pub struct Session {
    pool: PgPool,
    tx: Option<Transaction<'static, Postgres>>,
}

impl Session {
    pub async fn begin(pool: &PgPool) -> Result<Self, sqlx::Error> {
        Ok(Self {
            pool: pool.clone(),
            tx: Some(pool.begin().await?),
        })
    }

    pub fn conn(&mut self) -> &mut PgConnection {
        self.tx
            .as_deref_mut()
            .expect("the session is not used after a failed commit")
    }

    pub async fn commit(&mut self) -> Result<(), sqlx::Error> {
        if let Some(tx) = self.tx.take() {
            tx.commit().await?;
        }
        self.tx = Some(self.pool.begin().await?);
        Ok(())
    }
}
