//! The parts of the recording a clip is made of. They never overlap: where two did, the same
//! moment would play twice.

/// No part gets shorter than this, in seconds.
pub const MIN: f64 = 0.2;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Seg {
    pub a: f64,
    pub b: f64,
}

/// Where a new part goes: 10 s from the playhead. If that's inside another part, it starts where
/// that one ends, and it stops before the next one.
pub fn free_spot(segs: &[Seg], time: f64, duration: f64) -> Option<Seg> {
    let mut a = time.min((duration - 2.0).max(0.0));
    while let Some(g) = segs.iter().find(|g| g.a <= a && a < g.b) {
        a = g.b;
    }
    let next = segs.iter().map(|g| g.a).filter(|&x| x > a).fold(duration, f64::min);
    let b = (a + 10.0).min(next);
    (b - a >= 0.5).then_some(Seg { a, b })
}

/// Puts the start (or the end) of a part at `t`: of the one `t` is in, or else of part `act`.
/// Marking a start behind a part's end moves the part there, keeping its length where that fits.
/// Returns which part it was, or `None` if there's no room.
pub fn mark(segs: &mut [Seg], act: usize, end: bool, t: f64, duration: f64) -> Option<usize> {
    let t = t.clamp(0.0, duration);
    let i = segs.iter().position(|g| g.a < t && t < g.b).unwrap_or(act);
    let g = *segs.get(i)?;
    let others = || segs.iter().enumerate().filter(|(j, _)| *j != i).map(|(_, s)| s);
    // The free stretch `t` is in.
    let lo = others().map(|s| s.b).filter(|b| *b <= t).fold(0.0, f64::max);
    let hi = others().map(|s| s.a).filter(|a| *a >= t).fold(duration, f64::min);
    let len = g.b - g.a;
    let mut new = if end {
        Seg { a: if g.a <= t - MIN && g.a >= lo { g.a } else { (t - len).max(lo) }, b: t }
    } else {
        Seg { a: t, b: if g.b >= t + MIN && g.b <= hi { g.b } else { (t + len).min(hi) } }
    };
    if new.b - new.a < MIN {
        if end {
            new.b = (new.a + MIN).min(hi);
        } else {
            new.a = (new.b - MIN).max(lo);
        }
    }
    if new.b - new.a < MIN - 1e-6 {
        return None;
    }
    segs[i] = new;
    Some(i)
}

/// Moves one edge of part `i` to `t`, as far as its neighbours let it.
pub fn move_edge(segs: &mut [Seg], i: usize, end: bool, t: f64, duration: f64) {
    let Some(g) = segs.get(i).copied() else { return };
    let others = segs.iter().enumerate().filter(|(j, _)| *j != i).map(|(_, s)| *s);
    if end {
        let hi = others.map(|s| s.a).filter(|a| *a >= g.b).fold(duration, f64::min);
        segs[i].b = t.max(g.a + MIN).min(hi);
    } else {
        let lo = others.map(|s| s.b).filter(|b| *b <= g.a).fold(0.0, f64::max);
        segs[i].a = t.min(g.b - MIN).max(lo);
    }
}

/// Moves part `i` to start at `a`, or at the closest place it fits between the others.
pub fn move_to(segs: &mut [Seg], i: usize, a: f64, duration: f64) {
    let Some(g) = segs.get(i).copied() else { return };
    let len = g.b - g.a;
    let mut others: Vec<Seg> = segs.iter().enumerate().filter(|(j, _)| *j != i).map(|(_, s)| *s).collect();
    others.sort_by(|x, y| x.a.total_cmp(&y.a));
    let mut from = 0.0;
    let mut best: Option<f64> = None;
    for to in others.iter().map(|s| s.a).chain([duration]) {
        if to - from >= len - 1e-6 {
            let x = a.clamp(from, (to - len).max(from));
            if best.is_none_or(|b| (x - a).abs() < (b - a).abs()) {
                best = Some(x);
            }
        }
        from = others.iter().find(|s| s.a == to).map_or(to, |s| s.b);
    }
    if let Some(a) = best {
        segs[i] = Seg { a, b: a + len };
    }
}

/// The parts and which of them is picked.
pub type Cut = (Vec<Seg>, usize);

/// What Ctrl+Z goes back to, and Ctrl+Y forward to.
#[derive(Default)]
pub struct History {
    past: Vec<Cut>,
    future: Vec<Cut>,
}

impl History {
    /// Keeps how the parts were before a change.
    pub fn keep(&mut self, before: Cut) {
        self.past.push(before);
        if self.past.len() > 200 {
            self.past.remove(0);
        }
        self.future.clear();
    }

    /// One step back (or with `redo` forward) from `now`.
    pub fn step(&mut self, redo: bool, now: Cut) -> Option<Cut> {
        let (from, to) = if redo { (&mut self.future, &mut self.past) } else { (&mut self.past, &mut self.future) };
        let there = from.pop()?;
        to.push(now);
        Some(there)
    }

    pub fn clear(&mut self) {
        *self = History::default();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn segs(v: &[(f64, f64)]) -> Vec<Seg> {
        v.iter().map(|&(a, b)| Seg { a, b }).collect()
    }

    #[test]
    fn new_parts_dont_overlap() {
        let s = segs(&[(0.0, 30.0), (35.0, 45.0)]);
        assert_eq!(free_spot(&s, 100.0, 180.0), Some(Seg { a: 100.0, b: 110.0 }));
        assert_eq!(free_spot(&s, 5.0, 180.0), Some(Seg { a: 30.0, b: 35.0 }));
        assert_eq!(free_spot(&s, 40.0, 180.0), Some(Seg { a: 45.0, b: 55.0 }));
        assert_eq!(free_spot(&segs(&[(0.0, 180.0)]), 50.0, 180.0), None);
        assert_eq!(free_spot(&[], 179.9, 180.0), Some(Seg { a: 178.0, b: 180.0 }));
    }

    #[test]
    fn marking_one_part() {
        let mark = |v, end, t| {
            let mut s = segs(&[v]);
            mark(&mut s, 0, end, t, 100.0).map(|_| (s[0].a, s[0].b))
        };
        assert_eq!(mark((10.0, 40.0), false, 20.0), Some((20.0, 40.0)));
        assert_eq!(mark((10.0, 40.0), false, 5.0), Some((5.0, 40.0)));
        assert_eq!(mark((10.0, 40.0), true, 20.0), Some((10.0, 20.0)));
        // Behind its end it moves along, as far as the recording goes.
        assert_eq!(mark((10.0, 40.0), false, 50.0), Some((50.0, 80.0)));
        assert_eq!(mark((10.0, 40.0), false, 90.0), Some((90.0, 100.0)));
        assert_eq!(mark((10.0, 40.0), false, 100.0), Some((99.8, 100.0)));
        assert_eq!(mark((50.0, 60.0), true, 30.0), Some((20.0, 30.0)));
        assert_eq!(mark((50.0, 60.0), true, 0.0), Some((0.0, 0.2)));
    }

    #[test]
    fn marking_among_others() {
        let start = segs(&[(10.0, 20.0), (30.0, 40.0)]);
        let go = |act, end, t| {
            let mut s = start.clone();
            (mark(&mut s, act, end, t, 100.0), s)
        };
        // Inside a part it's that one, whichever is picked.
        assert_eq!(go(1, false, 15.0), (Some(0), segs(&[(15.0, 20.0), (30.0, 40.0)])));
        // Between them, the picked one grows or moves up to the other.
        assert_eq!(go(1, false, 25.0), (Some(1), segs(&[(10.0, 20.0), (25.0, 40.0)])));
        assert_eq!(go(0, true, 25.0), (Some(0), segs(&[(10.0, 25.0), (30.0, 40.0)])));
        assert_eq!(go(0, false, 25.0), (Some(0), segs(&[(25.0, 30.0), (30.0, 40.0)])));
        assert_eq!(go(0, true, 45.0), (Some(0), segs(&[(40.0, 45.0), (30.0, 40.0)])));
        // No room between two that touch.
        let mut s = segs(&[(10.0, 20.0), (20.0, 30.0), (50.0, 60.0)]);
        assert_eq!(mark(&mut s, 2, false, 20.0, 100.0), None);
    }

    #[test]
    fn edges_stop_at_the_next_part() {
        let mut s = segs(&[(10.0, 20.0), (30.0, 40.0)]);
        move_edge(&mut s, 0, true, 35.0, 100.0);
        assert_eq!(s[0].b, 30.0);
        move_edge(&mut s, 1, false, 5.0, 100.0);
        assert_eq!(s[1].a, 30.0);
        move_edge(&mut s, 1, true, 200.0, 100.0);
        assert_eq!(s[1].b, 100.0);
        move_edge(&mut s, 0, true, 0.0, 100.0);
        assert_eq!(s[0].b, 10.2);
    }

    #[test]
    fn a_moved_part_goes_to_the_closest_gap() {
        let start = segs(&[(0.0, 10.0), (20.0, 40.0), (45.0, 60.0)]);
        let go = |a| {
            let mut s = start.clone();
            move_to(&mut s, 0, a, 100.0);
            (s[0].a, s[0].b)
        };
        assert_eq!(go(4.0), (4.0, 14.0));
        // Against the next one, then over it: the gap of 5 s behind it is too short.
        assert_eq!(go(18.0), (10.0, 20.0));
        assert_eq!(go(34.0), (10.0, 20.0));
        assert_eq!(go(36.0), (60.0, 70.0));
        assert_eq!(go(99.0), (90.0, 100.0));
        assert_eq!(go(-5.0), (0.0, 10.0));
    }

    #[test]
    fn undo_and_redo() {
        let cut = |b: f64| (segs(&[(0.0, b)]), 0);
        let mut h = History::default();
        assert_eq!(h.step(false, cut(1.0)), None);
        h.keep(cut(1.0));
        h.keep(cut(2.0));
        assert_eq!(h.step(false, cut(3.0)), Some(cut(2.0)));
        assert_eq!(h.step(false, cut(2.0)), Some(cut(1.0)));
        assert_eq!(h.step(true, cut(1.0)), Some(cut(2.0)));
        // A change after going back: there's nothing to go forward to anymore.
        h.keep(cut(2.0));
        assert_eq!(h.step(true, cut(5.0)), None);
    }
}
