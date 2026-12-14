//! Probing, keyframe index and timeline thumbnails (ffprobe / ffmpeg sidecars).

use std::{
    hash::{Hash, Hasher},
    path::{Path, PathBuf},
};

use anyhow::{anyhow, Context, Result};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use tokio::io::{AsyncBufReadExt, AsyncReadExt, BufReader};

use super::util::{bind_to_job, sidecar_cmd};

#[derive(Serialize, Deserialize, Clone)]
#[serde(rename_all = "camelCase")]
pub struct AudioTrack {
    pub index: usize,
    pub title: String,
    pub codec: String,
    pub channels: u32,
    pub layout: String,
    pub sample_rate: u32,
}

#[derive(Serialize, Deserialize, Clone)]
#[serde(rename_all = "camelCase")]
pub struct MediaInfo {
    pub path: String,
    pub duration: f64,
    pub start: f64,
    pub width: u32,
    pub height: u32,
    pub fps: f64,
    pub vcodec: String,
    pub pix_fmt: String,
    pub hdr: bool,
    /// Stored sideways and turned by a display matrix (phone videos).
    pub rotated: bool,
    /// Width by height as shown, after rotation and with pixels that aren't square. 0 = unknown.
    pub aspect: f64,
    pub bitrate: u64,
    pub size: u64,
    pub container: String,
    pub audio: Vec<AudioTrack>,
}

fn rate(s: &str) -> f64 {
    let mut it = s.split('/');
    let n: f64 = it.next().and_then(|x| x.parse().ok()).unwrap_or(0.0);
    let d: f64 = it.next().and_then(|x| x.parse().ok()).unwrap_or(1.0);
    if d == 0.0 { 0.0 } else { n / d }
}

pub async fn probe(path: &str) -> Result<MediaInfo> {
    let out = sidecar_cmd("ffprobe")?
        .args(["-v", "error", "-print_format", "json", "-show_format", "-show_streams", path])
        .output()
        .await?;
    if !out.status.success() {
        return Err(anyhow!("ffprobe: {}", String::from_utf8_lossy(&out.stderr).trim()));
    }
    let j: Value = serde_json::from_slice(&out.stdout)?;
    let streams = j["streams"].as_array().cloned().unwrap_or_default();
    let fmt = &j["format"];
    let v = streams
        .iter()
        .find(|s| s["codec_type"] == "video" && s["disposition"]["attached_pic"] != 1)
        .ok_or_else(|| anyhow!("no video stream"))?;
    let num = |x: &Value| -> f64 {
        x.as_f64().or_else(|| x.as_str().and_then(|s| s.parse().ok())).unwrap_or(0.0)
    };
    let mut fps = rate(v["avg_frame_rate"].as_str().unwrap_or("0/1"));
    if !(1.0..=1000.0).contains(&fps) {
        fps = rate(v["r_frame_rate"].as_str().unwrap_or("0/1"));
    }
    let trc = v["color_transfer"].as_str().unwrap_or_default();
    let rotated = v["side_data_list"]
        .as_array()
        .is_some_and(|l| l.iter().any(|d| d["rotation"].as_f64().is_some_and(|r| (r.round() as i64).rem_euclid(180) == 90)));
    let audio = streams
        .iter()
        .filter(|s| s["codec_type"] == "audio")
        .enumerate()
        .map(|(i, s)| AudioTrack {
            index: i,
            // NVIDIA's recorder uses "name", OBS "title". The handler is usually just boilerplate.
            title: [&s["tags"]["title"], &s["tags"]["name"], &s["tags"]["handler_name"]]
                .into_iter()
                .filter_map(|t| t.as_str())
                .map(str::trim)
                .find(|t| !t.is_empty() && !t.to_ascii_lowercase().contains("handle"))
                .unwrap_or_default()
                .to_string(),
            codec: s["codec_name"].as_str().unwrap_or_default().to_string(),
            channels: s["channels"].as_u64().unwrap_or(0) as u32,
            layout: s["channel_layout"].as_str().unwrap_or_default().to_string(),
            sample_rate: num(&s["sample_rate"]) as u32,
        })
        .collect();
    let size = std::fs::metadata(path).map(|m| m.len()).unwrap_or(0);
    let duration = num(&fmt["duration"]).max(num(&v["duration"]));
    let mut bitrate = num(&fmt["bit_rate"]) as u64;
    if bitrate == 0 && duration > 0.0 {
        bitrate = (size as f64 * 8.0 / duration) as u64;
    }
    let (w, h) = (num(&v["width"]), num(&v["height"]));
    let sar = v["sample_aspect_ratio"].as_str().map_or(0.0, |s| rate(&s.replace(':', "/")));
    let aspect = if h > 0.0 { w / h * if sar > 0.0 { sar } else { 1.0 } } else { 0.0 };
    Ok(MediaInfo {
        aspect: if rotated && aspect > 0.0 { 1.0 / aspect } else { aspect },
        path: path.to_string(),
        duration,
        start: num(&fmt["start_time"]),
        width: v["width"].as_u64().unwrap_or(0) as u32,
        height: v["height"].as_u64().unwrap_or(0) as u32,
        fps,
        vcodec: v["codec_name"].as_str().unwrap_or_default().to_string(),
        pix_fmt: v["pix_fmt"].as_str().unwrap_or_default().to_string(),
        hdr: trc == "smpte2084" || trc == "arib-std-b67",
        rotated,
        bitrate,
        size,
        container: fmt["format_name"].as_str().unwrap_or_default().to_string(),
        audio,
    })
}

fn info_file(cache_root: &Path, path: &str) -> PathBuf {
    cache_root.join("posters").join(cache_key(path)).join("info.json")
}

/// What an earlier `probe_once` found out about this file, without waiting for ffprobe.
pub fn known(cache_root: &Path, path: &str) -> Option<MediaInfo> {
    serde_json::from_str(&std::fs::read_to_string(info_file(cache_root, path)).ok()?).ok()
}

/// `probe`, remembered per file.
pub async fn probe_once(cache_root: &Path, path: &str) -> Result<MediaInfo> {
    if let Some(i) = known(cache_root, path) {
        return Ok(i);
    }
    let file = info_file(cache_root, path);
    let info = probe(path).await?;
    if let (Some(dir), Ok(json)) = (file.parent(), serde_json::to_string(&info)) {
        if tokio::fs::create_dir_all(dir).await.is_ok() {
            let _ = tokio::fs::write(&file, json).await;
        }
    }
    Ok(info)
}

/// Presentation times of every video keyframe (reads packets only, no decoding).
pub async fn keyframes(path: &str) -> Result<Vec<f64>> {
    let mut child = sidecar_cmd("ffprobe")?
        .args([
            "-v", "error", "-select_streams", "v:0",
            "-show_entries", "packet=pts_time,flags", "-of", "csv=p=0", path,
        ])
        .stdout(std::process::Stdio::piped())
        .spawn()?;
    bind_to_job(&child);
    let mut lines = BufReader::new(child.stdout.take().unwrap()).lines();
    let mut out = Vec::new();
    while let Some(l) = lines.next_line().await? {
        let mut it = l.split(',');
        if let (Some(t), Some(f)) = (it.next(), it.next()) {
            if f.contains('K') {
                if let Ok(t) = t.parse::<f64>() {
                    out.push(t);
                }
            }
        }
    }
    child.wait().await?;
    out.sort_by(f64::total_cmp);
    out.dedup();
    Ok(out)
}

#[derive(Serialize, Deserialize, Clone)]
pub struct Thumb {
    pub t: f64,
    pub path: String,
}

fn cache_key(path: &str) -> String {
    let mut h = std::collections::hash_map::DefaultHasher::new();
    path.hash(&mut h);
    if let Ok(m) = std::fs::metadata(path) {
        m.len().hash(&mut h);
        if let Ok(t) = m.modified() {
            t.hash(&mut h);
        }
    }
    format!("{:016x}", h.finish())
}

/// Deletes all but the `keep` newest thumbnail folders, so the cache doesn't grow forever.
fn prune(root: &Path, keep: usize) {
    let Ok(dir) = std::fs::read_dir(root) else { return };
    let mut all: Vec<_> = dir.flatten().filter_map(|e| Some((e.metadata().ok()?.modified().ok()?, e.path()))).collect();
    all.sort_by_key(|(modified, _)| std::cmp::Reverse(*modified));
    for (_, old) in all.into_iter().skip(keep) {
        let _ = std::fs::remove_dir_all(old);
    }
}

/// The folders with pictures and waveforms inside the cache folder.
const CACHES: [&str; 3] = ["posters", "thumbs", "waves"];

/// Size of everything that was prepared for recordings, in bytes.
pub fn cache_size(cache_root: &Path) -> u64 {
    fn size(dir: &Path) -> u64 {
        let Ok(d) = std::fs::read_dir(dir) else { return 0 };
        d.flatten().filter_map(|e| Some((e.metadata().ok()?, e.path()))).map(|(m, p)| if m.is_dir() { size(&p) } else { m.len() }).sum()
    }
    CACHES.iter().map(|c| size(&cache_root.join(c))).sum()
}

/// Deletes it. It's made again when a recording is opened. `open` is in use right now and stays.
pub fn clear_cache(cache_root: &Path, open: Option<&str>) {
    let keep = open.map(cache_key);
    for dir in CACHES.iter().filter_map(|c| std::fs::read_dir(cache_root.join(c)).ok()) {
        for e in dir.flatten().filter(|e| Some(e.file_name().to_string_lossy().as_ref()) != keep.as_deref()) {
            let _ = std::fs::remove_dir_all(e.path());
        }
    }
}

/// A video on the start screen.
#[derive(Clone, Debug, PartialEq)]
pub struct Recording {
    pub path: String,
    pub modified: std::time::SystemTime,
    pub size: u64,
    /// Filled in by `poster`.
    pub duration: f64,
    pub tracks: usize,
    pub poster: Option<String>,
}

/// The newest `count` videos in `dir` and the folders directly inside it (recorders like to sort
/// by game). `skip` is where finished clips go.
pub fn recent(dir: &Path, skip: &Path, count: usize) -> Vec<Recording> {
    let is_video = |p: &Path| p.extension().and_then(|e| e.to_str()).is_some_and(|e| super::util::VIDEO_EXT.contains(&e.to_ascii_lowercase().as_str()));
    let mut out = Vec::new();
    let mut dirs = vec![(dir.to_path_buf(), 0)];
    while let Some((d, depth)) = dirs.pop() {
        let Ok(entries) = std::fs::read_dir(&d) else { continue };
        for e in entries.flatten() {
            let (Ok(m), p) = (e.metadata(), e.path()) else { continue };
            if m.is_dir() {
                if depth == 0 && p != skip {
                    dirs.push((p, 1));
                }
            } else if m.len() > 0 && is_video(&p) {
                if let Ok(modified) = m.modified() {
                    out.push(Recording { path: p.to_string_lossy().into_owned(), modified, size: m.len(), duration: 0.0, tracks: 0, poster: None });
                }
            }
        }
    }
    out.sort_by_key(|r| std::cmp::Reverse(r.modified));
    out.truncate(count);
    out
}

/// Adds a still from the middle of the video, and its length. Cached per file.
pub async fn poster(cache_root: &Path, mut r: Recording) -> Recording {
    let dir = cache_root.join("posters").join(cache_key(&r.path));
    let (pic, facts) = (dir.join("still.jpg"), dir.join("facts"));
    if let Ok(d) = tokio::fs::read_to_string(&facts).await {
        let mut d = d.split(' ');
        r.duration = d.next().and_then(|x| x.parse().ok()).unwrap_or(0.0);
        r.tracks = d.next().and_then(|x| x.parse().ok()).unwrap_or(0);
        r.poster = pic.exists().then(|| pic.to_string_lossy().into_owned());
        // So that opening it doesn't have to wait for this.
        let _ = probe_once(cache_root, &r.path).await;
        return r;
    }
    // Fails for a file that is still being recorded. It isn't cached then, so the next look retries.
    let Ok(info) = probe_once(cache_root, &r.path).await else { return r };
    (r.duration, r.tracks) = (info.duration, info.audio.len());
    if tokio::fs::create_dir_all(&dir).await.is_err() {
        return r;
    }
    let Ok(mut cmd) = sidecar_cmd("ffmpeg") else { return r };
    cmd.args(["-v", "error", "-y", "-skip_frame", "nokey", "-ss", &format!("{:.2}", info.duration / 2.0), "-i", &r.path])
        .args(["-an", "-sn", "-frames:v", "1", "-vf", "scale=-2:540", "-q:v", "4"])
        .arg(&pic)
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null());
    if let Ok(mut child) = cmd.spawn() {
        bind_to_job(&child);
        if child.wait().await.is_ok_and(|s| s.success()) && pic.exists() {
            r.poster = Some(pic.to_string_lossy().into_owned());
            let _ = tokio::fs::write(&facts, format!("{} {}", r.duration, r.tracks)).await;
            prune(&cache_root.join("posters"), 200);
        }
    }
    r
}

/// ~`count` evenly spaced thumbnails, decoded from keyframes only. Cached per file.
pub async fn thumbnails(cache_root: &Path, path: &str, duration: f64, count: u32, rotated: bool) -> Result<Vec<Thumb>> {
    let dir: PathBuf = cache_root.join("thumbs").join(cache_key(path));
    let index = dir.join("index.json");
    if let Ok(s) = tokio::fs::read_to_string(&index).await {
        if let Ok(v) = serde_json::from_str::<Vec<Thumb>>(&s) {
            if !v.is_empty() {
                return Ok(v);
            }
        }
    }
    let _ = tokio::fs::remove_dir_all(&dir).await;
    tokio::fs::create_dir_all(&dir).await?;
    let interval = (duration / count.max(1) as f64).max(0.5);
    let select = format!("select='isnan(prev_selected_t)+gte(t-prev_selected_t,{interval:.3})'");

    // Try the GPU path first, fall back to CPU decoding.
    let attempts: [(&[&str], String); 2] = [
        (
            &["-hwaccel", "cuda", "-hwaccel_output_format", "cuda"],
            format!("{select},scale_cuda=-2:108:format=nv12,hwdownload,format=nv12,showinfo"),
        ),
        (&[], format!("{select},scale=-2:108:flags=fast_bilinear,showinfo")),
    ];
    // GPU frames aren't auto-rotated, so those thumbnails would come out sideways.
    for (hw, vf) in attempts.iter().skip(rotated as usize) {
        let pattern = dir.join("%04d.jpg");
        let mut cmd = sidecar_cmd("ffmpeg")?;
        cmd.args(["-hide_banner", "-nostats", "-y", "-skip_frame", "nokey"])
            .args(hw.iter())
            .arg("-i")
            .arg(path)
            .args(["-an", "-sn", "-dn", "-vf", vf, "-fps_mode", "vfr", "-q:v", "5"])
            .arg(&pattern)
            .stderr(std::process::Stdio::piped());
        let mut child = cmd.spawn()?;
        bind_to_job(&child);
        let mut lines = BufReader::new(child.stderr.take().unwrap()).lines();
        let mut times = Vec::new();
        while let Some(l) = lines.next_line().await? {
            if l.contains("Parsed_showinfo") {
                if let Some(p) = l.find("pts_time:") {
                    let rest = &l[p + 9..];
                    let num: String = rest.chars().take_while(|c| !c.is_whitespace()).collect();
                    if let Ok(t) = num.parse::<f64>() {
                        times.push(t);
                    }
                }
            }
        }
        let ok = child.wait().await.map(|s| s.success()).unwrap_or(false);
        if ok && !times.is_empty() {
            let thumbs: Vec<Thumb> = times
                .iter()
                .enumerate()
                .map(|(i, t)| Thumb {
                    t: *t,
                    path: dir.join(format!("{:04}.jpg", i + 1)).to_string_lossy().into_owned(),
                })
                .filter(|th| Path::new(&th.path).exists())
                .collect();
            tokio::fs::write(&index, serde_json::to_string(&thumbs)?)
                .await
                .context("writing thumbnail index")?;
            let root = cache_root.join("thumbs");
            let _ = tokio::task::spawn_blocking(move || prune(&root, 200)).await;
            return Ok(thumbs);
        }
    }
    Err(anyhow!("could not generate thumbnails"))
}

/// Loudness over time of every audio track, 0-255 per slice, for the timeline. Decodes all the
/// audio, so it reads the whole file once. Cached per file.
pub async fn waves(cache_root: &Path, path: &str, duration: f64, tracks: usize) -> Result<Vec<Vec<u8>>> {
    // More than 8 channels have no standard layout to merge them in.
    let tracks = tracks.min(8);
    if tracks == 0 || duration <= 0.0 {
        return Ok(Vec::new());
    }
    let dir = cache_root.join("waves").join(cache_key(path));
    let file = dir.join("waves.bin");
    if let Ok(b) = tokio::fs::read(&file).await {
        if !b.is_empty() && b.len() % tracks == 0 {
            return Ok(b.chunks(b.len() / tracks).map(<[u8]>::to_vec).collect());
        }
    }
    const RATE: usize = 8000;
    let bins = ((duration * 20.0) as usize).clamp(200, 12_000);
    let per_bin = ((duration * RATE as f64) as usize / bins).max(1);
    // All tracks side by side in one stream, so the file is read once. Padded, as the merge ends
    // with the shortest one.
    let mut graph: String = (0..tracks)
        .map(|t| format!("[0:a:{t}]aformat=sample_fmts=s16:sample_rates={RATE}:channel_layouts=mono,apad=whole_dur={duration:.3}[a{t}];"))
        .collect();
    graph.extend((0..tracks).map(|t| format!("[a{t}]")));
    graph.push_str(&if tracks > 1 { format!("amerge=inputs={tracks}[out]") } else { "anull[out]".into() });
    let mut child = sidecar_cmd("ffmpeg")?
        .args(["-v", "error", "-vn", "-sn", "-dn", "-i", path, "-filter_complex", &graph, "-map", "[out]", "-f", "s16le", "-"])
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::null())
        .spawn()?;
    bind_to_job(&child);
    let mut out = child.stdout.take().unwrap();
    let mut peaks = vec![vec![0u16; bins]; tracks];
    let (mut buf, mut have, mut frame) = (vec![0u8; 1 << 16], 0, 0usize);
    loop {
        let n = out.read(&mut buf[have..]).await?;
        if n == 0 {
            break;
        }
        have += n;
        let whole = have - have % (tracks * 2);
        for f in buf[..whole].chunks_exact(tracks * 2) {
            let bin = frame / per_bin;
            frame += 1;
            if bin < bins {
                for (t, s) in f.as_chunks::<2>().0.iter().enumerate() {
                    let v = i16::from_le_bytes(*s).unsigned_abs();
                    peaks[t][bin] = peaks[t][bin].max(v);
                }
            }
        }
        buf.copy_within(whole..have, 0);
        have -= whole;
    }
    if !child.wait().await?.success() || frame == 0 {
        return Err(anyhow!("could not read the audio"));
    }
    let waves: Vec<Vec<u8>> = peaks.iter().map(|p| wave_heights(p)).collect();
    tokio::fs::create_dir_all(&dir).await?;
    tokio::fs::write(&file, waves.concat()).await?;
    prune(&cache_root.join("waves"), 200);
    Ok(waves)
}

/// Scales a track to its own loudest moment, so a quiet microphone still shows when someone talks.
/// Silence stays flat: below 1% of full scale there's only noise to enlarge.
fn wave_heights(peaks: &[u16]) -> Vec<u8> {
    let top = peaks.iter().copied().max().unwrap_or(0).max(328) as f32;
    peaks.iter().map(|p| ((*p as f32 / top).powf(0.7) * 255.0).round() as u8).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clearing_the_cache_spares_the_open_file() {
        let root = std::env::temp_dir().join(format!("clipdat-cache-{}", std::process::id()));
        let keep = cache_key("open.mp4");
        for d in ["posters/a", "thumbs/b", "waves/c", "other/d", &format!("thumbs/{keep}")] {
            std::fs::create_dir_all(root.join(d)).unwrap();
            std::fs::write(root.join(d).join("x"), [0u8; 10]).unwrap();
        }
        assert_eq!(cache_size(&root), 40);
        clear_cache(&root, Some("open.mp4"));
        assert_eq!(cache_size(&root), 10);
        assert!(root.join("other/d/x").exists());
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn waves_scale_to_the_track() {
        assert_eq!(wave_heights(&[0, 16_000, 8_000]), [0, 255, 157]);
        assert!(wave_heights(&[10, 20]).iter().all(|v| *v < 40), "noise stays low");
    }

    /// A tone for one second, then silence; the second track the other way round and shorter.
    #[tokio::test]
    async fn waves_follow_the_sound() {
        let dir = std::env::temp_dir().join(format!("clipdat-waves-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let src = dir.join("a.mkv");
        let ok = sidecar_cmd("ffmpeg")
            .unwrap()
            .args(["-v", "error", "-y", "-f", "lavfi", "-i", "sine=d=1,apad=whole_dur=3", "-f", "lavfi", "-i", "sine=d=1,adelay=1000"])
            .args(["-map", "0", "-map", "1", "-c:a", "flac"])
            .arg(&src)
            .status()
            .await
            .unwrap()
            .success();
        assert!(ok);
        let path = src.to_string_lossy();
        for pass in ["fresh", "cached"] {
            let w = waves(&dir, &path, 3.0, 2).await.unwrap();
            assert_eq!(w.len(), 2, "{pass}");
            let at = |t: usize, s: f64| w[t][(s / 3.0 * w[t].len() as f64) as usize];
            assert!(at(0, 0.5) > 200 && at(0, 1.5) == 0, "{pass}");
            assert!(at(1, 0.5) == 0 && at(1, 1.5) > 200 && at(1, 2.5) == 0, "{pass}");
        }
        let _ = std::fs::remove_dir_all(&dir);
    }
}
