//! Pictures of layout parts for the editor's preview, for what GPUI can't draw itself: parts that
//! lie turned or slanted in the recording, parts cut to a traced outline, and parts turned or
//! slanted on the clip. They follow what `backend::layout` asks FFmpeg for.

use image::{imageops, GrayImage, Luma, Rgba, RgbaImage};

use crate::backend::layout::{edge_distance, inside, Piece, Tilt};

/// Whether `p` needs drawing here.
pub fn needed(p: &Piece) -> bool {
    p.tilted() || p.has_mask() || p.out_tilted()
}

/// The part straightened out of the recording, `tw` by `th` pixels, with its border, corners and
/// shadow, turned and slanted as on the clip; `k` is pixels per 1080 of the clip. The picture's
/// middle is the part's middle.
pub fn card(raw: &RgbaImage, p: &Piece, tw: u32, th: u32, k: f64) -> RgbaImage {
    let (tw, th) = (tw.max(2) as f64, th.max(2) as f64);
    let s = &p.style;
    let b = if s.border > 0.0 { (s.border * k).max(1.0) } else { 0.0 };
    let r = (s.radius * k).max(0.0).min(tw.min(th) / 2.0);
    let (cw, ch) = (tw + 2.0 * b, th + 2.0 * b);
    let tilt = Tilt::new(p.out_rot, p.out_skew);
    let corners = [(-cw / 2.0, -ch / 2.0), (cw / 2.0, -ch / 2.0), (cw / 2.0, ch / 2.0), (-cw / 2.0, ch / 2.0)].map(|c| tilt.apply(c));
    let half_w = corners.iter().map(|c| c.0.abs()).fold(0.0, f64::max);
    let half_h = corners.iter().map(|c| c.1.abs()).fold(0.0, f64::max);
    let spread = if s.shadow > 0.0 { (s.shadow * k).max(1.0) } else { 0.0 };
    // Room for the shadow, which also sits a little lower.
    let pad = (spread * 4.0 / 3.0).ceil() + 1.0;
    let (ow, oh) = ((2.0 * (half_w + pad)).ceil() as u32, (2.0 * (half_h + pad)).ceil() as u32);
    let (ox, oy) = (ow as f64 / 2.0, oh as f64 / 2.0);
    let poly: Vec<[f64; 2]> = p.mask.iter().map(|q| [q[0] * tw, q[1] * th]).collect();
    let masked = p.has_mask();
    let (sw, sh) = (raw.width() as f64, raw.height() as f64);
    let border = s.border_color;
    let border = [((border >> 16) & 255) as f32, ((border >> 8) & 255) as f32, (border & 255) as f32];

    let mut out = RgbaImage::new(ow, oh);
    let draw = |x: u32, y: u32, px: &mut [u8]| {
        let (u, v) = tilt.invert((x as f64 + 0.5 - ox, y as f64 + 0.5 - oy));
        // In the part itself, from its top left.
        let (u, v) = (u + tw / 2.0, v + th / 2.0);
        if u < -b - 1.0 || v < -b - 1.0 || u > tw + b + 1.0 || v > th + b + 1.0 {
            return;
        }
        // How far inside the part, and inside the border, in pixels: soft over one pixel.
        let (inner, outer) = if masked {
            let d = edge_distance(&poly, u, v);
            let d = if inside(&poly, u, v) { d } else { -d };
            (d, d + b)
        } else if b > 0.0 {
            (-rounded(u, v, tw, th, (r - b).max(0.0)), -rounded(u + b, v + b, cw, ch, r))
        } else {
            let d = -rounded(u, v, tw, th, r);
            (d, d)
        };
        let ca = (inner + 0.5).clamp(0.0, 1.0) as f32;
        let ba = if b > 0.0 { (outer + 0.5).clamp(0.0, 1.0) as f32 } else { 0.0 };
        let a = ca + ba * (1.0 - ca);
        if a <= 0.0 {
            return;
        }
        let c = if ca > 0.0 { sample(raw, p.to_src((u / tw, v / th), sw, sh)) } else { [0.0; 3] };
        let mut rgb = [0.0; 3];
        for i in 0..3 {
            rgb[i] = (c[i] * ca + border[i] * ba * (1.0 - ca)) / a;
        }
        px.copy_from_slice(&[rgb[0] as u8, rgb[1] as u8, rgb[2] as u8, (a * 255.0).round() as u8]);
    };
    // This runs while a slider is dragged and the interface waits for it, so it's split over a few
    // threads: in strips that take turns, as the outline makes some rows slower than others.
    let threads = std::thread::available_parallelism().map_or(1, |n| n.get()).min(8);
    let row = ow as usize * 4;
    let mut shares: Vec<Vec<(usize, &mut [u8])>> = (0..threads).map(|_| Vec::new()).collect();
    for (i, strip) in out.chunks_mut(row * 8).enumerate() {
        shares[i % threads].push((i * 8, strip));
    }
    std::thread::scope(|s| {
        for share in shares {
            s.spawn(|| {
                for (top, strip) in share {
                    for (i, px) in strip.chunks_mut(4).enumerate() {
                        draw(i as u32 % ow, (top + i / ow as usize) as u32, px);
                    }
                }
            });
        }
    });
    if spread > 0.0 {
        shadow_under(&mut out, spread, s.shadow_color);
    }
    out
}

/// Signed distance from a rounded rectangle at (0, 0), `w` by `h` with corners `r`: below 0 inside.
fn rounded(x: f64, y: f64, w: f64, h: f64, r: f64) -> f64 {
    let (qx, qy) = ((x - w / 2.0).abs() - (w / 2.0 - r), (y - h / 2.0).abs() - (h / 2.0 - r));
    qx.max(0.0).hypot(qy.max(0.0)) + qx.max(qy).min(0.0) - r
}

/// The recording at (x, y) pixels, smoothly between pixels; black outside it.
fn sample(raw: &RgbaImage, (x, y): (f64, f64)) -> [f32; 3] {
    let (x, y) = (x - 0.5, y - 0.5);
    let (x0, y0) = (x.floor(), y.floor());
    let (fx, fy) = ((x - x0) as f32, (y - y0) as f32);
    let (w, h) = (raw.width() as i64, raw.height() as i64);
    let at = |i: i64, j: i64| -> [f32; 3] {
        if i < 0 || j < 0 || i >= w || j >= h {
            return [0.0; 3];
        }
        let p = raw.get_pixel(i as u32, j as u32).0;
        [p[0] as f32, p[1] as f32, p[2] as f32]
    };
    let (i, j) = (x0 as i64, y0 as i64);
    let (a, b, c, d) = (at(i, j), at(i + 1, j), at(i, j + 1), at(i + 1, j + 1));
    let mut out = [0.0; 3];
    for n in 0..3 {
        let top = a[n] + (b[n] - a[n]) * fx;
        let bottom = c[n] + (d[n] - c[n]) * fx;
        out[n] = top + (bottom - top) * fy;
    }
    out
}

/// A soft dark copy of the picture's outline under it, `spread` wide and a little lower, as on the
/// clip. Blurred small, which is quicker.
fn shadow_under(pic: &mut RgbaImage, spread: f64, color: u32) {
    let (w, h) = pic.dimensions();
    let f = (spread / 6.0).max(1.0);
    let (sw, sh) = (((w as f64 / f).round() as u32).max(1), ((h as f64 / f).round() as u32).max(1));
    let alpha = GrayImage::from_fn(w, h, |x, y| Luma([pic.get_pixel(x, y).0[3]]));
    let small = imageops::resize(&alpha, sw, sh, imageops::FilterType::Triangle);
    let blurred = imageops::blur(&small, ((spread / 2.5) / f).max(0.5) as f32);
    let shadow = imageops::resize(&blurred, w, h, imageops::FilterType::Triangle);
    let drop = (spread / 3.0).round() as i64;
    for (x, y, p) in pic.enumerate_pixels_mut() {
        let sy = y as i64 - drop;
        let sa = if sy >= 0 { shadow.get_pixel(x, sy as u32).0[0] as f32 / 255.0 * 0.6 } else { 0.0 };
        let c = p.0;
        let ca = c[3] as f32 / 255.0;
        let a = ca + sa * (1.0 - ca);
        if a <= 0.0 {
            continue;
        }
        let shade = [(color >> 16) & 255, (color >> 8) & 255, color & 255].map(|v| v as f32);
        let rgb = [0, 1, 2].map(|i| ((c[i] as f32 * ca + shade[i] * sa * (1.0 - ca)) / a) as u8);
        *p = Rgba([rgb[0], rgb[1], rgb[2], (a * 255.0).round() as u8]);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::backend::layout::Rect;

    /// A grey picture with a white bar, turned 20 degrees around (200, 100).
    fn picture() -> RgbaImage {
        let t = Tilt::new(20.0, 0.0);
        RgbaImage::from_fn(400, 200, |x, y| {
            let (u, v) = t.invert((x as f64 + 0.5 - 200.0, y as f64 + 0.5 - 100.0));
            if u.abs() < 80.0 && v.abs() < 20.0 {
                Rgba([255, 255, 255, 255])
            } else {
                Rgba([60, 60, 60, 255])
            }
        })
    }

    fn bar() -> Piece {
        Piece { from: Rect::new(120.0 / 400.0, 80.0 / 200.0, 160.0 / 400.0, 40.0 / 200.0), rot: 20.0, ..Piece::default() }
    }

    #[test]
    fn straightened() {
        let pic = card(&picture(), &bar(), 160, 40, 1.0);
        // All white, straight, edge to edge.
        assert_eq!(pic.dimensions(), (162, 42));
        for (x, y) in [(5, 5), (80, 22), (158, 38), (3, 38)] {
            assert!(pic.get_pixel(x, y).0[0] > 200, "{x},{y}: {:?}", pic.get_pixel(x, y));
        }
    }

    #[test]
    fn outline_and_tilt() {
        let mut p = bar();
        // The left half only.
        p.mask = vec![[0.0, 0.0], [0.5, 0.0], [0.5, 1.0], [0.0, 1.0]];
        let pic = card(&picture(), &p, 160, 40, 1.0);
        assert!(pic.get_pixel(40, 22).0[3] == 255);
        assert!(pic.get_pixel(120, 22).0[3] == 0);
        // Turned a quarter on the clip: taller than wide.
        p.out_rot = 90.0;
        let pic = card(&picture(), &p, 160, 40, 1.0);
        assert!(pic.height() > pic.width());
        let (w, h) = (pic.width(), pic.height());
        // Turned clockwise: the left half is now at the top.
        assert!(pic.get_pixel(w / 2, h / 2 - 40).0[3] == 255);
        assert!(pic.get_pixel(w / 2, h / 2 + 40).0[3] == 0);
    }
}
