//! The library and playlist pages reached from the sidebar, and the menu of a
//! track row.

use crate::lang::tr;
use rust_glass::prelude::*;

use super::GlassApp;
use crate::playlist_edit::PlaylistEdit;
use crate::theme::{colors, spacing, Metrics};
use crate::track_menu::TrackMenuMessage;
use crate::video::VideoMsg;
use crate::widgets;
use crate::{App, Message, Screen};

impl GlassApp {
    pub(super) fn draw_recently_added(&mut self, ui: &mut Ui, app: &App) {
        widgets::page_title(ui, tr("Recently Added"), None, app.dark);
        self.track_page(ui, app, &app.recently_added, tr("No Imported Songs"));
    }

    pub(super) fn draw_favourites(&mut self, ui: &mut Ui, app: &App) {
        widgets::page_title(ui, tr("Favourites"), None, app.dark);
        // The account's favourites have not arrived yet: not the same as none.
        if app.favourites.is_empty() && app.account_favourites.is_none() && app.account_sync_running
        {
            widgets::empty_state(ui, tr("Favourites"), tr("Loading…"), app.dark);
        } else {
            self.track_page(ui, app, &app.favourites, tr("No Favourites"));
        }
    }

    pub(super) fn draw_history(&mut self, ui: &mut Ui, app: &App) {
        widgets::page_title(ui, tr("History"), None, app.dark);
        self.track_page(
            ui,
            app,
            &app.played,
            tr("You Haven’t Listened to Anything Yet"),
        );
    }

    pub(super) fn draw_songs(&mut self, ui: &mut Ui, app: &App) {
        if app.services.catalog.has_spotify() {
            widgets::page_title(
                ui,
                tr("Songs"),
                Some(tr("From Liked Songs and your Spotify playlists")),
                app.dark,
            );
            if app.spotify_songs.is_empty() {
                if app.spotify_songs_loading {
                    widgets::empty_state(ui, tr("Songs"), tr("Loading…"), app.dark);
                } else if let Some(error) = app.spotify_songs_error.as_deref() {
                    widgets::empty_state(ui, tr("Couldn’t load Spotify songs"), error, app.dark);
                    if ui.add(Button::new(tr("Try Again"))).clicked() {
                        self.send(Message::LoadSpotifySongs);
                    }
                } else {
                    widgets::empty_state(
                        ui,
                        tr("No Songs in Your Spotify Library"),
                        tr("Add songs to Liked Songs or a playlist to see them here."),
                        app.dark,
                    );
                }
                return;
            }
            self.draw_tracks(ui, &app.spotify_songs, usize::MAX, app);
            return;
        }

        widgets::page_title(ui, tr("Songs"), None, app.dark);
        if ui
            .add(Button::new(tr("Add Song")).icon(Icon::Plus))
            .clicked()
        {
            self.send(Message::Navigate(Screen::ImportTrack));
        }
        ui.space(spacing::LG);
        self.track_page(ui, app, &app.library.tracks, tr("No Songs in the Library"));
    }

    /// The songs added from this computer, newest first. With an account they
    /// can be told apart from the ones the other devices have too.
    pub(super) fn draw_local_songs(&mut self, ui: &mut Ui, app: &App) {
        let hint = tr("Songs added from the files on this computer.");
        widgets::page_title(ui, tr("Local Songs"), Some(hint), app.dark);
        if ui
            .add(Button::new(tr("Add Song")).icon(Icon::Plus))
            .clicked()
        {
            self.send(Message::Navigate(Screen::ImportTrack));
        }
        ui.space(spacing::MD);
        let songs = &app.recently_added;
        let mut shown = 0;
        if app.services.apple.read().is_some() && !songs.is_empty() {
            let key = Id::new("local-songs-shown");
            shown = ui.ctx.get::<usize>(key);
            let width = ui.available_width().min(420.0);
            ui.vertical(width, |ui| {
                ui.segmented(
                    &mut shown,
                    &[tr("All"), tr("Only This PC"), tr("All Devices")],
                );
            });
            ui.ctx.set(key, shown);
            ui.space(spacing::MD);
        }
        if shown == 0 {
            self.track_page(ui, app, songs, tr("No Local Songs"));
            return;
        }
        let chosen: Vec<_> = songs
            .iter()
            .filter(|track| app.is_shared(&track.id.0) == (shown == 2))
            .cloned()
            .collect();
        if chosen.is_empty() {
            let (title, text) = if shown == 1 {
                (
                    tr("No Songs Only on This PC"),
                    tr("Your local songs are on all your devices."),
                )
            } else {
                (
                    tr("No Shared Songs"),
                    tr("To have one everywhere, choose “Upload to All Devices” from its menu."),
                )
            };
            widgets::empty_state(ui, title, text, app.dark);
        } else {
            self.draw_tracks(ui, &chosen, usize::MAX, app);
        }
    }

    fn track_page(&mut self, ui: &mut Ui, app: &App, tracks: &[am_core::Track], empty: &str) {
        if tracks.is_empty() {
            widgets::empty_state(
                ui,
                empty,
                tr("Listen, add favourites or import music to fill this page."),
                app.dark,
            );
        } else {
            self.draw_tracks(ui, tracks, usize::MAX, app);
        }
    }

    pub(super) fn draw_album_page(&mut self, ui: &mut Ui, app: &App, metrics: Metrics) {
        widgets::page_title(ui, tr("Albums"), None, app.dark);
        if app.library.albums.is_empty() {
            widgets::empty_state(
                ui,
                tr("No Albums"),
                tr("Import your music from Settings."),
                app.dark,
            );
        } else {
            self.draw_albums(ui, &app.library.albums, usize::MAX, metrics);
        }
    }

    pub(super) fn draw_artists(&mut self, ui: &mut Ui, app: &App) {
        widgets::page_title(ui, tr("Artists"), None, app.dark);
        if app.library.artists.is_empty() {
            widgets::empty_state(
                ui,
                tr("No Artists"),
                tr("Import your music from Settings."),
                app.dark,
            );
        }
        for artist in &app.library.artists {
            if widgets::plain_button(ui, &artist.name, Icon::User).clicked() {
                self.send(Message::OpenArtist(artist.name.clone()));
            }
            widgets::divider(ui);
        }
    }

    /// Asks for the artists and the album of a song, unless they are known or
    /// on their way. After a failure they are asked for again, but not at once.
    pub(super) fn request_links(&mut self, app: &App, track: &am_core::Track) {
        const AGAIN: std::time::Duration = std::time::Duration::from_secs(15);
        let id = &track.id.0;
        let radio = am_applemusic::radio::is_radio(id);
        if radio || am_catalog::is_local(id) || app.links_for(track).is_some() {
            return;
        }
        self.links_requested.retain(|_, at| at.elapsed() < AGAIN);
        if !self.links_requested.contains_key(id) {
            self.links_requested
                .insert(id.clone(), std::time::Instant::now());
            self.send(Message::LoadTrackLinks(id.clone()));
        }
    }

    /// The Liquid Glass menu opened with the secondary button on a track.
    ///
    /// It has four faces: the actions, the choice of a playlist (with the
    /// place the song takes in it), the choice of where it joins the queue,
    /// and the choice of one of its artists.
    pub(super) fn track_menu(
        &mut self,
        ui: &mut Ui,
        target: &Response,
        track: &am_core::Track,
        app: &App,
    ) {
        // Nothing a song offers can be done with a stream of the radio.
        if am_applemusic::radio::is_radio(&track.id.0) {
            return;
        }
        let menu = target.id.with("ctx");
        let face_id = menu.with("face");
        let position = menu.with("position");
        if target.secondary_clicked {
            ui.ctx.set(face_id, 0u8);
            ui.ctx.set(position, 0u8);
            // Needed by "Show Artist" and "Show Album".
            self.request_links(app, track);
            self.send(Message::Video(VideoMsg::LookUp(Box::new(track.clone()))));
        }
        let limit = (ui.ctx.screen.height() - 90.0).max(240.0);
        context_menu(ui.ctx, target, 340.0, |ui| {
            let face = ui.ctx.get::<u8>(face_id);
            match face {
                1 => self.playlist_choices(ui, menu, face_id, position, track, app),
                2 => self.queue_choices(ui, menu, face_id, track),
                3 => self.author_choices(ui, menu, face_id, track, app),
                _ => ScrollArea::new()
                    .id("track-menu")
                    .max_height(limit.min(MAIN_MENU_HEIGHT))
                    .show(ui, |ui| self.track_actions(ui, menu, face_id, track, app)),
            }
        });
    }

    /// The first face of the menu of a track.
    fn track_actions(
        &mut self,
        ui: &mut Ui,
        menu: Id,
        face_id: Id,
        track: &am_core::Track,
        app: &App,
    ) {
        let local_row = am_catalog::local_row(&track.id.0);
        let apple = local_row.is_none();
        let library_song = track.id.0.starts_with("i.");
        let catalog_song = !track.id.0.is_empty() && track.id.0.bytes().all(|b| b.is_ascii_digit());
        let close = |ui: &mut Ui| ui.ctx.set_popup(menu, false);

        // Pin: shared with the account, so the other devices show it too.
        if library_song {
            let pinned = app.song_pinned(&track.id.0);
            let (label, icon) = if pinned {
                (tr("Unpin Song"), Icon::Pin)
            } else {
                (tr("Pin Song"), Icon::Pin)
            };
            if ui.add(MenuItem::new(label).icon(icon)).clicked() {
                self.send(Message::TrackMenu(TrackMenuMessage::Pin {
                    id: track.id.0.clone(),
                    pin: !pinned,
                }));
                close(ui);
            }
        }
        if app.can_share(&track.id.0)
            && ui
                .add(MenuItem::new(tr("Upload to All Devices")).icon(Icon::Share))
                .clicked()
        {
            self.send(Message::UploadToCloudThenAdd {
                playlist: None,
                track: Box::new(track.clone()),
                front: false,
                random: false,
            });
            close(ui);
        }
        if !am_catalog::is_local(&track.id.0) {
            if app.is_downloaded(&track.id.0) {
                if ui
                    .add(MenuItem::new(tr("Remove Download")).icon(Icon::Download))
                    .clicked()
                {
                    self.send(Message::RemoveDownload(track.id.0.clone()));
                    close(ui);
                }
            } else if app.download_pending(&track.id.0) {
                ui.add_enabled(false, |ui| {
                    ui.add(MenuItem::new(tr("Downloading…")).icon(Icon::Download));
                });
            } else if ui
                .add(MenuItem::new(tr("Download")).icon(Icon::Download))
                .clicked()
            {
                self.send(Message::DownloadTrack(Box::new(track.clone())));
                close(ui);
            }
        }
        if ui
            .add(
                MenuItem::new(tr("Add to Playlist"))
                    .icon(Icon::Plus)
                    .shortcut(">"),
            )
            .clicked()
        {
            ui.ctx.set(face_id, 1u8);
            ui.ctx.request_repaint();
        }
        let current = app.now_playing().is_some_and(|now| now.id == track.id);
        if current {
            let playing = app.transport_state() == am_audio::Transport::Playing;
            let (label, icon) = if playing {
                (tr("Stop"), Icon::Pause)
            } else {
                (tr("Play"), Icon::Play)
            };
            if ui.add(MenuItem::new(label).icon(icon)).clicked() {
                // TogglePlay resume a paused current track instead of
                // restarting it from zero through PlayTrack.
                self.send(Message::TogglePlay);
                close(ui);
            }
        } else if ui.add(MenuItem::new(tr("Play")).icon(Icon::Play)).clicked() {
            self.send(if app.screen == Screen::Search {
                Message::PlayFound {
                    tracks: vec![track.clone()],
                    start: 0,
                }
            } else {
                Message::PlayTrack(Box::new(track.clone()))
            });
            close(ui);
        }
        if ui
            .add(
                MenuItem::new(tr("Add to Queue"))
                    .icon(Icon::Layers)
                    .shortcut(">"),
            )
            .clicked()
        {
            ui.ctx.set(face_id, 2u8);
            ui.ctx.request_repaint();
        }
        let upcoming = app
            .queue()
            .iter()
            .skip(app.queue_index() + 1)
            .any(|queued| queued.id == track.id);
        if upcoming
            && ui
                .add(MenuItem::new(tr("Remove from Queue")).icon(Icon::Close))
                .clicked()
        {
            self.send(Message::QueueRemove(track.id.0.clone()));
            close(ui);
        }
        if (catalog_song || local_row.is_some())
            && ui
                .add(MenuItem::new(tr("Create Station")).icon(Icon::Flash))
                .clicked()
        {
            self.send(Message::CreateStation(Box::new(track.clone())));
            close(ui);
        }
        let favourite = app.favourite_ids.contains(&track.id.0);
        let label = if favourite {
            tr("Remove from Favourites")
        } else {
            tr("Add to Favourites")
        };
        if ui.add(MenuItem::new(label).icon(Icon::Heart)).clicked() {
            self.send(Message::ToggleFavourite(Box::new(track.clone())));
            close(ui);
        }
        if apple
            && ui
                .add(MenuItem::new(tr("Suggest Less")).icon(Icon::Minus))
                .clicked()
        {
            self.send(Message::TrackMenu(TrackMenuMessage::SuggestLess(Box::new(
                track.clone(),
            ))));
            close(ui);
        }
        if ui
            .add(MenuItem::new(tr("Properties…")).icon(Icon::Info))
            .clicked()
        {
            self.properties = Some(super::properties::PropertiesWindow::new(track.clone()));
            self.send(Message::TrackMenu(TrackMenuMessage::Properties(Box::new(
                track.clone(),
            ))));
            close(ui);
        }
        // Show Artist: with several artists the user picks one.
        let artists = app.links_for(track).map_or(0, |links| links.artists.len());
        if artists > 1 {
            if ui
                .add(
                    MenuItem::new(tr("Show Artist"))
                        .icon(Icon::User)
                        .shortcut(">"),
                )
                .clicked()
            {
                ui.ctx.set(face_id, 3u8);
                ui.ctx.request_repaint();
            }
        } else if ui
            .add(MenuItem::new(tr("Show Artist")).icon(Icon::User))
            .clicked()
        {
            self.send(Message::OpenTrackArtist {
                id: track.id.0.clone(),
                name: track.artist.clone(),
            });
            close(ui);
        }
        if let Some(open) = open_album(track, app.links_for(track)) {
            if ui
                .add(MenuItem::new(tr("Show Album")).icon(Icon::Music))
                .clicked()
            {
                self.send(open);
                close(ui);
            }
        }
        if catalog_song
            && ui
                .add(MenuItem::new(tr("Share")).icon(Icon::Share))
                .clicked()
        {
            let link = app
                .links_for(track)
                .and_then(|links| links.url.clone())
                .unwrap_or_else(|| {
                    let storefront = app.services.storefront.lock().0.clone();
                    format!("https://music.apple.com/{storefront}/song/{}", track.id.0)
                });
            ui.ctx.copy_text(link);
            ui.ctx.toast(Some(Icon::Check), tr("Song link copied"));
            close(ui);
        }
        // It may arrive while the menu is open: down here it moves away only
        // the actions that delete something.
        if let Some(video) = app.song_video(&track.id.0) {
            if ui
                .add(MenuItem::new(tr("Watch the video")).icon(Icon::Play))
                .clicked()
            {
                self.send(Message::Video(VideoMsg::Open(video.clone())));
                close(ui);
            }
        }
        if let Some(playlist) = app.removable_from(track) {
            if ui
                .add(
                    MenuItem::new(tr("Remove from Playlist"))
                        .icon(Icon::Minus)
                        .destructive(),
                )
                .clicked()
            {
                self.send(Message::PlaylistEdit(PlaylistEdit::Remove {
                    playlist: playlist.to_string(),
                    track: Box::new(track.clone()),
                }));
                close(ui);
            }
        }
        // The destructive action stays last.
        if (local_row.is_some() || library_song)
            && ui
                .add(
                    MenuItem::new(tr("Delete from Library"))
                        .icon(Icon::Trash)
                        .destructive(),
                )
                .clicked()
        {
            self.track_deletion = Some(super::TrackDeletion {
                track: track.clone(),
            });
            self.playlist_deletion = None;
            close(ui);
        }
    }

    /// Where the song joins the queue.
    fn queue_choices(&mut self, ui: &mut Ui, menu: Id, face_id: Id, track: &am_core::Track) {
        back_item(ui, face_id);
        let close = |ui: &mut Ui| ui.ctx.set_popup(menu, false);
        if ui
            .add(MenuItem::new(tr("Last")).icon(Icon::ChevronDown))
            .clicked()
        {
            self.send(Message::QueueAdd(vec![track.clone()]));
            close(ui);
        }
        if ui
            .add(MenuItem::new(tr("First")).icon(Icon::ChevronUp))
            .clicked()
        {
            self.send(Message::QueueAddFirst(track.clone()));
            close(ui);
        }
        if ui
            .add(MenuItem::new(tr("At Random")).icon(Icon::Flash))
            .clicked()
        {
            self.send(Message::QueueAddRandom(track.clone()));
            close(ui);
        }
    }

    /// The artists of a song, each with the round picture Apple has for them.
    fn author_choices(
        &mut self,
        ui: &mut Ui,
        menu: Id,
        face_id: Id,
        track: &am_core::Track,
        app: &App,
    ) {
        back_item(ui, face_id);
        let Some(links) = app.links_for(track) else {
            ui.secondary(tr("Artists not available"));
            return;
        };
        for (index, (id, name)) in links.artists.iter().enumerate() {
            let picture = links
                .artist_pictures
                .get(index)
                .cloned()
                .flatten()
                .map(|url_template| am_core::Artwork {
                    url_template,
                    width: Some(ARTIST_PICTURE),
                    height: Some(ARTIST_PICTURE),
                });
            let response = ui.allocate_response(vec2(ui.available_width(), 44.0), Sense::Click);
            ui.ctx.focusable(response.id);
            if response.hovered {
                ui.ctx.cursor = rust_glass::context::Cursor::Pointer;
                ui.painter().fill(
                    response.rect.shrink(2.0),
                    Corner::Radius(10.0),
                    colors::grouped(app.dark),
                );
            }
            let circle =
                Rect::from_center_size(response.rect.min + vec2(26.0, 22.0), Vec2::splat(32.0));
            match self.large_artwork(picture.as_ref()) {
                Some(image) => ui.painter().image(
                    circle,
                    Corner::Capsule,
                    image,
                    rect(0.0, 0.0, 1.0, 1.0),
                    Color::WHITE,
                ),
                None => {
                    ui.painter()
                        .fill(circle, Corner::Capsule, colors::grouped(app.dark));
                    ui.painter().icon(
                        circle.center(),
                        14.0,
                        Icon::User,
                        colors::secondary(app.dark),
                    );
                }
            }
            let name = widgets::fitted(name, 230.0, 15.0);
            widgets::text(
                ui,
                response.rect.min + vec2(52.0, 13.0),
                &name,
                15.0,
                Weight::Regular,
                colors::label(app.dark),
            );
            if response.clicked() {
                self.send(Message::OpenArtistPage {
                    id: id.clone(),
                    name: links.artists[index].1.clone(),
                });
                ui.ctx.set_popup(menu, false);
            }
        }
    }

    /// Every playlist `track` can be added to, after the place it takes in
    /// them: the ones kept here and, for a song of Apple Music, the account's.
    fn playlist_choices(
        &mut self,
        ui: &mut Ui,
        menu: Id,
        face_id: Id,
        position_id: Id,
        track: &am_core::Track,
        app: &App,
    ) {
        back_item(ui, face_id);
        let mut position = ui.ctx.get::<u8>(position_id);
        for (index, (label, icon)) in [
            (tr("At the end"), Icon::ChevronDown),
            (tr("At the start"), Icon::ChevronUp),
            (tr("At Random"), Icon::Flash),
        ]
        .into_iter()
        .enumerate()
        {
            if ui
                .add(
                    MenuItem::new(label)
                        .icon(icon)
                        .checked(position == index as u8),
                )
                .clicked()
            {
                position = index as u8;
                ui.ctx.set(position_id, position);
            }
        }
        ui.secondary(tr("  in the playlist:"));
        // The account's playlists host every song: a track of this computer
        // joins one by being uploaded to the cloud library on the way in.
        let account: Vec<&am_core::Playlist> =
            app.playlists.iter().filter(|p| p.editable).collect();
        if app.can_share(&track.id.0) && !account.is_empty() {
            ui.caption(tr("  Those of your account (♥) upload it to Apple."));
        }
        let rows = app.local_playlists.len() + account.len();
        // Past eight playlists the list scrolls, so the menu stays on screen.
        let height = rows.min(8) as f32 * 38.0;
        if rows > 0 {
            ScrollArea::new()
                .id("playlist-choices")
                .height(height)
                .show(ui, |ui| {
                    for playlist in &app.local_playlists {
                        let name = widgets::fitted(&playlist.name, 200.0, 17.0);
                        if ui.add(MenuItem::new(&name).icon(Icon::Layers)).clicked() {
                            self.send(if position == 2 {
                                Message::AddToPlaylistRandom {
                                    playlist: playlist.id,
                                    track: Box::new(track.clone()),
                                }
                            } else {
                                Message::AddToPlaylist {
                                    playlist: playlist.id,
                                    track: Box::new(track.clone()),
                                    front: position == 1,
                                }
                            });
                            ui.ctx.set_popup(menu, false);
                        }
                    }
                    // A song of this computer is uploaded to the cloud
                    // library first: Apple's playlists take only the songs
                    // their library keeps. A song of Apple goes in directly.
                    let local = am_catalog::local_row(&track.id.0).is_some();
                    for playlist in account {
                        let name = widgets::fitted(&playlist.name, 200.0, 17.0);
                        if ui.add(MenuItem::new(&name).icon(Icon::Heart)).clicked() {
                            if local {
                                // The upload flow keeps the requested position;
                                // random is resolved after Apple returns the
                                // library twin of the uploaded song.
                                self.send(Message::UploadToCloudThenAdd {
                                    playlist: Some(playlist.id.0.clone()),
                                    track: Box::new(track.clone()),
                                    front: position == 1,
                                    random: position == 2,
                                });
                            } else if position == 2 {
                                self.send(Message::TrackMenu(
                                    TrackMenuMessage::AddRandomToAccount {
                                        playlist: playlist.id.0.clone(),
                                        track: Box::new(track.clone()),
                                    },
                                ));
                            } else {
                                self.send(Message::PlaylistEdit(PlaylistEdit::AddToAccount {
                                    playlist: playlist.id.0.clone(),
                                    track: Box::new(track.clone()),
                                    front: position == 1,
                                }));
                            }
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

/// Height the first face of the track menu takes at most, before it scrolls.
const MAIN_MENU_HEIGHT: f32 = 640.0;
/// Pixels of the picture asked for each artist of the author menu.
const ARTIST_PICTURE: u32 = 120;

/// The row that goes back to the first face of the menu.
pub(super) fn back_item(ui: &mut Ui, face_id: Id) {
    if ui
        .add(MenuItem::new(tr("Back")).icon(Icon::ChevronLeft))
        .clicked()
    {
        ui.ctx.set(face_id, 0u8);
        ui.ctx.request_repaint();
    }
}

/// What "Show Album" does for a song; `None` for a file without an album. The
/// links of the song may still be on their way, or have failed to arrive: the
/// album is then looked up when it is chosen, rather than missing from the menu.
fn open_album(
    track: &am_core::Track,
    links: Option<&am_applemusic::client::SongLinks>,
) -> Option<Message> {
    if am_catalog::is_local(&track.id.0) {
        return (!track.album.is_empty())
            .then(|| Message::OpenAlbum(format!("local:{}", track.album)));
    }
    let known = track.album_id.as_ref().map(|id| id.0.clone());
    Some(
        match known.or_else(|| links.and_then(|links| links.album.clone())) {
            Some(album) => Message::OpenAlbum(album),
            None => Message::OpenTrackAlbum(track.id.0.clone()),
        },
    )
}

#[cfg(test)]
mod album_tests {
    use super::*;
    use am_core::Id;

    #[test]
    fn every_apple_song_offers_its_album() {
        let mut track = crate::glass::preview_tests::track(0);
        track.id = Id::new("42");
        track.album_id = None;
        let links = am_applemusic::client::SongLinks {
            album: Some("7".into()),
            ..Default::default()
        };
        let opened = |track: &_, links| open_album(track, links);
        assert!(matches!(opened(&track, None), Some(Message::OpenTrackAlbum(id)) if id == "42"));
        assert!(matches!(opened(&track, Some(&links)), Some(Message::OpenAlbum(id)) if id == "7"));
        track.album_id = Some(Id::new("9"));
        assert!(matches!(opened(&track, None), Some(Message::OpenAlbum(id)) if id == "9"));
        track.id = Id::new("local:1");
        track.album = String::new();
        assert!(opened(&track, None).is_none());
    }
}
