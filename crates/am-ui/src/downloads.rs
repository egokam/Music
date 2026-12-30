//! Offline-download state and sequential playlist downloads for the UI.
//!
//! The persistent registry lives in `am-catalog`/`am-db`. This module only
//! mirrors those records into the UI, loads the existing `track_meta:` cache,
//! and forwards progress messages from async tasks to the renderer.

use crate::lang::{fill, tr};
use std::collections::HashMap;
use std::sync::Arc;

use am_applemusic::{AppleClient, KeySource};
use am_catalog::{Catalog, DownloadManager, DownloadOptions, DownloadRecord};
use am_core::Track;
use am_db::Db;
use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender};

use crate::collection_menu::ALBUM_DOWNLOAD;
use crate::collections::{remember, resolve};
use crate::{download_groups, App, DownloadGroup, Message, PlaylistDownloadState, Task};

impl App {
    /// Handles all download messages in one place so pending flags and the
    /// persistent record vector cannot drift apart.
    pub(crate) fn update_downloads(&mut self, message: Message) -> Task<Message> {
        match message {
            Message::LoadDownloads => {
                self.download_load_generation = self.download_load_generation.wrapping_add(1);
                let generation = self.download_load_generation;
                let manager = self.downloads.clone();
                let db = self.services.catalog.db().clone();
                let records = Task::perform(
                    async move { manager.list().await.map_err(|error| error.to_string()) },
                    move |result| Message::DownloadsLoaded { generation, result },
                );
                // They change only here, so they are read once.
                if std::mem::replace(&mut self.download_groups_asked, true) {
                    return Task::batch([records, self.match_old_downloads()]);
                }
                let groups =
                    Task::perform(download_groups::load(db), Message::DownloadGroupsLoaded);
                Task::batch([records, groups])
            }
            Message::DownloadsLoaded { generation, result } => {
                // A slower response from an earlier navigation or mutation must
                // not overwrite a newer registry snapshot.
                if generation != self.download_load_generation {
                    return Task::none();
                }
                let restore = self.take_startup_restore();
                match result {
                    Ok(records) => {
                        // Keep failed, pending and downloading rows too: they are
                        // useful diagnostics and can be removed or retried.
                        self.download_records = records;
                        let ids = self
                            .download_records
                            .iter()
                            .map(|record| record.apple_id.clone())
                            .collect();
                        let db = self.services.catalog.db().clone();
                        let metadata = Task::perform(
                            async move { load_download_metadata(db, ids).await },
                            Message::DownloadMetadataLoaded,
                        );
                        Task::batch([metadata, restore])
                    }
                    Err(error) => {
                        self.error = Some(error);
                        restore
                    }
                }
            }
            Message::DownloadGroupsLoaded(result) => {
                match result {
                    Ok((groups, matched)) => {
                        // One may have started while they were being read.
                        let known: Vec<_> = self
                            .download_groups
                            .iter()
                            .map(|group| group.id.clone())
                            .collect();
                        let older = groups
                            .into_iter()
                            .filter(|group| !known.contains(&group.id));
                        self.download_groups.extend(older);
                        self.downloads_matched = matched;
                    }
                    Err(error) => tracing::warn!(%error, "download groups not read"),
                }
                Task::none()
            }
            Message::DownloadGroupFound(group) => self.keep_group(group),
            Message::OldDownloadsMatched(found) => self.old_downloads_matched(found),
            Message::RemoveDownloadGroup(id) => {
                if self.playlist_download.is_some()
                    || !self.download_pending.is_empty()
                    || !self.download_removing.is_empty()
                {
                    self.error =
                        Some(tr("Wait for the current download to finish before deleting.").into());
                    return Task::none();
                }
                let songs = self.songs_only_in(&id);
                self.download_removing.extend(songs.iter().cloned());
                let forgotten = self.forget_group(&id);
                let manager = self.downloads.clone();
                let removal = Task::perform(
                    async move {
                        let mut result = Ok(());
                        for song in songs {
                            if let Err(error) = manager.remove(&song).await {
                                result = Err(error.to_string());
                            }
                        }
                        result
                    },
                    Message::DownloadGroupRemoved,
                );
                Task::batch([forgotten, removal])
            }
            Message::DownloadGroupRemoved(result) => {
                self.download_removing.clear();
                match result {
                    Ok(()) => self.notify(rust_glass::icon::Icon::Check, tr("Downloads deleted")),
                    Err(error) => self.error = Some(error),
                }
                Task::done(Message::LoadDownloads)
            }
            Message::DownloadMetadataLoaded(result) => {
                match result {
                    Ok(metadata) => self.download_metadata.extend(metadata),
                    Err(error) => {
                        // Metadata is an enhancement, not a reason to hide the
                        // persistent records or block a download.
                        tracing::warn!(%error, "cannot read download metadata cache");
                    }
                }
                Task::none()
            }
            Message::DownloadMetadataUpdated(track) => {
                self.download_metadata.insert(track.id.0.clone(), track);
                Task::none()
            }
            Message::DownloadRecordUpdated(record) => {
                self.upsert_download_record(record);
                Task::none()
            }
            Message::DownloadTrack(track) => {
                let id = track.id.0.clone();
                if am_catalog::is_local(&id) {
                    self.error =
                        Some(tr("Songs from this PC do not need to be downloaded.").into());
                    return Task::none();
                }
                if self.is_downloaded(&id) {
                    return Task::none();
                }
                if self.playlist_download.is_some()
                    || !self.download_pending.is_empty()
                    || !self.download_removing.is_empty()
                {
                    self.error = Some(tr("Wait for the current download to finish.").into());
                    return Task::none();
                }
                if !self.download_pending.insert(id.clone()) {
                    return Task::none();
                }
                self.download_progress.insert(id.clone(), (0, None));
                self.download_metadata
                    .insert(id.clone(), track.as_ref().clone());

                let manager = self.downloads.clone();
                let apple = self.services.apple.read().clone();
                let keys = self.services.key_source.clone();
                let db = self.services.catalog.db().clone();
                let (progress_tx, progress_rx) = tokio::sync::mpsc::unbounded_channel();
                let result_id = id.clone();
                let format = self.config().apple_music.format;
                let download_id = id.clone();
                let callback_id = id.clone();
                let download = async move {
                    // The collections cache is best-effort and persistent, so
                    // the downloaded page can show real metadata after restart.
                    if let Err(error) = remember(&db, &track).await {
                        tracing::warn!(%error, id = %download_id, "cannot cache track metadata");
                    }
                    let apple =
                        apple.ok_or_else(|| tr("Apple Music is not connected").to_string())?;
                    manager
                        .download_with_progress(
                            &apple,
                            keys,
                            &download_id,
                            DownloadOptions {
                                quality: None,
                                format,
                            },
                            move |bytes, total| {
                                let _ = progress_tx.send(Message::DownloadTrackProgress {
                                    id: callback_id.clone(),
                                    bytes,
                                    total,
                                });
                            },
                        )
                        .await
                        .map_err(|error| error.to_string())
                };
                Task::batch([
                    forward_messages(progress_rx),
                    Task::perform(download, move |result| Message::DownloadFinished {
                        id: result_id,
                        result,
                    }),
                ])
            }
            Message::DownloadTrackProgress { id, bytes, total } => {
                // A late callback must not resurrect a finished operation.
                if self.download_pending.contains(&id) {
                    self.download_progress.insert(id, (bytes, total));
                }
                Task::none()
            }
            Message::DownloadFinished { id, result } => {
                self.download_pending.remove(&id);
                self.download_progress.remove(&id);
                match result {
                    Ok(record) => {
                        self.upsert_download_record(record.clone());
                        let title = self.download_metadata.get(&record.apple_id);
                        let title = title.map_or(tr("a song"), |track| track.title.as_str());
                        let status = fill("Downloaded: {0}", &[&title]);
                        self.status = Some(status.clone());
                        self.notify(rust_glass::icon::Icon::Download, status);
                    }
                    Err(error) => self.error = Some(error),
                }
                // The manager persists a failed row on errors. Reload so the
                // page shows that row instead of inventing one in the UI.
                Task::done(Message::LoadDownloads)
            }
            Message::DownloadPlaylist(playlist) => self.start_playlist_download(playlist),
            Message::PlaylistDownloadProgress {
                playlist,
                generation,
                loading,
                completed,
                total,
                current,
                bytes,
                total_bytes,
            } => {
                let Some(state) = self.playlist_download.as_mut() else {
                    return Task::none();
                };
                if state.playlist != playlist || state.generation != generation {
                    return Task::none();
                }
                state.loading = loading;
                state.completed = completed;
                state.total = total;
                state.current = current;
                state.bytes = bytes;
                state.total_bytes = total_bytes;
                Task::none()
            }
            Message::PlaylistDownloadFinished {
                playlist,
                generation,
                result,
            } => {
                let active = self.playlist_download.as_ref().is_some_and(|state| {
                    state.playlist == playlist && state.generation == generation
                });
                if !active {
                    return Task::none();
                }
                // Clear the operation before issuing the reload: late progress
                // messages from the old generation are then ignored.
                self.playlist_download = None;
                match result {
                    Ok(completed) => {
                        let status = format!(
                            "{}: {completed} {}",
                            if playlist.starts_with(ALBUM_DOWNLOAD) {
                                tr("Album downloaded")
                            } else {
                                tr("Playlist downloaded")
                            },
                            if completed == 1 {
                                tr("song")
                            } else {
                                tr("songs")
                            }
                        );
                        self.status = Some(status.clone());
                        self.error = None;
                        self.notify(rust_glass::icon::Icon::Download, status);
                    }
                    Err(error) => self.error = Some(error),
                }
                Task::done(Message::LoadDownloads)
            }
            Message::RemoveDownload(id) => {
                if self.playlist_download.is_some()
                    || self.download_pending.contains(&id)
                    || self.download_removing.contains(&id)
                {
                    self.error =
                        Some(tr("A download cannot be deleted while it is running.").into());
                    return Task::none();
                }
                if !self.download_removing.insert(id.clone()) {
                    return Task::none();
                }
                let manager = self.downloads.clone();
                let result_id = id.clone();
                Task::perform(
                    async move {
                        manager
                            .remove(&id)
                            .await
                            .map(|_| ())
                            .map_err(|error| error.to_string())
                    },
                    move |result| Message::RemoveDownloadFinished {
                        id: result_id,
                        result,
                    },
                )
            }
            Message::RemoveDownloadFinished { id, result } => {
                self.download_removing.remove(&id);
                self.download_progress.remove(&id);
                match result {
                    Ok(()) => {
                        self.remove_download_record(&id);
                        let status = tr("Download removed").to_string();
                        self.status = Some(status.clone());
                        self.notify(rust_glass::icon::Icon::Check, status);
                    }
                    Err(error) => self.error = Some(error),
                }
                Task::done(Message::LoadDownloads)
            }
            _ => Task::none(),
        }
    }

    /// The first session restore is deliberately chained after the registry
    /// load, so an offline track cannot be mistaken for a streaming track.
    fn take_startup_restore(&mut self) -> Task<Message> {
        if self.startup_restore_pending {
            self.startup_restore_pending = false;
            Task::done(Message::RestoreSession)
        } else {
            Task::none()
        }
    }

    pub(crate) fn download_records(&self) -> &[DownloadRecord] {
        &self.download_records
    }

    pub(crate) fn download_metadata(&self, id: &str) -> Option<&Track> {
        self.download_metadata.get(id)
    }

    pub(crate) fn track_download_progress(&self, id: &str) -> Option<(u64, Option<u64>)> {
        self.download_progress.get(id).copied()
    }

    /// Single-track operations can start before the manager has written its
    /// first registry row. The page uses this list to show those operations
    /// without fabricating a persistent record.
    pub(crate) fn active_single_downloads(&self) -> Vec<String> {
        let mut ids: Vec<String> = self
            .download_progress
            .keys()
            .filter(|id| self.download_pending.contains(*id))
            .cloned()
            .collect();
        ids.sort();
        ids
    }

    pub(crate) fn playlist_download(&self) -> Option<&PlaylistDownloadState> {
        self.playlist_download.as_ref()
    }

    fn upsert_download_record(&mut self, record: DownloadRecord) {
        if let Some(existing) = self
            .download_records
            .iter_mut()
            .find(|existing| existing.apple_id == record.apple_id)
        {
            *existing = record;
        } else {
            self.download_records.push(record);
        }
        self.download_records
            .sort_by(|left, right| left.apple_id.cmp(&right.apple_id));
    }

    fn remove_download_record(&mut self, id: &str) {
        self.download_records.retain(|record| record.apple_id != id);
    }

    fn start_playlist_download(&mut self, playlist: String) -> Task<Message> {
        if let Some(error) = self.playlist_download_error(&playlist) {
            self.error = Some(error);
            return Task::none();
        }
        if self.playlist_download.is_some()
            || !self.download_pending.is_empty()
            || !self.download_removing.is_empty()
        {
            self.error = Some(tr("Wait for the current download to finish.").into());
            return Task::none();
        }
        let apple = self.services.apple.read().clone();
        let Some(apple) = apple else {
            self.error = Some(tr("Apple Music is not connected").into());
            return Task::none();
        };

        self.playlist_download_generation += 1;
        let generation = self.playlist_download_generation;
        let title = self
            .detail_playlist
            .as_ref()
            .filter(|item| item.id.0 == playlist)
            .map(|item| item.name.clone())
            .or_else(|| {
                (self.detail_owner.as_deref() == Some(playlist.as_str()))
                    .then(|| self.detail_title.clone())
            })
            .or_else(|| {
                let groups = &self.download_groups;
                let group = groups.iter().find(|group| group.id == playlist)?;
                Some(group.title.clone())
            })
            .unwrap_or_else(|| playlist.clone());
        let title = match &self.detail_album {
            Some(album) if playlist.starts_with(ALBUM_DOWNLOAD) => album.title.clone(),
            _ if title.is_empty() => playlist.clone(),
            _ => title,
        };
        self.playlist_download = Some(PlaylistDownloadState {
            playlist: playlist.clone(),
            generation,
            title,
            loading: true,
            completed: 0,
            total: 0,
            current: None,
            bytes: 0,
            total_bytes: None,
        });

        let catalog = self.services.catalog.clone_refs();
        let manager = self.downloads.clone();
        let keys = self.services.key_source.clone();
        let db = self.services.catalog.db().clone();
        let (progress_tx, progress_rx) = tokio::sync::mpsc::unbounded_channel();
        let result_playlist = playlist.clone();
        let download = run_playlist_download(
            catalog,
            manager,
            apple,
            keys,
            db,
            self.config().apple_music.format,
            playlist,
            generation,
            progress_tx,
        );
        Task::batch([
            forward_messages(progress_rx),
            Task::perform(download, move |result| Message::PlaylistDownloadFinished {
                playlist: result_playlist,
                generation,
                result,
            }),
        ])
    }

    fn playlist_download_error(&self, playlist: &str) -> Option<String> {
        if let Some(error) = unsupported_playlist_id(playlist) {
            return Some(error.to_string());
        }
        // Before the first page arrives, a generated station cannot be
        // distinguished from an ordinary playlist by its id alone. Never
        // start an unbounded fetch on that uncertain state.
        if self.detail_owner.as_deref() == Some(playlist)
            && self.detail_loading
            && self.detail_playlist.is_none()
        {
            return Some(tr("Wait for the playlist to load before downloading it.").into());
        }
        if self
            .stations
            .iter()
            .any(|station| station.apple_station_id().as_deref() == Some(playlist))
        {
            return Some(tr("Endless stations cannot be downloaded.").into());
        }
        let generated = self.detail_playlist.as_ref().is_some_and(|item| {
            item.id.0 == playlist && crate::is_generated_station_title(&item.name)
        }) || (self.detail_owner.as_deref() == Some(playlist)
            && crate::is_generated_station_title(&self.detail_title));
        generated.then(|| tr("Endless stations cannot be downloaded.").into())
    }
}

async fn load_download_metadata(
    db: Db,
    ids: Vec<String>,
) -> Result<HashMap<String, Track>, String> {
    let tracks = resolve(&db, ids).await?;
    Ok(tracks
        .into_iter()
        .map(|track| (track.id.0.clone(), track))
        .collect())
}

/// Turns a tokio channel into the existing `Task::stream` message pump.
fn forward_messages(receiver: UnboundedReceiver<Message>) -> Task<Message> {
    Task::stream(futures_util::stream::unfold(
        receiver,
        |mut receiver| async move { receiver.recv().await.map(|message| (message, receiver)) },
    ))
}

#[allow(clippy::too_many_arguments)]
fn send_playlist_progress(
    sender: &UnboundedSender<Message>,
    playlist: &str,
    generation: u64,
    loading: bool,
    completed: usize,
    total: usize,
    current: Option<&str>,
    bytes: u64,
    total_bytes: Option<u64>,
) {
    let _ = sender.send(Message::PlaylistDownloadProgress {
        playlist: playlist.to_string(),
        generation,
        loading,
        completed,
        total,
        current: current.map(str::to_string),
        bytes,
        total_bytes,
    });
}

/// Fetches the complete playlist through `Catalog::apple_playlist`, then uses
/// one `download_with_progress` call per track. No detail-page prefix is used,
/// and no second playlist task can overlap this sequential loop.
#[allow(clippy::too_many_arguments)]
async fn run_playlist_download(
    catalog: Catalog,
    manager: DownloadManager,
    apple: Arc<AppleClient>,
    keys: Arc<dyn KeySource>,
    db: Db,
    format: am_core::AudioFormat,
    playlist: String,
    generation: u64,
    sender: UnboundedSender<Message>,
) -> Result<usize, String> {
    send_playlist_progress(&sender, &playlist, generation, true, 0, 0, None, 0, None);
    let (group, tracks) = match playlist.strip_prefix(ALBUM_DOWNLOAD) {
        Some(album) => catalog.apple_album(album).await.map(|(album, tracks)| {
            let group = DownloadGroup::new(&playlist, album.title, album.artwork, &tracks);
            (group, tracks)
        }),
        None => catalog
            .apple_playlist(&playlist)
            .await
            .map(|(list, tracks)| {
                let group = DownloadGroup::new(&playlist, list.name, list.artwork, &tracks);
                (group, tracks)
            }),
    }
    .map_err(|error| fill("Can’t read all the songs to download: {0}", &[&error]))?;

    // Cache real metadata before starting I/O. Failure to write this optional
    // cache must not prevent the actual download.
    for track in &tracks {
        let _ = sender.send(Message::DownloadMetadataUpdated(track.clone()));
        if let Err(error) = remember(&db, track).await {
            tracing::warn!(%error, id = %track.id.0, "cannot cache playlist track metadata");
        }
    }
    if let Some(track) = tracks
        .iter()
        .find(|track| am_catalog::is_local(&track.id.0))
    {
        return Err(fill(
            "The playlist contains “{0}”, a song from this PC: it cannot be downloaded \
             from Apple Music.",
            &[&track.title],
        ));
    }

    // Kept from the start: what an interruption leaves is still that playlist.
    let _ = sender.send(Message::DownloadGroupFound(group));

    let total = tracks.len();
    send_playlist_progress(
        &sender, &playlist, generation, false, 0, total, None, 0, None,
    );
    let mut completed = 0usize;
    for track in tracks {
        let id = track.id.0.clone();
        send_playlist_progress(
            &sender,
            &playlist,
            generation,
            false,
            completed,
            total,
            Some(&id),
            0,
            None,
        );
        let callback_sender = sender.clone();
        let callback_playlist = playlist.clone();
        let callback_id = id.clone();
        let result = manager
            .download_with_progress(
                &apple,
                keys.clone(),
                &id,
                DownloadOptions {
                    quality: None,
                    format,
                },
                move |bytes, total_bytes| {
                    send_playlist_progress(
                        &callback_sender,
                        &callback_playlist,
                        generation,
                        false,
                        completed,
                        total,
                        Some(&callback_id),
                        bytes,
                        total_bytes,
                    );
                },
            )
            .await;
        match result {
            Ok(record) => {
                completed += 1;
                let _ = sender.send(Message::DownloadRecordUpdated(record));
                send_playlist_progress(
                    &sender, &playlist, generation, false, completed, total, None, 0, None,
                );
            }
            Err(error) => {
                let name = if track.title.is_empty() {
                    id
                } else {
                    track.title
                };
                return Err(fill(
                    "Download of “{0}” failed ({1}/{2}): {3}",
                    &[&name, &completed, &total, &error],
                ));
            }
        }
    }
    Ok(completed)
}

fn unsupported_playlist_id(id: &str) -> Option<&'static str> {
    if id.starts_with("db:") {
        Some(tr(
            "Playlists of this PC cannot be downloaded from Apple Music.",
        ))
    } else if id.starts_with("ra.") || id.starts_with("station-") {
        Some(tr("Endless stations cannot be downloaded."))
    } else {
        None
    }
}

pub(crate) fn format_bytes(bytes: u64) -> String {
    const UNITS: [&str; 5] = ["B", "KB", "MB", "GB", "TB"];
    if bytes < 1024 {
        return format!("{bytes} B");
    }
    let mut value = bytes as f64;
    let mut unit = 0usize;
    while value >= 1024.0 && unit + 1 < UNITS.len() {
        value /= 1024.0;
        unit += 1;
    }
    if value >= 10.0 {
        format!("{value:.0} {}", UNITS[unit])
    } else {
        format!("{value:.1} {}", UNITS[unit])
    }
}

pub(crate) fn playlist_progress_value(completed: usize, total: usize) -> f32 {
    if total == 0 {
        1.0
    } else {
        (completed as f32 / total as f32).clamp(0.0, 1.0)
    }
}

#[cfg(test)]
mod tests {
    use super::{format_bytes, playlist_progress_value, unsupported_playlist_id};

    #[test]
    fn byte_format_keeps_raw_values_readable() {
        assert_eq!(format_bytes(0), "0 B");
        assert_eq!(format_bytes(1023), "1023 B");
        assert_eq!(format_bytes(1024), "1.0 KB");
        assert_eq!(format_bytes(5 * 1024 * 1024), "5.0 MB");
        assert_eq!(format_bytes(20 * 1024 * 1024 * 1024), "20 GB");
    }

    #[test]
    fn playlist_progress_is_based_on_tracks_not_unreliable_bytes() {
        assert_eq!(playlist_progress_value(0, 4), 0.0);
        assert_eq!(playlist_progress_value(2, 4), 0.5);
        assert_eq!(playlist_progress_value(4, 4), 1.0);
        assert_eq!(playlist_progress_value(0, 0), 1.0);
        assert_eq!(playlist_progress_value(9, 4), 1.0);
    }

    #[test]
    fn local_and_open_ended_playlist_ids_are_rejected_explicitly() {
        assert!(unsupported_playlist_id("db:1").is_some());
        assert!(unsupported_playlist_id("ra.123").is_some());
        assert!(unsupported_playlist_id("station-local").is_some());
        assert!(unsupported_playlist_id("pl.u-example").is_none());
        assert!(unsupported_playlist_id("p.8Wx6L7ZUM0b8WRr").is_none());
    }

    #[tokio::test]
    async fn progress_channel_is_forwarded_through_task_stream() {
        let (sender, receiver) = tokio::sync::mpsc::unbounded_channel();
        let (output, mut messages) = tokio::sync::mpsc::unbounded_channel();
        super::forward_messages(receiver).spawn(output);
        sender.send(crate::Message::Tick).expect("progress message");
        drop(sender);
        assert!(matches!(messages.recv().await, Some(crate::Message::Tick)));
        assert!(messages.recv().await.is_none());
    }
}
