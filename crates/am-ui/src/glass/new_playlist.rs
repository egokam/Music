//! The page that creates a playlist: its name, where it lives and its first songs.

use crate::lang::{fill, tr};
use rust_glass::prelude::*;

use super::{form, GlassApp};
use crate::collections::NewPlaylistMessage as Change;
use crate::theme::spacing;
use crate::{widgets, App, CoverMessage, Message};

const COVER: f32 = 216.0;
/// Width from which the cover stands beside the fields.
const BESIDE: f32 = 560.0;
const CHOICES: usize = 30;

impl GlassApp {
    pub(super) fn draw_new_playlist(&mut self, ui: &mut Ui, app: &App) {
        widgets::page_title(ui, tr("Create Playlist"), None, app.dark);
        let width = ui.available_width().min(super::settings::PAGE);
        ui.vertical(width, |ui| {
            let beside = width >= BESIDE;
            let share = if beside {
                (COVER + 10.0) / (width - COVER - 10.0 - form::GAP)
            } else {
                1.0
            };
            if beside {
                form::columns(ui, "new-playlist", &[share, 1.0], |ui, column| {
                    if column == 0 {
                        self.new_cover(ui, app);
                    } else {
                        self.new_fields(ui, app);
                    }
                });
            } else {
                self.new_cover(ui, app);
                ui.space(spacing::MD);
                self.new_fields(ui, app);
            }
            ui.space(spacing::XL);
            self.new_songs(ui, app);
        });
    }

    /// The picture of the playlist: the chosen one, or the covers of its songs.
    fn new_cover(&mut self, ui: &mut Ui, app: &App) {
        let area = ui.allocate(vec2(COVER, COVER));
        let chosen = crate::track_edits::chosen_artwork(&app.new_playlist.cover);
        let mut covers: Vec<ImageId> = Vec::new();
        if chosen.is_some() {
            covers.extend(self.large_artwork(chosen.as_ref()));
        } else {
            for song in &app.new_playlist.songs {
                if let Some(image) = self.artwork(song.artwork.as_ref()) {
                    if !covers.contains(&image) {
                        covers.push(image);
                    }
                }
            }
        }
        if form::cover_of(ui, area, &covers, app.dark) {
            self.send(Message::PlaylistCover(CoverMessage::Browse));
        }
        if form::link(ui, tr("Paste from clipboard")) {
            self.send(Message::PlaylistCover(CoverMessage::Paste));
        }
        if chosen.is_some() && form::link(ui, tr("Remove cover")) {
            self.send(Message::PlaylistCover(CoverMessage::Remove));
        }
    }

    fn new_fields(&mut self, ui: &mut Ui, app: &App) {
        let form = &app.new_playlist;
        let mut name = form.name.clone();
        let field = form::field(ui, tr("Name"), &mut name, tr("My Playlist"));
        self.text_editing |= field.focused;
        let submitted = field.focused && ui.ctx.input.take_key(rust_glass::input::Key::Enter);
        if name != form.name {
            self.send(Message::NewPlaylist(Change::Name(name.clone())));
        }
        let mut text = form.description.clone();
        let field = form::field(ui, tr("Description"), &mut text, tr("Optional"));
        self.text_editing |= field.focused;
        if text != form.description {
            self.send(Message::NewPlaylist(Change::Description(text)));
        }
        if app.services.apple.read().is_some() {
            form::columns(ui, "new-place", &[1.0, 1.0], |ui, column| {
                let only_here = column == 1;
                let (icon, title, text) = if only_here {
                    (
                        Icon::Window,
                        tr("Only on This PC"),
                        tr("Doesn’t go to Apple Music"),
                    )
                } else {
                    (Icon::Share, tr("All Devices"), tr("On Apple Music"))
                };
                if form::option(ui, icon, title, text, form.only_here == only_here) {
                    self.send(Message::NewPlaylist(Change::OnlyHere(only_here)));
                }
            });
        }
        let ready = !name.trim().is_empty();
        ui.add_enabled(ready, |ui| {
            let label = match form.songs.len() {
                0 => tr("Create Playlist").to_string(),
                1 => tr("Create with 1 Song").to_string(),
                many => fill("Create with {0} Songs", &[&many]),
            };
            let width = ui.available_width().min(260.0);
            let pressed = widgets::solid_button(ui, &label, Icon::Plus, width).clicked();
            if ready && (pressed || submitted) {
                self.send(Message::CreatePlaylist);
            }
        });
    }

    /// Songs to put in it right away.
    fn new_songs(&mut self, ui: &mut Ui, app: &App) {
        widgets::section_title(ui, tr("Add Some Songs"), app.dark);
        let mut search = app.new_playlist.search.clone();
        let field = form::field(ui, "", &mut search, tr("Search your songs"));
        self.text_editing |= field.focused;
        if search != app.new_playlist.search {
            self.send(Message::NewPlaylist(Change::Search(search)));
        }
        ui.space(spacing::SM);
        let choices = app.new_playlist_choices(CHOICES);
        if choices.is_empty() {
            ui.secondary(tr("No songs found in your music."));
        }
        ui.spacing = 0.0;
        for track in choices {
            let chosen = app.new_playlist.has(&track.id.0);
            let response = self.song_line(ui, track, |ui, area| {
                let center = vec2(area.max.x - 14.0, area.center().y);
                let disc = Rect::from_center_size(center, vec2(28.0, 28.0));
                let ink = ui.surface.text_color();
                if chosen {
                    let fill = ui.ctx.theme.accent;
                    ui.painter().fill(disc, Corner::Capsule, fill);
                    ui.painter().icon(center, 15.0, Icon::Check, Color::WHITE);
                } else {
                    ui.painter().fill(disc, Corner::Capsule, ink.alpha(0.1));
                    ui.painter().icon(center, 15.0, Icon::Plus, ink);
                }
            });
            if response.clicked() {
                let toggle = Change::Toggle(Box::new(track.clone()));
                self.send(Message::NewPlaylist(toggle));
            }
        }
    }
}
