//! Export jobs: lossless stream copy, NVENC re-encode (fit-to-size / quality),
//! multi-segment merge, size verification + retry, clipboard hand-off.

use std::{
    collections::HashMap,
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicU64, Ordering},
        Mutex,
    },
};

use anyhow::{bail, Result};
use serde::{Deserialize, Serialize};
use super::Event;
use tokio::{
    io::{AsyncBufReadExt, AsyncReadExt, BufReader},
    sync::{watch, Semaphore},
};

use super::{
    media::AudioTrack,
    settings::Codec,
    util::{bind_to_job, sidecar_cmd},
};
use crate::planner::{self, Need, Source, Wish};

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(rename_all = "camelCase", default)]
pub struct Adv {
    pub rc: String,
    pub peak: f64,
    pub multipass: String,
    pub lookahead: u32,
    pub preset: String,
    pub tune: String,
    pub profile: String,
    pub depth: u32,
    pub bframes: u32,
    pub bref: String,
    pub gop_sec: f64,
    pub refs: String,
    pub spatial_aq: bool,
    pub aq_strength: u32,
    pub temporal_aq: bool,
    pub weighted_pred: bool,
    pub scale: String,
    pub crop: String,
    pub hdr: String,
    pub range: String,
    pub vsync: String,
    pub sharpen: f64,
    pub tracks: Vec<usize>,
    pub mix: bool,
    pub acodec: String,
    pub abitrate: u32,
    pub channels: String,
    pub sample_rate: u32,
    /// The file an audio-only export makes: "mp3" | "m4a" | "wav" | "flac".
    pub audio_format: String,
    /// Volume change in dB, by track.
    pub vols: Vec<f64>,
    pub loudnorm: bool,
    pub faststart: bool,
    pub keep_meta: bool,
    pub hwdec: bool,
    pub extra: String,
    /// How fast the clip plays: 2 is twice as fast. Original can't change it.
    pub speed: f64,
    /// A clip made of several parts of the picture (see `layout.rs`). `crop` is its shape then.
    /// Not saved: the settings keep which one of the library is in use.
    #[serde(skip)]
    pub layout: Option<super::layout::Layout>,
}

impl Default for Adv {
    fn default() -> Self {
        Adv {
            rc: "vbr".into(),
            peak: 2.0,
            multipass: "fullres".into(),
            lookahead: 20,
            preset: "p7".into(),
            tune: "hq".into(),
            profile: "high".into(),
            depth: 8,
            bframes: 4,
            bref: "middle".into(),
            gop_sec: 5.0,
            refs: "auto".into(),
            // Costs 5 VMAF points at Discord bitrates: there are no bits to spare for flat areas.
            spatial_aq: false,
            aq_strength: 4,
            temporal_aq: true,
            weighted_pred: false,
            scale: "lanczos".into(),
            crop: "src".into(),
            hdr: "keep".into(),
            range: "auto".into(),
            vsync: "cfr".into(),
            sharpen: 0.0,
            tracks: vec![0, 1],
            mix: true,
            acodec: "aac".into(),
            abitrate: 128,
            channels: "2".into(),
            sample_rate: 48000,
            audio_format: "mp3".into(),
            vols: Vec::new(),
            loudnorm: false,
            faststart: true,
            keep_meta: false,
            hwdec: true,
            extra: String::new(),
            speed: 1.0,
            layout: None,
        }
    }
}

impl Adv {
    /// The audio tracks that end up in the export, for a source with `available` of them.
    ///
    /// The choice is remembered between videos, so it can name tracks this one doesn't have.
    /// If none of them exist here, use the first track rather than exporting a silent clip.
    pub fn picked_tracks(&self, available: usize) -> Vec<usize> {
        if self.acodec == "none" {
            return Vec::new();
        }
        let picked: Vec<usize> = self.tracks.iter().copied().filter(|t| *t < available).collect();
        if picked.is_empty() && !self.tracks.is_empty() && available > 0 {
            return vec![0];
        }
        picked
    }

    /// Whether `tracks` (from `picked_tracks`) are mixed down into a single one.
    pub fn mixes(&self, tracks: &[usize]) -> bool {
        self.mix && tracks.len() > 1
    }

    pub fn volume(&self, track: usize) -> f64 {
        self.vols.get(track).copied().unwrap_or(0.0)
    }

    pub fn set_volume(&mut self, track: usize, db: f64) {
        if self.vols.len() <= track {
            self.vols.resize(track + 1, 0.0);
        }
        self.vols[track] = db;
        while self.vols.last() == Some(&0.0) {
            self.vols.pop();
        }
    }

    /// Bitrate of all exported audio together.
    pub fn audio_kbps(&self, available: usize) -> u32 {
        let tracks = self.picked_tracks(available);
        let mixed = self.mixes(&tracks);
        let n = if mixed { 1 } else { tracks.len() as u32 };
        match self.acodec.as_str() {
            "copy" if !mixed => 192 * n,
            _ => self.abitrate * n,
        }
    }

    /// Select or deselect one track of a source with `available` tracks.
    pub fn toggle_track(&mut self, track: usize, available: usize) {
        let mut picked = self.picked_tracks(available);
        if self.acodec == "none" {
            self.acodec = Adv::default().acodec;
        }
        if let Some(i) = picked.iter().position(|t| *t == track) {
            picked.remove(i);
        } else {
            picked.push(track);
        }
        // Keep remembered picks this video doesn't have, unless the user just chose silence.
        if !picked.is_empty() {
            picked.extend(self.tracks.iter().copied().filter(|t| *t >= available));
        }
        picked.sort();
        self.tracks = picked;
    }
}

/// The speed `req` is exported at: 1 in Original, which copies the streams.
pub fn speed_of(req: &ExportReq) -> f64 {
    if req.mode == "lossless" { 1.0 } else { clean_speed(req.adv.speed) }
}

/// A speed within what the filters handle; 1 for nonsense.
pub fn clean_speed(v: f64) -> f64 {
    if v.is_finite() && v > 0.0 { v.clamp(0.25, 4.0) } else { 1.0 }
}

fn changes_speed(speed: f64) -> bool {
    (speed - 1.0).abs() > 1e-3
}

/// atempo filters that change the sound's speed by `speed` without changing its pitch. One
/// atempo goes down to half speed.
fn tempo(speed: f64) -> Option<String> {
    if !changes_speed(speed) {
        return None;
    }
    let mut parts = Vec::new();
    let mut left = speed;
    while left < 0.5 {
        parts.push(s("atempo=0.5"));
        left /= 0.5;
    }
    parts.push(format!("atempo={left:.4}"));
    Some(parts.join(","))
}

/// Whether a track already contains the others ("Full mix").
pub fn is_full_mix(t: &AudioTrack) -> bool {
    let t = t.title.to_lowercase();
    t.contains("mix") || matches!(t.as_str(), "all" | "everything" | "master")
}

/// The tracks to start with. A full mix on its own, as adding its parts would play them twice.
/// Otherwise every named track, or the usual game + microphone pair.
pub fn default_tracks(audio: &[AudioTrack]) -> Vec<usize> {
    if audio.len() > 1 {
        if let Some(i) = audio.iter().position(is_full_mix) {
            return vec![i];
        }
        if audio.iter().all(|t| !t.title.is_empty()) {
            return (0..audio.len()).collect();
        }
    }
    Adv::default().tracks
}

/// An audio filter graph that mixes `tracks` into `out`. `pad` names a track's input pad
/// (ffmpeg and mpv spell them differently), so the preview mixes exactly like the export.
fn mix_graph(adv: &Adv, tracks: &[usize], pad: impl Fn(usize) -> String, extra: &str, out: &str) -> String {
    let mut graph = String::new();
    let mut inputs = String::new();
    for t in tracks {
        let vol = adv.volume(*t);
        if vol != 0.0 {
            graph.push_str(&format!("{}volume={vol}dB[v{t}];", pad(*t)));
            inputs.push_str(&format!("[v{t}]"));
        } else {
            inputs.push_str(&pad(*t));
        }
    }
    graph.push_str(&format!("{inputs}amix=inputs={}:normalize=0:duration=longest{extra}{out}", tracks.len()));
    graph
}

/// What mpv should play so a clip sounds like its export.
#[derive(Clone, Debug, PartialEq)]
pub enum Listen {
    /// Let mpv pick, as when just watching.
    Auto,
    Off,
    /// A single track (mpv's 1-based id).
    Track(usize),
    /// An mpv `lavfi-complex` graph.
    Graph(String),
}

pub fn listen(adv: &Adv, audio: &[AudioTrack]) -> Listen {
    let tracks = adv.picked_tracks(audio.len());
    let Some(first) = tracks.first().copied() else {
        return if audio.is_empty() { Listen::Auto } else { Listen::Off };
    };
    let pad = |t: usize| format!("[aid{}]", t + 1);
    if adv.mixes(&tracks) {
        return Listen::Graph(mix_graph(adv, &tracks, pad, "", "[ao]"));
    }
    // Separate tracks: players (and Discord) play the first one.
    match adv.volume(first) {
        vol if vol != 0.0 && adv.acodec != "copy" => Listen::Graph(format!("{}volume={vol}dB[ao]", pad(first))),
        _ if audio.len() == 1 => Listen::Auto,
        _ => Listen::Track(first + 1),
    }
}

#[derive(Deserialize, Clone, Debug, Default)]
#[serde(rename_all = "camelCase")]
pub struct ExportReq {
    pub input: String,
    pub segments: Vec<[f64; 2]>,
    /// "size" | "quality" | "lossless" | "audio"
    pub mode: String,
    pub limit_mb: f64,
    /// "h264" | "hevc" | "av1"
    pub codec: String,
    /// 0..100, quality mode only
    pub quality: f64,
    pub height: u32,
    pub fps: f64,
    /// Used by quality mode. Fit to size works out its own for every file.
    pub video_kbps: u32,
    /// Size mode: measure the footage and choose `height` / `fps` from that, within this wish.
    #[serde(skip)]
    pub auto_fit: Option<Wish>,
    /// The measurement, if the export sheet already made it for the same footage.
    #[serde(skip)]
    pub need: Option<Need>,
    pub merge: bool,
    pub out_dir: String,
    pub name: String,
    pub copy_clipboard: bool,
    pub reveal: bool,
    pub src_width: u32,
    pub src_height: u32,
    pub src_fps: f64,
    pub audio_tracks: usize,
    /// Source is HDR (PQ / HLG). Tone mapping only applies to HDR sources.
    #[serde(default)]
    pub src_hdr: bool,
    /// ffprobe's pixel format; anything but 8-bit 4:2:0 has to be converted for most encodes.
    #[serde(default)]
    pub src_pix_fmt: String,
    /// The source is stored sideways and turned by a display matrix (phone videos).
    /// `src_width` / `src_height` are the stored size.
    #[serde(default)]
    pub src_rotated: bool,
    pub adv: Adv,
}

#[derive(Serialize, Clone, Default, Debug)]
#[serde(rename_all = "camelCase")]
pub struct JobEvent {
    pub id: u64,
    pub state: String,
    pub phase: String,
    pub progress: f64,
    pub fps: f64,
    pub speed: f64,
    pub message: String,
    /// Of an error: what FFmpeg said.
    pub detail: String,
    pub outputs: Vec<String>,
    pub bytes: u64,
    /// Lines and frame rate of the result, once known.
    pub height: u32,
    pub out_fps: u32,
}

#[derive(Default)]
pub struct Jobs {
    next: AtomicU64,
    cancel: Mutex<HashMap<u64, watch::Sender<bool>>>,
}

impl Jobs {
    pub fn cancel(&self, id: u64) {
        if let Some(tx) = self.cancel.lock().unwrap().get(&id) {
            let _ = tx.send(true);
        }
    }

    /// Cancels everything and waits briefly for the jobs to delete their unfinished files.
    /// For app exit, where running exports would otherwise leave broken clips behind.
    pub fn shutdown(&self) {
        for tx in self.cancel.lock().unwrap().values() {
            let _ = tx.send(true);
        }
        let t = std::time::Instant::now();
        while !self.cancel.lock().unwrap().is_empty() && t.elapsed().as_secs() < 3 {
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
    }
}

fn encoder(codec: &str) -> &'static str {
    match codec {
        "hevc" => "hevc_nvenc",
        "av1" => "av1_nvenc",
        _ => "h264_nvenc",
    }
}

fn s<T: ToString>(v: T) -> String {
    v.to_string()
}

/// Video crop (x, y, w, h) for the chosen aspect preset.
pub fn crop_rect(preset: &str, w: u32, h: u32) -> Option<(u32, u32, u32, u32)> {
    let ratio = match preset {
        "916" => 9.0 / 16.0,
        "11" => 1.0,
        "43" => 4.0 / 3.0,
        "219" => 21.0 / 9.0,
        _ => return None,
    };
    let (w, h) = (w as f64, h as f64);
    let (cw, ch) = if w / h > ratio { (h * ratio, h) } else { (w, w / ratio) };
    let even = |v: f64| ((v / 2.0).floor() * 2.0) as u32;
    let (cw, ch) = (even(cw), even(ch));
    Some((even((w - cw as f64) / 2.0), even((h - ch as f64) / 2.0), cw, ch))
}

/// Stream maps, audio filters and audio codec.
fn audio_args(req: &ExportReq) -> Vec<String> {
    let a = &req.adv;
    let tracks = a.picked_tracks(req.audio_tracks);
    let mut out = vec![s("-map"), s("0:v:0")];
    if tracks.is_empty() {
        out.push(s("-an"));
        return out;
    }
    const LOUDNORM: &str = "loudnorm=I=-14:TP=-1.5:LRA=11";
    let lossless = req.mode == "lossless";
    let mix = a.mixes(&tracks);
    // The encoder for audio that can't be copied: as picked, or near transparent in Original.
    let encode = |stream: &str| -> Vec<String> {
        if lossless {
            // The source's channels and sample rate stay. Only the bits the change needs are spent.
            return vec![format!("-c:a{stream}"), s("aac"), format!("-b:a{stream}"), format!("{}k", a.abitrate.max(320))];
        }
        let acodec = if a.acodec == "copy" { s("aac") } else { a.acodec.clone() };
        let mut v = vec![format!("-c:a{stream}"), acodec, format!("-b:a{stream}"), format!("{}k", a.abitrate)];
        if a.channels != "src" {
            v.extend([format!("-ac:a{stream}"), a.channels.clone()]);
        }
        let sr = if a.acodec == "libopus" { 48000 } else { a.sample_rate };
        v.extend([format!("-ar:a{stream}"), s(sr)]);
        v
    };
    let tempo = tempo(speed_of(req));
    if mix {
        // A mix can't be stream copied, so it's encoded even if "copy" was picked.
        let mut extra = if a.loudnorm { format!(",{LOUDNORM}") } else { String::new() };
        if let Some(t) = &tempo {
            extra.push_str(&format!(",{t}"));
        }
        let fc = mix_graph(a, &tracks, |t| format!("[0:a:{t}]"), &extra, "[aout]");
        out.extend([s("-filter_complex"), fc, s("-map"), s("[aout]")]);
        out.extend(encode(""));
        return out;
    }
    // Original keeps every track as recorded unless its sound is changed.
    let copy_all = a.acodec == "copy" || lossless;
    let mut codecs = Vec::new();
    for (i, t) in tracks.iter().enumerate() {
        out.extend([s("-map"), format!("0:a:{t}")]);
        let mut f = Vec::new();
        if a.volume(*t) != 0.0 {
            f.push(format!("volume={}dB", a.volume(*t)));
        }
        if a.loudnorm {
            f.push(s(LOUDNORM));
        }
        // "Copy source" ignores volume and loudness, as it always has; Original honours them.
        if a.acodec == "copy" && !lossless {
            f.clear();
        }
        // A copied track can't change speed: it's encoded then.
        if let Some(t) = &tempo {
            f.push(t.clone());
        }
        if !copy_all || !f.is_empty() {
            if !f.is_empty() {
                out.extend([format!("-filter:a:{i}"), f.join(",")]);
            }
            codecs.extend(encode(&format!(":{i}")));
        } else {
            codecs.extend([format!("-c:a:{i}"), s("copy")]);
        }
    }
    out.extend(codecs);
    out
}

/// The audio formats an audio-only export can make: (id, extension, encoder).
pub const AUDIO_FORMATS: [(&str, &str, &str); 4] =
    [("mp3", "mp3", "libmp3lame"), ("m4a", "m4a", "aac"), ("wav", "wav", "pcm_s16le"), ("flac", "flac", "flac")];

fn audio_format(req: &ExportReq) -> (&'static str, &'static str, &'static str) {
    AUDIO_FORMATS.iter().copied().find(|f| f.0 == req.adv.audio_format).unwrap_or(AUDIO_FORMATS[0])
}

/// The extension of the files `req` makes.
pub fn extension(req: &ExportReq) -> &'static str {
    if req.mode == "audio" { audio_format(req).1 } else { "mp4" }
}

/// The tracks an audio-only export takes. "No audio" makes no sense there, so it falls back to
/// the first track like a choice this video doesn't have.
fn audio_only_tracks(req: &ExportReq) -> Vec<usize> {
    let a = Adv { acodec: if req.adv.acodec == "none" { "aac".into() } else { req.adv.acodec.clone() }, ..req.adv.clone() };
    let t = a.picked_tracks(req.audio_tracks);
    if t.is_empty() && req.audio_tracks > 0 { vec![0] } else { t }
}

/// One segment's audio, without the picture. Picked tracks are always mixed into one: an audio
/// file has room for a single stream.
fn audio_only_args(req: &ExportReq, seg: [f64; 2], out: &str) -> Vec<String> {
    let a = &req.adv;
    let tracks = audio_only_tracks(req);
    let mut args = global_args();
    args.extend(input_args(seg, &req.input));
    const LOUDNORM: &str = "loudnorm=I=-14:TP=-1.5:LRA=11";
    let tempo = tempo(speed_of(req));
    if tracks.len() > 1 {
        let mut extra = if a.loudnorm { format!(",{LOUDNORM}") } else { String::new() };
        if let Some(t) = &tempo {
            extra.push_str(&format!(",{t}"));
        }
        let fc = mix_graph(a, &tracks, |t| format!("[0:a:{t}]"), &extra, "[aout]");
        args.extend([s("-filter_complex"), fc, s("-map"), s("[aout]")]);
    } else if let Some(t) = tracks.first() {
        args.extend([s("-map"), format!("0:a:{t}")]);
        let mut f = Vec::new();
        if a.volume(*t) != 0.0 {
            f.push(format!("volume={}dB", a.volume(*t)));
        }
        if a.loudnorm {
            f.push(s(LOUDNORM));
        }
        if let Some(t) = &tempo {
            f.push(t.clone());
        }
        if !f.is_empty() {
            args.extend([s("-filter:a"), f.join(",")]);
        }
    }
    args.extend([s("-vn"), s("-sn"), s("-dn")]);
    args.extend(audio_encode_args(req));
    args.push(s(out));
    args
}

/// The codec and container options of an audio-only export, after its streams are picked.
fn audio_encode_args(req: &ExportReq) -> Vec<String> {
    let a = &req.adv;
    let (id, _, encoder) = audio_format(req);
    let mut args = vec![s("-c:a"), s(encoder)];
    if matches!(id, "mp3" | "m4a") {
        args.extend([s("-b:a"), format!("{}k", a.abitrate)]);
    }
    if a.channels != "src" {
        args.extend([s("-ac"), a.channels.clone()]);
    } else if id == "mp3" {
        // MP3 holds one or two channels: "Source" 5.1 would fail. Two keep a mono source mono-ish.
        args.extend([s("-ac"), s("2")]);
    }
    args.extend([s("-ar"), s(a.sample_rate)]);
    if id == "m4a" && a.faststart {
        args.extend([s("-movflags"), s("+faststart")]);
    }
    if !a.keep_meta {
        args.extend([s("-map_metadata"), s("-1"), s("-map_chapters"), s("-1")]);
    }
    args.extend(a.extra.split_whitespace().map(String::from));
    args
}

fn tail_args(req: &ExportReq) -> Vec<String> {
    let mut out = Vec::new();
    if req.adv.faststart {
        out.extend([s("-movflags"), s("+faststart")]);
    }
    if !req.adv.keep_meta {
        out.extend([s("-map_metadata"), s("-1"), s("-map_chapters"), s("-1")]);
    }
    out.extend(req.adv.extra.split_whitespace().map(String::from));
    out
}

fn input_args(seg: [f64; 2], input: &str) -> Vec<String> {
    vec![s("-ss"), format!("{:.3}", seg[0]), s("-to"), format!("{:.3}", seg[1]), s("-i"), s(input)]
}

/// Full argument list for one segment.
pub fn segment_args(req: &ExportReq, seg: [f64; 2], out: &str, video_kbps: u32) -> Vec<String> {
    if req.mode == "audio" {
        return audio_only_args(req, seg, out);
    }
    if req.mode == "lossless" {
        let mut args = global_args();
        args.extend(input_args(seg, &req.input));
        args.extend(audio_args(req));
        // Video is copied from the keyframe before the in point; the muxer keeps those
        // lead-in frames at negative timestamps and writes an edit list that skips them, so
        // the clip plays from the exact in point with audio in step. (No avoid_negative_ts:
        // shifting to zero would expose the lead-in and leave silence under it.)
        args.extend([s("-c:v"), s("copy")]);
        args.extend(tail_args(req));
        args.push(s(out));
        return args;
    }

    let (mut args, vf) = decode_args(req, seg);
    if !vf.is_empty() {
        args.extend([s("-vf"), vf.join(",")]);
    }
    args.extend(audio_args(req));
    args.extend(encoder_args(req, video_kbps));
    args.extend(tail_args(req));
    args.push(s(out));
    args
}

fn global_args() -> Vec<String> {
    vec![s("-hide_banner"), s("-y"), s("-nostats"), s("-progress"), s("pipe:1")]
}

fn scales_down(req: &ExportReq) -> bool {
    req.height > 0 && req.height < req.src_height
}

fn ten_bit(req: &ExportReq) -> bool {
    req.adv.depth == 10 && req.codec != "h264"
}

/// The frame rate to convert to, if it isn't the source's.
fn new_fps(req: &ExportReq) -> Option<f64> {
    (req.fps > 0.0 && req.fps < req.src_fps - 0.5).then_some(req.fps)
}

fn out_fps(req: &ExportReq) -> f64 {
    new_fps(req).unwrap_or(req.src_fps.max(1.0))
}

/// The layout the clip is made with. Phone videos (stored sideways) can't have one: they're
/// upright already.
pub fn layout_of(req: &ExportReq) -> Option<&super::layout::Layout> {
    req.adv.layout.as_ref().filter(|_| !req.src_rotated && matches!(req.mode.as_str(), "size" | "quality"))
}

/// Arguments up to and including the input, and the picture filters for it.
fn decode_args(req: &ExportReq, seg: [f64; 2]) -> (Vec<String>, Vec<String>) {
    let a = &req.adv;
    let mut args = global_args();
    // Rotated sources keep their display matrix (no autorotate below), so the shape the viewer
    // picked has to be cut out of the sideways frame.
    let layout = layout_of(req);
    let crop = if layout.is_some() {
        None
    } else if req.src_rotated {
        crop_rect(&a.crop, req.src_height, req.src_width).map(|(x, y, w, h)| (y, x, h, w))
    } else {
        crop_rect(&a.crop, req.src_width, req.src_height)
    };
    // zscale needs HDR transfer tags to tone map; on SDR input it fails ("no path between colorspaces").
    let tonemap = a.hdr == "tonemap" && req.src_hdr;
    // A range change needs a conversion that CUDA frames can't do (scale_cuda has no range option),
    // so it goes through the CPU path like the other filters.
    let cpu_filters = crop.is_some() || layout.is_some() || tonemap || a.sharpen > 0.0 || a.range != "auto";
    let gpu_frames = a.hwdec && !cpu_filters;
    if a.hwdec {
        args.extend([s("-hwaccel"), s("cuda")]);
        if gpu_frames {
            args.extend([s("-hwaccel_output_format"), s("cuda")]);
        }
    }
    if req.src_rotated {
        // GPU frames are never auto-rotated; keep the CPU path the same.
        args.push(s("-noautorotate"));
    }
    args.extend(input_args(seg, &req.input));

    let (ten_bit, scale_needed) = (ten_bit(req), scales_down(req));
    let mut vf: Vec<String> = Vec::new();
    // First, so frames that are dropped anyway (a 120 fps recording at 60) don't go through the rest.
    let speed = speed_of(req);
    if changes_speed(speed) {
        vf.push(format!("setpts=PTS/{speed:.4}"));
    }
    if let Some(fps) = new_fps(req) {
        vf.push(format!("fps={fps}"));
    }
    if gpu_frames {
        // 8-bit encodes reject the 10-bit or 4:2:2 / 4:4:4 frames such sources decode to.
        let to_8bit = !ten_bit && !matches!(req.src_pix_fmt.as_str(), "" | "yuv420p" | "yuvj420p" | "nv12");
        if scale_needed || ten_bit || to_8bit {
            let h = if scale_needed { req.height } else { req.src_height };
            let mut f = format!("scale_cuda=w=-2:h={h}:interp_algo={}", a.scale);
            if ten_bit {
                f.push_str(":format=p010le");
            } else if to_8bit {
                f.push_str(":format=nv12");
            }
            vf.push(f);
        }
    } else {
        if let Some(l) = layout {
            vf.push(l.graph(req.src_width, req.src_height).0);
        } else if let Some((x, y, w, h)) = crop {
            vf.push(format!("crop={w}:{h}:{x}:{y}"));
        }
        if tonemap {
            vf.push(s("zscale=t=linear:npl=100,format=gbrpf32le,zscale=p=bt709,tonemap=hable:desat=0,zscale=t=bt709:m=bt709:r=tv"));
        }
        if scale_needed {
            vf.push(format!("scale=-2:{}:flags={}", req.height, a.scale));
        }
        if a.sharpen > 0.0 {
            vf.push(format!("unsharp=5:5:{:.2}", a.sharpen));
        }
        vf.push(s(if ten_bit { "format=p010le" } else { "format=yuv420p" }));
    }
    (args, vf)
}

/// Video encoder and rate control.
fn encoder_args(req: &ExportReq, video_kbps: u32) -> Vec<String> {
    let a = &req.adv;
    let ten_bit = ten_bit(req);
    let mut args = Vec::new();
    // Lossless ignores any bitrate target, so it can't fit a size limit; Fit to size uses hq instead.
    let tune = match (a.tune.as_str(), req.codec.as_str()) {
        ("lossless", _) if req.mode == "size" => "hq",
        // NVENC's best tuning, worth 5 VMAF points. H.264 doesn't have it.
        ("hq", "hevc" | "av1") => "uhq",
        ("hq_std", _) => "hq",
        (t, _) => t,
    };
    args.extend([s("-c:v"), s(encoder(&req.codec)), s("-preset"), a.preset.clone(), s("-tune"), s(tune)]);
    // 10-bit HEVC needs Main 10.
    let profile = match req.codec.as_str() {
        "hevc" if ten_bit => Some("main10"),
        "av1" => None, // av1_nvenc has no -profile option
        c => Some(profile_for(c, &a.profile)),
    };
    if let Some(p) = profile {
        args.extend([s("-profile:v"), s(p)]);
    }
    match (req.mode.as_str(), a.rc.as_str()) {
        ("size", "cbr") | ("quality", "cbr") => {
            args.extend([s("-rc"), s("cbr"), s("-b:v"), format!("{video_kbps}k"), s("-bufsize"), format!("{}k", video_kbps * 2)]);
        }
        ("size", _) | ("quality", "vbr") => {
            let max = (video_kbps as f64 * a.peak).round() as u32;
            args.extend([
                s("-rc"), s("vbr"), s("-b:v"), format!("{video_kbps}k"),
                s("-maxrate"), format!("{max}k"), s("-bufsize"), format!("{}k", max.max(video_kbps) * 2),
            ]);
        }
        (_, "qp") => {
            let qp = (34.0 - req.quality * 0.18).round() as i32;
            args.extend([s("-rc"), s("constqp"), s("-qp"), s(qp)]);
        }
        _ => {
            let cq = (34.0 - req.quality * 0.18).round() as i32;
            args.extend([s("-rc"), s("vbr"), s("-cq"), s(cq), s("-b:v"), s("0")]);
        }
    }
    args.extend([s("-multipass"), a.multipass.clone()]);
    if a.lookahead > 0 {
        args.extend([s("-rc-lookahead"), s(a.lookahead)]);
    }
    if a.weighted_pred {
        args.extend([s("-weighted_pred"), s("1"), s("-bf"), s("0")]);
    } else {
        args.extend([s("-bf"), s(a.bframes)]);
        if a.bframes > 0 {
            args.extend([s("-b_ref_mode"), a.bref.clone()]);
        }
    }
    args.extend([s("-g"), s((a.gop_sec * out_fps(req)).round() as u32)]);
    if a.refs != "auto" {
        args.extend([s("-refs"), a.refs.clone()]);
    }
    // NVENC refuses to open with adaptive quantization in lossless mode.
    let lossless_tune = tune == "lossless";
    if a.spatial_aq && !lossless_tune {
        args.extend([s("-spatial-aq"), s("1"), s("-aq-strength"), s(a.aq_strength)]);
    }
    if a.temporal_aq && !lossless_tune {
        args.extend([s("-temporal-aq"), s("1")]);
    }
    if req.codec == "hevc" {
        // Apple devices only play HEVC in MP4 under this tag.
        args.extend([s("-tag:v"), s("hvc1")]);
    }
    if a.range != "auto" {
        args.extend([s("-color_range"), a.range.clone()]);
    }
    args.extend([s("-fps_mode"), s(if a.vsync == "vfr" { "passthrough" } else { "cfr" })]);
    args
}

/// The profile that is used for `codec` when `picked` is set: that one, if the codec has it.
pub fn profile_for(codec: &str, picked: &str) -> &'static str {
    let all: &[&'static str] = match codec {
        "hevc" => &["main", "main10"],
        "av1" => &["main"],
        _ => &["high", "main", "baseline"],
    };
    all.iter().find(|p| **p == picked).unwrap_or(&all[0])
}

/// The command shown in the Advanced panel (first segment).
pub fn preview(req: &ExportReq) -> String {
    let seg = req.segments.first().copied().unwrap_or([0.0, 0.0]);
    let out = Path::new(&req.out_dir).join(format!("{}.{}", req.name, extension(req)));
    let args = segment_args(req, seg, &out.to_string_lossy(), req.video_kbps);
    let q = |a: &String| {
        if a.contains(' ') || a.contains(';') || a.contains('[') || a.contains('\'') {
            format!("\"{a}\"")
        } else {
            a.clone()
        }
    };
    let mut s = String::from("ffmpeg");
    for a in args.iter().filter(|a| !matches!(a.as_str(), "-hide_banner" | "-nostats" | "-y")) {
        if a == "-progress" || a == "pipe:1" {
            continue;
        }
        s.push(' ');
        s.push_str(&q(a));
    }
    s
}

/// Turns a typed or templated name into one Windows accepts.
fn clean_name(name: &str) -> String {
    let clean: String = name
        .chars()
        .map(|c| if c.is_control() || r#"<>:"/\|?*"#.contains(c) { '_' } else { c })
        .take(180) // a file name can't be longer than 255
        .collect();
    let clean = clean.trim().trim_end_matches(['.', ' ']);
    // Device names are reserved even with an extension ("con.mp4").
    let base = clean.split('.').next().unwrap_or_default().trim_end().to_ascii_uppercase();
    let numbered = |p: &str| base.strip_prefix(p).is_some_and(|n| n.len() == 1 && n.as_bytes()[0].is_ascii_digit());
    if clean.is_empty() {
        "clip".into()
    } else if matches!(base.as_str(), "CON" | "PRN" | "AUX" | "NUL") || numbered("COM") || numbered("LPT") {
        format!("_{clean}")
    } else {
        clean.into()
    }
}

/// Picks a free file name and claims it with an empty file, so two exports running at the same
/// time never write to the same one.
fn claim_path(dir: &Path, name: &str, ext: &str) -> Result<PathBuf> {
    let clean = clean_name(name);
    let mut n = 1;
    loop {
        let p = dir.join(if n == 1 { format!("{clean}.{ext}") } else { format!("{clean} ({n}).{ext}") });
        match std::fs::OpenOptions::new().write(true).create_new(true).open(&p) {
            Ok(_) => return Ok(p),
            Err(_) if p.exists() => n += 1,
            Err(e) => bail!("{CANT_WRITE}{}: {e}", dir.display()),
        }
    }
}

/// Runs ffmpeg, reporting `out_time` progress in seconds.
async fn run_ffmpeg(args: &[String], cancel: &mut watch::Receiver<bool>, on_progress: impl FnMut(f64, f64, f64)) -> Result<()> {
    run_ffmpeg_log(args, cancel, on_progress).await.map(|_| ())
}

/// `run_ffmpeg`, returning what ffmpeg logged.
async fn run_ffmpeg_log(
    args: &[String],
    cancel: &mut watch::Receiver<bool>,
    mut on_progress: impl FnMut(f64, f64, f64),
) -> Result<String> {
    let mut child = sidecar_cmd("ffmpeg")?
        .args(args)
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()?;
    bind_to_job(&child);
    let stdout = child.stdout.take().unwrap();
    let mut stderr = child.stderr.take().unwrap();
    let err_task = tokio::spawn(async move {
        // Not read_to_string: file tags can put invalid UTF-8 in the log, which would drop all of it.
        let mut buf = Vec::new();
        let _ = stderr.read_to_end(&mut buf).await;
        String::from_utf8_lossy(&buf).into_owned()
    });
    let mut lines = BufReader::new(stdout).lines();
    let (mut fps, mut speed) = (0.0, 0.0);
    let run = async {
        while let Ok(Some(l)) = lines.next_line().await {
            if let Some((k, v)) = l.split_once('=') {
                match k {
                    "fps" => fps = v.trim().parse().unwrap_or(fps),
                    "speed" => speed = v.trim().trim_end_matches('x').parse().unwrap_or(speed),
                    // `out_time_ms` says the same once more.
                    "out_time_us" => {
                        if let Ok(us) = v.trim().parse::<f64>() {
                            on_progress(us / 1_000_000.0, fps, speed);
                        }
                    }
                    _ => {}
                }
            }
        }
        child.wait().await
    };
    tokio::select! {
        status = run => {
            let status = status?;
            if !status.success() {
                let err = err_task.await.unwrap_or_default();
                if err.contains("does not support the required nvenc API version") {
                    bail!("Your NVIDIA driver is too old to export. Update it to version 610 or newer.");
                }
                let tail: Vec<&str> = err.lines().filter(|l| !l.trim().is_empty()).collect();
                let tail = tail[tail.len().saturating_sub(16)..].join("\n");
                bail!("{FFMPEG_FAILED}{tail}");
            }
            return Ok(err_task.await.unwrap_or_default());
        }
        _ = cancel.changed() => {}
    }
    // Wait for ffmpeg to really be gone: until then it holds the file we're about to delete.
    let _ = child.kill().await;
    bail!("cancelled")
}

/// How errors about the folder for clips, and those from FFmpeg, start.
const CANT_WRITE: &str = "can't write to ";
const FFMPEG_FAILED: &str = "ffmpeg failed: ";

/// An export's error in words that say what to do about it, and the technical details, if they
/// help any further.
fn explain(error: &str, req: &ExportReq) -> (String, String) {
    let low = error.to_lowercase();
    let has = |any: &[&str]| any.iter().any(|s| low.contains(s));
    let ours = !error.starts_with(FFMPEG_FAILED);
    let say = if has(&["no space left", "not enough space", "os error 112"]) {
        "The disk is full. Free up some space, or pick another folder in Settings, Files".into()
    } else if error.starts_with(CANT_WRITE) {
        format!("Clips can't be saved in {}. Pick another folder in Settings, Files", req.out_dir)
    } else if !Path::new(&req.input).is_file() {
        "The recording isn't there anymore. It was moved, renamed or deleted".into()
    } else if ours && error.ends_with('.') {
        // Written for people already.
        return (error.into(), String::new());
    } else if ours && has(&["not found (run"]) {
        "A part of Clipdat is missing. Install it again".into()
    } else if !req.adv.extra.trim().is_empty()
        && has(&["unrecognized option", "option not found", "splitting the argument list", "error parsing", "unable to parse", "undefined constant", "error setting option", "error applying encoder options"])
    {
        "FFmpeg doesn't accept the extra arguments. Check them at the bottom of More options".into()
    } else if has(&["out of memory", "cannot allocate memory"]) {
        "The graphics card ran out of memory. Close a game or another program, then export again".into()
    } else if has(&["openencodesession", "no capable devices", "nvencodeapi", "nvcuda", "cuda_error", "incompatible client key", "no nvenc"]) {
        "The graphics card couldn't make the clip. Close other programs that record or stream, then export again. If that doesn't help, update its driver".into()
    } else if has(&["invalid data found", "moov atom", "error while decoding", "corrupt"]) {
        "This part of the recording is damaged. Try a different part of it".into()
    } else {
        "The export didn't work. Try it once more, or with the Default preset in More options".into()
    };
    (say, error.strip_prefix(FFMPEG_FAILED).unwrap_or(error).to_string())
}

pub fn start(ui: smol::channel::Sender<Event>, jobs: &'static Jobs, req: ExportReq) -> Result<u64> {
    if req.segments.is_empty() {
        bail!("There's nothing to export");
    }
    if req.mode == "audio" && req.audio_tracks == 0 {
        bail!("This video has no sound");
    }
    let id = jobs.next.fetch_add(1, Ordering::Relaxed) + 1;
    let (tx, rx) = watch::channel(false);
    jobs.cancel.lock().unwrap().insert(id, tx);
    tokio::spawn(async move {
        let emit = |e: JobEvent| {
            let _ = ui.try_send(Event::Job(e));
        };
        let result = async {
            // Originals are only copied, and audio doesn't touch the graphics card.
            let _turn = if matches!(req.mode.as_str(), "lossless" | "audio") { None } else { Some(turn(id, rx.clone(), &emit).await?) };
            run_job(id, &req, rx, &emit).await
        }
        .await;
        jobs.cancel.lock().unwrap().remove(&id);
        match result {
            Ok((outputs, bytes)) => {
                let mut msg = String::new();
                if req.copy_clipboard {
                    let o = outputs.clone();
                    match tokio::task::spawn_blocking(move || super::util::copy_files_to_clipboard(&o)).await {
                        Ok(Ok(())) => msg = "copied".into(),
                        _ => msg = "clipboard failed".into(),
                    }
                }
                if req.reveal {
                    if let Some(f) = outputs.first() {
                        super::util::reveal_in_explorer(f);
                    }
                }
                emit(JobEvent { id, state: "done".into(), phase: "done".into(), progress: 1.0, outputs, bytes, message: msg, ..Default::default() });
            }
            Err(e) => {
                let cancelled = e.to_string() == "cancelled";
                let (message, detail) = if cancelled { (e.to_string(), String::new()) } else { explain(&e.to_string(), &req) };
                emit(JobEvent {
                    id,
                    state: if cancelled { "cancelled" } else { "error" }.into(),
                    message,
                    detail,
                    ..Default::default()
                });
            }
        }
    });
    Ok(id)
}

/// Waits until fewer than two other exports are encoding. They share one graphics card, so more at
/// once finish no sooner, and the driver refuses encoders over its limit.
async fn turn(id: u64, mut cancel: watch::Receiver<bool>, emit: &impl Fn(JobEvent)) -> Result<tokio::sync::SemaphorePermit<'static>> {
    static TURNS: Semaphore = Semaphore::const_new(2);
    if let Ok(t) = TURNS.try_acquire() {
        return Ok(t);
    }
    emit(JobEvent { id, state: "running".into(), phase: "waiting".into(), ..Default::default() });
    tokio::select! {
        t = TURNS.acquire() => Ok(t?),
        _ = cancel.changed() => bail!("cancelled"),
    }
}

async fn run_job(
    id: u64,
    req: &ExportReq,
    mut cancel: watch::Receiver<bool>,
    emit: &impl Fn(JobEvent),
) -> Result<(Vec<String>, u64)> {
    let out_dir = PathBuf::from(&req.out_dir);
    tokio::fs::create_dir_all(&out_dir).await.map_err(|e| anyhow::anyhow!("{CANT_WRITE}{}: {e}", out_dir.display()))?;
    let tmp = std::env::temp_dir().join(format!("clipdat-job-{}-{id}", std::process::id()));
    tokio::fs::create_dir_all(&tmp).await?;
    let mut finals = Vec::new();
    let result = export_files(id, req, &mut cancel, emit, &out_dir, &tmp, &mut finals).await;
    // However it ended (done, failed, cancelled), leave no scratch files or broken clips behind.
    let _ = tokio::fs::remove_dir_all(&tmp).await;
    if result.is_err() {
        for f in &finals {
            let _ = tokio::fs::remove_file(f).await;
        }
    }
    result
}

/// The work of `run_job`. Output files are added to `finals` as soon as they exist.
async fn export_files(
    id: u64,
    req: &ExportReq,
    cancel: &mut watch::Receiver<bool>,
    emit: &impl Fn(JobEvent),
    out_dir: &Path,
    tmp: &Path,
    finals: &mut Vec<PathBuf>,
) -> Result<(Vec<String>, u64)> {
    let total: f64 = req.segments.iter().map(len).sum();
    let merge = req.merge && req.segments.len() > 1;

    // Final destinations, and the segments that go into each.
    let files: Vec<Vec<[f64; 2]>> = if merge { vec![req.segments.clone()] } else { req.segments.iter().map(|s| vec![*s]).collect() };
    for i in 0..files.len() {
        let name = if files.len() == 1 { req.name.clone() } else { format!("{}_{}", req.name, i + 1) };
        finals.push(claim_path(out_dir, &name, extension(req))?);
    }

    let mut req = req.clone();
    let mut done = 0.0;
    let mut bytes = 0;
    for (segs, file) in files.iter().zip(finals.iter()) {
        let dur: f64 = segs.iter().map(len).sum();
        let report = |p: Step| {
            let progress = ((done + p.progress * dur) / total).clamp(0.0, 1.0);
            emit(JobEvent { id, state: "running".into(), phase: p.phase.into(), progress, fps: p.fps, speed: p.speed, height: p.height, out_fps: p.out_fps, ..Default::default() });
        };
        bytes += export_file(&mut req, segs, file, tmp, cancel, &report).await?;
        done += dur;
    }
    Ok((finals.iter().map(|p| p.to_string_lossy().into_owned()).collect(), bytes))
}

fn len(s: &[f64; 2]) -> f64 {
    (s[1] - s[0]).max(0.01)
}

/// Progress of one output file.
#[derive(Clone, Copy, Default)]
struct Step {
    phase: &'static str,
    progress: f64,
    fps: f64,
    speed: f64,
    height: u32,
    out_fps: u32,
}

/// Writes one output file and returns its size. In size mode that is never over the limit.
async fn export_file(
    req: &mut ExportReq,
    segs: &[[f64; 2]],
    file: &Path,
    tmp: &Path,
    cancel: &mut watch::Receiver<bool>,
    report: &impl Fn(Step),
) -> Result<u64> {
    let size_of = |p: &Path| std::fs::metadata(p).map(|m| m.len()).unwrap_or(0);
    if req.mode != "size" {
        let phase = match req.mode.as_str() {
            "lossless" => "copying",
            "audio" => "extracting",
            _ => "encoding",
        };
        let rates = vec![Rate { kbps: req.video_kbps.max(100), then: None }; segs.len()];
        encode(req, segs, file, tmp, &rates, phase, cancel, report).await?;
        return Ok(size_of(file));
    }

    // How long the file plays.
    let dur: f64 = segs.iter().map(len).sum::<f64>() / speed_of(req);
    let limit = req.limit_mb * 1_000_000.0;
    let audio = req.adv.audio_kbps(req.audio_tracks);
    let budget = planner::size_kbps(dur, req.limit_mb, audio);
    if let Some(wish) = req.auto_fit {
        let need = match req.need {
            Some(n) => Some(n),
            None => {
                report(Step { phase: "analyzing", ..Default::default() });
                complexity(req, segs, tmp, cancel).await?
            }
        };
        // Without a measurement the plan's guess stands.
        if let Some(need) = need {
            let src = Source { width: req.src_width, height: req.src_height, fps: req.src_fps };
            let pick = planner::fit(need, budget, codec_of(&req.codec), src, wish);
            let (h, f) = match planner::rival(need, budget, codec_of(&req.codec), src, wish, pick) {
                Some(other) => {
                    report(Step { phase: "comparing", ..Default::default() });
                    best_rung(req, segs, tmp, cancel, budget, pick, other).await?
                }
                None => pick,
            };
            (req.height, req.fps) = (h, f as f64);
        }
    }

    // The video bitrate the file should end up with. Corrected if it doesn't.
    let mut aim = budget;
    let audio_bytes = audio as f64 * dur * 125.0;
    let mut kept = 0;
    let mut last = 0;
    for attempt in 0..3 {
        // A retry goes next to the real file, so a worse result never replaces a good one.
        let target = if attempt == 0 { file.to_path_buf() } else { tmp.join("retry.mp4") };
        let phase = match (attempt, kept) {
            (0, _) => "encoding",
            (_, 0) => "re-encoding",
            _ => "refining",
        };
        encode(req, segs, &target, tmp, &plan_rates(req, segs, aim), phase, cancel, report).await?;
        last = size_of(&target);
        let fits = last as f64 <= limit;
        if fits && last > kept {
            if attempt > 0 {
                tokio::fs::copy(&target, file).await?;
            }
            kept = last;
        }
        // Done, unless there's clearly room left for a better picture. Footage that stays far below
        // the limit (a still desktop) already looks as good as it gets.
        let fill = last as f64 / limit;
        // Another full encode only pays when it brings a clearly better picture: from 85% full on,
        // the last few percent of bitrate don't show.
        if kept > 0 && (attempt > 0 || fill > 0.85 || fill < 0.55 || budget * dur * 125.0 < limit * 0.9) {
            break;
        }
        let want = if attempt == 0 { 0.97 } else { 0.94 };
        let ratio = (limit * want - audio_bytes).max(1.0) / (last as f64 - audio_bytes).max(1.0);
        aim *= ratio.clamp(0.2, 1.6);
    }
    if kept == 0 {
        bail!(
            "Still {:.1} MB after retrying, over the {} MB limit. Trim the clip or pick a bigger limit.",
            last as f64 / 1e6,
            req.limit_mb
        );
    }
    Ok(kept)
}

fn out_height(req: &ExportReq) -> u32 {
    if req.height > 0 { req.height.min(req.src_height) } else { req.src_height }
}

/// After a failed encode: gives up the next thing this GPU may not support. False if nothing's left.
fn relax(req: &mut ExportReq) -> bool {
    if req.adv.tune == "hq" && req.codec != "h264" {
        // Older GPUs don't have the ultra high quality tuning.
        req.adv.tune = "hq_std".into();
    } else if req.adv.hwdec {
        // NVDEC doesn't decode everything (ProRes, 4:4:4, AV1 on older cards…).
        req.adv.hwdec = false;
    } else {
        return false;
    }
    true
}

/// The bitrate to ask NVENC for in one segment.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Rate {
    kbps: u32,
    /// Seconds into the segment where another bitrate takes over, and which.
    then: Option<(f64, u32)>,
}

/// The bitrates that make a file land on its size.
///
/// H.264 NVENC rounds the average down to whole KiB per frame: at 60 fps it only has a step every
/// 491 kbps, and asking for anything in between wastes up to a fifth of a small budget. So part of
/// the clip gets the step above, and the rest the step below.
fn plan_rates(req: &ExportReq, segs: &[[f64; 2]], aim: f64) -> Vec<Rate> {
    let flat = |k: f64| vec![Rate { kbps: k.max(100.0) as u32, then: None }; segs.len()];
    match req.codec.as_str() {
        "h264" => {}
        "hevc" => return flat(aim / 1.055),
        _ => return flat(aim / 1.07),
    }
    let fps = out_fps(req);
    let step = 8.192 * fps;
    // Measured: where the output of step `n` ends up.
    let lands = |n: f64| n * step * 1.052 + 95.0 * fps / 60.0;
    // The middle of the step, safe from rounding.
    let ask = |n: f64| ((n + 0.5) * step) as u32;
    let n = ((aim - 95.0 * fps / 60.0) / (step * 1.052)).floor();
    if n < 1.0 {
        return flat(aim);
    }
    let (low, high) = (ask(n), ask(n + 1.0));
    let high_share = ((aim - lands(n)) / (lands(n + 1.0) - lands(n))).clamp(0.0, 1.0);
    // Seconds that can still have the better bitrate.
    let mut room = high_share * segs.iter().map(len).sum::<f64>();
    let gop = req.adv.gop_sec.max(0.5);
    // A cut is in the clip's time, which a speed change moves away from the recording's.
    let can_split = req.adv.vsync != "vfr" && req.adv.extra.trim().is_empty() && !changes_speed(speed_of(req));
    segs.iter()
        .map(|s| {
            let dur = len(s);
            if dur <= room {
                room -= dur;
                return Rate { kbps: high, then: None };
            }
            // Cut between two keyframes, so the seam costs nothing. The better half goes last, as
            // that's where the highlight tends to be.
            let cut = ((dur - room) / gop).ceil() * gop;
            if !can_split || dur < 2.0 * gop || cut > dur - 1.0 {
                return Rate { kbps: low, then: None };
            }
            room -= dur - cut;
            Rate { kbps: low, then: Some((cut, high)) }
        })
        .collect()
}

/// One segment in a single ffmpeg run, with bitrate `kbps[1]` from `cut` seconds on.
#[allow(clippy::too_many_arguments)]
async fn encode_split(
    req: &mut ExportReq,
    seg: [f64; 2],
    cut: f64,
    kbps: [u32; 2],
    out: &Path,
    tmp: &Path,
    phase: &'static str,
    cancel: &mut watch::Receiver<bool>,
    report: &impl Fn(Step),
) -> Result<()> {
    let name = |p: &Path| p.to_string_lossy().into_owned();
    let parts = [tmp.join("part0.mp4"), tmp.join("part1.mp4")];
    let sound = tmp.join("sound.mp4");
    let has_audio = !req.adv.picked_tracks(req.audio_tracks).is_empty();
    let dur = len(&seg);
    loop {
        let (mut args, mut vf) = decode_args(req, seg);
        // Settle the frame rate before cutting, so no frame is lost or doubled at the seam.
        if new_fps(req).is_none() {
            vf.push(format!("fps={}", out_fps(req)));
        }
        args.extend([
            s("-filter_complex"),
            format!(
                "[0:v:0]{},split[p][q];[p]trim=end={cut},setpts=PTS-STARTPTS[va];[q]trim=start={cut},setpts=PTS-STARTPTS[vb]",
                vf.join(",")
            ),
        ]);
        for ((label, part), kbps) in ["[va]", "[vb]"].into_iter().zip(&parts).zip(kbps) {
            args.extend([s("-map"), s(label), s("-an")]);
            args.extend(encoder_args(req, kbps));
            args.extend(req.adv.extra.split_whitespace().map(String::from));
            args.push(name(part));
        }
        if has_audio {
            // All but the leading `-map 0:v:0`.
            args.extend(audio_args(req).into_iter().skip(2));
            args.push(name(&sound));
        }
        for p in parts.iter().chain([&sound]) {
            let _ = std::fs::remove_file(p);
        }
        // ffmpeg reports nothing until the second half has started, so go by what's on disk.
        let expected = (kbps[0] as f64 * cut + kbps[1] as f64 * (dur - cut)) * 125.0;
        let t = std::time::Instant::now();
        let (height, fps) = (out_height(req), out_fps(req));
        let watch_files = async {
            loop {
                tokio::time::sleep(std::time::Duration::from_millis(250)).await;
                let bytes: u64 = parts.iter().filter_map(|p| std::fs::metadata(p).ok()).map(|m| m.len()).sum();
                let progress = (bytes as f64 / expected).min(0.98);
                let speed = progress * dur / t.elapsed().as_secs_f64();
                report(Step { phase, progress, fps: speed * fps, speed, height, out_fps: fps.round() as u32 });
            }
        };
        let run = run_ffmpeg(&args, cancel, |_, _, _| {});
        let result = tokio::select! {
            r = run => r,
            () = watch_files => unreachable!(),
        };
        match result {
            Ok(()) => break,
            Err(e) if e.to_string() == "cancelled" || !relax(req) => return Err(e),
            Err(_) => {}
        }
    }
    let list = tmp.join("parts.txt");
    tokio::fs::write(&list, "file 'part0.mp4'\nfile 'part1.mp4'\n").await?;
    let mut args = vec![s("-hide_banner"), s("-y"), s("-nostats")];
    // Tags come from the source, as in a normal export.
    args.extend(input_args(seg, &req.input));
    args.extend([s("-f"), s("concat"), s("-safe"), s("0"), s("-i"), name(&list)]);
    if has_audio {
        args.extend([s("-i"), name(&sound), s("-map"), s("1:v"), s("-map"), s("2:a")]);
    } else {
        args.extend([s("-map"), s("1:v")]);
    }
    args.extend([s("-c"), s("copy")]);
    if req.adv.faststart {
        args.extend([s("-movflags"), s("+faststart")]);
    }
    let meta = if req.adv.keep_meta { "0" } else { "-1" };
    args.extend([s("-map_metadata"), s(meta), s("-map_chapters"), s("-1"), name(out)]);
    run_ffmpeg(&args, cancel, |_, _, _| {}).await
}

/// One full pass over `segs` into `out`, joining them if there are several.
#[allow(clippy::too_many_arguments)]
async fn encode(
    req: &mut ExportReq,
    segs: &[[f64; 2]],
    out: &Path,
    tmp: &Path,
    rates: &[Rate],
    phase: &'static str,
    cancel: &mut watch::Receiver<bool>,
    report: &impl Fn(Step),
) -> Result<()> {
    let total: f64 = segs.iter().map(len).sum();
    let join = segs.len() > 1;
    let mut done = 0.0;
    let mut parts = Vec::new();
    // Joined audio is cut to WAV and encoded once at the end: compressed parts stream-copied
    // together leave gaps and broken timestamps where they meet.
    let audio_parts = join && req.mode == "audio";
    let final_req = req.clone();
    if audio_parts {
        req.adv.audio_format = "wav".into();
        req.adv.extra.clear();
    }
    for (i, seg) in segs.iter().enumerate() {
        let target = if join { tmp.join(format!("seg{i}.{}", extension(req))) } else { out.to_path_buf() };
        let overall = |part: f64| (done + part * len(seg)) / total * if join { 0.97 } else { 1.0 };
        if let Some((cut, high)) = rates[i].then {
            let part = |s: Step| report(Step { progress: overall(s.progress), ..s });
            encode_split(req, *seg, cut, [rates[i].kbps, high], &target, tmp, phase, cancel, &part).await?;
            done += len(seg);
            parts.push(target);
            continue;
        }
        loop {
            let args = segment_args(req, *seg, &target.to_string_lossy(), rates[i].kbps);
            let height = if req.mode == "audio" { 0 } else { out_height(req) };
            let on_progress = |t: f64, fps, speed| {
                let progress = overall((t * speed_of(req) / len(seg)).min(1.0));
                report(Step { phase, progress, fps, speed, height, out_fps: out_fps(req).round() as u32 });
            };
            let Err(e) = run_ffmpeg(&args, cancel, on_progress).await else { break };
            // Only the video encoder has settings to give up.
            if req.mode == "lossless" || req.mode == "audio" || e.to_string() == "cancelled" {
                return Err(e);
            }
            if !relax(req) {
                return Err(e);
            }
        }
        done += len(seg);
        parts.push(target);
    }
    if !join {
        return Ok(());
    }
    report(Step { phase: "merging", progress: 0.98, ..Default::default() });
    let list = tmp.join("list.txt");
    let body: String = parts.iter().map(|p| format!("file '{}'\n", p.to_string_lossy().replace('\'', "'\\''"))).collect();
    tokio::fs::write(&list, body).await?;
    if audio_parts {
        *req = final_req;
        let mut args = vec![s("-hide_banner"), s("-y"), s("-nostats"), s("-f"), s("concat"), s("-safe"), s("0"), s("-i"), list.to_string_lossy().into_owned()];
        args.extend(audio_encode_args(req));
        args.push(out.to_string_lossy().into_owned());
        return run_ffmpeg(&args, cancel, |_, _, _| {}).await;
    }
    let mut args = vec![
        s("-hide_banner"), s("-y"), s("-nostats"), s("-f"), s("concat"), s("-safe"), s("0"),
        s("-i"), list.to_string_lossy().into_owned(), s("-map"), s("0"), s("-c"), s("copy"),
    ];
    if req.mode == "lossless" {
        // Keep the first segment's hidden lead-in at negative timestamps so the output's
        // edit list still skips it. Without this, copied audio (which has its own lead-in)
        // makes ffmpeg shift everything to zero and the lead-in plays.
        args.push(s("-copyts"));
    }
    if req.codec == "hevc" && !matches!(req.mode.as_str(), "lossless" | "audio") {
        args.extend([s("-tag:v"), s("hvc1")]);
    }
    if req.adv.faststart && matches!(extension(req), "mp4" | "m4a") {
        args.extend([s("-movflags"), s("+faststart")]);
    }
    args.push(out.to_string_lossy().into_owned());
    run_ffmpeg(&args, cancel, |_, _, _| {}).await
}

fn codec_of(id: &str) -> Codec {
    match id {
        "hevc" => Codec::Hevc,
        "av1" => Codec::Av1,
        _ => Codec::H264,
    }
}

/// Up to three short stretches spread over the footage. They start on whole seconds, so moving
/// an end of the clip a little often leaves them where they were, and measured already.
fn probe_windows(segs: &[[f64; 2]]) -> Vec<[f64; 2]> {
    const LEN: f64 = 4.0;
    let total: f64 = segs.iter().map(len).sum();
    let n = if total < 3.0 * LEN { 1 } else { 3 };
    (0..n)
        .filter_map(|i| {
            let mut t = total * (i as f64 + 0.5) / n as f64;
            let seg = segs.iter().find(|s| {
                let hit = t <= len(s);
                if !hit {
                    t -= len(s);
                }
                hit
            })?;
            let a = (seg[0] + t - LEN / 2.0).round().min(seg[1] - LEN).max(seg[0]);
            Some([a, (a + LEN).min(seg[1])])
        })
        .collect()
}

/// What a stretch was measured as: (bytes at a fixed quality, seconds), per file, stretch and
/// settings. The dock measures while clipping and the export needs the same: it's done once.
type ProbeKey = (String, [u64; 2], u32, bool, bool);

fn probe_cell(key: ProbeKey) -> std::sync::Arc<tokio::sync::OnceCell<(u64, f64)>> {
    static ALL: std::sync::LazyLock<Mutex<HashMap<ProbeKey, std::sync::Arc<tokio::sync::OnceCell<(u64, f64)>>>>> =
        std::sync::LazyLock::new(Default::default);
    let mut all = ALL.lock().unwrap();
    if all.len() > 256 {
        all.clear();
    }
    all.entry(key).or_default().clone()
}

/// Encodes stretch `w` at a fixed quality: its size in bytes, and its length.
async fn probe_window(req: &ExportReq, w: [f64; 2], height: u32, out: &Path, cancel: &mut watch::Receiver<bool>) -> Result<Option<(u64, f64)>> {
    for gpu in [true, false] {
        if gpu && !req.adv.hwdec {
            continue;
        }
        let mut args = vec![s("-hide_banner"), s("-y"), s("-nostats")];
        if gpu {
            args.extend([s("-hwaccel"), s("cuda"), s("-hwaccel_output_format"), s("cuda")]);
        }
        args.push(s("-noautorotate"));
        args.extend(input_args(w, &req.input));
        let mut vf = if gpu { format!("scale_cuda=w=-2:h={height}:format=nv12") } else { format!("scale=-2:{height},format=yuv420p") };
        if req.src_fps > 61.0 {
            vf.push_str(",fps=60");
        }
        args.extend([s("-map"), s("0:v:0"), s("-vf"), vf]);
        args.extend(["-c:v", "h264_nvenc", "-preset", "p1", "-rc", "constqp", "-qp", "30", "-bf", "3", "-g", "300"].map(s));
        args.push(out.to_string_lossy().into_owned());
        match run_ffmpeg(&args, cancel, |_, _, _| {}).await {
            Ok(()) => return Ok(Some((std::fs::metadata(out).map(|m| m.len()).unwrap_or(0), len(&w)))),
            Err(e) if e.to_string() == "cancelled" => return Err(e),
            Err(_) => {}
        }
    }
    Ok(None)
}

/// Measures how many bits the footage needs, by encoding a few seconds of it at a fixed quality.
/// The stretches are encoded at once, in about a second. `None` if that didn't work (the estimate
/// is used then).
async fn complexity(req: &ExportReq, segs: &[[f64; 2]], tmp: &Path, cancel: &mut watch::Receiver<bool>) -> Result<Option<Need>> {
    let height = req.src_height.min(1080);
    if height == 0 {
        return Ok(None);
    }
    let windows = probe_windows(segs);
    let runs = windows.iter().enumerate().map(|(i, w)| {
        let mut cancel = cancel.clone();
        let out = tmp.join(format!("probe{i}.h264"));
        let cell = probe_cell((req.input.clone(), [w[0].to_bits(), w[1].to_bits()], height, req.adv.hwdec, req.src_fps > 61.0));
        async move {
            // A failure isn't kept: it may have been a busy graphics card.
            let got = cell
                .get_or_try_init(|| async {
                    match probe_window(req, *w, height, &out, &mut cancel).await {
                        Ok(Some(m)) => Ok(m),
                        Ok(None) => Err(None),
                        Err(e) => Err(Some(e)),
                    }
                })
                .await;
            match got {
                Ok(m) => Ok(Some(*m)),
                Err(None) => Ok(None),
                Err(Some(e)) => Err(e),
            }
        }
    });
    let (mut bytes, mut secs) = (0, 0.0);
    for r in futures::future::join_all(runs).await {
        match r? {
            Some((b, t)) => (bytes, secs) = (bytes + b, secs + t),
            None => return Ok(None),
        }
    }
    // A crop keeps only part of the picture, and needs only that part of the bits.
    let (w, h) = if req.src_rotated { (req.src_height, req.src_width) } else { (req.src_width, req.src_height) };
    let kept = crop_rect(&req.adv.crop, w, h).map_or(1.0, |(_, _, cw, ch)| (cw as f64 * ch as f64) / (w as f64 * h as f64).max(1.0));
    Ok((bytes > 0).then(|| Need { kbps: bytes as f64 * 8.0 / 1000.0 / secs * kept, height }))
}

/// Of two resolutions at one frame rate, the one that looks better at `kbps`: each encodes the
/// probe stretches, and VMAF scores them against the source at the larger size. `a` is kept on a
/// near tie, and whenever the comparison can't be made. All trials run at once, in a few seconds.
#[allow(clippy::too_many_arguments)]
async fn best_rung(
    req: &ExportReq,
    segs: &[[f64; 2]],
    tmp: &Path,
    cancel: &mut watch::Receiver<bool>,
    kbps: f64,
    a: (u32, u32),
    b: (u32, u32),
) -> Result<(u32, u32)> {
    // The picture would have to be turned or tone mapped like the export's to be compared.
    if req.src_rotated || (req.adv.hdr == "tonemap" && req.src_hdr) || req.src_height == 0 || layout_of(req).is_some() {
        return Ok(a);
    }
    let crop = crop_rect(&req.adv.crop, req.src_width, req.src_height);
    let (sw, sh) = crop.map_or((req.src_width, req.src_height), |(_, _, w, h)| (w, h));
    let top = a.0.max(b.0).min(sh);
    let width = ((sw as f64 * top as f64 / sh.max(1) as f64) / 2.0).round() as u32 * 2;
    let crop = crop.map_or(String::new(), |(x, y, w, h)| format!("crop={w}:{h}:{x}:{y},"));
    let windows = probe_windows(segs);
    let threads = std::thread::available_parallelism().map_or(4, |n| n.get()).div_ceil(2 * windows.len()).max(1);
    // Up to six encoders at once, of the twelve a GeForce driver allows: one export at a time.
    static TRIALS: Semaphore = Semaphore::const_new(1);
    let _turn = tokio::select! {
        t = TRIALS.acquire() => t?,
        _ = cancel.changed() => bail!("cancelled"),
    };
    let mut trials = tokio::task::JoinSet::new();
    for (k, rung) in [a, b].into_iter().enumerate() {
        let mut r = req.clone();
        (r.height, r.fps) = (rung.0, rung.1 as f64);
        // Ranks resolutions like the slow settings do, in a third of the time.
        (r.adv.preset, r.adv.multipass) = ("p4".into(), "qres".into());
        for (i, w) in windows.iter().copied().enumerate() {
            let (r, out, crop, mut cancel) = (r.clone(), tmp.join(format!("rung{k}_{i}.mp4")), crop.clone(), cancel.clone());
            trials.spawn(async move {
                let (mut args, vf) = decode_args(&r, w);
                if !vf.is_empty() {
                    args.extend([s("-vf"), vf.join(",")]);
                }
                args.extend([s("-map"), s("0:v:0"), s("-an")]);
                args.extend(encoder_args(&r, kbps as u32));
                args.push(out.to_string_lossy().into_owned());
                run_ffmpeg(&args, &mut cancel, |_, _, _| {}).await?;
                let size = format!("{width}:{top}");
                let mut args = vec![s("-hide_banner"), s("-nostats"), s("-i"), out.to_string_lossy().into_owned()];
                // Decoded on the CPU: six at once wait for each other on the graphics card, and take longer.
                args.extend(input_args(w, &r.input));
                args.extend([
                    s("-lavfi"),
                    format!(
                        "[0:v]scale={size}:flags=bicubic,format=yuv420p,setpts=PTS-STARTPTS[d];\
                         [1:v]{crop}scale={size}:flags=lanczos,format=yuv420p,fps={},setpts=PTS-STARTPTS[r];\
                         [d][r]libvmaf=n_threads={threads}:n_subsample=3",
                        out_fps(&r)
                    ),
                    s("-f"), s("null"), s("-"),
                ]);
                let log = run_ffmpeg_log(&args, &mut cancel, |_, _, _| {}).await?;
                let score = log.lines().find_map(|l| l.split("VMAF score:").nth(1)?.trim().parse::<f64>().ok());
                anyhow::Ok((k, score.map(|v| v * len(&w))))
            });
        }
    }
    let mut scores = [0.0; 2];
    while let Some(done) = trials.join_next().await {
        match done {
            Ok(Ok((k, Some(v)))) => scores[k] += v,
            Ok(Err(e)) if e.to_string() == "cancelled" => return Err(e),
            // Dropping the set stops the other trials.
            _ => return Ok(a),
        }
    }
    let secs: f64 = windows.iter().map(len).sum();
    Ok(if scores[1] > scores[0] + 0.5 * secs { b } else { a })
}

/// Deletes scratch folders a crash left behind, in the background. Only old ones: another Clipdat
/// may be working in a new one.
pub fn sweep() {
    std::thread::spawn(|| {
        let Ok(entries) = std::fs::read_dir(std::env::temp_dir()) else { return };
        for e in entries.flatten() {
            let name = e.file_name();
            let name = name.to_string_lossy();
            let ours = name.starts_with("clipdat-probe-") || name.starts_with("clipdat-job-");
            let old = || e.metadata().and_then(|m| m.modified()).is_ok_and(|t| t.elapsed().is_ok_and(|a| a.as_secs() > 86_400));
            if ours && e.file_type().is_ok_and(|t| t.is_dir()) && old() {
                let _ = std::fs::remove_dir_all(e.path());
            }
        }
    });
}

/// `complexity` on its own, for the export sheet. Dropping the future stops it.
pub async fn measure(req: ExportReq) -> Option<Need> {
    static N: AtomicU64 = AtomicU64::new(0);
    struct Scratch(PathBuf);
    impl Drop for Scratch {
        fn drop(&mut self) {
            if std::fs::remove_dir_all(&self.0).is_ok() {
                return;
            }
            // Stopped halfway: ffmpeg was only just told to end, and holds its file for a moment.
            let dir = std::mem::take(&mut self.0);
            std::thread::spawn(move || {
                for _ in 0..20 {
                    std::thread::sleep(std::time::Duration::from_millis(100));
                    if std::fs::remove_dir_all(&dir).is_ok() || !dir.exists() {
                        return;
                    }
                }
            });
        }
    }
    let tmp = Scratch(std::env::temp_dir().join(format!("clipdat-probe-{}-{}", std::process::id(), N.fetch_add(1, Ordering::Relaxed))));
    std::fs::create_dir_all(&tmp.0).ok()?;
    let (_tx, mut rx) = watch::channel(false);
    complexity(&req, &req.segments, &tmp.0, &mut rx).await.ok()?
}

#[cfg(test)]
mod tests {
    //! Real encodes against a sample file. Run with:
    //! CLIPDAT_BIN_DIR=bin CLIPDAT_SAMPLE=path/to/sample.mkv cargo test --release -- --nocapture --test-threads=1
    use super::*;

    #[test]
    fn errors_say_what_to_do() {
        let mut r = ExportReq { input: std::env::current_exe().unwrap().to_string_lossy().into_owned(), out_dir: "X:/Clips".into(), ..Default::default() };
        let say = |e: &str, r: &ExportReq| explain(e, r);
        assert!(say("ffmpeg failed: av_interleaved_write_frame(): No space left on device", &r).0.contains("disk is full"));
        assert_eq!(say("can't write to X:/Clips: The system cannot find the path specified. (os error 3)", &r).0, "Clips can't be saved in X:/Clips. Pick another folder in Settings, Files");
        assert!(say("ffmpeg failed: OpenEncodeSessionEx failed: incompatible client key (21)", &r).0.contains("graphics card"));
        // What FFmpeg said is kept, without our own prefix.
        let (plain, detail) = say("ffmpeg failed: Something odd\nConversion failed!", &r);
        assert!(!plain.to_lowercase().contains("ffmpeg") && !plain.contains("Conversion"));
        assert_eq!(detail, "Something odd\nConversion failed!");
        // Written for people already.
        let own = "Your NVIDIA driver is too old to export. Update it to version 610 or newer.";
        assert_eq!(say(own, &r), (own.into(), String::new()));
        r.adv.extra = "-nonsense 1".into();
        assert!(say("ffmpeg failed: Unrecognized option 'nonsense'.", &r).0.contains("extra arguments"));
        r.input = "X:/gone.mp4".into();
        assert!(say("ffmpeg failed: X:/gone.mp4: No such file or directory", &r).0.contains("isn't there anymore"));
    }

    #[test]
    fn every_codec_gets_a_profile_it_has() {
        assert_eq!(profile_for("h264", "high"), "high");
        assert_eq!(profile_for("h264", "baseline"), "baseline");
        assert_eq!(profile_for("h264", "main10"), "high");
        assert_eq!(profile_for("hevc", "high"), "main");
        assert_eq!(profile_for("hevc", "main10"), "main10");
        assert_eq!(profile_for("av1", "high"), "main");
    }

    fn sample() -> Option<String> {
        std::env::var("CLIPDAT_SAMPLE").ok().filter(|p| Path::new(p).exists())
    }

    async fn req(mode: &str, codec: &str, segs: Vec<[f64; 2]>, name: &str) -> ExportReq {
        let input = sample().unwrap();
        let info = crate::backend::media::probe(&input).await.unwrap();
        ExportReq {
            input,
            segments: segs,
            mode: mode.into(),
            limit_mb: 20.0,
            codec: codec.into(),
            quality: 68.0,
            height: 1080,
            fps: 60.0,
            video_kbps: 0,
            auto_fit: None,
            need: None,
            merge: true,
            out_dir: std::env::temp_dir().join("clipdat-tests").to_string_lossy().into_owned(),
            name: name.into(),
            copy_clipboard: false,
            reveal: false,
            src_width: info.width,
            src_height: info.height,
            src_fps: info.fps,
            audio_tracks: info.audio.len(),
            src_hdr: info.hdr,
            src_pix_fmt: info.pix_fmt,
            src_rotated: info.rotated,
            adv: Adv::default(),
        }
    }

    #[test]
    fn remembered_tracks_never_make_a_clip_silent() {
        let mut a = Adv { tracks: vec![1], ..Adv::default() };
        assert_eq!(a.picked_tracks(2), [1]);
        assert_eq!(a.picked_tracks(1), [0], "track 2 doesn't exist here");
        assert!(a.picked_tracks(0).is_empty());
        a.tracks.clear();
        assert!(a.picked_tracks(2).is_empty(), "deselecting everything is respected");
    }

    #[test]
    fn full_mix_is_not_doubled() {
        let tracks = |names: &[&str]| -> Vec<AudioTrack> {
            names.iter().enumerate().map(|(index, n)| AudioTrack { index, title: n.to_string(), codec: "aac".into(), channels: 2, layout: "stereo".into(), sample_rate: 48000 }).collect()
        };
        assert_eq!(default_tracks(&tracks(&["Full mix", "Game", "Microphone", "Discord"])), [0]);
        assert_eq!(default_tracks(&tracks(&["Game", "Microphone", "Discord"])), [0, 1, 2]);
        assert_eq!(default_tracks(&tracks(&["", "", ""])), [0, 1]);
    }

    #[test]
    fn toggling_tracks() {
        let mut a = Adv::default(); // [0, 1]
        a.toggle_track(0, 3);
        assert_eq!(a.tracks, [1]);
        a.toggle_track(2, 3);
        assert_eq!(a.tracks, [1, 2]);
        // Picks this video doesn't have are remembered for the next one.
        a.toggle_track(0, 2);
        assert_eq!(a.tracks, [0, 1, 2]);
        // The last one can be turned off, and turning one on undoes "No audio".
        let mut a = Adv { tracks: vec![0, 1], ..Adv::default() };
        a.toggle_track(0, 1);
        assert!(a.tracks.is_empty());
        a.acodec = "none".into();
        a.toggle_track(0, 1);
        assert_eq!((a.tracks.as_slice(), a.acodec.as_str()), ([0].as_slice(), "aac"));
    }

    #[test]
    fn preview_matches_the_export() {
        let track = |index| AudioTrack { index, title: String::new(), codec: "aac".into(), channels: 2, layout: "stereo".into(), sample_rate: 48000 };
        let three: Vec<_> = (0..3).map(track).collect();
        let mut a = Adv { tracks: vec![1, 2], vols: vec![0.0, 3.0], ..Adv::default() };
        assert_eq!(listen(&a, &three), Listen::Graph("[aid2]volume=3dB[v1];[v1][aid3]amix=inputs=2:normalize=0:duration=longest[ao]".into()));
        a.mix = false;
        assert_eq!(listen(&a, &three), Listen::Graph("[aid2]volume=3dB[ao]".into()));
        a.tracks = vec![2];
        assert_eq!(listen(&a, &three), Listen::Track(3));
        assert_eq!(listen(&a, &three[..1]), Listen::Auto);
        a.tracks.clear();
        assert_eq!(listen(&a, &three), Listen::Off);
        assert_eq!(listen(&a, &[]), Listen::Auto);
    }

    #[test]
    fn file_names_are_valid() {
        assert_eq!(clean_name("a/b: c?"), "a_b_ c_");
        assert_eq!(clean_name("ends with dots.. "), "ends with dots");
        assert_eq!(clean_name("con"), "_con");
        assert_eq!(clean_name("COM1.clip"), "_COM1.clip");
        assert_eq!(clean_name("COM10 console"), "COM10 console");
        assert_eq!(clean_name("  .. "), "clip");
        assert!(clean_name(&"é".repeat(400)).chars().count() <= 180);
    }

    #[test]
    fn claimed_names_are_unique() {
        let dir = std::env::temp_dir().join(format!("clipdat-claim-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let (a, b) = (claim_path(&dir, "x", "mp4").unwrap(), claim_path(&dir, "x", "mp4").unwrap());
        let _ = std::fs::remove_dir_all(&dir);
        assert_ne!(a, b);
        assert!(claim_path(&dir, "x", "mp4").is_err(), "a missing folder is an error, not a hang");
    }

    /// Generates a small source with the bundled ffmpeg.
    async fn source(name: &str, args: &str) -> String {
        let dir = std::env::temp_dir().join("clipdat-tests");
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join(name).to_string_lossy().into_owned();
        let out = sidecar_cmd("ffmpeg").unwrap().args(["-v", "error", "-y"]).args(args.split(' ')).arg(&path).output().await.unwrap();
        assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
        path
    }

    async fn req_for(input: String, name: &str) -> ExportReq {
        let i = crate::backend::media::probe(&input).await.unwrap();
        ExportReq {
            input, segments: vec![[0.5, 1.5]], mode: "size".into(), limit_mb: 20.0, codec: "h264".into(), quality: 68.0,
            height: 360, fps: 30.0, video_kbps: 2000, auto_fit: None, need: None, merge: true,
            out_dir: std::env::temp_dir().join("clipdat-tests").to_string_lossy().into_owned(),
            name: name.into(), copy_clipboard: false, reveal: false,
            src_width: i.width, src_height: i.height, src_fps: i.fps, audio_tracks: i.audio.len(),
            src_hdr: i.hdr, src_pix_fmt: i.pix_fmt, src_rotated: i.rotated, adv: Adv::default(),
        }
    }

    /// 10-bit and non-NVDEC sources used to fail with the default settings.
    #[tokio::test]
    async fn every_source_format_exports() {
        if sample().is_none() { return; }
        let lavfi = "-f lavfi -i testsrc2=s=1280x720:r=30:d=2";
        for (name, args) in [
            ("src_10bit.mkv", "-pix_fmt p010le -c:v hevc_nvenc"),
            ("src_444.mkv", "-pix_fmt yuv444p -c:v h264_nvenc -profile:v high444p"),
            ("src_prores.mov", "-c:v prores_ks"),
            ("src_mpeg4.avi", "-c:v mpeg4"),
        ] {
            let input = source(name, &format!("{lavfi} {args}")).await;
            for height in [360, 720] {
                for codec in ["h264", "hevc"] {
                    let mut r = req_for(input.clone(), &format!("t_{name}_{codec}_{height}")).await;
                    (r.height, r.codec) = (height, codec.into());
                    let (files, _) = run(&r).await;
                    let out = crate::backend::media::probe(&files[0]).await.unwrap();
                    assert_eq!((out.height, out.pix_fmt.as_str()), (height, "yuv420p"), "{name} {codec}");
                }
            }
        }
    }

    #[tokio::test]
    async fn rotated_sources_crop_as_displayed() {
        if sample().is_none() { return; }
        let flat = source("flat.mp4", "-f lavfi -i testsrc2=s=1280x720:r=30:d=2 -c:v h264_nvenc").await;
        let turned = source("turned.mp4", &format!("-display_rotation 90 -i {flat} -c copy")).await;
        // Shown as 720x1280, so 21:9 is 720 wide and about 308 high: 308x720 as stored.
        for (crop, w, h) in [("219", 308, 720), ("11", 720, 720), ("src", 1280, 720)] {
            let mut r = req_for(turned.clone(), &format!("t_rot_{crop}")).await;
            r.height = 720;
            r.adv.crop = crop.into();
            let out = crate::backend::media::probe(&run(&r).await.0[0]).await.unwrap();
            assert!(out.rotated, "{crop}: lost its rotation");
            assert_eq!((out.width, out.height), (w, h), "{crop}");
        }
    }

    /// Each track is a different tone, so the export shows which ones it contains.
    #[tokio::test]
    async fn only_picked_tracks_are_exported() {
        if sample().is_none() { return; }
        let input = source(
            "tones.mkv",
            "-f lavfi -i testsrc2=s=640x360:r=30:d=2 -f lavfi -i sine=300:d=2 -f lavfi -i sine=2000:d=2 -f lavfi -i sine=6000:d=2 -map 0 -map 1 -map 2 -map 3 -c:v h264_nvenc -c:a aac",
        )
        .await;
        for mode in ["size", "lossless"] {
            for picked in [vec![0], vec![1], vec![2], vec![0, 2], vec![0, 1, 2]] {
                let mut r = req_for(input.clone(), &format!("t_tones_{mode}_{picked:?}")).await;
                r.mode = mode.into();
                r.adv.tracks = picked.clone();
                let (files, _) = run(&r).await;
                let mut heard = Vec::new();
                for (i, hz) in [300, 2000, 6000].into_iter().enumerate() {
                    let out = sidecar_cmd("ffmpeg")
                        .unwrap()
                        .args(["-i", &files[0], "-map", "0:a:0", "-af", &format!("bandpass=f={hz}:w=50,bandpass=f={hz}:w=50,volumedetect"), "-f", "null", "-"])
                        .output()
                        .await
                        .unwrap();
                    let log = String::from_utf8_lossy(&out.stderr).into_owned();
                    let db: f64 = log.split("mean_volume: ").nth(1).and_then(|x| x.split(' ').next()).and_then(|x| x.parse().ok()).expect(&log);
                    if db > -40.0 {
                        heard.push(i);
                    }
                }
                assert_eq!(heard, picked, "{mode}");
                assert_eq!(crate::backend::media::probe(&files[0]).await.unwrap().audio.len(), 1);
            }
        }
    }

    #[tokio::test]
    async fn cancelled_and_failed_exports_leave_nothing() {
        let Some(input) = sample() else { return };
        let dir = std::env::temp_dir().join(format!("clipdat-cancel-{}", std::process::id()));
        let left = |d: &Path| std::fs::read_dir(d).unwrap().count();
        let mut r = req_for(input, "t_cancel").await;
        r.out_dir = dir.to_string_lossy().into_owned();
        r.segments = vec![[0.0, 30.0]];
        let (tx, rx) = watch::channel(false);
        let res = tokio::join!(run_job(900, &r, rx, &|_| {}), async {
            tokio::time::sleep(std::time::Duration::from_millis(700)).await;
            assert_eq!(left(&dir), 1, "should be writing by now");
            tx.send(true).unwrap();
        });
        assert_eq!(res.0.unwrap_err().to_string(), "cancelled");
        assert_eq!(left(&dir), 0);
        r.adv.extra = "-not-an-option 1".into();
        let (_tx, rx) = watch::channel(false);
        assert!(run_job(901, &r, rx, &|_| {}).await.is_err());
        assert_eq!(left(&dir), 0);
        assert!(!std::env::temp_dir().join(format!("clipdat-job-{}-901", std::process::id())).exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A job's scratch folder is named after its id, and tests run at the same time.
    fn job_id() -> u64 {
        static N: AtomicU64 = AtomicU64::new(1_000);
        N.fetch_add(1, Ordering::Relaxed)
    }

    async fn run(r: &ExportReq) -> (Vec<String>, u64) {
        let (_tx, rx) = watch::channel(false);
        let t = std::time::Instant::now();
        let out = run_job(job_id(), r, rx, &|e: JobEvent| {
            if e.phase != "encoding" && e.phase != "copying" {
                eprintln!("  phase {} {:.0}%", e.phase, e.progress * 100.0);
            }
        })
        .await
        .unwrap_or_else(|e| panic!("{}: {e}", r.name));
        eprintln!("{}: {:?} {:.2} MB in {:.1}s", r.name, out.0, out.1 as f64 / 1e6, t.elapsed().as_secs_f64());
        out
    }

    #[tokio::test]
    async fn fit_to_size_merged_h264() {
        if sample().is_none() { return; }
        let mut r = req("size", "h264", vec![[2.0, 14.0], [20.0, 36.0]], "t_size_h264").await;
        r.adv.tracks = vec![0, 1];
        let (files, bytes) = run(&r).await;
        assert_eq!(files.len(), 1);
        assert!(bytes <= 20_000_000, "over limit: {bytes}");
        let info = crate::backend::media::probe(&files[0]).await.unwrap();
        assert_eq!(info.height, 1080);
        assert_eq!(info.audio.len(), 1, "tracks should be mixed into one");
        assert!((info.duration - 28.0).abs() < 0.5, "duration {}", info.duration);
    }

    #[test]
    fn rates_fill_the_budget() {
        let r = || ExportReq {
            input: String::new(), segments: vec![], mode: "size".into(), limit_mb: 20.0, codec: "h264".into(), quality: 0.0, height: 1080, fps: 60.0,
            video_kbps: 0, auto_fit: None, need: None, merge: true, out_dir: String::new(), name: String::new(), copy_clipboard: false, reveal: false,
            src_width: 1920, src_height: 1080, src_fps: 60.0, audio_tracks: 1, src_hdr: false, src_pix_fmt: "yuv420p".into(), src_rotated: false, adv: Adv::default(),
        };
        let rate = |kbps, then| Rate { kbps, then };
        // Halfway between step 9 (lands at 4749) and step 10 (5266).
        assert_eq!(plan_rates(&r(), &[[0.0, 30.0]], 5000.0), [rate(4669, Some((20.0, 5160)))]);
        // Too short to cut: the safe step.
        assert_eq!(plan_rates(&r(), &[[0.0, 6.0]], 5000.0), [rate(4669, None)]);
        // Several parts share the better step between them, cutting one if it doesn't fit whole.
        assert_eq!(plan_rates(&r(), &[[0.0, 20.0], [30.0, 40.0]], 5000.0), [rate(4669, Some((10.0, 5160))), rate(4669, None)]);
        assert_eq!(plan_rates(&r(), &[[0.0, 8.0], [30.0, 60.0]], 5000.0), [rate(5160, None), rate(4669, Some((20.0, 5160)))]);
        let mut av1 = r();
        av1.codec = "av1".into();
        assert_eq!(plan_rates(&av1, &[[0.0, 30.0]], 5350.0), [rate(5000, None)]);
    }

    /// The seam of a split encode must not lose, repeat or shift anything.
    #[tokio::test]
    async fn split_encode_is_seamless() {
        if sample().is_none() { return; }
        for segs in [vec![[2.0, 24.0]], vec![[2.0, 18.0], [20.0, 26.0]]] {
            let mut r = req("size", "h264", segs, "t_split").await;
            r.adv.keep_meta = true;
            let budget = planner::size_kbps(22.0, 20.0, 128);
            assert!(plan_rates(&r, &r.segments, budget).iter().any(|r| r.then.is_some()), "not a split: {budget}");
            let (files, _) = run(&r).await;
            let (frames, vd, ad) = shown(&files[0]).await;
            assert_eq!(frames, 22 * 60);
            assert!((vd - 22.0).abs() < 0.02 && (ad - 22.0).abs() < 0.08, "video {vd} s, audio {ad} s");
            let out = sidecar_cmd("ffprobe").unwrap().args(["-v", "error", "-select_streams", "v", "-show_entries", "packet=pts_time", "-of", "csv=p=0", &files[0]]).output().await.unwrap();
            let mut pts: Vec<f64> = String::from_utf8_lossy(&out.stdout).lines().filter_map(|l| l.trim().trim_end_matches(',').parse().ok()).collect();
            pts.sort_by(f64::total_cmp);
            assert!(pts.windows(2).all(|w| (w[1] - w[0] - 1.0 / 60.0).abs() < 0.001), "uneven frames");
        }
    }

    /// A real clip must use its size limit and never break it, whatever the length and codec.
    #[tokio::test]
    async fn fit_to_size_fills_the_limit() {
        if sample().is_none() { return; }
        for (codec, b, limit) in [("h264", 30.0, 20.0), ("hevc", 12.0, 5.0), ("av1", 12.0, 5.0), ("h264", 30.0, 5.0)] {
            let mut r = req("size", codec, vec![[0.5, b]], &format!("t_fill_{codec}_{limit}")).await;
            r.limit_mb = limit;
            r.auto_fit = Some(Wish::default());
            let (_, bytes) = run(&r).await;
            let fill = bytes as f64 / (limit * 1e6);
            assert!(fill <= 1.0, "{codec} {limit} MB: over by {fill}");
            eprintln!("  fills {:.1}% of {limit} MB", fill * 100.0);
        }
    }

    /// Fit-to-size export of a real recording, for comparing quality (see docs/DEVELOPMENT.md):
    /// CLIPDAT_BENCH="C:\\in.mp4|start|end|codec|MB|name", then `cargo test bench_export -- --ignored`.
    #[tokio::test]
    #[ignore]
    async fn bench_export() {
        for job in std::env::var("CLIPDAT_BENCH").unwrap().split('\n').filter(|l| !l.trim().is_empty()) {
            let f: Vec<&str> = job.trim().split('|').collect();
            let n = |i: usize| f[i].parse::<f64>().unwrap();
            let mut r = req_for(f[0].into(), f[5]).await;
            (r.segments, r.codec, r.limit_mb, r.auto_fit) = (vec![[n(1), n(2)]], f[3].into(), n(4), Some(Wish::default()));
            r.adv.tracks = default_tracks(&crate::backend::media::probe(f[0]).await.unwrap().audio);
            run(&r).await;
        }
    }

    /// Original copies sound untouched, whatever codec the other modes use, and spends plenty of
    /// bits on what it has to change.
    #[test]
    fn original_copies_audio() {
        let mut r = ExportReq {
            input: "in.mp4".into(), segments: vec![[0.0, 1.0]], mode: "lossless".into(), limit_mb: 0.0, codec: "h264".into(),
            quality: 0.0, height: 0, fps: 0.0, video_kbps: 0, auto_fit: None, need: None, merge: false, out_dir: String::new(),
            name: "x".into(), copy_clipboard: false, reveal: false, src_width: 1920, src_height: 1080, src_fps: 60.0,
            audio_tracks: 2, src_hdr: false, src_pix_fmt: String::new(), src_rotated: false, adv: Adv { tracks: vec![0, 1], mix: false, ..Adv::default() },
        };
        let joined = |r: &ExportReq| audio_args(r).join(" ");
        assert!(joined(&r).ends_with("-c:a:0 copy -c:a:1 copy"), "{}", joined(&r));
        r.adv.set_volume(1, -6.0);
        assert!(joined(&r).ends_with("-c:a:0 copy -c:a:1 aac -b:a:1 320k"), "{}", joined(&r));
        r.adv.mix = true;
        assert!(joined(&r).ends_with("-map [aout] -c:a aac -b:a 320k"), "{}", joined(&r));
        // Other modes encode as picked.
        r.mode = "quality".into();
        r.adv.mix = false;
        assert!(joined(&r).contains("-c:a:0 aac -b:a:0 128k -ac:a:0 2 -ar:a:0 48000"), "{}", joined(&r));
    }

    /// Frames that are dropped anyway don't go through the filters first.
    #[test]
    fn frames_are_dropped_before_filtering() {
        let mut r = ExportReq {
            input: "in.mp4".into(), segments: vec![[0.0, 1.0]], mode: "quality".into(), limit_mb: 0.0, codec: "h264".into(),
            quality: 68.0, height: 720, fps: 60.0, video_kbps: 0, auto_fit: None, need: None, merge: false, out_dir: String::new(),
            name: "x".into(), copy_clipboard: false, reveal: false, src_width: 1920, src_height: 1080, src_fps: 120.0,
            audio_tracks: 0, src_hdr: false, src_pix_fmt: String::new(), src_rotated: false, adv: Adv { crop: "916".into(), speed: 2.0, ..Adv::default() },
        };
        let vf = decode_args(&r, [0.0, 1.0]).1;
        assert_eq!(vf[..2], ["setpts=PTS/2.0000", "fps=60"], "{vf:?}");
        assert!(vf[2].starts_with("crop="), "{vf:?}");
        (r.src_fps, r.adv.speed) = (60.0, 1.0);
        assert!(decode_args(&r, [0.0, 1.0]).1[0].starts_with("crop="));
    }

    #[test]
    fn probe_windows_stay_inside_the_segments() {
        assert_eq!(probe_windows(&[[10.0, 12.0]]), [[10.0, 12.0]]);
        let segs = [[0.0, 5.0], [50.0, 70.0]];
        let w = probe_windows(&segs);
        assert_eq!(w.len(), 3);
        for x in w {
            assert!(x[1] > x[0] && segs.iter().any(|s| x[0] >= s[0] && x[1] <= s[1]), "{x:?}");
        }
    }

    #[tokio::test]
    async fn lossless_copy() {
        if sample().is_none() { return; }
        let r = req("lossless", "h264", vec![[5.3, 15.0]], "t_lossless").await;
        let (files, _) = run(&r).await;
        let info = crate::backend::media::probe(&files[0]).await.unwrap();
        assert_eq!(info.height, 1440);
        assert!(info.duration > 9.0 && info.duration < 12.5, "duration {}", info.duration);
    }

    /// (frames a player shows, video stream duration, first audio stream duration).
    async fn shown(path: &str) -> (u64, f64, f64) {
        let out = sidecar_cmd("ffprobe")
            .unwrap()
            .args(["-v", "error", "-count_frames", "-show_entries", "stream=codec_type,duration,nb_read_frames", "-of", "json", path])
            .output()
            .await
            .unwrap();
        let v: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
        let streams = v["streams"].as_array().unwrap();
        let get = |t: &str| streams.iter().find(|s| s["codec_type"] == t).unwrap();
        let num = |x: &serde_json::Value| x.as_str().and_then(|s| s.parse::<f64>().ok()).unwrap_or(0.0);
        (num(&get("video")["nb_read_frames"]) as u64, num(&get("video")["duration"]), num(&get("audio")["duration"]))
    }

    #[tokio::test]
    async fn lossless_is_frame_exact() {
        if sample().is_none() { return; }
        let r = req("lossless", "h264", vec![[5.3, 15.0]], "t_lossless_exact").await;
        let (files, _) = run(&r).await;
        let (frames, vd, ad) = shown(&files[0]).await;
        let want = (9.7 * r.src_fps).round() as i64;
        assert!((frames as i64 - want).abs() <= 1, "shows {frames} frames, want {want}");
        assert!((vd - 9.7).abs() < 0.05 && (ad - 9.7).abs() < 0.05, "video {vd} s, audio {ad} s");
    }

    #[tokio::test]
    async fn lossless_merge_stays_in_sync() {
        if sample().is_none() { return; }
        // The UI starts every merged segment after the first on a keyframe (see
        // `Clipdat::snaps_to_keyframe`); the sample's keyframes are 10 s apart.
        // Copied audio carries its own lead-in, which used to defeat the merged edit list.
        for acodec in ["aac", "copy"] {
            let mut r = req("lossless", "h264", vec![[5.3, 15.0], [20.001, 30.0]], &format!("t_lossless_merge_{acodec}")).await;
            r.adv.acodec = acodec.into();
            r.adv.mix = false; // a mix is never stream copied
            let (files, _) = run(&r).await;
            let (frames, vd, ad) = shown(&files[0]).await;
            let total = 9.7 + 9.999;
            let want = (total * r.src_fps).round() as i64;
            assert!((frames as i64 - want).abs() <= 2, "{acodec}: shows {frames} frames, want {want}");
            assert!((vd - ad).abs() < 0.1, "{acodec}: out of sync: video {vd} s, audio {ad} s");
            assert!((ad - total).abs() < 0.1, "{acodec}: audio {ad} s, want {total}");
        }
    }

    /// Every choice the Advanced panel offers must still be accepted by the bundled ffmpeg
    /// (FFmpeg drops deprecated NVENC options and filters across major versions).
    #[tokio::test]
    async fn every_advanced_option_is_accepted() {
        if sample().is_none() { return; }
        type Tweak = fn(&mut ExportReq);
        let cases: Vec<(&str, Tweak)> = vec![
            ("p1", |r| r.adv.preset = "p1".into()),
            ("p4", |r| r.adv.preset = "p4".into()),
            ("p7", |r| r.adv.preset = "p7".into()),
            ("tune ll", |r| r.adv.tune = "ll".into()),
            ("tune ull", |r| r.adv.tune = "ull".into()),
            ("tune lossless", |r| { r.mode = "quality".into(); r.adv.tune = "lossless".into() }),
            ("tune lossless in size mode", |r| r.adv.tune = "lossless".into()),
            ("cbr", |r| r.adv.rc = "cbr".into()),
            ("cq", |r| { r.mode = "quality".into(); r.adv.rc = "cq".into() }),
            ("qp", |r| { r.mode = "quality".into(); r.adv.rc = "qp".into() }),
            ("quality vbr", |r| { r.mode = "quality".into(); r.adv.rc = "vbr".into() }),
            ("multipass off", |r| r.adv.multipass = "disabled".into()),
            ("multipass qres", |r| r.adv.multipass = "qres".into()),
            ("no lookahead", |r| r.adv.lookahead = 0),
            ("standard hq", |r| { r.codec = "hevc".into(); r.adv.tune = "hq_std".into() }),
            ("old defaults", |r| { r.adv.preset = "p6".into(); r.adv.peak = 1.15; r.adv.bframes = 3; r.adv.gop_sec = 2.0; r.adv.spatial_aq = true; r.adv.aq_strength = 8 }),
            ("bref each", |r| r.adv.bref = "each".into()),
            ("bref off", |r| r.adv.bref = "disabled".into()),
            ("no bframes", |r| r.adv.bframes = 0),
            ("weighted pred", |r| r.adv.weighted_pred = true),
            ("refs 4", |r| r.adv.refs = "4".into()),
            ("no aq", |r| { r.adv.spatial_aq = false; r.adv.temporal_aq = false }),
            ("profile main", |r| r.adv.profile = "main".into()),
            ("profile baseline", |r| { r.adv.profile = "baseline".into(); r.adv.bframes = 0 }),
            ("range pc", |r| r.adv.range = "pc".into()),
            ("vfr", |r| r.adv.vsync = "vfr".into()),
            ("cpu scale bicubic", |r| { r.adv.hwdec = false; r.adv.scale = "bicubic".into() }),
            ("cuda scale nearest", |r| r.adv.scale = "nearest".into()),
            ("crop 1:1", |r| r.adv.crop = "11".into()),
            ("crop 21:9", |r| r.adv.crop = "219".into()),
            ("tonemap on SDR (ignored)", |r| r.adv.hdr = "tonemap".into()),
            ("range tv", |r| r.adv.range = "tv".into()),
            ("sharpen", |r| r.adv.sharpen = 0.6),
            ("30 fps", |r| r.fps = 30.0),
            ("hevc", |r| { r.codec = "hevc".into(); r.adv.profile = "main".into() }),
            ("hevc 10-bit", |r| { r.codec = "hevc".into(); r.adv.depth = 10 }),
            ("av1", |r| r.codec = "av1".into()),
            ("av1 10-bit", |r| { r.codec = "av1".into(); r.adv.depth = 10 }),
            ("opus", |r| r.adv.acodec = "libopus".into()),
            ("mono 44.1k", |r| { r.adv.channels = "1".into(); r.adv.sample_rate = 44100 }),
            ("loudnorm + volume", |r| { r.adv.loudnorm = true; r.adv.vols = vec![-3.0, 4.0] }),
            ("separate tracks", |r| r.adv.mix = false),
            ("no audio", |r| r.adv.acodec = "none".into()),
            ("keep metadata", |r| r.adv.keep_meta = true),
        ];
        let mut failed = Vec::new();
        for (i, (label, tweak)) in cases.iter().enumerate() {
            let mut r = req("size", "h264", vec![[1.0, 3.0]], &format!("t_opt_{i}")).await;
            r.merge = false;
            r.video_kbps = 8000;
            r.limit_mb = 100.0;
            tweak(&mut r);
            let (_tx, rx) = watch::channel(false);
            if let Err(e) = run_job(100 + i as u64, &r, rx, &|_| {}).await {
                failed.push(format!("{label}: {e}"));
            }
        }
        assert!(failed.is_empty(), "rejected by ffmpeg:\n{}", failed.join("\n"));
    }

    /// Tone mapping on a real HDR source. Needs CLIPDAT_SAMPLE_HDR (PQ or HLG tagged).
    #[tokio::test]
    async fn tonemap_hdr_to_sdr() {
        let Some(hdr) = std::env::var("CLIPDAT_SAMPLE_HDR").ok().filter(|p| Path::new(p).exists()) else { return };
        let info = crate::backend::media::probe(&hdr).await.unwrap();
        assert!(info.hdr, "CLIPDAT_SAMPLE_HDR is not tagged as HDR");
        let mut r = req("quality", "h264", vec![[1.0, 3.0]], "t_tonemap").await;
        r.input = hdr;
        (r.src_width, r.src_height, r.src_fps, r.src_hdr, r.audio_tracks) = (info.width, info.height, info.fps, true, info.audio.len());
        r.height = info.height;
        r.adv.hdr = "tonemap".into();
        let (files, _) = run(&r).await;
        let out = sidecar_cmd("ffprobe")
            .unwrap()
            .args(["-v", "error", "-select_streams", "v", "-show_entries", "stream=color_transfer", "-of", "csv=p=0", &files[0]])
            .output()
            .await
            .unwrap();
        assert_eq!(String::from_utf8_lossy(&out.stdout).trim(), "bt709");
    }

    #[tokio::test]
    async fn quality_hevc10_vertical_crop() {
        if sample().is_none() { return; }
        let mut r = req("quality", "hevc", vec![[0.0, 6.0]], "t_hevc10_916").await;
        r.adv.rc = "cq".into();
        r.adv.depth = 10;
        r.adv.profile = "main10".into();
        r.adv.crop = "916".into();
        r.height = 1280;
        let (files, _) = run(&r).await;
        let info = crate::backend::media::probe(&files[0]).await.unwrap();
        assert_eq!(info.vcodec, "hevc");
        assert!(info.pix_fmt.contains("10"), "pix_fmt {}", info.pix_fmt);
        assert!(info.height > info.width, "should be vertical: {}x{}", info.width, info.height);
    }

    #[tokio::test]
    async fn av1_separate_files() {
        if sample().is_none() { return; }
        let mut r = req("size", "av1", vec![[1.0, 5.0], [10.0, 14.0]], "t_av1_sep").await;
        r.merge = false;
        r.limit_mb = 10.0;
        let (files, _) = run(&r).await;
        assert_eq!(files.len(), 2);
        for f in &files {
            assert!(std::fs::metadata(f).unwrap().len() <= 10_000_000);
            assert_eq!(crate::backend::media::probe(f).await.unwrap().vcodec, "av1");
        }
    }

    // ---- audio-only exports, against a sample made here (needs only the bundled ffmpeg)

    /// 8 s: a picture, a stereo 440 Hz track and a 5.1 880 Hz one.
    async fn audio_sample(dir: &Path) -> (String, crate::backend::media::MediaInfo) {
        tokio::fs::create_dir_all(dir).await.unwrap();
        let out = dir.join("src.mkv").to_string_lossy().into_owned();
        let ok = sidecar_cmd("ffmpeg").unwrap()
            .args(["-hide_banner", "-loglevel", "error", "-y",
                "-f", "lavfi", "-i", "testsrc=size=320x240:rate=30:duration=8",
                "-f", "lavfi", "-i", "sine=f=440:d=8",
                "-f", "lavfi", "-i", "sine=f=880:d=8",
                "-filter_complex", "[2:a]pan=5.1|FL=c0|FR=c0|FC=c0|LFE=c0|BL=c0|BR=c0[six]",
                "-map", "0:v", "-map", "1:a", "-map", "[six]", "-c:v", "mpeg4", "-c:a", "aac", "-ac:a:0", "2", &out])
            .status().await.unwrap().success();
        assert!(ok, "making the sample");
        let info = crate::backend::media::probe(&out).await.unwrap();
        (out, info)
    }

    fn audio_req(input: &str, info: &crate::backend::media::MediaInfo, out_dir: &Path, format: &str, segs: Vec<[f64; 2]>) -> ExportReq {
        ExportReq {
            input: input.into(), segments: segs, mode: "audio".into(), limit_mb: 10.0, codec: "h264".into(), quality: 68.0,
            height: 0, fps: 0.0, video_kbps: 0, auto_fit: None, need: None, merge: true,
            out_dir: out_dir.to_string_lossy().into_owned(), name: format!("a-{format}"), copy_clipboard: false, reveal: false,
            src_width: info.width, src_height: info.height, src_fps: info.fps, audio_tracks: info.audio.len(),
            src_hdr: false, src_pix_fmt: info.pix_fmt.clone(), src_rotated: false,
            adv: Adv { audio_format: format.into(), tracks: vec![0], ..Adv::default() },
        }
    }

    /// (duration, codec, channels, video streams, audio streams) as ffprobe sees them.
    async fn audio_of(f: &str) -> (f64, String, u64, usize, usize) {
        let out = sidecar_cmd("ffprobe").unwrap()
            .args(["-v", "error", "-print_format", "json", "-show_format", "-show_streams", f]).output().await.unwrap();
        let j: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
        let streams = j["streams"].as_array().cloned().unwrap_or_default();
        let a: Vec<&serde_json::Value> = streams.iter().filter(|s| s["codec_type"] == "audio").collect();
        let v = streams.iter().filter(|s| s["codec_type"] == "video").count();
        let dur = j["format"]["duration"].as_str().and_then(|d| d.parse().ok()).unwrap_or(0.0);
        (dur, a[0]["codec_name"].as_str().unwrap_or_default().into(), a[0]["channels"].as_u64().unwrap_or(0), v, a.len())
    }

    async fn run_audio(req: &ExportReq) -> Result<Vec<String>> {
        let (_tx, rx) = watch::channel(false);
        run_job(job_id(), req, rx, &|_| {}).await.map(|(files, _)| files)
    }

    /// A layout with every kind of part, fit to size and in best quality, joined from two parts.
    #[tokio::test]
    async fn layouts_export() {
        use crate::backend::layout::{Back, Layout, Piece, Rect, Style};
        let dir = std::env::temp_dir().join(format!("clipdat-layout-{}", std::process::id()));
        tokio::fs::create_dir_all(&dir).await.unwrap();
        let src = dir.join("src.mp4").to_string_lossy().into_owned();
        let ok = sidecar_cmd("ffmpeg").unwrap()
            .args(["-hide_banner", "-loglevel", "error", "-y", "-f", "lavfi", "-i", "testsrc2=size=2560x1440:rate=60:duration=6",
                "-f", "lavfi", "-i", "sine=f=440:d=6", "-c:v", "h264_nvenc", "-pix_fmt", "yuv420p", "-c:a", "aac", "-shortest", &src])
            .status().await.unwrap().success();
        assert!(ok, "making the sample");
        let info = crate::backend::media::probe(&src).await.unwrap();
        let mut l = Layout::new("916", info.aspect);
        l.fit_main();
        l.back = Back::Blur;
        let fancy = Style { radius: 30.0, border: 8.0, border_color: 0xffffff, shadow: 24.0, opacity: 0.9, ..Style::default() };
        l.pieces.push(Piece { name: "Kill feed".into(), from: Rect::new(0.78, 0.04, 0.2, 0.11), to: Rect::new(0.1, 0.06, 0.8, 0.0), style: fancy, ..Piece::default() });
        l.pieces.push(Piece { name: "Minimap".into(), from: Rect::new(0.01, 0.75, 0.12, 0.21), to: Rect::new(0.3, 0.7, 0.4, 0.0), style: Style::default(), ..Piece::default() });
        // Turned and slanted both ways, traced, with a border and a shadow.
        l.pieces.push(Piece {
            name: "Health".into(),
            from: Rect::new(0.4, 0.4, 0.15, 0.06),
            to: Rect::new(0.2, 0.85, 0.5, 0.0),
            style: fancy,
            rot: -8.0,
            skew: 12.0,
            out_rot: 6.0,
            out_skew: -10.0,
            mask: vec![[0.0, 0.0], [1.0, 0.1], [0.9, 1.0], [0.05, 0.8]],
            ..Piece::default()
        });
        // A line of text, with an outline and a coloured shadow.
        let mut text = Piece::new_text("Clutch: 1v3, 100%", 0.1, 0.45);
        text.style.shadow_color = 0xff0000;
        l.pieces.push(text);
        for (mode, name) in [("size", "lay-size"), ("quality", "lay-q")] {
            let mut req = audio_req(&src, &info, &dir, "mp3", vec![[0.5, 2.5], [3.0, 5.0]]);
            (req.mode, req.name, req.height, req.fps, req.video_kbps) = (mode.into(), name.into(), 1080, 60.0, 6000);
            req.adv = Adv { crop: "916".into(), layout: Some(l.clone()), ..Adv::default() };
            let (_tx, rx) = watch::channel(false);
            let (files, _) = run_job(77, &req, rx, &|_| {}).await.unwrap_or_else(|e| panic!("{mode}: {e}"));
            let out = crate::backend::media::probe(&files[0]).await.unwrap();
            assert_eq!((out.width, out.height), (608, 1080), "{mode}");
            assert!((out.duration - 4.0).abs() < 0.2, "{mode}: {}", out.duration);
            assert!(std::fs::metadata(&files[0]).unwrap().len() <= 20_000_000);
        }
        // Twice as fast and half as fast, both parts joined: 4 s of recording.
        for (speed, mode) in [(2.0, "size"), (0.5, "quality")] {
            let mut req = audio_req(&src, &info, &dir, "mp3", vec![[0.5, 2.5], [3.0, 5.0]]);
            (req.mode, req.name, req.height, req.fps, req.video_kbps) = (mode.into(), format!("speed-{mode}"), 1080, 60.0, 6000);
            req.adv = Adv { speed, ..Adv::default() };
            let (_tx, rx) = watch::channel(false);
            let (files, _) = run_job(78, &req, rx, &|_| {}).await.unwrap_or_else(|e| panic!("{speed}x: {e}"));
            let (dur, _, _, v, a) = audio_of(&files[0]).await;
            assert_eq!((v, a), (1, 1), "{speed}x");
            assert!((dur - 4.0 / speed).abs() < 0.25, "{speed}x: {dur}");
        }
        let _ = tokio::fs::remove_dir_all(&dir).await;
    }

    #[test]
    fn tempo_chains_below_half() {
        assert_eq!(tempo(1.0), None);
        assert_eq!(tempo(2.0).as_deref(), Some("atempo=2.0000"));
        assert_eq!(tempo(0.25).as_deref(), Some("atempo=0.5,atempo=0.5000"));
        assert_eq!(clean_speed(0.0), 1.0);
        assert_eq!(clean_speed(9.0), 4.0);
    }

    #[tokio::test]
    async fn audio_only_every_format_joined_and_separate() {
        let dir = std::env::temp_dir().join(format!("clipdat-audio-{}", std::process::id()));
        let (src, info) = audio_sample(&dir).await;
        assert_eq!(info.audio.len(), 2);
        for (format, codec) in [("mp3", "mp3"), ("m4a", "aac"), ("wav", "pcm_s16le"), ("flac", "flac")] {
            // Two parts joined: 2 s + 2.5 s.
            let req = audio_req(&src, &info, &dir, format, vec![[1.0, 3.0], [4.0, 6.5]]);
            let files = run_audio(&req).await.unwrap_or_else(|e| panic!("{format} joined: {e}"));
            assert_eq!(files.len(), 1);
            assert!(files[0].ends_with(&format!("a-{format}.{format}")), "{}", files[0]);
            let (dur, c, ch, v, a) = audio_of(&files[0]).await;
            assert_eq!((c.as_str(), ch, v, a), (codec, 2, 0, 1), "{format}");
            assert!((dur - 4.5).abs() < 0.08, "{format} joined is {dur} s");

            // The same as separate files.
            let req = ExportReq { merge: false, name: format!("s-{format}"), ..req };
            let files = run_audio(&req).await.unwrap_or_else(|e| panic!("{format} separate: {e}"));
            assert_eq!(files.len(), 2);
            for (f, want) in files.iter().zip([2.0, 2.5]) {
                let (dur, ..) = audio_of(f).await;
                assert!((dur - want).abs() < 0.08, "{f} is {dur} s");
            }
        }
        let _ = tokio::fs::remove_dir_all(&dir).await;
    }

    #[tokio::test]
    async fn audio_only_tracks_channels_and_names() {
        let dir = std::env::temp_dir().join(format!("clipdat-audio2-{}", std::process::id()));
        let (src, info) = audio_sample(&dir).await;
        let base = audio_req(&src, &info, &dir, "mp3", vec![[0.5, 2.5]]);

        // A 5.1 track kept as it is: MP3 can't hold that, M4A and FLAC can.
        for (format, want) in [("mp3", 2), ("m4a", 6), ("flac", 6)] {
            let mut r = audio_req(&src, &info, &dir, format, vec![[0.5, 2.5]]);
            r.adv.tracks = vec![1];
            r.adv.channels = "src".into();
            r.name = format!("six-{format}");
            let f = run_audio(&r).await.unwrap_or_else(|e| panic!("5.1 to {format}: {e}"));
            assert_eq!(audio_of(&f[0]).await.2, want, "{format}");
        }

        // Stereo and 5.1 mixed, with a volume change and loudness normalizing.
        let mut r = ExportReq { name: "mixed".into(), ..base.clone() };
        r.adv.tracks = vec![0, 1];
        r.adv.mix = false; // an audio file always mixes
        r.adv.set_volume(1, -6.0);
        r.adv.loudnorm = true;
        let f = run_audio(&r).await.unwrap();
        let (dur, _, ch, _, a) = audio_of(&f[0]).await;
        assert_eq!((ch, a), (2, 1));
        assert!((dur - 2.0).abs() < 0.08, "{dur}");

        // "No audio" picked for clips: an audio export still takes the first track.
        let mut r = ExportReq { name: "none".into(), ..base.clone() };
        r.adv.acodec = "none".into();
        assert!(run_audio(&r).await.is_ok());

        // Names are never overwritten.
        let r = ExportReq { name: "same".into(), ..base.clone() };
        let (a, b) = (run_audio(&r).await.unwrap(), run_audio(&r).await.unwrap());
        assert!(a[0].ends_with("same.mp3") && b[0].ends_with("same (2).mp3"), "{a:?} {b:?}");

        // The command shown in Options names the right file.
        assert!(preview(&base).contains("a-mp3.mp3"));
        assert!(!preview(&base).contains("-c:v"));

        // A silent video can't be exported as audio.
        let (ui, _rx) = smol::channel::unbounded();
        let jobs: &'static Jobs = Box::leak(Box::new(Jobs::default()));
        assert!(start(ui, jobs, ExportReq { audio_tracks: 0, ..base }).is_err());
        let _ = tokio::fs::remove_dir_all(&dir).await;
    }
}
