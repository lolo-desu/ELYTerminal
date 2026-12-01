use std::time::{Duration, Instant};

use alacritty_terminal::vte::ansi::CursorShape;
use gpui::{PathBuilder, Pixels, Point, Window, point, px};

use super::{super::frame::Cursor, Look};

/// How long the cursor head takes to glide to a new cell.
const GLIDE: Duration = Duration::from_millis(90);

/// How long the trailing edge of Kitty's cursor trail takes to catch up.
const TRAIL_SECS: f32 = 0.22;

/// Exponential decay time constant for the lagging tail edge.
const TRAIL_TAU: f32 = 0.065;

/// Tracks head glide and lagging tail for Kitty-style cursor trail ribbons.
#[derive(Default)]
pub struct CursorTrail {
    glide: Option<((f32, f32), Instant)>,
    trail: Option<((f32, f32), Instant)>,
    target: Option<(usize, usize)>,
}

impl CursorTrail {
    /// Resets any active cursor motion (e.g. when the tab goes to background).
    pub fn reset(&mut self) {
        self.glide = None;
        self.trail = None;
        self.target = None;
    }

    /// Updates glide and lagging trail origin when the target cell changes.
    pub fn follow(&mut self, target: Option<(usize, usize)>, smooth: bool) {
        let now = Instant::now();
        match (self.target, target) {
            (_, None) => self.reset(),
            (Some(from), Some(to)) if smooth && from != to => {
                let head = self.glide_at(from, now);
                let tail = self.trail_at(head, from, now);
                self.glide = Some((head, now));
                self.trail = Some((tail, now));
                self.target = Some(to);
            }
            _ => {
                if !smooth {
                    self.glide = None;
                    self.trail = None;
                }
                self.target = target;
            }
        }
    }

    /// Current interpolated cursor head position in cell coordinates.
    pub fn glide(&self, to: (usize, usize)) -> (f32, f32) {
        self.glide_at(to, Instant::now())
    }

    /// Current lagging cursor tail position in cell coordinates.
    pub fn tail(&self, head: (f32, f32), to: (usize, usize)) -> (f32, f32) {
        self.trail_at(head, to, Instant::now())
    }

    fn glide_at(&self, to: (usize, usize), now: Instant) -> (f32, f32) {
        let end = (to.0 as f32, to.1 as f32);
        match self.glide {
            Some((from, start)) if self.target == Some(to) => {
                let t = now.saturating_duration_since(start).as_secs_f32() / GLIDE.as_secs_f32();
                if t >= 1. {
                    return end;
                }
                let e = t * t * (3. - 2. * t);
                (from.0 + (end.0 - from.0) * e, from.1 + (end.1 - from.1) * e)
            }
            _ => end,
        }
    }

    fn trail_at(&self, head: (f32, f32), to: (usize, usize), now: Instant) -> (f32, f32) {
        let Some((from, start)) = self.trail else {
            return head;
        };
        if self.target != Some(to) {
            return head;
        }
        let elapsed = now.saturating_duration_since(start).as_secs_f32();
        if elapsed >= TRAIL_SECS {
            return head;
        }
        let end = (to.0 as f32, to.1 as f32);
        let denom = 1.0 - (-TRAIL_SECS / TRAIL_TAU).exp();
        let e = ((1.0 - (-elapsed / TRAIL_TAU).exp()) / denom).clamp(0.0, 1.0);
        let pos = (from.0 + (end.0 - from.0) * e, from.1 + (end.1 - from.1) * e);
        if (pos.0 - head.0).abs() < 0.02 && (pos.1 - head.1).abs() < 0.02 {
            head
        } else {
            pos
        }
    }
}

/// Paints a translucent Kitty-style Minkowski sweep quad from `tail` to `head`.
pub fn paint(
    cursor: &Cursor,
    shape: CursorShape,
    tail: (f32, f32),
    head: (f32, f32),
    origin: Point<Pixels>,
    look: &Look,
    window: &mut Window,
) {
    if (head.0 - tail.0).hypot(head.1 - tail.1) < 0.04 {
        return;
    }
    let cell = look.cell;
    let wide = if cursor.wide { 2. } else { 1. };
    let (w, h, dy) = match shape {
        CursorShape::Hidden => return,
        CursorShape::Block | CursorShape::HollowBlock => (cell.width * wide, cell.height, px(0.)),
        CursorShape::Beam => ((look.rule * 2.).max(px(1.)), cell.height, px(0.)),
        CursorShape::Underline => {
            let h = look.rule * 2.;
            (cell.width * wide, h, cell.height - h)
        }
    };
    let a = origin + point(cell.width * tail.1, cell.height * tail.0 + dy);
    let b = origin + point(cell.width * head.1, cell.height * head.0 + dy);
    let (ax, ay) = (a.x, a.y);
    let (bx, by) = (b.x, b.y);
    let pts = match (bx >= ax, by >= ay) {
        (true, true) => [
            point(ax, ay + h),
            point(ax, ay),
            point(ax + w, ay),
            point(bx + w, by),
            point(bx + w, by + h),
            point(bx, by + h),
        ],
        (false, true) => [
            point(ax, ay),
            point(ax + w, ay),
            point(ax + w, ay + h),
            point(bx + w, by + h),
            point(bx, by + h),
            point(bx, by),
        ],
        (true, false) => [
            point(ax + w, ay + h),
            point(ax, ay + h),
            point(ax, ay),
            point(bx, by),
            point(bx + w, by),
            point(bx + w, by + h),
        ],
        (false, false) => [
            point(ax + w, ay),
            point(ax + w, ay + h),
            point(ax, ay + h),
            point(bx, by + h),
            point(bx, by),
            point(bx + w, by),
        ],
    };
    let mut builder = PathBuilder::fill();
    builder.move_to(pts[0]);
    for &pt in &pts[1..] {
        builder.line_to(pt);
    }
    builder.close();
    if let Ok(path) = builder.build() {
        window.paint_path(path, look.cursor.alpha(0.45));
    }
}
