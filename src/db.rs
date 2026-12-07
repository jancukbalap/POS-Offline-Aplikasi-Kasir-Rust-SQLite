use std::path::Path;

use rusqlite::{Connection, OpenFlags};

use crate::Result;

pub struct Database {
    pub(crate) conn: Connection,
}

impl Database {
    pub fn open(path: impl AsRef<Path>) -> Result<Self> {
        let conn = Connection::open_with_flags(
            path,
            OpenFlags::SQLITE_OPEN_READ_WRITE
                | OpenFlags::SQLITE_OPEN_CREATE
                | OpenFlags::SQLITE_OPEN_NO_MUTEX,
        )?;
        Self::from_connection(conn)
    }

    pub fn in_memory() -> Result<Self> {
        Self::from_connection(Connection::open_in_memory()?)
    }

    fn from_connection(conn: Connection) -> Result<Self> {
        conn.pragma_update(None, "foreign_keys", "ON")?;
        conn.pragma_update(None, "journal_mode", "WAL")?;
        conn.execute_batch(
            "CREATE TABLE IF NOT EXISTS products (
                id          INTEGER PRIMARY KEY,
                sku         TEXT NOT NULL UNIQUE,
                name        TEXT NOT NULL,
                category    TEXT NOT NULL DEFAULT '',
                buy_price   INTEGER NOT NULL CHECK (buy_price >= 0),
                sell_price  INTEGER NOT NULL CHECK (sell_price >= 0),
                stock       INTEGER NOT NULL CHECK (stock >= 0),
                min_stock   INTEGER NOT NULL DEFAULT 0 CHECK (min_stock >= 0),
                active      INTEGER NOT NULL DEFAULT 1 CHECK (active IN (0, 1))
            );
            CREATE INDEX IF NOT EXISTS idx_products_name ON products(name);
            CREATE TABLE IF NOT EXISTS \"transactions\" (
                id                    INTEGER PRIMARY KEY,
                invoice               TEXT NOT NULL UNIQUE,
                created_at            TEXT NOT NULL,
                subtotal              INTEGER NOT NULL CHECK (subtotal >= 0),
                item_discount         INTEGER NOT NULL CHECK (item_discount >= 0),
                transaction_discount INTEGER NOT NULL CHECK (transaction_discount >= 0),
                total                 INTEGER NOT NULL CHECK (total >= 0),
                paid                  INTEGER NOT NULL CHECK (paid >= total),
                change                INTEGER NOT NULL CHECK (change = paid - total)
            );
            CREATE INDEX IF NOT EXISTS idx_transactions_created_at
                ON \"transactions\"(created_at);
            CREATE TABLE IF NOT EXISTS transaction_items (
                id             INTEGER PRIMARY KEY,
                transaction_id INTEGER NOT NULL REFERENCES \"transactions\"(id),
                product_id     INTEGER NOT NULL REFERENCES products(id),
                sku            TEXT NOT NULL,
                name           TEXT NOT NULL,
                unit_price     INTEGER NOT NULL CHECK (unit_price >= 0),
                buy_price      INTEGER NOT NULL DEFAULT 0 CHECK (buy_price >= 0),
                quantity       INTEGER NOT NULL CHECK (quantity > 0),
                discount       INTEGER NOT NULL CHECK (discount >= 0),
                line_total     INTEGER NOT NULL CHECK (line_total >= 0)
            );
            CREATE INDEX IF NOT EXISTS idx_transaction_items_transaction
                ON transaction_items(transaction_id);",
        )?;
        let has_buy_price = {
            let mut statement = conn.prepare("PRAGMA table_info(transaction_items)")?;
            let columns = statement.query_map([], |row| row.get::<_, String>(1))?;
            columns
                .collect::<std::result::Result<Vec<_>, _>>()?
                .iter()
                .any(|column| column == "buy_price")
        };
        if !has_buy_price {
            conn.execute(
                "ALTER TABLE transaction_items
                 ADD COLUMN buy_price INTEGER NOT NULL DEFAULT 0 CHECK (buy_price >= 0)",
                [],
            )?;
            conn.execute(
                "UPDATE transaction_items
                 SET buy_price=COALESCE(
                     (SELECT buy_price FROM products WHERE products.id=transaction_items.product_id),
                     0
                 )",
                [],
            )?;
        }
        Ok(Self { conn })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn migration_adds_cost_snapshot_to_existing_sales() {
        let conn = Connection::open_in_memory().expect("SQLite should open");
        conn.execute_batch(
                "CREATE TABLE products (
                    id INTEGER PRIMARY KEY,
                    sku TEXT NOT NULL UNIQUE,
                    name TEXT NOT NULL,
                    category TEXT NOT NULL DEFAULT '',
                    buy_price INTEGER NOT NULL,
                    sell_price INTEGER NOT NULL,
                    stock INTEGER NOT NULL,
                    min_stock INTEGER NOT NULL DEFAULT 0,
                    active INTEGER NOT NULL DEFAULT 1
                );
                INSERT INTO products (id, sku, name, buy_price, sell_price, stock)
                VALUES (1, 'OLD-1', 'Produk Lama', 700, 1000, 3);
                CREATE TABLE \"transactions\" (
                    id INTEGER PRIMARY KEY,
                    invoice TEXT NOT NULL UNIQUE,
                    created_at TEXT NOT NULL,
                    subtotal INTEGER NOT NULL,
                    item_discount INTEGER NOT NULL,
                    transaction_discount INTEGER NOT NULL,
                    total INTEGER NOT NULL,
                    paid INTEGER NOT NULL,
                    change INTEGER NOT NULL
                );
                INSERT INTO \"transactions\" VALUES (1, 'OLD-INV', '2026-01-01 10:00:00', 1000, 0, 0, 1000, 1000, 0);
                CREATE TABLE transaction_items (
                    id INTEGER PRIMARY KEY,
                    transaction_id INTEGER NOT NULL,
                    product_id INTEGER NOT NULL,
                    sku TEXT NOT NULL,
                    name TEXT NOT NULL,
                    unit_price INTEGER NOT NULL,
                    quantity INTEGER NOT NULL,
                    discount INTEGER NOT NULL,
                    line_total INTEGER NOT NULL
                );
                INSERT INTO transaction_items VALUES (1, 1, 1, 'OLD-1', 'Produk Lama', 1000, 1, 0, 1000);",
            )
            .expect("legacy schema should be created");

        let db = Database::from_connection(conn).expect("migration should succeed");
        let cost: i64 = db
            .conn
            .query_row(
                "SELECT buy_price FROM transaction_items WHERE id=1",
                [],
                |row| row.get(0),
            )
            .expect("migrated cost should exist");
        assert_eq!(cost, 700);
    }
}
