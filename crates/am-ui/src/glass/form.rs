//! What the forms about a song share: the cover to click, its fields and the
//! columns they stand in.

use crate::lang::{fill, tr};
use rust_glass::prelude::*;

use crate::theme::colors;
use crate::widgets;

const RADIUS: f32 = 10.0;
pub(super) const FIELD: f32 = 40.0;
/// Between two fields, across and down.
pub(super) const GAP: f32 = 12.0;

/// A text field under its name.
pub(super) fn field(ui: &mut Ui, label: &str, value: &mut String, hint: &str) -> Response {
    let ink = ui.surface.text_color();
    let width = ui.available_width();
    let spacing = std::mem::replace(&mut ui.spacing, 5.0);
    if !label.is_empty() {
        let line = ui.allocate(vec2(width, 16.0));
        let soft = ui.surface.secondary_color();
        widgets::text(ui, line.min, label, 12.5, Weight::Medium, soft);
    }
    let height = std::mem::replace(&mut ui.ctx.theme.control_height, FIELD);
    let response = ui.add(
        TextEdit::new(value)
            .hint(hint)
            .flat(Corner::Radius(RADIUS), ink.alpha(0.08))
            .width(width),
    );
    ui.ctx.theme.control_height = height;
    ui.spacing = spacing;
    response
}

/// A field for a number: anything else typed in it is left out.
pub(super) fn number(ui: &mut Ui, label: &str, value: &mut String, digits: usize) -> Response {
    let response = field(ui, label, value, "");
    value.retain(|c| c.is_ascii_digit());
    value.truncate(digits);
    response
}

/// Splits the width in columns as wide as `shares` say.
pub(super) fn columns(ui: &mut Ui, key: &str, shares: &[f32], mut f: impl FnMut(&mut Ui, usize)) {
    let start = ui.next_pos();
    let room = ui.available_width() - GAP * (shares.len() as f32 - 1.0);
    let total: f32 = shares.iter().sum();
    let (mut x, mut height) = (start.x, 0.0_f32);
    for (index, share) in shares.iter().enumerate() {
        let width = room * share / total;
        let area = Rect {
            min: vec2(x, start.y),
            max: vec2(x + width, ui.max_rect.max.y),
        };
        let (_, used) = ui.in_rect_sized((key, index), area, |ui| {
            ui.spacing = GAP;
            f(ui, index);
        });
        height = height.max(used.y);
        x += width + GAP;
    }
    let width = ui.available_width();
    ui.allocate(vec2(width, height));
}

/// The cover of the song, which opens the choice of another when clicked.
pub(super) fn cover(ui: &mut Ui, area: Rect, image: Option<ImageId>, dark: bool) -> bool {
    cover_of(ui, area, image.as_slice(), dark)
}

/// `cover` made of several pictures: four of them share the square.
pub(super) fn cover_of(ui: &mut Ui, area: Rect, images: &[ImageId], dark: bool) -> bool {
    let id = ui.make_id("form-cover");
    let response = ui.interact(id, area, Sense::Click);
    ui.ctx.focusable(id);
    ui.ctx.access_label(id, tr("Choose the cover"));
    if response.hovered {
        ui.ctx.cursor = rust_glass::context::Cursor::Pointer;
    }
    let hover = ui
        .ctx
        .animate_bool(id.with("hover"), response.hovered, Tuning::SNAP);
    let hover = hover.clamp(0.0, 1.0);
    let corner = Corner::Radius(14.0);
    let center = area.center();
    if !images.is_empty() {
        ui.painter().shadow(
            area.translate(vec2(0.0, 6.0)),
            corner,
            14.0,
            Color::black(0.22),
        );
        if images.len() < 4 {
            widgets::cover(ui, area, Some(images[0]), 14.0, dark);
        } else {
            let half = area.width() * 0.5;
            for (index, image) in images.iter().take(4).enumerate() {
                let at = vec2((index % 2) as f32 * half, (index / 2) as f32 * half);
                let place = Rect::from_min_size(area.min + at, vec2(half - 1.0, half - 1.0));
                widgets::cover(ui, place, Some(*image), 8.0, dark);
            }
        }
        ui.painter().fill(area, corner, Color::black(0.45 * hover));
        let light = Color::white(hover);
        ui.painter()
            .icon(center - vec2(0.0, 12.0), 30.0, Icon::Camera, light);
        centred(
            ui,
            center + vec2(0.0, 18.0),
            tr("Change Cover"),
            13.5,
            light,
        );
        // Without the pointer on it, a small sign that it can be changed.
        let badge = area.max - vec2(24.0, 24.0);
        let disc = Rect::from_center_size(badge, vec2(32.0, 32.0));
        let shown = 1.0 - hover;
        ui.painter()
            .fill(disc, Corner::Capsule, Color::black(0.55 * shown));
        ui.painter()
            .icon(badge, 17.0, Icon::Camera, Color::white(shown));
    } else {
        let ink = ui.surface.text_color();
        ui.painter()
            .fill(area, corner, ink.alpha(0.06 + 0.05 * hover));
        ui.painter()
            .stroke(area, corner, 1.0, ink.alpha(0.16 + 0.2 * hover));
        let soft = ui.surface.secondary_color();
        ui.painter()
            .icon(center - vec2(0.0, 14.0), 38.0, Icon::Photo, soft);
        centred(ui, center + vec2(0.0, 22.0), tr("Choose Cover"), 14.0, ink);
        centred(
            ui,
            center + vec2(0.0, 42.0),
            tr("or drop a picture"),
            12.0,
            soft,
        );
    }
    ui.focus_ring(id, area, corner);
    response.clicked()
}

pub(super) fn centred(ui: &mut Ui, center: Vec2, text: &str, size: f32, color: Color) {
    let text = ui.layout_text(text, &TextStyle::new(size).weight(Weight::Semibold));
    ui.painter().text(center - text.size * 0.5, &text, color);
}

/// Words that act when clicked, as wide as they are.
pub(super) fn link(ui: &mut Ui, text: &str) -> bool {
    let layout = ui.layout_text(text, &TextStyle::new(13.0).weight(Weight::Semibold));
    let area = ui.allocate(layout.size + vec2(0.0, 6.0));
    let id = ui.make_id(("form-link", text));
    let response = ui.interact(id, area, Sense::Click);
    ui.ctx.focusable(id);
    ui.ctx.access_label(id, text);
    let ink = ui.surface.text_color();
    if response.hovered {
        ui.ctx.cursor = rust_glass::context::Cursor::Pointer;
        let line = rect(area.min.x, area.max.y - 3.0, layout.size.x, 1.0);
        ui.painter().fill(line, 0.0, ink.alpha(0.6));
    }
    ui.painter().text(area.min + vec2(0.0, 2.0), &layout, ink);
    ui.focus_ring(id, area, Corner::Radius(4.0));
    response.clicked()
}

/// One of several choices, of which one is `on`.
pub(super) fn option(ui: &mut Ui, icon: Icon, title: &str, text: &str, on: bool) -> bool {
    let width = ui.available_width();
    let area = ui.allocate(vec2(width, 64.0));
    let id = ui.make_id(("form-option", title));
    let response = ui.interact(id, area, Sense::Click);
    ui.ctx.focusable(id);
    ui.ctx.access_label(id, title);
    if response.hovered {
        ui.ctx.cursor = rust_glass::context::Cursor::Pointer;
    }
    let lit = ui
        .ctx
        .animate_bool(id.with("on"), on, Tuning::SNAP)
        .clamp(0.0, 1.0);
    let hover = ui
        .ctx
        .animate_bool(id.with("hover"), response.hovered, Tuning::SNAP);
    let hover = hover.clamp(0.0, 1.0);
    let (ink, soft) = (ui.surface.text_color(), ui.surface.secondary_color());
    let corner = Corner::Radius(14.0);
    let middle = area.center().y;
    ui.painter()
        .fill(area, corner, ink.alpha(0.05 + 0.03 * hover + 0.06 * lit));
    ui.painter()
        .stroke(area, corner, 1.0 + 0.5 * lit, ink.alpha(0.1 + 0.7 * lit));
    ui.painter()
        .icon(vec2(area.min.x + 28.0, middle), 22.0, icon, ink);
    let left = area.min.x + 52.0;
    let title = widgets::fitted(title, width - 96.0, 15.0);
    let text = widgets::fitted(text, width - 96.0, 12.5);
    widgets::text(
        ui,
        vec2(left, middle - 19.0),
        &title,
        15.0,
        Weight::Semibold,
        ink,
    );
    widgets::text(
        ui,
        vec2(left, middle + 3.0),
        &text,
        12.5,
        Weight::Regular,
        soft,
    );
    let sign = vec2(area.max.x - 24.0, middle);
    ui.painter().icon(sign, 18.0, Icon::Check, ink.alpha(lit));
    ui.focus_ring(id, area, corner);
    response.clicked()
}

/// Five stars; a click on the last lit one takes them all away.
pub(super) fn stars(ui: &mut Ui, rating: &mut u8) {
    const STEP: f32 = 28.0;
    let area = ui.allocate(vec2(STEP * 5.0, FIELD));
    let ink = ui.surface.text_color();
    let lit = colors::label(ui.ctx.theme.dark);
    for star in 1..=5_u8 {
        let x = area.min.x + STEP * f32::from(star - 1);
        let place = rect(x, area.min.y, STEP, FIELD);
        let id = ui.make_id(("form-star", star));
        let response = ui.interact(id, place, Sense::Click);
        ui.ctx.focusable(id);
        ui.ctx.access_label(id, fill("{0} stars", &[&star]));
        if response.hovered {
            ui.ctx.cursor = rust_glass::context::Cursor::Pointer;
        }
        let color = if star <= *rating {
            lit
        } else if response.hovered {
            ink.alpha(0.4)
        } else {
            ink.alpha(0.18)
        };
        ui.painter()
            .icon(vec2(x + 12.0, place.center().y), 22.0, Icon::Star, color);
        ui.focus_ring(id, place, Corner::Radius(8.0));
        if response.clicked() {
            *rating = if *rating == star { 0 } else { star };
        }
    }
}
