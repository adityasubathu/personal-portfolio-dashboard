use serde::Serialize;
use serde_json::Value;

/// One evaluated trigger (`_t` in `app/services/policy_tracker.py`); also stored as the `detail` of
/// its `policy_trigger_events` row.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Trigger {
    pub key: &'static str,
    pub label: &'static str,
    pub section: &'static str,
    pub mode: &'static str,
    pub status: &'static str,
    pub summary: String,
    pub detail: Value,
    pub cta: Option<String>,
    pub threshold: Option<Value>,
}

#[derive(Debug, Clone, Serialize)]
pub struct TriggerSection {
    pub section: &'static str,
    pub triggers: Vec<Trigger>,
}

/// `GET /api/v1/policy-tracker`.
#[derive(Debug, Clone, Serialize)]
pub struct PolicyTracker {
    pub generated_at: String,
    pub sections: Vec<TriggerSection>,
    pub action_count: usize,
}
