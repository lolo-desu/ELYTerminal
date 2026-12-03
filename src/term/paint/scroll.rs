//! Neovide-style frame-delta sub-pixel smooth scrolling for herdr, TUIs, and plain terminals.
//!
//! Instead of relying only on alacritty's local scrollback offset (which is bypassed by herdr,
//! tmux, vim, AGY, and other alt-screen / mouse-reporting TUIs), this module detects vertical row
//! translations between consecutive rendered frames inside each visible pane rectangle, preserves
//! the rows that just scrolled past the band edge, and animates the band smoothly back to rest
//! with a crisp exponential ease-out curve.

use std::time::{Duration, Instant};

use super::super::{
    frame::{Frame, Row},
    herdr::api::PaneRect,
};

/// Smooth impulse-damped scroll frequency (rad/s): ~110 ms silky glide at full native FPS.
const OMEGA: f32 = 36.0;
/// Initial velocity kick ratio: snappy launch while preserving Edge's silky deceleration glide.
const INITIAL_KICK: f32 = 0.62;
/// Small pre-advance dt (seconds) on the first frame to offset PTY/herdr round-trip without jumping.
const FIRST_FRAME_DT: f32 = 0.008;
/// Position snap threshold in lines (~0.02 px on a 20 px cell for ultra-smooth final frames).
const POS_EPS: f32 = 0.001;
/// Velocity snap threshold in lines/second.
const VEL_EPS: f32 = 0.02;
/// How long after a scroll input (wheel / PageUp / PageDown) new frame translations are animated.
const INTENT_WINDOW: Duration = Duration::from_millis(500);

/// One animated scroll region ready for masked sub-pixel painting.
#[derive(Clone, Debug)]
pub struct ScrollBand {
    pub col_start: usize,
    pub col_end: usize,
    pub band_top: usize,
    pub band_bottom: usize,
    /// Signed visual offset in lines:
    /// - `< 0.0`: content shifted upward (scrolling up into history, settling downward toward 0)
    /// - `> 0.0`: content shifted downward (scrolling down toward live bottom, settling upward toward 0)
    pub offset_lines: f32,
    /// Rows that just scrolled off the band edge, ordered top-to-bottom.
    /// - When `offset_lines < 0.0`, drawn immediately below `band_bottom`.
    /// - When `offset_lines > 0.0`, drawn immediately above `band_top`.
    pub edge_rows: Vec<Row>,
}

impl ScrollBand {
    /// Whether `(row, col)` lies inside this animated band.
    pub fn contains(&self, row: usize, col: usize) -> bool {
        (self.band_top..self.band_bottom).contains(&row)
            && (self.col_start..self.col_end).contains(&col)
    }
}

#[derive(Clone, Debug)]
struct PaneTween {
    rect: PaneRect,
    col_start: usize,
    col_end: usize,
    band_top: usize,
    band_bottom: usize,
    offset_lines: f32,
    velocity: f32,
    edge_rows: Vec<Row>,
}

/// Tracks previous frames and per-pane smooth scroll animations.
#[derive(Default)]
pub struct SmoothScroll {
    prev_rows: Vec<Row>,
    prev_size: (usize, usize),
    prev_tab: Option<String>,
    intent_until: Option<Instant>,
    last_step: Option<Instant>,
    tweens: Vec<PaneTween>,
}

impl SmoothScroll {
    /// Clears cached frames and active animations (e.g. on tab switch or terminal hide).
    pub fn reset(&mut self) {
        self.prev_rows.clear();
        self.tweens.clear();
        self.last_step = None;
    }

    /// Marks that the user just triggered a scroll action (mouse wheel, PageUp/PageDown, etc.).
    pub fn note_intent(&mut self) {
        self.note_intent_at(Instant::now());
    }

    fn note_intent_at(&mut self, now: Instant) {
        self.intent_until = Some(now + INTENT_WINDOW);
    }

    /// Observes a newly rendered terminal frame, detecting any vertical scroll translation
    /// inside each pane rectangle and injecting it into the active scroll tweens.
    pub fn observe(
        &mut self,
        curr: &Frame,
        size: (usize, usize),
        pane_rects: &[PaneRect],
        focused_tab: Option<&str>,
    ) {
        self.observe_at(curr, size, pane_rects, focused_tab, Instant::now());
    }

    fn observe_at(
        &mut self,
        curr: &Frame,
        size: (usize, usize),
        pane_rects: &[PaneRect],
        focused_tab: Option<&str>,
        now: Instant,
    ) {
        let rows_len = curr.rows.len();
        let cols_len = size.0;
        if rows_len == 0 || cols_len == 0 {
            self.reset();
            return;
        }

        // Reset cleanly on resize or herdr tab switch so we never tween across unrelated screens.
        let tab_changed = self.prev_tab.as_deref() != focused_tab;
        if self.prev_size != size || self.prev_rows.len() != rows_len || tab_changed {
            self.prev_size = size;
            self.prev_tab = focused_tab.map(str::to_owned);
            self.prev_rows = curr.rows.clone();
            self.tweens.clear();
            self.last_step = None;
            return;
        }

        let rects = effective_rects(pane_rects, cols_len, rows_len);
        let intent_active = self.intent_until.is_some_and(|until| now <= until);

        if intent_active && !self.prev_rows.is_empty() {
            for rect in &rects {
                if let Some((band_top, band_bottom, delta)) =
                    detect_scroll(&self.prev_rows, &curr.rows, *rect)
                {
                    let d = delta.unsigned_abs() as usize;
                    let band_height = band_bottom.saturating_sub(band_top);
                    if band_height == 0 || d == 0 {
                        continue;
                    }
                    let new_edges: Vec<Row> = if delta > 0 {
                        // Content moved DOWN by `d` (scrolled UP into history); bottom `d` rows left.
                        self.prev_rows[band_bottom - d..band_bottom].to_vec()
                    } else {
                        // Content moved UP by `d` (scrolled DOWN); top `d` rows left.
                        self.prev_rows[band_top..band_top + d].to_vec()
                    };
                    let inject = -(delta as f32);
                    let max_offset = band_height as f32;
                    let (col_start, col_end) =
                        trim_chrome_columns(&curr.rows, &self.prev_rows, *rect, band_top, band_bottom);
                    if col_end <= col_start {
                        continue;
                    }

                    if let Some(existing) = self.tweens.iter_mut().find(|t| t.rect == *rect) {
                        let overlaps =
                            existing.band_top < band_bottom && band_top < existing.band_bottom;
                        let same_dir = (existing.offset_lines * inject) > 0.0;
                        if overlaps && same_dir {
                            existing.col_start = col_start;
                            existing.col_end = col_end;
                            existing.band_top = band_top;
                            existing.band_bottom = band_bottom;
                            existing.offset_lines =
                                (existing.offset_lines + inject).clamp(-max_offset, max_offset);
                            // Add momentum smoothly in the travel direction (opposite to offset).
                            existing.velocity += -inject * (OMEGA * INITIAL_KICK * 0.65);
                            if inject < 0.0 {
                                // Scrolling up: newer departed rows sit closer to band_bottom (index 0).
                                let mut combined = new_edges;
                                combined.extend(existing.edge_rows.drain(..));
                                combined.truncate(band_height);
                                existing.edge_rows = combined;
                            } else {
                                // Scrolling down: newer departed rows sit closer to band_top (last index).
                                existing.edge_rows.extend(new_edges);
                                if existing.edge_rows.len() > band_height {
                                    let drop_n = existing.edge_rows.len() - band_height;
                                    existing.edge_rows.drain(0..drop_n);
                                }
                            }
                        } else {
                            let clamped = inject.clamp(-max_offset, max_offset);
                            existing.col_start = col_start;
                            existing.col_end = col_end;
                            existing.band_top = band_top;
                            existing.band_bottom = band_bottom;
                            existing.offset_lines = clamped;
                            existing.velocity = -clamped * (OMEGA * INITIAL_KICK);
                            existing.edge_rows = new_edges;
                        }
                    } else {
                        let clamped = inject.clamp(-max_offset, max_offset);
                        self.tweens.push(PaneTween {
                            rect: *rect,
                            col_start,
                            col_end,
                            band_top,
                            band_bottom,
                            offset_lines: clamped,
                            velocity: -clamped * (OMEGA * INITIAL_KICK),
                            edge_rows: new_edges,
                        });
                    }
                }
            }
        }

        // Always update previous frame snapshot for the next frame's comparison.
        self.prev_rows.clone_from(&curr.rows);
    }

    /// Advances active scroll animations at native vsync rate inside the paint callback,
    /// returning `(active_bands_to_paint, needs_next_animation_frame)`.
    pub fn advance(&mut self, cols_len: usize, rows_len: usize) -> (Vec<ScrollBand>, bool) {
        self.advance_at(cols_len, rows_len, Instant::now())
    }

    fn advance_at(
        &mut self,
        cols_len: usize,
        rows_len: usize,
        now: Instant,
    ) -> (Vec<ScrollBand>, bool) {
        if self.tweens.is_empty() {
            self.last_step = None;
            return (Vec::new(), false);
        }

        let dt = match self.last_step.replace(now) {
            None => FIRST_FRAME_DT,
            Some(prev) => now
                .saturating_duration_since(prev)
                .as_secs_f32()
                .clamp(0.001, 0.033),
        };

        // Edge-like impulse-damped spring settling toward 0.0 at full display refresh rate.
        let exp = (-OMEGA * dt).exp();

        let mut bands = Vec::with_capacity(self.tweens.len());
        self.tweens.retain_mut(|tween| {
            let x = tween.offset_lines;
            let temp = tween.velocity + OMEGA * x;
            tween.offset_lines = (x + temp * dt) * exp;
            tween.velocity = (tween.velocity - temp * OMEGA * dt) * exp;

            if tween.offset_lines.abs() < POS_EPS && tween.velocity.abs() < VEL_EPS {
                return false;
            }
            bands.push(ScrollBand {
                col_start: tween.col_start.min(cols_len),
                col_end: tween.col_end.min(cols_len),
                band_top: tween.band_top,
                band_bottom: tween.band_bottom.min(rows_len),
                offset_lines: tween.offset_lines,
                edge_rows: tween.edge_rows.clone(),
            });
            true
        });

        let animating = !self.tweens.is_empty();
        if !animating {
            self.last_step = None;
        }
        (bands, animating)
    }

    #[cfg(test)]
    fn update_at(
        &mut self,
        curr: &Frame,
        size: (usize, usize),
        pane_rects: &[PaneRect],
        focused_tab: Option<&str>,
        now: Instant,
    ) -> (Vec<ScrollBand>, bool) {
        self.observe_at(curr, size, pane_rects, focused_tab, now);
        self.advance_at(size.0, curr.rows.len(), now)
    }
}

fn is_chrome_column_char(ch: char) -> bool {
    matches!(
        ch,
        '|' | '\u{2500}'..='\u{257F}' // Box Drawing (│ ┃ ║ etc.)
            | '\u{2580}'..='\u{259F}' // Block Elements (█ ▓ ▒ ░ ▐ ▌ ▕ ▏ etc.)
            | '\u{2800}'..='\u{28FF}' // Braille scrollbar indicators
    )
}

fn cell_char_at(row: &Row, col: usize) -> Option<char> {
    if let Some((_, text, _)) = row.alone.iter().find(|(c, _, _)| *c == col) {
        return text.chars().next();
    }
    row.text.chars().nth(col)
}

/// Checks if column `col` across `band_top..band_bottom` only contains scrollbar / border glyphs
/// (plus whitespace), with at least one such glyph present.
fn is_scrollbar_or_border_col(
    curr: &[Row],
    prev: &[Row],
    col: usize,
    band_top: usize,
    band_bottom: usize,
) -> bool {
    let mut chrome_hits = 0usize;
    for r in band_top..band_bottom {
        for row in [&curr[r], &prev[r]] {
            if let Some(ch) = cell_char_at(row, col)
                && !ch.is_whitespace()
            {
                if is_chrome_column_char(ch) {
                    chrome_hits += 1;
                } else {
                    return false;
                }
            }
        }
    }
    chrome_hits > 0
}

/// Trims rightmost TUI scrollbar / border columns (and leftmost border column if present)
/// out of the animated band so progress bars stay rock-steady instead of jittering.
fn trim_chrome_columns(
    curr: &[Row],
    prev: &[Row],
    rect: PaneRect,
    band_top: usize,
    band_bottom: usize,
) -> (usize, usize) {
    let mut col_start = rect.x;
    let mut col_end = rect.x + rect.width;
    // Trim up to 2 rightmost columns if they are TUI scrollbar tracks/thumbs or borders.
    for _ in 0..2 {
        if col_end > col_start + 4
            && is_scrollbar_or_border_col(curr, prev, col_end - 1, band_top, band_bottom)
        {
            col_end -= 1;
        } else {
            break;
        }
    }
    // Trim leftmost column if it is purely a vertical pane border.
    if col_end > col_start + 4
        && is_scrollbar_or_border_col(curr, prev, col_start, band_top, band_bottom)
    {
        col_start += 1;
    }
    (col_start, col_end)
}

fn effective_rects(pane_rects: &[PaneRect], cols: usize, rows: usize) -> Vec<PaneRect> {
    let valid: Vec<PaneRect> = pane_rects
        .iter()
        .filter_map(|r| {
            let x = r.x.min(cols);
            let y = r.y.min(rows);
            let width = r.width.min(cols.saturating_sub(x));
            let height = r.height.min(rows.saturating_sub(y));
            (width >= 4 && height >= 4).then_some(PaneRect {
                x,
                y,
                width,
                height,
            })
        })
        .collect();
    if valid.is_empty() {
        vec![PaneRect {
            x: 0,
            y: 0,
            width: cols,
            height: rows,
        }]
    } else {
        valid
    }
}

/// Computes `(fnv1a_hash, has_non_blank_char)` for the inner content of `[col_start, col_start + width)`.
/// Trims the rightmost 2 columns when `width > 12` so TUI scrollbars (e.g. AGY's right-edge track/thumb)
/// do not break row matching as the thumb moves across rows.
fn row_fingerprint(row: &Row, col_start: usize, width: usize) -> (u64, bool) {
    let inner_width = if width > 12 { width - 2 } else { width };
    let mut hash: u64 = 0xcbf29ce484222325;
    let mut non_blank = false;
    for ch in row.text.chars().skip(col_start).take(inner_width) {
        if !ch.is_whitespace() {
            non_blank = true;
        }
        hash ^= ch as u64;
        hash = hash.wrapping_mul(0x100000001b3);
    }
    for (col, text, _) in &row.alone {
        if *col >= col_start && *col < col_start + inner_width {
            non_blank = true;
            hash ^= (*col - col_start) as u64;
            hash = hash.wrapping_mul(0x100000001b3);
            for ch in text.chars() {
                hash ^= ch as u64;
                hash = hash.wrapping_mul(0x100000001b3);
            }
        }
    }
    (hash, non_blank)
}

/// Detects a vertical row translation inside `rect` between `prev` and `curr`.
/// Returns `Some((band_top, band_bottom, delta))` in global row coordinates, where:
/// - `delta > 0`: content moved DOWN by `delta` rows (user scrolled UP into history)
/// - `delta < 0`: content moved UP by `|delta|` rows (user scrolled DOWN)
fn detect_scroll(prev: &[Row], curr: &[Row], rect: PaneRect) -> Option<(usize, usize, i32)> {
    let h = rect.height;
    if h < 4 {
        return None;
    }

    let mut prev_fp = Vec::with_capacity(h);
    let mut curr_fp = Vec::with_capacity(h);
    let mut any_changed = false;
    for r in 0..h {
        let p = row_fingerprint(&prev[rect.y + r], rect.x, rect.width);
        let c = row_fingerprint(&curr[rect.y + r], rect.x, rect.width);
        if p.0 != c.0 {
            any_changed = true;
        }
        prev_fp.push(p);
        curr_fp.push(c);
    }
    if !any_changed {
        return None;
    }

    // A row is a static UI chrome row if it is non-blank and identical between frames.
    let same: Vec<bool> = (0..h).map(|i| prev_fp[i].0 == curr_fp[i].0).collect();
    let static_chrome: Vec<bool> = (0..h).map(|i| same[i] && curr_fp[i].1).collect();

    let max_delta = (h * 3 / 4).clamp(1, 36);
    let min_moved_non_blank = if h < 8 { 1 } else { 2 };

    // (moved_non_blank, matched_total, neg_abs_delta, band_top_local, band_bottom_local, delta)
    let mut best: Option<(usize, usize, i32, usize, usize, i32)> = None;

    for d in 1..=max_delta {
        for sign in [1i32, -1i32] {
            let delta = sign * d as i32;
            let mut moved_first: Option<usize> = None;
            let mut moved_last: Option<usize> = None;
            let mut moved_non_blank = 0usize;

            if delta > 0 {
                for i in d..h {
                    if !same[i] && curr_fp[i].0 == prev_fp[i - d].0 {
                        if curr_fp[i].1 {
                            moved_non_blank += 1;
                        }
                        if moved_first.is_none() {
                            moved_first = Some(i);
                        }
                        moved_last = Some(i);
                    }
                }
            } else {
                for i in 0..(h - d) {
                    if !same[i] && curr_fp[i].0 == prev_fp[i + d].0 {
                        if curr_fp[i].1 {
                            moved_non_blank += 1;
                        }
                        if moved_first.is_none() {
                            moved_first = Some(i);
                        }
                        moved_last = Some(i);
                    }
                }
            }

            if moved_non_blank < min_moved_non_blank {
                continue;
            }
            let (Some(first), Some(last)) = (moved_first, moved_last) else {
                continue;
            };

            // Expand toward the edge where newly revealed lines entered.
            let (mut band_top, mut band_bottom) = if delta > 0 {
                (first.saturating_sub(d), last + 1)
            } else {
                (first, (last + 1 + d).min(h))
            };

            // Extend through adjacent blank / newly-changed lines until hitting static non-blank UI chrome
            // (such as a top header bar or AGY's bottom input box divider), so the whole scrollable
            // viewport moves as one cohesive unit without partial-band tearing.
            while band_top > 0 && !static_chrome[band_top - 1] {
                band_top -= 1;
            }
            while band_bottom < h && !static_chrome[band_bottom] {
                band_bottom += 1;
            }

            let band_h = band_bottom.saturating_sub(band_top);
            if band_h <= d || band_h < 4 {
                continue;
            }

            // Measure match density across comparable non-blank lines inside the band so
            // blank padding lines don't skew the ratio.
            let mut comparable = 0usize;
            let mut matched = 0usize;
            if delta > 0 {
                for i in (band_top + d)..band_bottom {
                    if curr_fp[i].1 || prev_fp[i - d].1 {
                        comparable += 1;
                        if curr_fp[i].0 == prev_fp[i - d].0 {
                            matched += 1;
                        }
                    }
                }
            } else {
                for i in band_top..(band_bottom - d) {
                    if curr_fp[i].1 || prev_fp[i + d].1 {
                        comparable += 1;
                        if curr_fp[i].0 == prev_fp[i + d].0 {
                            matched += 1;
                        }
                    }
                }
            }

            if comparable == 0 || matched * 100 < comparable * 45 {
                continue;
            }

            let candidate = (
                moved_non_blank,
                matched,
                -(d as i32),
                band_top,
                band_bottom,
                delta,
            );
            if best.is_none_or(|b| candidate > b) {
                best = Some(candidate);
            }
        }
    }

    best.map(|(_, _, _, top, bottom, delta)| (rect.y + top, rect.y + bottom, delta))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn make_row(text: &str) -> Row {
        Row {
            text: text.to_string(),
            runs: Vec::new(),
            alone: Vec::new(),
            keeps: false,
        }
    }

    fn make_frame(lines: &[String]) -> Frame {
        Frame {
            rows: lines.iter().map(|s| make_row(s)).collect(),
            cursor: None,
            caret: None,
        }
    }

    #[test]
    fn detects_scroll_up_and_preserves_departed_bottom_rows() {
        let prev_lines: Vec<String> = (0..20).map(|i| format!("line {i:02} content")).collect();
        // Scroll UP into history by 3 lines -> content shifts DOWN by 3 rows.
        let mut curr_lines: Vec<String> = (-3..17).map(|i| format!("line {i:02} content")).collect();
        curr_lines.truncate(20);

        let prev = make_frame(&prev_lines);
        let curr = make_frame(&curr_lines);
        let mut scroll = SmoothScroll::default();
        let t0 = Instant::now();
        scroll.note_intent_at(t0);

        let (bands, animating) = scroll.update_at(&prev, (40, 20), &[], None, t0);
        assert!(bands.is_empty() && !animating);

        let (bands, animating) =
            scroll.update_at(&curr, (40, 20), &[], None, t0 + Duration::from_millis(8));
        assert!(animating);
        assert_eq!(bands.len(), 1);
        let band = &bands[0];
        assert_eq!((band.band_top, band.band_bottom), (0, 20));
        assert!(
            band.offset_lines < 0.0,
            "scrolling up should start with negative offset"
        );
        assert_eq!(band.edge_rows.len(), 3);
        assert_eq!(band.edge_rows[0].text, "line 17 content");
        assert_eq!(band.edge_rows[2].text, "line 19 content");

        // Settles crisply to rest without overshoot.
        let mut t = t0 + Duration::from_millis(8);
        let mut settled = false;
        for _ in 0..80 {
            t += Duration::from_millis(8);
            let (b, anim) = scroll.update_at(&curr, (40, 20), &[], None, t);
            if !anim {
                assert!(b.is_empty());
                settled = true;
                break;
            }
            assert!(
                b[0].offset_lines <= 1e-3,
                "must not overshoot past 0: {}",
                b[0].offset_lines
            );
        }
        assert!(settled);
    }

    #[test]
    fn keeps_fixed_bottom_input_bar_static_while_scrolling_body() {
        let mut prev_lines: Vec<String> = (0..16).map(|i| format!("msg {i:02}")).collect();
        prev_lines.push("----------------".into());
        prev_lines.push("> user input    ".into());

        // Body (rows 0..16) scrolls DOWN (content shifts UP by 2), bottom 2 rows stay fixed.
        let mut curr_lines: Vec<String> = (2..18).map(|i| format!("msg {i:02}")).collect();
        curr_lines.push("----------------".into());
        curr_lines.push("> user input    ".into());

        let prev = make_frame(&prev_lines);
        let curr = make_frame(&curr_lines);
        let mut scroll = SmoothScroll::default();
        let t0 = Instant::now();
        scroll.note_intent_at(t0);
        scroll.update_at(&prev, (30, 18), &[], None, t0);

        let (bands, animating) =
            scroll.update_at(&curr, (30, 18), &[], None, t0 + Duration::from_millis(8));
        assert!(animating);
        assert_eq!(bands.len(), 1);
        assert_eq!((bands[0].band_top, bands[0].band_bottom), (0, 16));
        assert!(bands[0].offset_lines > 0.0);
        assert_eq!(bands[0].edge_rows.len(), 2);
        assert_eq!(bands[0].edge_rows[0].text, "msg 00");
        assert_eq!(bands[0].edge_rows[1].text, "msg 01");
    }

    #[test]
    fn agy_right_edge_scrollbar_and_blank_lines_do_not_break_detection() {
        let format_agy = |text: &str, thumb: bool| {
            let bar = if thumb { '█' } else { '│' };
            format!("{text:<28} {bar}")
        };
        let mut prev_lines = vec![
            format!("{:<30}", "AGY Header"),
            format_agy("", false),
            format_agy("paragraph 1 line a", true),
            format_agy("paragraph 1 line b", true),
            format_agy("", true),
            format_agy("paragraph 2 line a", false),
            format_agy("paragraph 2 line b", false),
            format_agy("", false),
            format_agy("paragraph 3 line a", false),
            format_agy("paragraph 3 line b", false),
            format!("{:<30}", "──────────────────────────────"),
            format!("{:<30}", "> prompt"),
        ];
        // Scroll down 2 lines: scrollbar thumb moves down too, plus blank lines around paragraphs.
        let curr_lines = vec![
            format!("{:<30}", "AGY Header"),
            format_agy("paragraph 1 line b", false),
            format_agy("", false),
            format_agy("paragraph 2 line a", false),
            format_agy("paragraph 2 line b", true),
            format_agy("", true),
            format_agy("paragraph 3 line a", true),
            format_agy("paragraph 3 line b", false),
            format_agy("", false),
            format_agy("paragraph 4 line a", false),
            format!("{:<30}", "──────────────────────────────"),
            format!("{:<30}", "> prompt"),
        ];
        // Make sure prev_lines is used cleanly.
        let prev = make_frame(&prev_lines);
        prev_lines.clear();
        let curr = make_frame(&curr_lines);

        let mut scroll = SmoothScroll::default();
        let t0 = Instant::now();
        scroll.note_intent_at(t0);
        scroll.update_at(&prev, (30, 12), &[], None, t0);

        let (bands, animating) =
            scroll.update_at(&curr, (30, 12), &[], None, t0 + Duration::from_millis(8));
        assert!(animating);
        assert_eq!(bands.len(), 1);
        // Entire body between header (row 0) and divider (row 10) moves as one cohesive band,
        // while the rightmost scrollbar column (col 29) is excluded so it never jitters.
        assert_eq!((bands[0].band_top, bands[0].band_bottom), (1, 10));
        assert_eq!((bands[0].col_start, bands[0].col_end), (0, 29));
        assert!(bands[0].offset_lines > 0.0);
    }

    #[test]
    fn split_panes_animate_independently() {
        let panes = [
            PaneRect {
                x: 0,
                y: 0,
                width: 15,
                height: 12,
            },
            PaneRect {
                x: 16,
                y: 0,
                width: 15,
                height: 12,
            },
        ];
        let prev_lines: Vec<String> = (0..12)
            .map(|i| format!("L{i:02}            |R{i:02}            "))
            .collect();
        // Only right pane scrolls down (shifts up by 3); left pane stays still.
        let curr_lines: Vec<String> = (0..12)
            .map(|i| format!("L{i:02}            |R{:02}            ", i + 3))
            .collect();

        let prev = make_frame(&prev_lines);
        let curr = make_frame(&curr_lines);
        let mut scroll = SmoothScroll::default();
        let t0 = Instant::now();
        scroll.note_intent_at(t0);
        scroll.update_at(&prev, (31, 12), &panes, Some("t1"), t0);

        let (bands, animating) =
            scroll.update_at(&curr, (31, 12), &panes, Some("t1"), t0 + Duration::from_millis(8));
        assert!(animating);
        assert_eq!(bands.len(), 1);
        assert_eq!((bands[0].col_start, bands[0].col_end), (16, 31));
    }

    #[test]
    fn ignores_scrolling_without_recent_intent() {
        let prev_lines: Vec<String> = (0..20).map(|i| format!("log {i:02}")).collect();
        let curr_lines: Vec<String> = (3..23).map(|i| format!("log {i:02}")).collect();
        let prev = make_frame(&prev_lines);
        let curr = make_frame(&curr_lines);
        let mut scroll = SmoothScroll::default();
        let t0 = Instant::now();
        scroll.update_at(&prev, (30, 20), &[], None, t0);
        let (bands, animating) =
            scroll.update_at(&curr, (30, 20), &[], None, t0 + Duration::from_millis(8));
        assert!(bands.is_empty() && !animating);
    }
}
