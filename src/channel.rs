//! Stable or nightly. The nightly is an app of its own: it installs next to the stable one and shares
//! nothing with it that it could break (settings, caches, file types, updates). `build.rs` decides
//! which this is, from what `scripts/package.ps1` asks for.

/// "1.2.3", or "1.2.3-nightly.202612191430" (when it was made, UTC).
pub const VERSION: &str = env!("CLIPDAT_VERSION");
pub const NIGHTLY: bool = matches!(env!("CLIPDAT_CHANNEL").as_bytes(), b"nightly");

const fn pick(stable: &'static str, nightly: &'static str) -> &'static str {
    if NIGHTLY { nightly } else { stable }
}

/// What it's called, also in Windows' list of apps and the names of its folders.
pub const NAME: &str = pick("Clipdat", "Clipdat Nightly");
/// `NAME` in a web address.
pub const NAME_URL: &str = pick("Clipdat", "Clipdat%20Nightly");
/// The installer's name, before its version.
pub const SETUP: &str = pick("Clipdat-Setup-", "Clipdat-Nightly-Setup-");
/// Registry names, the same as in `installer/clipdat.iss`.
pub const PROG_ID: &str = pick("Clipdat.Video", "ClipdatNightly.Video");
pub const EXE: &str = pick("clipdat.exe", "clipdat-nightly.exe");
/// Where later launches hand over their file. Dev builds have their own, so they run next to an
/// installed Clipdat.
pub const PIPE: &str = if cfg!(debug_assertions) {
    r"\\.\pipe\clipdat-instance-dev"
} else {
    pick(r"\\.\pipe\clipdat-instance", r"\\.\pipe\clipdat-instance-nightly")
};

#[cfg(test)]
mod tests {
    use super::*;

    /// Settings, file types and updates of every installed Clipdat depend on these.
    #[test]
    fn the_stable_names_never_change() {
        if !NIGHTLY {
            assert_eq!((NAME, SETUP, PROG_ID, EXE), ("Clipdat", "Clipdat-Setup-", "Clipdat.Video", "clipdat.exe"));
            assert!(!VERSION.contains('-'));
        }
    }

    #[test]
    fn the_installer_uses_the_same_names() {
        let iss = include_str!("../installer/clipdat.iss");
        let part = iss.split("#ifdef Nightly").nth(1).unwrap().split("#endif").next().unwrap();
        let (nightly, stable) = part.split_once("#else").unwrap();
        let part = if NIGHTLY { nightly } else { stable };
        for (name, value) in [("App", NAME), ("AppUrlName", NAME_URL), ("Exe", EXE), ("ProgId", PROG_ID), ("Setup", SETUP.trim_end_matches('-'))] {
            assert!(part.contains(&format!("#define {name} \"{value}\"")), "{name}");
        }
        assert!(stable.contains("{F9513460-C78E-4272-9DF7-B0CD66C92EB3}") && !nightly.contains("F9513460"));
    }
}
