//! The details panel (I): what the file is, in plain words, and how
//! it's playing right now. mpv's own stats page shows the same things as raw property names.

use std::time::Duration;

use gpui::{div, prelude::*, Context, SharedString, Task};
use serde_json::{json, Value};

use super::{
    app::{Clipdat, GAP, TITLEBAR_H},
    theme::*,
    widgets::*,
};
use crate::backend::{self, util::sidecar_cmd};

/// A heading and its rows.
#[derive(Clone, Default)]
pub struct Section {
    pub title: String,
    pub rows: Vec<(String, String)>,
}

#[derive(Default)]
pub struct State {
    pub open: bool,
    /// What ffprobe says about the file, for that path.
    facts: Option<(String, Vec<Section>)>,
    /// How mpv plays it, refreshed every second while the panel is open.
    live: Vec<(String, String)>,
    task: Option<Task<()>>,
}

impl State {
    pub fn close(&mut self) {
        (self.open, self.task) = (false, None);
    }

    /// Another file plays: what was read about the last one says nothing about it.
    pub fn forget_playback(&mut self) {
        self.live.clear();
    }
}

impl Clipdat {
    pub fn toggle_details(&mut self, cx: &mut Context<Self>) {
        if self.details.open {
            return self.details.close();
        }
        self.details.open = true;
        // They're in the same place.
        self.sheet_open = false;
        let mpv = self.mpv.clone();
        self.details.task = Some(cx.spawn(async move |this, cx| loop {
            // The file's facts, again when another file plays.
            let Ok(stale) = this.update(cx, |this, _| this.path.clone().filter(|p| this.details.facts.as_ref().is_none_or(|(q, _)| q != p))) else { return };
            if let Some(p) = stale {
                let pp = p.clone();
                let facts = backend::run(async move { probe(&pp).await }).await;
                let _ = this.update(cx, |this, cx| {
                    this.details.facts = Some((p, facts.unwrap_or_else(|e| vec![Section { title: "File".into(), rows: vec![("Couldn't read it".into(), e.to_string())] }])));
                    cx.notify();
                });
            }
            // Nothing plays on the start screen.
            let playing = this.update(cx, |this, _| this.path.is_some()).unwrap_or(false);
            if let Some(m) = mpv.clone().filter(|_| playing) {
                // All asked at once: one after another, each waited for mpv's answer.
                let props = backend::run(async move {
                    let asks = LIVE_PROPS.iter().map(|p| {
                        let m = m.clone();
                        async move { (*p, m.command(vec![json!("get_property"), json!(p)]).await) }
                    });
                    let mut out = serde_json::Map::new();
                    for (p, v) in futures::future::join_all(asks).await {
                        if let Ok(v) = v {
                            out.insert(p.to_string(), v);
                        }
                    }
                    Value::Object(out)
                })
                .await;
                let _ = this.update(cx, |this, cx| {
                    // Drawn again only when something it shows changed: paused, nothing does.
                    let rows = live_rows(&props);
                    if rows != this.details.live {
                        this.details.live = rows;
                        cx.notify();
                    }
                });
            }
            cx.background_executor().timer(Duration::from_secs(1)).await;
        }));
    }

    pub fn details_panel(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let e = self.glide("details", 0., 1., 150);
        let path = self.path.as_deref().unwrap_or_default();
        let facts = self.details.facts.as_ref().filter(|(p, _)| p == path).map(|(_, s)| s.clone());
        let mut sections = facts.unwrap_or_else(|| vec![Section { title: "File".into(), rows: vec![("".into(), "Reading…".into())] }]);
        if !self.details.live.is_empty() {
            let mut rows = self.details.live.clone();
            if !rows.iter().any(|(k, _)| k == "Hearing") {
                let n = self.audio_track_count();
                let what = match (n, self.settings.adv.picked_tracks(n).len()) {
                    (0, _) => "This video has no sound",
                    (_, 0) => "Nothing, no track is picked",
                    _ => "A mix of the picked tracks",
                };
                rows.push(("Hearing".into(), what.into()));
            }
            sections.push(Section { title: "Playback".into(), rows });
        }
        let bottom = if self.clip_on { self.dock_h + GAP * 2. } else { 110. };
        div()
            .absolute()
            .top(px(TITLEBAR_H + 10.))
            .right(px(GAP + 10.))
            .bottom(px(bottom))
            .flex()
            .flex_col()
            .items_end()
            .child(
                div()
                    .id("details")
                    .occlude()
                    .relative()
                    .top(px(-8. * (1. - e)))
                    .opacity(e)
                    .w(px(430.))
                    .max_h_full()
                    .flex()
                    .flex_col()
                    .rounded(px(20.))
                    .shadow_lg()
                    .children(panel_face(20.))
                    .pt(px(14.))
                    .pb(px(10.))
                    .font_features(tnum())
                    .child(
                        div()
                            .relative()
                            .flex_none()
                            .px(px(20.))
                            .flex()
                            .items_center()
                            .justify_between()
                            .mb(px(4.))
                            .child(div().text_size(tx(17.)).child("Details"))
                            .child(self.ib("details-x", "x", 18., 32., cx, |this, _, cx| this.toggle_details(cx)).mr(px(-8.)).map(tip("Close", &["I"]))),
                    )
                    .child(self.scroller("details-body", div().id("details-body").min_h(px(0.)), div().px(px(20.)).pb(px(8.)).children(sections.into_iter().map(|s| {
                        div()
                            .relative()
                            .mt(px(12.))
                            .flex()
                            .flex_col()
                            .gap(px(5.))
                            .child(div().text_size(tx(12.)).text_color(text3()).pb(px(2.)).border_b_1().border_color(line()).child(SharedString::from(s.title)))
                            .children(s.rows.into_iter().map(|(k, v)| {
                                div()
                                    .flex()
                                    .gap(px(12.))
                                    .text_size(tx(14.))
                                    .child(div().w(px(130.)).flex_none().text_color(text2()).child(SharedString::from(k)))
                                    .child(div().flex_1().min_w(px(0.)).child(SharedString::from(v)))
                            }))
                    })))),
            )
    }
}

// ------------------------------------------------------------------ the file

async fn probe(path: &str) -> anyhow::Result<Vec<Section>> {
    let out = sidecar_cmd("ffprobe")?
        .args(["-v", "error", "-print_format", "json", "-show_format", "-show_streams", path])
        .output()
        .await?;
    if !out.status.success() {
        anyhow::bail!("{}", String::from_utf8_lossy(&out.stderr).trim());
    }
    Ok(sections(path, &serde_json::from_slice(&out.stdout)?))
}

fn num(v: &Value) -> f64 {
    v.as_f64().or_else(|| v.as_str().and_then(|s| s.parse().ok())).unwrap_or(0.0)
}

fn rate(s: &str) -> f64 {
    let mut it = s.split('/');
    let n: f64 = it.next().and_then(|x| x.parse().ok()).unwrap_or(0.0);
    let d: f64 = it.next().and_then(|x| x.parse().ok()).unwrap_or(1.0);
    if d == 0.0 { 0.0 } else { n / d }
}

/// The rows for ffprobe's `-show_format -show_streams` JSON.
pub fn sections(path: &str, j: &Value) -> Vec<Section> {
    let streams = j["streams"].as_array().cloned().unwrap_or_default();
    let fmt = &j["format"];
    let mut out = Vec::new();

    let duration = num(&fmt["duration"]);
    let size = num(&fmt["size"]).max(std::fs::metadata(path).map(|m| m.len() as f64).unwrap_or(0.0));
    let mut file = vec![
        ("Name".into(), crate::fmt::basename(path)),
        ("Format".into(), container(path, fmt["format_long_name"].as_str().unwrap_or_default())),
        ("Size".into(), bytes(size)),
        ("Length".into(), length(duration)),
    ];
    let total = num(&fmt["bit_rate"]);
    if total > 0.0 {
        file.push(("Overall bitrate".into(), bitrate(total)));
    }
    if let Some(t) = fmt["tags"]["creation_time"].as_str().filter(|t| t.len() >= 16) {
        // 2026-12-13T21:26:53.000000Z
        file.push(("Created".into(), format!("{} {} UTC", &t[..10], &t[11..16])));
    }
    out.push(Section { title: "File".into(), rows: file });

    let videos = streams.iter().filter(|s| s["codec_type"] == "video" && s["disposition"]["attached_pic"] != 1);
    for (i, v) in videos.enumerate() {
        let mut rows = Vec::new();
        let (w, h) = (num(&v["width"]) as u32, num(&v["height"]) as u32);
        let rotation = v["side_data_list"].as_array().and_then(|l| l.iter().find_map(|d| d["rotation"].as_f64())).map_or(0, |r| (r.round() as i64).rem_euclid(360));
        let (dw, dh) = if rotation % 180 == 90 { (h, w) } else { (w, h) };
        rows.push(("Resolution".into(), resolution(dw, dh)));
        if rotation != 0 {
            rows.push(("Rotation".into(), format!("Turned {rotation}° when shown (phone video)")));
        }
        let (avg, real) = (rate(v["avg_frame_rate"].as_str().unwrap_or("0/1")), rate(v["r_frame_rate"].as_str().unwrap_or("0/1")));
        let fps = if (1.0..=1000.0).contains(&avg) { avg } else { real };
        if fps > 0.0 {
            let vfr = real > 0.0 && (real - avg).abs() > 0.5 && (1.0..=1000.0).contains(&avg);
            rows.push(("Frame rate".into(), if vfr { format!("{} fps, variable (up to {})", fps_text(avg), fps_text(real)) } else { format!("{} fps", fps_text(fps)) }));
        }
        let codec = v["codec_name"].as_str().unwrap_or_default();
        let profile = v["profile"].as_str().filter(|p| !p.is_empty() && *p != "unknown");
        rows.push(("Codec".into(), match profile {
            Some(p) => format!("{} · {p} profile", video_codec(codec)),
            None => video_codec(codec),
        }));
        let vb = num(&v["bit_rate"]).max(num(&v["tags"]["BPS"]));
        if vb > 0.0 {
            rows.push(("Video bitrate".into(), bitrate(vb)));
        }
        let pix = v["pix_fmt"].as_str().unwrap_or_default();
        if !pix.is_empty() {
            rows.push(("Color depth".into(), pixel_format(pix)));
        }
        rows.push(("Dynamic range".into(), dynamic_range(v["color_transfer"].as_str().unwrap_or_default(), v["color_primaries"].as_str().unwrap_or_default())));
        if let Some(r) = v["color_range"].as_str() {
            rows.push(("Color range".into(), match r {
                "pc" | "jpeg" => "Full (0–255)".into(),
                "tv" | "mpeg" => "Limited (16–235), the usual for video".into(),
                o => o.into(),
            }));
        }
        out.push(Section { title: if i == 0 { "Video".into() } else { format!("Video {}", i + 1) }, rows });
    }

    let audios: Vec<&Value> = streams.iter().filter(|s| s["codec_type"] == "audio").collect();
    for (i, a) in audios.iter().enumerate() {
        let name = [&a["tags"]["title"], &a["tags"]["name"], &a["tags"]["handler_name"]]
            .into_iter()
            .filter_map(|t| t.as_str())
            .map(str::trim)
            .find(|t| !t.is_empty() && !t.to_ascii_lowercase().contains("handle"));
        let title = match name {
            Some(n) => format!("Audio track {} · {n}", i + 1),
            None => format!("Audio track {}", i + 1),
        };
        let mut rows = vec![("Codec".into(), audio_codec(a["codec_name"].as_str().unwrap_or_default()))];
        let ch = num(&a["channels"]) as u32;
        if ch > 0 {
            rows.push(("Channels".into(), channels(ch)));
        }
        let sr = num(&a["sample_rate"]);
        if sr > 0.0 {
            rows.push(("Sample rate".into(), format!("{} kHz", trim_num(sr / 1000.0, 1))));
        }
        let ab = num(&a["bit_rate"]).max(num(&a["tags"]["BPS"]));
        if ab > 0.0 {
            rows.push(("Bitrate".into(), bitrate(ab)));
        }
        if let Some(l) = a["tags"]["language"].as_str().filter(|l| !matches!(*l, "und" | "")) {
            rows.push(("Language".into(), l.to_uppercase()));
        }
        out.push(Section { title, rows });
    }
    if audios.is_empty() {
        out.push(Section { title: "Audio".into(), rows: vec![("".into(), "No sound in this file".into())] });
    }
    let subs = streams.iter().filter(|s| s["codec_type"] == "subtitle").count();
    if subs > 0 {
        out.push(Section { title: "Subtitles".into(), rows: vec![("Tracks".into(), subs.to_string())] });
    }
    out
}

fn trim_num(v: f64, places: usize) -> String {
    let s = format!("{v:.places$}");
    if s.contains('.') { s.trim_end_matches('0').trim_end_matches('.').to_string() } else { s }
}

fn fps_text(f: f64) -> String {
    // 59.94 and 29.97 matter; 143.998 is just 144.
    if (f - f.round()).abs() < 0.01 { format!("{}", f.round()) } else { trim_num(f, 2) }
}

pub fn bytes(b: f64) -> String {
    // As everywhere in Clipdat (and in the limits of chat apps), a megabyte is a million bytes.
    if b >= 1e9 { format!("{} GB", trim_num(b / 1e9, 2)) } else { format!("{} MB", trim_num(b / 1e6, 1)) }
}

pub fn bitrate(bps: f64) -> String {
    if bps >= 1_000_000.0 { format!("{} Mbps", trim_num(bps / 1e6, 1)) } else { format!("{} kbps", (bps / 1000.0).round()) }
}

fn length(t: f64) -> String {
    let s = t.max(0.0).round() as u64;
    let (h, m, s) = (s / 3600, s / 60 % 60, s % 60);
    match (h, m) {
        (0, 0) => format!("{s} s"),
        (0, _) => format!("{m} min {s} s"),
        _ => format!("{h} h {m} min {s} s"),
    }
}

fn container(path: &str, long: &str) -> String {
    let ext = path.rsplit('.').next().unwrap_or_default().to_ascii_lowercase();
    match ext.as_str() {
        "mp4" | "m4v" => "MP4".into(),
        "mkv" => "Matroska (MKV)".into(),
        "webm" => "WebM".into(),
        "mov" => "QuickTime (MOV)".into(),
        "ts" | "mts" | "m2ts" => "MPEG transport stream (TS)".into(),
        "avi" => "AVI".into(),
        "flv" => "Flash video (FLV)".into(),
        _ if !long.is_empty() => long.into(),
        _ => ext.to_uppercase(),
    }
}

pub fn resolution(w: u32, h: u32) -> String {
    let short = w.min(h);
    let name = match short {
        2160.. => Some("4K"),
        1440..=2159 => Some("1440p, QHD"),
        1080..=1439 => Some("1080p, Full HD"),
        720..=1079 => Some("720p, HD"),
        480..=719 => Some("480p, SD"),
        _ => None,
    };
    let shape = aspect(w, h);
    match name {
        Some(n) => format!("{w} × {h}  ({n}, {shape})"),
        None => format!("{w} × {h}  ({shape})"),
    }
}

fn aspect(w: u32, h: u32) -> String {
    if w == 0 || h == 0 {
        return "?".into();
    }
    let r = w as f64 / h as f64;
    for (name, v) in [("16:9", 16. / 9.), ("9:16", 9. / 16.), ("4:3", 4. / 3.), ("3:4", 3. / 4.), ("1:1", 1.), ("21:9", 64. / 27.), ("32:9", 32. / 9.), ("16:10", 1.6)] {
        if (r - v).abs() / v < 0.02 {
            return name.into();
        }
    }
    // 3440×1440 and friends are sold as 21:9.
    if (2.3..2.45).contains(&r) {
        return "21:9".into();
    }
    format!("{}:1", trim_num(r, 2))
}

pub fn video_codec(c: &str) -> String {
    match c {
        "h264" => "H.264 (AVC)".into(),
        "hevc" => "H.265 (HEVC)".into(),
        "av1" => "AV1".into(),
        "vp9" => "VP9".into(),
        "vp8" => "VP8".into(),
        "mpeg4" => "MPEG-4 Part 2".into(),
        "mpeg2video" => "MPEG-2".into(),
        "prores" => "Apple ProRes".into(),
        "mjpeg" => "Motion JPEG".into(),
        o => o.to_uppercase(),
    }
}

pub fn audio_codec(c: &str) -> String {
    match c {
        "aac" => "AAC".into(),
        "opus" => "Opus".into(),
        "mp3" => "MP3".into(),
        "vorbis" => "Vorbis".into(),
        "flac" => "FLAC (lossless)".into(),
        "ac3" => "Dolby Digital (AC-3)".into(),
        "eac3" => "Dolby Digital Plus (E-AC-3)".into(),
        "truehd" => "Dolby TrueHD".into(),
        "dts" => "DTS".into(),
        "alac" => "Apple Lossless".into(),
        c if c.starts_with("pcm_") => "PCM (uncompressed)".into(),
        o => o.to_uppercase(),
    }
}

fn channels(n: u32) -> String {
    match n {
        1 => "Mono".into(),
        2 => "Stereo".into(),
        6 => "5.1 surround".into(),
        8 => "7.1 surround".into(),
        n => format!("{n} channels"),
    }
}

/// "yuv420p10le" is 10-bit 4:2:0.
pub fn pixel_format(p: &str) -> String {
    // The depth follows the layout ("yuv420p10le", "p010le"); "nv12" is 8-bit.
    let bits = if p.contains("p12") || p.starts_with("p012") { 12 } else if p.contains("p10") || p.starts_with("p010") { 10 } else { 8 };
    let chroma = if p.contains("444") || p.starts_with("gbr") || p.starts_with("rgb") || p.starts_with("bgr") {
        "full color detail (4:4:4)"
    } else if p.contains("422") {
        "half color detail (4:2:2)"
    } else {
        "quarter color detail (4:2:0), the usual"
    };
    format!("{bits}-bit, {chroma}")
}

fn dynamic_range(trc: &str, primaries: &str) -> String {
    match trc {
        "smpte2084" => "HDR10 (PQ)".into(),
        "arib-std-b67" => "HDR (HLG)".into(),
        _ if primaries == "bt2020" => "SDR, wide color (BT.2020)".into(),
        _ => "SDR".into(),
    }
}

// ------------------------------------------------------------------ playback

const LIVE_PROPS: [&str; 8] = [
    "hwdec-current",
    "estimated-vf-fps",
    "display-fps",
    "frame-drop-count",
    "decoder-frame-drop-count",
    "video-bitrate",
    "current-tracks/audio/title",
    "current-tracks/audio/id",
];

pub fn live_rows(p: &Value) -> Vec<(String, String)> {
    let mut rows = Vec::new();
    if let Some(h) = p["hwdec-current"].as_str() {
        rows.push(("Decoding".into(), match h {
            "" | "no" => "On the CPU (software)".into(),
            h if h.starts_with("d3d11va") => "On the GPU (Direct3D 11)".into(),
            h if h.starts_with("nvdec") || h.starts_with("cuda") => "On the GPU (NVIDIA NVDEC)".into(),
            h if h.starts_with("dxva2") => "On the GPU (DXVA2)".into(),
            h if h.starts_with("vulkan") => "On the GPU (Vulkan)".into(),
            h => format!("On the GPU ({h})"),
        }));
    }
    if let Some(f) = p["estimated-vf-fps"].as_f64().filter(|f| *f > 0.0) {
        rows.push(("Showing".into(), format!("{} fps", trim_num(f, 1))));
    }
    if let Some(f) = p["display-fps"].as_f64().filter(|f| *f > 0.0) {
        rows.push(("Monitor".into(), format!("{} Hz", fps_text(f))));
    }
    let dropped = p["frame-drop-count"].as_u64().unwrap_or(0) + p["decoder-frame-drop-count"].as_u64().unwrap_or(0);
    if p.get("frame-drop-count").is_some() {
        rows.push(("Dropped frames".into(), if dropped == 0 { "None".into() } else { dropped.to_string() }));
    }
    if let Some(b) = p["video-bitrate"].as_f64().filter(|b| *b > 0.0) {
        rows.push(("Bitrate now".into(), bitrate(b)));
    }
    match (p["current-tracks/audio/id"].as_u64(), p["current-tracks/audio/title"].as_str()) {
        (Some(id), Some(t)) if !t.is_empty() => rows.push(("Hearing".into(), format!("Track {id} · {t}"))),
        (Some(id), _) => rows.push(("Hearing".into(), format!("Track {id}"))),
        // A mix of several tracks plays through a filter, not as one track: `details_panel` knows.
        _ => {}
    }
    rows
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plain_words() {
        assert_eq!(resolution(2560, 1440), "2560 × 1440  (1440p, QHD, 16:9)");
        assert_eq!(resolution(1080, 1920), "1080 × 1920  (1080p, Full HD, 9:16)");
        assert_eq!(resolution(3440, 1440), "3440 × 1440  (1440p, QHD, 21:9)");
        assert_eq!(pixel_format("yuv420p10le"), "10-bit, quarter color detail (4:2:0), the usual");
        assert_eq!(pixel_format("nv12"), "8-bit, quarter color detail (4:2:0), the usual");
        assert_eq!(bitrate(12_400_000.0), "12.4 Mbps");
        assert_eq!(bitrate(160_000.0), "160 kbps");
        assert_eq!(fps_text(59.94), "59.94");
        assert_eq!(fps_text(143.998), "144");
        assert_eq!(bytes(1.5e9), "1.5 GB");
        assert_eq!(length(83.0), "1 min 23 s");
    }

    #[test]
    fn sections_from_probe() {
        let j = json!({
            "format": {"duration": "30.5", "size": "52428800", "bit_rate": "13750000", "format_long_name": "QuickTime / MOV"},
            "streams": [
                {"codec_type": "video", "codec_name": "hevc", "profile": "Main 10", "width": 2560, "height": 1440,
                 "avg_frame_rate": "144/1", "r_frame_rate": "144/1", "pix_fmt": "yuv420p10le", "color_transfer": "smpte2084", "color_range": "tv"},
                {"codec_type": "audio", "codec_name": "aac", "channels": 2, "sample_rate": "48000", "tags": {"title": "Game"}}
            ]
        });
        let s = sections("C:/x/clip.mp4", &j);
        assert_eq!(s.iter().map(|s| s.title.as_str()).collect::<Vec<_>>(), ["File", "Video", "Audio track 1 · Game"]);
        let v = &s[1].rows;
        assert!(v.contains(&("Codec".into(), "H.265 (HEVC) · Main 10 profile".into())));
        assert!(v.contains(&("Dynamic range".into(), "HDR10 (PQ)".into())));
        assert!(v.contains(&("Frame rate".into(), "144 fps".into())));
    }
}
