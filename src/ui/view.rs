//! Window frame, player controls, overlays, jobs, menus.

use std::{
    time::{Duration, Instant},
};

use gpui::{
    anchored, canvas, deferred, div, img, linear_color_stop, linear_gradient, point, prelude::*, relative, rgb, AnyElement,
    Context, DispatchPhase, Div, ExternalPaths, ImageSource, MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent, ObjectFit, ScrollEvent,
    SharedString, Stateful, Window, WindowControlArea,
};

use super::{
    anim::{ease_out_cubic, lerp, share},
    app::{Clipdat, Drag, OpenMenu, Opt, FADE, FLASH, GAP, OSD, TITLEBAR_H},
    theme::*,
    widgets::*,
};
use crate::fmt;

/// Id of the audio track menu (see `Clipdat::audio_button`).
pub const AUDIO_MENU: &str = "audio";
pub const QUEUE_MENU: &str = "queue";

/// Dev builds count redraws into the file named by `CLIPDAT_PROF`: how many, and microseconds
/// spent building each.
#[cfg(debug_assertions)]
pub mod prof {
    use std::{cell::RefCell, io::Write, time::Instant};
    thread_local!(static LOG: RefCell<Option<std::fs::File>> = RefCell::new(std::env::var_os("CLIPDAT_PROF").and_then(|p| std::fs::File::create(p).ok())));
    pub struct Span(Instant);
    pub fn start() -> Span {
        Span(Instant::now())
    }
    impl Span {
        pub fn built(self, what: char) {
            let build = self.0.elapsed().as_micros();
            LOG.with_borrow_mut(|f| if let Some(f) = f {
                let _ = writeln!(f, "{} {build} {what}", std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_millis());
            });
        }
    }
}

impl Render for Clipdat {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let _perf = crate::perf::render();
        #[cfg(debug_assertions)]
        let prof = prof::start();
        if !self.stale_stills.is_empty() {
            let paths = std::mem::take(&mut self.stale_stills);
            super::still::Still::release(paths, &mut self.stills.borrow_mut(), window, cx);
        }
        let has = self.path.is_some();
        self.sync_loop();
        self.unhide();
        self.sync_home();
        self.clip_e = self.clip_tw.follow(has && self.clip_ready());
        self.sheet_e = self.sheet_tw.follow(has && self.clip_on && self.sheet_open);
        self.drag_e = self.drag_tw.follow(matches!(self.drag, Some(Drag::Seek | Drag::Volume)));
        self.idle_e = self.idle_tw.follow(self.idle);
        self.settings_e = self.settings_tw.follow(self.settings_open);
        if [&self.clip_tw, &self.sheet_tw, &self.drag_tw, &self.idle_tw, &self.settings_tw].iter().any(|t| t.animating()) {
            self.glides.borrow_mut().keep_going();
        }
        self.sync_timeline();
        self.layout_dock(window);
        self.sync_room(window, cx);
        self.sync_audio(cx);
        self.sync_layout();
        self.sync_crop();
        self.sync_need(cx);
        self.sync_keyframes(cx);
        self.sync_extra_input(window, cx);
        self.fit_window(window, cx);
        let e = self.clip_e;
        let home = self.home_e;
        if self.menu_out.as_ref().is_some_and(|(_, t)| t.elapsed() >= FADE) {
            self.menu_out = None;
        }
        self.sync_layered();
        let menus: Vec<AnyElement> = [
            self.menu_out.as_ref().map(|(m, t)| {
                self.glides.borrow_mut().keep_going();
                self.menu_popup(m, 1. - share(t.elapsed(), FADE), false, cx).into_any_element()
            }),
            self.menu.as_ref().map(|m| {
                let e = self.glide(SharedString::from(format!("menu-{}", m.id)), 0., 1., 150);
                self.menu_popup(m, e, true, cx).into_any_element()
            }),
        ]
        .into_iter()
        .flatten()
        .collect();
        let root = div()
            .id("root")
            .relative()
            .size_full()
            .overflow_hidden()
            .font_family(FONT)
            .text_size(tx(15.))
            .text_color(text())
            .track_focus(&self.focus)
            .on_key_down(cx.listener(|this, ev, window, cx| this.on_key(ev, window, cx)))
            .on_mouse_move(cx.listener(|this, ev: &MouseMoveEvent, window, cx| {
                this.wake(cx);
                // A quick flick off the timeline can skip its own "pointer left" event.
                if this.hover_tl.is_some() && !this.probe("timeline").is_some_and(|b| b.contains(&ev.position)) {
                    this.hover_tl = None;
                    this.notify_live(cx);
                }
                if this.drag.is_none() {
                    this.video_move(ev.position, ev.pressed_button == Some(MouseButton::Left), window);
                }
            }))
            .on_drop(cx.listener(|this, paths: &ExternalPaths, window, cx| {
                this.dropping = false;
                // Several videos at once make a queue.
                let list = paths.paths().iter().map(|p| p.to_string_lossy().into_owned()).collect();
                this.open_queue(list, window, cx);
            }))
            .when(self.drag.is_some(), |d| d.child(self.drag_tracker()))
            .child(self.video_surface(cx))
            // The window is see-through until mpv has drawn something.
            .when(has && !self.shown && !self.swapping, |d| d.child(div().absolute().inset_0().bg(black())))
            .when(has && self.is_slow(), |d| d.child(self.loading()))
            .when(e > 0.001, |d| d.child(self.frame()))
            .when_some(self.flash.filter(|_| has), |d, (name, at)| d.child(self.flash_icon(name, at)))
            .when(has && self.unplayable, |d| d.child(self.broken(cx)))
            .when(home > 0.001, |d| d.child(self.home(window, cx)))
            .child(self.titlebar(window, cx))
            .when(has && e > 0.001, |d| d.child(self.shape_switch(cx)))
            .when(has && e > 0.5 && self.layout_menu && self.editor.is_none(), |d| d.child(self.layout_menu(cx)))
            .when(home < 0.999 && e < 0.999 && (has || self.info.is_some()), |d| d.child(self.osc(window, cx)))
            .when(has && e > 0.001, |d| {
                d.child(
                    div()
                        .absolute()
                        .left(px(GAP))
                        .right(px(GAP))
                        .bottom(px(GAP - (self.dock_h + GAP) * (1. - e)))
                        .h(px(self.dock_h))
                        .opacity((e * 1.6).min(1.0))
                        .child(self.dock(window, cx)),
                )
            })
            .child(self.job_cards(cx))
            .when(has && self.sheet_e > 0.001, |d| d.child(self.options(window, cx)))
            .when(has && self.details.open && !self.settings_open, |d| d.child(self.details_panel(cx)))
            .when(self.settings_e > 0.001, |d| d.child(self.settings_modal(cx)))
            .when(has && self.editor.is_some(), |d| d.child(self.layout_editor(window, cx)))
            // Above the settings and the editor: they have things to say about those too.
            .when_some(self.osd.clone(), |d, (t, at)| d.child(self.osd_label(t, at)))
            .child(self.toast_list())
            .when(!window.is_fullscreen(), |d| d.child(self.captions(window)))
            .children(menus);
        let next = self.glides.borrow_mut().end_frame();
        match next {
            super::anim::Next::Now => window.request_animation_frame(),
            super::anim::Next::Soon => self.frame_soon(cx),
            super::anim::Next::Idle => self.frame_timer = None,
        }
        // Measured places that change in this frame are seen by the next one anyway.
        self.frame_pending.set(next != super::anim::Next::Idle);
        self.arm_tick(cx);
        #[cfg(debug_assertions)]
        prof.built('w');
        root
    }
}

const CAPTION_W: f32 = 46.;

impl Clipdat {
    /// While a slider / timeline drag is live, follow the mouse at the *window* level.
    ///
    /// Element listeners (`on_mouse_move`, `on_mouse_up`) only fire while their element is hovered,
    /// and the controller, dock and sheet occlude the root. Moves over them were dropped and a
    /// release over them never ended the drag, so the playhead kept following the cursor.
    /// `window.on_mouse_event` sees every event regardless of what is under the mouse.
    fn drag_tracker(&self) -> impl IntoElement {
        let me = self.me.clone();
        canvas(
            |_, _, _| {},
            move |_, _, window, _| {
                let m = me.clone();
                window.on_mouse_event(move |ev: &MouseMoveEvent, phase, _, cx| {
                    if phase != DispatchPhase::Bubble {
                        return;
                    }
                    let held = ev.pressed_button == Some(MouseButton::Left);
                    let x = ev.position.x;
                    let _ = m.update(cx, |this, cx| if held { this.drag_to(x, cx) } else { this.end_drag(cx) });
                });
                let m = me.clone();
                window.on_mouse_event(move |ev: &MouseUpEvent, phase, _, cx| {
                    if phase == DispatchPhase::Bubble && ev.button == MouseButton::Left {
                        let _ = m.update(cx, |this, cx| this.end_drag(cx));
                    }
                });
            },
        )
        .absolute()
        .size_0()
    }

    /// Click / double-click / drag-to-move on the video itself.
    fn video_surface(&self, cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .id("hit")
            .absolute()
            .inset_0()
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, ev: &MouseDownEvent, window, cx| {
                    this.focus.focus(window, cx);
                    this.video_down(ev.position, ev.click_count, window, cx)
                }),
            )
            .on_mouse_up(MouseButton::Left, cx.listener(|this, _, _, cx| this.video_up(cx)))
            .on_scroll(cx.listener(|this, ev: &ScrollEvent, _, cx| {
                let dy = f32::from(ev.delta.pixel_delta(px(16.)).y);
                if dy.abs() > 0.5 && this.path.is_some() {
                    this.nudge_volume(if dy > 0.0 { 5.0 } else { -5.0 }, cx);
                }
            }))
    }

    /// The window around the video while clipping: mpv draws into the hole.
    fn frame(&self) -> impl IntoElement {
        let (x, top, bottom) = self.video_inset();
        let r = GAP * self.clip_e;
        // The window's size can be a moment ahead of this on the way. Nothing is behind the video,
        // so reach a little over its edge.
        let bottom = bottom + 100. * self.clip_e * (1. - self.clip_e);
        let side = || div().absolute().bg(win()).occlude();
        div()
            .absolute()
            .inset_0()
            .child(side().top_0().left_0().right_0().h(px(top)))
            .child(side().bottom_0().left_0().right_0().h(px(bottom)))
            .child(side().top(px(top)).bottom(px(bottom)).left_0().w(px(x)))
            .child(side().top(px(top)).bottom(px(bottom)).right_0().w(px(x)))
            // A thick rounded border whose inside is the hole: that rounds its corners.
            .child(
                div()
                    .absolute()
                    .top(px(top - r))
                    .bottom(px(bottom - r))
                    .left(px(x - r))
                    .right(px(x - r))
                    .rounded(px(2. * r))
                    .border(px(r))
                    .border_color(win()),
            )
    }

    /// In the place of a video that can't be played: what's wrong, and the ways on.
    fn broken(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let path = self.path.clone().unwrap_or_default();
        div().absolute().inset_0().flex().items_center().justify_center().child(
            div()
                .id("broken")
                .occlude()
                .relative()
                .w(px(510.))
                .p(px(26.))
                .children(panel_face(22.))
                .flex()
                .flex_col()
                .items_center()
                .text_center()
                .gap(px(8.))
                .child(div().child(icon("warn", 38., text2())))
                .child(div().mt(px(4.)).w_full().text_size(tx(20.)).line_height(tx(27.)).child("This video can't be played"))
                .child(div().w_full().text_color(text2()).child(short_name(&fmt::basename(&path), 44)))
                .child(div().w_full().text_size(tx(14.)).text_color(text2()).child("It may still be recording, or the file is damaged."))
                .child(
                    div()
                        .mt(px(12.))
                        .flex()
                        .gap(px(8.))
                        .child(self.button("broken-home", Some("home"), "Back to recordings", true, cx, |this, w, cx| this.close_file(w, cx)))
                        .child(self.button("broken-again", None, "Try again", false, cx, move |this, w, cx| this.open_file(path.clone(), w, cx)))
                        .child(self.button("broken-open", Some("folder"), "Open a file", false, cx, |this, w, cx| this.open_dialog(w, cx))),
                ),
        )
    }

    /// Three dots that take turns, while a slow file opens.
    fn loading(&self) -> impl IntoElement {
        self.glides.borrow_mut().keep_going();
        let t = self.opened_at.elapsed().as_secs_f32();
        div().absolute().inset_0().flex().items_center().justify_center().gap(px(9.)).children((0..3).map(|i| {
            let on = ((t * 5. - i as f32 * 0.9).sin() + 1.) / 2.;
            div().size(px(9.)).rounded(px(4.5)).bg(text().opacity(lerp(0.2, 0.85, on)))
        }))
    }

    fn flash_icon(&self, name: &'static str, at: Instant) -> impl IntoElement {
        let (x, top, bottom) = self.video_inset();
        self.glides.borrow_mut().keep_going();
        let t = share(at.elapsed(), FLASH);
        // Grows a little all the way, and fades in the second half.
        let s = lerp(0.8, 1.12, ease_out_cubic(t));
        let a = (t * 8.).min(1.) * (1. - ((t - 0.45) / 0.55).max(0.));
        div().absolute().top(px(top)).bottom(px(bottom)).left(px(x)).right(px(x)).flex().items_center().justify_center().child(
            div().size(px(76. * s)).rounded(px(26. * s)).opacity(a).bg(tag_bg()).flex().items_center().justify_center().child(icon(name, 32. * s, text())),
        )
    }

    fn osd_label(&self, t: SharedString, at: Instant) -> impl IntoElement {
        let e = self.glide("osd", 0., 1., 140);
        let out = share(at.elapsed().saturating_sub(OSD), FADE);
        if out > 0. {
            self.glides.borrow_mut().keep_going();
        }
        div()
            .absolute()
            .top(px(TITLEBAR_H + 14. - 8. * (1. - e)))
            .opacity(e * (1. - out))
            .left(px(GAP + 14.))
            .px(px(14.))
            .py(px(8.))
            .rounded(px(13.))
            .bg(tag_bg())
            .font_features(tnum())
            .child(t)
    }

    /// Minimize, maximize and close. Like the system's own: flush with the window's top and right
    /// edges and the full height of the bar, so the corner of a maximized window is Close.
    ///
    /// They're drawn last, above the settings and the clip options: GPUI hit-tests them like any
    /// other element, so whatever covered them (the settings' scrim did) took their clicks.
    fn captions(&self, window: &Window) -> impl IntoElement {
        // The whole column is the system button; what shows is a chip like the app's other icon
        // buttons, fading in on hover.
        let caption = |id: &'static str, name: &'static str, area: WindowControlArea, close: bool| {
            let id = gpui::ElementId::from(id);
            let h = self.hover(&id);
            let (chip, fg) = if close { (red().opacity(0.9 * h), crate::ui::anim::mix(text2(), white(), h)) } else { (hover().opacity(h), crate::ui::anim::mix(text2(), text(), h)) };
            div()
                .id(id.clone())
                .w(px(CAPTION_W))
                .h_full()
                .flex()
                .items_center()
                .justify_center()
                .window_control_area(area)
                // Occlude so the video surface underneath never sees these clicks (it would toggle pause).
                .occlude()
                .map(self.hoverable(id))
                .child(div().size(px(34.)).rounded(px(12.)).flex().items_center().justify_center().bg(chip).child(icon(name, 16., fg)))
        };
        let max = if window.is_maximized() { "restore" } else { "max" };
        div()
            .absolute()
            .top_0()
            .right_0()
            .h(px(TITLEBAR_H))
            .flex()
            .opacity(1. - self.idle_e)
            .child(caption("min", "min", WindowControlArea::Min, false))
            .child(caption("max", max, WindowControlArea::Max, false))
            .child(caption("close", "close", WindowControlArea::Close, true))
    }

    fn titlebar(&self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let fs = window.is_fullscreen();
        // How much of this belongs to the player, next to the start screen.
        let player = 1. - self.home_e;
        let width = un(window.viewport_size().width);
        let wide = width >= 860.;
        // "Open file" keeps its word when there's room for it next to the title.
        let open_word = width >= 1150.;
        let update = self.update_label();
        // The title is centred, so it may be as wide as the window less twice the wider side.
        let right = if fs { 8. } else { CAPTION_W * 3. }
            + 48.
            + if open_word { 125. } else { 48. }
            + if self.path.is_some() { 48. } else { 0. }
            + if update.is_some() { if width >= 1150. { 220. } else { 48. } } else { 0. };
        let left = 18. + 46. + if wide { 150. } else { 48. };
        let title_w = (width - 2. * f32::max(left, right) - 16.).max(60.);
        div()
            .absolute()
            .top_0()
            .left_0()
            .right_0()
            .h(px(TITLEBAR_H))
            .flex()
            .items_center()
            .gap(px(10.))
            .pl(px(18.))
            .opacity(1. - self.idle_e)
            // Keeps the title readable on a bright video.
            .when(player > 0. && self.clip_e < 1., |d| {
                let a = 0.8 * (1. - self.clip_e) * player;
                d.child(
                    div()
                        .absolute()
                        .top_0()
                        .left_0()
                        .right_0()
                        .h(px(TITLEBAR_H + 40.))
                        .bg(linear_gradient(180., linear_color_stop(black().opacity(a), 0.), linear_color_stop(black().opacity(0.), 1.))),
                )
            })
            // Drag strip as a sibling of the buttons, never their parent: GPUI returns the first
            // window-control hitbox under the mouse, so a wrapping Drag area would swallow min/max/close
            // (they'd all hit-test as HTCAPTION).
            .child(div().id("drag").absolute().top_0().bottom_0().left_0().right(px(if fs { 0. } else { CAPTION_W * 3. })).window_control_area(WindowControlArea::Drag).occlude())
            .child(
                div().absolute().left_0().right_0().flex().justify_center().opacity(player).child(
                    div().max_w(px(title_w)).overflow_hidden().whitespace_nowrap().text_ellipsis().when(player > 0., |d| {
                        let l = &self.label;
                        d.child(if l.when.is_empty() { l.title.clone() } else { format!("{} · {}", l.title, l.when) })
                    }),
                ),
            )
            .child(div().mr(px(6.)).child(logo(30.)))
            .when(player > 0.001, |d| {
                d.child(
                    self.button("home", Some("home"), if wide { "Recordings" } else { "" }, false, cx, |this, w, cx| if this.path.is_some() { this.close_file(w, cx) })
                        .opacity(player)
                        .occlude()
                        .map(tip("Back to your recordings", &[])),
                )
            })
            .child(div().flex_1())
            .when_some(update, |d, (label, hint)| {
                // In a narrow window only the icon, next to the title.
                let label = if un(window.viewport_size().width) >= 1150. { label } else { String::new() };
                d.child(self.button("update", Some("update"), label, false, cx, |this, _, cx| this.next_update_step(cx)).font_features(tnum()).occlude().map(tip(hint, &[])))
            })
            // Always there: another video can be opened from the player too.
            .child(
                self.button("choose", Some("folder"), if open_word { "Open file" } else { "" }, false, cx, |this, w, cx| this.open_dialog(w, cx))
                    .occlude()
                    .map(tip("Or drop a video anywhere in this window", &["Ctrl", "O"])),
            )
            .when(self.path.is_some() && player > 0.001, |d| {
                let open = self.details.open;
                d.child(
                    self.button("details", Some("info"), "", open, cx, |this, _, cx| this.toggle_details(cx))
                        .opacity(player)
                        .occlude()
                        .map(tip(if open { "Hide the details" } else { "Details of this video" }, &["I"])),
                )
            })
            .child(self.button("gear", Some("gear"), "", false, cx, |this, _, cx| this.open_settings(this.settings_tab, cx)).occlude().map(tip("Settings", &["Ctrl", ","])))
            // Room for the window's own buttons (`captions`), drawn on top of everything.
            .when(!fs, |d| d.child(div().w(px(CAPTION_W * 3.)).flex_none()))
            .when(fs, |d| d.child(div().w(px(8.))))
    }

    /// The player's controls.
    fn osc(&mut self, window: &Window, cx: &mut Context<Self>) -> impl IntoElement {
        let fs = window.is_fullscreen();
        let small = un(window.viewport_size().width) < 800.;
        // Previous / Next and the list, once there's more than one video to go through.
        let listed = self.queue.len() > 1;
        // Whatever isn't being dragged steps back.
        let dim = |other: bool| if other { lerp(1., 0.22, self.drag_e) } else { 1. };
        let (seeking, volume) = (!self.drag_volume, self.drag_volume);
        div()
            .absolute()
            .bottom(px(20. - 36. * self.clip_e))
            .left_0()
            .right_0()
            .flex()
            .justify_center()
            .opacity((1. - self.idle_e) * (1. - self.clip_e) * (1. - self.home_e))
            .child(
                div()
                    .id("osc")
                    .occlude()
                    .relative()
                    .w(px(820.))
                    .max_w(relative(0.94))
                    .p(px(13.))
                    .rounded(px(22.))
                    .shadow_lg()
                    .children(panel_face(22.))
                    .on_hover(cx.listener(|this, h: &bool, _, cx| {
                        this.over_controls = *h;
                        cx.notify();
                    }))
                    .child(
                        div()
                            .relative()
                            .mb(px(8.))
                            .px(px(4.))
                            .flex()
                            .items_center()
                            .gap(px(13.))
                            .text_size(tx(14.))
                            .font_features(tnum())
                            .opacity(dim(volume))
                            .child(
                                div()
                                    .relative()
                                    .min_w(px(34.))
                                    .child(div().when(self.layered, |d| d.opacity(0.)).child(fmt::short(self.time)))
                                    .child(self.probe_box("osc-clock")),
                            )
                            .child(self.seek_bar(cx))
                            .child(div().min_w(px(34.)).flex().justify_end().text_color(text2()).child(fmt::short(self.duration))),
                    )
                    .child(
                        div()
                            .relative()
                            .flex()
                            .items_center()
                            .opacity(dim(seeking))
                            .child(
                                div()
                                    .flex_1()
                                    .min_w(px(0.))
                                    .flex()
                                    .items_center()
                                    .gap(px(8.))
                                    .child(
                                        self.ib("mute", if self.muted || self.volume == 0. { "mute" } else { "vol" }, 19., 38., cx, |this, _, _| {
                                            this.mpv_cmd(vec![serde_json::json!("cycle"), serde_json::json!("mute")])
                                        })
                                        .map(tip(if self.muted { "Unmute" } else { "Mute" }, &["M"])),
                                    )
                                    .child(self.volume_bar(if small { 80. } else { 120. }, cx))
                                    .when(self.audio_track_count() > 0, |d| d.child(div().min_w(px(0.)).opacity(dim(volume)).child(self.audio_button(cx)))),
                            )
                            .child(
                                div()
                                    .flex()
                                    .flex_none()
                                    .items_center()
                                    .gap(px(8.))
                                    .opacity(dim(volume))
                                    .when(listed, |d| {
                                        d.child(
                                            self.ib("prev", "prev", 19., 38., cx, |this, w, cx| this.play_queued(-1, w, cx))
                                                .when(self.queued(-1).is_none() && self.time <= 3.0, |d| d.opacity(0.4))
                                                .map(tip("Previous video", &["Shift", "P"])),
                                        )
                                    })
                                    .child(self.ib("rew", "rew", 19., 38., cx, |this, _, _| this.seek(this.time - this.settings.skip, true)).map(tip(format!("Back {} seconds", self.settings.skip), &["←"])))
                                    .child(self.play_button("pp", cx))
                                    .child(self.ib("ff", "ff", 19., 38., cx, |this, _, _| this.seek(this.time + this.settings.skip, true)).map(tip(format!("Forward {} seconds", self.settings.skip), &["→"])))
                                    .when(listed, |d| {
                                        let next = self.queued(1).map(|p| format!("Next: {}", fmt::stem(&p)));
                                        d.child(
                                            self.ib("next", "next", 19., 38., cx, |this, w, cx| this.play_queued(1, w, cx))
                                                .when(next.is_none(), |d| d.opacity(0.4))
                                                .map(tip(next.unwrap_or_else(|| "This is the last video".into()), &["Shift", "N"])),
                                        )
                                    }),
                            )
                            .child(
                                div()
                                    .flex_1()
                                    .min_w(px(0.))
                                    .flex()
                                    .justify_end()
                                    .items_center()
                                    .gap(px(8.))
                                    .opacity(dim(volume))
                                    .when(listed, |d| d.child(self.queue_button(small, cx)))
                                    .child(
                                        self.button("clip", Some("scissors"), "Clip", true, cx, |this, _, _| this.set_clip_mode(true))
                                            .child(key_cap("C").bg(rgb(0xcfced6)).text_color(rgb(0x4a4950)).mr(px(-5.)))
                                            .map(tip("Cut a clip out of this recording", &[])),
                                    )
                                    .child(
                                        self.ib("fs", if fs { "unfull" } else { "full" }, 19., 38., cx, |this, w, _| this.toggle_fullscreen(w))
                                            .map(tip(if fs { "Exit fullscreen" } else { "Fullscreen" }, &["F"])),
                                    ),
                            ),
                    ),
            )
    }

    /// A bar that swells to `held` px while dragged. `e` is 1 while it is. `id` is what it's in.
    fn live_bar(&self, id: &'static str, frac: f32, e: f32, held: f32, color: gpui::Hsla) -> Div {
        bar(lerp(4. + 2. * self.hover(&id.into()), held, e), frac, color)
    }

    /// Where the number floats above a bar while it's dragged.
    fn bubble(&self, x: f32, bottom: f32) -> Div {
        // Zero-width, so the label is centered on `x` whatever its length.
        div().absolute().bottom(px(bottom)).left(px(x)).w(px(0.)).flex().justify_center().opacity(self.drag_e)
    }

    fn volume_bar(&self, w: f32, cx: &mut Context<Self>) -> impl IntoElement {
        let e = if self.drag_volume { self.drag_e } else { 0. };
        // The bar is 0-100%. The keyboard and the wheel go up to 150%, for quiet recordings.
        let frac = (self.volume / 100.).min(1.) as f32;
        div()
            .id("volume")
            .map(self.hoverable("volume".into()))
            .relative()
            .w(px(w))
            .h(px(38.))
            .flex_none()
            .flex()
            .items_center()
            .cursor_pointer()
            .child(self.probe_el("volume"))
            .child(self.live_bar("volume", frac, e, 10., if self.muted { rgb(0x97969d).into() } else { white() }))
            .when(e > 0.01, |d| {
                d.child(
                    self.bubble((frac * w).clamp(20., w - 20.), 33.).child(
                        div()
                            .flex_none()
                            .px(px(12.))
                            .py(px(3.))
                            .rounded(px(15.))
                            .bg(rgb(0x1b1b1d))
                            .border_1()
                            .border_color(rgb(0x3d3d40))
                            .text_size(tx(17.))
                            .whitespace_nowrap()
                            .font_features(tnum())
                            .child(if self.volume == 0. { "Muted".to_string() } else { format!("{}%", self.volume) }),
                    ),
                )
            })
            .on_mouse_down(MouseButton::Left, cx.listener(|this, ev: &MouseDownEvent, _, cx| {
                this.begin_drag(Drag::Volume, ev.position.x, cx);
                cx.stop_propagation();
            }))
    }

    fn seek_bar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let d = self.duration.max(0.001);
        let p = (self.time / d).clamp(0.0, 1.0) as f32;
        let e = if self.drag_volume { 0. } else { self.drag_e };
        let bounds = self.probe("seek");
        let width = bounds.map_or(0., |b| un(b.size.width));
        let from = (self.drag_from / d) as f32;
        let hover_x = self.hover_seek.filter(|_| e < 0.01 && self.drag.is_none());
        let r = px(lerp(2., 7., e));
        let preview = self.glide("seek-preview", 0., hover_x.is_some() as u8 as f32, 130);
        let preview = if self.layered { 0. } else { preview };
        div()
            .id("seek")
            .relative()
            .flex_1()
            .h(px(22.))
            .cursor_pointer()
            .flex()
            .items_center()
            .child(self.probe_el("seek"))
            .child(
                self.live_bar("seek", 0., e, 14., white())
                    // Parts that are being clipped.
                    .children(self.segs.iter().map(|g| {
                        div().absolute().top_0().bottom_0().bg(rgb(0x7d7c84)).left(relative((g.a / d) as f32)).w(relative(((g.b - g.a) / d) as f32))
                    }))
                    // The stretch skipped back over.
                    .when(e > 0.01 && from > p, |el| el.child(div().absolute().top_0().bottom_0().bg(rgb(0x97969d)).left(relative(p)).w(relative(from - p))))
                    .child(self.probe_box("seek-fill"))
                    .when(!self.layered, |el| el.child(div().absolute().left_0().top_0().bottom_0().rounded_l(r).when(p > 0.995, |d| d.rounded(r)).bg(white()).w(relative(p)))),
            )
            // Where playback was before the drag.
            .when(e > 0.01, |el| el.child(div().absolute().top_0().bottom_0().w(px(2.)).ml(px(-1.)).left(relative(from)).bg(text().opacity(0.8 * e))))
            .when(e > 0.01, |el| {
                let by = (self.time - self.drag_from).round();
                let away = match by.abs() {
                    0. => String::new(),
                    s if s < 60. => format!("{s} s"),
                    s => fmt::short(s),
                };
                el.child(
                    self.bubble((p * width).clamp(80., (width - 80.).max(80.)), 38.).child(
                        div()
                            .flex_none()
                            .px(px(18.))
                            .pt(px(6.))
                            .pb(px(8.))
                            .rounded(px(18.))
                            .bg(rgb(0x1b1b1d))
                            .border_1()
                            .border_color(rgb(0x3d3d40))
                            .shadow_lg()
                            .flex()
                            .items_baseline()
                            .gap(px(10.))
                            .whitespace_nowrap()
                            .child(div().text_size(tx(28.)).line_height(tx(36.)).child(fmt::short(self.time)))
                            .when(!away.is_empty(), |d| d.child(div().text_size(tx(15.)).text_color(text2()).child(format!("{away} {}", if by < 0. { "back" } else { "ahead" })))),
                    ),
                )
            })
            .when_some(bounds.filter(|_| preview > 0.001), |el, b| {
                let rel = self.preview_x - un(b.origin.x);
                let t = (rel / width.max(1.)).clamp(0., 1.) as f64 * d;
                el.child(self.preview(rel, width, t, 34. - 6. * (1. - preview)).opacity(preview))
            })
            .on_mouse_move(cx.listener(|this, ev: &MouseMoveEvent, _, cx| {
                this.preview_x = un(ev.position.x);
                this.hover_seek = Some(this.preview_x);
                this.notify_live(cx);
            }))
            .on_hover(cx.listener(|this, h: &bool, _, cx| {
                this.glides.borrow_mut().set_hover("seek".into(), *h);
                if !*h {
                    this.hover_seek = None;
                }
                cx.notify();
            }))
            .on_mouse_down(MouseButton::Left, cx.listener(|this, ev: &MouseDownEvent, _, cx| {
                this.begin_drag(Drag::Seek, ev.position.x, cx);
                cx.stop_propagation();
            }))
    }

    /// A thumbnail at its stored size, given back when its file closes (GPUI's own loader would
    /// keep every one for good).
    fn thumb(&self, path: &str) -> ImageSource {
        let source: super::still::Source = (std::path::Path::new(path).into(), u32::MAX);
        self.stills.borrow_mut().insert(source.clone());
        ImageSource::Custom(std::sync::Arc::new(move |window, cx| super::still::Still::at(&source, window, cx).map(Ok)))
    }

    /// Thumbnail + time above a seek surface. `x` is relative to the surface.
    pub fn preview(&self, x: f32, width: f32, t: f64, bottom: f32) -> Div {
        // Shaped like the video: 208 wide for a landscape one, up to 168 tall for a portrait one.
        // A fixed 16:9 box let a tall picture spill out above and below it.
        const MAX_W: f32 = 208.;
        const MAX_H: f32 = 168.;
        let aspect = self.info.as_ref().map(|i| i.aspect as f32).filter(|a| a.is_finite() && *a > 0.05).unwrap_or(16. / 9.);
        let h = (MAX_W / aspect).min(MAX_H);
        // Room for the time under it, even for a sliver of a video.
        let w = (h * aspect).clamp(72., MAX_W);
        let th = self.thumb_at(t).map(|t| self.thumb(&t.path));
        let left = (x - w / 2.).clamp(-8., (width - w + 8.).max(-8.));
        div()
            .absolute()
            .bottom(px(bottom))
            .left(px(left))
            .w(px(w))
            .flex()
            .flex_col()
            .items_center()
            .gap(px(6.))
            .when_some(th, |d, p| {
                d.child(
                    div()
                        .relative()
                        .w(px(w))
                        .h(px(h))
                        .rounded(px(14.))
                        .bg(black())
                        .shadow_lg()
                        // The box has the video's shape, so the still fills it exactly. Thumbnails keep
                        // the stored pixel shape, which Fill turns into the shown one.
                        .child(div().size_full().rounded(px(14.)).overflow_hidden().child(img(p).size_full().rounded(px(14.)).object_fit(ObjectFit::Fill)))
                        .child(div().absolute().inset_0().rounded(px(14.)).border_1().border_color(rail())),
                )
            })
            .child(div().px(px(9.)).py(px(2.)).rounded(px(8.)).bg(tag_bg()).text_size(tx(13.5)).font_features(tnum()).child(fmt::short(t)))
    }

    /// Where this video is in the queue; opens the list of them.
    fn queue_button(&self, small: bool, cx: &mut Context<Self>) -> Stateful<Div> {
        let label = if small { String::new() } else { format!("{} / {}", self.queue_at + 1, self.queue.len()) };
        self.button(QUEUE_MENU, Some("list"), label, false, cx, |this, _, cx| {
            if this.menu.as_ref().is_some_and(|m| m.id == QUEUE_MENU) {
                this.close_menu();
                return;
            }
            // A folder can hold thousands: list the ones around this video.
            const SHOWN: usize = 60;
            let at = this.queue_at;
            let first = at.saturating_sub(10).min(this.queue.len().saturating_sub(SHOWN));
            let opts = this
                .queue
                .iter()
                .enumerate()
                .skip(first)
                .take(SHOWN)
                .map(|(i, p)| {
                    let o = Opt::new(fmt::stem(p));
                    if i == at { o.desc("Playing") } else if i == at + 1 { o.desc("Up next") } else { o }
                })
                .collect();
            this.open_menu(QUEUE_MENU, opts, at - first, std::rc::Rc::new(move |this, i, w, cx| this.play_queue_entry(first + i, w, cx)));
            cx.notify();
        })
        .font_features(tnum())
        .child(self.probe_el(QUEUE_MENU))
        .map(tip("Up next", &[]))
    }

    /// Shows which audio tracks are playing (and go into the clip); opens the track picker.
    pub fn audio_button(&self, cx: &mut Context<Self>) -> Stateful<Div> {
        let picked = self.settings.adv.picked_tracks(self.audio_track_count());
        let label = match picked.as_slice() {
            [] => "No sound".to_string(),
            [t] => self.track_name(*t),
            many => format!("{} tracks", many.len()),
        };
        let open = self.menu.as_ref().is_some_and(|m| m.id == AUDIO_MENU);
        let lit = self.hover(&AUDIO_MENU.into()).max(self.glide("audio-open", 0., open as u8 as f32, 140));
        div()
            .id(AUDIO_MENU)
            .relative()
            .h(px(38.))
            .max_w(px(170.))
            .px(px(11.))
            .flex()
            .items_center()
            .gap(px(9.))
            .rounded(px(14.))
            .bg(hover().opacity(lit))
            .cursor_pointer()
            .text_color(super::anim::mix(text2(), text(), lit))
            .map(self.hoverable(AUDIO_MENU.into()))
            .child(self.probe_el(AUDIO_MENU))
            .child(icon("lanes", 19., text2()))
            .child(div().min_w(px(0.)).overflow_hidden().whitespace_nowrap().text_ellipsis().child(label))
            .on_click(cx.listener(|this, _, _, cx| {
                if this.menu.as_ref().is_some_and(|m| m.id == AUDIO_MENU) {
                    this.close_menu();
                } else {
                    // Its contents are the tracks, not a list of options.
                    this.open_menu(AUDIO_MENU, Vec::new(), 0, std::rc::Rc::new(|_, _, _, _| {}));
                }
                cx.notify();
            }))
            .when(!open, |d| d.map(tip("Audio tracks", &[])))
    }

    /// The label the recorder gave a track, or its number.
    pub fn track_name(&self, i: usize) -> String {
        match self.info.as_ref().and_then(|x| x.audio.get(i)) {
            Some(t) if !t.title.is_empty() => t.title.clone(),
            _ => format!("Track {}", i + 1),
        }
    }

    /// The checkbox of one audio track.
    pub fn track_check(&self, id: &'static str, i: usize, on: bool, size: f32, cx: &mut Context<Self>) -> Stateful<Div> {
        let e = self.glide(SharedString::from(format!("{id}{i}")), on as u8 as f32, on as u8 as f32, 140);
        div()
            .id((id, i))
            .min_w(px(0.))
            .flex()
            .items_center()
            .gap(px(if size < 20. { 9. } else { 11. }))
            .cursor_pointer()
            .text_color(super::anim::mix(text2(), text(), e))
            .child(check_box(e, size))
            .child(div().min_w(px(0.)).overflow_hidden().whitespace_nowrap().text_ellipsis().child(self.track_name(i)))
            .on_click(cx.listener(move |this, _, _, cx| {
                this.toggle_track(i);
                this.changed(cx);
            }))
    }

    fn job_cards(&self, cx: &mut Context<Self>) -> impl IntoElement {
        // Beside the options or the details, if those are open.
        let panel = self.sheet_e * (super::sheet::OPTIONS_W + 10.);
        let panel = panel.max(self.glide("details-beside", 0., (self.details.open && self.path.is_some()) as u8 as f32, 160) * 436.);
        div()
            .absolute()
            .right(px(GAP + 14. + panel))
            // Above the player's controls, or the dock.
            .bottom(px(lerp(lerp(134., self.dock_h + GAP + 28., self.clip_e), GAP, self.home_e)))
            .flex()
            .flex_col()
            .gap(px(8.))
            .children(self.jobs.iter().map(|j| {
                let id = j.id;
                let e = &j.ev;
                let running = e.state == "running";
                // Nobody knows how long these take. A number would stand still at 0%.
                let busy = running && matches!(e.phase.as_str(), "starting" | "analyzing" | "comparing" | "merging");
                let (line, color): (String, gpui::Hsla) = match e.state.as_str() {
                    "running" if e.phase == "waiting" => ("Waiting for the other exports".into(), text2()),
                    "running" if busy => (
                        match e.phase.as_str() {
                            "comparing" => "Finding the sharpest resolution…",
                            "merging" => "Joining the parts…",
                            "starting" => "Starting…",
                            _ => "Checking the footage…",
                        }
                        .into(),
                        text2(),
                    ),
                    "running" => {
                        let what = match e.phase.as_str() {
                            "re-encoding" => "Making it fit".to_string(),
                            "refining" => "Room to spare, improving quality".to_string(),
                            _ if j.label == "lossless" => "Copying".to_string(),
                            _ if j.label == "audio" => "Saving the sound".to_string(),
                            _ if e.height > 0 => format!("Exporting {}p{}", e.height, e.out_fps),
                            _ => "Exporting".to_string(),
                        };
                        let fps = if e.fps > 0.0 { format!(" · {} fps", e.fps.round()) } else { String::new() };
                        (format!("{what} · {}%{fps}", (e.progress * 100.0).floor()), text2())
                    }
                    "done" => {
                        let res = if e.height > 0 && j.label != "lossless" { format!("{}p{} · ", e.height, e.out_fps) } else { String::new() };
                        let files = if e.outputs.len() > 1 { format!(" · {} files", e.outputs.len()) } else { String::new() };
                        let tail = match e.message.as_str() {
                            "copied" => " · Copied, paste with Ctrl+V",
                            "clipboard failed" => " · Saved, but couldn't copy it",
                            _ => " · Saved",
                        };
                        (format!("{res}{} MB{files}{tail}", fmt::mb(e.bytes as f64 / 1e6)), text2())
                    }
                    "cancelled" => ("Cancelled".into(), text2()),
                    _ => (e.message.clone(), red()),
                };
                let prog = if e.state == "done" { 1.0 } else { e.progress as f32 };
                // Glides over a jump. Most reports move it by a pixel or less, and each glide draws
                // the whole interface again for as long as it takes, all through the export.
                let prog = if (prog - j.was).abs() > 0.01 { self.glide_light(("job-progress", id as usize), j.was, prog, 350) } else { prog };
                let here = self.glide(("job-in", id as usize), 0., 1., 260);
                let gone = j.gone.map_or(0., |t| share(t.elapsed(), FADE));
                if gone > 0. {
                    self.glides.borrow_mut().keep_going();
                }
                div()
                    .id(("job", id as usize))
                    .left(px(40. * (1. - here)))
                    .opacity(here * (1. - gone))
                    .occlude()
                    .relative()
                    .w(px(400.))
                    .p(px(12.))
                    .rounded(px(20.))
                    .shadow_lg()
                    .children(panel_face(20.))
                    .child(
                        div()
                            .relative()
                            .flex()
                            .items_center()
                            .gap(px(12.))
                            .child(
                                div()
                                    .w(px(80.))
                                    .h(px(45.))
                                    .rounded(px(10.))
                                    .bg(black())
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .flex_none()
                                    .map(|d| match &j.thumb {
                                        Some(t) => d.child(img(self.thumb(t)).size_full().rounded(px(10.)).object_fit(ObjectFit::Cover)),
                                        None => d.child(icon("film", 18., text3())),
                                    }),
                            )
                            .child(
                                div()
                                    .flex_1()
                                    .min_w(px(0.))
                                    .child(div().whitespace_nowrap().overflow_hidden().text_ellipsis().child(
                                        // The file it really became (a taken name gets " (2)"), once there is one.
                                        short_name(&j.ev.outputs.first().map(|o| fmt::basename(o)).unwrap_or_else(|| j.name.clone()), 25),
                                    ))
                                    .child(div().mt(px(1.)).text_size(tx(13.)).text_color(color).font_features(tnum()).child(line))
                                    .when(busy, |d| {
                                        self.glides.borrow_mut().keep_light();
                                        d.child(div().mt(px(8.)).child(busy_bar(4., self.opened_at.elapsed().as_secs_f32())))
                                    })
                                    .when(!busy && matches!(e.state.as_str(), "running" | "done"), |d| d.child(div().mt(px(8.)).child(bar(4., prog, white())))),
                            )
                            .child(if running {
                                self.ib(("cancel", id as usize), "stop", 16., 34., cx, move |this, _, _| this.cancel_job(id)).map(tip("Stop this export", &[]))
                            } else {
                                self.ib(("dismiss", id as usize), "x", 17., 34., cx, move |this, _, _| {
                                    if let Some(j) = this.jobs.iter_mut().find(|j| j.id == id) {
                                        j.gone.get_or_insert_with(Instant::now);
                                    }
                                })
                                .map(tip("Dismiss", &[]))
                            }),
                    )
                    .when(!e.detail.is_empty(), |d| {
                        d.child(
                            div().relative().mt(px(12.)).flex().child(
                                self.button(("why", id as usize), Some("copy"), "Copy details", false, cx, move |this, _, cx| this.copy_error(id, cx))
                                    .flex_1()
                                    .justify_center()
                                    .map(tip("What FFmpeg said, to look up or pass on", &[])),
                            ),
                        )
                    })
                    .when(e.state == "done", |d| {
                        let out = e.outputs.first().cloned().unwrap_or_default();
                        d.child(
                            div()
                                .relative()
                                .mt(px(12.))
                                .flex()
                                .gap(px(8.))
                                .child(self.button(("again", id as usize), Some("copy"), if e.message == "copied" { "Copy again" } else { "Copy" }, false, cx, move |this, _, cx| this.copy_outputs(id, cx)).flex_1().justify_center())
                                .child(self.button(("reveal", id as usize), Some("folder"), "Show in folder", false, cx, move |_, _, _| crate::backend::util::reveal_in_explorer(&out)).flex_1().justify_center()),
                        )
                    })
            }))
    }

    fn toast_list(&self) -> impl IntoElement {
        div()
            .absolute()
            .top(px(TITLEBAR_H + 10.))
            .left_0()
            .right_0()
            .flex()
            .flex_col()
            .items_center()
            .gap(px(6.))
            .children(self.toasts.iter().map(|t| {
                let here = share(t.from.elapsed(), Duration::from_millis(220));
                let left = share(t.until.saturating_duration_since(Instant::now()), FADE);
                if here < 1. || left < 1. {
                    self.glides.borrow_mut().keep_going();
                }
                let here = ease_out_cubic(here);
                div()
                    .relative()
                    .top(px(-14. * (1. - here)))
                    .opacity(here * left)
                    .max_w(px(560.))
                    .px(px(15.))
                    .py(px(10.))
                    .rounded(px(16.))
                    .bg(menu_bg())
                    .border_1()
                    .border_color(line2())
                    .shadow_lg()
                    .flex()
                    .items_center()
                    .gap(px(10.))
                    .child(icon(if t.error { "warn" } else { "info" }, 19., if t.error { red() } else { text() }))
                    .child(div().min_w(px(0.)).child(t.text.clone()))
            }))
    }

    /// `live` is false for one that's on its way out.
    fn menu_popup(&self, m: &OpenMenu, e: f32, live: bool, cx: &mut Context<Self>) -> impl IntoElement {
        let a = m.anchor;
        // Comes out of its button.
        let slide = px(7. * (1. - e));
        let audio = m.id == AUDIO_MENU;
        // These buttons sit near the bottom of the window, so their menus open upwards.
        let up = audio || matches!(m.id, QUEUE_MENU | "speed" | super::dock::KEEP_MENU);
        let mut rows: Vec<AnyElement> = Vec::new();
        if audio {
            let n = self.audio_track_count();
            let picked = self.settings.adv.picked_tracks(n);
            rows.extend((0..n).map(|i| {
                self.track_check("menu-trk", i, picked.contains(&i), 20., cx)
                    .w(px(250.))
                    .h(px(40.))
                    .px(px(10.))
                    .rounded(px(13.))
                    .hover(|s| s.bg(rgb(0x333337)))
                    .into_any_element()
            }));
        }
        let mut last_group: Option<&'static str> = None;
        for (i, o) in m.opts.iter().enumerate() {
            if let Some(g) = o.group.filter(|g| Some(*g) != last_group) {
                rows.push(
                    div()
                        .px(px(10.))
                        .pt(px(8.))
                        .pb(px(4.))
                        .when(i > 0, |d| d.mt(px(4.)).border_t_1().border_color(line2()))
                        .text_size(tx(13.))
                        .text_color(text3())
                        .child(g)
                        .into_any_element(),
                );
                last_group = o.group;
            }
            let selected = i == m.selected;
            let disabled = o.disabled.is_some();
            let sub = o.disabled.clone().or(o.desc.clone());
            rows.push(
                div()
                    .id(("menu-item", i))
                    .flex()
                    .items_center()
                    .gap(px(9.))
                    .pl(px(8.))
                    .pr(px(10.))
                    .py(px(8.))
                    .rounded(px(12.))
                    .when(disabled, |d| d.opacity(0.35))
                    .when(!disabled, |d| {
                        d.cursor_pointer().hover(|s| s.bg(rgb(0x333337))).on_click(cx.listener(move |this, _, window, cx| {
                            if let Some(f) = this.menu.as_ref().map(|m| m.on_pick.clone()) {
                                f(this, i, window, cx);
                            }
                            this.close_menu();
                            this.changed(cx);
                        }))
                    })
                    .child(div().w(px(16.)).flex_none().when(selected, |d| d.child(icon("check", 17., text()))))
                    .child(
                        div()
                            .flex_1()
                            .flex()
                            .flex_col()
                            .child(o.label.clone())
                            .when_some(sub, |d, s| d.child(div().mt(px(1.)).text_size(tx(13.)).text_color(text3()).child(s))),
                    )
                    .into_any_element(),
            );
        }
        deferred(
            anchored()
                .when(up, |m| m.anchor(gpui::Anchor::BottomLeft).position(point(a.origin.x, a.origin.y - px(6.) + slide)))
                .when(!up, |m| m.position(point(a.origin.x, a.origin.y + a.size.height + px(6.) - slide)))
                .snap_to_window_with_margin(px(8.)).child(
                div()
                    .id(("menu", live as usize))
                    .opacity(e)
                    .when(live, |d| d.occlude())
                    .min_w(a.size.width)
                    .when(m.id == QUEUE_MENU, |d| d.max_w(px(460.)))
                    .max_h(px(380.))
                    .overflow_y_scroll()
                    .p(px(7.))
                    .rounded(px(19.))
                    .bg(menu_bg())
                    .border_1()
                    .border_color(line2())
                    .shadow_lg()
                    .font_family(FONT)
                    .text_size(tx(15.))
                    .text_color(text())
                    .when(live, |d| {
                        d.on_mouse_down_out(cx.listener(|this, _, _, cx| {
                            this.close_menu();
                            cx.notify();
                        }))
                    })
                    .children(rows),
            ),
        )
        .with_priority(10)
    }
}
