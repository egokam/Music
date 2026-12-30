//! The transport icons of the Apple Music web player, rasterized from their SVG
//! paths at the size in pixels they are shown, so they stay sharp.

use rust_glass::prelude::*;
use zeno::{Fill, Mask, Transform};

/// A path, its `viewBox` and the width in points of that box on screen.
pub(super) struct Icon {
    name: &'static str,
    view: (f32, f32),
    width: f32,
    mirrored: bool,
    path: &'static str,
}

const NEXT_PATH: &str = "M18.14 20.68c.365 0 .672-.107 1.038-.323l8.508-4.997c.623-.365.938-.814.938-1.37 0-.564-.307-.988-.938-1.361l-8.508-4.997c-.366-.216-.68-.324-1.046-.324-.73 0-1.337.556-1.337 1.569v4.773c-.108-.399-.406-.73-.904-1.021L7.382 7.632c-.357-.216-.672-.324-1.037-.324-.73 0-1.345.556-1.345 1.569v10.235c0 1.013.614 1.569 1.345 1.569.365 0 .68-.108 1.037-.324l8.509-4.997c.49-.29.796-.631.904-1.038v4.79c0 1.013.615 1.569 1.345 1.569z";

pub(super) const NEXT: Icon = Icon {
    name: "next",
    view: (32.0, 28.0),
    width: 27.0,
    mirrored: false,
    path: NEXT_PATH,
};

pub(super) const PREVIOUS: Icon = Icon {
    name: "previous",
    view: (32.0, 28.0),
    width: 27.0,
    mirrored: true,
    path: NEXT_PATH,
};

pub(super) const PLAY: Icon = Icon {
    name: "play",
    view: (32.0, 28.0),
    width: 34.0,
    mirrored: false,
    path: "M10.345 23.287c.415 0 .763-.15 1.22-.407l12.742-7.404c.838-.481 1.178-.855 1.178-1.46 0-.599-.34-.972-1.178-1.462L11.565 5.158c-.457-.265-.805-.407-1.22-.407-.789 0-1.345.606-1.345 1.57V21.71c0 .971.556 1.577 1.345 1.577z",
};

pub(super) const PAUSE: Icon = Icon {
    name: "pause",
    view: (32.0, 28.0),
    width: 34.0,
    mirrored: false,
    path: "M13.293 22.772c.955 0 1.436-.481 1.436-1.436V6.677c0-.98-.481-1.427-1.436-1.427h-2.457c-.954 0-1.436.473-1.436 1.427v14.66c-.008.954.473 1.435 1.436 1.435h2.457zm7.87 0c.954 0 1.427-.481 1.427-1.436V6.677c0-.98-.473-1.427-1.428-1.427h-2.465c-.955 0-1.428.473-1.428 1.427v14.66c0 .954.473 1.435 1.428 1.435h2.465z",
};

pub(super) const SHUFFLE: Icon = Icon {
    name: "shuffle",
    view: (32.0, 28.0),
    width: 29.0,
    mirrored: false,
    path: "M20.767 20.44a.81.81 0 00.49-.183l2.58-2.174c.316-.266.316-.681 0-.955l-2.58-2.183a.81.81 0 00-.49-.183c-.415 0-.673.258-.673.673v1.245h-1.162c-.739 0-1.195-.233-1.718-.847l-1.527-1.801 1.527-1.81c.54-.63.946-.847 1.677-.847h1.203v1.279c0 .407.258.664.673.664a.801.801 0 00.49-.174l2.58-2.175c.316-.266.316-.69 0-.955l-2.58-2.183a.761.761 0 00-.49-.183c-.415 0-.673.258-.673.665v1.386h-1.212c-1.228 0-1.992.34-2.863 1.386l-1.412 1.668-1.469-1.751c-.805-.946-1.569-1.303-2.747-1.303H8.896c-.53 0-.896.348-.896.838s.365.838.896.838h1.437c.697 0 1.162.225 1.685.847l1.519 1.801-1.52 1.81c-.53.623-.954.847-1.643.847H8.896c-.53 0-.896.348-.896.838s.365.838.896.838h1.536c1.179 0 1.901-.356 2.706-1.303l1.478-1.751 1.444 1.718c.822.98 1.627 1.336 2.822 1.336h1.212v1.412c0 .415.258.672.673.672z",
};

pub(super) const REPEAT: Icon = Icon {
    name: "repeat",
    view: (32.0, 28.0),
    width: 29.0,
    mirrored: false,
    path: "M9.545 14.272a.856.856 0 00.863-.855v-.448c0-1.004.706-1.677 1.785-1.677h5.005v1.362c0 .407.258.664.673.664a.745.745 0 00.49-.183l2.581-2.166c.316-.266.316-.69 0-.955l-2.581-2.183a.745.745 0 00-.49-.183c-.415 0-.672.258-.672.665v1.294h-4.881c-2.217 0-3.628 1.254-3.628 3.213v.597c0 .474.382.855.855.855zm4.864 5.952c.407 0 .664-.257.664-.664v-1.303h4.881c2.225 0 3.628-1.254 3.628-3.213v-.597a.854.854 0 10-1.71 0v.448c0 1.004-.714 1.677-1.793 1.677h-5.006v-1.353c0-.407-.257-.664-.664-.664a.767.767 0 00-.498.182l-2.573 2.175c-.324.257-.315.68 0 .946l2.573 2.192a.807.807 0 00.498.174z",
};

pub(super) const REPEAT_ONE: Icon = Icon {
    name: "repeat-one",
    view: (32.0, 28.0),
    width: 29.0,
    mirrored: false,
    path: "M22.752 12.313c.473 0 .747-.257.747-.771V8.503c0-.54-.357-.904-.888-.904-.44 0-.698.14-1.038.398l-.838.656c-.2.15-.266.299-.266.473 0 .257.19.465.498.465.133 0 .24-.042.349-.125l.614-.514h.058v2.59c0 .514.274.771.764.771zm-13.207 1.96a.84.84 0 00.863-.856v-.448c0-1.004.706-1.677 1.785-1.677h3.403v1.362c0 .407.258.664.673.664a.745.745 0 00.49-.183l2.581-2.166c.316-.266.316-.69 0-.955L16.76 7.831a.745.745 0 00-.49-.183c-.415 0-.673.258-.673.665v1.294h-3.278c-2.217 0-3.628 1.254-3.628 3.213v.597c0 .49.374.855.855.855zm4.864 5.951c.407 0 .664-.257.664-.664v-1.303h4.881c2.225 0 3.628-1.254 3.628-3.213v-.597a.838.838 0 00-.855-.855.833.833 0 00-.855.855v.448c0 1.004-.714 1.677-1.793 1.677h-5.006v-1.353c0-.407-.257-.664-.664-.664a.767.767 0 00-.498.182l-2.573 2.175c-.324.257-.315.68 0 .946l2.573 2.192a.807.807 0 00.498.174z",
};

pub(super) const LYRICS: Icon = Icon {
    name: "lyrics",
    view: (64.0, 64.0),
    width: 17.0,
    mirrored: false,
    path: "M18.53 62.724c1.764 0 3.115-.81 5.257-2.707l9.816-8.638h16.62c8.72 0 13.777-5.152 13.777-13.777V15.053c0-8.625-5.056-13.777-13.777-13.777H13.777C5.057 1.276 0 6.42 0 15.053v22.549c0 8.633 5.27 13.777 13.456 13.777h1.016v6.793c0 2.812 1.511 4.552 4.057 4.552zm1.57-7.16v-8.11c0-1.81-.805-2.485-2.486-2.485h-3.55c-5.165 0-7.654-2.603-7.654-7.654V15.34c0-5.033 2.489-7.632 7.654-7.632h35.872c5.149 0 7.654 2.599 7.654 7.632v21.975c0 5.051-2.505 7.654-7.654 7.654H33.188c-1.835 0-2.702.33-4.012 1.65zm-2.212-32.177c0 3.398 2.156 5.936 5.388 5.936 1.361 0 2.592-.302 3.372-1.263h.385c-.868 2.231-3 3.845-5.303 4.4-.95.243-1.327.737-1.327 1.425 0 .8.658 1.36 1.51 1.36 3.174 0 8.8-3.775 8.8-10.6 0-4.138-2.602-7.336-6.588-7.336-3.576 0-6.237 2.518-6.237 6.078m15.663 0c0 3.398 2.134 5.936 5.387 5.936 1.34 0 2.593-.302 3.373-1.263h.39c-.865 2.231-3.023 3.845-5.308 4.4-.947.243-1.327.737-1.327 1.425 0 .8.636 1.36 1.51 1.36 3.178 0 8.779-3.775 8.779-10.6 0-4.138-2.577-7.336-6.567-7.336-3.577 0-6.237 2.518-6.237 6.078",
};

impl Icon {
    /// White pixels whose alpha is the coverage of the path, `width` wide.
    fn rasterize(&self, width: u32) -> (u32, u32, Vec<u8>) {
        let scale = width as f32 / self.view.0;
        let height = (self.view.1 * scale).ceil() as u32;
        let transform = if self.mirrored {
            Transform::scale(-scale, scale).then_translate(width as f32, 0.0)
        } else {
            Transform::scale(scale, scale)
        };
        let mut coverage = vec![0u8; (width * height) as usize];
        Mask::new(self.path)
            .size(width, height)
            .transform(Some(transform))
            .style(Fill::NonZero)
            .render_into(&mut coverage, None);
        let pixels = coverage
            .iter()
            .flat_map(|&alpha| [255, 255, 255, alpha])
            .collect();
        (width, height, pixels)
    }

    /// Draws it centred on `center`, one texel to each pixel of the screen.
    pub(super) fn draw(&self, ui: &mut Ui, center: Vec2, color: Color) {
        let density = ui.ctx.pixels_per_point.max(0.5);
        let wanted = (self.width * density).round().max(1.0) as u32;
        let key = crate::glyphs::image_key(("player-icon", self.name, wanted));
        let (image, height) = match ui.ctx.try_get::<(ImageId, u32)>(key) {
            Some(stored) => stored,
            None => {
                let (width, height, pixels) = self.rasterize(wanted);
                (ui.ctx.add_image(width, height, pixels), height)
            }
        };
        ui.ctx.set(key, (image, height));
        let size = vec2(wanted as f32, height as f32) / density;
        // A corner between two pixels would blur every edge.
        let corner = center - size * 0.5;
        let x = (corner.x * density).round() / density;
        let y = (corner.y * density).round() / density;
        ui.painter().image(
            rect(x, y, size.x, size.y),
            Corner::Radius(0.0),
            image,
            rect(0.0, 0.0, 1.0, 1.0),
            color,
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The paths are read whole: the ink reaches where the drawing ends.
    #[test]
    fn every_icon_covers_its_shape() {
        for icon in [
            NEXT, PREVIOUS, PLAY, PAUSE, SHUFFLE, REPEAT, REPEAT_ONE, LYRICS,
        ] {
            let (width, height, pixels) = icon.rasterize(128);
            let inked = |columns: std::ops::Range<u32>, rows: std::ops::Range<u32>| {
                rows.clone().any(|y| {
                    columns
                        .clone()
                        .any(|x| pixels[((y * width + x) * 4 + 3) as usize] > 128)
                })
            };
            for half_x in [0..width / 2, width / 2..width] {
                for half_y in [0..height / 2, height / 2..height] {
                    assert!(inked(half_x.clone(), half_y), "{}", icon.name);
                }
            }
        }
    }
}
