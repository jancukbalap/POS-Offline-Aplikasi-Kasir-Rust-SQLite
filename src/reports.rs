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
        "SELECT invoice, created_at, total, paid, change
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
    let (transaction_count, revenue): (i64, i64) = db.conn.query_row(
        "SELECT COUNT(*), COALESCE(SUM(total), 0)
         FROM \"transactions\" WHERE substr(created_at, 1, 10)=?1",
        params![date],
        |row| Ok((row.get(0)?, row.get(1)?)),
    )?;
    let gross_profit = db.conn.query_row(
        "SELECT COALESCE(SUM(tx.total), 0) - COALESCE(SUM(costs.amount), 0)
         FROM \"transactions\" AS tx
         LEFT JOIN (
             SELECT transaction_id, SUM(buy_price * quantity) AS amount
             FROM transaction_items GROUP BY transaction_id
         ) AS costs ON costs.transaction_id=tx.id
         WHERE substr(tx.created_at, 1, 10)=?1",
        params![date],
        |row| row.get(0),
    )?;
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
    let totals = rows.collect::<std::result::Result<HashMap<_, _>, _>>()?;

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
