//! Layouts: an upright (9:16) or square (1:1) clip made of parts of a landscape recording.
//!
//! The main part is the gameplay. It either fills the clip (cropped), or fits in it with the
//! rest filled by a colour or by a blurred copy of itself. On top go any number of pieces cut out
//! of the same picture (kill feed, scoreboard, minimap…), each placed and sized freely.
//!
//! Everything is stored in fractions of the picture, so one layout fits every recording of a game
//! with the same shape (1080p and 1440p alike). It turns into one FFmpeg filter graph.

use serde::{Deserialize, Serialize};

/// A rectangle in fractions (0..1) of the picture it is on.
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq)]
pub struct Rect {
    pub x: f64,
    pub y: f64,
    pub w: f64,
    pub h: f64,
}

impl Rect {
    pub const FULL: Rect = Rect { x: 0.0, y: 0.0, w: 1.0, h: 1.0 };

    pub fn new(x: f64, y: f64, w: f64, h: f64) -> Rect {
        Rect { x, y, w, h }
    }

    /// Kept inside the picture, and at least `min` big.
    pub fn clamped(self, min: f64) -> Rect {
        let w = self.w.clamp(min, 1.0);
        let h = self.h.clamp(min, 1.0);
        Rect { x: self.x.clamp(0.0, 1.0 - w), y: self.y.clamp(0.0, 1.0 - h), w, h }
    }
}

/// How a part looks. Sizes are pixels of a clip 1080 wide, and scale with the clip.
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq)]
#[serde(default)]
pub struct Style {
    pub radius: f64,
    pub border: f64,
    /// 0xRRGGBB
    pub border_color: u32,
    /// How far the shadow spreads. 0 is none.
    pub shadow: f64,
    /// 0..1
    pub opacity: f64,
}

impl Default for Style {
    fn default() -> Self {
        Style { radius: 0.0, border: 0.0, border_color: 0xffffff, shadow: 0.0, opacity: 1.0 }
    }
}

impl Style {
    fn plain(&self) -> bool {
        *self == Style { border_color: self.border_color, ..Style::default() }
    }
}

/// A part of the recording, placed on the clip.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(default)]
pub struct Piece {
    pub name: String,
    /// Where it is in the recording.
    pub from: Rect,
    /// Where it goes on the clip. Only x, y and w count: the height follows from `from`, so a part
    /// is never stretched (see `Layout::placed`).
    pub to: Rect,
    pub style: Style,
    /// How the part lies in the recording, in degrees: turned clockwise, and slanted (the top
    /// leaning right). `from` is its size and centre before that. It comes out straight.
    pub rot: f64,
    pub skew: f64,
    /// The same, for how it is placed on the clip.
    pub out_rot: f64,
    pub out_skew: f64,
    /// An outline traced around the element, in fractions (0..1) of the straightened part. Only
    /// what's inside shows. Fewer than 3 points is none.
    pub mask: Vec<[f64; 2]>,
}

impl Default for Piece {
    fn default() -> Self {
        Piece {
            name: String::new(),
            from: Rect::FULL,
            to: Rect::FULL,
            style: Style::default(),
            rot: 0.0,
            skew: 0.0,
            out_rot: 0.0,
            out_skew: 0.0,
            mask: Vec::new(),
        }
    }
}

/// Turn by `rot` degrees (clockwise, as y goes down) after slanting by `skew` degrees:
/// (u, v) goes to (a u + b v, c u + d v).
#[derive(Clone, Copy, Debug)]
pub struct Tilt {
    pub a: f64,
    pub b: f64,
    pub c: f64,
    pub d: f64,
}

impl Tilt {
    pub fn new(rot: f64, skew: f64) -> Tilt {
        let (s, c) = rot.to_radians().sin_cos();
        let k = skew.to_radians().tan();
        Tilt { a: c, b: c * k - s, c: s, d: s * k + c }
    }

    pub fn apply(&self, (u, v): (f64, f64)) -> (f64, f64) {
        (self.a * u + self.b * v, self.c * u + self.d * v)
    }

    pub fn invert(&self, (x, y): (f64, f64)) -> (f64, f64) {
        let det = self.a * self.d - self.b * self.c;
        ((self.d * x - self.b * y) / det, (-self.c * x + self.a * y) / det)
    }

    pub fn is_none(rot: f64, skew: f64) -> bool {
        rot.abs() < 0.01 && skew.abs() < 0.01
    }
}

impl Piece {
    pub fn has_mask(&self) -> bool {
        self.mask.len() >= 3
    }

    pub fn tilted(&self) -> bool {
        !Tilt::is_none(self.rot, self.skew)
    }

    pub fn out_tilted(&self) -> bool {
        !Tilt::is_none(self.out_rot, self.out_skew)
    }

    /// A point of the straightened part (fractions 0..1 of it) in the recording, in pixels of a
    /// picture `sw` by `sh`.
    pub fn to_src(&self, (u, v): (f64, f64), sw: f64, sh: f64) -> (f64, f64) {
        let f = self.from;
        let (cx, cy) = ((f.x + f.w / 2.0) * sw, (f.y + f.h / 2.0) * sh);
        let (dx, dy) = Tilt::new(self.rot, self.skew).apply(((u - 0.5) * f.w * sw, (v - 0.5) * f.h * sh));
        (cx + dx, cy + dy)
    }

    /// The other way: a pixel of the recording in fractions of the straightened part.
    pub fn from_src(&self, (x, y): (f64, f64), sw: f64, sh: f64) -> (f64, f64) {
        let f = self.from;
        let (cx, cy) = ((f.x + f.w / 2.0) * sw, (f.y + f.h / 2.0) * sh);
        let (u, v) = Tilt::new(self.rot, self.skew).invert((x - cx, y - cy));
        (u / (f.w * sw).max(1e-9) + 0.5, v / (f.h * sh).max(1e-9) + 0.5)
    }

    /// Its corners in the recording, clockwise from the top left, in pixels.
    pub fn src_corners(&self, sw: f64, sh: f64) -> [(f64, f64); 4] {
        [(0.0, 0.0), (1.0, 0.0), (1.0, 1.0), (0.0, 1.0)].map(|p| self.to_src(p, sw, sh))
    }
}

/// Whether (x, y) is inside the outline (even-odd).
pub fn inside(poly: &[[f64; 2]], x: f64, y: f64) -> bool {
    let mut on = false;
    let n = poly.len();
    for i in 0..n {
        let ([x1, y1], [x2, y2]) = (poly[i], poly[(i + 1) % n]);
        if (y1 > y) != (y2 > y) && x < x1 + (y - y1) * (x2 - x1) / (y2 - y1) {
            on = !on;
        }
    }
    on
}

/// How far (x, y) is from the outline's edge.
pub fn edge_distance(poly: &[[f64; 2]], x: f64, y: f64) -> f64 {
    let n = poly.len();
    (0..n)
        .map(|i| {
            let ([x1, y1], [x2, y2]) = (poly[i], poly[(i + 1) % n]);
            let (dx, dy) = (x2 - x1, y2 - y1);
            let t = (((x - x1) * dx + (y - y1) * dy) / (dx * dx + dy * dy).max(1e-12)).clamp(0.0, 1.0);
            (x - x1 - t * dx).hypot(y - y1 - t * dy)
        })
        .fold(f64::INFINITY, f64::min)
}

/// Fewer points along the same outline (Ramer–Douglas–Peucker), at most `max`.
pub fn simplify(points: &[[f64; 2]], tolerance: f64, max: usize) -> Vec<[f64; 2]> {
    fn rdp(p: &[[f64; 2]], eps: f64, out: &mut Vec<[f64; 2]>) {
        let (a, b) = (p[0], p[p.len() - 1]);
        let (dx, dy) = (b[0] - a[0], b[1] - a[1]);
        let len = dx.hypot(dy).max(1e-12);
        let (mut far, mut at) = (0.0, 0);
        for (i, q) in p.iter().enumerate().take(p.len() - 1).skip(1) {
            let d = ((q[0] - a[0]) * dy - (q[1] - a[1]) * dx).abs() / len;
            if d > far {
                (far, at) = (d, i);
            }
        }
        if far > eps && at > 0 {
            rdp(&p[..=at], eps, out);
            out.pop();
            rdp(&p[at..], eps, out);
        } else {
            out.extend([a, b]);
        }
    }
    if points.len() < 3 {
        return points.to_vec();
    }
    let mut eps = tolerance;
    loop {
        let mut out = Vec::new();
        rdp(points, eps, &mut out);
        out.dedup();
        if out.len() <= max {
            return out;
        }
        eps *= 1.5;
    }
}

/// What shows where the main part doesn't cover the clip.
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Default)]
#[serde(rename_all = "lowercase")]
pub enum Back {
    /// A blurred, zoomed copy of the main part.
    #[default]
    Blur,
    /// One colour (`Layout::back_color`).
    Color,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
#[serde(default)]
pub struct Layout {
    pub id: u64,
    pub name: String,
    /// "916" or "11", as `export::crop_rect` names them.
    pub shape: String,
    pub back: Back,
    pub back_color: u32,
    /// How blurred (0..1) and how much darker (0..1) the blurred background is.
    pub blur: f64,
    pub dim: f64,
    pub main: Piece,
    pub pieces: Vec<Piece>,
    /// Width by height of the recordings it was made on. A recording of another shape has its HUD
    /// elsewhere.
    pub src_aspect: f64,
}

impl Default for Layout {
    fn default() -> Self {
        Layout::new("916", 16.0 / 9.0)
    }
}

/// Names offered for new pieces.
pub const PIECE_NAMES: [&str; 6] = ["Kill feed", "Scoreboard", "Minimap", "Health", "Ammo", "Facecam"];

/// Width by height of a clip of this shape.
pub fn shape_aspect(shape: &str) -> f64 {
    match shape {
        "11" => 1.0,
        _ => 9.0 / 16.0,
    }
}

impl Layout {
    /// The gameplay filling the clip, from the middle.
    pub fn new(shape: &str, src_aspect: f64) -> Layout {
        let mut l = Layout {
            id: 0,
            name: String::new(),
            shape: shape.into(),
            back: Back::Blur,
            back_color: 0x000000,
            blur: 0.6,
            dim: 0.25,
            main: Piece { name: "Gameplay".into(), ..Piece::default() },
            pieces: Vec::new(),
            src_aspect: if src_aspect > 0.0 { src_aspect } else { 16.0 / 9.0 },
        };
        l.fill_main();
        l
    }

    pub fn canvas_aspect(&self) -> f64 {
        shape_aspect(&self.shape)
    }

    /// The main part fills the clip: as much of the middle of the recording as has the clip's shape.
    pub fn fill_main(&mut self) {
        let (src, dst) = (self.src_aspect, self.canvas_aspect());
        let (w, h) = if dst < src { (dst / src, 1.0) } else { (1.0, src / dst) };
        // Keep it where it was moved to sideways, if it was.
        let cx = self.main.from.x + self.main.from.w / 2.0;
        self.main.from = Rect::new(cx - w / 2.0, (1.0 - h) / 2.0, w, h).clamped(0.01);
        self.main.to = Rect::FULL;
    }

    /// The whole recording fits in the clip, in the middle.
    pub fn fit_main(&mut self) {
        self.main.from = Rect::FULL;
        let h = self.canvas_aspect() / self.src_aspect;
        let w = 1.0_f64.min(1.0 / h);
        self.main.to = Rect::new((1.0 - w) / 2.0, (1.0 - h.min(1.0)) / 2.0, w, h.min(1.0));
    }

    /// The main part covers the whole clip, so there's no background to see.
    pub fn main_fills(&self) -> bool {
        let t = self.placed(&self.main);
        t.x <= 0.002 && t.y <= 0.002 && t.x + t.w >= 0.998 && t.y + t.h >= 0.998
    }

    /// Where `p` ends up on the clip, its height following from its width.
    pub fn placed(&self, p: &Piece) -> Rect {
        let from = p.from.w.max(1e-6) / p.from.h.max(1e-6) * self.src_aspect;
        Rect { h: p.to.w * self.canvas_aspect() / from, ..p.to }
    }

    /// Sets the height of `to` from its width, for drawing.
    pub fn settle(&mut self) {
        self.main.to = self.placed(&self.main);
        for i in 0..self.pieces.len() {
            self.pieces[i].to = self.placed(&self.pieces[i]);
        }
    }

    /// Whether it was made on recordings of this shape.
    pub fn suits(&self, src_aspect: f64) -> bool {
        src_aspect <= 0.0 || (self.src_aspect / src_aspect - 1.0).abs() < 0.03
    }

    /// The FFmpeg filters that make the clip from a recording `sw` by `sh` pixels, as one entry of
    /// a `-vf` chain (internal branches are labelled, the in- and output aren't). Also its size.
    pub fn graph(&self, sw: u32, sh: u32) -> (String, u32, u32) {
        let (cw, ch) = canvas(&self.shape, sw, sh);
        let k = cw as f64 / 1080.0;
        let crop = |r: Rect| {
            let r = r.clamped(0.001);
            let (x, y) = (even(r.x * sw as f64, 0), even(r.y * sh as f64, 0));
            let (w, h) = (even(r.w * sw as f64, 2).min(sw - x), even(r.h * sh as f64, 2).min(sh - y));
            format!("crop={w}:{h}:{x}:{y}")
        };
        let fills = self.main_fills();
        if fills && self.pieces.is_empty() {
            return (format!("{},scale={cw}:{ch},setsar=1", crop(self.main.from)), cw, ch);
        }

        let mut g = Graph::default();
        let layers: Vec<&Piece> = if fills { self.pieces.iter().collect() } else { std::iter::once(&self.main).chain(&self.pieces).collect() };
        let n = layers.len() + 1;
        g.add(format!("split={n}{}", (0..n).map(|i| format!("[s{i}]")).collect::<String>()));

        // The background, or the main part when it fills the clip.
        g.add(if fills {
            format!("[s0]{},scale={cw}:{ch},setsar=1[b]", crop(self.main.from))
        } else if self.back == Back::Blur {
            // Blurred small, which is quicker and blurs more.
            let (bw, bh) = (even(cw as f64 / 4.0, 2), even(ch as f64 / 4.0, 2));
            let sigma = (self.blur.clamp(0.0, 1.0) * bw.min(bh) as f64 / 10.0).max(0.5);
            let dim = (1.0 - self.dim.clamp(0.0, 1.0)).max(0.0);
            format!(
                "[s0]{},scale={bw}:{bh}:force_original_aspect_ratio=increase,crop={bw}:{bh},gblur=sigma={sigma:.1},scale={cw}:{ch},setsar=1,lutyuv=y=val*{dim:.3}[b]",
                crop(self.main.from)
            )
        } else {
            format!("[s0]crop=2:2:0:0,scale={cw}:{ch},setsar=1,drawbox=c=0x{:06x}:t=fill[b]", self.back_color & 0xffffff)
        });

        let mut base = "b".to_string();
        for (i, p) in layers.iter().enumerate() {
            let t = self.placed(p);
            let (tw, th) = (even(t.w * cw as f64, 2), even(t.h * ch as f64, 2));
            // Its middle on the clip: turning and slanting go around that.
            let (mx, my) = ((t.x + t.w / 2.0) * cw as f64, (t.y + t.h / 2.0) * ch as f64);
            let cut = if p.tilted() { straighten(p, sw, sh) } else { crop(p.from) };
            let src = format!("[s{}]{cut},scale={tw}:{th},setsar=1", i + 1);
            let (mut card, out) = g.card(i, src, tw, th, p, k);
            let (mut w, mut h) = (tw + 2 * out, th + 2 * out);
            if p.out_tilted() {
                (card, w, h) = g.tilt(i, &card, w, h, p.out_rot, p.out_skew);
            }
            let (x, y) = ((mx - w as f64 / 2.0).round() as i64, (my - h as f64 / 2.0).round() as i64);
            if p.style.shadow > 0.0 {
                let spread = even(p.style.shadow * k, 2);
                let (shadow, kept) = g.shadow(i, &card, w, h, spread);
                card = kept;
                let next = format!("bs{i}");
                // A little below, as if lit from above.
                let (sx, sy) = (x - spread as i64, y - spread as i64 + (spread as i64 / 3));
                g.add(format!("[{base}][{shadow}]overlay=x={sx}:y={sy}[{next}]"));
                base = next;
            }
            let next = format!("l{i}");
            g.add(format!("[{base}][{card}]overlay=x={x}:y={y}[{next}]"));
            base = next;
        }
        (g.finish(), cw, ch)
    }
}

/// Filters that cut a turned or slanted part out of the recording and make it straight: the
/// smallest box around it, turned back, unslanted, and the part's own size out of the middle.
fn straighten(p: &Piece, sw: u32, sh: u32) -> String {
    let (fw, fh) = (sw as f64, sh as f64);
    let corners = p.src_corners(fw, fh);
    let (x0, x1) = corners.iter().fold((f64::MAX, f64::MIN), |(a, b), c| (a.min(c.0), b.max(c.0)));
    let (y0, y1) = corners.iter().fold((f64::MAX, f64::MIN), |(a, b), c| (a.min(c.1), b.max(c.1)));
    let bx = even((x0 - 2.0).clamp(0.0, fw - 4.0), 0);
    let by = even((y0 - 2.0).clamp(0.0, fh - 4.0), 0);
    let bw = even((x1 + 2.0).min(fw) - bx as f64, 4).min(sw - bx);
    let bh = even((y1 + 2.0).min(fh) - by as f64, 4).min(sh - by);
    // Where the part's middle is from the box's middle, once turned back and unslanted.
    let f = p.from;
    let (cx, cy) = ((f.x + f.w / 2.0) * fw, (f.y + f.h / 2.0) * fh);
    let (dx, dy) = (cx - (bx as f64 + bw as f64 / 2.0), cy - (by as f64 + bh as f64 / 2.0));
    let (dx, dy) = Tilt::new(p.rot, p.skew).invert((dx, dy));
    let k = p.skew.to_radians().tan();
    let d = (bw as f64).hypot(bh as f64);
    let (ow, oh) = (even(d + k.abs() * d + 4.0, 4), even(d + 4.0, 4));
    let (w, h) = (even(f.w * fw, 2).min(ow), even(f.h * fh, 2).min(oh));
    let x = (ow as f64 / 2.0 + dx - w as f64 / 2.0).round().clamp(0.0, (ow - w) as f64) as u32;
    let y = (oh as f64 / 2.0 + dy - h as f64 / 2.0).round().clamp(0.0, (oh - h) as f64) as u32;
    let shear = if k.abs() > 1e-4 { format!(",shear=shx={k:.5}:c=black") } else { String::new() };
    format!("crop={bw}:{bh}:{bx}:{by},rotate=a={:.6}:ow={ow}:oh={oh}:c=black{shear},crop={w}:{h}:{x}:{y}", -p.rot.to_radians())
}

/// A geq expression that is 255 inside the outline and 0 outside, on a picture where the part
/// takes `w` by `h` pixels starting at (`ox`, `oy`).
fn outline_expr(poly: &[[f64; 2]], w: f64, h: f64, ox: f64, oy: f64) -> String {
    let pts: Vec<(f64, f64)> = poly.iter().map(|p| (ox + p[0] * w, oy + p[1] * h)).collect();
    let n = pts.len();
    let mut terms = Vec::new();
    for i in 0..n {
        let ((x1, y1), (x2, y2)) = (pts[i], pts[(i + 1) % n]);
        if (y2 - y1).abs() < 1e-9 {
            continue;
        }
        let slope = (x2 - x1) / (y2 - y1);
        terms.push(format!("abs(gt({y1:.2},Y+0.5)-gt({y2:.2},Y+0.5))*lt(X+0.5,{x1:.2}+(Y+0.5-{y1:.2})*{slope:.5})"));
    }
    if terms.is_empty() {
        return "0".into();
    }
    format!("255*mod({},2)", terms.join("+"))
}

/// The clip's size for a recording `sw` by `sh`: the biggest of its shape that fits.
pub fn canvas(shape: &str, sw: u32, sh: u32) -> (u32, u32) {
    super::export::crop_rect(shape, sw, sh).map_or((sw, sh), |(_, _, w, h)| (w, h))
}

/// Rounded to an even number (4:2:0 pictures have half-size colour), at least `min`.
fn even(v: f64, min: u32) -> u32 {
    (((v / 2.0).round() * 2.0).max(0.0) as u32).max(min)
}

/// Before a `split` whose branches convert differently: the outputs of a split share one pixel
/// format, so a mask branch's `format=gray` would turn the picture grey too.
const PIN: &str = "format=yuv420p";

#[derive(Default)]
struct Graph {
    parts: Vec<String>,
}

impl Graph {
    fn add(&mut self, s: String) {
        self.parts.push(s);
    }

    /// The last output goes on unlabelled, into whatever follows in the chain.
    fn finish(mut self) -> String {
        if let Some(last) = self.parts.last_mut() {
            if let Some(i) = last.rfind('[') {
                last.truncate(i);
            }
        }
        self.parts.join(";")
    }

    /// An alpha mask: a rounded rectangle the size of the picture, soft at the edge.
    fn mask(r: u32) -> String {
        format!("format=gray,geq=lum='255*clip({r}+0.5-hypot(max(abs(X+0.5-W/2)-(W/2-{r}),0),max(abs(Y+0.5-H/2)-(H/2-{r}),0)),0,1)'")
    }

    /// The part with its corners, border and opacity. Returns its label and how far the border
    /// reaches out of the part on every side.
    fn card(&mut self, i: usize, src: String, tw: u32, th: u32, p: &Piece, k: f64) -> (String, u32) {
        let s = &p.style;
        if p.has_mask() {
            return self.masked_card(i, src, tw, th, p, k);
        }
        let r = (s.radius * k).round().max(0.0) as u32;
        let r = r.min(tw.min(th) / 2);
        let b = if s.border > 0.0 { even(s.border * k, 2) } else { 0 };
        let label = format!("c{i}");
        let opacity = if s.opacity < 0.999 { format!(",format=yuva420p,lutyuv=a=val*{:.3}", s.opacity.clamp(0.0, 1.0)) } else { String::new() };
        if s.plain() {
            self.add(format!("{src}{opacity}[{label}]"));
            return (label, 0);
        }
        if b == 0 {
            if r == 0 {
                self.add(format!("{src}{opacity}[{label}]"));
            } else {
                self.add(format!("{src},{PIN},split[c{i}a][c{i}m]"));
                self.add(format!("[c{i}m]{}[c{i}k]", Self::mask(r)));
                self.add(format!("[c{i}a][c{i}k]alphamerge{opacity}[{label}]"));
            }
            return (label, 0);
        }
        // A plate of the border colour, a border wider and taller, with the part on it.
        let inner = r.saturating_sub(b);
        let (pw, ph) = (tw + 2 * b, th + 2 * b);
        self.add(format!("{src},{PIN},split[c{i}a][c{i}p]"));
        let content = if inner > 0 {
            self.add(format!("[c{i}a]split[c{i}b][c{i}m]"));
            self.add(format!("[c{i}m]{}[c{i}k]", Self::mask(inner)));
            self.add(format!("[c{i}b][c{i}k]alphamerge[c{i}c]"));
            format!("c{i}c")
        } else {
            format!("c{i}a")
        };
        let plate = format!("[c{i}p]crop=2:2:0:0,scale={pw}:{ph},setsar=1,drawbox=c=0x{:06x}:t=fill", s.border_color & 0xffffff);
        if r > 0 {
            self.add(format!("{plate},split[c{i}q][c{i}n]"));
            self.add(format!("[c{i}n]{}[c{i}j]", Self::mask(r)));
            self.add(format!("[c{i}q][c{i}j]alphamerge[c{i}r]"));
        } else {
            self.add(format!("{plate}[c{i}r]"));
        }
        self.add(format!("[c{i}r][{content}]overlay=x={b}:y={b}:format=auto{opacity}[{label}]"));
        (label, b)
    }

    /// A part cut to its traced outline. The outline is drawn once a second at twice the size (for
    /// smooth edges), not for every frame; `shortest` ends it with the video. A border follows the
    /// outline, grown by the border's width.
    fn masked_card(&mut self, i: usize, src: String, tw: u32, th: u32, p: &Piece, k: f64) -> (String, u32) {
        let s = &p.style;
        let b = if s.border > 0.0 { even(s.border * k, 2) } else { 0 };
        let label = format!("c{i}");
        let opacity = if s.opacity < 0.999 { format!(",lutyuv=a=val*{:.3}", s.opacity.clamp(0.0, 1.0)) } else { String::new() };
        let mask = |w: u32, h: u32, pad: u32| {
            let expr = outline_expr(&p.mask, 2.0 * (w - 2 * pad) as f64, 2.0 * (h - 2 * pad) as f64, 2.0 * pad as f64, 2.0 * pad as f64);
            format!("color=c=black:s={}x{}:r=1,format=gray,geq=lum='{expr}',scale={w}:{h}:flags=area", 2 * w, 2 * h)
        };
        if b == 0 {
            self.add(format!("{}[c{i}k]", mask(tw, th, 0)));
            self.add(format!("{src},{PIN}[c{i}a]"));
            self.add(format!("[c{i}a][c{i}k]alphamerge=shortest=1{opacity}[{label}]"));
            return (label, 0);
        }
        let (pw, ph) = (tw + 2 * b, th + 2 * b);
        self.add(format!("{}[c{i}k]", mask(tw, th, 0)));
        self.add(format!("{}{}[c{i}j]", mask(pw, ph, b), ",dilation".repeat(b as usize)));
        self.add(format!("{src},{PIN},split[c{i}a][c{i}p]"));
        self.add(format!("[c{i}a][c{i}k]alphamerge=shortest=1[c{i}c]"));
        self.add(format!("[c{i}p]crop=2:2:0:0,scale={pw}:{ph},setsar=1,drawbox=c=0x{:06x}:t=fill[c{i}q]", s.border_color & 0xffffff));
        self.add(format!("[c{i}q][c{i}j]alphamerge=shortest=1[c{i}r]"));
        self.add(format!("[c{i}r][c{i}c]overlay=x={b}:y={b}:format=auto{opacity}[{label}]"));
        (label, b)
    }

    /// The card turned and slanted around its middle, on a transparent picture big enough for it.
    /// Returns its label and size.
    fn tilt(&mut self, i: usize, card: &str, w: u32, h: u32, rot: f64, skew: f64) -> (String, u32, u32) {
        let k = skew.to_radians().tan();
        let (sn, cs) = rot.to_radians().sin_cos();
        // Room for the slant, then for the turn.
        let pw = even(w as f64 + k.abs() * h as f64 + 4.0, 4);
        let px = even((pw - w) as f64 / 2.0, 0);
        let qw = even(pw as f64 * cs.abs() + h as f64 * sn.abs() + 4.0, 4);
        let qh = even(pw as f64 * sn.abs() + h as f64 * cs.abs() + 4.0, 4);
        let shear = if k.abs() > 1e-4 { format!(",shear=shx={:.5}:c=none", -k) } else { String::new() };
        let label = format!("t{i}");
        self.add(format!(
            "[{card}]format=yuva420p,pad={pw}:{h}:{px}:0:color=black@0{shear},rotate=a={:.6}:ow={qw}:oh={qh}:c=none[{label}]",
            rot.to_radians()
        ));
        (label, qw, qh)
    }

    /// A soft dark copy of the card's outline, `spread` bigger on every side. Returns its label
    /// and the label the card itself goes on with.
    fn shadow(&mut self, i: usize, card: &str, w: u32, h: u32, spread: u32) -> (String, String) {
        let (pw, ph) = (w + 2 * spread, h + 2 * spread);
        let sigma = (spread as f64 / 2.5).max(0.5);
        let kept = format!("{card}x");
        self.add(format!("[{card}]split[{kept}][h{i}a]"));
        self.add(format!("[h{i}a]format=yuva420p,split[h{i}p][h{i}m]"));
        self.add(format!("[h{i}m]alphaextract,pad={pw}:{ph}:{spread}:{spread}:color=black,gblur=sigma={sigma:.1},lut=c0=val*0.6[h{i}k]"));
        self.add(format!("[h{i}p]format=yuv420p,pad={pw}:{ph}:{spread}:{spread},drawbox=c=black:t=fill[h{i}b]"));
        self.add(format!("[h{i}b][h{i}k]alphamerge[h{i}]"));
        (format!("h{i}"), kept)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// One frame of `graph` applied to a 1920x1080 picture: red on the left half, green on the
    /// right. Returns the RGB pixels and the size.
    fn render(l: &Layout) -> (Vec<u8>, u32, u32) {
        let (g, w, h) = l.graph(1920, 1080);
        let ffmpeg = crate::backend::util::sidecar("ffmpeg").unwrap();
        let out = std::process::Command::new(ffmpeg)
            .args(["-v", "error", "-f", "lavfi", "-i", "color=red:s=960x1080:d=0.1,format=yuv420p[a];color=lime:s=960x1080:d=0.1,format=yuv420p[b];[a][b]hstack"])
            .args(["-vf", &format!("{g},format=rgb24"), "-frames:v", "1", "-f", "rawvideo", "-"])
            .output()
            .unwrap();
        assert!(out.status.success(), "{g}\n{}", String::from_utf8_lossy(&out.stderr));
        assert_eq!(out.stdout.len(), (w * h * 3) as usize, "{g}");
        (out.stdout, w, h)
    }

    fn px(img: &(Vec<u8>, u32, u32), x: f64, y: f64) -> [u8; 3] {
        let (x, y) = ((x * img.1 as f64) as usize, (y * img.2 as f64) as usize);
        let i = (y * img.1 as usize + x) * 3;
        [img.0[i], img.0[i + 1], img.0[i + 2]]
    }

    fn is(c: [u8; 3], want: [u8; 3]) -> bool {
        c.iter().zip(want).all(|(a, b)| (*a as i32 - b as i32).abs() < 40)
    }

    const RED: [u8; 3] = [255, 0, 0];
    const GREEN: [u8; 3] = [0, 255, 0];
    const BLUE: [u8; 3] = [0, 0, 255];
    const WHITE: [u8; 3] = [255, 255, 255];

    #[test]
    fn filling_is_a_plain_crop() {
        let l = Layout::new("916", 16.0 / 9.0);
        assert!(l.main_fills());
        assert_eq!(l.graph(1920, 1080), ("crop=608:1080:656:0,scale=606:1080,setsar=1".into(), 606, 1080));
    }

    #[test]
    fn fit_on_a_colour() {
        let mut l = Layout::new("916", 16.0 / 9.0);
        l.fit_main();
        (l.back, l.back_color) = (Back::Color, 0x0000ff);
        let img = render(&l);
        assert_eq!((img.1, img.2), (606, 1080));
        assert!(is(px(&img, 0.5, 0.05), BLUE), "above the gameplay");
        assert!(is(px(&img, 0.25, 0.5), RED));
        assert!(is(px(&img, 0.75, 0.5), GREEN));
        assert!(is(px(&img, 0.5, 0.95), BLUE), "below it");
    }

    #[test]
    fn fit_on_blur() {
        let mut l = Layout::new("11", 16.0 / 9.0);
        l.fit_main();
        l.dim = 0.0;
        let img = render(&l);
        assert_eq!((img.1, img.2), (1080, 1080));
        // The blurred copy is zoomed in: still red at the far left, above the gameplay.
        assert!(is(px(&img, 0.05, 0.05), RED), "{:?}", px(&img, 0.05, 0.05));
    }

    #[test]
    fn pieces_with_every_style() {
        let mut l = Layout::new("916", 16.0 / 9.0);
        // A green piece from the right half, top left of the clip.
        let piece = |style| Piece { name: "Kill feed".into(), from: Rect::new(0.75, 0.1, 0.2, 0.1), to: Rect::new(0.05, 0.05, 0.5, 0.0), style, ..Piece::default() };
        l.pieces.push(piece(Style::default()));
        l.pieces.push(Piece { to: Rect::new(0.4, 0.3, 0.5, 0.0), ..piece(Style { radius: 40.0, border: 12.0, border_color: 0xffffff, shadow: 30.0, opacity: 1.0 }) });
        l.pieces.push(Piece { to: Rect::new(0.4, 0.6, 0.5, 0.0), ..piece(Style { radius: 30.0, opacity: 0.5, ..Style::default() }) });
        l.pieces.push(Piece { to: Rect::new(0.05, 0.8, 0.5, 0.0), ..piece(Style { border: 8.0, border_color: 0x0000ff, ..Style::default() }) });
        l.pieces.push(Piece { to: Rect::new(0.5, 0.85, 0.4, 0.0), ..piece(Style { shadow: 20.0, ..Style::default() }) });
        let img = render(&l);
        // The gameplay is the middle of the picture: red on the left of the clip, green on the right.
        assert!(is(px(&img, 0.02, 0.5), RED));
        let first = l.placed(&l.pieces[0]);
        assert!(is(px(&img, first.x + first.w / 2.0, first.y + first.h / 2.0), GREEN));
        // Rounded with a white border: the very corner is the background, the edge is white.
        let second = l.placed(&l.pieces[1]);
        // The border is outside the piece, 6 px here.
        assert!(is(px(&img, second.x + second.w / 2.0, second.y - 0.003), WHITE), "{:?}", px(&img, second.x + second.w / 2.0, second.y - 0.003));
        assert!(is(px(&img, second.x + second.w / 2.0, second.y + second.h / 2.0), GREEN));
        assert!(!is(px(&img, second.x - 0.008, second.y - 0.004), WHITE), "rounded off");
        // Half see-through green on the gameplay's green or red.
        let third = l.placed(&l.pieces[2]);
        let c = px(&img, third.x + third.w * 0.1, third.y + third.h / 2.0);
        assert!(c[0] > 60 && c[1] > 60, "a mix: {c:?}");
    }

    /// One frame of `l` made from the picture `src` (a lavfi graph, 1920x1080).
    fn render_from(l: &Layout, src: &str) -> (Vec<u8>, u32, u32) {
        let (g, w, h) = l.graph(1920, 1080);
        let ffmpeg = crate::backend::util::sidecar("ffmpeg").unwrap();
        let out = std::process::Command::new(ffmpeg)
            .args(["-v", "error", "-f", "lavfi", "-i", src])
            .args(["-vf", &format!("{g},format=rgb24"), "-frames:v", "1", "-f", "rawvideo", "-"])
            .output()
            .unwrap();
        assert!(out.status.success(), "{g}\n{}", String::from_utf8_lossy(&out.stderr));
        (out.stdout, w, h)
    }

    /// A white bar 400x100, turned and slanted like `p` says, in the middle of a black picture.
    fn slanted_bar(rot: f64, skew: f64) -> String {
        let t = Tilt::new(rot, skew);
        let det = t.a * t.d - t.b * t.c;
        let u = format!("(({:.6})*(X-960)-({:.6})*(Y-540))", t.d / det, t.b / det);
        let v = format!("((-({:.6}))*(X-960)+({:.6})*(Y-540))", t.c / det, t.a / det);
        format!("color=black:s=1920x1080:d=0.1,format=gray,geq=lum='255*lt(abs({u}),200)*lt(abs({v}),50)',format=yuv420p")
    }

    fn bar_piece(rot: f64, skew: f64) -> Piece {
        Piece { from: Rect::new(760.0 / 1920.0, 490.0 / 1080.0, 400.0 / 1920.0, 100.0 / 1080.0), to: Rect::new(0.1, 0.4, 0.8, 0.0), rot, skew, ..Piece::default() }
    }

    fn on_blue(p: Piece) -> Layout {
        let mut l = Layout::new("916", 16.0 / 9.0);
        l.fit_main();
        (l.back, l.back_color) = (Back::Color, 0x0000ff);
        // The main part is all black here: shrink it out of the way.
        l.main.to = Rect::new(0.0, 0.0, 0.05, 0.0);
        l.pieces.push(p);
        l
    }

    #[test]
    fn slanted_parts_come_out_straight() {
        for (rot, skew) in [(20.0, 0.0), (-35.0, 0.0), (0.0, 25.0), (15.0, -20.0)] {
            let l = on_blue(bar_piece(rot, skew));
            let img = render_from(&l, &slanted_bar(rot, skew));
            let t = l.placed(&l.pieces[0]);
            // All of the part is the bar, to its corners.
            for (u, v) in [(0.5, 0.5), (0.08, 0.15), (0.92, 0.15), (0.08, 0.85), (0.92, 0.85)] {
                let c = px(&img, t.x + u * t.w, t.y + v * t.h);
                assert!(c[0] > 200 && c[2] > 200, "{rot}°/{skew}°: at {u},{v}: {c:?}");
            }
        }
    }

    #[test]
    fn traced_outline_cuts() {
        let mut p = bar_piece(0.0, 0.0);
        // The left half, as a triangle: top left, bottom left, bottom middle.
        p.mask = vec![[0.0, 0.0], [0.5, 1.0], [0.0, 1.0]];
        let l = on_blue(p);
        let img = render_from(&l, &slanted_bar(0.0, 0.0));
        let t = l.placed(&l.pieces[0]);
        assert!(is(px(&img, t.x + 0.1 * t.w, t.y + 0.8 * t.h), WHITE), "inside");
        assert!(is(px(&img, t.x + 0.8 * t.w, t.y + 0.5 * t.h), BLUE), "outside");
        assert!(is(px(&img, t.x + 0.3 * t.w, t.y + 0.2 * t.h), BLUE), "above the slope");
        // With a border, which follows the outline.
        let mut p = bar_piece(0.0, 0.0);
        p.mask = vec![[0.0, 0.0], [0.5, 1.0], [0.0, 1.0]];
        p.style = Style { border: 20.0, border_color: 0xff0000, ..Style::default() };
        let l = on_blue(p);
        let img = render_from(&l, &slanted_bar(0.0, 0.0));
        let t = l.placed(&l.pieces[0]);
        assert!(is(px(&img, t.x + 0.1 * t.w, t.y + 0.8 * t.h), WHITE));
        let edge = px(&img, t.x + 0.26 * t.w + 0.006, t.y + 0.5 * t.h);
        assert!(is(edge, RED), "border along the slope: {edge:?}");
    }

    #[test]
    fn tilted_on_the_clip() {
        let mut p = bar_piece(0.0, 0.0);
        p.to = Rect::new(0.3, 0.4, 0.4, 0.0);
        p.out_rot = 90.0;
        let l = on_blue(p);
        let img = render_from(&l, &slanted_bar(0.0, 0.0));
        let t = l.placed(&l.pieces[0]);
        let (cx, cy) = (t.x + t.w / 2.0, t.y + t.h / 2.0);
        // Standing up now: white above and below the middle, blue to its sides.
        let reach = t.w / 2.0 * 0.8 * 9.0 / 16.0;
        assert!(is(px(&img, cx, cy - reach), WHITE), "{:?}", px(&img, cx, cy - reach));
        assert!(is(px(&img, cx, cy + reach), WHITE));
        assert!(is(px(&img, cx - t.w * 0.4, cy), BLUE));
        assert!(is(px(&img, cx + t.w * 0.4, cy), BLUE));
    }

    #[test]
    fn height_follows_width() {
        let l = Layout::new("916", 16.0 / 9.0);
        // 0.2 x 0.1 of a 16:9 picture is 384x108: 3.56 wide for 1. Half a 608-wide clip is 304 wide.
        let p = Piece { from: Rect::new(0.0, 0.0, 0.2, 0.1), to: Rect::new(0.0, 0.0, 0.5, 0.0), ..Piece::default() };
        let t = l.placed(&p);
        assert!((t.h * 1080.0 - 304.0 / (384.0 / 108.0)).abs() < 0.5, "{}", t.h * 1080.0);
    }
}

/// A still of `path` at `t` seconds, at most 1080 lines, as a JPEG at `out`.
pub async fn still(path: &str, t: f64, out: &std::path::Path) -> anyhow::Result<()> {
    let status = super::util::sidecar_cmd("ffmpeg")?
        .args(["-v", "error", "-y", "-ss", &format!("{:.3}", t.max(0.0)), "-i", path, "-frames:v", "1"])
        .args(["-vf", "scale=-2:'min(ih,1080)',format=yuvj420p", "-q:v", "2"])
        .arg(out)
        .status()
        .await?;
    anyhow::ensure!(status.success() && out.exists(), "couldn't take a still");
    Ok(())
}
