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
    /// 0xRRGGBB
    pub shadow_color: u32,
    /// 0..1
    pub opacity: f64,
}

impl Default for Style {
    fn default() -> Self {
        Style { radius: 0.0, border: 0.0, border_color: 0xffffff, shadow: 0.0, shadow_color: 0x000000, opacity: 1.0 }
    }
}

impl Style {
    fn plain(&self) -> bool {
        *self == Style { border_color: self.border_color, shadow_color: self.shadow_color, ..Style::default() }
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
    /// A line of text instead of a part of the recording. `from` doesn't count then.
    pub text: Option<String>,
    /// 0xRRGGBB
    pub text_color: u32,
    /// Pixels of a clip 1080 wide.
    pub text_size: f64,
    /// One of `FONTS`, by name.
    pub font: String,
    pub bold: bool,
    pub italic: bool,
    /// A box behind the text, of this colour (0xRRGGBB).
    pub text_box: Option<u32>,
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
            text: None,
            text_color: 0xffffff,
            text_size: 64.0,
            font: FONTS[0].name.into(),
            bold: false,
            italic: false,
            text_box: None,
        }
    }
}

/// A font text can be written in: its files in Windows' font folder (regular, bold, italic, bold
/// italic; empty where it has none), and how wide a character of it is on average, for its size.
pub struct Font {
    pub name: &'static str,
    pub files: [&'static str; 4],
    pub char_w: f64,
    /// The family and weight it has among the system's fonts, for drawing it in the editor.
    pub family: &'static str,
    pub weight: f32,
}

/// The first is Clipdat's own, which is always there.
pub const FONTS: [Font; 13] = [
    Font { name: "Inter", files: ["", "", "", ""], char_w: 0.52, family: "Inter", weight: 400.0 },
    Font { name: "Arial", files: ["arial.ttf", "arialbd.ttf", "ariali.ttf", "arialbi.ttf"], char_w: 0.5, family: "Arial", weight: 400.0 },
    Font { name: "Segoe UI", files: ["segoeui.ttf", "segoeuib.ttf", "segoeuii.ttf", "segoeuiz.ttf"], char_w: 0.5, family: "Segoe UI", weight: 400.0 },
    Font { name: "Segoe UI Black", files: ["seguibl.ttf", "", "seguibli.ttf", ""], char_w: 0.58, family: "Segoe UI", weight: 900.0 },
    Font { name: "Impact", files: ["impact.ttf", "", "", ""], char_w: 0.47, family: "Impact", weight: 400.0 },
    Font { name: "Bahnschrift", files: ["bahnschrift.ttf", "", "", ""], char_w: 0.48, family: "Bahnschrift", weight: 400.0 },
    Font { name: "Calibri", files: ["calibri.ttf", "calibrib.ttf", "calibrii.ttf", "calibriz.ttf"], char_w: 0.45, family: "Calibri", weight: 400.0 },
    Font { name: "Verdana", files: ["verdana.ttf", "verdanab.ttf", "verdanai.ttf", "verdanaz.ttf"], char_w: 0.58, family: "Verdana", weight: 400.0 },
    Font { name: "Trebuchet MS", files: ["trebuc.ttf", "trebucbd.ttf", "trebucit.ttf", "trebucbi.ttf"], char_w: 0.5, family: "Trebuchet MS", weight: 400.0 },
    Font { name: "Georgia", files: ["georgia.ttf", "georgiab.ttf", "georgiai.ttf", "georgiaz.ttf"], char_w: 0.53, family: "Georgia", weight: 400.0 },
    Font { name: "Times New Roman", files: ["times.ttf", "timesbd.ttf", "timesi.ttf", "timesbi.ttf"], char_w: 0.45, family: "Times New Roman", weight: 400.0 },
    Font { name: "Comic Sans MS", files: ["comic.ttf", "comicbd.ttf", "comici.ttf", "comicz.ttf"], char_w: 0.52, family: "Comic Sans MS", weight: 400.0 },
    Font { name: "Consolas", files: ["consola.ttf", "consolab.ttf", "consolai.ttf", "consolaz.ttf"], char_w: 0.55, family: "Consolas", weight: 400.0 },
];

/// Where Windows keeps its fonts.
fn font_dir() -> std::path::PathBuf {
    std::env::var_os("WINDIR").map_or_else(|| "C:\\Windows".into(), std::path::PathBuf::from).join("Fonts")
}

impl Font {
    pub fn get(name: &str) -> &'static Font {
        FONTS.iter().find(|f| f.name == name).unwrap_or(&FONTS[0])
    }

    /// The file of this style, if it has one and it's there.
    fn file(&self, bold: bool, italic: bool) -> Option<std::path::PathBuf> {
        // The layout editor asks for every font with every redraw: looked up once, not on the disk.
        static THERE: std::sync::LazyLock<std::collections::HashSet<&str>> = std::sync::LazyLock::new(|| {
            let dir = font_dir();
            FONTS.iter().flat_map(|f| f.files).filter(|f| !f.is_empty() && dir.join(f).exists()).collect()
        });
        let f = self.files[bold as usize + 2 * italic as usize];
        THERE.contains(f).then(|| font_dir().join(f))
    }

    /// Whether it can be written in bold, and in italics.
    pub fn has(&self, bold: bool, italic: bool) -> bool {
        self.file(bold, italic).is_some()
    }

    /// Whether it's on this computer at all.
    pub fn installed(&self) -> bool {
        self.files[0].is_empty() || self.has(false, false)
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
        !self.is_text() && self.mask.len() >= 3
    }

    pub fn is_text(&self) -> bool {
        self.text.is_some()
    }

    /// A new line of text, with its top left at (x, y) on the clip.
    pub fn new_text(text: &str, x: f64, y: f64) -> Piece {
        let mut p = Piece { name: "Text".into(), text: Some(text.into()), to: Rect::new(x, y, 0.0, 0.0), ..Piece::default() };
        p.style.shadow = 8.0;
        p.style.border = 4.0;
        p.style.border_color = 0x000000;
        p.to.w = p.text_width();
        p
    }

    /// How wide a character is on average, for its size.
    fn char_w(&self) -> f64 {
        Font::get(&self.font).char_w * if self.bold { 1.07 } else { 1.0 }
    }

    /// Its width on the clip, in fractions of a clip 1080 wide, as `char_w` guesses it.
    pub fn text_width(&self) -> f64 {
        let n = self.text.as_deref().map_or(0, |t| t.chars().count()).max(1) as f64;
        (n * self.char_w() * self.text_size / 1080.0).max(0.01)
    }

    /// The text size that makes it `w` wide.
    pub fn text_size_for(&self, w: f64) -> f64 {
        let n = self.text.as_deref().map_or(0, |t| t.chars().count()).max(1) as f64;
        (w * 1080.0 / (n * self.char_w())).clamp(6.0, 600.0)
    }

    /// Bold and italic as they can be written in its font.
    pub fn text_style(&self) -> (bool, bool) {
        let f = Font::get(&self.font);
        let bold = self.bold && f.has(true, false);
        let italic = self.italic && f.has(false, true);
        (bold && (!italic || f.has(true, true)), italic)
    }

    pub fn tilted(&self) -> bool {
        !self.is_text() && !Tilt::is_none(self.rot, self.skew)
    }

    pub fn out_tilted(&self) -> bool {
        !self.is_text() && !Tilt::is_none(self.out_rot, self.out_skew)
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
    /// "916", "11" or "src" (the recording's own shape), as `export::crop_rect` names them.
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

/// Width by height of a clip of this shape, from a recording `src_aspect` wide for 1 high.
pub fn shape_aspect(shape: &str, src_aspect: f64) -> f64 {
    match shape {
        "11" => 1.0,
        "src" if src_aspect > 0.0 => src_aspect,
        "src" => 16.0 / 9.0,
        _ => 9.0 / 16.0,
    }
}

/// How a shape is called.
pub fn shape_label(shape: &str) -> &'static str {
    match shape {
        "11" => "1:1",
        "src" => "Original",
        _ => "9:16",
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
        shape_aspect(&self.shape, self.src_aspect)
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
        if p.is_text() {
            // One line, as tall as its size and a little more, in fractions of the clip's height.
            let h = p.text_size * 1.25 / (1080.0 / self.canvas_aspect());
            return Rect { w: p.text_width(), h, ..p.to };
        }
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

    /// Another shape for the clip. Pieces that are still where the ready-made layout of `game` put
    /// them move to where it has them in the new shape, and none falls off the clip.
    pub fn reshape(&mut self, shape: &str, game: &str) {
        let fills = self.main_fills();
        let old = preset(game, &self.shape, self.src_aspect);
        let new = preset(game, shape, self.src_aspect);
        self.shape = shape.into();
        if fills { self.fill_main() } else { self.fit_main() }
        let near = |a: Rect, b: Rect| (a.x - b.x).abs() < 0.002 && (a.y - b.y).abs() < 0.002 && (a.w - b.w).abs() < 0.002;
        if let (Some(old), Some(new)) = (old, new) {
            for p in &mut self.pieces {
                if let Some((_, n)) = old.pieces.iter().zip(&new.pieces).find(|(o, _)| o.name == p.name && near(o.to, p.to)) {
                    p.to = n.to;
                }
            }
        }
        self.settle();
        self.lift_pieces();
    }

    /// Moves pieces up that hang over the bottom edge. Their heights have to be settled.
    fn lift_pieces(&mut self) {
        for p in self.pieces.iter_mut().filter(|p| p.to.y + p.to.h > 1.0) {
            p.to.y = (1.0 - p.to.h).max(0.0);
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
        let n = layers.iter().filter(|p| !p.is_text()).count() + 1;
        g.add(if n > 1 { format!("split={n}{}", (0..n).map(|i| format!("[s{i}]")).collect::<String>()) } else { "null[s0]".into() });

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
        let mut src_at = 0;
        for (i, p) in layers.iter().enumerate() {
            let t = self.placed(p);
            if p.is_text() {
                let next = format!("l{i}");
                g.add(format!("[{base}]{}[{next}]", drawtext(p, t, cw, ch, k)));
                base = next;
                continue;
            }
            src_at += 1;
            let (tw, th) = (even(t.w * cw as f64, 2), even(t.h * ch as f64, 2));
            // Its middle on the clip: turning and slanting go around that.
            let (mx, my) = ((t.x + t.w / 2.0) * cw as f64, (t.y + t.h / 2.0) * ch as f64);
            let cut = if p.tilted() { straighten(p, sw, sh) } else { crop(p.from) };
            let src = format!("[s{src_at}]{cut},scale={tw}:{th},setsar=1");
            let (mut card, out) = g.card(i, src, tw, th, p, k);
            let (mut w, mut h) = (tw + 2 * out, th + 2 * out);
            if p.out_tilted() {
                (card, w, h) = g.tilt(i, &card, w, h, p.out_rot, p.out_skew);
            }
            let (x, y) = ((mx - w as f64 / 2.0).round() as i64, (my - h as f64 / 2.0).round() as i64);
            if p.style.shadow > 0.0 {
                let spread = even(p.style.shadow * k, 2);
                let (shadow, kept) = g.shadow(i, &card, w, h, spread, p.style.shadow_color);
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

/// Games with a ready-made layout: where their HUD usually is on a 16:9 recording, and where it goes
/// on the clip. A starting point: HUD scale and settings move things, so the boxes may need a nudge.
pub const PRESET_GAMES: [&str; 8] = ["Valorant", "Counter-Strike 2", "Fortnite", "Apex Legends", "Overwatch 2", "Call of Duty", "League of Legends", "Rocket League"];

/// A layout for `game` (one of `PRESET_GAMES`) in `shape`, for recordings `src_aspect` wide.
pub fn preset(game: &str, shape: &str, src_aspect: f64) -> Option<Layout> {
    // (name, where in the recording: x, y, w, h; where on the clip: x, y, w)
    type P = (&'static str, [f64; 4], [f64; 3]);
    let parts: &[P] = match game {
        "Valorant" => &[
            ("Scoreboard", [0.33, 0.0, 0.34, 0.09], [0.15, 0.02, 0.7]),
            ("Kill feed", [0.74, 0.08, 0.25, 0.19], [0.36, 0.12, 0.6]),
            ("Minimap", [0.01, 0.02, 0.2, 0.36], [0.04, 0.12, 0.3]),
            ("Health", [0.3, 0.9, 0.12, 0.07], [0.04, 0.7, 0.42]),
            ("Ammo", [0.58, 0.9, 0.12, 0.07], [0.54, 0.7, 0.42]),
        ],
        "Counter-Strike 2" => &[
            ("Scoreboard", [0.38, 0.0, 0.24, 0.07], [0.2, 0.02, 0.6]),
            ("Kill feed", [0.72, 0.07, 0.275, 0.18], [0.34, 0.11, 0.62]),
            ("Minimap", [0.0, 0.0, 0.18, 0.32], [0.04, 0.11, 0.28]),
            ("Health", [0.0, 0.93, 0.18, 0.07], [0.04, 0.72, 0.44]),
            ("Ammo", [0.84, 0.93, 0.16, 0.07], [0.56, 0.72, 0.4]),
        ],
        "Fortnite" => &[
            ("Minimap", [0.85, 0.02, 0.14, 0.25], [0.64, 0.03, 0.32]),
            ("Kill feed", [0.0, 0.62, 0.25, 0.16], [0.04, 0.04, 0.56]),
            ("Health", [0.02, 0.88, 0.23, 0.1], [0.04, 0.7, 0.5]),
            ("Ammo", [0.68, 0.85, 0.31, 0.13], [0.5, 0.71, 0.46]),
        ],
        "Apex Legends" => &[
            ("Kill feed", [0.72, 0.12, 0.27, 0.16], [0.36, 0.04, 0.6]),
            ("Minimap", [0.015, 0.03, 0.145, 0.26], [0.04, 0.04, 0.28]),
            ("Health", [0.02, 0.86, 0.25, 0.11], [0.04, 0.7, 0.5]),
            ("Ammo", [0.75, 0.86, 0.23, 0.11], [0.52, 0.7, 0.44]),
        ],
        "Overwatch 2" => &[
            ("Scoreboard", [0.38, 0.0, 0.24, 0.12], [0.2, 0.02, 0.6]),
            ("Kill feed", [0.72, 0.04, 0.27, 0.2], [0.34, 0.14, 0.62]),
            ("Health", [0.03, 0.82, 0.23, 0.14], [0.04, 0.68, 0.46]),
            ("Ammo", [0.7, 0.82, 0.28, 0.15], [0.52, 0.68, 0.44]),
        ],
        "Call of Duty" => &[
            ("Minimap", [0.015, 0.03, 0.185, 0.33], [0.04, 0.04, 0.32]),
            ("Kill feed", [0.01, 0.6, 0.29, 0.15], [0.4, 0.05, 0.56]),
            ("Ammo", [0.78, 0.86, 0.21, 0.11], [0.52, 0.71, 0.44]),
        ],
        "League of Legends" => &[
            ("Scoreboard", [0.8, 0.0, 0.2, 0.04], [0.2, 0.02, 0.6]),
            ("Kill feed", [0.8, 0.3, 0.19, 0.2], [0.5, 0.08, 0.46]),
            ("Minimap", [0.84, 0.72, 0.155, 0.275], [0.04, 0.08, 0.4]),
            ("Health", [0.3, 0.86, 0.4, 0.14], [0.1, 0.68, 0.8]),
        ],
        "Rocket League" => &[
            ("Scoreboard", [0.4, 0.0, 0.2, 0.1], [0.2, 0.03, 0.6]),
            ("Ammo", [0.84, 0.72, 0.15, 0.26], [0.66, 0.66, 0.3]),
        ],
        _ => return None,
    };
    let mut l = Layout::new(if matches!(shape, "11" | "src") { shape } else { "916" }, src_aspect);
    l.name = game.to_string();
    let wide = l.canvas_aspect() > 1.0;
    for (name, f, t) in parts {
        let mut to = Rect::new(t[0], t[1], t[2], 0.0);
        if wide {
            // On a landscape clip the parts are where they were, just a little bigger.
            to = Rect::new(f[0], f[1], (f[2] * 1.25).min(1.0 - f[0]), 0.0);
        }
        l.pieces.push(Piece { name: (*name).into(), from: Rect::new(f[0], f[1], f[2], f[3]), to, ..Piece::default() });
    }
    l.settle();
    l.lift_pieces();
    Some(l)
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

/// A drawtext filter that writes text piece `p`, placed at `t` on a clip `cw` by `ch`. The text and
/// the font are read from files, so nothing in them needs escaping.
fn drawtext(p: &Piece, t: Rect, cw: u32, ch: u32, k: f64) -> String {
    let (bundled, text) = text_files(p.text.as_deref().unwrap_or_default());
    let (bold, italic) = p.text_style();
    let font = Font::get(&p.font).file(bold, italic).unwrap_or(bundled);
    let size = (p.text_size * k).round().max(4.0);
    let s = &p.style;
    let alpha = s.opacity.clamp(0.0, 1.0);
    let cx = (t.x + t.w / 2.0) * cw as f64;
    let y = (t.y * ch as f64 + size * 0.125).round();
    let mut f = format!(
        "drawtext=fontfile='{}':textfile='{}':expansion=none:fontsize={size}:fontcolor=0x{:06x}@{alpha:.3}:x={cx:.1}-text_w/2:y={y}",
        escape_path(&font),
        escape_path(&text),
        p.text_color & 0xffffff
    );
    if s.border > 0.0 {
        f.push_str(&format!(":borderw={}:bordercolor=0x{:06x}@{alpha:.3}", (s.border * k).round().max(1.0), s.border_color & 0xffffff));
    }
    if s.shadow > 0.0 {
        let d = (s.shadow * k / 3.0).round().max(1.0);
        f.push_str(&format!(":shadowx={}:shadowy={d}:shadowcolor=0x{:06x}@{:.3}", (d / 2.0).round(), s.shadow_color & 0xffffff, 0.7 * alpha));
    }
    if let Some(c) = p.text_box {
        f.push_str(&format!(":box=1:boxcolor=0x{:06x}@{:.3}:boxborderw={}", c & 0xffffff, alpha, (size * TEXT_BOX_PAD).round().max(1.0)));
    }
    f
}

/// Room around text in its box, for its size.
pub const TEXT_BOX_PAD: f64 = 0.25;

/// A path as a filter option wants it on Windows: forward slashes, the drive's colon escaped.
fn escape_path(p: &std::path::Path) -> String {
    p.to_string_lossy().replace('\\', "/").replace('\'', "").replace(':', "\\:")
}

/// The font drawtext uses, written to the cache folder once.
fn font_file() -> std::path::PathBuf {
    static FONT: std::sync::OnceLock<std::path::PathBuf> = std::sync::OnceLock::new();
    FONT.get_or_init(|| {
        let dir = super::settings::cache_dir().join("text");
        let _ = std::fs::create_dir_all(&dir);
        let font = dir.join("Inter-Regular.ttf");
        if !font.exists() {
            let _ = std::fs::write(&font, include_bytes!("../../assets/fonts/Inter-Regular.ttf"));
        }
        font
    })
    .clone()
}

/// Puts the font in place away from the interface, so a layout with text never waits for it.
pub fn prepare() {
    std::thread::spawn(font_file);
}

/// The font file, and a file holding `text`, for drawtext. Each text is written once per run: the
/// graph is made again whenever the layout changes, while the clip plays.
fn text_files(text: &str) -> (std::path::PathBuf, std::path::PathBuf) {
    use std::hash::{Hash, Hasher};
    static WRITTEN: std::sync::LazyLock<std::sync::Mutex<std::collections::HashSet<u64>>> = std::sync::LazyLock::new(Default::default);
    let font = font_file();
    let mut h = std::collections::hash_map::DefaultHasher::new();
    text.hash(&mut h);
    let hash = h.finish();
    let file = font.with_file_name(format!("{hash:016x}.txt"));
    if WRITTEN.lock().unwrap().insert(hash) && !file.exists() {
        let _ = std::fs::write(&file, text);
    }
    (font, file)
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

    /// An alpha mask: a rounded rectangle of `w` by `h`, soft at the edge. It's a single picture:
    /// working it out for every frame cost more than everything else together, and the filters that
    /// take it keep the last picture they got.
    fn mask(r: u32, w: u32, h: u32) -> String {
        format!("color=c=black:s={w}x{h}:r=1:d=1,format=gray,geq=lum='255*clip({r}+0.5-hypot(max(abs(X+0.5-W/2)-(W/2-{r}),0),max(abs(Y+0.5-H/2)-(H/2-{r}),0)),0,1)'")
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
                self.add(format!("{src},{PIN}[c{i}a]"));
                self.add(format!("{}[c{i}k]", Self::mask(r, tw, th)));
                self.add(format!("[c{i}a][c{i}k]alphamerge{opacity}[{label}]"));
            }
            return (label, 0);
        }
        // A plate of the border colour, a border wider and taller, with the part on it.
        let inner = r.saturating_sub(b);
        let (pw, ph) = (tw + 2 * b, th + 2 * b);
        self.add(format!("{src},{PIN},split[c{i}a][c{i}p]"));
        let content = if inner > 0 {
            self.add(format!("{}[c{i}k]", Self::mask(inner, tw, th)));
            self.add(format!("[c{i}a][c{i}k]alphamerge[c{i}c]"));
            format!("c{i}c")
        } else {
            format!("c{i}a")
        };
        let plate = format!("[c{i}p]crop=2:2:0:0,scale={pw}:{ph},setsar=1,drawbox=c=0x{:06x}:t=fill", s.border_color & 0xffffff);
        if r > 0 {
            self.add(format!("{plate}[c{i}q]"));
            self.add(format!("{}[c{i}j]", Self::mask(r, pw, ph)));
            self.add(format!("[c{i}q][c{i}j]alphamerge[c{i}r]"));
        } else {
            self.add(format!("{plate}[c{i}r]"));
        }
        self.add(format!("[c{i}r][{content}]overlay=x={b}:y={b}:format=auto{opacity}[{label}]"));
        (label, b)
    }

    /// A part cut to its traced outline. The outline is drawn once, at twice the size (for smooth
    /// edges), like `mask`. Not once a second: after a seek, mpv would first draw one for every
    /// second before it. A border follows the outline, grown by the border's width.
    fn masked_card(&mut self, i: usize, src: String, tw: u32, th: u32, p: &Piece, k: f64) -> (String, u32) {
        let s = &p.style;
        let b = if s.border > 0.0 { even(s.border * k, 2) } else { 0 };
        let label = format!("c{i}");
        let opacity = if s.opacity < 0.999 { format!(",lutyuv=a=val*{:.3}", s.opacity.clamp(0.0, 1.0)) } else { String::new() };
        let mask = |w: u32, h: u32, pad: u32| {
            let expr = outline_expr(&p.mask, 2.0 * (w - 2 * pad) as f64, 2.0 * (h - 2 * pad) as f64, 2.0 * pad as f64, 2.0 * pad as f64);
            format!("color=c=black:s={}x{}:r=1:d=1,format=gray,geq=lum='{expr}',scale={w}:{h}:flags=area", 2 * w, 2 * h)
        };
        if b == 0 {
            self.add(format!("{}[c{i}k]", mask(tw, th, 0)));
            self.add(format!("{src},{PIN}[c{i}a]"));
            self.add(format!("[c{i}a][c{i}k]alphamerge{opacity}[{label}]"));
            return (label, 0);
        }
        let (pw, ph) = (tw + 2 * b, th + 2 * b);
        self.add(format!("{}[c{i}k]", mask(tw, th, 0)));
        self.add(format!("{}{}[c{i}j]", mask(pw, ph, b), ",dilation".repeat(b as usize)));
        self.add(format!("{src},{PIN},split[c{i}a][c{i}p]"));
        self.add(format!("[c{i}a][c{i}k]alphamerge[c{i}c]"));
        self.add(format!("[c{i}p]crop=2:2:0:0,scale={pw}:{ph},setsar=1,drawbox=c=0x{:06x}:t=fill[c{i}q]", s.border_color & 0xffffff));
        self.add(format!("[c{i}q][c{i}j]alphamerge[c{i}r]"));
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
    /// and the label the card itself goes on with. A card's outline never moves, so the shadow of
    /// its first frame is the shadow of all.
    fn shadow(&mut self, i: usize, card: &str, w: u32, h: u32, spread: u32, color: u32) -> (String, String) {
        let (pw, ph) = (w + 2 * spread, h + 2 * spread);
        let sigma = (spread as f64 / 2.5).max(0.5);
        let kept = format!("{card}x");
        self.add(format!("[{card}]split[{kept}][h{i}a]"));
        self.add(format!("[h{i}a]trim=end_frame=1,format=yuva420p,split[h{i}p][h{i}m]"));
        self.add(format!("[h{i}m]alphaextract,pad={pw}:{ph}:{spread}:{spread}:color=black,gblur=sigma={sigma:.1},lut=c0=val*0.6[h{i}k]"));
        self.add(format!("[h{i}p]format=yuv420p,pad={pw}:{ph}:{spread}:{spread},drawbox=c=0x{:06x}:t=fill[h{i}b]", color & 0xffffff));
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
        assert!(out.status.success(), "{} {g}\n{}", out.status, String::from_utf8_lossy(&out.stderr));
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
    fn another_shape_places_the_pieces_anew() {
        let wide = 16.0 / 9.0;
        for game in PRESET_GAMES {
            let mut l = preset(game, "src", wide).unwrap();
            l.reshape("916", game);
            assert_eq!(l, preset(game, "916", wide).unwrap(), "{game}");
            l.reshape("src", game);
            assert_eq!(l.pieces, preset(game, "src", wide).unwrap().pieces, "{game}");
        }
        // One that was moved stays there, the others don't.
        let mut l = preset("Valorant", "src", wide).unwrap();
        l.pieces[0].to.x = 0.5;
        l.reshape("916", "Valorant");
        assert_eq!(l.pieces[0].to.x, 0.5);
        assert_eq!(l.pieces[1], preset("Valorant", "916", wide).unwrap().pieces[1]);
        // Not a game's: what would hang over the bottom edge comes up.
        let mut l = Layout::new("916", wide);
        l.pieces.push(Piece { from: Rect::new(0.0, 0.0, 0.2, 0.3), to: Rect::new(0.1, 0.8, 0.5, 0.0), ..Piece::default() });
        l.settle();
        l.reshape("src", "My layout");
        assert!(l.pieces[0].to.y + l.pieces[0].to.h <= 1.0 + 1e-9);
    }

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
        l.pieces.push(Piece { to: Rect::new(0.4, 0.3, 0.5, 0.0), ..piece(Style { radius: 40.0, border: 12.0, border_color: 0xffffff, shadow: 30.0, opacity: 1.0, ..Style::default() }) });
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

    /// Masks and shadows are the same in every frame. Made for each, mpv can't keep up with the video;
    /// made once a second, a seek waits for all the seconds before it.
    #[test]
    fn still_parts_are_made_once() {
        let mut l = Layout::new("916", 16.0 / 9.0);
        let style = Style { radius: 40.0, border: 12.0, shadow: 30.0, ..Style::default() };
        l.pieces.push(Piece { from: Rect::new(0.75, 0.1, 0.2, 0.1), to: Rect::new(0.05, 0.05, 0.5, 0.0), style, ..Piece::default() });
        l.pieces.push(Piece { mask: vec![[0.0, 0.0], [1.0, 0.0], [0.5, 1.0]], to: Rect::new(0.05, 0.5, 0.5, 0.0), ..l.pieces[0].clone() });
        let (g, ..) = l.graph(1920, 1080);
        let chains: Vec<&str> = g.split(';').collect();
        assert_eq!(chains.iter().filter(|c| c.contains("geq=")).count(), 4, "{g}");
        assert!(chains.iter().filter(|c| c.contains("geq=")).all(|c| c.starts_with("color=") && c.contains(":d=1,")), "{g}");
        assert_eq!(g.matches("trim=end_frame=1").count(), 2, "{g}");
        // And they last as long as the video does.
        let ffmpeg = crate::backend::util::sidecar("ffmpeg").unwrap();
        let out = std::process::Command::new(ffmpeg)
            .args(["-v", "error", "-f", "lavfi", "-i", "color=red:s=1920x1080:r=10:d=3", "-vf", &format!("{g},scale=16:16,format=gray"), "-f", "rawvideo", "-"])
            .output()
            .unwrap();
        assert_eq!(out.stdout.len(), 30 * 256, "{}", String::from_utf8_lossy(&out.stderr));
        assert!(out.stdout.chunks(256).skip(1).all(|f| f.iter().zip(&out.stdout).all(|(a, b)| a.abs_diff(*b) <= 2)), "every frame looks like the first");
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
        assert!(out.status.success(), "{} {g}\n{}", out.status, String::from_utf8_lossy(&out.stderr));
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

    /// How many pixels in `r` (fractions of the clip) are about `want`.
    fn count(img: &(Vec<u8>, u32, u32), r: Rect, want: [u8; 3]) -> usize {
        let mut n = 0;
        for y in (r.y * img.2 as f64) as u32..((r.y + r.h) * img.2 as f64).min(img.2 as f64) as u32 {
            for x in (r.x * img.1 as f64) as u32..((r.x + r.w) * img.1 as f64).min(img.1 as f64) as u32 {
                let i = ((y * img.1 + x) * 3) as usize;
                n += is([img.0[i], img.0[i + 1], img.0[i + 2]], want) as usize;
            }
        }
        n
    }

    #[test]
    fn text_is_written() {
        let mut l = on_blue(bar_piece(0.0, 0.0));
        l.pieces.clear();
        let mut t = Piece::new_text("HELLO: 100%, it's", 0.1, 0.45);
        t.style.border = 0.0;
        t.style.shadow = 0.0;
        t.text_color = 0xffff00;
        l.pieces.push(t);
        let img = render_from(&l, &slanted_bar(0.0, 0.0));
        let b = l.placed(&l.pieces[0]);
        let yellow = count(&img, b, [255, 255, 0]);
        assert!(yellow > 500, "letters: {yellow}");
        // Nothing far from it.
        assert_eq!(count(&img, Rect::new(0.0, 0.7, 1.0, 0.3), [255, 255, 0]), 0);
    }

    #[test]
    fn text_fonts_and_box() {
        for f in FONTS.iter().filter(|f| f.installed()) {
            let mut l = on_blue(bar_piece(0.0, 0.0));
            l.pieces.clear();
            let mut t = Piece::new_text("Clip", 0.3, 0.45);
            t.style.border = 0.0;
            t.style.shadow = 0.0;
            t.font = f.name.into();
            t.bold = true;
            t.italic = true;
            t.text_box = Some(0xff0000);
            t.to.w = t.text_width();
            l.pieces.push(t);
            let img = render_from(&l, &slanted_bar(0.0, 0.0));
            let b = l.placed(&l.pieces[0]);
            assert!(count(&img, b, [255, 255, 255]) > 200, "{}: letters", f.name);
            assert!(count(&img, b, [255, 0, 0]) > 200, "{}: its box", f.name);
            // About as wide as guessed: the box reaches beyond the letters only by its room.
            let row = b.y + b.h / 2.0;
            let reds: Vec<f64> = (0..img.1).map(|x| x as f64 / img.1 as f64).filter(|x| is(px(&img, *x, row), [255, 0, 0]) || is(px(&img, *x, row), [255, 255, 255])).collect();
            let (lo, hi) = (reds.first().copied().unwrap_or(0.0), reds.last().copied().unwrap_or(0.0));
            let pad = 2.0 * TEXT_BOX_PAD * l.pieces[0].text_size / 1080.0;
            let ratio = (hi - lo - pad) / b.w;
            assert!((0.7..1.3).contains(&ratio), "{}: {ratio:.2} of the guessed width", f.name);
        }
    }

    #[test]
    fn shadow_has_its_colour() {
        let mut p = bar_piece(0.0, 0.0);
        p.style = Style { shadow: 40.0, shadow_color: 0xff0000, ..Style::default() };
        let l = on_blue(p);
        let img = render_from(&l, &slanted_bar(0.0, 0.0));
        let t = l.placed(&l.pieces[0]);
        // Just under it, where the shadow is darkest, it's red on the blue.
        let c = (1..20).map(|i| px(&img, t.x + t.w / 2.0, t.y + t.h + i as f64 / 1080.0)).max_by_key(|c| c[0]).unwrap();
        assert!(c[0] > 80 && c[1] < 60, "reddish under it: {c:?}");
        // A black one is dark, not red.
        let mut l = l.clone();
        l.pieces[0].style.shadow_color = 0x000000;
        let img = render_from(&l, &slanted_bar(0.0, 0.0));
        let c = (1..20).map(|i| px(&img, t.x + t.w / 2.0, t.y + t.h + i as f64 / 1080.0)).min_by_key(|c| c[2]).unwrap();
        assert!(c[0] < 40 && c[2] < 200, "dark under it: {c:?}");
    }

    #[test]
    fn original_shape_keeps_the_picture() {
        let mut l = Layout::new("src", 16.0 / 9.0);
        assert!(l.main_fills());
        assert!((l.canvas_aspect() - 16.0 / 9.0).abs() < 1e-9);
        l.pieces.push(Piece { name: "Facecam".into(), from: Rect::new(0.75, 0.1, 0.2, 0.2), to: Rect::new(0.02, 0.02, 0.25, 0.0), ..Piece::default() });
        l.pieces.push(Piece::new_text("GG", 0.4, 0.8));
        let img = render(&l);
        assert_eq!((img.1, img.2), (1920, 1080));
        assert!(is(px(&img, 0.1, 0.6), RED));
        let f = l.placed(&l.pieces[0]);
        assert!(is(px(&img, f.x + f.w / 2.0, f.y + f.h / 2.0), GREEN));
    }

    #[test]
    fn every_preset_renders() {
        for game in PRESET_GAMES {
            for shape in ["916", "11", "src"] {
                let l = preset(game, shape, 16.0 / 9.0).unwrap();
                assert!(!l.pieces.is_empty(), "{game}");
                for p in &l.pieces {
                    let f = p.from;
                    assert!(f.x >= 0.0 && f.y >= 0.0 && f.x + f.w <= 1.0001 && f.y + f.h <= 1.0001, "{game}: {} {f:?}", p.name);
                }
                render(&l);
            }
        }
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
