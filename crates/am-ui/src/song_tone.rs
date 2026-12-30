//! Interface colors taken from the cover of the song in the player. With no
//! song every function returns the default it was given.

use std::cell::Cell;

use rust_glass::prelude::Color;

#[derive(Clone, Copy)]
struct Tone {
    color: Color,
    /// From 0 (default colors) to 1 (the colors of the song).
    strength: f32,
    dark: bool,
}

thread_local! {
    static TONE: Cell<Tone> = const {
        Cell::new(Tone { color: Color::WHITE, strength: 0.0, dark: true })
    };
}

/// Sets the tone for the frame being drawn.
pub fn set(color: Color, strength: f32, dark: bool) {
    TONE.set(Tone {
        color,
        strength: strength.clamp(0.0, 1.0),
        dark,
    });
}

/// Changes the surface the colors are read on, until the next frame.
pub fn set_dark(dark: bool) {
    TONE.set(Tone { dark, ..TONE.get() });
}

/// The color of the song, or `default` while there is none.
pub fn song(default: Color) -> Color {
    let tone = TONE.get();
    mix(default, tone.color, tone.strength)
}

/// How far the interface has moved from its default colors.
pub fn strength() -> f32 {
    TONE.get().strength
}

/// The dominant vivid color of a cover, or its average grey when it has none.
pub fn dominant(cover: &image::RgbaImage) -> Color {
    const BINS: usize = 24;
    let mut weight = [0.0_f32; BINS];
    let mut sum = [[0.0_f32; 3]; BINS];
    let mut total = [0.0_f32; 3];
    for pixel in cover.pixels() {
        let [r, g, b] = [pixel[0], pixel[1], pixel[2]].map(|c| f32::from(c) / 255.0);
        for (total, value) in total.iter_mut().zip([r, g, b]) {
            *total += value;
        }
        let (hue, saturation, value) = Color::rgb(r, g, b).to_hsv();
        if saturation < 0.2 || value < 0.2 {
            continue;
        }
        // The hue of a `Color` may be in turns or in degrees: fold either one.
        let turns = if hue > 1.0 { hue / 360.0 } else { hue };
        let bin = ((turns * BINS as f32) as usize).min(BINS - 1);
        let vivid = saturation * saturation * value;
        weight[bin] += vivid;
        for (sum, channel) in sum[bin].iter_mut().zip([r, g, b]) {
            *sum += channel * vivid;
        }
    }
    let pixels = (cover.width() * cover.height()).max(1) as f32;
    let best = (0..BINS)
        .max_by(|&a, &b| weight[a].total_cmp(&weight[b]))
        .unwrap_or(0);
    if weight[best] < pixels * 0.01 {
        let [r, g, b] = total.map(|c| c / pixels);
        let grey = 0.299 * r + 0.587 * g + 0.114 * b;
        return Color::gray(grey);
    }
    let [r, g, b] = sum[best].map(|c| c / weight[best]);
    Color::rgb(r, g, b)
}

/// The song color moved until its brightness is within `low..=high`.
fn within(color: Color, low: f32, high: f32) -> Color {
    let luma = color.luma();
    if luma < low {
        color.lerp(Color::WHITE, (low - luma) / (1.0 - luma).max(0.001))
    } else if luma > high {
        color.lerp(Color::BLACK, (luma - high) / luma)
    } else {
        color
    }
}

/// The page of an album: the color of its cover, deep or pale enough for white
/// or black text. The song in the player does not change it.
pub fn paper(color: Color, dark: bool) -> Color {
    if dark {
        within(color, 0.05, 0.15)
    } else {
        within(color, 0.86, 0.94)
    }
}

/// The song color readable as text or an icon on a dark or light surface.
fn readable(color: Color, dark: bool) -> Color {
    if dark {
        within(color, 0.68, 0.82)
    } else {
        within(color, 0.22, 0.36)
    }
}

fn mix(base: Color, toward: Color, amount: f32) -> Color {
    base.lerp(toward.alpha(base.a), amount)
}

/// For an accent: icons and text that stand out.
pub fn accent(default: Color) -> Color {
    let tone = TONE.get();
    mix(default, readable(tone.color, tone.dark), tone.strength)
}

/// For a filled control, dark enough to carry a white label.
pub fn fill(default: Color) -> Color {
    let tone = TONE.get();
    mix(default, within(tone.color, 0.3, 0.45), tone.strength)
}

/// For text and icons with a neutral default: a clear hint of the song.
pub fn text(default: Color) -> Color {
    let tone = TONE.get();
    let target = readable(tone.color, default.luma() > 0.5);
    mix(default, target, 0.4 * tone.strength)
}

/// For the tint of a glass panel: deep on dark glass and pale on light glass, so
/// its text stays readable. It keeps the opacity of `default`.
pub fn glass(default: Color, dark: bool) -> Color {
    let tone = TONE.get();
    let target = if dark {
        within(tone.color, 0.12, 0.2)
    } else {
        within(tone.color, 0.82, 0.9)
    };
    mix(default, target, 0.85 * tone.strength)
}

/// For the glass of buttons: the song shows clearly, and a white label on dark
/// glass or a black one on light glass stays readable.
pub fn button(default: Color, dark: bool) -> Color {
    let tone = TONE.get();
    let target = if dark {
        within(tone.color, 0.2, 0.32)
    } else {
        within(tone.color, 0.7, 0.8)
    };
    default.lerp(target.alpha(0.72), tone.strength)
}

/// For backgrounds, separators and highlights: a faint wash of the song.
pub fn surface(default: Color) -> Color {
    let tone = TONE.get();
    mix(default, tone.color, 0.14 * tone.strength)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cover(rgb: [u8; 3]) -> image::RgbaImage {
        image::RgbaImage::from_pixel(8, 8, image::Rgba([rgb[0], rgb[1], rgb[2], 255]))
    }

    #[test]
    fn glass_takes_the_song_and_keeps_its_opacity() {
        let default = Color::rgba(1.0, 1.0, 1.0, 0.55);
        set(Color::rgb(0.0, 0.0, 1.0), 1.0, false);
        let light = glass(default, false);
        assert!(light.b > light.r && light.luma() > 0.7);
        assert_eq!(light.a, default.a);
        let dark = glass(default, true);
        assert!(dark.b > dark.r && dark.luma() < 0.4);
    }

    #[test]
    fn buttons_show_the_song_and_carry_their_label() {
        for rgb in [[0, 0, 255], [255, 255, 0], [255, 255, 255], [150, 60, 200]] {
            set(dominant(&cover(rgb)), 1.0, true);
            assert!(button(Color::WHITE, true).luma() <= 0.33);
            assert!(button(Color::BLACK, false).luma() >= 0.68);
        }
        set(Color::rgb(0.0, 0.0, 1.0), 1.0, true);
        let blue = button(Color::gray(0.1), true);
        assert!(blue.b > blue.r + 0.2);
        set(Color::rgb(0.0, 0.0, 1.0), 0.0, true);
        assert_eq!(
            button(Color::WHITE, true).to_hex(),
            Color::WHITE.to_hex(),
            "without a song"
        );
    }

    #[test]
    fn the_page_of_an_album_carries_text() {
        for rgb in [[0, 0, 0], [255, 255, 255], [40, 60, 255], [255, 255, 0]] {
            let color = dominant(&cover(rgb));
            assert!(paper(color, true).luma() <= 0.16);
            assert!(paper(color, false).luma() >= 0.85);
        }
    }

    #[test]
    fn without_a_song_the_defaults_stay() {
        set(Color::rgb(1.0, 0.0, 0.0), 0.0, true);
        let default = Color::hex(0x007AFF);
        for color in [
            accent(default),
            fill(default),
            text(default),
            surface(default),
        ] {
            assert_eq!(color.to_hex(), default.to_hex());
        }
    }

    #[test]
    fn the_cover_color_is_found() {
        let red = dominant(&cover([200, 20, 20]));
        assert!(red.r > 0.7 && red.g < 0.2 && red.b < 0.2);
        let grey = dominant(&cover([90, 90, 90]));
        assert!((grey.r - grey.b).abs() < 0.01);
    }

    #[test]
    fn any_cover_stays_readable() {
        for rgb in [[0, 0, 0], [255, 255, 255], [0, 0, 255], [255, 255, 0]] {
            let color = dominant(&cover(rgb));
            set(color, 1.0, true);
            assert!(accent(Color::WHITE).luma() >= 0.66);
            assert!(fill(Color::WHITE).luma() <= 0.47);
            set(color, 1.0, false);
            assert!(accent(Color::WHITE).luma() <= 0.38);
        }
    }
}
