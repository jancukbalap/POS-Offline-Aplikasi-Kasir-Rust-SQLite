use std::collections::HashMap;

use chrono::Local;
use rusqlite::{OptionalExtension, TransactionBehavior, params};

use crate::{
    PosError, Result,
    db::Database,
    models::{ReceiptDetails, ReturnLine, ReturnReceipt, SaleQuote, TransactionItem},
    movements,
};

fn proportional_amount(line_total: i64, quantity: i64, returned: i64) -> Result<i64> {
    let numerator = i128::from(line_total)
        .checked_mul(i128::from(returned))
        .ok_or(PosError::MoneyOverflow)?;
    i64::try_from(numerator / i128::from(quantity)).map_err(|_| PosError::MoneyOverflow)
}

pub fn return_items(
    db: &mut Database,
    invoice: &str,
    lines: &[ReturnLine],
    note: &str,
) -> Result<ReturnReceipt> {
    if lines.is_empty() {
        return Err(PosError::InvalidInput("Pilih item untuk diretur".into()));
    }
    let tx = db
        .conn
        .transaction_with_behavior(TransactionBehavior::Immediate)?;
    let transaction: Option<(i64, Option<i64>, i64)> = tx
        .query_row(
            "SELECT id, customer_id, transaction_discount
             FROM \"transactions\" WHERE invoice=?1",
            [invoice.trim()],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        )
        .optional()?;
    let (transaction_id, customer_id, transaction_discount) = transaction
        .ok_or_else(|| PosError::InvalidInput(format!("Nota {invoice} tidak ditemukan")))?;

    let mut statement = tx.prepare(
        "SELECT id, line_total FROM transaction_items
         WHERE transaction_id=?1 ORDER BY id",
    )?;
    let sold_lines = statement
        .query_map([transaction_id], |row| {
            Ok((row.get::<_, i64>(0)?, row.get::<_, i64>(1)?))
        })?
        .collect::<std::result::Result<Vec<_>, _>>()?;
    drop(statement);
    let gross_total = sold_lines.iter().try_fold(0_i64, |total, (_, value)| {
        total.checked_add(*value).ok_or(PosError::MoneyOverflow)
    })?;
    let mut net_line_values = HashMap::with_capacity(sold_lines.len());
    let mut cumulative_gross = 0_i64;
    let mut discount_allocated = 0_i64;
    for (item_id, line_total) in sold_lines {
        cumulative_gross = cumulative_gross
            .checked_add(line_total)
            .ok_or(PosError::MoneyOverflow)?;
        let allocated_through = if gross_total == 0 {
            0
        } else {
            let numerator = i128::from(transaction_discount)
                .checked_mul(i128::from(cumulative_gross))
                .ok_or(PosError::MoneyOverflow)?;
            i64::try_from(numerator / i128::from(gross_total))
                .map_err(|_| PosError::MoneyOverflow)?
        };
        let line_discount = allocated_through
            .checked_sub(discount_allocated)
            .ok_or(PosError::MoneyOverflow)?;
        discount_allocated = allocated_through;
        net_line_values.insert(
            item_id,
            line_total
                .checked_sub(line_discount)
                .ok_or(PosError::MoneyOverflow)?,
        );
    }

    let mut requested_ids = std::collections::BTreeSet::new();
    let mut amount = 0_i64;
    let mut items = Vec::with_capacity(lines.len());
    for line in lines {
        if line.quantity <= 0 || !requested_ids.insert(line.transaction_item_id) {
            return Err(PosError::InvalidInput(
                "Jumlah retur harus positif dan item tidak boleh duplikat".into(),
            ));
        }
        let item: Option<(i64, String, i64, i64, i64)> = tx
            .query_row(
                "SELECT product_id, sku, quantity, returned_quantity,
                        (SELECT stock FROM products WHERE products.id=transaction_items.product_id)
                 FROM transaction_items WHERE id=?1 AND transaction_id=?2",
                params![line.transaction_item_id, transaction_id],
                |row| {
                    Ok((
                        row.get(0)?,
                        row.get(1)?,
                        row.get(2)?,
                        row.get(3)?,
                        row.get(4)?,
                    ))
                },
            )
            .optional()?;
        let (product_id, sku, sold, returned, stock) = item.ok_or_else(|| {
            PosError::InvalidInput("Item nota tidak ditemukan atau bukan milik nota ini".into())
        })?;
        let remaining = sold - returned;
        if line.quantity > remaining {
            return Err(PosError::InvalidInput(format!(
                "Jumlah retur {sku} melebihi sisa terjual ({remaining})"
            )));
        }
        let net_line_total = net_line_values
            .get(&line.transaction_item_id)
            .copied()
            .ok_or_else(|| {
                PosError::InvalidInput("Item nota tidak memiliki nilai bersih".into())
            })?;
        let old_value = proportional_amount(net_line_total, sold, returned)?;
        let new_returned = returned
            .checked_add(line.quantity)
            .ok_or(PosError::MoneyOverflow)?;
        let new_value = proportional_amount(net_line_total, sold, new_returned)?;
        let line_return_amount = new_value
            .checked_sub(old_value)
            .ok_or(PosError::MoneyOverflow)?;
        amount = amount
            .checked_add(line_return_amount)
            .ok_or(PosError::MoneyOverflow)?;
        let stock_after = stock
            .checked_add(line.quantity)
            .ok_or(PosError::MoneyOverflow)?;
        tx.execute(
            "UPDATE products SET stock=?1 WHERE id=?2",
            params![stock_after, product_id],
        )?;
        tx.execute(
            "UPDATE transaction_items SET returned_quantity=?1 WHERE id=?2",
            params![new_returned, line.transaction_item_id],
        )?;
        items.push((
            line.transaction_item_id,
            product_id,
            line.quantity,
            line_return_amount,
            stock,
            stock_after,
        ));
    }
    let returned_at = Local::now().format("%Y-%m-%d %H:%M:%S").to_string();
    tx.execute(
        "INSERT INTO sales_returns (transaction_id, amount, note, created_at)
         VALUES (?1, ?2, ?3, ?4)",
        params![transaction_id, amount, note.trim(), returned_at],
    )?;
    let return_id = tx.last_insert_rowid();
    for (item_id, product_id, quantity, line_amount, before, after) in items {
        tx.execute(
            "INSERT INTO sales_return_items
                (return_id, transaction_item_id, quantity, amount)
             VALUES (?1, ?2, ?3, ?4)",
            params![return_id, item_id, quantity, line_amount],
        )?;
        movements::record(
            &tx,
            product_id,
            "return",
            quantity,
            before,
            after,
            &format!("Retur nota {invoice}: {}", note.trim()),
        )?;
    }
    if let Some(customer_id) = customer_id {
        let due: i64 = tx.query_row(
            "SELECT amount_due FROM \"transactions\" WHERE id=?1",
            [transaction_id],
            |row| row.get(0),
        )?;
        let debt_reduction = due.min(amount);
        if debt_reduction > 0 {
            tx.execute(
                "UPDATE \"transactions\" SET amount_due=amount_due-?1 WHERE id=?2",
                params![debt_reduction, transaction_id],
            )?;
            let changed = tx.execute(
                "UPDATE customers SET balance_due=balance_due-?1
                 WHERE id=?2 AND balance_due>=?1",
                params![debt_reduction, customer_id],
            )?;
            if changed == 0 {
                return Err(PosError::InvalidInput(
                    "Saldo pelanggan dan saldo nota tidak konsisten".into(),
                ));
            }
        }
    }
    tx.commit()?;
    Ok(ReturnReceipt {
        invoice: invoice.to_owned(),
        returned_at,
        amount,
    })
}

pub fn receipt_details(db: &Database, invoice: &str) -> Result<ReceiptDetails> {
    let header = db.conn.query_row(
        "SELECT id, created_at, subtotal, item_discount, transaction_discount, total,
                amount_tendered, change, amount_due
         FROM \"transactions\" WHERE invoice=?1",
        [invoice.trim()],
        |row| {
            Ok((
                row.get::<_, i64>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, i64>(2)?,
                row.get::<_, i64>(3)?,
                row.get::<_, i64>(4)?,
                row.get::<_, i64>(5)?,
                row.get::<_, i64>(6)?,
                row.get::<_, i64>(7)?,
                row.get::<_, i64>(8)?,
            ))
        },
    )?;
    let (id, created_at, subtotal, item_discount, transaction_discount, total, paid, change, due) =
        header;
    let mut statement = db.conn.prepare(
        "SELECT id, sku, name, quantity, returned_quantity, unit_price, line_total
         FROM transaction_items WHERE transaction_id=?1 ORDER BY id",
    )?;
    let items = statement
        .query_map([id], |row| {
            Ok(TransactionItem {
                id: row.get(0)?,
                sku: row.get(1)?,
                name: row.get(2)?,
                quantity: row.get(3)?,
                returned_quantity: row.get(4)?,
                unit_price: row.get(5)?,
                line_total: row.get(6)?,
            })
        })?
        .collect::<std::result::Result<Vec<_>, _>>()?;
    Ok(ReceiptDetails {
        invoice: invoice.trim().to_owned(),
        created_at,
        items,
        quote: SaleQuote {
            subtotal,
            item_discount,
            transaction_discount,
            total,
        },
        paid,
        change,
        amount_due: due,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        customers::{add_customer, list_customers, record_payment},
        inventory::add_product,
        models::{NewProduct, SaleLine, SaleOptions},
        pos::create_sale_with_options,
        reports::daily_report,
    };

    fn setup() -> (Database, i64) {
        let db = Database::in_memory().expect("in-memory database should initialize");
        let customer_id = add_customer(&db, "Pelanggan Uji", "0812", "").expect("customer");
        add_product(
            &db,
            &NewProduct {
                sku: "RET-1".into(),
                name: "Produk Retur".into(),
                category: "Tes".into(),
                buy_price: 300,
                sell_price: 1_000,
                stock: 5,
                min_stock: 0,
            },
        )
        .expect("product should be inserted");
        (db, customer_id)
    }

    #[test]
    fn partial_return_restores_stock_reduces_debt_and_adjusts_profit() {
        let (mut db, customer_id) = setup();
        let sale = create_sale_with_options(
            &mut db,
            &[SaleLine {
                sku: "RET-1".into(),
                quantity: 3,
                discount: 0,
            }],
            0,
            1_000,
            &SaleOptions {
                customer_id: Some(customer_id),
                payment_method: "partial".into(),
            },
        )
        .expect("partial sale should be recorded");
        assert_eq!(sale.amount_due, 2_000);
        let detail = receipt_details(&db, &sale.invoice).expect("receipt details");
        let returned = return_items(
            &mut db,
            &sale.invoice,
            &[ReturnLine {
                transaction_item_id: detail.items[0].id,
                quantity: 1,
            }],
            "Barang tidak sesuai",
        )
        .expect("return should succeed");
        assert_eq!(returned.amount, 1_000);
        assert_eq!(detail.items[0].quantity, 3);
        assert_eq!(
            crate::inventory::get_active_by_sku(&db, "RET-1")
                .expect("product query")
                .expect("product exists")
                .stock,
            3
        );
        let movements = crate::movements::stock_movements(&db, 10).expect("stock movements");
        assert_eq!(movements.len(), 3);
        assert_eq!(movements[0].movement_type, "return");
        assert_eq!(movements[0].delta_qty, 1);
        assert_eq!(movements[0].stock_before, 2);
        assert_eq!(movements[0].stock_after, 3);
        assert_eq!(
            list_customers(&db).expect("customers")[0].balance_due,
            1_000
        );

        record_payment(&mut db, customer_id, 1_000, "Pembayaran").expect("payment");
        assert_eq!(list_customers(&db).expect("customers")[0].balance_due, 0);
        let report = daily_report(&db, &sale.created_at[..10]).expect("daily report");
        assert_eq!(report.revenue, 2_000);
        assert_eq!(report.gross_profit, 1_400);
    }

    #[test]
    fn over_return_is_rejected_without_changing_stock_or_returned_quantity() {
        let (mut db, _) = setup();
        let sale = crate::pos::create_sale(
            &mut db,
            &[SaleLine {
                sku: "RET-1".into(),
                quantity: 1,
                discount: 0,
            }],
            0,
            1_000,
        )
        .expect("sale");
        let detail = receipt_details(&db, &sale.invoice).expect("details");
        let result = return_items(
            &mut db,
            &sale.invoice,
            &[ReturnLine {
                transaction_item_id: detail.items[0].id,
                quantity: 2,
            }],
            "",
        );
        assert!(result.is_err());
        assert_eq!(
            crate::inventory::get_active_by_sku(&db, "RET-1")
                .expect("product query")
                .expect("product exists")
                .stock,
            4
        );
        assert_eq!(
            receipt_details(&db, &sale.invoice).expect("details").items[0].returned_quantity,
            0
        );
    }

    #[test]
    fn full_return_allocates_transaction_discount_and_refunds_exact_net_total() {
        let (mut db, _) = setup();
        let sale = crate::pos::create_sale(
            &mut db,
            &[SaleLine {
                sku: "RET-1".into(),
                quantity: 2,
                discount: 0,
            }],
            300,
            2_000,
        )
        .expect("discounted sale");
        let details = receipt_details(&db, &sale.invoice).expect("details");
        let returned = return_items(
            &mut db,
            &sale.invoice,
            &[ReturnLine {
                transaction_item_id: details.items[0].id,
                quantity: 2,
            }],
            "",
        )
        .expect("full return");
        assert_eq!(returned.amount, sale.quote.total);
        let report = daily_report(&db, &sale.created_at[..10]).expect("report");
        assert_eq!(report.revenue, 0);
        assert_eq!(report.gross_profit, 0);
    }
}
