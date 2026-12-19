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

/// Which Clipdat this is (`src/channel.rs`). Without `CLIPDAT_CHANNEL` it's the stable one, with the
/// version in Cargo.toml; `scripts/package.ps1` sets it, and a nightly's version, for a nightly.
fn channel() -> (bool, String) {
    for v in ["CLIPDAT_CHANNEL", "CLIPDAT_VERSION"] {
        println!("cargo:rerun-if-env-changed={v}");
    }
    let var = |v: &str| std::env::var(v).unwrap_or_default();
    let package = var("CARGO_PKG_VERSION");
    let (nightly, version) = match var("CLIPDAT_CHANNEL").as_str() {
        "" | "stable" => (false, package),
        // Made by hand, to try something: older than any that was released.
        "nightly" if var("CLIPDAT_VERSION").is_empty() => (true, format!("{package}-nightly.0")),
        "nightly" => (true, var("CLIPDAT_VERSION")),
        other => panic!("CLIPDAT_CHANNEL is \"{other}\": it can be stable or nightly"),
    };
    let well_formed = version.split_once("-nightly.").is_some_and(|(_, n)| n.parse::<u64>().is_ok());
    assert!(well_formed == nightly, "{version} isn't a version for this channel");
    println!("cargo:rustc-env=CLIPDAT_CHANNEL={}", if nightly { "nightly" } else { "stable" });
    println!("cargo:rustc-env=CLIPDAT_VERSION={version}");
    (nightly, version)
}

fn main() {
    check_gpui_patch();
    let (nightly, version) = channel();
    // Exe icon (Explorer, taskbar).
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        let mut res = winresource::WindowsResource::new();
        res.set_icon(if nightly { "assets/icon-nightly.ico" } else { "assets/icon.ico" });
        res.set("ProductName", if nightly { "Clipdat Nightly" } else { "Clipdat" });
        res.set("ProductVersion", &version);
        res.set("FileDescription", "Clipdat - video player and clipper");
        if let Err(e) = res.compile() {
            println!("cargo:warning=icon resource not embedded: {e}");
        }
    }
    println!("cargo:rerun-if-changed=assets/icon.ico");
    println!("cargo:rerun-if-changed=assets/icon-nightly.ico");
}
