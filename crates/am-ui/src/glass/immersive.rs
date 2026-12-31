//! The immersive look of the large player: it takes the whole window, with the
//! music video behind a tall clock, the queue, the words being sung and a thin
//! glass bar.

use crate::lang::{fill, tr};
use std::time::Duration;

use am_applemusic::lyrics::{active_line, LyricLine, Syllable};
use chrono::{Datelike, Timelike};
use rust_glass::prelude::*;
use rust_glass::Tilt;

use super::lyrics::INTERLUDE;
use super::{clock, GlassApp};
use crate::chrome::TITLE_BAR;
use crate::theme;
use crate::widgets;
use crate::{song_tone, App, Message};

/// Pause between two frames of the light and of the drifting cover.
pub(super) const DRIFT: Duration = Duration::from_millis(33);
/// The same while a video plays, which already asks for its own frames.
const DRIFT_WITH_VIDEO: Duration = Duration::from_millis(80);
/// How long the covers stay after the song changes, in seconds.
const COVERS_HOLD: f64 = 3.5;
/// Words shown together at most, and their letters.
const CHUNK_WORDS: usize = 3;
const CHUNK_LETTERS: usize = 16;
/// How long the last words stay after they are sung, in seconds.
const LINGER: f64 = 0.8;
/// How long a word takes to appear, in seconds.
const POP: f64 = 0.16;

#[derive(Default)]
pub(super) struct Immersive {
    queue_hidden: bool,
    /// Put back in the window from full screen, until it is closed.
    pub(super) windowed: bool,
    /// Only the current song of the queue is shown.
    queue_folded: bool,
    /// Rows scrolled past, and the song for which they were.
    queue_scroll: f32,
    queue_song: String,
    /// The song on screen and when it started to be shown.
    song: String,
    since: f64,
    /// Seconds of movement so far.
    phase: f32,
    /// Like `phase`, but only while the music plays.
    beat: f32,
    /// The song whose lyrics were asked for from here.
    lyrics_requested: String,
}

/// A few words shown together, each with the moment it is sung.
#[derive(Debug, PartialEq)]
struct Chunk {
    words: Vec<(String, f64)>,
    begin: f64,
}

/// Splits a line in groups of a few words. A line without word timing appears
/// whole.
fn chunks(line: &LyricLine) -> Vec<Chunk> {
    chunks_with_syllables(line, &line.syllables)
}

fn chunks_with_syllables(line: &LyricLine, syllables: &[Syllable]) -> Vec<Chunk> {
    if syllables.is_empty() {
        let words: Vec<_> = line
            .text
            .split_whitespace()
            .map(|word| (word.to_string(), line.begin))
            .collect();
        return if words.is_empty() {
            Vec::new()
        } else {
            vec![Chunk {
                words,
                begin: line.begin,
            }]
        };
    }
    let mut words: Vec<(String, f64)> = Vec::new();
    let mut joined = false;
    for syllable in syllables {
        match words.last_mut().filter(|_| joined) {
            Some((word, _)) => word.push_str(&syllable.text),
            None => words.push((syllable.text.clone(), syllable.begin)),
        }
        joined = !syllable.space_after;
    }
    let mut chunks: Vec<Chunk> = Vec::new();
    let mut letters = 0;
    let mut closed = true;
    for (word, begin) in words {
        let length = word.chars().count();
        let ends = word.ends_with([',', '.', '!', '?', ';', ':']);
        match chunks.last_mut() {
            Some(chunk)
                if !closed
                    && chunk.words.len() < CHUNK_WORDS
                    && letters + length <= CHUNK_LETTERS =>
            {
                letters += length;
                chunk.words.push((word, begin));
            }
            _ => {
                letters = length;
                chunks.push(Chunk {
                    words: vec![(word, begin)],
                    begin,
                });
            }
        }
        closed = ends;
    }
    chunks
}

/// The words to show at `position`, with the number of their line and group.
fn current_words(
    lines: &[LyricLine],
    position: f64,
    line_synced_karaoke: bool,
) -> Option<(usize, usize, Chunk)> {
    // Plain lyrics carry no times.
    if lines.iter().all(|line| line.begin == 0.0) {
        return None;
    }
    let index = active_line(lines, position)?;
    let line = &lines[index];
    let next = lines.get(index + 1).map_or(f64::INFINITY, |l| l.begin);
    let synthesized = if line_synced_karaoke && line.syllables.is_empty() {
        super::lyrics::line_synced_words(lines, index)
    } else {
        Vec::new()
    };
    let estimated_end = synthesized
        .last()
        .map_or_else(|| next.min(line.begin + 6.0), |word| word.end);
    let end = line.end.unwrap_or(estimated_end);
    if position > end + LINGER {
        return None;
    }
    let mut chunks = if synthesized.is_empty() {
        chunks(line)
    } else {
        chunks_with_syllables(line, &synthesized)
    };
    let group = chunks.iter().rposition(|c| c.begin <= position)?;
    Some((index, group, chunks.swap_remove(group)))
}

/// Whether nothing is sung for long enough to show the covers: without timed
/// lyrics, or in a silence of at least `INTERLUDE` seconds. They leave a little
/// before the voice comes back.
fn silence(lines: &[LyricLine], position: f64, line_synced_karaoke: bool) -> bool {
    const LEAVE: f64 = 0.6;
    if lines.iter().all(|line| line.begin == 0.0) {
        return true;
    }
    let index = active_line(lines, position);
    let from = index.map_or(0.0, |index| {
        let line = &lines[index];
        let end = if line_synced_karaoke && line.syllables.is_empty() {
            super::lyrics::line_synced_words(lines, index)
                .last()
                .map_or(line.begin + 6.0, |word| word.end)
        } else {
            line.end.unwrap_or(line.begin + 6.0)
        };
        end + LINGER
    });
    let to = match index {
        Some(index) => lines.get(index + 1),
        None => lines.first(),
    }
    .map_or(f64::INFINITY, |line| line.begin);
    to - from >= INTERLUDE - LINGER && (from..to - LEAVE).contains(&position)
}

/// The look of a group of words.
#[derive(Clone, Copy, PartialEq)]
enum Dress {
    /// Heavy italics with a thick edge.
    Poster,
    /// Each word on a colored card.
    Cards,
    /// Capital letters.
    Shout,
}

const YELLOW: Color = Color::hex(0xFFE45C);
const PINK: Color = Color::hex(0xFF7FA8);
/// Card and ink of the words on cards.
const CARDS: [(u32, u32); 3] = [
    (0xFF9DB5, 0x8E0F33),
    (0x2F8F3A, 0xF4F06A),
    (0xFFD35A, 0xA3262A),
];

fn dress(line: usize, chunk: &Chunk) -> Dress {
    match line % 4 {
        1 => Dress::Cards,
        3 if chunk.words.len() <= 2 => Dress::Shout,
        _ => Dress::Poster,
    }
}

/// The part of a picture that fills `area` without being stretched.
fn fill_uv(area: Rect, picture: Vec2, zoom: f32, drift: Vec2) -> Rect {
    let wanted = area.width() / area.height().max(1.0);
    let has = picture.x / picture.y.max(1.0);
    let size = if wanted > has {
        vec2(1.0, has / wanted)
    } else {
        vec2(wanted / has, 1.0)
    } * (1.0 / zoom.max(1.0));
    let spare = vec2(1.0, 1.0) - size;
    rect(
        spare.x * (0.5 + 0.5 * drift.x),
        spare.y * (0.5 + 0.5 * drift.y),
        size.x,
        size.y,
    )
}

/// A small round button on dark glass. Returns whether it was clicked.
fn round_button(ui: &mut Ui, centre: Vec2, icon: Icon, name: &str) -> bool {
    let area = Rect::from_center_size(centre, vec2(32.0, 32.0));
    let response = ui.interact(ui.make_id(("immersive", name)), area, Sense::Click);
    ui.ctx.focusable(response.id);
    ui.ctx.access_label(response.id, name);
    if response.hovered {
        tooltip(ui.ctx, response.id, area, name);
    }
    let fill = if response.hovered { 0.62 } else { 0.42 };
    ui.painter().fill(area, Corner::Capsule, Color::black(fill));
    ui.painter().icon(centre, 16.0, icon, Color::white(0.92));
    ui.focus_ring(response.id, area, Corner::Capsule);
    response.clicked
}

impl GlassApp {
    /// Draws the player over the whole window. It comes up from the bottom:
    /// `shown` goes from 0 to 1.
    pub(super) fn draw_immersive(&mut self, ctx: &mut Context, app: &App, shown: f32) {
        let Some(track) = app.now.as_ref() else {
            return;
        };
        let screen = ctx.screen;
        let area = screen.translate(vec2(0.0, screen.height() * (1.0 - shown)));
        let playing = app.transport == am_audio::Transport::Playing;
        let moving = !ctx.theme.reduce_motion;
        let now = ctx.time;
        let state = &mut self.big_player.immersive;
        if state.song != track.id.0 {
            state.song.clone_from(&track.id.0);
            state.since = now;
        }
        if moving {
            state.phase += ctx.dt.min(0.1);
            if playing {
                state.beat += ctx.dt.min(0.1);
            }
            ctx.request_repaint_after(if self.big_player.motion.image.is_some() {
                DRIFT_WITH_VIDEO
            } else {
                DRIFT
            });
        }
        // A song restored at startup has no lyrics yet.
        if app.lyrics().is_empty()
            && app.lyrics_available()
            && self.big_player.immersive.lyrics_requested != track.id.0
        {
            self.big_player.immersive.lyrics_requested = track.id.0.clone();
            self.send(Message::LoadLyrics(track.id.0.clone()));
        }

        // White on a dark picture in both themes.
        let dark = ctx.theme.dark;
        ctx.theme.dark = true;
        song_tone::set_dark(true);
        let layer = ctx.layer(Id::new("immersive-player"), Order::Window);
        let mut ui = Ui::new(ctx, layer, Id::new("immersive-player"), area);
        ui.surface = Surface::Glass { dark: 1.0 };
        let ui = &mut ui;
        // Nothing below is to be clicked through it.
        ui.interact(ui.make_id("ground"), area, Sense::Click);
        self.immersive_backdrop(ui, app, area);
        self.edge_light(ui, area);

        let narrow = area.width() < 900.0;
        let clock_height = (area.height() * 0.2).clamp(80.0, 300.0);
        let clock_top = area.min.y + TITLE_BAR + 4.0;
        draw_clock(ui, area.center().x, clock_top, clock_height);

        let bar_height = 72.0;
        let bar_width = (area.width() - 32.0).min((area.width() * 0.46).max(900.0));
        let bar = rect(
            area.center().x - bar_width * 0.5,
            area.max.y - bar_height - 34.0,
            bar_width,
            bar_height,
        );
        let top = clock_top + clock_height + 30.0;
        let stage = rect(
            area.min.x,
            top,
            area.width(),
            (bar.min.y - 48.0 - top).max(60.0),
        );
        let queue_hidden = self.big_player.immersive.queue_hidden;
        let queue = ui.ctx.animate_bool(
            Id::new("immersive-queue"),
            !queue_hidden && !narrow,
            Tuning::SMOOTH,
        );
        if queue > 0.01 {
            // At the side of the clock and of the bar, so it can be taller than
            // what is between them.
            let top = area.min.y + TITLE_BAR + 34.0;
            let side = rect(area.min.x, top, area.width(), bar.min.y - 20.0 - top);
            self.immersive_queue(ui, app, side, queue.min(1.0));
        }

        let position = self.lyrics_position(app);
        let line_synced_karaoke = app.config().ui.line_synced_karaoke;
        let words = current_words(app.lyrics(), position, line_synced_karaoke);
        let recent = now - self.big_player.immersive.since < COVERS_HOLD;
        if recent {
            let left = COVERS_HOLD - (now - self.big_player.immersive.since);
            ui.ctx
                .request_repaint_after(Duration::from_secs_f64(left.max(0.01)));
        }
        let covers = recent || silence(app.lyrics(), position, line_synced_karaoke);
        let covers_shown =
            ui.ctx
                .animate_bool(Id::new("immersive-covers"), covers, Tuning::new(0.45, 1.0));
        if covers_shown > 0.01 {
            self.cover_flow(ui, app, stage, covers_shown.min(1.0), covers);
        }
        if let Some((line, group, chunk)) = words.filter(|_| covers_shown < 0.6) {
            let alpha = 1.0 - covers_shown / 0.6;
            draw_words(ui, stage, (line, group), &chunk, position, alpha);
            if moving && playing {
                // Every frame while a word appears, then the next word.
                let wait = chunk
                    .words
                    .iter()
                    .filter(|(_, at)| position < at + POP)
                    .map(|(_, at)| (at - position).max(0.016))
                    .fold(f64::INFINITY, f64::min);
                if wait.is_finite() {
                    ui.ctx.request_repaint_after(Duration::from_secs_f64(wait));
                }
            }
        }

        let buttons = vec2(bar.max.x - 20.0, bar.min.y - 26.0);
        if round_button(ui, buttons, Icon::ChevronDown, tr("Close the Player")) {
            self.big_player.open = false;
        }
        let at = buttons - vec2(40.0, 0.0);
        if round_button(ui, at, Icon::Window, tr("Switch to the Classic Player")) {
            self.send(Message::SetPlayerStyle(am_config::PlayerStyle::Classic));
        }
        if !narrow {
            let name = if queue_hidden {
                tr("Show Queue")
            } else {
                tr("Hide Queue")
            };
            if round_button(ui, at - vec2(80.0, 0.0), Icon::Layers, name) {
                self.big_player.immersive.queue_hidden = !queue_hidden;
            }
        }
        let name = if self.big_player.fullscreen {
            tr("Exit Full Screen")
        } else {
            tr("Full Screen")
        };
        if round_button(ui, at - vec2(40.0, 0.0), Icon::ChevronsUpDown, name) {
            self.big_player.immersive.windowed = self.big_player.fullscreen;
            ui.ctx.request_repaint();
        }
        self.immersive_bar(ctx, app, bar);
        song_tone::set_dark(dark);
        ctx.theme.dark = dark;
    }

    fn immersive_backdrop(&mut self, ui: &mut Ui, app: &App, area: Rect) {
        let artwork = app.now.as_ref().and_then(|track| track.artwork.as_ref());
        let phase = self.big_player.immersive.phase;
        ui.painter()
            .fill(area, Corner::Radius(0.0), Color::hex(0x0B0B10));
        let motion = &self.big_player.motion;
        let video = motion.image.map(|image| (image, motion.size));
        let id = Id::new(("immersive-video", motion.song.as_str()));
        let over = ui
            .ctx
            .animate_bool(id, video.is_some(), Tuning::new(0.8, 1.0))
            .clamp(0.0, 1.0);
        if over < 0.995 {
            // Out of focus, so that a cover with a title on it does not fight
            // with the words above it.
            if let Some(soft) = artwork
                .and_then(|artwork| self.cover(artwork))
                .and_then(|cover| cover.backdrop)
            {
                let uv = fill_uv(area, vec2(1.0, 1.0), 1.0, Vec2::ZERO);
                ui.painter()
                    .image(area, Corner::Radius(0.0), soft, uv, Color::WHITE);
            }
            if let Some(cover) = self.large_artwork(artwork) {
                let zoom = 1.12 + 0.06 * (phase * 0.08).sin();
                let drift = vec2((phase * 0.05).sin(), (phase * 0.037).cos()) * 0.7;
                let uv = fill_uv(area, vec2(1.0, 1.0), zoom, drift);
                ui.painter()
                    .image(area, Corner::Radius(0.0), cover, uv, Color::white(0.5));
            }
        }
        if let Some((image, size)) = video {
            // Without the black bands of a film above and below the picture.
            let inside = 1.0 - 2.0 * self.big_player.motion.bands.unwrap_or(0.0);
            let uv = fill_uv(area, vec2(size.x, size.y * inside), 1.0, Vec2::ZERO);
            let uv = rect(
                uv.min.x,
                0.5 + (uv.min.y - 0.5) * inside,
                uv.width(),
                uv.height() * inside,
            );
            ui.painter()
                .image(area, Corner::Radius(0.0), image, uv, Color::white(over));
        }
        // Darker where the clock, the queue and the bar are read.
        let mut painter = ui.painter();
        painter.gradient(
            area,
            Corner::Radius(0.0),
            Color::black(0.38),
            Color::black(0.12),
            vec2(1.0, 0.0),
        );
        // The names in the queue have to be read on any video.
        if area.width() >= 900.0 && !self.big_player.immersive.queue_hidden {
            let side = rect(area.min.x, area.min.y, area.width() * 0.36, area.height());
            painter.gradient(
                side,
                Corner::Radius(0.0),
                Color::black(0.42),
                Color::black(0.0),
                vec2(1.0, 0.0),
            );
        }
        let low = rect(
            area.min.x,
            area.min.y + area.height() * 0.5,
            area.width(),
            area.height() * 0.5,
        );
        painter.gradient(
            low,
            Corner::Radius(0.0),
            Color::black(0.0),
            Color::black(0.5),
            vec2(0.0, 1.0),
        );
    }

    /// Uneven light along the edges of the window, in two colors of the song.
    fn edge_light(&mut self, ui: &mut Ui, area: Rect) {
        let phase = self.big_player.immersive.phase;
        let (first, second) = song_pair();
        let sides = [
            (area.min, vec2(area.width(), 0.0)),
            (vec2(area.max.x, area.min.y), vec2(0.0, area.height())),
            (area.max, vec2(-area.width(), 0.0)),
            (vec2(area.min.x, area.max.y), vec2(0.0, -area.height())),
        ];
        let around = 2.0 * (area.width() + area.height());
        let mut painter = ui.painter();
        painter.clip = area;
        let mut travelled = 0.0;
        for (from, run) in sides {
            let length = run.length();
            let count = (length / 48.0).round().max(4.0);
            for step in 0..count as usize {
                let along = (step as f32 + 0.5) / count;
                let turn = (travelled + along * length) / around * std::f32::consts::TAU;
                // Whole numbers of waves, so that the ends of the loop meet.
                let swell = 0.5
                    + 0.28 * (turn * 7.0 + phase * 0.9).sin()
                    + 0.22 * (turn * 17.0 - phase * 1.3).sin();
                let blend = 0.5 + 0.5 * (turn * 2.0 - phase * 0.45).sin();
                let centre = from + run * along;
                let depth = 10.0 + 66.0 * swell * swell;
                let size = if run.x.abs() > 0.0 {
                    vec2(length / count * 3.0, depth)
                } else {
                    vec2(depth, length / count * 3.0)
                };
                painter.shadow(
                    Rect::from_center_size(centre, size),
                    Corner::Capsule,
                    17.0,
                    first.lerp(second, blend).alpha(0.34 + 0.2 * swell),
                );
            }
            travelled += length;
        }
    }

    /// The song being played and the ones after it, on the left: a column
    /// turned towards the middle of the window, with the current song on a card
    /// that comes forward.
    ///
    /// Sizes are those of the picture it was modelled on, times `unit`.
    fn immersive_queue(&mut self, ui: &mut Ui, app: &App, stage: Rect, shown: f32) {
        const CARD: Rect = rect(0.0, 36.5, 266.0, 52.7);
        const FIRST: f32 = 96.0;
        const ROW: f32 = 38.7;
        const ART: f32 = 29.8;
        const WIDTH: f32 = 248.0;
        const MOST: usize = 7;

        let Some(now) = app.now.as_ref() else {
            return;
        };
        // A fifth of the window, as long as a few rows still fit.
        let unit = (stage.width() * 0.2 / 165.0)
            .max(1.4)
            .min(stage.height() / (FIRST + 4.0 * ROW))
            .min(3.4);
        let room = ((stage.height() / unit - FIRST + 6.0) / ROW)
            .floor()
            .clamp(0.0, MOST as f32);
        let left = stage.min.x + (stage.width() * 0.05).max(44.0) - 40.0 * (1.0 - shown);
        let height = (FIRST + room * ROW - 6.0) * unit;
        let top = stage.min.y + (stage.height() - height).max(0.0) * 0.5;
        let place = |area: Rect| Rect {
            min: vec2(left, top) + area.min * unit,
            max: vec2(left, top) + area.max * unit,
        };
        let axis = vec2(left, top + height * 0.52);
        let column = Tilt {
            axis,
            depth: 0.0008 / unit,
            squeeze: 0.69,
        };
        // Nearer to the eye, so it narrows less.
        let front = Tilt {
            depth: 0.0006 / unit,
            ..column
        };
        let ink = readable_ink(song_pair().0);

        // A song played on its own is not in the queue.
        let listed = app
            .queue
            .get(app.queue_index)
            .is_some_and(|track| track.id == now.id);
        let next = if listed { app.queue_index + 1 } else { 0 };
        let waiting = app.queue.get(next..).unwrap_or_default();
        let folded = self.big_player.immersive.queue_folded;
        let rows = if folded {
            0
        } else {
            waiting.len().min(room as usize)
        };

        // The wheel moves the list a row at a time.
        let last = waiting.len().saturating_sub(rows);
        let list = place(rect(0.0, FIRST, WIDTH, ROW * rows as f32));
        let wheel_id = ui.make_id("immersive-queue-wheel");
        let wheel = ui
            .scroll_wheel(wheel_id, column.bounds(list), false, true)
            .y;
        let state = &mut self.big_player.immersive;
        if state.queue_song != now.id.0 {
            state.queue_song.clone_from(&now.id.0);
            state.queue_scroll = 0.0;
        }
        state.queue_scroll = (state.queue_scroll - wheel / (ROW * unit)).clamp(0.0, last as f32);
        let skipped = (state.queue_scroll.round() as usize).min(last);

        self.queue_header(ui, app, now, waiting, &place, column, unit, shown);

        for row in 0..rows {
            let index = next + skipped + row;
            let Some(track) = app.queue.get(index) else {
                break;
            };
            let y = FIRST + row as f32 * ROW;
            let area = place(rect(-5.0, y - 4.0, WIDTH, ROW - 1.0));
            let id = ui.make_id(("queue-row", row));
            let response = ui.interact(id, column.bounds(area), Sense::Click);
            ui.ctx.access_label(response.id, &track.title);
            // The card shades the first row, and the last one fades away.
            let end = row + 1 == rows && rows > 2;
            let (title, artist, cover) = if response.hovered {
                (1.0, 0.9, 1.0)
            } else if row == 0 {
                (0.78, 0.62, 0.9)
            } else if end {
                (0.9, 0.55, 0.8)
            } else {
                (1.0, 0.72, 1.0)
            };
            if response.hovered {
                ui.ctx.cursor = rust_glass::context::Cursor::Pointer;
                tilted(ui, column).fill(
                    area,
                    Corner::Radius(8.0 * unit),
                    Color::white(0.1 * shown),
                );
            }
            let art = place(rect(0.0, y, ART, ART));
            self.queue_cover(ui, column, art, 5.0 * unit, track, cover * shown);
            let room = (WIDTH - 48.0) * unit;
            for (text, size, weight, alpha, baseline) in [
                (&track.title, 12.2, Weight::Semibold, title, 13.3),
                (&track.artist, 10.6, Weight::Medium, artist, 27.6),
            ] {
                let at = place(rect(40.7, y + baseline, 0.0, 0.0)).min;
                let style = TextStyle::new(size * unit).weight(weight);
                let color = Color::white(alpha * shown);
                tilted_text(ui, column, text, at, room, &style, color);
            }
            if response.clicked {
                self.send(Message::PlayQueued(index));
            }
            if response.secondary_clicked || ui.ctx.popup_open(response.id.with("ctx")) {
                self.track_menu(ui, &response, track, app);
            }
        }

        if rows > 0 {
            // A hair line shows how much of the queue is in sight.
            let from = CARD.max.y;
            let length = FIRST + ROW * rows as f32 - 6.0 - from;
            let line = place(rect(WIDTH, from, 1.0, length));
            let mut painter = tilted(ui, column);
            painter.fill(line, Corner::Capsule, Color::white(0.13 * shown));
            if last > 0 {
                let share = (rows as f32 / waiting.len() as f32).max(0.08);
                let start = (1.0 - share) * skipped as f32 / last as f32;
                let thumb = rect(WIDTH, from + length * start, 1.0, length * share);
                painter.fill(place(thumb), Corner::Capsule, Color::white(0.2 * shown));
            }
        }

        self.queue_card(ui, app, now, place(CARD), front, unit, ink, shown);
    }

    /// Four covers, the name of the list and the repeat button.
    #[allow(clippy::too_many_arguments)]
    fn queue_header(
        &mut self,
        ui: &mut Ui,
        app: &App,
        now: &am_core::Track,
        waiting: &[am_core::Track],
        place: &dyn Fn(Rect) -> Rect,
        tilt: Tilt,
        unit: f32,
        shown: f32,
    ) {
        // Different covers first: an album would show the same one four times.
        let mut covers: Vec<&am_core::Track> = Vec::new();
        for track in std::iter::once(now).chain(waiting.iter().take(24)) {
            if covers.len() < 4 && covers.iter().all(|seen| seen.artwork != track.artwork) {
                covers.push(track);
            }
        }
        let whole = place(rect(0.0, 0.0, 40.0, 40.0));
        let mask = tilted(ui, tilt).add_mask(
            whole,
            Corner::Radius(6.0 * unit),
            false,
            rust_glass::paint::Feather::default(),
        );
        for tile in 0..4 {
            let area = if covers.len() < 2 {
                whole
            } else {
                let (x, y) = ((tile % 2) as f32 * 20.0, (tile / 2) as f32 * 20.0);
                place(rect(x, y, 20.0, 20.0))
            };
            // Two covers sit on the diagonals, three repeat the first one.
            let pick = match covers.len() {
                2 => [0, 1, 1, 0][tile],
                count => tile % count.max(1),
            };
            if let Some(image) = covers
                .get(pick)
                .and_then(|track| self.artwork(track.artwork.as_ref()))
            {
                let all = rect(0.0, 0.0, 1.0, 1.0);
                let mut painter = tilted(ui, tilt);
                painter.with_mask(mask, |painter| {
                    painter.image(area, Corner::Radius(0.0), image, all, Color::white(shown));
                });
            }
            if covers.len() < 2 {
                break;
            }
        }

        let folded = self.big_player.immersive.queue_folded;
        let head = place(rect(46.0, 0.0, 160.0, 34.0));
        let id = ui.make_id("immersive-queue-head");
        let response = ui.interact(id, tilt.bounds(head), Sense::Click);
        ui.ctx.focusable(response.id);
        ui.ctx.access_label(
            response.id,
            if folded {
                tr("Show Next Songs")
            } else {
                tr("Hide Next Songs")
            },
        );
        if response.clicked {
            self.big_player.immersive.queue_folded = !folded;
        }
        let style = TextStyle::new(13.8 * unit).weight(Weight::Bold);
        let at = place(rect(50.7, 15.2, 0.0, 0.0)).min;
        let room = 150.0 * unit;
        let title = tr("Keep Listening");
        let color = Color::white(0.98 * shown);
        let end = tilted_text(ui, tilt, title, at, room, &style, color);
        let style = TextStyle::new(10.4 * unit);
        let below = place(rect(50.7, 30.7, 0.0, 0.0)).min;
        let color = Color::white(0.72 * shown);
        let name = tr("Up Next on Apple Music");
        tilted_text(ui, tilt, name, below, room, &style, color);
        // The arrow points right while the list is folded.
        let turn = if folded { -1.571_f32 } else { 0.0 };
        let centre = vec2(end + 9.0 * unit, at.y - 4.3 * unit);
        let corner = |x: f32, y: f32| {
            let (sin, cos) = turn.sin_cos();
            centre + vec2(x * cos - y * sin, x * sin + y * cos) * unit
        };
        let mut painter = tilted(ui, tilt);
        for x in [-3.2, 3.2] {
            painter.line(
                corner(x, -1.6),
                corner(0.0, 1.6),
                1.3 * unit,
                Color::white(0.85 * shown),
            );
        }

        let button = place(rect(214.0, 1.8, 24.0, 24.0));
        let id = ui.make_id("immersive-queue-repeat");
        let response = ui.interact(id, tilt.bounds(button), Sense::Click);
        ui.ctx.focusable(response.id);
        let name = app.repeat.label();
        ui.ctx.access_label(response.id, name);
        if response.hovered {
            tooltip(ui.ctx, response.id, response.rect, name);
        }
        if response.clicked {
            self.send(Message::CycleRepeat);
        }
        let active = app.repeat != crate::Repeat::Off;
        let ink = if active {
            readable_ink(song_pair().0)
        } else {
            Color::WHITE
        };
        let lit = if response.hovered { 0.24 } else { 0.13 };
        let centre = button.center();
        let mut painter = tilted(ui, tilt);
        painter.fill(button, Corner::Capsule, Color::black(0.3 * shown));
        painter.fill(button, Corner::Capsule, Color::white(lit * shown));
        let ink = ink.alpha(0.95 * shown);
        // Open at the top, where the arrow head is.
        let radius = 4.6 * unit;
        painter.arc(
            centre,
            radius + 0.7 * unit,
            1.4 * unit,
            -0.55,
            5.35,
            ink,
            ink,
        );
        let tip = centre + vec2(2.2 * unit, -radius);
        for y in [-2.7, 2.7] {
            painter.line(tip, tip + vec2(-2.8, y) * unit, 1.4 * unit, ink);
        }
    }

    /// The current song on a thick slab of glass lit from below.
    #[allow(clippy::too_many_arguments)]
    fn queue_card(
        &mut self,
        ui: &mut Ui,
        app: &App,
        track: &am_core::Track,
        card: Rect,
        tilt: Tilt,
        unit: f32,
        ink: Color,
        shown: f32,
    ) {
        let id = ui.make_id("immersive-queue-card");
        let response = ui.interact(id, tilt.bounds(card), Sense::Click);
        ui.ctx.access_label(response.id, &track.title);
        if response.secondary_clicked || ui.ctx.popup_open(response.id.with("ctx")) {
            self.track_menu(ui, &response, track, app);
        }
        let corner = Corner::Radius(10.0 * unit);
        let mut painter = tilted(ui, tilt);
        painter.shadow(
            card.translate(vec2(0.0, 7.0 * unit)),
            corner,
            9.0 * unit,
            Color::black(0.5 * shown),
        );
        // The side of the slab, seen past the left edge.
        let side = Rect {
            min: card.min + vec2(-9.5, 1.8) * unit,
            max: card.max + vec2(-6.0, 1.2) * unit,
        };
        painter.gradient(
            side,
            corner,
            Color::hex(0x8F857F).lerp(ink, 0.06).alpha(shown),
            Color::hex(0xD9CDC6).lerp(ink, 0.12).alpha(shown),
            vec2(0.0, 1.0),
        );
        // The rim below catches the light.
        painter.gradient(
            card.translate(vec2(0.0, 1.3 * unit)),
            corner,
            Color::hex(0xF3E4DA).alpha(shown),
            Color::hex(0xBFA99C).alpha(shown),
            vec2(1.0, 0.0),
        );
        let tone = song_tone::song(Color::gray(0.45));
        painter.gradient(
            card,
            corner,
            Color::hex(0x6B7266).lerp(tone, 0.06).alpha(shown),
            Color::hex(0x474A4A).lerp(tone, 0.05).alpha(shown),
            vec2(1.0, 0.0),
        );
        painter.gradient(
            card,
            corner,
            Color::white(0.05 * shown),
            Color::black(0.12 * shown),
            vec2(0.0, 1.0),
        );
        painter.stroke(card, corner, 0.9 * unit, Color::white(0.42 * shown));
        let glow = painter.add_mask(
            Rect {
                min: card.min + vec2(-4.0, 34.0) * unit,
                max: card.max + vec2(4.0, 4.0) * unit,
            },
            Corner::Radius(0.0),
            false,
            rust_glass::paint::Feather {
                top: 14.0 * unit,
                ..Default::default()
            },
        );
        painter.with_mask(glow, |painter| {
            painter.stroke(card, corner, 5.0 * unit, ink.alpha(0.22 * shown));
            painter.stroke(card, corner, 1.9 * unit, ink.alpha(shown));
        });

        let art = Rect::from_min_size(card.min + vec2(12.5, 10.4) * unit, vec2(32.0, 32.0) * unit);
        tilted(ui, tilt).shadow(
            art,
            Corner::Radius(6.0 * unit),
            3.0 * unit,
            Color::black(0.3 * shown),
        );
        self.queue_cover(ui, tilt, art, 6.0 * unit, track, shown);
        let room = 176.0 * unit;
        for (text, size, weight, color, baseline) in [
            (&track.title, 13.6, Weight::Semibold, ink, 23.5),
            (
                &track.artist,
                11.4,
                Weight::Medium,
                Color::white(0.92),
                39.0,
            ),
        ] {
            let at = card.min + vec2(55.7, baseline) * unit;
            let style = TextStyle::new(size * unit).weight(weight);
            tilted_text(ui, tilt, text, at, room, &style, color.fade(shown));
        }
        // They tell whether the music plays: still while it is paused.
        let phase = self.big_player.immersive.beat;
        let mut painter = tilted(ui, tilt);
        for (bar, rest) in [1.0, 0.55, 0.65, 0.35].into_iter().enumerate() {
            let speed = 5.1 + bar as f32 * 1.7;
            let swing = 0.32 * ((phase * speed).cos() - 1.0) * if bar == 0 { 1.0 } else { -0.35 };
            let height = 13.0 * (rest + swing).clamp(0.2, 1.0);
            let x = 240.0 + bar as f32 * 4.1;
            painter.fill(
                Rect::from_min_size(
                    card.min + vec2(x, 33.4 - height) * unit,
                    vec2(2.2, height) * unit,
                ),
                Corner::Radius(0.6 * unit),
                ink.fade(shown),
            );
        }
    }

    fn queue_cover(
        &self,
        ui: &mut Ui,
        tilt: Tilt,
        area: Rect,
        radius: f32,
        track: &am_core::Track,
        alpha: f32,
    ) {
        let corner = Corner::Radius(radius);
        let image = self.artwork(track.artwork.as_ref());
        let mut painter = tilted(ui, tilt);
        match image {
            Some(image) => {
                let all = rect(0.0, 0.0, 1.0, 1.0);
                painter.image(area, corner, image, all, Color::white(alpha));
            }
            None => painter.fill(area, corner, Color::white(0.14 * alpha)),
        }
    }

    /// The covers around the current song, turned away from the middle.
    fn cover_flow(&mut self, ui: &mut Ui, app: &App, stage: Rect, shown: f32, active: bool) {
        let Some(now) = app.now.as_ref() else {
            return;
        };
        let listed = app
            .queue
            .get(app.queue_index)
            .is_some_and(|track| track.id == now.id);
        let single = std::slice::from_ref(now);
        let (tracks, current) = if listed {
            (app.queue.as_slice(), app.queue_index)
        } else {
            (single, 0)
        };
        let side = (stage.height() * 0.62)
            .min(stage.width() * 0.34)
            .clamp(60.0, 420.0);
        let centre = vec2(stage.center().x, stage.min.y + stage.height() * 0.44);
        let middle = ui
            .ctx
            .animate(Id::new("cover-flow"), current as f32, Tuning::new(0.5, 0.9));
        // A jump far away in the queue does not flick through all of it.
        let middle = middle.clamp(current as f32 - 3.0, current as f32 + 3.0);
        let first = (middle.round() as usize).saturating_sub(3);
        let mut visible: Vec<_> = tracks.iter().enumerate().skip(first).take(7).collect();
        visible.sort_by(|a, b| {
            let far = |index: usize| (index as f32 - middle).abs();
            far(b.0).total_cmp(&far(a.0))
        });
        for (index, track) in visible {
            let offset = index as f32 - middle;
            let far = offset.abs();
            let alpha = shown * (3.6 - far).clamp(0.0, 1.0);
            let Some(image) = self.artwork(track.artwork.as_ref()) else {
                continue;
            };
            let turned = turned_cover(ui, centre, side, offset, image, alpha);
            if !active || index == current {
                continue;
            }
            let response = ui.interact(ui.make_id(("cover-flow", index)), turned, Sense::Click);
            ui.ctx.access_label(response.id, &track.title);
            if response.clicked {
                self.send(Message::PlayQueued(index));
            }
        }
        let width = stage.width().min(460.0) - 32.0;
        for (text, size, weight, alpha, y) in [
            (&now.title, 20.0, Weight::Bold, 1.0, 16.0),
            (&now.artist, 15.0, Weight::Regular, 0.75, 43.0),
        ] {
            let fitted = widgets::fitted(text, width, size);
            let layout = ui.layout_text(&fitted, &TextStyle::new(size).weight(weight));
            let at = vec2(centre.x - layout.size.x * 0.5, centre.y + side * 0.5 + y);
            ui.painter().text(at, &layout, Color::white(alpha * shown));
        }
    }

    fn immersive_bar(&mut self, ctx: &mut Context, app: &App, area: Rect) {
        let mut material = theme::regular(true);
        material.tint = material.tint.map(|tint| song_tone::glass(tint, true));
        Panel::new("immersive-bar", area)
            // Above the player itself, which a click brings forward.
            .order(Order::Modal)
            .corner(Corner::Radius(22.0))
            .material(material)
            .padding(10.0)
            .show(ctx, |ui| {
                ui.surface = Surface::Glass { dark: 1.0 };
                let control_height = ui.ctx.theme.control_height;
                ui.ctx.theme.control_height = 32.0;
                ui.spacing = 4.0;
                let inner = ui.available();
                self.immersive_controls(ui, app, inner);
                ui.ctx.theme.control_height = control_height;
            });
    }

    fn immersive_controls(&mut self, ui: &mut Ui, app: &App, inner: Rect) {
        let wide = inner.width() >= 640.0;
        let middle = inner.center().y - 16.0;
        let left = if wide { 5.0 * 36.0 } else { 3.0 * 36.0 };
        let transport = rect(inner.min.x + 4.0, middle, left, 32.0);
        ui.row_in_rect("immersive-transport", transport, |ui| {
            if wide {
                self.shuffle_button(ui, app);
            }
            self.transport_buttons(ui, app, true);
            if wide {
                self.repeat_button(ui, app);
            }
        });
        let right = if wide { 156.0 } else { 0.0 };
        let from = transport.max.x + 10.0;
        let well = rect(
            from,
            inner.min.y,
            (inner.max.x - right - from).max(80.0),
            inner.height(),
        );
        self.now_playing(ui, app, well);
        if wide {
            let volume = rect(inner.max.x - right + 8.0, middle, right - 8.0, 32.0);
            ui.row_in_rect("immersive-volume", volume, |ui| {
                self.volume_bar(ui, app, 80.0);
                self.effects_button(ui, app, "immersive");
            });
        }
    }
}

/// A painter on a turned plane.
fn tilted<'a>(ui: &'a mut Ui, tilt: Tilt) -> rust_glass::Painter<'a> {
    let mut painter = ui.painter();
    painter.tilt = Some(tilt);
    // The clip turns too: without one, nothing in the window is lost.
    painter.clip = Rect::EVERYTHING;
    painter
}

/// Draws `text` with its baseline at `at`, cut to `room`. Returns where it ends.
fn tilted_text(
    ui: &mut Ui,
    tilt: Tilt,
    text: &str,
    at: Vec2,
    room: f32,
    style: &TextStyle,
    color: Color,
) -> f32 {
    // The cut for large text is set tighter, as in the original.
    let style = &style.family("SF Pro Display");
    let mut layout = ui.layout_text(text, style);
    let mut kept = text.chars().count();
    while layout.size.x > room && kept > 1 {
        // Close to the right length at once, then one letter at a time.
        let guess = (kept as f32 * room / layout.size.x) as usize;
        kept = guess.clamp(1, kept - 1);
        let short: String = text.chars().take(kept).collect();
        layout = ui.layout_text(&format!("{}\u{2026}", short.trim_end()), style);
    }
    // The line is 1.28 times the size, with the baseline near four fifths.
    let top = at - vec2(0.0, layout.size.y * 0.77);
    tilted(ui, tilt).text(top, &layout, color);
    at.x + layout.size.x
}

/// A color of the song, light enough to be read on the grey card.
fn readable_ink(color: Color) -> Color {
    let luma = color.luma();
    if luma < 0.6 {
        color.lerp(Color::WHITE, (0.6 - luma) / (1.0 - luma))
    } else {
        color
    }
}

/// Two colors that stand out, taken from the song.
fn song_pair() -> (Color, Color) {
    let (hue, saturation, _) = song_tone::song(PINK).to_hsv();
    // A grey cover gives white light rather than an invented color.
    let vivid = if saturation < 0.12 { 0.0 } else { 0.86 };
    (
        Color::from_hsv(hue, vivid, 1.0),
        Color::from_hsv((hue + 0.09).fract(), vivid * 0.72, 1.0),
    )
}

/// The date and the time, in tall digits with the colors of the song.
fn draw_clock(ui: &mut Ui, middle: f32, top: f32, height: f32) {
    const DAYS: [&str; 7] = ["Mon", "Tue", "Wed", "Thu", "Fri", "Sat", "Sun"];
    const MONTHS: [&str; 12] = [
        "Jan",
        "Feb",
        "Mar",
        "Apr",
        "May|short",
        "Jun",
        "Jul",
        "Aug",
        "Sep",
        "Oct",
        "Nov",
        "Dec",
    ];
    let now = chrono::Local::now();
    let left = 60_u32.saturating_sub(now.second()).max(1);
    ui.ctx
        .request_repaint_after(Duration::from_secs(u64::from(left)));
    let name = DAYS[now.weekday().num_days_from_monday() as usize];
    // The other languages have their own short form, not always three letters.
    let day = match tr(name) {
        same if same == name => &name[..3],
        short => short,
    };
    let month = tr(MONTHS[now.month0() as usize]);
    let date = format!("{day} {}", fill("{0} {1}", &[&now.day(), &month]));
    let layout = ui.layout_text(&date, &TextStyle::new(14.0).weight(Weight::Semibold));
    ui.painter().text(
        vec2(middle - layout.size.x * 0.5, top - 18.0),
        &layout,
        Color::white(0.85),
    );
    let (first, second) = song_pair();
    let time = format!("{}:{:02}", now.hour(), now.minute());
    clock::draw(
        &mut ui.painter(),
        &time,
        vec2(middle, top + 6.0),
        height,
        first.lerp(Color::WHITE, 0.25),
        second.lerp(Color::WHITE, 0.35),
    );
}

/// Draws a cover `offset` places away from the middle and returns where it is.
fn turned_cover(
    ui: &mut Ui,
    centre: Vec2,
    side: f32,
    offset: f32,
    image: ImageId,
    alpha: f32,
) -> Rect {
    let near = offset.clamp(-1.0, 1.0);
    let far = offset.abs();
    let angle = near * 0.75;
    // Further back, and smaller for it.
    let size = side * (1.0 - 0.16 * near.abs()) / (1.0 + 0.11 * near.abs());
    let x = centre.x + near * side * 0.74 + (offset - near) * side * 0.42;
    let shade = 1.0 - 0.17 * far.min(3.0);
    let flat = Rect::from_center_size(vec2(x, centre.y), vec2(size, size));
    let tilt = Tilt {
        axis: flat.center(),
        depth: -angle.sin() / (size * 3.2),
        squeeze: angle.cos(),
    };
    let corner = Corner::Radius(size * 0.05);
    let mut painter = tilted(ui, tilt);
    painter.shadow(flat, corner, size * 0.08, Color::black(0.5 * alpha));
    painter.image(
        flat,
        corner,
        image,
        rect(0.0, 0.0, 1.0, 1.0),
        Color::rgba(shade, shade, shade, alpha),
    );
    tilt.bounds(flat)
}

/// Shows the words sung so far among the ones of the group.
fn draw_words(
    ui: &mut Ui,
    stage: Rect,
    (line, group): (usize, usize),
    chunk: &Chunk,
    position: f64,
    alpha: f32,
) {
    let dress = dress(line, chunk);
    let many = chunk.words.len() > CHUNK_WORDS;
    let base = (stage.width() * 0.062)
        .max((stage.width() * 0.1).min(46.0))
        .min(150.0)
        * if many { 0.6 } else { 1.0 };
    let size = match dress {
        Dress::Poster => base,
        Dress::Cards => base * 0.72,
        Dress::Shout => base * 1.45,
    };
    let room = (stage.width() * 0.48).max(stage.width().min(420.0) - 32.0);
    let text = |word: &str| {
        if dress == Dress::Shout {
            word.to_uppercase()
        } else {
            word.to_string()
        }
    };
    let style = |size: f32| {
        let style = TextStyle::new(size).weight(Weight::Bold).family("Georgia");
        if dress == Dress::Shout {
            style
        } else {
            style.italic()
        }
    };
    // A long word makes the whole group smaller rather than leave the stage.
    let widest = chunk
        .words
        .iter()
        .map(|(word, _)| ui.layout_text(&text(word), &style(size)).size.x)
        .fold(1.0, f32::max);
    let size = (size * (room / (widest + size * 0.5)).min(1.0)).floor();
    let style = style(size);
    let (pad, gap) = match dress {
        Dress::Cards => (size * 0.24, 0.0),
        _ => (0.0, size * 0.28),
    };

    // Rows of words, each with its width.
    type Row = (Vec<(usize, std::rc::Rc<rust_glass::text::TextLayout>)>, f32);
    let mut rows: Vec<Row> = Vec::new();
    for (index, (word, _)) in chunk.words.iter().enumerate() {
        let layout = ui.layout_text(&text(word), &style);
        let advance = layout.size.x + pad * 2.0 + gap;
        match rows.last_mut() {
            Some((row, width)) if *width + advance <= room => {
                row.push((index, layout));
                *width += advance;
            }
            _ => rows.push((vec![(index, layout)], advance)),
        }
    }
    let height = size * 1.32;
    let mut y = stage.center().y - rows.len() as f32 * height * 0.5;
    let mut painter = ui.painter();
    for (row, width) in rows {
        let mut x = stage.center().x - (width - gap) * 0.5;
        for (index, layout) in row {
            let sung = ((position - chunk.words[index].1) / POP).clamp(0.0, 1.0) as f32;
            let seen = alpha * sung;
            let at = vec2(x + pad, y + (1.0 - sung) * size * 0.22);
            x += layout.size.x + pad * 2.0 + gap;
            if seen <= 0.01 {
                continue;
            }
            match dress {
                Dress::Cards => {
                    let (card, ink) = CARDS[(line + group + index) % CARDS.len()];
                    let area = rect(at.x - pad, at.y, layout.size.x + pad * 2.0, height);
                    painter.fill(area, Corner::Radius(3.0), Color::hex(card).alpha(seen));
                    let inset = vec2(0.0, (height - layout.size.y) * 0.5);
                    painter.text(at + inset, &layout, Color::hex(ink).alpha(seen));
                }
                Dress::Poster | Dress::Shout => {
                    let (ink, edge) = if dress == Dress::Shout {
                        (PINK, Color::hex(0x8E1C4A))
                    } else {
                        (YELLOW, Color::hex(0x4A3A00))
                    };
                    // A solid edge below the letters lifts them off the video.
                    let depth = (size * 0.05).max(1.5);
                    for step in [1.0, 0.66, 0.33] {
                        let shift = vec2(depth, depth) * step;
                        painter.text(at + shift, &layout, edge.alpha(seen));
                    }
                    painter.text(at, &layout, ink.alpha(seen));
                }
            }
        }
        y += height;
    }
}

#[cfg(test)]
mod tests {
    use am_applemusic::lyrics::Syllable;

    use super::*;

    fn line(begin: f64, words: &[(&str, bool)]) -> LyricLine {
        let syllables: Vec<_> = words
            .iter()
            .enumerate()
            .map(|(index, (text, space_after))| Syllable {
                begin: begin + index as f64,
                end: begin + index as f64 + 1.0,
                text: (*text).to_string(),
                space_after: *space_after,
            })
            .collect();
        LyricLine {
            begin,
            end: Some(begin + words.len() as f64),
            syllables,
            ..LyricLine::default()
        }
    }

    fn texts(chunk: &Chunk) -> Vec<&str> {
        chunk.words.iter().map(|(word, _)| word.as_str()).collect()
    }

    #[test]
    fn syllables_of_a_word_stay_together() {
        let line = line(1.0, &[("to", false), ("night", true), ("we", true)]);
        let chunks = chunks(&line);
        assert_eq!(chunks.len(), 1);
        assert_eq!(texts(&chunks[0]), ["tonight", "we"]);
        assert_eq!(chunks[0].words[1].1, 3.0);
    }

    #[test]
    fn groups_break_on_length_and_punctuation() {
        let words = ["so", "much,", "a", "b", "c", "d"].map(|word| (word, true));
        let chunks = chunks(&line(0.5, &words));
        let groups: Vec<_> = chunks.iter().map(texts).collect();
        assert_eq!(
            groups,
            [vec!["so", "much,"], vec!["a", "b", "c"], vec!["d"]]
        );
    }

    #[test]
    fn a_line_without_word_timing_appears_whole() {
        let line = LyricLine {
            begin: 4.0,
            text: "one two three four five".into(),
            ..LyricLine::default()
        };
        let chunks = chunks(&line);
        assert_eq!((chunks.len(), chunks[0].words.len()), (1, 5));
    }

    #[test]
    fn words_leave_after_the_line_and_plain_lyrics_have_none() {
        let lines = [line(10.0, &[("a", true), ("b", true)])];
        assert!(current_words(&lines, 9.0, false).is_none());
        assert!(current_words(&lines, 11.5, false).is_some());
        assert!(current_words(&lines, 14.0, false).is_none());
        let plain = [LyricLine {
            text: "words".into(),
            ..LyricLine::default()
        }];
        assert!(current_words(&plain, 5.0, false).is_none());
    }

    #[test]
    fn covers_come_only_in_long_silences() {
        let sung = |begin: f64| line(begin, &[("a", true), ("b", true)]);
        // Two seconds between the first lines, then ten.
        let lines = [sung(8.0), sung(12.0), sung(24.0)];
        assert!(silence(&lines, 3.0, false));
        assert!(!silence(&lines, 7.8, false));
        assert!(!silence(&lines, 9.0, false));
        assert!(!silence(&lines, 11.0, false));
        assert!(silence(&lines, 16.0, false));
        assert!(!silence(&lines, 23.6, false));
        assert!(silence(&lines, 40.0, false));
        assert!(silence(&[], 1.0, false));
    }

    #[test]
    fn a_picture_fills_the_window_without_stretching() {
        let uv = fill_uv(
            rect(0.0, 0.0, 200.0, 100.0),
            vec2(1.0, 1.0),
            1.0,
            Vec2::ZERO,
        );
        assert!((uv.width() - 1.0).abs() < 1e-6 && (uv.height() - 0.5).abs() < 1e-6);
        assert!((uv.min.y - 0.25).abs() < 1e-6);
    }
}
