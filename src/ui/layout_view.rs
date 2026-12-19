//! Layouts (see `backend/layout.rs`): the list next to the shape switch, and the editor.
//!
//! The editor works on a still of the recording: on the left the whole picture, where the parts
//! are cut out; on the right the clip, where they are placed and styled.

use std::{cell::RefCell, collections::HashMap, sync::Arc};

use gpui::{
    canvas, div, img, point, prelude::*, AnyElement, Bounds, BoxShadow, ClipboardItem, Context, DispatchPhase, Entity, Hsla, MouseButton,
    Modifiers, MouseDownEvent, MouseMoveEvent, MouseUpEvent, ObjectFit, PathBuilder, Pixels, Point, RenderImage, SharedString, Window,
};
use gpui_kit::component::input::{InputEvent, InputState};
use image::{imageops, Frame, RgbaImage};

use super::{
    app::{Clipdat, Opt, TITLEBAR_H},
    theme::*,
    widgets::*,
};
use crate::backend::{
    self,
    layout::{preset, shape_label, simplify, Back, Font, Layout, Piece, Rect, Tilt, FONTS, PIECE_NAMES, PRESET_GAMES, TEXT_BOX_PAD},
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
    TextSize,
}

/// A colour of the layout that can be picked.
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Paint {
    Back,
    Border,
    Shadow,
    Text,
    TextBox,
}

fn hex_of(c: u32) -> String {
    format!("#{:06X}", c & 0xffffff)
}

/// "#ff8800", "ff8800" or "#f80".
fn parse_hex(s: &str) -> Option<u32> {
    let h = s.trim().trim_start_matches('#');
    let h = if h.len() == 3 { h.chars().flat_map(|c| [c, c]).collect::<String>() } else { h.to_string() };
    (h.len() == 6).then(|| u32::from_str_radix(&h, 16).ok()).flatten()
}

/// Hue (0..360), saturation and value (0..1).
fn rgb_to_hsv(c: u32) -> (f64, f64, f64) {
    let (r, g, b) = (((c >> 16) & 255) as f64 / 255.0, ((c >> 8) & 255) as f64 / 255.0, (c & 255) as f64 / 255.0);
    let (max, min) = (r.max(g).max(b), r.min(g).min(b));
    let d = max - min;
    let h = if d <= 0.0 {
        0.0
    } else if max == r {
        60.0 * ((g - b) / d).rem_euclid(6.0)
    } else if max == g {
        60.0 * ((b - r) / d + 2.0)
    } else {
        60.0 * ((r - g) / d + 4.0)
    };
    (h, if max <= 0.0 { 0.0 } else { d / max }, max)
}

fn hsv_to_rgb(h: f64, s: f64, v: f64) -> u32 {
    let c = v * s;
    let x = c * (1.0 - ((h / 60.0).rem_euclid(2.0) - 1.0).abs());
    let m = v - c;
    let (r, g, b) = match (h.rem_euclid(360.0) / 60.0) as u32 {
        0 => (c, x, 0.0),
        1 => (x, c, 0.0),
        2 => (0.0, c, x),
        3 => (0.0, x, c),
        4 => (x, 0.0, c),
        _ => (c, 0.0, x),
    };
    let to = |v: f64| ((v + m) * 255.0).round().clamp(0.0, 255.0) as u32;
    (to(r) << 16) | (to(g) << 8) | to(b)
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
            Knob::TextSize => (16.0, 240.0),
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
            Knob::TextSize => "ed-k-textsize",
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
    /// Picking a colour: saturation and brightness, or the hue.
    Sv(Paint),
    Hue(Paint),
    /// Which moment of the recording the still is of.
    Time,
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
    /// With when each was last used, so the oldest goes first once there are too many.
    cuts: RefCell<HashMap<[u64; 5], (Arc<RenderImage>, u64)>>,
    /// Parts drawn by `layout_paint`, with their size.
    cards: RefCell<HashMap<u64, ((Arc<RenderImage>, u32, u32), u64)>>,
    uses: std::cell::Cell<u64>,
    /// The last part made small for blurring, so the blur's slider only has to blur it again.
    small: RefCell<Option<([u32; 4], RgbaImage)>>,
    /// Pictures pushed out of the caches: their room on the GPU is freed at the next draw.
    evicted: RefCell<Vec<Arc<RenderImage>>>,
}

/// Pictures of each kind kept: enough for every part of a layout and a few sizes back.
const PIC_CACHE: usize = 16;

/// Looks `key` up in `map`, or makes the value and keeps it, dropping the least recently used
/// once there are more than `PIC_CACHE`.
fn cached<K: std::hash::Hash + Eq + Copy, V: Clone>(
    map: &RefCell<HashMap<K, (V, u64)>>,
    uses: &std::cell::Cell<u64>,
    evicted: &RefCell<Vec<Arc<RenderImage>>>,
    image: impl Fn(&V) -> Arc<RenderImage>,
    key: K,
    make: impl FnOnce() -> V,
) -> V {
    let now = uses.get() + 1;
    uses.set(now);
    if let Some((v, used)) = map.borrow_mut().get_mut(&key) {
        *used = now;
        return v.clone();
    }
    let v = make();
    let mut m = map.borrow_mut();
    m.insert(key, (v.clone(), now));
    while m.len() > PIC_CACHE {
        let Some(old) = m.iter().min_by_key(|(_, (_, used))| *used).map(|(k, _)| *k) else { break };
        if let Some((gone, _)) = m.remove(&old) {
            evicted.borrow_mut().push(image(&gone));
        }
    }
    v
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
    /// Lines over the clip, which parts snap to.
    grid: bool,
    /// For Ctrl+Z: the layout as it was after each change, and what was undone.
    committed: Layout,
    history: Vec<Layout>,
    future: Vec<Layout>,
    /// The words of the picked text part, and which part the box shows.
    text: Entity<InputState>,
    text_for: Option<usize>,
    /// The colour picker: what it colours, where it is (hue, saturation, value), and its hex box.
    picker: Option<Paint>,
    hsv: (f64, f64, f64),
    hex: Entity<InputState>,
    hex_seen: String,
    hex_set: Option<String>,
    /// The moment the still is of; whether one is being taken, and whether another moment was
    /// asked for meanwhile; and stills replaced, for their pictures to be let go.
    at: f64,
    grabbing: bool,
    regrab: bool,
    stale: Vec<Pic>,
    /// Lines on the clip a part snapped to while it moves: (down, not across; where).
    guides: Vec<(bool, f64)>,
    /// The layout and its name as they were opened, to tell whether closing throws changes away.
    original: Layout,
    original_name: String,
    /// Cancel or Esc was pressed once with changes: the next one throws them away.
    discard_armed: bool,
}

/// How wide the editor's settings are.
const INSPECTOR_W: f32 = 330.;
/// Columns of the grid.
const GRID: usize = 6;
/// Where TikTok, Shorts and Reels put their buttons and captions, in fractions of an upright clip.
const SAFE_TOP: f64 = 0.08;
const SAFE_BOTTOM: f64 = 0.2;
const SAFE_RIGHT: f64 = 0.15;
const SAFE_SIDE_TOP: f64 = 0.4;

const SWATCHES: [u32; 8] = [0xffffff, 0x000000, 0xff4a40, 0xffc83d, 0x3ddc84, 0x3d8bff, 0xb36bff, 0xff6ec7];
/// Outline colours of the parts, in turn.
const MARKS: [u32; 6] = [0xffc83d, 0x3ddc84, 0x3d8bff, 0xb36bff, 0xff6ec7, 0x4dd6e0];

/// A part's colour. The usual parts always have their own, whatever else the layout has, so
/// taking one away doesn't recolour the rest; others take one by their place.
fn mark(l: &Layout, part: Part) -> Hsla {
    match part {
        Part::Main => white(),
        Part::Piece(i) => {
            let named = l.pieces.get(i).and_then(|p| PIECE_NAMES.iter().position(|n| *n == p.name));
            gpui::rgb(MARKS[named.unwrap_or(i) % MARKS.len()]).into()
        }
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
        Some(Pic {
            full: render_image(raw.clone()),
            raw: Arc::new(raw),
            cuts: RefCell::new(HashMap::new()),
            cards: RefCell::new(HashMap::new()),
            uses: Default::default(),
            small: Default::default(),
            evicted: Default::default(),
        })
    }

    /// The part `r` of the still, or a small blurred copy of it.
    /// `blur` is how blurred (0..1), on a clip of that shape (width by height), as the export
    /// blurs it.
    fn cut(&self, r: Rect, blur: Option<(f64, f64)>) -> Arc<RenderImage> {
        let tag = blur.map_or(u64::MAX, |(b, a)| b.to_bits() ^ a.to_bits().rotate_left(17));
        let key = [r.x.to_bits(), r.y.to_bits(), r.w.to_bits(), r.h.to_bits(), tag];
        cached(&self.cuts, &self.uses, &self.evicted, Arc::clone, key, || self.make_cut(r, blur))
    }

    fn make_cut(&self, r: Rect, blur: Option<(f64, f64)>) -> Arc<RenderImage> {
        let _span = crate::perf::span("pic-cut");
        let (w, h) = (self.raw.width() as f64, self.raw.height() as f64);
        let r = r.clamped(0.001);
        let (x, y) = ((r.x * w) as u32, (r.y * h) as u32);
        let (cw, ch) = (((r.w * w) as u32).max(1).min(self.raw.width() - x), ((r.h * h) as u32).max(1).min(self.raw.height() - y));
        let part = || imageops::crop_imm(self.raw.as_ref(), x, y, cw, ch).to_image();
        render_image(if let Some((amount, aspect)) = blur {
            // As the export does: sigma is a tenth of the clip's short side at full blur.
            let (tw, th) = (160u32, (160 * ch / cw.max(1)).max(1));
            let mut kept = self.small.borrow_mut();
            let at = [x, y, cw, ch];
            if kept.as_ref().is_none_or(|(of, _)| *of != at) {
                *kept = Some((at, imageops::thumbnail(&part(), tw, th)));
            }
            let small = &kept.as_ref().unwrap().1;
            let (tw, th) = (small.width() as f64, small.height() as f64);
            let cover = (aspect / tw).max(1.0 / th);
            let short = aspect.min(1.0) / cover;
            imageops::blur(small, (amount.clamp(0.0, 1.0) * short / 10.0).max(0.3) as f32)
        } else {
            part()
        })
    }

    /// `p` as `layout_paint::card` draws it, and its size.
    ///
    /// Kept by what the picture is made of: where the part is on the clip doesn't change it, so
    /// moving it around needs no new one.
    fn card(&self, p: &Piece, tw: u32, th: u32, k: f64) -> (Arc<RenderImage>, u32, u32) {
        use std::hash::{Hash, Hasher};
        let mut h = std::collections::hash_map::DefaultHasher::new();
        let s = &p.style;
        let f = p.from;
        [f.x, f.y, f.w, f.h, p.rot, p.skew, p.out_rot, p.out_skew, s.radius, s.border, s.shadow, k].map(f64::to_bits).hash(&mut h);
        (s.border_color, s.shadow_color, p.text.is_some(), tw, th).hash(&mut h);
        p.mask.iter().for_each(|q| q.map(f64::to_bits).hash(&mut h));
        cached(&self.cards, &self.uses, &self.evicted, |c| c.0.clone(), h.finish(), || {
            let _span = crate::perf::span("pic-card");
            let pic = super::layout_paint::card(&self.raw, p, tw, th, k);
            let (w, h) = pic.dimensions();
            (render_image(pic), w, h)
        })
    }

    fn drop_all(&self, window: &mut Window) {
        for (_, (c, _)) in self.cuts.borrow_mut().drain() {
            let _ = window.drop_image(c);
        }
        for (_, ((c, _, _), _)) in self.cards.borrow_mut().drain() {
            let _ = window.drop_image(c);
        }
        self.drop_evicted(window);
    }

    fn drop_evicted(&self, window: &mut Window) {
        for c in self.evicted.borrow_mut().drain(..) {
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

    /// What a layout is remembered for: the game, if the recording's name tells it.
    fn layout_game(&self) -> &str {
        if self.label.known { &self.label.title } else { "" }
    }

    /// Takes one of the plain shapes, without a layout.
    pub fn pick_shape(&mut self, shape: &str) {
        let game = self.layout_game().to_string();
        self.settings.set_layout(&game, None);
        self.settings.adv.layout = None;
        self.settings.adv.crop = shape.into();
        if shape != "src" {
            self.leave_lossless();
        }
    }

    /// Keeps the layout in use the one picked for this game, and only on recordings it suits.
    pub fn sync_layout(&mut self) {
        let rotated = self.info.as_ref().is_some_and(|i| i.rotated);
        let aspect = self.info.as_ref().map_or(0.0, |i| i.aspect);
        let picked = self.settings.game_layouts.get(self.layout_game());
        let want = picked.and_then(|id| self.settings.layouts.iter().find(|l| l.id == *id)).filter(|l| !rotated && l.suits(aspect));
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

    /// A shape or a layout needs the picture made anew: an original-quality export can't.
    pub fn leave_lossless(&mut self) {
        if self.mode == backend::settings::Mode::Lossless {
            self.mode = backend::settings::Mode::Quality;
            self.toast("Original quality keeps the picture as it is, so this clip is made in Best quality", false);
        }
    }

    pub fn use_layout(&mut self, id: Option<u64>, cx: &mut Context<Self>) {
        if id.is_some() {
            self.leave_lossless();
        }
        let game = self.layout_game().to_string();
        self.settings.set_layout(&game, id);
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
                .child(if self.layout_del == Some(id) {
                    div().text_size(tx(13.5)).text_color(red()).whitespace_nowrap().child("Delete?").into_any_element()
                } else {
                    badge(shape_label(&l.shape)).into_any_element()
                })
                .child(self.ib(("lay-edit", i), "tune", 16., 30., cx, move |this, window, cx| {
                    // Not also a click on the row, which would pick or drop the layout.
                    cx.stop_propagation();
                    this.open_layout_editor(Some(i), window, cx)
                }).map(tip("Edit", &[])))
                .child({
                    // A layout is work: the first click asks, the second deletes.
                    let armed = self.layout_del == Some(id);
                    self.ib(("lay-del", i), "x", 15., 30., cx, move |this, _, cx| {
                        cx.stop_propagation();
                        if this.layout_del != Some(id) {
                            this.layout_del = Some(id);
                            return;
                        }
                        this.layout_del = None;
                        if let Some(gone) = this.settings.delete_layout(id) {
                            this.sync_layout();
                            this.toast(format!("Deleted “{}”", gone.name), false);
                            this.changed(cx);
                        }
                    })
                    .when(armed, |d| d.bg(red()))
                    .map(tip(if armed { "Click again to delete it" } else { "Delete" }, &[]))
                })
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
                                    .child(self.button("lay-paste", None, "Paste", false, cx, |this, _, cx| this.paste_layout(cx)).map(tip("Add a layout someone copied", &[])))
                                    .when_some(current, |d, _| {
                                        d.child(self.button("lay-copy", None, "Copy", false, cx, |this, _, cx| this.copy_layout(cx)).map(tip("Copy the layout in use, to share it", &[])))
                                    }),
                            )
                            .child(
                                div()
                                    .mt(px(6.))
                                    .flex()
                                    .gap(px(6.))
                                    .child(self.button("lay-import", None, "Import file", false, cx, |this, window, cx| this.import_layouts(window, cx)).flex_1())
                                    .child(
                                        self.button("lay-export", None, "Export file", false, cx, |this, window, cx| this.export_layouts(window, cx))
                                            .flex_1()
                                            .map(tip("Save the layout in use (or all of them) to a file to share", &[])),
                                    ),
                            )
                            .child(div().mt(px(10.)).px(px(4.)).text_size(tx(12.)).text_color(text3()).child("START FROM A GAME"))
                            .child(div().px(px(4.)).pt(px(6.)).flex().flex_wrap().gap(px(6.)).children(PRESET_GAMES.into_iter().enumerate().map(|(k, game)| {
                                div()
                                    .id(("lay-preset", k))
                                    .h(px(28.))
                                    .px(px(10.))
                                    .flex()
                                    .items_center()
                                    .rounded(px(14.))
                                    .bg(btn())
                                    .hover(|s| s.bg(btn_hover()))
                                    .cursor_pointer()
                                    .text_size(tx(13.))
                                    .whitespace_nowrap()
                                    .child(game)
                                    .on_click(cx.listener(move |this, _, window, cx| this.add_preset(game, window, cx)))
                            }))),
                    ),
            )
    }

    /// The shape a new layout starts in. They're for phones, unless square is picked already: in the
    /// recording's own shape there's nothing to move closer.
    fn draft_shape(&self) -> &'static str {
        if self.settings.adv.crop == "11" { "11" } else { "916" }
    }

    /// Opens the ready-made layout for `game` in the editor, to line it up. Only saving adds it.
    fn add_preset(&mut self, game: &str, window: &mut Window, cx: &mut Context<Self>) {
        let Some(info) = self.info.as_ref() else { return };
        let Some(l) = preset(game, self.draft_shape(), info.aspect) else { return };
        self.edit_layout(l, None, window, cx);
        if self.editor.is_some() {
            self.toast(format!("Line the boxes up with your HUD in {game}, then save"), false);
        }
    }

    /// Adds layouts someone shared: one, or a list of them. Returns the id and name of each.
    fn add_layouts(&mut self, text: &str, unnamed: &str) -> Vec<(u64, String)> {
        let text = text.trim();
        let list = serde_json::from_str::<Vec<Layout>>(text).or_else(|_| serde_json::from_str::<Layout>(text).map(|l| vec![l]));
        let mut added = Vec::new();
        for mut l in list.unwrap_or_default().into_iter().filter(|l| l.src_aspect > 0.0) {
            l.id = self.settings.layouts.iter().map(|l| l.id).max().unwrap_or(0) + 1;
            if l.name.trim().is_empty() {
                l.name = unnamed.into();
            }
            l.settle();
            added.push((l.id, l.name.clone()));
            self.settings.layouts.push(l);
        }
        added
    }

    /// Says which layouts were added. A single one is used right away.
    fn use_added(&mut self, added: &[(u64, String)], none: &'static str, cx: &mut Context<Self>) {
        match added {
            [] => self.toast(none, true),
            [(id, name)] => {
                self.toast(format!("Added “{name}”"), false);
                self.use_layout(Some(*id), cx);
            }
            many => {
                self.toast(format!("Added {} layouts", many.len()), false);
                self.changed(cx);
            }
        }
    }

    /// Adds layouts from files someone exported: one layout, or a list of them.
    fn import_layouts(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let rx = cx.prompt_for_paths(gpui::PathPromptOptions { files: true, directories: false, multiple: true, prompt: Some("Import layouts".into()) });
        cx.spawn_in(window, async move |this, cx| {
            let Ok(Ok(Some(paths))) = rx.await else { return };
            let _ = this.update(cx, |this, cx| {
                let mut added = Vec::new();
                for p in paths {
                    let Ok(text) = std::fs::read_to_string(&p) else { continue };
                    added.extend(this.add_layouts(&text, "Imported layout"));
                }
                this.use_added(&added, "There's no Clipdat layout in that file", cx);
                cx.notify();
            });
        })
        .detach();
    }

    /// Saves the layout in use to a file, or all of them when none is in use.
    fn export_layouts(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let (json, name) = match &self.settings.adv.layout {
            Some(l) => (serde_json::to_string_pretty(l), format!("{}.clipdat-layout.json", l.name)),
            None if !self.settings.layouts.is_empty() => (serde_json::to_string_pretty(&self.settings.layouts), "Clipdat layouts.clipdat-layout.json".to_string()),
            None => return self.toast("Make or pick a layout first", true),
        };
        let Ok(json) = json else { return };
        let name: String = name.chars().map(|c| if r#"<>:"/\|?*"#.contains(c) { '_' } else { c }).collect();
        let dir = dirs::document_dir().or_else(dirs::home_dir).unwrap_or_default();
        let rx = cx.prompt_for_new_path(&dir, Some(&name));
        cx.spawn_in(window, async move |this, cx| {
            let Ok(Ok(Some(path))) = rx.await else { return };
            let ok = std::fs::write(&path, json).is_ok();
            let _ = this.update(cx, |this, cx| {
                if ok {
                    this.toast(format!("Saved {}", path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default()), false);
                } else {
                    this.toast("Couldn't save the file there", true);
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn copy_layout(&mut self, cx: &mut Context<Self>) {
        if let Some(json) = self.settings.adv.layout.as_ref().and_then(|l| serde_json::to_string(l).ok()) {
            cx.write_to_clipboard(ClipboardItem::new_string(json));
            self.toast("Layout copied. Paste it in Clipdat with the button next to Copy", false);
        }
    }

    fn paste_layout(&mut self, cx: &mut Context<Self>) {
        let text = cx.read_from_clipboard().and_then(|c| c.text()).unwrap_or_default();
        let added = self.add_layouts(&text, "Pasted layout");
        self.use_added(&added, "There's no layout on the clipboard", cx);
    }

    // ------------------------------------------------------------ the editor

    pub fn open_layout_editor(&mut self, slot: Option<usize>, window: &mut Window, cx: &mut Context<Self>) {
        let Some(info) = self.info.as_ref() else { return };
        let layout = match slot.and_then(|i| self.settings.layouts.get(i)) {
            Some(l) => l.clone(),
            None => {
                let mut l = Layout::new(self.draft_shape(), info.aspect);
                l.name = format!("Layout {}", self.settings.layouts.len() + 1);
                l
            }
        };
        self.edit_layout(layout, slot, window, cx);
    }

    /// Opens `layout` in the editor. With a `slot` it's that one of the library, otherwise a new one
    /// that's added when it's saved.
    fn edit_layout(&mut self, layout: Layout, slot: Option<usize>, window: &mut Window, cx: &mut Context<Self>) {
        if self.path.is_none() {
            return;
        }
        if self.info.as_ref().is_some_and(|i| i.rotated) {
            self.toast("Layouts don't work on upright phone videos", true);
            return;
        }
        let name = layout.name.clone();
        let name = cx.new(|cx| InputState::new(window, cx).placeholder("Name, like the game it's for").default_value(name));
        let text = cx.new(|cx| InputState::new(window, cx).placeholder("What it says"));
        let hex = cx.new(|cx| InputState::new(window, cx).placeholder("#RRGGBB"));
        // What's typed shows on the clip at once (`ed_sync` reads it while drawing).
        for input in [&text, &hex] {
            cx.subscribe_in(input, window, |_, _, ev: &InputEvent, _, cx| {
                if matches!(ev, InputEvent::Change) {
                    cx.notify();
                }
            })
            .detach();
        }
        self.layout_menu = false;
        if !self.paused {
            self.toggle_pause();
        }
        let original_name = layout.name.clone();
        self.editor = Some(Editor {
            original: layout.clone(),
            original_name,
            discard_armed: false,
            committed: layout.clone(),
            layout,
            slot,
            sel: Part::Main,
            pic: None,
            failed: false,
            drag: None,
            safe: false,
            name,
            zoom: None,
            trace: None,
            grid: false,
            history: Vec::new(),
            future: Vec::new(),
            text,
            text_for: None,
            picker: None,
            hsv: (0.0, 0.0, 1.0),
            hex,
            hex_seen: String::new(),
            hex_set: None,
            at: self.time,
            grabbing: false,
            regrab: false,
            stale: Vec::new(),
            guides: Vec::new(),
        });
        self.ed_grab(cx);
        cx.notify();
    }

    /// Takes the still at the editor's moment. One at a time: a moment picked meanwhile is taken
    /// after.
    fn ed_grab(&mut self, cx: &mut Context<Self>) {
        use std::sync::atomic::{AtomicU64, Ordering};
        static N: AtomicU64 = AtomicU64::new(0);
        let Some(path) = self.path.clone() else { return };
        let Some(ed) = &mut self.editor else { return };
        if ed.grabbing {
            ed.regrab = true;
            return;
        }
        ed.grabbing = true;
        let t = ed.at;
        let out = backend::settings::cache_dir().join(format!("layout-still-{}.jpg", N.fetch_add(1, Ordering::Relaxed) % 4));
        cx.spawn(async move |this, cx| {
            let o = out.clone();
            let ok = backend::run(async move { backend::layout::still(&path, t, &o).await }).await.is_ok();
            let pic = if ok { cx.background_executor().spawn(async move { Pic::load(&out) }).await } else { None };
            let _ = this.update(cx, |this, cx| {
                let Some(ed) = &mut this.editor else { return };
                ed.grabbing = false;
                match pic {
                    Some(p) => {
                        ed.failed = false;
                        if let Some(old) = ed.pic.replace(p) {
                            ed.stale.push(old);
                        }
                    }
                    None => ed.failed = ed.pic.is_none(),
                }
                if std::mem::take(&mut ed.regrab) && (ed.at - t).abs() > 1e-3 {
                    this.ed_grab(cx);
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub fn close_layout_editor(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(ed) = self.editor.take() {
            for pic in ed.pic.into_iter().chain(ed.stale) {
                pic.drop_all(window);
                let _ = window.drop_image(pic.full);
            }
            // The player shows the moment the layout was looked at.
            if (ed.at - self.time).abs() > 0.05 {
                self.seek(ed.at, true);
            }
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

    /// Esc in the editor: closes an open menu or the colour picker, stops tracing, or closes it.
    pub fn editor_escape(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.menu.is_some() {
            self.close_menu();
            cx.notify();
        } else if self.editor.as_ref().is_some_and(|e| e.picker.is_some()) {
            self.ed().picker = None;
            cx.notify();
        } else if self.editor.as_ref().is_some_and(|e| e.trace.is_some()) {
            self.end_trace(false, cx);
        } else {
            self.cancel_layout_editor(window, cx);
        }
    }

    /// The layout or its name differ from what was opened.
    fn ed_dirty(&self, cx: &gpui::App) -> bool {
        self.editor.as_ref().is_some_and(|e| e.layout != e.original || e.name.read(cx).value().trim() != e.original_name.trim())
    }

    /// Cancel: closes, but asks once before throwing changes away.
    fn cancel_layout_editor(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.ed_dirty(cx) && self.editor.as_ref().is_some_and(|e| !e.discard_armed) {
            self.ed().discard_armed = true;
            self.toast("Unsaved changes. Cancel again to throw them away", false);
            cx.notify();
            return;
        }
        self.close_layout_editor(window, cx);
    }

    /// Takes piece `i` away, keeping the picked one picked.
    fn remove_piece(&mut self, i: usize, cx: &mut Context<Self>) {
        let ed = self.ed();
        if i >= ed.layout.pieces.len() || ed.trace.is_some() {
            return;
        }
        let gone = ed.layout.pieces.remove(i);
        ed.sel = match ed.sel {
            Part::Piece(j) if j == i => Part::Main,
            Part::Piece(j) if j > i => Part::Piece(j - 1),
            s => s,
        };
        ed.text_for = None;
        ed.picker = None;
        let what = gone.text.as_ref().map_or(gone.name.clone(), |_| "the text".into());
        self.osd(format!("Removed {what}. Ctrl+Z brings it back"));
        cx.notify();
    }

    /// Delete, while the editor is open: the picked piece goes. While tracing, Backspace takes
    /// back the last point and Enter finishes.
    pub fn editor_key(&mut self, key: &str, ctrl: bool, shift: bool, cx: &mut Context<Self>) -> bool {
        if ctrl && (key == "y" || (key == "z" && shift)) {
            self.ed_undo(true, cx);
            return true;
        }
        if ctrl && key == "z" {
            self.ed_undo(false, cx);
            return true;
        }
        let Some(ed) = &mut self.editor else { return false };
        if key == "g" && !ctrl && ed.trace.is_none() {
            ed.grid = !ed.grid;
            cx.notify();
            return true;
        }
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
                self.remove_piece(i, cx);
            }
        }
        true
    }

    /// Takes back the last change, or with `redo` brings back the last one taken back.
    fn ed_undo(&mut self, redo: bool, cx: &mut Context<Self>) {
        let Some(ed) = &mut self.editor else { return };
        if ed.drag.is_some() || ed.trace.is_some() {
            return;
        }
        Self::ed_commit(ed);
        let Editor { history, future, committed, layout, .. } = ed;
        let (from, to) = if redo { (future, history) } else { (history, future) };
        let Some(prev) = from.pop() else {
            self.osd(if redo { "Nothing to redo" } else { "Nothing to undo" });
            cx.notify();
            return;
        };
        to.push(std::mem::replace(committed, prev.clone()));
        *layout = prev;
        if let Part::Piece(i) = ed.sel {
            if i >= ed.layout.pieces.len() {
                ed.sel = Part::Main;
            }
        }
        // The text box shows the words again.
        ed.text_for = None;
        ed.picker = None;
        self.osd(if redo { "Redo" } else { "Undo" });
        cx.notify();
    }

    /// Keeps a change for Ctrl+Z, once it's finished (not in the middle of a drag).
    fn ed_commit(ed: &mut Editor) {
        if ed.drag.is_none() && ed.layout != ed.committed {
            ed.discard_armed = false;
            ed.history.push(std::mem::replace(&mut ed.committed, ed.layout.clone()));
            if ed.history.len() > 200 {
                ed.history.remove(0);
            }
            ed.future.clear();
        }
    }

    /// Before drawing: the text and hex boxes and the layout agree, and changes are kept for undo.
    fn ed_sync(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(ed) = &mut self.editor else { return };
        let text_part = match ed.sel {
            Part::Piece(i) if ed.layout.pieces.get(i).is_some_and(|p| p.is_text()) => Some(i),
            _ => None,
        };
        if text_part != ed.text_for {
            if let Some(t) = text_part.and_then(|i| ed.layout.pieces[i].text.clone()) {
                ed.text.update(cx, |s, cx| s.set_value(t, window, cx));
            }
            ed.text_for = text_part;
        } else if let Some(i) = text_part {
            let v = ed.text.read(cx).value().to_string();
            let p = &mut ed.layout.pieces[i];
            if p.text.as_deref() != Some(v.as_str()) {
                p.text = Some(v);
                ed.layout.settle();
            }
        }
        if let Some(h) = ed.hex_set.take() {
            ed.hex.update(cx, |s, cx| s.set_value(h.clone(), window, cx));
            ed.hex_seen = h;
        } else {
            let v = ed.hex.read(cx).value().to_string();
            if v != ed.hex_seen {
                ed.hex_seen = v.clone();
                if let (Some(paint), Some(c)) = (ed.picker, parse_hex(&v)) {
                    let sel = ed.sel;
                    Self::set_paint(&mut ed.layout, sel, paint, c);
                    ed.hsv = rgb_to_hsv(c);
                }
            }
        }
        Self::ed_commit(ed);
    }

    fn get_paint(l: &Layout, sel: Part, paint: Paint) -> u32 {
        let p = match sel {
            Part::Main => &l.main,
            Part::Piece(i) => l.pieces.get(i).unwrap_or(&l.main),
        };
        match paint {
            Paint::Back => l.back_color,
            Paint::Border => p.style.border_color,
            Paint::Shadow => p.style.shadow_color,
            Paint::Text => p.text_color,
            Paint::TextBox => p.text_box.unwrap_or(0x000000),
        }
    }

    fn set_paint(l: &mut Layout, sel: Part, paint: Paint, c: u32) {
        if paint == Paint::Back {
            l.back_color = c;
            return;
        }
        if let Some(p) = Self::piece_mut(l, sel) {
            match paint {
                Paint::Border => p.style.border_color = c,
                Paint::Shadow => p.style.shadow_color = c,
                Paint::TextBox => p.text_box = Some(c),
                Paint::Text => p.text_color = c,
                Paint::Back => {}
            }
        }
    }

    /// Rows of the grid: its cells are square.
    fn grid_rows(l: &Layout) -> f64 {
        GRID as f64 / l.canvas_aspect()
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
        PIECE_NAMES.into_iter().find(|n| !taken(n)).unwrap_or("Piece")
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
                EdDrag::Trace { .. } | EdDrag::Knob(_) | EdDrag::Sv(_) | EdDrag::Hue(_) | EdDrag::Time => {}
            }
        }
        cx.notify();
    }

    /// As in photo editors: Alt sizes from the middle, which stays put; Shift keeps a move straight
    /// across or down, a cut-out its shape, and a turn to steps of 15°; Ctrl stops the snapping.
    fn ed_drag_to(&mut self, pos: Point<Pixels>, m: Modifiers, cx: &mut Context<Self>) {
        let (alt, shift, free) = (m.alt, m.shift, m.control);
        let (src, out) = (self.probe("ed-src"), self.probe("ed-out"));
        let knob = self.editor.as_ref().and_then(|e| match e.drag {
            Some(EdDrag::Knob(k)) => self.probe(k.id()),
            Some(EdDrag::Sv(_)) => self.probe("ed-sv"),
            Some(EdDrag::Hue(_)) => self.probe("ed-hue"),
            Some(EdDrag::Time) => self.probe("ed-time"),
            _ => None,
        });
        let duration = self.duration;
        let Some(ed) = &mut self.editor else { return };
        let Some(drag) = ed.drag else { return };
        if let EdDrag::Time = drag {
            let Some(b) = knob else { return };
            ed.at = frac_in(b, pos).0.clamp(0.0, 1.0) * duration.max(0.0);
            self.ed_grab(cx);
            cx.notify();
            return;
        }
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
                let (mut dx, mut dy) = (f.0 - at.0, f.1 - at.1);
                if shift && grip == Grip::Move {
                    if dx.abs() * f32::from(b.size.width) as f64 > dy.abs() * f32::from(b.size.height) as f64 { dy = 0.0 } else { dx = 0.0 }
                }
                // Shift keeps the shape it had.
                let lock = lock.or((shift && part != Part::Main).then(|| start.w / start.h.max(1e-6)));
                let r = match grip {
                    Grip::Move => Rect { x: (start.x + dx).clamp(0.0, 1.0 - start.w), y: (start.y + dy).clamp(0.0, 1.0 - start.h), ..start },
                    Grip::Corner(c) if alt => {
                        // Grows or shrinks the same on every side.
                        let (left, top) = (c % 2 == 0, c < 2);
                        let (cx0, cy0) = (start.x + start.w / 2.0, start.y + start.h / 2.0);
                        let (room_x, room_y) = (2.0 * cx0.min(1.0 - cx0), 2.0 * cy0.min(1.0 - cy0));
                        let mut w = (start.w + 2.0 * if left { -dx } else { dx }).clamp(0.01, room_x.max(0.01));
                        let mut h = (start.h + 2.0 * if top { -dy } else { dy }).clamp(0.01, room_y.max(0.01));
                        if let Some(a) = lock {
                            h = w / a;
                            if h > room_y {
                                h = room_y;
                                w = h * a;
                            }
                        }
                        Rect::new(cx0 - w / 2.0, cy0 - h / 2.0, w, h)
                    }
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
                let (mut dx, mut dy) = (f.0 - at.0, f.1 - at.1);
                // As many pixels each way: across is in fractions of the width, down of the height.
                let aspect = l.canvas_aspect();
                if shift && grip == Grip::Move {
                    if dx.abs() * aspect > dy.abs() { dy = 0.0 } else { dx = 0.0 }
                }
                // Lines that edges snap to, and lines that middles snap to, across and down.
                let (mut edges_x, mut edges_y, mut mids_x, mut mids_y) = (vec![0.0, 1.0], vec![0.0, 1.0], vec![0.5], vec![0.5]);
                if ed.grid {
                    let rows = Self::grid_rows(l);
                    let lines_y: Vec<f64> = (1..rows.ceil() as usize).map(|i| i as f64 / rows).collect();
                    edges_x.extend((1..GRID).map(|i| i as f64 / GRID as f64));
                    mids_x.extend((1..GRID).map(|i| i as f64 / GRID as f64));
                    edges_y.extend(&lines_y);
                    mids_y.extend(&lines_y);
                }
                if ed.safe && phone_shaped(l) {
                    // Clear of the app's buttons and captions.
                    edges_x.push(1.0 - SAFE_RIGHT);
                    edges_y.extend([SAFE_TOP, 1.0 - SAFE_BOTTOM, SAFE_SIDE_TOP]);
                }
                // The other parts: their sides line up, and their middles.
                let fills = l.main_fills();
                let others = std::iter::once((Part::Main, &l.main)).filter(|_| !fills).chain(l.pieces.iter().enumerate().map(|(i, p)| (Part::Piece(i), p)));
                for (q, p) in others.filter(|(q, _)| *q != part) {
                    let _ = q;
                    let r = l.placed(p);
                    edges_x.extend([r.x, r.x + r.w]);
                    edges_y.extend([r.y, r.y + r.h]);
                    mids_x.push(r.x + r.w / 2.0);
                    mids_y.push(r.y + r.h / 2.0);
                }
                if free {
                    (edges_x, edges_y, mids_x, mids_y) = (vec![], vec![], vec![], vec![]);
                }
                // Near enough is 1.2% of the width, either way.
                let (near_x, near_y) = (0.012, 0.012 * aspect);
                // Where `v` (the start of something `size` long) snaps to, and the line it meets.
                let snap = |v: f64, size: f64, edges: &[f64], mids: &[f64], near: f64| -> (f64, Option<f64>) {
                    let lines = edges.iter().flat_map(|e| [(*e, *e), (e - size, *e)]).chain(mids.iter().map(|m| (m - size / 2.0, *m)));
                    lines.map(|(s, line)| (s, line, (v - s).abs())).filter(|c| c.2 < near).min_by(|a, b| a.2.total_cmp(&b.2)).map_or((v, None), |(s, line, _)| (s, Some(line)))
                };
                let mut guides = Vec::new();
                let to = match grip {
                    Grip::Move => {
                        let (x, gx) = snap(start.x + dx, start.w, &edges_x, &mids_x, near_x);
                        let (y, gy) = snap(start.y + dy, start.h, &edges_y, &mids_y, near_y);
                        guides.extend(gx.map(|g| (true, g)));
                        guides.extend(gy.map(|g| (false, g)));
                        Rect { x, y, ..start }
                    }
                    // From the middle: it stays where it is, the size changes on every side.
                    Grip::Corner(_) if alt => {
                        let (mx, my) = (start.x + start.w / 2.0, start.y + start.h / 2.0);
                        let k = start.h / start.w.max(1e-6);
                        let mut w = (start.w + 2.0 * dx).clamp(0.02, 10.0);
                        // Its right side, or its bottom, to a line; whichever is nearer.
                        let (r, gx) = snap(mx + w / 2.0, 0.0, &edges_x, &[], near_x);
                        let (bt, gy) = snap(my + w * k / 2.0, 0.0, &edges_y, &[], near_y);
                        match (gx, gy) {
                            (Some(g), _) if gy.is_none() || (r - (mx + w / 2.0)).abs() <= (bt - (my + w * k / 2.0)).abs() / aspect => {
                                w = 2.0 * (r - mx);
                                guides.push((true, g));
                            }
                            (_, Some(g)) => {
                                w = 2.0 * (bt - my) / k;
                                guides.push((false, g));
                            }
                            _ => {}
                        }
                        let w = w.clamp(0.02, 10.0);
                        let h = w * k;
                        Rect::new(mx - w / 2.0, my - h / 2.0, w, h)
                    }
                    Grip::Corner(_) => {
                        // As big as wanted: it may reach past the clip's edges.
                        let k = start.h / start.w.max(1e-6);
                        let mut w = (start.w + dx).clamp(0.02, 10.0);
                        let (r, gx) = snap(start.x + w, 0.0, &edges_x, &[], near_x);
                        let (bt, gy) = snap(start.y + w * k, 0.0, &edges_y, &[], near_y);
                        match (gx, gy) {
                            (Some(g), _) if gy.is_none() || (r - (start.x + w)).abs() <= (bt - (start.y + w * k)).abs() / aspect => {
                                w = r - start.x;
                                guides.push((true, g));
                            }
                            (_, Some(g)) => {
                                w = (bt - start.y) / k;
                                guides.push((false, g));
                            }
                            _ => {}
                        }
                        Rect { w: w.clamp(0.02, 10.0), ..start }
                    }
                };
                ed.guides = guides;
                if let Some(p) = Self::piece_mut(l, part) {
                    p.to = to;
                    if p.is_text() {
                        // A text part is sized by its letters.
                        p.text_size = p.text_size_for(to.w);
                    }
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
                rot = if shift {
                    (rot / 15.0).round() * 15.0
                } else {
                    [-180.0, -90.0, 0.0, 90.0, 180.0].into_iter().find(|s: &f64| (rot - s).abs() < 1.5).unwrap_or((rot * 2.0).round() / 2.0)
                };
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
            EdDrag::Sv(paint) | EdDrag::Hue(paint) => {
                let Some(b) = knob else { return };
                let f = frac_in(b, pos);
                let (fx, fy) = (f.0.clamp(0.0, 1.0), f.1.clamp(0.0, 1.0));
                if matches!(drag, EdDrag::Hue(_)) {
                    ed.hsv.0 = fx * 359.9;
                } else {
                    (ed.hsv.1, ed.hsv.2) = (fx, 1.0 - fy);
                }
                let c = hsv_to_rgb(ed.hsv.0, ed.hsv.1, ed.hsv.2);
                let sel = ed.sel;
                Self::set_paint(&mut ed.layout, sel, paint, c);
                ed.hex_set = Some(hex_of(c));
            }
            EdDrag::Time => {}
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
                                Knob::TextSize => p.text_size = v,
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
        ed.guides.clear();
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
                        let mods = ev.modifiers;
                        let _ = m.update(cx, |this, cx| if held { this.ed_drag_to(ev.position, mods, cx) } else { this.ed_up(cx) });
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
        // Pictures pushed out of the caches aren't drawn any more.
        if let Some(pic) = self.editor.as_ref().and_then(|e| e.pic.as_ref()) {
            pic.drop_evicted(window);
        }
        if let Some(ed) = &mut self.editor {
            for pic in ed.stale.drain(..) {
                pic.drop_all(window);
                let _ = window.drop_image(pic.full);
            }
        }
        self.ed_sync(window, cx);
        let Some(ed) = self.editor.as_ref() else { return div().into_any_element() };
        let e = self.glide("editor", 0., 1., 180);
        let title = if ed.slot.is_some() { "Edit layout" } else { "New layout" };
        let shape: &'static str = match ed.layout.shape.as_str() {
            "11" => "11",
            "src" => "src",
            _ => "916",
        };
        let dragging = ed.drag.is_some();
        let can_undo = !ed.history.is_empty() || ed.layout != ed.committed;
        let can_redo = !ed.future.is_empty();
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
                    // Keys (Ctrl+Z, Delete, G) reach the editor again after typing in a box.
                    .capture_any_mouse_down(cx.listener(|this, _, window, cx| this.focus.focus(window, cx)))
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
                            .child(self.seg("ed-shape", shape, vec![("916", "9:16".into(), false), ("11", "1:1".into(), false), ("src", "Original".into(), false)], false, cx, |this, v: &'static str| {
                                let ed = this.ed();
                                if ed.layout.shape != v {
                                    ed.layout.reshape(v, &ed.original_name);
                                }
                            }))
                            .child(div().flex_1())
                            .child(self.ib("ed-undo", "undo", 17., 34., cx, |this, _, cx| this.ed_undo(false, cx)).when(!can_undo, |d| d.opacity(0.35)).map(tip("Undo", &["Ctrl", "Z"])))
                            .child(self.ib("ed-redo", "redo", 17., 34., cx, |this, _, cx| this.ed_undo(true, cx)).when(!can_redo, |d| d.opacity(0.35)).map(tip("Redo", &["Ctrl", "Y"])))
                            .child(self.button("ed-cancel", None, if ed.discard_armed { "Discard" } else { "Cancel" }, false, cx, |this, window, cx| this.cancel_layout_editor(window, cx)))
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
                            .child(self.probe_box("ed-body"))
                            .map(|d| {
                                // Narrow, the recording and the clip share the height instead of the width,
                                // or both would be small.
                                if self.ed_narrow() {
                                    d.child(div().flex_1().min_w(px(0.)).flex().flex_col().gap(px(18.)).child(self.ed_source(cx)).child(self.ed_clip(cx)))
                                } else {
                                    d.child(self.ed_source(cx)).child(self.ed_clip(cx))
                                }
                            })
                            .child(self.ed_inspector(cx)),
                    )
                    .child(self.ed_time_bar(cx)),
            )
            .into_any_element()
    }

    /// The editor has too little width for the recording and the clip side by side.
    fn ed_narrow(&self) -> bool {
        self.probe("ed-body").is_some_and(|b| un(b.size.width) < 1150.)
    }

    /// Which moment of the recording the editor shows.
    fn ed_time_bar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let ed = self.editor.as_ref().unwrap();
        let frac = (ed.at / self.duration.max(0.001)).clamp(0.0, 1.0) as f32;
        div()
            .flex_none()
            .flex()
            .items_center()
            .gap(px(14.))
            .px(px(20.))
            .py(px(12.))
            .border_t_1()
            .border_color(line())
            .text_size(tx(13.))
            .child(div().text_color(text2()).whitespace_nowrap().child("Frame"))
            .child(
                div()
                    .id("ed-time-bar")
                    .relative()
                    .flex_1()
                    .h(px(22.))
                    .flex()
                    .items_center()
                    .cursor_pointer()
                    .child(self.probe_el("ed-time"))
                    .child(bar(5., frac, white()))
                    .child(div().absolute().left(gpui::relative(frac)).ml(px(-7.)).size(px(14.)).rounded(px(7.)).bg(white()).shadow_sm())
                    .on_mouse_down(MouseButton::Left, cx.listener(|this, ev: &MouseDownEvent, _, cx| {
                        cx.stop_propagation();
                        this.ed_down(EdDrag::Time, cx);
                        this.ed_drag_to(ev.position, ev.modifiers, cx);
                    }))
                    .map(tip("Drag to see the layout on another moment of the recording", &[])),
            )
            .child(
                div()
                    .w(px(130.))
                    .flex()
                    .justify_end()
                    .gap(px(6.))
                    .whitespace_nowrap()
                    .font_features(tnum())
                    .when(ed.grabbing, |d| d.child(div().text_color(text3()).child("Loading")))
                    .child(crate::fmt::long(ed.at)),
            )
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
            if p.is_text() {
                continue;
            }
            let r = p.from;
            let on = ed.sel == part;
            let color = mark(l, part);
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
                let inside = corners[0].1 - view.y as f32 * ih < 22.;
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
                                .when(!inside, |d| d.bottom_0().rounded_t(px(6.)))
                                .when(inside, |d| d.top_0().rounded_b(px(6.)))
                                .px(px(6.))
                                .py(px(1.))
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
                // Touching the top of the view, the tab would be cut off above the box.
                let inside = ((r.y - view.y) as f32 * ih) < 22.;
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
                                .when(!inside, |d| d.bottom_full().rounded_t(px(6.)))
                                .when(inside, |d| d.top_0().rounded_br(px(6.)))
                                .px(px(6.))
                                .py(px(1.))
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
                            .bg(if k == 0 { mark(l, Part::Piece(t.piece)) } else { white() })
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
            "The recording. Drag on it to cut out a piece: kill feed, scoreboard, minimap…"
        };
        // Text isn't cut out of the recording: there's nothing of it there to zoom in on.
        let zoomable = matches!(ed.sel, Part::Piece(i) if l.pieces.get(i).is_some_and(|p| !p.is_text())) || ed.zoom.is_some();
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
        // At most half of what the recording and the clip share, for a wide clip; all of it when
        // they're stacked.
        let narrow = self.ed_narrow();
        let share = self.probe("ed-body").map_or(1000., |b| (un(b.size.width) - INSPECTOR_W - 4. * 18.) / if narrow { 1. } else { 2. });
        let w = (room.min(760.).max(if narrow { 80. } else { 200. }) * a).min(share.max(160.));
        let h = w / a;
        let scale = w / 1080.;
        let fills = l.main_fills();
        // While a part is being cut out, its picture stays as it was until the mouse is let go.
        let held = match ed.drag {
            Some(EdDrag::Src { part, start, .. }) => Some((part, start)),
            _ => None,
        };
        let cut = |part: Part, p: &Piece, blur: Option<(f64, f64)>| {
            let from = held.filter(|(q, _)| *q == part).map_or(p.from, |(_, s)| s);
            ed.pic.as_ref().map(|pic| pic.cut(from, blur))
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
            if p.is_text() {
                return Self::text_card(p, t, w, h, scale, on, mark(l, part))
                    .id(id.clone())
                    .cursor_move()
                    .on_mouse_down(MouseButton::Left, out_down(Grip::Move))
                    .when(on, |d| {
                        d.child(
                            div()
                                .id(SharedString::from(format!("{id}-size")))
                                .absolute()
                                .right(px(-8.))
                                .bottom(px(-8.))
                                .size(px(16.))
                                .rounded(px(8.))
                                .bg(mark(l, part))
                                .border_2()
                                .border_color(black())
                                .cursor_nwse_resize()
                                .on_mouse_down(MouseButton::Left, out_down(Grip::Corner(3))),
                        )
                    })
                    .into_any_element();
            }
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
                // While its size is dragged, the picture of the size it had is stretched, as
                // drawing one takes longer than a frame. The right one comes when the mouse is let go.
                let (made, stretch) = match ed.drag {
                    Some(EdDrag::Out { part: x, grip: Grip::Corner(_), start, .. }) if x == part => {
                        let mut s = p.clone();
                        s.to = start;
                        let m = l.placed(&s);
                        (m, if m.w > 0.0 { (t.w / m.w) as f32 } else { 1.0 })
                    }
                    _ => (t, 1.0),
                };
                let (tw, th) = ((made.w as f32 * w * res).round().max(2.) as u32, (made.h as f32 * h * res).round().max(2.) as u32);
                let (image, iw, ih) = pic.card(&q, tw, th, (scale * res) as f64);
                let (iw, ih) = (iw as f32 / res * stretch, ih as f32 / res * stretch);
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
                        d.child(lines_canvas(vec![Line { pts: outline, color: mark(l, part), width: 2., closed: true, fill: None }])).child(
                            div()
                                .id(SharedString::from(format!("{id}-size")))
                                .absolute()
                                .left(px(grip.0 - 8.))
                                .top(px(grip.1 - 8.))
                                .size(px(16.))
                                .rounded(px(8.))
                                .bg(mark(l, part))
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
                        color: Hsla::from(gpui::rgb(s.shadow_color)).opacity(0.6),
                        offset: point(px(0.), px(s.shadow as f32 * scale / 3.)),
                        blur_radius: px(s.shadow as f32 * scale),
                        spread_radius: px(0.),
                        inset: false,
                    }])
                })
                .rounded(px(r))
                .when(b > 0., |d| d.bg(gpui::rgb(s.border_color)))
                .p(px(b))
                .when_some(cut(part, p, None), |d, pic| d.child(img(pic).size_full().rounded(px((r - b).max(0.))).object_fit(ObjectFit::Fill)))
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
                    d.child(div().absolute().inset_0().border_2().border_color(mark(l, part)).rounded(px(r))).child(
                        div()
                            .id(SharedString::from(format!("{id}-size")))
                            .absolute()
                            .right(px(-8.))
                            .bottom(px(-8.))
                            .size(px(16.))
                            .rounded(px(8.))
                            .bg(mark(l, part))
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
                    .when_some(cut(Part::Main, &l.main, Some((l.blur, l.canvas_aspect()))), |d, pic| d.child(img(pic).size_full().object_fit(ObjectFit::Cover)))
                    .child(div().absolute().inset_0().bg(black().opacity(l.dim as f32)))
                    .into_any_element(),
                Back::Color => div().absolute().inset_0().bg(gpui::rgb(l.back_color)).into_any_element(),
            }
        };
        let cards: Vec<AnyElement> =
            std::iter::once(card(Part::Main, &l.main).into_any_element()).chain(l.pieces.iter().enumerate().map(|(i, p)| card(Part::Piece(i), p).into_any_element())).collect();
        // Where TikTok, Shorts and Reels put their buttons and captions.
        let safe = ed.safe && phone_shaped(l);
        let zone = || div().absolute().bg(red().opacity(0.18)).border_1().border_color(red().opacity(0.5));
        let grid: Vec<AnyElement> = if ed.grid {
            let rows = Self::grid_rows(l);
            let line = |middle: bool| div().absolute().bg(white().opacity(if middle { 0.45 } else { 0.22 }));
            let across = (1..GRID).map(|i| line(i * 2 == GRID).top_0().bottom_0().left(px(w * i as f32 / GRID as f32)).w(px(1.)).into_any_element());
            let down = (1..rows.ceil() as usize).map(|i| {
                let y = i as f64 / rows;
                line((y - 0.5).abs() < 1e-6).left_0().right_0().top(px(h * y as f32)).h(px(1.)).into_any_element()
            });
            across.chain(down).chain(std::iter::once(line(true).left_0().right_0().top(px(h / 2.)).h(px(1.)).into_any_element())).collect()
        } else {
            Vec::new()
        };
        div()
            .relative()
            .when(!narrow, |d| d.h_full().flex_none())
            .when(narrow, |d| d.flex_1().min_h(px(0.)).items_center())
            .flex()
            .flex_col()
            .gap(px(10.))
            .child(
                div()
                    .when(narrow, |d| d.w(px(w.max(260.))))
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(10.))
                    .child(div().text_size(tx(13.)).text_color(text2()).child("The clip"))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(8.))
                            .text_size(tx(13.))
                            .text_color(text2())
                            .child(div().child("Grid"))
                            .child(self.switch("ed-grid", ed.grid, cx, |this, v| this.ed().grid = v).map(tip("Lines to line pieces up with. They snap to them", &["G"])))
                            .when(phone_shaped(l), |d| {
                                d.child(div().ml(px(6.)).child("App buttons"))
                                    .child(self.switch("ed-safe", ed.safe, cx, |this, v| this.ed().safe = v).map(tip("Where TikTok, Shorts and Reels put their buttons. Pieces snap clear of them", &[])))
                            }),
                    ),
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
                                let (top, bottom, right, side) = (SAFE_TOP as f32, SAFE_BOTTOM as f32, SAFE_RIGHT as f32, SAFE_SIDE_TOP as f32);
                                d.child(zone().top_0().left_0().right_0().h(px(h * top)))
                                    .child(zone().bottom_0().left_0().right_0().h(px(h * bottom)))
                                    .child(zone().top(px(h * side)).bottom(px(h * bottom)).right_0().w(px(w * right)))
                            })
                            .children(grid)
                            .children(ed.guides.iter().map(|&(down, at)| {
                                // Bright and dark together, to show on any picture.
                                let g = div().absolute().bg(gpui::rgb(0xff2fd0)).border_color(black().opacity(0.5));
                                if down {
                                    g.top_0().bottom_0().left(px((w * at as f32).clamp(1.5, w - 1.5) - 1.5)).w(px(3.)).border_x_1()
                                } else {
                                    g.left_0().right_0().top(px((h * at as f32).clamp(1.5, h - 1.5) - 1.5)).h(px(3.)).border_y_1()
                                }
                            })),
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
                        this.ed_drag_to(ev.position, ev.modifiers, cx);
                    })),
            )
    }

    /// Changes the picked text part.
    fn edit_text(this: &mut Clipdat, f: impl FnOnce(&mut Piece)) {
        let ed = this.ed();
        let sel = ed.sel;
        if let Some(p) = Self::piece_mut(&mut ed.layout, sel).filter(|p| p.is_text()) {
            f(p);
        }
        ed.layout.settle();
    }

    /// The font, and bold and italic as far as it has them.
    fn text_style_row(&self, p: &Piece, cx: &mut Context<Self>) -> impl IntoElement {
        let font = Font::get(&p.font);
        let fonts = FONTS.iter().filter(|f| f.installed()).map(|f| {
            let styles = [(f.has(true, false), "bold"), (f.has(false, true), "italic")].iter().filter(|(on, _)| *on).map(|(_, n)| *n).collect::<Vec<_>>();
            let o = Opt::new(f.name);
            (f.name.to_string(), if f.files[0].is_empty() { o.desc("Clipdat's own") } else if styles.is_empty() { o.desc("No bold or italic") } else { o })
        });
        let toggle = |id: &'static str, label: &'static str, on: bool, can: bool, set: fn(&mut Piece, bool), cx: &mut Context<Self>| {
            self.button(id, None, label, on && can, cx, move |this, _, cx| {
                if can {
                    Self::edit_text(this, |p| set(p, !on));
                    cx.notify();
                }
            })
            .when(!can, |d| d.opacity(0.35))
        };
        div()
            .flex()
            .items_center()
            .gap(px(8.))
            .child(div().flex_1().min_w(px(0.)).child(self.dd("ed-font", fonts.collect(), font.name.to_string(), cx, |this, v: String| {
                Self::edit_text(this, |p| p.font = v);
            })))
            .child(toggle("ed-bold", "Bold", p.bold, font.has(true, false), |p, v| p.bold = v, cx).font_weight(gpui::FontWeight::BOLD))
            .child(toggle("ed-italic", "Italic", p.italic, font.has(false, true), |p, v| p.italic = v, cx).italic())
    }

    /// A line of text as the export writes it, `t` on a clip `w` by `h`.
    fn text_card(p: &Piece, t: Rect, w: f32, h: f32, scale: f32, on: bool, mark: Hsla) -> gpui::Div {
        let s = &p.style;
        let size = p.text_size as f32 * scale;
        let words = SharedString::from(p.text.clone().unwrap_or_default());
        let (bold, italic) = p.text_style();
        let font = Font::get(&p.font);
        let family = SharedString::from(font.family);
        let weight = gpui::FontWeight(if bold { font.weight.max(700.) } else { font.weight });
        let layer = |color: Hsla, dx: f32, dy: f32| {
            div()
                .absolute()
                .left(px(dx - w))
                .right(px(-dx - w))
                .top(px(dy))
                .h_full()
                .flex()
                .justify_center()
                .whitespace_nowrap()
                .font_family(family.clone())
                .font_weight(weight)
                .when(italic, |d| d.italic())
                .text_size(px(size))
                .line_height(px(size * 1.25))
                .text_color(color)
                .child(words.clone())
        };
        let mut layers = Vec::new();
        if let Some(c) = p.text_box {
            let pad = size * TEXT_BOX_PAD as f32;
            layers.push(div().absolute().left(px(-pad)).right(px(-pad)).top(px(-pad)).bottom(px(-pad)).bg(gpui::rgb(c)));
        }
        if s.shadow > 0.0 {
            let d = (s.shadow as f32 * scale / 3.0).max(1.0);
            layers.push(layer(Hsla::from(gpui::rgb(s.shadow_color)).opacity(0.7), (d / 2.0).round(), d));
        }
        if s.border > 0.0 {
            // An outline: the text in the border colour, moved around in a circle.
            let b = (s.border as f32 * scale).max(0.5);
            let color: Hsla = gpui::rgb(s.border_color).into();
            for k in 0..12 {
                let a = k as f32 * std::f32::consts::TAU / 12.0;
                layers.push(layer(color, b * a.cos(), b * a.sin()));
            }
        }
        layers.push(layer(gpui::rgb(p.text_color).into(), 0., 0.));
        div()
            .absolute()
            .left(px(t.x as f32 * w))
            .top(px(t.y as f32 * h))
            .w(px(t.w as f32 * w))
            .h(px(t.h as f32 * h))
            .opacity(s.opacity as f32)
            .children(layers)
            .when(on, |d| d.child(div().absolute().inset_0().border_1().border_color(mark)))
    }

    /// Ready colours, one of your own, and the picker when it's open for `paint`.
    fn colors(&self, id: &'static str, paint: Paint, cx: &mut Context<Self>) -> impl IntoElement {
        let ed = self.editor.as_ref().unwrap();
        let current = Self::get_paint(&ed.layout, ed.sel, paint);
        let open = ed.picker == Some(paint);
        let own = !SWATCHES.contains(&current);
        let dot = |i: usize, c: u32, on: bool| {
            div()
                .id((id, i))
                .size(px(26.))
                .rounded(px(13.))
                .bg(gpui::rgb(c))
                .border_2()
                .border_color(if on { text() } else { line2() })
                .cursor_pointer()
        };
        let swatches: Vec<_> = SWATCHES.into_iter().enumerate().map(|(i, c)| {
            dot(i, c, c == current).on_click(cx.listener(move |this, _, _, cx| {
                let ed = this.ed();
                let sel = ed.sel;
                Self::set_paint(&mut ed.layout, sel, paint, c);
                if ed.picker == Some(paint) {
                    ed.hsv = rgb_to_hsv(c);
                    ed.hex_set = Some(hex_of(c));
                }
                cx.notify();
            }))
        }).collect();
        // Your own colour: a rainbow ring around it, which opens the picker.
        let custom = div()
            .id((id, 99usize))
            .size(px(26.))
            .rounded(px(13.))
            .p(px(3.))
            .bg(gpui::linear_gradient(
                90.,
                gpui::linear_color_stop(gpui::rgb(0xff4a40), 0.),
                gpui::linear_color_stop(gpui::rgb(0x3d8bff), 1.),
            ))
            .border_2()
            .border_color(if open || own { text() } else { line2() })
            .cursor_pointer()
            .child(div().size_full().rounded(px(10.)).bg(gpui::rgb(current)))
            .on_click(cx.listener(move |this, _, _, cx| {
                let ed = this.ed();
                if ed.picker == Some(paint) {
                    ed.picker = None;
                } else {
                    let c = Self::get_paint(&ed.layout, ed.sel, paint);
                    ed.picker = Some(paint);
                    ed.hsv = rgb_to_hsv(c);
                    ed.hex_set = Some(hex_of(c));
                }
                cx.notify();
            }))
            .map(tip("Any color: pick it, or type its hex code", &[]));
        div()
            .flex()
            .flex_col()
            .gap(px(8.))
            .child(div().flex().flex_wrap().gap(px(7.)).children(swatches).child(custom))
            .when(open, |d| d.child(self.picker(paint, cx)))
    }

    /// Saturation and brightness in a square, the hue in a bar, and the hex code.
    fn picker(&self, paint: Paint, cx: &mut Context<Self>) -> impl IntoElement {
        let ed = self.editor.as_ref().unwrap();
        let (hue, sat, val) = ed.hsv;
        const CELLS: usize = 24;
        let square = canvas(
            |_, _, _| {},
            move |b, _, window, _| {
                let (w, h) = (f32::from(b.size.width) / CELLS as f32, f32::from(b.size.height) / CELLS as f32);
                window.paint_layer(|window| for i in 0..CELLS {
                    for j in 0..CELLS {
                        let (s, v) = ((i as f64 + 0.5) / CELLS as f64, 1.0 - (j as f64 + 0.5) / CELLS as f64);
                        let at = point(b.origin.x + px(i as f32 * w), b.origin.y + px(j as f32 * h));
                        window.paint_quad(gpui::fill(Bounds::new(at, gpui::size(px(w + 0.6), px(h + 0.6))), gpui::rgb(hsv_to_rgb(hue, s, v))));
                    }
                })
            },
        )
        .absolute()
        .inset_0();
        let bar = canvas(
            |_, _, _| {},
            move |b, _, window, _| {
                let n = 36;
                let w = f32::from(b.size.width) / n as f32;
                window.paint_layer(|window| for i in 0..n {
                    let at = point(b.origin.x + px(i as f32 * w), b.origin.y);
                    window.paint_quad(gpui::fill(Bounds::new(at, gpui::size(px(w + 0.6), b.size.height)), gpui::rgb(hsv_to_rgb(i as f64 * 10.0, 1.0, 1.0))));
                })
            },
        )
        .absolute()
        .inset_0();
        let knob = |size: f32| div().absolute().size(px(size)).rounded(px(size / 2.)).border_2().border_color(white()).shadow_sm();
        div()
            .flex()
            .flex_col()
            .gap(px(8.))
            .p(px(10.))
            .rounded(px(12.))
            .bg(well())
            .child(
                div()
                    .id("ed-sv-box")
                    .relative()
                    .w_full()
                    .h(px(130.))
                    .rounded(px(6.))
                    .overflow_hidden()
                    .cursor_crosshair()
                    .child(self.probe_el("ed-sv"))
                    .child(square)
                    .child(knob(14.).left(gpui::relative(sat as f32)).top(gpui::relative(1. - val as f32)).ml(px(-7.)).mt(px(-7.)))
                    .on_mouse_down(MouseButton::Left, cx.listener(move |this, ev: &MouseDownEvent, _, cx| {
                        cx.stop_propagation();
                        this.ed_down(EdDrag::Sv(paint), cx);
                        this.ed_drag_to(ev.position, ev.modifiers, cx);
                    })),
            )
            .child(
                div()
                    .id("ed-hue-box")
                    .relative()
                    .w_full()
                    .h(px(14.))
                    .rounded(px(7.))
                    .overflow_hidden()
                    .cursor_pointer()
                    .child(self.probe_el("ed-hue"))
                    .child(bar)
                    .child(knob(14.).top_0().left(gpui::relative((hue / 360.0) as f32)).ml(px(-7.)))
                    .on_mouse_down(MouseButton::Left, cx.listener(move |this, ev: &MouseDownEvent, _, cx| {
                        cx.stop_propagation();
                        this.ed_down(EdDrag::Hue(paint), cx);
                        this.ed_drag_to(ev.position, ev.modifiers, cx);
                    })),
            )
            .child(div().flex().items_center().gap(px(8.)).child(div().text_size(tx(13.)).text_color(text2()).child("Hex")).child(div().flex_1().child(text_box(&ed.hex))))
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
                .relative()
                .h(px(30.))
                .px(px(11.))
                .flex()
                .items_center()
                .gap(px(6.))
                .rounded(px(15.))
                .border_1()
                .border_color(if on { color } else { line2() })
                .bg(if on { color.opacity(0.16) } else { btn() })
                .when(!on, |d| d.hover(|s| s.bg(btn_hover())))
                .cursor_pointer()
                .text_size(tx(13.))
                .whitespace_nowrap()
                .child(div().size(px(9.)).rounded(px(4.5)).bg(color))
                .child(label)
        };
        let short = |t: &str| {
            let t: String = t.chars().take(14).collect();
            if t.trim().is_empty() { "Text".to_string() } else { format!("“{t}”") }
        };
        let parts = std::iter::once((Part::Main, "Gameplay".to_string()))
            .chain(l.pieces.iter().enumerate().map(|(i, p)| (Part::Piece(i), p.text.as_deref().map_or(p.name.clone(), short))));
        let header = |t: &'static str| div().mt(px(14.)).mb(px(2.)).text_size(tx(12.)).text_color(text3()).child(t);
        let style_unfit = sel == Part::Main && fills;
        let note = |t: &'static str| div().text_size(tx(12.)).text_color(text3()).child(t);
        if let Some(t) = &ed.trace {
            let n = t.pts.len();
            return div()
                .id("ed-inspector")
                .relative()
                .w(px(INSPECTOR_W))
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
                        .child(self.button("ed-trace-done", Some("check"), "Done", true, cx, |this, _, cx| this.end_trace(true, cx)).when(n < 3, |d| d.opacity(0.5)))
                        .child(self.button("ed-trace-undo", None, "Undo point", false, cx, |this, _, cx| {
                            if let Some(t) = &mut this.ed().trace {
                                t.pts.pop();
                            }
                            cx.notify();
                        }).when(n == 0, |d| d.opacity(0.4)))
                        .child(self.button("ed-trace-cancel", None, "Cancel", false, cx, |this, _, cx| this.end_trace(false, cx))),
                )
                .into_any_element();
        }
        let is_text = p.is_text();
        let piece = match sel {
            Part::Piece(i) if !is_text => Some(i),
            _ => None,
        };
        div()
            .id("ed-inspector")
            .relative()
            .w(px(INSPECTOR_W))
            .flex_none()
            .overflow_y_scroll()
            .flex()
            .flex_col()
            .gap(px(8.))
            .child(div().text_size(tx(13.)).text_color(text2()).child("Pieces"))
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .gap(px(6.))
                    .children(parts.map(|(part, name)| {
                        let id = SharedString::from(format!("ed-chip-{part:?}"));
                        // Picked as the mouse goes down, like the parts on the pictures.
                        let c = chip(id.clone(), name.into(), sel == part, mark(l, part)).on_mouse_down(MouseButton::Left, cx.listener(move |this, _, _, cx| {
                            this.ed().sel = part;
                            cx.notify();
                        }));
                        let Part::Piece(i) = part else { return c };
                        // A part can go straight from its chip: its dot turns into a cross on hover.
                        let h = self.hover(&id.clone().into());
                        c.map(self.hoverable(id.into())).when(h > 0.01, |d| {
                            d.child(
                                div()
                                    .id(("ed-chip-x", i))
                                    .absolute()
                                    .left(px(6.))
                                    .top(px(6.))
                                    .size(px(18.))
                                    .rounded(px(9.))
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .opacity(h)
                                    .bg(gpui::rgb(0x3a393f))
                                    .hover(|s| s.bg(red()))
                                    .cursor_pointer()
                                    .child(icon("x", 12., text()))
                                    .on_mouse_down(MouseButton::Left, cx.listener(move |this, _, _, cx| {
                                        cx.stop_propagation();
                                        this.remove_piece(i, cx);
                                    }))
                                    .map(tip("Remove", &["Del"])),
                            )
                        })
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
                    )
                    .child(
                        div()
                            .id("ed-add-text")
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
                            .child("Text")
                            .on_click(cx.listener(|this, _, _, cx| {
                                let ed = this.ed();
                                let n = ed.layout.pieces.len();
                                ed.layout.pieces.push(Piece::new_text("Your text", 0.1, 0.45));
                                ed.layout.settle();
                                ed.sel = Part::Piece(n);
                                cx.notify();
                            }))
                            .map(tip("A line of text on the clip: a title, your name, a caption", &[])),
                    ),
            )
            .when(sel == Part::Main, |d| {
                // The clip has the recording's shape: the whole of it fills the clip either way.
                let same = (l.canvas_aspect() / l.src_aspect - 1.0).abs() < 0.01;
                d.child(header("GAMEPLAY"))
                    .child(self.seg("ed-mainfit", fills || same, vec![(true, "Fill the clip".into(), false), (false, "Fit inside".into(), same)], true, cx, |this, v| {
                        let l = &mut this.ed().layout;
                        if v { l.fill_main() } else { l.fit_main() }
                        l.settle();
                    }))
                    .child(div().text_size(tx(12.)).text_color(text3()).child(if same {
                        "The clip has the recording's shape, so the whole picture fills it. Fit inside is for upright and square clips."
                    } else if fills {
                        "Cropped from the recording. Move the white box on the left to choose which part."
                    } else {
                        "Drag it on the clip to move it, its corner to size it."
                    }))
                    .when(!fills, |d| {
                        d.child(note("Hold Alt while you drag its corner to size it around its middle."))
                            .child(header("BEHIND IT"))
                            .child(self.seg("ed-back", l.back, vec![(Back::Blur, "Blurred".into(), false), (Back::Color, "Color".into(), false)], true, cx, |this, v| {
                                this.ed().layout.back = v;
                            }))
                            .when(l.back == Back::Blur, |d| {
                                d.child(self.knob(Knob::Blur, "Blur", l.blur, "%", cx)).child(self.knob(Knob::Dim, "Darker", l.dim, "%", cx))
                            })
                            .when(l.back == Back::Color, |d| d.child(self.colors("ed-backc", Paint::Back, cx)))
                    })
            })
            .when(is_text, |d| {
                d.child(header("TEXT"))
                    .child(text_box(&ed.text))
                    .child(self.knob(Knob::TextSize, "Size", p.text_size, " px", cx))
                    .child(self.text_style_row(p, cx))
                    .child(self.colors("ed-textc", Paint::Text, cx))
                    .child(header("BOX BEHIND IT"))
                    .child(self.seg("ed-textbox", p.text_box.is_some(), vec![(false, "None".into(), false), (true, "Box".into(), false)], true, cx, |this, v| {
                        Self::edit_text(this, |p| p.text_box = if v { Some(p.text_box.unwrap_or(0x000000)) } else { None });
                    }))
                    .when(p.text_box.is_some(), |d| d.child(self.colors("ed-boxc", Paint::TextBox, cx)))
                    .child(note("Drag it on the clip to move it, its corner to size it (with Alt, around its middle)."))
            })
            .when_some(piece, |d, i| {
                d.child(header("NAME")).child(div().flex().flex_wrap().gap(px(6.)).children(PIECE_NAMES.into_iter().enumerate().map(|(k, n)| {
                    chip(SharedString::from(format!("ed-name-{k}")), n.into(), p.name == n, gpui::rgb(MARKS[k % MARKS.len()]).into()).on_mouse_down(MouseButton::Left, cx.listener(move |this, _, _, cx| {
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
                    .child(note("If the game draws it at an angle, line the box up with it (or use the round handle) and it comes out straight. Double-click a slider to reset it."))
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
                    .when(!p.has_mask() && !is_text, |d| d.child(self.knob(Knob::Radius, "Rounded corners", s.radius, " px", cx)))
                    .child(self.knob(Knob::Border, if is_text { "Outline" } else { "Border" }, s.border, " px", cx))
                    .when(s.border > 0.0, |d| d.child(self.colors("ed-borderc", Paint::Border, cx)))
                    .child(self.knob(Knob::Shadow, "Shadow", s.shadow, " px", cx))
                    .when(s.shadow > 0.0, |d| d.child(self.colors("ed-shadowc", Paint::Shadow, cx)))
                    .child(self.knob(Knob::Opacity, "Opacity", s.opacity, "%", cx))
            })
            .when_some(match sel {
                Part::Piece(i) => Some(i),
                Part::Main => None,
            }, |d, i| {
                d.child(div().mt(px(16.)).child(self.button("ed-del", Some("x"), if is_text { "Remove this text" } else { "Remove this piece" }, false, cx, move |this, _, cx| {
                    this.remove_piece(i, cx);
                }).map(tip("Or hover its chip above and click the cross", &["Del"]))))
            })
            .child(div().mt(px(14.)).text_size(tx(12.)).text_color(text3()).child(
                "While dragging, Shift keeps a move straight, Alt sizes around the middle and Ctrl stops the snapping. More keys are in Settings, Shortcuts.",
            ))
            .into_any_element()
    }
}

/// A clip shaped like a phone screen, where TikTok, Shorts and Reels put their buttons over it.
fn phone_shaped(l: &Layout) -> bool {
    (l.canvas_aspect() / (9.0 / 16.0) - 1.0).abs() < 0.02
}
