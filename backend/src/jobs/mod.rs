//! Server-owned background jobs (`app/services/background_jobs.py` and `job_runners.py`).

pub mod manager;
pub mod runners;

/// TRANSITIONAL (stages 8–15): job kinds that still run in the Python app. `POST /jobs` and
/// `POST /jobs/{id}/cancel` for them are forwarded to Python, and the Rust startup sweep leaves
/// their rows alone. Stage 9 removes `mf_nav_history`, stage 10 `mf_disclosures`.
pub const PYTHON_OWNED_KINDS: [&str; 2] = ["mf_nav_history", "mf_disclosures"];

pub fn is_python_owned(kind: &str) -> bool {
    PYTHON_OWNED_KINDS.contains(&kind)
}
