//! Fit-to-size planning: the best resolution/fps that keeps a clip under a size limit.
//!
//! The thresholds come from VMAF measurements of real game recordings (see docs/DEVELOPMENT.md,
//! "Compression quality"). What looks best depends on the footage: at the same bitrate a busy
//! fight looks better in 720p and a calm scene in 1080p. So a short probe encode measures how many
//! bits the clip needs (`backend::export::complexity`), and `fit` picks the resolution from that.

use crate::backend::settings::Codec;

/// Bits per pixel an average clip needs, for guessing before the footage has been measured.
fn bpp(c: Codec) -> f64 {
    match c {
        Codec::H264 => 0.040,
        Codec::Hevc => 0.022,
        Codec::Av1 => 0.020,
    }
}

/// Resolution drops before frame rate: gaming clips want 60 fps.
const LADDER: &[(u32, u32)] = &[(2160, 60), (1440, 60), (1080, 60), (720, 60), (540, 60), (540, 30), (480, 30)];

/// Nothing gains from more than this, and players choke on it.
const MAX_KBPS: f64 = 60_000.0;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Plan {
    pub ok: bool,
    pub height: u32,
    pub fps: u32,
    pub video_kbps: u32,
    pub size_mb: f64,
}

#[derive(Clone, Copy, Debug, Default)]
pub struct Source {
    pub width: u32,
    pub height: u32,
    pub fps: f64,
}

/// Resolution / frame rate the user insists on. 0 = pick automatically.
#[derive(Clone, Copy, Debug, Default)]
pub struct Wish {
    pub height: u32,
    pub fps: u32,
}

/// Video bitrate that fills `limit_mb`, after audio and container overhead.
pub fn size_kbps(duration: f64, limit_mb: f64, audio_kbps: u32) -> f64 {
    (limit_mb * 8000.0 * 0.985 / duration.max(0.1) - audio_kbps as f64 - 10.0).clamp(100.0, MAX_KBPS)
}

/// The (height, fps) choices for a source, best first.
fn rungs(src: Source, wish: Wish) -> Vec<(u32, u32)> {
    let src_h = if src.height > 0 { src.height } else { 1080 };
    let src_fps = if src.fps > 0.0 { src.fps.round() as u32 } else { 60 };
    let fps = |f: u32| if wish.fps > 0 { wish.fps } else { f }.min(src_fps);
    if wish.height > 0 {
        let h = wish.height.min(src_h);
        return if wish.fps > 0 { vec![(h, fps(60))] } else { vec![(h, fps(60)), (h, fps(30))] };
    }
    let mut v = vec![(src_h, fps(60))];
    v.extend(LADDER.iter().filter(|(h, _)| *h < src_h).map(|(h, f)| (*h, fps(*f))));
    v.dedup();
    v
}

/// A first guess from the numbers alone.
pub fn plan(duration: f64, limit_mb: f64, codec: Codec, src: Source, audio_kbps: u32, wish: Wish) -> Plan {
    let video_kbps = size_kbps(duration, limit_mb, audio_kbps);
    let aspect = if src.width > 0 && src.height > 0 { src.width as f64 / src.height as f64 } else { 16.0 / 9.0 };
    let rungs = rungs(src, wish);
    let pick = rungs.iter().copied().find(|(h, f)| {
        let w = ((*h as f64 * aspect) / 2.0).round() * 2.0;
        video_kbps * 1000.0 / (w * *h as f64 * *f as f64) >= bpp(codec)
    });
    let (height, fps) = pick.or(rungs.last().copied()).unwrap_or((480, 30));
    Plan {
        ok: (pick.is_some() || wish.height > 0) && video_kbps > 300.0,
        height,
        fps,
        video_kbps: video_kbps as u32,
        size_mb: ((video_kbps + audio_kbps as f64) * duration / 8000.0).min(limit_mb * 0.985),
    }
}

/// How demanding the footage is: the bitrate it takes at a fixed quality, measured by
/// `backend::export::complexity` at 60 fps (or the source's rate) and `height` lines.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Need {
    pub kbps: f64,
    pub height: u32,
}

impl Need {
    /// Scaled to another resolution and frame rate.
    fn at(self, height: u32, half_rate: bool) -> f64 {
        self.kbps * (height as f64 / self.height.max(1) as f64).powf(1.65) * if half_rate { 0.66 } else { 1.0 }
    }
}

/// How far the budget may fall short of the need before a lower resolution looks better.
fn stretch(codec: Codec, height: u32) -> f64 {
    match (codec, height >= 1000) {
        (Codec::H264, true) => 1.9,
        (Codec::H264, false) => 2.6,
        (_, true) => 4.8,
        (_, false) => 6.0,
    }
}

/// The best (height, fps) for footage that was measured.
pub fn fit(need: Need, kbps: f64, codec: Codec, src: Source, wish: Wish) -> (u32, u32) {
    let rungs = rungs(src, wish);
    let full = rungs.first().map_or(60, |r| r.1);
    rungs
        .iter()
        .copied()
        .find(|(h, f)| need.at(*h, *f <= 30 && full > 30) / kbps <= stretch(codec, *h))
        .or(rungs.last().copied())
        .unwrap_or((480, 30))
}

/// The resolution next to `pick` that may well look better, when the measurement is too close
/// to call. Footage with the same need can still prefer either: fine texture (Deadlock) holds up
/// at 1080p where fast motion (Overwatch) wants 720p, about 4 VMAF points either way. The export
/// then tries both on a few seconds of the clip (`export::best_rung`).
pub fn rival(need: Need, kbps: f64, codec: Codec, src: Source, wish: Wish, pick: (u32, u32)) -> Option<(u32, u32)> {
    let rungs = rungs(src, wish);
    let full = rungs.first().map_or(60, |r| r.1);
    // Under 1: the measurement says this resolution holds up.
    let score = |(h, f): (u32, u32)| need.at(h, f <= 30 && full > 30) / kbps / stretch(codec, h);
    let i = rungs.iter().position(|r| *r == pick)?;
    // Only a different height at the same frame rate: H.264 rounds bitrates per frame, so a short
    // trial at another frame rate wouldn't get the bits the real export does.
    let same_fps = |r: &&(u32, u32)| r.1 == pick.1 && r.0 != pick.0;
    let above = i.checked_sub(1).and_then(|j| rungs.get(j)).filter(same_fps).filter(|r| score(**r) <= 1.6);
    let below = rungs.get(i + 1).filter(same_fps).filter(|_| score(pick) >= 0.6);
    above.or(below).copied()
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Look {
    Excellent,
    Good,
    Fair,
    Rough,
}

/// What to expect, and the clip length (as a fraction of the current one) that would look good.
pub fn forecast(need: Need, kbps: f64, codec: Codec) -> (Look, f64) {
    let gain = if codec == Codec::H264 { 1.0 } else { 1.7 };
    let short = need.at(1080, false) / (kbps * gain);
    let look = match short {
        x if x <= 1.15 => Look::Excellent,
        x if x <= 2.0 => Look::Good,
        x if x <= 3.6 => Look::Fair,
        _ => Look::Rough,
    };
    (look, 1.95 / short)
}

/// Bitrate (kbps) used for the quality slider when a bitrate-based rate control is chosen.
pub fn quality_kbps(quality: f64, height: u32) -> u32 {
    ((4.0 + quality * 0.32) * 1000.0 * (height.max(1) as f64 / 1080.0).powf(1.4)).round() as u32
}

/// Rough size (MB) for constant-quality mode.
pub fn estimate_quality_mb(duration: f64, quality: f64, codec: Codec, height: u32) -> f64 {
    let factor = match codec {
        Codec::H264 => 1.0,
        Codec::Hevc => 0.7,
        Codec::Av1 => 0.6,
    };
    duration * quality_kbps(quality, height) as f64 / 1000.0 * factor / 8.0
}

#[cfg(test)]
mod tests {
    use super::*;

    const QHD: Source = Source { width: 2560, height: 1440, fps: 144.0 };
    const FHD: Source = Source { width: 1920, height: 1080, fps: 60.0 };

    fn guess(dur: f64, limit: f64) -> Plan {
        plan(dur, limit, Codec::H264, QHD, 128, Wish::default())
    }

    #[test]
    fn thirty_seconds_at_20mb_is_1080p60_h264() {
        let p = guess(30.0, 20.0);
        assert!(p.ok);
        assert_eq!((p.height, p.fps), (1080, 60));
    }

    #[test]
    fn long_clip_drops_resolution_before_fps() {
        assert_eq!((guess(45.0, 20.0).height, guess(45.0, 20.0).fps), (720, 60));
        assert_eq!((guess(90.0, 20.0).height, guess(90.0, 20.0).fps), (540, 60));
        assert_eq!((guess(180.0, 20.0).height, guess(180.0, 20.0).fps), (540, 30));
    }

    #[test]
    fn short_clips_dont_get_absurd_bitrates() {
        let p = guess(1.0, 500.0);
        assert_eq!(p.video_kbps as f64, MAX_KBPS);
        assert!(p.size_mb < 10.0, "{}", p.size_mb);
    }

    #[test]
    fn wishes_are_respected() {
        let p = plan(60.0, 20.0, Codec::H264, FHD, 128, Wish { height: 1080, fps: 60 });
        assert_eq!((p.ok, p.height, p.fps), (true, 1080, 60));
        let p = plan(60.0, 20.0, Codec::H264, FHD, 128, Wish { height: 0, fps: 30 });
        assert_eq!((p.height, p.fps), (1080, 30).min((p.height, 30)));
        assert_eq!(p.fps, 30);
    }

    /// The resolutions that scored best in the VMAF runs, with the probe results of those clips.
    #[test]
    fn fit_matches_the_measurements() {
        let best = |need, kbps, codec| fit(Need { kbps: need, height: 1080 }, kbps, codec, FHD, Wish::default());
        assert_eq!(best(7626.0, 4990.0, Codec::H264), (1080, 60), "calm, 30 s");
        assert_eq!(best(16281.0, 4990.0, Codec::H264), (720, 60), "busy, 30 s");
        assert_eq!(best(16281.0, 9900.0, Codec::H264), (1080, 60), "busy, 15 s");
        assert_eq!(best(7091.0, 2430.0, Codec::H264), (720, 60), "calm, 60 s");
        assert_eq!(best(16281.0, 4700.0, Codec::Hevc), (1080, 60), "HEVC keeps 1080p");
        assert_eq!(best(16281.0, 600.0, Codec::H264).1, 30, "starved");
    }

    #[test]
    fn forecasts() {
        let look = |need, kbps| forecast(Need { kbps: need, height: 1080 }, kbps, Codec::H264).0;
        assert_eq!(look(7626.0, 9900.0), Look::Excellent);
        assert_eq!(look(7626.0, 4990.0), Look::Good);
        assert_eq!(look(16281.0, 4990.0), Look::Fair);
        assert_eq!(look(16281.0, 2430.0), Look::Rough);
    }

    #[test]
    fn hopeless_clip_is_rejected() {
        assert!(!plan(900.0, 10.0, Codec::H264, FHD, 128, Wish::default()).ok);
    }
}
