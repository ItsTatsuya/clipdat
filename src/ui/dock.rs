//! Clip mode: transport, the timeline with its parts and waveforms, and the size / export row.

use std::sync::Arc;

use gpui::{
    canvas, div, fill, img, point, prelude::*, px as raw, rgb, size, AnyElement, Bounds, Context, Div, MouseButton, MouseDownEvent,
    MouseMoveEvent, ObjectFit, ScrollEvent, SharedString, Stateful, Window,
};

use super::{
    anim::mix,
    app::{Clipdat, Drag, Opt, LANES_GAP, LANE_H},
    parts::Seg,
    still::Still,
    theme::*,
    widgets::*,
};
use crate::{
    backend::{export, settings::Mode},
    fmt,
    planner::Look,
};

/// The ruler above the film strip, and the strip.
pub const RULER_H: f32 = 22.0;
const STRIP_H: f32 = 58.0;
const TILE_W: f32 = STRIP_H * 16.0 / 9.0;
const HANDLE_W: f32 = 12.0;
/// The column with the track names.
const LABELS_W: f32 = 152.0;
/// The overview bar under the timeline, for moving along it while zoomed in.
pub const NAV_H: f32 = 16.0;

pub const SIZES: [f64; 4] = [10.0, 20.0, 50.0, 500.0];
/// Id of the "Keep last" menu of a narrow dock.
pub const KEEP_MENU: &str = "keep-last";

/// 01:23.4, for the flags on the ruler.
fn tenths(t: f64) -> String {
    let mut s = fmt::long(t);
    s.pop();
    s
}

impl Clipdat {
    pub fn dock(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let w = un(window.viewport_size().width);
        div()
            .id("dock")
            .occlude()
            .relative()
            .size_full()
            .children(panel_face(20.))
            .child(
                div()
                    .absolute()
                    .inset_0()
                    .flex()
                    .flex_col()
                    .child(self.transport(w, cx))
                    .child(
                        div()
                            .flex_1()
                            .min_h(px(0.))
                            .px(px(14.))
                            .pt(px(10.))
                            .flex()
                            .child(self.labels(cx))
                            .child(div().flex_1().min_w(px(0.)).flex().flex_col().child(self.timeline(window, cx)).child(self.tl_nav(cx))),
                    )
                    .child(self.export_row(w, cx)),
            )
    }

    fn transport(&self, w: f32, cx: &mut Context<Self>) -> Div {
        // Narrow windows lose the hints first, then the words. When the row still doesn't fit (the
        // gap before "Keep last" is gone), the three "Keep last" buttons become one menu, and only
        // then do the buttons that have a key of their own go. Each comes back once the gap has
        // room for it again.
        let (keys, total, words) = (w >= 1500., w >= 1400., w >= 1170.);
        // What going one step back gives back: the frame and part buttons, or two "Keep last" buttons.
        const BACK: [f32; 3] = [0., 110., 4. * (34. + 9.)];
        let mut fit = self.dock_fit.get();
        match self.probe("dock-gap").map(|b| un(b.size.width)) {
            Some(gap) if gap <= 2. && fit < 2 => fit += 1,
            Some(gap) if fit > 0 && gap > BACK[fit as usize] + 12. => fit -= 1,
            _ => {}
        }
        self.dock_fit.set(fit);
        let (extra, one_last) = (fit < 2, fit >= 1);
        let cut = |id: &'static str, ic: &'static str, label: &'static str, key: &'static str, hint: &'static str, cx: &mut Context<Self>, on: fn(&mut Clipdat)| {
            self.button(id, Some(ic), if words { label } else { "" }, false, cx, move |this, _, _| on(this))
                .when(keys, |d| d.child(key_cap(key).mr(px(-4.))))
                .map(tip(hint, match key {
                    "A" => &["A"],
                    "D" => &["D"],
                    _ => &["N"],
                }))
        };
        let last = |id: &'static str, label: &'static str, secs: f64, cx: &mut Context<Self>| {
            self.button(id, None, label, false, cx, move |this, _, _| this.clip_last(secs)).px(px(13.)).map(tip(format!("Clip the last {label} of the recording"), &[]))
        };
        div()
            .flex_none()
            .px(px(14.))
            .pt(px(12.))
            .flex()
            .items_center()
            .gap(px(9.))
            .overflow_hidden()
            .when(extra, |d| d.child(self.button("pf", Some("stepb"), "", false, cx, |this, _, _| this.frame_step(false)).map(tip("One frame back", &["Z"]))))
            .child(self.play_button("dpp", cx))
            .when(extra, |d| d.child(self.button("nf", Some("stepf"), "", false, cx, |this, _, _| this.frame_step(true)).map(tip("One frame ahead", &["X"]))))
            .child(
                div()
                    .ml(px(8.))
                    .mr(px(8.))
                    .flex()
                    .items_baseline()
                    .gap(px(6.))
                    .whitespace_nowrap()
                    .font_features(tnum())
                    .child(
                        div()
                            .relative()
                            .text_size(tx(19.))
                            // Only its place, while the live layer draws it.
                            .child(div().when(self.layered, |d| d.opacity(0.)).child(fmt::long(self.time)))
                            .child(self.probe_box("dock-clock")),
                    )
                    .when(total, |d| d.child(div().text_color(text3()).child(format!("/ {}", fmt::long(self.duration))))),
            )
            .when(total, |d| d.child(vline(24.).mr(px(6.))))
            .child(cut("in", "in", "Set start", "A", "Start this part at the playhead", cx, |t| t.set_in()))
            .child(cut("out", "out", "Set end", "D", "End this part at the playhead", cx, |t| t.set_out()))
            .when(extra, |d| {
                d.child(self.button("pstart", Some("prev"), "", false, cx, |this, _, _| this.go_to_part(false)).map(tip("Go to this part's start", &["Shift", "A"])))
                    .child(self.button("pend", Some("next"), "", false, cx, |this, _, _| this.go_to_part(true)).map(tip("Go to this part's end", &["Shift", "D"])))
            })
            .child(
                self.button("ploop", Some("loop"), "", self.loop_part, cx, |this, _, _| this.toggle_loop())
                    .map(tip(if self.loop_part { "Stop looping this part" } else { "Play this part over and over" }, &["R"])),
            )
            .child({
                let speed = self.speed();
                let off = (speed - 1.0).abs() > 1e-3;
                let fixed = self.mode == Mode::Lossless;
                self.button("speed", None, super::app::fmt_speed(speed), off, cx, move |this, _, _| {
                    if fixed {
                        return this.osd("Original quality keeps the recording's speed");
                    }
                    let now = this.speed();
                    let at = super::app::SPEEDS.iter().position(|s| (s - now).abs() < 1e-3).unwrap_or(3);
                    let opts = super::app::SPEEDS
                        .iter()
                        .map(|s| {
                            let o = Opt::new(super::app::fmt_speed(*s));
                            match *s {
                                v if v < 1.0 => o.desc("Slow motion"),
                                v if v > 1.0 => o.desc("Sped up"),
                                _ => o.desc("As recorded"),
                            }
                        })
                        .collect();
                    this.open_menu("speed", opts, at, std::rc::Rc::new(|this, i, _, cx| {
                        this.set_speed(super::app::SPEEDS[i]);
                        cx.notify();
                    }));
                })
                .px(px(12.))
                // Where its menu opens.
                .child(self.probe_el("speed"))
                .when(fixed, |d| d.opacity(0.4))
                .when(!self.menu.as_ref().is_some_and(|m| m.id == "speed"), |d| {
                    d.map(tip(if fixed { "Original quality keeps the recording's speed" } else { "How fast the clip plays. The sound keeps its pitch" }, &["[", "]"]))
                })
            })
            .child(cut("seg", "plus", "Add part", "N", "Add another part of the recording to the clip", cx, |t| t.new_segment()))
            .child(div().relative().flex_1().min_w(px(0.)).h(px(10.)).child(self.probe_box("dock-gap")))
            .when(total && !one_last, |d| d.child(div().mr(px(4.)).whitespace_nowrap().text_color(text2()).child("Keep last")))
            .when(!one_last, |d| d.child(last("l15", "15 s", 15., cx)).child(last("l30", "30 s", 30., cx)).child(last("l60", "1 min", 60., cx)))
            .when(one_last, |d| d.child(self.keep_last_menu(cx)))
            .when(total, |d| d.child(vline(24.).mx(px(6.))))
            .child(self.button("dclose", Some("down"), "", false, cx, |this, _, _| this.set_clip_mode(false)).map(tip("Back to watching", &["C"])))
    }

    /// "Keep last" as one button with a menu, for a narrow window.
    fn keep_last_menu(&self, cx: &mut Context<Self>) -> Stateful<Div> {
        let open = self.menu.as_ref().is_some_and(|m| m.id == KEEP_MENU);
        self.button(KEEP_MENU, None, "Keep last", false, cx, |this, _, cx| {
            if this.menu.as_ref().is_some_and(|m| m.id == KEEP_MENU) {
                this.close_menu();
                return;
            }
            const LAST: [(f64, &str); 3] = [(15., "15 s"), (30., "30 s"), (60., "1 min")];
            let opts = LAST.iter().map(|(_, l)| Opt::new(*l)).collect();
            this.open_menu(KEEP_MENU, opts, usize::MAX, std::rc::Rc::new(|this, i, _, cx| {
                this.clip_last(LAST[i].0);
                cx.notify();
            }));
            cx.notify();
        })
        .pr(px(9.))
        .child(chevron(self.glide("keep-open", 0., open as u8 as f32, 160)))
        .child(self.probe_el(KEEP_MENU))
        .when(!open, |d| d.map(tip("Clip the last moments of the recording", &[])))
    }

    /// Zoom, and a checkbox next to every waveform.
    fn labels(&self, cx: &mut Context<Self>) -> Div {
        let n = self.audio_track_count();
        let picked = self.settings.adv.picked_tracks(n);
        div()
            .w(px(LABELS_W))
            .flex_none()
            .pr(px(12.))
            .flex()
            .flex_col()
            .child(
                div()
                    .mt(px(RULER_H))
                    .h(px(STRIP_H))
                    .flex_none()
                    .flex()
                    .flex_col()
                    .justify_center()
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(6.))
                            .gap(px(2.))
                            .child(self.ib("zout", "minus", 17., 26., cx, |this, _, _| this.zoom_timeline(2.0, None)).map(tip("Zoom out. 0 shows the whole recording", &["-"])))
                            .child(div().flex_1().child(self.slider("zoom", self.zoom() as f32, Drag::Zoom, cx)))
                            .child(self.ib("zin", "plus", 17., 26., cx, |this, _, _| this.zoom_timeline(0.5, None)).map(tip("Zoom in. Scroll on the timeline works too", &["+"]))),
                    )
                    // Without room for waveforms the tracks are in a menu.
                    .when(self.lanes == 0 && n > 0, |d| d.child(div().ml(px(-6.)).child(self.audio_button(cx).h(px(30.)).max_w(px(LABELS_W - 8.))))),
            )
            .when(self.lanes > 0, |d| {
                d.child(div().h(px(LANES_GAP + 2.))).children((0..self.lanes).map(|i| self.track_check("lane-trk", i, picked.contains(&i), 17., cx).h(px(LANE_H)).flex_none()))
            })
    }

    /// Sizes and qualities in one control. `None` in the label position is a divider.
    fn targets(&self) -> Vec<((Mode, f64), SharedString)> {
        let mut v: Vec<((Mode, f64), SharedString)> = SIZES.iter().map(|m| ((Mode::Size, *m), format!("{m} MB").into())).collect();
        if !SIZES.contains(&self.mb) {
            v.push(((Mode::Size, self.mb), format!("{} MB", self.mb).into()));
        }
        v.push(((Mode::Quality, 0.0), "Best quality".into()));
        v.push(((Mode::Lossless, 0.0), "Original quality".into()));
        v.push(((Mode::Audio, 0.0), "Audio only".into()));
        v
    }

    fn export_row(&self, w: f32, cx: &mut Context<Self>) -> Div {
        let target = (self.mode, if self.mode == Mode::Size { self.mb } else { 0.0 });
        let set = |this: &mut Clipdat, (mode, mb): (Mode, f64)| {
            this.mode = mode;
            if mode == Mode::Audio && this.settings.adv.acodec == "none" {
                // Only sound, and none of it: that was about the last clip.
                this.settings.adv.acodec = export::Adv::default().acodec;
            }
            if mode == Mode::Size {
                this.mb = mb;
            }
            // Play at the speed the export will have: an original-quality one keeps the recording's.
            let speed = this.speed();
            this.mpv_set("speed", serde_json::json!(speed));
        };
        let files = if self.merge { 1 } else { self.segs.len() };
        let secs = self.total_duration();
        let label = if files > 1 {
            format!("Export {files} files")
        } else if secs < 10. {
            format!("Export {secs:.1} s")
        } else {
            format!("Export {} s", secs.round())
        };
        let ready = self.mode != Mode::Size || self.plan().ok;
        div()
            .flex_none()
            .h(px(64.))
            .px(px(14.))
            .border_t_1()
            .border_color(line())
            .flex()
            .items_center()
            .gap(px(12.))
            .child(if w >= 1180. {
                let silent = self.audio_track_count() == 0;
                let mut opts: Vec<_> = self.targets().into_iter().map(|(v, l)| (v, l, v.0 == Mode::Audio && silent)).collect();
                opts.insert(opts.len() - 3, ((Mode::Size, -1.0), "".into(), false));
                self.seg("target", target, opts, false, cx, set).into_any_element()
            } else {
                let silent = self.audio_track_count() == 0;
                let items = self.targets().into_iter().map(|(v, l)| (v, Opt::new(l).disabled_if(v.0 == Mode::Audio && silent, "This video has no sound"))).collect();
                div().w(px(150.)).flex_none().child(self.dd("target-dd", items, target, cx, set)).into_any_element()
            })
            .when(self.mode == Mode::Quality, |d| {
                d.child(
                    div()
                        .w(px(if w >= 1300. { 170. } else { 110. }))
                        .flex_none()
                        .flex()
                        .items_center()
                        .gap(px(12.))
                        .child(self.slider("quality", (self.quality / 100.0) as f32, Drag::Quality, cx))
                        .child(badge(format!("{:.0}", self.quality))),
                )
            })
            .child(div().flex_1().min_w(px(0.)).overflow_hidden().child(self.verdict(w >= 960.)))
            .child(
                self.button("opts", Some("tune"), if w >= 960. { "Options" } else { "" }, false, cx, |this, _, _| this.open_sheet(!this.sheet_open))
                    .map(tip("Format, sound, file name and more", &["E"])),
            )
            .child(
                self.button("go", Some("export"), label, true, cx, |this, w, cx| this.start_export(w, cx))
                    .font_features(tnum())
                    .when(!ready, |d| d.opacity(0.45))
                    .map(tip("Export with these options", &["Ctrl", "E"])),
            )
    }

    /// What the export will look like: resolution, a four-step rating and a word or a size.
    fn verdict(&self, words: bool) -> AnyElement {
        let warn = |t: String| note("warn", text(), t).text_size(tx(14.)).whitespace_nowrap().into_any_element();
        let plan = self.plan();
        if self.mode == Mode::Size && !plan.ok {
            return warn(format!("Too long for {} MB", self.mb));
        }
        if !self.keyframes.is_empty() {
            let off = |i: usize| self.segs.get(i).filter(|_| self.snaps_to_keyframe(i)).map_or(0.0, |g| g.a - self.keyframe_before(g.a));
            // The picked part first, then any other.
            if let Some(i) = std::iter::once(self.act).chain(0..self.segs.len()).find(|i| off(*i) > 0.05) {
                return warn(format!("When joined, part {} starts {:.1} s earlier", i + 1, off(i)));
            }
        }
        let src = self.info.as_ref().map_or(1080, |i| i.height);
        let about = format!("About {} MB", fmt::mb(self.estimate_mb()));
        if self.mode == Mode::Audio {
            // A short clip's sound is far below a megabyte.
            let mb = self.estimate_mb();
            let about = if mb < 1.0 { format!("About {} KB", ((mb * 1000.0).round() as u64).max(1)) } else { about };
            let format = export::AUDIO_FORMATS.iter().find(|f| f.0 == self.settings.adv.audio_format).map_or("mp3", |f| f.1).to_uppercase();
            return div()
                .ml(px(8.))
                .flex()
                .items_center()
                .gap(px(11.))
                .whitespace_nowrap()
                .font_features(tnum())
                .child(icon("lanes", 19., text2()))
                .child(format)
                .when(words, |d| d.child(div().text_color(text2()).child(about)))
                .into_any_element();
        }
        let (height, steps, word) = match self.mode {
            Mode::Size if self.unmeasured() => return div().ml(px(8.)).whitespace_nowrap().text_color(text3()).child("Checking quality…").into_any_element(),
            Mode::Size => {
                let (steps, word) = match self.forecast().map(|f| f.0) {
                    Some(Look::Excellent) => (4, "Excellent"),
                    Some(Look::Good) => (3, "Good"),
                    Some(Look::Fair) => (2, "Fair"),
                    Some(Look::Rough) => (1, "Rough"),
                    None => (0, ""),
                };
                (plan.height, steps, word.to_string())
            }
            Mode::Quality => {
                let steps = if self.quality > 84. { 4 } else if self.quality > 59. { 3 } else if self.quality > 30. { 2 } else { 1 };
                (if self.q_res > 0 { self.q_res } else { src }, steps, about)
            }
            Mode::Lossless => (src, 4, about),
            Mode::Audio => unreachable!("handled above"),
        };
        let color = if steps == 1 { red() } else { white() };
        div()
            .ml(px(8.))
            .flex()
            .items_center()
            .gap(px(11.))
            .whitespace_nowrap()
            .font_features(tnum())
            .child(format!("{height}p"))
            .child(div().flex().gap(px(4.)).children((0..4).map(|i| div().w(px(16.)).h(px(5.)).rounded(px(2.5)).bg(if i < steps { color } else { rgb(0x3a3a3e).into() }))))
            .when(words, |d| d.child(div().text_color(text2()).child(word)))
            .into_any_element()
    }

    /// The clip's shape, next to the video.
    pub fn shape_switch(&self, cx: &mut Context<Self>) -> AnyElement {
        let Some(i) = self.info.as_ref().filter(|_| self.mode != Mode::Audio) else { return div().into_any_element() };
        // An original-quality export keeps the whole picture; picking a shape moves it to Best quality.
        let lossless = self.mode == Mode::Lossless;
        let (_, top, bottom) = self.video_inset();
        // Phone videos are upright already.
        let (w, h) = if i.rotated { (i.height, i.width) } else { (i.width, i.height) };
        // A standard shape is named; anything else is just the whole picture.
        let full = ratio_name(w, h).unwrap_or("Full");
        // A crop to the shape the video already has would change nothing, so it isn't offered twice.
        let shown: Vec<_> = [
            ("src", full, "The whole picture"),
            ("11", "1:1", "Square, from the middle"),
            ("916", "9:16", "Upright for phones, from the middle"),
            ("hud", "HUD", "Layouts: the gameplay with the kill feed, scoreboard or minimap placed on top"),
        ]
        .into_iter()
        .filter(|(v, l, _)| *v == "src" || *l != full)
        .collect();
        // A layout is a shape of its own here.
        let mut current = if lossless {
            "src".to_string()
        } else if self.settings.adv.layout.is_some() {
            "hud".to_string()
        } else {
            self.settings.adv.crop.clone()
        };
        if !shown.iter().any(|(v, _, _)| *v == current) {
            current = "src".into();
        }
        // Where the picked one is, as laid out last time: the pill sits exactly on it.
        let at = shown.iter().position(|(v, _, _)| *v == current).and_then(|i| Some((self.probe("shape")?, self.probe(("shape-item", i))?)));
        let at = at.map(|(all, b)| {
            let y = un(b.origin.y - all.origin.y);
            self.glide("shape-at", y, y, 190)
        });
        div()
            .absolute()
            .top(px(top))
            .bottom(px(bottom))
            .left(px(34.))
            .flex()
            .items_center()
            .opacity(self.clip_e)
            .child(
                div()
                    .id("shape")
                    .occlude()
                    .relative()
                    .p(px(4.))
                    .flex()
                    .flex_col()
                    .gap(px(2.))
                    .children(panel_face(19.))
                    .child(self.probe_box("shape"))
                    .when_some(at, |d, y| d.child(div().absolute().top(px(y)).left(px(4.)).w(px(54.)).h(px(36.)).rounded(px(15.)).bg(rgb(0x46454b))))
                    .children(shown.into_iter().enumerate().map(|(i, (v, l, hint))| {
                        // Straight from what's picked, so no label is left lit by an earlier pick.
                        let on = (current == v) as u8 as f32;
                        div()
                            .id(v)
                            .relative()
                            .w(px(54.))
                            .h(px(36.))
                            .rounded(px(15.))
                            .flex()
                            .items_center()
                            .justify_center()
                            .text_size(tx(14.))
                            .text_color(mix(text2(), text(), on))
                            .cursor_pointer()
                            .hover(|s| s.text_color(text()))
                            .child(self.probe_box(("shape-item", i)))
                            .child(l)
                            .on_click(cx.listener(move |this, _, _, cx| {
                                if v == "hud" {
                                    this.layout_menu = !this.layout_menu;
                                    this.layout_del = None;
                                    cx.notify();
                                    return;
                                }
                                this.layout_menu = false;
                                this.pick_shape(v);
                                this.changed(cx);
                            }))
                            .when(!(v == "hud" && self.layout_menu), |d| d.map(tip(hint, &[])))
                    })),
            )
            .into_any_element()
    }

    fn timeline(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let bounds = self.probe("timeline");
        let width = bounds.map(|b| un(b.size.width)).unwrap_or(0.0);
        let (v0, span) = self.tl_view();
        // Positions in the visible part. Not clamped: what's outside is cut off.
        let x_of = |t: f64| ((t - v0) / span) as f32 * width;
        let lanes_top = RULER_H + STRIP_H + LANES_GAP + 3.0;
        let total_h = if self.lanes > 0 { lanes_top + self.lanes as f32 * LANE_H - 5.0 } else { RULER_H + STRIP_H };

        let hover = self.hover_line().filter(|_| !self.layered);
        div()
            .id("timeline")
            .relative()
            .w_full()
            .flex_none()
            .h(px(total_h))
            .cursor_pointer()
            .child(self.probe_el("timeline"))
            .when(width > 0., |el| {
                el.child(self.ruler(width, v0, span))
                    .child(
                        // Everything that scrolls, cut off at the ends.
                        div()
                            .absolute()
                            .top(px(RULER_H))
                            .left_0()
                            .right_0()
                            .h(px(total_h - RULER_H))
                            .overflow_hidden()
                            .child(self.film(width, v0, span, window, cx))
                            .when(self.lanes > 0, |d| d.child(self.waveforms(lanes_top - RULER_H, v0, span)))
                            .children(self.segs.iter().enumerate().map(|(i, g)| self.part(i, x_of(g.a), x_of(g.b), g.b - g.a, width, total_h - RULER_H, cx))),
                    )
                    .children(self.flags(width, &x_of))
                    .when_some(hover, |el, x| el.child(div().absolute().top(px(RULER_H)).h(px(total_h - RULER_H)).left(px(x)).w(px(1.)).bg(rgba_white(0x60))))
                    .when(!self.layered && (-1.0..=width + 1.0).contains(&x_of(self.time)), |el| {
                        el.child(div().absolute().top(px(8.)).h(px(total_h - 8.)).left(px(x_of(self.time) - 1.)).w(px(2.)).rounded(px(1.)).bg(red()))
                    })
                    .when_some(hover, |el, x| {
                        let e = self.glide("tl-preview", 0., 1., 130);
                        el.child(self.preview(x, width, v0 + (x / width) as f64 * span, total_h - RULER_H + 2. + 6. * e).opacity(e))
                    })
            })
            .on_scroll(cx.listener(|this, ev: &ScrollEvent, _, cx| {
                let d = ev.delta.pixel_delta(px(16.));
                let (dx, dy) = (f32::from(d.x) as f64, f32::from(d.y) as f64);
                if ev.modifiers.shift || dx.abs() > dy.abs() {
                    this.pan_timeline(-(if dx != 0.0 { dx } else { dy }) / 400.0);
                } else if dy != 0.0 {
                    this.zoom_timeline((-dy / 160.0).clamp(-1.0, 1.0).exp2(), Some(ev.position.x));
                }
                cx.stop_propagation();
                cx.notify();
            }))
            .on_mouse_move(cx.listener(|this, ev: &MouseMoveEvent, _, cx| {
                this.hover_tl = Some(un(ev.position.x));
                this.notify_live(cx);
            }))
            .on_hover(cx.listener(|this, h: &bool, _, cx| {
                if !*h {
                    this.hover_tl = None;
                    this.notify_live(cx);
                }
            }))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, ev: &MouseDownEvent, _, cx| {
                    this.begin_drag(Drag::Timeline, ev.position.x, cx);
                }),
            )
    }

    /// The whole recording in a thin bar, with the zoomed-in part of it as a handle to drag along.
    /// A press beside the handle moves the view there. Only there while zoomed in.
    fn tl_nav(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let d = self.duration.max(0.001);
        let (v0, span) = self.tl_view();
        let on = self.glide("tl-nav-on", 0., self.tl_zoomed() as u8 as f32, 160);
        let h = self.hover(&"tl-nav".into()).max(matches!(self.drag, Some(Drag::Pan { .. })) as u8 as f32);
        let width = self.probe("tl-nav").map_or(0., |b| un(b.size.width));
        let x_of = |t: f64| (t / d) as f32 * width;
        let bar_h = 6. + 2. * h;
        let top = (NAV_H - 4. - bar_h) / 2. + 4.;
        let thumb_w = x_of(span).max(18.).min(width);
        let thumb_x = x_of(v0).min(width - thumb_w).max(0.);
        div()
            .id("tl-nav")
            .relative()
            .w_full()
            .h(px(NAV_H))
            .flex_none()
            .child(self.probe_el("tl-nav"))
            .opacity(on)
            .when(on > 0.01, |el| {
                el.cursor_pointer()
                    .map(self.hoverable("tl-nav".into()))
                    .child(div().absolute().left_0().right_0().top(px(top)).h(px(bar_h)).rounded(px(bar_h / 2.)).bg(rgba_white(0x12)))
                    // The parts, so it's clear where to go.
                    .children(self.segs.iter().map(|g| {
                        let (a, b) = (x_of(g.a), x_of(g.b));
                        div().absolute().left(px(a)).w(px((b - a).max(2.))).top(px(top)).h(px(bar_h)).rounded(px(bar_h / 2.)).bg(rgba_white(0x30))
                    }))
                    .child(
                        div()
                            .absolute()
                            .left(px(thumb_x))
                            .w(px(thumb_w))
                            .top(px(top))
                            .h(px(bar_h))
                            .rounded(px(bar_h / 2.))
                            .bg(rgba_white((0x55 as f32 + 0x40 as f32 * h) as u8)),
                    )
                    .on_mouse_down(MouseButton::Left, cx.listener(|this, ev: &MouseDownEvent, _, cx| {
                        if this.tl_zoomed() {
                            this.begin_pan(ev.position.x, cx);
                        }
                        cx.stop_propagation();
                    }))
            })
    }

    /// Where the mouse is in the timeline.
    pub fn hover_line(&self) -> Option<f32> {
        let b = self.probe("timeline")?;
        self.hover_tl.filter(|_| self.menu.is_none() && self.drag.is_none()).map(|x| x - un(b.origin.x))
    }

    /// The thumbnail over the timeline or the progress bar, for the live layer.
    pub fn live_previews(&self, glides: &mut super::anim::Glides) -> Vec<Div> {
        if self.clip_e > 0.0 {
            let Some((b, x)) = self.probe("timeline").zip(self.hover_line()) else { return Vec::new() };
            let (width, (v0, span)) = (un(b.size.width), self.tl_view());
            let e = glides.get("tl-preview".into(), 0., 1., 130);
            let t = v0 + (x / width.max(1.)) as f64 * span;
            return vec![super::live::over(b).child(self.preview(x, width, t, un(b.size.height) - RULER_H + 2. + 6. * e).opacity(e))];
        }
        let e = glides.get("seek-preview".into(), 0., self.hover_seek.is_some() as u8 as f32, 130);
        let Some(b) = self.probe("seek").filter(|_| e > 0.001) else { return Vec::new() };
        let (width, x) = (un(b.size.width), self.preview_x - un(b.origin.x));
        let t = (x / width.max(1.)).clamp(0., 1.) as f64 * self.duration.max(0.001);
        vec![super::live::over(b).child(self.preview(x, width, t, 34. - 6. * (1. - e)).opacity(e))]
    }

    fn ruler(&self, width: f32, v0: f64, span: f64) -> Div {
        const STEPS: [f64; 14] = [1.0, 2.0, 5.0, 10.0, 15.0, 20.0, 30.0, 60.0, 120.0, 300.0, 600.0, 900.0, 1800.0, 3600.0];
        let step = STEPS.into_iter().find(|s| (*s / span) as f32 * width >= 90.0).unwrap_or(3600.0);
        // The active part's start and end are written on the ruler too. Leave them room.
        let x_of = |t: f64| ((t - v0) / span) as f32 * width;
        let taken = self.segs.get(self.act).map(|g| (x_of(g.a), x_of(g.b)));
        let free = move |x: f32| taken.is_none_or(|(a, b)| !(a - 88.0..=a + 20.0).contains(&x) && !(b - 20.0..=b + 88.0).contains(&x));
        let first = (v0 / step).ceil() as i64;
        let labels = (first..).map(move |i| i as f64 * step).take_while(move |t| *t <= v0 + span);
        div().absolute().top_0().left_0().right_0().h(px(RULER_H)).text_size(tx(12.5)).line_height(tx(17.)).text_color(text3()).font_features(tnum()).children(
            labels.filter(|t| free(x_of(*t))).map(|t| {
                let x = x_of(t);
                div()
                    .absolute()
                    .top_0()
                    // Centered on its moment, except at the ends.
                    .left(px((x - 24.0).clamp(0.0, (width - 48.0).max(0.0))))
                    .w(px(48.))
                    .flex()
                    .map(|d| if x < 24.0 { d } else if x > width - 24.0 { d.justify_end() } else { d.justify_center() })
                    .child(fmt::short(t))
            }),
        )
    }

    /// Where the active part starts and ends, left and right of it.
    fn flags(&self, width: f32, x_of: &dyn Fn(f64) -> f32) -> Vec<Div> {
        const W: f32 = 64.0;
        let Some(g) = self.segs.get(self.act) else { return Vec::new() };
        let flag = |x: f32, left: bool, t: f64| {
            div()
                .absolute()
                .top_0()
                .left(px(x))
                .w(px(W))
                .flex()
                .when(left, |d| d.justify_end())
                .text_size(tx(12.5))
                .line_height(tx(17.))
                .font_features(tnum())
                .whitespace_nowrap()
                .child(tenths(t))
        };
        let (a, b) = (x_of(g.a), x_of(g.b));
        let mut v = Vec::new();
        if (0.0..=width).contains(&a) {
            v.push(if a >= W { flag(a - W - 4.0, true, g.a) } else { flag(a, false, g.a) });
        }
        if (0.0..=width).contains(&b) {
            // At the right end it goes inside, unless the start is written there already.
            if width - b >= W {
                v.push(flag(b + 4.0, false, g.b));
            } else if a >= W || b - a > 2.0 * W {
                v.push(flag(b - W, true, g.b));
            }
        }
        v
    }

    /// Thumbnails, darkened outside the parts.
    fn film(&self, width: f32, v0: f64, span: f64, window: &mut Window, cx: &mut Context<Self>) -> Div {
        let n = (width / TILE_W).round().max(1.0) as usize;
        let tile = width / n as f32;
        let x_of = |t: f64| ((t - v0) / span) as f32 * width;
        // They're kept in order; only copied to sort them when they aren't.
        let sorted: std::borrow::Cow<[Seg]> = if self.segs.is_sorted_by(|a, b| a.a <= b.a) {
            std::borrow::Cow::Borrowed(&self.segs)
        } else {
            let mut v = self.segs.clone();
            v.sort_by(|a, b| a.a.total_cmp(&b.a));
            std::borrow::Cow::Owned(v)
        };
        // The gaps reach under the handles, so nothing bright shows behind their round corners.
        let mut gaps = Vec::new();
        let mut from = 0.0;
        for g in sorted.iter() {
            let (a, b) = (x_of(g.a), x_of(g.b));
            if a + HANDLE_W > from {
                gaps.push((from, a + HANDLE_W));
            }
            from = f32::max(from, b - HANDLE_W);
        }
        gaps.push((from, width));
        let dots: Arc<[f64]> = if self.mode == Mode::Lossless && self.keyframes.len() < 2 * width as usize { self.keyframes.clone() } else { Arc::from([]) };
        div()
            .absolute()
            .top_0()
            .left_0()
            .right_0()
            .h(px(STRIP_H))
            .overflow_hidden()
            .flex()
            .children((0..n).map(|i| {
                let t = v0 + (i as f64 + 0.5) / n as f64 * span;
                let round = |d: Div| d.when(i == 0, |d| d.rounded_l(px(13.))).when(i == n - 1, |d| d.rounded_r(px(13.)));
                round(div().w(px(tile)).h_full().flex_none().bg(rgb(0x17171a))).when_some(self.thumb_at(t), |d, th| {
                    // Read at the size the strip shows it, and given back when the file closes
                    // (GPUI's own loader would keep each at full size for good).
                    let source = Still::source(&th.path, STRIP_H, window);
                    let pic = Still::at(&source, window, cx);
                    self.stills.borrow_mut().insert(source);
                    let there = pic.is_some() as u8 as f32;
                    let e = self.glide_light(gpui::ElementId::NamedInteger("thumb".into(), th.t.to_bits()), there, there, 200);
                    d.when_some(pic, |d, pic| {
                        let pic = img(pic).size_full().object_fit(ObjectFit::Cover).opacity(e);
                        d.child(pic.when(i == 0, |d| d.rounded_l(px(13.))).when(i == n - 1, |d| d.rounded_r(px(13.))))
                    })
                })
            }))
            .children(gaps.into_iter().map(|(a, b)| {
                let (a, b) = (a.clamp(0.0, width), b.clamp(0.0, width));
                div()
                    .absolute()
                    .top_0()
                    .bottom_0()
                    .left(px(a))
                    .w(px((b - a).max(0.0)))
                    .when(a <= 0.0, |d| d.rounded_l(px(13.)))
                    .when(b >= width, |d| d.rounded_r(px(13.)))
                    .bg(dim())
            }))
            // Where an unchanged video can be joined.
            .child(
                canvas(
                    |_, _, _| {},
                    move |b, _, window, _| {
                        let w = f32::from(b.size.width);
                        window.paint_layer(|window| for t in dots.iter().filter(|t| (v0..=v0 + span).contains(t)) {
                            let x = b.origin.x + raw(((*t - v0) / span) as f32 * w - 1.);
                            window.paint_quad(fill(Bounds::new(point(x, b.origin.y), size(raw(2.), raw(4.))), white().opacity(0.6)));
                        })
                    },
                )
                .absolute()
                .size_full(),
            )
    }

    fn waveforms(&self, top: f32, v0: f64, span: f64) -> Div {
        let picked = self.settings.adv.picked_tracks(self.audio_track_count());
        let d = self.duration.max(0.001);
        div().absolute().top(px(top)).left_0().right_0().children((0..self.lanes).map(|i| {
            let color = if picked.contains(&i) { rgb(0x8d8c94) } else { rgb(0x39393d) };
            let wave: Arc<[u8]> = self.waves.get(i).cloned().unwrap_or_else(|| Arc::from([]));
            div().absolute().top(px(i as f32 * LANE_H)).left_0().right_0().h(px(LANE_H - 5.)).rounded(px(7.)).bg(rgb(0x141416)).child(
                canvas(
                    |_, _, _| {},
                    move |b, _, window, _| {
                        if wave.is_empty() {
                            return;
                        }
                        let (w, h) = (f32::from(b.size.width), f32::from(b.size.height));
                        let n = (w / 3.) as usize;
                        let bin = |x: usize| ((v0 + x as f64 / n as f64 * span) / d * wave.len() as f64) as usize;
                        // They don't overlap. As one layer, GPUI doesn't compare each with all others.
                        window.paint_layer(|window| for x in 0..n {
                            // The loudest moment each bar covers, so short sounds don't vanish.
                            let (from, to) = (bin(x), bin(x + 1));
                            let v = wave.get(from..to.max(from + 1).min(wave.len())).and_then(|s| s.iter().max()).copied().unwrap_or(0);
                            let bar = (v as f32 / 255. * (h - 2.)).max(1.);
                            let at = point(b.origin.x + raw(x as f32 * 3.), b.origin.y + raw((h - bar) / 2.));
                            window.paint_quad(fill(Bounds::new(at, size(raw(2.), raw(bar))), color));
                        });
                    },
                )
                .absolute()
                .size_full(),
            )
        }))
    }

    /// One part of the clip: drag its ends, its middle, or click it to go there.
    #[allow(clippy::too_many_arguments)]
    fn part(&self, i: usize, a: f32, b: f32, secs: f64, width: f32, height: f32, cx: &mut Context<Self>) -> Stateful<Div> {
        let active = i == self.act;
        let many = self.segs.len() > 1;
        let edge = if active { white() } else { rgb(0x8f8e96).into() };
        let w = (b - a).max(2. * HANDLE_W + 2.);
        let handle = |end: bool| {
            div()
                .id(("edge", i * 2 + end as usize))
                .absolute()
                .top_0()
                .bottom_0()
                .w(px(HANDLE_W))
                .when(!end, |d| d.left_0().rounded_l(px(13.)))
                .when(end, |d| d.right_0().rounded_r(px(13.)))
                .bg(edge)
                .cursor(gpui::CursorStyle::ResizeLeftRight)
                .flex()
                .items_center()
                .justify_center()
                .child(div().w(px(2.)).h(px(20.)).rounded(px(1.)).bg(btn()))
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |this, ev: &MouseDownEvent, _, cx| {
                        this.begin_drag(Drag::Edge { seg: i, end }, ev.position.x, cx);
                        cx.stop_propagation();
                    }),
                )
        };
        // Stays in view when the start of the part is scrolled out.
        let shift = (-a).clamp(0., (w - 130.).max(0.));
        let label = if w > 112. { Some(format!("{} · {secs:.1} s", i + 1)) } else if w > 52. { Some(format!("{}", i + 1)) } else { None };
        let hovered = self.hover(&("part-box", i).into()) > 0.01;
        let remove = many && (active || hovered) && w > 76.;
        div()
            .id(("part-box", i))
            .map(self.hoverable(("part-box", i).into()))
            .absolute()
            .top_0()
            .left(px(a))
            .w(px(w))
            .h(px(height))
            // The stretch of sound it covers.
            .when(self.lanes > 0, |d| d.child(div().absolute().top(px(STRIP_H + LANES_GAP + 3.)).bottom_0().left_0().right_0().rounded(px(7.)).bg(rgba_white(0x12))))
            .child(
                div()
                    .id(("part", i))
                    .absolute()
                    .top_0()
                    .left_0()
                    .right_0()
                    .h(px(STRIP_H))
                    .rounded(px(13.))
                    .border_2()
                    .border_color(edge)
                    .cursor(gpui::CursorStyle::OpenHand)
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(move |this, ev: &MouseDownEvent, _, cx| {
                            this.begin_drag(Drag::Move { seg: i, from: 0., grab: 0., moved: false }, ev.position.x, cx);
                            cx.stop_propagation();
                        }),
                    )
                    .when_some(label.filter(|_| a < width && b > 0.), |d, l| {
                        d.child(
                            div()
                                .absolute()
                                .left(px(shift + 16.))
                                .bottom(px(5.))
                                .px(px(7.))
                                .py(px(1.))
                                .rounded(px(8.))
                                .bg(tag_bg())
                                .text_size(tx(12.5))
                                .font_features(tnum())
                                .whitespace_nowrap()
                                .child(l),
                        )
                    }),
            )
            .child(div().absolute().top_0().left_0().right_0().h(px(STRIP_H)).child(handle(false)).child(handle(true)))
            .when(remove, |d| d.child(self.remove_part(i, cx).absolute().top(px(5.)).right(px(HANDLE_W + 5.))))
    }

    fn remove_part(&self, i: usize, cx: &mut Context<Self>) -> Stateful<Div> {
        div()
            .id(("part-x", i))
            .size(px(22.))
            .rounded(px(8.))
            .bg(tag_bg())
            .flex()
            .items_center()
            .justify_center()
            .cursor_pointer()
            .hover(|s| s.bg(red()))
            .child(icon("x", 15., text()))
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_click(cx.listener(move |this, _, _, cx| {
                this.delete_segment(i);
                cx.stop_propagation();
                cx.notify();
            }))
            .map(tip("Remove this part", &["Del"]))
    }
}

/// The usual name of a picture's shape, if it has one.
fn ratio_name(w: u32, h: u32) -> Option<&'static str> {
    if w == 0 || h == 0 {
        return None;
    }
    let r = w as f64 / h as f64;
    // 21:9 screens are really 64:27 (2560×1080) or 43:18 (3440×1440).
    const NAMES: [(f64, &str); 10] = [
        (16. / 9., "16:9"),
        (9. / 16., "9:16"),
        (1., "1:1"),
        (4. / 3., "4:3"),
        (3. / 4., "3:4"),
        (64. / 27., "21:9"),
        (43. / 18., "21:9"),
        (16. / 10., "16:10"),
        (4. / 5., "4:5"),
        (3. / 2., "3:2"),
    ];
    NAMES.iter().find(|(v, _)| (r / v - 1.).abs() < 0.012).map(|(_, n)| *n)
}
