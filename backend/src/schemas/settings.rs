use serde::Serialize;

#[derive(Debug, Serialize)]
pub struct DeleteResult {
    pub deleted: i64,
    pub message: String,
}

#[derive(Debug, PartialEq, Serialize)]
pub struct DbInfo {
    pub host: String,
    pub port: u16,
    pub name: String,
}
