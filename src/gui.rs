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
    Database,
    backup::{self, restore_database},
    customers::{add_customer, list_customers, record_payment},
    export::{save_csv, stock_csv, transactions_csv},
    inventory::{
        add_product, adjust_stock_with_type, deactivate_product, search_products, update_product,
    },
    models::{
        Customer, DailyReport, DailyRevenue, NewProduct, Product, ReturnLine, SaleLine,
        SaleOptions, SaleQuote, SaleReceipt, StockMovement, TransactionSummary,
    },
    movements::stock_movements,
    pos::{create_sale_with_options, quote_sale},
    receipt::{format_receipt, save_receipt},
    reports::{daily_report, daily_revenue_history, transactions_for_date},
    returns::{receipt_details, return_items},
    security::{set_pin, verify_pin},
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
        movement_type: String,
        note: String,
    },
    Deactivate(String),
    Quote {
        lines: Vec<SaleLine>,
        discount: i64,
        revision: u64,
    },
    Sell {
        lines: Vec<SaleLine>,
        discount: i64,
        paid: i64,
        customer_id: Option<i64>,
        payment_method: String,
    },
    Return {
        invoice: String,
        sku: String,
        quantity: i64,
        note: String,
    },
    TransactionItems(String),
    AddCustomer {
        name: String,
        phone: String,
        notes: String,
    },
    Customers,
    CustomerPayment {
        customer_id: i64,
        amount: i64,
        note: String,
    },
    ExportTransactions(PathBuf, Option<String>),
    ExportStock(PathBuf),
    SaveReceipt {
        invoice: String,
        path: PathBuf,
    },
    ReceiptText(String),
    Movements,
    SetPin(String),
    VerifyPin(String),
    Report(String),
    Backup(PathBuf),
    Restore(PathBuf),
}

fn persist_active_hold(state: &mut UiState) {
    if let Some(slot) = state.hold_slots.get_mut(state.active_hold) {
        slot.label = state.hold_label.trim().to_owned();
        slot.cart = state.cart.clone();
        slot.transaction_discount = state.transaction_discount;
        slot.payment = state.payment;
    }
}

fn render_hold_slots(window: &MainWindow, state: &UiState) {
    let labels = state
        .hold_slots
        .iter()
        .enumerate()
        .map(|(index, slot)| {
            let label = if slot.label.trim().is_empty() {
                format!("Keranjang {}", index + 1)
            } else {
                slot.label.clone()
            };
            SharedString::from(format!("{} · {}", index + 1, label))
        })
        .collect::<Vec<_>>();
    window.set_hold_labels(ModelRc::new(VecModel::from(labels)));
    window.set_active_hold(state.active_hold as i32);
}

fn switch_hold(window: &MainWindow, state: &mut UiState, requested: usize) {
    if requested >= state.hold_slots.len() || requested == state.active_hold || state.sale_pending {
        return;
    }
    persist_active_hold(state);
    state.active_hold = requested;
    if let Some(slot) = state.hold_slots.get(requested).cloned() {
        state.cart = slot.cart;
        state.transaction_discount = slot.transaction_discount;
        state.payment = slot.payment;
        state.hold_label = slot.label;
    }
    state.quote = None;
    window.set_hold_label(state.hold_label.clone().into());
    window.set_transaction_discount_text(state.transaction_discount.to_string().into());
    window.set_payment_text(state.payment.to_string().into());
    render_hold_slots(window, state);
    render_cart(window, state);
    state.request_quote();
}

fn queue_sensitive_request(
    window: &MainWindow,
    state: &mut UiState,
    request: Request,
    action: &str,
) {
    state.pending_sensitive_request = Some(request);
    window.set_pin_action_text(action.into());
    window.set_pin_text("".into());
    window.set_pin_dialog_open(true);
}

enum Response {
    Ready(std::result::Result<(), String>),
    Products {
        query: String,
        result: std::result::Result<Vec<Product>, String>,
    },
    Saved(std::result::Result<String, String>),
    Quote {
        revision: u64,
        result: std::result::Result<SaleQuote, String>,
    },
    Sale(std::result::Result<SaleReceipt, String>),
    Returned(std::result::Result<String, String>),
    TransactionItems {
        invoice: String,
        result: std::result::Result<String, String>,
    },
    Customers(std::result::Result<Vec<Customer>, String>),
    Exported(std::result::Result<PathBuf, String>),
    ReceiptSaved(std::result::Result<PathBuf, String>),
    ReceiptText(std::result::Result<String, String>),
    Movements(std::result::Result<Vec<StockMovement>, String>),
    PinSet(std::result::Result<(), String>),
    PinVerified(std::result::Result<bool, String>),
    Report {
        result:
            std::result::Result<(DailyReport, Vec<TransactionSummary>, Vec<DailyRevenue>), String>,
    },
    Backup(std::result::Result<PathBuf, String>),
    Restored(std::result::Result<(), String>),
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
    hold_slots: Vec<HeldCart>,
    active_hold: usize,
    hold_label: String,
    pending_sensitive_request: Option<Request>,
    last_invoice: String,
    quote_revision: u64,
}

#[derive(Clone)]
struct HeldCart {
    label: String,
    cart: Vec<SaleLine>,
    transaction_discount: i64,
    payment: i64,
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

    fn request_quote(&mut self) {
        self.quote_revision = self.quote_revision.wrapping_add(1);
        if !self.cart.is_empty() {
            self.send(Request::Quote {
                lines: self.cart.clone(),
                discount: self.transaction_discount,
                revision: self.quote_revision,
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
        hold_slots: (0..5)
            .map(|index| HeldCart {
                label: format!("Keranjang {}", index + 1),
                cart: Vec::new(),
                transaction_discount: 0,
                payment: 0,
            })
            .collect(),
        active_hold: 0,
        hold_label: "Keranjang 1".into(),
        pending_sensitive_request: None,
        last_invoice: String::new(),
        quote_revision: 0,
    }));
    let today = Local::now().format("%Y-%m-%d").to_string();
    window.set_report_date(today.into());
    window.set_hold_label("Keranjang 1".into());
    render_hold_slots(&window, &state.borrow());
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
    let active_path = path.clone();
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
            Request::AdjustStock {
                sku,
                change,
                movement_type,
                note,
            } => Response::Saved(
                adjust_stock_with_type(&mut db, &sku, change, &movement_type, &note)
                    .map(|stock| format!("Stok {sku} sekarang {stock}."))
                    .map_err(|error| error.to_string()),
            ),
            Request::Deactivate(sku) => Response::Saved(
                deactivate_product(&db, &sku)
                    .map(|()| format!("Produk {sku} dinonaktifkan."))
                    .map_err(|error| error.to_string()),
            ),
            Request::Quote {
                lines,
                discount,
                revision,
            } => Response::Quote {
                revision,
                result: quote_sale(&db, &lines, discount).map_err(|error| error.to_string()),
            },
            Request::Sell {
                lines,
                discount,
                paid,
                customer_id,
                payment_method,
            } => Response::Sale(
                create_sale_with_options(
                    &mut db,
                    &lines,
                    discount,
                    paid,
                    &SaleOptions {
                        customer_id,
                        payment_method,
                    },
                )
                .map_err(|error| error.to_string()),
            ),
            Request::Return {
                invoice,
                sku,
                quantity,
                note,
            } => {
                let result = receipt_details(&db, &invoice).and_then(|details| {
                    let mut remaining = quantity;
                    let mut lines = Vec::new();
                    for item in details.items.iter().filter(|item| item.sku == sku) {
                        let available = item.quantity - item.returned_quantity;
                        let returned = available.min(remaining);
                        if returned > 0 {
                            lines.push(ReturnLine {
                                transaction_item_id: item.id,
                                quantity: returned,
                            });
                            remaining -= returned;
                        }
                        if remaining == 0 {
                            break;
                        }
                    }
                    if remaining > 0 {
                        return Err(crate::PosError::InvalidInput(format!(
                            "Jumlah SKU {sku} melampaui jumlah tersisa di nota"
                        )));
                    }
                    return_items(&mut db, &invoice, &lines, &note)
                });
                Response::Returned(
                    result
                        .map(|receipt| {
                            format!(
                                "Retur {} berhasil dicatat sebesar Rp{}.",
                                receipt.invoice, receipt.amount
                            )
                        })
                        .map_err(|error| error.to_string()),
                )
            }
            Request::TransactionItems(invoice) => {
                let result = receipt_details(&db, &invoice)
                    .map(|details| {
                        details
                            .items
                            .iter()
                            .map(|item| {
                                format!(
                                    "{}: sisa {} dari {}",
                                    item.sku,
                                    item.quantity - item.returned_quantity,
                                    item.quantity
                                )
                            })
                            .collect::<Vec<_>>()
                            .join(" | ")
                    })
                    .map_err(|error| error.to_string());
                Response::TransactionItems { invoice, result }
            }
            Request::AddCustomer { name, phone, notes } => Response::Saved(
                add_customer(&db, &name, &phone, &notes)
                    .map(|id| format!("Pelanggan ditambahkan (ID {id})."))
                    .map_err(|error| error.to_string()),
            ),
            Request::Customers => {
                Response::Customers(list_customers(&db).map_err(|error| error.to_string()))
            }
            Request::CustomerPayment {
                customer_id,
                amount,
                note,
            } => Response::Saved(
                record_payment(&mut db, customer_id, amount, &note)
                    .map(|()| format!("Pembayaran kasbon pelanggan ID {customer_id} tersimpan."))
                    .map_err(|error| error.to_string()),
            ),
            Request::ExportTransactions(path, date) => {
                let result = transactions_csv(&db, date.as_deref())
                    .and_then(|content| save_csv(&path, &content).map(|()| path))
                    .map_err(|error| error.to_string());
                Response::Exported(result)
            }
            Request::ExportStock(path) => {
                let result = stock_csv(&db)
                    .and_then(|content| save_csv(&path, &content).map(|()| path))
                    .map_err(|error| error.to_string());
                Response::Exported(result)
            }
            Request::SaveReceipt { invoice, path } => {
                let result = receipt_details(&db, &invoice)
                    .map(|details| format_receipt(&details))
                    .and_then(|text| save_receipt(&path, &text).map(|()| path))
                    .map_err(|error| error.to_string());
                Response::ReceiptSaved(result)
            }
            Request::ReceiptText(invoice) => Response::ReceiptText(
                receipt_details(&db, &invoice)
                    .map(|details| format_receipt(&details))
                    .map_err(|error| error.to_string()),
            ),
            Request::Movements => {
                Response::Movements(stock_movements(&db, 50).map_err(|error| error.to_string()))
            }
            Request::SetPin(pin) => {
                Response::PinSet(set_pin(&db, &pin).map_err(|error| error.to_string()))
            }
            Request::VerifyPin(pin) => {
                Response::PinVerified(verify_pin(&db, &pin).map_err(|error| error.to_string()))
            }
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
            Request::Restore(source) => Response::Restored(
                restore_database(&mut db, source, &active_path).map_err(|error| error.to_string()),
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
                let mut state = state_ref.borrow_mut();
                state.search.clear();
                state.request_products();
                state.send(Request::Movements);
            } else if page == "reports" {
                let date = window.get_report_date().to_string();
                let mut state = state_ref.borrow_mut();
                queue_sensitive_request(
                    &window,
                    &mut state,
                    Request::Report(date),
                    "Masukkan PIN untuk membuka laporan sensitif",
                );
            } else if page == "customers" {
                state_ref.borrow().send(Request::Customers);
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
    window.on_hold_label_changed(move |label| {
        let mut state = state_ref.borrow_mut();
        state.hold_label = label.to_string();
        persist_active_hold(&mut state);
        if let Some(window) = weak.upgrade() {
            render_hold_slots(&window, &state);
        }
    });

    let weak = window.as_weak();
    let state_ref = Rc::clone(state);
    window.on_hold_switched(move |slot| {
        if let Some(window) = weak.upgrade() {
            let mut state = state_ref.borrow_mut();
            if slot >= 0 {
                switch_hold(&window, &mut state, slot as usize);
            }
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
            persist_active_hold(&mut state);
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
            persist_active_hold(&mut state);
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
            persist_active_hold(&mut state);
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
                    persist_active_hold(&mut state);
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
            persist_active_hold(&mut state);
            if let Some(window) = weak.upgrade() {
                render_hold_slots(&window, &state);
            }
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
            persist_active_hold(&mut state);
            if let Some(window) = weak.upgrade() {
                render_hold_slots(&window, &state);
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
                persist_active_hold(&mut state);
                if let Some(window) = weak.upgrade() {
                    render_hold_slots(&window, &state);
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
    window.on_checkout_requested(move |paid, discount, customer, method| {
        let parsed = parse_optional_nonnegative(&paid).and_then(|paid| {
            parse_optional_nonnegative(&discount).and_then(|discount| {
                let customer_id = if customer.trim().is_empty() {
                    Ok(None)
                } else {
                    customer
                        .trim()
                        .parse::<i64>()
                        .map(Some)
                        .map_err(|_| "ID pelanggan harus berupa angka.".to_owned())
                }?;
                Ok((paid, discount, customer_id, method.to_string()))
            })
        });
        match parsed {
            Ok((paid, discount, customer_id, payment_method)) => {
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
                persist_active_hold(&mut state);
                state.sale_pending = true;
                let queued = state.send(Request::Sell {
                    lines: state.cart.clone(),
                    discount,
                    paid,
                    customer_id,
                    payment_method,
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
            movement_type: "adjustment".into(),
            note: "Penyesuaian cepat dari daftar produk".into(),
        });
        if let Some(window) = weak.upgrade() {
            set_status(&window, "Menyesuaikan stok...", false);
        }
    });

    let weak = window.as_weak();
    let state_ref = Rc::clone(state);
    window.on_stock_adjustment_requested(move |change, movement_type, note| {
        let parsed = change
            .trim()
            .parse::<i64>()
            .map_err(|_| "Jumlah perubahan stok harus berupa angka.".to_owned());
        match parsed {
            Ok(change) => {
                if let Some(window) = weak.upgrade() {
                    let sku = window.get_selected_sku().to_string();
                    if sku.trim().is_empty() {
                        set_status(&window, "Pilih produk terlebih dahulu.", true);
                        return;
                    }
                    state_ref.borrow().send(Request::AdjustStock {
                        sku,
                        change,
                        movement_type: movement_type.to_string(),
                        note: note.to_string(),
                    });
                    set_status(&window, "Mencatat mutasi dan memperbarui stok...", false);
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
        if let Some(window) = weak.upgrade() {
            let mut state = state_ref.borrow_mut();
            queue_sensitive_request(
                &window,
                &mut state,
                Request::Report(date),
                "Masukkan PIN untuk melihat laporan dan laba",
            );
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
        if let Some(window) = weak.upgrade() {
            let mut state = state_ref.borrow_mut();
            queue_sensitive_request(
                &window,
                &mut state,
                Request::Backup(PathBuf::from(folder.to_string())),
                "Masukkan PIN untuk membuat backup",
            );
        }
    });

    let weak = window.as_weak();
    window.on_restore_requested(move |path| {
        if let Some(window) = weak.upgrade() {
            window.set_confirm_restore_path(path);
        }
    });

    let weak = window.as_weak();
    let state_ref = Rc::clone(state);
    window.on_restore_confirmed(move |path| {
        if let Some(window) = weak.upgrade() {
            let mut state = state_ref.borrow_mut();
            queue_sensitive_request(
                &window,
                &mut state,
                Request::Restore(PathBuf::from(path.to_string())),
                "Masukkan PIN untuk memulihkan backup",
            );
        }
    });

    let weak = window.as_weak();
    let state_ref = Rc::clone(state);
    window.on_return_requested(move |invoice, sku, quantity, note| {
        let parsed = quantity
            .trim()
            .parse::<i64>()
            .map_err(|_| "Jumlah retur harus berupa integer positif.".to_owned());
        match parsed {
            Ok(quantity) if quantity > 0 => {
                if let Some(window) = weak.upgrade() {
                    let mut state = state_ref.borrow_mut();
                    queue_sensitive_request(
                        &window,
                        &mut state,
                        Request::Return {
                            invoice: invoice.to_string(),
                            sku: sku.to_string(),
                            quantity,
                            note: note.to_string(),
                        },
                        "Masukkan PIN untuk memproses retur",
                    );
                }
            }
            Ok(_) => {
                if let Some(window) = weak.upgrade() {
                    set_status(&window, "Jumlah retur harus lebih dari nol.", true);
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
    window.on_transaction_selected(move |invoice| {
        state_ref
            .borrow()
            .send(Request::TransactionItems(invoice.to_string()));
        if let Some(window) = weak.upgrade() {
            set_status(&window, "Memuat item dan sisa kuantitas nota...", false);
        }
    });

    let weak = window.as_weak();
    let state_ref = Rc::clone(state);
    window.on_customer_created(move |name, phone, notes| {
        state_ref.borrow().send(Request::AddCustomer {
            name: name.to_string(),
            phone: phone.to_string(),
            notes: notes.to_string(),
        });
        if let Some(window) = weak.upgrade() {
            set_status(&window, "Menyimpan pelanggan...", false);
        }
    });

    let weak = window.as_weak();
    let state_ref = Rc::clone(state);
    window.on_customer_payment_requested(move |customer_id, amount, note| {
        let parsed = customer_id
            .trim()
            .parse::<i64>()
            .map_err(|_| "ID pelanggan tidak valid.".to_owned())
            .and_then(|id| {
                parse_nonnegative(&amount)
                    .map(|amount| (id, amount))
                    .map_err(|error| error)
            });
        match parsed {
            Ok((customer_id, amount)) => {
                state_ref.borrow().send(Request::CustomerPayment {
                    customer_id,
                    amount,
                    note: note.to_string(),
                });
                if let Some(window) = weak.upgrade() {
                    set_status(&window, "Mencatat pembayaran kasbon...", false);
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
    window.on_export_requested(move |kind, path| {
        let path = PathBuf::from(path.to_string());
        let request = match kind.as_str() {
            "transactions" => Some(Request::ExportTransactions(path, None)),
            "stock" => Some(Request::ExportStock(path)),
            _ => None,
        };
        if let Some(request) = request {
            state_ref.borrow().send(request);
            if let Some(window) = weak.upgrade() {
                set_status(&window, "Mengekspor CSV...", false);
            }
        } else if let Some(window) = weak.upgrade() {
            set_status(&window, "Jenis ekspor tidak dikenal.", true);
        }
    });

    let weak = window.as_weak();
    let state_ref = Rc::clone(state);
    window.on_receipt_save_requested(move |path| {
        let state = state_ref.borrow();
        if state.last_invoice.is_empty() {
            if let Some(window) = weak.upgrade() {
                set_status(&window, "Belum ada nota untuk disimpan.", true);
            }
            return;
        }
        state.send(Request::SaveReceipt {
            invoice: state.last_invoice.clone(),
            path: PathBuf::from(path.to_string()),
        });
    });

    let weak = window.as_weak();
    window.on_receipt_copy_requested(move || {
        if let Some(window) = weak.upgrade() {
            let text = window.get_receipt_text().to_string();
            if text.trim().is_empty() {
                set_status(&window, "Struk belum tersedia untuk disalin.", true);
                return;
            }
            match arboard::Clipboard::new().and_then(|mut clipboard| clipboard.set_text(text)) {
                Ok(()) => set_status(&window, "Struk disalin ke clipboard.", false),
                Err(error) => set_status(&window, &format!("Gagal menyalin struk: {error}"), true),
            }
        }
    });

    let weak = window.as_weak();
    let state_ref = Rc::clone(state);
    window.on_pin_save_requested(move |pin| {
        if let Some(window) = weak.upgrade() {
            let mut state = state_ref.borrow_mut();
            queue_sensitive_request(
                &window,
                &mut state,
                Request::SetPin(pin.to_string()),
                "Masukkan PIN lama (kosong bila belum diatur)",
            );
        }
    });

    let weak = window.as_weak();
    let state_ref = Rc::clone(state);
    window.on_pin_submitted(move |pin| {
        if state_ref.borrow().pending_sensitive_request.is_some() {
            state_ref.borrow().send(Request::VerifyPin(pin.to_string()));
            if let Some(window) = weak.upgrade() {
                window.set_pin_dialog_open(false);
                set_status(&window, "Memeriksa PIN...", false);
            }
        }
    });

    let weak = window.as_weak();
    let state_ref = Rc::clone(state);
    window.on_pin_cancelled(move || {
        state_ref.borrow_mut().pending_sensitive_request = None;
        if let Some(window) = weak.upgrade() {
            window.set_pin_dialog_open(false);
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
                    queue_sensitive_request(
                        window,
                        state,
                        Request::Report(window.get_report_date().to_string()),
                        "Masukkan PIN untuk melihat laporan dan laba",
                    );
                } else if window.get_page() == "customers" {
                    state.send(Request::Customers);
                } else if window.get_page() == "products" {
                    state.send(Request::Movements);
                }
            }
            Err(error) => set_status(window, &error, true),
        },
        Response::Quote { revision, result } if revision == state.quote_revision => match result {
            Ok(quote) => {
                state.quote = Some(quote);
                render_cart(window, state);
            }
            Err(error) => set_status(window, &error, true),
        },
        Response::Quote { .. } => {}
        Response::Sale(result) => match result {
            Ok(receipt) => {
                state.sale_pending = false;
                window.set_checkout_busy(false);
                state.last_invoice = receipt.invoice.clone();
                window.set_last_invoice(receipt.invoice.clone().into());
                window.set_receipt_ready(false);
                state.send(Request::ReceiptText(receipt.invoice.clone()));
                window.set_receipt_text(
                    format!(
                        "Nota {} · total {} · bayar {} · {} {}",
                        receipt.invoice,
                        money(receipt.quote.total),
                        money(receipt.paid),
                        if receipt.amount_due > 0 {
                            "sisa kasbon"
                        } else {
                            "kembali"
                        },
                        money(if receipt.amount_due > 0 {
                            receipt.amount_due
                        } else {
                            receipt.change
                        })
                    )
                    .into(),
                );
                state.cart.clear();
                state.quote = None;
                state.transaction_discount = 0;
                state.payment = 0;
                persist_active_hold(state);
                window.set_transaction_discount_text("0".into());
                window.set_payment_text("".into());
                window.set_search_text("".into());
                state.search.clear();
                render_cart(window, state);
                render_hold_slots(window, state);
                set_status(window, "Transaksi berhasil disimpan.", false);
                state.request_products();
                state.send(Request::Customers);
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
        Response::Returned(result) => match result {
            Ok(message) => {
                set_status(window, &message, false);
                state.request_products();
                state.send(Request::Movements);
                let invoice = window.get_return_invoice().to_string();
                if !invoice.is_empty() {
                    state.send(Request::TransactionItems(invoice));
                }
                state.send(Request::Report(window.get_report_date().to_string()));
            }
            Err(error) => set_status(window, &error, true),
        },
        Response::TransactionItems { invoice, result } => {
            if invoice == window.get_return_invoice().as_str() {
                match result {
                    Ok(items) => window.set_returnable_items(items.into()),
                    Err(error) => set_status(window, &error, true),
                }
            }
        }
        Response::Customers(result) => match result {
            Ok(customers) => {
                let rows = customers
                    .into_iter()
                    .map(|customer| CustomerRow {
                        id: customer.id.to_string().into(),
                        name: customer.name.into(),
                        phone: customer.phone.into(),
                        balance_due: money(customer.balance_due).into(),
                    })
                    .collect::<Vec<_>>();
                window.set_customer_rows(ModelRc::new(VecModel::from(rows)));
            }
            Err(error) => set_status(window, &error, true),
        },
        Response::Exported(result) => match result {
            Ok(path) => set_status(
                window,
                &format!("CSV berhasil disimpan: {}", path.display()),
                false,
            ),
            Err(error) => set_status(window, &format!("Ekspor CSV gagal: {error}"), true),
        },
        Response::ReceiptSaved(result) => match result {
            Ok(path) => set_status(
                window,
                &format!("Struk berhasil disimpan: {}", path.display()),
                false,
            ),
            Err(error) => set_status(window, &format!("Simpan struk gagal: {error}"), true),
        },
        Response::ReceiptText(result) => match result {
            Ok(text) => {
                window.set_receipt_text(text.into());
                window.set_receipt_ready(true);
            }
            Err(error) => set_status(window, &error, true),
        },
        Response::Movements(result) => match result {
            Ok(movements) => {
                let rows = movements
                    .into_iter()
                    .map(|movement| MovementRow {
                        sku: movement.sku.into(),
                        movement_type: movement.movement_type.into(),
                        delta_qty: movement.delta_qty.to_string().into(),
                        stock_before: movement.stock_before.to_string().into(),
                        stock_after: movement.stock_after.to_string().into(),
                        note: movement.note.into(),
                        created_at: movement.created_at.into(),
                    })
                    .collect::<Vec<_>>();
                window.set_movement_rows(ModelRc::new(VecModel::from(rows)));
            }
            Err(error) => set_status(window, &error, true),
        },
        Response::PinSet(result) => match result {
            Ok(()) => set_status(window, "PIN aksi sensitif berhasil diperbarui.", false),
            Err(error) => set_status(window, &error, true),
        },
        Response::PinVerified(result) => {
            window.set_pin_dialog_open(false);
            match result {
                Ok(true) => {
                    if let Some(request) = state.pending_sensitive_request.take() {
                        state.send(request);
                        set_status(window, "PIN diterima; memproses aksi...", false);
                    }
                }
                Ok(false) => {
                    state.pending_sensitive_request = None;
                    set_status(window, "PIN salah. Aksi dibatalkan.", true);
                }
                Err(error) => {
                    state.pending_sensitive_request = None;
                    set_status(window, &error, true);
                }
            }
        }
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
        Response::Restored(result) => match result {
            Ok(()) => {
                set_status(window, "Database berhasil dipulihkan dari backup.", false);
                state.search.clear();
                state.request_products();
                state.send(Request::Movements);
                state.send(Request::Customers);
                state.send(Request::Report(window.get_report_date().to_string()));
            }
            Err(error) => set_status(window, &format!("Pemulihan gagal: {error}"), true),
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
