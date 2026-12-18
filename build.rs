/// Cargo only warns when a `[patch]` no longer matches (after a GPUI upgrade), but without the
/// first the whole UI is hidden behind the video, without the second it draws all the time, and
/// without the third the window's buttons stop working while a video plays. A crate
/// that comes from a path has no `source` in the lockfile.
fn check_gpui_patch() {
    println!("cargo:rerun-if-changed=Cargo.lock");
    let lock = std::fs::read_to_string("Cargo.lock").unwrap_or_default().replace('\r', "");
    for name in ["gpui_renderer_d3d11", "gpui_platform_windows", "gpui"] {
        let patched = lock.split("[[package]]").filter(|p| p.contains(&format!("name = \"{name}\""))).all(|p| !p.contains("source = "));
        assert!(patched, "vendor/{name} is not in use: update it (docs/DEVELOPMENT.md, \"Upgrading GPUI\")");
    }
}

fn main() {
    check_gpui_patch();
    // Exe icon (Explorer, taskbar).
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        let mut res = winresource::WindowsResource::new();
        res.set_icon("assets/icon.ico");
        res.set("ProductName", "Clipdat");
        res.set("FileDescription", "Clipdat - video player and clipper");
        if let Err(e) = res.compile() {
            println!("cargo:warning=icon resource not embedded: {e}");
        }
    }
    println!("cargo:rerun-if-changed=assets/icon.ico");
}
