//! The choice between light and dark, with a small MacBook for each, and the
//! colors the welcome takes from it.

use std::cell::Cell;

use rust_glass::accessibility::Role;
use rust_glass::context::Cursor;
use rust_glass::geometry::smoothstep;
use rust_glass::paint::Painter;
use rust_glass::prelude::*;

use super::describe;
use super::texts::Language;
use crate::theme::colors;
use crate::Appearance;

thread_local! {
    static DARKNESS: Cell<f32> = const { Cell::new(0.0) };
}

/// Sets how dark the screens of this frame are, from 0 to 1.
pub(super) fn set_darkness(darkness: f32) {
    DARKNESS.set(darkness);
}

fn shade(light: u32, dark: u32) -> Color {
    Color::hex(light).lerp(Color::hex(dark), DARKNESS.get())
}

pub(super) fn page() -> Color {
    shade(0xFFFFFF, 0x000000)
}
pub(super) fn cell() -> Color {
    shade(0xF2F2F7, 0x1C1C1E)
}
pub(super) fn cell_pressed() -> Color {
    shade(0xD9D9DE, 0x3A3A3C)
}
pub(super) fn line() -> Color {
    shade(0xDCDCE0, 0x38383A)
}
pub(super) fn text() -> Color {
    shade(0x000000, 0xFFFFFF)
}
pub(super) fn secondary() -> Color {
    shade(0x6C6C72, 0x98989F)
}
pub(super) fn disabled() -> Color {
    shade(0xA9A9AE, 0x5E5E63)
}

/// Pixels of the wallpaper on the screen of a MacBook.
const PIXELS: (u32, u32) = (512, 320);
/// Largest width of a MacBook, in points, and its height for that width.
const MACBOOK: f32 = 216.0;
const TALL: f32 = 0.6;

/// The color of the wallpaper at `x` from 0 to 1 and `y` from 0 downwards.
fn scene(x: f32, y: f32, dark: bool) -> Color {
    let pick = |light: u32, night: u32| Color::hex(if dark { night } else { light });
    // One inside the circle, zero outside, with a soft edge.
    let inside = |cx: f32, cy: f32, radius: f32| {
        let distance = (x - cx).hypot(y - cy);
        1.0 - smoothstep(radius - 0.006, radius + 0.006, distance)
    };
    let mut color = pick(0xEE6A67, 0x12080C).lerp(
        pick(0xEDA04C, 0x4E1724),
        smoothstep(0.1, 1.0, x * 0.7 + 0.5 - y * 0.6),
    );
    color = color.lerp(pick(0xF3A690, 0x070507), smoothstep(0.7, 1.7, y));
    let disc = pick(0x4A5A5C, 0x77707C).lerp(pick(0x2A3B40, 0x1D1820), smoothstep(0.1, 0.9, y));
    color = color.lerp(pick(0x3FB6B0, 0x3A141C), inside(1.12, 0.52, 0.66));
    color = color.lerp(disc, inside(1.08, 0.42, 0.62));
    color = color.lerp(pick(0x37B3AE, 0x260E14), inside(1.32, 1.86, 1.24));
    let hill = pick(0x12384A, 0x0B090C).lerp(pick(0x04121C, 0x020203), smoothstep(0.9, 1.9, y));
    color.lerp(hill, inside(1.36, 1.92, 1.22))
}

fn wallpaper(dark: bool) -> Vec<u8> {
    let (width, height) = PIXELS;
    let mut pixels = Vec::with_capacity((width * height * 4) as usize);
    for y in 0..height {
        for x in 0..width {
            let scale = width as f32;
            let (u, v) = (x as f32 / scale, y as f32 / scale);
            let color = scene(u * 1.3 - 0.2, v * 1.3 + 0.3, dark);
            pixels.extend([color.r, color.g, color.b].map(|c| (c * 255.0).round() as u8));
            pixels.push(255);
        }
    }
    pixels
}

fn image(ctx: &mut Context, dark: bool) -> ImageId {
    let key = crate::glyphs::image_key(("welcome-macbook", dark));
    let image = match ctx.try_get(key) {
        Some(image) => image,
        None => ctx.add_image(PIXELS.0, PIXELS.1, wallpaper(dark)),
    };
    ctx.set(key, image);
    image
}

/// This app in its window, on the wallpaper.
fn desktop(painter: &mut Painter, screen: Rect, image: ImageId, dark: bool) {
    let pick = |light: u32, night: u32| Color::hex(if dark { night } else { light });
    painter.image(screen, 0.0, image, rect(0.0, 0.0, 1.0, 1.0), Color::WHITE);
    let unit = screen.width() / 100.0;
    let at = |x: f32, y: f32, width: f32, height: f32| {
        let corner = screen.min + vec2(x, y) * unit;
        rect(corner.x, corner.y, width * unit, height * unit)
    };
    let bar = if dark {
        Color::black(0.3)
    } else {
        Color::white(0.4)
    };
    painter.fill(at(0.0, 0.0, 100.0, 3.6), 0.0, bar);

    let window = at(12.0, 9.0, 76.0, 46.0);
    let radius = 2.4 * unit;
    painter.shadow(window, radius, 3.0 * unit, Color::black(0.35));
    painter.fill(window, radius, pick(0xFFFFFF, 0x1E1E20));
    let inside = painter.add_mask(window, radius, false, Default::default());
    painter.with_mask(inside, |painter| {
        painter.fill(at(12.0, 9.0, 19.0, 46.0), 0.0, pick(0xE8E8ED, 0x2C2C30));
        for (index, color) in [0xFF5F57, 0xFEBC2E, 0x28C840].into_iter().enumerate() {
            let dot = at(14.0 + index as f32 * 2.8, 11.0, 1.8, 1.8);
            painter.fill(dot, Corner::Capsule, Color::hex(color));
        }
        for row in 0..6 {
            let color = if row == 0 {
                Color::hex(0xFA2D48)
            } else {
                pick(0xC2C2C9, 0x5A5A60)
            };
            let width = [12.0, 9.0, 11.0, 8.0, 12.0, 10.0][row];
            let line = at(14.5, 17.0 + row as f32 * 4.6, width, 1.7);
            painter.fill(line, Corner::Capsule, color);
        }
        painter.fill(
            at(34.0, 13.0, 17.0, 2.8),
            Corner::Capsule,
            pick(0x202027, 0xF2F2F4),
        );
        let covers = [
            (0xFF6B6B, 0xF9A34F),
            (0x5B7CFA, 0x9B5DE5),
            (0x2BB5A8, 0x7BD88F),
            (0xF0569A, 0xFB8B6B),
        ];
        for (index, (from, to)) in covers.into_iter().enumerate() {
            let x = 34.0 + index as f32 * 13.0;
            painter.gradient(
                at(x, 19.0, 11.0, 11.0),
                1.2 * unit,
                Color::hex(from),
                Color::hex(to),
                vec2(1.0, 1.0),
            );
            for (y, width) in [(31.8, 8.5), (34.6, 6.0)] {
                let line = at(x, y, width, 1.5);
                painter.fill(line, Corner::Capsule, pick(0xD5D5DA, 0x4A4A4F));
            }
        }
        let player = at(36.0, 44.5, 46.0, 7.0);
        painter.shadow(player, Corner::Capsule, 1.2 * unit, Color::black(0.16));
        painter.fill(player, Corner::Capsule, pick(0xF7F7F9, 0x38383C));
        for index in 0..3 {
            let dot = at(39.0 + index as f32 * 3.6, 46.9, 2.2, 2.2);
            painter.fill(dot, Corner::Capsule, pick(0x6C6C72, 0xD0D0D4));
        }
        let progress = at(53.0, 47.3, 24.0, 1.4);
        painter.fill(progress, Corner::Capsule, pick(0xD5D5DA, 0x5A5A60));
        painter.fill(
            at(53.0, 47.3, 10.0, 1.4),
            Corner::Capsule,
            Color::hex(0xFA2D48),
        );
    });
}

/// An open MacBook, light from the left edge up to `split` and dark after it.
fn macbook(ui: &mut Ui, area: Rect, split: f32) {
    let images = [image(ui.ctx, false), image(ui.ctx, true)];
    let density = ui.ctx.pixels_per_point;
    let unit = area.width() / 100.0;
    let lid = rect(
        area.min.x + 9.0 * unit,
        area.min.y,
        82.0 * unit,
        55.0 * unit,
    );
    let mut painter = ui.painter();
    painter.fill(lid, 3.2 * unit, Color::hex(0x0B0B0D));
    // The metal edge, which also sets it apart from a dark page.
    painter.stroke(
        lid.shrink(0.25 * unit),
        3.2 * unit,
        0.6 * unit,
        Color::hex(0x85868B),
    );
    let screen = Rect {
        min: lid.min + vec2(1.8, 1.8) * unit,
        max: lid.max - vec2(1.8, 2.6) * unit,
    };
    let glass = painter.add_mask(screen, 1.7 * unit, false, Default::default());
    painter.with_mask(glass, |painter| {
        // The dark half continues under the light one, so no gap shows.
        if split < 1.0 {
            desktop(painter, screen, images[1], true);
        }
        if split > 0.0 {
            let middle = screen.min.x + screen.width() * split;
            let light = Rect {
                min: screen.min - vec2(2.0, 2.0),
                max: vec2((middle * density).round() / density, screen.max.y + 2.0),
            };
            let light = if split < 1.0 {
                light
            } else {
                screen.expand(2.0)
            };
            let half = painter.add_mask(light, 0.0, false, Default::default());
            painter.with_mask(half, |painter| {
                desktop(painter, screen, images[0], false);
            });
        }
    });
    let notch = rect(
        screen.center().x - 4.5 * unit,
        screen.min.y - 0.6 * unit,
        9.0 * unit,
        2.9 * unit,
    );
    painter.fill(notch, 0.9 * unit, Color::hex(0x0B0B0D));

    // The base, seen from the front, with the recess that opens it.
    let base = rect(area.min.x, lid.max.y - 0.4 * unit, area.width(), 3.8 * unit);
    painter.shadow(
        base.translate(vec2(0.0, 1.2 * unit)),
        1.8 * unit,
        1.6 * unit,
        Color::black(0.22),
    );
    painter.gradient(
        base,
        1.8 * unit,
        Color::hex(0xDADBDF),
        Color::hex(0x8E8F95),
        vec2(0.0, 1.0),
    );
    painter.fill(
        rect(base.min.x, base.min.y, base.width(), 1.7 * unit),
        0.4 * unit,
        Color::hex(0xD3D4D8),
    );
    painter.fill(
        rect(
            base.center().x - 7.5 * unit,
            base.min.y,
            15.0 * unit,
            1.5 * unit,
        ),
        0.7 * unit,
        Color::hex(0xA2A3A9),
    );
}

/// The MacBooks side by side. Returns the appearance that was clicked.
pub(super) fn choices(ui: &mut Ui, texts: &Language, current: Appearance) -> Option<Appearance> {
    let mut options = vec![
        (Appearance::Light, texts.light, 1.0),
        (Appearance::Dark, texts.dark, 0.0),
    ];
    // Only Windows tells which one it uses.
    if cfg!(any(windows, test)) {
        options.push((Appearance::System, texts.auto, 0.5));
    }
    let count = options.len() as f32;
    let gap = (ui.available_width() * 0.04).min(22.0);
    let width = ((ui.available_width() - gap * (count - 1.0)) / count).min(MACBOOK);
    let row = ui.allocate(vec2(ui.available_width(), width * TALL + 66.0));
    let left = row.center().x - (width * count + gap * (count - 1.0)) * 0.5;
    let mut chosen = None;
    for (index, (appearance, label, split)) in options.into_iter().enumerate() {
        let x = left + index as f32 * (width + gap);
        let column = rect(x, row.min.y, width, row.height());
        let id = ui.make_id(("appearance", index));
        let response = ui.interact(id, column, Sense::Click);
        ui.ctx.focusable(id);
        describe(ui, id, Role::RadioButton, column, label);
        if response.hovered {
            ui.ctx.cursor = Cursor::Pointer;
        }
        macbook(ui, rect(x, row.min.y, width, width * TALL), split);

        let name = ui.layout_text(label, &TextStyle::new(15.0).weight(Weight::Medium));
        let line = rect(
            x - gap * 0.5,
            row.min.y + width * TALL + 10.0,
            width + gap,
            20.0,
        );
        ui.painter().text_centered(line, &name, text(), 1.0);

        let on = current == appearance;
        let on = ui.ctx.animate_bool(id.with("on"), on, Tuning::SNAP);
        let mark =
            Rect::from_center_size(vec2(column.center().x, line.max.y + 18.0), vec2(22.0, 22.0));
        let mut painter = ui.painter();
        painter.stroke(
            mark.shrink(1.0),
            Corner::Capsule,
            1.5,
            disabled().fade(1.0 - on),
        );
        painter.fill(mark, Corner::Capsule, colors::SYSTEM_BLUE.fade(on));
        painter.icon(mark.center(), 14.0, Icon::Check, Color::white(on));
        ui.focus_ring(id, column.expand(4.0), 14.0);
        if response.clicked {
            chosen = Some(appearance);
        }
    }
    chosen
}
