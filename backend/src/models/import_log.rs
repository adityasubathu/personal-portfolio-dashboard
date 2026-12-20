use chrono::NaiveDateTime;

/// Row of `csv_import_log`.
#[derive(Debug, Clone, sqlx::FromRow)]
pub struct CsvImportLog {
    pub id: i32,
    pub batch_id: Option<String>,
    pub filename: Option<String>,
    pub imported_at: Option<NaiveDateTime>,
    pub row_count: Option<i32>,
    pub success_count: Option<i32>,
    pub error_count: Option<i32>,
    pub errors_json: Option<String>,
}
