use serde::Serialize;

/// `app/schemas/mf.py` `NavTrackedInstrument`; mirrors `frontend/src/types/mf.ts`.
#[derive(Debug, Serialize)]
pub struct NavTrackedInstrument {
    pub instrument_id: i32,
    pub name: Option<String>,
    pub isin: Option<String>,
    pub instrument_type: String,
}
