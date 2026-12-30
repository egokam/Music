//! Liquid Glass design tokens and responsive layout metrics.
//!
//! Colors used by genres belong to the content layer. Interface state uses
//! `SYSTEM_BLUE`, replaced by the color of the song while one is in the player,
//! and raised glass is tinted with it too (see `song_tone`).

use rust_glass::prelude::*;

pub mod colors {
    use super::Color;

    pub const SYSTEM_BLUE: Color = Color::hex(0x007AFF);
    pub const DANGER: Color = Color::hex(0xFF3B30);

    pub const GLASS_LIGHT: Color = Color::rgba(1.0, 1.0, 1.0, 0.55);
    pub const GLASS_DARK: Color = Color::rgba(30.0 / 255.0, 30.0 / 255.0, 32.0 / 255.0, 0.45);
    pub const GLASS_CONTROL: Color = Color::rgba(120.0 / 255.0, 120.0 / 255.0, 128.0 / 255.0, 0.24);
    pub const GLASS_LENS: Color = Color::rgba(1.0, 1.0, 1.0, 0.75);
    pub const GLASS_DIVIDER: Color = Color::rgba(60.0 / 255.0, 60.0 / 255.0, 67.0 / 255.0, 0.18);

    pub const CANVAS: Color = Color::hex(0xFFFFFF);
    pub const CANVAS_DARK: Color = Color::hex(0x1C1C1E);
    pub const CANVAS_GROUPED: Color = Color::hex(0xF2F2F7);
    pub const CANVAS_GROUPED_DARK: Color = Color::hex(0x2C2C2E);
    pub const ACTION_BLACK: Color = Color::hex(0x000000);

    pub const LABEL: Color = Color::hex(0x000000);
    pub const LABEL_DARK: Color = Color::hex(0xFFFFFF);
    pub const LABEL_SECONDARY: Color = Color::rgba(60.0 / 255.0, 60.0 / 255.0, 67.0 / 255.0, 0.60);
    pub const LABEL_SECONDARY_DARK: Color = Color::rgba(1.0, 1.0, 1.0, 0.62);
    pub const LABEL_ON_COLOR: Color = Color::hex(0xFFFFFF);

    // Window frame and sidebar.
    pub const SIDEBAR: Color = Color::hex(0xE8E8ED);
    pub const SIDEBAR_DARK: Color = Color::hex(0x2A2A2E);
    pub const SEPARATOR: Color = Color::hex(0xD1D1D6);
    pub const SEPARATOR_DARK: Color = Color::hex(0x3A3A3E);
    pub const SELECTION: Color = Color::hex(0xD6D6DC);
    pub const SELECTION_DARK: Color = Color::hex(0x45454B);
    pub const TEXT: Color = Color::hex(0x202027);
    pub const TEXT_SECONDARY: Color = Color::hex(0x777780);

    // Content palette: never use these values for interface state.
    pub const CONTENT_YELLOW: Color = Color::hex(0xE6B800);
    pub const CONTENT_OLIVE: Color = Color::hex(0xC9C000);
    pub const CONTENT_PINK: Color = Color::hex(0xF0507F);
    pub const CONTENT_BLUE: Color = Color::hex(0x5B86F0);
    pub const CONTENT_ORANGE: Color = Color::hex(0xE08A1E);
    pub const CONTENT_GREEN: Color = Color::hex(0x10C070);
    pub const CONTENT_CORAL: Color = Color::hex(0xEA5A3C);
    pub const CONTENT_MAGENTA: Color = Color::hex(0xE8308A);
    pub const CONTENT_PURPLE: Color = Color::hex(0x8C6EE0);

    pub fn label(dark: bool) -> Color {
        crate::song_tone::text(if dark { LABEL_DARK } else { LABEL })
    }

    pub fn secondary(dark: bool) -> Color {
        crate::song_tone::text(if dark {
            LABEL_SECONDARY_DARK
        } else {
            LABEL_SECONDARY
        })
    }

    pub fn canvas(dark: bool) -> Color {
        crate::song_tone::surface(if dark { CANVAS_DARK } else { CANVAS })
    }

    pub fn grouped(dark: bool) -> Color {
        crate::song_tone::surface(if dark {
            CANVAS_GROUPED_DARK
        } else {
            CANVAS_GROUPED
        })
    }
}

pub mod spacing {
    pub const XS: f32 = 4.0;
    pub const SM: f32 = 8.0;
    pub const MD: f32 = 12.0;
    pub const LG: f32 = 16.0;
    pub const XL: f32 = 20.0;
    pub const XXL: f32 = 32.0;
}

pub mod rounded {
    pub const TILE: f32 = 20.0;
    pub const COVER: f32 = 10.0;
    pub const SMALL_COVER: f32 = 6.0;
}

pub mod typography {
    pub const TITLE_LARGE: f32 = 34.0;
    pub const TITLE_ALBUM: f32 = 28.0;
    pub const SUBTITLE: f32 = 22.0;
    pub const TILE_LABEL: f32 = 20.0;
    pub const META: f32 = 14.0;
    pub const BODY: f32 = 17.0;
    pub const BUTTON: f32 = 22.0;
}

pub fn regular(dark: bool) -> Material {
    Material {
        blur: 24.0,
        saturation: 1.8,
        refraction: 24.0,
        depth: 20.0,
        shadow: 0.12,
        shadow_radius: 32.0,
        shadow_y: 8.0,
        tint: Some(if dark {
            colors::GLASS_DARK
        } else {
            colors::GLASS_LIGHT
        }),
        ..Material::REGULAR
    }
}

/// `regular` for buttons and the other controls, in the color of the song.
pub fn button(dark: bool) -> Material {
    let glass = regular(dark);
    Material {
        tint: glass.tint.map(|tint| crate::song_tone::button(tint, dark)),
        ..glass
    }
}

pub fn raised(dark: bool) -> Material {
    Material {
        blur: 30.0,
        saturation: 1.8,
        refraction: 28.0,
        depth: 24.0,
        shadow: 0.12,
        shadow_radius: 32.0,
        shadow_y: 8.0,
        // Menus, dialogs, toasts and tooltips take the color of the song.
        tint: Some(crate::song_tone::glass(
            if dark {
                colors::GLASS_DARK
            } else {
                colors::GLASS_LIGHT
            },
            dark,
        )),
        ..Material::THICK
    }
}

pub fn control() -> Material {
    Material {
        blur: 20.0,
        saturation: 1.8,
        tint: Some(crate::song_tone::accent(colors::GLASS_CONTROL)),
        ..Material::CLEAR
    }
}

pub fn lens() -> Material {
    Material {
        blur: 24.0,
        saturation: 1.8,
        magnify: 1.08,
        tint: Some(colors::GLASS_LENS),
        ..Material::LENS
    }
}

/// Width of the sidebar; its separator sits right after it.
pub const SIDEBAR_WIDTH: f32 = 240.0;

#[derive(Debug, Clone, Copy)]
pub struct Metrics {
    pub compact: bool,
    pub sidebar: bool,
    pub content_x: f32,
    pub content_width: f32,
    pub player_x: f32,
    pub player_y: f32,
    pub player_width: f32,
    pub player_height: f32,
    pub tab_y: f32,
    pub bottom_inset: f32,
}

impl Metrics {
    pub fn new(width: f32, height: f32) -> Self {
        let compact = width < 900.0;
        let sidebar = !compact;
        let content_x = if sidebar {
            SIDEBAR_WIDTH + 28.0
        } else {
            spacing::XL
        };
        let right = spacing::XL;
        let content_width = (width - content_x - right).max(0.0);
        let player_height = if compact { 64.0 } else { 72.0 };
        let player_width = if compact {
            (width - 16.0).max(0.0)
        } else {
            content_width.min(1040.0)
        };
        let player_x = if compact {
            spacing::SM
        } else {
            content_x + (content_width - player_width) * 0.5
        };
        let player_y = if compact {
            (height - 148.0).max(80.0)
        } else {
            (height - player_height - spacing::LG).max(80.0)
        };
        let tab_y = (height - 76.0).max(0.0);
        let bottom_inset = if compact { 166.0 } else { 120.0 };
        Self {
            compact,
            sidebar,
            content_x,
            content_width,
            player_x,
            player_y,
            player_width,
            player_height,
            tab_y,
            bottom_inset,
        }
    }

    pub fn genre_columns(self) -> usize {
        if self.content_width >= 1080.0 {
            4
        } else if self.content_width >= 640.0 {
            3
        } else {
            2
        }
    }

    pub fn album_columns(self) -> usize {
        if self.content_width >= 1180.0 {
            5
        } else if self.content_width >= 900.0 {
            4
        } else if self.content_width >= 560.0 {
            3
        } else {
            2
        }
    }
}

#[cfg(test)]
mod tests {
    use super::Metrics;

    #[test]
    fn compact_layout_stacks_player_above_tabs() {
        let metrics = Metrics::new(390.0, 844.0);
        assert!(metrics.compact);
        assert_eq!(metrics.genre_columns(), 2);
        assert!(metrics.player_y + metrics.player_height <= metrics.tab_y);
        assert_eq!(metrics.player_x, 8.0);
    }

    #[test]
    fn wide_layout_centers_a_narrower_player() {
        let metrics = Metrics::new(1440.0, 900.0);
        assert!(metrics.sidebar);
        assert!(metrics.player_width <= 1040.0);
        assert!(metrics.player_x >= metrics.content_x);
        assert_eq!(metrics.album_columns(), 4);
    }
}
