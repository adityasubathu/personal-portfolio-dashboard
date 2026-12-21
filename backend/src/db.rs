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

pub static MIGRATOR: sqlx::migrate::Migrator = sqlx::migrate!("./migrations");

/// Brings the schema to the latest migration. `0001_baseline` is a no-op on a database that
/// Alembic built; `0002_drop_alembic_version` then removes Alembic's bookkeeping table.
pub async fn migrate(pool: &PgPool) -> Result<(), sqlx::migrate::MigrateError> {
    MIGRATOR.run(pool).await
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

#[cfg(test)]
mod tests {
    use super::MIGRATOR;

    #[test]
    fn migrations_are_embedded_in_order() {
        let migrations: Vec<(i64, String)> = MIGRATOR
            .iter()
            .map(|m| (m.version, m.description.to_string()))
            .collect();
        assert_eq!(
            migrations,
            vec![
                (1, "baseline".to_string()),
                (2, "drop alembic version".to_string()),
                (3, "drop redundant indexes".to_string()),
            ]
        );
    }
}
