//! `app/services/background_jobs.py`: one tokio task per job kind, detached from any request and
//! persisted in `background_job`, which the header tray reads as its notification list.

use chrono::Duration;
use sqlx::PgPool;

use crate::error::AppResult;
use crate::jobs::PYTHON_OWNED_KINDS;
use crate::models::background_job::BackgroundJob;
use crate::schemas::jobs::{JobDetail, JobSummary};
use crate::time::now_ist;

pub const INTERRUPTED_MSG: &str = "Interrupted — the server restarted";
const READ_RETENTION_HOURS: i64 = 24;

const SUMMARY_COLUMNS: &str = "id, kind, status, params, summary, logs ->> -1 AS last_log, error, \
     started_at, finished_at, read_at, NULL::jsonb AS logs, NULL::jsonb AS result";
const DETAIL_COLUMNS: &str = "id, kind, status, params, summary, logs ->> -1 AS last_log, error, \
     started_at, finished_at, read_at, logs, result";

/// The kind of job `id`, if it exists (decides whether a cancel is forwarded to Python).
pub async fn job_kind(pool: &PgPool, id: i32) -> AppResult<Option<String>> {
    Ok(
        sqlx::query_scalar("SELECT kind FROM background_job WHERE background_job.id = $1")
            .bind(id)
            .fetch_optional(pool)
            .await?,
    )
}

/// `list_jobs`: purges expired notifications, then every job, newest first.
pub async fn list_jobs(pool: &PgPool) -> AppResult<Vec<JobSummary>> {
    purge_expired(pool).await?;
    let rows: Vec<BackgroundJob> = sqlx::query_as(sqlx::AssertSqlSafe(format!(
        "SELECT {SUMMARY_COLUMNS} FROM background_job ORDER BY background_job.id DESC"
    )))
    .fetch_all(pool)
    .await?;
    Ok(rows.into_iter().map(JobSummary::from).collect())
}

pub async fn get_summary(pool: &PgPool, id: i32) -> AppResult<Option<JobSummary>> {
    let row: Option<BackgroundJob> = sqlx::query_as(sqlx::AssertSqlSafe(format!(
        "SELECT {SUMMARY_COLUMNS} FROM background_job WHERE background_job.id = $1"
    )))
    .bind(id)
    .fetch_optional(pool)
    .await?;
    Ok(row.map(JobSummary::from))
}

pub async fn get_detail(pool: &PgPool, id: i32) -> AppResult<Option<JobDetail>> {
    let row: Option<BackgroundJob> = sqlx::query_as(sqlx::AssertSqlSafe(format!(
        "SELECT {DETAIL_COLUMNS} FROM background_job WHERE background_job.id = $1"
    )))
    .bind(id)
    .fetch_optional(pool)
    .await?;
    Ok(row.map(JobDetail::from))
}

/// `mark_read`: stamps `read_at` on a finished, unread job; returns its summary (`None` = no job).
pub async fn mark_read(pool: &PgPool, id: i32) -> AppResult<Option<JobSummary>> {
    sqlx::query(
        "UPDATE background_job SET read_at = $2 WHERE background_job.id = $1 \
         AND (background_job.status NOT IN ('running', 'waiting_login')) \
         AND background_job.read_at IS NULL",
    )
    .bind(id)
    .bind(now_ist())
    .execute(pool)
    .await?;
    get_summary(pool, id).await
}

/// `delete_job`: deletes a finished job; `false` if there is none or it is still active.
pub async fn delete_job(pool: &PgPool, id: i32) -> AppResult<bool> {
    let done = sqlx::query(
        "DELETE FROM background_job WHERE background_job.id = $1 \
         AND (background_job.status NOT IN ('running', 'waiting_login'))",
    )
    .bind(id)
    .execute(pool)
    .await?;
    Ok(done.rows_affected() > 0)
}

/// `delete_finished`: deletes every finished job; returns how many.
pub async fn delete_finished(pool: &PgPool) -> AppResult<u64> {
    let done = sqlx::query(
        "DELETE FROM background_job \
         WHERE (background_job.status NOT IN ('running', 'waiting_login'))",
    )
    .execute(pool)
    .await?;
    Ok(done.rows_affected())
}

/// `purge_expired`: deletes notifications read more than 24 hours ago.
pub async fn purge_expired(pool: &PgPool) -> AppResult<()> {
    sqlx::query(
        "DELETE FROM background_job WHERE background_job.read_at IS NOT NULL \
         AND background_job.read_at < $1",
    )
    .bind(now_ist() - Duration::hours(READ_RETENTION_HOURS))
    .execute(pool)
    .await?;
    Ok(())
}

/// `mark_interrupted_jobs`, narrowed to the kinds this process owns: tasks do not survive a
/// restart, so their active rows are failed. Python-owned rows belong to the Python process.
pub async fn mark_interrupted_jobs(pool: &PgPool) -> AppResult<()> {
    sqlx::query(
        "UPDATE background_job SET status = 'failed', error = $1, summary = $1, finished_at = $2 \
         WHERE background_job.status IN ('running', 'waiting_login') \
         AND background_job.kind <> ALL($3)",
    )
    .bind(INTERRUPTED_MSG)
    .bind(now_ist())
    .bind(PYTHON_OWNED_KINDS.to_vec())
    .execute(pool)
    .await?;
    purge_expired(pool).await
}
