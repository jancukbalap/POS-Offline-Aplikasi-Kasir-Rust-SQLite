use rusqlite::{Connection, OptionalExtension, TransactionBehavior, params};

use crate::{
    PosError, Result,
    db::Database,
    models::{NewProduct, Product},
};

fn validate_product(product: &NewProduct) -> Result<()> {
    if product.sku.trim().is_empty() || product.name.trim().is_empty() {
        return Err(PosError::InvalidInput(
            "SKU dan nama produk wajib diisi".into(),
        ));
    }
    if product.buy_price < 0 || product.sell_price < 0 || product.stock < 0 || product.min_stock < 0
    {
        return Err(PosError::InvalidInput(
            "Harga dan stok tidak boleh bernilai negatif".into(),
        ));
    }
    Ok(())
}

fn row_to_product(row: &rusqlite::Row<'_>) -> rusqlite::Result<Product> {
    Ok(Product {
        id: row.get(0)?,
        sku: row.get(1)?,
        name: row.get(2)?,
        category: row.get(3)?,
        buy_price: row.get(4)?,
        sell_price: row.get(5)?,
        stock: row.get(6)?,
        min_stock: row.get(7)?,
        active: row.get::<_, i64>(8)? != 0,
    })
}

pub fn add_product(db: &Database, product: &NewProduct) -> Result<i64> {
    validate_product(product)?;
    db.conn.execute(
        "INSERT INTO products (sku, name, category, buy_price, sell_price, stock, min_stock)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
        params![
            product.sku.trim(),
            product.name.trim(),
            product.category.trim(),
            product.buy_price,
            product.sell_price,
            product.stock,
            product.min_stock
        ],
    )?;
    Ok(db.conn.last_insert_rowid())
}

pub fn update_product(db: &Database, sku: &str, product: &NewProduct) -> Result<()> {
    validate_product(product)?;
    let updated = db.conn.execute(
        "UPDATE products SET sku=?1, name=?2, category=?3, buy_price=?4,
             sell_price=?5, stock=?6, min_stock=?7
         WHERE sku=?8 AND active=1",
        params![
            product.sku.trim(),
            product.name.trim(),
            product.category.trim(),
            product.buy_price,
            product.sell_price,
            product.stock,
            product.min_stock,
            sku.trim()
        ],
    )?;
    if updated == 0 {
        return Err(PosError::ProductNotFound(sku.to_owned()));
    }
    Ok(())
}

pub fn search_products(db: &Database, query: &str) -> Result<Vec<Product>> {
    search_with_connection(&db.conn, query)
}

pub(crate) fn search_with_connection(conn: &Connection, query: &str) -> Result<Vec<Product>> {
    let pattern = format!("%{}%", query.trim());
    let mut statement = conn.prepare(
        "SELECT id, sku, name, category, buy_price, sell_price, stock, min_stock, active
         FROM products WHERE active=1 AND (sku LIKE ?1 OR name LIKE ?1)
         ORDER BY name, sku",
    )?;
    let products = statement
        .query_map([pattern], row_to_product)?
        .collect::<std::result::Result<Vec<_>, _>>()?;
    Ok(products)
}

pub fn get_active_by_sku(db: &Database, sku: &str) -> Result<Option<Product>> {
    get_active_by_sku_connection(&db.conn, sku)
}

pub(crate) fn get_active_by_sku_connection(
    conn: &Connection,
    sku: &str,
) -> Result<Option<Product>> {
    conn.query_row(
        "SELECT id, sku, name, category, buy_price, sell_price, stock, min_stock, active
         FROM products WHERE sku=?1 AND active=1",
        [sku.trim()],
        row_to_product,
    )
    .optional()
    .map_err(Into::into)
}

pub fn deactivate_product(db: &Database, sku: &str) -> Result<()> {
    let changed = db.conn.execute(
        "UPDATE products SET active=0 WHERE sku=?1 AND active=1",
        [sku.trim()],
    )?;
    if changed == 0 {
        return Err(PosError::ProductNotFound(sku.to_owned()));
    }
    Ok(())
}

pub fn adjust_stock(db: &mut Database, sku: &str, change: i64) -> Result<i64> {
    let tx = db
        .conn
        .transaction_with_behavior(TransactionBehavior::Immediate)?;
    let stock = tx
        .query_row(
            "SELECT stock FROM products WHERE sku=?1 AND active=1",
            [sku.trim()],
            |row| row.get::<_, i64>(0),
        )
        .optional()?
        .ok_or_else(|| PosError::ProductNotFound(sku.to_owned()))?;
    let new_stock = stock
        .checked_add(change)
        .filter(|value| *value >= 0)
        .ok_or_else(|| PosError::InvalidInput("Stok baru tidak boleh negatif".into()))?;
    tx.execute(
        "UPDATE products SET stock=?1 WHERE sku=?2 AND active=1",
        params![new_stock, sku.trim()],
    )?;
    tx.commit()?;
    Ok(new_stock)
}

pub(crate) fn low_stock_products(conn: &Connection) -> Result<Vec<Product>> {
    let mut statement = conn.prepare(
        "SELECT id, sku, name, category, buy_price, sell_price, stock, min_stock, active
         FROM products WHERE active=1 AND stock <= min_stock
         ORDER BY stock, name",
    )?;
    let products = statement
        .query_map([], row_to_product)?
        .collect::<std::result::Result<Vec<_>, _>>()?;
    Ok(products)
}
