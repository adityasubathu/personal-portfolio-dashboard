use serde::Serialize;

#[derive(Debug, Serialize)]
pub struct AppStatus {
    pub demo_mode: bool,
}

/// `POST /api/v1/demo/reset`'s answer, in Python's key order.
#[derive(Debug, Serialize)]
pub struct DemoReset {
    pub ok: bool,
    pub message: &'static str,
}
