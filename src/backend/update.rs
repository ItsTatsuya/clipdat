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

pub const RELEASES: &str = "https://github.com/ItsTatsuya/clipdat/releases";
const LATEST: &str = "https://api.github.com/repos/ItsTatsuya/clipdat/releases/latest";
const VERSION: &str = env!("CARGO_PKG_VERSION");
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

/// "v1.2.3" as numbers that compare in the right order.
fn parse(version: &str) -> Option<[u32; 3]> {
    let mut n = version.trim().trim_start_matches('v').split('.').map(|p| p.parse().ok());
    let v = [n.next()??, n.next()??, n.next()??];
    n.next().is_none().then_some(v)
}

pub fn is_newer(version: &str) -> bool {
    parse(version).zip(parse(VERSION)).is_some_and(|(new, cur)| new > cur)
}

/// Finds the installer of a release, if that's newer than this version.
fn pick(r: Release) -> Result<Option<Update>> {
    if !is_newer(&r.tag_name) {
        return Ok(None);
    }
    let version = r.tag_name.trim().trim_start_matches('v').to_string();
    let name = format!("Clipdat-Setup-{version}.exe");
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
        let url = test_server().unwrap_or_else(|| LATEST.into());
        let body = agent().get(&url).header("Accept", "application/vnd.github+json").call()?.into_body().read_to_string()?;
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
        let file = dir.join(format!("Clipdat-Setup-{}.exe", u.version));
        let body = agent().get(&u.url).call()?.into_body();
        save(&u, body.into_reader(), &file, &percent)?;
        Ok(file)
    })
    .await?
}

/// Whether the installer put this copy here. The portable version is updated by hand.
pub fn installed() -> bool {
    std::env::current_exe().ok().and_then(|p| Some(p.parent()?.join("unins000.exe").is_file())).unwrap_or(false)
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

    fn release(tag: &str, digest: Option<String>, url: &str) -> Release {
        let name = format!("Clipdat-Setup-{}.exe", tag.trim_start_matches('v'));
        Release { tag_name: tag.into(), assets: vec![Asset { name, size: 5, digest, browser_download_url: url.into() }] }
    }

    #[test]
    fn versions_compare_as_numbers() {
        assert!(parse("v0.10.0") > parse("0.9.9"));
        assert!(is_newer("v999.0.0") && !is_newer(VERSION) && !is_newer("v0.0.1"));
        for bad in ["", "v1", "1.2", "1.2.3.4", "1.2.3-beta", "latest"] {
            assert!(!is_newer(bad), "{bad}");
        }
    }

    #[test]
    fn only_a_checked_installer_from_our_releases_is_picked() {
        let sum = || Some(format!("sha256:{}", "a".repeat(64)));
        let ok = format!("{RELEASES}/download/v999.0.0/Clipdat-Setup-999.0.0.exe");
        assert_eq!(pick(release("v999.0.0", sum(), &ok)).unwrap().unwrap().version, "999.0.0");
        assert!(pick(release("v0.0.1", None, &ok)).unwrap().is_none());
        assert!(pick(release("v999.0.0", None, &ok)).is_err());
        assert!(pick(release("v999.0.0", Some("sha256:12".into()), &ok)).is_err());
        assert!(pick(release("v999.0.0", sum(), "https://example.com/setup.exe")).is_err());
        assert!(pick(Release { tag_name: "v999.0.0".into(), assets: Vec::new() }).is_err());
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
