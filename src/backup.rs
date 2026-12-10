use std::{
    fs,
    path::{Path, PathBuf},
    time::Duration,
};

use chrono::Local;
use rusqlite::{Connection, OpenFlags, backup::Backup};

use crate::{Database, PosError, Result};

pub fn backup_database(db: &Database, destination: impl AsRef<Path>) -> Result<PathBuf> {
    let directory = destination.as_ref();
    fs::create_dir_all(directory)?;
    let filename = format!(
        "pos-backup-{}.sqlite3",
        Local::now().format("%Y%m%d-%H%M%S-%f")
    );
    let path = directory.join(filename);
    let mut backup_connection = Connection::open(&path)?;
    let backup = Backup::new(&db.conn, &mut backup_connection)?;
    backup.run_to_completion(100, Duration::from_millis(100), None)?;
    drop(backup);
    backup_connection.pragma_update(None, "journal_mode", "DELETE")?;
    Ok(path)
}

pub fn restore_database(
    db: &mut Database,
    source_path: impl AsRef<Path>,
    active_path: impl AsRef<Path>,
) -> Result<()> {
    let source_path = source_path.as_ref();
    let source = Connection::open_with_flags(source_path, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
    let integrity: String = source.query_row("PRAGMA integrity_check", [], |row| row.get(0))?;
    if integrity != "ok" {
        return Err(PosError::InvalidInput(format!(
            "Backup gagal pemeriksaan integritas: {integrity}"
        )));
    }

    let source_canonical = source_path.canonicalize()?;
    let active_canonical = active_path.as_ref().canonicalize()?;
    if source_canonical == active_canonical {
        return Err(PosError::InvalidInput(
            "File backup tidak boleh sama dengan database aktif".into(),
        ));
    }

    for (table, required_columns) in [
        ("products", &["sku", "stock"][..]),
        (
            "transactions",
            &[
                "customer_id",
                "amount_tendered",
                "amount_due",
                "payment_method",
            ][..],
        ),
        ("transaction_items", &["buy_price", "returned_quantity"][..]),
        (
            "stock_movements",
            &["movement_type", "delta_qty", "stock_before", "stock_after"][..],
        ),
        ("customers", &["name", "balance_due"][..]),
        ("customer_payments", &["customer_id", "amount"][..]),
        ("sales_returns", &["transaction_id", "amount"][..]),
        (
            "sales_return_items",
            &["transaction_item_id", "quantity"][..],
        ),
        ("app_settings", &["key", "value"][..]),
    ] {
        let mut statement = source.prepare(&format!("PRAGMA table_info(\"{table}\")"))?;
        let columns = statement
            .query_map([], |row| row.get::<_, String>(1))?
            .collect::<std::result::Result<Vec<_>, _>>()?;
        for required_column in required_columns {
            if !columns.iter().any(|column| column == required_column) {
                return Err(PosError::InvalidInput(format!(
                    "Backup tidak kompatibel: kolom {table}.{required_column} tidak tersedia"
                )));
            }
        }
    }

    let backup = Backup::new(&source, &mut db.conn)?;
    backup.run_to_completion(100, Duration::from_millis(100), None)?;
    drop(backup);
    db.conn.pragma_update(None, "foreign_keys", "ON")?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        inventory::{add_product, search_products},
        models::NewProduct,
    };

    #[test]
    fn restore_replaces_database_from_validated_backup() {
        let suffix = format!(
            "{}-{}",
            std::process::id(),
            chrono::Local::now().timestamp_nanos_opt().unwrap_or(0)
        );
        let root = std::env::temp_dir().join(format!("pos-restore-test-{suffix}"));
        let active_path = root.join("active.sqlite3");
        let backup_folder = root.join("backups");
        std::fs::create_dir_all(&root).expect("test directory should be created");
        let mut db = Database::open(&active_path).expect("database should open");
        let make_product = |sku: &str| NewProduct {
            sku: sku.into(),
            name: format!("Produk {sku}"),
            category: "Tes".into(),
            buy_price: 10,
            sell_price: 20,
            stock: 2,
            min_stock: 0,
        };
        add_product(&db, &make_product("BACKUP-1")).expect("initial product");
        let backup_path = backup_database(&db, &backup_folder).expect("backup should be created");
        add_product(&db, &make_product("AFTER-1")).expect("later product");

        restore_database(&mut db, &backup_path, &active_path).expect("restore should work");
        let products = search_products(&db, "").expect("products should load");
        assert!(products.iter().any(|product| product.sku == "BACKUP-1"));
        assert!(!products.iter().any(|product| product.sku == "AFTER-1"));
        drop(db);
        std::fs::remove_file(&active_path).expect("active database should be removed");
        std::fs::remove_file(&backup_path).expect("backup should be removed");
        for suffix in ["-wal", "-shm"] {
            let sidecar = PathBuf::from(format!("{}{suffix}", backup_path.display()));
            if sidecar.exists() {
                std::fs::remove_file(sidecar).expect("SQLite sidecar should be removed");
            }
        }
        std::fs::remove_dir(&backup_folder).expect("backup folder should be removed");
        std::fs::remove_dir(&root).expect("test directory should be removed");
    }
}
