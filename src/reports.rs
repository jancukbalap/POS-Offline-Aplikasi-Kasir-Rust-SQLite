use std::collections::HashMap;

use chrono::{Duration, NaiveDate};
use rusqlite::params;

use crate::{
    Result,
    db::Database,
    inventory,
    models::{DailyReport, DailyRevenue, TransactionSummary},
};

pub fn transactions_for_date(db: &Database, date: &str) -> Result<Vec<TransactionSummary>> {
    let mut statement = db.conn.prepare(
        "SELECT invoice, created_at,
                total-COALESCE((SELECT SUM(sr.amount) FROM sales_returns sr
                                WHERE sr.transaction_id=\"transactions\".id), 0),
                amount_tendered, change
         FROM \"transactions\" WHERE substr(created_at, 1, 10)=?1
         ORDER BY created_at, id",
    )?;
    let rows = statement.query_map([date], |row| {
        Ok(TransactionSummary {
            invoice: row.get(0)?,
            created_at: row.get(1)?,
            total: row.get(2)?,
            paid: row.get(3)?,
            change: row.get(4)?,
        })
    })?;
    Ok(rows.collect::<std::result::Result<Vec<_>, _>>()?)
}

pub fn daily_report(db: &Database, date: &str) -> Result<DailyReport> {
    let (transaction_count, sale_revenue): (i64, i64) = db.conn.query_row(
        "SELECT COUNT(*), COALESCE(SUM(total), 0)
         FROM \"transactions\" WHERE substr(created_at, 1, 10)=?1",
        params![date],
        |row| Ok((row.get(0)?, row.get(1)?)),
    )?;
    let return_revenue: i64 = db.conn.query_row(
        "SELECT COALESCE(SUM(amount), 0) FROM sales_returns
         WHERE substr(created_at, 1, 10)=?1",
        params![date],
        |row| row.get(0),
    )?;
    let revenue = sale_revenue - return_revenue;
    let sale_cost: i64 = db.conn.query_row(
        "SELECT COALESCE(SUM(ti.buy_price * ti.quantity), 0)
         FROM transaction_items ti
         JOIN \"transactions\" tx ON tx.id=ti.transaction_id
         WHERE substr(tx.created_at, 1, 10)=?1",
        params![date],
        |row| row.get(0),
    )?;
    let returned_cost: i64 = db.conn.query_row(
        "SELECT COALESCE(SUM(ti.buy_price * sri.quantity), 0)
         FROM sales_return_items sri
         JOIN sales_returns sr ON sr.id=sri.return_id
         JOIN transaction_items ti ON ti.id=sri.transaction_item_id
         WHERE substr(sr.created_at, 1, 10)=?1",
        params![date],
        |row| row.get(0),
    )?;
    let gross_profit = sale_revenue - sale_cost - return_revenue + returned_cost;
    Ok(DailyReport {
        date: date.to_owned(),
        transaction_count,
        revenue,
        gross_profit,
        low_stock_products: inventory::low_stock_products(&db.conn)?,
    })
}

pub fn daily_revenue_history(
    db: &Database,
    end_date: &str,
    days: usize,
) -> Result<Vec<DailyRevenue>> {
    if days == 0 {
        return Err(crate::PosError::InvalidInput(
            "Rentang grafik harus minimal satu hari".into(),
        ));
    }
    let end = NaiveDate::parse_from_str(end_date, "%Y-%m-%d")
        .map_err(|_| crate::PosError::InvalidInput("Tanggal harus berformat YYYY-MM-DD".into()))?;
    let span = i64::try_from(days - 1)
        .map_err(|_| crate::PosError::InvalidInput("Rentang tanggal terlalu besar".into()))?;
    let start = end
        .checked_sub_signed(Duration::days(span))
        .ok_or_else(|| crate::PosError::InvalidInput("Rentang tanggal di luar batas".into()))?;
    let after_end = end
        .checked_add_signed(Duration::days(1))
        .ok_or_else(|| crate::PosError::InvalidInput("Tanggal di luar batas".into()))?;

    let start_text = start.format("%Y-%m-%d").to_string();
    let after_end_text = after_end.format("%Y-%m-%d").to_string();
    let mut statement = db.conn.prepare(
        "SELECT substr(created_at, 1, 10), COALESCE(SUM(total), 0)
         FROM \"transactions\"
         WHERE created_at >= ?1 AND created_at < ?2
         GROUP BY substr(created_at, 1, 10)",
    )?;
    let rows = statement.query_map(params![start_text, after_end_text], |row| {
        Ok((row.get::<_, String>(0)?, row.get::<_, i64>(1)?))
    })?;
    let mut totals = rows.collect::<std::result::Result<HashMap<_, _>, _>>()?;
    let mut return_statement = db.conn.prepare(
        "SELECT substr(created_at, 1, 10), COALESCE(SUM(amount), 0)
         FROM sales_returns
         WHERE created_at >= ?1 AND created_at < ?2
         GROUP BY substr(created_at, 1, 10)",
    )?;
    let returns = return_statement.query_map(params![start_text, after_end_text], |row| {
        Ok((row.get::<_, String>(0)?, row.get::<_, i64>(1)?))
    })?;
    for row in returns {
        let (date, amount) = row?;
        let day_total = totals.entry(date).or_insert(0);
        *day_total -= amount;
    }

    (0..days)
        .map(|offset| {
            let offset = i64::try_from(offset).map_err(|_| {
                crate::PosError::InvalidInput("Rentang tanggal terlalu besar".into())
            })?;
            let date = start
                .checked_add_signed(Duration::days(offset))
                .ok_or_else(|| {
                    crate::PosError::InvalidInput("Rentang tanggal di luar batas".into())
                })?;
            let date = date.format("%Y-%m-%d").to_string();
            Ok(DailyRevenue {
                revenue: totals.get(&date).copied().unwrap_or(0),
                date,
            })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        inventory::add_product,
        models::{NewProduct, SaleLine},
        pos::create_sale,
    };

    #[test]
    fn gross_profit_accounts_for_both_item_and_transaction_discounts() {
        let mut db = Database::in_memory().expect("database should initialize");
        add_product(
            &db,
            &NewProduct {
                sku: "MARGIN-1".into(),
                name: "Produk Margin".into(),
                category: "Tes".into(),
                buy_price: 500,
                sell_price: 1_000,
                stock: 5,
                min_stock: 1,
            },
        )
        .expect("product should be inserted");
        let receipt = create_sale(
            &mut db,
            &[SaleLine {
                sku: "MARGIN-1".into(),
                quantity: 2,
                discount: 100,
            }],
            100,
            2_000,
        )
        .expect("sale should succeed");

        let report = daily_report(&db, &receipt.created_at[..10]).expect("report should load");
        assert_eq!(report.revenue, 1_800);
        assert_eq!(report.gross_profit, 800);
        let history = daily_revenue_history(&db, &receipt.created_at[..10], 7)
            .expect("revenue chart data should load");
        assert_eq!(history.last().map(|day| day.revenue), Some(1_800));
    }

    #[test]
    fn revenue_history_includes_zero_days_in_chronological_order() {
        let db = Database::in_memory().expect("database should initialize");
        let history = daily_revenue_history(&db, "2026-12-07", 7).expect("history should load");
        assert_eq!(history.len(), 7);
        assert_eq!(history[0].date, "2026-12-01");
        assert_eq!(history[6].date, "2026-12-07");
        assert!(history.iter().all(|day| day.revenue == 0));
    }
}
