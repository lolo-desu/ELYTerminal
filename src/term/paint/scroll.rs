use std::time::{Duration, Instant};

use alacritty_terminal::{
    event::EventListener,
    grid::{Dimensions, Scroll},
    term::Term,
};
use gpui::{Context, Modifiers, Task};

use super::super::{
    mouse::{Button, Gesture, Tracking},
    view::TerminalView,
};

/// Exponential ease-out time constant (seconds) for continuous sub-line terminal scrolling.
const SCROLL_TAU: f32 = 0.05;

/// Threshold (in lines) below which sub-line scroll animation snaps to target.
const EPS: f32 = 0.004;

/// Smooth sub-line terminal scrollback state enabling pixel-continuous scrolling on shell output.
#[derive(Default)]
pub struct TermScroll {
    now: f32,
    target: f32,
    last: Option<Instant>,
    last_offset: usize,
    pub animating: bool,
}

impl TermScroll {
    /// Resets sub-line state cleanly (for instance when switching away from the tab).
    pub fn reset(&mut self) {
        self.now = 0.0;
        self.target = 0.0;
        self.last = None;
        self.animating = false;
    }

    /// Accumulates fractional scrollback lines from mouse wheel or trackpad events.
    pub fn add<T: EventListener>(&mut self, delta_lines: f32, term: &mut Term<T>) {
        let actual = term.grid().display_offset();
        let max = term.grid().history_size() as f32;
        if actual != self.last_offset {
            self.now = actual as f32;
            self.target = actual as f32;
            self.last_offset = actual;
        }
        self.target = (self.target + delta_lines).clamp(0.0, max);
        if (self.target - self.now).abs() >= EPS {
            self.animating = true;
            if self.last.is_none() {
                self.last = Some(Instant::now());
            }
        }
    }

    /// Advances smooth scroll toward `target`, syncs `Term`'s integer offset, and returns fractional shift in `[0, 1)`.
    pub fn step<T: EventListener>(&mut self, term: &mut Term<T>) -> (f32, bool) {
        let actual = term.grid().display_offset();
        let max_int = term.grid().history_size();
        let max = max_int as f32;
        if actual != self.last_offset {
            self.now = actual as f32;
            self.target = actual as f32;
            self.last_offset = actual;
            self.last = None;
            self.animating = false;
            return (0.0, false);
        }
        self.target = self.target.clamp(0.0, max);
        self.now = self.now.clamp(0.0, max);
        let now_t = Instant::now();
        let dt = self
            .last
            .replace(now_t)
            .map_or(1.0 / 60.0, |prev| {
                now_t.saturating_duration_since(prev).as_secs_f32()
            })
            .clamp(0.001, 0.05);
        if (self.target - self.now).abs() < EPS {
            self.now = self.target;
            self.last = None;
            self.animating = false;
        } else {
            let alpha = 1.0 - (-dt / SCROLL_TAU).exp();
            self.now += (self.target - self.now) * alpha;
            self.animating = true;
        }
        let want_floor = (self.now.floor() as usize).min(max_int);
        if want_floor != actual {
            term.scroll_display(Scroll::Delta(want_floor as i32 - actual as i32));
        }
        let synced = term.grid().display_offset();
        self.last_offset = synced;
        let frac = (self.now - synced as f32).clamp(0.0, 0.999);
        (frac, self.animating)
    }
}

/// Paces fractional mouse-wheel events into single-line wheel reports for herdr/TUI apps.
#[derive(Default)]
pub struct WheelPacer {
    pub rem: f32,
    pub cell: (usize, usize),
    pub modifiers: Modifiers,
    pub tracking: Tracking,
    pub task: Option<Task<()>>,
}

impl WheelPacer {
    /// Cancels queued wheel reports when leaving the tab or mouse mode.
    pub fn reset(&mut self) {
        self.rem = 0.0;
        self.task = None;
    }

    /// Adds `delta` wheel ticks, returning an immediate first step if `|rem| >= 1`.
    pub fn push(
        &mut self,
        delta: f32,
        cell: (usize, usize),
        modifiers: Modifiers,
        tracking: Tracking,
    ) -> Option<Button> {
        if self.rem * delta < 0.0 {
            self.rem = 0.0;
        }
        self.rem = (self.rem + delta).clamp(-24.0, 24.0);
        self.cell = cell;
        self.modifiers = modifiers;
        self.tracking = tracking;
        self.take_step()
    }

    /// Consumes at most one wheel tick toward zero.
    pub fn take_step(&mut self) -> Option<Button> {
        if self.rem >= 1.0 {
            self.rem -= 1.0;
            Some(Button::WheelUp)
        } else if self.rem <= -1.0 {
            self.rem += 1.0;
            Some(Button::WheelDown)
        } else {
            None
        }
    }

    /// Delay until the next paced wheel tick based on remaining velocity.
    pub fn next_delay(&self) -> Option<Duration> {
        let abs = self.rem.abs();
        if abs < 1.0 {
            return None;
        }
        let ms = if abs > 6.0 {
            8
        } else if abs > 3.0 {
            12
        } else if abs > 1.5 {
            16
        } else {
            24
        };
        Some(Duration::from_millis(ms))
    }
}

/// Enqueues a wheel report in mouse-tracking mode and emits 1-line ticks smoothly over time.
pub(in super::super) fn pace_wheel(
    view: &mut TerminalView,
    travel: f32,
    cell: (usize, usize),
    modifiers: Modifiers,
    tracking: Tracking,
    cx: &mut Context<TerminalView>,
) {
    if let Some(turn) = view.pointer.pacer.push(travel, cell, modifiers, tracking) {
        view.report_wheel(turn, Gesture::Press, cell, &modifiers, tracking);
    }
    if let Some(wait) = view.pointer.pacer.next_delay()
        && view.pointer.pacer.task.is_none()
    {
        view.pointer.pacer.task = Some(cx.spawn(async move |view, cx| {
            let mut delay = wait;
            loop {
                cx.background_executor().timer(delay).await;
                let next = view.update(cx, |view, _| {
                    if let Some(turn) = view.pointer.pacer.take_step() {
                        let (cell, mods, trk) = (
                            view.pointer.pacer.cell,
                            view.pointer.pacer.modifiers,
                            view.pointer.pacer.tracking,
                        );
                        view.report_wheel(turn, Gesture::Press, cell, &mods, trk);
                    }
                    let next_wait = view.pointer.pacer.next_delay();
                    if next_wait.is_none() {
                        view.pointer.pacer.task = None;
                    }
                    next_wait
                });
                match next {
                    Ok(Some(w)) => delay = w,
                    _ => break,
                }
            }
        }));
    }
}
