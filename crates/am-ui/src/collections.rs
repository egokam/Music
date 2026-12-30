//! Favourites, listening history and local playlists.
//!
//! The database keeps only ids for these, so the metadata of every track that
//! enters one of them is stored next to it: an Apple track can then be listed
//! after a restart without asking the catalogue again.

use crate::lang::{fill, tr};
use std::collections::HashMap;

use am_core::{Artwork, Track};
use am_db::Db;
use rust_glass::icon::Icon;

use crate::{playlist_cover, App, Message, Screen, Task};

pub(crate) const KIND: &str = "track";
const PLAYLIST_PREFIX: &str = "db:";
/// Rows shown in the history page.
const HISTORY_LIMIT: u32 = 100;

/// What the collection pages show.
#[derive(Debug, Clone, Default)]
pub struct Collections {
    pub favourites: Vec<Track>,
    pub played: Vec<Track>,
    pub playlists: Vec<am_db::Playlist>,
    /// Cover of each local playlist: the first artwork among its tracks.
    pub covers: HashMap<i64, Artwork>,
}

/// A playlist being written, before it exists.
#[derive(Debug, Clone, Default)]
pub struct NewPlaylist {
    pub name: String,
    pub description: String,
    pub only_here: bool,
    /// The picture chosen for it; without one it shows those of its songs.
    pub cover: String,
    /// What the list of songs to choose from is narrowed to.
    pub search: String,
    pub songs: Vec<Track>,
}

#[derive(Debug, Clone)]
pub enum NewPlaylistMessage {
    Name(String),
    Description(String),
    OnlyHere(bool),
    Search(String),
    /// Puts a song in the playlist, or takes it away.
    Toggle(Box<Track>),
}

impl NewPlaylist {
    fn change(&mut self, change: NewPlaylistMessage) {
        match change {
            NewPlaylistMessage::Name(name) => self.name = name,
            NewPlaylistMessage::Description(text) => self.description = text,
            NewPlaylistMessage::OnlyHere(only) => self.only_here = only,
            NewPlaylistMessage::Search(text) => self.search = text,
            NewPlaylistMessage::Toggle(track) => {
                let before = self.songs.len();
                self.songs.retain(|song| song.id != track.id);
                if self.songs.len() == before {
                    self.songs.push(*track);
                }
            }
        }
    }

    pub(crate) fn has(&self, id: &str) -> bool {
        self.songs.iter().any(|song| song.id.0 == id)
    }
}

#[derive(Debug, Clone)]
pub struct CreatedPlaylist {
    pub row: i64,
    pub name: String,
    /// `None` when it stays here; else whether it has songs to send, or why it
    /// is not on the account.
    pub apple: Option<Result<bool, String>>,
    /// Its id on the account and the picture to send there.
    pub cover: Option<(String, String)>,
}

/// The playlist id used by the interface for a local playlist row.
pub fn local_playlist_id(row: i64) -> String {
    format!("{PLAYLIST_PREFIX}{row}")
}

pub fn local_playlist_row(id: &str) -> Option<i64> {
    id.strip_prefix(PLAYLIST_PREFIX)?.parse().ok()
}

fn metadata_key(id: &str) -> String {
    format!("track_meta:{id}")
}

pub(crate) async fn remember(db: &Db, track: &Track) -> Result<(), String> {
    let json = serde_json::to_string(track).map_err(|e| e.to_string())?;
    db.set_kv(&metadata_key(&track.id.0), &json)
        .await
        .map_err(|e| e.to_string())
}

/// Tracks for `ids`, in order; ids without stored metadata are left out.
pub(crate) async fn resolve(
    db: &Db,
    ids: impl IntoIterator<Item = String>,
) -> Result<Vec<Track>, String> {
    let mut tracks = Vec::new();
    for id in ids {
        let stored = db
            .get_kv(&metadata_key(&id))
            .await
            .map_err(|e| e.to_string())?;
        if let Some(track) = stored.and_then(|json| serde_json::from_str(&json).ok()) {
            tracks.push(track);
        }
    }
    Ok(tracks)
}

pub(crate) async fn load(db: Db) -> Result<Box<Collections>, String> {
    let error = |e: am_db::DbError| e.to_string();
    let favourites = db.favourites(KIND).await.map_err(error)?;
    let played = db.recent_ids(KIND, HISTORY_LIMIT).await.map_err(error)?;
    let playlists = db.playlists().await.map_err(error)?;
    let mut covers = HashMap::new();
    for playlist in &playlists {
        if let Some(cover) = playlist_cover::stored(&db, playlist.id).await {
            covers.insert(playlist.id, cover);
            continue;
        }
        let ids: Vec<String> = playlist.items.iter().map(|item| item.1.clone()).collect();
        if let Some(cover) = resolve(&db, ids)
            .await?
            .into_iter()
            .find_map(|track| track.artwork)
        {
            covers.insert(playlist.id, cover);
        }
    }
    Ok(Box::new(Collections {
        favourites: resolve(&db, favourites).await?,
        played: resolve(&db, played).await?,
        playlists,
        covers,
    }))
}

fn radio_activity_container(
    station: Option<&crate::StationPlayback>,
) -> Option<am_applemusic::activity::ActivityContainer> {
    station.and_then(|station| {
        // The songs that go on by themselves count for their own albums: their
        // station is not one the user opened.
        let opened = station.similar.is_empty();
        if opened && matches!(&station.source, crate::ContinuationSource::Station) {
            Some(am_applemusic::activity::ActivityContainer::Radio {
                id: station.id.clone(),
                hash: station.hash.clone(),
            })
        } else {
            None
        }
    })
}

impl App {
    /// Whether a playlist of the account can hold this song.
    pub(crate) fn can_travel(&self, id: &str) -> bool {
        !am_catalog::is_local(id) || self.is_shared(id)
    }

    /// Songs to start a playlist with: the ones that match the search, or what
    /// was played and liked last.
    pub(crate) fn new_playlist_choices(&self, limit: usize) -> Vec<&Track> {
        let form = &self.new_playlist;
        let share = !form.only_here && self.services.apple.read().is_some();
        let words = form.search.trim().to_lowercase();
        let mut seen = std::collections::HashSet::new();
        let chosen = form.songs.iter().filter(|_| words.is_empty());
        chosen
            .chain(&self.played)
            .chain(&self.favourites)
            .chain(&self.library.tracks)
            .filter(|track| !share || self.can_travel(&track.id.0))
            .filter(|track| {
                words.is_empty()
                    || track.title.to_lowercase().contains(&words)
                    || track.artist.to_lowercase().contains(&words)
            })
            .filter(|track| seen.insert(track.id.0.as_str()))
            .take(limit.max(if words.is_empty() {
                form.songs.len()
            } else {
                0
            }))
            .collect()
    }

    pub(crate) fn db(&self) -> Db {
        self.services.catalog.db().clone()
    }

    /// Reconciles a linked local playlist after its SQLite mutation has
    /// completed. Local-only playlists do not start a network task.
    pub(crate) fn sync_local_playlist(
        &self,
        playlist: i64,
        upload_id: Option<String>,
    ) -> Task<Message> {
        let catalog = self.services.catalog.clone_refs();
        let data_dir = self.services.paths.data_dir.clone();
        Task::perform(
            async move {
                let upload_directory = upload_id.as_deref().map(|_| data_dir.as_path());
                catalog
                    .sync_local_playlist_to_apple(playlist, upload_id.as_deref(), upload_directory)
                    .await
                    .map_err(|error| error.to_string())
            },
            move |result| Message::LocalPlaylistSynced { playlist, result },
        )
    }

    /// Adds a started track to the local history and, for Apple catalog
    /// tracks, publishes the same start event to MusicKit. The two tasks are
    /// independent: a telemetry failure must not hide the local history.
    pub(crate) fn record_play(&mut self, track: &Track) -> Task<Message> {
        // The radio is not a song: it has no place among the ones listened to.
        if am_applemusic::radio::is_radio(track.id.as_str()) {
            self.activity_started_at_ms = None;
            self.activity_container = None;
            return Task::none();
        }
        let db = self.db();
        let track = track.clone();
        let activity_track = track.clone();
        let radio_container = radio_activity_container(self.station.as_ref());
        let activity_container = radio_container.or_else(|| match &self.screen {
            // Only when it was started here: the next song of the queue may
            // begin while the page of another album is open.
            Screen::Album(id) if self.detail_tracks.iter().any(|t| t.id == track.id) => Some(
                am_applemusic::activity::ActivityContainer::Album(id.clone()),
            ),
            _ => track
                .album_id
                .as_ref()
                .map(|id| am_applemusic::activity::ActivityContainer::Album(id.0.clone())),
        });
        let started_at_ms = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_millis()
            .min(u64::MAX as u128) as u64;
        self.activity_started_at_ms = Some(started_at_ms);
        self.activity_container = activity_container.clone();
        if let Some(am_applemusic::activity::ActivityContainer::Album(id)) = &activity_container {
            self.home.just_played(id, &track);
        }
        let catalog = self.services.catalog.clone_refs();
        let local = Task::perform(
            async move {
                remember(&db, &track).await?;
                db.record_play(KIND, &track.id.0, 0, false)
                    .await
                    .map_err(|e| e.to_string())?;
                load(db).await
            },
            Message::CollectionsLoaded,
        );
        let remote = Task::perform(
            async move {
                catalog
                    .apple_track_started(&activity_track, activity_container)
                    .await
                    .map_err(|error| error.to_string())
            },
            Message::PlayActivitySent,
        );
        Task::batch([local, remote])
    }

    /// Ends the current remote activity before a track transition. The local
    /// history is intentionally not changed here; only telemetry is best-effort.
    pub(crate) fn finish_activity(&mut self, end_reason_type: u8) -> Task<Message> {
        let Some(started_at_ms) = self.activity_started_at_ms.take() else {
            return Task::none();
        };
        let container = self.activity_container.take();
        let Some(track) = self.now.clone() else {
            return Task::none();
        };
        let position_ms = if end_reason_type == 7 {
            self.duration_ms.unwrap_or(self.position_ms)
        } else {
            self.position_ms
        };
        let catalog = self.services.catalog.clone_refs();
        Task::perform(
            async move {
                catalog
                    .apple_track_ended(
                        &track,
                        container,
                        0,
                        position_ms,
                        started_at_ms,
                        end_reason_type,
                    )
                    .await
                    .map_err(|error| error.to_string())
            },
            Message::PlayActivitySent,
        )
    }

    pub(crate) fn open_local_playlist(&mut self, row: i64) -> Task<Message> {
        let id = local_playlist_id(row);
        let db = self.db();
        let playlist = self.local_playlists.iter().find(|p| p.id == row);
        self.detail_title = playlist.map_or_else(|| tr("Playlist").into(), |p| p.name.clone());
        let result_id = id.clone();
        let load = Task::perform(
            async move {
                let items = db.playlist_items(row).await.map_err(|e| e.to_string())?;
                let tracks = resolve(&db, items.into_iter().map(|(_, id)| id)).await?;
                let stored = db
                    .playlists()
                    .await
                    .map_err(|e| e.to_string())?
                    .into_iter()
                    .find(|p| p.id == row);
                let (name, description) = stored.map_or_else(
                    || (tr("Playlist").to_string(), None),
                    |p| (p.name, p.description),
                );
                let cover = playlist_cover::stored(&db, row).await;
                Ok((
                    am_core::Playlist {
                        id: am_core::Id::new(local_playlist_id(row)),
                        name,
                        description,
                        artwork: cover
                            .or_else(|| tracks.first().and_then(|t: &Track| t.artwork.clone())),
                        track_count: u32::try_from(tracks.len()).ok(),
                        curator: None,
                        modified: None,
                        copyright: None,
                        editable: true,
                    },
                    tracks,
                    None,
                ))
            },
            move |result| Message::PlaylistLoaded {
                id: result_id,
                result,
            },
        );
        Task::batch([self.navigate(Screen::Playlist(id)), load])
    }

    pub(crate) fn update_collections(&mut self, message: Message) -> Task<Message> {
        match message {
            Message::LoadCollections => {
                return Task::perform(load(self.db()), Message::CollectionsLoaded);
            }
            Message::LocalPlaylistChanged {
                playlist,
                collections,
                upload_id,
            } => {
                let should_sync = collections.is_ok();
                let task = self.update_collections(Message::CollectionsLoaded(collections));
                return if should_sync {
                    Task::batch([
                        task,
                        Task::done(Message::SyncLocalPlaylist {
                            playlist,
                            upload_id,
                        }),
                    ])
                } else {
                    task
                };
            }
            Message::SyncLocalPlaylist {
                playlist,
                upload_id,
            } => return self.sync_local_playlist(playlist, upload_id),
            Message::LocalPlaylistSynced { playlist, result } => match result {
                Ok(true) => {
                    let name = self
                        .local_playlists
                        .iter()
                        .find(|row| row.id == playlist)
                        .map(|row| row.name.clone())
                        .unwrap_or_else(|| tr("Playlist").to_string());
                    let status = fill("Playlist “{0}” synced with the cloud", &[&name]);
                    self.status = Some(status.clone());
                    self.notify(Icon::Check, status);
                    return Task::done(Message::LoadPlaylists);
                }
                Ok(false) => {}
                Err(error) => {
                    self.status = None;
                    self.error = Some(fill(
                        "Playlist saved here, but not synced with the cloud: {0}",
                        &[&error],
                    ));
                }
            },
            Message::PlayActivitySent(result) => {
                match result {
                    Ok(true) => {
                        self.home.stale = true;
                        return self.refresh_open_home();
                    }
                    Ok(false) => {}
                    Err(error) => {
                        tracing::warn!(%error, "MusicKit play-activity write failed");
                    }
                }
                return Task::none();
            }
            Message::CollectionsLoaded(Ok(collections)) => {
                let mut collections = *collections;
                self.freshen(&mut collections.favourites);
                self.freshen(&mut collections.played);
                self.local_favourites = collections.favourites;
                self.played = collections.played;
                self.local_playlists = collections.playlists;
                self.local_covers = collections.covers;
                self.rebuild_favourites();
                let artwork: Vec<_> = self
                    .favourites
                    .iter()
                    .chain(&self.played)
                    .filter_map(|track| track.artwork.clone())
                    .take(24)
                    .chain(self.local_covers.values().cloned())
                    .collect();
                if !artwork.is_empty() {
                    return Task::done(Message::PrefetchArtworks(artwork));
                }
            }
            Message::CollectionsLoaded(Err(error)) => {
                // Do not leave an optimistic heart behind when the database
                // or the Apple rating request failed.
                self.rebuild_favourites();
                self.status = None;
                self.error = Some(error);
            }
            Message::FavouriteFailed(removed, error) => {
                if let Some(account) = &mut self.account_favourites {
                    account.extend(removed);
                }
                return self.update_collections(Message::CollectionsLoaded(Err(error)));
            }
            Message::ToggleFavourite(track) => {
                let db = self.db();
                let catalog = self.services.catalog.clone_refs();
                let favourite = !self.favourite_ids.contains(&track.id.0);
                let apple_rating = !am_catalog::is_local(&track.id.0);
                let status = if favourite {
                    fill("Added to favourites: {0}", &[&track.title])
                } else {
                    fill("Removed from favourites: {0}", &[&track.title])
                };
                self.status = Some(status.clone());
                self.notify(Icon::Heart, status);
                // Shown at once; the reload below confirms what was stored.
                if favourite {
                    self.favourite_ids.insert(track.id.0.clone());
                } else {
                    self.favourite_ids.remove(&track.id.0);
                }
                // The favourites last read from Apple still hold a song that is
                // being removed, and would bring its heart back.
                let mut removed = Vec::new();
                if let (false, Some(account)) = (favourite, &mut self.account_favourites) {
                    let (gone, kept) = std::mem::take(account)
                        .into_iter()
                        .partition(|song| Self::same_song(song, &track));
                    removed = gone;
                    *account = kept;
                }
                return Task::perform(
                    async move {
                        // Catalog and library songs use Apple's kind-aware
                        // rating endpoint as well as the local metadata cache.
                        // Files that exist only on this computer stay local.
                        if apple_rating {
                            catalog
                                .set_apple_favourite(&track.id.0, favourite)
                                .await
                                .map_err(|e| e.to_string())?;
                        }
                        remember(&db, &track).await?;
                        db.set_favourite(KIND, &track.id.0, favourite)
                            .await
                            .map_err(|e| e.to_string())?;
                        load(db).await
                    },
                    move |result| match result {
                        Ok(collections) => Message::CollectionsLoaded(Ok(collections)),
                        Err(error) => Message::FavouriteFailed(removed.clone(), error),
                    },
                );
            }
            Message::OpenArtist(name) => {
                self.replace_detail(None);
                self.detail_tracks = self
                    .library
                    .tracks
                    .iter()
                    .filter(|track| track.artist == name)
                    .cloned()
                    .collect();
                self.detail_artwork = self
                    .detail_tracks
                    .iter()
                    .find_map(|track| track.artwork.clone());
                self.detail_title = name.clone();
                self.detail_loading = false;
                // The library list shows the local songs, not the catalog page.
                self.artists.remove_route(&name);
                return self.navigate(Screen::Artist(name));
            }
            Message::NewPlaylist(change) => self.new_playlist.change(change),
            Message::CreatePlaylist => {
                let connected = self.services.apple.read().is_some();
                let form = std::mem::take(&mut self.new_playlist);
                let name = form.name.trim().to_string();
                if name.is_empty() {
                    self.new_playlist = form;
                    return Task::none();
                }
                let share = connected && !form.only_here;
                // A song that is only here cannot be in a playlist of the account.
                let songs: Vec<Track> = form
                    .songs
                    .into_iter()
                    .filter(|song| !share || self.can_travel(&song.id.0))
                    .collect();
                let description = form.description.trim().to_string();
                let cover = form.cover;
                let db = self.db();
                let catalog = self.services.catalog.clone_refs();
                return Task::perform(
                    async move {
                        let error = |e: am_db::DbError| e.to_string();
                        let description = (!description.is_empty()).then_some(description.as_str());
                        let row = db
                            .create_playlist(&name, description)
                            .await
                            .map_err(error)?;
                        // Written even when empty: the row may have belonged
                        // to a deleted playlist that had one.
                        playlist_cover::store(&db, row, &cover).await?;
                        for song in &songs {
                            remember(&db, song).await?;
                            db.append_playlist_item(row, KIND, &song.id.0)
                                .await
                                .map_err(error)?;
                        }
                        if !share {
                            return Ok(CreatedPlaylist {
                                row,
                                name,
                                apple: None,
                                cover: None,
                            });
                        }
                        // The local playlist is safe: creating it on Apple's
                        // servers too is reported apart, without undoing it.
                        let apple = catalog
                            .create_apple_playlist(&name, description)
                            .await
                            .map_err(|e| e.to_string());
                        // When the cloud playlist was created, link it to the
                        // local row so that deleting either side removes both.
                        if let Ok(id) = &apple {
                            if let Err(error) = db.set_playlist_apple_id(row, id).await {
                                tracing::warn!(%error, "can't link the local playlist to the cloud one");
                            }
                            // Link the cloud playlist to its catalog
                            // counterpart: without it the official Apple
                            // clients hide its pin on the other devices.
                            if let Err(error) = catalog.link_apple_playlist_catalog(id).await {
                                tracing::warn!(%error, "can't link the playlist to the catalogue");
                            }
                        }
                        let cover = apple
                            .as_ref()
                            .ok()
                            .filter(|_| !cover.is_empty())
                            .map(|id| (id.clone(), cover));
                        let apple = Some(apple.map(|_| !songs.is_empty()));
                        Ok(CreatedPlaylist {
                            row,
                            name,
                            apple,
                            cover,
                        })
                    },
                    Message::PlaylistCreated,
                );
            }
            Message::PlaylistCreated(Ok(CreatedPlaylist {
                row,
                name,
                apple,
                cover,
            })) => {
                let mut tasks = vec![
                    Task::done(Message::LoadCollections),
                    Task::done(Message::OpenPlaylist(local_playlist_id(row))),
                    Task::done(Message::LoadPlaylists),
                ];
                if let Some((id, picture)) = cover {
                    tasks.push(self.send_playlist_cover(id, name.clone(), picture, None));
                }
                match apple {
                    None => self.notify(Icon::Check, fill("Playlist “{0}” created", &[&name])),
                    Some(Ok(has_songs)) => {
                        self.notify(
                            Icon::Check,
                            fill("Playlist “{0}” created on all your devices", &[&name]),
                        );
                        if has_songs {
                            tasks.push(Task::done(Message::SyncLocalPlaylist {
                                playlist: row,
                                upload_id: None,
                            }));
                        }
                    }
                    Some(Err(error)) => {
                        tracing::warn!(playlist = %name, %error, "the cloud playlist was not created");
                        self.error = Some(fill(
                            "Playlist created here, but not in the cloud: {0}",
                            &[&error],
                        ))
                    }
                }
                return Task::batch(tasks);
            }
            Message::PlaylistCreated(Err(error)) => self.error = Some(error),
            Message::AddToPlaylist {
                playlist,
                track,
                front,
            } => {
                let db = self.db();
                let status = fill("Added to the playlist: {0}", &[&track.title]);
                self.status = Some(status.clone());
                self.notify(Icon::Check, status);
                let upload_id = am_catalog::local_row(&track.id.0).map(|_| track.id.0.clone());
                return Task::perform(
                    async move {
                        remember(&db, &track).await?;
                        if front {
                            db.prepend_playlist_item(playlist, KIND, &track.id.0)
                                .await
                                .map_err(|e| e.to_string())?;
                        } else {
                            db.append_playlist_item(playlist, KIND, &track.id.0)
                                .await
                                .map_err(|e| e.to_string())?;
                        }
                        load(db).await
                    },
                    move |collections| Message::LocalPlaylistChanged {
                        playlist,
                        collections,
                        upload_id,
                    },
                );
            }
            Message::AddToPlaylistRandom { playlist, track } => {
                let db = self.db();
                let status = fill("Added to the playlist: {0}", &[&track.title]);
                self.status = Some(status.clone());
                self.notify(Icon::Check, status);
                let upload_id = am_catalog::local_row(&track.id.0).map(|_| track.id.0.clone());
                return Task::perform(
                    async move {
                        remember(&db, &track).await?;
                        db.append_playlist_item(playlist, KIND, &track.id.0)
                            .await
                            .map_err(|e| e.to_string())?;
                        // It went in last: move it to a random place.
                        let len = db
                            .playlist_items(playlist)
                            .await
                            .map_err(|e| e.to_string())?
                            .len();
                        let nanos = std::time::SystemTime::now()
                            .duration_since(std::time::UNIX_EPOCH)
                            .map_or(0, |d| d.subsec_nanos() as usize);
                        let to = (nanos ^ (nanos >> 9)) % len.max(1);
                        if len > 1 && to != len - 1 {
                            db.move_playlist_item(playlist, len - 1, to)
                                .await
                                .map_err(|e| e.to_string())?;
                        }
                        load(db).await
                    },
                    move |collections| Message::LocalPlaylistChanged {
                        playlist,
                        collections,
                        upload_id,
                    },
                );
            }
            _ => {}
        }
        Task::none()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn track(id: &str) -> Track {
        Track {
            id: am_core::Id::new(id),
            title: id.into(),
            artist: "a".into(),
            album: "b".into(),
            album_id: None,
            artist_id: None,
            artwork: None,
            duration_ms: Some(1),
            disc_number: None,
            track_number: None,
            qualities: Vec::new(),
            has_lyrics: false,
            is_favourite: false,
            info: Default::default(),
        }
    }

    #[test]
    fn active_musickit_station_supplies_the_radio_activity_container() {
        let station = crate::StationPlayback {
            id: "ra.6835545002".into(),
            hash: Some("station-hash".into()),
            next: None,
            generation: 1,
            loading: false,
            ready: true,
            play_when_loaded: false,
            source: crate::ContinuationSource::Station,
            last_page_ids: None,
            similar: Vec::new(),
            seed: None,
        };
        let container = radio_activity_container(Some(&station)).expect("radio container");
        assert_eq!(
            container,
            am_applemusic::activity::ActivityContainer::Radio {
                id: "ra.6835545002".into(),
                hash: Some("station-hash".into()),
            }
        );
        assert!(radio_activity_container(None).is_none());
    }

    #[tokio::test]
    async fn collections_survive_with_their_metadata() {
        let db = Db::open_memory().await.expect("db");
        for id in ["1", "2"] {
            remember(&db, &track(id)).await.expect("metadata");
        }
        db.set_favourite(KIND, "1", true).await.expect("favourite");
        db.record_play(KIND, "2", 0, false).await.expect("play");
        let row = db.create_playlist("Mix", None).await.expect("playlist");
        db.append_playlist_item(row, KIND, "2").await.expect("item");

        let loaded = load(db).await.expect("load");
        assert_eq!(loaded.favourites, vec![track("1")]);
        assert_eq!(loaded.played, vec![track("2")]);
        assert_eq!(loaded.playlists.len(), 1);
        assert_eq!(
            local_playlist_row(&local_playlist_id(loaded.playlists[0].id)),
            Some(row)
        );
        assert_eq!(local_playlist_row("pl.abc"), None);
    }
}
