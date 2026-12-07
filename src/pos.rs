use chrono::Local;
use rusqlite::{OptionalExtension, TransactionBehavior, params};

use crate::{
    PosError, Result,
    db::Database,
    inventory,
    models::{SaleLine, SaleQuote, SaleReceipt},
};

fn checked_add(left: i64, right: i64) -> Result<i64> {
    left.checked_add(right).ok_or(PosError::MoneyOverflow)
}

fn checked_mul(left: i64, right: i64) -> Result<i64> {
    left.checked_mul(right).ok_or(PosError::MoneyOverflow)
}

fn calculate_quote(
    conn: &rusqlite::Connection,
    lines: &[SaleLine],
    transaction_discount: i64,
) -> Result<SaleQuote> {
    if lines.is_empty() {
        return Err(PosError::InvalidInput("Keranjang masih kosong".into()));
    }
    if transaction_discount < 0 {
        return Err(PosError::InvalidInput(
            "Diskon transaksi tidak boleh negatif".into(),
        ));
    }

    let mut subtotal = 0_i64;
    let mut item_discount_total = 0_i64;
    for line in lines {
        if line.quantity <= 0 || line.discount < 0 {
            return Err(PosError::InvalidInput(
                "Jumlah harus lebih dari nol dan diskon tidak boleh negatif".into(),
            ));
        }
        let product = inventory::get_active_by_sku_connection(conn, &line.sku)?
            .ok_or_else(|| PosError::ProductNotFound(line.sku.clone()))?;
        let line_subtotal = checked_mul(product.sell_price, line.quantity)?;
        if line.discount > line_subtotal {
            return Err(PosError::InvalidInput(format!(
                "Diskon item {} melebihi subtotal item",
                line.sku
            )));
        }
        subtotal = checked_add(subtotal, line_subtotal)?;
        item_discount_total = checked_add(item_discount_total, line.discount)?;
    }

    let before_transaction_discount = subtotal
        .checked_sub(item_discount_total)
        .ok_or(PosError::MoneyOverflow)?;
    if transaction_discount > before_transaction_discount {
        return Err(PosError::InvalidInput(
            "Diskon transaksi melebihi nilai setelah diskon item".into(),
        ));
    }
    let total = before_transaction_discount
        .checked_sub(transaction_discount)
        .ok_or(PosError::MoneyOverflow)?;
    Ok(SaleQuote {
        subtotal,
        item_discount: item_discount_total,
        transaction_discount,
        total,
    })
}

pub fn quote_sale(
    db: &Database,
    lines: &[SaleLine],
    transaction_discount: i64,
) -> Result<SaleQuote> {
    calculate_quote(&db.conn, lines, transaction_discount)
}

pub fn create_sale(
    db: &mut Database,
    lines: &[SaleLine],
    transaction_discount: i64,
    paid: i64,
) -> Result<SaleReceipt> {
    let tx = db
        .conn
        .transaction_with_behavior(TransactionBehavior::Immediate)?;

    // Harga, diskon, dan stok diperiksa ulang di dalam transaksi database.
    let quote = calculate_quote(&tx, lines, transaction_discount)?;
    if paid < quote.total {
        return Err(PosError::InvalidInput(format!(
            "Pembayaran {} kurang dari total {}",
            paid, quote.total
        )));
    }
    let change = paid
        .checked_sub(quote.total)
        .ok_or(PosError::MoneyOverflow)?;
    let created_at = Local::now().format("%Y-%m-%d %H:%M:%S").to_string();

    tx.execute(
        "INSERT INTO \"transactions\"
            (invoice, created_at, subtotal, item_discount, transaction_discount, total, paid, change)
         VALUES ('', ?1, ?2, ?3, ?4, ?5, ?6, ?7)",
        params![
            created_at,
            quote.subtotal,
            quote.item_discount,
            quote.transaction_discount,
            quote.total,
            paid,
            change
        ],
    )?;
    let transaction_id = tx.last_insert_rowid();
    let invoice = format!(
        "INV-{}-{:06}",
        Local::now().format("%Y%m%d"),
        transaction_id
    );
    tx.execute(
        "UPDATE \"transactions\" SET invoice=?1 WHERE id=?2",
        params![invoice, transaction_id],
    )?;

    for line in lines {
        let product = inventory::get_active_by_sku_connection(&tx, &line.sku)?
            .ok_or_else(|| PosError::ProductNotFound(line.sku.clone()))?;
        let updated = tx.execute(
            "UPDATE products SET stock=stock-?1
             WHERE id=?2 AND active=1 AND stock>=?1",
            params![line.quantity, product.id],
        )?;
        if updated == 0 {
            let available = tx
                .query_row(
                    "SELECT stock FROM products WHERE id=?1",
                    [product.id],
                    |row| row.get::<_, i64>(0),
                )
                .optional()?
                .ok_or_else(|| PosError::ProductNotFound(line.sku.clone()))?;
            return Err(PosError::InsufficientStock {
                sku: line.sku.clone(),
                available,
                requested: line.quantity,
            });
        }
        let line_subtotal = checked_mul(product.sell_price, line.quantity)?;
        let line_total = line_subtotal
            .checked_sub(line.discount)
            .ok_or(PosError::MoneyOverflow)?;
        tx.execute(
            "INSERT INTO transaction_items
                (transaction_id, product_id, sku, name, unit_price, buy_price,
                 quantity, discount, line_total)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
            params![
                transaction_id,
                product.id,
                product.sku,
                product.name,
                product.sell_price,
                product.buy_price,
                line.quantity,
                line.discount,
                line_total
            ],
        )?;
    }
    tx.commit()?;
    Ok(SaleReceipt {
        invoice,
        created_at,
        quote,
        paid,
        change,
    })
}
