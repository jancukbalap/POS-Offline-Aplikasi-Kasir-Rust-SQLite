use chrono::Local;
use rusqlite::{OptionalExtension, TransactionBehavior, params};
use std::collections::HashSet;

use crate::{
    PosError, Result,
    db::Database,
    inventory,
    models::{SaleLine, SaleOptions, SaleQuote, SaleReceipt},
    movements,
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
    let mut skus = HashSet::with_capacity(lines.len());
    for line in lines {
        if line.quantity <= 0 || line.discount < 0 {
            return Err(PosError::InvalidInput(
                "Jumlah harus lebih dari nol dan diskon tidak boleh negatif".into(),
            ));
        }
        if !skus.insert(line.sku.trim()) {
            return Err(PosError::InvalidInput(format!(
                "Produk {} tidak boleh muncul lebih dari satu kali dalam keranjang",
                line.sku.trim()
            )));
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
    create_sale_with_options(
        db,
        lines,
        transaction_discount,
        paid,
        &SaleOptions::default(),
    )
}

pub fn create_sale_with_options(
    db: &mut Database,
    lines: &[SaleLine],
    transaction_discount: i64,
    paid: i64,
    options: &SaleOptions,
) -> Result<SaleReceipt> {
    let tx = db
        .conn
        .transaction_with_behavior(TransactionBehavior::Immediate)?;

    // Harga, diskon, dan stok diperiksa ulang di dalam transaksi database.
    let quote = calculate_quote(&tx, lines, transaction_discount)?;
    if paid < 0 {
        return Err(PosError::InvalidInput(
            "Nominal pembayaran tidak boleh negatif".into(),
        ));
    }
    if !matches!(
        options.payment_method.as_str(),
        "cash" | "credit" | "partial"
    ) {
        return Err(PosError::InvalidInput(
            "Metode pembayaran tidak dikenal".into(),
        ));
    }
    let amount_due = quote.total.saturating_sub(paid).max(0);
    if amount_due > 0 && options.customer_id.is_none() {
        return Err(PosError::InvalidInput(format!(
            "Pembayaran kurang {} dari total; pilih pelanggan untuk mencatat kasbon",
            amount_due
        )));
    }
    if options.payment_method == "cash" && amount_due > 0 {
        return Err(PosError::InvalidInput(
            "Pembayaran tunai harus mencukupi total transaksi".into(),
        ));
    }
    if let Some(customer_id) = options.customer_id {
        let balance: Option<i64> = tx
            .query_row(
                "SELECT balance_due FROM customers WHERE id=?1",
                [customer_id],
                |row| row.get(0),
            )
            .optional()?;
        let balance = balance.ok_or_else(|| {
            PosError::InvalidInput(format!("Pelanggan ID {customer_id} tidak ditemukan"))
        })?;
        let new_balance = balance
            .checked_add(amount_due)
            .ok_or(PosError::MoneyOverflow)?;
        tx.execute(
            "UPDATE customers SET balance_due=?1 WHERE id=?2",
            params![new_balance, customer_id],
        )?;
    }
    let recorded_paid = paid.max(quote.total);
    let change = paid.saturating_sub(quote.total);
    let created_at = Local::now().format("%Y-%m-%d %H:%M:%S").to_string();

    tx.execute(
        "INSERT INTO \"transactions\"
            (invoice, created_at, subtotal, item_discount, transaction_discount, total,
             paid, change, customer_id, amount_tendered, amount_due, payment_method)
         VALUES ('', ?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)",
        params![
            created_at,
            quote.subtotal,
            quote.item_discount,
            quote.transaction_discount,
            quote.total,
            recorded_paid,
            recorded_paid - quote.total,
            options.customer_id,
            paid,
            amount_due,
            options.payment_method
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
        movements::record(
            &tx,
            product.id,
            "sale",
            -line.quantity,
            product.stock,
            product.stock - line.quantity,
            &format!("Penjualan nota {invoice}"),
        )?;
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
        amount_due,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{inventory::add_product, models::NewProduct};

    #[test]
    fn duplicate_sku_lines_are_rejected_without_changing_stock() {
        let mut db = Database::in_memory().expect("database should initialize");
        add_product(
            &db,
            &NewProduct {
                sku: "DUP-1".into(),
                name: "Produk Duplikat".into(),
                category: "Tes".into(),
                buy_price: 400,
                sell_price: 1_000,
                stock: 5,
                min_stock: 0,
            },
        )
        .expect("product should be inserted");

        let result = create_sale(
            &mut db,
            &[
                SaleLine {
                    sku: "DUP-1".into(),
                    quantity: 1,
                    discount: 0,
                },
                SaleLine {
                    sku: " DUP-1 ".into(),
                    quantity: 1,
                    discount: 0,
                },
            ],
            0,
            2_000,
        );

        assert!(matches!(result, Err(PosError::InvalidInput(_))));
        let product = inventory::get_active_by_sku(&db, "DUP-1")
            .expect("product query")
            .expect("product exists");
        assert_eq!(product.stock, 5);
    }
}
