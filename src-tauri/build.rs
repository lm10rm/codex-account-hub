fn main() {
    tauri_build::build();
    // Make Tauri's application manifest available to the library test harness.
    #[cfg(windows)]
    println!(
        "cargo:rustc-link-search=native={}",
        std::env::var("OUT_DIR").unwrap()
    );
}
