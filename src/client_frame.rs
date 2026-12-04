use ely_gpui_component::theme::{ActiveTheme, Mode};
use gpui::{
    AnyElement, App, Bounds, BoxShadow, CursorStyle, Decorations, HitboxBehavior, Hsla,
    IntoElement, MouseButton, ParentElement, Pixels, Point, RenderOnce, ResizeEdge, Size, Styled,
    Tiling, Window, canvas, div, point, prelude::*, px,
};

/// Transparent outer margin reserved for client-drawn shadows and resize handles.
/// Large enough (> 2.5 * blur + y-offset) that the soft shadow decays smoothly to zero
/// with no visible hard cutoff line at the window surface boundary.
const INSET: Pixels = px(28.0);

/// Outer resize grab zone hugging each untiled edge inside the transparent shadow margin.
const GRAB: Pixels = px(12.0);

/// Adwaita-style rounded corner radius for floating client-decorated windows.
pub(crate) const RADIUS: Pixels = px(12.0);

/// The untiled edge or corner `pos` grabs within `grab` pixels outside the pane.
fn resize_edge(
    pos: Point<Pixels>,
    inset: Pixels,
    size: Size<Pixels>,
    tiling: Tiling,
) -> Option<ResizeEdge> {
    let band = (inset - GRAB).max(Pixels::ZERO);
    let (top, bottom) = (
        !tiling.top && pos.y >= band && pos.y < inset,
        !tiling.bottom && pos.y > size.height - inset && pos.y <= size.height - band,
    );
    let (left, right) = (
        !tiling.left && pos.x >= band && pos.x < inset,
        !tiling.right && pos.x > size.width - inset && pos.x <= size.width - band,
    );
    Some(match (top, bottom, left, right) {
        (true, _, true, _) => ResizeEdge::TopLeft,
        (true, _, _, true) => ResizeEdge::TopRight,
        (true, ..) => ResizeEdge::Top,
        (_, true, true, _) => ResizeEdge::BottomLeft,
        (_, true, _, true) => ResizeEdge::BottomRight,
        (_, true, ..) => ResizeEdge::Bottom,
        (.., true, _) => ResizeEdge::Left,
        (.., true) => ResizeEdge::Right,
        _ => return None,
    })
}

fn cursor(edge: ResizeEdge) -> CursorStyle {
    match edge {
        ResizeEdge::Top | ResizeEdge::Bottom => CursorStyle::ResizeUpDown,
        ResizeEdge::Left | ResizeEdge::Right => CursorStyle::ResizeLeftRight,
        ResizeEdge::TopLeft | ResizeEdge::BottomRight => CursorStyle::ResizeUpLeftDownRight,
        ResizeEdge::TopRight | ResizeEdge::BottomLeft => CursorStyle::ResizeUpRightDownLeft,
    }
}

/// Soft drop shadow sized to decay completely to zero inside `INSET` without surface-edge clipping.
fn soft_shadow(shadow: Hsla) -> Vec<BoxShadow> {
    vec![
        BoxShadow {
            color: shadow.alpha(0.24),
            offset: point(px(0.), px(3.)),
            blur_radius: px(10.),
            spread_radius: px(0.),
            inset: false,
        },
        BoxShadow {
            color: shadow.alpha(0.14),
            offset: point(px(0.), px(1.)),
            blur_radius: px(3.),
            spread_radius: px(0.),
            inset: false,
        },
    ]
}

/// Client-side window frame with unclipped GNOME-style soft shadow, rounded corners, and rim.
#[derive(IntoElement, Default)]
pub struct ClientFrame {
    children: Vec<AnyElement>,
    ground: Option<Hsla>,
}

impl ClientFrame {
    pub fn new() -> Self {
        Self::default()
    }

    /// Sets the rounded background fill color (use transparent when an image backdrop draws).
    pub fn ground(mut self, color: Hsla) -> Self {
        self.ground = Some(color);
        self
    }
}

impl ParentElement for ClientFrame {
    fn extend(&mut self, elements: impl IntoIterator<Item = AnyElement>) {
        self.children.extend(elements);
    }
}

impl RenderOnce for ClientFrame {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let Decorations::Client { tiling } = window.window_decorations() else {
            return div().size_full().children(self.children).into_any_element();
        };
        let theme = cx.theme();
        let inset = INSET;
        window.set_client_inset(inset);
        let floating = !tiling.is_tiled();
        let fill_color = self.ground.unwrap_or(theme.colors.bg);
        let rim = if theme.mode() == Mode::Dark {
            theme.colors.fg.alpha(0.09)
        } else {
            theme.colors.shadow.alpha(0.12)
        };
        div()
            .id("resize-border")
            .size_full()
            .child(
                canvas(
                    |_, window, _| {
                        window.insert_hitbox(
                            Bounds::new(point(Pixels::ZERO, Pixels::ZERO), window.viewport_size()),
                            HitboxBehavior::Normal,
                        )
                    },
                    move |_, hitbox, window, _| {
                        let (at, size) = (window.mouse_position(), window.viewport_size());
                        if let Some(edge) = resize_edge(at, inset, size, tiling) {
                            window.set_cursor_style(cursor(edge), &hitbox);
                        }
                    },
                )
                .absolute()
                .size_full(),
            )
            .when(!tiling.top, |edge| edge.pt(inset))
            .when(!tiling.bottom, |edge| edge.pb(inset))
            .when(!tiling.left, |edge| edge.pl(inset))
            .when(!tiling.right, |edge| edge.pr(inset))
            .on_mouse_move(|_, window, _| window.refresh())
            .on_mouse_down(MouseButton::Left, move |event, window, _| {
                if let Some(edge) =
                    resize_edge(event.position, inset, window.viewport_size(), tiling)
                {
                    log::info!("window: resize from {edge:?}");
                    window.start_window_resize(edge);
                }
            })
            .child(
                div()
                    .relative()
                    .size_full()
                    .overflow_hidden()
                    .cursor(CursorStyle::Arrow)
                    .bg(fill_color)
                    .when(floating, |pane| {
                        pane.rounded(RADIUS)
                            .shadow(soft_shadow(theme.colors.shadow))
                    })
                    .on_mouse_move(|_, _, cx| cx.stop_propagation())
                    .children(self.children)
                    .when(floating, |pane| {
                        pane.child(
                            div()
                                .absolute()
                                .inset_0()
                                .rounded(RADIUS)
                                .border_1()
                                .border_color(rim),
                        )
                    }),
            )
            .into_any_element()
    }
}
