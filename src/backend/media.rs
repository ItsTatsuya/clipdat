//! Probing, keyframe index and timeline thumbnails (ffprobe / ffmpeg sidecars).

use std::{
    hash::{Hash, Hasher},
    path::{Path, PathBuf},
};

use anyhow::{anyhow, Result};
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

/// `keyframes`, remembered per file: finding them reads all of it.
pub async fn keyframes_once(cache_root: &Path, path: &str) -> Result<Vec<f64>> {
    let file = cache_root.join("posters").join(cache_key(path)).join("keys.json");
    if let Some(k) = tokio::fs::read(&file).await.ok().and_then(|b| serde_json::from_slice(&b).ok()) {
        return Ok(k);
    }
    let keys = keyframes(path).await?;
    if let (Some(dir), Ok(json)) = (file.parent(), serde_json::to_vec(&keys)) {
        if !keys.is_empty() && tokio::fs::create_dir_all(dir).await.is_ok() {
            let _ = tokio::fs::write(&file, json).await;
        }
    }
    Ok(keys)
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
    if !child.wait().await?.success() {
        return Err(anyhow!("ffprobe couldn't read the keyframes"));
    }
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
    /// The same still at the size of a card, if it was made (older caches only have `poster`).
    pub card: Option<String>,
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
                    out.push(Recording { path: p.to_string_lossy().into_owned(), modified, size: m.len(), duration: 0.0, tracks: 0, poster: None, card: None });
                }
            }
        }
    }
    out.sort_by_key(|r| std::cmp::Reverse(r.modified));
    out.truncate(count);
    out
}

/// When `dir` and the folders directly in it last changed: a new or deleted recording changes
/// them, so an unchanged list means the start screen's list is still right.
pub fn folder_stamps(dir: &Path) -> Vec<(PathBuf, Option<std::time::SystemTime>)> {
    let stamp = |p: &Path| std::fs::metadata(p).and_then(|m| m.modified()).ok();
    let mut out = vec![(dir.to_path_buf(), stamp(dir))];
    if let Ok(entries) = std::fs::read_dir(dir) {
        out.extend(entries.flatten().filter(|e| e.file_type().is_ok_and(|t| t.is_dir())).map(|e| {
            let p = e.path();
            let t = stamp(&p);
            (p, t)
        }));
    }
    out.sort();
    out
}

/// Adds a still from the middle of the video, and its length. Cached per file.
///
/// Two sizes come out of one run: the large one for the first card, and one at about the height a
/// card shows it, which is a quarter of the pixels to read and keep. The cache isn't pruned here:
/// `prune_posters` does that once after a whole list.
pub async fn poster(cache_root: &Path, mut r: Recording) -> Recording {
    let dir = cache_root.join("posters").join(cache_key(&r.path));
    let (pic, small, facts) = (dir.join("still.jpg"), dir.join("card.jpg"), dir.join("facts"));
    if let Ok(d) = tokio::fs::read_to_string(&facts).await {
        let mut d = d.split(' ');
        r.duration = d.next().and_then(|x| x.parse().ok()).unwrap_or(0.0);
        r.tracks = d.next().and_then(|x| x.parse().ok()).unwrap_or(0);
        r.poster = tokio::fs::try_exists(&pic).await.unwrap_or(false).then(|| pic.to_string_lossy().into_owned());
        r.card = tokio::fs::try_exists(&small).await.unwrap_or(false).then(|| small.to_string_lossy().into_owned());
        // So that opening it doesn't have to wait for this. Only its presence matters here.
        if !tokio::fs::try_exists(dir.join("info.json")).await.unwrap_or(false) {
            let _ = probe_once(cache_root, &r.path).await;
        }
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
        .args(["-an", "-sn", "-frames:v", "1", "-filter_complex", "[0:v:0]scale=-2:540,split[big][s];[s]scale=-2:270[small]"])
        .args(["-map", "[big]", "-q:v", "4"])
        .arg(&pic)
        .args(["-map", "[small]", "-frames:v", "1", "-q:v", "4"])
        .arg(&small)
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null());
    if let Ok(mut child) = cmd.spawn() {
        bind_to_job(&child);
        if child.wait().await.is_ok_and(|s| s.success()) && pic.exists() {
            r.poster = Some(pic.to_string_lossy().into_owned());
            r.card = small.exists().then(|| small.to_string_lossy().into_owned());
            let _ = tokio::fs::write(&facts, format!("{} {}", r.duration, r.tracks)).await;
        }
    }
    r
}

/// Keeps the newest 200 posters, so the cache doesn't grow forever.
pub async fn prune_posters(cache_root: &Path) {
    let root = cache_root.join("posters");
    let _ = tokio::task::spawn_blocking(move || prune(&root, 200)).await;
}

/// What `strip` has so far. Each replaces the one before it.
pub enum Strip {
    /// In order, from the start of the video. `true` once these are all.
    Thumbs(Vec<Thumb>, bool),
    /// The loudness of every audio track. What isn't read yet is silent.
    Waves(Vec<Vec<u8>>),
}

/// How often `strip` tells what it has.
const SHOW_EVERY: std::time::Duration = std::time::Duration::from_millis(250);

/// The timeline's thumbnails and waveforms, told to `on` while they're being made. `tracks` 0
/// leaves the waves out. Each is cached per file.
///
/// Two ffmpeg runs, side by side. One that makes both has to read the whole file, gigabytes. On
/// its own, each skips what it doesn't need in an MP4: a tenth of the reading or less.
pub async fn strip(cache_root: &Path, path: &str, duration: f64, count: u32, rotated: bool, tracks: usize, on: impl Fn(Strip)) {
    let thumbs = async {
        match thumbnails(cache_root, path, duration, count, rotated, |t| on(Strip::Thumbs(t, false))).await {
            Some(t) => on(Strip::Thumbs(t, true)),
            // Nothing that a failed try already showed stays: its files are gone.
            None => on(Strip::Thumbs(Vec::new(), true)),
        }
    };
    let waves = async {
        if let Ok(w) = waves(cache_root, path, duration, tracks, |w| on(Strip::Waves(w))).await {
            if !w.is_empty() {
                on(Strip::Waves(w));
            }
        }
    };
    tokio::join!(thumbs, waves);
}

/// About `count` thumbnails, evenly spaced, from keyframes only.
async fn thumbnails(cache_root: &Path, path: &str, duration: f64, count: u32, rotated: bool, on: impl Fn(Vec<Thumb>)) -> Option<Vec<Thumb>> {
    let dir = cache_root.join("thumbs").join(cache_key(path));
    if let Some(t) = cached_thumbs(&dir).await {
        return Some(t);
    }
    let _ = tokio::fs::remove_dir_all(&dir).await;
    tokio::fs::create_dir_all(&dir).await.ok()?;
    let interval = (duration / count.max(1) as f64).max(0.5);
    let select = format!("select='isnan(prev_selected_t)+gte(t-prev_selected_t,{interval:.3})'");
    // The GPU first, if there is an NVIDIA one; GPU frames aren't turned, so not for turned video.
    // Names of their own, as a failed try's pictures may be on the screen.
    let attempts: [(&str, &[&str], String); 2] = [
        (
            "g",
            &["-hwaccel", "cuda", "-hwaccel_output_format", "cuda"],
            format!("{select},scale_cuda=-2:108,hwdownload,format=nv12,showinfo"),
        ),
        ("c", &[], format!("{select},scale=-2:108:flags=fast_bilinear,showinfo")),
    ];
    let skip = usize::from(rotated || !super::gpu::has_nvidia());
    for (name, hw, vf) in attempts.iter().skip(skip) {
        let file = |i: usize| dir.join(format!("{name}{:04}.jpg", i + 1));
        // `-discard` is for the file's reader, so it skips the rest on the disk. `-skip_frame` is
        // for the decoder: not every format can do the first. A picture gets its name once it's whole.
        let mut child = sidecar_cmd("ffmpeg")
            .ok()?
            .args(["-hide_banner", "-nostats", "-y", "-discard:v", "nokey", "-skip_frame:v", "nokey"])
            .args(hw.iter())
            .arg("-i")
            .arg(path)
            .args(["-map", "0:v:0", "-vf", vf, "-fps_mode", "vfr", "-q:v", "5", "-atomic_writing", "1"])
            .arg(dir.join(format!("{name}%04d.jpg")))
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::piped())
            .spawn()
            .ok()?;
        bind_to_job(&child);
        let mut lines = BufReader::new(child.stderr.take()?).lines();
        let (mut thumbs, mut waiting) = (Vec::new(), std::collections::VecDeque::new());
        let mut told = std::time::Instant::now();
        let mut n = 0;
        while let Ok(Some(l)) = lines.next_line().await {
            let Some(p) = l.find("pts_time:").filter(|_| l.contains("Parsed_showinfo")) else { continue };
            let num: String = l[p + 9..].chars().take_while(|c| !c.is_whitespace()).collect();
            let Ok(t) = num.parse::<f64>() else { continue };
            waiting.push_back(Thumb { t, path: file(n).to_string_lossy().into_owned() });
            n += 1;
            // They're written a little after they're announced.
            if thumbs.is_empty() || told.elapsed() >= SHOW_EVERY {
                let had = thumbs.len();
                while waiting.front().is_some_and(|w| Path::new(&w.path).exists()) {
                    thumbs.extend(waiting.pop_front());
                }
                if thumbs.len() > had {
                    told = std::time::Instant::now();
                    on(thumbs.clone());
                }
            }
        }
        let ok = child.wait().await.is_ok_and(|s| s.success());
        thumbs.extend(waiting.into_iter().filter(|w| Path::new(&w.path).exists()));
        if !ok || thumbs.is_empty() {
            continue;
        }
        if let Ok(json) = serde_json::to_string(&thumbs) {
            let _ = tokio::fs::write(dir.join("index.json"), json).await;
        }
        let root = cache_root.join("thumbs");
        let _ = tokio::task::spawn_blocking(move || prune(&root, 200)).await;
        return Some(thumbs);
    }
    None
}

async fn cached_thumbs(dir: &Path) -> Option<Vec<Thumb>> {
    let s = tokio::fs::read_to_string(dir.join("index.json")).await.ok()?;
    serde_json::from_str::<Vec<Thumb>>(&s).ok().filter(|v| !v.is_empty())
}

async fn cached_waves(dir: &Path, tracks: usize) -> Option<Vec<Vec<u8>>> {
    let b = tokio::fs::read(dir.join("waves.bin")).await.ok()?;
    (!b.is_empty() && b.len() % tracks == 0).then(|| b.chunks(b.len() / tracks).map(<[u8]>::to_vec).collect())
}

async fn save_waves(dir: &Path, waves: &[Vec<u8>]) -> Result<()> {
    tokio::fs::create_dir_all(dir).await?;
    tokio::fs::write(dir.join("waves.bin"), waves.concat()).await?;
    Ok(())
}

const RATE: usize = 8000;

/// Every track mono at `RATE`, side by side in one stream labelled `[out]`. Padded, as the merge
/// ends with the shortest one.
fn wave_graph(duration: f64, tracks: usize) -> String {
    let mut graph: String = (0..tracks)
        .map(|t| format!("[0:a:{t}]aformat=sample_fmts=s16:sample_rates={RATE}:channel_layouts=mono,apad=whole_dur={duration:.3}[a{t}];"))
        .collect();
    graph.extend((0..tracks).map(|t| format!("[a{t}]")));
    graph.push_str(&if tracks > 1 { format!("amerge=inputs={tracks}[out]") } else { "anull[out]".into() });
    graph
}

/// Loudest moments per slice of time, from the samples `wave_graph` makes. `on` gets what is there
/// now and then.
async fn read_peaks(mut out: impl tokio::io::AsyncRead + Unpin, duration: f64, tracks: usize, on: impl Fn(Vec<Vec<u8>>)) -> Result<Vec<Vec<u8>>> {
    let bins = ((duration * 20.0) as usize).clamp(200, 12_000);
    let per_bin = ((duration * RATE as f64) as usize / bins).max(1);
    let mut peaks = vec![vec![0u16; bins]; tracks];
    let (mut buf, mut have, mut frame) = (vec![0u8; 1 << 16], 0, 0usize);
    let heights = |peaks: &[Vec<u16>]| peaks.iter().map(|p| wave_heights(p)).collect::<Vec<_>>();
    let mut told = std::time::Instant::now();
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
        if told.elapsed() >= SHOW_EVERY {
            on(heights(&peaks));
            told = std::time::Instant::now();
        }
    }
    if frame == 0 {
        return Err(anyhow!("could not read the audio"));
    }
    Ok(heights(&peaks))
}

/// Loudness over time of every audio track, 0-255 per slice, for the timeline. Decodes all the
/// audio, and skips the video. Cached per file. `on` gets what is there while it's being read.
async fn waves(cache_root: &Path, path: &str, duration: f64, tracks: usize, on: impl Fn(Vec<Vec<u8>>)) -> Result<Vec<Vec<u8>>> {
    // More than 8 channels have no standard layout to merge them in.
    let tracks = tracks.min(8);
    if tracks == 0 || duration <= 0.0 {
        return Ok(Vec::new());
    }
    let dir = cache_root.join("waves").join(cache_key(path));
    if let Some(w) = cached_waves(&dir, tracks).await {
        return Ok(w);
    }
    let graph = wave_graph(duration, tracks);
    let mut child = sidecar_cmd("ffmpeg")?
        .args(["-v", "error", "-vn", "-sn", "-dn", "-i", path, "-filter_complex", &graph, "-map", "[out]", "-f", "s16le", "-"])
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::null())
        .spawn()?;
    bind_to_job(&child);
    let waves = read_peaks(child.stdout.take().unwrap(), duration, tracks, on).await;
    if !child.wait().await?.success() {
        return Err(anyhow!("could not read the audio"));
    }
    let waves = waves?;
    save_waves(&dir, &waves).await?;
    let root = cache_root.join("waves");
    let _ = tokio::task::spawn_blocking(move || prune(&root, 200)).await;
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
            let w = waves(&dir, &path, 3.0, 2, |_| {}).await.unwrap();
            assert_eq!(w.len(), 2, "{pass}");
            let at = |t: usize, s: f64| w[t][(s / 3.0 * w[t].len() as f64) as usize];
            assert!(at(0, 0.5) > 200 && at(0, 1.5) == 0, "{pass}");
            assert!(at(1, 0.5) == 0 && at(1, 1.5) > 200 && at(1, 2.5) == 0, "{pass}");
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Both come, the pictures in order and each a whole file, and the second time from the cache.
    #[tokio::test]
    async fn the_strip_arrives_in_order() {
        let dir = std::env::temp_dir().join(format!("clipdat-strip-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let src = dir.join("a.mp4");
        let ok = sidecar_cmd("ffmpeg")
            .unwrap()
            .args(["-v", "error", "-y", "-f", "lavfi", "-i", "testsrc2=d=20:s=640x360:r=30", "-f", "lavfi", "-i", "sine=d=20"])
            .args(["-c:v", "mpeg4", "-g", "30", "-c:a", "aac"])
            .arg(&src)
            .status()
            .await
            .unwrap()
            .success();
        assert!(ok);
        for pass in ["fresh", "cached"] {
            let parts = std::sync::Mutex::new(Vec::new());
            strip(&dir, &src.to_string_lossy(), 20.0, 10, false, 1, |s| parts.lock().unwrap().push(s)).await;
            let (mut thumbs, mut done, mut waves) = (Vec::new(), false, Vec::new());
            for p in parts.into_inner().unwrap() {
                match p {
                    Strip::Thumbs(t, all) => {
                        assert!(!done && t.len() >= thumbs.len(), "{pass}");
                        (thumbs, done) = (t, all);
                    }
                    Strip::Waves(w) => waves = w,
                }
            }
            assert!(done && thumbs.len() == 10, "{pass}: {}", thumbs.len());
            assert!(thumbs.is_sorted_by(|a, b| a.t < b.t), "{pass}");
            assert!(thumbs.iter().all(|t| std::fs::read(&t.path).unwrap().ends_with(&[0xff, 0xd9])), "{pass}");
            assert!(waves.len() == 1 && waves[0].iter().filter(|v| **v > 150).count() > waves[0].len() * 9 / 10, "{pass}");
        }
        let _ = std::fs::remove_dir_all(&dir);
    }
}
