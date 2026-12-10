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
    pub amount_due: i64,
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

#[derive(Debug, Clone)]
pub struct ReturnLine {
    pub transaction_item_id: i64,
    pub quantity: i64,
}

#[derive(Debug, Clone)]
pub struct ReturnReceipt {
    pub invoice: String,
    pub returned_at: String,
    pub amount: i64,
}

#[derive(Debug, Clone)]
pub struct Customer {
    pub id: i64,
    pub name: String,
    pub phone: String,
    pub notes: String,
    pub balance_due: i64,
}

#[derive(Debug, Clone)]
pub struct StockMovement {
    pub id: i64,
    pub sku: String,
    pub product_name: String,
    pub movement_type: String,
    pub delta_qty: i64,
    pub stock_before: i64,
    pub stock_after: i64,
    pub note: String,
    pub created_at: String,
}

#[derive(Debug, Clone)]
pub struct TransactionItem {
    pub id: i64,
    pub sku: String,
    pub name: String,
    pub quantity: i64,
    pub returned_quantity: i64,
    pub unit_price: i64,
    pub line_total: i64,
}

#[derive(Debug, Clone)]
pub struct ReceiptDetails {
    pub invoice: String,
    pub created_at: String,
    pub items: Vec<TransactionItem>,
    pub quote: SaleQuote,
    pub paid: i64,
    pub change: i64,
    pub amount_due: i64,
}

#[derive(Debug, Clone)]
pub struct SaleOptions {
    pub customer_id: Option<i64>,
    pub payment_method: String,
}

impl Default for SaleOptions {
    fn default() -> Self {
        Self {
            customer_id: None,
            payment_method: "cash".to_owned(),
        }
    }
}
