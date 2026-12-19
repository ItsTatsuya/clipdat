//! The settings window: sections on the left, their options on the right.

use gpui::{div, prelude::*, rgb, AnyElement, Context, Div, MouseButton, SharedString};

use super::{
    anim::mix,
    app::{Clipdat, Opt, SettingsTab, Updater, TITLEBAR_H},
    dock::SIZES,
    theme::*,
    widgets::*,
};
use crate::{
    backend::{
        settings::{self, Codec, Mode, SegmentsPref},
        update,
        util,
    },
    fmt,
};

const SHAPES: [(&str, &str); 3] = [("src", "Original"), ("11", "1:1"), ("916", "9:16")];
/// Width of the dropdowns and text boxes.
const CONTROL_W: f32 = 230.;

const TABS: [(SettingsTab, &str, &str); 6] = [
    (SettingsTab::General, "General", "gear"),
    (SettingsTab::Playback, "Playback", "play"),
    (SettingsTab::Clips, "Clips", "scissors"),
    (SettingsTab::Files, "Files", "folder"),
    (SettingsTab::Keys, "Shortcuts", "kbd"),
    (SettingsTab::About, "About", "info"),
];

/// Options that belong together, under a small heading.
fn group(title: &'static str, rows: impl IntoIterator<Item = Div>) -> Div {
    div()
        .mb(px(22.))
        .when(!title.is_empty(), |d| d.child(div().mb(px(8.)).ml(px(4.)).text_size(tx(13.5)).text_color(text2()).child(title)))
        .child(
            div().rounded(px(17.)).bg(rgb(0x2a2a2c)).border_1().border_color(rgb(0x333336)).children(
                rows.into_iter().enumerate().map(|(i, r)| r.when(i > 0, |d| d.border_t_1().border_color(rgb(0x38383b)))),
            ),
        )
}

fn row(title: impl Into<SharedString>, hint: impl Into<SharedString>, control: impl IntoElement) -> Div {
    let hint: SharedString = hint.into();
    div()
        .min_h(px(60.))
        .px(px(16.))
        .py(px(9.))
        .flex()
        .items_center()
        .gap(px(18.))
        .child(
            div()
                .flex_1()
                .min_w(px(0.))
                .child(title.into())
                .when(!hint.is_empty(), |d| d.child(div().mt(px(1.)).text_size(tx(13.)).text_color(text3()).child(hint))),
        )
        .child(div().flex_none().child(control))
}

fn wide(control: impl IntoElement) -> Div {
    div().w(px(CONTROL_W)).child(control)
}

impl Clipdat {
    pub fn settings_modal(&mut self, cx: &mut Context<Self>) -> impl IntoElement {
        let tab = self.settings_tab;
        let e = self.settings_e;
        // The section fades in, and the picked look slides to its name.
        let pane = self.glide(("pane-in", tab as usize), if self.settings_tw.animating() { 1. } else { 0. }, 1., 200);
        let at = TABS.iter().position(|t| t.0 == tab).unwrap_or(0) as f32 * 45.;
        let at = self.glide("nav", at, at, 200);
        let title = TABS.iter().find(|t| t.0 == tab).map_or("", |t| t.1);
        div()
            .id("scrim")
            .absolute()
            .inset_0()
            .occlude()
            .bg(black().opacity(0.55 * e))
            .flex()
            .items_center()
            .justify_center()
            .p(px(20.))
            // Clear of the title bar: the window's buttons are drawn above this, and in a short
            // window Close would otherwise sit right on this panel's own close button.
            .pt(px(TITLEBAR_H))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _, _, cx| {
                    this.settings_open = false;
                    cx.notify();
                }),
            )
            .child(
                div()
                    .id("modal")
                    .occlude()
                    .relative()
                    .top(px(16. * (1. - e)))
                    .opacity(e)
                    .w(px(960.))
                    .h(px(690.))
                    .max_w_full()
                    .max_h_full()
                    .rounded(px(24.))
                    .shadow_lg()
                    .children(panel_face(24.))
                    .flex()
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .child(
                        div()
                            .relative()
                            .w(px(216.))
                            .flex_none()
                            .p(px(12.))
                            .border_r_1()
                            .border_color(line())
                            .flex()
                            .flex_col()
                            .gap(px(3.))
                            .child(div().px(px(12.)).pt(px(8.)).pb(px(14.)).text_size(tx(19.)).child("Settings"))
                            .child(div().relative().flex().flex_col().gap(px(3.)).child(div().absolute().top(px(at)).left_0().right_0().h(px(42.)).children(picked_face(14.))).children(TABS.into_iter().map(|(t, name, ic)| {
                                let on = tab == t;
                                let lit = self.glide(SharedString::from(format!("nav-{name}")), on as u8 as f32, on as u8 as f32, 160);
                                let h = self.hover(&name.into());
                                let color = mix(text2(), text(), lit.max(h));
                                div()
                                    .id(name)
                                    .relative()
                                    .h(px(42.))
                                    .px(px(12.))
                                    .flex()
                                    .items_center()
                                    .gap(px(11.))
                                    .rounded(px(14.))
                                    .cursor_pointer()
                                    .text_color(color)
                                    .bg(rgba_white(0x0c).opacity(h * (1. - lit)))
                                    .map(self.hoverable(name.into()))
                                    .child(div().child(icon(ic, 19., color)))
                                    .child(div().child(name))
                                    .on_click(cx.listener(move |this, _, _, cx| this.open_settings(t, cx)))
                            }))),
                    )
                    .child(
                        div()
                            .relative()
                            .flex_1()
                            .min_w(px(0.))
                            .flex()
                            .flex_col()
                            .child(
                                div()
                                    .flex_none()
                                    .h(px(62.))
                                    .pl(px(28.))
                                    .pr(px(14.))
                                    .flex()
                                    .items_center()
                                    .justify_between()
                                    .text_size(tx(19.))
                                    .child(title)
                                    .child(self.ib("settings-x", "x", 19., 36., cx, |this, _, _| this.settings_open = false).map(tip("Close", &["Esc"]))),
                            )
                            .child(
                                self.scroller(("pane", tab as usize), div().id(("pane", tab as usize)).flex_1().min_h(px(0.)).mb(px(12.)), div()
                                    .px(px(24.))
                                    .relative()
                                    .top(px(10. * (1. - pane)))
                                    .opacity(pane)
                                    .child(match tab {
                                        SettingsTab::General => self.tab_general(cx),
                                        SettingsTab::Playback => self.tab_playback(cx),
                                        SettingsTab::Clips => self.tab_clips(cx),
                                        SettingsTab::Files => self.tab_files(cx),
                                        SettingsTab::Keys => self.tab_keys(),
                                        SettingsTab::About => self.tab_about(cx),
                                    })),
                            ),
                    ),
            )
    }

    fn tab_general(&self, cx: &mut Context<Self>) -> Div {
        let s = &self.settings;
        div()
            .child(group(
                "Window",
                [
                    row("Keep on top of other windows", "", self.switch("on-top", s.on_top, cx, |t, v| {
                        t.settings.on_top = v;
                        t.apply_settings();
                    })),
                ],
            ))
            .child(group(
                "App",
                [
                    row(
                        "Default video player",
                        "Open videos with Clipdat when you double-click them",
                        self.button("make-default", None, "Make default…", false, cx, |this, _, cx| this.register_default(cx)),
                    ),
                    row(
                    "Reset all settings",
                    "Your folders, presets and layouts stay",
                    self.button("reset", None, if self.reset_armed { "Click again to reset" } else { "Reset…" }, false, cx, |this, w, cx| {
                        if std::mem::replace(&mut this.reset_armed, true) {
                            this.reset_armed = false;
                            this.reset_settings(w, cx);
                        }
                    }),
                    ),
                ],
            ))
    }

    fn tab_playback(&self, cx: &mut Context<Self>) -> Div {
        let s = &self.settings;
        let mut skips = vec![3.0, 5.0, 10.0, 15.0, 30.0];
        if !skips.contains(&s.skip) {
            skips.push(s.skip);
        }
        div()
            .child(group(
                "Opening and ending",
                [
                    row("Start playing right away", "When you open a recording", self.switch("autoplay", s.autoplay, cx, |t, v| t.settings.autoplay = v)),
                    row("Continue where I left off", "", self.switch("resume", s.resume, cx, |t, v| t.settings.resume = v)),
                    row("Play again at the end", "Otherwise it stops on the last frame", self.switch("repeat", s.repeat, cx, |t, v| {
                        t.settings.repeat = v;
                        t.apply_settings();
                    })),
                    row("Then play the next video", "From the same folder, or the files you opened together", self.switch("play-next", s.play_next, cx, |t, v| t.settings.play_next = v)),
                ],
            ))
            .child(group(
                "Controls",
                [
                    row(
                        "Skip back and ahead by",
                        "The arrow keys and the buttons next to play",
                        wide(self.dd("skip", skips.into_iter().map(|v| (v, Opt::new(format!("{v} seconds")))).collect(), s.skip, cx, |t, v| t.settings.skip = v)),
                    ),
                    row(
                        "Hide the controls after",
                        "While a video plays and the mouse rests",
                        wide(self.dd(
                            "autohide",
                            vec![(1500u64, Opt::new("1.5 seconds")), (2000, Opt::new("2 seconds")), (4000, Opt::new("4 seconds")), (0, Opt::new("Never"))],
                            s.auto_hide_ms,
                            cx,
                            |t, v| t.settings.auto_hide_ms = v,
                        )),
                    ),
                ],
            ))
            .child(group(
                "Video",
                [row(
                    "Hardware decoding",
                    "Only change this if videos stutter or show glitches",
                    wide(self.dd(
                        "hwdec",
                        vec![
                            ("auto-safe".to_string(), Opt::new("Automatic")),
                            ("nvdec".to_string(), Opt::new("NVDEC").desc("NVIDIA cards")),
                            ("d3d11va".to_string(), Opt::new("D3D11VA").desc("Every graphics card")),
                            ("no".to_string(), Opt::new("Off").desc("Uses the processor")),
                        ],
                        s.hwdec.clone(),
                        cx,
                        |t, v| {
                            t.settings.hwdec = v;
                            t.apply_settings();
                        },
                    )),
                )],
            ))
    }

    fn tab_clips(&self, cx: &mut Context<Self>) -> Div {
        let s = &self.settings;
        let secs = |v: f64| if v >= 60.0 { format!("{} minute{}", v / 60.0, if v > 60.0 { "s" } else { "" }) } else { format!("{v} seconds") };
        let mut limits = SIZES.to_vec();
        if !limits.contains(&s.custom_limit) {
            limits.push(s.custom_limit);
        }
        if !limits.contains(&s.default_limit) {
            limits.push(s.default_limit);
        }
        limits.sort_by(f64::total_cmp);
        let mut targets: Vec<((Mode, f64), Opt)> = limits.into_iter().map(|m| ((Mode::Size, m), Opt::new(format!("{m} MB")))).collect();
        targets.push(((Mode::Quality, 0.0), Opt::new("Best quality").desc("As big as it needs to be")));
        targets.push(((Mode::Lossless, 0.0), Opt::new("Original quality").desc("A straight copy, done in seconds")));
        targets.push(((Mode::Audio, 0.0), Opt::new("Audio only").desc("Just the sound, as MP3, M4A, WAV or FLAC")));
        let target = (s.default_mode, if s.default_mode == Mode::Size { s.default_limit } else { 0.0 });
        div()
            .child(group(
                "Every new clip starts with",
                [
                    row(
                        "Length",
                        "From where you are in the recording",
                        wide(self.dd("clip-secs", [10.0, 15.0, 30.0, 60.0, 120.0].map(|v| (v, Opt::new(secs(v)))).to_vec(), s.clip_secs, cx, |t, v| t.settings.clip_secs = v)),
                    ),
                    row(
                        "Size",
                        "",
                        wide(self.dd("def-target", targets, target, cx, |t, (mode, mb)| {
                            t.settings.default_mode = mode;
                            if mode == Mode::Size {
                                t.settings.default_limit = mb;
                            }
                        })),
                    ),
                    row("Custom size limit (MB)", "From 1 to 4000. Adds it to the list above", wide(text_box(&self.limit_input))),
                    row(
                        "Shape",
                        "",
                        self.seg(
                            "def-shape",
                            SHAPES.iter().position(|(v, _)| *v == s.shape).unwrap_or(0),
                            SHAPES.iter().enumerate().map(|(i, (_, l))| (i, (*l).into(), false)).collect(),
                            false,
                            cx,
                            |t, i| t.settings.shape = SHAPES[i].0.into(),
                        ),
                    ),
                    row(
                        "Format",
                        match s.default_codec {
                            Codec::H264 => "Plays everywhere",
                            Codec::Hevc => "Sharper, but many browsers and chat apps can't play it",
                            Codec::Av1 => "Sharper, but older phones can't play it",
                        },
                        self.seg("def-codec", s.default_codec, Codec::ALL.map(|c| (c, c.label().into(), false)).to_vec(), false, cx, |t, v| t.settings.default_codec = v),
                    ),
                    row(
                        "Several parts",
                        "",
                        self.seg(
                            "def-segs",
                            s.segments != SegmentsPref::Separate,
                            vec![(true, "Join into one".into(), false), (false, "Separate files".into(), false)],
                            false,
                            cx,
                            |t, join| t.settings.segments = if join { SegmentsPref::Merge } else { SegmentsPref::Separate },
                        ),
                    ),
                ],
            ))
            .child(group(
                "When a clip is done",
                [
                    row("Copy it to the clipboard", "Paste it into a chat with Ctrl+V", self.switch("set-copy", s.copy_clipboard, cx, |t, v| t.settings.copy_clipboard = v)),
                    row("Show it in its folder", "", self.switch("set-reveal", s.reveal, cx, |t, v| t.settings.reveal = v)),
                    row("Play a sound", "", self.switch("set-sound", s.done_sound, cx, |t, v| {
                        t.settings.done_sound = v;
                        if v {
                            util::play_done_sound();
                        }
                    })),
                ],
            ))
            .child(group(
                "Encoder options",
                [
                    row("Always show them", "Opens \"More options\" in the clip options", self.switch("set-adv", s.adv_open, cx, |t, v| t.settings.adv_open = v)),
                    row("Show the FFmpeg command", "At the bottom of \"More options\"", self.switch("set-cmd", s.show_command, cx, |t, v| t.settings.show_command = v)),
                ],
            ))
    }

    fn tab_files(&self, cx: &mut Context<Self>) -> Div {
        let s = &self.settings;
        let recordings = s.recordings_folder();
        let clips = std::path::PathBuf::from(&s.output_dir);
        let folder_buttons = |open: &'static str, change: &'static str, path: std::path::PathBuf, clips: bool, cx: &mut Context<Self>| {
            div()
                .flex()
                .gap(px(8.))
                .child(
                    self.button(open, Some("folder"), "", false, cx, move |this, _, _| {
                        if path.is_dir() {
                            util::open_folder(&path);
                        } else {
                            this.toast("That folder doesn't exist yet. The first clip makes it", false);
                        }
                    })
                    .map(tip("Open in Explorer", &[])),
                )
                .child(self.button(change, None, "Change…", false, cx, move |this, w, cx| if clips { this.choose_output_dir(w, cx) } else { this.choose_recordings_dir(w, cx) }))
        };
        let sample = self.path.clone().or_else(|| self.recents.first().map(|r| r.path.clone())).unwrap_or_else(|| "Recording.mp4".into());
        let tokens = [("{name}", "Recording's name"), ("{game}", "Game"), ("{n}", "Number"), ("{date}", "Date"), ("{time}", "Time")];
        let space = match self.cache_size {
            None => "Counting…".to_string(),
            Some(b) => format!("{} MB of pictures and waveforms, made again when needed", fmt::mb(b as f64 / 1e6)),
        };
        div()
            .child(group(
                "Folders",
                [
                    row("Recordings", recordings.to_string_lossy().into_owned(), folder_buttons("rec-open", "rec-change", recordings, false, cx)),
                    row("Clips", s.output_dir.clone(), folder_buttons("out-open", "out-change", clips, true, cx)),
                ],
            ))
            .child(group(
                "Names of clips",
                [
                    div()
                        .p(px(16.))
                        .child(text_box(&self.template_input))
                        .child(div().mt(px(10.)).flex().flex_wrap().gap(px(7.)).children(tokens.into_iter().map(|(t, what)| {
                            div()
                                .id(t)
                                .map(self.hoverable(t.into()))
                                .relative()
                                .h(px(32.))
                                .px(px(12.))
                                .flex()
                                .items_center()
                                .gap(px(6.))
                                .cursor_pointer()
                                .text_size(tx(13.5))
                                .children(btn_face(12., self.hover(&t.into())))
                                .child(div().child(icon("plus", 14., text2())))
                                .child(div().child(what))
                                .on_click(cx.listener(move |this, _, w, cx| {
                                    let mut v = this.settings.name_template.clone();
                                    if !v.is_empty() && !v.ends_with([' ', '_', '-']) {
                                        v.push('_');
                                    }
                                    v.push_str(t);
                                    this.set_template(v, w, cx);
                                }))
                        })))
                        .child(div().mt(px(11.)).text_size(tx(13.)).text_color(text3()).child(format!("Looks like: {}.mp4", self.automatic_name(&sample)))),
                ],
            ))
            .child(group(
                "Storage",
                [row(
                    "Thumbnails",
                    space,
                    self.button("cache-clear", None, "Clear", false, cx, |this, _, cx| {
                        this.measure_cache(true, cx);
                        this.toast("Thumbnails cleared", false);
                    }),
                )],
            ))
    }

    fn tab_keys(&self) -> Div {
        type Keys = [(&'static str, &'static [&'static str])];
        let playing: &Keys = &[
            ("Play or pause", &["Space"]),
            ("Skip back or ahead", &["←", "→"]),
            ("Skip 1 second", &["Shift", "← →"]),
            ("Frame by frame (also , and .)", &["Z", "X"]),
            ("Slower, faster, normal speed", &["[", "]", "\\"]),
            ("Start or end", &["Home", "End"]),
            ("Volume", &["↑", "↓"]),
            ("Mute", &["M"]),
            ("Next video", &["Shift", "N"]),
            ("Previous video", &["Shift", "P"]),
            ("Fullscreen", &["F"]),
            ("Details of the video", &["I"]),
        ];
        let clipping: &Keys = &[
            ("Clip mode on or off", &["C"]),
            ("Set start, set end", &["A", "D"]),
            ("Go to the part's start, end", &["Shift", "A", "D"]),
            ("Play the part over and over", &["R"]),
            ("Add a part", &["N"]),
            ("Remove the part", &["Del"]),
            ("Undo, redo", &["Ctrl", "Z", "Y"]),
            ("Zoom the timeline", &["+", "-"]),
            ("Show the whole recording", &["0"]),
            ("Move the timeline", &["Shift", "Scroll"]),
            ("Options", &["E"]),
            ("Export", &["Ctrl", "E"]),
        ];
        let editor: &Keys = &[
            ("Undo, redo", &["Ctrl", "Z", "Y"]),
            ("Grid", &["G"]),
            ("Remove the picked piece", &["Del"]),
            ("Finish tracing an outline", &["Enter"]),
            ("Move straight, keep the shape", &["Shift"]),
            ("Size around the middle", &["Alt"]),
            ("Place without snapping", &["Ctrl"]),
        ];
        let app: &Keys = &[("Open a file", &["Ctrl", "O"]), ("Settings", &["Ctrl", ","]), ("Cancel a drag, close, go back", &["Esc"])];
        let list = |title: &'static str, keys: &Keys| {
            group(
                title,
                keys.iter().map(|(what, caps)| {
                    div()
                        .h(px(42.))
                        .px(px(14.))
                        .flex()
                        .items_center()
                        .justify_between()
                        .gap(px(8.))
                        .child(div().min_w(px(0.)).overflow_hidden().whitespace_nowrap().text_ellipsis().child(*what))
                        .child(div().flex().flex_none().gap(px(4.)).children(caps.iter().map(|k| key_cap(k))))
                }),
            )
        };
        div()
            .child(div().flex().gap(px(16.)).child(list("Playing", playing).flex_1().min_w(px(0.))).child(list("Clipping", clipping).flex_1().min_w(px(0.))))
            .child(div().flex().gap(px(16.)).child(list("Layout editor", editor).flex_1().min_w(px(0.))).child(list("Everywhere", app).flex_1().min_w(px(0.))))
    }

    fn tab_about(&self, cx: &mut Context<Self>) -> Div {
        let cards: Vec<Div> = match &self.gpu {
            None => vec![row("Looking for graphics cards…", "", div())],
            Some(info) => info
                .adapters
                .iter()
                .map(|name| {
                    let lower = name.to_lowercase();
                    let vendor = if lower.contains("nvidia") { "nvenc" } else { "-" };
                    let formats: Vec<&str> = Codec::ALL.iter().filter(|c| info.encoders.contains(&format!("{}_{vendor}", c.id()))).map(|c| c.label()).collect();
                    let (hint, state): (String, AnyElement) = if formats.is_empty() {
                        ("Clips are made with NVIDIA cards only".into(), div().text_color(text3()).child("Not used").into_any_element())
                    } else {
                        (format!("Makes {}", formats.join(", ")), div().flex().items_center().gap(px(7.)).child(icon("check", 18., text())).child("Ready").into_any_element())
                    };
                    row(name.clone(), hint, state)
                })
                .collect(),
        };
        div()
            .child(
                div()
                    .mb(px(22.))
                    .px(px(4.))
                    .py(px(8.))
                    .flex()
                    .items_center()
                    .gap(px(16.))
                    .child(logo(60.))
                    .child(
                        div()
                            .child(div().text_size(tx(22.)).line_height(tx(28.)).child(crate::channel::NAME))
                            .child(div().text_color(text2()).child(format!("Version {}", crate::channel::VERSION))),
                    )
                    .child(div().flex_1())
                    .child(self.button("releases", None, "All versions", false, cx, |_, _, cx| cx.open_url(update::RELEASES)).map(tip("Opens GitHub in your browser", &[]))),
            )
            .child(group(
                "Updates",
                [
                    match self.update_label() {
                        Some((label, hint)) => row(label.clone(), hint, {
                            let action = match &self.updater {
                                Updater::Available(_) if update::installed() => "Download",
                                Updater::Available(_) => "Open page",
                                Updater::Ready(_, _, false) => "Restart",
                                _ => "",
                            };
                            div().when(!action.is_empty(), |d| d.child(self.button("update-go", None, action, true, cx, |this, _, cx| this.next_update_step(cx))))
                        }),
                        None => row(
                            "New versions",
                            match self.updater {
                                Updater::Checking => "Checking…",
                                Updater::Idle(t) => t,
                                _ => "",
                            },
                            self.button("update-check", None, "Check now", false, cx, |this, _, cx| this.check_update(true, cx)),
                        ),
                    },
                    row("Check once a day", "Asks GitHub when Clipdat starts", self.switch("check-updates", self.settings.check_updates, cx, |t, v| t.settings.check_updates = v)),
                ],
            ))
            .child(group("Graphics card", cards))
            .child(group(
                "",
                [row(
                    "Settings file",
                    "Copy it to take your settings to another computer",
                    self.button("data", Some("folder"), "Show", false, cx, |_, _, _| util::open_folder(&settings::folder())),
                )],
            ))
    }
}
