use chrono::Local;
use rusqlite::{Connection, params};

use crate::{Result, db::Database, models::StockMovement};

pub(crate) fn record(
    conn: &Connection,
    product_id: i64,
    movement_type: &str,
    delta_qty: i64,
    stock_before: i64,
    stock_after: i64,
    note: &str,
) -> Result<()> {
    if !matches!(
        movement_type,
        "sale" | "restock" | "return" | "adjustment" | "damaged"
    ) {
        return Err(crate::PosError::InvalidInput(
            "Jenis mutasi stok tidak dikenal".into(),
        ));
    }
    if delta_qty == 0 || stock_after.checked_sub(stock_before) != Some(delta_qty) {
        return Err(crate::PosError::InvalidInput(
            "Selisih mutasi tidak sesuai dengan stok sebelum/sesudah".into(),
        ));
    }
    conn.execute(
        "INSERT INTO stock_movements
            (product_id, movement_type, delta_qty, stock_before, stock_after, note, created_at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
        params![
            product_id,
            movement_type,
            delta_qty,
            stock_before,
            stock_after,
            note,
            Local::now().format("%Y-%m-%d %H:%M:%S").to_string()
        ],
    )?;
    Ok(())
}

pub fn stock_movements(db: &Database, limit: usize) -> Result<Vec<StockMovement>> {
    let limit = i64::try_from(limit)
        .map_err(|_| crate::PosError::InvalidInput("Batas riwayat terlalu besar".into()))?;
    let mut statement = db.conn.prepare(
        "SELECT m.id, p.sku, p.name, m.movement_type, m.delta_qty,
                m.stock_before, m.stock_after, m.note, m.created_at
         FROM stock_movements m
         JOIN products p ON p.id=m.product_id
         ORDER BY m.id DESC LIMIT ?1",
    )?;
    let rows = statement.query_map([limit], |row| {
        Ok(StockMovement {
            id: row.get(0)?,
            sku: row.get(1)?,
            product_name: row.get(2)?,
            movement_type: row.get(3)?,
            delta_qty: row.get(4)?,
            stock_before: row.get(5)?,
            stock_after: row.get(6)?,
            note: row.get(7)?,
            created_at: row.get(8)?,
        })
    })?;
    Ok(rows.collect::<std::result::Result<Vec<_>, _>>()?)
}
