//! Gives the Windows program its icon.

fn main() {
    println!("cargo:rerun-if-changed=app-icon.ico");
    #[cfg(windows)]
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        winresource::WindowsResource::new()
            .set_icon("app-icon.ico")
            .set("ProductName", "Apple Music Rust")
            .set("FileDescription", "Apple Music Rust")
            .compile()
            .expect("program icon");
    }
}
