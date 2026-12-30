//! Loading the Home shelves and starting a station from one of them.

use crate::lang::{self, fill, tr};
use std::collections::{HashMap, HashSet};
use std::time::{Duration, Instant};

use am_applemusic::browse::BrowseBlock;
use am_applemusic::home::{HomeItem, HomeSection, ItemKind, StationPage};
use am_core::Track;

use crate::stations::{self, StationDefinition, StationOrigin};
use crate::{App, ContinuationSource, Message, PlaylistContinuation, StationPlayback, Task};

/// Shelves older than this are asked for again when Home is opened.
const STALE: Duration = Duration::from_secs(10 * 60);

/// How long a play is shown among the recent ones on our word alone. Apple
/// takes a moment to list it; after this its list is the right one.
const UNCONFIRMED: Duration = Duration::from_secs(2 * 60);

#[derive(Default)]
pub(crate) struct Home {
    pub sections: Vec<HomeSection>,
    pub loading: bool,
    /// First card shown, per shelf position.
    pub pages: HashMap<usize, usize>,
    loaded_at: Option<Instant>,
    /// Something was played after the shelves were asked for.
    pub stale: bool,
    /// Albums played a moment ago, the last one first.
    played: Vec<(Instant, HomeItem)>,
    /// The "Browse" page, kept here so a sign-out clears it too.
    pub browse: Vec<BrowseBlock>,
    pub browse_loading: bool,
    browse_loaded_at: Option<Instant>,
    pub radio: Vec<BrowseBlock>,
    pub radio_loading: bool,
    radio_loaded_at: Option<Instant>,
}

/// Album of a live channel, which tells it from a recorded show.
pub(crate) const ON_AIR: &str = "Live Radio";

impl Home {
    /// Shows the album of `track` first among the recent ones, without waiting
    /// for Apple. Files of this computer are never in that list.
    pub(crate) fn just_played(&mut self, album: &str, track: &Track) {
        if am_catalog::is_local(&track.id.0) || am_catalog::is_local(album) {
            return;
        }
        let item = HomeItem {
            kind: ItemKind::Album,
            id: album.to_string(),
            title: track.album.clone(),
            subtitle: track.artist.clone(),
            artwork: track.artwork.clone(),
            motion: None,
        };
        self.played.retain(|(_, other)| !same_album(other, &item));
        self.played.insert(0, (Instant::now(), item));
        self.show_played();
    }

    fn show_played(&mut self) {
        self.played.retain(|(at, _)| at.elapsed() < UNCONFIRMED);
        let Some(shelf) = self.sections.iter_mut().find(|section| section.recent) else {
            return;
        };
        for (_, item) in self.played.iter().rev() {
            // The card of Apple is richer: it is moved rather than replaced.
            let known = shelf.items.iter().position(|other| same_album(other, item));
            let card = known.map_or_else(|| item.clone(), |index| shelf.items.remove(index));
            shelf.items.insert(0, card);
        }
    }
}

/// The library and the catalog give the same album two ids.
fn same_album(a: &HomeItem, b: &HomeItem) -> bool {
    a.kind == ItemKind::Album
        && b.kind == ItemKind::Album
        && (a.id == b.id || (a.title == b.title && a.subtitle == b.subtitle))
}

impl App {
    /// Asks for the shelves again if they are on screen and out of date.
    /// Elsewhere they are asked for when Home is opened.
    pub(crate) fn refresh_open_home(&mut self) -> Task<Message> {
        if self.home.stale && self.screen == crate::Screen::Home {
            return self.load_home();
        }
        Task::none()
    }

    pub(crate) fn load_home(&mut self) -> Task<Message> {
        let recent = self.home.loaded_at.is_some_and(|at| at.elapsed() < STALE);
        let fresh = recent && !self.home.stale;
        if self.home.loading || fresh || !self.services.catalog.has_remote_provider() {
            return Task::none();
        }
        self.home.loading = true;
        self.home.stale = false;
        let catalog = self.services.catalog.clone_refs();
        Task::perform(
            async move { catalog.home().await.map_err(|e| e.to_string()) },
            Message::HomeLoaded,
        )
    }

    pub(crate) fn home_loaded(&mut self, result: Result<Vec<HomeSection>, String>) {
        // A sign-out while the request was in flight leaves nothing to show.
        if !std::mem::take(&mut self.home.loading) {
            return;
        }
        match result {
            Ok(sections) => {
                // The same shelves with new contents stay where they were turned.
                let titles = |sections: &[HomeSection]| -> Vec<String> {
                    sections
                        .iter()
                        .map(|section| section.title.clone())
                        .collect()
                };
                if titles(&sections) != titles(&self.home.sections) {
                    self.home.pages.clear();
                }
                self.home.sections = sections;
                self.home.show_played();
                self.home.loaded_at = Some(Instant::now());
            }
            // The shelves already on screen, or the local page, stay.
            Err(error) => {
                tracing::warn!(%error, "loading Home failed");
                // Not kept as good: the next visit asks again.
                self.home.loaded_at = None;
            }
        }
    }

    /// Changes the language of the interface and of the Apple Music catalogue.
    pub(crate) fn set_language(&mut self, tag: String) -> Task<Message> {
        lang::set(&tag);
        if let Some(client) = self.services.apple.read().as_ref() {
            client.set_language(&tag);
        }
        {
            // Saved by the next tick; the sign-in builds its client with it.
            let mut config = self.services.config.lock();
            config.apple_music.language.clone_from(&tag);
            config.ui.language = Some(tag);
        }
        // Their titles are still in the language of before.
        self.home.stale = true;
        self.home.browse_loaded_at = None;
        self.home.radio_loaded_at = None;
        self.load_home()
    }

    pub(crate) fn load_browse(&mut self) -> Task<Message> {
        let fresh = self
            .home
            .browse_loaded_at
            .is_some_and(|at| at.elapsed() < STALE);
        if self.home.browse_loading || fresh || !self.services.catalog.has_apple() {
            return Task::none();
        }
        self.home.browse_loading = true;
        let catalog = self.services.catalog.clone_refs();
        Task::perform(
            async move { catalog.apple_browse().await.map_err(|e| e.to_string()) },
            Message::BrowseLoaded,
        )
    }

    pub(crate) fn browse_loaded(&mut self, result: Result<Vec<BrowseBlock>, String>) {
        if !std::mem::take(&mut self.home.browse_loading) {
            return;
        }
        match result {
            Ok(blocks) => {
                self.home.browse = blocks;
                self.home.browse_loaded_at = Some(Instant::now());
            }
            Err(error) => tracing::warn!(%error, "loading Browse failed"),
        }
    }

    pub(crate) fn load_radio(&mut self) -> Task<Message> {
        let at = self.home.radio_loaded_at;
        let fresh = at.is_some_and(|at| at.elapsed() < STALE);
        if self.home.radio_loading || fresh || !self.services.catalog.has_apple() {
            return Task::none();
        }
        self.home.radio_loading = true;
        let catalog = self.services.catalog.clone_refs();
        Task::perform(
            async move { catalog.apple_radio().await.map_err(|e| e.to_string()) },
            Message::RadioLoaded,
        )
    }

    pub(crate) fn radio_loaded(&mut self, result: Result<Vec<BrowseBlock>, String>) {
        if !std::mem::take(&mut self.home.radio_loading) {
            return;
        }
        match result {
            Ok(blocks) => {
                self.home.radio = blocks;
                self.home.radio_loaded_at = Some(Instant::now());
            }
            Err(error) => tracing::warn!(%error, "loading Radio failed"),
        }
    }

    /// Plays a channel or a show as a queue of its own.
    pub(crate) fn play_radio(&mut self, item: HomeItem) -> Task<Message> {
        let live = item.kind == ItemKind::Radio { live: true };
        let album = if live { ON_AIR } else { tr("Radio") };
        let track = Track {
            id: am_core::Id::new(item.id),
            title: item.title,
            artist: item.subtitle,
            album: album.to_string(),
            album_id: None,
            artist_id: None,
            artwork: item.artwork,
            duration_ms: None,
            disc_number: None,
            track_number: None,
            qualities: Vec::new(),
            has_lyrics: false,
            is_favourite: false,
            info: Default::default(),
        };
        self.play_tracks(vec![track], 0)
    }

    pub(crate) fn play_station(&mut self, id: String) -> Task<Message> {
        self.play_station_with_hash(id, None)
    }

    fn play_station_with_hash(&mut self, id: String, hash: Option<String>) -> Task<Message> {
        tracing::info!(station_id = %id, "starting the station");
        self.station_generation += 1;
        let generation = self.station_generation;
        self.station = Some(StationPlayback {
            id: id.clone(),
            hash,
            next: None,
            generation,
            loading: true,
            ready: false,
            play_when_loaded: false,
            source: ContinuationSource::Station,
            last_page_ids: None,
            similar: Vec::new(),
            seed: None,
        });
        let catalog = self.services.catalog.clone_refs();
        let result_id = id.clone();
        Task::perform(
            async move {
                catalog
                    .apple_station_page(&id, None)
                    .await
                    .map_err(|e| e.to_string())
            },
            move |result| Message::StationLoaded {
                id: result_id,
                generation,
                result,
            },
        )
    }

    /// Saves a user-created station before starting it. A failed write does
    /// not leave an in-memory station that would disappear on the next launch.
    pub(crate) fn create_station(&mut self, track: Track) -> Task<Message> {
        if !am_catalog::is_local(track.id.as_str()) {
            return self.create_apple_station(track);
        }
        let definition = StationDefinition::from_track(track);
        let mut updated = self.stations.clone();
        updated.push(definition.clone());
        if let Err(error) = stations::save(&self.services.paths.data_dir, &updated) {
            self.error = Some(fill("Station not saved: {0}", &[&error]));
            return Task::none();
        }
        self.stations = updated;
        self.error = None;
        self.status = Some(fill("Station “{0}” created", &[&definition.name]));
        self.play_saved_station(definition.id)
    }

    fn create_apple_station(&mut self, track: Track) -> Task<Message> {
        if self.station_create_pending {
            return Task::none();
        }
        self.station_create_pending = true;
        self.status = Some(tr("Creating the station…").to_string());
        let catalog = self.services.catalog.clone_refs();
        let request_track = track.clone();
        Task::perform(
            async move {
                catalog
                    .apple_station_for_track(&request_track)
                    .await
                    .map_err(|error| error.to_string())
            },
            move |result| Message::StationCreated {
                track: Box::new(track),
                result,
            },
        )
    }

    pub(crate) fn station_created(
        &mut self,
        track: Track,
        result: Result<am_applemusic::home::StationDetails, String>,
    ) -> Task<Message> {
        self.station_create_pending = false;
        let station = match result {
            Ok(station) => station,
            Err(error) => {
                self.error = Some(fill("Station not created: {0}", &[&error]));
                return Task::none();
            }
        };
        let definition = StationDefinition::from_apple(track, station);
        let id = definition.id.clone();
        let mut updated: Vec<_> = self
            .stations
            .iter()
            .filter(|station| station.apple_id.as_deref() != definition.apple_id.as_deref())
            .cloned()
            .collect();
        updated.push(definition.clone());
        if let Err(error) = stations::save(&self.services.paths.data_dir, &updated) {
            self.error = Some(fill(
                "Station created, but not saved on this PC: {0}",
                &[&error],
            ));
            return Task::none();
        }
        self.stations = updated;
        self.error = None;
        self.status = Some(fill(
            "Station “{0}” created on the server",
            &[&definition.name],
        ));
        self.play_saved_station(id)
    }

    /// Routes a persistent definition to the existing Apple station API or to
    /// the local provider, according to the seed origin.
    pub(crate) fn play_saved_station(&mut self, id: String) -> Task<Message> {
        let Some(definition) = self
            .stations
            .iter()
            .find(|station| station.id == id)
            .cloned()
        else {
            self.error = Some(tr("Station not found.").to_string());
            return Task::none();
        };
        match definition.origin {
            StationOrigin::Apple => {
                if let Some(apple_id) = definition.apple_station_id() {
                    self.play_station_with_hash(apple_id, definition.apple_hash.clone())
                } else {
                    self.error = Some(tr("This song cannot start a station.").to_string());
                    Task::none()
                }
            }
            StationOrigin::Local => self.play_local_station(definition),
            StationOrigin::Daap => self.play_daap_station(definition),
        }
    }

    pub(crate) fn load_native_stations(&mut self) -> Task<Message> {
        if self.station_native_loading {
            return Task::none();
        }
        self.station_native_loading = true;
        let catalog = self.services.catalog.clone_refs();
        let data_dir = self.services.paths.data_dir.clone();
        Task::perform(
            async move {
                catalog
                    .apple_stations_native(&data_dir)
                    .await
                    .map_err(|error| error.to_string())
            },
            Message::NativeStationsLoaded,
        )
    }

    pub(crate) fn native_stations_loaded(
        &mut self,
        result: Result<Vec<am_cloudsync::daap::PlaylistRef>, String>,
    ) {
        self.station_native_loading = false;
        let playlists = match result {
            Ok(playlists) => playlists,
            Err(error) => {
                tracing::warn!(%error, "reading the DAAP stations failed");
                return;
            }
        };
        let remote_ids: HashSet<String> = playlists
            .iter()
            .map(|playlist| playlist.id.clone())
            .collect();
        let mut updated: Vec<_> = self
            .stations
            .iter()
            .filter(|station| {
                station.origin != StationOrigin::Daap
                    || station
                        .daap_playlist_id()
                        .is_some_and(|id| remote_ids.contains(id))
            })
            .cloned()
            .collect();
        for playlist in playlists {
            if updated
                .iter()
                .any(|station| station.daap_playlist_id() == Some(playlist.id.as_str()))
            {
                continue;
            }
            updated.push(StationDefinition::from_daap(playlist, None));
        }
        self.stations = updated;
    }

    pub(crate) fn delete_station(&mut self, id: String) -> Task<Message> {
        let Some(definition) = self
            .stations
            .iter()
            .find(|station| station.id == id)
            .cloned()
        else {
            self.error = Some(tr("Station not found.").to_string());
            return Task::none();
        };
        if definition.origin == StationOrigin::Daap {
            let Some(playlist) = definition.daap_playlist_id().map(str::to_string) else {
                self.error = Some(tr("The station has no identifier.").to_string());
                return Task::none();
            };
            if !self.station_delete_pending.insert(id.clone()) {
                return Task::none();
            }
            self.status = Some(fill("Deleting “{0}”…", &[&definition.name]));
            let catalog = self.services.catalog.clone_refs();
            let data_dir = self.services.paths.data_dir.clone();
            let result_id = id.clone();
            return Task::perform(
                async move {
                    catalog
                        .delete_apple_station_native(&data_dir, &playlist)
                        .await
                        .map_err(|error| error.to_string())
                },
                move |result| Message::StationDeleted {
                    id: result_id,
                    result,
                },
            );
        }

        let updated: Vec<_> = self
            .stations
            .iter()
            .filter(|station| station.id != id)
            .cloned()
            .collect();
        if let Err(error) = stations::save(&self.services.paths.data_dir, &updated) {
            self.error = Some(fill("Station not deleted: {0}", &[&error]));
            return Task::none();
        }
        self.stations = updated;
        self.status = Some(tr("Station deleted").to_string());
        Task::none()
    }

    pub(crate) fn station_deleted(&mut self, id: String, result: Result<(), String>) {
        self.station_delete_pending.remove(&id);
        match result {
            Ok(()) => {
                let updated: Vec<_> = self
                    .stations
                    .iter()
                    .filter(|station| station.id != id)
                    .cloned()
                    .collect();
                if let Err(error) = stations::save(&self.services.paths.data_dir, &updated) {
                    self.error = Some(fill(
                        "Station deleted on the server, but not on this PC: {0}",
                        &[&error],
                    ));
                    return;
                }
                self.stations = updated;
                self.error = None;
                self.status = Some(tr("Station deleted on the server").to_string());
            }
            Err(error) => self.error = Some(fill("Station not deleted: {0}", &[&error])),
        }
    }

    fn play_daap_station(&mut self, definition: StationDefinition) -> Task<Message> {
        let Some(cloud_id) = definition.daap_cloud_id else {
            self.error = Some(tr("The station has no cloud identifier.").to_string());
            return Task::none();
        };
        self.station_generation += 1;
        let generation = self.station_generation;
        self.station = Some(StationPlayback {
            id: cloud_id.to_string(),
            hash: None,
            // An empty string means the first load from DAAP.
            next: Some(String::new()),
            generation,
            loading: false,
            ready: false,
            play_when_loaded: false,
            source: ContinuationSource::Daap,
            last_page_ids: None,
            similar: Vec::new(),
            seed: None,
        });
        self.request_station_page(false)
    }

    fn play_local_station(&mut self, definition: StationDefinition) -> Task<Message> {
        self.station_generation += 1;
        let generation = self.station_generation;
        self.station = Some(StationPlayback {
            id: definition.id,
            hash: None,
            next: Some(stations::initial_local_cursor()),
            generation,
            loading: false,
            ready: false,
            play_when_loaded: false,
            source: ContinuationSource::Local,
            last_page_ids: None,
            similar: Vec::new(),
            seed: None,
        });
        self.request_station_page(false)
    }

    /// Builds the playlist-page URL when Apple omits the optional `next` link
    /// from a generated station response.
    fn playlist_offset_url(&self, id: &str, offset: usize) -> String {
        if id.starts_with("p.") {
            format!("/v1/me/library/playlists/{id}/tracks?offset={offset}")
        } else {
            let storefront = self.services.storefront.lock().0.clone();
            format!(
                "/v1/catalog/{storefront}/playlists/{id}/tracks?offset={offset}&limit[tracks]=100"
            )
        }
    }

    /// Title of the open album or playlist, where a queue starts from.
    pub(crate) fn page_title(&self) -> Option<String> {
        let open = matches!(
            &self.screen,
            crate::Screen::Album(_) | crate::Screen::Playlist(_)
        );
        (open && !self.detail_title.is_empty()).then(|| self.detail_title.clone())
    }

    /// The open Home playlist can be Apple's generated station represented as
    /// a playlist resource. Ordinary playlists keep their old end-of-queue
    /// behaviour.
    pub(crate) fn playlist_continuation(&self) -> Option<PlaylistContinuation> {
        let id = match &self.screen {
            crate::Screen::Playlist(id) if self.detail_owner.as_deref() == Some(id.as_str()) => {
                id.clone()
            }
            _ => return None,
        };
        let generated_station = crate::is_generated_station_title(&self.detail_title);
        if !self.detail_from_home && !generated_station {
            return None;
        }
        let next = match self.detail_next.clone() {
            Some(next) => next,
            None if generated_station => self.playlist_offset_url(&id, self.detail_tracks.len()),
            None => return None,
        };
        Some(PlaylistContinuation {
            personal: id.starts_with("p."),
            id,
            next,
            last_page_ids: self
                .detail_tracks
                .iter()
                .map(|track| track.id.0.clone())
                .collect(),
        })
    }

    /// Returns the active station when `tracks` is exactly the queue that the
    /// station is currently playing. A row click in Queue sends that complete
    /// queue back through `PlayTracks`; it is not a request to start an ordinary
    /// playlist and must not discard the station continuation.
    pub(crate) fn station_queue_replay(&self, tracks: &[Track]) -> Option<StationPlayback> {
        let station = self.station.clone()?;
        if !station.ready
            || tracks.is_empty()
            || tracks.len() != self.queue.len()
            || !tracks
                .iter()
                .zip(&self.queue)
                .all(|(left, right)| left.id == right.id)
        {
            return None;
        }
        Some(station)
    }

    /// Finds a station-owned track in the current queue. This is used by “Play Now”
    /// without losing the open-ended station source.
    pub(crate) fn station_queue_track(&self, track: &Track) -> Option<usize> {
        self.station.as_ref().filter(|station| station.ready)?;
        self.queue.iter().position(|queued| queued.id == track.id)
    }

    /// Attaches a playlist continuation after `play_tracks` has replaced the
    /// queue. `play_tracks` deliberately clears the old station first.
    pub(crate) fn finish_playlist_playback(
        &mut self,
        task: Task<Message>,
        continuation: Option<PlaylistContinuation>,
    ) -> Task<Message> {
        let Some(continuation) = continuation else {
            return task;
        };
        if self.queue.is_empty() {
            self.station = None;
            return task;
        }
        self.station_generation += 1;
        let generation = self.station_generation;
        tracing::info!(playlist_id = %continuation.id, "playlist continuation active");
        self.station = Some(StationPlayback {
            id: continuation.id,
            hash: None,
            next: Some(continuation.next),
            generation,
            loading: false,
            ready: true,
            play_when_loaded: false,
            source: ContinuationSource::Playlist {
                personal: continuation.personal,
            },
            last_page_ids: Some(continuation.last_page_ids),
            similar: Vec::new(),
            seed: None,
        });
        task
    }

    /// Plays the song at `start` and goes on with songs like it. Without an
    /// account nobody can tell which ones: the other results follow then.
    pub(crate) fn play_found(&mut self, mut tracks: Vec<Track>, start: usize) -> Task<Message> {
        // Also without autoplay: the other results are mostly the same song.
        if start >= tracks.len() || self.services.apple.read().is_none() {
            return self.play_tracks(tracks, start);
        }
        let track = tracks.swap_remove(start);
        let id = track.id.0.clone();
        let play = self.play_tracks(vec![track], 0);
        // Asked for at once, so the queue shows them and no silence follows.
        let similar = self.ask_similar(id, false);
        Task::batch([play, similar])
    }

    fn knows_similar(&self) -> bool {
        self.autoplay() && self.services.apple.read().is_some()
    }

    fn ask_similar(&mut self, seed: String, play_when_loaded: bool) -> Task<Message> {
        self.station_generation += 1;
        self.station = Some(StationPlayback {
            id: format!("similar:{seed}"),
            hash: None,
            next: Some(seed.clone()),
            generation: self.station_generation,
            loading: false,
            ready: true,
            play_when_loaded: false,
            source: ContinuationSource::Similar,
            last_page_ids: None,
            similar: Vec::new(),
            seed: Some(seed),
        });
        self.request_station_page(play_when_loaded)
    }

    /// Similar songs were asked for and are not here yet.
    pub(crate) fn awaits_similar(&self) -> bool {
        self.station
            .as_ref()
            .is_some_and(|station| station.loading && station.source == ContinuationSource::Similar)
    }

    /// Queues `tracks` as Apple's answer would, for the previews.
    #[cfg(test)]
    pub(crate) fn mark_similar(&mut self, tracks: Vec<Track>) {
        let _ = self.ask_similar("preview-0".into(), false);
        let page = StationPage {
            tracks,
            next: Some("ra.cp-0".into()),
        };
        let station = self.station.clone().expect("asked");
        let _ = self.similar_loaded(station, Ok(page));
    }

    /// Whether the queue ends with the current song and nothing continues it.
    fn queue_can_go_on(&self) -> bool {
        self.repeat == crate::Repeat::Off
            && !self.on_radio()
            && self.knows_similar()
            && self.upcoming().is_empty()
            && self
                .station
                .as_ref()
                .is_none_or(|station| !station.loading && station.next.is_none())
    }

    /// The last song of the queue starts: the ones after it are looked for.
    pub(crate) fn expect_similar(&mut self, track: &Track) -> Task<Message> {
        if !self.queue_can_go_on() {
            return Task::none();
        }
        self.ask_similar(track.id.0.clone(), false)
    }

    /// Nothing follows in the queue: similar songs, or the end.
    pub(crate) fn queue_ended(&mut self) -> Task<Message> {
        match self.now.clone().filter(|_| self.queue_can_go_on()) {
            Some(track) => self.ask_similar(track.id.0, true),
            None => self.refill_station(),
        }
    }

    /// The songs already queued around the current one are not proposed again.
    fn unheard(&self, tracks: Vec<Track>) -> Vec<Track> {
        let fresh: Vec<Track> = tracks
            .iter()
            .filter(|track| {
                !self.queue.iter().any(|queued| {
                    queued.id == track.id || am_catalog::same_song(&queued.title, &track.title)
                })
            })
            .cloned()
            .collect();
        if fresh.is_empty() {
            tracks
        } else {
            fresh
        }
    }

    /// The songs like the one that was searched: they join the queue, and the
    /// station they come from has the next ones.
    fn similar_loaded(
        &mut self,
        mut station: StationPlayback,
        result: Result<StationPage, String>,
    ) -> Task<Message> {
        // The song may have ended while they were on their way.
        let waiting = std::mem::take(&mut station.play_when_loaded);
        station.loading = false;
        let found = result.and_then(|page| match page.next {
            Some(id) if !page.tracks.is_empty() => Ok((id, page.tracks)),
            _ => Err(tr("No similar songs found.").to_string()),
        });
        match found {
            Ok((id, tracks)) => {
                tracing::info!(station_id = %id, count = tracks.len(), "similar songs queued");
                station.next = Some(format!("/v1/me/stations/next-tracks/{id}"));
                station.id = id;
                station.source = ContinuationSource::Station;
                let tracks = self.unheard(tracks);
                // Added while none is marked yet, so they go last.
                self.enqueue(tracks.clone());
                station.similar = tracks.into_iter().map(|track| track.id.0).collect();
                self.station = Some(station);
                if waiting {
                    self.queue_index += 1;
                    if let Some(next) = self.queue.get(self.queue_index).cloned() {
                        return self.play(next);
                    }
                }
            }
            Err(error) if waiting => {
                // The music simply ends, as it does without them.
                tracing::warn!(%error, "no similar songs");
                self.station = None;
                self.transport = am_audio::Transport::Ended;
                self.status = Some(tr("No Similar Songs Found").to_string());
            }
            // The song still plays: its end asks once more.
            Err(error) => {
                tracing::warn!(%error, "similar songs unavailable");
                self.station = Some(station);
            }
        }
        Task::none()
    }

    /// Whether the end of this queue should trigger a continuation request
    /// instead of wrapping a Repeat::All queue back to its first track.
    pub(crate) fn should_refill_station(&self) -> bool {
        self.queue_index + 1 >= self.queue.len()
            && self
                .station
                .as_ref()
                .is_some_and(|station| station.ready && (station.loading || station.next.is_some()))
    }

    /// Requests the next page only when the queue has no following track. A
    /// second request while one is running just remembers to play its tracks.
    pub(crate) fn refill_station(&mut self) -> Task<Message> {
        self.request_station_page(true)
    }

    fn request_station_page(&mut self, play_when_loaded: bool) -> Task<Message> {
        let Some(station) = self.station.as_mut() else {
            return Task::none();
        };
        if station.loading {
            if play_when_loaded && station.ready {
                station.play_when_loaded = true;
            }
            return Task::none();
        }
        let Some(next) = station.next.clone() else {
            if play_when_loaded {
                station.play_when_loaded = false;
                self.transport = am_audio::Transport::Ended;
            }
            return Task::none();
        };
        station.loading = true;
        station.play_when_loaded |= play_when_loaded;
        let generation = station.generation;
        let id = station.id.clone();
        let source = station.source.clone();
        let local_definition = match &source {
            ContinuationSource::Local => self
                .stations
                .iter()
                .find(|definition| definition.id == id)
                .cloned(),
            _ => None,
        };
        if matches!(&source, ContinuationSource::Local) && local_definition.is_none() {
            station.loading = false;
            station.play_when_loaded = false;
            self.station = None;
            self.transport = am_audio::Transport::Ended;
            self.error = Some(tr("The station saved on this PC was not found.").to_string());
            return Task::none();
        }
        let playing = self.now.as_ref();
        let wanted = match &source {
            ContinuationSource::Similar => Some(&next),
            _ => station.seed.as_ref(),
        };
        // Long after it was played the seed is no longer in the queue: the
        // current song has the same feel.
        let seed = wanted.and_then(|id| {
            let mut known = self.queue.iter().chain(playing);
            known.find(|track| track.id.0 == *id).or(playing).cloned()
        });
        let catalog = self.services.catalog.clone_refs();
        let data_dir = self.services.paths.data_dir.clone();
        let request_id = id.clone();
        let result_id = id;
        if play_when_loaded {
            self.status = Some(tr("Loading more songs…").to_string());
        }
        let request = async move {
            match source {
                ContinuationSource::Station => match seed {
                    Some(seed) => catalog.similar_songs(&seed).await,
                    None => catalog.apple_station_page(&request_id, Some(&next)).await,
                }
                .map_err(|e| e.to_string()),
                ContinuationSource::Daap => {
                    let cloud_id = request_id.parse::<u32>().map_err(|_| {
                        tr("The station’s cloud identifier is not a number").to_string()
                    })?;
                    let offset = if next.is_empty() {
                        None
                    } else {
                        Some(next.parse::<u32>().map_err(|_| {
                            tr("The station’s position is not a number").to_string()
                        })?)
                    };
                    catalog
                        .apple_daap_station_page(&data_dir, cloud_id, offset)
                        .await
                        .map_err(|e| e.to_string())
                }
                ContinuationSource::Local => {
                    let definition = local_definition
                        .ok_or_else(|| tr("The station is not saved on this PC.").to_string())?;
                    stations::local_station_page(&catalog, &definition, Some(&next)).await
                }
                ContinuationSource::Similar => {
                    let seed = seed.ok_or_else(|| tr("No similar songs found.").to_string())?;
                    catalog
                        .similar_songs(&seed)
                        .await
                        .map_err(|e| e.to_string())
                }
                ContinuationSource::Playlist { personal } => catalog
                    // A single page keeps an open-ended station from downloading
                    // hundreds of tracks ahead of the listener.
                    .apple_playlist_track_block(&next, None, personal)
                    .await
                    .map(|(tracks, next)| StationPage { tracks, next })
                    .map_err(|e| e.to_string()),
            }
        };
        Task::perform(request, move |result| Message::StationLoaded {
            id: result_id,
            generation,
            result,
        })
    }

    pub(crate) fn station_loaded(
        &mut self,
        id: String,
        generation: u64,
        result: Result<StationPage, String>,
    ) -> Task<Message> {
        if self.station_generation != generation
            || self
                .station
                .as_ref()
                .is_none_or(|station| station.id != id || station.generation != generation)
        {
            return Task::none();
        }
        let Some(mut station) = self.station.clone() else {
            return Task::none();
        };
        if station.source == ContinuationSource::Similar {
            return self.similar_loaded(station, result);
        }
        let initial = !station.ready;
        let refill = station.ready && station.play_when_loaded;
        match result {
            Ok(page) => {
                station.loading = false;
                station.ready = true;
                let StationPage { tracks, next } = page;
                let received = tracks.len();
                let page_ids: Vec<String> = tracks.iter().map(|track| track.id.0.clone()).collect();
                let playlist_source =
                    matches!(&station.source, ContinuationSource::Playlist { .. });
                // A repeated playlist URL is harmless only when it returned new
                // tracks. Apple, local and DAAP stations are open-ended sources
                // and must not be mistaken for a finite playlist page. DAAP
                // rotates its cached IDs when the server returns the same list.
                let repeated_page = playlist_source
                    && !tracks.is_empty()
                    && station
                        .last_page_ids
                        .as_ref()
                        .is_some_and(|previous| previous == &page_ids);
                if playlist_source && !tracks.is_empty() {
                    station.last_page_ids = Some(page_ids);
                }
                match station.source.clone() {
                    ContinuationSource::Station => {
                        // MusicKit's next-tracks action is a stateful POST. The
                        // response link can be identical on every batch.
                        station.next = (!tracks.is_empty())
                            .then(|| format!("/v1/me/stations/next-tracks/{id}"));
                    }
                    ContinuationSource::Daap => {
                        // The catalog rotates a finite DAAP container when the
                        // server returns the same IDs. Keep the continuation:
                        // a repeated page is not the end of this station.
                        station.next = next.clone();
                    }
                    ContinuationSource::Local => {
                        // The local provider returns a cursor for the next
                        // batch. Never turn the end of a local page into the
                        // end of the station.
                        station.next = (!tracks.is_empty())
                            .then(|| next.clone().unwrap_or_else(stations::initial_local_cursor));
                    }
                    // Left to `similar_loaded`.
                    ContinuationSource::Similar => {}
                    ContinuationSource::Playlist { .. } => {
                        station.next = if repeated_page { None } else { next.clone() };
                    }
                }
                tracing::info!(
                    station_id = %id,
                    initial,
                    refill,
                    count = received,
                    repeated_page,
                    has_next = station.next.is_some(),
                    "page of the source loaded"
                );
                if tracks.is_empty() || repeated_page {
                    if initial || refill {
                        self.station = None;
                        self.transport = am_audio::Transport::Ended;
                        self.error = Some(
                            if refill {
                                tr("There are no more songs.")
                            } else {
                                tr("There are no songs to play.")
                            }
                            .to_string(),
                        );
                    }
                    return Task::none();
                }
                if initial {
                    // play_tracks is also used by ordinary playlists, so restore
                    // the continuation immediately after it replaces the queue.
                    let task = self.play_tracks(tracks, 0);
                    self.station = Some(station);
                    return task;
                }
                if refill {
                    let start = self.queue.len();
                    let tracks = match station.seed {
                        Some(_) => self.unheard(tracks),
                        None => tracks,
                    };
                    if !station.similar.is_empty() {
                        // Only the ones still in the queue matter.
                        let queue = &self.queue;
                        station
                            .similar
                            .retain(|id| queue.iter().any(|t| t.id.0 == *id));
                        station
                            .similar
                            .extend(tracks.iter().map(|track| track.id.0.clone()));
                    }
                    self.enqueue(tracks);
                    station.play_when_loaded = false;
                    self.station = Some(station);
                    self.queue_index = start;
                    let next_track = self.queue[start].clone();
                    return self.play(next_track);
                }
                // There is no background prefetch: a late, unsolicited page
                // must not modify the active queue.
                self.station = Some(station);
                Task::none()
            }
            Err(error) => {
                if initial {
                    self.station = None;
                } else {
                    station.loading = false;
                    station.play_when_loaded = false;
                    self.station = Some(station);
                    if refill {
                        self.transport = am_audio::Transport::Ended;
                    }
                }
                self.error = Some(error);
                Task::none()
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn card(id: &str, title: &str) -> HomeItem {
        HomeItem {
            kind: ItemKind::Album,
            id: id.into(),
            title: title.into(),
            subtitle: "Artist".into(),
            artwork: None,
            motion: None,
        }
    }

    fn song(id: &str, album: &str) -> Track {
        serde_json::from_value(serde_json::json!({
            "id": id, "title": "Song", "artist": "Artist", "album": album,
            "album_id": null, "artist_id": null, "artwork": null, "duration_ms": 1,
            "disc_number": null, "track_number": null, "qualities": [],
            "has_lyrics": false, "is_favourite": false
        }))
        .expect("track")
    }

    fn recent(items: Vec<HomeItem>) -> Vec<HomeSection> {
        vec![
            HomeSection::default(),
            HomeSection {
                recent: true,
                items,
                ..Default::default()
            },
        ]
    }

    fn ids(home: &Home) -> Vec<&str> {
        home.sections[1]
            .items
            .iter()
            .map(|i| i.id.as_str())
            .collect()
    }

    #[test]
    fn a_play_comes_first_among_the_recent_ones_at_once() {
        let mut home = Home {
            sections: recent(vec![card("1", "One"), card("l.2", "Due")]),
            ..Default::default()
        };
        home.just_played("3", &song("30", "Three"));
        assert_eq!(ids(&home), ["3", "1", "l.2"]);
        // Known under its library id: moved, not repeated.
        home.just_played("2", &song("20", "Due"));
        assert_eq!(ids(&home), ["l.2", "3", "1"]);
        // An answer of Apple that does not have them yet keeps them.
        home.sections = recent(vec![card("1", "One")]);
        home.show_played();
        assert_eq!(ids(&home), ["2", "3", "1"]);
        // A file of this computer is not something Apple lists.
        home.just_played("local:x", &song("local:x", "Four"));
        assert_eq!(ids(&home), ["2", "3", "1"]);
        assert!(home.sections[0].items.is_empty());
    }
}
