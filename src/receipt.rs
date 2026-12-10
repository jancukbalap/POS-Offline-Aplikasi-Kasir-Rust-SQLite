use std::{fs, path::Path};

use crate::{Result, models::ReceiptDetails};

fn rupiah(amount: i64) -> String {
    let digits = amount.to_string();
    let mut output = String::new();
    for (index, digit) in digits.chars().rev().enumerate() {
        if index > 0 && index % 3 == 0 {
            output.push('.');
        }
        output.push(digit);
    }
    output.chars().rev().collect()
}

pub fn format_receipt(receipt: &ReceiptDetails) -> String {
    let mut text = String::from("================================\n");
    text.push_str("            TOKO\n");
    text.push_str("================================\n");
    text.push_str(&format!(
        "Nota   : {}\nTanggal: {}\n",
        receipt.invoice, receipt.created_at
    ));
    text.push_str("--------------------------------\n");
    for item in &receipt.items {
        text.push_str(&format!(
            "{}\n  {} x Rp{} = Rp{}\n",
            item.name,
            item.quantity,
            rupiah(item.unit_price),
            rupiah(item.line_total)
        ));
        if item.returned_quantity > 0 {
            text.push_str(&format!("  Retur: {}\n", item.returned_quantity));
        }
    }
    text.push_str("--------------------------------\n");
    text.push_str(&format!(
        "Subtotal         Rp{}\nDiskon item     -Rp{}\nDiskon transaksi-Rp{}\nTOTAL            Rp{}\n",
        rupiah(receipt.quote.subtotal),
        rupiah(receipt.quote.item_discount),
        rupiah(receipt.quote.transaction_discount),
        rupiah(receipt.quote.total)
    ));
    text.push_str(&format!("Bayar            Rp{}\n", rupiah(receipt.paid)));
    if receipt.amount_due > 0 {
        text.push_str(&format!(
            "Sisa kasbon      Rp{}\n",
            rupiah(receipt.amount_due)
        ));
    } else {
        text.push_str(&format!("Kembali          Rp{}\n", rupiah(receipt.change)));
    }
    text.push_str("================================\n");
    text
}

pub fn save_receipt(path: impl AsRef<Path>, text: &str) -> Result<()> {
    fs::write(path, text)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::models::{ReceiptDetails, SaleQuote, TransactionItem};

    #[test]
    fn receipt_formats_partial_payment_as_outstanding_debt() {
        let text = format_receipt(&ReceiptDetails {
            invoice: "INV-1".into(),
            created_at: "2026-12-10 10:00:00".into(),
            items: vec![TransactionItem {
                id: 1,
                sku: "SKU".into(),
                name: "Produk".into(),
                quantity: 2,
                returned_quantity: 0,
                unit_price: 10_000,
                line_total: 20_000,
            }],
            quote: SaleQuote {
                subtotal: 20_000,
                item_discount: 0,
                transaction_discount: 0,
                total: 20_000,
            },
            paid: 5_000,
            change: 0,
            amount_due: 15_000,
        });
        assert!(text.contains("Nota   : INV-1"));
        assert!(text.contains("Sisa kasbon      Rp15.000"));
        assert!(!text.contains("Kembali"));
    }
}
