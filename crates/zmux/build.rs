fn main() {
    println!("cargo:rerun-if-changed=assets/zmux.ico");
    println!("cargo:rerun-if-changed=assets/zmux.rc");
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        // Embed the warm Architectural L app icon (taskbar, Alt+Tab, Explorer). A missing
        // resource compiler must never break the build, so failures only lose the icon.
        if let Err(e) =
            embed_resource::compile("assets/zmux.rc", embed_resource::NONE).manifest_optional()
        {
            println!("cargo:warning=zmux.ico was not embedded: {e}");
        }
    }
}
