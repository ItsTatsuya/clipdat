//! Reusable pieces: icon buttons, segmented controls, switches, the themed dropdown, probes.

use std::rc::Rc;

use gpui::{
    canvas, div, prelude::*, relative, svg, AnyElement, Context, Div, ElementId, Hsla, MouseButton, MouseDownEvent,
    SharedString, Stateful, Svg, Window,
};

use super::{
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
fn raised(r: f32, fill: impl Into<gpui::Fill>, hover: Option<Hsla>, top: u32, bottom: u32) -> [Div; 2] {
    [
        div().absolute().inset_0().rounded(px(r)).bg(grad(top, bottom)),
        div()
            .absolute()
            .inset(px(1.))
            .rounded(px(r - 1.))
            .bg(fill)
            .when_some(hover, |d, h| d.group_hover("btn", move |s| s.bg(h))),
    ]
}

pub fn btn_face(r: f32) -> [Div; 2] {
    raised(r, btn(), Some(btn_hover()), 0x4b4a50, 0x37363b)
}

/// The picked one in a segmented control.
pub fn picked_face(r: f32) -> [Div; 2] {
    raised(r, gpui::rgb(0x37363b), None, 0x57565c, 0x403f45)
}

fn play_face(r: f32) -> [Div; 2] {
    raised(r, gpui::rgb(0x403f45), Some(gpui::rgb(0x4a494f).into()), 0x626168, 0x4b4a50)
}

pub fn panel_face(r: f32) -> [Div; 2] {
    raised(r, grad(0x252527, 0x1d1d1f), None, 0x3d3d40, 0x29292b)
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
}

impl gpui::Render for Tip {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        // The outer padding keeps it off the cursor.
        div().pt(px(6.)).pl(px(4.)).child(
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
    move |el| el.tooltip(move |_, cx| cx.new(|_| Tip { text: text.clone(), keys }).into())
}

impl Clipdat {
    /// Records an element's window-space bounds (for drag math and menu anchors).
    pub fn probe_el(&self, id: &'static str) -> impl IntoElement {
        let probes = self.probes.clone();
        let me = self.me.clone();
        canvas(
            move |bounds, _window, cx| {
                let mut p = probes.borrow_mut();
                if p.get(id) != Some(&bounds) {
                    p.insert(id, bounds);
                    // Layout-dependent content (timeline tiles, menus) needs one more frame.
                    let me = me.clone();
                    cx.defer(move |cx| {
                        let _ = me.update(cx, |_, cx| cx.notify());
                    });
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
        div()
            .id(id)
            .size(px(box_size))
            .flex_none()
            .flex()
            .items_center()
            .justify_center()
            .rounded(px(box_size * 0.36))
            .cursor_pointer()
            .hover(|s| s.bg(hover()))
            .child(icon(name, size, text2()))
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
        div()
            .id(id)
            .group("btn")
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
            .when(primary, |d| d.bg(white()).hover(|s| s.bg(gpui::rgb(0xf5f5f8))))
            .when(!primary, |d| d.children(btn_face(14.)))
            .when_some(icon_name, |d, n| d.child(icon(n, 19., if primary { gpui::rgb(0x5d5c63).into() } else { fg })))
            .when(!label.is_empty(), |d| d.child(div().child(label)))
            .on_click(cx.listener(move |this, _, window, cx| {
                on(this, window, cx);
                cx.notify();
            }))
    }

    pub fn play_button(&self, id: &'static str, cx: &mut Context<Self>) -> Stateful<Div> {
        div()
            .id(id)
            .group("btn")
            .relative()
            .w(px(54.))
            .h(px(42.))
            .flex()
            .flex_none()
            .items_center()
            .justify_center()
            .cursor_pointer()
            .children(play_face(15.))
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
        div()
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
                    .text_color(if on { text() } else { text2() })
                    .when(on, |d| d.children(picked_face(13.)))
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
        div()
            .id(id)
            .w(px(42.))
            .h(px(25.))
            .flex_none()
            .rounded(px(12.5))
            .bg(if on { white() } else { well() })
            .cursor_pointer()
            .relative()
            .child(
                div()
                    .absolute()
                    .top(px(4.))
                    .left(px(if on { 21. } else { 4. }))
                    .size(px(17.))
                    .rounded(px(8.5))
                    .bg(if on { on_white() } else { gpui::rgb(0x6f6f75).into() }),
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
        let held = self.drag == Some(drag);
        div()
            .id(id)
            .group("bar")
            .relative()
            .h(px(22.))
            .w_full()
            .flex()
            .items_center()
            .cursor_pointer()
            .child(self.probe_el(id))
            .child(bar(if held { 8. } else { 4. }, frac, white()).when(!held, |d| d.group_hover("bar", |s| s.h(px(6.)))))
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
        div()
            .id(id)
            .group("btn")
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
            .children(btn_face(14.))
            .child(self.probe_el(id))
            .child(div().flex_1().min_w(px(0.)).overflow_hidden().whitespace_nowrap().text_ellipsis().child(label))
            .child(icon("chev", 18., text2()))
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

/// A text box, as tall as the dropdowns.
pub fn text_box(state: &gpui::Entity<gpui_kit::component::input::InputState>) -> gpui_kit::component::input::Input {
    // Not `.h()`: the component has its own, for boxes with several lines.
    Styled::h(gpui_kit::component::input::Input::new(state), px(40.)).text_size(tx(15.))
}

/// A value next to a bar.
pub fn badge(t: impl Into<SharedString>) -> Div {
    div().min_w(px(36.)).px(px(8.)).py(px(3.)).flex().justify_center().rounded(px(13.)).bg(btn()).text_size(tx(13.5)).whitespace_nowrap().font_features(tnum()).child(t.into())
}

/// A checkbox, without its label.
pub fn check_box(on: bool, size: f32) -> Div {
    div()
        .size(px(size))
        .flex_none()
        .rounded(px(size * 0.31))
        .flex()
        .items_center()
        .justify_center()
        .when(on, |d| d.bg(white()).child(icon("check", size * 0.75, on_white())))
        .when(!on, |d| d.bg(gpui::rgb(0x1a1a1d)).border_1().border_color(line2()))
}

pub fn rgba_white(alpha: u8) -> Hsla {
    gpui::rgba(0xffffff00 | alpha as u32).into()
}
