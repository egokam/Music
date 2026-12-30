//! The wordmark at the top of the sidebar, rasterized from its SVG path.

use rust_glass::prelude::*;
use zeno::{Fill, Mask, Transform};

/// Size of the `viewBox` of [`PATH`].
const VIEW: (f32, f32) = (144.0, 27.0);
/// Width on screen, in points.
const WIDTH: f32 = 112.0;
/// Height the logo takes, in points.
pub(super) const HEIGHT: f32 = WIDTH * VIEW.1 / VIEW.0;
/// Pixels rasterized per point, enough for a 300% display.
const DENSITY: f32 = 3.0;
/// The renderer halves images for its smaller versions and drops an odd last
/// row, which cut the bottom of every letter. Padding the texture to a multiple
/// of this keeps all its rows.
const ROWS: u32 = 16;

const PATH: &str = "M54.855 26.375h6.786V15.117c0-4.754-2.793-7.68-7.703-7.68-3.38 0-6.055 1.489-7.266 4.192h.035c-.953-2.672-3.34-4.191-6.715-4.191-3.191 0-5.715 1.417-6.82 3.882h-.102V7.883h-6.785v18.492h6.785v-9.547c0-2.719 1.465-4.414 3.953-4.414 2.352 0 3.547 1.488 3.547 4.191v9.77h6.785v-9.547c0-2.719 1.465-4.414 3.958-4.414 2.351 0 3.542 1.488 3.542 4.191Zm16.93.445c3.684 0 6.324-1.508 7.586-4.02h.102v3.575h6.789V7.883h-6.79v9.238c0 2.942-1.925 4.719-4.824 4.719-2.828 0-4.312-1.606-4.312-4.5V7.883H63.55v10.894c0 5.133 3.086 8.043 8.234 8.043m27.418 0c6.715 0 10.738-2.379 10.738-6.312v-.035c0-3.047-2.027-4.723-7.007-5.305l-4.91-.582c-2.266-.274-2.965-.664-2.965-1.504v-.016c0-1.027 1.277-1.609 3.582-1.609 2.52 0 4.039.734 4.277 2.105h6.394c-.374-3.765-4.042-6.124-10.757-6.124-6.446 0-10.297 2.238-10.297 6.09v.015c0 3.113 2.25 4.96 6.902 5.543l4.637.582c2.457.309 3.137.652 3.137 1.523v.016c0 1.027-1.313 1.594-3.68 1.594-2.797 0-4.383-.582-4.793-2.106h-6.766c.34 3.867 4.48 6.125 11.508 6.125m15.7-20.425c2.113 0 3.562-1.352 3.562-3.114 0-1.746-1.45-3.097-3.563-3.097s-3.562 1.351-3.562 3.097c0 1.762 1.45 3.114 3.562 3.114m-3.39 1.488h6.785v18.492h-6.785Zm20.781 14.23c-3.426 0-5.457-1.828-5.457-4.976v-.016c0-3.117 2.062-4.98 5.457-4.98 2.574 0 4.586 1.043 5.012 3.011h6.527c-.594-4.84-4.941-7.714-11.727-7.714-7.656 0-12.242 3.695-12.242 9.664v.035c0 5.988 4.551 9.683 12.242 9.683 6.786 0 11.133-2.875 11.727-7.715h-6.527c-.446 1.965-2.438 3.008-5.012 3.008M16.078 6.56c-2.164-.16-4 1.214-5.027 1.214-1.04 0-2.645-1.18-4.344-1.148-2.23.035-4.289 1.305-5.441 3.309-2.317 4.039-.59 10.023 1.668 13.3 1.105 1.602 2.421 3.407 4.152 3.344 1.668-.066 2.297-1.082 4.312-1.082 2.012 0 2.579 1.082 4.34 1.047 1.793-.031 2.93-1.633 4.028-3.242 1.27-1.86 1.789-3.66 1.82-3.754-.04-.016-3.496-1.348-3.531-5.344-.032-3.34 2.718-4.945 2.843-5.023-1.558-2.305-3.968-2.559-4.82-2.621m-1.336-2.164c.922-1.114 1.54-2.668 1.371-4.215-1.324.054-2.925.886-3.875 2-.851.988-1.597 2.57-1.394 4.082 1.476.117 2.98-.75 3.898-1.867";

/// The apple alone, the last shape of [`PATH`], and its `viewBox`.
const APPLE: &str = "M16.078 6.56c-2.164-.16-4 1.214-5.027 1.214-1.04 0-2.645-1.18-4.344-1.148-2.23.035-4.289 1.305-5.441 3.309-2.317 4.039-.59 10.023 1.668 13.3 1.105 1.602 2.421 3.407 4.152 3.344 1.668-.066 2.297-1.082 4.312-1.082 2.012 0 2.579 1.082 4.34 1.047 1.793-.031 2.93-1.633 4.028-3.242 1.27-1.86 1.789-3.66 1.82-3.754-.04-.016-3.496-1.348-3.531-5.344-.032-3.34 2.718-4.945 2.843-5.023-1.558-2.305-3.968-2.559-4.82-2.621m-1.336-2.164c.922-1.114 1.54-2.668 1.371-4.215-1.324.054-2.925.886-3.875 2-.851.988-1.597 2.57-1.394 4.082 1.476.117 2.98-.75 3.898-1.867";
const APPLE_VIEW: (f32, f32) = (21.75, 26.6);

/// White pixels whose alpha is the coverage of the path, to be tinted on screen.
fn rasterize(path: &str, view: (f32, f32), size: f32) -> (u32, u32, Vec<u8>) {
    let width = (size * DENSITY).round() as u32;
    let height = ((size * view.1 / view.0 * DENSITY).ceil() as u32).next_multiple_of(ROWS);
    let scale = width as f32 / view.0;
    let mut coverage = vec![0u8; (width * height) as usize];
    Mask::new(path)
        .size(width, height)
        .transform(Some(Transform::scale(scale, scale)))
        .style(Fill::NonZero)
        .render_into(&mut coverage, None);
    let pixels = coverage
        .iter()
        .flat_map(|&alpha| [255, 255, 255, alpha])
        .collect();
    (width, height, pixels)
}

/// Draws the logo with its top left corner at `position`.
pub(super) fn draw(ui: &mut Ui, position: Vec2, color: Color) {
    let key = crate::glyphs::image_key("sidebar-logo");
    let image = match ui.ctx.try_get::<ImageId>(key) {
        Some(image) => image,
        None => {
            let (width, height, pixels) = rasterize(PATH, VIEW, WIDTH);
            ui.ctx.add_image(width, height, pixels)
        }
    };
    ui.ctx.set(key, image);
    ui.painter().image(
        // The padding rows are empty, so the letters keep their proportions.
        rect(
            position.x,
            position.y,
            WIDTH,
            ((HEIGHT * DENSITY).ceil() as u32).next_multiple_of(ROWS) as f32 / DENSITY,
        ),
        Corner::Radius(0.0),
        image,
        rect(0.0, 0.0, 1.0, 1.0),
        color,
    );
}

/// Draws the apple `width` points wide, centered on `center`.
pub(super) fn draw_apple(ui: &mut Ui, center: Vec2, width: f32, color: Color) {
    // One image for each size it is drawn at.
    let key = crate::glyphs::image_key("apple-mark").with(width.to_bits());
    let (image, height) = match ui.ctx.try_get::<(ImageId, f32)>(key) {
        Some(mark) => mark,
        None => {
            let (_, rows, pixels) = rasterize(APPLE, APPLE_VIEW, width);
            let columns = (width * DENSITY).round() as u32;
            let image = ui.ctx.add_image(columns, rows, pixels);
            (image, rows as f32 / DENSITY)
        }
    };
    ui.ctx.set(key, (image, height));
    let drawn = width * APPLE_VIEW.1 / APPLE_VIEW.0;
    let corner = center - vec2(width, drawn) * 0.5;
    ui.painter().image(
        // The padding rows below the apple are empty.
        rect(corner.x, corner.y, width, height),
        Corner::Radius(0.0),
        image,
        rect(0.0, 0.0, 1.0, 1.0),
        color,
    );
}
