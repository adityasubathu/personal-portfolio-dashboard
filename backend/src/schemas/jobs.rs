//! Mirrors `app/schemas/jobs.py` and `frontend/src/types/jobs.ts`.

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use crate::models::background_job::BackgroundJob;
use crate::time::iso_datetime;

/// `POST /api/v1/jobs` body. `kind` is checked against the known kinds by the route.
#[derive(Debug, Deserialize)]
pub struct JobStartRequest {
    pub kind: String,
    #[serde(default)]
    pub params: Map<String, Value>,
}

#[derive(Debug, Serialize)]
pub struct JobSummary {
    pub id: i32,
    pub kind: String,
    pub status: String,
    pub params: Value,
    pub summary: Option<String>,
    pub last_log: Option<String>,
    pub error: Option<String>,
    pub started_at: String,
    pub finished_at: Option<String>,
    pub read_at: Option<String>,
}

#[derive(Debug, Serialize)]
pub struct JobDetail {
    #[serde(flatten)]
    pub summary: JobSummary,
    pub logs: Value,
    pub result: Option<Value>,
}

impl From<BackgroundJob> for JobSummary {
    fn from(job: BackgroundJob) -> Self {
        Self {
            id: job.id,
            kind: job.kind,
            status: job.status,
            params: job.params,
            summary: job.summary,
            last_log: job.last_log,
            error: job.error,
            started_at: iso_datetime(job.started_at),
            finished_at: job.finished_at.map(iso_datetime),
            read_at: job.read_at.map(iso_datetime),
        }
    }
}

impl From<BackgroundJob> for JobDetail {
    fn from(mut job: BackgroundJob) -> Self {
        let logs = job.logs.take().unwrap_or_else(|| Value::Array(Vec::new()));
        let result = job.result.take();
        Self {
            summary: job.into(),
            logs,
            result,
        }
    }
}
