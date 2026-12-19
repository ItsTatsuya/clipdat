//! Updates: looks for a newer release on GitHub, downloads its installer, checks it and runs it.

use std::{
    io::{Read, Write},
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicU32, Ordering::Relaxed},
        Arc,
    },
    time::Duration,
};

use anyhow::{anyhow, bail, Context, Result};
use serde::Deserialize;
use sha2::{Digest, Sha256};

use crate::channel::{NIGHTLY, SETUP, VERSION};

pub const RELEASES: &str = "https://github.com/ItsTatsuya/clipdat/releases";
/// GitHub's newest release that isn't marked as a pre-release. Every stable version out there asks
/// this, so a nightly must always be marked as one (`scripts/release.ps1` sees to that).
const LATEST: &str = "https://api.github.com/repos/ItsTatsuya/clipdat/releases/latest";
/// All of them, for the nightly.
const ALL: &str = "https://api.github.com/repos/ItsTatsuya/clipdat/releases?per_page=100";
/// Far more than an installer takes. Keeps a wrong answer from filling the disk.
const MAX_SIZE: u64 = 1 << 30;

#[derive(Clone, Debug, PartialEq)]
pub struct Update {
    pub version: String,
    url: String,
    size: u64,
    sha256: String,
}

#[derive(Deserialize)]
struct Release {
    tag_name: String,
    #[serde(default)]
    draft: bool,
    #[serde(default)]
    prerelease: bool,
    assets: Vec<Asset>,
}

#[derive(Deserialize)]
struct Asset {
    name: String,
    size: u64,
    digest: Option<String>,
    browser_download_url: String,
}

/// Dev builds can be pointed at another server, to try an update without a release.
fn test_server() -> Option<String> {
    cfg!(debug_assertions).then(|| std::env::var("CLIPDAT_UPDATE_URL").ok()).flatten()
}

fn agent() -> ureq::Agent {
    use ureq::tls::{RootCerts, TlsConfig, TlsProvider};
    ureq::Agent::config_builder()
        .https_only(test_server().is_none())
        .user_agent("Clipdat")
        .timeout_connect(Some(Duration::from_secs(15)))
        .timeout_recv_response(Some(Duration::from_secs(30)))
        .timeout_recv_body(Some(Duration::from_secs(30 * 60)))
        // Windows' own TLS and certificates.
        .tls_config(TlsConfig::builder().provider(TlsProvider::NativeTls).root_certs(RootCerts::PlatformVerifier).build())
        .build()
        .into()
}

/// "v1.2.3" or "v1.2.3-nightly.202612191430" as numbers that compare in the right order.
type Number = ([u32; 3], Option<u64>);

fn parse(version: &str) -> Option<Number> {
    let version = version.trim().trim_start_matches('v');
    let (version, made) = match version.split_once("-nightly.") {
        Some((v, made)) => (v, Some(made.parse().ok()?)),
        None => (version, None),
    };
    let mut n = version.split('.').map(|p| p.parse().ok());
    let v = [n.next()??, n.next()??, n.next()??];
    n.next().is_none().then_some((v, made))
}

/// Whether `version` is newer than `cur`. The two kinds never replace each other.
fn newer(version: &str, cur: &str) -> bool {
    parse(version).zip(parse(cur)).is_some_and(|(new, cur)| new.1.is_some() == cur.1.is_some() && new > cur)
}

pub fn is_newer(version: &str) -> bool {
    newer(version, VERSION)
}

/// The nightly to look at: the newest one that is out.
fn newest_nightly(all: Vec<Release>) -> Option<Release> {
    let of = |r: &Release| parse(&r.tag_name).filter(|n| n.1.is_some());
    all.into_iter().filter(|r| r.prerelease && !r.draft && of(r).is_some()).max_by_key(of)
}

/// Finds the installer of a release, if that's newer than this version.
fn pick(r: Release) -> Result<Option<Update>> {
    if !is_newer(&r.tag_name) {
        return Ok(None);
    }
    let version = r.tag_name.trim().trim_start_matches('v').to_string();
    let name = format!("{SETUP}{version}.exe");
    let a = r.assets.into_iter().find(|a| a.name == name).ok_or_else(|| anyhow!("version {version} has no installer"))?;
    let sha256 = a.digest.as_deref().and_then(|d| d.strip_prefix("sha256:")).unwrap_or_default().to_ascii_lowercase();
    if sha256.len() != 64 || !sha256.bytes().all(|b| b.is_ascii_hexdigit()) {
        bail!("version {version} has no checksum");
    }
    if a.size == 0 || a.size > MAX_SIZE {
        bail!("version {version} has an unexpected size");
    }
    if test_server().is_none() && !a.browser_download_url.starts_with(&format!("{RELEASES}/download/")) {
        bail!("version {version} is in an unexpected place");
    }
    Ok(Some(Update { version, url: a.browser_download_url, size: a.size, sha256 }))
}

/// The newest release, or `None` if this is it.
pub async fn check() -> Result<Option<Update>> {
    tokio::task::spawn_blocking(|| {
        let url = test_server().unwrap_or_else(|| if NIGHTLY { ALL } else { LATEST }.into());
        let body = agent().get(&url).header("Accept", "application/vnd.github+json").call()?.into_body().read_to_string()?;
        if NIGHTLY {
            return newest_nightly(serde_json::from_str(&body).context("unexpected answer")?).map_or(Ok(None), pick);
        }
        pick(serde_json::from_str(&body).context("unexpected answer")?)
    })
    .await?
}

fn folder() -> PathBuf {
    super::settings::cache_dir().join("update")
}

fn hex(hash: impl AsRef<[u8]>) -> String {
    hash.as_ref().iter().map(|b| format!("{b:02x}")).collect()
}

/// Copies an installer to `file`, which only gets its name once everything in it is right.
fn save(u: &Update, mut from: impl Read, file: &Path, percent: &AtomicU32) -> Result<()> {
    let part = file.with_extension("part");
    let result = (|| {
        let mut out = std::fs::File::create(&part)?;
        let (mut hash, mut got, mut buf) = (Sha256::new(), 0u64, vec![0u8; 1 << 16]);
        loop {
            let n = from.read(&mut buf)?;
            if n == 0 {
                break;
            }
            got += n as u64;
            if got > u.size {
                bail!("the download is bigger than it should be");
            }
            hash.update(&buf[..n]);
            out.write_all(&buf[..n])?;
            percent.store((got * 100 / u.size) as u32, Relaxed);
        }
        out.sync_all()?;
        if got != u.size {
            bail!("the download stopped early");
        }
        if hex(hash.finalize()) != u.sha256 {
            bail!("the download is damaged");
        }
        drop(out);
        std::fs::rename(&part, file)?;
        Ok(())
    })();
    if result.is_err() {
        let _ = std::fs::remove_file(&part);
    }
    result
}

/// Deletes the installer this version came from.
pub fn clean_up() {
    let _ = std::fs::remove_dir_all(folder());
}

/// Downloads the installer and checks it against the release's checksum.
pub async fn download(u: Update, percent: Arc<AtomicU32>) -> Result<PathBuf> {
    tokio::task::spawn_blocking(move || {
        let dir = folder();
        // Whatever was there before is from an older or an interrupted update.
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir)?;
        let file = dir.join(format!("{SETUP}{}.exe", u.version));
        let body = agent().get(&u.url).call()?.into_body();
        save(&u, body.into_reader(), &file, &percent)?;
        Ok(file)
    })
    .await?
}

/// Whether the installer put this copy here. The portable version is updated by hand.
pub fn installed() -> bool {
    // Asked with every redraw while there's an update.
    static INSTALLED: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *INSTALLED.get_or_init(|| std::env::current_exe().ok().and_then(|p| Some(p.parent()?.join("unins000.exe").is_file())).unwrap_or(false))
}

/// Starts the installer. It replaces this version and opens the new one, so Clipdat has to quit now.
pub fn install(setup: &Path) -> Result<()> {
    // /RELAUNCH is our own, see installer/clipdat.iss.
    std::process::Command::new(setup).args(["/SILENT", "/SUPPRESSMSGBOXES", "/NORESTART", "/RELAUNCH=1"]).spawn()?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A version no build has, of the kind this one is.
    const FAR: &str = if NIGHTLY { "999.0.0-nightly.1" } else { "999.0.0" };

    fn release(tag: &str, digest: Option<String>, url: &str) -> Release {
        let name = format!("{SETUP}{}.exe", tag.trim_start_matches('v'));
        Release { tag_name: tag.into(), draft: false, prerelease: NIGHTLY, assets: vec![Asset { name, size: 5, digest, browser_download_url: url.into() }] }
    }

    #[test]
    fn versions_compare_as_numbers() {
        assert!(parse("v0.10.0") > parse("0.9.9"));
        assert!(is_newer(FAR) && !is_newer(VERSION) && !is_newer("v0.0.1"));
        for bad in ["", "v1", "1.2", "1.2.3.4", "1.2.3-beta", "1.2.3-nightly.", "1.2.3-nightly.x", "latest"] {
            assert!(!newer(bad, "0.0.1") && !newer(bad, "0.0.1-nightly.1"), "{bad}");
        }
    }

    #[test]
    fn stable_and_nightly_never_replace_each_other() {
        assert!(newer("v1.2.0", "1.1.0") && newer("v1.2.0-nightly.202612200000", "1.2.0-nightly.202612191430"));
        assert!(newer("v1.3.0-nightly.1", "1.2.0-nightly.202612191430"), "the version counts first");
        assert!(!newer("v9.0.0-nightly.202612200000", "1.1.0"));
        assert!(!newer("v9.0.0", "1.2.0-nightly.202612191430"));
    }

    #[test]
    fn the_newest_nightly_is_found_in_any_order() {
        let r = |tag: &str, prerelease, draft| Release { tag_name: tag.into(), draft, prerelease, assets: Vec::new() };
        let all = vec![
            r("v2.0.0", false, false),
            r("v1.2.0-nightly.5", true, false),
            r("v1.2.0-nightly.7", true, false),
            r("v1.2.0-nightly.6", true, false),
            r("v1.2.0-nightly.9", true, true),
            r("v1.2.0-nightly.8", false, false),
            r("v3.0.0-beta", true, false),
        ];
        assert_eq!(newest_nightly(all).unwrap().tag_name, "v1.2.0-nightly.7");
        assert!(newest_nightly(vec![r("v2.0.0", false, false)]).is_none());
    }

    #[test]
    fn only_a_checked_installer_from_our_releases_is_picked() {
        let sum = || Some(format!("sha256:{}", "a".repeat(64)));
        let tag = format!("v{FAR}");
        let ok = format!("{RELEASES}/download/{tag}/{SETUP}{FAR}.exe");
        assert_eq!(pick(release(&tag, sum(), &ok)).unwrap().unwrap().version, FAR);
        assert!(pick(release("v0.0.1", None, &ok)).unwrap().is_none());
        assert!(pick(release(&tag, None, &ok)).is_err());
        assert!(pick(release(&tag, Some("sha256:12".into()), &ok)).is_err());
        assert!(pick(release(&tag, sum(), "https://example.com/setup.exe")).is_err());
        assert!(pick(Release { assets: Vec::new(), ..release(&tag, sum(), &ok) }).is_err());
    }

    #[test]
    fn damaged_downloads_are_thrown_away() {
        let dir = std::env::temp_dir().join(format!("clipdat-update-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let (file, percent) = (dir.join("setup.exe"), AtomicU32::new(0));
        let u = Update { version: "1.0.0".into(), url: String::new(), size: 5, sha256: hex(Sha256::digest(b"hello")) };
        for bad in [&b"hell"[..], b"hello!", b"jello"] {
            assert!(save(&u, bad, &file, &percent).is_err());
            assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 0);
        }
        save(&u, &b"hello"[..], &file, &percent).unwrap();
        assert_eq!((std::fs::read(&file).unwrap(), percent.load(Relaxed)), (b"hello".to_vec(), 100));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
