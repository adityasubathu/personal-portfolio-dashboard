use serde::Serialize;

use crate::num::PyNumber;

/// One day of `GET /api/v1/portfolio/nav-history` (`NavPoint` in `frontend/src/types/portfolio.ts`).
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct NavPoint {
    pub date: String,
    pub value: f64,
    pub invested: PyNumber,
    pub unit_nav: Option<f64>,
    pub nifty50: Option<f64>,
    pub nifty500: Option<f64>,
}
