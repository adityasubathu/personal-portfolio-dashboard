use chrono::NaiveDateTime;
use rust_decimal::Decimal;

/// Row of `policy_trigger_state`: the user's manual input or acknowledgement of one trigger.
#[derive(Debug, Clone, sqlx::FromRow)]
pub struct PolicyTriggerState {
    pub id: i32,
    pub key: String,
    pub value_bool: Option<bool>,
    pub value_num: Option<Decimal>,
    pub value_text: Option<String>,
    pub acknowledged_at: Option<NaiveDateTime>,
    pub updated_at: NaiveDateTime,
}

pub const POLICY_TRIGGER_STATE_COLUMNS: &str =
    "id, key, value_bool, value_num, value_text, acknowledged_at, updated_at";
