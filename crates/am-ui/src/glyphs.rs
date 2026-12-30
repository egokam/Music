//! Small marks Apple Music puts beside a track, rasterized from SVG paths.

use std::sync::atomic::{AtomicU32, Ordering};

use rust_glass::prelude::*;
use zeno::{Fill, Mask, Transform};

/// Empty pixels around a rasterized mark, so that no edge of it is softened
/// away with the edge of the image.
const MARGIN: u32 = 1;

/// Counts the resets of the graphics device, each of which loses every image.
static RESETS: AtomicU32 = AtomicU32::new(0);

/// Makes every small image kept under an [`image_key`] be drawn again.
pub fn forget_images() {
    RESETS.fetch_add(1, Ordering::Relaxed);
}

/// Where to keep the id of an image drawn once.
pub fn image_key(name: impl std::hash::Hash) -> Id {
    Id::new((RESETS.load(Ordering::Relaxed), name))
}

/// A path and the size of its `viewBox`.
pub struct Glyph {
    name: &'static str,
    view: (f32, f32),
    path: &'static str,
}

/// The "E" badge, as the Apple Music web player draws it.
pub const EXPLICIT: Glyph = Glyph {
    name: "explicit",
    view: (9.0, 9.0),
    path: "M3.9 7h1.9c.4 0 .7-.2.7-.5s-.3-.4-.7-.4H4.1V4.9h1.5c.4 0 .7-.1.7-.4S6 4 5.6 4H4.1V2.9h1.7c.4 0 .7-.2.7-.5 0-.2-.3-.4-.7-.4H3.9c-.6 0-.9.3-.9.7v3.7c0 .3.3.6.9.6M1.6 0h5.8C8.5 0 9 .5 9 1.6v5.9C9 8.5 8.5 9 7.4 9H1.6C.5 9 0 8.5 0 7.4V1.6C0 .5.5 0 1.6 0",
};

/// Apple's lossless waves (from Wikimedia Commons, "Apple Lossless logo.svg").
pub const LOSSLESS: Glyph = Glyph {
    name: "lossless",
    view: (15.0, 9.0),
    path: "M8.184,0.35C9.944,0.35 10.703,3.296 11.338,5.238C11.673,3.842 11.497,3.542 11.857,3.542C11.99,3.542 12.126,3.633 12.126,3.798C12.126,3.809 12.123,3.839 12.117,3.883L12.091,4.058C12.02,4.522 11.845,5.494 11.654,6.144C13.198,10.191 14.345,4.861 14.474,3.772C14.493,3.615 14.612,3.542 14.731,3.542C14.891,3.542 15.022,3.662 14.997,3.843C14.72,5.605 14.295,8.35 12.547,8.35C11.582,8.35 11.04,7.595 10.611,6.73C9.54,4.626 9.047,1.093 7.997,1.093C7.66,1.093 7.411,1.444 7.394,1.444C7.362,1.444 7.337,1.301 7.023,0.909C7.322,0.567 7.734,0.35 8.184,0.35ZM2.458,0.354C5.211,0.354 5.456,7.618 7.014,7.618C7.197,7.618 7.394,7.507 7.61,7.256C7.729,7.458 7.851,7.638 7.978,7.796C7.667,8.151 7.28,8.35 6.795,8.35C5.054,8.349 4.306,5.434 3.663,3.466C3.511,4.097 3.432,4.669 3.402,4.925C3.382,5.088 3.263,5.163 3.143,5.163C3.009,5.163 2.874,5.071 2.874,4.908L2.874,4.908L2.877,4.87C2.966,4.223 3.146,3.243 3.347,2.56C3.079,1.858 2.745,1.091 2.252,1.091C1.257,1.091 0.687,3.591 0.527,4.925C0.508,5.088 0.388,5.163 0.268,5.163C0.135,5.163 0,5.071 0,4.908C0,4.896 0.001,4.883 0.002,4.87C0.283,2.836 0.808,0.354 2.458,0.354ZM5.315,0.35C5.809,0.35 6.339,0.608 6.797,1.211C6.822,1.241 7.078,1.639 7.159,1.777C8.277,3.802 8.818,7.627 9.881,7.627C10.065,7.627 10.264,7.513 10.484,7.256C10.604,7.458 10.726,7.638 10.852,7.796C10.542,8.15 10.155,8.35 9.67,8.35C6.933,8.349 6.636,1.09 5.128,1.09C4.788,1.09 4.536,1.444 4.519,1.444C4.487,1.444 4.462,1.301 4.148,0.909C4.455,0.558 4.87,0.35 5.315,0.35Z",
};

/// The double D of Dolby Atmos.
pub const DOLBY: Glyph = Glyph {
    name: "dolby",
    view: (15.0, 9.0),
    path: "M0 0H2C4.5 0 6.5 2 6.5 4.5S4.5 9 2 9H0ZM15 0H13C10.5 0 8.5 2 8.5 4.5S10.5 9 13 9H15Z",
};

impl Glyph {
    pub fn width(&self, height: f32) -> f32 {
        height * self.view.0 / self.view.1
    }

    /// Draws it `height` points tall with its top left corner at `position`.
    pub fn draw(&self, ui: &mut Ui, position: Vec2, height: f32, color: Color) {
        // One pixel of the image is one of the screen: strokes this thin break
        // when they are scaled or fall between two pixels.
        let density = ui.ctx.pixels_per_point.max(0.5);
        let mark = (
            (self.width(height) * density).round().max(1.0),
            (height * density).round().max(1.0),
        );
        let pixels = (mark.0 as u32 + 2 * MARGIN, mark.1 as u32 + 2 * MARGIN);
        let key = image_key(("glyph", self.name, pixels));
        let image = match ui.ctx.try_get::<ImageId>(key) {
            Some(image) => image,
            None => {
                let mut coverage = vec![0u8; (pixels.0 * pixels.1) as usize];
                let place = Transform::scale(mark.0 / self.view.0, mark.1 / self.view.1)
                    .then_translate(MARGIN as f32, MARGIN as f32);
                Mask::new(self.path)
                    .size(pixels.0, pixels.1)
                    .transform(Some(place))
                    .style(Fill::NonZero)
                    .render_into(&mut coverage, None);
                let rgba = coverage
                    .iter()
                    .flat_map(|&alpha| [255, 255, 255, alpha])
                    .collect();
                ui.ctx.add_image(pixels.0, pixels.1, rgba)
            }
        };
        ui.ctx.set(key, image);
        let snap = |value: f32| ((value * density).round() - MARGIN as f32) / density;
        ui.painter().image(
            rect(
                snap(position.x),
                snap(position.y),
                pixels.0 as f32 / density,
                pixels.1 as f32 / density,
            ),
            Corner::Radius(0.0),
            image,
            rect(0.0, 0.0, 1.0, 1.0),
            color,
        );
    }
}
