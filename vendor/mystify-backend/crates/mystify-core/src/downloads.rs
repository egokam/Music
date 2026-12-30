//! Offline playlists: pinned decrypted audio plus a saved playlist snapshot.
//!
//! The audio files live in [`AudioCache`]'s pinned directory, which is never
//! pruned by the streaming cache limit or cleared with the cache. The snapshot
//! is a small JSON file in the app data directory, used to show the playlist
//! and its tracks when the network is unavailable.

use crate::cache::AudioCache;
use crate::catalog::{
    ImageSet, LibraryItem, LibraryKind, LibraryV3, PlaylistPage, Track, COLLECTION_TRACKS_URI,
    LIKED_SONGS_PLAYLIST_ID, LIKED_SONGS_URI,
};
use crate::error::SpotifyError;
use crate::user_data;
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

pub fn canonical_uri_str(uri: &str) -> &str {
    if uri == LIKED_SONGS_URI || uri == LIKED_SONGS_PLAYLIST_ID {
        COLLECTION_TRACKS_URI
    } else {
        uri
    }
}

pub fn canonical_uri(uri: &str) -> String {
    canonical_uri_str(uri).to_string()
}

fn is_downloadable_track(t: &Track) -> bool {
    t.playable
        && !t.uri.is_empty()
        && t.uri.starts_with("spotify:")
        && !crate::local_files::is_local_uri(&t.uri)
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct OfflinePlaylist {
    pub uri: String,
    pub title: String,
    pub description: String,
    pub owner: String,
    pub owner_id: String,
    pub format: String,
    pub art: ImageSet,
    pub color: Option<u32>,
    pub tracks: Vec<Track>,
    pub uids: Vec<String>,
    pub total_tracks: u64,
    pub total_ms: u64,
    pub followers: u64,
    pub collaborative: bool,
    pub collaborators: Vec<String>,
}

impl From<&PlaylistPage> for OfflinePlaylist {
    fn from(p: &PlaylistPage) -> Self {
        Self {
            uri: canonical_uri(&p.uri),
            title: p.title.clone(),
            description: p.description.clone(),
            owner: p.owner.clone(),
            owner_id: p.owner_id.clone(),
            format: p.format.clone(),
            art: p.art.clone(),
            color: p.color,
            tracks: p.tracks.clone(),
            uids: p.uids.clone(),
            total_tracks: p.total_tracks,
            total_ms: p.total_ms,
            followers: p.followers,
            collaborative: p.collaborative,
            collaborators: p.collaborators.clone(),
        }
    }
}

impl OfflinePlaylist {
    pub fn to_page(&self) -> PlaylistPage {
        PlaylistPage {
            uri: self.uri.clone(),
            title: self.title.clone(),
            description: self.description.clone(),
            owner: self.owner.clone(),
            owner_id: self.owner_id.clone(),
            format: self.format.clone(),
            art: self.art.clone(),
            color: self.color,
            tracks: self.tracks.clone(),
            uids: self.uids.clone(),
            total_tracks: self.total_tracks.max(self.tracks.len() as u64),
            total_ms: if self.total_ms > 0 {
                self.total_ms
            } else {
                self.tracks.iter().map(|t| t.duration_ms).sum()
            },
            followers: self.followers,
            collaborative: self.collaborative,
            collaborators: self.collaborators.clone(),
            signals: Vec::new(),
        }
    }

    /// Playable track URIs in playlist order, without duplicates or local files.
    pub fn download_uris(&self) -> Vec<String> {
        let mut seen = HashSet::new();
        let mut out = Vec::new();
        for t in &self.tracks {
            if !is_downloadable_track(t) {
                continue;
            }
            if seen.insert(t.uri.as_str()) {
                out.push(t.uri.clone());
            }
        }
        out
    }
}

/// File extension of decrypted Spotify audio for an export.
pub fn audio_extension(format: u32) -> &'static str {
    match format {
        16 | 22 => "flac",
        _ => "ogg",
    }
}

/// Validates and trims decrypted Spotify audio so exported files are standard,
/// playable `.ogg` (Vorbis) or `.flac` files in external media players:
/// - Strips Spotify's leading non-Vorbis `OggS` metadata page and any trailing
///   padding bytes after the final complete Ogg page.
/// - Preserves standard `fLaC` streams and normalizes mismatched format codes.
pub fn prepare_export_audio(format: u32, data: &[u8]) -> Result<(u32, &[u8]), SpotifyError> {
    if data.starts_with(b"fLaC") {
        let out_fmt = if matches!(format, 16 | 22) {
            format
        } else {
            16
        };
        return Ok((out_fmt, data));
    }
    if data.starts_with(b"OggS") {
        let (start, end) = mystify_audio::ogg::ogg_stream_bounds(data).map_err(|msg| {
            SpotifyError::Io(std::io::Error::new(std::io::ErrorKind::InvalidData, msg))
        })?;
        let out_fmt = if matches!(format, 16 | 22) { 2 } else { format };
        return Ok((out_fmt, &data[start..end]));
    }
    Err(SpotifyError::Io(std::io::Error::new(
        std::io::ErrorKind::InvalidData,
        "exported audio stream has an unrecognized container header",
    )))
}

/// Filesystem-safe base name for a downloaded track: `Artist - Title`.
pub fn export_file_base(track: &Track) -> String {
    let title = track.title.trim();
    let title = if title.is_empty() { "Track" } else { title };
    let artists = track.artist_names.trim();
    let raw = if artists.is_empty() {
        title.to_string()
    } else {
        format!("{artists} - {title}")
    };
    let mut clean = String::with_capacity(raw.len());
    for ch in raw.chars() {
        let ch = if ch.is_control()
            || matches!(ch, '<' | '>' | ':' | '"' | '/' | '\\' | '|' | '?' | '*')
        {
            '_'
        } else {
            ch
        };
        clean.push(ch);
    }
    let clean = clean.trim().trim_end_matches(['.', ' ']).trim();
    let clean: String = clean.chars().take(120).collect();
    let clean = clean.trim_end_matches(['.', ' ']).trim();
    let clean = if clean.is_empty() { "Track" } else { clean };
    let stem = clean
        .split('.')
        .next()
        .unwrap_or(clean)
        .to_ascii_uppercase();
    let reserved = matches!(stem.as_str(), "CON" | "PRN" | "AUX" | "NUL")
        || (stem.len() == 4
            && (stem.starts_with("COM") || stem.starts_with("LPT"))
            && stem.as_bytes()[3].is_ascii_digit());
    if reserved {
        format!("_{clean}")
    } else {
        clean.to_string()
    }
}

/// Path for an exported track in `dir`, numbering duplicates instead of overwriting.
pub fn export_file_path(dir: &Path, track: &Track, format: u32) -> PathBuf {
    let base = export_file_base(track);
    let ext = audio_extension(format);
    let mut number = 1u32;
    loop {
        let name = if number == 1 {
            format!("{base}.{ext}")
        } else {
            format!("{base} ({number}).{ext}")
        };
        let path = dir.join(name);
        if !path.exists() {
            return path;
        }
        number += 1;
    }
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct OfflineManifest {
    pub playlists: HashMap<String, OfflinePlaylist>,
    #[serde(skip)]
    track_uris: HashSet<String>,
}

impl OfflineManifest {
    fn rebuild_index(&mut self) {
        self.track_uris.clear();
        for playlist in self.playlists.values() {
            for uri in playlist.download_uris() {
                self.track_uris.insert(uri);
            }
        }
    }

    pub fn default_path() -> PathBuf {
        user_data::data_dir().join("downloads.json")
    }

    /// Empty if the file can't be read. Use `try_load` before deleting audio.
    pub fn load(path: &Path) -> Self {
        Self::try_load(path).unwrap_or_default()
    }

    /// Only a missing file counts as empty.
    pub fn try_load(path: &Path) -> Result<Self, SpotifyError> {
        match std::fs::read(path) {
            Ok(bytes) => {
                let mut manifest: Self = serde_json::from_slice(&bytes)?;
                manifest.rebuild_index();
                Ok(manifest)
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Self::default()),
            Err(e) => Err(e.into()),
        }
    }

    pub fn load_default() -> Self {
        Self::load(&Self::default_path())
    }

    pub fn save(&self, path: &Path) -> Result<(), SpotifyError> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let bytes = serde_json::to_vec_pretty(self)?;
        let tmp = path.with_extension("json.tmp");
        let mut file = std::fs::File::create(&tmp)?;
        std::io::Write::write_all(&mut file, &bytes)?;
        file.sync_all()?;
        drop(file);
        std::fs::rename(&tmp, path)?;
        Ok(())
    }

    pub fn save_default(&self) -> Result<(), SpotifyError> {
        self.save(&Self::default_path())
    }

    pub fn is_empty(&self) -> bool {
        self.playlists.is_empty()
    }

    pub fn get(&self, uri: &str) -> Option<&OfflinePlaylist> {
        let key = canonical_uri_str(uri);
        self.playlists.get(key).or_else(|| self.playlists.get(uri))
    }

    pub fn contains_track(&self, uri: &str) -> bool {
        !uri.is_empty() && self.track_uris.contains(uri)
    }

    /// Returns playable Spotify track URIs present in `page` that are not yet
    /// saved in the offline snapshot of that playlist.
    pub fn missing_download_uris(&self, page: &PlaylistPage) -> Vec<String> {
        let Some(saved) = self.get(&page.uri) else {
            return Vec::new();
        };
        let saved_uris: HashSet<&str> = saved
            .tracks
            .iter()
            .filter(|t| is_downloadable_track(t))
            .map(|t| t.uri.as_str())
            .collect();
        let mut seen = HashSet::new();
        page.tracks
            .iter()
            .filter(|t| is_downloadable_track(t))
            .filter(|t| seen.insert(t.uri.as_str()) && !saved_uris.contains(t.uri.as_str()))
            .map(|t| t.uri.clone())
            .collect()
    }

    /// Whether the online `page` differs from its saved offline snapshot
    /// (title, playlist kind, track list, or order).
    pub fn snapshot_differs(&self, page: &PlaylistPage) -> bool {
        let Some(saved) = self.get(&page.uri) else {
            return false;
        };
        if saved.title != page.title
            || saved.format != page.format
            || saved.tracks.len() != page.tracks.len()
        {
            return true;
        }
        saved
            .tracks
            .iter()
            .zip(page.tracks.iter())
            .any(|(a, b)| a.uri != b.uri)
    }

    pub fn insert(&mut self, mut playlist: OfflinePlaylist) {
        playlist.uri = canonical_uri(&playlist.uri);
        self.playlists.insert(playlist.uri.clone(), playlist);
        self.rebuild_index();
    }

    pub fn remove_playlist_and_unpin(
        &mut self,
        uri: &str,
        cache: &AudioCache,
    ) -> Option<OfflinePlaylist> {
        let key = canonical_uri(uri);
        let removed = self
            .playlists
            .remove(&key)
            .or_else(|| self.playlists.remove(uri))?;
        self.rebuild_index();
        let keep = self.referenced_pin_keys();
        for track in &removed.tracks {
            if track.uri.is_empty() {
                continue;
            }
            if !keep.contains(&AudioCache::pin_key(&track.uri)) {
                cache.remove_pin(&track.uri);
            }
        }
        Some(removed)
    }

    fn referenced_pin_keys(&self) -> HashSet<String> {
        let mut keep = HashSet::new();
        for playlist in self.playlists.values() {
            for track in &playlist.tracks {
                if !track.uri.is_empty() {
                    keep.insert(AudioCache::pin_key(&track.uri));
                }
            }
        }
        keep
    }

    /// Removes pinned audio files that no saved playlist references any more.
    pub fn cleanup_orphans(&self, cache: &AudioCache) -> usize {
        cache.remove_pins_not_in(&self.referenced_pin_keys())
    }

    /// Removes audio missing from the saved manifest. Does nothing if it can't be read.
    pub fn cleanup_unsaved(path: &Path, cache: &AudioCache) -> usize {
        Self::try_load(path).map_or(0, |saved| saved.cleanup_orphans(cache))
    }

    /// Drops saved playlists whose pinned audio is incomplete or missing.
    pub fn prune_missing(&mut self, cache: &AudioCache) -> bool {
        let before = self.playlists.len();
        self.playlists.retain(|_, playlist| {
            let uris = playlist.download_uris();
            !uris.is_empty() && uris.iter().all(|u| cache.is_pinned(u))
        });
        let changed = self.playlists.len() != before;
        if changed {
            self.rebuild_index();
        }
        changed
    }

    /// Playlist entries shown in the library when Spotify cannot be reached.
    pub fn library(&self) -> LibraryV3 {
        let mut items: Vec<LibraryItem> = self
            .playlists
            .values()
            .map(|p| {
                let liked = p.uri == COLLECTION_TRACKS_URI;
                LibraryItem {
                    uri: p.uri.clone(),
                    kind: if liked {
                        LibraryKind::LikedSongs
                    } else {
                        LibraryKind::Playlist
                    },
                    name: p.title.clone(),
                    subtitle: if liked {
                        String::new()
                    } else {
                        p.owner.clone()
                    },
                    art: p.art.clone(),
                    color: p.color,
                    pinned: true,
                    count: Some(p.tracks.len() as u64),
                    added_at: String::new(),
                    played_at: String::new(),
                    collaborative: p.collaborative,
                }
            })
            .collect();
        items.sort_by_cached_key(|i| i.name.to_lowercase());
        LibraryV3 {
            total_count: items.len() as u64,
            items,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::catalog::ArtistRef;

    fn track(id: &str, title: &str) -> Track {
        Track {
            uri: format!("spotify:track:{id}"),
            title: title.into(),
            artist_names: "Artist".into(),
            artists: vec![ArtistRef {
                uri: "spotify:artist:a".into(),
                name: "Artist".into(),
            }],
            duration_ms: 123_000,
            playable: true,
            ..Default::default()
        }
    }

    fn page(uri: &str, title: &str, tracks: Vec<Track>) -> PlaylistPage {
        PlaylistPage {
            uri: uri.into(),
            title: title.into(),
            owner: "You".into(),
            owner_id: "me".into(),
            uids: (0..tracks.len()).map(|i| format!("uid{i}")).collect(),
            total_tracks: tracks.len() as u64,
            total_ms: tracks.iter().map(|t| t.duration_ms).sum(),
            tracks,
            ..Default::default()
        }
    }

    fn temp(name: &str) -> PathBuf {
        let dir =
            std::env::temp_dir().join(format!("mystify-downloads-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        dir
    }

    #[test]
    fn roundtrip_and_library_fallback() {
        let dir = temp("roundtrip");
        let path = dir.join("downloads.json");
        let mut manifest = OfflineManifest::default();
        let p = page(
            "spotify:playlist:one",
            "Road",
            vec![track("a", "A"), track("b", "B")],
        );
        let offline = OfflinePlaylist::from(&p);
        assert_eq!(offline.download_uris().len(), 2);
        manifest.insert(offline);
        manifest.save(&path).unwrap();

        let loaded = OfflineManifest::load(&path);
        let got = loaded.get("spotify:playlist:one").expect("saved playlist");
        assert_eq!(got.title, "Road");
        let back = got.to_page();
        assert_eq!(back.tracks.len(), 2);
        assert_eq!(back.uids, vec!["uid0", "uid1"]);
        assert_eq!(back.total_tracks, 2);
        let library = loaded.library();
        assert_eq!(library.items.len(), 1);
        assert_eq!(library.items[0].name, "Road");
        assert_eq!(library.items[0].kind, LibraryKind::Playlist);
        assert!(library.items[0].pinned);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn offline_snapshot_preserves_playlist_format_and_upgrades_old_snapshots() {
        let mut p = page(
            "spotify:playlist:weekly",
            "Dein Mix der Woche",
            vec![track("a", "A")],
        );
        p.format = "discover-weekly".into();
        let mut saved = serde_json::to_value(OfflinePlaylist::from(&p)).unwrap();
        let loaded: OfflinePlaylist = serde_json::from_value(saved.clone()).unwrap();
        assert!(loaded.to_page().is_discover_weekly());

        saved.as_object_mut().unwrap().remove("format");
        let older: OfflinePlaylist = serde_json::from_value(saved).unwrap();
        assert!(older.format.is_empty());
        let mut manifest = OfflineManifest::default();
        manifest.insert(older);
        assert!(manifest.snapshot_differs(&p));
        manifest.insert(loaded);
        assert!(!manifest.snapshot_differs(&p));
    }

    #[test]
    fn liked_alias_and_corrupt_manifest() {
        let dir = temp("liked");
        let mut manifest = OfflineManifest::default();
        manifest.insert(OfflinePlaylist::from(&page(
            LIKED_SONGS_URI,
            "Liked Songs",
            vec![track("a", "A")],
        )));
        assert!(manifest.get(COLLECTION_TRACKS_URI).is_some());
        assert!(manifest.get(LIKED_SONGS_URI).is_some());
        assert_eq!(manifest.library().items[0].kind, LibraryKind::LikedSongs);
        let path = dir.join("downloads.json");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(&path, b"{not json").unwrap();
        assert!(OfflineManifest::load(&path).is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn removing_playlist_keeps_shared_pins_and_cleans_orphans() {
        let dir = temp("shared");
        let cache = AudioCache::new(dir.join("audio"), 1024);
        let data = vec![4u8; 128];
        for id in ["shared", "unique", "orphan"] {
            cache
                .put_pinned(&format!("spotify:track:{id}"), 1, &data)
                .unwrap();
        }
        let mut manifest = OfflineManifest::default();
        manifest.insert(OfflinePlaylist::from(&page(
            "spotify:playlist:one",
            "One",
            vec![track("shared", "S"), track("unique", "U")],
        )));
        manifest.insert(OfflinePlaylist::from(&page(
            "spotify:playlist:two",
            "Two",
            vec![track("shared", "S")],
        )));
        assert_eq!(manifest.cleanup_orphans(&cache), 1);
        assert!(!cache.is_pinned("spotify:track:orphan"));

        manifest
            .remove_playlist_and_unpin("spotify:playlist:one", &cache)
            .expect("removed");
        assert!(cache.is_pinned("spotify:track:shared"));
        assert!(!cache.is_pinned("spotify:track:unique"));
        manifest
            .remove_playlist_and_unpin("spotify:playlist:two", &cache)
            .expect("removed");
        assert!(!cache.is_pinned("spotify:track:shared"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn prune_missing_drops_incomplete_playlists() {
        let dir = temp("missing");
        let cache = AudioCache::new(dir.join("audio"), 1024);
        cache
            .put_pinned("spotify:track:a", 1, &vec![1u8; 128])
            .unwrap();
        let mut manifest = OfflineManifest::default();
        manifest.insert(OfflinePlaylist::from(&page(
            "spotify:playlist:good",
            "Good",
            vec![track("a", "A")],
        )));
        manifest.insert(OfflinePlaylist::from(&page(
            "spotify:playlist:bad",
            "Bad",
            vec![track("a", "A"), track("missing", "M")],
        )));
        assert!(manifest.prune_missing(&cache));
        assert!(manifest.get("spotify:playlist:good").is_some());
        assert!(manifest.get("spotify:playlist:bad").is_none());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn track_index_and_incremental_sync_detection_work() {
        let mut manifest = OfflineManifest::default();
        let initial = page(
            "spotify:playlist:sync",
            "Sync List",
            vec![track("a", "A"), track("b", "B")],
        );
        manifest.insert(OfflinePlaylist::from(&initial));
        assert!(manifest.contains_track("spotify:track:a"));
        assert!(manifest.contains_track("spotify:track:b"));
        assert!(!manifest.contains_track("spotify:track:c"));
        assert!(manifest.missing_download_uris(&initial).is_empty());
        assert!(!manifest.snapshot_differs(&initial));

        let with_new = page(
            "spotify:playlist:sync",
            "Sync List",
            vec![track("a", "A"), track("b", "B"), track("c", "C")],
        );
        assert_eq!(
            manifest.missing_download_uris(&with_new),
            vec!["spotify:track:c".to_string()]
        );
        assert!(manifest.snapshot_differs(&with_new));

        let with_removed = page("spotify:playlist:sync", "Sync List", vec![track("a", "A")]);
        assert!(manifest.missing_download_uris(&with_removed).is_empty());
        assert!(manifest.snapshot_differs(&with_removed));
    }

    #[test]
    fn export_names_are_safe_and_never_overwrite() {
        let dir = temp("export");
        std::fs::create_dir_all(&dir).unwrap();
        let mut t = track("a", "A/B:C?");
        t.artist_names = "AC/DC".into();
        assert_eq!(export_file_base(&t), "AC_DC - A_B_C_");
        assert_eq!(audio_extension(16), "flac");
        assert_eq!(audio_extension(22), "flac");
        assert_eq!(audio_extension(2), "ogg");
        let first = export_file_path(&dir, &t, 2);
        assert_eq!(first.file_name().unwrap(), "AC_DC - A_B_C_.ogg");
        std::fs::write(&first, b"x").unwrap();
        let second = export_file_path(&dir, &t, 2);
        assert_eq!(second.file_name().unwrap(), "AC_DC - A_B_C_ (2).ogg");
        assert!(!second.exists());
        t.title = "CON".into();
        t.artist_names.clear();
        assert_eq!(export_file_base(&t), "_CON");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn unreadable_manifest_keeps_the_downloaded_audio() {
        let dir = temp("unreadable");
        let path = dir.join("downloads.json");
        let cache = AudioCache::new(dir.join("audio"), 1024);
        cache.put_pinned("spotify:track:a", 1, &[1u8; 128]).unwrap();
        std::fs::write(&path, b"{not json").unwrap();
        assert!(OfflineManifest::try_load(&path).is_err());
        assert_eq!(OfflineManifest::cleanup_unsaved(&path, &cache), 0);
        assert!(cache.is_pinned("spotify:track:a"));

        std::fs::remove_file(&path).unwrap();
        assert_eq!(OfflineManifest::cleanup_unsaved(&path, &cache), 1);
        assert!(!cache.is_pinned("spotify:track:a"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    fn test_ogg_page(flags: u8, payload: &[u8]) -> Vec<u8> {
        let mut out = Vec::new();
        out.extend_from_slice(b"OggS");
        out.push(0);
        out.push(flags);
        out.extend_from_slice(&0i64.to_le_bytes());
        out.extend_from_slice(&0u32.to_le_bytes());
        out.extend_from_slice(&0u32.to_le_bytes());
        out.extend_from_slice(&0u32.to_le_bytes());
        out.push(1);
        out.push(payload.len() as u8);
        out.extend_from_slice(payload);
        out
    }

    #[test]
    fn prepare_export_audio_strips_spotify_ogg_header_and_trailing_padding() {
        let mut raw = test_ogg_page(6, b"Spotify-metadata");
        let vorbis_start = raw.len();
        raw.extend_from_slice(&test_ogg_page(2, b"\x01vorbis\0\0\0\0\x02\x44\xac"));
        raw.extend_from_slice(&test_ogg_page(4, b"audio-data"));
        let vorbis_end = raw.len();
        raw.extend_from_slice(&[0u8, 0u8]);

        let (fmt, slice) = prepare_export_audio(2, &raw).unwrap();
        assert_eq!(fmt, 2);
        assert_eq!(slice, &raw[vorbis_start..vorbis_end]);
        assert!(slice.starts_with(b"OggS"));

        let flac = b"fLaC\x00\x00\x00\x22payload";
        let (fmt, slice) = prepare_export_audio(2, flac).unwrap();
        assert_eq!(fmt, 16);
        assert_eq!(slice, flac);

        assert!(prepare_export_audio(2, b"not-audio").is_err());
    }
}
