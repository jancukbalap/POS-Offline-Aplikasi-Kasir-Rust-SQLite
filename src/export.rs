use std::{fs, path::Path};

use crate::{Database, Result, inventory};

fn csv_field(value: &str) -> String {
    format!("\"{}\"", value.replace('"', "\"\""))
}

pub fn transactions_csv(db: &Database, date: Option<&str>) -> Result<String> {
    let mut output = String::from(
        "invoice,created_at,subtotal,item_discount,transaction_discount,total,paid,change,amount_due,payment_method,returned_total,net_total\n",
    );
    let mut statement = if date.is_some() {
        db.conn.prepare(
            "SELECT invoice, created_at, subtotal, item_discount, transaction_discount,
                    total, amount_tendered, change, amount_due, payment_method,
                    COALESCE((SELECT SUM(sr.amount) FROM sales_returns sr
                              WHERE sr.transaction_id=\"transactions\".id), 0),
                    total-COALESCE((SELECT SUM(sr.amount) FROM sales_returns sr
                                   WHERE sr.transaction_id=\"transactions\".id), 0)
             FROM \"transactions\" WHERE substr(created_at,1,10)=?1 ORDER BY created_at, id",
        )?
    } else {
        db.conn.prepare(
            "SELECT invoice, created_at, subtotal, item_discount, transaction_discount,
                    total, amount_tendered, change, amount_due, payment_method,
                    COALESCE((SELECT SUM(sr.amount) FROM sales_returns sr
                              WHERE sr.transaction_id=\"transactions\".id), 0),
                    total-COALESCE((SELECT SUM(sr.amount) FROM sales_returns sr
                                   WHERE sr.transaction_id=\"transactions\".id), 0)
             FROM \"transactions\" ORDER BY created_at, id",
        )?
    };
    let mut rows = match date {
        Some(date) => statement.query([date])?,
        None => statement.query([])?,
    };
    while let Some(row) = rows.next()? {
        let invoice: String = row.get(0)?;
        let created_at: String = row.get(1)?;
        let values = [
            row.get::<_, i64>(2)?.to_string(),
            row.get::<_, i64>(3)?.to_string(),
            row.get::<_, i64>(4)?.to_string(),
            row.get::<_, i64>(5)?.to_string(),
            row.get::<_, i64>(6)?.to_string(),
            row.get::<_, i64>(7)?.to_string(),
            row.get::<_, i64>(8)?.to_string(),
        ];
        let payment_method: String = row.get(9)?;
        let returned_total: i64 = row.get(10)?;
        let net_total: i64 = row.get(11)?;
        output.push_str(&format!(
            "{},{},{},{},{},{}\n",
            csv_field(&invoice),
            csv_field(&created_at),
            values.join(","),
            csv_field(&payment_method),
            returned_total,
            net_total
        ));
    }
    Ok(output)
}

pub fn stock_csv(db: &Database) -> Result<String> {
    let products = inventory::search_products(db, "")?;
    let mut output = String::from("sku,name,category,buy_price,sell_price,stock,min_stock\n");
    for product in products {
        output.push_str(&format!(
            "{},{},{},{},{},{},{}\n",
            csv_field(&product.sku),
            csv_field(&product.name),
            csv_field(&product.category),
            product.buy_price,
            product.sell_price,
            product.stock,
            product.min_stock
        ));
    }
    Ok(output)
}

pub fn save_csv(path: impl AsRef<Path>, content: &str) -> Result<()> {
    fs::write(path, content)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{inventory::add_product, models::NewProduct};

    #[test]
    fn stock_export_quotes_text_and_escapes_quotes() {
        let mut db = Database::in_memory().expect("database should initialize");
        add_product(
            &db,
            &NewProduct {
                sku: "CSV-1".into(),
                name: "Kopi \"Premium\"".into(),
                category: "Minuman, panas".into(),
                buy_price: 2_000,
                sell_price: 3_000,
                stock: 4,
                min_stock: 1,
            },
        )
        .expect("product should be inserted");
        let csv = stock_csv(&db).expect("stock export should work");
        assert!(csv.contains("\"Kopi \"\"Premium\"\"\""));
        assert!(csv.contains("\"Minuman, panas\""));
        assert!(csv.contains("2000,3000,4,1"));
        crate::pos::create_sale(
            &mut db,
            &[crate::models::SaleLine {
                sku: "CSV-1".into(),
                quantity: 1,
                discount: 0,
            }],
            0,
            3_000,
        )
        .expect("sale should be created");
        let transactions = transactions_csv(&db, None).expect("transaction export should work");
        assert!(transactions.contains("net_total"));
        assert!(transactions.contains("INV-"));
    }
}
