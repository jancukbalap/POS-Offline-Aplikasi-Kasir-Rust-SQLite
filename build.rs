fn main() {
    println!("cargo:rerun-if-changed=ui/main.slint");
    if std::env::var_os("CARGO_FEATURE_GUI").is_some() {
        slint_build::compile("ui/main.slint").expect("failed to compile Slint UI");
    }
}
