use chrono::Local;
use rusqlite::{OptionalExtension, TransactionBehavior, params};

use crate::{PosError, Result, db::Database, models::Customer};

pub fn add_customer(db: &Database, name: &str, phone: &str, notes: &str) -> Result<i64> {
    let name = name.trim();
    if name.is_empty() {
        return Err(PosError::InvalidInput("Nama pelanggan wajib diisi".into()));
    }
    db.conn.execute(
        "INSERT INTO customers (name, phone, notes) VALUES (?1, ?2, ?3)",
        params![name, phone.trim(), notes.trim()],
    )?;
    Ok(db.conn.last_insert_rowid())
}

pub fn list_customers(db: &Database) -> Result<Vec<Customer>> {
    let mut statement = db
        .conn
        .prepare("SELECT id, name, phone, notes, balance_due FROM customers ORDER BY name, id")?;
    let rows = statement.query_map([], |row| {
        Ok(Customer {
            id: row.get(0)?,
            name: row.get(1)?,
            phone: row.get(2)?,
            notes: row.get(3)?,
            balance_due: row.get(4)?,
        })
    })?;
    Ok(rows.collect::<std::result::Result<Vec<_>, _>>()?)
}

pub fn record_payment(db: &mut Database, customer_id: i64, amount: i64, note: &str) -> Result<()> {
    if amount <= 0 {
        return Err(PosError::InvalidInput(
            "Pembayaran kasbon harus lebih dari nol".into(),
        ));
    }
    let tx = db
        .conn
        .transaction_with_behavior(TransactionBehavior::Immediate)?;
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
    if amount > balance {
        return Err(PosError::InvalidInput(format!(
            "Pembayaran melebihi saldo kasbon {}",
            balance
        )));
    }

    let mut statement = tx.prepare(
        "SELECT id, amount_due FROM \"transactions\"
         WHERE customer_id=?1 AND amount_due > 0 ORDER BY created_at, id",
    )?;
    let outstanding = statement
        .query_map([customer_id], |row| {
            Ok((row.get::<_, i64>(0)?, row.get::<_, i64>(1)?))
        })?
        .collect::<std::result::Result<Vec<_>, _>>()?;
    drop(statement);
    let mut remaining = amount;
    for (transaction_id, due) in outstanding {
        if remaining == 0 {
            break;
        }
        let applied = remaining.min(due);
        tx.execute(
            "UPDATE \"transactions\" SET amount_due=amount_due-?1 WHERE id=?2",
            params![applied, transaction_id],
        )?;
        remaining -= applied;
    }
    if remaining != 0 {
        return Err(PosError::InvalidInput(
            "Saldo pelanggan dan saldo nota tidak konsisten".into(),
        ));
    }
    tx.execute(
        "UPDATE customers SET balance_due=balance_due-?1 WHERE id=?2",
        params![amount, customer_id],
    )?;
    tx.execute(
        "INSERT INTO customer_payments (customer_id, amount, note, created_at)
         VALUES (?1, ?2, ?3, ?4)",
        params![
            customer_id,
            amount,
            note.trim(),
            Local::now().format("%Y-%m-%d %H:%M:%S").to_string()
        ],
    )?;
    tx.commit()?;
    Ok(())
}
