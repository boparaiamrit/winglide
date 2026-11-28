//! Embed assets/winglide.ico as Windows icon resource 1 so Explorer, Taskbar,
//! Alt-Tab, Start Menu, and shortcuts display WinGlide's icon.

fn main() {
    println!("cargo:rerun-if-changed=assets/winglide.ico");
    println!("cargo:rerun-if-changed=build.rs");
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
        return;
    }
    let mut res = winresource::WindowsResource::new();
    res.set_icon("assets/winglide.ico")
        .set("ProductName", "WinGlide")
        .set(
            "FileDescription",
            "WinGlide — Multi-Laptop Windows Keyboard & Mouse Bridge",
        )
        .set("CompanyName", "Amritpal Singh");
    if let Err(e) = res.compile() {
        println!("cargo:warning=winglide icon embedding skipped: {e}");
    }
}
