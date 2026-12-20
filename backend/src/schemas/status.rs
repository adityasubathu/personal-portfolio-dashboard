use serde::Serialize;

#[derive(Debug, Serialize)]
pub struct AppStatus {
    pub demo_mode: bool,
}
