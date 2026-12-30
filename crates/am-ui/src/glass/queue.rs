//! What plays next, laid out as Apple Music does on the iPhone: the cover of
//! the song on one side, the play modes and the songs to come on the other.

use crate::lang::{fill, tr};
use crate::song_sound::{Sleep, SoundMsg};
use rust_glass::prelude::*;

use super::{icons, GlassApp};
use crate::theme::{colors, spacing, Metrics};
use crate::track_drag::{insertion, line_y, TrackDrag, SLOP};
use crate::{widgets, App, Message, Repeat, Screen};

/// Width from which the cover stands beside the songs.
const BESIDE: f32 = 700.0;
const ROW: f32 = 60.0;
const ART: f32 = 46.0;
const PILL: f32 = 40.0;
/// Height of the title and the artist under the cover.
const NAMES: f32 = 76.0;

/// The page a carried row belongs to. It changes with the song that plays, as
/// the places of the rows do: a drag does not go on over another list.
fn page_key(app: &App) -> String {
    format!("queue:{}", app.queue_index)
}

/// Whether `drag` was picked up from the queue as it is now.
pub(super) fn carries(app: &App, drag: &TrackDrag) -> bool {
    app.screen == Screen::Queue && drag.playlist == page_key(app)
}

impl GlassApp {
    pub(super) fn draw_queue(&mut self, ui: &mut Ui, app: &App, metrics: Metrics) {
        if app.now.is_none() && app.queue.is_empty() {
            widgets::page_title(ui, tr("Up Next"), None, app.dark);
            widgets::empty_state(
                ui,
                tr("The Queue Is Empty"),
                tr("Open an album and press Play, or add it with the + button."),
                app.dark,
            );
            ui.space(spacing::MD);
            if ui
                .add(Button::new(tr("Discover Music")).icon(Icon::Grid))
                .clicked()
            {
                self.send(Message::Navigate(Screen::Browse));
            }
            return;
        }
        let width = ui.available_width();
        if width < BESIDE {
            let head = ui.allocate(vec2(width, 72.0));
            self.queue_art(ui, app, rect(head.min.x, head.min.y, 72.0, 72.0));
            let names = rect(head.min.x + 88.0, head.min.y + 12.0, width - 88.0, 52.0);
            self.queue_names(ui, app, names, 18.0, false);
            ui.space(spacing::LG);
            self.queue_list(ui, app);
            return;
        }
        let start = ui.next_pos();
        let room = ui.clip.height() - metrics.bottom_inset - NAMES - spacing::XL * 2.0;
        let side = (width * 0.42).min(room).clamp(180.0, 460.0);
        let gap = (width * 0.05).clamp(28.0, 64.0);
        let left = start.x + side + gap;
        let list = Rect {
            min: vec2(left, start.y),
            max: vec2(start.x + width, ui.max_rect.max.y),
        };
        let (_, used) = ui.in_rect_sized("queue-list", list, |ui| self.queue_list(ui, app));
        // The cover stays in sight while the songs scroll.
        let top = start.y.max(ui.clip.min.y + spacing::SM);
        self.queue_art(ui, app, rect(start.x, top, side, side));
        let names = rect(start.x, top + side + 20.0, side, 52.0);
        self.queue_names(ui, app, names, 20.0, true);
        ui.allocate(vec2(width, used.y.max(side + NAMES)));
    }

    fn queue_art(&mut self, ui: &mut Ui, app: &App, area: Rect) {
        let artwork = app.now.as_ref().and_then(|track| track.artwork.as_ref());
        let still = self.large_artwork(artwork);
        let moving = app
            .now
            .as_ref()
            .and_then(super::player::motion_key)
            .and_then(|key| self.motion_cover(ui.ctx, &key, area.width()));
        let radius = if area.width() > 100.0 { 14.0 } else { 8.0 };
        ui.painter().shadow(
            area.translate(vec2(0.0, area.width() * 0.035)),
            Corner::Radius(radius),
            area.width() * 0.05,
            Color::black(0.3),
        );
        widgets::cover(ui, area, moving.or(still), radius, app.dark);
    }

    fn queue_names(&mut self, ui: &mut Ui, app: &App, area: Rect, size: f32, centred: bool) {
        let title = rect(area.min.x, area.min.y, area.width(), size + 6.0);
        self.title_line(ui, app, title, size, centred);
        let credits = rect(area.min.x, title.max.y + 5.0, area.width(), 20.0);
        self.credits_line(ui, app, "queue-credits", credits, 15.0, centred);
    }

    fn queue_list(&mut self, ui: &mut Ui, app: &App) {
        self.queue_modes(ui, app);
        ui.space(spacing::LG);
        let key = page_key(app);
        if self
            .track_drag
            .as_ref()
            .is_some_and(|drag| drag.playlist != key)
        {
            self.track_drag = None;
        }
        self.drag_rows.clear();
        ui.spacing = 0.0;
        let upcoming = app.upcoming();
        let chosen = app.chosen_upcoming();
        // Beside the first title, whichever it is.
        if !upcoming.is_empty() {
            let line = rect(ui.next_pos().x, ui.next_pos().y, ui.available_width(), 28.0);
            self.clear_button(ui, app, line);
        }
        if chosen > 0 {
            let songs = &upcoming[..chosen];
            let from = source(app, songs).map(|name| fill("From {0}", &[&name]));
            heading(ui, tr("Keep Listening"), from.as_deref(), app.dark);
            self.queue_rows(ui, app, 0, songs);
            ui.space(spacing::LG);
        }
        if chosen < upcoming.len() {
            let after = if chosen > 0 {
                tr("They go on by themselves when the queue ends")
            } else {
                tr("They go on by themselves after this song")
            };
            heading(ui, tr("Similar Songs"), Some(after), app.dark);
            self.queue_rows(ui, app, chosen, &upcoming[chosen..]);
        } else if upcoming.is_empty() {
            let (title, text) = if app.repeat != Repeat::Off {
                (
                    tr("Repeat On"),
                    tr("The music starts again when the queue ends"),
                )
            } else if app.awaits_similar() {
                (
                    tr("Similar Songs"),
                    tr("Looking for what to play after this song…"),
                )
            } else if app.goes_on() {
                (
                    tr("Last song in the queue"),
                    tr("Then similar songs follow, if Apple Music has any"),
                )
            } else {
                (
                    tr("Last song in the queue"),
                    tr("Turn on ∞ to go on with similar songs"),
                )
            };
            heading(ui, title, Some(text), app.dark);
        }
        self.drop_queued(ui, app);
    }

    /// Empties the queue, at the right end of `line`.
    fn clear_button(&mut self, ui: &mut Ui, app: &App, line: Rect) {
        let style = TextStyle::new(13.5).weight(Weight::Semibold);
        let text = ui.layout_text(tr("Clear"), &style);
        let width = text.size.x + 24.0;
        let pill = rect(line.max.x - width, line.min.y - 2.0, width, line.height());
        let id = ui.make_id("queue-clear");
        let response = ui.interact(id, pill, Sense::Click);
        ui.ctx.focusable(id);
        ui.ctx.access_label(id, tr("Clear Queue"));
        if response.hovered {
            ui.ctx.cursor = rust_glass::context::Cursor::Pointer;
            tooltip(ui.ctx, id, pill, tr("Clear Queue"));
        }
        let ink = colors::label(app.dark);
        let wash = ink.alpha(if response.held {
            0.24
        } else if response.hovered {
            0.16
        } else {
            0.1
        });
        ui.painter().fill(pill, Corner::Capsule, wash);
        ui.painter().text_centered(pill, &text, ink, 1.0);
        ui.focus_ring(id, pill, Corner::Capsule);
        if response.clicked() {
            self.track_drag = None;
            self.send(Message::QueueClear);
        }
    }

    /// The play modes, as wide as the list.
    fn queue_modes(&mut self, ui: &mut Ui, app: &App) {
        let area = ui.allocate(vec2(ui.available_width(), PILL));
        let gap = 10.0;
        let wide = (area.width() - gap * 3.0) / 4.0;
        let autoplay = app.goes_on();
        let timer = match app.sleeps_in() {
            Some(minutes) => fill("Music stops in {0} minutes", &[&minutes]),
            None if app.sleeps() => tr("Music stops at the end of this song").into(),
            None => tr("Sleep timer").to_string(),
        };
        let modes = [
            (
                if app.shuffle {
                    tr("Shuffle On")
                } else {
                    tr("Shuffle")
                },
                app.shuffle,
                Some(Message::ToggleShuffle),
            ),
            (
                app.repeat.label(),
                app.repeat != Repeat::Off,
                Some(Message::CycleRepeat),
            ),
            (
                if autoplay {
                    tr("Similar songs after the queue: on")
                } else {
                    tr("Similar songs after the queue: off")
                },
                autoplay,
                Some(Message::ToggleAutoplay),
            ),
            (&timer, app.sleeps(), None),
        ];
        let menu = Id::new("sleep-timer");
        let ink = colors::label(app.dark);
        for (index, (name, active, message)) in modes.into_iter().enumerate() {
            let x = area.min.x + (wide + gap) * index as f32;
            let pill = rect(x, area.min.y, wide, PILL);
            let id = ui.make_id(("queue-mode", index));
            let response = ui.interact(id, pill, Sense::Click);
            ui.ctx.focusable(id);
            ui.ctx.access_label(id, name);
            if response.hovered {
                ui.ctx.cursor = rust_glass::context::Cursor::Pointer;
                tooltip(ui.ctx, id, pill, name);
            }
            let lit = ui.ctx.animate_bool(id.with("lit"), active, Tuning::SNAP);
            let rest = if response.hovered { 0.16 } else { 0.1 };
            let fill = ink.alpha(rest + (0.92 - rest) * lit.clamp(0.0, 1.0));
            ui.painter().fill(pill, Corner::Capsule, fill);
            let color = if active {
                colors::canvas(app.dark)
            } else {
                ink
            };
            let center = pill.center();
            match index {
                0 => icons::SHUFFLE.draw(ui, center, color),
                1 if app.repeat == Repeat::One => icons::REPEAT_ONE.draw(ui, center, color),
                1 => icons::REPEAT.draw(ui, center, color),
                2 => ui.painter().icon(center, 24.0, Icon::Infinity, color),
                _ => ui.painter().icon(center, 21.0, Icon::Clock, color),
            }
            ui.focus_ring(id, pill, Corner::Capsule);
            match message {
                Some(message) if response.clicked() => self.send(message),
                None => {
                    if response.clicked() {
                        ui.ctx.toggle_popup(menu);
                    }
                    popup(ui.ctx, menu, pill, 250.0, |ui| {
                        self.timer_menu(ui, app, menu)
                    });
                }
                _ => {}
            }
        }
    }

    fn timer_menu(&mut self, ui: &mut Ui, app: &App, menu: Id) {
        let minutes = [15, 30, 45, 60, 90].map(|minutes| {
            let name = fill("{0} minutes", &[&minutes]);
            (name, Some(Sleep::After(minutes)))
        });
        let end = (tr("End of the song").into(), Some(Sleep::EndOfSong));
        let off = (tr("Turn off the timer").into(), None);
        let entries = minutes.into_iter().chain([end]);
        for (name, sleep) in entries.chain(app.sleeps().then_some(off)) {
            if ui.add(MenuItem::new(&name)).clicked() {
                self.send(Message::Sound(SoundMsg::Sleep(sleep)));
                ui.ctx.set_popup(menu, false);
            }
        }
    }

    /// `tracks` of the queue, the first of which is the upcoming one `first`.
    fn queue_rows(&mut self, ui: &mut Ui, app: &App, first: usize, tracks: &[am_core::Track]) {
        for (index, track) in tracks.iter().enumerate() {
            let place = first + index;
            let area = ui.allocate(vec2(ui.available_width(), ROW));
            self.drag_rows.push((place, area));
            let id = ui.make_id(("queue-row", place, track.id.0.as_str()));
            let menu = ui.ctx.popup_open(id.with("ctx"));
            if !area.expand(192.0).intersects(&ui.clip) && !ui.ctx.accessibility() && !menu {
                continue;
            }
            let response = ui.interact(id, area, Sense::Click);
            ui.ctx.focusable(id);
            ui.ctx
                .access_label(id, format!("{}, {}", track.title, track.artist));
            let carried = self
                .track_drag
                .as_ref()
                .is_some_and(|drag| drag.from == place);
            if area.intersects(&ui.clip) {
                let opacity = ui.opacity;
                if carried {
                    ui.opacity *= 0.3;
                }
                if response.hovered && self.track_drag.is_none() {
                    ui.ctx.cursor = rust_glass::context::Cursor::Pointer;
                    let wash = colors::label(app.dark).alpha(0.06);
                    let around = area.expand2(vec2(8.0, 0.0));
                    ui.painter().fill(around, Corner::Radius(10.0), wash);
                }
                self.queue_row(ui, app, area, track);
                ui.opacity = opacity;
                ui.focus_ring(id, area, Corner::Radius(10.0));
            }
            self.request_visible_artwork(area.intersects(&ui.clip), track.artwork.as_ref());
            if self.track_drag.is_none() {
                // A press that moves picks the row up; a click never does.
                let moved = response
                    .pointer
                    .is_some_and(|at| (at - ui.ctx.input.press_origin).length() > SLOP);
                if response.held && ui.ctx.dragged_id().is_none() && moved {
                    self.track_drag = Some(TrackDrag {
                        playlist: page_key(app),
                        from: place,
                        grab: ui.ctx.input.press_origin.y - area.min.y,
                        zone: 0.0,
                        target: place,
                    });
                } else if response.clicked() {
                    self.send(Message::PlayQueued(app.queue_index + 1 + place));
                }
            }
            self.track_menu(ui, &response, track, app);
        }
    }

    /// Cover, names and the grip that says the row can be moved.
    fn queue_row(&self, ui: &mut Ui, app: &App, area: Rect, track: &am_core::Track) {
        let middle = area.center().y;
        let art = rect(area.min.x, middle - ART * 0.5, ART, ART);
        let image = self.listed_artwork(track.artwork.as_ref());
        widgets::cover(ui, art, image, 6.0, app.dark);
        let (ink, soft) = (colors::label(app.dark), colors::secondary(app.dark));
        let grip = area.max.x - 26.0;
        for line in [-5.0, 0.0, 5.0] {
            let line = rect(grip, middle + line - 0.75, 20.0, 1.5);
            ui.painter().fill(line, Corner::Capsule, soft.alpha(0.55));
        }
        let mut end = grip - 14.0;
        if area.width() >= 380.0 && track.duration_ms.is_some() {
            let time = am_platform::format_duration(track.duration_ms);
            let time = ui.layout_text(&time, &TextStyle::new(13.0));
            let at = vec2(end - time.size.x, middle - time.size.y * 0.5);
            ui.painter().text(at, &time, soft);
            end = at.x - 12.0;
        }
        let left = art.max.x + 14.0;
        let badge = if track.info.explicit { 17.0 } else { 0.0 };
        let title = widgets::fitted(&track.title, end - left - badge, 15.5);
        let title = ui.layout_text(&title, &TextStyle::new(15.5).weight(Weight::Medium));
        let at = vec2(left, middle - 20.0);
        ui.painter().text(at, &title, ink);
        if track.info.explicit {
            let at = at + vec2(title.size.x + 6.0, 4.5);
            crate::glyphs::EXPLICIT.draw(ui, at, 11.0, soft);
        }
        let artist = widgets::fitted(&track.artist, end - left, 13.0);
        let at = vec2(left, middle + 2.0);
        widgets::text(ui, at, &artist, 13.0, Weight::Regular, soft);
    }

    /// Draws the row in the hand and moves it when it is let go.
    fn drop_queued(&mut self, ui: &mut Ui, app: &App) {
        let Some(drag) = self.track_drag.clone() else {
            return;
        };
        let (Some(pointer), Some(track)) = (ui.ctx.input.pointer, app.upcoming().get(drag.from))
        else {
            self.track_drag = None;
            return;
        };
        let land = insertion(&self.drag_rows, drag.from, pointer, self.drag_rows.len());
        if ui.ctx.input.released {
            self.track_drag = None;
            if let Some(to) = land.filter(|to| *to != drag.from) {
                self.send(Message::MoveQueued {
                    from: drag.from,
                    to,
                });
            }
            return;
        }
        let Some((_, place)) = self.drag_rows.get(drag.from).copied() else {
            return;
        };
        // Above every row, on a plate of glass under the pointer.
        let at = rect(place.min.x, pointer.y - drag.grab, place.width(), ROW);
        let id = Id::new("carried queue row");
        let layer = ui.ctx.layer(id, Order::Tooltip);
        let mut material = ui.ctx.theme.regular;
        material.shadow *= 1.6;
        let plate = at.expand2(vec2(8.0, 0.0));
        let mut glass = Glass::new(plate, Corner::Radius(12.0), material).presence(1.0);
        let surface = ui
            .ctx
            .prepare_glass(id.with("plate"), &mut glass, true)
            .surface();
        let mut lifted = Ui::new(&mut *ui.ctx, layer, id.with("copy"), at);
        lifted.surface = surface;
        lifted.painter().glass(&glass);
        self.queue_row(&mut lifted, app, at, track);
        let target = land.unwrap_or(drag.from);
        if let Some(y) = line_y(&self.drag_rows, drag.from, target) {
            let accent = crate::song_tone::accent(colors::SYSTEM_BLUE);
            let line = rect(place.min.x, y - 1.5, place.width(), 3.0);
            // Over the plate, which would hide it.
            let clip = ui.clip;
            let mut painter = ui.ctx.painter(layer, clip);
            painter.fill(line, Corner::Capsule, accent);
        }
    }
}

/// Where the songs come from: the page they were started on, or their album
/// when they share one.
fn source(app: &App, songs: &[am_core::Track]) -> Option<String> {
    let album = &songs.first()?.album;
    app.queue_source.clone().or_else(|| {
        let shared = songs.len() > 1 && songs.iter().all(|song| song.album == *album);
        (shared && !album.is_empty()).then(|| album.clone())
    })
}

fn heading(ui: &mut Ui, title: &str, subtitle: Option<&str>, dark: bool) {
    let width = ui.available_width();
    let area = ui.allocate(vec2(width, if subtitle.is_some() { 56.0 } else { 36.0 }));
    let ink = colors::label(dark);
    widgets::text(ui, area.min, title, 18.0, Weight::Bold, ink);
    if let Some(subtitle) = subtitle {
        let subtitle = widgets::fitted(subtitle, width, 14.0);
        let at = area.min + vec2(0.0, 25.0);
        widgets::text(
            ui,
            at,
            &subtitle,
            14.0,
            Weight::Regular,
            colors::secondary(dark),
        );
    }
}
