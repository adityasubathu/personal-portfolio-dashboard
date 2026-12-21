//! `app/services/background_jobs.py`: one tokio task per job kind, detached from any request and
//! persisted in `background_job`, which the header tray reads as its notification list.

use std::collections::HashMap;
use std::sync::Arc;

use chrono::Duration;
use serde_json::{Map, Value};
use sqlx::PgPool;
use tokio::sync::Mutex;
use tokio::sync::mpsc::UnboundedReceiver;
use tokio::task::{AbortHandle, JoinHandle};

use crate::error::{AppError, AppResult};
use crate::jobs::{PYTHON_OWNED_KINDS, runners};
use crate::models::background_job::BackgroundJob;
use crate::progress::Progress;
use crate::schemas::jobs::{JobDetail, JobSummary};
use crate::state::AppState;
use crate::time::now_ist;

pub const INTERRUPTED_MSG: &str = "Interrupted — the server restarted";
const READ_RETENTION_HOURS: i64 = 24;
const SUMMARY_CHARS: usize = 200;

const SUMMARY_COLUMNS: &str = "id, kind, status, params, summary, logs ->> -1 AS last_log, error, \
     started_at, finished_at, read_at, NULL::jsonb AS logs, NULL::jsonb AS result";
const DETAIL_COLUMNS: &str = "id, kind, status, params, summary, logs ->> -1 AS last_log, error, \
     started_at, finished_at, read_at, logs, result";

/// The running task of each kind (Python's `_tasks` + `_job_ids`); the mutex is `_start_lock`.
#[derive(Clone, Default)]
pub struct JobManager(Arc<Mutex<HashMap<&'static str, RunningJob>>>);

struct RunningJob {
    id: i32,
    runner: AbortHandle,
    supervisor: JoinHandle<()>,
}

/// `start_job`: starts a job of `kind`, or returns the id of the one of that kind still running.
pub async fn start_job(
    state: &AppState,
    kind: &'static str,
    params: Map<String, Value>,
) -> AppResult<i32> {
    let mut jobs = state.jobs.0.lock().await;
    if let Some(job) = jobs.get(kind)
        && !job.supervisor.is_finished()
    {
        return Ok(job.id);
    }
    let params = Value::Object(params);
    let id: i32 = sqlx::query_scalar(
        "INSERT INTO background_job (kind, status, params, logs, started_at) \
         VALUES ($1, 'running', $2, '[]'::jsonb, $3) RETURNING background_job.id",
    )
    .bind(kind)
    .bind(&params)
    .bind(now_ist())
    .fetch_one(&state.pool)
    .await?;

    let (progress, lines) = Progress::channel();
    let ctx = JobContext {
        state: state.clone(),
        id,
    };
    let runner = tokio::spawn(async move { runners::run(kind, &ctx, &params, progress).await });
    let abort = runner.abort_handle();
    let supervisor = tokio::spawn(supervise(state.pool.clone(), id, kind, runner, lines));
    jobs.insert(
        kind,
        RunningJob {
            id,
            runner: abort,
            supervisor,
        },
    );
    Ok(id)
}

/// What a runner gets besides its params and progress sink: the app state and `set_status`.
pub struct JobContext {
    pub state: AppState,
    pub id: i32,
}

impl JobContext {
    /// `set_status`.
    pub async fn set_status(&self, status: &str) -> AppResult<()> {
        sqlx::query("UPDATE background_job SET status = $2 WHERE background_job.id = $1")
            .bind(self.id)
            .bind(status)
            .execute(&self.state.pool)
            .await?;
        Ok(())
    }
}

/// `_run`: writes each progress line to the job's log as it arrives, then the outcome. The log
/// ends when the runner drops its sink (finished or aborted), so every line is stored before the
/// final status.
async fn supervise(
    pool: PgPool,
    id: i32,
    kind: &'static str,
    runner: JoinHandle<AppResult<Value>>,
    mut lines: UnboundedReceiver<String>,
) {
    while let Some(line) = lines.recv().await {
        if let Err(error) = append_log(&pool, id, &line).await {
            tracing::warn!(id, %error, "job log write failed");
        }
    }
    let outcome = match runner.await {
        Ok(Ok(result)) => {
            let summary = runners::summarize(kind, &result);
            finish_done(&pool, id, &result, &summary).await
        }
        Ok(Err(error)) => {
            let message = error.to_string();
            finish_failed(&pool, id, &message, &truncate(&message)).await
        }
        Err(join) if join.is_cancelled() => {
            finish_failed(&pool, id, "Cancelled", "Cancelled").await
        }
        Err(join) => {
            let message = join.to_string();
            finish_failed(&pool, id, &message, &truncate(&message)).await
        }
    };
    if let Err(error) = outcome {
        tracing::error!(id, %error, "job outcome write failed");
    }
}

/// `str(exc)[:200]`: the first 200 characters.
fn truncate(message: &str) -> String {
    message.chars().take(SUMMARY_CHARS).collect()
}

async fn append_log(pool: &PgPool, id: i32, line: &str) -> AppResult<()> {
    let entry = serde_json::to_string(&[line]).map_err(|e| AppError::Internal(e.to_string()))?;
    sqlx::query(
        "UPDATE background_job SET logs = logs || CAST($1 AS jsonb) WHERE background_job.id = $2",
    )
    .bind(entry)
    .bind(id)
    .execute(pool)
    .await?;
    Ok(())
}

async fn finish_done(pool: &PgPool, id: i32, result: &Value, summary: &str) -> AppResult<()> {
    sqlx::query(
        "UPDATE background_job SET status = 'done', result = $2, summary = $3, finished_at = $4 \
         WHERE background_job.id = $1",
    )
    .bind(id)
    .bind(result)
    .bind(summary)
    .bind(now_ist())
    .execute(pool)
    .await?;
    Ok(())
}

async fn finish_failed(pool: &PgPool, id: i32, error: &str, summary: &str) -> AppResult<()> {
    sqlx::query(
        "UPDATE background_job SET status = 'failed', error = $2, summary = $3, finished_at = $4 \
         WHERE background_job.id = $1",
    )
    .bind(id)
    .bind(error)
    .bind(summary)
    .bind(now_ist())
    .execute(pool)
    .await?;
    Ok(())
}

/// `cancel_job`: graceful (the Kite cancel flag) for a Kite job that is `running`, otherwise an
/// abort, which ends the job as `failed` / `Cancelled`. Only this process's latest job of each
/// kind can be cancelled: anything else is a 409 `Job is not running`.
pub async fn cancel_job(state: &AppState, id: i32) -> AppResult<()> {
    let jobs = state.jobs.0.lock().await;
    let Some((kind, job)) = jobs
        .iter()
        .find(|(_, job)| job.id == id && !job.supervisor.is_finished())
    else {
        return Err(AppError::Conflict("Job is not running".into()));
    };
    let status: Option<String> =
        sqlx::query_scalar("SELECT status FROM background_job WHERE background_job.id = $1")
            .bind(id)
            .fetch_optional(&state.pool)
            .await?;
    if runners::graceful_cancel(kind) && status.as_deref() == Some("running") {
        state.kite_cancel.cancel();
    } else {
        job.runner.abort();
    }
    Ok(())
}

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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn summaries_keep_the_first_200_characters() {
        assert_eq!(truncate("short"), "short");
        let long = "é".repeat(250);
        assert_eq!(truncate(&long).chars().count(), 200);
        assert_eq!(truncate(&long), "é".repeat(200));
    }
}
