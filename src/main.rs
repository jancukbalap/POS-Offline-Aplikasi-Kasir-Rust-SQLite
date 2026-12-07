use std::{
    io::{self, Write},
    path::PathBuf,
};

use chrono::Local;
use pos_offline::{
    Database, PosError, Result, backup,
    inventory::{add_product, deactivate_product, search_products, update_product},
    models::{NewProduct, SaleLine},
    pos::{create_sale, quote_sale},
    reports::{daily_report, transactions_for_date},
};

fn main() {
    if let Err(error) = run() {
        eprintln!("Aplikasi berhenti: {error}");
        std::process::exit(1);
    }
}

fn run() -> Result<()> {
    let database_path = PathBuf::from("pos.sqlite3");
    let mut db = Database::open(&database_path)?;
    println!("POS Offline - database: {}", database_path.display());

    loop {
        println!(
            "\n1. Tambah produk\n2. Ubah produk\n3. Cari/daftar produk\n\
             4. Nonaktifkan produk\n5. Transaksi penjualan\n6. Riwayat tanggal\n\
             7. Laporan harian\n8. Backup database\n0. Keluar"
        );
        match prompt("Pilih menu: ")?.as_str() {
            "1" => show_result(add_product(&db, &read_product(None)?).map(|id| {
                println!("Produk ditambahkan (ID {id}).");
            })),
            "2" => {
                let sku = prompt("SKU produk yang diubah: ")?;
                show_result(
                    update_product(&db, &sku, &read_product(Some(&sku))?).map(|()| {
                        println!("Produk berhasil diperbarui.");
                    }),
                );
            }
            "3" => show_result(
                search_products(&db, &prompt("Kata kunci (kosong = semua): ")?)
                    .map(|products| print_products(&products)),
            ),
            "4" => {
                let sku = prompt("SKU produk: ")?;
                show_result(
                    deactivate_product(&db, &sku).map(|()| println!("Produk dinonaktifkan.")),
                );
            }
            "5" => show_result(sell(&mut db)),
            "6" => show_result(show_history(&db)),
            "7" => show_result(show_daily_report(&db)),
            "8" => {
                let folder = prompt("Folder tujuan backup: ")?;
                show_result(backup::backup_database(&db, folder).map(|path| {
                    println!("Backup tersimpan: {}", path.display());
                }));
            }
            "0" => break,
            _ => println!("Pilihan menu tidak dikenal."),
        }
    }
    Ok(())
}

fn prompt(label: &str) -> Result<String> {
    print!("{label}");
    io::stdout().flush()?;
    let mut input = String::new();
    io::stdin().read_line(&mut input)?;
    Ok(input.trim().to_owned())
}

fn read_value<T>(label: &str) -> Result<T>
where
    T: std::str::FromStr,
{
    let input = prompt(label)?;
    input
        .parse()
        .map_err(|_| PosError::InvalidInput(format!("Nilai tidak valid: {input}")))
}

fn read_product(existing_sku: Option<&str>) -> Result<NewProduct> {
    let sku = match existing_sku {
        Some(sku) => prompt(&format!("SKU baru [{sku}]: "))?,
        None => prompt("SKU: ")?,
    };
    let name = prompt("Nama: ")?;
    let category = prompt("Kategori: ")?;
    let buy_price = read_value("Harga beli (rupiah): ")?;
    let sell_price = read_value("Harga jual (rupiah): ")?;
    let stock = read_value("Stok: ")?;
    let min_stock = read_value("Batas stok minimum: ")?;
    Ok(NewProduct {
        sku: if sku.is_empty() {
            existing_sku.unwrap_or_default().to_owned()
        } else {
            sku
        },
        name,
        category,
        buy_price,
        sell_price,
        stock,
        min_stock,
    })
}

fn print_products(products: &[pos_offline::models::Product]) {
    if products.is_empty() {
        println!("Tidak ada produk.");
        return;
    }
    for product in products {
        println!(
            "{} | {} | {} | jual Rp{} | stok {} (min {})",
            product.sku,
            product.name,
            product.category,
            product.sell_price,
            product.stock,
            product.min_stock
        );
    }
}

fn sell(db: &mut Database) -> Result<()> {
    let mut lines = Vec::new();
    loop {
        let sku = prompt("SKU (kosong untuk selesai): ")?;
        if sku.is_empty() {
            break;
        }
        let quantity = read_value("Jumlah: ")?;
        let discount = read_value("Diskon item (rupiah, total untuk baris ini): ")?;
        lines.push(SaleLine {
            sku,
            quantity,
            discount,
        });
    }
    let transaction_discount = read_value("Diskon transaksi (rupiah): ")?;
    let quote = quote_sale(db, &lines, transaction_discount)?;
    println!(
        "Subtotal Rp{} - diskon item Rp{} - diskon transaksi Rp{} = TOTAL Rp{}",
        quote.subtotal, quote.item_discount, quote.transaction_discount, quote.total
    );
    let paid = read_value("Uang dibayar (rupiah): ")?;
    let receipt = create_sale(db, &lines, transaction_discount, paid)?;
    println!(
        "Transaksi berhasil: {}\nTotal Rp{} | Dibayar Rp{} | Kembalian Rp{}",
        receipt.invoice, receipt.quote.total, receipt.paid, receipt.change
    );
    Ok(())
}

fn show_history(db: &Database) -> Result<()> {
    let date = prompt_date()?;
    let transactions = transactions_for_date(db, &date)?;
    if transactions.is_empty() {
        println!("Tidak ada transaksi pada {date}.");
    }
    for transaction in transactions {
        println!(
            "{} | {} | total Rp{} | bayar Rp{} | kembali Rp{}",
            transaction.invoice,
            transaction.created_at,
            transaction.total,
            transaction.paid,
            transaction.change
        );
    }
    Ok(())
}

fn show_daily_report(db: &Database) -> Result<()> {
    let date = prompt_date()?;
    let report = daily_report(db, &date)?;
    println!(
        "{}: {} transaksi, omzet Rp{}",
        report.date, report.transaction_count, report.revenue
    );
    println!("Produk dengan stok menipis:");
    print_products(&report.low_stock_products);
    Ok(())
}

fn prompt_date() -> Result<String> {
    let date = prompt(&format!(
        "Tanggal [YYYY-MM-DD, default {}]: ",
        Local::now().format("%Y-%m-%d")
    ))?;
    if date.is_empty() {
        Ok(Local::now().format("%Y-%m-%d").to_string())
    } else {
        Ok(date)
    }
}

fn show_result<T>(result: Result<T>) {
    if let Err(error) = result {
        eprintln!("Gagal: {error}");
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use pos_offline::models::NewProduct;

    fn add_test_product(db: &Database, sku: &str, stock: i64) {
        let product = NewProduct {
            sku: sku.into(),
            name: format!("Produk {sku}"),
            category: "Tes".into(),
            buy_price: 500,
            sell_price: 1_000,
            stock,
            min_stock: 1,
        };
        add_product(db, &product).expect("fixture product should be inserted");
    }

    #[test]
    fn successful_sale_deducts_stock_and_records_report() {
        let mut db = Database::in_memory().expect("database should initialize");
        add_test_product(&db, "SKU-1", 5);
        let receipt = create_sale(
            &mut db,
            &[SaleLine {
                sku: "SKU-1".into(),
                quantity: 2,
                discount: 100,
            }],
            100,
            2_000,
        )
        .expect("sale should succeed");

        assert_eq!(receipt.quote.total, 1_800);
        assert_eq!(receipt.change, 200);
        assert_eq!(
            pos_offline::inventory::get_active_by_sku(&db, "SKU-1")
                .unwrap()
                .unwrap()
                .stock,
            3
        );
        let report = daily_report(&db, &receipt.created_at[..10]).unwrap();
        assert_eq!(report.transaction_count, 1);
        assert_eq!(report.revenue, 1_800);
    }

    #[test]
    fn insufficient_stock_rolls_back_sale_and_stock_changes() {
        let mut db = Database::in_memory().expect("database should initialize");
        add_test_product(&db, "SKU-2", 1);
        let result = create_sale(
            &mut db,
            &[SaleLine {
                sku: "SKU-2".into(),
                quantity: 2,
                discount: 0,
            }],
            0,
            2_000,
        );

        assert!(matches!(result, Err(PosError::InsufficientStock { .. })));
        assert_eq!(
            pos_offline::inventory::get_active_by_sku(&db, "SKU-2")
                .unwrap()
                .unwrap()
                .stock,
            1
        );
        assert!(
            transactions_for_date(&db, &Local::now().format("%Y-%m-%d").to_string())
                .unwrap()
                .is_empty()
        );
    }
}
