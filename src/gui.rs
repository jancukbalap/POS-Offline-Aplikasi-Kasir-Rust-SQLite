use std::{
    collections::{BTreeSet, HashMap},
    error::Error,
    path::PathBuf,
    rc::Rc,
    sync::mpsc::{self, Receiver, Sender},
    thread,
    time::Duration,
};

use chrono::Local;
use slint::{ModelRc, SharedString, Timer, TimerMode, VecModel};

use crate::{
    Database, backup,
    inventory::{add_product, adjust_stock, deactivate_product, search_products, update_product},
    models::{
        DailyReport, DailyRevenue, NewProduct, Product, SaleLine, SaleQuote, SaleReceipt,
        TransactionSummary,
    },
    pos::{create_sale, quote_sale},
    reports::{daily_report, daily_revenue_history, transactions_for_date},
};

slint::include_modules!();

enum Request {
    Search(String),
    AddProduct(NewProduct),
    UpdateProduct {
        original_sku: String,
        product: NewProduct,
    },
    AdjustStock {
        sku: String,
        change: i64,
    },
    Deactivate(String),
    Quote {
        lines: Vec<SaleLine>,
        discount: i64,
    },
    Sell {
        lines: Vec<SaleLine>,
        discount: i64,
        paid: i64,
    },
    Report(String),
    Backup(PathBuf),
}

enum Response {
    Ready(std::result::Result<(), String>),
    Products {
        query: String,
        result: std::result::Result<Vec<Product>, String>,
    },
    Saved(std::result::Result<String, String>),
    Quote(std::result::Result<SaleQuote, String>),
    Sale(std::result::Result<SaleReceipt, String>),
    Report {
        result:
            std::result::Result<(DailyReport, Vec<TransactionSummary>, Vec<DailyRevenue>), String>,
    },
    Backup(std::result::Result<PathBuf, String>),
}

struct UiState {
    requests: Sender<Request>,
    responses: Receiver<Response>,
    search: String,
    category_filter: String,
    products: Vec<Product>,
    product_cache: HashMap<String, Product>,
    cart: Vec<SaleLine>,
    quote: Option<SaleQuote>,
    transaction_discount: i64,
    payment: i64,
    sale_pending: bool,
}

impl UiState {
    fn send(&self, request: Request) -> bool {
        match self.requests.send(request) {
            Ok(()) => true,
            Err(error) => {
                eprintln!("Worker database tidak tersedia: {error}");
                false
            }
        }
    }

    fn request_products(&self) {
        self.send(Request::Search(self.search.clone()));
    }

    fn request_quote(&self) {
        if !self.cart.is_empty() {
            self.send(Request::Quote {
                lines: self.cart.clone(),
                discount: self.transaction_discount,
            });
        }
    }
}

pub fn run() -> std::result::Result<(), Box<dyn Error>> {
    let window = MainWindow::new()?;
    let database_path = PathBuf::from("pos.sqlite3");
    let (request_tx, request_rx) = mpsc::channel();
    let (response_tx, response_rx) = mpsc::channel();
    let worker = thread::Builder::new()
        .name("pos-sqlite-worker".into())
        .spawn(move || database_worker(database_path, request_rx, response_tx))?;

    let state = Rc::new(std::cell::RefCell::new(UiState {
        requests: request_tx,
        responses: response_rx,
        search: String::new(),
        category_filter: "Semua".to_owned(),
        products: Vec::new(),
        product_cache: HashMap::new(),
        cart: Vec::new(),
        quote: None,
        transaction_discount: 0,
        payment: 0,
        sale_pending: false,
    }));
    let today = Local::now().format("%Y-%m-%d").to_string();
    window.set_report_date(today.into());
    window.set_status_message("Menghubungkan database lokal...".into());
    connect_callbacks(&window, &state);

    let weak = window.as_weak();
    let timer_state = Rc::clone(&state);
    let timer = Timer::default();
    timer.start(TimerMode::Repeated, Duration::from_millis(60), move || {
        let Some(window) = weak.upgrade() else {
            return;
        };
        let mut state = timer_state.borrow_mut();
        while let Ok(response) = state.responses.try_recv() {
            handle_response(&window, &mut state, response);
        }
    });

    state.borrow().request_products();
    window.run()?;
    drop(timer);
    drop(window);
    drop(state);
    worker
        .join()
        .map_err(|_| std::io::Error::other("database worker panicked"))?;
    Ok(())
}

fn database_worker(path: PathBuf, requests: Receiver<Request>, responses: Sender<Response>) {
    let mut db = match Database::open(path) {
        Ok(db) => db,
        Err(error) => {
            let _ = responses.send(Response::Ready(Err(error.to_string())));
            return;
        }
    };
    if responses.send(Response::Ready(Ok(()))).is_err() {
        return;
    }
    while let Ok(request) = requests.recv() {
        let response = match request {
            Request::Search(query) => Response::Products {
                result: search_products(&db, &query).map_err(|error| error.to_string()),
                query,
            },
            Request::AddProduct(product) => Response::Saved(
                add_product(&db, &product)
                    .map(|id| format!("Produk ditambahkan (ID {id})."))
                    .map_err(|error| error.to_string()),
            ),
            Request::UpdateProduct {
                original_sku,
                product,
            } => Response::Saved(
                update_product(&db, &original_sku, &product)
                    .map(|()| "Perubahan produk tersimpan.".to_owned())
                    .map_err(|error| error.to_string()),
            ),
            Request::AdjustStock { sku, change } => Response::Saved(
                adjust_stock(&mut db, &sku, change)
                    .map(|stock| format!("Stok {sku} sekarang {stock}."))
                    .map_err(|error| error.to_string()),
            ),
            Request::Deactivate(sku) => Response::Saved(
                deactivate_product(&db, &sku)
                    .map(|()| format!("Produk {sku} dinonaktifkan."))
                    .map_err(|error| error.to_string()),
            ),
            Request::Quote { lines, discount } => Response::Quote(
                quote_sale(&db, &lines, discount).map_err(|error| error.to_string()),
            ),
            Request::Sell {
                lines,
                discount,
                paid,
            } => Response::Sale(
                create_sale(&mut db, &lines, discount, paid).map_err(|error| error.to_string()),
            ),
            Request::Report(date) => {
                let result = daily_report(&db, &date)
                    .and_then(|report| {
                        transactions_for_date(&db, &date).and_then(|rows| {
                            daily_revenue_history(&db, &date, 7)
                                .map(|history| (report, rows, history))
                        })
                    })
                    .map_err(|error| error.to_string());
                Response::Report { result }
            }
            Request::Backup(folder) => Response::Backup(
                backup::backup_database(&db, folder).map_err(|error| error.to_string()),
            ),
        };
        if responses.send(response).is_err() {
            return;
        }
    }
}

fn connect_callbacks(window: &MainWindow, state: &Rc<std::cell::RefCell<UiState>>) {
    let weak = window.as_weak();
    let state_ref = Rc::clone(state);
    window.on_navigate(move |page| {
        if let Some(window) = weak.upgrade() {
            if page == "products" {
                window.set_search_text("".into());
                state_ref.borrow_mut().search.clear();
                state_ref.borrow().request_products();
            } else if page == "reports" {
                let date = window.get_report_date().to_string();
                state_ref.borrow().send(Request::Report(date));
            } else if page == "cashier" {
                state_ref.borrow().request_products();
            }
        }
    });

    let state_ref = Rc::clone(state);
    window.on_search_changed(move |query| {
        let mut state = state_ref.borrow_mut();
        state.search = query.to_string();
        state.request_products();
    });

    let weak = window.as_weak();
    let state_ref = Rc::clone(state);
    window.on_category_selected(move |category| {
        let mut state = state_ref.borrow_mut();
        state.category_filter = category.to_string();
        if let Some(window) = weak.upgrade() {
            render_products(&window, &state);
        }
    });

    let weak = window.as_weak();
    let state_ref = Rc::clone(state);
    window.on_add_to_cart(move |sku| {
        let mut state = state_ref.borrow_mut();
        if state.sale_pending {
            return;
        }
        if let Some(line) = state.cart.iter_mut().find(|line| line.sku == sku.as_str()) {
            if let Some(quantity) = line.quantity.checked_add(1) {
                line.quantity = quantity;
            } else if let Some(window) = weak.upgrade() {
                set_status(&window, "Jumlah item melebihi batas.", true);
            }
        } else if state.product_cache.contains_key(sku.as_str()) {
            state.cart.push(SaleLine {
                sku: sku.to_string(),
                quantity: 1,
                discount: 0,
            });
        } else if let Some(window) = weak.upgrade() {
            set_status(&window, "Produk belum dimuat, coba cari kembali.", true);
        }
        if let Some(window) = weak.upgrade() {
            render_cart(&window, &state);
        }
        state.request_quote();
    });

    let weak = window.as_weak();
    let state_ref = Rc::clone(state);
    window.on_quantity_changed(move |sku, delta| {
        let mut state = state_ref.borrow_mut();
        if state.sale_pending {
            return;
        }
        if let Some(line) = state.cart.iter_mut().find(|line| line.sku == sku.as_str()) {
            if let Some(quantity) = line.quantity.checked_add(i64::from(delta)) {
                line.quantity = quantity.max(1);
            }
        }
        if let Some(window) = weak.upgrade() {
            render_cart(&window, &state);
        }
        state.request_quote();
    });

    let weak = window.as_weak();
    let state_ref = Rc::clone(state);
    window.on_remove_from_cart(move |sku| {
        let mut state = state_ref.borrow_mut();
        if state.sale_pending {
            return;
        }
        state.cart.retain(|line| line.sku != sku.as_str());
        if let Some(window) = weak.upgrade() {
            render_cart(&window, &state);
        }
        state.request_quote();
    });

    let weak = window.as_weak();
    let state_ref = Rc::clone(state);
    window.on_line_discount_changed(move |sku, value| {
        let parsed = parse_optional_nonnegative(&value);
        let mut state = state_ref.borrow_mut();
        if state.sale_pending {
            return;
        }
        match parsed {
            Ok(discount) => {
                if let Some(line) = state.cart.iter_mut().find(|line| line.sku == sku.as_str()) {
                    line.discount = discount;
                }
                if let Some(window) = weak.upgrade() {
                    set_status(&window, "Diskon item diperbarui.", false);
                    render_cart(&window, &state);
                }
                state.request_quote();
            }
            Err(error) => {
                if let Some(window) = weak.upgrade() {
                    set_status(&window, &error, true);
                }
            }
        }
    });

    let weak = window.as_weak();
    let state_ref = Rc::clone(state);
    window.on_transaction_discount_changed(move |value| match parse_optional_nonnegative(&value) {
        Ok(discount) => {
            let mut state = state_ref.borrow_mut();
            if state.sale_pending {
                return;
            }
            state.transaction_discount = discount;
            state.request_quote();
        }
        Err(error) => {
            if let Some(window) = weak.upgrade() {
                set_status(&window, &error, true);
            }
        }
    });

    let weak = window.as_weak();
    let state_ref = Rc::clone(state);
    window.on_payment_changed(move |value| match parse_optional_nonnegative(&value) {
        Ok(payment) => {
            let mut state = state_ref.borrow_mut();
            if state.sale_pending {
                return;
            }
            state.payment = payment;
            if let Some(window) = weak.upgrade() {
                render_payment(&window, &state);
            }
        }
        Err(error) => {
            if let Some(window) = weak.upgrade() {
                set_status(&window, &error, true);
            }
        }
    });

    let weak = window.as_weak();
    let state_ref = Rc::clone(state);
    window.on_quick_payment(move |value| {
        let mut state = state_ref.borrow_mut();
        if state.sale_pending {
            return;
        }
        let total = state.quote.as_ref().map(|quote| quote.total);
        match quick_payment_value(&value, total) {
            Ok(payment) => {
                state.payment = payment;
                if let Some(window) = weak.upgrade() {
                    window.set_payment_text(payment.to_string().into());
                    render_payment(&window, &state);
                }
            }
            Err(error) => {
                if let Some(window) = weak.upgrade() {
                    set_status(&window, &error, true);
                }
            }
        }
    });

    let weak = window.as_weak();
    let state_ref = Rc::clone(state);
    window.on_checkout_requested(move |paid, discount| {
        let parsed = parse_optional_nonnegative(&paid).and_then(|paid| {
            parse_optional_nonnegative(&discount).map(|discount| (paid, discount))
        });
        match parsed {
            Ok((paid, discount)) => {
                let mut state = state_ref.borrow_mut();
                if state.cart.is_empty() {
                    if let Some(window) = weak.upgrade() {
                        set_status(&window, "Keranjang masih kosong.", true);
                    }
                    return;
                }
                if state.sale_pending {
                    return;
                }
                state.payment = paid;
                state.transaction_discount = discount;
                state.sale_pending = true;
                let queued = state.send(Request::Sell {
                    lines: state.cart.clone(),
                    discount,
                    paid,
                });
                if let Some(window) = weak.upgrade() {
                    if queued {
                        window.set_checkout_busy(true);
                        set_status(&window, "Menyimpan transaksi secara atomik...", false);
                    } else {
                        state.sale_pending = false;
                        window.set_checkout_busy(false);
                        set_status(&window, "Worker database tidak tersedia.", true);
                    }
                }
            }
            Err(error) => {
                if let Some(window) = weak.upgrade() {
                    set_status(&window, &error, true);
                }
            }
        }
    });

    let weak = window.as_weak();
    let state_ref = Rc::clone(state);
    window.on_product_picked(move |sku| {
        if let Some(window) = weak.upgrade() {
            let state = state_ref.borrow();
            if let Some(product) = state.product_cache.get(sku.as_str()) {
                window.set_selected_sku(product.sku.clone().into());
                window.set_edit_sku(product.sku.clone().into());
                window.set_edit_name(product.name.clone().into());
                window.set_edit_category(product.category.clone().into());
                window.set_edit_buy_price(product.buy_price.to_string().into());
                window.set_edit_sell_price(product.sell_price.to_string().into());
                window.set_edit_stock(product.stock.to_string().into());
                window.set_edit_min_stock(product.min_stock.to_string().into());
            }
        }
    });

    let weak = window.as_weak();
    let state_ref = Rc::clone(state);
    window.on_save_product(
        move |original, sku, name, category, buy, sell, stock, minimum| {
            let result = build_product(&sku, &name, &category, &buy, &sell, &stock, &minimum);
            match result {
                Ok(product) => {
                    let state = state_ref.borrow();
                    if original.is_empty() {
                        state.send(Request::AddProduct(product));
                    } else {
                        state.send(Request::UpdateProduct {
                            original_sku: original.to_string(),
                            product,
                        });
                    }
                    if let Some(window) = weak.upgrade() {
                        set_status(&window, "Menyimpan data produk...", false);
                    }
                }
                Err(error) => {
                    if let Some(window) = weak.upgrade() {
                        set_status(&window, &error, true);
                    }
                }
            }
        },
    );

    let weak = window.as_weak();
    let state_ref = Rc::clone(state);
    window.on_stock_adjusted(move |sku, change| {
        state_ref.borrow().send(Request::AdjustStock {
            sku: sku.to_string(),
            change: i64::from(change),
        });
        if let Some(window) = weak.upgrade() {
            set_status(&window, "Menyesuaikan stok...", false);
        }
    });

    let weak = window.as_weak();
    window.on_deactivate_requested(move |sku| {
        if let Some(window) = weak.upgrade() {
            window.set_confirm_sku(sku);
        }
    });

    let weak = window.as_weak();
    let state_ref = Rc::clone(state);
    window.on_deactivate_confirmed(move |sku| {
        state_ref
            .borrow()
            .send(Request::Deactivate(sku.to_string()));
        if let Some(window) = weak.upgrade() {
            set_status(&window, "Menonaktifkan produk...", false);
        }
    });

    let weak = window.as_weak();
    let state_ref = Rc::clone(state);
    window.on_report_requested(move |date| {
        let date = date.to_string();
        state_ref.borrow().send(Request::Report(date));
        if let Some(window) = weak.upgrade() {
            set_status(&window, "Memuat laporan...", false);
        }
    });

    let weak = window.as_weak();
    window.on_backup_requested(move |folder| {
        if let Some(window) = weak.upgrade() {
            window.set_confirm_backup_folder(folder);
        }
    });

    let weak = window.as_weak();
    let state_ref = Rc::clone(state);
    window.on_backup_confirmed(move |folder| {
        state_ref
            .borrow()
            .send(Request::Backup(PathBuf::from(folder.to_string())));
        if let Some(window) = weak.upgrade() {
            set_status(&window, "Membuat backup database...", false);
        }
    });
}

fn handle_response(window: &MainWindow, state: &mut UiState, response: Response) {
    match response {
        Response::Ready(result) => match result {
            Ok(()) => set_status(window, "Database lokal siap.", false),
            Err(error) => set_status(window, &format!("Database gagal dibuka: {error}"), true),
        },
        Response::Products { query, result } => {
            if query != state.search {
                return;
            }
            match result {
                Ok(products) => {
                    state.products = products;
                    for product in &state.products {
                        state
                            .product_cache
                            .insert(product.sku.clone(), product.clone());
                    }
                    render_products(window, state);
                }
                Err(error) => set_status(window, &error, true),
            }
        }
        Response::Saved(result) => match result {
            Ok(message) => {
                set_status(window, &message, false);
                state.request_products();
                if window.get_page() == "reports" {
                    state.send(Request::Report(window.get_report_date().to_string()));
                }
            }
            Err(error) => set_status(window, &error, true),
        },
        Response::Quote(result) => match result {
            Ok(quote) => {
                state.quote = Some(quote);
                render_cart(window, state);
            }
            Err(error) => set_status(window, &error, true),
        },
        Response::Sale(result) => match result {
            Ok(receipt) => {
                state.sale_pending = false;
                window.set_checkout_busy(false);
                window.set_receipt_text(
                    format!(
                        "Nota {} · total {} · bayar {} · kembali {}",
                        receipt.invoice,
                        money(receipt.quote.total),
                        money(receipt.paid),
                        money(receipt.change)
                    )
                    .into(),
                );
                state.cart.clear();
                state.quote = None;
                state.transaction_discount = 0;
                state.payment = 0;
                window.set_transaction_discount_text("0".into());
                window.set_payment_text("".into());
                window.set_search_text("".into());
                state.search.clear();
                render_cart(window, state);
                set_status(window, "Transaksi berhasil disimpan.", false);
                state.request_products();
                if window.get_page() == "cashier" {
                    window.set_search_focus_request(
                        window.get_search_focus_request().wrapping_add(1),
                    );
                }
            }
            Err(error) => {
                state.sale_pending = false;
                window.set_checkout_busy(false);
                set_status(window, &error, true);
            }
        },
        Response::Report { result } => match result {
            Ok((report, transactions, revenue_history)) => {
                render_report(window, report, transactions, revenue_history);
                set_status(window, "Laporan berhasil diperbarui.", false);
            }
            Err(error) => set_status(window, &error, true),
        },
        Response::Backup(result) => match result {
            Ok(path) => set_status(
                window,
                &format!("Backup berhasil: {}", path.display()),
                false,
            ),
            Err(error) => set_status(window, &format!("Backup gagal: {error}"), true),
        },
    }
}

fn render_products(window: &MainWindow, state: &UiState) {
    let rows = state
        .products
        .iter()
        .filter(|product| {
            state.category_filter == "Semua" || product.category == state.category_filter
        })
        .map(product_row)
        .collect::<Vec<_>>();
    window.set_product_rows(ModelRc::new(VecModel::from(rows)));
    let mut names = BTreeSet::new();
    names.insert("Semua".to_owned());
    for product in &state.products {
        if !product.category.is_empty() {
            names.insert(product.category.clone());
        }
    }
    let categories = names
        .into_iter()
        .map(SharedString::from)
        .collect::<Vec<_>>();
    window.set_categories(ModelRc::new(VecModel::from(categories)));
}

fn render_cart(window: &MainWindow, state: &UiState) {
    let rows = state
        .cart
        .iter()
        .filter_map(|line| {
            state.product_cache.get(&line.sku).map(|product| {
                let line_total = product
                    .sell_price
                    .checked_mul(line.quantity)
                    .and_then(|subtotal| subtotal.checked_sub(line.discount))
                    .map(money)
                    .unwrap_or_else(|| "Tidak valid".to_owned());
                CartRow {
                    sku: line.sku.clone().into(),
                    name: product.name.clone().into(),
                    quantity: line.quantity.to_string().into(),
                    unit_price: money(product.sell_price).into(),
                    line_total: line_total.into(),
                    discount: line.discount.to_string().into(),
                }
            })
        })
        .collect::<Vec<_>>();
    window.set_cart_rows(ModelRc::new(VecModel::from(rows)));
    if let Some(quote) = &state.quote {
        window.set_subtotal_text(money(quote.subtotal).into());
        window.set_discount_text(
            money(
                quote
                    .item_discount
                    .saturating_add(quote.transaction_discount),
            )
            .into(),
        );
        window.set_total_text(money(quote.total).into());
    } else {
        window.set_subtotal_text("Rp 0".into());
        window.set_discount_text("Rp 0".into());
        window.set_total_text("Rp 0".into());
    }
    render_payment(window, state);
}

fn render_payment(window: &MainWindow, state: &UiState) {
    let total = state.quote.as_ref().map(|quote| quote.total).unwrap_or(0);
    let change = state.payment.checked_sub(total);
    let label = match change {
        Some(amount) if amount >= 0 => money(amount),
        Some(amount) => format!("Kurang {}", money(amount.saturating_abs())),
        None => "Tidak valid".to_owned(),
    };
    window.set_change_text(label.into());
}

fn render_report(
    window: &MainWindow,
    report: DailyReport,
    transactions: Vec<TransactionSummary>,
    revenue_history: Vec<DailyRevenue>,
) {
    window.set_transaction_count(report.transaction_count.to_string().into());
    window.set_revenue_text(money(report.revenue).into());
    window.set_profit_text(money(report.gross_profit).into());
    let transaction_rows = transactions
        .into_iter()
        .map(|transaction| TransactionRow {
            invoice: transaction.invoice.into(),
            time: transaction.created_at.into(),
            total: money(transaction.total).into(),
        })
        .collect::<Vec<_>>();
    window.set_transaction_rows(ModelRc::new(VecModel::from(transaction_rows)));
    let maximum_revenue = revenue_history
        .iter()
        .map(|day| day.revenue)
        .max()
        .unwrap_or(0);
    let bars = revenue_history
        .into_iter()
        .map(|day| {
            let bar_height = if maximum_revenue == 0 {
                4
            } else {
                ((day.revenue as f64 / maximum_revenue as f64) * 108.0)
                    .round()
                    .clamp(4.0, 108.0) as i32
            };
            RevenueBar {
                day_label: format!("{}/{}", &day.date[8..10], &day.date[5..7]).into(),
                revenue_label: money(day.revenue).replace("Rp ", "").into(),
                bar_height,
            }
        })
        .collect::<Vec<_>>();
    window.set_revenue_bars(ModelRc::new(VecModel::from(bars)));
    let low_stock = report
        .low_stock_products
        .iter()
        .map(product_row)
        .collect::<Vec<_>>();
    window.set_low_stock_rows(ModelRc::new(VecModel::from(low_stock)));
}

fn product_row(product: &Product) -> ProductRow {
    ProductRow {
        sku: product.sku.clone().into(),
        name: product.name.clone().into(),
        category: product.category.clone().into(),
        price: money(product.sell_price).into(),
        stock: product.stock.to_string().into(),
        min_stock: product.min_stock.to_string().into(),
        stock_state: if product.stock <= product.min_stock {
            "Menipis".into()
        } else {
            "Aman".into()
        },
    }
}

fn set_status(window: &MainWindow, message: &str, error: bool) {
    window.set_status_message(message.into());
    window.set_status_error(error);
}

fn parse_nonnegative(value: &str) -> std::result::Result<i64, String> {
    let value = value.trim().replace('.', "");
    let parsed = value
        .parse::<i64>()
        .map_err(|_| format!("Nilai rupiah tidak valid: {value}"))?;
    if parsed < 0 {
        return Err("Nilai rupiah tidak boleh negatif.".into());
    }
    Ok(parsed)
}

fn parse_optional_nonnegative(value: &str) -> std::result::Result<i64, String> {
    if value.trim().is_empty() {
        Ok(0)
    } else {
        parse_nonnegative(value)
    }
}

fn quick_payment_value(value: &str, total: Option<i64>) -> std::result::Result<i64, String> {
    if value == "exact" {
        total.ok_or_else(|| "Total transaksi belum tersedia.".to_owned())
    } else {
        parse_nonnegative(value)
    }
}

fn build_product(
    sku: &str,
    name: &str,
    category: &str,
    buy_price: &str,
    sell_price: &str,
    stock: &str,
    min_stock: &str,
) -> std::result::Result<NewProduct, String> {
    let parse = |value: &str, label: &str| {
        parse_nonnegative(value)
            .map_err(|_| format!("{label} harus berupa integer rupiah/stok >= 0"))
    };
    if sku.trim().is_empty() || name.trim().is_empty() {
        return Err("SKU dan nama produk wajib diisi.".into());
    }
    Ok(NewProduct {
        sku: sku.trim().to_owned(),
        name: name.trim().to_owned(),
        category: category.trim().to_owned(),
        buy_price: parse(buy_price, "Harga modal")?,
        sell_price: parse(sell_price, "Harga jual")?,
        stock: parse(stock, "Stok")?,
        min_stock: parse(min_stock, "Stok minimum")?,
    })
}

fn money(amount: i64) -> String {
    let negative = amount < 0;
    let digits = amount.saturating_abs().to_string();
    let mut grouped = String::new();
    for (index, digit) in digits.chars().rev().enumerate() {
        if index > 0 && index % 3 == 0 {
            grouped.push('.');
        }
        grouped.push(digit);
    }
    let formatted = grouped.chars().rev().collect::<String>();
    format!("Rp {}{}", if negative { "-" } else { "" }, formatted)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rupiah_formatting_groups_thousands() {
        assert_eq!(money(12_345_678), "Rp 12.345.678");
        assert_eq!(money(-500), "Rp -500");
    }

    #[test]
    fn rupiah_parser_accepts_grouping_and_rejects_negative_values() {
        assert_eq!(parse_nonnegative("12.500"), Ok(12_500));
        assert!(parse_nonnegative("-1").is_err());
    }

    #[test]
    fn quick_payment_uses_exact_total_or_common_denomination() {
        assert_eq!(quick_payment_value("exact", Some(43_500)), Ok(43_500));
        assert_eq!(quick_payment_value("50000", Some(43_500)), Ok(50_000));
        assert!(quick_payment_value("exact", None).is_err());
    }
}
