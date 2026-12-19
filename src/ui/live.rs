//! What moves while the rest of the window stands still: the clock, the line in the timeline, and
//! the previews under the mouse.
//!
//! GPUI draws a whole view again when anything in it changes. So the interface (`Clipdat`) is kept
//! as it was last drawn, and these lie on top of it in a view of their own. A frame of the video
//! or a move of the mouse then costs a few shapes instead of the window.
//!
//! With something else on top (a menu, the settings) or on the way somewhere, `Clipdat` draws them
//! itself, in their place. `Clipdat::layered` says who does.

use gpui::{
    canvas, div, fill, point, prelude::*, px as raw, size, App, Bounds, Context, Div, Entity, Pixels, StyleRefinement, TextAlign, WeakEntity, Window,
};

use super::{anim::Glides, app::Clipdat, theme::*, widgets::rgba_white};
use crate::fmt;

/// The window: the interface, and the live layer over it.
pub struct Shell {
    app: Entity<Clipdat>,
    live: Entity<Live>,
}

impl Shell {
    pub fn new(app: Entity<Clipdat>, cx: &mut Context<Self>) -> Self {
        let live = cx.new(|_| Live { app: app.downgrade(), glides: Glides::default() });
        app.update(cx, |app, _| app.live = Some(live.entity_id()));
        Shell { app, live }
    }
}

impl Render for Shell {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div().relative().size_full().child(self.app.clone().cached(StyleRefinement::default().size_full())).child(self.live.clone())
    }
}

pub struct Live {
    app: WeakEntity<Clipdat>,
    glides: Glides,
}

impl Render for Live {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        #[cfg(debug_assertions)]
        let prof = super::view::prof::start();
        let mut root = div().absolute().inset_0().font_family(FONT).font_features(tnum()).text_color(text()).text_size(tx(15.));
        if let Some(app) = self.app.upgrade() {
            let weak = self.app.clone();
            // Painted after the interface, so it finds everything where that just put it.
            let shapes = canvas(
                |_, _, _| {},
                move |_, _, window, cx| {
                    if let Some(app) = weak.upgrade() {
                        paint(&app, window, cx);
                    }
                },
            );
            let app = app.read(cx);
            root = root.child(shapes.absolute().size_full()).when(app.layered, |d| d.children(app.live_previews(&mut self.glides)));
        }
        if self.glides.end_frame() != super::anim::Next::Idle {
            window.request_animation_frame();
        }
        #[cfg(debug_assertions)]
        prof.built('l');
        root
    }
}

/// An empty box exactly over something that was measured.
pub fn over(b: Bounds<Pixels>) -> Div {
    div().absolute().left(b.origin.x).top(b.origin.y).w(b.size.width).h(b.size.height)
}

fn paint(app: &Entity<Clipdat>, window: &mut Window, cx: &mut App) {
    let a = app.read(cx);
    if !a.layered {
        return;
    }
    let clock = if a.clip_e > 0.0 {
        if let Some(b) = a.probe("timeline") {
            // Not over the ruler for the mouse, and not over the gap at its top for the playhead.
            let line = |x: f32, top: f32, w: f32| Bounds::new(point(b.origin.x + px(x), b.origin.y + px(top)), size(px(w), b.size.height - px(top)));
            if let Some(x) = a.hover_line() {
                window.paint_quad(fill(line(x, super::dock::RULER_H, 1.), rgba_white(0x60)));
            }
            let (v0, span) = a.tl_view();
            let width = un(b.size.width);
            let x = ((a.time - v0) / span) as f32 * width;
            if (-1.0..=width + 1.0).contains(&x) {
                window.paint_quad(fill(line(x - 1., 8., 2.), red()).corner_radii(px(1.)));
            }
        }
        a.probe("dock-clock").map(|b| (b, if a.paused { fmt::long(a.time) } else { fmt::tenths(a.time) }, tx(19.)))
    } else {
        if let Some(b) = a.probe("seek-fill") {
            let p = (a.time / a.duration.max(0.001)).clamp(0.0, 1.0) as f32;
            let r = b.size.height / 2.;
            let end = if p > 0.995 { r } else { raw(0.) };
            window.paint_quad(fill(Bounds::new(b.origin, size(b.size.width * p, b.size.height)), white()).corner_radii(gpui::Corners { top_left: r, bottom_left: r, top_right: end, bottom_right: end }));
        }
        a.probe("osc-clock").map(|b| (b, fmt::short(a.time), tx(14.)))
    };
    if let Some((b, s, font_size)) = clock {
        let run = window.text_style().to_run(s.len());
        let line = window.text_system().shape_line(s.into(), font_size, &[run], None);
        let _ = line.paint(b.origin, b.size.height, TextAlign::Left, None, window, cx);
    }
}
