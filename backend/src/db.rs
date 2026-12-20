use sqlx::PgPool;
use sqlx::postgres::PgPoolOptions;

pub fn pool(database_url: &str) -> Result<PgPool, sqlx::Error> {
    PgPoolOptions::new()
        .max_connections(10)
        .connect_lazy(database_url)
}

pub async fn ping(pool: &PgPool) -> Result<(), sqlx::Error> {
    let (_one,): (i32,) = sqlx::query_as("SELECT 1").fetch_one(pool).await?;
    Ok(())
}
