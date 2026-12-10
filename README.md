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
    ├── movements.rs # Audit mutasi stok
    ├── pos.rs        # Perhitungan dan transaksi penjualan atomik
    ├── returns.rs    # Retur nota dan detail struk
    ├── customers.rs  # Pelanggan dan pembayaran kasbon
    ├── export.rs     # Ekspor CSV
    ├── receipt.rs    # Format dan penyimpanan struk
    ├── security.rs   # PIN aksi sensitif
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
- `stock_movements`: jenis, delta, stok sebelum/sesudah, catatan, waktu untuk
  setiap stok awal, penjualan, restock, retur, penyesuaian, atau barang rusak.
- `customers` dan `customer_payments`: data pelanggan, saldo kasbon, dan
  pembayaran yang dialokasikan ke nota terbuka tertua.
- `sales_returns` dan `sales_return_items`: audit retur dan kuantitas retur
  kumulatif per item; jumlah retur dibatasi sisa kuantitas terjual.
- `app_settings`: hash PIN opsional untuk laporan/laba, retur, backup, dan
  perubahan PIN.

Foreign key diaktifkan. Penjualan memakai transaksi SQLite `IMMEDIATE`;
validasi pembayaran dan stok, transaksi, detail, saldo kasbon, serta mutasi
stok terjadi dalam satu commit. Retur dan pembayaran kasbon juga atomik.
Kegagalan membatalkan seluruh perubahan. Migrasi menambah snapshot harga modal,
kuantitas retur, tender aktual, metode bayar, dan saldo nota tanpa menghapus
data lama. Transaksi lama tetap berstatus tunai; harga modalnya diisi memakai
harga produk saat migrasi sehingga laba merupakan estimasi, bukan snapshot
historis. Database lama tidak memiliki riwayat stok sebelum migrasi, sehingga
mutasi hanya tercatat sejak versi ini berjalan.

## Menjalankan aplikasi

```powershell
cargo run
```

GUI Slint menjadi default; binary berjalan native dengan renderer software.
Database dibuat sebagai `pos.sqlite3` di direktori kerja. Tab Kasir memiliki
lima slot keranjang yang tersimpan otomatis saat berpindah, diskon item/
transaksi, pembayaran tunai atau kasbon/sebagian, serta salin/simpan struk.
Untuk kasbon, buat pelanggan dahulu dan masukkan ID-nya di checkout. Tab
Pelanggan menampilkan saldo dan menerima pembayaran kasbon. Tab Produk
mencatat restock/penyesuaian/barang rusak dan memperlihatkan mutasi terbaru.
Tab Laporan mendukung retur berdasarkan nota+SKU, CSV transaksi/stok, grafik
omzet, laba kotor, backup, serta restore dari berkas backup terverifikasi.
Retur, restore, laporan/laba, dan backup meminta PIN jika PIN sudah diatur.
Kolom lokasi berkas menerima path yang dipilih pengguna.

PIN aksi sensitif dapat diatur dari Laporan. Hash PIN memakai salt dan iterasi
SHA-256 sebagai penghalang ringan; ini bukan pengganti enkripsi database atau
kontrol akses sistem operasi. Operasi SQLite tetap berjalan pada worker khusus
agar UI responsif.
Backup memakai SQLite Online Backup API dan nama file bertimestamp. Restore
memvalidasi integritas dan kompatibilitas sebelum mengganti database aktif.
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
laba setelah diskon, retur sebagian/penuh, mutasi stok, kasbon dan pembayaran,
ekspor CSV, format struk, dan verifikasi PIN.
