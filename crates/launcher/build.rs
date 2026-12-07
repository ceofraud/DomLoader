//! Gives DomLoader.com the app's icon and name in Explorer and Task Manager.

fn main() {
    println!("cargo:rerun-if-changed=../../assets/icon.ico");
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        winresource::WindowsResource::new()
            .set_icon("../../assets/icon.ico")
            .set("FileDescription", "DomLoader")
            .set("ProductName", "DomLoader")
            .set("OriginalFilename", "DomLoader.com")
            .compile()
            .expect("failed to embed assets/icon.ico into the launcher's resources");
    }
}
