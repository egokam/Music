//! The downloads: playlists and albums as they were downloaded, then the songs
//! downloaded one by one.

use crate::lang::{fill, tr};
use am_db::DownloadStatus;
use rust_glass::prelude::*;

use super::{Confirm, GlassApp, Metrics};
use crate::downloads::{format_bytes, playlist_progress_value};
use crate::theme::spacing;
use crate::widgets;
use crate::{App, Message, Screen};

/// "12 songs · 84 MB"
fn summary(songs: usize, bytes: u64) -> String {
    let songs = match songs {
        1 => tr("1 song").to_string(),
        songs => fill("{0} songs", &[&songs]),
    };
    format!("{songs} · {}", format_bytes(bytes))
}

impl GlassApp {
    pub(super) fn draw_downloaded(&mut self, ui: &mut Ui, app: &App, metrics: Metrics) {
        if app.config().ui.skip_sign_in {
            let tracks = &app.library().local_tracks;
            widgets::page_title(
                ui,
                tr("Downloaded"),
                Some(tr("Local songs on this computer")),
                app.dark,
            );
            if tracks.is_empty() {
                widgets::empty_state(
                    ui,
                    tr("No Local Songs"),
                    tr("Choose Add Song to add a file or folder from your computer."),
                    app.dark,
                );
            } else {
                widgets::section_title(ui, tr("Local Songs"), app.dark);
                self.draw_tracks(ui, tracks, usize::MAX, app);
            }
            return;
        }
        let groups = app.downloaded_groups();
        let alone = app.downloaded_alone();
        let done = app
            .download_records()
            .iter()
            .filter(|record| record.status == DownloadStatus::Completed);
        let (count, bytes) = done.fold((0, 0), |(n, sum), record| (n + 1, sum + record.size_bytes));
        let text = (count > 0).then(|| fill("{0} on this PC", &[&summary(count, bytes)]));
        widgets::page_title(ui, tr("Downloaded"), text.as_deref(), app.dark);
        draw_playlist_progress(ui, app);
        draw_single_downloads(ui, app);

        let failed: Vec<String> = app
            .download_records()
            .iter()
            .filter(|record| record.status != DownloadStatus::Completed)
            .map(|record| record.apple_id.clone())
            .filter(|id| !app.download_pending(id))
            .filter(|_| app.playlist_download().is_none())
            .collect();
        let busy = app.playlist_download().is_some() || !app.active_single_downloads().is_empty();
        if groups.is_empty() && alone.is_empty() && failed.is_empty() {
            if !busy {
                widgets::empty_state(
                    ui,
                    tr("No Downloads"),
                    tr(
                        "Open a playlist, an album or the menu of a song and choose \
                     “Download”: you can then listen without a connection.",
                    ),
                    app.dark,
                );
            }
            return;
        }

        if !groups.is_empty() {
            widgets::section_title(ui, tr("Playlists and Albums"), app.dark);
            let columns = metrics.album_columns();
            for row in groups.chunks(columns) {
                ui.grid(columns, spacing::XL, |ui, column| {
                    let Some((group, songs)) = row.get(column) else {
                        return;
                    };
                    let image = self.listed_artwork(group.artwork.as_ref());
                    let kind = if group.is_album() {
                        tr("Album")
                    } else {
                        tr("Playlist")
                    };
                    let text = if songs.len() < group.songs.len() {
                        fill(
                            "{2} · {0} of {1} songs",
                            &[&songs.len(), &group.songs.len(), &kind],
                        )
                    } else {
                        format!(
                            "{kind} · {}",
                            summary(songs.len(), app.downloaded_size(songs))
                        )
                    };
                    let response = widgets::album_card(ui, &group.title, &text, image, app.dark);
                    let visible = response.rect.intersects(&ui.clip);
                    self.request_card_artwork(visible, group.artwork.as_ref());
                    if response.clicked() {
                        let page = Screen::DownloadedGroup(group.id.clone());
                        self.send(Message::Navigate(page));
                    }
                });
            }
            ui.space(spacing::XL);
        }
        if !alone.is_empty() {
            widgets::section_title(ui, tr("Single Songs"), app.dark);
            self.draw_tracks(ui, &alone, usize::MAX, app);
            ui.space(spacing::XL);
        }
        if !failed.is_empty() {
            self.draw_failed(ui, app, &failed);
        }
    }

    /// The songs that did not arrive, to try again or to forget.
    fn draw_failed(&mut self, ui: &mut Ui, app: &App, failed: &[String]) {
        widgets::section_title(ui, tr("Failed"), app.dark);
        ui.card(|ui| {
            for id in failed {
                let track = app.download_metadata(id);
                let title = track.map_or(tr("Untitled song"), |track| track.title.as_str());
                let artist = track.map_or("", |track| track.artist.as_str());
                ui.horizontal(|ui| {
                    ui.vertical((ui.available_width() - 210.0).max(80.0), |ui| {
                        let width = ui.available_width();
                        ui.strong(&widgets::fitted(title, width, 15.0));
                        ui.secondary(&widgets::fitted(artist, width, 14.0));
                    });
                    if let Some(track) = track {
                        if ui.button(tr("Try Again")).clicked() {
                            self.send(Message::DownloadTrack(Box::new(track.clone())));
                        }
                    }
                    if ui.button(tr("Remove")).clicked() {
                        self.send(Message::RemoveDownload(id.clone()));
                    }
                });
            }
        });
    }

    /// A downloaded playlist or album: only the songs that are here.
    pub(super) fn draw_downloaded_group(&mut self, ui: &mut Ui, app: &App, id: &str) {
        const COVER: f32 = 200.0;
        let Some((group, songs)) = app
            .downloaded_group(id)
            .filter(|(_, songs)| !songs.is_empty())
        else {
            widgets::page_title(ui, tr("Downloaded"), None, app.dark);
            let text = tr("These songs are no longer on this PC.");
            widgets::empty_state(ui, tr("Nothing to Play"), text, app.dark);
            return;
        };
        if ui
            .add(Button::new(tr("Downloaded")).icon(Icon::ChevronLeft))
            .clicked()
        {
            self.send(if app.can_go_back() {
                Message::Back
            } else {
                Message::Navigate(Screen::Downloaded)
            });
        }
        ui.space(spacing::MD);
        let beside = ui.available_width() >= 560.0;
        let image = self.large_artwork(group.artwork.as_ref());
        if beside {
            ui.horizontal(|ui| {
                let area = ui.allocate(vec2(COVER, COVER));
                widgets::cover(ui, area, image, 14.0, app.dark);
                ui.allocate(vec2(spacing::MD, COVER));
                ui.vertical(ui.available_width(), |ui| {
                    ui.space(34.0);
                    self.group_head(ui, app, group, &songs);
                });
            });
        } else {
            let area = ui.allocate(vec2(COVER, COVER));
            widgets::cover(ui, area, image, 14.0, app.dark);
            ui.space(spacing::MD);
            self.group_head(ui, app, group, &songs);
        }
        ui.space(spacing::XL);
        self.draw_tracks(ui, &songs, usize::MAX, app);
    }

    fn group_head(
        &mut self,
        ui: &mut Ui,
        app: &App,
        group: &crate::DownloadGroup,
        songs: &[am_core::Track],
    ) {
        let mut text = summary(songs.len(), app.downloaded_size(songs));
        if songs.len() < group.songs.len() {
            let missing = group.songs.len() - songs.len();
            text = fill("{0} · {1} not downloaded", &[&text, &missing]);
        }
        widgets::page_title(ui, &group.title, Some(&text), app.dark);
        ui.horizontal(|ui| {
            if ui
                .add(Button::new(tr("Play")).icon(Icon::Play).prominent())
                .clicked()
            {
                self.send(Message::PlayTracks {
                    tracks: songs.to_vec(),
                    start: 0,
                });
            }
            if ui.button(tr("Shuffle")).clicked() {
                self.send(Message::PlayShuffled(songs.to_vec()));
            }
            let busy = app.playlist_download().is_some();
            if songs.len() < group.songs.len() && !busy && ui.button(tr("Complete")).clicked() {
                self.send(Message::DownloadPlaylist(group.id.clone()));
            }
            if ui
                .add(Button::new(tr("Delete")).icon(Icon::Trash))
                .clicked()
            {
                self.confirm = Some(Confirm::RemoveDownloads {
                    id: group.id.clone(),
                    title: group.title.clone(),
                });
            }
        });
    }
}

/// Shared by the downloaded page and the playlist header. The bar is based on
/// completed/total tracks, never on the unreliable byte total supplied by the
/// network layer.
pub(crate) fn draw_playlist_progress(ui: &mut Ui, app: &App) {
    draw_playlist_progress_inner(ui, app, false);
}

/// The same card outside the downloaded/playlist pages, so navigation cannot
/// hide an active download. Local callers keep the playlist-id check above.
pub(crate) fn draw_playlist_progress_global(ui: &mut Ui, app: &App) {
    draw_playlist_progress_inner(ui, app, true);
}

fn draw_playlist_progress_inner(ui: &mut Ui, app: &App, global: bool) {
    let Some(state) = app.playlist_download() else {
        return;
    };
    if !global {
        let visible = matches!(&app.screen, Screen::Downloaded)
            || matches!(&app.screen, Screen::Playlist(id) if id == &state.playlist);
        if !visible {
            return;
        }
    }
    ui.card(|ui| {
        ui.strong(&fill("Downloading {0}", &[&state.title]));
        if state.loading {
            ui.horizontal(|ui| {
                ui.spinner();
                ui.secondary(tr("Preparing the list of songs…"));
            });
            return;
        }
        let _ = ui.progress(playlist_progress_value(state.completed, state.total));
        let mut text = fill("{0} of {1} songs", &[&state.completed, &state.total]);
        let current = state.current.as_deref();
        if let Some(track) = current.and_then(|id| app.download_metadata(id)) {
            text = format!("{text} · {}", track.title);
        }
        // Moves on while one long song leaves the bar still.
        if state.bytes > 0 {
            text = format!("{text} · {}", format_bytes(state.bytes));
        }
        ui.secondary(&widgets::fitted(&text, ui.available_width(), 15.0));
    });
    ui.space(spacing::SM);
}

/// Single-track downloads are also visible outside the downloaded page, which
/// draws them itself.
pub(crate) fn draw_single_downloads_global(ui: &mut Ui, app: &App) {
    if !matches!(&app.screen, Screen::Downloaded) {
        draw_single_downloads(ui, app);
    }
}

fn draw_single_downloads(ui: &mut Ui, app: &App) {
    for id in app.active_single_downloads() {
        let title = app
            .download_metadata(&id)
            .map_or(tr("A song"), |track| track.title.as_str());
        ui.card(|ui| {
            let text = fill("Downloading {0}", &[&title]);
            ui.strong(&widgets::fitted(&text, ui.available_width(), 17.0));
            match app.track_download_progress(&id) {
                Some((bytes, Some(total))) if total > 0 => {
                    let _ = ui.progress((bytes as f32 / total as f32).clamp(0.0, 1.0));
                    ui.secondary(&fill(
                        "{0} of {1}",
                        &[&format_bytes(bytes), &format_bytes(total)],
                    ));
                }
                progress => {
                    let bytes = progress.map_or(0, |(bytes, _)| bytes);
                    ui.horizontal(|ui| {
                        ui.spinner();
                        ui.secondary(&format_bytes(bytes));
                    });
                }
            }
        });
        ui.space(spacing::SM);
    }
}
