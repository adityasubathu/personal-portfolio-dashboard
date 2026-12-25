use rust_decimal::Decimal;

/// Row of `allocation_targets`: one market-cap target per category and allocation mode.
#[derive(Debug, Clone, sqlx::FromRow)]
pub struct AllocationTarget {
    pub id: i32,
    pub category: String,
    pub alloc_mode: String,
    pub target_pct: Decimal,
}

/// Row of `asset_class_targets`: one target per asset class.
#[derive(Debug, Clone, sqlx::FromRow)]
pub struct AssetClassTarget {
    pub id: i32,
    pub asset_class: String,
    pub target_pct: Decimal,
}
