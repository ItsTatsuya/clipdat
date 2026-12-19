//! Easing for everything that moves in the interface.
//!
//! A `Glide` follows a number: give it a new target and it glides there from wherever it is now,
//! so reversing mid-animation never jumps. A `Tween` is one that follows a bool. `Glides` keeps
//! them by key, for elements that come and go: a switch, the pill of a segmented control, a menu.

use std::{
    collections::{HashMap, HashSet},
    sync::Arc,
    time::{Duration, Instant},
};

use gpui::{ElementId, Hsla, Rgba};

const FRAME: Duration = Duration::from_millis(7);

#[derive(Clone)]
pub struct Glide {
    from: f32,
    to: f32,
    start: Option<Instant>,
    dur: Duration,
    ease: fn(f32) -> f32,
}

impl Glide {
    pub fn new(at: f32, ms: u64) -> Self {
        // Windows Settings → Accessibility → Visual effects → Animation effects.
        static ENABLED: std::sync::LazyLock<bool> = std::sync::LazyLock::new(crate::backend::util::animations_enabled);
        Self { from: at, to: at, start: None, dur: Duration::from_millis(if *ENABLED { ms } else { 0 }), ease: ease_out_cubic }
    }

    pub fn value(&self) -> f32 {
        match self.start {
            Some(s) => lerp(self.from, self.to, (self.ease)(share(s.elapsed(), self.dur))),
            None => self.to,
        }
    }

    /// Retarget (no-op if unchanged) and return the current value.
    pub fn follow(&mut self, to: f32) -> f32 {
        if to != self.to {
            self.from = self.value();
            self.to = to;
            // As if a frame ago: the one drawn now already shows the first step.
            let now = Instant::now();
            self.start = Some(now.checked_sub(FRAME).unwrap_or(now));
        }
        if self.start.is_some_and(|s| s.elapsed() >= self.dur) {
            self.start = None;
        }
        self.value()
    }

    /// Goes there at once.
    pub fn jump(&mut self, to: f32) {
        (self.to, self.start) = (to, None);
    }

    pub fn animating(&self) -> bool {
        self.start.is_some()
    }

    pub fn target(&self) -> f32 {
        self.to
    }
}

pub struct Tween(Glide);

impl Tween {
    pub fn new(ms: u64) -> Self {
        Self(Glide::new(0.0, ms))
    }

    /// Starts slowly too, for something as big as the window itself.
    pub fn gentle(ms: u64) -> Self {
        Self(Glide { ease: |t| t * t * (3.0 - 2.0 * t), ..Glide::new(0.0, ms) })
    }

    /// Follows `on` and returns the eased value in 0..=1.
    pub fn follow(&mut self, on: bool) -> f32 {
        self.0.follow(on as u8 as f32)
    }

    pub fn animating(&self) -> bool {
        self.0.animating()
    }
}

#[derive(Default)]
pub struct Glides {
    /// And the frame each was last asked for in.
    all: HashMap<ElementId, (Glide, u64)>,
    hovered: HashSet<ElementId>,
    frame: u64,
    busy: bool,
    /// Only small fades are under way (see `get_light`).
    light: bool,
}

/// When the next frame is wanted.
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Next {
    /// Nothing moves.
    Idle,
    /// Something small fades: about 60 frames a second are enough to see it.
    Soon,
    /// Something moves: at the screen's own pace.
    Now,
}

fn hover_key(id: &ElementId) -> ElementId {
    ElementId::NamedChild(Arc::new(id.clone()), "hover".into())
}

impl Glides {
    /// The value for `key` on its way to `to`. A new key starts at `first`.
    pub fn get(&mut self, key: ElementId, first: f32, to: f32, ms: u64) -> f32 {
        let frame = self.frame;
        let (g, seen) = self.all.entry(key).or_insert_with(|| (Glide::new(first, ms), frame));
        *seen = frame;
        let v = g.follow(to);
        self.busy |= g.animating();
        v
    }

    /// `get`, for a small fade (a hover, a picture appearing): its frames come at about 60 a
    /// second, not with every refresh of a fast screen. Each frame draws the whole interface again,
    /// and the mouse crossing a row of cards starts one fade after another.
    pub fn get_light(&mut self, key: ElementId, first: f32, to: f32, ms: u64) -> f32 {
        let frame = self.frame;
        let (g, seen) = self.all.entry(key).or_insert_with(|| (Glide::new(first, ms), frame));
        *seen = frame;
        let v = g.follow(to);
        self.light |= g.animating();
        v
    }

    /// Asks for another frame, for something that is timed in another way.
    pub fn keep_going(&mut self) {
        self.busy = true;
    }

    /// `keep_going` at the pace of `get_light`.
    pub fn keep_light(&mut self) {
        self.light = true;
    }

    pub fn set_hover(&mut self, id: ElementId, on: bool) {
        if on {
            self.hovered.insert(id);
        } else {
            self.hovered.remove(&id);
        }
    }

    /// 0 to 1: how far the mouse is "over" this element.
    pub fn hover(&mut self, id: &ElementId) -> f32 {
        let on = self.hovered.contains(id);
        self.get_light(hover_key(id), 0.0, on as u8 as f32, 120)
    }

    /// Call once everything is built: forgets elements that are gone, so they start over when they
    /// come back. Returns when another frame is needed.
    pub fn end_frame(&mut self) -> Next {
        let frame = self.frame;
        self.all.retain(|_, (_, seen)| *seen == frame);
        let all = &self.all;
        self.hovered.retain(|id| all.contains_key(&hover_key(id)));
        self.frame += 1;
        match (std::mem::take(&mut self.busy), std::mem::take(&mut self.light)) {
            (true, _) => Next::Now,
            (false, true) => Next::Soon,
            _ => Next::Idle,
        }
    }
}

/// How much of `whole` has passed, 0..=1.
pub fn share(passed: Duration, whole: Duration) -> f32 {
    if whole.is_zero() { 1.0 } else { (passed.as_secs_f32() / whole.as_secs_f32()).min(1.0) }
}

pub fn ease_out_cubic(t: f32) -> f32 {
    1.0 - (1.0 - t).powi(3)
}

pub fn lerp(a: f32, b: f32, t: f32) -> f32 {
    a + (b - a) * t
}

/// A colour between two others.
pub fn mix(a: impl Into<Hsla>, b: impl Into<Hsla>, t: f32) -> Hsla {
    let (a, b): (Rgba, Rgba) = (a.into().into(), b.into().into());
    Rgba { r: lerp(a.r, b.r, t), g: lerp(a.g, b.g, t), b: lerp(a.b, b.b, t), a: lerp(a.a, b.a, t) }.into()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn glides_turn_around_without_a_jump() {
        let mut g = Glide { from: 0.0, to: 0.0, start: None, dur: Duration::from_secs(10), ease: ease_out_cubic };
        assert_eq!(g.follow(0.0), 0.0);
        assert!(!g.animating());
        g.follow(10.0);
        // Pretend half of it has passed.
        g.start = Some(Instant::now() - Duration::from_secs(5));
        let mid = g.value();
        assert!((mid - 8.75).abs() < 0.1, "{mid}");
        assert!((g.follow(0.0) - mid).abs() < 0.1);
        g.start = Some(Instant::now() - Duration::from_secs(10));
        assert_eq!(g.follow(0.0), 0.0);
        assert!(!g.animating());
    }

    #[test]
    fn elements_that_left_start_over() {
        let mut g = Glides::default();
        assert_eq!(g.get("a".into(), 1.0, 1.0, 50), 1.0);
        assert_eq!(g.end_frame(), Next::Idle);
        // Still known, so `first` doesn't count anymore.
        assert_eq!(g.get("a".into(), 7.0, 1.0, 50), 1.0);
        g.end_frame();
        // Not asked for in this frame: forgotten.
        g.end_frame();
        assert_eq!(g.get("a".into(), 7.0, 7.0, 50), 7.0);
    }
}
