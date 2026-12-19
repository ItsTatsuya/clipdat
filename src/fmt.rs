//! Small formatting helpers shared by the UI.

use crate::backend::media::Thumb;

/// 1:23 / 1:02:03
pub fn short(t: f64) -> String {
    let t = t.max(0.0) as u64;
    let (h, m, s) = (t / 3600, (t % 3600) / 60, t % 60);
    if h > 0 { format!("{h}:{m:02}:{s:02}") } else { format!("{m}:{s:02}") }
}

/// 01:23.45 (hours prefixed when needed)
pub fn long(t: f64) -> String {
    // Round first, so 59.999 becomes 01:00.00 and not 00:60.00.
    let c = (t.max(0.0) * 100.0).round() as u64;
    let (h, m, s, c) = (c / 360_000, c / 6000 % 60, c / 100 % 60, c % 100);
    if h > 0 { format!("{h}:{m:02}:{s:02}.{c:02}") } else { format!("{m:02}:{s:02}.{c:02}") }
}

fn digits(n: u64) -> usize {
    n.checked_ilog10().map_or(1, |d| d as usize + 1)
}

/// How long [`short`] would be, without writing it.
pub fn short_len(t: f64) -> usize {
    let t = t.max(0.0) as u64;
    let (h, m) = (t / 3600, (t % 3600) / 60);
    if h > 0 { digits(h) + 6 } else { digits(m) + 3 }
}

/// How long [`long`] would be, without writing it.
pub fn long_len(t: f64) -> usize {
    let h = (t.max(0.0) * 100.0).round() as u64 / 360_000;
    if h > 0 { digits(h) + 9 } else { 8 }
}

/// Like [`long`], with tenths of a second: the clock while it plays. Cut, not rounded, so it
/// changes when the tenth does.
pub fn tenths(t: f64) -> String {
    let mut s = long((t.max(0.0) * 10.0).floor() / 10.0);
    s.pop();
    s
}

/// One decimal below 100 MB, truncated so 19.96 never reads as "20.0" against a 20 MB limit.
pub fn mb(v: f64) -> String {
    if v < 100.0 { format!("{:.1}", (v * 10.0).floor() / 10.0) } else { format!("{}", v.round()) }
}

pub fn basename(p: &str) -> String {
    p.rsplit(['\\', '/']).next().unwrap_or(p).to_string()
}

pub fn stem(p: &str) -> String {
    let b = basename(p);
    match b.rfind('.') {
        Some(i) if i > 0 => b[..i].to_string(),
        _ => b,
    }
}

fn local_now() -> (u16, u16, u16, u16, u16, u16) {
    let t = unsafe { windows::Win32::System::SystemInformation::GetLocalTime() };
    (t.wYear, t.wMonth, t.wDay, t.wHour, t.wMinute, t.wSecond)
}

/// Local date, YYYY-MM-DD.
pub fn date(_unix: u64) -> String {
    let (y, m, d, ..) = local_now();
    format!("{y:04}-{m:02}-{d:02}")
}

/// Local time, HH-MM-SS (file-name safe).
pub fn time_of_day(_unix: u64) -> String {
    let (.., h, mi, s) = local_now();
    format!("{h:02}-{mi:02}-{s:02}")
}

/// Splits a recorder's file name into what was recorded and when:
/// "Deadlock 2026.12.13 - 21.26.53.07.DVR" is ("Deadlock", [2026, 12, 13, 21, 26]).
fn recorder_name(stem: &str) -> Option<(String, [u32; 5])> {
    let b = stem.as_bytes();
    // Two or four digits at `i`, not part of a longer number.
    let num = |i: usize, n: usize| -> Option<u32> {
        let d = b.get(i..i + n)?;
        (d.iter().all(u8::is_ascii_digit) && !b.get(i + n).is_some_and(u8::is_ascii_digit)).then(|| d.iter().fold(0, |a, c| a * 10 + (c - b'0') as u32))
    };
    for i in 0..b.len() {
        if i > 0 && b[i - 1].is_ascii_digit() {
            continue;
        }
        let Some(((y, m), d)) = num(i, 4).zip(num(i + 5, 2)).zip(num(i + 8, 2)) else { continue };
        if !(1990..=2200).contains(&y) || !(1..=12).contains(&m) || !(1..=31).contains(&d) {
            continue;
        }
        let t = (i + 10..b.len()).find(|j| b[*j].is_ascii_digit())?;
        let (h, mi) = num(t, 2).zip(num(t + 3, 2)).filter(|(h, mi)| *h < 24 && *mi < 60)?;
        let name = stem[..i].trim_matches(|c: char| c.is_whitespace() || "-_.([".contains(c));
        return Some((if name.is_empty() { "Recording".into() } else { name.into() }, [y, m, d, h, mi]));
    }
    None
}

/// Days since 1970 of a calendar date (Howard Hinnant's algorithm).
fn days(y: u32, m: u32, d: u32) -> i64 {
    let y = y as i64 - (m <= 2) as i64;
    let (era, yoe) = (y.div_euclid(400), y.rem_euclid(400));
    let doy = (153 * ((m as i64 + 9) % 12) + 2) / 5 + d as i64 - 1;
    era * 146_097 + yoe * 365 + yoe / 4 - yoe / 100 + doy - 719_468
}

/// A recording's title, when it was made, and whether the name told us (so `title` is a game).
#[derive(Clone)]
pub struct Label {
    pub title: String,
    pub when: String,
    pub known: bool,
}

pub fn recording(path: &str, modified: Option<std::time::SystemTime>) -> Label {
    const MONTHS: [&str; 12] = ["Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec"];
    let stem = stem(path);
    let Some((title, [y, m, d, h, mi])) = recorder_name(&stem) else {
        return Label { title: stem, when: modified.map(ago).unwrap_or_default(), known: false };
    };
    let (ny, nm, nd, ..) = local_now();
    let day = match days(ny as u32, nm as u32, nd as u32) - days(y, m, d) {
        0 => "Today".to_string(),
        1 => "Yesterday".to_string(),
        _ if y == ny as u32 => format!("{d} {}", MONTHS[m as usize - 1]),
        _ => format!("{d} {} {y}", MONTHS[m as usize - 1]),
    };
    Label { title, when: format!("{day} {h:02}:{mi:02}"), known: true }
}

/// How long ago, roughly: "5 min ago", "yesterday", "12 days ago".
pub fn ago(t: std::time::SystemTime) -> String {
    let s = t.elapsed().map(|d| d.as_secs()).unwrap_or(0);
    match s {
        0..=89 => "just now".into(),
        90..=3599 => format!("{} min ago", s / 60),
        3600..=7199 => "1 hour ago".into(),
        7200..=86_399 => format!("{} hours ago", s / 3600),
        86_400..=172_799 => "yesterday".into(),
        172_800..=5_183_999 => format!("{} days ago", s / 86_400),
        _ => format!("{} months ago", s / 2_592_000),
    }
}

pub fn nearest(thumbs: &[Thumb], t: f64) -> Option<&Thumb> {
    if thumbs.is_empty() {
        return None;
    }
    let i = thumbs.partition_point(|x| x.t <= t);
    let cand = [i.checked_sub(1), (i < thumbs.len()).then_some(i)];
    cand.into_iter().flatten().map(|k| &thumbs[k]).min_by(|a, b| (a.t - t).abs().partial_cmp(&(b.t - t).abs()).unwrap())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lengths_match_the_text() {
        for t in [0.0, 9.99, 59.999, 61.0, 599.0, 600.0, 3599.996, 3600.0, 36_000.0, 360_000.0, -3.0] {
            assert_eq!(short_len(t), short(t).len(), "{t}");
            assert_eq!(long_len(t), long(t).len(), "{t}");
        }
    }

    #[test]
    fn formats() {
        assert_eq!(short(83.4), "1:23");
        assert_eq!(short(3723.0), "1:02:03");
        assert_eq!(long(83.456), "01:23.46");
        assert_eq!(long(59.999), "01:00.00");
        assert_eq!(long(3599.999), "1:00:00.00");
        assert_eq!(tenths(83.456), "01:23.4");
        assert_eq!(tenths(59.999), "00:59.9");
        assert_eq!(tenths(3600.05), "1:00:00.0");
        assert_eq!(mb(19.96), "19.9");
        assert_eq!(mb(5.04), "5.0");
        assert_eq!(days(1970, 1, 1), 0);
        assert_eq!(days(2024, 3, 1) - days(2024, 2, 28), 2);
        let name = |s| recorder_name(s).unwrap();
        assert_eq!(name("Deadlock 2026.12.13 - 21.26.53.07.DVR"), ("Deadlock".into(), [2026, 12, 13, 21, 26]));
        assert_eq!(name("Overwatch 2 2026.12.13 - 03.21.40").0, "Overwatch 2");
        assert_eq!(name("Replay_2026-12-13_21-26-53").0, "Replay");
        assert_eq!(name("2026-12-13 21-26-53").0, "Recording");
        assert!(recorder_name("Ranked Match").is_none());
        assert!(recorder_name("é 2026.12.13").is_none());
        assert_eq!(stem(r"C:\a\b\Ranked Match.mkv"), "Ranked Match");
    }
}
