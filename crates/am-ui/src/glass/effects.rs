//! The panel of the player that turns a song into its "sped up" or "slowed"
//! self, with a room around it, while it plays.

use am_core::effect::{Effect, SavedEffect, MOST_EFFECTS};
use rust_glass::prelude::*;

use super::form::field;
use super::player::bare_button;
use super::GlassApp;
use crate::lang::tr;
use crate::song_sound::SoundMsg;
use crate::theme::colors;
use crate::{widgets, App, Message};

const WIDTH: f32 = 348.0;
const PILL: f32 = 34.0;
const GAP: f32 = 8.0;

/// The ones known from short videos.
pub(super) const KNOWN: [(&str, Effect); 6] = [
    ("Original", Effect::new(1.0, 0.0)),
    ("Reverb only", Effect::new(1.0, 0.45)),
    ("Sped up", Effect::new(1.2, 0.0)),
    ("Sped up + reverb", Effect::new(1.2, 0.35)),
    ("Slowed", Effect::new(0.86, 0.0)),
    ("Slowed + reverb", Effect::new(0.86, 0.5)),
];

/// The steps of the speed, with one easy to find in the middle.
fn speed_step(speed: f32) -> f32 {
    if (speed - 1.0).abs() < 0.012 {
        1.0
    } else {
        (speed * 100.0).round() / 100.0
    }
}

/// What was done to a pill.
#[derive(PartialEq)]
enum Pressed {
    No,
    Chosen,
    Removed,
}

impl GlassApp {
    /// Lit while something is done to the songs. Opens the panel.
    pub(super) fn effects_button(&mut self, ui: &mut Ui, app: &App, key: &str) {
        let enabled = app.now.is_some();
        let (area, color, clicked) = bare_button(ui, tr("Effects"), enabled);
        let id = Id::new("player-effects").with(key);
        let color = if app.effect().is_plain() || !enabled {
            color
        } else {
            crate::song_tone::accent(colors::SYSTEM_BLUE)
        };
        ui.painter().icon(area.center(), 17.0, Icon::Sliders, color);
        if clicked {
            ui.ctx.toggle_popup(id);
        }
        popup(ui.ctx, id, area, WIDTH, |ui| self.effects_panel(ui, app));
    }

    fn effects_panel(&mut self, ui: &mut Ui, app: &App) {
        let effect = app.effect();
        let saved = app.config().audio.effects;
        let send = |me: &mut Self, message| me.send(Message::Sound(message));

        let known = KNOWN.iter().map(|(name, effect)| (tr(name), *effect));
        let own = saved.iter().map(|own| (own.name.as_str(), own.effect));
        let all: Vec<_> = known.chain(own).collect();
        let width = ui.available_width();
        let wide = (width - GAP) * 0.5;
        let rows = all.len().div_ceil(2);
        let grid = ui.allocate(vec2(width, rows as f32 * (PILL + GAP) - GAP));
        for (index, (name, its)) in all.iter().enumerate() {
            let at = grid.min
                + vec2(
                    (index % 2) as f32 * (wide + GAP),
                    (index / 2) as f32 * (PILL + GAP),
                );
            let area = rect(at.x, at.y, wide, PILL);
            let own = index.checked_sub(KNOWN.len());
            match pill(ui, index, area, name, *its == effect, own.is_some()) {
                Pressed::No => {}
                Pressed::Chosen => send(self, SoundMsg::Effect(*its)),
                Pressed::Removed => send(self, SoundMsg::ForgetEffect(own.unwrap_or_default())),
            }
        }

        ui.space(4.0);
        // A radio cannot run ahead of who speaks.
        if !app.on_radio() {
            let value = format!("{:.2}×", effect.speed);
            let mut speed = effect.speed;
            let (least, most) = Effect::SPEEDS;
            if slider(ui, tr("Speed and pitch"), &value, &mut speed, least..=most) {
                let speed = speed_step(speed);
                if speed != effect.speed {
                    send(self, SoundMsg::Effect(Effect { speed, ..effect }));
                }
            }
        }
        let value = format!("{:.0}%", effect.reverb * 100.0);
        let mut reverb = effect.reverb;
        if slider(ui, tr("Reverb"), &value, &mut reverb, 0.0..=1.0) {
            let reverb = (reverb * 100.0).round() / 100.0;
            if reverb != effect.reverb {
                send(self, SoundMsg::Effect(Effect { reverb, ..effect }));
            }
        }

        if !app.on_radio() {
            let row = ui.allocate(vec2(width, 34.0));
            let ink = ui.surface.text_color();
            let at = vec2(row.min.x, row.center().y - 8.5);
            let name = tr("Only for this song");
            widgets::text(ui, at, name, 14.0, Weight::Regular, ink);
            let mut only = app.effect_is_of_song();
            let size = vec2(64.0, 28.0);
            let place = rect(
                row.max.x - size.x,
                row.center().y - size.y * 0.5,
                size.x,
                size.y,
            );
            let changed = ui.in_rect("effect-only", place, |ui| {
                ui.add(Toggle::new(&mut only)).changed()
            });
            if changed {
                send(self, SoundMsg::EffectOfSong(only));
            }
        }

        let new = !all.iter().any(|(_, its)| *its == effect);
        if new && saved.len() < MOST_EFFECTS {
            let key = Id::new("effect-name");
            let mut name = ui.ctx.get::<String>(key);
            let start = ui.next_pos();
            let button = 92.0;
            let height = super::form::FIELD;
            ui.space(2.0);
            let start = start + vec2(0.0, 2.0);
            ui.allocate(vec2(width, height));
            let place = rect(start.x, start.y, width - button - GAP, height);
            let entered = ui.in_rect("effect-name", place, |ui| {
                let edit = field(ui, "", &mut name, tr("Name of your effect"));
                edit.focused && ui.ctx.input.take_key(rust_glass::input::Key::Enter)
            });
            let place = rect(width + start.x - button, start.y, button, height);
            let pressed = ui.in_rect("effect-save", place, |ui| {
                let usual = std::mem::replace(&mut ui.ctx.theme.control_height, height);
                let pressed = ui.add(Button::new(tr("Save")).width(button)).clicked();
                ui.ctx.theme.control_height = usual;
                pressed
            });
            if pressed || entered {
                let name = std::mem::take(&mut name);
                send(self, SoundMsg::SaveEffect(SavedEffect { name, effect }));
            }
            ui.ctx.set(key, name);
        }
    }
}

/// A name and its value over a slider. Whether it was moved.
fn slider(
    ui: &mut Ui,
    name: &str,
    text: &str,
    value: &mut f32,
    range: std::ops::RangeInclusive<f32>,
) -> bool {
    let width = ui.available_width();
    let line = ui.allocate(vec2(width, 17.0));
    let (ink, soft) = (ui.surface.text_color(), ui.surface.secondary_color());
    widgets::text(ui, line.min, name, 13.0, Weight::Medium, ink);
    let wide = ui.layout_text(text, &TextStyle::new(13.0)).size.x;
    let at = vec2(line.max.x - wide, line.min.y);
    widgets::text(ui, at, text, 13.0, Weight::Regular, soft);
    let tint = crate::song_tone::accent(colors::SYSTEM_BLUE);
    let slider = Slider::new(value, range).width(width).tint(tint);
    ui.add(slider).changed()
}

fn pill(ui: &mut Ui, index: usize, area: Rect, name: &str, on: bool, own: bool) -> Pressed {
    let id = ui.make_id(("effect", index));
    let response = ui.interact(id, area, Sense::Click);
    ui.ctx.focusable(id);
    ui.ctx.access_label(id, name);
    let dark = ui.ctx.theme.dark;
    let ink = ui.surface.text_color();
    let shade = match (on, response.hovered) {
        (true, _) => colors::label(dark).alpha(0.92),
        (false, true) => ink.alpha(0.14),
        (false, false) => ink.alpha(0.08),
    };
    ui.painter().fill(area, Corner::Capsule, shade);
    let room = area.width() - if own { 46.0 } else { 20.0 };
    let label = widgets::fitted(name, room, 13.0);
    let weight = if on { Weight::Semibold } else { Weight::Medium };
    let layout = ui.layout_text(&label, &TextStyle::new(13.0).weight(weight));
    let middle = area.center().x - if own { 10.0 } else { 0.0 };
    let at = vec2(middle, area.center().y) - layout.size * 0.5;
    ui.painter()
        .text(at, &layout, if on { colors::canvas(dark) } else { ink });
    let mut pressed = if response.clicked {
        Pressed::Chosen
    } else {
        Pressed::No
    };
    if own {
        let cross = rect(
            area.max.x - 30.0,
            area.min.y + 4.0,
            26.0,
            area.height() - 8.0,
        );
        let id = id.with("remove");
        let response = ui.interact(id, cross, Sense::Click);
        ui.ctx.focusable(id);
        ui.ctx.access_label(id, tr("Delete"));
        if response.hovered {
            ui.painter().fill(cross, Corner::Capsule, ink.alpha(0.12));
        }
        let soft = if on {
            colors::canvas(dark)
        } else {
            ui.surface.secondary_color()
        };
        ui.painter().icon(cross.center(), 11.0, Icon::Close, soft);
        if response.clicked {
            pressed = Pressed::Removed;
        }
    }
    ui.focus_ring(id, area, Corner::Capsule);
    pressed
}
