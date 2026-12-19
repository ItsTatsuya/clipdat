//! An opt-in log of what costs time, for comparing builds: set `CLIPDAT_PERF` to a file path.
//! Without it every call here is a check of one flag.
//!
//! Lines are `<ms since start> <what>`. Once a second a `tick` line adds up the frames drawn and
//! the times the whole interface was built since the last one.

use std::{
    fs::File,
    io::{BufWriter, Write},
    sync::{
        atomic::{AtomicBool, AtomicU64, Ordering::Relaxed},
        Mutex, OnceLock,
    },
    time::{Duration, Instant},
};

struct Log {
    file: Mutex<BufWriter<File>>,
    t0: Instant,
}

static LOG: OnceLock<Option<Log>> = OnceLock::new();
static ON: AtomicBool = AtomicBool::new(false);
/// Builds of the root view: how many, and microseconds in all.
pub static RENDERS: [AtomicU64; 2] = [AtomicU64::new(0), AtomicU64::new(0)];
/// Sidecar processes started.
pub static SPAWNS: AtomicU64 = AtomicU64::new(0);

/// Opens the log, if one was asked for. Called first thing in `main`.
pub fn init() {
    let log = LOG.get_or_init(|| {
        let path = std::env::var_os("CLIPDAT_PERF")?;
        let file = File::create(path).ok()?;
        Some(Log { file: Mutex::new(BufWriter::new(file)), t0: Instant::now() })
    });
    if log.is_some() {
        ON.store(true, Relaxed);
        std::thread::Builder::new()
            .name("clipdat-perf".into())
            .spawn(|| {
                let mut last = [0u64; 5];
                loop {
                    std::thread::sleep(Duration::from_secs(1));
                    let now = [
                        RENDERS[0].load(Relaxed),
                        RENDERS[1].load(Relaxed),
                        gpui::DRAW_STATS[0].load(Relaxed),
                        gpui::DRAW_STATS[1].load(Relaxed),
                        SPAWNS.load(Relaxed),
                    ];
                    let d: Vec<u64> = now.iter().zip(last).map(|(n, l)| n - l).collect();
                    note(format_args!("tick renders={} render_us={} draws={} draw_us={} spawns={}", d[0], d[1], d[2], d[3], d[4]));
                    last = now;
                }
            })
            .ok();
    }
}

#[inline]
pub fn on() -> bool {
    ON.load(Relaxed)
}

pub fn note(what: std::fmt::Arguments) {
    let Some(Some(log)) = LOG.get() else { return };
    let ms = log.t0.elapsed().as_secs_f64() * 1000.0;
    if let Ok(mut f) = log.file.lock() {
        let _ = writeln!(f, "{ms:.1} {what}");
        let _ = f.flush();
    }
}

/// Writes a line to the log, if there is one: `perf!("thumbs {} ms", t)`.
macro_rules! perf {
    ($($t:tt)*) => {
        if $crate::perf::on() {
            $crate::perf::note(format_args!($($t)*));
        }
    };
}
pub(crate) use perf;

/// Logs how long it lived, in microseconds.
pub struct Span(&'static str, Instant);

pub fn span(what: &'static str) -> Span {
    Span(what, Instant::now())
}

impl Drop for Span {
    fn drop(&mut self) {
        if on() {
            note(format_args!("{} {}us", self.0, self.1.elapsed().as_micros()));
        }
    }
}

/// Counts a build of the root view.
pub struct Render(Instant);

pub fn render() -> Render {
    Render(Instant::now())
}

impl Drop for Render {
    fn drop(&mut self) {
        RENDERS[0].fetch_add(1, Relaxed);
        RENDERS[1].fetch_add(self.0.elapsed().as_micros() as u64, Relaxed);
    }
}
