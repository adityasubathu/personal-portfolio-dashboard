use reqwest::Url;
use sqlx::{PgConnection, PgPool};

use crate::error::{AppError, AppResult};
use crate::schemas::settings::{DbInfo, DeleteResult};

/// Host, port and database name from `DATABASE_URL`, with `app/routers/settings.py` defaults.
pub fn db_info(database_url: &str) -> AppResult<DbInfo> {
    let url = Url::parse(database_url)
        .map_err(|err| AppError::Internal(format!("invalid DATABASE_URL: {err}")))?;
    let host =
        url.host_str()
            .filter(|host| !host.is_empty())
            .map_or("localhost".to_string(), |host| {
                host.trim_start_matches('[')
                    .trim_end_matches(']')
                    .to_lowercase()
            });
    let port = url.port().filter(|port| *port != 0).unwrap_or(5432);
    let path = match url.path() {
        "" => "/portfolio",
        path => path,
    };
    Ok(DbInfo {
        host,
        port,
        name: path.trim_start_matches('/').to_string(),
    })
}

async fn count(conn: &mut PgConnection, table: &str) -> AppResult<i64> {
    let sql = format!("SELECT count(*) FROM {table}");
    let (n,): (i64,) = sqlx::query_as(sqlx::AssertSqlSafe(sql))
        .fetch_one(conn)
        .await?;
    Ok(n)
}

async fn delete_all(conn: &mut PgConnection, table: &str) -> AppResult<()> {
    let sql = format!("DELETE FROM {table}");
    sqlx::query(sqlx::AssertSqlSafe(sql)).execute(conn).await?;
    Ok(())
}

/// Deletes every trade, holding and import log, then instruments with neither.
/// Fails (and rolls back) while price/NAV history still references those instruments, like Python.
pub async fn delete_trades(pool: &PgPool) -> AppResult<DeleteResult> {
    let mut tx = pool.begin().await?;
    let n = count(&mut tx, "trades").await?;
    delete_all(&mut tx, "trades").await?;
    delete_all(&mut tx, "holdings").await?;
    delete_all(&mut tx, "csv_import_log").await?;
    sqlx::query(
        "DELETE FROM instruments \
         WHERE NOT (EXISTS (SELECT 1 FROM trades WHERE instruments.id = trades.instrument_id)) \
         AND NOT (EXISTS (SELECT 1 FROM holdings WHERE instruments.id = holdings.instrument_id))",
    )
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(DeleteResult {
        deleted: n,
        message: format!("Deleted {n} trades, all holdings, and orphan instruments."),
    })
}

pub async fn delete_price_history(pool: &PgPool) -> AppResult<DeleteResult> {
    let n = delete_counted(pool, "price_history").await?;
    Ok(DeleteResult {
        deleted: n,
        message: format!("Deleted {n} Kite OHLC price history rows."),
    })
}

pub async fn delete_nav_history(pool: &PgPool) -> AppResult<DeleteResult> {
    let n = delete_counted(pool, "nav_history").await?;
    Ok(DeleteResult {
        deleted: n,
        message: format!("Deleted {n} MF/ETF NAV history rows."),
    })
}

pub async fn delete_mf_breakdown(pool: &PgPool) -> AppResult<DeleteResult> {
    let mut tx = pool.begin().await?;
    let n1 = count(&mut tx, "mf_scheme_breakdown").await?;
    let n2 = count(&mut tx, "amfi_market_cap").await?;
    let n3 = count(&mut tx, "mf_disclosure_book").await?;
    delete_all(&mut tx, "mf_scheme_breakdown").await?;
    delete_all(&mut tx, "amfi_market_cap").await?;
    delete_all(&mut tx, "mf_disclosure_book").await?;
    tx.commit().await?;
    Ok(DeleteResult {
        deleted: n1 + n2 + n3,
        message: format!(
            "Deleted {n1} breakdown rows, {n2} AMFI classification rows and {n3} disclosure history books."
        ),
    })
}

pub async fn delete_manual_assets(pool: &PgPool) -> AppResult<DeleteResult> {
    let n = delete_counted(pool, "manual_assets").await?;
    Ok(DeleteResult {
        deleted: n,
        message: format!("Deleted {n} manual asset(s)."),
    })
}

async fn delete_counted(pool: &PgPool, table: &str) -> AppResult<i64> {
    let mut tx = pool.begin().await?;
    let n = count(&mut tx, table).await?;
    delete_all(&mut tx, table).await?;
    tx.commit().await?;
    Ok(n)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn info(host: &str, port: u16, name: &str) -> DbInfo {
        DbInfo {
            host: host.into(),
            port,
            name: name.into(),
        }
    }

    #[test]
    fn db_info_reads_host_port_and_name() {
        assert_eq!(
            db_info("postgresql://portfolio:portfolio@db:5432/portfolio").unwrap(),
            info("db", 5432, "portfolio")
        );
        assert_eq!(
            db_info("postgres://u:p@LocalHost:15432/other").unwrap(),
            info("localhost", 15432, "other")
        );
    }

    #[test]
    fn db_info_falls_back_like_python() {
        assert_eq!(
            db_info("postgresql://u:p@db/x").unwrap(),
            info("db", 5432, "x")
        );
        assert_eq!(
            db_info("postgresql://u:p@db:5432").unwrap(),
            info("db", 5432, "portfolio")
        );
        assert_eq!(
            db_info("postgresql://u:p@db:5432/").unwrap(),
            info("db", 5432, "")
        );
    }
}
