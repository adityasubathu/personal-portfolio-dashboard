from typing import Optional
from pydantic import BaseModel


class TradeRow(BaseModel):
    id: int
    instrument_id: int
    symbol: Optional[str] = None
    isin: Optional[str] = None
    trade_date: str
    trade_type: str
    quantity: float
    price: float
    amount: Optional[float] = None
    brokerage: float
    exchange: Optional[str] = None
    segment: Optional[str] = None
    notes: Optional[str] = None
    source: str
    import_batch_id: Optional[str] = None
    order_id: Optional[str] = None


class TradeOrderRow(BaseModel):
    order_id: str
    instrument_id: int
    symbol: Optional[str] = None
    isin: Optional[str] = None
    trade_date: str
    trade_type: str
    quantity: float
    price: float
    amount: float
    exchange: Optional[str] = None
    segment: Optional[str] = None
    source: str
    trades: list[TradeRow]


class TradesListResponse(BaseModel):
    rows: list[TradeOrderRow]
    page: int
    per_page: int
    total: int
    total_pages: int
    q: str


class ImportFileResult(BaseModel):
    filename: str
    batch_id: str
    row_count: int
    success_count: int
    errors: list[dict]


class Violation(BaseModel):
    instrument_id: int
    tradingsymbol: str
    isin: Optional[str] = None
    instrument_type: str
    total_buy: float
    total_sell: float
    net: float


class QuantityDiscrepancy(BaseModel):
    instrument_id: int
    tradingsymbol: str
    isin: Optional[str] = None
    instrument_type: str
    total_buy: float
    total_sell: float
    net: float
    unmatched_sell: float
    first_unmatched_sell_date: str


class ImportResponse(BaseModel):
    results: list[ImportFileResult]
    holdings_count: int
    violations: list[Violation]


class ImportBatch(BaseModel):
    id: int
    batch_id: str
    filename: Optional[str] = None
    imported_at: str
    row_count: Optional[int] = None
    success_count: Optional[int] = None
    error_count: Optional[int] = None
