fn main() {
    if let Err(error) = pos_offline::gui::run() {
        eprintln!("POS GUI berhenti: {error}");
        std::process::exit(1);
    }
}
