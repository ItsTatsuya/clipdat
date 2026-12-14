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
use super::theme::{un, SCALE};
use crate::planner::{self, Look, Need, Plan, Source, Wish};

pub const TITLEBAR_H: f32 = 60.0;
/// The space around the video and the dock while clipping.
pub const GAP: f32 = 18.0;
/// The dock without waveforms, what they add to it, and the height of one.
pub const DOCK_H: f32 = 222.0;
pub const LANES_GAP: f32 = 2.0;
pub const LANE_H: f32 = 25.0;
/// Ids of the bars in the export options. One per track; recorders make at most six.
pub const TRACK_VOLUME: [&str; 8] = ["tv0", "tv1", "tv2", "tv3", "tv4", "tv5", "tv6", "tv7"];
/// How far a track's volume goes up or down, in dB.
pub const MAX_GAIN: f64 = 18.0;
/// Smallest window (logical px) that still fits the controls.
pub const MIN_WINDOW: (f32, f32) = (720.0, 440.0);

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Seg {
    pub a: f64,
    pub b: f64,
}

/// Where a new part goes: 10 s from the playhead. If that's inside another part, it starts where
/// that one ends, and it stops before the next one, so a joined clip doesn't repeat itself.
fn free_spot(segs: &[Seg], time: f64, duration: f64) -> Option<Seg> {
    let mut a = time.min((duration - 2.0).max(0.0));
    while let Some(g) = segs.iter().find(|g| g.a <= a && a < g.b) {
        a = g.b;
    }
    let next = segs.iter().map(|g| g.a).filter(|&x| x > a).fold(duration, f64::min);
    let b = (a + 10.0).min(next);
    (b - a >= 0.5).then_some(Seg { a, b })
}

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
    pub name: String,
    pub label: String,
    pub thumb: Option<String>,
    pub ev: JobEvent,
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
    pub at: Instant,
}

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
    pub keyframes: Vec<f64>,
    pub thumbs: Vec<Thumb>,
    /// Loudness of every audio track (see `media::waves`), once clip mode needed it.
    pub waves: Vec<Vec<u8>>,
    waves_task: Option<Task<()>>,
    pub time: f64,
    pub duration: f64,
    pub paused: bool,
    pub volume: f64,
    pub muted: bool,
    resume_at: Option<f64>,
    prev_t: f64,
    scrubbing: bool,

    // clip
    pub clip_on: bool,
    /// Eased 0..1 progress of the clip dock and export sheet (see `anim.rs`).
    pub clip_tw: super::anim::Tween,
    pub sheet_tw: super::anim::Tween,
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
    /// Clip the last seconds of the recording as soon as it has loaded.
    clip_after_load: Option<f64>,
    /// How many waveforms the dock shows, and its height with them.
    pub lanes: usize,
    pub dock_h: f32,
    /// Whether the window made room for clip mode, and its place before and after.
    made_room: bool,
    grown: Option<(util::WinRect, util::WinRect)>,
    /// The crop mpv is showing.
    cropped: String,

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
    menu_closed: Option<(&'static str, Instant)>,
    pub drag: Option<Drag>,
    undo: Option<Undo>,
    /// Eased feedback while dragging the seek or volume bar, which of them, and where it started.
    pub drag_tw: super::anim::Tween,
    pub drag_e: f32,
    pub drag_volume: bool,
    pub drag_from: f64,
    /// Fades the controls out when idle.
    pub idle_tw: super::anim::Tween,
    pub idle_e: f32,
    pub hover_seek: Option<f32>,
    pub hover_tl: Option<f32>,
    pub probes: Rc<RefCell<HashMap<&'static str, Bounds<Pixels>>>>,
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
    last_margins: [f32; 3],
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
    pub cmd_copied: Option<Instant>,
}

fn unix_now() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs())
}

static JOBS: std::sync::LazyLock<Jobs> = std::sync::LazyLock::new(Jobs::default);

impl Clipdat {
    pub fn new(
        window: &mut Window,
        cx: &mut Context<Self>,
        hwnd: isize,
        tx: smol::channel::Sender<Event>,
        rx: smol::channel::Receiver<Event>,
        file: Option<String>,
    ) -> Self {
        let settings = Settings::load();
        let hero_secs = if [15.0, 60.0].contains(&settings.clip_secs) { settings.clip_secs } else { 30.0 };
        let mut startup_error = None;
        let mpv = match backend::rt().block_on(Mpv::start(tx.clone(), hwnd)) {
            Ok(m) => Some(m),
            Err(e) => {
                startup_error = Some(format!("The video engine failed to start: {e}"));
                None
            }
        };

        let mk = |window: &mut Window, cx: &mut Context<Self>, placeholder: &str, value: &str| {
            let (p, v) = (placeholder.to_string(), value.to_string());
            cx.new(|cx| InputState::new(window, cx).placeholder(p).default_value(v))
        };
        let name_input = mk(window, cx, "Named automatically", "");
        let extra_input = mk(window, cx, "e.g. -highbitdepth 1", &settings.adv.extra);
        let template_input = mk(window, cx, "{name}_clip{n}", &settings.name_template);
        let limit_input = mk(window, cx, "25", &format!("{}", settings.custom_limit));
        let preset_input = mk(window, cx, "Preset name", "");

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
            keyframes: Vec::new(),
            thumbs: Vec::new(),
            waves: Vec::new(),
            waves_task: None,
            time: 0.0,
            duration: 0.0,
            paused: true,
            muted: false,
            resume_at: None,
            prev_t: 0.0,
            scrubbing: false,
            clip_on: false,
            clip_tw: super::anim::Tween::new(260),
            sheet_tw: super::anim::Tween::new(160),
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
            clip_after_load: None,
            lanes: 0,
            dock_h: DOCK_H,
            made_room: false,
            grown: None,
            cropped: String::new(),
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
            menu_closed: None,
            drag: None,
            undo: None,
            drag_tw: super::anim::Tween::new(140),
            drag_e: 0.0,
            drag_volume: false,
            drag_from: 0.0,
            idle_tw: super::anim::Tween::new(220),
            idle_e: 0.0,
            hover_seek: None,
            hover_tl: None,
            probes: Rc::new(RefCell::new(HashMap::new())),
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
            last_margins: [0.0; 3],
            listening: Listen::Auto,
            extra_stale: false,
            video_dsize: (0.0, 0.0),
            fit_pending: false,
            file_loaded: false,
            cmd_copied: None,
        };

        if let Some(e) = startup_error {
            this.toasts.push(Toast { text: e.into(), error: true, at: Instant::now() + Duration::from_secs(3600) });
        }
        this.mpv_set("volume", json!(this.volume));
        this.apply_settings();

        // Backend events → UI.
        cx.spawn_in(window, async move |this, cx| {
            while let Ok(ev) = rx.recv().await {
                if this.update_in(cx, |this, window, cx| this.on_event(ev, window, cx)).is_err() {
                    break;
                }
            }
        })
        .detach();

        // Housekeeping tick: auto-hide, OSD/toast expiry.
        cx.spawn(async move |this, cx| loop {
            cx.background_executor().timer(Duration::from_millis(150)).await;
            if this.update(cx, |this, cx| this.tick(cx)).is_err() {
                break;
            }
        })
        .detach();

        cx.spawn(async move |this, cx| {
            let info = backend::run(backend::gpu::detect()).await;
            let _ = this.update(cx, |this, cx| {
                this.gpu = Some(info);
                cx.notify();
            });
        })
        .detach();

        this.check_daily(cx);
        match file {
            Some(f) => this.open_file(f, window, cx),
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
        self.mpv_set("hwdec", json!(s.hwdec));
        self.mpv_set("loop-file", json!(if s.repeat { "inf" } else { "no" }));
        util::keep_on_top(self.hwnd, s.on_top);
    }

    pub fn open_settings(&mut self, tab: SettingsTab, cx: &mut Context<Self>) {
        self.settings_open = true;
        self.settings_tab = tab;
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
            self.pick_audio(&i);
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
        let s = self.settings.clone();
        self.save_task = Some(cx.spawn(async move |_, cx| {
            cx.background_executor().timer(Duration::from_millis(400)).await;
            cx.background_executor().spawn(async move { s.save() }).await;
        }));
        cx.notify();
    }

    pub fn osd(&mut self, text: impl Into<SharedString>) {
        self.osd = Some((text.into(), Instant::now()));
    }

    pub fn toast(&mut self, text: impl Into<SharedString>, error: bool) {
        self.toasts.push(Toast { text: text.into(), error, at: Instant::now() });
        if self.toasts.len() > 3 {
            self.toasts.remove(0);
        }
    }

    pub fn wake(&mut self, cx: &mut Context<Self>) {
        self.last_activity = Instant::now();
        if self.idle {
            self.idle = false;
            cx.notify();
        }
    }

    fn tick(&mut self, cx: &mut Context<Self>) {
        let mut dirty = false;
        let idle = self.settings.auto_hide_ms > 0
            && self.path.is_some()
            && !self.paused
            && !self.clip_on
            && !self.settings_open
            && !self.over_controls
            && self.drag.is_none()
            && self.menu.is_none()
            && self.last_activity.elapsed() > Duration::from_millis(self.settings.auto_hide_ms);
        if idle != self.idle {
            self.idle = idle;
            dirty = true;
        }
        if self.osd.as_ref().is_some_and(|(_, t)| t.elapsed() > Duration::from_millis(1300)) {
            self.osd = None;
            dirty = true;
        }
        if self.flash.as_ref().is_some_and(|(_, t)| t.elapsed() > Duration::from_millis(450)) {
            self.flash = None;
            dirty = true;
        }
        let before = self.toasts.len();
        self.toasts.retain(|t| t.at.elapsed() < Duration::from_millis(if t.error { 6000 } else { 2500 }));
        dirty |= before != self.toasts.len();
        if self.cmd_copied.is_some_and(|t| t.elapsed() > Duration::from_millis(1200)) {
            self.cmd_copied = None;
            dirty = true;
        }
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
                        if let Some(t) = data.as_f64() {
                            if !self.scrubbing {
                                self.time = t;
                                self.loop_segment();
                                self.follow_playhead();
                            }
                        }
                    }
                    "duration" => {
                        if let Some(d) = data.as_f64() {
                            self.duration = d;
                            self.clip_if_asked();
                        }
                    }
                    "pause" => self.paused = data.as_bool().unwrap_or(true),
                    "volume" => {
                        if let Some(v) = data.as_f64() {
                            self.volume = v.round();
                        }
                    }
                    "mute" => self.muted = data.as_bool().unwrap_or(false),
                    "video-out-params" => {
                        // Display size after aspect correction. gpu-next rotates in the renderer,
                        // so dw/dh are still unrotated here; swap them for 90/270 degree video.
                        let (w, h) = (data["dw"].as_f64().unwrap_or(0.0), data["dh"].as_f64().unwrap_or(0.0));
                        let quarter = data["rotate"].as_i64().unwrap_or(0).rem_euclid(180) == 90;
                        // Before the file has loaded this is mpv's idle placeholder (960x540), not the video.
                        // While a crop is shown it's the size of that.
                        if self.file_loaded && self.cropped.is_empty() {
                            self.video_dsize = if quarter { (h, w) } else { (w, h) };
                        }
                        self.fit_window(window, cx);
                        return;
                    }
                    _ => return,
                }
                cx.notify();
            }
            Event::Mpv(v) => match v["event"].as_str() {
                Some("file-loaded") => {
                    self.file_loaded = true;
                    self.clip_if_asked();
                    if let Some(t) = self.resume_at.take() {
                        self.time = t;
                        self.mpv_cmd(vec![json!("seek"), json!(t), json!("absolute+exact")]);
                        self.toast(format!("Resumed at {}", crate::fmt::short(t)), false);
                        cx.notify();
                    }
                }
                Some("mpv-exited") => {
                    self.toast("The video engine stopped. Restart Clipdat.", true);
                    cx.notify();
                }
                _ => {}
            },
            Event::Job(e) => self.on_job(e, cx),
            Event::OpenFile(p) => {
                window.activate_window();
                if !p.is_empty() && Path::new(&p).is_file() {
                    self.open_file(p, window, cx);
                }
            }
        }
    }

    fn on_job(&mut self, e: JobEvent, cx: &mut Context<Self>) {
        let Some(j) = self.jobs.iter_mut().find(|j| j.id == e.id) else { return };
        let state = e.state.clone();
        let msg = e.message.clone();
        let mut merged = e;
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
        match state.as_str() {
            "error" => self.toast(msg, true),
            "done" if self.settings.done_sound => util::play_done_sound(),
            _ => {}
        }
        if state == "error" || state == "done" {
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
        self.remember_position();
        self.path = Some(p.clone());
        self.label = crate::fmt::recording(&p, std::fs::metadata(&p).and_then(|m| m.modified()).ok());
        self.clip_after_load = None;
        self.info = None;
        self.waves.clear();
        self.waves_task = None;
        self.keyframes.clear();
        self.keys_task = None;
        self.thumbs.clear();
        self.time = 0.0;
        self.duration = 0.0;
        self.clip_on = false;
        self.sheet_open = false;
        self.segs.clear();
        self.act = 0;
        self.mode = self.settings.default_mode;
        self.mb = self.settings.default_limit;
        self.codec = self.settings.default_codec;
        self.settings.adv.crop = self.settings.shape.clone();
        self.merge = self.settings.segments != SegmentsPref::Separate;
        self.name_input.update(cx, |s, cx| s.set_value("", window, cx));
        self.video_dsize = (0.0, 0.0);
        self.fit_pending = true;
        self.file_loaded = false;
        self.tl_view = (0.0, 0.0);
        self.wish = Wish::default();
        (self.need, self.need_task) = (None, None);
        self.remember_folder(&p);
        // A graph naming tracks the next file doesn't have would stop it from loading.
        self.listen_to(Listen::Auto);
        self.prev_t = 0.0;
        self.resume_at = if self.settings.resume { self.settings.positions.get(&p).copied() } else { None };
        window.set_window_title(&format!("{} — Clipdat", crate::fmt::basename(&p)));
        self.mpv_cmd(vec![json!("loadfile"), json!(p)]);
        self.mpv_set("pause", json!(!self.settings.autoplay));

        let path = p.clone();
        self.load_task = Some(cx.spawn(async move |this, cx| {
            let pp = path.clone();
            let info = backend::run(async move { media::probe(&pp).await }).await;
            let Ok(info) = info else {
                let _ = this.update(cx, |this, cx| {
                    this.toast(format!("Couldn't read {}", crate::fmt::basename(&path)), true);
                    cx.notify();
                });
                return;
            };
            let start = info.start;
            let dur = info.duration;
            let rotated = info.rotated;
            let ok = this
                .update(cx, |this, cx| {
                    if this.path.as_deref() != Some(&path) {
                        return false;
                    }
                    if this.duration == 0.0 {
                        this.duration = info.duration;
                    }
                    this.pick_audio(&info);
                    this.info = Some(info);
                    cx.notify();
                    true
                })
                .unwrap_or(false);
            if !ok {
                return;
            }
            let count = ((dur / 2.0).round() as u32).clamp(40, 240);
            let pt = path.clone();
            let cache = backend::settings::cache_dir();
            if let Ok(th) = backend::run(async move { media::thumbnails(&cache, &pt, dur, count, rotated).await }).await {
                let _ = this.update(cx, |this, cx| {
                    if this.path.as_deref() == Some(&path) {
                        this.thumbs = th.into_iter().map(|mut t| { t.t -= start; t }).collect();
                        cx.notify();
                    }
                });
            }
        }));
        cx.notify();
    }

    /// Opens a recording and clips its last `secs`.
    pub fn open_and_clip(&mut self, p: String, secs: f64, window: &mut Window, cx: &mut Context<Self>) {
        self.open_file(p, window, cx);
        self.clip_after_load = Some(secs);
    }

    fn clip_if_asked(&mut self) {
        if self.file_loaded && self.duration > 0.0 {
            if let Some(secs) = self.clip_after_load.take() {
                self.set_clip_mode(true);
                self.clip_last(secs);
            }
        }
    }

    /// Back to the start screen.
    pub fn close_file(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.remember_position();
        (self.load_task, self.keys_task, self.waves_task) = (None, None, None);
        self.waves.clear();
        self.clip_after_load = None;
        (self.need, self.need_task) = (None, None);
        self.path = None;
        self.info = None;
        self.clip_on = false;
        self.sheet_open = false;
        self.segs.clear();
        self.file_loaded = false;
        self.listen_to(Listen::Auto);
        self.mpv_cmd(vec![json!("stop")]);
        window.set_window_title("Clipdat");
        self.load_recents(cx);
        cx.notify();
    }

    /// The start screen lists the folder the last recording came from.
    fn remember_folder(&mut self, file: &str) {
        let Some(dir) = Path::new(file).parent() else { return };
        // Looking at a finished clip doesn't move the list there, and neither does a video in a
        // game's folder right below it.
        let cur = self.settings.recordings_folder();
        if dir == Path::new(&self.settings.output_dir) || dir == cur || dir.parent() == Some(&cur) {
            return;
        }
        self.settings.recordings_dir = dir.to_string_lossy().into_owned();
        self.settings.save();
    }

    pub fn load_recents(&mut self, cx: &mut Context<Self>) {
        const COUNT: usize = 25;
        let dir = self.settings.recordings_folder();
        let out = std::path::PathBuf::from(&self.settings.output_dir);
        self.recents_loading = true;
        self.recents_task = Some(cx.spawn(async move |this, cx| {
            let list = cx.background_executor().spawn(async move { media::recent(&dir, &out, COUNT) }).await;
            let todo = list.clone();
            let _ = this.update(cx, |this, cx| {
                // Keep the pictures that are already there, so the list doesn't flicker.
                this.recents = list
                    .into_iter()
                    .map(|r| this.recents.iter().find(|o| o.path == r.path && o.modified == r.modified).cloned().unwrap_or(r))
                    .collect();
                this.recents_loading = false;
                cx.notify();
            });
            for r in todo {
                let cache = backend::settings::cache_dir();
                let done = backend::run(async move { media::poster(&cache, r).await }).await;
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
        }));
    }

    /// Tracks for a newly opened video: what was chosen last time for recordings with the same
    /// tracks, or else a sensible default.
    fn pick_audio(&mut self, info: &MediaInfo) {
        let a = &mut self.settings.adv;
        if a.acodec == "none" {
            a.acodec = Adv::default().acodec;
        }
        match self.settings.audio_picks.get(&audio_layout(&info.audio)) {
            Some(p) => (a.tracks, a.mix, a.vols) = (p.tracks.clone(), p.mix, p.vols.clone()),
            None => (a.tracks, a.mix, a.vols) = (export::default_tracks(&info.audio), true, Vec::new()),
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
        // Deferred to a foreground task: resizing synchronously inside this handler would
        // re-enter GPUI while the app is borrowed.
        cx.spawn(async move |_, _| util::fit_window_to_aspect(hwnd, w / h, min)).detach();
    }

    fn remember_position(&mut self) {
        if !self.settings.resume {
            // Drop positions saved while resume was on, so they can't resurface later.
            if !self.settings.positions.is_empty() {
                self.settings.positions.clear();
                self.settings.save();
            }
            return;
        }
        let Some(p) = self.path.clone() else { return };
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
        self.settings.save();
    }

    pub fn on_quit(&mut self) {
        self.remember_position();
        self.settings.save();
        JOBS.shutdown();
    }

    pub fn seek(&mut self, t: f64, exact: bool) {
        let t = t.clamp(0.0, if self.duration > 0.0 { self.duration } else { t.max(0.0) });
        self.time = t;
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
        self.osd(format!("Volume {}%", self.volume));
    }

    pub fn toggle_fullscreen(&mut self, window: &mut Window) {
        window.toggle_fullscreen();
    }

    /// Loop the active segment while playing in clip mode.
    fn loop_segment(&mut self) {
        let t = self.time;
        if self.clip_on && !self.paused {
            if let Some(g) = self.segs.get(self.act).copied() {
                if self.prev_t < g.b && t >= g.b && t - self.prev_t < 1.0 {
                    self.seek(g.a, true);
                }
            }
        }
        self.prev_t = self.time;
    }

    /// Decides what fits in the dock: waveforms only while they leave the video enough room.
    pub fn layout_dock(&mut self, window: &Window) {
        let n = self.audio_track_count().min(6);
        let full = DOCK_H + if n > 0 { LANES_GAP + n as f32 * LANE_H } else { 0.0 };
        let h = un(window.viewport_size().height);
        let fits = h - TITLEBAR_H - full - 2.0 * GAP >= 240.0;
        (self.lanes, self.dock_h) = if fits { (n, full) } else { (0, DOCK_H) };
    }

    /// Makes the window taller for clip mode and puts it back afterwards, so the video keeps its size.
    pub fn sync_room(&mut self, window: &Window, cx: &mut Context<Self>) {
        // The number of tracks decides how much, so wait until that's known.
        if self.clip_on == self.made_room || (self.clip_on && self.info.is_none()) {
            return;
        }
        self.made_room = self.clip_on;
        let hwnd = self.hwnd;
        if self.clip_on {
            if window.is_fullscreen() || window.is_maximized() {
                return;
            }
            let lanes = self.audio_track_count().min(6) as f32 * LANE_H + LANES_GAP;
            // In a wide window the video already had bars below the title, so this is enough.
            let by = ((DOCK_H + lanes + GAP) * SCALE * window.scale_factor()) as i32;
            cx.spawn(async move |this, cx| {
                let grown = util::grow_window(hwnd, by);
                let _ = this.update(cx, |this, _| this.grown = grown);
            })
            .detach();
        } else if let Some(g) = self.grown.take() {
            if !window.is_fullscreen() && !window.is_maximized() {
                cx.spawn(async move |_, _| util::ungrow_window(hwnd, g)).detach();
            }
        }
    }

    /// Where the video goes: the whole window, or a frame above the dock while clipping.
    /// (left and right, top, bottom) distances from the window's edges.
    pub fn video_inset(&self) -> (f32, f32, f32) {
        let e = self.clip_e;
        (GAP * e, TITLEBAR_H * e, (self.dock_h + GAP + 14.0) * e)
    }

    pub fn sync_margins(&mut self, window: &Window) {
        let size = window.viewport_size();
        let (w, h) = (un(size.width).max(1.0), un(size.height).max(1.0));
        let (x, top, bottom) = self.video_inset();
        let m = [(x / w).min(0.3), (top / h).min(0.3), (bottom / h).min(0.65)];
        if m != self.last_margins {
            self.last_margins = m;
            self.mpv_set("video-margin-ratio-left", json!(m[0]));
            self.mpv_set("video-margin-ratio-right", json!(m[0]));
            self.mpv_set("video-margin-ratio-top", json!(m[1]));
            self.mpv_set("video-margin-ratio-bottom", json!(m[2]));
        }
    }

    /// While clipping, show the video in the shape the clip will have.
    pub fn sync_crop(&mut self) {
        if !self.file_loaded {
            return;
        }
        let rect = self.info.as_ref().filter(|_| self.clip_on && self.mode != Mode::Lossless).and_then(|i| {
            let (w, h) = if i.rotated { (i.height, i.width) } else { (i.width, i.height) };
            let (x, y, w, h) = export::crop_rect(&self.settings.adv.crop, w, h)?;
            // mpv crops before it turns the picture.
            Some(if i.rotated { (y, x, h, w) } else { (x, y, w, h) })
        });
        let want = rect.map(|(x, y, w, h)| format!("{w}x{h}+{x}+{y}")).unwrap_or_default();
        if want != self.cropped {
            self.mpv_set("video-crop", json!(want));
            self.cropped = want;
        }
    }

    /// Reads the waveforms the first time clip mode shows them.
    pub fn sync_waves(&mut self, cx: &mut Context<Self>) {
        if self.waves_task.is_some() || !self.clip_on || self.lanes == 0 {
            return;
        }
        let (Some(path), Some(i)) = (self.path.clone(), &self.info) else { return };
        let (dur, n) = (i.duration, i.audio.len());
        self.waves_task = Some(cx.spawn(async move |this, cx| {
            let cache = backend::settings::cache_dir();
            if let Ok(w) = backend::run(async move { media::waves(&cache, &path, dur, n).await }).await {
                let _ = this.update(cx, |this, cx| {
                    this.waves = w;
                    cx.notify();
                });
            }
        }));
    }

    /// Keyframes only matter for lossless cuts. Finding them reads the whole file, gigabytes for a
    /// long recording, so that waits until it's needed.
    pub fn sync_keyframes(&mut self, cx: &mut Context<Self>) {
        if self.keys_task.is_some() || !self.clip_on || self.mode != Mode::Lossless {
            return;
        }
        let (Some(path), Some(start)) = (self.path.clone(), self.info.as_ref().map(|i| i.start)) else { return };
        self.keys_task = Some(cx.spawn(async move |this, cx| {
            if let Ok(k) = backend::run(async move { media::keyframes(&path).await }).await {
                let _ = this.update(cx, |this, cx| {
                    this.keyframes = k.into_iter().map(|t| t - start).collect();
                    cx.notify();
                });
            }
        }));
    }

    /// Play the picked tracks, mixed the way an export would.
    pub fn sync_audio(&mut self) {
        // Before the file is loaded mpv would reject tracks it doesn't know yet.
        if !self.file_loaded {
            return;
        }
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

    pub fn set_clip_mode(&mut self, on: bool) {
        // Without a duration (still loading) the first segment would be empty.
        if self.path.is_none() || (on && self.duration <= 0.0) {
            return;
        }
        if on {
            self.ensure_seg();
        } else {
            self.sheet_open = false;
        }
        self.clip_on = on;
    }

    pub fn set_in(&mut self) {
        self.ensure_seg();
        let (t, d) = (self.time, self.duration);
        let g = &mut self.segs[self.act];
        // Marking "in" after the out point moves the segment there, keeping its length.
        if t > g.b - 0.2 {
            g.b = (t + g.b - g.a).min(d);
        }
        g.a = t.min(g.b - 0.2).max(0.0);
        let a = g.a;
        self.osd(format!("Clip starts at {}", crate::fmt::long(a)));
    }

    pub fn set_out(&mut self) {
        self.ensure_seg();
        let t = self.time;
        let d = self.duration;
        let g = &mut self.segs[self.act];
        if t < g.a + 0.2 {
            g.a = (t - (g.b - g.a)).max(0.0);
        }
        g.b = t.max(g.a + 0.2).min(d);
        let b = g.b;
        self.osd(format!("Clip ends at {}", crate::fmt::long(b)));
    }

    pub fn new_segment(&mut self) {
        let Some(g) = free_spot(&self.segs, self.time, self.duration) else {
            return self.osd("No room for another part here");
        };
        self.segs.push(g);
        self.segs.sort_by(|x, y| x.a.total_cmp(&y.a));
        self.act = self.segs.iter().position(|s| *s == g).unwrap_or(0);
        self.osd("Added a part");
        self.show_segment();
    }

    pub fn delete_segment(&mut self, i: usize) {
        if self.segs.len() > 1 && i < self.segs.len() {
            self.segs.remove(i);
            self.act = self.act.min(self.segs.len() - 1);
        }
    }

    /// Makes the active segment the last `secs` of the recording: the usual spot for a highlight
    /// in an instant replay.
    pub fn clip_last(&mut self, secs: f64) {
        self.ensure_seg();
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
        self.show_segment();
    }

    /// Scrolls the timeline to the active segment if it's out of view, and plays from its start.
    pub fn show_segment(&mut self) {
        let Some(g) = self.segs.get(self.act).copied() else { return };
        let (v0, span) = self.tl_view();
        if g.b < v0 || g.a > v0 + span {
            self.set_tl_view((g.a + g.b - span) / 2.0, span);
        }
        self.seek(g.a, true);
    }

    fn move_segment(&mut self, i: usize, a: f64) {
        let d = self.duration;
        if let Some(g) = self.segs.get_mut(i) {
            let len = g.b - g.a;
            g.a = a.clamp(0.0, (d - len).max(0.0));
            g.b = g.a + len;
        }
    }

    // ---------------------------------------------------------------- timeline view

    /// The visible part of the timeline: (start, length) in seconds.
    pub fn tl_view(&self) -> (f64, f64) {
        let d = self.duration.max(0.001);
        if self.tl_view.1 <= 0.0 || self.tl_view.1 >= d { (0.0, d) } else { self.tl_view }
    }

    pub fn tl_zoomed(&self) -> bool {
        self.tl_view().1 < self.duration - 0.001
    }

    fn set_tl_view(&mut self, start: f64, span: f64) {
        let d = self.duration.max(0.001);
        let span = span.clamp(4.0_f64.min(d), d);
        self.tl_view = (start.clamp(0.0, d - span), span);
    }

    /// Zooms by `factor`, keeping the moment under the mouse in place (`None`: the playhead).
    pub fn zoom_timeline(&mut self, factor: f64, at: Option<Pixels>) {
        let (v0, span) = self.tl_view();
        let t = at.map_or(self.time.clamp(v0, v0 + span), |x| self.tl_time(x));
        let new = span * factor;
        self.set_tl_view(t - (t - v0) / span * new, new);
    }

    /// The zoom as a share of what's possible: 0 shows everything, 1 the closest view.
    pub fn zoom(&self) -> f64 {
        let max = (self.duration / 4.0).ln();
        if max <= 0.0 { 0.0 } else { ((self.duration / self.tl_view().1).ln() / max).clamp(0.0, 1.0) }
    }

    fn set_zoom(&mut self, share: f64) {
        let max = (self.duration / 4.0).ln().max(0.0);
        let span = self.duration / (share * max).exp();
        // Around the playhead, kept in the middle where possible.
        self.set_tl_view(self.time - span / 2.0, span);
    }

    pub fn pan_timeline(&mut self, share: f64) {
        let (v0, span) = self.tl_view();
        self.set_tl_view(v0 + span * share, span);
    }

    pub fn fit_timeline(&mut self) {
        self.tl_view = (0.0, 0.0);
    }

    fn tl_time(&self, x: Pixels) -> f64 {
        let (v0, span) = self.tl_view();
        v0 + self.frac("timeline", x) * span
    }

    /// Turns the page when playback runs out of the visible part.
    fn follow_playhead(&mut self) {
        let (v0, span) = self.tl_view();
        if !self.paused && self.tl_zoomed() && (self.time < v0 || self.time > v0 + span) {
            self.set_tl_view(self.time - span * 0.05, span);
        }
    }

    pub fn move_edge(&mut self, i: usize, end: bool, t: f64) {
        let d = self.duration;
        if let Some(g) = self.segs.get_mut(i) {
            if end {
                g.b = t.max(g.a + 0.2).min(d);
            } else {
                g.a = t.min(g.b - 0.2).max(0.0);
            }
        }
    }

    pub fn total_duration(&self) -> f64 {
        self.segs.iter().map(|g| (g.b - g.a).max(0.0)).sum()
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
        // The audio choice belongs to the recording, not the preset.
        let cur = &self.settings.adv;
        self.settings.adv = Adv { tracks: cur.tracks.clone(), mix: cur.mix, vols: cur.vols.clone(), ..adv };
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

    /// Length of the longest file this export makes.
    pub fn file_duration(&self) -> f64 {
        if self.merge || self.segs.len() < 2 {
            self.total_duration()
        } else {
            self.segs.iter().map(|g| g.b - g.a).fold(0.1, f64::max)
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

    fn measured(&self) -> Option<Need> {
        let (f, need) = self.need.as_ref()?;
        (Some(f) == self.footage().as_ref()).then_some(*need)?
    }

    /// The footage in the parts hasn't been looked at yet.
    pub fn unmeasured(&self) -> bool {
        self.need.as_ref().map(|(f, _)| f) != self.footage().as_ref()
    }

    /// While clipping, measures the selected footage so the dock can show the real resolution and
    /// quality. Waits until the selection has settled.
    pub fn sync_need(&mut self, cx: &mut Context<Self>) {
        if !self.clip_on || self.mode != Mode::Size || self.info.is_none() || self.drag.is_some() {
            return;
        }
        let Some(f) = self.footage() else { return };
        if self.need.as_ref().is_some_and(|(k, _)| *k == f) || self.need_task.as_ref().is_some_and(|(k, _)| *k == f) {
            return;
        }
        let req = self.build_request(cx);
        let key = f.clone();
        let task = cx.spawn(async move |this, cx| {
            cx.background_executor().timer(Duration::from_millis(700)).await;
            let need = backend::run(export::measure(req)).await;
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

    /// The name a clip of `p` gets from the template.
    pub fn automatic_name(&self, p: &str) -> String {
        let stem = crate::fmt::stem(p);
        let game = crate::fmt::recording(p, None).title;
        let n = self.settings.counters.get(&stem).copied().unwrap_or(0) + 1;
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
            Mode::Lossless => (0, 0.0),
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
        let name = req.name.clone();
        let label = if self.mode == Mode::Lossless { "lossless".to_string() } else { format!("NVENC {}", self.codec.label()) };
        let thumb = crate::fmt::nearest(&self.thumbs, self.segs[0].a + 1.0).map(|t| t.path.clone());
        let started = {
            let _g = backend::rt().enter();
            export::start(self.tx.clone(), &JOBS, req)
        };
        match started {
            Ok(id) => {
                self.jobs.retain(|j| j.ev.state == "running");
                self.jobs.push(JobView {
                    id,
                    name,
                    label,
                    thumb,
                    ev: JobEvent { id, state: "running".into(), phase: "starting".into(), ..Default::default() },
                });
                if self.name_input.read(cx).value().trim().is_empty() {
                    if let Some(p) = &self.path {
                        *self.settings.counters.entry(crate::fmt::stem(p)).or_insert(0) += 1;
                    }
                } else {
                    self.name_input.update(cx, |s, cx| s.set_value("", window, cx));
                }
                self.sheet_open = false;
                self.changed(cx);
            }
            Err(e) => self.toast(format!("Export failed to start: {e}"), true),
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

    pub fn open_dialog(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let rx = cx.prompt_for_paths(gpui::PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some("Open video".into()),
        });
        cx.spawn_in(window, async move |this, cx| {
            if let Ok(Ok(Some(paths))) = rx.await {
                if let Some(p) = paths.into_iter().next() {
                    let _ = this.update_in(cx, |this, window, cx| this.open_file(p.to_string_lossy().into_owned(), window, cx));
                }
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
        let anchor = self.probes.borrow().get(id).copied().unwrap_or_default();
        self.menu = Some(OpenMenu { id, anchor, opts, selected, on_pick });
    }

    pub fn close_menu(&mut self) {
        if let Some(m) = self.menu.take() {
            self.menu_closed = Some((m.id, Instant::now()));
        }
    }

    // ---------------------------------------------------------------- drags

    pub fn probe(&self, id: &str) -> Option<Bounds<Pixels>> {
        self.probes.borrow().get(id).copied()
    }

    fn frac(&self, id: &str, x: Pixels) -> f64 {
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
                self.move_edge(seg, end, t);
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
                self.move_segment(seg, t - grab);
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
        self.undo = None;
        if matches!(d, Drag::Seek | Drag::Timeline | Drag::Edge { .. } | Drag::Move { .. }) {
            self.scrubbing = false;
            // A click on a part goes to that moment.
            let t = match d {
                Drag::Move { seg, grab, moved: false, .. } => self.segs.get(seg).map_or(self.time, |g| g.a + grab),
                _ => self.time,
            };
            self.seek(t, true);
            // Parts are numbered and joined in the order they play.
            if let Some(g) = self.segs.get(self.act).copied() {
                self.segs.sort_by(|x, y| x.a.total_cmp(&y.a));
                self.act = self.segs.iter().position(|s| *s == g).unwrap_or(0);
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
        if k == "escape" {
            if self.drag.is_some() {
                self.cancel_drag(cx);
            } else if self.menu.is_some() {
                self.close_menu();
            } else if self.settings_open {
                self.settings_open = false;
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
        if self.settings_open || self.path.is_none() {
            return;
        }
        match k {
            "space" => self.toggle_pause(),
            "c" if !ctrl => self.set_clip_mode(!self.clip_on),
            "i" if self.clip_on => self.set_in(),
            "o" if self.clip_on => self.set_out(),
            "n" if self.clip_on => self.new_segment(),
            "delete" if self.clip_on => self.delete_segment(self.act),
            "e" if ctrl => {
                self.set_clip_mode(true);
                self.start_export(window, cx);
            }
            "e" => {
                self.set_clip_mode(true);
                self.sheet_open = self.clip_on;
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
                self.toast("Registered. Pick Clipdat for your video types in Windows Settings", false);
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

    pub fn video_ext_ok(p: &Path) -> bool {
        p.extension()
            .and_then(|e| e.to_str())
            .map(|e| util::VIDEO_EXT.contains(&e.to_ascii_lowercase().as_str()))
            .unwrap_or(false)
    }
}

#[cfg(test)]
mod tests {
    use super::{free_spot, Seg};

    #[test]
    fn new_parts_dont_overlap() {
        let segs = [Seg { a: 0.0, b: 30.0 }, Seg { a: 35.0, b: 45.0 }];
        assert_eq!(free_spot(&segs, 100.0, 180.0), Some(Seg { a: 100.0, b: 110.0 }));
        assert_eq!(free_spot(&segs, 5.0, 180.0), Some(Seg { a: 30.0, b: 35.0 }));
        assert_eq!(free_spot(&segs, 40.0, 180.0), Some(Seg { a: 45.0, b: 55.0 }));
        assert_eq!(free_spot(&[Seg { a: 0.0, b: 180.0 }], 50.0, 180.0), None);
        assert_eq!(free_spot(&[], 179.9, 180.0), Some(Seg { a: 178.0, b: 180.0 }));
    }
}
