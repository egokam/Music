//! The immersive lyrics page: the cover as tall as the window, melting into a
//! slowly moving backdrop of its colors, large lines that follow the song and
//! words that light up as they are sung.

use crate::lang::tr;
use std::rc::Rc;
use std::time::Instant;

use am_applemusic::lyrics::{active_line, LyricLine, Syllable};

/// Typical delay between the engine's position and what is audible.
const OUTPUT_LATENCY_S: f64 = 0.08;
use rust_glass::paint::Feather;
use rust_glass::prelude::*;
use rust_glass::text::TextLayout;
use rust_glass::Painter;

use super::GlassApp;
use crate::chrome::TITLE_BAR;
use crate::theme::{Metrics, SIDEBAR_WIDTH};
use crate::widgets;
use crate::{App, Message};

/// Silences at least this long are shown as three dots.
pub(super) const INTERLUDE: f64 = 5.0;
/// How long a manual scroll holds before the page follows the song again.
const MANUAL_HOLD: f64 = 3.5;

/// Shape of an upright cover, its width over its height.
const TALL: f32 = 0.75;
/// Share of the picture over which it melts into the page.
const MELT: f32 = 0.34;
/// The same towards the bottom, when the picture ends before the page.
const MELT_DOWN: f32 = 0.16;
/// Share of the picture along its edge whose colors the page takes.
const EDGE: f32 = 0.1;
/// Blur of what reaches under the sidebar, and over how many points it comes in.
const UNDER_BLUR: f32 = 22.0;
const UNDER_BLUR_IN: f32 = 28.0;
/// Width in pixels asked for an upright animation.
const TALL_VIDEO: u32 = 720;
/// Height of the title and the artist over the lines.
const HEADER: f32 = 64.0;

/// The last row of a blurred cover, which goes on under the picture.
const LAST_ROW: f32 = 1.0 / 64.0;

/// One picture of the lyrics page, over the one it takes the place of.
struct Layer {
    image: ImageId,
    /// Its blurred copy, for what is around it.
    soft: Option<ImageId>,
    /// Width over height.
    shape: f32,
    shown: f32,
    /// Goes on in the layer under it, which has the same picture extended.
    joined: bool,
}

/// Draws the columns `from..to` of a blurred cover over `area`, mirrored when
/// they run backwards, `height` tall at the top, its last row going on down to the bottom.
fn extended(
    p: &mut Painter,
    area: Rect,
    height: f32,
    image: ImageId,
    (from, to): (f32, f32),
    side: Feather,
    a: f32,
) {
    let tint = Color::white(a);
    let mut bottom = 0.0;
    if height < area.height() {
        // Under all of it, so that no line shows where the cover ends.
        bottom = height * MELT_DOWN;
        let row = rect(from, 1.0 - LAST_ROW * 0.5, to - from, LAST_ROW * 0.25);
        let mask = p.add_mask(area, Corner::Radius(0.0), false, side);
        p.with_mask(mask, |p| {
            p.image(area, Corner::Radius(0.0), image, row, tint)
        });
    }
    let top = rect(area.min.x, area.min.y, area.width(), height);
    let mask = p.add_mask(top, Corner::Radius(0.0), false, Feather { bottom, ..side });
    let uv = rect(from, 0.0, to - from, 1.0);
    p.with_mask(mask, |p| p.image(top, Corner::Radius(0.0), image, uv, tint));
}

/// Where the lines start in `view`, and how wide they are.
fn column(view: Rect) -> (f32, f32) {
    let pad = (view.width() * 0.06).clamp(20.0, 56.0);
    (view.min.x + pad, (view.width() - pad * 2.0).min(780.0))
}

/// State the lyrics page keeps between frames.
#[derive(Default)]
pub(super) struct LyricsView {
    /// Last position reported by the engine and when it was first seen.
    clock: Option<(u64, Instant)>,
    /// Scroll chosen with the wheel and when to let go of it.
    manual: Option<(f32, f64)>,
    scroll: f32,
    /// First line of the lyrics on screen, to start a new song at the top.
    song: String,
    /// The song whose picture is on the page.
    pictured: Option<am_core::Track>,
    /// The song whose picture is on its way, and since when.
    awaited: Option<(String, f64)>,
}

/// Longest wait for the picture of a new song. The one before stays meanwhile,
/// so that the page changes only once.
const PICTURE_WAIT: f64 = 1.5;

/// The cover shrunk, blurred and saturated, to be stretched behind the lyrics.
pub(super) fn backdrop(cover: &image::DynamicImage) -> image::RgbaImage {
    let small = cover.thumbnail_exact(64, 64).to_rgba8();
    let mut soft = image::imageops::blur(&small, 7.0);
    for pixel in soft.pixels_mut() {
        let [r, g, b, _] = pixel.0.map(f32::from);
        let grey = 0.299 * r + 0.587 * g + 0.114 * b;
        for (channel, value) in pixel.0.iter_mut().zip([r, g, b]) {
            *channel = (grey + (value - grey) * 1.45).clamp(0.0, 255.0) as u8;
        }
    }
    soft
}

/// Text, whether a space follows it, and when it is sung.
type Part = (String, bool, Option<(f64, f64)>);

/// A syllable placed inside its line.
struct Glyphs {
    layout: Rc<TextLayout>,
    at: Vec2,
    timing: Option<(f64, f64)>,
}

struct Block {
    words: Vec<Glyphs>,
    background: Vec<Glyphs>,
    height: f32,
}

/// Where each syllable of a line goes: greedy wrapping that never splits a word.
fn flow(
    ui: &mut Ui,
    parts: &[Part],
    size: f32,
    width: f32,
    right: bool,
    top: f32,
) -> (Vec<Glyphs>, f32) {
    let style = TextStyle::new(size).weight(Weight::Bold);
    let space = ui.layout_text("a a", &style).size.x - ui.layout_text("aa", &style).size.x;
    let row_height = size * 1.28;
    let mut placed: Vec<Glyphs> = Vec::new();
    let (mut x, mut y, mut row_start) = (0.0_f32, top, 0);
    let mut index = 0;
    while index < parts.len() {
        let mut word = Vec::new();
        let mut word_width = 0.0;
        while let Some((text, space_after, timing)) = parts.get(index) {
            index += 1;
            let layout = ui.layout_text(text, &style);
            word_width += layout.size.x;
            word.push((layout, *timing));
            if *space_after {
                break;
            }
        }
        if x > 0.0 && x + word_width > width {
            if right {
                align_right(&mut placed[row_start..], width);
            }
            (x, y, row_start) = (0.0, y + row_height, placed.len());
        }
        for (layout, timing) in word {
            let advance = layout.size.x;
            placed.push(Glyphs {
                layout,
                at: vec2(x, y),
                timing,
            });
            x += advance;
        }
        x += space;
    }
    if right {
        align_right(&mut placed[row_start..], width);
    }
    let height = if placed.is_empty() {
        0.0
    } else {
        y - top + row_height
    };
    (placed, height)
}

fn align_right(row: &mut [Glyphs], width: f32) {
    let Some(last) = row.last() else { return };
    let shift = width - (last.at.x + last.layout.size.x);
    for glyphs in row {
        glyphs.at.x += shift;
    }
}

fn timed_parts(syllables: &[Syllable]) -> Vec<Part> {
    syllables
        .iter()
        .map(|s| (s.text.clone(), s.space_after, Some((s.begin, s.end))))
        .collect()
}

/// Creates approximate word intervals for a timed line with no word timing.
/// The line's own end is preferred; otherwise the next line or a conservative
/// speaking-rate estimate bounds the sweep.
pub(super) fn line_synced_words(lines: &[LyricLine], index: usize) -> Vec<Syllable> {
    let Some(line) = lines.get(index) else {
        return Vec::new();
    };
    if !line.syllables.is_empty() {
        return line.syllables.clone();
    }
    let words: Vec<_> = line.text.split_whitespace().collect();
    if words.is_empty() {
        return Vec::new();
    }

    let estimate = line.begin + (words.len() as f64 / 3.0).clamp(1.0, 5.0);
    let end = line.end.filter(|end| *end > line.begin).unwrap_or_else(|| {
        let next = lines[index + 1..]
            .iter()
            .find(|next| !next.text.trim().is_empty() && next.begin > line.begin)
            .map(|next| next.begin);
        next.map_or(estimate, |next| next.min(estimate))
    });
    let duration = (end - line.begin).max(0.15);
    let weights: Vec<_> = words
        .iter()
        .map(|word| {
            word.chars()
                .filter(|character| character.is_alphanumeric())
                .count()
                .max(1) as f64
        })
        .collect();
    let total: f64 = weights.iter().sum();
    let word_count = words.len();
    let mut elapsed = 0.0;
    words
        .into_iter()
        .zip(weights)
        .enumerate()
        .map(|(index, (word, weight))| {
            let begin = line.begin + duration * elapsed / total;
            elapsed += weight;
            let end = if index + 1 == word_count {
                line.begin + duration
            } else {
                line.begin + duration * elapsed / total
            };
            Syllable {
                begin,
                end,
                text: word.to_string(),
                space_after: true,
            }
        })
        .collect()
}

fn block(
    ui: &mut Ui,
    line: &LyricLine,
    line_synced: Option<&[Syllable]>,
    size: f32,
    width: f32,
) -> Block {
    let lead = if line.syllables.is_empty() {
        line_synced.map_or_else(
            || {
                line.text
                    .split_whitespace()
                    .map(|word| (word.to_string(), true, None))
                    .collect()
            },
            timed_parts,
        )
    } else {
        timed_parts(&line.syllables)
    };
    let (words, height) = flow(ui, &lead, size, width, line.opposite, 0.0);
    let (background, extra) = flow(
        ui,
        &timed_parts(&line.background),
        size * 0.62,
        width,
        line.opposite,
        height + size * 0.08,
    );
    let extra = if extra > 0.0 {
        extra + size * 0.08
    } else {
        0.0
    };
    Block {
        words,
        background,
        height: height + extra,
    }
}

/// The silence before line `index`, if it is long enough to be shown.
fn interlude(lines: &[LyricLine], index: usize) -> Option<(f64, f64)> {
    let to = lines.get(index)?.begin;
    let from = match index.checked_sub(1) {
        Some(previous) => lines[previous].end?,
        None => 0.0,
    };
    (to - from >= INTERLUDE).then_some((from, to))
}

/// How much of a syllable has been sung, from 0 to 1.
fn progress((begin, end): (f64, f64), position: f64) -> f32 {
    ((position - begin) / (end - begin).max(0.05)).clamp(0.0, 1.0) as f32
}

/// How one line looks this frame.
struct Look {
    /// 0 for a waiting line, 1 for the line being sung.
    emphasis: f32,
    /// Opacity of a line that is not being sung.
    resting: f32,
    /// Deviation of the Gaussian blur, in points.
    blur: f32,
    size: f32,
    position: f64,
    origin: Vec2,
    mask: u32,
}

fn draw_words(painter: &mut Painter<'_>, words: &[Glyphs], base: Vec2, strength: f32, look: &Look) {
    let Look {
        emphasis,
        resting,
        blur,
        size,
        position,
        origin,
        mask,
    } = *look;
    let scale = 0.955 + 0.045 * emphasis;
    for word in words {
        let at = base + word.at;
        let Some(timing) = word.timing.filter(|_| emphasis > 0.01) else {
            let alpha = (resting + (1.0 - resting) * emphasis) * strength;
            if blur > 0.2 {
                painter.text_soft(at, &word.layout, Color::white(alpha), scale, origin, blur);
            } else {
                painter.text_scaled(at, &word.layout, Color::white(alpha), scale, origin);
            }
            continue;
        };
        let sung = progress(timing, position);
        let waiting = (resting + (0.4 - resting) * emphasis) * strength;
        let at = at + vec2(0.0, -size * 0.05 * sung * emphasis);
        painter.text_scaled(at, &word.layout, Color::white(waiting), scale, origin);
        if sung <= 0.0 {
            continue;
        }
        let bright = (resting + (1.0 - resting) * emphasis) * strength.max(0.86);
        if sung >= 1.0 {
            painter.text_scaled(at, &word.layout, Color::white(bright), scale, origin);
            continue;
        }
        // The lit part sweeps across the word with a soft edge.
        let soft = size * 0.45;
        let edge = (word.layout.size.x + soft) * sung;
        let from = origin + (at - origin) * scale;
        let lit = rect(
            from.x - size,
            from.y - size,
            size + edge * scale,
            word.layout.size.y * scale + size * 2.0,
        );
        // Masks combine with the one in force, so the page fade still applies.
        painter.with_mask(mask, |painter| {
            let sweep = painter.add_mask(
                lit,
                Corner::Radius(0.0),
                false,
                Feather {
                    left: 0.0,
                    top: 0.0,
                    right: soft,
                    bottom: 0.0,
                },
            );
            painter.with_mask(sweep, |painter| {
                painter.text_soft(at, &word.layout, Color::white(0.3), scale, origin, 3.0);
                painter.text_scaled(at, &word.layout, Color::white(bright), scale, origin);
            });
        });
    }
}

impl GlassApp {
    pub(super) fn draw_lyrics(&mut self, ctx: &mut Context, app: &App, metrics: Metrics) {
        let left = if metrics.sidebar {
            SIDEBAR_WIDTH + 1.0
        } else {
            0.0
        };
        let area = rect(left, 0.0, ctx.screen.width() - left, ctx.screen.height());
        // The picture reaches under the sidebar, whose words must stay above it:
        // among layers of the same order, the page just opened would cover them.
        let window = rect(0.0, 0.0, area.max.x, area.height());
        // The color of the sidebar is in the background, which has to come first.
        ctx.background();
        let id = Id::new("lyrics-page");
        let layer = ctx.layer(id, Order::Background);
        let mut ui = Ui::new(ctx, layer, id, window);
        ui.scope(|ui| {
            self.lyrics_backdrop(ui, app, area);
            let top = TITLE_BAR + if metrics.sidebar { 0.0 } else { 24.0 };
            let height = (metrics.player_y - 8.0 - top).max(0.0);
            // The picture is behind the first words of the title at most.
            let picture = if area.width() >= 720.0 {
                (area.height() * TALL).min(area.width() * 0.5)
            } else {
                0.0
            };
            if picture > 0.0 {
                // Never cut: as wide as the page allows, up to where the lines start.
                let lines = column(rect(picture, top, area.width() - picture, height)).0;
                let width = (area.height() * TALL).min(lines);
                let place = rect(area.min.x, area.min.y, width, area.height());
                self.lyrics_picture(ui, app, place, area);
            }
            let side = rect(area.min.x + picture, top, area.width() - picture, height);
            self.lyrics_header(ui, app, side);
            let view = rect(
                side.min.x,
                top + HEADER,
                side.width(),
                (height - HEADER).max(0.0),
            );
            self.lyrics_lines(ui, app, view);
        });
    }

    /// Asks for the upright cover of a song, and says whether what its lyrics
    /// page shows is there. Called for the next songs too, ahead of time.
    fn picture_ready(&self, app: &App, track: &am_core::Track) -> bool {
        let square = |artwork: Option<&am_core::Artwork>| {
            artwork.is_none() || self.large_artwork(artwork).is_some()
        };
        let Some(key) = super::player::motion_key(track) else {
            return square(track.artwork.as_ref());
        };
        match app.tall_covers.get(&key) {
            Some(Some(tall)) if tall.picture.is_some() => {
                self.large_artwork(tall.picture.as_ref()).is_some()
            }
            Some(Some(_)) => square(track.artwork.as_ref()),
            Some(None) => false,
            None => {
                self.send(Message::LoadTallCover(key));
                false
            }
        }
    }

    /// Gets the pictures of the song and of those next to it, whatever page is
    /// open, so that the lyrics have them at once.
    pub(super) fn prepare_pictures(&self, app: &App) {
        let index = app.queue_index();
        let before = index.checked_sub(1).and_then(|index| app.queue.get(index));
        let near = app.now.iter().chain(app.upcoming().iter().take(2));
        for track in near.chain(before) {
            self.picture_ready(app, track);
        }
    }

    /// The song whose picture the page shows: the one before until that of the
    /// current song is there.
    fn pictured_song(&mut self, ctx: &mut Context, app: &App) -> Option<am_core::Track> {
        let now = app.now.as_ref()?;
        let same = |song: &am_core::Track| song.id == now.id;
        if !self.lyrics_view.pictured.as_ref().is_some_and(same) {
            let since = match &self.lyrics_view.awaited {
                Some((id, since)) if *id == now.id.0 => *since,
                _ => ctx.time,
            };
            if !self.picture_ready(app, now) && ctx.time - since < PICTURE_WAIT {
                self.lyrics_view.awaited = Some((now.id.0.clone(), since));
                ctx.request_repaint();
                return self.lyrics_view.pictured.clone();
            }
            self.lyrics_view.awaited = None;
            self.lyrics_view.pictured = Some(now.clone());
        }
        Some(now.clone())
    }

    /// The cover over the whole height of the page, its right side melting
    /// into it: animated or still, upright when Apple has it so.
    fn lyrics_picture(&mut self, ui: &mut Ui, app: &App, area: Rect, page: Rect) {
        let Some(track) = self.pictured_song(ui.ctx, app) else {
            return;
        };
        let track = &track;
        let key = super::player::motion_key(track);
        let known = key.as_ref().and_then(|key| app.tall_covers.get(key));
        let asking = key.is_some() && !matches!(known, Some(Some(_)));
        let tall = known.and_then(Option::as_ref);

        let still = self.large_artwork(track.artwork.as_ref());
        let upright = tall
            .and_then(|tall| tall.picture.as_ref())
            .and_then(|picture| self.large_artwork(Some(picture)));
        let film = match tall.and_then(|tall| tall.video.as_deref()) {
            Some(video) => self
                .motion_frame(ui.ctx, video, TALL_VIDEO)
                .map(|image| (image, TALL)),
            // Only once it is known that there is no upright one.
            None if asking => None,
            None => key
                .as_deref()
                .and_then(|key| self.motion_cover(ui.ctx, key, area.width()))
                .map(|image| (image, 1.0)),
        };

        let still_soft = track
            .artwork
            .as_ref()
            .and_then(|art| self.cover(art)?.backdrop);
        let tall_soft = tall
            .and_then(|tall| tall.picture.as_ref())
            .and_then(|picture| self.cover(picture)?.backdrop);

        let id = Id::new(("lyrics-picture", key.as_deref().unwrap_or(&track.id.0)));
        let slow = Tuning::new(0.6, 1.0);
        let mut layers = Vec::with_capacity(3);
        layers.extend(still.map(|image| Layer {
            image,
            soft: still_soft,
            shape: 1.0,
            shown: 1.0,
            joined: false,
        }));
        let shown = ui
            .ctx
            .animate_bool(id.with("tall"), upright.is_some(), slow);
        layers.extend(upright.map(|image| Layer {
            image,
            soft: tall_soft,
            shape: TALL,
            shown,
            joined: false,
        }));
        let shown = ui.ctx.animate_bool(id.with("film"), film.is_some(), slow);
        let extended_still = tall.is_some_and(|tall| tall.extended) && upright.is_some();
        layers.extend(film.map(|(image, shape)| Layer {
            joined: shape == 1.0 && extended_still,
            image,
            soft: if shape < 1.0 {
                tall_soft.or(still_soft)
            } else {
                still_soft
            },
            shape,
            shown,
        }));
        // What the last opaque layer covers is not drawn.
        let first = layers
            .iter()
            .rposition(|layer| layer.shown > 0.999 && !layer.joined)
            .unwrap_or(0);
        let layers = &layers[first.min(layers.len())..];

        let height = |layer: &Layer| area.width() / layer.shape;
        let side = Feather {
            right: area.width() * MELT,
            ..Feather::default()
        };
        let mut painter = ui.painter();
        // The page goes on with the colors along the edge of the picture.
        let from = area.max.x - side.right;
        let rest = rect(from, area.min.y, page.max.x - from, page.height());
        for layer in layers.iter().filter(|layer| !layer.joined) {
            if let Some(soft) = layer.soft {
                let a = 0.82 * layer.shown.clamp(0.0, 1.0);
                let none = Feather::default();
                extended(
                    &mut painter,
                    rest,
                    height(layer),
                    soft,
                    (1.0 - EDGE, 1.0),
                    none,
                    a,
                );
            }
        }
        // Deeper away from the picture, for the words.
        painter.gradient(
            rest,
            Corner::Radius(0.0),
            Color::black(0.12),
            Color::black(0.42),
            vec2(1.0, 0.0),
        );
        for layer in layers {
            let shown = layer.shown.clamp(0.0, 1.0);
            let height = height(layer);
            let place = rect(area.min.x, area.min.y, area.width(), height);
            // Mirrored and blurred up to the middle of the sidebar, where it
            // has faded into its color. One point more, as the picture covers
            // where the two meet.
            let middle = area.min.x * 0.5;
            let under = rect(middle, area.min.y, middle + 1.0, area.height());
            let mirrored = (under.width() / area.width(), 0.0);
            let fade = Feather {
                left: under.width(),
                ..Feather::default()
            };
            // Twice the same fade: faint as far as the words go.
            let thin = painter.add_mask(under, Corner::Radius(0.0), false, fade);
            if let Some(soft) = layer.soft.filter(|_| under.width() > 1.0 && !layer.joined) {
                painter.with_mask(thin, |p| {
                    extended(p, under, height, soft, mirrored, fade, shown);
                });
            }
            let mut bottom = 0.0;
            if height < area.height() - 1.0 {
                if let Some(soft) = layer.soft.filter(|_| !layer.joined) {
                    extended(&mut painter, area, height, soft, (0.0, 1.0), side, shown);
                }
                bottom = height * MELT_DOWN;
            }
            if area.min.x > 0.0 {
                let place = rect(under.min.x, area.min.y, under.width(), height);
                painter.with_mask(thin, |p| {
                    let feather = Feather { bottom, ..fade };
                    let mask = p.add_mask(place, Corner::Radius(0.0), false, feather);
                    p.with_mask(mask, |p| {
                        let uv = rect(mirrored.0, 0.0, -mirrored.0, 1.0);
                        let tint = Color::white(shown);
                        p.image(place, Corner::Radius(0.0), layer.image, uv, tint);
                    });
                });
            }
            let feather = Feather { bottom, ..side };
            let mask = painter.add_mask(place, Corner::Radius(0.0), false, feather);
            painter.with_mask(mask, |p| {
                let whole = rect(0.0, 0.0, 1.0, 1.0);
                p.image(
                    place,
                    Corner::Radius(0.0),
                    layer.image,
                    whole,
                    Color::white(shown),
                );
            });
        }
        if area.min.x > 0.0 && !layers.is_empty() {
            let place = rect(
                area.min.x * 0.5,
                area.min.y,
                area.min.x * 0.5,
                area.height(),
            );
            let feather = Feather {
                left: UNDER_BLUR_IN,
                right: UNDER_BLUR_IN * 0.6,
                ..Feather::default()
            };
            let mask = painter.add_mask(place, Corner::Radius(0.0), false, feather);
            painter.with_mask(mask, |p| p.blur(place, Corner::Radius(0.0), UNDER_BLUR));
        }
    }

    /// The song and its artist over the lines, with the heart and the menu.
    fn lyrics_header(&mut self, ui: &mut Ui, app: &App, side: Rect) {
        const BUTTON: f32 = 40.0;
        let Some(track) = app.now.clone() else {
            return;
        };
        let (left, width) = column(side);
        let top = side.min.y + 8.0;
        let room = (width - BUTTON * 2.0 - 16.0).max(60.0);
        let badge = if track.info.explicit { 22.0 } else { 0.0 };
        let title = widgets::fitted(&track.title, room - badge, 21.0);
        let layout = ui.layout_text(&title, &TextStyle::new(21.0).weight(Weight::Bold));
        ui.painter().text(vec2(left, top), &layout, Color::WHITE);
        if track.info.explicit {
            let at = vec2(left + layout.size.x + 8.0, top + layout.size.y * 0.5 - 6.5);
            crate::glyphs::EXPLICIT.draw(ui, at, 13.0, Color::white(0.7));
        }
        let artist = widgets::fitted(&track.artist, room, 16.0);
        let layout = ui.layout_text(&artist, &TextStyle::new(16.0));
        let place = rect(left, top + 27.0, layout.size.x, layout.size.y);
        let link = ui.interact(ui.make_id("lyrics-artist"), place, Sense::Click);
        ui.ctx.focusable(link.id);
        ui.ctx.access_label(link.id, &track.artist);
        if link.hovered {
            ui.ctx.cursor = rust_glass::context::Cursor::Pointer;
        }
        let color = Color::white(if link.hovered { 0.95 } else { 0.66 });
        ui.painter().text(place.min, &layout, color);
        if link.clicked() {
            self.open_track_artist(&track);
        }

        let right = left + width;
        let heart = rect(right - BUTTON * 2.0 - 8.0, top + 2.0, BUTTON, BUTTON);
        let dots = rect(right - BUTTON, top + 2.0, BUTTON, BUTTON);
        let favourite = app.favourite_ids.contains(&track.id.0);
        for (place, name, icon, lit) in [
            (
                heart,
                if favourite {
                    tr("Remove from Favourites")
                } else {
                    tr("Add to Favourites")
                },
                Icon::Heart,
                favourite,
            ),
            (dots, tr("More Options"), Icon::Ellipsis, true),
        ] {
            let mut button = ui.interact(ui.make_id(("lyrics", icon)), place, Sense::Click);
            ui.ctx.focusable(button.id);
            ui.ctx.access_label(button.id, name);
            if button.hovered {
                ui.ctx.cursor = rust_glass::context::Cursor::Pointer;
            }
            let fill = Color::white(if button.hovered { 0.24 } else { 0.14 });
            ui.painter().fill(place, Corner::Capsule, fill);
            let ink = Color::white(if lit { 1.0 } else { 0.55 });
            ui.painter().icon(place.center(), 19.0, icon, ink);
            ui.focus_ring(button.id, place, Corner::Capsule);
            if icon == Icon::Heart {
                if button.clicked() {
                    self.send(Message::ToggleFavourite(Box::new(track.clone())));
                }
            } else {
                button.secondary_clicked |= button.clicked;
                self.track_menu(ui, &button, &track, app);
            }
        }
    }

    fn lyrics_backdrop(&self, ui: &mut Ui, app: &App, area: Rect) {
        let image = app
            .now
            .as_ref()
            .and_then(|track| track.artwork.as_ref())
            .and_then(|artwork| self.cover(artwork))
            .and_then(|cover| cover.backdrop);
        let moving = !ui.ctx.theme.reduce_motion;
        let time = if moving { ui.ctx.time as f32 } else { 0.0 };
        if image.is_some() && moving {
            ui.ctx
                .request_repaint_after(std::time::Duration::from_millis(33));
        }
        let aspect = area.width() / area.height().max(1.0);
        let mut painter = ui.painter();
        painter.fill(area, Corner::Radius(0.0), Color::hex(0x221628));
        if let Some(image) = image {
            // Two windows onto the blurred cover drifting against each other.
            for (layer, (speed, alpha)) in [(0.11, 1.0), (-0.07, 0.5)].into_iter().enumerate() {
                let phase = time * speed + layer as f32 * 2.4;
                let width = 0.56 + 0.06 * (phase * 0.7).sin();
                let size = vec2(width, width / aspect.max(1.0));
                let centre = vec2(0.5 + 0.18 * phase.cos(), 0.5 + 0.18 * (phase * 1.3).sin());
                let mut uv = rect(
                    centre.x - size.x * 0.5,
                    centre.y - size.y * 0.5,
                    size.x,
                    size.y,
                );
                if layer == 1 {
                    std::mem::swap(&mut uv.min.x, &mut uv.max.x);
                }
                painter.image(area, Corner::Radius(0.0), image, uv, Color::white(alpha));
            }
        }
        painter.gradient(
            area,
            Corner::Radius(0.0),
            Color::black(0.24),
            Color::black(0.5),
            vec2(0.0, 1.0),
        );
    }

    /// The song position, carried forward between the engine's reports.
    pub(super) fn lyrics_position(&mut self, app: &App) -> f64 {
        let reported = app.position_ms();
        let playing = app.transport == am_audio::Transport::Playing;
        let seen = match self.lyrics_view.clock {
            Some((position, seen)) if position == reported && playing => seen,
            _ => Instant::now(),
        };
        self.lyrics_view.clock = Some((reported, seen));
        // The engine counts frames handed to the device; the sound leaves the
        // speakers a buffer later. Without this the words run ahead of the voice.
        let passed = seen.elapsed().as_secs_f64().min(1.0) - OUTPUT_LATENCY_S;
        (reported as f64 / 1000.0 + passed * f64::from(app.effect().speed)).max(0.0)
    }

    fn lyrics_lines(&mut self, ui: &mut Ui, app: &App, view: Rect) {
        let lines = app.lyrics();
        if lines.is_empty() {
            let message = app
                .error
                .as_deref()
                .unwrap_or(tr("Lyrics not available for this song"));
            let message = widgets::fitted(message, view.width() - 48.0, 20.0);
            let layout = ui.layout_text(&message, &TextStyle::new(20.0).weight(Weight::Semibold));
            ui.painter().text(
                view.center() - layout.size * 0.5,
                &layout,
                Color::white(0.7),
            );
            return;
        }

        if app.transport == am_audio::Transport::Playing {
            // 60 frames a second are enough for the sweep over the words, also
            // on faster screens. Springs still run at the screen's own rate.
            ui.ctx
                .request_repaint_after(std::time::Duration::from_millis(16));
        }
        let position = self.lyrics_position(app);
        // Plain lyrics carry no times: they are read and scrolled by hand.
        let plain = lines.iter().all(|line| line.begin == 0.0);
        let current = active_line(lines, position).filter(|_| !plain);
        if self.lyrics_view.song != lines[0].text {
            self.lyrics_view.song.clone_from(&lines[0].text);
            self.lyrics_view.manual = None;
            self.lyrics_view.scroll = 0.0;
        }

        let (left, width) = column(view);
        let size = (width / 17.0).clamp(24.0, 42.0).round();
        let gap = size * 0.85;

        // Lay the whole song out to know where each line sits.
        let mut blocks = Vec::with_capacity(lines.len());
        let mut tops = Vec::with_capacity(lines.len());
        let mut dots = None;
        let mut y = 0.0;
        let line_synced_karaoke = app.config().ui.line_synced_karaoke;
        for (index, line) in lines.iter().enumerate() {
            if let Some((from, to)) = interlude(lines, index) {
                let inside = position >= from && position < to - 0.3;
                let id = ui.make_id(("lyric-gap", index));
                let open = ui.ctx.animate_bool(id, inside, Tuning::SMOOTH);
                if open > 0.01 {
                    if inside {
                        dots = Some((y, open, ((position - from) / (to - from)) as f32));
                    }
                    y += (size + gap) * open;
                }
            }
            let synthesized = if line_synced_karaoke && !plain && line.syllables.is_empty() {
                line_synced_words(lines, index)
            } else {
                Vec::new()
            };
            let fallback = (!synthesized.is_empty()).then_some(synthesized.as_slice());
            let laid = block(ui, line, fallback, size, width);
            tops.push(y);
            y += laid.height + gap;
            blocks.push(laid);
        }

        let anchor = view.height() * 0.36;
        let follow = match (dots, current) {
            (Some((top, ..)), _) => top + size * 0.5 - anchor,
            (None, Some(index)) => tops[index] + blocks[index].height * 0.5 - anchor,
            (None, None) => -view.height() * 0.08,
        };
        let now = ui.ctx.time;
        let wheel_id = ui.make_id("lyrics-wheel");
        let wheel = ui.scroll_wheel(wheel_id, view, false, true).y;
        if wheel != 0.0 {
            let from = self
                .lyrics_view
                .manual
                .map_or(self.lyrics_view.scroll, |manual| manual.0);
            let to = (from - wheel).clamp(-anchor, (y - anchor).max(0.0));
            let until = if plain {
                f64::INFINITY
            } else {
                now + MANUAL_HOLD
            };
            self.lyrics_view.manual = Some((to, until));
        }
        if self.lyrics_view.manual.is_some_and(|manual| manual.1 < now) {
            self.lyrics_view.manual = None;
        }
        let manual = self.lyrics_view.manual;
        let tuning = if manual.is_some() {
            Tuning::SNAP
        } else {
            Tuning::new(0.62, 0.92)
        };
        let scroll_id = ui.make_id(("lyrics-scroll", &self.lyrics_view.song));
        let scroll = ui
            .ctx
            .animate(scroll_id, manual.map_or(follow, |m| m.0), tuning);
        self.lyrics_view.scroll = scroll;
        if manual.is_some() {
            ui.ctx
                .request_repaint_after(std::time::Duration::from_millis(100));
        }

        // Lines fade out towards the top and above the player.
        let mask = ui.painter().add_mask(
            view,
            Corner::Radius(0.0),
            false,
            Feather {
                left: 0.0,
                top: view.height() * 0.14,
                right: 0.0,
                bottom: view.height() * 0.22,
            },
        );

        if let Some((top, open, sung)) = dots {
            let y = view.min.y + top - scroll + size * 0.5;
            let breathe = 1.0 + 0.12 * (ui.ctx.time as f32 * 2.6).sin();
            let mut painter = ui.painter();
            painter.with_mask(mask, |painter| {
                for dot in 0..3 {
                    let lit = (sung * 3.0 - dot as f32).clamp(0.0, 1.0);
                    let radius = size * 0.17 * open * breathe;
                    let centre = vec2(left + size * 0.2 + dot as f32 * size * 0.62, y);
                    painter.fill(
                        rect(
                            centre.x - radius,
                            centre.y - radius,
                            radius * 2.0,
                            radius * 2.0,
                        ),
                        Corner::Radius(radius),
                        Color::white((0.25 + 0.75 * lit) * open),
                    );
                }
            });
        }

        for (index, (line, laid)) in lines.iter().zip(&blocks).enumerate() {
            let top = view.min.y + tops[index] - scroll;
            if top > view.max.y || top + laid.height < view.min.y {
                continue;
            }
            // A line stays lit while it is still sung under the next one, and
            // goes out when an interlude starts.
            let overlapping =
                current.is_some_and(|c| index < c) && line.end.is_some_and(|end| position < end);
            let active = (current == Some(index) && dots.is_none()) || overlapping;
            let bounds = rect(left - 10.0, top - 8.0, width + 20.0, laid.height + 16.0);
            let id = ui.make_id(("lyric-line", index));
            let response = ui.interact(id, bounds.intersect(view), Sense::Click);
            ui.ctx.focusable(response.id);
            ui.ctx.access_label(response.id, &line.text);
            ui.focus_ring(response.id, bounds, Corner::Radius(12.0));
            if response.clicked() && !plain {
                self.lyrics_view.manual = None;
                self.send(Message::Seek(line.begin as f32 * 1000.0));
            }

            let emphasis = ui
                .ctx
                .animate_bool(id.with("on"), active, Tuning::new(0.45, 0.82));
            let distance = current.map_or(index + 1, |c| c.abs_diff(index)).min(5) as f32;
            let resting = if plain {
                0.82
            } else if response.hovered {
                0.78
            } else if manual.is_some() {
                0.55
            } else {
                (0.46 - 0.06 * distance).max(0.18)
            };
            let blur = if plain || manual.is_some() || response.hovered {
                0.0
            } else {
                (distance - 1.0).max(0.0) * 0.8 * (1.0 - emphasis)
            };
            let blur = ui
                .ctx
                .animate(id.with("blur"), blur, Tuning::new(0.4, 1.0))
                .max(0.0);
            let look = Look {
                emphasis,
                resting,
                blur,
                size,
                position,
                origin: vec2(
                    if line.opposite { left + width } else { left },
                    top + laid.height * 0.5,
                ),
                mask,
            };
            let base = vec2(left, top);
            let mut painter = ui.painter();
            painter.with_mask(mask, |painter| {
                draw_words(painter, &laid.words, base, 1.0, &look);
                draw_words(painter, &laid.background, base, 0.72, &look);
            });
        }
    }
}
