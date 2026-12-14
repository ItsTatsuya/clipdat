//! Clipdat: frames on demand. Upstream invalidates every window on every vsync, for as long as the
//! app runs. Here the vsync thread sleeps while no window has anything to draw. GPUI already says
//! when one does, through `PlatformWindow::frame_waker` and `schedule_frame`.

use std::{
    sync::{Condvar, Mutex},
    time::{Duration, Instant},
};

/// Vsyncs that are still passed on after the last demand, for what GPUI presents without asking.
const GRACE: u32 = 3;
/// How often a sleeping thread looks for lost graphics devices and hidden windows.
const LOOK: Duration = Duration::from_secs(1);

struct Demand {
    ticks: u32,
    /// Keeps going until then, see `wake_for`.
    until: Option<Instant>,
}

static DEMAND: Mutex<Demand> = Mutex::new(Demand { ticks: GRACE, until: None });
static WOKEN: Condvar = Condvar::new();

/// A window has something to draw.
pub(crate) fn wake() {
    let mut demand = DEMAND.lock().unwrap_or_else(|e| e.into_inner());
    let asleep = demand.ticks == 0;
    demand.ticks = GRACE;
    drop(demand);
    if asleep {
        WOKEN.notify_one();
    }
}

/// For touchpad gestures, which are polled on every frame.
pub(crate) fn wake_for(time: Duration) {
    DEMAND.lock().unwrap_or_else(|e| e.into_inner()).until = Some(Instant::now() + time);
    wake();
}

pub(crate) enum Tick {
    /// Frames are wanted: wait for the next vsync.
    Running,
    /// The first demand after a rest. There's no frame to wait for, so it can be drawn right away.
    Woken,
    /// Nobody asked.
    Idle,
}

/// Called by the vsync thread before each tick. Returns at once while there is demand.
pub(crate) fn next() -> Tick {
    let mut demand = DEMAND.lock().unwrap_or_else(|e| e.into_inner());
    if demand.ticks == 0 && demand.until.is_some_and(|t| Instant::now() < t) {
        return Tick::Running;
    }
    if demand.ticks > 0 {
        demand.ticks -= 1;
        return Tick::Running;
    }
    demand.until = None;
    demand = WOKEN.wait_timeout_while(demand, LOOK, |d| d.ticks == 0).unwrap_or_else(|e| e.into_inner()).0;
    if demand.ticks > 0 {
        demand.ticks -= 1;
        Tick::Woken
    } else {
        Tick::Idle
    }
}
