use std::sync::Arc;

use gpui::{Bounds, ContentMask, Corners, Pixels, Point, RenderImage, Size, Window, point, size};

use super::super::graphics::{Layer, Shown};

/// Takes textures out of the window's atlas.
pub fn drop_pictures(pictures: Vec<Arc<RenderImage>>, window: &mut Window) {
    if !pictures.is_empty() {
        log::debug!("terminal: {} textures dropped", pictures.len());
    }
    for picture in pictures {
        if let Err(error) = window.drop_image(picture) {
            log::error!("terminal: a texture did not drop: {error:#}");
        }
    }
}

/// Kitty graphics placements of `layer`, cells measured from `origin`.
pub(super) fn paint_pictures(
    pictures: &[Shown],
    layer: Layer,
    origin: Point<Pixels>,
    cell: Size<Pixels>,
    window: &mut Window,
) {
    let at = |cells: Bounds<f32>| {
        Bounds::new(
            origin + point(cell.width * cells.origin.x, cell.height * cells.origin.y),
            size(
                cell.width * cells.size.width,
                cell.height * cells.size.height,
            ),
        )
    };
    for shown in pictures.iter().filter(|shown| shown.layer == layer) {
        let (clip, whole) = (at(shown.clip), at(shown.whole));
        let picture = Arc::clone(&shown.picture);
        // A mask clips it; gpui's clip rounds to source pixels.
        let mask = Some(ContentMask { bounds: clip });
        let painted = window.with_content_mask(mask, |window| {
            window.paint_image(whole, whole, Corners::default(), picture, 0, false)
        });
        if let Err(error) = painted {
            log::error!("terminal: an image did not paint: {error:#}");
        }
    }
}
