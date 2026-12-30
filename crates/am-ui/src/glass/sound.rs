//! What the song is heard in, beside the titles of the player, and how the
//! titles and the cover move when the song changes.

use am_core::{AudioFormat, SourceQuality, Track};
use rust_glass::paint::Feather;
use rust_glass::prelude::*;

use super::GlassApp;
use crate::glyphs::{Glyph, DOLBY, LOSSLESS};
use crate::lang::{fill, tr};
use crate::{widgets, App, Message, Screen};

/// Seconds a song takes to give its place to another.
const TURN: f64 = 0.55;
/// Between the cover that goes and the one that comes.
const GAP: f32 = 8.0;

/// The measured sound of the current song, and since when it is that.
#[derive(Default)]
pub(super) struct Sound {
    quality: Option<SourceQuality>,
    since: f64,
    pub(super) place: Rect,
}

/// The passage from the song that was shown to the one shown now.
#[derive(Default)]
pub(super) struct Turn {
    shown: Option<Track>,
    pub(super) old: Option<Track>,
    at: f64,
    back: bool,
}

/// The mark, the short name and the whole one.
fn names(quality: &SourceQuality) -> (Option<&'static Glyph>, String, String) {
    if quality.dolby {
        (Some(&DOLBY), "Atmos".into(), "Dolby Atmos".into())
    } else if quality.is_lossless() && quality.is_high_res() {
        (Some(&LOSSLESS), "Hi-Res".into(), "Hi-Res Lossless".into())
    } else if quality.is_lossless() {
        (Some(&LOSSLESS), "Lossless".into(), "Lossless".into())
    } else {
        let codec = quality.codec.as_str().to_uppercase();
        (None, codec, tr("Normal").into())
    }
}

/// "44,1" and "192".
fn kilohertz(rate: u32) -> String {
    let text = format!("{:.1}", f64::from(rate) / 1000.0);
    match text.strip_suffix(".0") {
        Some(whole) => whole.into(),
        None => text,
    }
}

/// "ALAC · 24 bit · 96 kHz", or for what is not lossless its bitrate.
fn measures(quality: &SourceQuality) -> String {
    let mut parts = vec![quality.codec.as_str().to_uppercase()];
    match quality.bitrate {
        Some(rate) if !quality.is_lossless() => parts.push(format!("{} kbps", rate / 1000)),
        _ => {
            if let Some(bits) = quality.bit_depth().filter(|_| quality.is_lossless()) {
                parts.push(format!("{bits} bit"));
            }
            parts.push(format!("{} kHz", kilohertz(quality.sample_rate)));
        }
    }
    parts.join(" · ")
}

/// Whether a song is heard in what was asked for.
fn as_wanted(quality: &SourceQuality, wanted: AudioFormat) -> bool {
    match wanted {
        AudioFormat::Normal => true,
        AudioFormat::Lossless => quality.is_lossless(),
        AudioFormat::HiRes => quality.is_lossless() && quality.is_high_res(),
        AudioFormat::Dolby => quality.dolby,
    }
}

impl GlassApp {
    /// A pill with the format, or its mark alone when `area` is narrow. It opens
    /// on what is behind the name.
    pub(super) fn sound_badge(&mut self, ui: &mut Ui, app: &App, area: Rect) {
        let time = ui.ctx.time;
        if app.now.is_none() {
            self.sound = Sound::default();
        } else if app.path.source.is_some() && app.path.source != self.sound.quality {
            // Between two songs it stays as it is until the next is measured.
            self.sound = Sound {
                quality: app.path.source,
                since: time,
                ..Default::default()
            };
        }
        let Some(quality) = self.sound.quality else {
            return;
        };
        let (glyph, short, whole) = names(&quality);
        let named = area.width() >= 60.0;
        let label = (named || glyph.is_none()).then(|| {
            let size = if named { 10.5 } else { 9.0 };
            ui.layout_text(&short, &TextStyle::new(size).weight(Weight::Semibold))
        });
        let mark = glyph.map_or(0.0, |glyph| glyph.width(8.0));
        let words = label.as_ref().map_or(0.0, |label| label.size.x);
        let between = if mark > 0.0 && words > 0.0 { 5.0 } else { 0.0 };
        let inset = if named { 8.0 } else { 5.0 };
        let content = mark + between + words;
        let size = vec2((content + inset * 2.0).min(area.width()), 20.0);
        let center = if named {
            vec2(area.min.x + size.x * 0.5, area.center().y)
        } else {
            area.center()
        };
        let pill = Rect::from_center_size(center, size);

        self.sound.place = pill;

        let id = ui.make_id("player-sound");
        let response = ui.interact(id, pill, Sense::Click);
        ui.ctx.focusable(id);
        ui.ctx.access_label(id, &whole);
        if response.hovered {
            ui.ctx.cursor = rust_glass::context::Cursor::Pointer;
        }
        let new = ((time - self.sound.since) / 0.4).clamp(0.0, 1.0) as f32;
        if new < 1.0 {
            ui.ctx.request_repaint();
        }
        let ink = if response.hovered {
            crate::song_tone::text(ui.surface.text_color())
        } else {
            ui.surface.secondary_color()
        };
        let color = ink.fade(new);
        let shade = ui.surface.fill_color();
        ui.painter().fill(pill, Corner::Capsule, shade);
        let left = pill.center().x - content * 0.5;
        if let Some(glyph) = glyph {
            glyph.draw(ui, vec2(left, pill.center().y - 4.0), 8.0, color);
        }
        if let Some(label) = label {
            let top = pill.center().y - label.size.y * 0.5;
            let at = vec2(left + mark + between, top);
            ui.painter().text(at, &label, color);
        }
        ui.focus_ring(id, pill, Corner::Capsule);

        let menu = Id::new("player-sound-details");
        if response.clicked {
            ui.ctx.toggle_popup(menu);
        }
        popup(ui.ctx, menu, pill, 268.0, |ui| {
            self.sound_details(ui, app, menu, &quality, &whole);
        });
    }

    fn sound_details(
        &mut self,
        ui: &mut Ui,
        app: &App,
        menu: Id,
        quality: &SourceQuality,
        name: &str,
    ) {
        let (ink, soft) = (ui.surface.text_color(), ui.surface.secondary_color());
        let width = ui.available_width();
        let line = |ui: &mut Ui, text: &str, size: f32, weight, color| {
            let style = TextStyle::new(size).weight(weight).wrap(width - 12.0);
            let layout = ui.layout_text(text, &style);
            let area = ui.allocate(vec2(width, layout.size.y));
            ui.painter().text(area.min + vec2(6.0, 0.0), &layout, color);
        };
        ui.space(4.0);
        line(ui, name, 15.0, Weight::Semibold, ink);
        line(ui, &measures(quality), 12.5, Weight::Regular, soft);
        let output = app.path.sink_format.map(|format| format.sample_rate);
        if let Some(rate) = output {
            let text = fill("Output at {0} kHz", &[&kilohertz(rate)]);
            line(ui, &text, 12.5, Weight::Regular, soft);
        }
        let song = app.now.as_ref().map(|track| track.id.0.as_str());
        let song = song.filter(|id| !am_catalog::is_local(id) && !app.on_radio());
        let wanted = app.config().apple_music.format;
        let note = if output.is_some_and(|rate| rate < quality.sample_rate) {
            Some(
                tr(
                    "Windows lowers the sound: to hear all of it, raise the device's sample rate \
             in its sound settings.",
                )
                .to_string(),
            )
        } else if song.is_some_and(|id| app.is_downloaded(id)) {
            Some(tr("It was downloaded in this format.").to_string())
        } else if song.is_some() && !as_wanted(quality, wanted) {
            Some(
                tr(
                    "This song isn't available in the format you chose: you're hearing the best \
             one it has.",
                )
                .to_string(),
            )
        } else {
            None
        };
        if app.is_direct() && app.path().is_bit_perfect() {
            ui.space(4.0);
            let text = tr("Bit-perfect: it reaches the device as it is.");
            line(ui, text, 12.0, Weight::Regular, soft);
        }
        if let Some(note) = note {
            ui.space(4.0);
            line(ui, &note, 12.0, Weight::Regular, soft);
        }
        ui.space(6.0);
        if ui.add(Button::new(tr("Change format"))).clicked() {
            ui.ctx.set_popup(menu, false);
            self.send(Message::Navigate(Screen::Settings));
        }
    }

    /// How far the passage between two songs is, up to 1.
    pub(super) fn follow_turn(&mut self, ctx: &mut Context, app: &App) -> f32 {
        let turn = &mut self.turn;
        let same = match (&turn.shown, &app.now) {
            (Some(shown), Some(now)) => shown.id == now.id,
            (None, None) => true,
            _ => false,
        };
        if !same {
            turn.old = std::mem::replace(&mut turn.shown, app.now.clone());
            turn.at = ctx.time;
            turn.back = app.turned_back;
        }
        if turn.old.is_none() {
            return 1.0;
        }
        let part = ((ctx.time - turn.at) / TURN).clamp(0.0, 1.0) as f32;
        if part >= 1.0 || turn.shown.is_none() || ctx.theme.reduce_motion {
            turn.old = None;
            return 1.0;
        }
        ctx.request_repaint();
        // Quick at first, then it settles.
        1.0 - (1.0 - part).powi(4)
    }

    /// Where the old and the new song are, when each takes `length` points.
    fn turn_places(&self, done: f32, length: f32) -> (f32, f32) {
        let way = if self.turn.back { -1.0 } else { 1.0 };
        (-way * done * length, way * (1.0 - done) * length)
    }

    /// Draws `cover` in `area`, pushing the one of the song before out of it.
    pub(super) fn turning_cover(
        &mut self,
        ui: &mut Ui,
        app: &App,
        area: Rect,
        done: f32,
        cover: Option<rust_glass::paint::ImageId>,
    ) {
        const RADIUS: f32 = 8.0;
        if done >= 1.0 {
            widgets::cover(ui, area, cover, RADIUS, app.dark);
            return;
        }
        let old = self
            .turn
            .old
            .as_ref()
            .and_then(|track| track.artwork.clone());
        let old = self.artwork(old.as_ref());
        let (from, to) = self.turn_places(done, area.width() + GAP);
        let mask = ui.mask;
        ui.mask = ui
            .painter()
            .add_mask(area, Corner::Radius(RADIUS), false, Feather::default());
        for (shift, image) in [(from, old), (to, cover)] {
            widgets::cover(ui, moved(area, shift), image, RADIUS, app.dark);
        }
        ui.mask = mask;
    }

    /// The same for the title and the artist. `draw` puts the ones of the song
    /// of now in the areas it is given.
    pub(super) fn turning_titles(
        &mut self,
        ui: &mut Ui,
        lines: [(Rect, f32); 2],
        centred: bool,
        done: f32,
        draw: impl FnOnce(&mut Self, &mut Ui, [Rect; 2]),
    ) {
        let [title, credits] = lines.map(|line| line.0);
        if done >= 1.0 {
            draw(self, ui, [title, credits]);
            return;
        }
        let width = title.width();
        let (from, to) = self.turn_places(done, width);
        let visible = rect(
            title.min.x,
            title.min.y - 6.0,
            width,
            credits.max.y - title.min.y + 12.0,
        );
        let feather = Feather {
            left: 18.0,
            right: 18.0,
            ..Default::default()
        };
        let mask = ui.mask;
        ui.mask = ui.painter().add_mask(visible, 0.0, false, feather);
        if let Some(old) = &self.turn.old {
            let bright = crate::song_tone::text(ui.surface.text_color());
            let soft = ui.surface.secondary_color();
            for ((area, size), text, weight, color) in [
                (lines[0], &old.title, Weight::Semibold, bright),
                (lines[1], &old.artist, Weight::Regular, soft),
            ] {
                let text = widgets::fitted(text, width, size);
                let layout = ui.layout_text(&text, &TextStyle::new(size).weight(weight));
                let left = if centred {
                    area.center().x - layout.size.x * 0.5
                } else {
                    area.min.x
                };
                ui.painter().text(
                    vec2(left + from, area.min.y),
                    &layout,
                    color.fade(1.0 - done),
                );
            }
        }
        draw(self, ui, [moved(title, to), moved(credits, to)]);
        ui.mask = mask;
    }
}

fn moved(area: Rect, by: f32) -> Rect {
    rect(area.min.x + by, area.min.y, area.width(), area.height())
}

#[cfg(test)]
mod tests {
    use super::*;
    use am_core::{ChannelLayout, Codec, SampleKind};

    #[test]
    fn a_format_is_named_by_what_was_measured() {
        let song = |codec, kind, rate| SourceQuality::new(codec, kind, rate, ChannelLayout::Stereo);
        let high = song(Codec::Alac, SampleKind::S24, 88_200);
        assert_eq!(names(&high).2, "Hi-Res Lossless");
        assert_eq!(measures(&high), "ALAC · 24 bit · 88.2 kHz");
        assert!(as_wanted(&high, AudioFormat::HiRes));
        let mut light = song(Codec::Aac, SampleKind::S16, 48_000);
        light.bitrate = Some(256_000);
        assert_eq!(names(&light).1, "AAC");
        assert_eq!(measures(&light), "AAC · 256 kbps");
        assert!(!as_wanted(&light, AudioFormat::Dolby));
        light.dolby = true;
        assert_eq!(names(&light).2, "Dolby Atmos");
        assert!(as_wanted(&light, AudioFormat::Dolby));
        // Lossless, but no more than a CD: not what Hi-Res promises.
        let disc = song(Codec::Alac, SampleKind::S16, 44_100);
        assert!(!as_wanted(&disc, AudioFormat::HiRes));
        assert!(as_wanted(&disc, AudioFormat::Lossless));
    }
}
