//! Kite login state and sync, ported from `app/services/kite_sync.py` and the inline logic of
//! `app/routers/kite.py`.

use chrono::{Duration, NaiveDateTime, Timelike};
use sqlx::PgPool;

use crate::error::{AppError, AppResult};
use crate::models::kite::{KiteConfig, KiteSyncLog};
use crate::schemas::kite::{KiteLastSync, KiteStatus};
use crate::services::kite_client::{self, KiteClient};
use crate::time::{iso_datetime, now_ist};

const CONFIG_COLUMNS: &str =
    "id, api_key, api_secret, access_token, access_token_expiry, redirect_url, updated_at";

/// The `kite_config` row, if any.
pub async fn find_config(pool: &PgPool) -> AppResult<Option<KiteConfig>> {
    Ok(sqlx::query_as(sqlx::AssertSqlSafe(format!(
        "SELECT {CONFIG_COLUMNS} FROM kite_config WHERE kite_config.id = 1"
    )))
    .fetch_optional(pool)
    .await?)
}

/// `assert_token_valid`'s message, or `None` when the token is usable at `now` (naive IST).
pub fn token_problem(config: &KiteConfig, now: NaiveDateTime) -> Option<&'static str> {
    if config.access_token.as_deref().is_none_or(str::is_empty) {
        return Some("No access token. Please log in via Kite.");
    }
    if config
        .access_token_expiry
        .is_some_and(|expiry| now >= expiry)
    {
        return Some("Access token expired. Please log in via Kite again.");
    }
    None
}

/// `is_token_valid` (also the router's `_is_token_valid`).
pub fn is_token_valid(config: &KiteConfig) -> bool {
    token_problem(config, now_ist()).is_none()
}

/// `next_token_expiry`: Kite tokens expire at 06:00 IST, today if before 06:00, else tomorrow.
pub fn next_token_expiry(now: NaiveDateTime) -> NaiveDateTime {
    let six = now
        .date()
        .and_hms_opt(6, 0, 0)
        .expect("06:00:00 is a valid time");
    if now.hour() >= 6 {
        six + Duration::days(1)
    } else {
        six
    }
}

/// `_status_json`: configuration, token state and the latest sync log.
pub async fn status(pool: &PgPool) -> AppResult<KiteStatus> {
    let Some(config) = find_config(pool).await? else {
        return Ok(KiteStatus {
            configured: false,
            api_key: None,
            token_valid: false,
            token_expiry: None,
            last_sync: None,
            login_url: None,
        });
    };
    let log: Option<KiteSyncLog> = sqlx::query_as(
        "SELECT id, synced_at, status, holdings_count, positions_count, error_message, \
         access_token_hint FROM kite_sync_log ORDER BY kite_sync_log.synced_at DESC LIMIT 1",
    )
    .fetch_optional(pool)
    .await?;
    let last_sync = match log {
        None => None,
        Some(log) => Some(KiteLastSync {
            synced_at: log.synced_at.map(iso_datetime).ok_or_else(|| {
                AppError::Internal(format!("kite_sync_log {}: synced_at is NULL", log.id))
            })?,
            status: log.status,
            holdings_count: log.holdings_count,
            positions_count: log.positions_count,
            error_message: log.error_message,
        }),
    };
    Ok(KiteStatus {
        configured: true,
        token_valid: is_token_valid(&config),
        token_expiry: config.access_token_expiry.map(iso_datetime),
        last_sync,
        login_url: Some(kite_client::login_url(&config.api_key)),
        api_key: Some(config.api_key),
    })
}

/// `PUT /kite/config`: creates the row, or replaces the credentials and forgets the token.
pub async fn save_config(
    pool: &PgPool,
    api_key: &str,
    api_secret: &str,
    redirect_url: &str,
) -> AppResult<()> {
    let now = now_ist();
    let mut tx = pool.begin().await?;
    let exists: Option<i32> = sqlx::query_scalar("SELECT id FROM kite_config WHERE id = 1")
        .fetch_optional(&mut *tx)
        .await?;
    let sql = if exists.is_some() {
        "UPDATE kite_config SET api_key = $1, api_secret = $2, redirect_url = $3, \
         access_token = NULL, access_token_expiry = NULL, updated_at = $4 WHERE id = 1"
    } else {
        "INSERT INTO kite_config (id, api_key, api_secret, access_token, access_token_expiry, \
         redirect_url, updated_at) VALUES (1, $1, $2, NULL, NULL, $3, $4)"
    };
    sqlx::query(sql)
        .bind(api_key)
        .bind(api_secret)
        .bind(redirect_url)
        .bind(now)
        .execute(&mut *tx)
        .await?;
    tx.commit().await?;
    Ok(())
}

/// `DELETE /kite/config`.
pub async fn delete_config(pool: &PgPool) -> AppResult<()> {
    sqlx::query("DELETE FROM kite_config").execute(pool).await?;
    Ok(())
}

/// `GET /kite/auth/callback`: exchanges the request token and returns the frontend URL to
/// redirect to (`?login=success`, or `?error=` with `login_failed`, `not_configured` or the
/// first 80 characters of the exchange error).
pub async fn complete_login(
    pool: &PgPool,
    kite: &KiteClient,
    frontend: &str,
    status: &str,
    request_token: &str,
) -> AppResult<String> {
    if status != "success" || request_token.is_empty() {
        return Ok(format!("{frontend}/kite?error=login_failed"));
    }
    let Some(config) = find_config(pool).await? else {
        return Ok(format!("{frontend}/kite?error=not_configured"));
    };
    let access_token = match kite
        .exchange_token(&config.api_key, &config.api_secret, request_token)
        .await
    {
        Ok(token) => token,
        Err(error) => {
            let error: String = error.chars().take(80).collect();
            return Ok(format!("{frontend}/kite?error={error}"));
        }
    };
    let now = now_ist();
    sqlx::query(
        "UPDATE kite_config SET access_token = $1, access_token_expiry = $2, updated_at = $3 \
         WHERE id = 1",
    )
    .bind(access_token)
    .bind(next_token_expiry(now))
    .bind(now)
    .execute(pool)
    .await?;
    Ok(format!("{frontend}/kite?login=success"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dt(raw: &str) -> NaiveDateTime {
        NaiveDateTime::parse_from_str(raw, "%Y-%m-%d %H:%M:%S%.f").unwrap()
    }

    fn config(token: Option<&str>, expiry: Option<&str>) -> KiteConfig {
        KiteConfig {
            id: 1,
            api_key: "key".into(),
            api_secret: "secret".into(),
            access_token: token.map(str::to_string),
            access_token_expiry: expiry.map(dt),
            redirect_url: None,
            updated_at: None,
        }
    }

    // The `TestIsTokenValid` cases of tests/test_job_runners.py, at a fixed `now`.
    #[test]
    fn token_validity() {
        let now = dt("2026-12-20 12:00:00.0");
        assert_eq!(
            token_problem(&config(None, None), now),
            Some("No access token. Please log in via Kite.")
        );
        assert_eq!(
            token_problem(&config(Some(""), None), now),
            Some("No access token. Please log in via Kite.")
        );
        assert_eq!(
            token_problem(&config(Some("t"), Some("2026-12-20 11:59:00.0")), now),
            Some("Access token expired. Please log in via Kite again.")
        );
        assert_eq!(
            token_problem(&config(Some("t"), Some("2026-12-20 12:00:00.0")), now),
            Some("Access token expired. Please log in via Kite again.")
        );
        assert_eq!(
            token_problem(&config(Some("t"), Some("2026-12-20 13:00:00.0")), now),
            None
        );
        assert_eq!(token_problem(&config(Some("t"), None), now), None);
    }

    #[test]
    fn token_expiry_is_the_next_six_am() {
        assert_eq!(
            next_token_expiry(dt("2026-12-20 05:59:59.999999")),
            dt("2026-12-20 06:00:00.0")
        );
        assert_eq!(
            next_token_expiry(dt("2026-12-20 06:00:00.0")),
            dt("2026-12-21 06:00:00.0")
        );
        assert_eq!(
            next_token_expiry(dt("2026-12-31 23:10:00.0")),
            dt("2027-01-01 06:00:00.0")
        );
    }
}
