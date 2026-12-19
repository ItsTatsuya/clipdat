//! The Clipdat window: state, backend wiring and behavior. Rendering lives in `view.rs`.

use std::{
    cell::RefCell,
    collections::HashMap,
    path::{Path, PathBuf},
    rc::Rc,
    sync::{
        atomic::{AtomicU32, Ordering::Relaxed},
        Arc,
    },
    time::{Duration, Instant},
};

use gpui::{
    AppContext, Bounds, Context, Entity, FocusHandle, KeyDownEvent, Pixels, Point, SharedString, Subscription,
    Task, Window,
};
use gpui_kit::component::input::{InputEvent, InputState};
use serde_json::{json, Value};

use crate::backend::{
    self,
    export::{self, Adv, ExportReq, JobEvent, Jobs, Listen},
    gpu::GpuInfo,
    media::{self, MediaInfo, Recording, Thumb},
    mpv::Mpv,
    settings::{audio_layout, AudioPick, Codec, Mode, SegmentsPref, Settings},
    update::{self, Update},
    util, Event,
};
use super::{
    anim::{lerp, Glide, Glides, Tween},
    parts::{self, Seg},
    theme::{un, SCALE},
};
use crate::planner::{self, Look, Need, Plan, Source, Wish};

pub const TITLEBAR_H: f32 = 60.0;
/// The space around the video and the dock while clipping.
pub const GAP: f32 = 18.0;
/// The dock without waveforms, what they add to it, and the height of one.
pub const DOCK_H: f32 = 222.0 + super::dock::NAV_H;
pub const LANES_GAP: f32 = 2.0;
pub const LANE_H: f32 = 25.0;
/// Ids of the bars in the export options. One per track; recorders make at most six.
pub const TRACK_VOLUME: [&str; 8] = ["tv0", "tv1", "tv2", "tv3", "tv4", "tv5", "tv6", "tv7"];
/// How far a track's volume goes up or down, in dB.
pub const MAX_GAIN: f64 = 18.0;
/// Smallest window (logical px) that still fits the controls.
pub const MIN_WINDOW: (f32, f32) = (720.0, 440.0);

/// A video mpv was told to play.
pub struct Opened {
    path: String,
    /// Known if this file was listed or opened before.
    info: Option<MediaInfo>,
    listen: Listen,
    start: Option<f64>,
}

impl Opened {
    /// Doesn't need the window, so a video opened from Explorer loads while that is being made.
    pub fn play(mpv: &Mpv, settings: &mut Settings, path: String) -> Self {
        let paused = !settings.autoplay;
        Self::load(mpv, settings, path, paused, false)
    }

    fn load(mpv: &Mpv, settings: &mut Settings, path: String, paused: bool, looping: bool) -> Self {
        let info = media::known(&backend::settings::cache_dir(), &path);
        Self::load_known(mpv, settings, path, paused, looping, info)
    }

    /// `load`, with what is known about the file looked up already.
    fn load_known(mpv: &Mpv, settings: &mut Settings, path: String, paused: bool, looping: bool, info: Option<MediaInfo>) -> Self {
        let listen = match &info {
            Some(i) => {
                pick_audio(settings, i);
                export::listen(&settings.adv, &i.audio)
            }
            None => Listen::Auto,
        };
        let start = if settings.resume { settings.positions.get(&path).copied() } else { None };
        mpv.load(&path, start, &listen, paused, looping);
        Opened { path, info, listen, start }
    }
}

/// A recording the mouse rests on. It's loaded already and repeats its first moment, muted, behind
/// the start screen: a click only has to show it. It isn't just paused, because an idle graphics
/// card only wakes up once a video plays, and that stalls the whole screen for 0.1 to 0.2 s.
pub struct Primed {
    opened: Opened,
    loaded: bool,
    /// mpv has drawn its first picture.
    ready: bool,
    /// mpv can't play it.
    failed: bool,
}

impl Primed {
    pub fn path(&self) -> &str {
        &self.opened.path
    }
}

/// Tracks for a newly opened video: what was chosen last time for recordings with the same
/// tracks, or else a sensible default.
fn pick_audio(settings: &mut Settings, info: &MediaInfo) {
    let a = &mut settings.adv;
    if a.acodec == "none" {
        a.acodec = Adv::default().acodec;
    }
    match settings.audio_picks.get(&audio_layout(&info.audio)) {
        Some(p) => (a.tracks, a.mix, a.vols) = (p.tracks.clone(), p.mix, p.vols.clone()),
        None => (a.tracks, a.mix, a.vols) = (export::default_tracks(&info.audio), true, Vec::new()),
    }
}

/// The window's way between two places, while something about its shape changes.
struct Room {
    before: util::WinRect,
    after: util::WinRect,
    /// Where it was last put.
    at: util::WinRect,
}

impl Room {
    fn at(&self, e: f32) -> util::WinRect {
        let f = |a: i32, b: i32| lerp(a as f32, b as f32, e).round() as i32;
        let (a, b) = (self.before, self.after);
        (f(a.0, b.0), f(a.1, b.1), f(a.2, b.2), f(a.3, b.3))
    }
}

/// The start screen stays up this long while the first picture of a video isn't there yet.
const HOLD: Duration = Duration::from_millis(350);
/// A file that takes longer than this to open gets moving dots.
const SLOW: Duration = Duration::from_millis(600);

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum SettingsTab {
    General,
    Playback,
    Clips,
    Files,
    Keys,
    About,
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Drag {
    Seek,
    Volume,
    Timeline,
    Edge { seg: usize, end: bool },
    /// Moves a whole segment, or just goes to that moment if the mouse stays put (`moved`).
    /// `from` is where the mouse went down, `grab` how far into the segment that is, in seconds.
    Move { seg: usize, from: f32, grab: f64, moved: bool },
    Quality,
    AqStrength,
    Zoom,
    /// Moves the zoomed timeline along by its overview bar. `grab` is how far into the visible
    /// part the mouse went down, in seconds.
    Pan { grab: f64 },
    TrackVolume(usize),
}

/// What Escape goes back to during a drag.
struct Undo {
    time: f64,
    volume: f64,
    segs: Vec<Seg>,
    act: usize,
}

#[derive(Clone)]
pub struct Opt {
    pub label: SharedString,
    pub desc: Option<SharedString>,
    pub disabled: Option<SharedString>,
    pub group: Option<&'static str>,
}

impl Opt {
    pub fn new(label: impl Into<SharedString>) -> Self {
        Opt { label: label.into(), desc: None, disabled: None, group: None }
    }
    pub fn desc(mut self, d: impl Into<SharedString>) -> Self {
        self.desc = Some(d.into());
        self
    }
    pub fn disabled_if(mut self, cond: bool, reason: &'static str) -> Self {
        if cond {
            self.disabled = Some(reason.into());
        }
        self
    }
    pub fn group(mut self, g: &'static str) -> Self {
        self.group = Some(g);
        self
    }
}

pub type Pick = Rc<dyn Fn(&mut Clipdat, usize, &mut Window, &mut Context<Clipdat>)>;

pub struct OpenMenu {
    pub id: &'static str,
    pub anchor: Bounds<Pixels>,
    pub opts: Vec<Opt>,
    pub selected: usize,
    pub on_pick: Pick,
}

pub struct JobView {
    pub id: u64,
    /// Its progress before the last report.
    pub was: f32,
    /// Dismissed, and fading.
    pub gone: Option<Instant>,
    pub name: String,
    pub label: String,
    pub thumb: Option<String>,
    pub ev: JobEvent,
    /// Named automatically: the recording's name and the number this clip has. Only a finished
    /// export uses the number up.
    counted: Option<(String, u32)>,
    /// Named by hand: the recording, and the name. It comes back if the export doesn't finish.
    typed: Option<(String, String)>,
}

/// Where an update is at (see `backend::update`).
pub enum Updater {
    /// Nothing known. The text is for the settings.
    Idle(&'static str),
    Checking,
    Available(Update),
    Downloading(Update, Arc<AtomicU32>),
    /// The checked installer, and whether it starts as soon as the last export is done.
    Ready(Update, PathBuf, bool),
}

pub struct Toast {
    pub text: SharedString,
    pub error: bool,
    pub from: Instant,
    pub until: Instant,
}

/// How long toasts and the like take to fade away.
pub const FADE: Duration = Duration::from_millis(160);
/// How long the text in the corner ("Volume 80%") stays before it fades.
pub const OSD: Duration = Duration::from_millis(1300);
/// How long the play / pause sign in the middle takes to appear and vanish.
pub const FLASH: Duration = Duration::from_millis(480);

/// What a measurement of the footage depends on.
#[derive(Clone, PartialEq)]
pub struct Footage {
    path: String,
    segs: Vec<[f64; 2]>,
    crop: String,
}

pub struct Clipdat {
    pub me: gpui::WeakEntity<Clipdat>,
    pub focus: FocusHandle,
    pub hwnd: isize,
    pub mpv: Option<Arc<Mpv>>,
    pub tx: smol::channel::Sender<Event>,
    pub settings: Settings,
    save_task: Option<Task<()>>,
    /// Probing / thumbnails of the current file. Replacing it stops the previous file's.
    load_task: Option<Task<()>>,
    /// Keyframe index of the current file, once something needed it.
    keys_task: Option<Task<()>>,

    // media
    pub path: Option<String>,
    /// What's in the title bar.
    pub label: crate::fmt::Label,
    pub info: Option<MediaInfo>,
    /// Shared with the timeline's drawing, which needs them in each frame.
    pub keyframes: Arc<[f64]>,
    pub thumbs: Vec<Thumb>,
    /// Loudness of every audio track (see `media::strip`), shared with each frame of the dock.
    pub waves: Vec<Arc<[u8]>>,
    /// More thumbnails are on their way: what comes after the last one stays empty until then.
    thumbs_pending: bool,
    /// Pictures that were drawn and aren't needed anymore: their memory is given back at the next
    /// draw (see `still.rs`).
    pub stale_stills: Vec<String>,
    /// Every picture asked for through `Still`, so it can be given back.
    pub stills: RefCell<std::collections::HashSet<super::still::Source>>,
    /// The folder the start screen lists, how its folders looked when it was read, and when.
    pub recents_seen: Option<(PathBuf, Vec<(PathBuf, Option<std::time::SystemTime>)>)>,
    /// Title and time of each recording on the start screen, made once a minute instead of every frame.
    pub labels: std::cell::RefCell<HashMap<String, (Instant, crate::fmt::Label)>>,
    /// What the sound to play was worked out from, so it isn't worked out again every frame.
    listen_for: Option<(Vec<usize>, bool, Vec<f64>, String, usize)>,
    /// When mpv was last given another mix, and the wait for the next while a volume is dragged.
    mixed_at: Option<Instant>,
    mix_task: Option<Task<()>>,
    pub time: f64,
    pub duration: f64,
    pub paused: bool,
    pub volume: f64,
    pub muted: bool,
    scrubbing: bool,

    // clip
    pub clip_on: bool,
    /// Eased 0..1 progress of the clip dock and export sheet (see `anim.rs`).
    pub clip_tw: Tween,
    pub sheet_tw: Tween,
    pub clip_e: f32,
    pub sheet_e: f32,
    pub sheet_open: bool,
    pub segs: Vec<Seg>,
    pub act: usize,
    pub mode: Mode,
    pub mb: f64,
    pub codec: Codec,
    pub quality: f64,
    pub q_res: u32,
    pub q_fps: u32,
    /// Resolution / frame rate in Fit to size. 0 = automatic.
    pub wish: Wish,
    pub merge: bool,
    /// How demanding the selected footage is, measured while clipping.
    /// The inner `None` means it couldn't be measured.
    need: Option<(Footage, Option<Need>)>,
    need_task: Option<(Footage, Task<()>)>,
    /// Visible part of the timeline (start, length) in seconds. No length = everything.
    tl_view: (f64, f64),
    /// The same, gliding after it.
    tl_glide: (Glide, Glide),
    /// The user moved the zoomed timeline away from the playhead: playback doesn't pull it back
    /// until the playhead comes into view again (or they seek).
    tl_free: bool,
    /// Clip the last seconds of the recording as soon as it has loaded.
    clip_after_load: Option<f64>,
    /// How many waveforms the dock shows, and its height with them.
    pub lanes: usize,
    pub dock_h: f32,
    /// Whether the window made room for clip mode, and its place before and after.
    made_room: bool,
    room: Option<Room>,
    /// The window on its way to the shape of a new video.
    shaping: Option<(Room, Glide)>,
    started: Instant,
    /// The crop mpv is showing.
    cropped: String,
    /// The crop `cropped` was written for.
    cropped_rect: Option<(u32, u32, u32, u32)>,
    /// The layout mpv draws the video through while clipping (see `sync_crop`), and what it was
    /// made from.
    filtered: String,
    filtered_for: Option<(backend::layout::Layout, u32, u32)>,

    // playlist
    /// What Previous and Next go through: the files opened together, or else the videos in the
    /// folder of the one playing, in name order.
    pub queue: Vec<String>,
    pub queue_at: usize,
    /// Without a queue: the videos in the open one's folder, for previous and next.
    pub folder: Vec<String>,
    pub folder_at: usize,

    // start screen
    pub recents: Vec<Recording>,
    pub recents_loading: bool,
    recents_task: Option<Task<()>>,
    /// Only recordings of this game. Empty = all.
    pub game: String,
    /// What the button on the latest recording clips, in seconds.
    pub hero_secs: f64,

    // inputs
    pub name_input: Entity<InputState>,
    pub extra_input: Entity<InputState>,
    pub template_input: Entity<InputState>,
    pub limit_input: Entity<InputState>,
    pub preset_input: Entity<InputState>,
    pub naming_preset: bool,
    _subs: Vec<Subscription>,

    // ui
    pub settings_open: bool,
    pub settings_tab: SettingsTab,
    /// Disk space used by thumbnails and waveforms, in bytes, once the settings asked.
    pub cache_size: Option<u64>,
    /// "Reset" was clicked once.
    pub reset_armed: bool,
    pub menu: Option<OpenMenu>,
    /// The last menu, while it fades.
    pub menu_out: Option<(OpenMenu, Instant)>,
    /// The settings and the start screen coming and going.
    pub settings_tw: Tween,
    pub settings_e: f32,
    home_tw: Tween,
    pub home_e: f32,
    /// The start screen waits for the first picture of the video that was picked on it.
    held: bool,
    pub opened_at: Instant,
    /// The current video has put its first picture on screen.
    pub shown: bool,
    /// The last video's picture stays up until the next one has its own.
    pub swapping: bool,
    pub primed: Option<Primed>,
    /// The active part plays over and over (`L`), through mpv's A-B loop: exact, unlike watching
    /// `time-pos`, which comes only once a second while the controls are hidden.
    pub loop_part: bool,
    /// The A-B loop mpv was last given.
    looped: Option<(f64, f64)>,
    /// The recording under the mouse, and the wait before it loads.
    prime_task: Option<(String, Task<()>)>,
    /// Back on the start screen: stop the video once it's out of sight.
    stopping: bool,
    /// Everything else that moves.
    pub glides: RefCell<Glides>,
    pub scrolls: RefCell<HashMap<gpui::ElementId, super::widgets::Scroll>>,
    /// Where the thumbnail above the seek bar was last.
    pub preview_x: f32,    menu_closed: Option<(&'static str, Instant)>,
    pub drag: Option<Drag>,
    undo: Option<Undo>,
    /// Eased feedback while dragging the seek or volume bar, which of them, and where it started.
    pub drag_tw: Tween,
    pub drag_e: f32,
    pub drag_volume: bool,
    pub drag_from: f64,
    /// Fades the controls out when idle.
    pub idle_tw: Tween,
    pub idle_e: f32,
    pub hover_seek: Option<f32>,
    pub hover_tl: Option<f32>,
    pub probes: Rc<RefCell<HashMap<gpui::ElementId, Bounds<Pixels>>>>,
    /// The last frame asked for another (an animation runs), and a frame for changed `probes` is
    /// on its way: either way one more needn't be asked for.
    pub frame_pending: Rc<std::cell::Cell<bool>>,
    pub probe_queued: Rc<std::cell::Cell<bool>>,
    /// The next frame of small fades (`Glides::get_light`).
    pub frame_timer: Option<Task<()>>,
    pub osd: Option<(SharedString, Instant)>,
    pub flash: Option<(&'static str, Instant)>,
    pub toasts: Vec<Toast>,
    pub jobs: Vec<JobView>,
    pub gpu: Option<GpuInfo>,
    pub updater: Updater,
    /// Download progress that was last drawn.
    update_shown: u32,
    pub dropping: bool,
    pub idle: bool,
    pub over_controls: bool,
    last_activity: Instant,
    press: Option<Point<Pixels>>,
    /// Set when we post a window-move; GPUI echoes it back as one more mouse-down, which we skip.
    win_drag: bool,
    pending_click: Option<Task<()>>,
    last_inset: util::Inset,
    /// Set while mpv tells the time only once a second: the time at that moment.
    loose_time: Option<(f64, Instant)>,
    clock_drawn: (i64, i64),
    pub scrolled_at: Instant,
    /// The live layer draws the clock and the previews, see `live.rs`.
    pub layered: bool,
    pub live: Option<gpui::EntityId>,
    tick_task: Option<(Instant, Task<()>)>,
    /// Those of the last two frames.
    insets: [util::Inset; 2],
    /// What mpv is currently playing (see `sync_audio`).
    listening: Listen,
    /// `settings.adv.extra` was changed by a preset or reset: refresh its text field.
    extra_stale: bool,
    /// Display size of the current video (after rotation / aspect), from mpv.
    video_dsize: (f64, f64),
    /// Reshape the window to the next video size mpv reports (set on each open).
    fit_pending: bool,
    /// mpv has reported "file-loaded" for the current file.
    file_loaded: bool,
    /// ffprobe couldn't read it.
    unreadable: bool,
    /// mpv couldn't play it: a card says so in the place of the picture.
    pub unplayable: bool,
    /// Earlier and undone changes to the parts.
    history: parts::History,
    pub cmd_copied: Option<Instant>,
    /// The details panel (see `details.rs`).
    pub details: super::details::State,
    /// The layout editor and the list of layouts (see `layout_view.rs`).
    pub editor: Option<super::layout_view::Editor>,
    pub layout_menu: bool,
    /// The layout whose delete button was clicked once: the next click deletes it.
    pub layout_del: Option<u64>,
    /// How much of the dock's top row is squeezed to fit a narrow window (see `transport`).
    pub dock_fit: std::cell::Cell<u8>,
}

/// The speeds offered, slow to fast.
pub const SPEEDS: [f64; 9] = [0.25, 0.5, 0.75, 1.0, 1.25, 1.5, 2.0, 3.0, 4.0];

/// 1.5×
pub fn fmt_speed(v: f64) -> String {
    format!("{}×", (v * 100.0).round() / 100.0)
}

fn unix_now() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs())
}

/// Deferred to a foreground task: moving the window synchronously inside a handler would re-enter
/// GPUI while the app is borrowed.
fn move_window(hwnd: isize, to: util::WinRect, cx: &mut Context<Clipdat>) {
    cx.spawn(async move |_, _| util::set_window_rect(hwnd, to)).detach();
}

/// How the message about a file ffprobe can't read starts.
const CANT_READ: &str = "Couldn't read ";

static JOBS: std::sync::LazyLock<Jobs> = std::sync::LazyLock::new(Jobs::default);

impl Clipdat {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        window: &mut Window,
        cx: &mut Context<Self>,
        hwnd: isize,
        tx: smol::channel::Sender<Event>,
        rx: smol::channel::Receiver<Event>,
        settings: Settings,
        mpv: anyhow::Result<Arc<Mpv>>,
        opened: Option<Opened>,
    ) -> Self {
        let hero_secs = if [15.0, 60.0].contains(&settings.clip_secs) { settings.clip_secs } else { 30.0 };
        let (mpv, startup_error) = match mpv {
            Ok(m) => (Some(m), None),
            Err(e) => (None, Some(e.to_string())),
        };

        let mk = |window: &mut Window, cx: &mut Context<Self>, placeholder: &str, value: &str| {
            let (p, v) = (placeholder.to_string(), value.to_string());
            cx.new(|cx| InputState::new(window, cx).placeholder(p).default_value(v))
        };
        let name_input = mk(window, cx, "Named automatically", "");
        let extra_input = mk(window, cx, "e.g. -highbitdepth 1", &settings.adv.extra);
        let template_input = mk(window, cx, "{name}_clip{n}", &settings.name_template);
        let limit_input = mk(window, cx, "25", &format!("{}", settings.custom_limit));
        let preset_input = mk(window, cx, "Name it, then press Enter", "");

        let subs = vec![
            cx.subscribe_in(&extra_input, window, |this, s, ev: &InputEvent, _w, cx| {
                if matches!(ev, InputEvent::Change) {
                    this.settings.adv.extra = s.read(cx).value().to_string();
                    this.changed(cx);
                }
            }),
            cx.subscribe_in(&template_input, window, |this, s, ev: &InputEvent, _w, cx| {
                if matches!(ev, InputEvent::Change) {
                    let v = s.read(cx).value().to_string();
                    this.settings.name_template = if v.trim().is_empty() { "{name}_clip{n}".into() } else { v };
                    this.changed(cx);
                }
            }),
            cx.subscribe_in(&limit_input, window, |this, s, ev: &InputEvent, _w, cx| {
                if matches!(ev, InputEvent::Change) {
                    if let Ok(v) = s.read(cx).value().trim().parse::<f64>() {
                        if (1.0..=4000.0).contains(&v) {
                            this.settings.custom_limit = v;
                            // Typed in the export options, it's for this clip.
                            if this.sheet_open {
                                this.mb = v;
                            }
                            this.changed(cx);
                        }
                    }
                }
            }),
            cx.subscribe_in(&preset_input, window, |this, s, ev: &InputEvent, window, cx| match ev {
                InputEvent::PressEnter { .. } => {
                    let name = s.read(cx).value().trim().to_string();
                    if !name.is_empty() {
                        this.settings.presets.retain(|p| p.name != name);
                        this.settings.presets.push(backend::settings::Preset { name, adv: this.settings.adv.clone() });
                        this.naming_preset = false;
                        this.focus.focus(window, cx);
                        this.changed(cx);
                    }
                }
                InputEvent::Blur => {
                    this.naming_preset = false;
                    cx.notify();
                }
                _ => {}
            }),
        ];

        let mut this = Clipdat {
            me: cx.entity().downgrade(),
            focus: cx.focus_handle(),
            hwnd,
            mpv,
            tx,
            mode: settings.default_mode,
            mb: settings.default_limit,
            codec: settings.default_codec,
            merge: settings.segments != SegmentsPref::Separate,
            volume: settings.volume,
            settings,
            save_task: None,
            load_task: None,
            keys_task: None,
            path: None,
            label: crate::fmt::Label { title: String::new(), when: String::new(), known: false },
            info: None,
            keyframes: Arc::from([]),
            thumbs: Vec::new(),
            waves: Vec::new(),
            thumbs_pending: false,
            stale_stills: Vec::new(),
            stills: Default::default(),
            recents_seen: None,
            labels: Default::default(),
            listen_for: None,
            mixed_at: None,
            mix_task: None,
            time: 0.0,
            duration: 0.0,
            paused: true,
            muted: false,
            scrubbing: false,
            clip_on: false,
            clip_tw: Tween::gentle(300),
            sheet_tw: Tween::new(160),
            clip_e: 0.0,
            sheet_e: 0.0,
            sheet_open: false,
            segs: Vec::new(),
            act: 0,
            quality: 68.0,
            q_res: 0,
            q_fps: 0,
            wish: Wish::default(),
            need: None,
            need_task: None,
            tl_view: (0.0, 0.0),
            tl_glide: (Glide::new(0.0, 180), Glide::new(0.0, 180)),
            tl_free: false,
            clip_after_load: None,
            lanes: 0,
            dock_h: DOCK_H,
            made_room: false,
            room: None,
            shaping: None,
            started: Instant::now(),
            cropped: String::new(),
            cropped_rect: None,
            filtered: String::new(),
            filtered_for: None,
            recents: Vec::new(),
            recents_loading: false,
            recents_task: None,
            game: String::new(),
            hero_secs,
            name_input,
            extra_input,
            template_input,
            limit_input,
            preset_input,
            naming_preset: false,
            _subs: subs,
            settings_open: false,
            settings_tab: SettingsTab::General,
            cache_size: None,
            reset_armed: false,
            menu: None,
            menu_out: None,
            settings_tw: Tween::new(190),
            settings_e: 0.0,
            home_tw: Tween::new(180),
            home_e: 0.0,
            held: false,
            opened_at: Instant::now(),
            shown: false,
            swapping: false,
            primed: None,
            loop_part: false,
            looped: None,
            prime_task: None,
            queue: Vec::new(),
            queue_at: 0,
            folder: Vec::new(),
            folder_at: 0,
            stopping: false,
            glides: RefCell::default(),
            scrolls: RefCell::default(),
            preview_x: 0.0,
            menu_closed: None,
            drag: None,
            undo: None,
            drag_tw: Tween::new(140),
            drag_e: 0.0,
            drag_volume: false,
            drag_from: 0.0,
            idle_tw: Tween::new(220),
            idle_e: 0.0,
            hover_seek: None,
            hover_tl: None,
            probes: Rc::new(RefCell::new(HashMap::new())),
            frame_pending: Default::default(),
            probe_queued: Default::default(),
            frame_timer: None,
            osd: None,
            flash: None,
            toasts: Vec::new(),
            jobs: Vec::new(),
            gpu: None,
            updater: Updater::Idle(""),
            update_shown: 0,
            dropping: false,
            idle: false,
            over_controls: false,
            last_activity: Instant::now(),
            press: None,
            win_drag: false,
            pending_click: None,
            last_inset: (0, 0, 0),
            loose_time: None,
            clock_drawn: (0, 0),
            scrolled_at: Instant::now(),
            layered: false,
            live: None,
            tick_task: None,
            insets: [(0, 0, 0); 2],
            listening: Listen::Auto,
            extra_stale: false,
            video_dsize: (0.0, 0.0),
            fit_pending: false,
            file_loaded: false,
            unreadable: false,
            unplayable: false,
            history: Default::default(),
            cmd_copied: None,
            details: Default::default(),
            editor: None,
            layout_menu: false,
            layout_del: None,
            dock_fit: std::cell::Cell::new(0),
        };

        if let Some(e) = startup_error {
            this.engine_failed(&e);
        }
        // mpv started with its part of the settings.
        if this.settings.on_top {
            util::keep_on_top(hwnd, true);
        }

        // Backend events → UI.
        cx.spawn_in(window, async move |this, cx| {
            while let Ok(ev) = rx.recv().await {
                if this.update_in(cx, |this, window, cx| this.on_event(ev, window, cx)).is_err() {
                    break;
                }
            }
        })
        .detach();

        cx.spawn(async move |this, cx| {
            let info = backend::run(backend::gpu::detect()).await;
            crate::perf::perf!("gpu-detect done");
            let _ = this.update(cx, |this, cx| {
                this.gpu = Some(info);
                cx.notify();
            });
        })
        .detach();

        this.check_daily(cx);
        backend::layout::prepare();
        export::sweep();
        match opened {
            Some(o) => this.show_file(o, window, cx),
            None => this.load_recents(cx),
        }
        this
    }

    // ---------------------------------------------------------------- helpers

    pub fn mpv_cmd(&self, args: Vec<Value>) {
        if let Some(m) = &self.mpv {
            m.command_nowait(args);
        }
    }
    pub fn mpv_set(&self, prop: &str, v: Value) {
        self.mpv_cmd(vec![json!("set_property"), json!(prop), v]);
    }

    /// Passes on the settings that live outside this struct.
    pub fn apply_settings(&self) {
        let s = &self.settings;
        self.mpv_set("hwdec", json!(self.hwdec_now()));
        self.mpv_set("loop-file", json!(if s.repeat { "inf" } else { "no" }));
        util::keep_on_top(self.hwnd, s.on_top);
    }

    /// Filters run on frames in memory: while a layout is shown, the hardware decoder copies them back.
    fn hwdec_now(&self) -> String {
        let h = &self.settings.hwdec;
        match h.as_str() {
            _ if self.filtered.is_empty() || h == "no" || h.contains("copy") => h.clone(),
            "auto-safe" | "auto" => h.replacen("auto", "auto-copy", 1),
            _ => format!("{h}-copy"),
        }
    }

    pub fn open_settings(&mut self, tab: SettingsTab, cx: &mut Context<Self>) {
        self.settings_open = true;
        self.settings_tab = tab;
        // Each section starts at its top.
        self.scrolls.borrow_mut().remove(&("pane", tab as usize).into());
        self.reset_armed = false;
        if tab == SettingsTab::Files {
            self.measure_cache(false, cx);
        }
        cx.notify();
    }

    /// Looks up how much space thumbnails take, after deleting them if asked to.
    pub fn measure_cache(&mut self, clear: bool, cx: &mut Context<Self>) {
        let open = self.path.clone();
        cx.spawn(async move |this, cx| {
            let size = cx
                .background_executor()
                .spawn(async move {
                    let dir = backend::settings::cache_dir();
                    if clear {
                        media::clear_cache(&dir, open.as_deref());
                    }
                    media::cache_size(&dir)
                })
                .await;
            let _ = this.update(cx, |this, cx| {
                this.cache_size = Some(size);
                if clear {
                    // Their pictures are gone.
                    this.recents.clear();
                    this.recents_task = None;
                    if this.path.is_none() {
                        this.load_recents(cx);
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub fn reset_settings(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.settings.reset();
        (self.mode, self.mb, self.codec) = (self.settings.default_mode, self.settings.default_limit, self.settings.default_codec);
        self.merge = true;
        if let Some(i) = self.info.take() {
            pick_audio(&mut self.settings, &i);
            self.info = Some(i);
        }
        self.extra_stale = true;
        self.set_template(self.settings.name_template.clone(), window, cx);
        let limit = self.settings.custom_limit.to_string();
        self.limit_input.update(cx, |s, cx| s.set_value(limit, window, cx));
        self.apply_settings();
        self.changed(cx);
        self.toast("Settings are back to how they came", false);
    }

    pub fn set_template(&mut self, t: String, window: &mut Window, cx: &mut Context<Self>) {
        self.settings.name_template = t.clone();
        self.template_input.update(cx, |s, cx| s.set_value(t, window, cx));
        self.changed(cx);
    }

    /// Persist settings shortly after the last change.
    pub fn changed(&mut self, cx: &mut Context<Self>) {
        self.save_soon(cx);
        cx.notify();
    }

    /// Writes the settings 0.4 s after the last call, away from the interface. They are copied only
    /// then: typing in a box changes them with every key.
    pub fn save_soon(&mut self, cx: &mut Context<Self>) {
        self.save_task = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(Duration::from_millis(400)).await;
            let Ok(s) = this.update(cx, |this, _| this.settings.clone()) else { return };
            cx.background_executor().spawn(async move { s.save() }).await;
        }));
    }

    pub fn osd(&mut self, text: impl Into<SharedString>) {
        self.osd = Some((text.into(), Instant::now()));
    }

    pub fn toast(&mut self, text: impl Into<SharedString>, error: bool) {
        let now = Instant::now();
        self.toasts.push(Toast { text: text.into(), error, from: now, until: now + Duration::from_millis(if error { 6000 } else { 2500 }) });
        if self.toasts.len() > 3 {
            self.toasts.remove(0);
        }
    }

    fn engine_failed(&mut self, e: &str) {
        self.toast(format!("The video engine failed to start: {e}"), true);
        if let Some(t) = self.toasts.last_mut() {
            t.until += Duration::from_secs(3600);
        }
    }

    pub fn wake(&mut self, cx: &mut Context<Self>) {
        self.last_activity = Instant::now();
        if self.idle {
            self.idle = false;
            self.follow_time(true);
            cx.notify();
        }
    }

    /// While the controls are hidden mpv only tells the time once a second.
    fn follow_time(&mut self, closely: bool) {
        if let Some(m) = self.mpv.as_ref().filter(|_| closely != self.loose_time.is_none()) {
            m.follow_time(closely);
            self.catch_up();
            self.loose_time = (!closely).then(|| (self.time, Instant::now()));
        }
    }

    /// Works out what time it is while mpv doesn't tell exactly.
    fn catch_up(&mut self) {
        if let Some((t, at)) = self.loose_time {
            let t = if self.paused { t } else { t + at.elapsed().as_secs_f64() };
            self.time = if self.duration > 0.0 { t.min(self.duration) } else { t };
        }
    }

    /// The time was `text` ("00:01:23") at some point in the last moments.
    fn loose_time(&mut self, text: &str) {
        let Some(t) = text.split(':').try_fold(0.0, |n, p| Some(n * 60.0 + p.parse::<f64>().ok()?)) else { return };
        self.catch_up();
        // It repeats or jumped. Otherwise what was worked out is closer than whole seconds.
        if !(t - 0.5..t + 1.5).contains(&self.time) {
            self.time = t;
        }
        self.loose_time = Some((self.time, Instant::now()));
    }

    /// Draws the live layer again, or everything if that has its part of it.
    pub fn notify_live(&self, cx: &mut Context<Self>) {
        match self.live.filter(|_| self.layered) {
            Some(live) => {
                let app: &mut gpui::App = cx;
                app.notify(live);
            }
            None => cx.notify(),
        }
    }

    /// Whether the clock and the previews can lie on top of the rest: nothing covers them, and
    /// what they belong to isn't moving.
    pub fn sync_layered(&mut self) {
        let still = if self.clip_on { self.clip_e >= 1.0 } else { self.clip_e <= 0.0 && self.idle_e <= 0.0 };
        self.layered = still
            && self.live.is_some()
            && self.path.is_some()
            && self.home_e <= 0.0
            && !(self.settings_open || self.settings_e > 0.0)
            && !(self.sheet_open || self.sheet_e > 0.0)
            && self.menu.is_none()
            && self.menu_out.is_none()
            // Over the layout editor, the clock would show through.
            && self.editor.is_none()
            && self.drag.is_none()
            && self.drag_e <= 0.0
            && !self.dropping;
    }

    /// What of the time can be seen: it's only drawn again when that changes. The first part is
    /// what the place of other things depends on.
    fn clock(&self) -> (i64, i64) {
        // Under a menu or the options every step draws the whole interface, not just the live
        // layer: ten a second are enough there.
        let coarse = !self.layered && !self.paused && self.drag.is_none() && self.drag_e <= 0.0;
        let time = if coarse { (self.time * 10.0).floor() / 10.0 } else { self.time };
        if self.path.is_none() || (self.idle && self.idle_e >= 1.0) {
            (0, 0)
        } else if self.clip_e > 0.0 || self.clip_on || self.drag.is_some() {
            // The line in the timeline to a third of a pixel, and the clock: hundredths when paused,
            // tenths while it plays. Hundredths are a blur then, and drawing them 25 times a second
            // was most of what clip mode cost while playing.
            let wide = self.probe("timeline").map_or(0.0, |b| f32::from(b.size.width) as f64);
            let x = ((time - self.tl_view().0) / self.tl_view().1 * wide * 3.0) as i32 as i64;
            let t = if self.paused { (self.time * 1000.0) as i64 } else { -1 - (self.time * 10.0) as i64 };
            (crate::fmt::long_len(self.time) as i64, t << 24 ^ x)
        } else {
            let wide = self.probe("seek").map_or(0.0, |b| f32::from(b.size.width) as f64);
            let x = time / self.duration.max(0.001) * wide * 3.0;
            (crate::fmt::short_len(self.time) as i64, (self.time as i64) << 32 | x as i64)
        }
    }

    /// When the controls hide by themselves, if nothing happens until then.
    fn hides_at(&self) -> Option<Instant> {
        let may = self.settings.auto_hide_ms > 0
            && self.path.is_some()
            && !self.unplayable
            && !self.paused
            && !self.clip_on
            && !self.settings_open
            && !self.over_controls
            && self.drag.is_none()
            && self.menu.is_none();
        may.then(|| self.last_activity + Duration::from_millis(self.settings.auto_hide_ms))
    }

    /// Shows the controls again when something other than the mouse or a key calls for them: the
    /// video ended, or another one opened.
    pub fn unhide(&mut self) {
        if self.idle && self.hides_at().is_none_or(|t| t > Instant::now()) {
            self.idle = false;
            self.follow_time(true);
        }
    }

    /// Sets the timer for whatever ends by itself next. Runs after every draw, as all of it shows.
    pub fn arm_tick(&mut self, cx: &mut Context<Self>) {
        let now = Instant::now();
        let mut next: Option<Instant> = None;
        let mut at = |t: Instant| next = Some(next.map_or(t, |n| n.min(t)));
        if !self.idle {
            self.hides_at().into_iter().for_each(&mut at);
        }
        if let Some((_, t)) = &self.osd {
            at(if t.elapsed() < OSD { *t + OSD } else { *t + OSD + FADE });
        }
        if let Some((_, t)) = &self.flash {
            at(*t + FLASH);
        }
        for t in &self.toasts {
            at(if now + FADE < t.until { t.until - FADE } else { t.until });
        }
        if let Some(t) = self.cmd_copied {
            at(t + Duration::from_millis(1200));
        }
        self.jobs.iter().filter_map(|j| j.gone).for_each(|t| at(t + FADE));
        // Once it's slow, the dots keep the window drawing.
        if self.path.is_some() && !self.shown && !self.unreadable && self.opened_at + SLOW > now {
            at(self.opened_at + SLOW);
        }
        if matches!(self.updater, Updater::Downloading(..)) {
            at(now + Duration::from_millis(150));
        }
        let Some(next) = next.map(|t| t.max(now) + Duration::from_millis(5)) else {
            self.tick_task = None;
            return;
        };
        // One that comes a little early just looks again.
        if self.tick_task.as_ref().is_some_and(|(t, _)| *t <= next) {
            return;
        }
        let task = cx.spawn(async move |this, cx| {
            cx.background_executor().timer(next - now).await;
            let _ = this.update(cx, |this, cx| {
                // Not dropped here: this is that task.
                if let Some((_, task)) = this.tick_task.take() {
                    task.detach();
                }
                this.tick(cx);
                this.arm_tick(cx);
            });
        });
        self.tick_task = Some((next, task));
    }

    fn tick(&mut self, cx: &mut Context<Self>) {
        let mut dirty = false;
        if !self.idle && self.hides_at().is_some_and(|t| t <= Instant::now()) {
            self.idle = true;
            self.follow_time(false);
            dirty = true;
        }
        // Drawn again when they start to fade, which keeps itself going, and when they are gone.
        if let Some((_, t)) = &self.osd {
            dirty |= t.elapsed() >= OSD;
            if t.elapsed() >= OSD + FADE {
                self.osd = None;
            }
        }
        if self.flash.as_ref().is_some_and(|(_, t)| t.elapsed() >= FLASH) {
            self.flash = None;
            dirty = true;
        }
        let now = Instant::now();
        dirty |= self.toasts.iter().any(|t| now + FADE >= t.until);
        self.toasts.retain(|t| now < t.until);
        if self.cmd_copied.is_some_and(|t| t.elapsed() > Duration::from_millis(1200)) {
            self.cmd_copied = None;
            dirty = true;
        }
        let before = self.jobs.len();
        self.drop_jobs(|j| j.gone.is_none_or(|t| t.elapsed() < FADE));
        dirty |= before != self.jobs.len();
        // A slow file: show that something is happening.
        dirty |= self.is_slow();
        if let Updater::Downloading(_, p) = &self.updater {
            let p = p.load(Relaxed);
            dirty |= p != self.update_shown;
            self.update_shown = p;
        }
        if dirty {
            cx.notify();
        }
    }

    // ---------------------------------------------------------------- backend events

    fn on_event(&mut self, ev: Event, window: &mut Window, cx: &mut Context<Self>) {
        match ev {
            Event::Prop(name, data) => {
                match name.as_str() {
                    "time-pos" => {
                        if let Some(text) = data.as_str() {
                            return self.loose_time(text);
                        }
                        if let Some(t) = data.as_f64().filter(|_| !self.scrubbing && self.loose_time.is_none()) {
                            self.time = t;
                            let view = self.tl_target();
                            self.follow_playhead();
                            if self.tl_target() != view {
                                cx.notify();
                            }
                        }
                        let clock = self.clock();
                        // Longer digits (10:00) move what's next to them.
                        if clock.0 != self.clock_drawn.0 {
                            cx.notify();
                        } else if clock != self.clock_drawn {
                            self.notify_live(cx);
                        }
                        self.clock_drawn = clock;
                        return;
                    }
                    "duration" => {
                        if let Some(d) = data.as_f64() {
                            self.duration = d;
                            self.clip_if_asked();
                        }
                    }
                    "pause" | "mute" if self.path.is_none() => return,
                    // Often what was just set here, and shown already.
                    "pause" => {
                        let paused = data.as_bool().unwrap_or(true);
                        if std::mem::replace(&mut self.paused, paused) == paused {
                            return;
                        }
                    }
                    "volume" => {
                        let volume = data.as_f64().map_or(self.volume, f64::round);
                        if std::mem::replace(&mut self.volume, volume) == volume {
                            return;
                        }
                    }
                    "mute" => {
                        let muted = data.as_bool().unwrap_or(false);
                        if std::mem::replace(&mut self.muted, muted) == muted {
                            return;
                        }
                    }
                    "eof-reached" => {
                        let ended = data.as_bool().unwrap_or(false) && self.path.is_some() && self.file_loaded && self.primed.is_none();
                        let next = self.queued(1).is_some();
                        if ended && next && self.settings.play_next && !self.settings.repeat && !self.clip_on && self.drag.is_none() {
                            let before = self.path.clone();
                            self.play_queued(1, window, cx);
                            // It was asked for by letting the last one play out, autoplay or not.
                            if self.path != before {
                                self.mpv_set("pause", json!(false));
                                self.paused = false;
                            }
                        }
                        return;
                    }
                    "video-out-params" if self.path.is_none() => return,
                    "video-out-params" => {
                        // Display size after aspect correction. gpu-next rotates in the renderer,
                        // so dw/dh are still unrotated here; swap them for 90/270 degree video.
                        let (w, h) = (data["dw"].as_f64().unwrap_or(0.0), data["dh"].as_f64().unwrap_or(0.0));
                        let quarter = data["rotate"].as_i64().unwrap_or(0).rem_euclid(180) == 90;
                        // Before the file has loaded this is mpv's idle placeholder (960x540), not the video.
                        // While a crop is shown it's the size of that.
                        if self.file_loaded && self.cropped.is_empty() && self.filtered.is_empty() {
                            self.video_dsize = if quarter { (h, w) } else { (w, h) };
                        }
                        self.fit_window(window, cx);
                        return;
                    }
                    _ => return,
                }
                cx.notify();
            }
            // Not open yet: none of this is about what the window shows.
            Event::Mpv(v) if self.primed.is_some() && matches!(v["event"].as_str(), Some("start-file" | "file-loaded" | "playback-restart" | "end-file")) => {
                if let Some(p) = &mut self.primed {
                    match v["event"].as_str() {
                        Some("start-file") => (p.loaded, p.ready) = (false, false),
                        Some("file-loaded") => p.loaded = true,
                        Some("end-file") => p.failed |= v["reason"] == "error",
                        _ => p.ready = p.loaded,
                    }
                }
            }
            Event::Mpv(v) => match v["event"].as_str() {
                Some("file-loaded") => {
                    self.file_loaded = true;
                    self.clip_if_asked();
                    cx.notify();
                }
                // Also sent after seeking.
                Some("playback-restart") if self.file_loaded && !self.shown => {
                    crate::perf::perf!("first-frame {}ms", self.opened_at.elapsed().as_millis());
                    (self.shown, self.swapping) = (true, false);
                    cx.notify();
                }
                // Damaged, still being recorded, or not a video. The one before it ends with "stop".
                Some("end-file") if v["reason"] == "error" && self.path.is_some() => {
                    self.cant_play();
                    cx.notify();
                }
                Some("mpv-failed") => {
                    self.engine_failed(v["error"].as_str().unwrap_or_default());
                    cx.notify();
                }
                Some("mpv-exited") => {
                    self.toast("The video engine stopped. Restart Clipdat.", true);
                    cx.notify();
                }
                _ => {}
            },
            Event::Job(e) => self.on_job(e, window, cx),
            Event::OpenFile(p) => {
                window.activate_window();
                if !p.is_empty() && Path::new(&p).is_file() {
                    // They'd cover it.
                    self.settings_open = false;
                    self.open_file(p, window, cx);
                }
            }
        }
    }

    /// The video that's open can't be shown.
    fn cant_play(&mut self) {
        (self.unplayable, self.unreadable) = (true, true);
        (self.swapping, self.held, self.thumbs_pending) = (false, false, false);
        self.toasts.retain(|t| !t.text.starts_with(CANT_READ));
        self.unhide();
    }

    /// Keeps the jobs `keep` says, and gives back the pictures of the rest.
    fn drop_jobs(&mut self, keep: impl Fn(&JobView) -> bool) {
        let (kept, gone): (Vec<_>, Vec<_>) = std::mem::take(&mut self.jobs).into_iter().partition(keep);
        self.jobs = kept;
        self.stale_stills.extend(gone.into_iter().filter_map(|j| j.thumb));
    }

    fn on_job(&mut self, e: JobEvent, window: &mut Window, cx: &mut Context<Self>) {
        let Some(j) = self.jobs.iter_mut().find(|j| j.id == e.id) else { return };
        let state = e.state.clone();
        let mut merged = e;
        j.was = if merged.state == "running" || merged.state == "done" { j.ev.progress as f32 } else { merged.progress as f32 };
        if merged.outputs.is_empty() {
            merged.outputs = j.ev.outputs.clone();
        }
        if merged.fps == 0.0 {
            merged.fps = j.ev.fps;
        }
        if merged.height == 0 {
            (merged.height, merged.out_fps) = (j.ev.height, j.ev.out_fps);
        }
        j.ev = merged;
        let (counted, typed) = if state == "running" { (None, None) } else { (j.counted.take(), j.typed.take()) };
        if state == "done" {
            if let Some((stem, n)) = counted {
                let c = self.settings.counters.entry(stem).or_insert(0);
                *c = n.max(*c);
                self.save_soon(cx);
            }
            if self.settings.done_sound {
                util::play_done_sound();
            }
        } else if let Some((path, name)) = typed {
            // The name is still wanted, unless another one was typed since.
            if self.path.as_ref() == Some(&path) && self.name_input.read(cx).value().trim().is_empty() {
                self.name_input.update(cx, |s, cx| s.set_value(name, window, cx));
            }
        }
        if state == "error" || state == "done" {
            crate::perf::perf!("job {state}");
            util::ask_for_attention(self.hwnd);
        }
        if matches!(self.updater, Updater::Ready(_, _, true)) {
            self.install_update(cx);
        }
        cx.notify();
    }

    // ---------------------------------------------------------------- updates

    fn check_daily(&mut self, cx: &mut Context<Self>) {
        let s = &self.settings;
        let now = unix_now();
        // An update that was found before is offered at every start. A clock set back doesn't count.
        let due = now < s.update_checked || now - s.update_checked >= 86_400 || update::is_newer(&s.update_found);
        if !update::is_newer(&s.update_found) {
            cx.background_executor().spawn(async { update::clean_up() }).detach();
        }
        // A build that's being worked on has nothing to update.
        if s.check_updates && due && (update::installed() || !cfg!(debug_assertions)) {
            self.check_update(false, cx);
        }
    }

    /// `asked`: from the settings, so say it when it doesn't work.
    pub fn check_update(&mut self, asked: bool, cx: &mut Context<Self>) {
        if !matches!(self.updater, Updater::Idle(_)) {
            return;
        }
        self.updater = Updater::Checking;
        cx.spawn(async move |this, cx| {
            let found = backend::run(update::check()).await;
            let _ = this.update(cx, |this, cx| {
                this.updater = match found {
                    Ok(u) => {
                        this.settings.update_checked = unix_now();
                        this.settings.update_found = u.as_ref().map(|u| u.version.clone()).unwrap_or_default();
                        this.changed(cx);
                        u.map_or(Updater::Idle("You have the newest version"), Updater::Available)
                    }
                    Err(e) => {
                        if asked {
                            this.toast(format!("Couldn't check for updates: {e}"), true);
                        }
                        Updater::Idle("")
                    }
                };
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    /// The update button: download, then restart. The portable version goes to the download page.
    pub fn next_update_step(&mut self, cx: &mut Context<Self>) {
        match &self.updater {
            Updater::Available(_) if !update::installed() => cx.open_url(update::RELEASES),
            Updater::Available(u) => {
                let (u, percent) = (u.clone(), Arc::new(AtomicU32::new(0)));
                self.updater = Updater::Downloading(u.clone(), percent.clone());
                cx.spawn(async move |this, cx| {
                    let file = backend::run(update::download(u.clone(), percent)).await;
                    let _ = this.update(cx, |this, cx| {
                        this.updater = match file {
                            Ok(f) => Updater::Ready(u, f, false),
                            Err(e) => {
                                this.toast(format!("Couldn't download the update: {e}"), true);
                                Updater::Available(u)
                            }
                        };
                        cx.notify();
                    });
                })
                .detach();
            }
            Updater::Ready(..) => self.install_update(cx),
            _ => {}
        }
        cx.notify();
    }

    /// Restarts into the new version, but never while a clip is being made.
    fn install_update(&mut self, cx: &mut Context<Self>) {
        let busy = self.jobs.iter().any(|j| j.ev.state == "running");
        let Updater::Ready(_, file, wait) = &mut self.updater else { return };
        *wait = busy;
        if busy {
            return;
        }
        match update::install(file) {
            Ok(()) => {
                self.on_quit();
                cx.quit();
            }
            Err(e) => {
                self.toast(format!("Couldn't start the update: {e}"), true);
                // Downloading again may help if something removed the file.
                if let Updater::Ready(u, ..) = std::mem::replace(&mut self.updater, Updater::Idle("")) {
                    self.updater = Updater::Available(u);
                }
            }
        }
    }

    /// What the update button says and explains. `None`: there's no update.
    pub fn update_label(&self) -> Option<(String, String)> {
        Some(match &self.updater {
            Updater::Idle(_) | Updater::Checking => return None,
            Updater::Available(u) if !update::installed() => ("Update available".into(), format!("Version {} is out. Opens the download page", u.version)),
            Updater::Available(u) => ("Update available".into(), format!("Download version {}", u.version)),
            Updater::Downloading(u, p) => (format!("Downloading {}%", p.load(Relaxed)), format!("Version {}", u.version)),
            Updater::Ready(_, _, true) => ("Updates after the export".into(), "Clipdat restarts when the clip is done".into()),
            Updater::Ready(u, ..) => ("Restart to update".into(), format!("Installs version {} and opens Clipdat again", u.version)),
        })
    }

    // ---------------------------------------------------------------- player

    pub fn open_file(&mut self, p: String, window: &mut Window, cx: &mut Context<Self>) {
        if self.remember_position() {
            self.save_soon(cx);
        }
        let Some(m) = self.mpv.clone() else { return };
        self.cropped_rect = None;
        if !self.cropped.is_empty() {
            self.mpv_set("video-crop", json!(""));
            self.cropped.clear();
        }
        if !self.filtered.is_empty() {
            self.mpv_set("vf", json!([]));
            self.filtered.clear();
            self.filtered_for = None;
            self.mpv_set("hwdec", json!(self.hwdec_now()));
        }
        // Opened on the start screen: that stays until there's a picture to show.
        self.held = self.home_e > 0.5;
        self.prime_task = None;
        match self.primed.take().filter(|f| f.opened.path == p) {
            Some(f) => {
                m.stop_looping();
                // Looping the first 0.2 s can leave mpv's audio stopped: the picture then plays on
                // in silence. A seek to where it starts restarts the sound.
                let at = f.opened.start.unwrap_or(0.0);
                m.command_nowait(vec![json!("seek"), json!(at), json!("absolute+exact")]);
                self.mpv_set("mute", json!(self.muted));
                self.show_file(f.opened, window, cx);
                (self.file_loaded, self.shown) = (f.loaded, f.ready);
                if f.failed {
                    self.cant_play();
                }
                self.mpv_set("pause", json!(!self.settings.autoplay));
            }
            None => {
                self.mpv_set("mute", json!(self.muted));
                let o = Opened::play(&m, &mut self.settings, p);
                self.show_file(o, window, cx);
            }
        }
        // mpv only tells when it changes, and that may have been before the click.
        self.paused = !self.settings.autoplay;
    }

    /// The mouse came to rest on a recording of the start screen, or left it.
    pub fn prime(&mut self, path: &str, on: bool, cx: &mut Context<Self>) {
        if !on {
            // It may be on another one already.
            self.prime_task.take_if(|(p, _)| p == path);
            if self.primed.as_ref().is_some_and(|p| p.opened.path == path) {
                self.primed = None;
                self.mpv_cmd(vec![json!("stop")]);
                self.mpv_set("mute", json!(self.muted));
            }
            return;
        }
        let path = path.to_string();
        let wait = cx.spawn({
            let path = path.clone();
            async move |this, cx| {
            // Not for those it only passes over, nor those that scroll past under it.
            loop {
                cx.background_executor().timer(Duration::from_millis(60)).await;
                if !this.update(cx, |this, _| this.scrolled_at.elapsed() < Duration::from_millis(250)).unwrap_or(false) {
                    break;
                }
            }
            // Only what ffprobe has read: the sound to play has to be known. Read away from the
            // interface, like the look at whether the file is still there.
            let info = cx.background_executor().spawn({
                let path = path.clone();
                async move { media::known(&backend::settings::cache_dir(), &path).filter(|_| Path::new(&path).is_file()) }
            });
            let info = info.await;
            let primed = this.update(cx, |this, _| {
                let Some(m) = this.mpv.clone() else { return false };
                let ok = this.path.is_none() && !this.stopping && info.is_some();
                if ok {
                    this.mpv_set("mute", json!(true));
                    let opened = Opened::load_known(&m, &mut this.settings, path, false, true, info);
                    this.primed = Some(Primed { opened, loaded: false, ready: false, failed: false });
                }
                ok
            });
            // The mouse was just left there.
            if primed.unwrap_or(false) {
                cx.background_executor().timer(Duration::from_secs(6)).await;
                let _ = this.update(cx, |this, _| {
                    if this.primed.is_some() {
                        this.mpv_set("pause", json!(true));
                    }
                });
            }
        }});
        self.prime_task = Some((path, wait));
    }

    /// Sets everything up for the video mpv is opening.
    fn show_file(&mut self, o: Opened, window: &mut Window, cx: &mut Context<Self>) {
        let _span = crate::perf::span("show_file");
        let p = o.path;
        crate::perf::perf!("open {}", crate::fmt::basename(&p));
        self.sync_queue(&p, cx);
        (self.opened_at, self.last_activity) = (Instant::now(), Instant::now());
        self.swapping = (self.shown || self.swapping) && self.home_e <= 0.0;
        (self.shown, self.stopping) = (false, false);
        (self.unreadable, self.unplayable) = (false, false);
        self.details.forget_playback();
        self.listening = o.listen;
        self.listen_for = None;
        // A new file starts without mpv's A-B loop. Looping itself stays as it was chosen.
        self.looped = None;
        self.path = Some(p.clone());
        // A recorder's name has the date in it. Other names show the file's own, which takes a look
        // at the disk: not here, as that can be a slow drive.
        let listed = self.recents.iter().find(|r| r.path == p).map(|r| r.modified);
        self.label = crate::fmt::recording(&p, listed);
        if !self.label.known && listed.is_none() {
            let pp = p.clone();
            cx.spawn(async move |this, cx| {
                let at = cx.background_executor().spawn({
                    let pp = pp.clone();
                    async move { std::fs::metadata(&pp).and_then(|m| m.modified()).ok() }
                }).await;
                let _ = this.update(cx, |this, cx| {
                    if this.path.as_deref() == Some(&pp) {
                        this.label = crate::fmt::recording(&pp, at);
                        cx.notify();
                    }
                });
            })
            .detach();
        }
        self.clip_after_load = None;
        self.info = o.info;
        self.waves.clear();
        self.thumbs_pending = true;
        self.keyframes = Arc::from([]);
        self.keys_task = None;
        self.release_thumbs();
        self.time = o.start.unwrap_or(0.0);
        self.duration = self.info.as_ref().map_or(0.0, |i| i.duration);
        self.clip_on = false;
        self.sheet_open = false;
        self.segs.clear();
        self.history.clear();
        self.act = 0;
        self.mode = self.settings.default_mode;
        self.mb = self.settings.default_limit;
        self.codec = self.settings.default_codec;
        self.settings.adv.crop = self.settings.shape.clone();
        // A new video starts at normal speed: mpv keeps the last one's otherwise.
        self.settings.adv.speed = 1.0;
        self.mpv_set("speed", json!(1.0));
        self.merge = self.settings.segments != SegmentsPref::Separate;
        self.name_input.update(cx, |s, cx| s.set_value("", window, cx));
        self.video_dsize = self.info.as_ref().map_or((0.0, 0.0), |i| (i.aspect, 1.0));
        self.fit_pending = true;
        self.file_loaded = false;
        self.tl_view = (0.0, 0.0);
        self.wish = Wish::default();
        (self.need, self.need_task) = (None, None);
        self.remember_folder(&p, cx);
        if let Some(t) = o.start {
            self.toast(format!("Resumed at {}", crate::fmt::short(t)), false);
        }
        window.set_window_title(&format!("{} — {}", crate::fmt::basename(&p), crate::channel::NAME));

        let path = p.clone();
        let known = self.info.clone();
        self.load_task = Some(cx.spawn(async move |this, cx| {
            let pp = path.clone();
            let first_time = known.is_none();
            let info = match known {
                Some(i) => Ok(i),
                None => backend::run(async move { media::probe_once(&backend::settings::cache_dir(), &pp).await }).await,
            };
            let Ok(info) = info else {
                let _ = this.update(cx, |this, cx| {
                    this.thumbs_pending = false;
                    this.unreadable = true;
                    // The card of one that can't be played says it already.
                    if !this.unplayable {
                        this.toast(format!("{CANT_READ}{}", crate::fmt::basename(&path)), true);
                    }
                    cx.notify();
                });
                return;
            };
            let start = info.start;
            let dur = info.duration;
            let rotated = info.rotated;
            let tracks = info.audio.len();
            let ok = this
                .update(cx, |this, cx| {
                    if this.path.as_deref() != Some(&path) {
                        return false;
                    }
                    if first_time {
                        if this.duration == 0.0 {
                            this.duration = info.duration;
                        }
                        pick_audio(&mut this.settings, &info);
                        this.info = Some(info);
                        cx.notify();
                    }
                    true
                })
                .unwrap_or(false);
            if !ok {
                return;
            }
            let count = ((dur / 2.0).round() as u32).clamp(40, 240);
            let pt = path.clone();
            let cache = backend::settings::cache_dir();
            // The thumbnails and the waves read a lot. Not before the first picture is
            // up, so they don't hold up mpv's own reading (at most a moment).
            for _ in 0..40 {
                if this.update(cx, |this, _| this.shown || this.unreadable).unwrap_or(true) {
                    break;
                }
                cx.background_executor().timer(Duration::from_millis(50)).await;
            }
            let (tx, rx) = smol::channel::unbounded();
            let work = backend::run(async move {
                media::strip(&cache, &pt, dur, count, rotated, tracks, |s| _ = tx.try_send(s)).await;
            });
            while let Ok(part) = rx.recv().await {
                let here = this.update(cx, |this, cx| {
                    if this.path.as_deref() != Some(&path) {
                        return false;
                    }
                    let ms = this.opened_at.elapsed().as_millis();
                    match part {
                        media::Strip::Thumbs(th, all) => {
                            crate::perf::perf!("thumbs {ms}ms n={} all={all}", th.len());
                            // Others after a failed try: the ones on the screen are let go.
                            if this.thumbs.first().map(|t| &t.path) != th.first().map(|t| &t.path) {
                                this.release_thumbs();
                            }
                            this.thumbs = th.into_iter().map(|mut t| { t.t -= start; t }).collect();
                            this.thumbs_pending = !all;
                        }
                        media::Strip::Waves(w) => {
                            crate::perf::perf!("waves {ms}ms");
                            this.waves = w.into_iter().map(Arc::from).collect();
                        }
                    }
                    cx.notify();
                    true
                });
                if !here.unwrap_or(false) {
                    return;
                }
            }
            work.await;
        }));
        cx.notify();
    }

    /// Opens a recording and clips its last `secs`.
    pub fn open_and_clip(&mut self, p: String, secs: f64, window: &mut Window, cx: &mut Context<Self>) {
        self.open_file(p, window, cx);
        self.clip_after_load = Some(secs);
        // It may have loaded while the mouse was on it.
        self.clip_if_asked();
    }

    fn clip_if_asked(&mut self) {
        if self.file_loaded && self.duration > 0.0 {
            if let Some(secs) = self.clip_after_load.take() {
                self.set_clip_mode(true);
                self.clip_last(secs);
                // That's how it opened: there's nothing to go back to.
                self.history.clear();
            }
        }
    }

    /// The timeline's pictures of the file that was open are given back at the next draw.
    fn release_thumbs(&mut self) {
        let old = std::mem::take(&mut self.thumbs);
        self.stale_stills.extend(old.into_iter().map(|t| t.path));
    }

    /// Back to the start screen.
    pub fn close_file(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.remember_position() {
            self.save_soon(cx);
        }
        (self.load_task, self.keys_task) = (None, None);
        self.thumbs_pending = false;
        self.waves.clear();
        self.release_thumbs();
        self.clip_after_load = None;
        (self.need, self.need_task) = (None, None);
        self.path = None;
        self.clip_on = false;
        self.sheet_open = false;
        self.segs.clear();
        self.history.clear();
        self.file_loaded = false;
        // It's on screen until the start screen covers it.
        self.mpv_set("pause", json!(true));
        self.stopping = true;
        window.set_window_title(crate::channel::NAME);
        self.load_recents(cx);
        cx.notify();
    }

    /// The start screen lists the folder the last recording came from, until a folder is chosen:
    /// a chosen one stays, whatever is opened or dropped.
    fn remember_folder(&mut self, file: &str, cx: &mut Context<Self>) {
        let Some(dir) = Path::new(file).parent() else { return };
        if !self.settings.recordings_dir.is_empty() && Path::new(&self.settings.recordings_dir).is_dir() {
            return;
        }
        // Looking at a finished clip doesn't move the list there, and neither does a video in a
        // game's folder right below it.
        let cur = self.settings.recordings_folder();
        if dir == Path::new(&self.settings.output_dir) || dir == cur || dir.parent() == Some(&cur) {
            return;
        }
        self.settings.recordings_dir = dir.to_string_lossy().into_owned();
        self.save_soon(cx);
    }

    pub fn load_recents(&mut self, cx: &mut Context<Self>) {
        const COUNT: usize = 25;
        /// Posters made at once: each is an ffprobe and an ffmpeg that mostly wait on the disk.
        const AT_ONCE: usize = 4;
        let dir = self.settings.recordings_folder();
        let out = std::path::PathBuf::from(&self.settings.output_dir);
        // Back from a video: if no folder changed and every card has its picture, the list stands.
        let seen = self.recents_seen.clone().filter(|(d, _)| *d == dir);
        let complete = !self.recents.is_empty() && self.recents.iter().all(|r| r.poster.is_some() && r.duration > 0.0);
        self.recents_loading = self.recents.is_empty();
        self.recents_task = Some(cx.spawn(async move |this, cx| {
            let (list, stamps) = cx
                .background_executor()
                .spawn(async move {
                    let stamps = media::folder_stamps(&dir);
                    if complete && seen.is_some_and(|(_, s)| s == stamps) {
                        return (None, stamps);
                    }
                    (Some(media::recent(&dir, &out, COUNT)), stamps)
                })
                .await;
            let dir = this.update(cx, |this, _| this.settings.recordings_folder()).unwrap_or_default();
            let Some(list) = list else {
                let _ = this.update(cx, |this, cx| {
                    this.recents_seen = Some((dir, stamps));
                    this.recents_loading = false;
                    crate::perf::perf!("recents listed {} (unchanged)", this.recents.len());
                    crate::perf::perf!("posters done");
                    cx.notify();
                });
                return;
            };
            let todo: Vec<Recording> = list.clone();
            let _ = this.update(cx, |this, cx| {
                // Keep the pictures that are already there, so the list doesn't flicker.
                let next: Vec<Recording> = list
                    .into_iter()
                    .map(|r| this.recents.iter().find(|o| o.path == r.path && o.modified == r.modified).cloned().unwrap_or(r))
                    .collect();
                // Those no longer listed are drawn no more.
                for gone in this.recents.iter().filter(|o| !next.iter().any(|r| r.path == o.path && r.poster == o.poster)) {
                    this.stale_stills.extend(gone.poster.iter().chain(&gone.card).cloned());
                }
                this.recents = next;
                this.recents_seen = Some((dir, stamps));
                this.recents_loading = false;
                crate::perf::perf!("recents listed {}", this.recents.len());
                cx.notify();
            });
            // The first ones show first; a few at a time, as each mostly waits for the disk.
            let (tx, rx) = smol::channel::unbounded();
            let cache = backend::settings::cache_dir();
            let work = backend::run(async move {
                let gate = Arc::new(tokio::sync::Semaphore::new(AT_ONCE));
                let mut all = tokio::task::JoinSet::new();
                for r in todo {
                    let (gate, tx, cache) = (gate.clone(), tx.clone(), cache.clone());
                    all.spawn(async move {
                        let Ok(_turn) = gate.acquire_owned().await else { return };
                        let _ = tx.send(media::poster(&cache, r).await).await;
                    });
                }
                while all.join_next().await.is_some() {}
                media::prune_posters(&cache).await;
            });
            let show = async {
                while let Ok(done) = rx.recv().await {
                    let alive = this.update(cx, |this, cx| {
                        if let Some(r) = this.recents.iter_mut().find(|r| r.path == done.path) {
                            *r = done;
                            cx.notify();
                        }
                    });
                    if alive.is_err() {
                        break;
                    }
                }
            };
            futures::join!(work, show);
            crate::perf::perf!("posters done");
        }));
    }

    /// The video is taking its time to open.
    pub fn is_slow(&self) -> bool {
        let t = self.opened_at.elapsed();
        self.path.is_some() && !self.shown && !self.unreadable && t >= SLOW && t < Duration::from_secs(30)
    }

    /// Moves between the start screen and the player. Runs at the top of `render`.
    pub fn sync_home(&mut self) {
        if self.held {
            self.held = !self.shown && self.opened_at.elapsed() < HOLD;
            self.glides.borrow_mut().keep_going();
        }
        self.home_e = self.home_tw.follow(self.path.is_none() || self.held);
        if self.home_tw.animating() {
            self.glides.borrow_mut().keep_going();
        } else if std::mem::take(&mut self.stopping) {
            self.info = None;
            self.mpv_cmd(vec![json!("stop")]);
        }
    }

    /// Keeps the current audio choice for the next recording with the same tracks.
    fn remember_audio(&mut self) {
        let Some(i) = &self.info else { return };
        let a = &self.settings.adv;
        // Silence is a choice for one clip. Carried over, every later export would be silent.
        if a.tracks.is_empty() {
            return;
        }
        let pick = AudioPick { tracks: a.tracks.clone(), mix: a.mix, vols: a.vols.clone() };
        self.settings.audio_picks.insert(audio_layout(&i.audio), pick);
    }

    pub fn set_mix(&mut self, mix: bool) {
        self.settings.adv.mix = mix;
        self.remember_audio();
    }

    /// Once the new video's size is known, reshape the window to it so there are no black bars.
    pub fn fit_window(&mut self, window: &Window, cx: &mut Context<Self>) {
        let (w, h) = self.video_dsize;
        if !self.fit_pending || self.clip_on || w <= 0.0 || h <= 0.0 {
            return;
        }
        // A maximized or fullscreen window keeps its shape; the fit waits until it is restored
        // (render calls this again).
        if window.is_fullscreen() || window.is_maximized() {
            return;
        }
        self.fit_pending = false;
        let hwnd = self.hwnd;
        let s = window.scale_factor();
        let min = ((MIN_WINDOW.0 * s).ceil() as i32, (MIN_WINDOW.1 * s).ceil() as i32);
        let Some((before, after)) = util::fit_to_aspect(hwnd, w / h, min) else { return };
        // A window that has only just opened takes the shape at once, or it would seem to wobble.
        if self.started.elapsed() < Duration::from_millis(700) {
            return move_window(hwnd, after, cx);
        }
        let mut glide = Glide::new(0.0, 240);
        glide.follow(1.0);
        self.shaping = Some((Room { before, after, at: before }, glide));
        cx.notify();
    }

    fn sync_shape(&mut self, cx: &mut Context<Self>) {
        let Some((room, glide)) = &mut self.shaping else { return };
        let to = room.at(glide.follow(1.0));
        if to != room.at {
            room.at = to;
            move_window(self.hwnd, to, cx);
        }
        if glide.animating() {
            self.glides.borrow_mut().keep_going();
        } else {
            self.shaping = None;
            cx.notify();
        }
    }

    /// Keeps where the video is, for the next time it opens. Whether that changed the settings.
    fn remember_position(&mut self) -> bool {
        self.catch_up();
        if !self.settings.resume {
            // Drop positions saved while resume was on, so they can't resurface later.
            let had = !self.settings.positions.is_empty();
            self.settings.positions.clear();
            return had;
        }
        let Some(p) = self.path.clone() else { return false };
        if self.time > 5.0 && self.time < self.duration - 5.0 {
            self.settings.positions.insert(p, (self.time * 10.0).round() / 10.0);
        } else {
            self.settings.positions.remove(&p);
        }
        while self.settings.positions.len() > 300 {
            // Any but the one just saved.
            let Some(k) = self.settings.positions.keys().find(|k| Some(*k) != self.path.as_ref()).cloned() else { break };
            self.settings.positions.remove(&k);
        }
        true
    }

    pub fn on_quit(&mut self) {
        self.remember_position();
        self.settings.save();
        JOBS.shutdown();
    }

    pub fn seek(&mut self, t: f64, exact: bool) {
        let t = t.clamp(0.0, if self.duration > 0.0 { self.duration } else { t.max(0.0) });
        self.time = t;
        self.tl_free = false;
        self.mpv_cmd(vec![json!("seek"), json!(t), json!(if exact { "absolute+exact" } else { "absolute+keyframes" })]);
    }

    pub fn toggle_pause(&mut self) {
        if self.path.is_none() {
            return;
        }
        self.flash = Some((if self.paused { "play" } else { "pause" }, Instant::now()));
        self.mpv_cmd(vec![json!("cycle"), json!("pause")]);
    }

    pub fn frame_step(&mut self, fwd: bool) {
        self.mpv_cmd(vec![json!(if fwd { "frame-step" } else { "frame-back-step" })]);
    }

    pub fn set_volume(&mut self, v: f64, cx: &mut Context<Self>) {
        self.volume = v.clamp(0.0, 150.0).round();
        self.settings.volume = self.volume;
        self.mpv_set("volume", json!(self.volume));
        self.changed(cx);
    }

    /// From the keyboard or the mouse wheel, which can also go above 100%.
    pub fn nudge_volume(&mut self, by: f64, cx: &mut Context<Self>) {
        self.set_volume(self.volume + by, cx);
        // Louder means wanting to hear it.
        if self.muted && by > 0.0 {
            self.mpv_set("mute", json!(false));
            return self.osd(format!("Sound on · {}%", self.volume));
        }
        self.osd(format!("{} {}%", if self.muted { "Muted · volume" } else { "Volume" }, self.volume));
    }

    pub fn toggle_fullscreen(&mut self, window: &mut Window) {
        window.toggle_fullscreen();
    }

    /// Clip mode slides in once it's known how much room it needs.
    pub fn clip_ready(&self) -> bool {
        self.clip_on && self.shaping.is_none() && (self.info.is_some() || self.unreadable)
    }

    /// Decides what fits in the dock: waveforms only while they leave the video enough room.
    pub fn layout_dock(&mut self, window: &Window) {
        let n = self.audio_track_count().min(6);
        let full = DOCK_H + if n > 0 { LANES_GAP + n as f32 * LANE_H } else { 0.0 };
        let h = un(window.viewport_size().height);
        let fits = h - TITLEBAR_H - full - 2.0 * GAP >= 240.0;
        (self.lanes, self.dock_h) = if fits { (n, full) } else { (0, DOCK_H) };
    }

    /// Makes the window taller for clip mode and puts it back afterwards, so the video keeps its
    /// size. It grows together with the dock sliding in.
    pub fn sync_room(&mut self, window: &Window, cx: &mut Context<Self>) {
        self.sync_shape(cx);
        let on = self.clip_ready();
        let free = !window.is_fullscreen() && !window.is_maximized();
        if on != self.made_room {
            self.made_room = on;
            if on {
                if self.room.is_none() && free {
                    let lanes = self.audio_track_count().min(6) as f32 * LANE_H + LANES_GAP;
                    // In a wide window the video already had bars below the title, so this is enough.
                    let by = ((DOCK_H + lanes + GAP) * SCALE * window.scale_factor()) as i32;
                    self.room = util::taller(self.hwnd, by).map(|(before, after)| Room { before, after, at: before });
                }
            } else if self.clip_e > 0.99 {
                // Resized since: it stays like that. Moved: it shrinks where it is now.
                self.room = self.room.take().zip(util::window_rect(self.hwnd)).filter(|(r, now)| free && (now.2, now.3) == (r.at.2, r.at.3)).map(|(r, now)| {
                    let (x, y) = (now.0 - r.at.0, now.1 - r.at.1);
                    let moved = |w: util::WinRect| (w.0 + x, w.1 + y, w.2, w.3);
                    Room { before: moved(r.before), after: moved(r.after), at: now }
                });
            }
        }
        let mut window_to = None;
        if let Some(r) = &mut self.room {
            let to = r.at(self.clip_e);
            if to != r.at {
                r.at = to;
                window_to = Some(to);
            }
        }
        if !on && self.clip_e <= 0.0 {
            self.room = None;
        }
        let (x, top, bottom) = self.video_inset();
        let p = |v: f32| (v * SCALE * window.scale_factor()).round() as i32;
        let now = (p(x), p(top), p(bottom));
        // The video's window moves a frame or two before the interface is drawn around it. When the
        // window keeps its size, the desktop would show in between, so the video shrinks after it.
        let [a, b] = self.insets;
        self.insets = [b, now];
        let inset = if self.room.is_some() { now } else { (now.0.min(a.0).min(b.0), now.1.min(a.1).min(b.1), now.2.min(a.2).min(b.2)) };
        if inset != now {
            self.glides.borrow_mut().keep_going();
        }
        if inset != self.last_inset || window_to.is_some() {
            self.last_inset = inset;
            let hwnd = self.hwnd;
            cx.spawn(async move |_, _| util::place_video(hwnd, inset, window_to)).detach();
        }
    }

    /// Where the video goes: the whole window, or a frame above the dock while clipping.
    /// (left and right, top, bottom) distances from the window's edges.
    pub fn video_inset(&self) -> (f32, f32, f32) {
        let e = self.clip_e;
        (GAP * e, TITLEBAR_H * e, (self.dock_h + GAP + 14.0) * e)
    }

    /// While clipping, show the video in the shape the clip will have.
    pub fn sync_crop(&mut self) {
        if !self.file_loaded {
            return;
        }
        let shaped = self.info.as_ref().filter(|_| self.clip_on && !matches!(self.mode, Mode::Lossless | Mode::Audio));
        // A layout plays as it will come out: mpv runs the export's own filters on the video.
        let layout = shaped.filter(|i| !i.rotated).and_then(|i| self.settings.adv.layout.as_ref().map(|l| (l, i.width, i.height)));
        // Only worked out again when the layout changed.
        let graph = match layout {
            Some((l, w, h)) if self.filtered_for.as_ref().is_some_and(|(f, fw, fh)| f == l && *fw == w && *fh == h) => None,
            Some((l, w, h)) => {
                self.filtered_for = Some((l.clone(), w, h));
                Some(l.graph(w, h).0)
            }
            None if self.filtered_for.is_none() && self.filtered.is_empty() => None,
            None => {
                self.filtered_for = None;
                Some(String::new())
            }
        };
        if let Some(graph) = graph.filter(|g| *g != self.filtered) {
            let hw = self.filtered.is_empty() != graph.is_empty();
            self.filtered = graph;
            if hw {
                self.mpv_set("hwdec", json!(self.hwdec_now()));
            }
            self.mpv_set("vf", if self.filtered.is_empty() { json!([]) } else { json!([{ "name": "lavfi", "params": { "graph": self.filtered } }]) });
        }
        let rect = shaped.filter(|_| self.filtered.is_empty()).and_then(|i| {
            let (w, h) = if i.rotated { (i.height, i.width) } else { (i.width, i.height) };
            let (x, y, w, h) = match &self.settings.adv.layout {
                Some(l) => {
                    let r = l.main.from;
                    let (fw, fh) = (w as f64, h as f64);
                    ((r.x * fw) as u32, (r.y * fh) as u32, ((r.w * fw) as u32).max(2), ((r.h * fh) as u32).max(2))
                }
                None => export::crop_rect(&self.settings.adv.crop, w, h)?,
            };
            // mpv crops before it turns the picture.
            Some(if i.rotated { (y, x, h, w) } else { (x, y, w, h) })
        });
        if rect != self.cropped_rect {
            self.cropped_rect = rect;
            let want = rect.map(|(x, y, w, h)| format!("{w}x{h}+{x}+{y}")).unwrap_or_default();
            if want != self.cropped {
                self.mpv_set("video-crop", json!(want));
                self.cropped = want;
            }
        }
    }

    /// The thumbnail for `t`, if it has been made yet.
    pub fn thumb_at(&self, t: f64) -> Option<&Thumb> {
        let last = self.thumbs.last()?.t;
        if self.thumbs_pending && t > last {
            return None;
        }
        crate::fmt::nearest(&self.thumbs, t)
    }

    /// Keyframes only matter for lossless cuts. Finding them reads the whole file, gigabytes for a
    /// long recording, so that waits until it's needed.
    pub fn sync_keyframes(&mut self, cx: &mut Context<Self>) {
        if self.keys_task.is_some() || !self.clip_on || self.mode != Mode::Lossless {
            return;
        }
        let (Some(path), Some(start)) = (self.path.clone(), self.info.as_ref().map(|i| i.start)) else { return };
        self.keys_task = Some(cx.spawn(async move |this, cx| {
            if let Ok(k) = backend::run(async move { media::keyframes_once(&backend::settings::cache_dir(), &path).await }).await {
                let _ = this.update(cx, |this, cx| {
                    crate::perf::perf!("keyframes ready {}ms", this.opened_at.elapsed().as_millis());
                    this.keyframes = k.into_iter().map(|t| t - start).collect();
                    cx.notify();
                });
            }
        }));
    }

    /// Play the picked tracks, mixed the way an export would.
    pub fn sync_audio(&mut self, cx: &mut Context<Self>) {
        // Before the file is loaded mpv would reject tracks it doesn't know yet.
        if !self.file_loaded {
            return;
        }
        // What it depends on: comparing that is cheaper than writing the graph out every frame.
        let a = &self.settings.adv;
        let key = self.info.as_ref().map(|i| (a.tracks.clone(), a.mix, a.vols.clone(), a.acodec.clone(), i.audio.len()));
        if key.is_some() && key == self.listen_for {
            return;
        }
        // Another mix starts mpv's sound again and seeks: not for every decibel a slider passes.
        const EVERY: Duration = Duration::from_millis(250);
        if matches!(self.drag, Some(Drag::TrackVolume(_))) {
            if let Some(wait) = self.mixed_at.and_then(|t| EVERY.checked_sub(t.elapsed())) {
                self.mix_task = Some(cx.spawn(async move |this, cx| {
                    cx.background_executor().timer(wait).await;
                    let _ = this.update(cx, |_, cx| cx.notify());
                }));
                return;
            }
        }
        self.mixed_at = Some(Instant::now());
        self.mix_task = None;
        self.listen_for = key;
        let want = match &self.info {
            Some(i) => export::listen(&self.settings.adv, &i.audio),
            None => Listen::Auto,
        };
        if want != self.listening {
            let graph = matches!(want, Listen::Graph(_));
            self.listen_to(want);
            // Starting a graph makes mpv skip to the next keyframe: go back to where we were.
            // Switching single tracks resyncs by itself, and a seek on top of that would skip.
            if graph {
                self.seek(self.time, true);
            }
        }
    }

    fn listen_to(&mut self, want: Listen) {
        if want == self.listening {
            return;
        }
        // Tracks used by a graph can't be selected, so always drop the graph first.
        if matches!(self.listening, Listen::Graph(_)) {
            self.mpv_set("lavfi-complex", json!(""));
            // mpv drops the track when the graph goes, but `aid` keeps its old value: asking for
            // that same track again would change nothing and leave it silent.
            self.mpv_set("aid", json!("no"));
        }
        match &want {
            Listen::Auto => self.mpv_set("aid", json!("auto")),
            Listen::Off => self.mpv_set("aid", json!("no")),
            Listen::Track(id) => self.mpv_set("aid", json!(id)),
            Listen::Graph(g) => self.mpv_set("lavfi-complex", json!(g)),
        }
        self.listening = want;
    }

    // ---------------------------------------------------------------- mouse on the video

    pub fn video_down(&mut self, pos: Point<Pixels>, clicks: usize, window: &mut Window, cx: &mut Context<Self>) {
        if std::mem::take(&mut self.win_drag) {
            return;
        }
        // Title-bar clicks (min/max/close, drag strip) reach us too, as GPUI forwards non-client
        // presses as ordinary mouse-downs. They must not count as "click the video to pause".
        if un(pos.y) < TITLEBAR_H && !window.is_fullscreen() {
            return;
        }
        self.close_menu();
        if clicks >= 2 {
            self.pending_click = None;
            self.press = None;
            self.toggle_fullscreen(window);
        } else {
            self.press = Some(pos);
        }
        cx.notify();
    }

    pub fn video_move(&mut self, pos: Point<Pixels>, left_down: bool, window: &Window) {
        // A press that ended inside a native move loop never sends us its mouse-up: drop it.
        if !left_down {
            self.press = None;
            self.win_drag = false;
            return;
        }
        if let Some(p) = self.press {
            let d = (f32::from(pos.x) - f32::from(p.x)).abs() + (f32::from(pos.y) - f32::from(p.y)).abs();
            if d > 5.0 {
                self.press = None;
                if !window.is_fullscreen() {
                    self.win_drag = true;
                    util::begin_window_drag(self.hwnd);
                }
            }
        }
    }

    pub fn video_up(&mut self, cx: &mut Context<Self>) {
        if self.press.take().is_none() || self.path.is_none() {
            return;
        }
        self.pending_click = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(Duration::from_millis(220)).await;
            let _ = this.update(cx, |this, cx| {
                this.toggle_pause();
                cx.notify();
            });
        }));
    }

    // ---------------------------------------------------------------- clip

    fn ensure_seg(&mut self) {
        if !self.segs.is_empty() {
            return;
        }
        // Start at the playhead; near the end, take the last seconds ("clip what just happened").
        let (d, len) = (self.duration, self.settings.clip_secs);
        let a = if self.time + len > d { (d - len).max(0.0) } else { self.time };
        self.segs = vec![Seg { a, b: (a + len).min(d) }];
        self.act = 0;
    }

    /// How fast the clip plays (and the video while clipping it).
    pub fn speed(&self) -> f64 {
        if self.mode == Mode::Lossless { 1.0 } else { export::clean_speed(self.settings.adv.speed) }
    }

    pub fn set_speed(&mut self, v: f64) {
        let v = export::clean_speed(v);
        // An original-quality export copies the video as it is, at its own speed.
        if self.mode == Mode::Lossless && self.clip_on && (v - 1.0).abs() > 1e-3 {
            return self.osd("Original quality keeps the recording's speed");
        }
        self.settings.adv.speed = v;
        self.mpv_set("speed", json!(v));
        self.osd(if (v - 1.0).abs() < 1e-3 { "Normal speed".to_string() } else { format!("Speed {}", fmt_speed(v)) });
    }

    /// One step faster (1) or slower (-1).
    pub fn nudge_speed(&mut self, by: i32) {
        let now = export::clean_speed(self.settings.adv.speed);
        let at = SPEEDS.iter().position(|s| *s >= now - 1e-3).unwrap_or(SPEEDS.len() - 1);
        let next = (at as i32 + by).clamp(0, SPEEDS.len() as i32 - 1) as usize;
        self.set_speed(SPEEDS[next]);
    }

    pub fn set_clip_mode(&mut self, on: bool) {
        if self.path.is_none() {
            return;
        }
        // Without a duration (still loading) the first segment would be empty.
        if on && (self.unplayable || self.duration <= 0.0) {
            return self.osd(if self.unplayable { "This video can't be clipped" } else { "Still opening the video" });
        }
        if on {
            self.ensure_seg();
        } else {
            self.sheet_open = false;
        }
        self.clip_on = on;
    }

    /// Opens or closes the options. The details are in the same place, so only one of them shows.
    pub fn open_sheet(&mut self, on: bool) {
        self.sheet_open = on;
        if on {
            self.details.close();
        }
    }

    /// Puts the playhead on the active part's start, or its end.
    pub fn go_to_part(&mut self, end: bool) {
        let Some(g) = self.segs.get(self.act).copied() else { return };
        // A frame before the end, so the part's last picture shows instead of the next one.
        let fps = self.info.as_ref().map_or(60.0, |i| i.fps).max(1.0);
        let t = if end { (g.b - 1.0 / fps).max(g.a) } else { g.a };
        let (v0, span) = self.tl_target();
        if t < v0 || t > v0 + span {
            self.set_tl_view(t - span / 2.0, span);
        }
        self.seek(t, true);
    }

    /// Plays the active part over and over, or stops doing so.
    pub fn toggle_loop(&mut self) {
        self.loop_part = !self.loop_part;
        if self.loop_part {
            if let Some(g) = self.segs.get(self.act).copied() {
                if self.time < g.a || self.time >= g.b - 0.05 {
                    self.seek(g.a, true);
                }
            }
            self.osd("Looping this part");
        } else {
            self.osd("Loop off");
        }
    }

    /// Starts moving the zoomed timeline from its overview bar: the visible part follows the mouse,
    /// and a press beside it first centres it there.
    pub fn begin_pan(&mut self, x: Pixels, cx: &mut Context<Self>) {
        let t = self.frac("tl-nav", x) * self.duration.max(0.001);
        let (v0, span) = self.tl_target();
        let grab = if (v0..=v0 + span).contains(&t) { t - v0 } else { span / 2.0 };
        self.begin_drag(Drag::Pan { grab }, x, cx);
    }

    /// Gives mpv the A-B loop that goes with the active part, when it changed.
    pub fn sync_loop(&mut self) {
        let want = self.segs.get(self.act).filter(|_| self.loop_part && self.clip_on && self.primed.is_none() && self.path.is_some()).map(|g| (g.a, g.b));
        if want == self.looped {
            return;
        }
        self.looped = want;
        let (a, b) = match want {
            Some((a, b)) => (json!(a), json!(b)),
            None => (json!("no"), json!("no")),
        };
        self.mpv_set("ab-loop-a", a);
        self.mpv_set("ab-loop-b", b);
    }

    pub fn set_in(&mut self) {
        self.mark(false);
    }

    pub fn set_out(&mut self) {
        self.mark(true);
    }

    /// Sets the start or the end of a part at the playhead.
    fn mark(&mut self, end: bool) {
        if !self.clip_on {
            return;
        }
        self.ensure_seg();
        let before = self.cut();
        let Some(i) = parts::mark(&mut self.segs, self.act, end, self.time, self.duration) else {
            return self.osd("No room for the part here");
        };
        self.act = i;
        self.sort_parts();
        self.keep_cut(before);
        let g = self.segs[self.act];
        let what = if self.segs.len() > 1 { format!("Part {}", self.act + 1) } else { "Clip".into() };
        self.osd(format!("{what} {} at {}", if end { "ends" } else { "starts" }, crate::fmt::long(if end { g.b } else { g.a })));
    }

    /// The parts as they are, for `keep_cut` after a change.
    fn cut(&self) -> parts::Cut {
        (self.segs.clone(), self.act)
    }

    /// Makes Ctrl+Z go back to `before`, if anything changed since.
    fn keep_cut(&mut self, before: parts::Cut) {
        if before.0 != self.segs && !before.0.is_empty() {
            self.history.keep(before);
        }
    }

    /// Takes back the last change to the parts, or with `redo` makes it again.
    fn undo_parts(&mut self, redo: bool) {
        if self.drag.is_some() {
            return;
        }
        let Some((segs, act)) = self.history.step(redo, self.cut()) else {
            return self.osd(if redo { "Nothing to redo" } else { "Nothing to undo" });
        };
        self.act = act.min(segs.len().saturating_sub(1));
        self.segs = segs;
        self.osd(if redo { "Redo" } else { "Undo" });
    }

    /// Parts are numbered and joined in the order they play.
    fn sort_parts(&mut self) {
        if let Some(g) = self.segs.get(self.act).copied() {
            self.segs.sort_by(|x, y| x.a.total_cmp(&y.a));
            self.act = self.segs.iter().position(|s| *s == g).unwrap_or(0);
        }
    }

    pub fn new_segment(&mut self) {
        let Some(g) = parts::free_spot(&self.segs, self.time, self.duration) else {
            return self.osd("No room for another part here");
        };
        let before = self.cut();
        self.segs.push(g);
        self.act = self.segs.len() - 1;
        self.sort_parts();
        self.keep_cut(before);
        self.osd("Added a part");
        self.show_segment();
    }

    pub fn delete_segment(&mut self, i: usize) {
        if self.segs.len() < 2 {
            return self.osd("A clip has at least one part");
        }
        if i < self.segs.len() {
            let before = self.cut();
            self.segs.remove(i);
            self.act = self.act.min(self.segs.len() - 1);
            self.keep_cut(before);
            self.osd("Removed the part. Ctrl+Z brings it back");
        }
    }

    /// Makes the active segment the last `secs` of the recording: the usual spot for a highlight
    /// in an instant replay.
    pub fn clip_last(&mut self, secs: f64) {
        self.ensure_seg();
        let before = self.cut();
        let d = self.duration;
        let g = Seg { a: (d - secs).max(0.0), b: d };
        // Parts it would run into are dropped, so nothing plays twice.
        let mut i = 0;
        let act = self.act;
        self.segs.retain(|s| {
            i += 1;
            i - 1 != act && s.b <= g.a
        });
        self.segs.push(g);
        self.act = self.segs.len() - 1;
        match before.0.len() - self.segs.len() {
            0 => {}
            1 => self.osd("Replaced another part too. Ctrl+Z brings it back"),
            n => self.osd(format!("Replaced {n} other parts too. Ctrl+Z brings them back")),
        }
        self.keep_cut(before);
        self.show_segment();
    }

    /// Scrolls the timeline to the active segment if it's out of view, and plays from its start.
    pub fn show_segment(&mut self) {
        let Some(g) = self.segs.get(self.act).copied() else { return };
        let (v0, span) = self.tl_target();
        if g.b < v0 || g.a > v0 + span {
            self.set_tl_view((g.a + g.b - span) / 2.0, span);
        }
        self.seek(g.a, true);
    }

    // ---------------------------------------------------------------- timeline view

    /// The visible part of the timeline as it's drawn: (start, length) in seconds.
    pub fn tl_view(&self) -> (f64, f64) {
        let (a, span) = (&self.tl_glide.0, &self.tl_glide.1);
        if !a.animating() && !span.animating() {
            return self.tl_target();
        }
        let d = self.duration.max(0.001);
        let span = (span.value() as f64).clamp(0.001, d);
        ((a.value() as f64).clamp(0.0, d - span), span)
    }

    /// The part it's gliding to.
    fn tl_target(&self) -> (f64, f64) {
        let d = self.duration.max(0.001);
        if self.tl_view.1 <= 0.0 || self.tl_view.1 >= d { (0.0, d) } else { self.tl_view }
    }

    pub fn sync_timeline(&mut self) {
        let (a, span) = self.tl_target();
        let g = &mut self.tl_glide;
        if self.clip_e < 0.01 || self.drag.is_some() {
            g.0.jump(a as f32);
            g.1.jump(span as f32);
        }
        g.0.follow(a as f32);
        g.1.follow(span as f32);
        if g.0.animating() || g.1.animating() {
            self.glides.borrow_mut().keep_going();
        }
    }

    pub fn tl_zoomed(&self) -> bool {
        self.tl_target().1 < self.duration - 0.001
    }

    fn set_tl_view(&mut self, start: f64, span: f64) {
        let d = self.duration.max(0.001);
        let span = span.clamp(4.0_f64.min(d), d);
        self.tl_view = (start.clamp(0.0, d - span), span);
    }

    /// Zooms by `factor`, keeping the moment under the mouse in place (`None`: the playhead).
    pub fn zoom_timeline(&mut self, factor: f64, at: Option<Pixels>) {
        let (v0, span) = self.tl_target();
        let t = at.map_or(self.time.clamp(v0, v0 + span), |x| v0 + self.frac("timeline", x) * span);
        let new = span * factor;
        self.set_tl_view(t - (t - v0) / span * new, new);
        self.tl_free |= at.is_some();
    }

    /// The zoom as a share of what's possible: 0 shows everything, 1 the closest view.
    pub fn zoom(&self) -> f64 {
        let max = (self.duration / 4.0).ln();
        if max <= 0.0 { 0.0 } else { ((self.duration / self.tl_target().1).ln() / max).clamp(0.0, 1.0) }
    }

    fn set_zoom(&mut self, share: f64) {
        let max = (self.duration / 4.0).ln().max(0.0);
        let span = self.duration / (share * max).exp();
        // Around the playhead, kept in the middle where possible.
        self.set_tl_view(self.time - span / 2.0, span);
        self.tl_free = false;
    }

    pub fn pan_timeline(&mut self, share: f64) {
        let (v0, span) = self.tl_target();
        self.set_tl_view(v0 + span * share, span);
        self.tl_free = true;
    }

    pub fn fit_timeline(&mut self) {
        self.tl_view = (0.0, 0.0);
        self.tl_free = false;
    }

    fn tl_time(&self, x: Pixels) -> f64 {
        let (v0, span) = self.tl_view();
        v0 + self.frac("timeline", x) * span
    }

    /// Turns the page when playback runs out of the visible part. Not while the user is moving
    /// the view, nor after they moved it elsewhere: that would yank it back on every frame.
    fn follow_playhead(&mut self) {
        let (v0, span) = self.tl_target();
        let in_view = (v0..=v0 + span).contains(&self.time);
        if self.tl_free || matches!(self.drag, Some(Drag::Pan { .. } | Drag::Zoom)) {
            self.tl_free &= !in_view;
            return;
        }
        if !self.paused && self.tl_zoomed() && !in_view {
            self.set_tl_view(self.time - span * 0.05, span);
        }
    }

    /// How long the clip plays, at its speed.
    pub fn total_duration(&self) -> f64 {
        self.segs.iter().map(|g| (g.b - g.a).max(0.0)).sum::<f64>() / self.speed()
    }

    pub fn audio_track_count(&self) -> usize {
        self.info.as_ref().map(|i| i.audio.len()).unwrap_or(0)
    }

    pub fn toggle_track(&mut self, i: usize) {
        let n = self.audio_track_count();
        self.settings.adv.toggle_track(i, n);
        // A full mix already has the other tracks in it. Mixing them would play those twice, so
        // picking one kind lets go of the other.
        if let Some(info) = &self.info {
            let a = &mut self.settings.adv;
            let full = |t: &usize| info.audio.get(*t).is_some_and(export::is_full_mix);
            if a.mix && a.tracks.contains(&i) {
                a.tracks.retain(|t| *t >= n || full(t) == full(&i));
            }
        }
        self.remember_audio();
    }

    /// Switch the advanced options to a preset.
    pub fn apply_adv(&mut self, adv: Adv) {
        // The audio choice belongs to the recording, and the audio-only format to its own picker,
        // not the preset.
        let cur = &self.settings.adv;
        self.settings.adv = Adv { tracks: cur.tracks.clone(), mix: cur.mix, vols: cur.vols.clone(), audio_format: cur.audio_format.clone(), ..adv };
        self.extra_stale = true;
    }

    /// Text can only be set with a window at hand, so this runs from `render`.
    pub fn sync_extra_input(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if std::mem::take(&mut self.extra_stale) {
            let v = self.settings.adv.extra.clone();
            self.extra_input.update(cx, |s, cx| s.set_value(v, window, cx));
        }
    }

    pub fn audio_kbps(&self) -> u32 {
        self.settings.adv.audio_kbps(self.audio_track_count())
    }

    /// Bitrate of an audio-only export, which is always a single stream.
    pub fn audio_only_kbps(&self) -> u32 {
        let a = &self.settings.adv;
        let channels = match a.channels.as_str() {
            "1" => 1,
            "2" => 2,
            _ => self.info.as_ref().and_then(|i| i.audio.first()).map_or(2, |t| t.channels.max(1)),
        };
        let pcm = a.sample_rate * channels * 16 / 1000;
        match a.audio_format.as_str() {
            "wav" => pcm,
            // Game audio compresses to about 60%.
            "flac" => pcm * 6 / 10,
            _ => a.abitrate,
        }
    }

    /// Length of the longest file this export makes.
    pub fn file_duration(&self) -> f64 {
        if self.merge || self.segs.len() < 2 {
            self.total_duration()
        } else {
            self.segs.iter().map(|g| g.b - g.a).fold(0.1, f64::max) / self.speed()
        }
    }

    fn source(&self) -> Source {
        match &self.info {
            Some(i) => Source { width: i.width, height: i.height, fps: i.fps },
            None => Source { width: 1920, height: 1080, fps: 60.0 },
        }
    }

    pub fn plan(&self) -> Plan {
        let mut p = planner::plan(self.file_duration(), self.mb, self.codec, self.source(), self.audio_kbps(), self.wish);
        if let Some(need) = self.measured() {
            (p.height, p.fps) = planner::fit(need, p.video_kbps as f64, self.codec, self.source(), self.wish);
        }
        p
    }

    /// The quality to expect in Fit to size, and the clip length in seconds that would look good.
    pub fn forecast(&self) -> Option<(Look, f64)> {
        let (look, f) = planner::forecast(self.measured()?, self.plan().video_kbps as f64, self.codec);
        Some((look, f * self.file_duration()))
    }

    fn footage(&self) -> Option<Footage> {
        Some(Footage {
            path: self.path.clone()?,
            segs: self.segs.iter().map(|g| [g.a, g.b]).collect(),
            crop: self.settings.adv.crop.clone(),
        })
    }

    /// Whether `f` is the footage in the parts now. Compared in place: this runs several times
    /// every frame, and a copy of the footage would be made each time.
    fn is_footage(&self, f: &Footage) -> bool {
        self.path.as_deref() == Some(f.path.as_str())
            && f.crop == self.settings.adv.crop
            && f.segs.len() == self.segs.len()
            && f.segs.iter().zip(&self.segs).all(|(k, g)| k[0] == g.a && k[1] == g.b)
    }

    fn measured(&self) -> Option<Need> {
        let (f, need) = self.need.as_ref()?;
        self.is_footage(f).then_some(*need)?
    }

    /// The footage in the parts hasn't been looked at yet.
    pub fn unmeasured(&self) -> bool {
        self.path.is_some() && !self.need.as_ref().is_some_and(|(f, _)| self.is_footage(f))
    }

    /// While clipping, measures the selected footage so the dock can show the real resolution and
    /// quality. Waits until the selection has settled.
    pub fn sync_need(&mut self, cx: &mut Context<Self>) {
        if !self.clip_on || self.mode != Mode::Size {
            // Nobody sees the answer: stop asking.
            self.need_task = None;
            return;
        }
        if self.info.is_none() || self.drag.is_some() {
            return;
        }
        if self.path.is_none() || self.need.as_ref().is_some_and(|(k, _)| self.is_footage(k)) || self.need_task.as_ref().is_some_and(|(k, _)| self.is_footage(k)) {
            return;
        }
        let Some(f) = self.footage() else { return };
        let req = self.build_request(cx);
        let key = f.clone();
        let task = cx.spawn(async move |this, cx| {
            cx.background_executor().timer(Duration::from_millis(700)).await;
            let t = Instant::now();
            let need = backend::run(export::measure(req)).await;
            crate::perf::perf!("measure {}ms", t.elapsed().as_millis());
            let _ = this.update(cx, |this, cx| {
                this.need = Some((key, need));
                this.need_task = None;
                cx.notify();
            });
        });
        self.need_task = Some((f, task));
    }

    /// Estimated output size (MB) for the current mode.
    pub fn estimate_mb(&self) -> f64 {
        let i = self.info.as_ref();
        match self.mode {
            Mode::Size => self.plan().size_mb,
            Mode::Lossless => self.total_duration() * i.map(|i| i.bitrate as f64).unwrap_or(40e6) / 8.0 / 1e6,
            Mode::Audio => self.total_duration() * self.audio_only_kbps() as f64 / 8000.0,
            Mode::Quality => {
                let h = if self.q_res > 0 { self.q_res } else { i.map(|i| i.height).unwrap_or(1080) };
                planner::estimate_quality_mb(self.total_duration(), self.quality, self.codec, h)
                    + self.total_duration() * self.audio_kbps() as f64 / 8000.0
            }
        }
    }

    pub fn keyframe_before(&self, t: f64) -> f64 {
        let k = &self.keyframes;
        match k.partition_point(|x| *x <= t + 1e-6) {
            0 => 0.0,
            i => k[i - 1],
        }
    }

    /// Lossless cuts are frame-exact: video is copied from the keyframe before the in point
    /// and an MP4 edit list hides the lead-in. An edit list only works at the head of a
    /// file, so when segments are merged, every segment after the first has to start on a
    /// keyframe instead (its hidden lead-in would otherwise play and desync the audio).
    pub fn snaps_to_keyframe(&self, i: usize) -> bool {
        self.mode == Mode::Lossless && self.merge && self.segs.len() > 1 && i > 0
    }

    /// Where segment `i` actually starts in the export.
    fn export_start(&self, i: usize, a: f64) -> f64 {
        if !self.snaps_to_keyframe(i) || self.keyframes.is_empty() {
            return a;
        }
        // Round up to the ms so `-ss` (printed with 3 decimals) never lands before the
        // keyframe and drags in the previous GOP.
        let k = (self.keyframe_before(a) * 1000.0).ceil() / 1000.0;
        k.min(a)
    }

    pub fn default_name(&self, cx: &gpui::App) -> String {
        let typed = self.name_input.read(cx).value().trim().to_string();
        if !typed.is_empty() {
            return typed;
        }
        self.path.as_ref().map_or("clip".into(), |p| self.automatic_name(p))
    }

    /// The number the next clip of the recording `stem` gets: after those that are done and those
    /// on their way.
    fn next_number(&self, stem: &str) -> u32 {
        let running = self.jobs.iter().filter_map(|j| j.counted.as_ref()).filter(|(s, _)| s == stem).map(|(_, n)| *n).max();
        self.settings.counters.get(stem).copied().unwrap_or(0).max(running.unwrap_or(0)) + 1
    }

    /// The name a clip of `p` gets from the template.
    pub fn automatic_name(&self, p: &str) -> String {
        let stem = crate::fmt::stem(p);
        let game = crate::fmt::recording(p, None).title;
        let n = self.next_number(&stem);
        let now = std::time::SystemTime::now();
        let secs = now.duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0);
        self.settings
            .name_template
            .replace("{name}", &stem)
            .replace("{game}", &game)
            .replace("{n}", &format!("{n:02}"))
            .replace("{date}", &crate::fmt::date(secs))
            .replace("{time}", &crate::fmt::time_of_day(secs))
    }

    pub fn build_request(&self, cx: &gpui::App) -> ExportReq {
        let i = self.info.as_ref();
        let p = self.plan();
        let (height, fps) = match self.mode {
            Mode::Size => (p.height, p.fps as f64),
            Mode::Quality => (
                if self.q_res > 0 { self.q_res } else { i.map(|i| i.height).unwrap_or(0) },
                if self.q_fps > 0 { self.q_fps as f64 } else { i.map(|i| i.fps).unwrap_or(0.0) },
            ),
            Mode::Lossless | Mode::Audio => (0, 0.0),
        };
        let mut adv: Adv = self.settings.adv.clone();
        if self.mode == Mode::Size && (adv.rc == "cq" || adv.rc == "qp") {
            adv.rc = "vbr".into();
        }
        if self.codec == Codec::H264 {
            adv.depth = 8;
        }
        ExportReq {
            input: self.path.clone().unwrap_or_default(),
            segments: self.segs.iter().enumerate().map(|(i, g)| [self.export_start(i, g.a), g.b]).collect(),
            mode: match self.mode {
                Mode::Size => "size",
                Mode::Quality => "quality",
                Mode::Lossless => "lossless",
                Mode::Audio => "audio",
            }
            .into(),
            limit_mb: self.mb,
            codec: self.codec.id().into(),
            quality: self.quality,
            height,
            fps,
            video_kbps: if self.mode == Mode::Size { p.video_kbps } else { planner::quality_kbps(self.quality, height.max(1)) },
            auto_fit: (self.mode == Mode::Size).then_some(self.wish),
            // Separate files differ, so each is measured on its own.
            need: if self.merge || self.segs.len() < 2 { self.measured() } else { None },
            merge: self.merge,
            out_dir: self.settings.output_dir.clone(),
            name: self.default_name(cx),
            copy_clipboard: self.settings.copy_clipboard,
            reveal: self.settings.reveal,
            src_width: i.map(|i| i.width).unwrap_or(0),
            src_height: i.map(|i| i.height).unwrap_or(0),
            src_fps: i.map(|i| i.fps).unwrap_or(0.0),
            audio_tracks: self.audio_track_count(),
            src_hdr: i.is_some_and(|i| i.hdr),
            src_pix_fmt: i.map(|i| i.pix_fmt.clone()).unwrap_or_default(),
            src_rotated: i.is_some_and(|i| i.rotated),
            adv,
        }
    }

    pub fn start_export(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.path.is_none() || self.segs.is_empty() {
            return;
        }
        if self.mode == Mode::Audio && self.audio_track_count() == 0 {
            self.toast("This video has no sound to export", true);
            cx.notify();
            return;
        }
        if self.mode == Mode::Size && !self.plan().ok {
            self.toast(format!("This clip is too long to look good at {} MB. Trim it or pick a bigger limit.", self.mb), true);
            cx.notify();
            return;
        }
        if self.keyframes.is_empty() && (0..self.segs.len()).any(|i| self.snaps_to_keyframe(i)) {
            // Joined lossless parts have to start on keyframes to stay in sync.
            self.sync_keyframes(cx);
            self.toast("Still reading the recording. Try again in a moment", false);
            cx.notify();
            return;
        }
        let req = self.build_request(cx);
        crate::perf::perf!("job start parts={}", self.segs.len());
        // With its extension: an audio export isn't an .mp4.
        let name = format!("{}.{}", req.name, export::extension(&req));
        let label = match self.mode {
            Mode::Lossless => "lossless".to_string(),
            Mode::Audio => "audio".to_string(),
            _ => format!("NVENC {}", self.codec.label()),
        };
        let thumb = self.thumb_at(self.segs[0].a + 1.0).map(|t| t.path.clone());
        let path = self.path.clone().unwrap_or_default();
        let typed = Some(self.name_input.read(cx).value().trim().to_string()).filter(|n| !n.is_empty());
        let counted = typed.is_none().then(|| crate::fmt::stem(&path)).map(|s| {
            let n = self.next_number(&s);
            (s, n)
        });
        let started = {
            let _g = backend::rt().enter();
            export::start(self.tx.clone(), &JOBS, req)
        };
        match started {
            Ok(id) => {
                self.drop_jobs(|j| j.ev.state == "running");
                self.jobs.push(JobView {
                    id,
                    was: 0.0,
                    gone: None,
                    name,
                    label,
                    thumb,
                    ev: JobEvent { id, state: "running".into(), phase: "starting".into(), ..Default::default() },
                    counted,
                    typed: typed.clone().map(|n| (path, n)),
                });
                // It's for this clip, not the next one.
                if typed.is_some() {
                    self.name_input.update(cx, |s, cx| s.set_value("", window, cx));
                }
                // The panels would cover its progress.
                self.sheet_open = false;
                self.details.close();
                self.changed(cx);
            }
            Err(e) => self.toast(format!("The export couldn't start: {e}"), true),
        }
        cx.notify();
    }

    pub fn cancel_job(&mut self, id: u64) {
        JOBS.cancel(id);
    }

    pub fn copy_outputs(&mut self, id: u64, cx: &mut Context<Self>) {
        if let Some(j) = self.jobs.iter().find(|j| j.id == id) {
            match util::copy_files_to_clipboard(&j.ev.outputs) {
                Ok(()) => self.toast("Copied. Paste it with Ctrl+V", false),
                Err(e) => self.toast(e.to_string(), true),
            }
        }
        cx.notify();
    }

    /// Everything FFmpeg said about a failed export, to look up or pass on.
    pub fn copy_error(&mut self, id: u64, cx: &mut Context<Self>) {
        if let Some(j) = self.jobs.iter().find(|j| j.id == id) {
            cx.write_to_clipboard(gpui::ClipboardItem::new_string(j.ev.detail.clone()));
            self.toast("Copied the details", false);
        }
        cx.notify();
    }

    pub fn open_dialog(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let rx = cx.prompt_for_paths(gpui::PathPromptOptions {
            files: true,
            directories: false,
            // Several make a queue.
            multiple: true,
            prompt: Some("Open video".into()),
        });
        cx.spawn_in(window, async move |this, cx| {
            if let Ok(Ok(Some(paths))) = rx.await {
                let paths = paths.into_iter().map(|p| p.to_string_lossy().into_owned()).collect();
                let _ = this.update_in(cx, |this, window, cx| this.open_queue(paths, window, cx));
            }
        })
        .detach();
    }

    pub fn choose_recordings_dir(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.choose_dir("Choose recordings folder", window, cx, |this, dir, cx| {
            this.settings.recordings_dir = dir;
            this.load_recents(cx);
        });
    }

    pub fn choose_output_dir(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.choose_dir("Choose output folder", window, cx, |this, dir, _| this.settings.output_dir = dir);
    }

    fn choose_dir(&mut self, title: &'static str, window: &mut Window, cx: &mut Context<Self>, set: impl Fn(&mut Self, String, &mut Context<Self>) + 'static) {
        let rx = cx.prompt_for_paths(gpui::PathPromptOptions {
            files: false,
            directories: true,
            multiple: false,
            prompt: Some(title.into()),
        });
        cx.spawn_in(window, async move |this, cx| {
            if let Ok(Ok(Some(paths))) = rx.await {
                if let Some(p) = paths.into_iter().next() {
                    let _ = this.update(cx, |this, cx| {
                        set(this, p.to_string_lossy().into_owned(), cx);
                        this.changed(cx);
                    });
                }
            }
        })
        .detach();
    }

    // ---------------------------------------------------------------- menus

    pub fn open_menu(&mut self, id: &'static str, opts: Vec<Opt>, selected: usize, on_pick: Pick) {
        if let Some((cid, t)) = self.menu_closed {
            if cid == id && t.elapsed() < Duration::from_millis(250) {
                return; // the click that closed it shouldn't reopen it
            }
        }
        let anchor = self.probe(id).unwrap_or_default();
        self.menu = Some(OpenMenu { id, anchor, opts, selected, on_pick });
    }

    pub fn close_menu(&mut self) {
        if let Some(m) = self.menu.take() {
            self.menu_closed = Some((m.id, Instant::now()));
            self.menu_out = Some((m, Instant::now()));
        }
    }

    // ---------------------------------------------------------------- drags

    pub fn probe(&self, id: impl Into<gpui::ElementId>) -> Option<Bounds<Pixels>> {
        self.probes.borrow().get(&id.into()).copied()
    }

    fn frac(&self, id: &'static str, x: Pixels) -> f64 {
        let Some(b) = self.probe(id) else { return 0.0 };
        let w = f32::from(b.size.width).max(1.0);
        ((f32::from(x) - f32::from(b.origin.x)) / w).clamp(0.0, 1.0) as f64
    }

    pub fn begin_drag(&mut self, d: Drag, x: Pixels, cx: &mut Context<Self>) {
        self.close_menu();
        let d = match d {
            Drag::Move { seg, .. } => Drag::Move { seg, from: f32::from(x), grab: self.tl_time(x) - self.segs.get(seg).map_or(0.0, |g| g.a), moved: false },
            d => d,
        };
        self.drag = Some(d);
        self.undo = Some(Undo { time: self.time, volume: self.volume, segs: self.segs.clone(), act: self.act });
        if matches!(d, Drag::Seek | Drag::Volume) {
            self.drag_volume = d == Drag::Volume;
            self.drag_from = self.time;
        }
        if matches!(d, Drag::Seek | Drag::Timeline | Drag::Edge { .. } | Drag::Move { .. }) {
            self.scrubbing = true;
        }
        if let Drag::Edge { seg, .. } | Drag::Move { seg, .. } = d {
            self.act = seg;
        }
        self.drag_to(x, cx);
    }

    pub fn drag_to(&mut self, x: Pixels, cx: &mut Context<Self>) {
        let Some(d) = self.drag else { return };
        let dur = self.duration.max(0.001);
        match d {
            Drag::Seek => {
                let t = self.frac("seek", x) * dur;
                self.seek(t, false);
            }
            Drag::Timeline => {
                let t = self.tl_time(x);
                self.seek(t, false);
            }
            Drag::Edge { seg, end } => {
                let t = self.tl_time(x);
                parts::move_edge(&mut self.segs, seg, end, t, self.duration);
                if let Some(g) = self.segs.get(seg).copied() {
                    self.seek(if end { g.b } else { g.a }, false);
                }
            }
            Drag::Move { seg, from, grab, moved } => {
                if !moved && (f32::from(x) - from).abs() < 4.0 {
                    return;
                }
                self.drag = Some(Drag::Move { seg, from, grab, moved: true });
                let t = self.tl_time(x);
                parts::move_to(&mut self.segs, seg, t - grab, self.duration);
                if let Some(g) = self.segs.get(seg).copied() {
                    self.seek(g.a, false);
                }
            }
            Drag::Volume => {
                let v = self.frac("volume", x) * 100.0;
                if self.muted {
                    self.mpv_set("mute", json!(false));
                }
                self.set_volume(v, cx);
            }
            Drag::Quality => {
                self.quality = (self.frac("quality", x) * 100.0).round();
            }
            Drag::AqStrength => {
                self.settings.adv.aq_strength = (1.0 + self.frac("aq", x) * 14.0).round() as u32;
                self.changed(cx);
            }
            Drag::Zoom => self.set_zoom(self.frac("zoom", x)),
            Drag::Pan { grab } => {
                let span = self.tl_target().1;
                self.set_tl_view(self.frac("tl-nav", x) * dur - grab, span);
                self.tl_free = true;
            }
            Drag::TrackVolume(i) => {
                // Snaps to whole decibels, so the middle is exactly "unchanged".
                let v = (self.frac(TRACK_VOLUME[i.min(TRACK_VOLUME.len() - 1)], x) * 2.0 - 1.0) * MAX_GAIN;
                self.settings.adv.set_volume(i, v.round());
                self.remember_audio();
                self.changed(cx);
            }
        }
        cx.notify();
    }

    pub fn end_drag(&mut self, cx: &mut Context<Self>) {
        let Some(d) = self.drag.take() else { return };
        let before = self.undo.take();
        if matches!(d, Drag::Seek | Drag::Timeline | Drag::Edge { .. } | Drag::Move { .. }) {
            self.scrubbing = false;
            // A click on a part goes to that moment.
            let t = match d {
                Drag::Move { seg, grab, moved: false, .. } => self.segs.get(seg).map_or(self.time, |g| g.a + grab),
                _ => self.time,
            };
            self.seek(t, true);
            self.sort_parts();
            if let Some(u) = before {
                self.keep_cut((u.segs, u.act));
            }
        }
        cx.notify();
    }

    /// Escape during a drag: everything back to how it was.
    fn cancel_drag(&mut self, cx: &mut Context<Self>) {
        let Some(u) = self.undo.take() else { return };
        self.drag = None;
        self.scrubbing = false;
        (self.segs, self.act) = (u.segs, u.act);
        if self.time != u.time {
            self.seek(u.time, true);
        }
        if self.volume != u.volume {
            self.set_volume(u.volume, cx);
        }
        cx.notify();
    }

    // ---------------------------------------------------------------- keyboard

    pub fn on_key(&mut self, ev: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let k = ev.keystroke.key.as_str();
        let ctrl = ev.keystroke.modifiers.control;
        let shift = ev.keystroke.modifiers.shift;
        self.wake(cx);
        // In a text box, Escape only leaves that.
        if k == "escape" && self.menu.is_none() && self.drag.is_none() && !self.focus.is_focused(window) && window.focused(cx).is_some() {
            self.focus.focus(window, cx);
            cx.notify();
            return;
        }
        if k == "escape" && self.editor.is_some() {
            self.editor_escape(window, cx);
            return;
        }
        if k == "escape" {
            if self.drag.is_some() {
                self.cancel_drag(cx);
            } else if self.menu.is_some() {
                self.close_menu();
            } else if self.settings_open {
                self.settings_open = false;
            } else if self.layout_menu {
                self.layout_menu = false;
            } else if self.details.open {
                self.toggle_details(cx);
            } else if self.sheet_open {
                self.sheet_open = false;
            } else if self.clip_on {
                self.set_clip_mode(false);
            } else if window.is_fullscreen() {
                window.toggle_fullscreen();
            }
            self.focus.focus(window, cx);
            cx.notify();
            return;
        }
        // Text fields keep their keys.
        if !self.focus.is_focused(window) {
            return;
        }
        if ctrl && k == "o" {
            self.open_dialog(window, cx);
            return;
        }
        if ctrl && k == "," {
            if self.settings_open {
                self.settings_open = false;
                cx.notify();
            } else {
                self.open_settings(self.settings_tab, cx);
            }
            return;
        }
        if self.editor.is_some() && self.editor_key(k, ctrl, shift, cx) {
            return;
        }
        if self.settings_open || self.path.is_none() {
            return;
        }
        match k {
            // Not while clipping: the parts would be gone.
            "pagedown" if !self.clip_on => self.play_queued(1, window, cx),
            "pageup" if !self.clip_on => self.play_queued(-1, window, cx),
            "n" if shift && !ctrl && !self.clip_on => self.play_queued(1, window, cx),
            "p" if shift && !ctrl && !self.clip_on => self.play_queued(-1, window, cx),
            "space" => self.toggle_pause(),
            "c" if !ctrl => self.set_clip_mode(!self.clip_on),
            // One hand, next to C: A starts the clip, D ends it (with Shift, goes there); Z and X
            // step a frame; R loops the part. They start clip mode if it's off.
            "a" if !ctrl && shift && self.clip_on => self.go_to_part(false),
            "d" if !ctrl && shift && self.clip_on => self.go_to_part(true),
            "a" if !ctrl && !shift => {
                self.set_clip_mode(true);
                self.set_in();
            }
            "d" if !ctrl && !shift => {
                self.set_clip_mode(true);
                self.set_out();
            }
            "z" if ctrl && self.clip_on => self.undo_parts(shift),
            "y" if ctrl && self.clip_on => self.undo_parts(true),
            "z" if !ctrl => self.frame_step(false),
            "x" if !ctrl => self.frame_step(true),
            "r" if !ctrl && self.clip_on => self.toggle_loop(),
            "[" => self.nudge_speed(-1),
            "]" => self.nudge_speed(1),
            "\\" => self.set_speed(1.0),
            "i" if !shift => self.toggle_details(cx),
            "l" if self.clip_on && !ctrl => self.toggle_loop(),
            "n" if self.clip_on => self.new_segment(),
            "delete" if self.clip_on => self.delete_segment(self.act),
            "e" if ctrl => {
                self.set_clip_mode(true);
                self.start_export(window, cx);
            }
            "e" => {
                self.set_clip_mode(true);
                self.open_sheet(self.clip_on);
            }
            "," => self.frame_step(false),
            "." => self.frame_step(true),
            "left" => self.seek(self.time - if shift { 1.0 } else { self.settings.skip }, true),
            "right" => self.seek(self.time + if shift { 1.0 } else { self.settings.skip }, true),
            "up" => self.nudge_volume(5.0, cx),
            "down" => self.nudge_volume(-5.0, cx),
            "home" => self.seek(0.0, true),
            "end" => self.seek(self.duration, true),
            "=" | "+" if self.clip_on => self.zoom_timeline(0.5, None),
            "-" if self.clip_on => self.zoom_timeline(2.0, None),
            "0" if self.clip_on => self.fit_timeline(),
            "m" => self.mpv_cmd(vec![json!("cycle"), json!("mute")]),
            "f" => self.toggle_fullscreen(window),
            _ => return,
        }
        cx.stop_propagation();
        cx.notify();
    }

    pub fn register_default(&mut self, cx: &mut Context<Self>) {
        match util::register_file_types() {
            Ok(()) => {
                util::open_default_apps_settings();
                self.toast(format!("Registered. Pick {} for your video types in Windows Settings", crate::channel::NAME), false);
            }
            Err(e) => self.toast(format!("Couldn't register file types: {e}"), true),
        }
        cx.notify();
    }

    pub fn copy_command(&mut self, cx: &mut Context<Self>) {
        let cmd = export::preview(&self.build_request(cx));
        cx.write_to_clipboard(gpui::ClipboardItem::new_string(cmd));
        self.cmd_copied = Some(Instant::now());
        cx.notify();
    }

    // ---------------------------------------------------------------- playlist

    /// Opens several files as the queue, the first one now. A single file gets its folder.
    pub fn open_queue(&mut self, paths: Vec<String>, window: &mut Window, cx: &mut Context<Self>) {
        let videos: Vec<String> = paths.iter().filter(|p| Self::video_ext_ok(Path::new(p))).cloned().collect();
        let Some(first) = videos.first().or(paths.first()).cloned() else { return };
        if videos.len() > 1 {
            (self.queue, self.queue_at) = (videos, 0);
        }
        self.open_file(first, window, cx);
    }

    /// Keeps the queue when `p` is in it. A single file has none: a queue is made by opening or
    /// dropping several at once.
    fn sync_queue(&mut self, p: &str, cx: &mut Context<Self>) {
        if let Some(i) = self.queue.iter().position(|q| q == p) {
            self.queue_at = i;
            return;
        }
        (self.queue, self.queue_at) = (Vec::new(), 0);
        let name = |q: &str| q.replace('/', "\\").to_lowercase();
        let wanted = name(p);
        match self.folder.iter().position(|q| name(q) == wanted) {
            Some(i) => self.folder_at = i,
            None => {
                // A recorder's folder can hold thousands of videos, maybe on a network drive: it's
                // read away from the interface. Until then this one is all there is.
                (self.folder, self.folder_at) = (vec![p.to_string()], 0);
                let p = p.to_string();
                cx.spawn(async move |this, cx| {
                    let found = cx.background_executor().spawn({
                        let p = p.clone();
                        async move { Self::folder_queue(&p) }
                    });
                    let found = found.await;
                    let _ = this.update(cx, |this, cx| {
                        // Not if another video opened meanwhile.
                        if this.path.as_deref() == Some(&p) && this.folder == [p.clone()] {
                            (this.folder, this.folder_at) = found;
                            cx.notify();
                        }
                    });
                })
                .detach();
            }
        }
    }

    /// The videos in `p`'s folder, with `p` among them, for "next video" without a queue.
    fn folder_queue(p: &str) -> (Vec<String>, usize) {
        let mut queue = folder_videos(Path::new(p));
        // The same file can be spelled differently ("c:\" and "C:/"), so look for its name.
        let name = |q: &str| Path::new(q).file_name().map(|n| n.to_string_lossy().to_lowercase());
        match queue.iter().position(|q| name(q) == name(p)) {
            Some(i) => {
                queue[i] = p.to_string();
                (queue, i)
            }
            None => {
                queue.insert(0, p.to_string());
                (queue, 0)
            }
        }
    }

    /// The video `by` steps away in the queue, if there is one; without one, in its folder.
    pub fn queued(&self, by: isize) -> Option<String> {
        self.path.as_ref()?;
        if self.queue.is_empty() {
            return self.folder.get(self.folder_at.checked_add_signed(by)?).cloned();
        }
        self.queue.get(self.queue_at.checked_add_signed(by)?).cloned()
    }

    /// Previous (-1) or next (1) video. Back first goes to the start, like other players.
    pub fn play_queued(&mut self, by: isize, window: &mut Window, cx: &mut Context<Self>) {
        if by < 0 && self.time > 3.0 {
            self.seek(0.0, true);
            return;
        }
        match self.queued(by) {
            Some(p) if Path::new(&p).is_file() => {
                self.osd(crate::fmt::stem(&p));
                self.open_file(p, window, cx);
            }
            Some(p) => {
                // Moved or deleted since: drop it and try the one after.
                self.queue.retain(|q| *q != p);
                self.folder.retain(|q| *q != p);
                if let Some(i) = self.path.as_ref().and_then(|c| self.queue.iter().position(|q| q == c)) {
                    self.queue_at = i;
                }
                if let Some(i) = self.path.as_ref().and_then(|c| self.folder.iter().position(|q| q == c)) {
                    self.folder_at = i;
                }
                self.play_queued(by, window, cx);
            }
            None if by > 0 => self.toast("That was the last video", false),
            None => self.seek(0.0, true),
        }
        cx.notify();
    }

    /// Plays entry `i` of the queue.
    pub fn play_queue_entry(&mut self, i: usize, window: &mut Window, cx: &mut Context<Self>) {
        if i == self.queue_at {
            return;
        }
        match self.queue.get(i).cloned() {
            // `show_file` finds it in the queue and moves there.
            Some(p) if Path::new(&p).is_file() => self.open_file(p, window, cx),
            Some(_) => self.toast("That video isn't there anymore", true),
            None => {}
        }
    }

    pub fn video_ext_ok(p: &Path) -> bool {
        p.extension()
            .and_then(|e| e.to_str())
            .map(|e| util::VIDEO_EXT.contains(&e.to_ascii_lowercase().as_str()))
            .unwrap_or(false)
    }
}

/// The videos next to `p`, in the order Explorer shows them.
fn folder_videos(p: &Path) -> Vec<String> {
    let Some(dir) = p.parent() else { return Vec::new() };
    let Ok(entries) = std::fs::read_dir(dir) else { return Vec::new() };
    let mut v: Vec<std::path::PathBuf> =
        entries.flatten().filter(|e| e.file_type().is_ok_and(|t| !t.is_dir())).map(|e| e.path()).filter(|f| Clipdat::video_ext_ok(f)).collect();
    // Each name made once, not twice in every comparison.
    v.sort_by_cached_key(|f| Natural(f.file_name().map(|n| n.to_string_lossy().to_lowercase()).unwrap_or_default()));
    v.into_iter().map(|f| f.to_string_lossy().into_owned()).collect()
}

/// A name that sorts with its numbers as numbers.
#[derive(PartialEq, Eq)]
struct Natural(String);

impl PartialOrd for Natural {
    fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
        Some(self.cmp(other))
    }
}

impl Ord for Natural {
    fn cmp(&self, other: &Self) -> std::cmp::Ordering {
        natural_cmp(&self.0, &other.0)
    }
}

/// Compares names with their numbers as numbers: "clip 2" before "clip 10".
fn natural_cmp(a: &str, b: &str) -> std::cmp::Ordering {
    let (mut a, mut b) = (a.chars().peekable(), b.chars().peekable());
    loop {
        match (a.peek().copied(), b.peek().copied()) {
            (None, None) => return std::cmp::Ordering::Equal,
            (None, _) => return std::cmp::Ordering::Less,
            (_, None) => return std::cmp::Ordering::Greater,
            (Some(x), Some(y)) if x.is_ascii_digit() && y.is_ascii_digit() => {
                let num = |it: &mut std::iter::Peekable<std::str::Chars>| {
                    let mut s = String::new();
                    while let Some(c) = it.peek().copied().filter(char::is_ascii_digit) {
                        s.push(c);
                        it.next();
                    }
                    s
                };
                let (n, m) = (num(&mut a), num(&mut b));
                let (n, m) = (n.trim_start_matches('0'), m.trim_start_matches('0'));
                let o = n.len().cmp(&m.len()).then_with(|| n.cmp(m));
                if o.is_ne() {
                    return o;
                }
            }
            (Some(x), Some(y)) => {
                if x != y {
                    return x.cmp(&y);
                }
                a.next();
                b.next();
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::natural_cmp;

    #[test]
    fn names_sort_with_numbers_as_numbers() {
        let mut v = vec!["clip 10.mp4", "clip 2.mp4", "clip 1.mp4", "b.mp4", "a.mp4"];
        v.sort_by(|a, b| natural_cmp(a, b));
        assert_eq!(v, ["a.mp4", "b.mp4", "clip 1.mp4", "clip 2.mp4", "clip 10.mp4"]);
    }
}
