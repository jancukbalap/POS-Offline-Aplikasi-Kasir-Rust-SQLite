use thiserror::Error;

#[derive(Debug, Error)]
pub enum PosError {
    #[error("Kesalahan database: {0}")]
    Database(#[from] rusqlite::Error),
    #[error("Kesalahan file: {0}")]
    Io(#[from] std::io::Error),
    #[error("Input tidak valid: {0}")]
    InvalidInput(String),
    #[error("Produk tidak ditemukan: {0}")]
    ProductNotFound(String),
    #[error("Stok {sku} tidak cukup (tersedia {available}, diminta {requested})")]
    InsufficientStock {
        sku: String,
        available: i64,
        requested: i64,
    },
    #[error("Perhitungan nilai uang melampaui batas integer")]
    MoneyOverflow,
}

pub type Result<T> = std::result::Result<T, PosError>;
