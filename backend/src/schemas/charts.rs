use serde::Serialize;

#[derive(Debug, Serialize)]
pub struct ChartInstrument {
    pub id: i32,
    pub symbol: Option<String>,
    pub isin: Option<String>,
    pub name: Option<String>,
    #[serde(rename = "type")]
    pub instrument_type: String,
}

#[derive(Debug, Serialize)]
pub struct Candle {
    pub time: String,
    pub open: f64,
    pub high: f64,
    pub low: f64,
    pub close: f64,
}

#[derive(Debug, Serialize)]
pub struct NavPoint {
    pub time: String,
    pub value: f64,
}

#[derive(Debug, PartialEq, Serialize)]
pub struct TradeMarker {
    pub time: String,
    #[serde(rename = "type")]
    pub trade_type: String,
    pub qty: f64,
    pub price: f64,
}

#[derive(Debug, Serialize)]
pub struct PriceChartData {
    pub candles: Vec<Candle>,
    pub markers: Vec<TradeMarker>,
}

#[derive(Debug, Serialize)]
pub struct NavChartData {
    pub nav: Vec<NavPoint>,
    pub prices: Vec<NavPoint>,
    pub instrument_type: String,
    pub markers: Vec<TradeMarker>,
}
