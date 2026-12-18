//! Layouts (see `backend/layout.rs`): the list next to the shape switch, and the editor.
//!
//! The editor works on a still of the recording: on the left the whole picture, where the parts
//! are cut out; on the right the clip, where they are placed and styled.

use std::{cell::RefCell, collections::HashMap, sync::Arc};

use gpui::{
    canvas, div, img, point, prelude::*, AnyElement, Bounds, BoxShadow, ClipboardItem, Context, DispatchPhase, Entity, Hsla, MouseButton,
    MouseDownEvent, MouseMoveEvent, MouseUpEvent, ObjectFit, PathBuilder, Pixels, Point, RenderImage, SharedString, Window,
};
use gpui_kit::component::input::InputState;
use image::{imageops, Frame, RgbaImage};

use super::{
    app::{Clipdat, TITLEBAR_H},
    theme::*,
    widgets::*,
};
use crate::backend::{
    self,
    layout::{simplify, Back, Layout, Piece, Rect, Tilt, PIECE_NAMES},
};

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Part {
    Main,
    Piece(usize),
}

#[derive(Clone, Copy, PartialEq, Debug)]
enum Grip {
    Move,
    /// Top left, top right, bottom left, bottom right.
    Corner(u8),
}

#[derive(Clone, Copy, PartialEq, Debug)]
enum Knob {
    Radius,
    Border,
    Shadow,
    Opacity,
    Blur,
    Dim,
    Rot,
    Skew,
    OutRot,
    OutSkew,
}

impl Knob {
    /// Range of the value, and how it reads.
    fn range(self) -> (f64, f64) {
        match self {
            Knob::Radius => (0.0, 80.0),
            Knob::Border => (0.0, 24.0),
            Knob::Shadow => (0.0, 60.0),
            Knob::Opacity => (0.2, 1.0),
            Knob::Blur => (0.0, 1.0),
            Knob::Dim => (0.0, 0.8),
            Knob::Rot | Knob::Skew | Knob::OutRot | Knob::OutSkew => (-45.0, 45.0),
        }
    }

    fn id(self) -> &'static str {
        match self {
            Knob::Radius => "ed-k-radius",
            Knob::Border => "ed-k-border",
            Knob::Shadow => "ed-k-shadow",
            Knob::Opacity => "ed-k-opacity",
            Knob::Blur => "ed-k-blur",
            Knob::Dim => "ed-k-dim",
            Knob::Rot => "ed-k-rot",
            Knob::Skew => "ed-k-skew",
            Knob::OutRot => "ed-k-outrot",
            Knob::OutSkew => "ed-k-outskew",
        }
    }

    fn degrees(self) -> bool {
        matches!(self, Knob::Rot | Knob::Skew | Knob::OutRot | Knob::OutSkew)
    }
}

#[derive(Clone, Copy, Debug)]
enum EdDrag {
    /// Moving or sizing a part in the recording. `lock` keeps its shape (width by height, in
    /// fractions of the picture).
    Src { part: Part, grip: Grip, at: (f64, f64), start: Rect, lock: Option<f64> },
    /// Moving or sizing it on the clip.
    Out { part: Part, grip: Grip, at: (f64, f64), start: Rect },
    /// Cutting out a new piece, from where the mouse went down.
    Draw { at: (f64, f64), piece: usize },
    /// Turning a piece in the recording by its handle: the angle of the mouse from its middle.
    Turn { part: Part, start_rot: f64, start_angle: f64 },
    /// Tracing an outline: a click places a point, a drag draws freehand.
    Trace { at: (f64, f64), moved: bool },
    /// Moving a point of a piece's outline.
    Point { piece: usize, idx: usize },
    Knob(Knob),
}

/// An outline being traced around a piece.
struct Trace {
    piece: usize,
    /// Placed so far, in fractions of the straightened part.
    pts: Vec<[f64; 2]>,
    /// What's being drawn freehand, while the mouse is held.
    free: Vec<[f64; 2]>,
}

/// A line drawn over the recording, in pixels of the picture as shown.
struct Line {
    pts: Vec<(f32, f32)>,
    color: Hsla,
    width: f32,
    closed: bool,
    fill: Option<Hsla>,
}

/// The still, and the parts cut out of it for the clip.
struct Pic {
    full: Arc<RenderImage>,
    raw: Arc<RgbaImage>,
    cuts: RefCell<HashMap<[u64; 5], Arc<RenderImage>>>,
    /// Parts drawn by `layout_paint`, with their size.
    cards: RefCell<HashMap<u64, (Arc<RenderImage>, u32, u32)>>,
}

pub struct Editor {
    pub layout: Layout,
    /// Where it is in the library, or None while it's new.
    slot: Option<usize>,
    sel: Part,
    pic: Option<Pic>,
    failed: bool,
    drag: Option<EdDrag>,
    safe: bool,
    name: Entity<InputState>,
    /// The part of the recording shown on the left, in fractions of it; square in them, as the
    /// view has the recording's shape. None shows all of it.
    zoom: Option<Rect>,
    trace: Option<Trace>,
}

const SWATCHES: [u32; 8] = [0xffffff, 0x000000, 0xff4a40, 0xffc83d, 0x3ddc84, 0x3d8bff, 0xb36bff, 0xff6ec7];
/// Outline colours of the parts, in turn.
const MARKS: [u32; 6] = [0xffc83d, 0x3ddc84, 0x3d8bff, 0xb36bff, 0xff6ec7, 0x4dd6e0];

fn mark(part: Part) -> Hsla {
    match part {
        Part::Main => white(),
        Part::Piece(i) => gpui::rgb(MARKS[i % MARKS.len()]).into(),
    }
}

fn frac_in(b: Bounds<Pixels>, p: Point<Pixels>) -> (f64, f64) {
    let (w, h) = (f32::from(b.size.width).max(1.0), f32::from(b.size.height).max(1.0));
    (((f32::from(p.x) - f32::from(b.origin.x)) / w) as f64, ((f32::from(p.y) - f32::from(b.origin.y)) / h) as f64)
}

/// GPUI wants BGRA.
fn render_image(mut pic: RgbaImage) -> Arc<RenderImage> {
    pic.pixels_mut().for_each(|p| p.0.swap(0, 2));
    Arc::new(RenderImage::new(vec![Frame::new(pic)]))
}

impl Pic {
    fn load(path: &std::path::Path) -> Option<Pic> {
        let raw = image::open(path).ok()?.into_rgba8();
        Some(Pic { full: render_image(raw.clone()), raw: Arc::new(raw), cuts: RefCell::new(HashMap::new()), cards: RefCell::new(HashMap::new()) })
    }

    /// The part `r` of the still, or a small blurred copy of it.
    fn cut(&self, r: Rect, blurred: bool) -> Arc<RenderImage> {
        let key = [r.x.to_bits(), r.y.to_bits(), r.w.to_bits(), r.h.to_bits(), blurred as u64];
        if let Some(i) = self.cuts.borrow().get(&key) {
            return i.clone();
        }
        let (w, h) = (self.raw.width() as f64, self.raw.height() as f64);
        let r = r.clamped(0.001);
        let (x, y) = ((r.x * w) as u32, (r.y * h) as u32);
        let (cw, ch) = (((r.w * w) as u32).max(1).min(self.raw.width() - x), ((r.h * h) as u32).max(1).min(self.raw.height() - y));
        let mut part = imageops::crop_imm(self.raw.as_ref(), x, y, cw, ch).to_image();
        if blurred {
            let small = imageops::thumbnail(&part, 48, (48 * ch / cw.max(1)).max(1));
            part = imageops::blur(&small, 2.5);
        }
        let out = render_image(part);
        self.cuts.borrow_mut().insert(key, out.clone());
        out
    }

    /// `p` as `layout_paint::card` draws it, and its size.
    fn card(&self, p: &Piece, tw: u32, th: u32, k: f64) -> (Arc<RenderImage>, u32, u32) {
        use std::hash::{Hash, Hasher};
        let mut h = std::collections::hash_map::DefaultHasher::new();
        format!("{p:?}").hash(&mut h);
        (tw, th, k.to_bits()).hash(&mut h);
        let key = h.finish();
        if let Some(c) = self.cards.borrow().get(&key) {
            return c.clone();
        }
        let pic = super::layout_paint::card(&self.raw, p, tw, th, k);
        let (w, h) = pic.dimensions();
        let out = (render_image(pic), w, h);
        self.cards.borrow_mut().insert(key, out.clone());
        out
    }

    fn images(&self) -> usize {
        self.cuts.borrow().len() + self.cards.borrow().len()
    }

    fn drop_all(&self, window: &mut Window) {
        for (_, c) in self.cuts.borrow_mut().drain() {
            let _ = window.drop_image(c);
        }
        for (_, (c, _, _)) in self.cards.borrow_mut().drain() {
            let _ = window.drop_image(c);
        }
    }
}

/// Paints lines over the recording; `at` is where the picture's top left is in the canvas.
fn lines_canvas(lines: Vec<Line>) -> impl IntoElement {
    canvas(
        |_, _, _| {},
        move |b, _, window, _| {
            let o = b.origin;
            let at = |(x, y): (f32, f32)| point(o.x + px(x), o.y + px(y));
            for l in &lines {
                if l.pts.len() < 2 {
                    continue;
                }
                if let Some(fill) = l.fill {
                    let mut p = PathBuilder::fill();
                    p.move_to(at(l.pts[0]));
                    l.pts[1..].iter().for_each(|q| p.line_to(at(*q)));
                    p.close();
                    if let Ok(path) = p.build() {
                        window.paint_path(path, fill);
                    }
                }
                let mut p = PathBuilder::stroke(px(l.width));
                p.move_to(at(l.pts[0]));
                l.pts[1..].iter().for_each(|q| p.line_to(at(*q)));
                if l.closed {
                    p.close();
                }
                if let Ok(path) = p.build() {
                    window.paint_path(path, l.color);
                }
            }
        },
    )
    .absolute()
    .inset_0()
}

/// The part of the recording to show while working on `p`: around it, with room.
fn zoom_on(l: &Layout, p: &Piece) -> Rect {
    let a = l.src_aspect;
    let cs = p.src_corners(a, 1.0).map(|c| (c.0 / a, c.1));
    let (x0, x1) = cs.iter().fold((f64::MAX, f64::MIN), |(lo, hi), c| (lo.min(c.0), hi.max(c.0)));
    let (y0, y1) = cs.iter().fold((f64::MAX, f64::MIN), |(lo, hi), c| (lo.min(c.1), hi.max(c.1)));
    let size = ((x1 - x0).max(y1 - y0) * 1.7).clamp(0.12, 1.0);
    let (cx, cy) = ((x0 + x1) / 2.0, (y0 + y1) / 2.0);
    Rect::new((cx - size / 2.0).clamp(0.0, 1.0 - size), (cy - size / 2.0).clamp(0.0, 1.0 - size), size, size)
}

fn uv_clamped((u, v): (f64, f64)) -> [f64; 2] {
    [u.clamp(0.0, 1.0), v.clamp(0.0, 1.0)]
}

fn dist(a: (f64, f64), b: (f64, f64)) -> f64 {
    (a.0 - b.0).hypot(a.1 - b.1)
}

/// The size of a probed box.
fn size_of(b: Bounds<Pixels>) -> (f64, f64) {
    (f32::from(b.size.width).max(1.0) as f64, f32::from(b.size.height).max(1.0) as f64)
}

impl Clipdat {
    // ------------------------------------------------------------ the library

    /// The layouts this recording can use: made on recordings of its shape.
    fn usable_layouts(&self) -> Vec<(usize, &Layout)> {
        let aspect = self.info.as_ref().map_or(0.0, |i| i.aspect);
        self.settings.layouts.iter().enumerate().filter(|(_, l)| l.suits(aspect)).collect()
    }

    /// Keeps the layout in use the one picked in the library, and only on recordings it suits.
    pub fn sync_layout(&mut self) {
        let rotated = self.info.as_ref().is_some_and(|i| i.rotated);
        let aspect = self.info.as_ref().map_or(0.0, |i| i.aspect);
        let want = self.settings.layout_id.and_then(|id| self.settings.layouts.iter().find(|l| l.id == id)).filter(|l| !rotated && l.suits(aspect));
        if want != self.settings.adv.layout.as_ref() {
            let had = self.settings.adv.layout.is_some();
            self.settings.adv.layout = want.cloned();
            match want {
                Some(l) => self.settings.adv.crop = l.shape.clone(),
                None if had => self.settings.adv.crop = self.settings.shape.clone(),
                None => {}
            }
        }
    }

    pub fn use_layout(&mut self, id: Option<u64>, cx: &mut Context<Self>) {
        self.settings.layout_id = id;
        self.sync_layout();
        self.layout_menu = false;
        self.changed(cx);
    }

    /// The list of layouts, beside the shape switch.
    pub fn layout_menu(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let (_, top, bottom) = self.video_inset();
        let e = self.glide("layout-menu", 0., 1., 140);
        let current = self.settings.adv.layout.as_ref().map(|l| l.id);
        let usable = self.usable_layouts();
        let other = self.settings.layouts.len() - usable.len();
        let mut row = |i: usize, l: &Layout| {
            let (id, on) = (l.id, current == Some(l.id));
            let hid = SharedString::from(format!("lay-{id}"));
            let h = self.hover(&hid.clone().into());
            div()
                .id(hid.clone())
                .relative()
                .h(px(40.))
                .pl(px(12.))
                .pr(px(4.))
                .flex()
                .items_center()
                .gap(px(8.))
                .rounded(px(12.))
                .cursor_pointer()
                .bg(hover().opacity(h.max(on as u8 as f32 * 0.7)))
                .map(self.hoverable(hid.into()))
                .child(div().w(px(16.)).child(if on { icon("check", 16., text()).into_any_element() } else { div().into_any_element() }))
                .child(div().flex_1().min_w(px(0.)).overflow_hidden().whitespace_nowrap().child(SharedString::from(l.name.clone())))
                .child(badge(if l.shape == "11" { "1:1" } else { "9:16" }))
                .child(self.ib(("lay-edit", i), "tune", 16., 30., cx, move |this, window, cx| {
                    // Not also a click on the row, which would pick or drop the layout.
                    cx.stop_propagation();
                    this.open_layout_editor(Some(i), window, cx)
                }).map(tip("Edit", &[])))
                .child(self.ib(("lay-del", i), "x", 15., 30., cx, move |this, _, cx| {
                    cx.stop_propagation();
                    if this.settings.layouts.get(i).is_some() {
                        let gone = this.settings.layouts.remove(i);
                        if this.settings.layout_id == Some(gone.id) {
                            this.settings.layout_id = None;
                        }
                        this.sync_layout();
                        this.toast(format!("Deleted “{}”", gone.name), false);
                        this.changed(cx);
                    }
                }).map(tip("Delete", &[])))
                .on_click(cx.listener(move |this, _, _, cx| this.use_layout(if on { None } else { Some(id) }, cx)))
        };
        div()
            .absolute()
            .top(px(top))
            .bottom(px(bottom))
            .left(px(34. + 62. + 10.))
            .flex()
            .items_center()
            .child(
                div()
                    .id("layout-menu")
                    .occlude()
                    .relative()
                    .left(px(-8. * (1. - e)))
                    .opacity(e)
                    .w(px(330.))
                    .p(px(8.))
                    .rounded(px(18.))
                    .shadow_lg()
                    .children(panel_face(18.))
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .child(
                        div()
                            .relative()
                            .flex()
                            .flex_col()
                            .gap(px(2.))
                            .child(div().px(px(12.)).pt(px(6.)).pb(px(8.)).child("Layouts"))
                            .when(usable.is_empty(), |d| {
                                d.child(div().px(px(12.)).pb(px(10.)).text_size(tx(13.)).text_color(text3()).child(
                                    "Put the kill feed, scoreboard or minimap on top of an upright or square clip. Made once, used for every recording of that game.",
                                ))
                            })
                            .children(usable.iter().map(|(i, l)| row(*i, l)))
                            .when(other > 0, |d| {
                                d.child(div().px(px(12.)).py(px(6.)).text_size(tx(12.)).text_color(text3()).child(format!(
                                    "{other} more for recordings of another shape"
                                )))
                            })
                            .child(div().my(px(6.)).h(px(1.)).bg(line()))
                            .child(
                                div()
                                    .flex()
                                    .gap(px(6.))
                                    .child(self.button("lay-new", Some("plus"), "New layout", false, cx, |this, window, cx| this.open_layout_editor(None, window, cx)).flex_1())
                                    .child(self.button("lay-paste", Some("copy"), "", false, cx, |this, _, cx| this.paste_layout(cx)).map(tip("Add a layout someone copied", &[])))
                                    .when_some(current, |d, _| {
                                        d.child(self.button("lay-copy", Some("export"), "", false, cx, |this, _, cx| this.copy_layout(cx)).map(tip("Copy this layout, to share it", &[])))
                                    }),
                            ),
                    ),
            )
    }

    fn copy_layout(&mut self, cx: &mut Context<Self>) {
        if let Some(json) = self.settings.adv.layout.as_ref().and_then(|l| serde_json::to_string(l).ok()) {
            cx.write_to_clipboard(ClipboardItem::new_string(json));
            self.toast("Layout copied. Paste it in Clipdat with the button next to Copy", false);
        }
    }

    fn paste_layout(&mut self, cx: &mut Context<Self>) {
        let text = cx.read_from_clipboard().and_then(|c| c.text()).unwrap_or_default();
        match serde_json::from_str::<Layout>(text.trim()) {
            Ok(mut l) if l.src_aspect > 0.0 => {
                l.id = self.settings.layouts.iter().map(|l| l.id).max().unwrap_or(0) + 1;
                if l.name.trim().is_empty() {
                    l.name = "Pasted layout".into();
                }
                let (id, name) = (l.id, l.name.clone());
                self.settings.layouts.push(l);
                self.toast(format!("Added “{name}”"), false);
                self.use_layout(Some(id), cx);
            }
            _ => self.toast("There's no layout on the clipboard", true),
        }
    }

    // ------------------------------------------------------------ the editor

    pub fn open_layout_editor(&mut self, slot: Option<usize>, window: &mut Window, cx: &mut Context<Self>) {
        let (Some(path), Some(info)) = (self.path.clone(), self.info.as_ref()) else { return };
        if info.rotated {
            self.toast("Phone videos are upright already", true);
            return;
        }
        let layout = match slot.and_then(|i| self.settings.layouts.get(i)) {
            Some(l) => l.clone(),
            None => {
                let shape = if self.settings.adv.crop == "11" { "11" } else { "916" };
                let mut l = Layout::new(shape, info.aspect);
                l.name = format!("Layout {}", self.settings.layouts.len() + 1);
                l
            }
        };
        let name = layout.name.clone();
        let name = cx.new(|cx| InputState::new(window, cx).placeholder("Name, like the game it's for").default_value(name));
        self.layout_menu = false;
        if !self.paused {
            self.toggle_pause();
        }
        self.editor = Some(Editor { layout, slot, sel: Part::Main, pic: None, failed: false, drag: None, safe: false, name, zoom: None, trace: None });
        let t = self.time;
        cx.spawn(async move |this, cx| {
            let out = backend::settings::cache_dir().join("layout-still.jpg");
            let o = out.clone();
            let ok = backend::run(async move { backend::layout::still(&path, t, &o).await }).await.is_ok();
            let pic = if ok { cx.background_executor().spawn(async move { Pic::load(&out) }).await } else { None };
            let _ = this.update(cx, |this, cx| {
                if let Some(ed) = &mut this.editor {
                    ed.failed = pic.is_none();
                    ed.pic = pic;
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    pub fn close_layout_editor(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(pic) = self.editor.take().and_then(|e| e.pic) {
            pic.drop_all(window);
            let _ = window.drop_image(pic.full);
        }
        self.focus.focus(window, cx);
        cx.notify();
    }

    fn save_layout(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(ed) = &mut self.editor else { return };
        let name = ed.name.read(cx).value().trim().to_string();
        let mut l = ed.layout.clone();
        l.name = if name.is_empty() { "Layout".into() } else { name };
        l.settle();
        let slot = ed.slot.filter(|i| *i < self.settings.layouts.len());
        if let Some(i) = slot {
            self.settings.layouts[i] = l.clone();
        } else {
            l.id = self.settings.layouts.iter().map(|l| l.id).max().unwrap_or(0) + 1;
            self.settings.layouts.push(l.clone());
        }
        self.use_layout(Some(l.id), cx);
        // A layout is for clipping.
        if !self.clip_on {
            self.set_clip_mode(true);
        }
        self.close_layout_editor(window, cx);
    }

    /// Esc in the editor: stops tracing, or closes it.
    pub fn editor_escape(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.editor.as_ref().is_some_and(|e| e.trace.is_some()) {
            self.end_trace(false, cx);
        } else {
            self.close_layout_editor(window, cx);
        }
    }

    /// Delete, while the editor is open: the picked piece goes. While tracing, Backspace takes
    /// back the last point and Enter finishes.
    pub fn editor_key(&mut self, key: &str, cx: &mut Context<Self>) -> bool {
        let Some(ed) = &mut self.editor else { return false };
        if let Some(t) = &mut ed.trace {
            match key {
                "backspace" | "delete" => {
                    t.pts.pop();
                    cx.notify();
                }
                "enter" => self.end_trace(true, cx),
                _ => {}
            }
            return true;
        }
        if matches!(key, "delete" | "backspace") {
            if let Part::Piece(i) = ed.sel {
                if i < ed.layout.pieces.len() {
                    ed.layout.pieces.remove(i);
                    ed.sel = Part::Main;
                    cx.notify();
                }
            }
        }
        true
    }

    fn ed(&mut self) -> &mut Editor {
        self.editor.as_mut().expect("the editor is open")
    }

    fn piece_mut(l: &mut Layout, part: Part) -> Option<&mut Piece> {
        match part {
            Part::Main => Some(&mut l.main),
            Part::Piece(i) => l.pieces.get_mut(i),
        }
    }

    /// The first of the usual names no piece has yet.
    fn free_name(&self) -> &'static str {
        let taken = |n: &str| self.editor.as_ref().is_some_and(|e| e.layout.pieces.iter().any(|p| p.name == n));
        PIECE_NAMES.into_iter().find(|n| !taken(n)).unwrap_or("Part")
    }

    /// Starts tracing the outline of piece `i`, zoomed in on it.
    fn start_trace(&mut self, i: usize, cx: &mut Context<Self>) {
        let ed = self.ed();
        let Some(p) = ed.layout.pieces.get(i) else { return };
        ed.zoom = Some(zoom_on(&ed.layout, p));
        ed.trace = Some(Trace { piece: i, pts: Vec::new(), free: Vec::new() });
        ed.sel = Part::Piece(i);
        cx.notify();
    }

    /// Stops tracing; with `keep`, the outline becomes the piece's (if it has 3 points or more).
    fn end_trace(&mut self, keep: bool, cx: &mut Context<Self>) {
        let ed = self.ed();
        let Some(t) = ed.trace.take() else { return };
        if keep {
            if t.pts.len() < 3 {
                ed.trace = Some(t);
                self.toast("Place at least 3 points around it", true);
                return;
            }
            if let Some(p) = ed.layout.pieces.get_mut(t.piece) {
                p.mask = t.pts;
            }
        }
        cx.notify();
    }

    fn add_piece(&mut self, name: &str, from: Rect) -> usize {
        let ed = self.ed();
        let n = ed.layout.pieces.len();
        let y = 0.06 + 0.1 * (n % 6) as f64;
        ed.layout.pieces.push(Piece { name: name.into(), from, to: Rect::new(0.1, y, 0.8, 0.0), ..Piece::default() });
        ed.layout.settle();
        ed.sel = Part::Piece(n);
        n
    }

    fn ed_down(&mut self, drag: EdDrag, cx: &mut Context<Self>) {
        if let Some(ed) = &mut self.editor {
            ed.drag = Some(drag);
            match drag {
                EdDrag::Src { part, .. } | EdDrag::Out { part, .. } => ed.sel = part,
                EdDrag::Draw { piece, .. } | EdDrag::Point { piece, .. } => ed.sel = Part::Piece(piece),
                EdDrag::Turn { part, .. } => ed.sel = part,
                EdDrag::Trace { .. } | EdDrag::Knob(_) => {}
            }
        }
        cx.notify();
    }

    fn ed_drag_to(&mut self, pos: Point<Pixels>, cx: &mut Context<Self>) {
        let (src, out) = (self.probe("ed-src"), self.probe("ed-out"));
        let knob = self.editor.as_ref().and_then(|e| match e.drag {
            Some(EdDrag::Knob(k)) => self.probe(k.id()),
            _ => None,
        });
        let Some(ed) = &mut self.editor else { return };
        let Some(drag) = ed.drag else { return };
        let l = &mut ed.layout;
        match drag {
            EdDrag::Src { part, grip: Grip::Corner(c), start, .. } if Self::piece_mut(l, part).is_some_and(|p| p.tilted()) => {
                // Sized along its own sides, the opposite corner staying put.
                let Some(b) = src else { return };
                let (sw, sh) = size_of(b);
                let f = frac_in(b, pos);
                let Some(p) = Self::piece_mut(l, part) else { return };
                let (left, top) = (c % 2 == 0, c < 2);
                let was = Piece { from: start, mask: Vec::new(), ..p.clone() };
                let fixed = was.to_src((if left { 1.0 } else { 0.0 }, if top { 1.0 } else { 0.0 }), sw, sh);
                let t = Tilt::new(p.rot, p.skew);
                let (du, dv) = t.invert((f.0 * sw - fixed.0, f.1 * sh - fixed.1));
                let (su, sv) = (if left { -1.0 } else { 1.0 }, if top { -1.0 } else { 1.0 });
                let (lw, lh) = ((du * su).max(4.0), (dv * sv).max(4.0));
                let (ox, oy) = t.apply((su * lw / 2.0, sv * lh / 2.0));
                let (mx, my) = ((fixed.0 + ox) / sw, (fixed.1 + oy) / sh);
                let (w, h) = ((lw / sw).min(1.0), (lh / sh).min(1.0));
                p.from = Rect::new(mx - w / 2.0, my - h / 2.0, w, h);
                l.settle();
            }
            EdDrag::Src { part, grip, at, start, lock } => {
                let Some(b) = src else { return };
                let f = frac_in(b, pos);
                let (dx, dy) = (f.0 - at.0, f.1 - at.1);
                let r = match grip {
                    Grip::Move => Rect { x: (start.x + dx).clamp(0.0, 1.0 - start.w), y: (start.y + dy).clamp(0.0, 1.0 - start.h), ..start },
                    Grip::Corner(c) => {
                        let (left, top) = (c % 2 == 0, c < 2);
                        let (mut x0, mut y0, mut x1, mut y1) = (start.x, start.y, start.x + start.w, start.y + start.h);
                        if left { x0 = (x0 + dx).clamp(0.0, x1 - 0.01) } else { x1 = (x1 + dx).clamp(x0 + 0.01, 1.0) }
                        if top { y0 = (y0 + dy).clamp(0.0, y1 - 0.01) } else { y1 = (y1 + dy).clamp(y0 + 0.01, 1.0) }
                        let mut r = Rect::new(x0, y0, x1 - x0, y1 - y0);
                        if let Some(a) = lock {
                            // The width leads; the height follows, from the corner that stays put.
                            let w = r.w.min(if top { start.y + start.h } else { 1.0 - start.y } * a);
                            let h = w / a;
                            r = Rect::new(if left { start.x + start.w - w } else { start.x }, if top { start.y + start.h - h } else { start.y }, w, h);
                        }
                        r
                    }
                };
                if let Some(p) = Self::piece_mut(l, part) {
                    p.from = r.clamped(0.005);
                }
                if part == Part::Main && lock.is_some() {
                    l.main.to = Rect::FULL;
                }
                l.settle();
            }
            EdDrag::Out { part, grip, at, start } => {
                let Some(b) = out else { return };
                let f = frac_in(b, pos);
                let (dx, dy) = (f.0 - at.0, f.1 - at.1);
                let to = match grip {
                    Grip::Move => {
                        // Snaps to the edges and the middle of the clip.
                        let snap = |v: f64, size: f64| {
                            [0.0, 0.5 - size / 2.0, 1.0 - size].into_iter().find(|s| (v - s).abs() < 0.012).unwrap_or(v)
                        };
                        Rect { x: snap(start.x + dx, start.w), y: snap(start.y + dy, start.h), ..start }
                    }
                    Grip::Corner(_) => {
                        let mut w = (start.w + dx).clamp(0.05, 1.5);
                        // To the full width, or the right edge.
                        if (w - 1.0).abs() < 0.015 {
                            w = 1.0;
                        } else if (start.x + w - 1.0).abs() < 0.012 {
                            w = 1.0 - start.x;
                        }
                        Rect { w, ..start }
                    }
                };
                if let Some(p) = Self::piece_mut(l, part) {
                    p.to = to;
                }
                l.settle();
            }
            EdDrag::Draw { at, piece } => {
                let Some(b) = src else { return };
                let f = frac_in(b, pos);
                let (f0, f1) = (f.0.clamp(0.0, 1.0), f.1.clamp(0.0, 1.0));
                if let Some(p) = l.pieces.get_mut(piece) {
                    p.from = Rect::new(at.0.min(f0), at.1.min(f1), (at.0 - f0).abs().max(0.004), (at.1 - f1).abs().max(0.004));
                }
                l.settle();
            }
            EdDrag::Turn { part, start_rot, start_angle } => {
                let Some(b) = src else { return };
                let (sw, sh) = size_of(b);
                let f = frac_in(b, pos);
                let Some(p) = Self::piece_mut(l, part) else { return };
                let (mx, my) = p.to_src((0.5, 0.5), sw, sh);
                let angle = (f.1 * sh - my).atan2(f.0 * sw - mx).to_degrees();
                let mut rot = start_rot + angle - start_angle;
                while rot > 180.0 {
                    rot -= 360.0;
                }
                while rot <= -180.0 {
                    rot += 360.0;
                }
                // Square again, near square.
                rot = [-180.0, -90.0, 0.0, 90.0, 180.0].into_iter().find(|s: &f64| (rot - s).abs() < 1.5).unwrap_or((rot * 2.0).round() / 2.0);
                p.rot = rot;
                l.settle();
            }
            EdDrag::Trace { at, moved } => {
                let Some(b) = src else { return };
                let (sw, sh) = size_of(b);
                let f = frac_in(b, pos);
                let (Some(t), here) = (ed.trace.as_mut(), (f.0 * sw, f.1 * sh)) else { return };
                let Some(p) = l.pieces.get(t.piece) else { return };
                let start = (at.0 * sw, at.1 * sh);
                if !moved {
                    // A drag, not a click: drawing freehand.
                    if dist(here, start) < 5.0 {
                        return;
                    }
                    ed.drag = Some(EdDrag::Trace { at, moved: true });
                    t.free = vec![uv_clamped(p.from_src(start, sw, sh))];
                }
                let last = t.free.last().map(|q| p.to_src((q[0], q[1]), sw, sh));
                if last.is_none_or(|q| dist(q, here) > 2.5) {
                    t.free.push(uv_clamped(p.from_src(here, sw, sh)));
                }
            }
            EdDrag::Point { piece, idx } => {
                let Some(b) = src else { return };
                let (sw, sh) = size_of(b);
                let f = frac_in(b, pos);
                if let Some(p) = l.pieces.get_mut(piece) {
                    let q = uv_clamped(p.from_src((f.0 * sw, f.1 * sh), sw, sh));
                    if let Some(m) = p.mask.get_mut(idx) {
                        *m = q;
                    }
                }
            }
            EdDrag::Knob(k) => {
                let Some(b) = knob else { return };
                let (lo, hi) = k.range();
                let v = lo + frac_in(b, pos).0.clamp(0.0, 1.0) * (hi - lo);
                let v = if k.degrees() {
                    // Half degrees, and straight near straight.
                    if v.abs() < 0.75 { 0.0 } else { (v * 2.0).round() / 2.0 }
                } else if hi > 2.0 {
                    v.round()
                } else {
                    (v * 100.0).round() / 100.0
                };
                let sel = ed.sel;
                match k {
                    Knob::Blur => l.blur = v,
                    Knob::Dim => l.dim = v,
                    _ => {
                        if let Some(p) = Self::piece_mut(l, sel) {
                            match k {
                                Knob::Radius => p.style.radius = v,
                                Knob::Border => p.style.border = v,
                                Knob::Shadow => p.style.shadow = v,
                                Knob::Rot => p.rot = v,
                                Knob::Skew => p.skew = v,
                                Knob::OutRot => p.out_rot = v,
                                Knob::OutSkew => p.out_skew = v,
                                _ => p.style.opacity = v,
                            }
                        }
                        l.settle();
                    }
                }
            }
        }
        cx.notify();
    }

    fn ed_up(&mut self, cx: &mut Context<Self>) {
        let src = self.probe("ed-src");
        let Some(ed) = &mut self.editor else { return };
        if let (Some(EdDrag::Trace { at, moved }), Some(b), Some(t)) = (ed.drag, src, ed.trace.as_mut()) {
            ed.drag = None;
            let (sw, sh) = size_of(b);
            let Some(p) = ed.layout.pieces.get(t.piece) else { return };
            let to = |q: &[f64; 2]| p.to_src((q[0], q[1]), sw, sh);
            let from = |q: (f64, f64)| uv_clamped(p.from_src(q, sw, sh));
            // Near enough to the first point to close the outline.
            let near = 12.0;
            let mut close = false;
            if moved {
                let drawn: Vec<[f64; 2]> = t.free.iter().map(|q| { let (x, y) = to(q); [x, y] }).collect();
                let mut drawn: Vec<[f64; 2]> = simplify(&drawn, 1.5, 48).into_iter().map(|q| from((q[0], q[1]))).collect();
                if t.pts.last().zip(drawn.first()).is_some_and(|(a, b)| dist(to(a), to(b)) < 4.0) {
                    drawn.remove(0);
                }
                t.pts.extend(drawn);
                let first = t.pts.first().cloned();
                if let (Some(f), Some(l)) = (first, t.pts.last().cloned()) {
                    if t.pts.len() > 3 && dist(to(&f), to(&l)) < near {
                        t.pts.pop();
                        close = true;
                    }
                }
            } else {
                let here = (at.0 * sw, at.1 * sh);
                if t.pts.len() >= 3 && dist(to(&t.pts[0]), here) < near {
                    close = true;
                } else {
                    t.pts.push(from(here));
                }
            }
            t.free.clear();
            if t.pts.len() > 48 {
                let shown: Vec<[f64; 2]> = t.pts.iter().map(|q| { let (x, y) = to(q); [x, y] }).collect();
                t.pts = simplify(&shown, 1.0, 48).into_iter().map(|q| from((q[0], q[1]))).collect();
            }
            if close {
                self.end_trace(true, cx);
            }
            cx.notify();
            return;
        }
        // A click without a drag makes no piece.
        if let Some(EdDrag::Draw { piece, .. }) = ed.drag {
            if ed.layout.pieces.get(piece).is_some_and(|p| p.from.w < 0.008 || p.from.h < 0.008) {
                ed.layout.pieces.remove(piece);
                ed.sel = Part::Main;
            }
        }
        ed.drag = None;
        cx.notify();
    }

    /// Follows the mouse anywhere in the window while something is dragged (see `drag_tracker`).
    fn ed_tracker(&self) -> impl IntoElement {
        let me = self.me.clone();
        canvas(
            |_, _, _| {},
            move |_, _, window, _| {
                let m = me.clone();
                window.on_mouse_event(move |ev: &MouseMoveEvent, phase, _, cx| {
                    if phase == DispatchPhase::Bubble {
                        let held = ev.pressed_button == Some(MouseButton::Left);
                        let _ = m.update(cx, |this, cx| if held { this.ed_drag_to(ev.position, cx) } else { this.ed_up(cx) });
                    }
                });
                let m = me.clone();
                window.on_mouse_event(move |ev: &MouseUpEvent, phase, _, cx| {
                    if phase == DispatchPhase::Bubble && ev.button == MouseButton::Left {
                        let _ = m.update(cx, |this, cx| this.ed_up(cx));
                    }
                });
            },
        )
        .absolute()
        .size_0()
    }

    pub fn layout_editor(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        // Pictures of earlier sizes aren't needed any more.
        if let Some(pic) = self.editor.as_ref().and_then(|e| e.pic.as_ref()).filter(|p| p.images() > 60 && self.editor.as_ref().is_some_and(|e| e.drag.is_none())) {
            pic.drop_all(window);
        }
        let Some(ed) = self.editor.as_ref() else { return div().into_any_element() };
        let e = self.glide("editor", 0., 1., 180);
        let title = if ed.slot.is_some() { "Edit layout" } else { "New layout" };
        let shape: &'static str = if ed.layout.shape == "11" { "11" } else { "916" };
        let dragging = ed.drag.is_some();
        div()
            .id("ed-scrim")
            .absolute()
            .inset_0()
            .occlude()
            .bg(black().opacity(0.6 * e))
            .flex()
            .items_center()
            .justify_center()
            .p(px(16.))
            .pt(px(TITLEBAR_H))
            .when(dragging, |d| d.child(self.ed_tracker()))
            .child(
                div()
                    .id("ed")
                    .occlude()
                    .relative()
                    .top(px(16. * (1. - e)))
                    .opacity(e)
                    .size_full()
                    .max_w(px(1500.))
                    .max_h(px(900.))
                    .rounded(px(24.))
                    .shadow_lg()
                    .children(panel_face(24.))
                    .flex()
                    .flex_col()
                    .child(
                        // The header.
                        div()
                            .relative()
                            .flex()
                            .items_center()
                            .gap(px(12.))
                            .px(px(20.))
                            .py(px(14.))
                            .border_b_1()
                            .border_color(line())
                            .child(div().text_size(tx(19.)).whitespace_nowrap().child(title))
                            .child(div().w(px(280.)).child(text_box(&ed.name)))
                            .child(self.seg("ed-shape", shape, vec![("916", "9:16".into(), false), ("11", "1:1".into(), false)], false, cx, |this, v: &'static str| {
                                let ed = this.ed();
                                if ed.layout.shape != v {
                                    let fills = ed.layout.main_fills();
                                    ed.layout.shape = v.into();
                                    if fills { ed.layout.fill_main() } else { ed.layout.fit_main() }
                                    ed.layout.settle();
                                }
                            }))
                            .child(div().flex_1())
                            .child(self.button("ed-cancel", None, "Cancel", false, cx, |this, window, cx| this.close_layout_editor(window, cx)))
                            .child(self.button("ed-save", Some("check"), "Save and use", true, cx, |this, window, cx| this.save_layout(window, cx))),
                    )
                    .child(
                        div()
                            .relative()
                            .flex_1()
                            .min_h(px(0.))
                            .flex()
                            .gap(px(18.))
                            .p(px(18.))
                            .child(self.ed_source(cx))
                            .child(self.ed_clip(cx))
                            .child(self.ed_inspector(cx)),
                    ),
            )
            .into_any_element()
    }

    /// Starts moving or sizing a part in the recording.
    fn src_down(cx: &Context<Self>, part: Part, grip: Grip, start: Rect, lock: Option<f64>) -> Box<dyn Fn(&MouseDownEvent, &mut Window, &mut gpui::App)> {
        Box::new(cx.listener(move |this, ev: &MouseDownEvent, _, cx| {
            let Some(b) = this.probe("ed-src") else { return };
            this.ed_down(EdDrag::Src { part, grip, at: frac_in(b, ev.position), start, lock }, cx);
            cx.stop_propagation();
        }))
    }

    /// The whole recording (or the part zoomed in on), with the parts cut out of it.
    fn ed_source(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let ed = self.editor.as_ref().unwrap();
        let l = &ed.layout;
        let avail = self.probe("ed-src-room").map(|b| (un(b.size.width), un(b.size.height))).unwrap_or((800., 450.));
        let a = l.src_aspect as f32;
        let w = avail.0.min(avail.1 * a).max(100.);
        let h = w / a;
        // The whole picture, as big as the zoom makes it; the view shows a window of it.
        let view = ed.zoom.unwrap_or(Rect::FULL);
        let (iw, ih) = (w / view.w as f32, h / view.h as f32);
        let (sw, sh) = (iw as f64, ih as f64);
        let fills = l.main_fills();
        let canvas_aspect = l.canvas_aspect() / l.src_aspect;
        let tracing = ed.trace.as_ref().map(|t| t.piece);
        let parts: Vec<(Part, &Piece)> = std::iter::once((Part::Main, &l.main)).chain(l.pieces.iter().enumerate().map(|(i, p)| (Part::Piece(i), p))).collect();
        let mut lines = Vec::new();
        let mut marks: Vec<AnyElement> = Vec::new();
        let dot = |id: SharedString, (x, y): (f64, f64), size: f32, color: Hsla| {
            div()
                .id(id)
                .absolute()
                .left(px(x as f32 - size / 2.))
                .top(px(y as f32 - size / 2.))
                .size(px(size))
                .rounded(px(size / 2.))
                .bg(color)
                .border_2()
                .border_color(black())
                .cursor_pointer()
        };
        let pts = |p: &Piece, q: &[[f64; 2]]| q.iter().map(|q| p.to_src((q[0], q[1]), sw, sh)).map(|(x, y)| (x as f32, y as f32)).collect::<Vec<_>>();
        for (part, p) in parts {
            let r = p.from;
            let on = ed.sel == part;
            let color = mark(part);
            let lock = (part == Part::Main && fills).then_some(canvas_aspect);
            let id = SharedString::from(format!("ed-src-{part:?}"));
            let piece = match part {
                Part::Piece(i) => Some(i),
                Part::Main => None,
            };
            if tracing.is_some() {
                // Only the piece being traced, as a guide.
                if tracing == piece {
                    lines.push(Line { pts: pts(p, &[[0., 0.], [1., 0.], [1., 1.], [0., 1.]]), color: color.opacity(0.7), width: 1.5, closed: true, fill: None });
                }
                continue;
            }
            let label = if part == Part::Main { "Gameplay".to_string() } else { p.name.clone() };
            let src_down = |grip: Grip| Self::src_down(cx, part, grip, r, lock);
            if p.tilted() {
                let corners = pts(p, &[[0., 0.], [1., 0.], [1., 1.], [0., 1.]]);
                lines.push(Line { pts: corners.clone(), color, width: if on { 3. } else { 2. }, closed: true, fill: Some(color.opacity(if on { 0.16 } else { 0.1 })) });
                // Its name on its first corner; the piece moves by its body (see the picture's mouse down).
                marks.push(
                    div()
                        .absolute()
                        .left(px(corners[0].0))
                        .top(px(corners[0].1))
                        .size_0()
                        .child(
                            div()
                                .id(SharedString::from(format!("{id}-tab")))
                                .cursor_move()
                                .on_mouse_down(MouseButton::Left, src_down(Grip::Move))
                                .absolute()
                                .left(px(-2.))
                                .bottom_0()
                                .px(px(6.))
                                .py(px(1.))
                                .rounded_t(px(6.))
                                .bg(color)
                                .text_size(tx(12.))
                                .text_color(on_white())
                                .whitespace_nowrap()
                                .child(label),
                        )
                        .into_any_element(),
                );
                if on {
                    for (c, at) in [0u8, 1, 3, 2].into_iter().zip(&corners) {
                        marks.push(dot(SharedString::from(format!("{id}-c{c}")), (at.0 as f64, at.1 as f64), 14., color).on_mouse_down(MouseButton::Left, src_down(Grip::Corner(c))).into_any_element());
                    }
                }
            } else {
                let corner = |c: u8| {
                    let (left, top) = (c % 2 == 0, c < 2);
                    div()
                        .id(SharedString::from(format!("{id}-c{c}")))
                        .absolute()
                        .size(px(14.))
                        .when(left, |d| d.left(px(-7.)))
                        .when(!left, |d| d.right(px(-7.)))
                        .when(top, |d| d.top(px(-7.)))
                        .when(!top, |d| d.bottom(px(-7.)))
                        .rounded(px(7.))
                        .bg(color)
                        .border_2()
                        .border_color(black())
                        .cursor_pointer()
                        .on_mouse_down(MouseButton::Left, src_down(Grip::Corner(c)))
                };
                marks.push(
                    div()
                        .id(id.clone())
                        .absolute()
                        .left(px(r.x as f32 * iw))
                        .top(px(r.y as f32 * ih))
                        .w(px(r.w as f32 * iw))
                        .h(px(r.h as f32 * ih))
                        .border(px(if on { 3. } else { 2. }))
                        .border_color(color)
                        // The gameplay often covers the whole picture: a drag inside it cuts out a new
                        // piece, and it moves by its tab.
                        .when(part != Part::Main, |d| d.bg(color.opacity(0.12)).cursor_move().on_mouse_down(MouseButton::Left, src_down(Grip::Move)))
                        .child(
                            div()
                                .id(SharedString::from(format!("{id}-tab")))
                                .cursor_move()
                                .on_mouse_down(MouseButton::Left, src_down(Grip::Move))
                                .absolute()
                                .left(px(-2.))
                                .bottom_full()
                                .px(px(6.))
                                .py(px(1.))
                                .rounded_t(px(6.))
                                .bg(color)
                                .text_size(tx(12.))
                                .text_color(on_white())
                                .whitespace_nowrap()
                                .child(label),
                        )
                        .when(on, |d| d.children((0..4).map(corner)))
                        .into_any_element(),
                );
            }
            let Some(i) = piece else { continue };
            if p.has_mask() {
                lines.push(Line { pts: pts(p, &p.mask), color: if on { white() } else { color }, width: if on { 2. } else { 1.5 }, closed: true, fill: None });
            }
            if !on {
                continue;
            }
            // The handle to turn it by, out of the middle of its top side; of its bottom side when
            // the top is at the edge of the view (as a kill feed often is).
            let t = Tilt::new(p.rot, p.skew);
            let seen = |(x, y): (f64, f64)| {
                let (x, y) = (x / sw - view.x, y / sh - view.y);
                x > 0.02 && y > 0.03 && x < view.w - 0.02 && y < view.h - 0.03
            };
            let handle = |v: f64| {
                let (ux, uy) = t.apply((0.0, v * 2.0 - 1.0));
                let n = ux.hypot(uy).max(1e-9);
                let side = p.to_src((0.5, v), sw, sh);
                (side, (side.0 + ux / n * 26.0, side.1 + uy / n * 26.0))
            };
            let (top, knob) = if seen(handle(0.0).1) { handle(0.0) } else { handle(1.0) };
            lines.push(Line { pts: vec![(top.0 as f32, top.1 as f32), (knob.0 as f32, knob.1 as f32)], color, width: 2., closed: false, fill: None });
            let start_rot = p.rot;
            marks.push(
                dot(SharedString::from(format!("{id}-turn")), knob, 16., color)
                    .child(div().absolute().inset_0().flex().items_center().justify_center().child(icon("loop", 10., black())))
                    .on_mouse_down(MouseButton::Left, cx.listener(move |this, ev: &MouseDownEvent, _, cx| {
                        let Some(b) = this.probe("ed-src") else { return };
                        let (sw, sh) = size_of(b);
                        let f = frac_in(b, ev.position);
                        let Some(p) = this.editor.as_ref().and_then(|e| e.layout.pieces.get(i)) else { return };
                        let (mx, my) = p.to_src((0.5, 0.5), sw, sh);
                        let start_angle = (f.1 * sh - my).atan2(f.0 * sw - mx).to_degrees();
                        this.ed_down(EdDrag::Turn { part, start_rot, start_angle }, cx);
                        cx.stop_propagation();
                    }))
                    .into_any_element(),
            );
            // The points of its outline, to move; a double click takes one away.
            for (k, q) in p.mask.iter().enumerate().filter(|_| p.has_mask()) {
                let at = p.to_src((q[0], q[1]), sw, sh);
                marks.push(
                    dot(SharedString::from(format!("{id}-p{k}")), at, 10., white())
                        .on_mouse_down(MouseButton::Left, cx.listener(move |this, ev: &MouseDownEvent, _, cx| {
                            cx.stop_propagation();
                            if ev.click_count >= 2 {
                                if let Some(p) = this.ed().layout.pieces.get_mut(i).filter(|p| p.mask.len() > 3) {
                                    p.mask.remove(k);
                                }
                                cx.notify();
                                return;
                            }
                            this.ed_down(EdDrag::Point { piece: i, idx: k }, cx);
                        }))
                        .into_any_element(),
                );
            }
        }
        if let Some(t) = &ed.trace {
            if let Some(p) = l.pieces.get(t.piece) {
                let all: Vec<[f64; 2]> = t.pts.iter().chain(&t.free).cloned().collect();
                lines.push(Line { pts: pts(p, &all), color: white(), width: 2., closed: false, fill: None });
                for (k, q) in t.pts.iter().enumerate() {
                    let at = p.to_src((q[0], q[1]), sw, sh);
                    // The first is bigger: a click on it closes the outline.
                    let size = if k == 0 && t.pts.len() >= 3 { 16. } else { 9. };
                    marks.push(
                        div()
                            .absolute()
                            .left(px(at.0 as f32 - size / 2.))
                            .top(px(at.1 as f32 - size / 2.))
                            .size(px(size))
                            .rounded(px(size / 2.))
                            .bg(if k == 0 { mark(Part::Piece(t.piece)) } else { white() })
                            .border_2()
                            .border_color(black())
                            .into_any_element(),
                    );
                }
            }
        }
        let pic = ed.pic.as_ref().map(|p| p.full.clone());
        let hint = if tracing.is_some() {
            "Click around the element to place points, or hold the mouse and draw round it. Click the first point to finish."
        } else {
            "The recording. Drag on it to cut out a part: kill feed, scoreboard, minimap…"
        };
        let zoomable = matches!(ed.sel, Part::Piece(_)) || ed.zoom.is_some();
        div()
            .relative()
            .flex_1()
            .min_w(px(0.))
            .flex()
            .flex_col()
            .gap(px(10.))
            .child(
                div()
                    .h(px(30.))
                    .flex()
                    .items_center()
                    .gap(px(10.))
                    .child(div().flex_1().min_w(px(0.)).text_size(tx(13.)).text_color(text2()).child(hint))
                    .when(zoomable && tracing.is_none(), |d| {
                        let zoomed = ed.zoom.is_some();
                        d.child(
                            div()
                                .id("ed-zoom")
                                .h(px(30.))
                                .px(px(11.))
                                .flex()
                                .flex_none()
                                .items_center()
                                .rounded(px(15.))
                                .bg(btn())
                                .hover(|s| s.bg(btn_hover()))
                                .cursor_pointer()
                                .text_size(tx(13.))
                                .child(if zoomed { "Whole picture" } else { "Zoom in" })
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    let ed = this.ed();
                                    ed.zoom = match (zoomed, ed.sel) {
                                        (false, Part::Piece(i)) => ed.layout.pieces.get(i).map(|p| zoom_on(&ed.layout, p)),
                                        _ => None,
                                    };
                                    cx.notify();
                                })),
                        )
                    }),
            )
            .child(
                div()
                    .relative()
                    .flex_1()
                    .min_h(px(0.))
                    .child(self.probe_box("ed-src-room"))
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(
                        div()
                            .id("ed-src-pic")
                            .relative()
                            .w(px(w))
                            .h(px(h))
                            .overflow_hidden()
                            .bg(well())
                            .cursor_crosshair()
                            .child(
                                div()
                                    .absolute()
                                    .left(px(-(view.x as f32) * iw))
                                    .top(px(-(view.y as f32) * ih))
                                    .w(px(iw))
                                    .h(px(ih))
                                    .child(self.probe_box("ed-src"))
                                    .when_some(pic, |d, p| d.child(img(p).absolute().inset_0().size_full().object_fit(ObjectFit::Fill)))
                                    // Dims what isn't used.
                                    .child(div().absolute().inset_0().bg(black().opacity(0.25)))
                                    .child(lines_canvas(lines))
                                    .children(marks),
                            )
                            .when(ed.pic.is_none(), |d| {
                                d.child(div().absolute().inset_0().flex().items_center().justify_center().text_color(text3()).child(if ed.failed { "Couldn't take a still of this video" } else { "Taking a still…" }))
                            })
                            .on_mouse_down(MouseButton::Left, cx.listener(|this, ev: &MouseDownEvent, _, cx| {
                                let Some(b) = this.probe("ed-src") else { return };
                                let at = frac_in(b, ev.position);
                                let Some(ed) = this.editor.as_ref() else { return };
                                if ed.trace.is_some() {
                                    this.ed_down(EdDrag::Trace { at, moved: false }, cx);
                                    return;
                                }
                                // A turned piece, which has no box of its own to catch the mouse.
                                let (sw, sh) = size_of(b);
                                let hit = ed.layout.pieces.iter().enumerate().rev().find(|(_, p)| {
                                    let (u, v) = p.from_src((at.0 * sw, at.1 * sh), sw, sh);
                                    p.tilted() && (0.0..=1.0).contains(&u) && (0.0..=1.0).contains(&v)
                                });
                                if let Some((i, p)) = hit {
                                    let start = p.from;
                                    this.ed_down(EdDrag::Src { part: Part::Piece(i), grip: Grip::Move, at, start, lock: None }, cx);
                                    return;
                                }
                                let name = this.free_name();
                                let piece = this.add_piece(name, Rect::new(at.0, at.1, 0.004, 0.004));
                                this.ed_down(EdDrag::Draw { at, piece }, cx);
                            })),
                    ),
            )
    }

    /// The clip, as it will look.
    fn ed_clip(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let ed = self.editor.as_ref().unwrap();
        let l = &ed.layout;
        let room = self.probe("ed-clip-room").map(|b| un(b.size.height)).unwrap_or(600.);
        let a = l.canvas_aspect() as f32;
        let h = room.min(760.).max(200.);
        let w = h * a;
        let scale = w / 1080.;
        let fills = l.main_fills();
        // While a part is being cut out, its picture stays as it was until the mouse is let go.
        let held = match ed.drag {
            Some(EdDrag::Src { part, start, .. }) => Some((part, start)),
            _ => None,
        };
        let cut = |part: Part, p: &Piece, blurred: bool| {
            let from = held.filter(|(q, _)| *q == part).map_or(p.from, |(_, s)| s);
            ed.pic.as_ref().map(|pic| pic.cut(from, blurred))
        };
        let card = |part: Part, p: &Piece| {
            let t = l.placed(p);
            let s = &p.style;
            let b = s.border as f32 * scale;
            let r = s.radius as f32 * scale;
            let on = ed.sel == part;
            let id = SharedString::from(format!("ed-out-{part:?}"));
            let start = p.to;
            let movable = !(part == Part::Main && fills);
            let out_down = |grip: Grip| -> Box<dyn Fn(&MouseDownEvent, &mut Window, &mut gpui::App)> {
                Box::new(cx.listener(move |this, ev: &MouseDownEvent, _, cx| {
                    let Some(bounds) = this.probe("ed-out") else { return };
                    this.ed_down(EdDrag::Out { part, grip, at: frac_in(bounds, ev.position), start }, cx);
                    cx.stop_propagation();
                }))
            };
            if super::layout_paint::needed(p) {
                // Drawn here: GPUI can't turn or cut to an outline.
                let Some(pic) = ed.pic.as_ref() else { return div().into_any_element() };
                let mut q = p.clone();
                if let Some((_, s)) = held.filter(|(x, _)| *x == part) {
                    q.from = s;
                }
                if let Some(EdDrag::Turn { part: x, start_rot, .. }) = ed.drag {
                    if x == part {
                        q.rot = start_rot;
                    }
                }
                let res = 2.0;
                let (tw, th) = ((t.w as f32 * w * res).round().max(2.) as u32, (t.h as f32 * h * res).round().max(2.) as u32);
                let (image, iw, ih) = pic.card(&q, tw, th, (scale * res) as f64);
                let (iw, ih) = (iw as f32 / res, ih as f32 / res);
                let (mx, my) = ((t.x + t.w / 2.0) as f32 * w, (t.y + t.h / 2.0) as f32 * h);
                let (hw, hh) = (t.w as f32 * w / 2. + b, t.h as f32 * h / 2. + b);
                let tilt = Tilt::new(p.out_rot, p.out_skew);
                let outline: Vec<(f32, f32)> = [(-hw, -hh), (hw, -hh), (hw, hh), (-hw, hh)]
                    .map(|(x, y)| {
                        let (x, y) = tilt.apply((x as f64, y as f64));
                        (x as f32 + iw / 2., y as f32 + ih / 2.)
                    })
                    .to_vec();
                let grip = outline[2];
                return div()
                    .id(id.clone())
                    .absolute()
                    .left(px(mx - iw / 2.))
                    .top(px(my - ih / 2.))
                    .w(px(iw))
                    .h(px(ih))
                    .child(img(image).size_full().opacity(s.opacity as f32).object_fit(ObjectFit::Fill))
                    .cursor_move()
                    .on_mouse_down(MouseButton::Left, out_down(Grip::Move))
                    .when(on, |d| {
                        d.child(lines_canvas(vec![Line { pts: outline, color: mark(part), width: 2., closed: true, fill: None }])).child(
                            div()
                                .id(SharedString::from(format!("{id}-size")))
                                .absolute()
                                .left(px(grip.0 - 8.))
                                .top(px(grip.1 - 8.))
                                .size(px(16.))
                                .rounded(px(8.))
                                .bg(mark(part))
                                .border_2()
                                .border_color(black())
                                .cursor_nwse_resize()
                                .on_mouse_down(MouseButton::Left, out_down(Grip::Corner(3))),
                        )
                    })
                    .into_any_element();
            }
            div()
                .id(id.clone())
                .absolute()
                .left(px(t.x as f32 * w - b))
                .top(px(t.y as f32 * h - b))
                .w(px(t.w as f32 * w + 2. * b))
                .h(px(t.h as f32 * h + 2. * b))
                .opacity(s.opacity as f32)
                .when(s.shadow > 0.0, |d| {
                    d.shadow(vec![BoxShadow {
                        color: black().opacity(0.6),
                        offset: point(px(0.), px(s.shadow as f32 * scale / 3.)),
                        blur_radius: px(s.shadow as f32 * scale),
                        spread_radius: px(0.),
                        inset: false,
                    }])
                })
                .rounded(px(r))
                .when(b > 0., |d| d.bg(gpui::rgb(s.border_color)))
                .p(px(b))
                .when_some(cut(part, p, false), |d, pic| d.child(img(pic).size_full().rounded(px((r - b).max(0.))).object_fit(ObjectFit::Fill)))
                .when(movable, |d| {
                    d.cursor_move().on_mouse_down(MouseButton::Left, cx.listener(move |this, ev: &MouseDownEvent, _, cx| {
                        let Some(bounds) = this.probe("ed-out") else { return };
                        this.ed_down(EdDrag::Out { part, grip: Grip::Move, at: frac_in(bounds, ev.position), start }, cx);
                        cx.stop_propagation();
                    }))
                })
                .when(!movable, |d| {
                    d.on_mouse_down(MouseButton::Left, cx.listener(move |this, _, _, cx| {
                        this.ed().sel = part;
                        cx.notify();
                    }))
                })
                .when(on && movable, |d| {
                    d.child(div().absolute().inset_0().border_2().border_color(mark(part)).rounded(px(r))).child(
                        div()
                            .id(SharedString::from(format!("{id}-size")))
                            .absolute()
                            .right(px(-8.))
                            .bottom(px(-8.))
                            .size(px(16.))
                            .rounded(px(8.))
                            .bg(mark(part))
                            .border_2()
                            .border_color(black())
                            .cursor_nwse_resize()
                            .on_mouse_down(MouseButton::Left, cx.listener(move |this, ev: &MouseDownEvent, _, cx| {
                                let Some(bounds) = this.probe("ed-out") else { return };
                                this.ed_down(EdDrag::Out { part, grip: Grip::Corner(3), at: frac_in(bounds, ev.position), start }, cx);
                                cx.stop_propagation();
                            })),
                    )
                })
                .into_any_element()
        };
        let back: AnyElement = if fills {
            div().into_any_element()
        } else {
            match l.back {
                Back::Blur => div()
                    .absolute()
                    .inset_0()
                    .when_some(cut(Part::Main, &l.main, true), |d, pic| d.child(img(pic).size_full().object_fit(ObjectFit::Cover)))
                    .child(div().absolute().inset_0().bg(black().opacity(l.dim as f32)))
                    .into_any_element(),
                Back::Color => div().absolute().inset_0().bg(gpui::rgb(l.back_color)).into_any_element(),
            }
        };
        let cards: Vec<AnyElement> =
            std::iter::once(card(Part::Main, &l.main).into_any_element()).chain(l.pieces.iter().enumerate().map(|(i, p)| card(Part::Piece(i), p).into_any_element())).collect();
        // Where TikTok, Shorts and Reels put their buttons and captions.
        let safe = ed.safe && l.shape == "916";
        let zone = || div().absolute().bg(red().opacity(0.18)).border_1().border_color(red().opacity(0.5));
        div()
            .relative()
            .h_full()
            .flex_none()
            .flex()
            .flex_col()
            .gap(px(10.))
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(10.))
                    .child(div().text_size(tx(13.)).text_color(text2()).child("The clip"))
                    .when(l.shape == "916", |d| {
                        d.child(
                            div()
                                .flex()
                                .items_center()
                                .gap(px(8.))
                                .text_size(tx(13.))
                                .text_color(text2())
                                .child("App buttons")
                                .child(self.switch("ed-safe", ed.safe, cx, |this, v| this.ed().safe = v)),
                        )
                    }),
            )
            .child(
                div()
                    .relative()
                    .flex_1()
                    .min_h(px(0.))
                    .w(px(w))
                    .child(self.probe_box("ed-clip-room"))
                    .child(
                        div()
                            .id("ed-out-pic")
                            .absolute()
                            .top_0()
                            .left_0()
                            .w(px(w))
                            .h(px(h))
                            .overflow_hidden()
                            .rounded(px(10.))
                            .bg(black())
                            .child(self.probe_box("ed-out"))
                            .child(back)
                            .children(cards)
                            .when(safe, |d| {
                                d.child(zone().top_0().left_0().right_0().h(px(h * 0.08)))
                                    .child(zone().bottom_0().left_0().right_0().h(px(h * 0.2)))
                                    .child(zone().top(px(h * 0.4)).bottom(px(h * 0.2)).right_0().w(px(w * 0.15)))
                            }),
                    ),
            )
    }

    fn knob(&self, k: Knob, label: &'static str, v: f64, unit: &'static str, cx: &mut Context<Self>) -> impl IntoElement {
        let (lo, hi) = k.range();
        let frac = ((v - lo) / (hi - lo)).clamp(0.0, 1.0) as f32;
        let shown = match unit {
            "%" => format!("{}%", (v * 100.0).round()),
            // A minus, not a hyphen.
            "°" => format!("{}{}°", if v < 0.0 { "−" } else { "" }, (v.abs() * 2.0).round() / 2.0),
            _ => format!("{}{unit}", v.round()),
        };
        let frac = if k.degrees() { ((v.clamp(lo, hi) - lo) / (hi - lo)) as f32 } else { frac };
        div()
            .flex()
            .flex_col()
            .gap(px(4.))
            .child(div().flex().justify_between().text_size(tx(13.)).child(div().text_color(text2()).child(label)).child(div().font_features(tnum()).child(shown)))
            .child(
                div()
                    .id(k.id())
                    .relative()
                    .h(px(20.))
                    .w_full()
                    .flex()
                    .items_center()
                    .cursor_pointer()
                    .child(self.probe_el(k.id()))
                    .child(bar(5., frac, white()))
                    .on_mouse_down(MouseButton::Left, cx.listener(move |this, ev: &MouseDownEvent, _, cx| {
                        cx.stop_propagation();
                        // A double click puts an angle straight.
                        if k.degrees() && ev.click_count >= 2 {
                            let ed = this.ed();
                            let sel = ed.sel;
                            if let Some(p) = Self::piece_mut(&mut ed.layout, sel) {
                                match k {
                                    Knob::Rot => p.rot = 0.0,
                                    Knob::Skew => p.skew = 0.0,
                                    Knob::OutRot => p.out_rot = 0.0,
                                    _ => p.out_skew = 0.0,
                                }
                            }
                            ed.layout.settle();
                            cx.notify();
                            return;
                        }
                        this.ed_down(EdDrag::Knob(k), cx);
                        this.ed_drag_to(ev.position, cx);
                    })),
            )
    }

    fn swatches(&self, id: &'static str, current: u32, cx: &mut Context<Self>, set: impl Fn(&mut Layout, Part, u32) + 'static + Clone) -> impl IntoElement {
        div().flex().flex_wrap().gap(px(7.)).children(SWATCHES.into_iter().enumerate().map(move |(i, c)| {
            let set = set.clone();
            div()
                .id((id, i))
                .size(px(26.))
                .rounded(px(13.))
                .bg(gpui::rgb(c))
                .border_2()
                .border_color(if c == current { text() } else { line2() })
                .cursor_pointer()
                .on_click(cx.listener(move |this, _, _, cx| {
                    let ed = this.ed();
                    let sel = ed.sel;
                    set(&mut ed.layout, sel, c);
                    cx.notify();
                }))
        }))
    }

    /// The picked part: what it is and how it looks.
    fn ed_inspector(&self, cx: &mut Context<Self>) -> AnyElement {
        let ed = self.editor.as_ref().unwrap();
        let l = &ed.layout;
        let sel = ed.sel;
        let p = match sel {
            Part::Main => &l.main,
            Part::Piece(i) => l.pieces.get(i).unwrap_or(&l.main),
        };
        let s = p.style;
        let fills = l.main_fills();
        let chip = |id: SharedString, label: SharedString, on: bool, color: Hsla| {
            div()
                .id(id)
                .h(px(30.))
                .px(px(11.))
                .flex()
                .items_center()
                .gap(px(6.))
                .rounded(px(15.))
                .border_1()
                .border_color(if on { color } else { line2() })
                .bg(if on { color.opacity(0.16) } else { btn() })
                .cursor_pointer()
                .text_size(tx(13.))
                .whitespace_nowrap()
                .child(div().size(px(9.)).rounded(px(4.5)).bg(color))
                .child(label)
        };
        let parts = std::iter::once((Part::Main, "Gameplay".to_string())).chain(l.pieces.iter().enumerate().map(|(i, p)| (Part::Piece(i), p.name.clone())));
        let header = |t: &'static str| div().mt(px(14.)).mb(px(2.)).text_size(tx(12.)).text_color(text3()).child(t);
        let style_unfit = sel == Part::Main && fills;
        let note = |t: &'static str| div().text_size(tx(12.)).text_color(text3()).child(t);
        if let Some(t) = &ed.trace {
            let n = t.pts.len();
            return div()
                .id("ed-inspector")
                .relative()
                .w(px(330.))
                .flex_none()
                .flex()
                .flex_col()
                .gap(px(10.))
                .child(div().text_size(tx(13.)).text_color(text2()).child(format!("Tracing round {}", p.name)))
                .child(note("Click around the element to place points, or hold the mouse down and draw round it. Mix both as you like."))
                .child(note("Click the first point, or press Enter, to finish. Backspace takes back the last point."))
                .child(div().text_size(tx(13.)).child(match n {
                    0 => "No points yet".to_string(),
                    1 => "1 point".to_string(),
                    n => format!("{n} points"),
                }))
                .child(
                    div()
                        .flex()
                        .gap(px(8.))
                        .child(self.button("ed-trace-done", Some("check"), "Done", true, cx, |this, _, cx| this.end_trace(true, cx)))
                        .child(self.button("ed-trace-undo", None, "Undo point", false, cx, |this, _, cx| {
                            if let Some(t) = &mut this.ed().trace {
                                t.pts.pop();
                            }
                            cx.notify();
                        }))
                        .child(self.button("ed-trace-cancel", None, "Cancel", false, cx, |this, _, cx| this.end_trace(false, cx))),
                )
                .into_any_element();
        }
        let piece = match sel {
            Part::Piece(i) => Some(i),
            Part::Main => None,
        };
        div()
            .id("ed-inspector")
            .relative()
            .w(px(330.))
            .flex_none()
            .overflow_y_scroll()
            .flex()
            .flex_col()
            .gap(px(8.))
            .child(div().text_size(tx(13.)).text_color(text2()).child("Parts"))
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .gap(px(6.))
                    .children(parts.map(|(part, name)| {
                        chip(SharedString::from(format!("ed-chip-{part:?}")), name.into(), sel == part, mark(part)).on_click(cx.listener(move |this, _, _, cx| {
                            this.ed().sel = part;
                            cx.notify();
                        }))
                    }))
                    .child(
                        div()
                            .id("ed-add")
                            .h(px(30.))
                            .px(px(11.))
                            .flex()
                            .items_center()
                            .gap(px(5.))
                            .rounded(px(15.))
                            .bg(btn())
                            .hover(|s| s.bg(btn_hover()))
                            .cursor_pointer()
                            .text_size(tx(13.))
                            .child(icon("plus", 14., text()))
                            .child("Add")
                            .on_click(cx.listener(|this, _, _, cx| {
                                let name = this.free_name();
                                this.add_piece(name, Rect::new(0.4, 0.4, 0.2, 0.1));
                                cx.notify();
                            })),
                    ),
            )
            .when(sel == Part::Main, |d| {
                d.child(header("GAMEPLAY"))
                    .child(self.seg("ed-mainfit", fills, vec![(true, "Fill the clip".into(), false), (false, "Fit inside".into(), false)], true, cx, |this, v| {
                        let l = &mut this.ed().layout;
                        if v { l.fill_main() } else { l.fit_main() }
                        l.settle();
                    }))
                    .child(div().text_size(tx(12.)).text_color(text3()).child(if fills {
                        "Cropped from the recording. Move the white box on the left to choose which part."
                    } else {
                        "Drag it on the clip to move it, its corner to size it."
                    }))
                    .when(!fills, |d| {
                        d.child(header("BEHIND IT"))
                            .child(self.seg("ed-back", l.back, vec![(Back::Blur, "Blurred".into(), false), (Back::Color, "Colour".into(), false)], true, cx, |this, v| {
                                this.ed().layout.back = v;
                            }))
                            .when(l.back == Back::Blur, |d| {
                                d.child(self.knob(Knob::Blur, "Blur", l.blur, "%", cx)).child(self.knob(Knob::Dim, "Darker", l.dim, "%", cx))
                            })
                            .when(l.back == Back::Color, |d| d.child(self.swatches("ed-backc", l.back_color, cx, |l, _, c| l.back_color = c)))
                    })
            })
            .when_some(match sel {
                Part::Piece(i) => Some(i),
                Part::Main => None,
            }, |d, i| {
                d.child(header("NAME")).child(div().flex().flex_wrap().gap(px(6.)).children(PIECE_NAMES.into_iter().enumerate().map(|(k, n)| {
                    chip(SharedString::from(format!("ed-name-{k}")), n.into(), p.name == n, mark(sel)).on_click(cx.listener(move |this, _, _, cx| {
                        if let Some(p) = this.ed().layout.pieces.get_mut(i) {
                            p.name = n.into();
                        }
                        cx.notify();
                    }))
                })))
            })
            .when_some(piece, |d, i| {
                let masked = p.has_mask();
                d.child(header("IN THE RECORDING"))
                    .child(self.knob(Knob::Rot, "Turned", p.rot, "°", cx))
                    .child(self.knob(Knob::Skew, "Slanted", p.skew, "°", cx))
                    .child(note("If the game draws it at an angle, line the box up with it (or use the round handle) and it comes out straight. Double-click a slider to put it back."))
                    .child(header("OUTLINE"))
                    .child(note(if masked {
                        "Only what's inside the traced outline shows. Drag its points to fix it; double-click one to take it away."
                    } else {
                        "For a round or odd-shaped element, trace round it and only that shows."
                    }))
                    .child(
                        div()
                            .flex()
                            .gap(px(8.))
                            .child(self.button("ed-trace", Some("scissors"), if masked { "Trace again" } else { "Trace the outline" }, false, cx, move |this, _, cx| this.start_trace(i, cx)))
                            .when(masked, |d| {
                                d.child(self.button("ed-unmask", None, "Remove", false, cx, move |this, _, cx| {
                                    if let Some(p) = this.ed().layout.pieces.get_mut(i) {
                                        p.mask.clear();
                                    }
                                    cx.notify();
                                }))
                            }),
                    )
                    .child(header("ON THE CLIP"))
                    .child(self.knob(Knob::OutRot, "Turn", p.out_rot, "°", cx))
                    .child(self.knob(Knob::OutSkew, "Slant", p.out_skew, "°", cx))
            })
            .when(!style_unfit, |d| {
                d.child(header("LOOK"))
                    .when(!p.has_mask(), |d| d.child(self.knob(Knob::Radius, "Rounded corners", s.radius, " px", cx)))
                    .child(self.knob(Knob::Border, "Border", s.border, " px", cx))
                    .when(s.border > 0.0, |d| d.child(self.swatches("ed-borderc", s.border_color, cx, |l, sel, c| {
                        if let Some(p) = Self::piece_mut(l, sel) {
                            p.style.border_color = c;
                        }
                    })))
                    .child(self.knob(Knob::Shadow, "Shadow", s.shadow, " px", cx))
                    .child(self.knob(Knob::Opacity, "Opacity", s.opacity, "%", cx))
            })
            .when_some(match sel {
                Part::Piece(i) => Some(i),
                Part::Main => None,
            }, |d, i| {
                d.child(div().mt(px(16.)).child(self.button("ed-del", Some("x"), "Remove this part", false, cx, move |this, _, cx| {
                    let ed = this.ed();
                    if i < ed.layout.pieces.len() {
                        ed.layout.pieces.remove(i);
                        ed.sel = Part::Main;
                    }
                    cx.notify();
                })))
            })
            .child(div().mt(px(14.)).text_size(tx(12.)).text_color(text3()).child(
                "Sizes are for a clip 1080 pixels wide and scale with it. The layout keeps its places on every recording of this shape.",
            ))
            .into_any_element()
    }
}
