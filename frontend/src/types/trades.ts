export interface TradeRow {
  id: number
  instrument_id: number
  symbol: string | null
  isin: string | null
  trade_date: string
  trade_type: string
  quantity: number
  price: number
  amount: number | null
  brokerage: number
  exchange: string | null
  segment: string | null
  notes: string | null
  source: string
  import_batch_id: string | null
  order_id: string | null
}

export interface TradeOrderRow {
  order_id: string
  instrument_id: number
  symbol: string | null
  isin: string | null
  trade_date: string
  trade_type: string
  quantity: number
  price: number
  amount: number
  exchange: string | null
  segment: string | null
  source: string
  trades: TradeRow[]
}

export interface TradesListResponse {
  rows: TradeOrderRow[]
  page: number
  per_page: number
  total: number
  total_pages: number
  q: string
}

export interface ImportFileResult {
  filename: string
  batch_id: string
  row_count: number
  success_count: number
  errors: Array<{ row: number; message: string }>
}

export interface ImportResponse {
  results: ImportFileResult[]
  holdings_count: number
  violations: Violation[]
}

export interface Violation {
  instrument_id: number
  tradingsymbol: string
  isin: string | null
  instrument_type: string
  total_buy: number
  total_sell: number
  net: number
}

export interface QuantityDiscrepancy {
  instrument_id: number
  tradingsymbol: string
  isin: string | null
  instrument_type: string
  total_buy: number
  total_sell: number
  net: number
  unmatched_sell: number
  first_unmatched_sell_date: string
}

export interface ImportBatch {
  id: number
  batch_id: string
  filename: string | null
  imported_at: string
  row_count: number | null
  success_count: number | null
  error_count: number | null
}
