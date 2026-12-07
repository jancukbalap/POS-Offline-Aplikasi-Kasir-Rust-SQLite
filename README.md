# POS Offline — Aplikasi Kasir Rust + SQLite

Aplikasi kasir desktop lokal berbasis Rust, Slint, dan SQLite. Sesudah binary
dibangun, aplikasi tidak memerlukan koneksi internet atau WebView. Harga dan
seluruh nilai transaksi disimpan sebagai integer rupiah (bukan floating point).

## Struktur proyek

```text
pos-offline/
├── Cargo.toml
├── build.rs
├── README.md
├── ui/
│   └── main.slint
└── src/
    ├── gui_main.rs   # Entry point desktop (default)
    ├── gui.rs        # State UI, worker database, dan pemetaan model
    ├── main.rs       # CLI opsional (--no-default-features --features cli)
    ├── lib.rs        # Core library dan modul GUI opsional
    ├── db.rs         # Koneksi dan migrasi skema SQLite
    ├── error.rs      # Tipe error aplikasi
    ├── models.rs     # Model produk, keranjang, transaksi, dan laporan
    ├── inventory.rs  # Katalog, stok, dan status produk
    ├── pos.rs        # Perhitungan dan transaksi penjualan atomik
    ├── reports.rs    # Riwayat dan rekap harian
    └── backup.rs     # Backup SQLite lokal
```

## Skema database

Migrasi saat pembukaan database membuat tabel berikut jika belum tersedia:

- `products`: SKU unik, nama/kategori, harga beli/jual, stok, batas minimum,
  dan status aktif.
- `transactions`: invoice unik, waktu, subtotal, diskon item/transaksi, total,
  pembayaran, dan kembalian.
- `transaction_items`: snapshot SKU/nama/harga, jumlah, diskon, dan total per
  item termasuk harga modal saat penjualan; terhubung ke transaksi dan produk
  dengan foreign key.

Foreign key diaktifkan. Penjualan memakai transaksi SQLite `IMMEDIATE`;
validasi pembayaran dan stok serta penyimpanan transaksi, detail, dan
pengurangan stok terjadi dalam satu commit. Kegagalan membatalkan seluruhnya.
Skema database lama mendapat migrasi kolom `buy_price`; untuk transaksi lama
harga modal diisi memakai harga modal produk saat migrasi sehingga labanya
merupakan estimasi, bukan snapshot historis.

## Menjalankan aplikasi

```powershell
cargo run
```

GUI Slint menjadi default; binary berjalan native dengan renderer software.
Database dibuat sebagai `pos.sqlite3` di direktori kerja. Tab Kasir mendukung
pencarian langsung, kategori, keranjang, diskon item/transaksi, dan kembalian.
Tab Produk mengelola produk dan stok. Tab Laporan menampilkan transaksi,
omzet, estimasi laba kotor, stok menipis, serta backup ke folder yang dimasukkan
pengguna. Laporan juga membandingkan omzet harian dalam grafik batang tujuh
hari, termasuk hari tanpa transaksi; produk dengan stok pada atau di bawah
minimum diberi highlight. Operasi SQLite berjalan pada worker khusus agar UI
tetap responsif.
Backup memakai SQLite Online Backup API dan nama file bertimestamp.
Untuk navigasi dan operasi, fokus dapat dipindah dengan `Tab` dan tombol
terpilih diaktifkan dengan `Enter`/`Space`; belum ada shortcut aplikasi khusus.
Pencarian langsung memfilter SKU/nama, sedangkan tombol kategori menyaring hasil
di sisi UI.

CLI opsional tetap tersedia:

```powershell
cargo run --no-default-features --features cli --bin pos-offline
```

Kompilasi dan pengujian:

```powershell
cargo check
cargo test
```

Contoh alur: di Produk & Stok, tambahkan SKU `KOPI-01` dengan harga jual
Rp10.000 dan stok 20. Di Kasir cari SKU tersebut, tambahkan ke keranjang dua
kali, isi diskon transaksi Rp1.000, lalu masukkan pembayaran Rp20.000. Total
Rp19.000, kembalian Rp1.000, dan stok tersisa 18. Pengujian otomatis mencakup
transaksi sukses, rollback saat stok kurang, migrasi skema lama, dan estimasi
laba setelah diskon.
