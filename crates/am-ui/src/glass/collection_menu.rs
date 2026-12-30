//! The menu behind the three dots of an album or a playlist.

use crate::lang::tr;
use rust_glass::prelude::*;

use super::album::album_artist_track;
use super::collections::back_item;
use super::{GlassApp, PlaylistDeletion};
use crate::collection_menu::{CollectionMessage, ALBUM_DOWNLOAD};
use crate::collections::local_playlist_row;
use crate::playlist_edit::PlaylistEdit;
use crate::widgets;
use crate::{App, Message, Screen};

const WIDTH: f32 = 300.0;

/// The page on Apple Music of the open album or playlist, if it has one that
/// other people can open.
fn public_link(app: &App) -> Option<String> {
    let storefront = || app.services.storefront.lock().0.clone();
    match &app.screen {
        Screen::Album(id) if id.bytes().all(|b| b.is_ascii_digit()) => Some(
            app.detail_album
                .as_ref()
                .and_then(|album| album.about.url.clone())
                .unwrap_or_else(|| format!("https://music.apple.com/{}/album/{id}", storefront())),
        ),
        Screen::Playlist(id) if id.starts_with("pl.") => Some(format!(
            "https://music.apple.com/{}/playlist/{id}",
            storefront()
        )),
        _ => None,
    }
}

impl GlassApp {
    /// Opens on a click of `target`. `tracks` are the songs in the order shown.
    pub(super) fn collection_menu(
        &mut self,
        ui: &mut Ui,
        target: &Response,
        app: &App,
        tracks: &[am_core::Track],
    ) {
        let menu = target.id.with("ctx");
        let face = menu.with("face");
        let mut target = *target;
        target.secondary_clicked |= target.clicked;
        if target.secondary_clicked {
            ui.ctx.set(face, 0u8);
        }
        context_menu(ui.ctx, &target, WIDTH, |ui| {
            if ui.ctx.get::<u8>(face) == 1 {
                self.collection_playlists(ui, menu, face, app, tracks);
            } else {
                self.collection_actions(ui, menu, face, app, tracks);
            }
        });
    }

    fn collection_actions(
        &mut self,
        ui: &mut Ui,
        menu: Id,
        face: Id,
        app: &App,
        tracks: &[am_core::Track],
    ) {
        let (id, album) = match &app.screen {
            Screen::Album(id) => (id.as_str(), true),
            Screen::Playlist(id) => (id.as_str(), false),
            _ => return,
        };
        let close = |ui: &mut Ui| ui.ctx.set_popup(menu, false);
        let item = |ui: &mut Ui, label: &str, icon: Icon| {
            ui.add(MenuItem::new(label).icon(icon)).clicked()
        };
        let catalog = if album {
            id.bytes().all(|b| b.is_ascii_digit())
        } else {
            id.starts_with("pl.")
        };
        let owned = !album && app.playlists.iter().any(|p| p.id.0 == id);

        if catalog && !owned && app.connected() {
            if app.added_to_library(id) {
                ui.add_enabled(false, |ui| {
                    item(ui, tr("Added to the library"), Icon::Check);
                });
            } else if item(ui, tr("Add to Library"), Icon::Plus) {
                self.send(Message::Collection(CollectionMessage::AddToLibrary {
                    kind: if album { "albums" } else { "playlists" },
                    id: id.to_string(),
                }));
                close(ui);
            }
        }
        // Part of the songs would be left out while they are still arriving.
        let ready = !tracks.is_empty() && !app.detail_loading;
        ui.add_enabled(ready, |ui| {
            if ui
                .add(
                    MenuItem::new(tr("Add to Playlist"))
                        .icon(Icon::Folder)
                        .shortcut(">"),
                )
                .clicked()
            {
                ui.ctx.set(face, 1u8);
                ui.ctx.request_repaint();
            }
            if item(ui, tr("Play Next"), Icon::Forward) {
                self.send(Message::Collection(CollectionMessage::QueueNext(
                    tracks.to_vec(),
                )));
                close(ui);
            }
            if item(ui, tr("Add to Queue"), Icon::Layers) {
                self.send(Message::QueueAdd(tracks.to_vec()));
                close(ui);
            }
        });
        let downloadable = if album {
            catalog
        } else {
            local_playlist_row(id).is_none()
        };
        if downloadable {
            let busy = app.playlist_download().is_some();
            ui.add_enabled(!busy, |ui| {
                let label = if busy {
                    tr("Downloading…")
                } else {
                    tr("Download")
                };
                if item(ui, label, Icon::Download) {
                    self.send(Message::DownloadPlaylist(if album {
                        format!("{ALBUM_DOWNLOAD}{id}")
                    } else {
                        id.to_string()
                    }));
                    close(ui);
                }
            });
        }
        if owned {
            let pinned = app.pinned_playlists.iter().any(|(pin, _)| pin == id);
            let label = if pinned {
                tr("Unpin")
            } else {
                tr("Pin Playlist")
            };
            if item(ui, label, Icon::Pin) {
                self.send(Message::PlaylistEdit(PlaylistEdit::TogglePin {
                    playlist: id.to_string(),
                    pin: !pinned,
                }));
                close(ui);
            }
        }
        if let Some(track) = album.then(|| album_artist_track(app)).flatten() {
            if item(ui, tr("Show Artist"), Icon::User) {
                self.open_track_artist(track);
                close(ui);
            }
        }
        if let Some(link) = public_link(app) {
            if item(ui, tr("Share"), Icon::Share) {
                ui.ctx.copy_text(link);
                ui.ctx.toast(Some(Icon::Check), tr("Link copied"));
                close(ui);
            }
        }
        ui.add_enabled(ready, |ui| {
            if item(ui, tr("Copy Song List"), Icon::Copy) {
                let lines: Vec<String> = tracks
                    .iter()
                    .map(|track| format!("{} — {}", track.title, track.artist))
                    .collect();
                ui.ctx.copy_text(lines.join("\n"));
                ui.ctx.toast(Some(Icon::Check), tr("Song list copied"));
                close(ui);
            }
        });
        let local = !album && local_playlist_row(id).is_some();
        let editable = owned && app.playlists.iter().any(|p| p.id.0 == id && p.editable);
        if (local || editable) && item(ui, tr("Change cover…"), Icon::Camera) {
            self.send(Message::PlaylistCover(crate::CoverMessage::Change(
                id.to_string(),
            )));
            close(ui);
        }
        if (local || editable) && item(ui, tr("Paste cover"), Icon::Photo) {
            self.send(Message::PlaylistCover(crate::CoverMessage::PasteTo(
                id.to_string(),
            )));
            close(ui);
        }
        // The destructive action stays last.
        if (local || owned)
            && ui
                .add(
                    MenuItem::new(tr("Delete Playlist"))
                        .icon(Icon::Trash)
                        .destructive(),
                )
                .clicked()
        {
            self.playlist_deletion = Some(PlaylistDeletion {
                id: id.to_string(),
                name: app.detail_title.clone(),
                local,
            });
            self.track_deletion = None;
            close(ui);
        }
    }

    /// The playlists every song can be added to, at the end.
    fn collection_playlists(
        &mut self,
        ui: &mut Ui,
        menu: Id,
        face: Id,
        app: &App,
        tracks: &[am_core::Track],
    ) {
        back_item(ui, face);
        let open = match &app.screen {
            Screen::Playlist(id) => id.as_str(),
            _ => "",
        };
        // Apple's playlists take only songs that Apple has.
        let apple = tracks.iter().all(|t| !am_catalog::is_local(&t.id.0));
        let account: Vec<_> = app
            .playlists
            .iter()
            .filter(|p| apple && p.editable && p.id.0 != open)
            .collect();
        let local: Vec<_> = app
            .local_playlists
            .iter()
            .filter(|p| local_playlist_row(open) != Some(p.id))
            .collect();
        let rows = local.len() + account.len();
        if rows > 0 {
            ScrollArea::new()
                .id("collection-playlists")
                .height(rows.min(8) as f32 * 38.0)
                .show(ui, |ui| {
                    for playlist in local {
                        let name = widgets::fitted(&playlist.name, 200.0, 17.0);
                        if ui.add(MenuItem::new(&name).icon(Icon::Layers)).clicked() {
                            self.send(Message::Collection(CollectionMessage::AddToLocal {
                                playlist: playlist.id,
                                tracks: tracks.to_vec(),
                            }));
                            ui.ctx.set_popup(menu, false);
                        }
                    }
                    for playlist in account {
                        let name = widgets::fitted(&playlist.name, 200.0, 17.0);
                        if ui.add(MenuItem::new(&name).icon(Icon::Heart)).clicked() {
                            self.send(Message::Collection(CollectionMessage::AddToAccount {
                                playlist: playlist.id.0.clone(),
                                tracks: tracks.to_vec(),
                            }));
                            ui.ctx.set_popup(menu, false);
                        }
                    }
                });
        }
        if ui
            .add(MenuItem::new(tr("New Playlist…")).icon(Icon::Star))
            .clicked()
        {
            self.send(Message::Navigate(Screen::NewPlaylist));
            ui.ctx.set_popup(menu, false);
        }
    }
}
