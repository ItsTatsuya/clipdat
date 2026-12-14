//! Design tokens: soft charcoal surfaces, off-white for what matters, and one red for the playhead
//! and for things that went wrong.

use gpui::{linear_color_stop, linear_gradient, rgba, Background, FontFeatures, Hsla, Pixels};
use std::sync::Arc;

/// Sizes in the code are 1.25 times what ends up on screen; `px` and `tx` convert them.
pub const SCALE: f32 = 0.8;
/// Text is made a little less small than everything else, so it stays readable.
const TEXT_SCALE: f32 = 0.88;

/// A size in the design. Hairlines stay one pixel.
pub fn px(v: f32) -> Pixels {
    gpui::px(if v.abs() <= 1. { v } else { v * SCALE })
}

/// A text size, in half pixels.
pub fn tx(v: f32) -> Pixels {
    gpui::px((v * TEXT_SCALE * 2.).round() / 2.)
}

/// Window pixels back to sizes in the design.
pub fn un(p: Pixels) -> f32 {
    f32::from(p) / SCALE
}

fn c(hex: u32) -> Hsla {
    rgba(hex).into()
}

pub fn text() -> Hsla { c(0xededf0ff) }
pub fn text2() -> Hsla { c(0xa3a3a8ff) }
pub fn text3() -> Hsla { c(0x8e8e95ff) }
/// Primary buttons, selected parts, filled bars.
pub fn white() -> Hsla { c(0xe5e4e9ff) }
pub fn on_white() -> Hsla { c(0x19191cff) }
/// The window behind the panels.
pub fn win() -> Hsla { c(0x111113ff) }
/// Sunken: behind segmented controls and waveforms.
pub fn well() -> Hsla { c(0x0f0f11ff) }
pub fn line() -> Hsla { c(0x2d2d30ff) }
pub fn line2() -> Hsla { c(0x45444aff) }
pub fn btn() -> Hsla { c(0x2c2b30ff) }
pub fn btn_hover() -> Hsla { c(0x36353aff) }
/// Hover of a control that has no surface of its own.
pub fn hover() -> Hsla { c(0x3a393fff) }
/// The empty part of a bar.
pub fn rail() -> Hsla { c(0x57565cff) }
pub fn red() -> Hsla { c(0xff4a40ff) }
pub fn menu_bg() -> Hsla { c(0x232325ff) }
pub fn code_bg() -> Hsla { c(0x0a0a0cff) }
pub fn dim() -> Hsla { c(0x0d0d0fb8) }
/// Small labels on top of pictures.
pub fn tag_bg() -> Hsla { c(0x111113d9) }
pub fn black() -> Hsla { c(0x000000ff) }

/// Top to bottom.
pub fn grad(top: u32, bottom: u32) -> Background {
    linear_gradient(180., linear_color_stop(rgba(top << 8 | 0xff), 0.), linear_color_stop(rgba(bottom << 8 | 0xff), 1.))
}

pub const FONT: &str = "Inter";

/// Tabular digits so timecodes and sizes don't jitter.
pub fn tnum() -> FontFeatures {
    FontFeatures(Arc::new(vec![("tnum".into(), 1)]))
}
