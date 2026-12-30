//! User-created stations and their device-local persistence.
//!
//! A station definition is deliberately kept in `am-ui` rather than in the
//! database: it is a small piece of interface state, and the database belongs
//! to another scope. The seed track is serialized as well as its id so a
//! station can still be described after a restart, even when the library has
//! changed in the meantime.

use crate::lang::{fill, tr};
use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use am_applemusic::home::StationPage;
use am_catalog::Catalog;
use am_core::Track;
use serde::{Deserialize, Serialize};

/// Where the seed comes from. Apple seeds keep using MusicKit's station API;
/// local seeds are filled by the provider below.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum StationOrigin {
    Apple,
    Local,
    /// Genius playlist kept on the server with the native DAAP protocol.
    Daap,
}

/// The persistent definition shown in Home and in the Stations page.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub(crate) struct StationDefinition {
    pub id: String,
    pub name: String,
    pub seed: Track,
    pub origin: StationOrigin,
    /// Fixed ID `ra.<seed>` of the Apple station; missing in the oldest local
    /// definitions.
    #[serde(default)]
    pub apple_id: Option<String>,
    /// `stationHash` used by the radio playback events.
    #[serde(default)]
    pub apple_hash: Option<String>,
    /// `ulid` of the DAAP playlist (`p.*`), only for `Daap`.
    #[serde(default)]
    pub daap_playlist_id: Option<String>,
    /// Cloud ID (`miid`) of the DAAP playlist.
    #[serde(default)]
    pub daap_cloud_id: Option<u32>,
    /// First cloud `miid` seed, kept for diagnostics.
    #[serde(default)]
    pub daap_seed_cloud_id: Option<u32>,
}

impl StationDefinition {
    pub(crate) fn from_track(track: Track) -> Self {
        let origin = if am_catalog::is_local(track.id.as_str()) {
            StationOrigin::Local
        } else {
            StationOrigin::Apple
        };
        let name = if track.title.trim().is_empty() {
            tr("Station").to_string()
        } else {
            fill("{0} Station", &[&track.title])
        };
        Self {
            id: new_id(),
            name,
            seed: track,
            origin,
            apple_id: None,
            apple_hash: None,
            daap_playlist_id: None,
            daap_cloud_id: None,
            daap_seed_cloud_id: None,
        }
    }

    /// Builds a station from Apple's deterministic catalog resource. The local
    /// definition id is only for the sidebar; playback must use Apple's id.
    pub(crate) fn from_apple(track: Track, station: am_applemusic::home::StationDetails) -> Self {
        let mut definition = Self::from_track(track);
        definition.origin = StationOrigin::Apple;
        definition.apple_id = Some(station.id);
        definition.apple_hash = station.hash;
        definition.name = station.name;
        if let Some(artwork) = station.artwork {
            definition.seed.artwork = Some(artwork);
        }
        definition
    }

    /// Builds the definition from a Genius playlist read from the DAAP server. The seed
    /// can be missing when another device created the station: playback uses the
    /// playlist, not the local seed song.
    pub(crate) fn from_daap(
        playlist: am_cloudsync::daap::PlaylistRef,
        seed: Option<Track>,
    ) -> Self {
        let seed = seed.unwrap_or_else(|| Track {
            id: am_core::Id::new(format!("daap:{}", playlist.cloud_id)),
            title: playlist.name.clone(),
            artist: tr("Cloud Station").to_string(),
            album: String::new(),
            album_id: None,
            artist_id: None,
            artwork: None,
            duration_ms: None,
            disc_number: None,
            track_number: None,
            qualities: Vec::new(),
            has_lyrics: false,
            is_favourite: false,
            info: Default::default(),
        });
        Self {
            id: playlist.id.clone(),
            name: playlist.name,
            seed,
            origin: StationOrigin::Daap,
            apple_id: None,
            apple_hash: None,
            daap_playlist_id: Some(playlist.id),
            daap_cloud_id: Some(playlist.cloud_id),
            daap_seed_cloud_id: playlist.genius_seed_cloud_ids.first().copied(),
        }
    }

    /// The id returned by station creation. Older saved definitions did not
    /// store it, so retain their previous `ra.<seed>` fallback for compatibility.
    pub(crate) fn apple_station_id(&self) -> Option<String> {
        (self.origin == StationOrigin::Apple).then(|| {
            self.apple_id
                .clone()
                .filter(|id| !id.is_empty())
                .unwrap_or_else(|| {
                    if self.seed.id.0.starts_with("ra.") {
                        self.seed.id.0.clone()
                    } else {
                        format!("ra.{}", self.seed.id.0)
                    }
                })
        })
    }

    pub(crate) fn daap_playlist_id(&self) -> Option<&str> {
        (self.origin == StationOrigin::Daap)
            .then_some(self.daap_playlist_id.as_deref())
            .flatten()
    }
}

fn new_id() -> String {
    let nonce = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    format!("station-{nonce:x}-{:x}", rand::random::<u64>())
}

pub(crate) fn stations_path(data_dir: &Path) -> PathBuf {
    data_dir.join("stations.json")
}

#[derive(Deserialize)]
#[serde(untagged)]
enum StationFile {
    List(Vec<StationDefinition>),
    Wrapped { stations: Vec<StationDefinition> },
}

/// Loads definitions without making a missing file an application error.
pub(crate) fn load(data_dir: &Path) -> Result<Vec<StationDefinition>, String> {
    let path = stations_path(data_dir);
    let text = match std::fs::read_to_string(&path) {
        Ok(text) => text,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(error) => return Err(format!("{}: {error}", path.display())),
    };
    let file: StationFile =
        serde_json::from_str(&text).map_err(|error| format!("{}: {error}", path.display()))?;
    Ok(match file {
        StationFile::List(stations) => stations,
        StationFile::Wrapped { stations } => stations,
    })
}

/// Writes the definitions atomically, using the same convention as the UI
/// session file. The previous file is left untouched if serialization or the
/// temporary write fails.
pub(crate) fn save(data_dir: &Path, definitions: &[StationDefinition]) -> Result<(), String> {
    let path = stations_path(data_dir);
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|error| error.to_string())?;
    }
    let body = serde_json::to_vec_pretty(definitions).map_err(|error| error.to_string())?;
    let temporary = path.with_extension("json.tmp");
    std::fs::write(&temporary, body).map_err(|error| error.to_string())?;
    std::fs::rename(&temporary, &path).map_err(|error| error.to_string())
}

pub(crate) const LOCAL_CURSOR_PREFIX: &str = "local:";
const LOCAL_PAGE_SIZE: usize = 8;

pub(crate) fn initial_local_cursor() -> String {
    format!("{LOCAL_CURSOR_PREFIX}0")
}

fn cursor_offset(cursor: Option<&str>) -> usize {
    cursor
        .and_then(|cursor| cursor.strip_prefix(LOCAL_CURSOR_PREFIX))
        .and_then(|offset| offset.parse::<usize>().ok())
        .unwrap_or(0)
}

/// Builds one local page and an opaque cursor for the following page.
///
/// The seed is always part of the pool. The pool then contains the local
/// catalog, de-duplicated by track id. A cursor wraps around the pool instead
/// of becoming `None` at the end of the first page: a station is open-ended,
/// even when the local library contains only one song.
pub(crate) fn local_page_from_tracks(
    seed: &Track,
    catalog_tracks: &[Track],
    cursor: Option<&str>,
) -> StationPage {
    let mut pool = vec![seed.clone()];
    let mut seen = HashSet::new();
    seen.insert(seed.id.clone());
    for track in catalog_tracks {
        if !seen.insert(track.id.clone()) {
            continue;
        }
        pool.push(track.clone());
    }
    // The seed makes the pool non-empty.

    // Keep the cursor absolute: when the pool is smaller than a page, advancing
    // by one row still produces a new rotation instead of repeating the same
    // cursor forever. Larger pools advance by a whole page until they wrap.
    let offset = cursor_offset(cursor);
    let start = offset % pool.len();
    let count = LOCAL_PAGE_SIZE.min(pool.len());
    let tracks = (0..count)
        .map(|step| pool[(start + step) % pool.len()].clone())
        .collect();
    let step = if count == pool.len() { 1 } else { count };
    let next = offset.saturating_add(step);
    StationPage {
        tracks,
        next: Some(format!("{LOCAL_CURSOR_PREFIX}{next}")),
    }
}

/// Local provider used by the UI continuation task. A database read failure
/// does not discard the saved seed: the seed-only page can still be played and
/// the next refill can retry the catalog read.
pub(crate) async fn local_station_page(
    catalog: &Catalog,
    definition: &StationDefinition,
    cursor: Option<&str>,
) -> Result<StationPage, String> {
    let catalog_tracks = match catalog.local_tracks().await {
        Ok(tracks) => tracks,
        Err(error) => {
            tracing::warn!(%error, "local station catalog read failed; using the seed");
            Vec::new()
        }
    };
    Ok(local_page_from_tracks(
        &definition.seed,
        &catalog_tracks,
        cursor,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn track(id: &str) -> Track {
        Track {
            id: am_core::Id::new(id),
            title: format!("Song {id}"),
            artist: "Artist".into(),
            album: "Album".into(),
            album_id: None,
            artist_id: None,
            artwork: None,
            duration_ms: Some(1_000),
            disc_number: None,
            track_number: None,
            qualities: Vec::new(),
            has_lyrics: false,
            is_favourite: false,
            info: Default::default(),
        }
    }

    fn test_dir(label: &str) -> PathBuf {
        std::env::temp_dir().join(format!(
            "am-ui-stations-{label}-{}-{:x}",
            std::process::id(),
            rand::random::<u64>()
        ))
    }

    #[test]
    fn definitions_round_trip_through_stations_json() {
        let dir = test_dir("persistence");
        let definitions = vec![
            StationDefinition {
                id: "station-apple".into(),
                name: "Apple seed".into(),
                seed: track("123"),
                origin: StationOrigin::Apple,
                apple_id: None,
                apple_hash: None,
                daap_playlist_id: None,
                daap_cloud_id: None,
                daap_seed_cloud_id: None,
            },
            StationDefinition {
                id: "station-local".into(),
                name: "Local seed".into(),
                seed: track("local:1"),
                origin: StationOrigin::Local,
                apple_id: None,
                apple_hash: None,
                daap_playlist_id: None,
                daap_cloud_id: None,
                daap_seed_cloud_id: None,
            },
        ];
        save(&dir, &definitions).expect("save stations");
        assert!(stations_path(&dir).is_file());
        assert_eq!(load(&dir).expect("load stations"), definitions);
        std::fs::remove_dir_all(dir).expect("clean up");
    }

    #[test]
    fn missing_station_file_is_an_empty_library() {
        let dir = test_dir("missing");
        assert_eq!(load(&dir).expect("missing file"), Vec::new());
    }

    #[test]
    fn apple_creation_keeps_the_server_station_id() {
        let definition = StationDefinition::from_apple(
            track("6835545002"),
            am_applemusic::home::StationDetails {
                id: "ra.server-id".into(),
                name: "Original station".into(),
                artwork: None,
                hash: Some("station-hash".into()),
                kind: Some("songSeeded".into()),
            },
        );
        assert_eq!(
            definition.apple_station_id().as_deref(),
            Some("ra.server-id")
        );
        assert_eq!(definition.name, "Original station");
        assert_eq!(definition.apple_hash.as_deref(), Some("station-hash"));
        assert_ne!(definition.id, "ra.6835545002");
    }

    #[test]
    fn seed_routing_uses_apple_api_only_for_apple_tracks() {
        let apple = StationDefinition::from_track(track("123"));
        assert_eq!(apple.origin, StationOrigin::Apple);
        assert_eq!(apple.apple_station_id().as_deref(), Some("ra.123"));

        let local = StationDefinition::from_track(track("local:7"));
        assert_eq!(local.origin, StationOrigin::Local);
        assert_eq!(local.apple_station_id(), None);
    }

    #[test]
    fn daap_definitions_keep_server_identifiers() {
        let playlist = am_cloudsync::daap::PlaylistRef {
            id: "p.station".into(),
            name: "Cloud Station".into(),
            cloud_id: 123,
            persistent_id: 123,
            catalog_id: None,
            kind: 3,
            genius_seed_cloud_ids: vec![456],
        };
        let definition = StationDefinition::from_daap(playlist.clone(), Some(track("i.seed")));
        assert_eq!(definition.origin, StationOrigin::Daap);
        assert_eq!(definition.daap_playlist_id(), Some("p.station"));
        assert_eq!(definition.daap_cloud_id, Some(123));
        assert_eq!(definition.daap_seed_cloud_id, Some(456));
        let placeholder = StationDefinition::from_daap(playlist, None);
        assert_eq!(placeholder.seed.id.as_str(), "daap:123");
    }

    #[test]
    fn local_provider_keeps_refilling_after_the_first_page() {
        let seed = track("local:1");
        let catalog: Vec<Track> = (2..=10).map(|id| track(&format!("local:{id}"))).collect();
        let first = local_page_from_tracks(&seed, &catalog, Some(&initial_local_cursor()));
        assert_eq!(
            first.tracks.first().map(|track| track.id.as_str()),
            Some("local:1")
        );
        let next = first.next.expect("first page has a continuation");

        let second = local_page_from_tracks(&seed, &catalog, Some(&next));
        assert!(!second.tracks.is_empty());
        assert!(second.next.is_some());
        assert_ne!(second.tracks[0].id, first.tracks[0].id);

        let third = local_page_from_tracks(&seed, &catalog, second.next.as_deref());
        assert!(!third.tracks.is_empty());
        assert!(third.next.is_some());

        // A one-song library cannot offer a different song, but it must still
        // produce another refill instead of ending or reusing a stuck cursor.
        let single = local_page_from_tracks(&seed, &[], Some(&initial_local_cursor()));
        let single_next = single.next.expect("single-song station continues");
        assert_ne!(single_next, initial_local_cursor());
        let single_refill = local_page_from_tracks(&seed, &[], Some(&single_next));
        assert_eq!(single_refill.tracks.len(), 1);
        assert!(single_refill.next.is_some());
    }

    #[tokio::test]
    async fn local_provider_reads_the_catalog_and_keeps_the_seed() {
        let db = am_db::Db::open_memory().await.expect("database");
        db.upsert_local_track(&am_db::LocalTrack {
            id: 0,
            path: "/tmp/second.flac".into(),
            title: "Second".into(),
            artist: "Artist".into(),
            album: "Album".into(),
            album_artist: None,
            track_number: None,
            disc_number: None,
            year: None,
            genre: None,
            duration_ms: Some(1_000),
            codec: am_core::Codec::Flac,
            sample_kind: am_core::SampleKind::S16,
            sample_rate: 48_000,
            channels: 2,
            bitrate: None,
            size_bytes: 100,
        })
        .await
        .expect("local row");
        let catalog = Catalog::new(db, None);
        let catalog_tracks = catalog.local_tracks().await.expect("catalog tracks");
        assert_eq!(catalog_tracks.len(), 1);
        let definition = StationDefinition {
            id: "station-local".into(),
            name: "Local".into(),
            seed: track("local:99"),
            origin: StationOrigin::Local,
            apple_id: None,
            apple_hash: None,
            daap_playlist_id: None,
            daap_cloud_id: None,
            daap_seed_cloud_id: None,
        };
        let page = local_station_page(&catalog, &definition, Some(&initial_local_cursor()))
            .await
            .expect("local page");
        assert_eq!(page.tracks.len(), 2);
        assert_eq!(page.tracks[0].id.as_str(), "local:99");
        assert!(page
            .tracks
            .iter()
            .any(|track| track.id.as_str() == "local:1"));
        assert!(page.next.is_some());
    }
}
