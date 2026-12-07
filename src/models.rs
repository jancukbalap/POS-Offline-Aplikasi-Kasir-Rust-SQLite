#[derive(Debug, Clone)]
pub struct Product {
    pub id: i64,
    pub sku: String,
    pub name: String,
    pub category: String,
    pub buy_price: i64,
    pub sell_price: i64,
    pub stock: i64,
    pub min_stock: i64,
    pub active: bool,
}

#[derive(Debug, Clone)]
pub struct NewProduct {
    pub sku: String,
    pub name: String,
    pub category: String,
    pub buy_price: i64,
    pub sell_price: i64,
    pub stock: i64,
    pub min_stock: i64,
}

#[derive(Debug, Clone)]
pub struct SaleLine {
    pub sku: String,
    pub quantity: i64,
    pub discount: i64,
}

#[derive(Debug, Clone)]
pub struct SaleQuote {
    pub subtotal: i64,
    pub item_discount: i64,
    pub transaction_discount: i64,
    pub total: i64,
}

#[derive(Debug, Clone)]
pub struct SaleReceipt {
    pub invoice: String,
    pub created_at: String,
    pub quote: SaleQuote,
    pub paid: i64,
    pub change: i64,
}

#[derive(Debug, Clone)]
pub struct TransactionSummary {
    pub invoice: String,
    pub created_at: String,
    pub total: i64,
    pub paid: i64,
    pub change: i64,
}

#[derive(Debug, Clone)]
pub struct DailyReport {
    pub date: String,
    pub transaction_count: i64,
    pub revenue: i64,
    pub gross_profit: i64,
    pub low_stock_products: Vec<Product>,
}

#[derive(Debug, Clone)]
pub struct DailyRevenue {
    pub date: String,
    pub revenue: i64,
}
