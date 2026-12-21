use chrono::NaiveDateTime;
use serde_json::Value;

/// Row of `background_job` as the summary and detail queries read it: `last_log` is
/// `logs ->> -1`; `logs` and `result` are only read by the detail query (`None` otherwise).
#[derive(Debug, Clone, sqlx::FromRow)]
pub struct BackgroundJob {
    pub id: i32,
    pub kind: String,
    pub status: String,
    pub params: Value,
    pub summary: Option<String>,
    pub last_log: Option<String>,
    pub error: Option<String>,
    pub started_at: NaiveDateTime,
    pub finished_at: Option<NaiveDateTime>,
    pub read_at: Option<NaiveDateTime>,
    pub logs: Option<Value>,
    pub result: Option<Value>,
}
