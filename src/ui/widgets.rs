//! Reusable pieces: icon buttons, segmented controls, switches, the themed dropdown, probes.

use std::{
    rc::Rc,
    time::{Duration, Instant},
};

use gpui::{
    canvas, div, prelude::*, relative, svg, AnyElement, Context, Div, ElementId, Hsla, MouseButton, MouseDownEvent,
    ScrollDelta, ScrollEvent, ScrollHandle, SharedString, Stateful, Svg, Window,
};

use super::{
    anim::{ease_out_cubic, lerp, mix, share, Glide},
    app::{Clipdat, Drag, Opt},
    icons,
    theme::*,
};

pub fn icon(name: &str, size: f32, color: Hsla) -> Svg {
    svg().path(icons::icon(name)).size(px(size)).flex_none().text_color(color)
}

/// The brand mark. An icon has one colour, so the red playhead is a second one on top.
pub fn logo(size: f32) -> Div {
    div().relative().flex_none().size(px(size)).child(icon("logo", size, text())).child(icon("logo-cut", size, red()).absolute().inset_0())
}

/// The raised look every button and panel shares: a fill with an edge that is lighter at the top.
/// Put these behind the content of a `relative` element.
fn raised(r: f32, fill: impl Into<gpui::Fill>, top: u32, bottom: u32) -> [Div; 2] {
    [
        div().absolute().inset_0().rounded(px(r)).bg(grad(top, bottom)),
        div().absolute().inset(px(1.)).rounded(px(r - 1.)).bg(fill),
    ]
}

/// `hover` is 0 to 1 (see `Clipdat::hover`).
pub fn btn_face(r: f32, hover: f32) -> [Div; 2] {
    raised(r, mix(btn(), btn_hover(), hover), 0x4b4a50, 0x37363b)
}

/// The picked one in a segmented control.
pub fn picked_face(r: f32) -> [Div; 2] {
    raised(r, gpui::rgb(0x37363b), 0x57565c, 0x403f45)
}

fn play_face(r: f32, hover: f32) -> [Div; 2] {
    raised(r, mix(gpui::rgb(0x403f45), gpui::rgb(0x4a494f), hover), 0x626168, 0x4b4a50)
}

pub fn panel_face(r: f32) -> [Div; 2] {
    raised(r, grad(0x252527, 0x1d1d1f), 0x3d3d40, 0x29292b)
}

pub fn vline(h: f32) -> Div {
    div().w(px(1.)).h(px(h)).flex_none().bg(gpui::rgb(0x3a3a3e))
}

pub fn section_title(text: &'static str) -> Div {
    div().mb(px(9.)).child(text)
}

pub fn sub_header(text: &'static str) -> Div {
    div().mt(px(20.)).mb(px(10.)).flex().items_center().gap(px(10.)).child(text).child(div().flex_1().h(px(1.)).bg(line()))
}

pub fn note(icon_name: &str, color: Hsla, text: impl Into<SharedString>) -> Div {
    div()
        .flex()
        .items_start()
        .gap(px(7.))
        .min_w(px(0.))
        .text_size(tx(13.))
        .text_color(color)
        .child(div().pt(px(2.)).child(icon(icon_name, 15., color)))
        .child(div().flex_1().min_w(px(0.)).child(text.into()))
}

pub fn field_label(text: impl Into<SharedString>) -> Div {
    div().text_size(tx(13.5)).text_color(text2()).child(text.into())
}

struct Tip {
    text: SharedString,
    keys: &'static [&'static str],
    from: Instant,
}

impl gpui::Render for Tip {
    fn render(&mut self, window: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let t = share(self.from.elapsed(), Duration::from_millis(130));
        if t < 1. {
            window.request_animation_frame();
        }
        let e = ease_out_cubic(t);
        // The outer padding keeps it off the cursor.
        div().pt(px(6. - 5. * (1. - e))).pl(px(4.)).opacity(e).child(
            div()
                .flex()
                .items_center()
                .gap(px(6.))
                .px(px(10.))
                .py(px(6.))
                .rounded(px(10.))
                .bg(menu_bg())
                .border_1()
                .border_color(line2())
                .shadow_md()
                .font_family(FONT)
                .text_size(tx(13.))
                .text_color(text())
                .child(self.text.clone())
                .children(self.keys.iter().map(|k| key_cap(k))),
        )
    }
}

/// A keyboard key.
pub fn key_cap(k: &'static str) -> Div {
    div()
        .min_w(px(20.))
        .h(px(20.))
        .px(px(5.))
        .flex()
        .flex_none()
        .items_center()
        .justify_center()
        .rounded(px(6.))
        .bg(gpui::rgb(0x1d1c20))
        .text_size(tx(12.))
        .text_color(text2())
        .child(k)
}

/// Explains a control on hover, with its shortcut: `.map(tip("Mute", &["M"]))`.
pub fn tip(text: impl Into<SharedString>, keys: &'static [&'static str]) -> impl FnOnce(Stateful<Div>) -> Stateful<Div> {
    use gpui::AppContext;
    let text = text.into();
    move |el| el.tooltip(move |_, cx| cx.new(|_| Tip { text: text.clone(), keys, from: Instant::now() }).into())
}

/// A list that scrolls smoothly (see `Clipdat::scroller`).
pub struct Scroll {
    handle: ScrollHandle,
    glide: Glide,
}

impl Default for Scroll {
    fn default() -> Self {
        Scroll { handle: ScrollHandle::new(), glide: Glide::new(0., 170) }
    }
}

impl Clipdat {
    /// A value that glides to `to`. It starts at `first` when `key` wasn't on screen before.
    pub fn glide(&self, key: impl Into<ElementId>, first: f32, to: f32, ms: u64) -> f32 {
        self.glides.borrow_mut().get(key.into(), first, to, ms)
    }

    /// `glide`, for a small fade that needs no more than about 60 frames a second.
    pub fn glide_light(&self, key: impl Into<ElementId>, first: f32, to: f32, ms: u64) -> f32 {
        self.glides.borrow_mut().get_light(key.into(), first, to, ms)
    }

    /// The next frame, in about a 60th of a second.
    pub fn frame_soon(&mut self, cx: &mut Context<Self>) {
        self.frame_timer = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(std::time::Duration::from_millis(12)).await;
            let _ = this.update(cx, |_, cx| cx.notify());
        }));
    }

    /// 0 to 1: how far the mouse is over an element with `hoverable`.
    pub fn hover(&self, id: &ElementId) -> f32 {
        self.glides.borrow_mut().hover(id)
    }

    /// Makes an element fade in and out of its hovered look: `.map(self.hoverable(id))`.
    pub fn hoverable(&self, id: ElementId) -> impl FnOnce(Stateful<Div>) -> Stateful<Div> {
        let me = self.me.clone();
        move |el| {
            el.on_hover(move |on, _, cx| {
                let _ = me.update(cx, |this, cx| {
                    this.glides.borrow_mut().set_hover(id.clone(), *on);
                    cx.notify();
                });
            })
        }
    }

    /// Lets `el` scroll through `inner`. GPUI jumps by whole steps of the wheel, this glides.
    pub fn scroller(&self, id: impl Into<ElementId>, el: Stateful<Div>, inner: Div) -> Stateful<Div> {
        let id = id.into();
        let mut all = self.scrolls.borrow_mut();
        let s = all.entry(id.clone()).or_default();
        if s.glide.animating() {
            let y = s.glide.follow(s.glide.target());
            s.handle.set_offset(gpui::point(gpui::px(0.), gpui::px(-y)));
            self.glides.borrow_mut().keep_going();
        }
        let me = self.me.clone();
        // Shows that there's more, and how much. It's in what scrolls, so it goes down along with it.
        let (view, more) = (f32::from(s.handle.bounds().size.height), f32::from(s.handle.max_offset().y));
        let thumb = (view > 0. && more > 1.).then(|| {
            let at = (-f32::from(s.handle.offset().y)).clamp(0., more);
            let long = (view * view / (view + more)).clamp(28., view);
            let top = at + (at / more) * (view - long);
            div().absolute().top(gpui::px(top + 3.)).right(gpui::px(3.)).w(gpui::px(4.)).h(gpui::px(long - 6.)).rounded(gpui::px(2.)).bg(rgba_white(0x3c))
        });
        el.overflow_y_scroll().track_scroll(&s.handle).child(inner.on_scroll(move |ev: &ScrollEvent, window, cx| {
            // Touchpads send small steps that are smooth already.
            if !matches!(ev.delta, ScrollDelta::Lines(l) if l.y.abs() >= 1.) {
                return;
            }
            let by = f32::from(ev.delta.pixel_delta(window.line_height()).y);
            cx.stop_propagation();
            let _ = me.update(cx, |this, cx| {
                if let Some(s) = this.scrolls.borrow_mut().get_mut(&id) {
                    let now = -f32::from(s.handle.offset().y);
                    let from = if s.glide.animating() { s.glide.target() } else { now };
                    s.glide.jump(now);
                    s.glide.follow((from - by).clamp(0., f32::from(s.handle.max_offset().y).max(0.)));
                }
                this.scrolled_at = Instant::now();
                cx.notify();
            });
        }))
        .children(thumb)
    }

    /// Unfolds `body` as `e` goes from 0 to 1.
    pub fn unfold(&self, id: &'static str, e: f32, body: Div) -> Div {
        let height = self.probe(id).map_or(0., |b| un(b.size.height));
        let body = div().relative().w_full().child(self.probe_box(id)).child(body);
        div().w_full().when(e < 0.999, |d| d.overflow_hidden().h(px(height * e)).opacity(e)).child(body)
    }

    /// Records the bounds of the `relative` element this is in, padding included.
    pub fn probe_box(&self, id: impl Into<ElementId>) -> Div {
        div().absolute().inset_0().child(self.probe_el(id))
    }

    /// Records an element's window-space bounds (for drag math and menu anchors).
    pub fn probe_el(&self, id: impl Into<ElementId>) -> impl IntoElement {
        let id = id.into();
        let probes = self.probes.clone();
        let me = self.me.clone();
        let (pending, queued) = (self.frame_pending.clone(), self.probe_queued.clone());
        canvas(
            move |bounds, _window, cx| {
                let mut p = probes.borrow_mut();
                if p.get(&id) != Some(&bounds) {
                    p.insert(id.clone(), bounds);
                    // Layout-dependent content (timeline tiles, menus) needs one more frame: one
                    // for all that moved, and none if one is coming anyway (an animation runs).
                    if !pending.get() && !queued.replace(true) {
                        let (me, queued) = (me.clone(), queued.clone());
                        cx.defer(move |cx| {
                            queued.set(false);
                            let _ = me.update(cx, |_, cx| cx.notify());
                        });
                    }
                }
            },
            |_, _, _, _| {},
        )
        .absolute()
        .size_full()
    }

    /// An icon without a surface of its own.
    pub fn ib(
        &self,
        id: impl Into<ElementId>,
        name: &str,
        size: f32,
        box_size: f32,
        cx: &mut Context<Self>,
        on: impl Fn(&mut Clipdat, &mut Window, &mut Context<Clipdat>) + 'static,
    ) -> Stateful<Div> {
        let id = id.into();
        let h = self.hover(&id);
        div()
            .id(id.clone())
            .size(px(box_size))
            .flex_none()
            .flex()
            .items_center()
            .justify_center()
            .rounded(px(box_size * 0.36))
            .cursor_pointer()
            .bg(hover().opacity(h))
            .active(|s| s.opacity(0.7))
            .map(self.hoverable(id))
            .child(icon(name, size, mix(text2(), text(), h)))
            .on_click(cx.listener(move |this, _, window, cx| {
                on(this, window, cx);
                cx.notify();
            }))
    }

    /// A button with the raised look. Without a label it's a square around the icon.
    pub fn button(
        &self,
        id: impl Into<ElementId>,
        icon_name: Option<&str>,
        label: impl Into<SharedString>,
        primary: bool,
        cx: &mut Context<Self>,
        on: impl Fn(&mut Clipdat, &mut Window, &mut Context<Clipdat>) + 'static,
    ) -> Stateful<Div> {
        let label: SharedString = label.into();
        let fg = if primary { on_white() } else { text() };
        let id = id.into();
        let h = self.hover(&id);
        div()
            .id(id.clone())
            .relative()
            .h(px(38.))
            .when(label.is_empty(), |d| d.w(px(38.)))
            .when(!label.is_empty(), |d| d.pl(px(if icon_name.is_some() { 11. } else { 14. })).pr(px(14.)))
            .flex()
            .flex_none()
            .items_center()
            .justify_center()
            .gap(px(9.))
            .rounded(px(14.))
            .whitespace_nowrap()
            .cursor_pointer()
            .text_color(fg)
            .active(|s| s.opacity(0.75))
            .map(self.hoverable(id))
            .when(primary, |d| d.bg(mix(white(), gpui::rgb(0xfafafc), h)))
            .when(!primary, |d| d.children(btn_face(14., h)))
            .when_some(icon_name, |d, n| d.child(icon(n, 19., if primary { gpui::rgb(0x5d5c63).into() } else { fg })))
            .when(!label.is_empty(), |d| d.child(div().child(label)))
            .on_click(cx.listener(move |this, _, window, cx| {
                on(this, window, cx);
                cx.notify();
            }))
    }

    pub fn play_button(&self, id: &'static str, cx: &mut Context<Self>) -> Stateful<Div> {
        let h = self.hover(&id.into());
        div()
            .id(id)
            .relative()
            .w(px(54.))
            .h(px(42.))
            .flex()
            .flex_none()
            .items_center()
            .justify_center()
            .cursor_pointer()
            .active(|s| s.opacity(0.75))
            .map(self.hoverable(id.into()))
            .children(play_face(15., h))
            .child(div().child(icon(if self.paused { "play" } else { "pause" }, 22., text())))
            .on_click(cx.listener(|this, _, _, cx| {
                this.toggle_pause();
                cx.notify();
            }))
            .map(tip(if self.paused { "Play" } else { "Pause" }, &["Space"]))
    }

    /// A segmented control. An option without a label is a divider.
    pub fn seg<T: Copy + PartialEq + 'static>(
        &self,
        id: &'static str,
        value: T,
        opts: Vec<(T, SharedString, bool)>,
        full: bool,
        cx: &mut Context<Self>,
        set: impl Fn(&mut Clipdat, T) + 'static,
    ) -> Div {
        let set = Rc::new(set);
        // The picked look slides between the options. Where they are is known after the first frame.
        const ALL: usize = usize::MAX;
        let picked = opts.iter().position(|(v, label, _)| *v == value && !label.is_empty());
        let spot = picked.and_then(|i| Some((self.probe((id, ALL))?, self.probe((id, i))?)));
        let pill = spot.map(|(all, b)| {
            let (x, w) = (un(b.origin.x - all.origin.x), un(b.size.width));
            let key = |s: &str| SharedString::from(format!("{id}-{s}"));
            (self.glide(key("x"), x, x, 190), self.glide(key("w"), w, w, 190))
        });
        div()
            .relative()
            .child(self.probe_box((id, ALL)))
            .when_some(pill, |d, (x, w)| d.child(div().absolute().top(px(4.)).left(px(x)).w(px(w)).h(px(34.)).children(picked_face(13.))))
            .flex()
            .flex_none()
            .items_center()
            .p(px(4.))
            .rounded(px(17.))
            .bg(well())
            .border_1()
            .border_color(gpui::rgb(0x17171a))
            .when(full, |d| d.w_full())
            .children(opts.into_iter().enumerate().map(|(i, (v, label, disabled))| {
                if label.is_empty() {
                    return div().px(px(5.)).child(vline(18.)).into_any_element();
                }
                let on = v == value;
                let lit = self.glide(SharedString::from(format!("{id}-lit{i}")), on as u8 as f32, on as u8 as f32, 160);
                let set = set.clone();
                div()
                    .id((id, i))
                    .relative()
                    .h(px(34.))
                    .px(px(if full { 4. } else { 15. }))
                    .flex()
                    .items_center()
                    .justify_center()
                    .when(full, |d| d.flex_1())
                    .whitespace_nowrap()
                    .text_color(mix(text2(), text(), lit))
                    .child(self.probe_box((id, i)))
                    .when(on && pill.is_none(), |d| d.children(picked_face(13.)))
                    .when(disabled, |d| d.opacity(0.35))
                    .when(!disabled, |d| {
                        d.cursor_pointer().hover(|s| s.text_color(text())).on_click(cx.listener(move |this, _, _, cx| {
                            set(this, v);
                            this.changed(cx);
                        }))
                    })
                    .child(div().child(label))
                    .into_any_element()
            }))
    }

    pub fn switch(
        &self,
        id: impl Into<ElementId>,
        on: bool,
        cx: &mut Context<Self>,
        set: impl Fn(&mut Clipdat, bool) + 'static,
    ) -> Stateful<Div> {
        let id = id.into();
        let e = self.glide(ElementId::NamedChild(std::sync::Arc::new(id.clone()), "on".into()), on as u8 as f32, on as u8 as f32, 170);
        div()
            .id(id)
            .w(px(42.))
            .h(px(25.))
            .flex_none()
            .rounded(px(12.5))
            .bg(mix(well(), white(), e))
            .cursor_pointer()
            .relative()
            .child(
                div()
                    .absolute()
                    .top(px(4.))
                    .left(px(lerp(4., 21., e)))
                    .size(px(17.))
                    .rounded(px(8.5))
                    .bg(mix(gpui::rgb(0x6f6f75), on_white(), e)),
            )
            .on_click(cx.listener(move |this, _, _, cx| {
                set(this, !on);
                this.changed(cx);
            }))
    }

    /// A label + hint on the left, a switch on the right.
    pub fn toggle_row(
        &self,
        id: &'static str,
        label: &'static str,
        hint: Option<&'static str>,
        on: bool,
        cx: &mut Context<Self>,
        set: impl Fn(&mut Clipdat, bool) + 'static,
    ) -> Div {
        div()
            .flex()
            .items_center()
            .justify_between()
            .gap(px(12.))
            .py(px(6.))
            .child(
                div()
                    .min_w(px(0.))
                    .flex()
                    .flex_col()
                    .child(label)
                    .when_some(hint, |d, h| d.child(div().text_size(tx(13.)).text_color(text3()).child(h))),
            )
            .child(self.switch(id, on, cx, set))
    }

    /// A flat bar to drag: no knob, the filled part just ends.
    pub fn slider(&self, id: &'static str, frac: f32, drag: Drag, cx: &mut Context<Self>) -> Stateful<Div> {
        let held = self.glide(SharedString::from(format!("{id}-held")), 0., (self.drag == Some(drag)) as u8 as f32, 120);
        let h = self.hover(&id.into());
        div()
            .id(id)
            .relative()
            .h(px(22.))
            .w_full()
            .flex()
            .items_center()
            .cursor_pointer()
            .child(self.probe_el(id))
            .map(self.hoverable(id.into()))
            .child(bar(4. + 2. * h + 2. * held, frac, white()))
            .on_mouse_down(MouseButton::Left, cx.listener(move |this, ev: &MouseDownEvent, _, cx| {
                this.begin_drag(drag, ev.position.x, cx);
                cx.stop_propagation();
            }))
    }

    /// Themed dropdown: a field-style button that opens a floating menu.
    pub fn dd<T: Clone + PartialEq + 'static>(
        &self,
        id: &'static str,
        items: Vec<(T, Opt)>,
        current: T,
        cx: &mut Context<Self>,
        set: impl Fn(&mut Clipdat, T) + 'static,
    ) -> AnyElement {
        let sel = items.iter().position(|(v, _)| *v == current).unwrap_or(0);
        let label = items.get(sel).map(|(_, o)| o.label.clone()).unwrap_or_else(|| "—".into());
        let opts: Vec<Opt> = items.iter().map(|(_, o)| o.clone()).collect();
        let values: Rc<Vec<T>> = Rc::new(items.into_iter().map(|(v, _)| v).collect());
        let set = Rc::new(set);
        let h = self.hover(&id.into());
        let open = self.menu.as_ref().is_some_and(|m| m.id == id) as u8 as f32;
        let open = self.glide(SharedString::from(format!("{id}-open")), open, open, 160);
        div()
            .id(id)
            .relative()
            .h(px(40.))
            .w_full()
            .min_w(px(0.))
            .pl(px(13.))
            .pr(px(10.))
            .flex()
            .items_center()
            .gap(px(8.))
            .cursor_pointer()
            .map(self.hoverable(id.into()))
            .children(btn_face(14., h.max(open)))
            .child(self.probe_el(id))
            .child(div().flex_1().min_w(px(0.)).overflow_hidden().whitespace_nowrap().text_ellipsis().child(label))
            .child(chevron(open))
            .on_click(cx.listener(move |this, _, _, cx| {
                if this.menu.as_ref().is_some_and(|m| m.id == id) {
                    this.close_menu();
                } else {
                    let (values, set) = (values.clone(), set.clone());
                    this.open_menu(
                        id,
                        opts.clone(),
                        sel,
                        Rc::new(move |this, i, _w, _cx| {
                            if let Some(v) = values.get(i) {
                                set(this, v.clone());
                            }
                        }),
                    );
                }
                cx.notify();
            }))
            .into_any_element()
    }

    pub fn dd_field<T: Clone + PartialEq + 'static>(
        &self,
        label: impl Into<SharedString>,
        id: &'static str,
        items: Vec<(T, Opt)>,
        current: T,
        cx: &mut Context<Self>,
        set: impl Fn(&mut Clipdat, T) + 'static,
    ) -> Div {
        div()
            .flex()
            .flex_col()
            .gap(px(6.))
            .min_w(px(0.))
            .child(field_label(label))
            .child(self.dd(id, items, current, cx, set))
    }
}

/// A flat bar, filled up to `frac` with a straight edge.
pub fn bar(h: f32, frac: f32, color: Hsla) -> Div {
    let r = px(h / 2.);
    let frac = frac.clamp(0., 1.);
    div().relative().w_full().h(px(h)).rounded(r).bg(rail()).child(
        div().absolute().left_0().top_0().bottom_0().rounded_l(r).when(frac > 0.995, |d| d.rounded(r)).bg(color).w(relative(frac)),
    )
}

/// A bar for something that takes a while nobody knows: a piece of it runs along. `t` is in seconds.
pub fn busy_bar(h: f32, t: f32) -> Div {
    const LONG: f32 = 0.3;
    let at = (t / 1.4).fract() * (1. + LONG) - LONG;
    let (from, to) = (at.max(0.), (at + LONG).min(1.));
    let r = px(h / 2.);
    div().relative().w_full().h(px(h)).rounded(r).bg(rail()).child(div().absolute().top_0().bottom_0().left(relative(from)).w(relative(to - from)).rounded(r).bg(white().opacity(0.75)))
}

/// A file name that fits in `max` letters. What tells clips apart is at the end ("_clip03.mp4"), so
/// it's shortened in the middle.
pub fn short_name(name: &str, max: usize) -> String {
    let n = name.chars().count();
    if n <= max {
        return name.into();
    }
    let end = max * 3 / 5;
    let start: String = name.chars().take(max - end - 1).collect();
    let end: String = name.chars().skip(n - end).collect();
    format!("{}…{}", start.trim_end(), end.trim_start())
}

/// A text box, as tall as the dropdowns.
pub fn text_box(state: &gpui::Entity<gpui_kit::component::input::InputState>) -> gpui_kit::component::input::Input {
    // Not `.h()`: the component has its own, for boxes with several lines.
    Styled::h(gpui_kit::component::input::Input::new(state), px(40.)).text_size(tx(15.))
}

/// A value next to a bar.
pub fn badge(t: impl Into<SharedString>) -> Div {
    div().min_w(px(36.)).px(px(8.)).py(px(3.)).flex().justify_center().rounded(px(13.)).bg(btn()).text_size(tx(13.5)).whitespace_nowrap().font_features(tnum()).child(t.into())
}

/// Points down, and up at `open` = 1.
pub fn chevron(open: f32) -> Svg {
    icon("chev", 18., text2()).with_transformation(gpui::Transformation::rotate(gpui::percentage(open * 0.5)))
}

/// A checkbox, without its label. `on` is 0 to 1.
pub fn check_box(on: f32, size: f32) -> Div {
    div()
        .size(px(size))
        .flex_none()
        .rounded(px(size * 0.31))
        .flex()
        .items_center()
        .justify_center()
        .bg(mix(gpui::rgb(0x1a1a1d), white(), on))
        .border_1()
        .border_color(mix(line2(), white(), on))
        .when(on > 0., |d| d.child(icon("check", size * lerp(0.4, 0.75, on), on_white().opacity(on))))
}

pub fn rgba_white(alpha: u8) -> Hsla {
    gpui::rgba(0xffffff00 | alpha as u32).into()
}

#[cfg(test)]
mod tests {
    use super::short_name;

    #[test]
    fn long_names_keep_their_end() {
        assert_eq!(short_name("clip.mp4", 20), "clip.mp4");
        let s = short_name("Overwatch 2 2026.12.18 - 21.04.33.07.DVR_clip03.mp4", 30);
        assert_eq!(s, "Overwatch 2…33.07.DVR_clip03.mp4".replace("33.07.DVR_clip03.mp4", &s[s.len() - 18..]));
        assert!(s.ends_with("_clip03.mp4") && s.chars().count() <= 30, "{s}");
    }
}
