mod edges;
mod glyphs;
mod pictures;
pub(super) mod scroll;
pub(super) mod trail;

use std::{rc::Rc, sync::Arc};

use unicode_segmentation::UnicodeSegmentation;

use glyphs::draw;
pub use pictures::drop_pictures;
use pictures::paint_pictures;

use alacritty_terminal::vte::ansi::CursorShape;
use gpui::{
    Bounds, ContentMask, ElementInputHandler, Entity, Font, FontId, FontStyle, FontWeight, Hsla,
    IntoElement, PathBuilder, Pixels, Point, RenderImage, Size, StrikethroughStyle, Styled,
    TextRun, UnderlineStyle, Window, canvas, fill, outline, point, px, size,
};

use super::{
    boxes::{self, Shape},
    frame::{Cursor, Frame, Style, Underline},
    graphics::{Layer, Shown},
    view::TerminalView,
};

/// How the grid paints: font, cell, metrics and the cursor's colors.
#[derive(Clone)]
pub struct Look {
    pub font: Font,
    pub font_id: FontId,
    /// Draws icons the font lacks.
    pub icons: Font,
    /// Draws CJK characters; none leaves them to `font`.
    pub cjk: Option<Font>,
    pub size: Pixels,
    pub cell: Size<Pixels>,
    /// From a cell's top to the text's baseline.
    pub baseline: Pixels,
    pub descent: Pixels,
    pub rule: Pixels,
    pub cursor: Hsla,
    pub cursor_text: Hsla,
    /// The terminal's own text and ground, for text an input method composes.
    pub fg: Hsla,
    pub bg: Hsla,
    /// Whether edge cells' grounds carry past whole cells.
    pub extend_edges: bool,
}

/// The grid fitted to its box: it sizes the pty, then paints each row, the cursor and composed text.
pub fn grid(
    view: Entity<TerminalView>,
    frame: Rc<Frame>,
    cursor: Option<(Cursor, CursorShape)>,
    preedit: Option<String>,
    look: Look,
    (pictures, stale): (Vec<Shown>, Vec<Arc<RenderImage>>),
) -> impl IntoElement {
    let cell = look.cell;
    let (fit, input) = (view.clone(), view);
    let at = frame.caret;
    canvas(
        move |bounds, window, cx| {
            let columns = (bounds.size.width / cell.width).floor() as usize;
            let lines = (bounds.size.height / cell.height).floor() as usize;
            let origin = snapped(bounds.origin, window);
            fit.update(cx, |view, cx| {
                let moved = view.pointer.hover.is_some()
                    && (view.pointer.origin != origin || view.pointer.cell != cell);
                (view.pointer.origin, view.pointer.cell) = (origin, cell);
                if let Some((row, column)) = at {
                    let corner =
                        origin + point(cell.width * column as f32, cell.height * row as f32);
                    let caret = Bounds::new(corner, cell);
                    if caret != view.caret {
                        log::trace!("terminal {}: the caret moves to {caret:?}", view.pty.pid);
                        view.caret = caret;
                        if view.focus.is_focused(window) {
                            window.invalidate_character_coordinates();
                        }
                    }
                }
                super::cells::follow(&mut view.opening, bounds.size, cell, window, cx);
                if view.fit(columns, lines, cx) || moved {
                    cx.notify();
                    window.request_animation_frame();
                }
            });
        },
        move |bounds, _, window, cx| {
            log::trace!(
                "terminal: paint {:?}, row 0 {:?}, caret {at:?}, its row's grounds {:?}, cursor {:?}, composing {preedit:?}",
                bounds,
                frame.rows.first().map(|row| row.text.trim_end()),
                at.map(|(row, _)| grounds(&frame.rows[row])),
                cursor.as_ref().map(|(_, shape)| shape),
            );
            let focus = input.read(cx).focus.clone();
            window.handle_input(&focus, ElementInputHandler::new(bounds, input.clone()), cx);
            let origin = snapped(bounds.origin, window);
            drop_pictures(stale, window);
            let columns = (bounds.size.width / cell.width).floor() as usize;
            let (scroll_bands, scroll_animating) = input
                .update(cx, |view, _| view.scroll.advance(columns, frame.rows.len()));
            if scroll_animating {
                window.request_animation_frame();
            }
            let top = |index: usize| origin + point(px(0.), cell.height * index as f32);
            paint_pictures(&pictures, Layer::Under, origin, cell, window);

            if scroll_bands.is_empty() {
                edges::paint(&frame, bounds, origin, &look, window);
                paint_pictures(&pictures, Layer::Between, origin, cell, window);
                for (index, row) in frame.rows.iter().enumerate() {
                    paint_text(row, top(index), &look, window);
                }
                paint_pictures(&pictures, Layer::Over, origin, cell, window);
                paint_overlay(&preedit, at, &cursor, &input, origin, &look, window, cx);
            } else {
                // Static pass: paint only the regions outside active scroll bands so
                // translucent / blurred glass backgrounds stay clean with zero ghosting.
                for (index, row) in frame.rows.iter().enumerate() {
                    let static_spans = unmasked_column_spans(index, columns, &scroll_bands);
                    if static_spans.is_empty() {
                        continue;
                    }
                    let row_top = top(index);
                    if static_spans.len() == 1 && static_spans[0] == (0, columns) {
                        paint_row_bg(row, row_top, &look, window);
                        paint_text(row, row_top, &look, window);
                    } else {
                        for (c0, c1) in static_spans {
                            let clip = Bounds::from_corners(
                                point(origin.x + cell.width * c0 as f32, row_top.y),
                                point(
                                    if c1 >= columns {
                                        bounds.right()
                                    } else {
                                        origin.x + cell.width * c1 as f32
                                    },
                                    row_top.y + cell.height,
                                ),
                            );
                            window.with_content_mask(Some(ContentMask { bounds: clip }), |window| {
                                paint_row_bg(row, row_top, &look, window);
                                paint_text(row, row_top, &look, window);
                            });
                        }
                    }
                }
                paint_pictures(&pictures, Layer::Between, origin, cell, window);
                paint_pictures(&pictures, Layer::Over, origin, cell, window);

                // Animated pass: each scrolling band is shifted by continuous sub-pixel `dy`
                // (snapping back to crisp device pixels once settled) and clipped to its region.
                let mut cursor_painted_in_band = false;
                for band in &scroll_bands {
                    let dy = cell.height * band.offset_lines;
                    let clip_left = if band.col_start == 0 {
                        bounds.origin.x
                    } else {
                        origin.x + cell.width * band.col_start as f32
                    };
                    let clip_right = if band.col_end >= columns {
                        bounds.right()
                    } else {
                        origin.x + cell.width * band.col_end as f32
                    };
                    let clip_top = origin.y + cell.height * band.band_top as f32;
                    // Clip strictly to the integer grid row boundary so departing edge rows
                    // never linger half-clipped in the bottom sub-cell padding gap and pop out
                    // when the animation settles.
                    let clip_bottom = origin.y + cell.height * band.band_bottom as f32;
                    let clip = Bounds::from_corners(
                        point(clip_left, clip_top),
                        point(clip_right, clip_bottom),
                    );
                    let shifted = origin + point(px(0.), dy);
                    let cursor_in_band = cursor
                        .as_ref()
                        .is_some_and(|(c, _)| band.contains(c.row, c.column))
                        || (preedit.is_some()
                            && at.is_some_and(|(r, c)| band.contains(r, c)));
                    if cursor_in_band {
                        cursor_painted_in_band = true;
                    }
                    window.with_content_mask(Some(ContentMask { bounds: clip }), |window| {
                        for r in band.band_top..band.band_bottom.min(frame.rows.len()) {
                            let row = &frame.rows[r];
                            let row_top = shifted + point(px(0.), cell.height * r as f32);
                            paint_row_bg(row, row_top, &look, window);
                            paint_text(row, row_top, &look, window);
                        }
                        if dy < px(0.) {
                            for (i, row) in band.edge_rows.iter().enumerate() {
                                let row_top = shifted
                                    + point(px(0.), cell.height * (band.band_bottom + i) as f32);
                                paint_row_bg(row, row_top, &look, window);
                                paint_text(row, row_top, &look, window);
                            }
                        } else if dy > px(0.) {
                            let n = band.edge_rows.len();
                            for (i, row) in band.edge_rows.iter().enumerate() {
                                let row_top = shifted
                                    + point(
                                        px(0.),
                                        cell.height * (band.band_top as f32 - n as f32 + i as f32),
                                    );
                                paint_row_bg(row, row_top, &look, window);
                                paint_text(row, row_top, &look, window);
                            }
                        }
                        if cursor_in_band {
                            paint_overlay(
                                &preedit, at, &cursor, &input, shifted, &look, window, cx,
                            );
                        }
                    });
                }
                if !cursor_painted_in_band {
                    paint_overlay(&preedit, at, &cursor, &input, origin, &look, window, cx);
                }
            }
        },
    )
    .size_full()
}

#[allow(clippy::too_many_arguments)]
fn paint_overlay(
    preedit: &Option<String>,
    at: Option<(usize, usize)>,
    cursor: &Option<(Cursor, CursorShape)>,
    input: &Entity<TerminalView>,
    origin: Point<Pixels>,
    look: &Look,
    window: &mut Window,
    cx: &gpui::App,
) {
    match (preedit, at, cursor) {
        (Some(text), Some(at), _) => paint_preedit(text, at, origin, look, window),
        (None, _, Some((cursor, shape))) => {
            let target = (cursor.row, cursor.column);
            let (at, tail) = {
                let view = input.read(cx);
                let at = view.trail.glide(target);
                let tail = view.trail.tail(at, target);
                (at, tail)
            };
            // Until both cursor head and trail catch up, keep animating.
            let end = (cursor.row as f32, cursor.column as f32);
            if at != end || (tail.0 - at.0).abs() > 0.02 || (tail.1 - at.1).abs() > 0.02 {
                window.request_animation_frame();
            }
            trail::paint(cursor, *shape, tail, at, origin, look, window);
            paint_cursor(cursor, *shape, at, origin, look, window)
        }
        _ => {}
    }
}

fn paint_row_bg(row: &super::frame::Row, top: Point<Pixels>, look: &Look, window: &mut Window) {
    let cell = look.cell;
    for (column, count, bg) in grounds(row) {
        let corner = top + point(cell.width * column as f32, px(0.));
        window.paint_quad(fill(
            Bounds::new(corner, size(cell.width * count as f32, cell.height)),
            bg,
        ));
    }
}

/// Returns the column ranges in `0..columns` on `row` that are NOT covered by any animated band.
fn unmasked_column_spans(
    row: usize,
    columns: usize,
    bands: &[scroll::ScrollBand],
) -> Vec<(usize, usize)> {
    let mut covered: Vec<(usize, usize)> = bands
        .iter()
        .filter(|b| (b.band_top..b.band_bottom).contains(&row))
        .map(|b| (b.col_start.min(columns), b.col_end.min(columns)))
        .filter(|(a, b)| a < b)
        .collect();
    if covered.is_empty() {
        return vec![(0, columns)];
    }
    covered.sort_unstable();
    let mut out = Vec::new();
    let mut cursor = 0;
    for (start, end) in covered {
        if start > cursor {
            out.push((cursor, start));
        }
        cursor = cursor.max(end);
    }
    if cursor < columns {
        out.push((cursor, columns));
    }
    out
}

/// `origin` on a whole device pixel.
fn snapped(origin: Point<Pixels>, window: &Window) -> Point<Pixels> {
    let scale = window.scale_factor();
    let snap = |length: Pixels| px((f32::from(length) * scale).round() / scale);
    point(snap(origin.x), snap(origin.y))
}

/// Text an input method composes, over the cursor's cell on the terminal's ground, underlined.
fn paint_preedit(
    text: &str,
    (row, column): (usize, usize),
    origin: Point<Pixels>,
    look: &Look,
    window: &mut Window,
) {
    // gpui shapes no newline; a composition may hold one.
    let text = &crate::sessions::one_line(text);
    let cell = look.cell;
    let corner = origin + point(cell.width * column as f32, cell.height * row as f32);
    let style = Style {
        fg: look.fg,
        bg: None,
        bold: false,
        italic: false,
        underline: Underline::Single,
        underline_color: look.fg,
        strike: false,
    };
    let runs = runs(text, &style, look.fg, look, window);
    let width = window
        .text_system()
        .shape_line(text.to_string().into(), look.size, &runs, None)
        .width
        .max(cell.width);
    window.paint_quad(fill(Bounds::new(corner, size(width, cell.height)), look.bg));
    draw(text, &runs, corner, None, look, window);
    decorate(corner, width, &style, look, window);
}

fn face(style: &Style, base: &Font) -> Font {
    Font {
        weight: if style.bold {
            FontWeight((base.weight.0 + 300.).min(900.))
        } else {
            base.weight
        },
        style: if style.italic {
            FontStyle::Italic
        } else {
            FontStyle::Normal
        },
        ..base.clone()
    }
}

/// Each run's style with the columns it covers.
fn spans(row: &super::frame::Row) -> Vec<(usize, usize, Style)> {
    let (mut byte, mut column) = (0, 0);
    row.runs
        .iter()
        .map(|(len, style)| {
            let columns = row.text[byte..byte + len].chars().count();
            let span = (column, columns, *style);
            byte += len;
            column += columns;
            span
        })
        .collect()
}

/// The columns of a row that paint a ground, with its color.
fn grounds(row: &super::frame::Row) -> Vec<(usize, usize, Hsla)> {
    spans(row)
        .into_iter()
        .filter_map(|(column, columns, style)| Some((column, columns, style.bg?)))
        .collect()
}

/// A row's text and decorations.
fn paint_text(row: &super::frame::Row, top: Point<Pixels>, look: &Look, window: &mut Window) {
    let cell = look.cell;
    let at = |column: usize| top + point(cell.width * column as f32, px(0.));
    let spans = spans(row);
    let mut byte = 0;
    let runs: Vec<TextRun> = row
        .runs
        .iter()
        .flat_map(|(len, style)| {
            let text = &row.text[byte..byte + len];
            byte += len;
            runs(text, style, style.fg, look, window)
        })
        .collect();
    draw(&row.text, &runs, top, Some(cell.width), look, window);
    for (column, content, style) in &row.alone {
        paint_alone(content, style.fg, style, at(*column), look, window);
    }
    for (column, columns, style) in spans {
        let width = cell.width * columns as f32;
        decorate(at(column), width, &style, look, window);
    }
}

/// Text runs for `text` in `style` and `color`: a CJK cluster takes the CJK font, an icon the font lacks the icon font.
fn runs(text: &str, style: &Style, color: Hsla, look: &Look, window: &Window) -> Vec<TextRun> {
    let base = face(style, &look.font);
    let cjk = look.cjk.as_ref().map(|cjk| face(style, cjk));
    let system = window.text_system();
    let mut runs: Vec<TextRun> = Vec::new();
    for cluster in text.graphemes(true) {
        let first = cluster.chars().next().expect("a cluster holds a character");
        if let Some(cjk) = cjk.as_ref().filter(|_| super::fonts::cjk(first)) {
            extend(&mut runs, cluster.len(), cjk, color);
            continue;
        }
        for ch in cluster.chars() {
            let missing = private(ch) && system.advance(look.font_id, look.size, ch).is_err();
            extend(
                &mut runs,
                ch.len_utf8(),
                if missing { &look.icons } else { &base },
                color,
            );
        }
    }
    runs
}

/// Adds `len` bytes in `font` to the last run, or starts one.
fn extend(runs: &mut Vec<TextRun>, len: usize, font: &Font, color: Hsla) {
    match runs.last_mut() {
        Some(last) if last.font == *font => last.len += len,
        _ => runs.push(TextRun {
            len,
            font: font.clone(),
            color,
            background_color: None,
            underline: None,
            strikethrough: None,
        }),
    }
}

/// Unicode's private use areas, where Nerd Font icons live.
fn private(ch: char) -> bool {
    matches!(ch, '\u{E000}'..='\u{F8FF}' | '\u{F0000}'..='\u{FFFFD}' | '\u{100000}'..='\u{10FFFD}')
}

/// Paints `content` alone at `origin`, a cell's top-left, its marks where shaping puts them.
fn text(
    content: &str,
    color: Hsla,
    style: &Style,
    origin: Point<Pixels>,
    look: &Look,
    window: &mut Window,
) {
    let runs = runs(content, style, color, look, window);
    draw(content, &runs, origin, None, look, window);
}

/// Paints a cell's text alone at `corner`: a drawn base as shapes, its marks over a no-break space.
fn paint_alone(
    content: &str,
    color: Hsla,
    style: &Style,
    corner: Point<Pixels>,
    look: &Look,
    window: &mut Window,
) {
    let mut chars = content.chars();
    match chars.next() {
        Some(base) if boxes::drawn(base) => {
            paint_drawn(base, color, corner, look, window);
            let marks = chars.as_str();
            if !marks.is_empty() {
                let shown = format!("\u{A0}{marks}");
                text(&shown, color, style, corner, look, window);
            }
        }
        _ => text(content, color, style, corner, look, window),
    }
}

/// Paints `ch` as shapes in `color`, clipped to the cell at `corner`, a device pixel corner.
fn paint_drawn(ch: char, color: Hsla, corner: Point<Pixels>, look: &Look, window: &mut Window) {
    let scale = window.scale_factor();
    let device = |length: Pixels| (f32::from(length) * scale).round() as u32;
    let (w, h, t) = (
        device(look.cell.width),
        device(look.cell.height),
        device(look.rule).max(1),
    );
    let at = |(x, y): (f32, f32)| corner + point(px(x / scale), px(y / scale));
    let mask = ContentMask {
        bounds: Bounds::new(corner, look.cell),
    };
    window.with_content_mask(Some(mask), |window| {
        for piece in boxes::shapes(ch, w, h, t) {
            match piece {
                Shape::Rect { x, y, w, h, alpha } => {
                    let length = |device: u32| px(device as f32 / scale);
                    let bounds = Bounds::new(at((x as f32, y as f32)), size(length(w), length(h)));
                    window.paint_quad(fill(bounds, color.opacity(alpha)));
                }
                Shape::Fill(points) => {
                    let mut builder = PathBuilder::fill();
                    builder.move_to(at(points[0]));
                    for &corner in &points[1..] {
                        builder.line_to(at(corner));
                    }
                    builder.close();
                    match builder.build() {
                        Ok(path) => window.paint_path(path, color),
                        Err(error) => log::error!(
                            "terminal: U+{:04X} failed to tessellate: {error:?}",
                            ch as u32
                        ),
                    }
                }
            }
        }
    });
}

/// Underlines and strikethrough under `width` from `origin`, a cell's top-left.
fn decorate(origin: Point<Pixels>, width: Pixels, style: &Style, look: &Look, window: &mut Window) {
    let rule = look.rule;
    let line = origin.y + look.baseline + (look.descent * 0.45).max(rule);
    let bar = |x: Pixels, y: Pixels, w: Pixels| {
        fill(
            Bounds::new(point(x, y), size(w, rule)),
            style.underline_color,
        )
    };
    match style.underline {
        Underline::None => {}
        Underline::Single => window.paint_quad(bar(origin.x, line, width)),
        Underline::Double => {
            window.paint_quad(bar(origin.x, line - rule, width));
            window.paint_quad(bar(origin.x, line + rule, width));
        }
        Underline::Curly => window.paint_underline(
            point(origin.x, line - rule),
            width,
            &UnderlineStyle {
                thickness: rule,
                color: Some(style.underline_color),
                wavy: true,
            },
        ),
        Underline::Dotted => {
            let mut x = origin.x;
            while x < origin.x + width {
                window.paint_quad(bar(x, line, rule));
                x += rule * 2.;
            }
        }
        Underline::Dashed => {
            let dash = look.cell.width * 0.5;
            let mut x = origin.x;
            while x < origin.x + width {
                window.paint_quad(bar(x, line, dash.min(origin.x + width - x)));
                x += dash * 2.;
            }
        }
    }
    if style.strike {
        let middle = origin.y + look.baseline - look.size * 0.3;
        window.paint_strikethrough(
            point(origin.x, middle),
            width,
            &StrikethroughStyle {
                thickness: rule,
                color: Some(style.fg),
            },
        );
    }
}

fn paint_cursor(
    cursor: &Cursor,
    shape: CursorShape,
    at: (f32, f32),
    origin: Point<Pixels>,
    look: &Look,
    window: &mut Window,
) {
    let cell = look.cell;
    let corner = origin + point(cell.width * at.1, cell.height * at.0);
    let width = cell.width * if cursor.wide { 2. } else { 1. };
    let whole = Bounds::new(corner, size(width, cell.height));
    match shape {
        CursorShape::Block => {
            window.paint_quad(fill(whole, look.cursor));
            // The character inverts once the block lands on it.
            if at == (cursor.row as f32, cursor.column as f32) {
                paint_alone(
                    &cursor.text,
                    look.cursor_text,
                    &cursor.style,
                    corner,
                    look,
                    window,
                );
            }
        }
        CursorShape::HollowBlock => {
            window.paint_quad(outline(whole, look.cursor, gpui::BorderStyle::Solid));
        }
        CursorShape::Beam => {
            let bar = Bounds::new(corner, size((look.rule * 2.).max(px(1.)), cell.height));
            window.paint_quad(fill(bar, look.cursor));
        }
        CursorShape::Underline => {
            let height = look.rule * 2.;
            let bar = Bounds::new(
                corner + point(px(0.), cell.height - height),
                size(width, height),
            );
            window.paint_quad(fill(bar, look.cursor));
        }
        CursorShape::Hidden => {}
    }
}

#[cfg(test)]
mod tests;
