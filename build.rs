fn main() {
    // Export dynamic symbols so direct libqsgepaper.so takeover mode can
    // interpose QImage constructors without requiring a separate C++ wrapper.
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("linux") {
        println!("cargo:rustc-link-arg=-Wl,--export-dynamic");
    }
}
