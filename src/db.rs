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
            CREATE TABLE IF NOT EXISTS stock_movements (
                id           INTEGER PRIMARY KEY,
                product_id   INTEGER NOT NULL REFERENCES products(id),
                movement_type TEXT NOT NULL CHECK (
                    movement_type IN ('sale', 'restock', 'return', 'adjustment', 'damaged')
                ),
                delta_qty    INTEGER NOT NULL CHECK (delta_qty != 0),
                stock_before INTEGER NOT NULL CHECK (stock_before >= 0),
                stock_after  INTEGER NOT NULL CHECK (stock_after >= 0),
                note         TEXT NOT NULL DEFAULT '',
                created_at   TEXT NOT NULL
            );
            CREATE INDEX IF NOT EXISTS idx_stock_movements_created
                ON stock_movements(created_at);
            CREATE TABLE IF NOT EXISTS customers (
                id          INTEGER PRIMARY KEY,
                name        TEXT NOT NULL,
                phone       TEXT NOT NULL DEFAULT '',
                notes       TEXT NOT NULL DEFAULT '',
                balance_due INTEGER NOT NULL DEFAULT 0 CHECK (balance_due >= 0)
            );
            CREATE INDEX IF NOT EXISTS idx_customers_name ON customers(name);
            CREATE TABLE IF NOT EXISTS \"transactions\" (
                id                    INTEGER PRIMARY KEY,
                invoice               TEXT NOT NULL UNIQUE,
                created_at            TEXT NOT NULL,
                subtotal              INTEGER NOT NULL CHECK (subtotal >= 0),
                item_discount         INTEGER NOT NULL CHECK (item_discount >= 0),
                transaction_discount INTEGER NOT NULL CHECK (transaction_discount >= 0),
                total                 INTEGER NOT NULL CHECK (total >= 0),
                paid                  INTEGER NOT NULL CHECK (paid >= total),
                change                INTEGER NOT NULL CHECK (change = paid - total),
                customer_id           INTEGER REFERENCES customers(id),
                amount_tendered       INTEGER NOT NULL DEFAULT 0 CHECK (amount_tendered >= 0),
                amount_due            INTEGER NOT NULL DEFAULT 0 CHECK (amount_due >= 0),
                payment_method        TEXT NOT NULL DEFAULT 'cash'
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
                returned_quantity INTEGER NOT NULL DEFAULT 0 CHECK (
                    returned_quantity >= 0 AND returned_quantity <= quantity
                ),
                discount       INTEGER NOT NULL CHECK (discount >= 0),
                line_total     INTEGER NOT NULL CHECK (line_total >= 0)
            );
            CREATE INDEX IF NOT EXISTS idx_transaction_items_transaction
                ON transaction_items(transaction_id);
            CREATE TABLE IF NOT EXISTS customer_payments (
                id          INTEGER PRIMARY KEY,
                customer_id INTEGER NOT NULL REFERENCES customers(id),
                amount      INTEGER NOT NULL CHECK (amount > 0),
                note        TEXT NOT NULL DEFAULT '',
                created_at  TEXT NOT NULL
            );
            CREATE INDEX IF NOT EXISTS idx_customer_payments_customer
                ON customer_payments(customer_id, created_at);
            CREATE TABLE IF NOT EXISTS sales_returns (
                id             INTEGER PRIMARY KEY,
                transaction_id INTEGER NOT NULL REFERENCES \"transactions\"(id),
                amount         INTEGER NOT NULL CHECK (amount >= 0),
                note           TEXT NOT NULL DEFAULT '',
                created_at     TEXT NOT NULL
            );
            CREATE INDEX IF NOT EXISTS idx_sales_returns_transaction
                ON sales_returns(transaction_id);
            CREATE TABLE IF NOT EXISTS sales_return_items (
                id                  INTEGER PRIMARY KEY,
                return_id           INTEGER NOT NULL REFERENCES sales_returns(id),
                transaction_item_id INTEGER NOT NULL REFERENCES transaction_items(id),
                quantity            INTEGER NOT NULL CHECK (quantity > 0),
                amount              INTEGER NOT NULL CHECK (amount >= 0)
            );
            CREATE TABLE IF NOT EXISTS app_settings (
                key   TEXT PRIMARY KEY,
                value TEXT NOT NULL
            );",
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
        let has_returned_quantity = {
            let mut statement = conn.prepare("PRAGMA table_info(transaction_items)")?;
            let columns = statement.query_map([], |row| row.get::<_, String>(1))?;
            columns
                .collect::<std::result::Result<Vec<_>, _>>()?
                .iter()
                .any(|column| column == "returned_quantity")
        };
        if !has_returned_quantity {
            conn.execute(
                "ALTER TABLE transaction_items
                 ADD COLUMN returned_quantity INTEGER NOT NULL DEFAULT 0",
                [],
            )?;
        }
        let transaction_columns = {
            let mut statement = conn.prepare("PRAGMA table_info(\"transactions\")")?;
            let columns = statement.query_map([], |row| row.get::<_, String>(1))?;
            columns.collect::<std::result::Result<Vec<_>, _>>()?
        };
        if !transaction_columns
            .iter()
            .any(|column| column == "customer_id")
        {
            conn.execute(
                "ALTER TABLE \"transactions\" ADD COLUMN customer_id INTEGER REFERENCES customers(id)",
                [],
            )?;
        }
        if !transaction_columns
            .iter()
            .any(|column| column == "amount_tendered")
        {
            conn.execute(
                "ALTER TABLE \"transactions\"
                 ADD COLUMN amount_tendered INTEGER NOT NULL DEFAULT 0",
                [],
            )?;
            conn.execute(
                "UPDATE \"transactions\" SET amount_tendered=paid-change",
                [],
            )?;
        }
        if !transaction_columns
            .iter()
            .any(|column| column == "amount_due")
        {
            conn.execute(
                "ALTER TABLE \"transactions\" ADD COLUMN amount_due INTEGER NOT NULL DEFAULT 0",
                [],
            )?;
        }
        if !transaction_columns
            .iter()
            .any(|column| column == "payment_method")
        {
            conn.execute(
                "ALTER TABLE \"transactions\"
                 ADD COLUMN payment_method TEXT NOT NULL DEFAULT 'cash'",
                [],
            )?;
        }
        conn.execute(
            "CREATE INDEX IF NOT EXISTS idx_transactions_customer_due
             ON \"transactions\"(customer_id, amount_due, created_at)",
            [],
        )?;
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
        let tendered: i64 = db
            .conn
            .query_row(
                "SELECT amount_tendered FROM \"transactions\" WHERE id=1",
                [],
                |row| row.get(0),
            )
            .expect("legacy tender should be migrated");
        assert_eq!(tendered, 1_000);
    }
}
