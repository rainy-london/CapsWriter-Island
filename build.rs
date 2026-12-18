fn main() {
    println!("cargo:rerun-if-changed=assets/icon.ico");
    println!("cargo:rerun-if-changed=app.manifest");

    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        let mut res = winres::WindowsResource::new();
        if std::path::Path::new("assets/icon.ico").exists() {
            res.set_icon("assets/icon.ico");
        }
        if std::path::Path::new("app.manifest").exists() {
            res.set_manifest_file("app.manifest");
        }
        res.set("ProductName", "CapsWriter-Island");
        res.set(
            "FileDescription",
            "Minimalist Dynamic Island HUD for CapsWriter-Offline",
        );
        res.set("LegalCopyright", "MIT License");
        res.compile().expect("Failed to compile Windows resources");
    }
}
