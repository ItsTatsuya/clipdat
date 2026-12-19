//! Hardware detection: GPU names via DXGI, working encoders via 1-frame test encodes.
//!
//! Only NVIDIA's encoders are used, so only they are tested, and only with an NVIDIA card in the
//! machine. What the tests found is kept in the cache folder: the next start skips them until the
//! cards, ffmpeg or a week has passed (a driver update can add formats).

use std::{path::PathBuf, sync::OnceLock};

use serde::{Deserialize, Serialize};

use super::util::{sidecar, sidecar_cmd};

#[derive(Serialize, Deserialize, Clone, PartialEq, Debug)]
#[serde(rename_all = "camelCase")]
pub struct GpuInfo {
    pub adapters: Vec<String>,
    pub encoders: Vec<String>,
}

const CANDIDATES: &[&str] = &["h264_nvenc", "hevc_nvenc", "av1_nvenc"];

/// How long a remembered test result is trusted.
const KEEP_SECS: u64 = 7 * 24 * 3600;

#[cfg(windows)]
fn list_adapters() -> Vec<String> {
    use windows::Win32::Graphics::Dxgi::{CreateDXGIFactory1, IDXGIFactory1, DXGI_ADAPTER_FLAG_SOFTWARE};
    let mut out = Vec::new();
    unsafe {
        let Ok(f) = CreateDXGIFactory1::<IDXGIFactory1>() else { return out };
        let mut i = 0;
        while let Ok(a) = f.EnumAdapters1(i) {
            i += 1;
            if let Ok(d) = a.GetDesc1() {
                if d.Flags & (DXGI_ADAPTER_FLAG_SOFTWARE.0 as u32) != 0 {
                    continue;
                }
                let n = d.Description.iter().position(|c| *c == 0).unwrap_or(d.Description.len());
                let name = String::from_utf16_lossy(&d.Description[..n]);
                if !out.contains(&name) {
                    out.push(name);
                }
            }
        }
    }
    out
}

/// The graphics cards, looked up once.
pub fn adapters() -> &'static [String] {
    static ALL: OnceLock<Vec<String>> = OnceLock::new();
    ALL.get_or_init(list_adapters)
}

/// Whether CUDA (and NVENC) can be there at all. Without an NVIDIA card a CUDA attempt only
/// starts a process that fails.
pub fn has_nvidia() -> bool {
    adapters().iter().any(|a| a.to_lowercase().contains("nvidia"))
}

async fn works(enc: &'static str) -> bool {
    let Ok(mut c) = sidecar_cmd("ffmpeg") else { return false };
    c.args([
        "-hide_banner", "-loglevel", "error", "-f", "lavfi", "-i", "color=black:s=256x256:r=30",
        "-frames:v", "3", "-c:v", enc, "-f", "null", "-",
    ])
    .stdout(std::process::Stdio::null())
    .stderr(std::process::Stdio::null());
    matches!(tokio::time::timeout(std::time::Duration::from_secs(8), c.status()).await, Ok(Ok(s)) if s.success())
}

#[derive(Serialize, Deserialize)]
struct Remembered {
    /// The cards and the ffmpeg the result is for.
    key: String,
    /// Seconds since 1970, when it was tested.
    at: u64,
    info: GpuInfo,
}

fn file() -> PathBuf {
    super::settings::cache_dir().join("gpu.json")
}

/// What the result depends on: the cards, and the ffmpeg build (its size and date).
fn key(adapters: &[String]) -> String {
    let ffmpeg = sidecar("ffmpeg")
        .ok()
        .and_then(|p| std::fs::metadata(p).ok())
        .map(|m| format!("{}:{:?}", m.len(), m.modified().ok()))
        .unwrap_or_default();
    format!("{}|{ffmpeg}", adapters.join(";"))
}

fn now() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs())
}

pub async fn detect() -> GpuInfo {
    let adapters = tokio::task::spawn_blocking(|| adapters().to_vec()).await.unwrap_or_default();
    let key = key(&adapters);
    if let Ok(s) = tokio::fs::read_to_string(file()).await {
        if let Ok(r) = serde_json::from_str::<Remembered>(&s) {
            if r.key == key && now().saturating_sub(r.at) < KEEP_SECS {
                return r.info;
            }
        }
    }
    let mut encoders = Vec::new();
    if has_nvidia() {
        let tasks: Vec<_> = CANDIDATES.iter().map(|e| (e, tokio::spawn(works(e)))).collect();
        for (e, t) in tasks {
            if t.await.unwrap_or(false) {
                encoders.push(e.to_string());
            }
        }
    }
    let info = GpuInfo { adapters, encoders };
    // An NVIDIA card whose encoders all failed may only have been busy: test again next time.
    let doubtful = has_nvidia() && info.encoders.is_empty();
    if let Some(json) = (!doubtful).then(|| serde_json::to_string(&Remembered { key, at: now(), info: info.clone() }).ok()).flatten() {
        let _ = tokio::fs::create_dir_all(super::settings::cache_dir()).await;
        let _ = tokio::fs::write(file(), json).await;
    }
    info
}
