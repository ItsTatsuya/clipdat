use std::{collections::BTreeMap, path::PathBuf};

use serde::{Deserialize, Serialize};

use super::{export::Adv, media::AudioTrack};

#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum Mode {
    Size,
    Quality,
    Lossless,
    /// Only the sound, as an audio file.
    Audio,
}

#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum Codec {
    H264,
    Hevc,
    Av1,
}

impl Codec {
    pub const ALL: [Codec; 3] = [Codec::H264, Codec::Hevc, Codec::Av1];

    pub fn id(self) -> &'static str {
        match self {
            Codec::H264 => "h264",
            Codec::Hevc => "hevc",
            Codec::Av1 => "av1",
        }
    }
    pub fn label(self) -> &'static str {
        match self {
            Codec::H264 => "H.264",
            Codec::Hevc => "HEVC",
            Codec::Av1 => "AV1",
        }
    }
}

#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum SegmentsPref {
    Ask,
    Merge,
    Separate,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Preset {
    pub name: String,
    pub adv: Adv,
}

/// The audio choice for recordings with a certain set of tracks.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct AudioPick {
    pub tracks: Vec<usize>,
    pub mix: bool,
    #[serde(default)]
    pub vols: Vec<f64>,
}

/// Identifies recordings with the same tracks: "Full mix|Game|Microphone".
pub fn audio_layout(audio: &[AudioTrack]) -> String {
    audio.iter().map(|t| t.title.as_str()).collect::<Vec<_>>().join("|")
}

/// Bumped when defaults change in a way that should reach existing users (see `migrate`).
const VERSION: u32 = 2;

#[derive(Serialize, Deserialize, Clone, Debug)]
#[serde(rename_all = "camelCase", default)]
pub struct Settings {
    /// Missing (0) in files from before versions existed.
    #[serde(default)]
    pub version: u32,
    pub on_top: bool,
    /// Look for a new version once a day. When that last happened (Unix time), and what it found.
    pub check_updates: bool,
    pub update_checked: u64,
    pub update_found: String,
    /// Start playing when a video opens, and again from the start when it ends.
    pub autoplay: bool,
    pub repeat: bool,
    /// When a video ends, open the next one in its folder (or in the files opened together).
    pub play_next: bool,
    /// Seconds the arrow keys and the buttons next to play jump.
    pub skip: f64,
    /// Length of a new clip, in seconds.
    pub clip_secs: f64,
    /// Its shape: "src", "11" or "916".
    pub shape: String,
    /// Play the Windows notification sound when a clip is done.
    pub done_sound: bool,
    /// Where the start screen looks for videos. Empty = the Videos folder.
    pub recordings_dir: String,
    pub audio_picks: BTreeMap<String, AudioPick>,
    pub output_dir: String,
    pub name_template: String,
    pub default_mode: Mode,
    pub default_limit: f64,
    pub custom_limit: f64,
    pub default_codec: Codec,
    pub segments: SegmentsPref,
    pub copy_clipboard: bool,
    pub reveal: bool,
    pub hwdec: String,
    /// Off by default. Stored under a new key so the old saved default (on) is ignored.
    #[serde(rename = "resumePlayback")]
    pub resume: bool,
    pub auto_hide_ms: u64,
    pub adv_open: bool,
    pub show_command: bool,
    pub volume: f64,
    pub adv: Adv,
    pub presets: Vec<Preset>,
    pub positions: BTreeMap<String, f64>,
    pub counters: BTreeMap<String, u32>,
    /// Clips made of several parts of the picture (see `layout.rs`), and the one in use.
    pub layouts: Vec<crate::backend::layout::Layout>,
    pub layout_id: Option<u64>,
}

impl Default for Settings {
    fn default() -> Self {
        Settings {
            version: VERSION,
            on_top: false,
            check_updates: true,
            update_checked: 0,
            update_found: String::new(),
            autoplay: true,
            repeat: false,
            play_next: true,
            skip: 5.0,
            clip_secs: 30.0,
            shape: "src".into(),
            done_sound: false,
            recordings_dir: String::new(),
            audio_picks: BTreeMap::new(),
            output_dir: dirs::video_dir()
                .unwrap_or_else(std::env::temp_dir)
                .join("Clips")
                .to_string_lossy()
                .into_owned(),
            name_template: "{name}_clip{n}".into(),
            default_mode: Mode::Size,
            default_limit: 20.0,
            custom_limit: 25.0,
            default_codec: Codec::H264,
            segments: SegmentsPref::Ask,
            copy_clipboard: true,
            reveal: false,
            hwdec: "auto-safe".into(),
            resume: false,
            auto_hide_ms: 2000,
            adv_open: false,
            show_command: true,
            volume: 100.0,
            adv: Adv::default(),
            presets: Vec::new(),
            positions: BTreeMap::new(),
            counters: BTreeMap::new(),
            layouts: Vec::new(),
            layout_id: None,
        }
    }
}

/// Keeps settings and caches somewhere else, so a test run never touches the real ones.
fn data_override() -> Option<PathBuf> {
    std::env::var_os("CLIPDAT_DATA_DIR").map(PathBuf::from)
}

fn path() -> PathBuf {
    data_override()
        .unwrap_or_else(|| dirs::config_dir().unwrap_or_else(std::env::temp_dir).join("Clipdat"))
        .join("settings.json")
}

pub fn folder() -> PathBuf {
    path().parent().map(PathBuf::from).unwrap_or_default()
}

pub fn cache_dir() -> PathBuf {
    data_override().unwrap_or_else(|| dirs::data_local_dir().unwrap_or_else(std::env::temp_dir).join("Clipdat"))
}

impl Settings {
    pub fn load() -> Settings {
        let Ok(json) = std::fs::read_to_string(path()) else { return Settings::default() };
        let mut s: Settings = serde_json::from_str(&json).unwrap_or_else(|_| {
            // The next save would overwrite it: keep a copy, it may hold presets worth saving.
            let _ = std::fs::copy(path(), path().with_extension("json.bad"));
            Settings::default()
        });
        s.migrate();
        s
    }

    /// Every option is saved, also the ones nobody touched. So when a default gets better, options
    /// still at the old default have to be moved along. Deliberate choices stay.
    fn migrate(&mut self) {
        if self.version < 2 {
            let (a, new) = (&mut self.adv, Adv::default());
            if a.peak == 1.15 {
                a.peak = new.peak;
            }
            if a.preset == "p6" {
                a.preset = new.preset;
            }
            if a.bframes == 3 {
                a.bframes = new.bframes;
            }
            if a.gop_sec == 2.0 {
                a.gop_sec = new.gop_sec;
            }
            if a.spatial_aq && a.aq_strength == 8 {
                (a.spatial_aq, a.aq_strength) = (new.spatial_aq, new.aq_strength);
            }
        }
        self.version = VERSION;
    }

    /// Everything back to how it came, except folders, presets and what's remembered per recording.
    pub fn reset(&mut self) {
        let old = std::mem::take(self);
        *self = Settings {
            recordings_dir: old.recordings_dir,
            output_dir: old.output_dir,
            audio_picks: old.audio_picks,
            presets: old.presets,
            layouts: old.layouts,
            positions: old.positions,
            counters: old.counters,
            volume: old.volume,
            update_checked: old.update_checked,
            update_found: old.update_found,
            ..Settings::default()
        };
    }

    pub fn recordings_folder(&self) -> PathBuf {
        if self.recordings_dir.is_empty() {
            dirs::video_dir().unwrap_or_default()
        } else {
            self.recordings_dir.clone().into()
        }
    }

    /// Atomic write (tmp + rename) so a crash never leaves a half-written file.
    pub fn save(&self) {
        let p = path();
        if let Some(d) = p.parent() {
            let _ = std::fs::create_dir_all(d);
        }
        if let Ok(json) = serde_json::to_vec_pretty(self) {
            let tmp = p.with_extension("json.tmp");
            if std::fs::write(&tmp, json).is_ok() {
                let _ = std::fs::rename(tmp, p);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn old_defaults_are_upgraded_and_choices_kept() {
        let old = r#"{"volume": 40, "adv": {"peak": 1.15, "preset": "p6", "bframes": 2, "gopSec": 2.0, "spatialAq": true, "aqStrength": 8, "gameVol": 3.0}}"#;
        let mut s: Settings = serde_json::from_str(old).unwrap();
        assert_eq!(s.version, 0);
        s.migrate();
        let d = Adv::default();
        assert_eq!((s.adv.peak, s.adv.preset.as_str(), s.adv.gop_sec, s.adv.spatial_aq), (d.peak, d.preset.as_str(), d.gop_sec, d.spatial_aq));
        assert_eq!((s.adv.bframes, s.volume), (2, 40.0), "changed options are left alone");
        // From now on the old values are choices.
        s.adv.peak = 1.15;
        let mut s: Settings = serde_json::from_str(&serde_json::to_string(&s).unwrap()).unwrap();
        s.migrate();
        assert_eq!(s.adv.peak, 1.15);
    }
}
