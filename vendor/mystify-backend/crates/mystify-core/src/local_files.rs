//! Local audio files: folder scanning, `spotify:local:` URI registry and
//! conversion to playable [`Track`] values. Decoding itself lives in
//! `mystify-audio::decode_file` (Symphonia: MP3/AAC/ALAC/FLAC/Ogg/WAV).

use crate::catalog::{AlbumRef, ArtistRef, ImageSet, ImageSource, Track};
use crate::error::SpotifyError;
use crate::user_data::data_dir;
use serde::{Deserialize, Serialize};
use std::collections::hash_map::DefaultHasher;
use std::collections::{HashMap, HashSet};
use std::fs;
use std::hash::{Hash, Hasher};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};

const AUDIO_EXTS: &[&str] = &["mp3", "flac", "ogg", "oga", "wav", "m4a", "aac"];
pub const LOCAL_ART_PREFIX: &str = "mystify-local-art:";
const FOLDER_COVERS: &[&str] = &[
    "cover.jpg",
    "cover.jpeg",
    "cover.png",
    "folder.jpg",
    "folder.jpeg",
    "folder.png",
    "front.jpg",
    "front.png",
    "album.jpg",
    "album.png",
];

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct LocalFile {
    pub uri: String,
    pub path: PathBuf,
    pub title: String,
    pub artist: String,
    pub album: String,
    pub duration_ms: u64,
    #[serde(default)]
    pub track_number: u32,
    #[serde(default)]
    pub disc_number: u32,
}

impl LocalFile {
    pub fn as_track(&self) -> Track {
        let artists = if self.artist.is_empty() {
            Vec::new()
        } else {
            vec![ArtistRef {
                uri: String::new(),
                name: self.artist.clone(),
            }]
        };
        Track {
            uri: self.uri.clone(),
            title: self.title.clone(),
            artists,
            artist_names: if self.artist.is_empty() {
                "Unknown artist".into()
            } else {
                self.artist.clone()
            },
            album: if self.album.is_empty() {
                None
            } else {
                Some(AlbumRef {
                    uri: String::new(),
                    name: self.album.clone(),
                })
            },
            duration_ms: self.duration_ms,
            art: ImageSet {
                sources: vec![ImageSource {
                    url: format!("{LOCAL_ART_PREFIX}{}", self.uri),
                    width: Some(512),
                    height: Some(512),
                }],
            },
            color: None,
            playable: true,
            explicit: false,
            track_number: self.track_number,
            disc_number: self.disc_number,
            playcount: None,
            added_at: String::new(),
            added_by: None,
            narration: None,
        }
    }
}

pub fn registry_path() -> PathBuf {
    data_dir().join("local_files.json")
}

/// Canonical comparison key for a filesystem path: normalizes separators, strips
/// redundant trailing slashes and Windows verbatim `\\?\` prefixes, and folds ASCII
/// case on Windows/macOS so overlapping folders or mixed slashes cannot create duplicates.
pub fn normalized_path_key(path: &Path) -> String {
    let raw = path.to_string_lossy();
    let stripped = raw
        .strip_prefix(r"\\?\UNC\")
        .map(|rest| format!(r"\\{rest}"))
        .or_else(|| raw.strip_prefix(r"\\?\").map(str::to_string))
        .unwrap_or_else(|| raw.into_owned());
    let mut out = if cfg!(windows) {
        stripped.replace('/', "\\")
    } else {
        stripped
    };
    let sep = if cfg!(windows) { '\\' } else { '/' };
    while out.len() > 1 && out.ends_with(sep) {
        // Preserve Windows drive roots like `C:\`.
        if cfg!(windows) && out.len() == 3 && out.as_bytes()[1] == b':' {
            break;
        }
        out.pop();
    }
    if cfg!(any(windows, target_os = "macos")) {
        out.to_lowercase()
    } else {
        out
    }
}

/// True when `path` is equal to `folder` or resides inside `folder` (case- and
/// separator-insensitive on Windows/macOS).
pub fn path_within(path: &Path, folder: &Path) -> bool {
    let p = normalized_path_key(path);
    let f = normalized_path_key(folder);
    if p == f {
        return true;
    }
    let sep = if cfg!(windows) { '\\' } else { '/' };
    if f.ends_with(sep) {
        p.starts_with(&f)
    } else {
        p.strip_prefix(&f).is_some_and(|rest| rest.starts_with(sep))
    }
}

fn dedup_files(files: &mut Vec<LocalFile>) {
    let mut seen_paths = HashSet::with_capacity(files.len());
    let mut seen_uris = HashSet::with_capacity(files.len());
    files.retain(|f| {
        let key = normalized_path_key(&f.path);
        seen_paths.insert(key) && seen_uris.insert(f.uri.clone())
    });
}

pub fn load_registry_from(path: &Path) -> Vec<LocalFile> {
    let mut files: Vec<LocalFile> = fs::read(path)
        .ok()
        .and_then(|b| serde_json::from_slice(&b).ok())
        .unwrap_or_default();
    dedup_files(&mut files);
    files
}

pub fn load_registry() -> Vec<LocalFile> {
    load_registry_from(&registry_path())
}

pub fn save_registry_to(path: &Path, files: &[LocalFile]) -> Result<(), SpotifyError> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    let bytes = serde_json::to_vec_pretty(files)?;
    let tmp = path.with_extension("json.tmp");
    fs::write(&tmp, bytes)?;
    fs::rename(&tmp, path)?;
    Ok(())
}

pub fn save_registry(files: &[LocalFile]) -> Result<(), SpotifyError> {
    save_registry_to(&registry_path(), files)?;
    invalidate_uri_cache();
    Ok(())
}

fn uri_cache() -> &'static Mutex<Option<RegistryIndex>> {
    static CACHE: OnceLock<Mutex<Option<RegistryIndex>>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(None))
}

fn invalidate_uri_cache() {
    if let Ok(mut guard) = uri_cache().lock() {
        *guard = None;
    }
}

struct RegistryIndex {
    files: Vec<LocalFile>,
    by_uri: HashMap<String, usize>,
}

fn norm_meta(s: &str) -> String {
    s.trim().to_lowercase()
}

fn is_placeholder_artist(s: &str) -> bool {
    matches!(norm_meta(s).as_str(), "" | "local files" | "unknown artist")
}

impl RegistryIndex {
    fn from_files(files: Vec<LocalFile>) -> Self {
        let mut by_uri = HashMap::with_capacity(files.len().saturating_mul(2));
        for (idx, file) in files.iter().enumerate() {
            by_uri.insert(file.uri.clone(), idx);
        }
        for (idx, file) in files.iter().enumerate() {
            by_uri
                .entry(spotify_playlist_uri_for_file(file))
                .or_insert(idx);
        }
        Self { files, by_uri }
    }

    fn lookup(&self, uri: &str) -> Option<&LocalFile> {
        if let Some(&idx) = self.by_uri.get(uri) {
            return self.files.get(idx);
        }
        let parsed = parse_local_uri(uri)?;
        let target_title = norm_meta(&parsed.title);
        if target_title.is_empty() {
            return None;
        }
        let target_artist = norm_meta(&parsed.artist);
        let target_album = norm_meta(&parsed.album);
        let target_artist_placeholder = is_placeholder_artist(&parsed.artist);
        let mut best: Option<(i32, &LocalFile)> = None;
        for file in &self.files {
            if norm_meta(&file.title) != target_title {
                continue;
            }
            let file_artist = norm_meta(&file.artist);
            let mut score = 0i32;
            if !target_artist.is_empty() && !file_artist.is_empty() && file_artist == target_artist
            {
                score += 4;
            } else if target_artist_placeholder || is_placeholder_artist(&file.artist) {
                score += 1;
            } else {
                continue;
            }
            if !target_album.is_empty() && norm_meta(&file.album) == target_album {
                score += 2;
            }
            if parsed.duration_raw > 0 && file.duration_ms > 0 {
                let diff_ms = duration_diff_ms(uri, &parsed, file.duration_ms);
                if diff_ms > 5_000 {
                    continue;
                }
                if diff_ms <= 3_000 {
                    score += 3;
                }
            }
            if best.is_none_or(|(best_score, _)| score > best_score) {
                best = Some((score, file));
            }
        }
        best.map(|(_, file)| file)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ParsedLocalUri {
    pub artist: String,
    pub album: String,
    pub title: String,
    pub duration_raw: u64,
    pub duration_ms: u64,
    pub extra_hash: Option<String>,
}

pub fn decode_uri_component(s: &str) -> String {
    let replaced = s.replace('+', " ");
    let raw = replaced.as_bytes();
    let mut out = Vec::with_capacity(raw.len());
    let mut i = 0;
    while i < raw.len() {
        if raw[i] == b'%' && i + 2 < raw.len() {
            if let (Some(h), Some(l)) = (
                (raw[i + 1] as char).to_digit(16),
                (raw[i + 2] as char).to_digit(16),
            ) {
                out.push(((h << 4) | l) as u8);
                i += 3;
                continue;
            }
        }
        out.push(raw[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn enc_spotify_component(s: &str) -> String {
    let mut out = String::new();
    for b in s.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~') {
            out.push(b as char);
        } else if b == b' ' {
            out.push('+');
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

fn uri_meta_contains(uri: &str, needle: &str) -> bool {
    uri.strip_prefix("spotify:local:")
        .is_some_and(|rest| rest.split(':').take(3).any(|part| part.contains(needle)))
}

fn duration_diff_ms(uri: &str, parsed: &ParsedLocalUri, target_ms: u64) -> u64 {
    let ms_diff = target_ms.abs_diff(parsed.duration_raw);
    if parsed.extra_hash.is_some() || parsed.duration_raw > 86_400 || uri_meta_contains(uri, "%20")
    {
        return ms_diff;
    }
    let target_secs = (target_ms + 500) / 1000;
    let sec_diff = target_secs
        .abs_diff(parsed.duration_raw)
        .saturating_mul(1000);
    if !uri_meta_contains(uri, "+") && ms_diff == 0 {
        0
    } else {
        sec_diff
    }
}

pub fn parse_local_uri(uri: &str) -> Option<ParsedLocalUri> {
    let rest = uri.strip_prefix("spotify:local:")?;
    let mut parts = rest.split(':');
    let artist = decode_uri_component(parts.next()?);
    let album = decode_uri_component(parts.next()?);
    let title = decode_uri_component(parts.next()?);
    let dur_str = parts.next()?;
    let duration_raw = if dur_str.is_empty() {
        0
    } else {
        dur_str.parse::<u64>().ok()?
    };
    let extra_hash = parts.next().filter(|s| !s.is_empty()).map(str::to_string);
    let duration_ms =
        if extra_hash.is_some() || duration_raw > 86_400 || uri_meta_contains(uri, "%20") {
            duration_raw
        } else {
            duration_raw.saturating_mul(1000)
        };
    Some(ParsedLocalUri {
        artist,
        album,
        title,
        duration_raw,
        duration_ms,
        extra_hash,
    })
}

pub fn spotify_playlist_uri_for_file(file: &LocalFile) -> String {
    let secs = (file.duration_ms + 500) / 1000;
    format!(
        "spotify:local:{}:{}:{}:{}",
        enc_spotify_component(&file.artist),
        enc_spotify_component(&file.album),
        enc_spotify_component(&file.title),
        secs
    )
}

fn is_already_spotify_playlist_uri(uri: &str, duration_ms: u64) -> bool {
    let Some(rest) = uri.strip_prefix("spotify:local:") else {
        return false;
    };
    let parts: Vec<&str> = rest.split(':').collect();
    if parts.len() != 4 || rest.contains("%20") {
        return false;
    }
    let Ok(dur) = parts[3].parse::<u64>() else {
        return false;
    };
    !(duration_ms >= 1000 && dur == duration_ms)
}

pub fn spotify_playlist_uri(track: &Track) -> String {
    if !is_local_uri(&track.uri) {
        return track.uri.clone();
    }
    if let Some(file) = file_for_uri(&track.uri) {
        if track.uri != file.uri && is_already_spotify_playlist_uri(&track.uri, file.duration_ms) {
            return track.uri.clone();
        }
        return spotify_playlist_uri_for_file(&file);
    }
    if is_already_spotify_playlist_uri(&track.uri, track.duration_ms) {
        return track.uri.clone();
    }
    let artist = if track.artist_names == "Unknown artist" {
        ""
    } else {
        track.artist_names.as_str()
    };
    let album = track.album.as_ref().map_or("", |a| a.name.as_str());
    let secs = (track.duration_ms + 500) / 1000;
    format!(
        "spotify:local:{}:{}:{}:{}",
        enc_spotify_component(artist),
        enc_spotify_component(album),
        enc_spotify_component(&track.title),
        secs
    )
}

pub fn same_track_uri(existing_uri: &str, candidate: &Track) -> bool {
    if existing_uri == candidate.uri {
        return true;
    }
    if !is_local_uri(existing_uri) || !is_local_uri(&candidate.uri) {
        return false;
    }
    let canon = spotify_playlist_uri(candidate);
    if existing_uri == canon {
        return true;
    }
    if let (Some(a), Some(b)) = (path_for_uri(existing_uri), path_for_uri(&candidate.uri)) {
        if a == b {
            return true;
        }
    }
    if let (Some(a), Some(b)) = (parse_local_uri(existing_uri), parse_local_uri(&canon)) {
        if norm_meta(&a.title) == norm_meta(&b.title)
            && !a.title.trim().is_empty()
            && norm_meta(&a.artist) == norm_meta(&b.artist)
        {
            let target_ms = if candidate.duration_ms > 0 {
                candidate.duration_ms
            } else {
                b.duration_ms
            };
            if a.duration_raw == 0 || target_ms == 0 {
                return true;
            }
            return duration_diff_ms(existing_uri, &a, target_ms) <= 3_000;
        }
    }
    false
}

fn enc_component(s: &str) -> String {
    let mut out = String::new();
    for b in s.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~') {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

fn path_hash(path: &Path) -> String {
    let mut h = DefaultHasher::new();
    path.to_string_lossy().hash(&mut h);
    format!("{:08x}", h.finish() as u32)
}

fn parse_stem(stem: &str) -> (String, String) {
    if let Some((artist, title)) = stem.split_once(" - ") {
        let artist = artist.trim();
        let title = title.trim();
        if !artist.is_empty() && !title.is_empty() {
            return (artist.to_string(), title.to_string());
        }
    }
    ("Local Files".to_string(), stem.trim().to_string())
}

fn make_uri(artist: &str, album: &str, title: &str, duration_ms: u64) -> String {
    format!(
        "spotify:local:{}:{}:{}:{}",
        enc_component(artist),
        enc_component(album),
        enc_component(title),
        duration_ms
    )
}

/// Whether the name is that of a format [`scan_and_register`] takes.
pub fn is_audio_file(path: &Path) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .is_some_and(|ext| AUDIO_EXTS.iter().any(|x| ext.eq_ignore_ascii_case(x)))
}

fn collect_files(dir: &Path, out: &mut Vec<PathBuf>) {
    let Ok(read) = fs::read_dir(dir) else {
        return;
    };
    for entry in read.flatten() {
        let path = entry.path();
        let Ok(kind) = entry.file_type() else {
            continue;
        };
        if kind.is_symlink() {
            continue;
        }
        #[cfg(windows)]
        if kind.is_dir() {
            use std::os::windows::fs::MetadataExt;
            // Do not descend into directory junctions (including loops).
            if entry
                .metadata()
                .is_ok_and(|m| m.file_attributes() & 0x400 != 0)
            {
                continue;
            }
        }
        if kind.is_dir() {
            collect_files(&path, out);
        } else if is_audio_file(&path) {
            out.push(path);
        }
    }
}

/// The tags of a file, and where it has none its name and folder. `known` is the
/// uri it had before: history and queues refer to it, so new tags do not change it.
fn local_file_from_path(
    path: &Path,
    known: Option<&String>,
    existing: &HashSet<String>,
) -> LocalFile {
    let stem = path
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("Unknown")
        .to_string();
    let info = mystify_audio::probe_info(path).unwrap_or_default();
    let (artist, title) = match (info.artist.is_empty(), info.title.is_empty()) {
        (false, false) => (info.artist, info.title),
        (true, true) => parse_stem(&stem),
        (true, false) => (parse_stem(&stem).0, info.title),
        (false, true) => (info.artist, parse_stem(&stem).1),
    };
    let album = if info.album.is_empty() {
        path.parent()
            .and_then(|p| p.file_name())
            .and_then(|n| n.to_str())
            .unwrap_or("Local Files")
            .to_string()
    } else {
        info.album
    };
    let duration_ms = info.duration_ms;
    let mut uri = known
        .cloned()
        .unwrap_or_else(|| make_uri(&artist, &album, &title, duration_ms));
    if existing.contains(&uri) {
        uri = format!("{uri}:{}", path_hash(path));
    }
    LocalFile {
        uri,
        path: path.to_path_buf(),
        title,
        artist,
        album,
        duration_ms,
        track_number: info.track_number,
        disc_number: info.disc_number,
    }
}

/// Scans `folders` recursively, replaces registry entries for those folders and
/// persists the merged registry. Returns the complete updated registry. Single
/// audio files may stand among the folders.
pub fn scan_and_register(folders: &[PathBuf]) -> Result<Vec<LocalFile>, SpotifyError> {
    let existing = scan(load_registry(), folders)?;
    save_registry(&existing)?;
    Ok(existing)
}

fn scan(mut existing: Vec<LocalFile>, folders: &[PathBuf]) -> Result<Vec<LocalFile>, SpotifyError> {
    let mut paths: Vec<PathBuf> = Vec::new();
    // A single file that is gone is no reason to fail. On a disconnected drive it stays known.
    let folders: Vec<&PathBuf> = folders
        .iter()
        .filter(|p| !is_audio_file(p) || p.exists() || p.parent().is_some_and(Path::exists))
        .collect();
    for &folder in &folders {
        if is_audio_file(folder) && !folder.is_dir() {
            if folder.is_file() {
                paths.push(folder.clone())
            }
            continue;
        }
        // A disconnected drive should not erase the previous index.
        fs::read_dir(folder)?;
        collect_files(folder, &mut paths);
    }
    // Deduplicate scanned paths using normalized keys (case/separator-insensitive on Windows/macOS).
    let mut seen_paths = HashSet::with_capacity(paths.len());
    paths.retain(|p| seen_paths.insert(normalized_path_key(p)));

    dedup_files(&mut existing);
    let known: HashMap<String, String> = existing
        .iter()
        .map(|f| (normalized_path_key(&f.path), f.uri.clone()))
        .collect();
    // Remove old entries that belong to the rescanned folders or match a newly scanned file.
    existing.retain(|f| {
        let key = normalized_path_key(&f.path);
        !seen_paths.contains(&key) && !folders.iter().any(|folder| path_within(&f.path, folder))
    });
    let mut ids: HashSet<_> = existing.iter().map(|f| f.uri.clone()).collect();
    for path in paths {
        let key = normalized_path_key(&path);
        let entry = local_file_from_path(&path, known.get(&key), &ids);
        ids.insert(entry.uri.clone());
        existing.push(entry);
    }
    dedup_files(&mut existing);
    existing.sort_by(|a, b| {
        a.artist
            .to_lowercase()
            .cmp(&b.artist.to_lowercase())
            .then_with(|| a.album.to_lowercase().cmp(&b.album.to_lowercase()))
            .then_with(|| a.disc_number.cmp(&b.disc_number))
            .then_with(|| a.track_number.cmp(&b.track_number))
            .then_with(|| a.title.to_lowercase().cmp(&b.title.to_lowercase()))
    });
    Ok(existing)
}

pub fn file_for_uri(uri: &str) -> Option<LocalFile> {
    if let Ok(mut guard) = uri_cache().lock() {
        if guard.is_none() {
            *guard = Some(RegistryIndex::from_files(load_registry()));
        }
        return guard.as_ref().and_then(|idx| idx.lookup(uri).cloned());
    }
    RegistryIndex::from_files(load_registry())
        .lookup(uri)
        .cloned()
}

pub fn path_for_uri(uri: &str) -> Option<PathBuf> {
    file_for_uri(uri).map(|f| f.path)
}

pub fn all_tracks() -> Vec<Track> {
    if let Ok(mut guard) = uri_cache().lock() {
        if guard.is_none() {
            *guard = Some(RegistryIndex::from_files(load_registry()));
        }
        if let Some(idx) = guard.as_ref() {
            return idx.files.iter().map(LocalFile::as_track).collect();
        }
    }
    load_registry().iter().map(LocalFile::as_track).collect()
}

/// Probe embedded artwork only on a caller-selected local path.
pub fn embedded_cover(path: &Path) -> Option<Vec<u8>> {
    mystify_audio::local::probe_embedded_cover(path)
}

/// Returns embedded artwork for a local audio file, or falls back to a standard
/// folder cover image (`cover.jpg`, `folder.jpg`, `front.jpg`, etc.).
pub fn cover_art_for_path(path: &Path) -> Option<Vec<u8>> {
    if let Some(bytes) = embedded_cover(path) {
        return Some(bytes);
    }
    let dir = path.parent()?;
    const MAX_COVER_BYTES: u64 = 16 * 1024 * 1024;
    for name in FOLDER_COVERS {
        let candidate = dir.join(name);
        let Ok(meta) = fs::symlink_metadata(&candidate) else {
            continue;
        };
        if !meta.file_type().is_file() || meta.len() > MAX_COVER_BYTES {
            continue;
        }
        if let Ok(bytes) = fs::read(&candidate) {
            if !bytes.is_empty() {
                return Some(bytes);
            }
        }
    }
    None
}

/// Loads local lyrics for a `spotify:local:` URI from a sibling `.lrc`/`.txt`
/// file, falling back to embedded lyrics tags (`USLT` / `LYRICS`).
pub fn load_local_lyrics(uri: &str) -> Option<crate::lyrics::Lyrics> {
    let path = path_for_uri(uri)?;
    let mut parsed = if let Some((timed, bytes)) = lyric_sidecar(&path) {
        crate::lyrics::parse_lrc(timed, &bytes)
    } else {
        None
    };
    if parsed.is_none() {
        let text = mystify_audio::local::probe_embedded_lyrics(&path)?;
        let timed = text.contains('[') && text.contains(':');
        parsed = crate::lyrics::parse_lrc(timed, text.as_bytes());
    }
    parsed.map(|mut l| {
        l.provider_display_name = Some("Local file".into());
        l
    })
}

/// Read an optional bounded user-provided local lyric sidecar using the
/// guarded local-artwork file policy. No network or folder scan. Comes as UTF-8.
pub fn lyric_sidecar(path: &Path) -> Option<(bool, Vec<u8>)> {
    let (timed, bytes) = mystify_audio::local::read_lyric_sidecar(path)?;
    Some((timed, mystify_audio::text::decode(&bytes).into_bytes()))
}

/// True for local-file URIs handled without any Spotify network request.
pub fn is_local_uri(uri: &str) -> bool {
    uri.starts_with("spotify:local:")
}

/// True for local-file URIs or `file://` paths.
pub fn is_playable_local(uri: &str) -> bool {
    is_local_uri(uri) || uri.starts_with("file://")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_artist_title_and_makes_uri() {
        let (artist, title) = parse_stem("Daft Punk - Instant Crush");
        assert_eq!(artist, "Daft Punk");
        assert_eq!(title, "Instant Crush");
        assert_eq!(
            parse_stem("Untitled"),
            ("Local Files".into(), "Untitled".into())
        );
        assert_eq!(
            make_uri("A B", "Alb", "T:1", 1234),
            "spotify:local:A%20B:Alb:T%3A1:1234"
        );
        assert!(is_local_uri("spotify:local:A:Alb:T:1234"));
    }

    #[test]
    fn tags_come_before_the_file_name() {
        let frame = |id: &[u8], text: &[u8]| {
            [id, &(text.len() as u32 + 1).to_be_bytes(), &[0, 0, 0], text].concat()
        };
        let tagged = |tag: Vec<u8>| {
            let samples = [0u8; 1600];
            let mut wav = [b"ID3\x03\0\0\0\0\0".as_slice(), &[tag.len() as u8], &tag].concat();
            wav.extend_from_slice(b"RIFF");
            wav.extend_from_slice(&(36 + samples.len() as u32).to_le_bytes());
            wav.extend_from_slice(
                b"WAVEfmt \x10\0\0\0\x01\0\x01\0\x40\x1f\0\0\x80\x3e\0\0\x02\0\x10\0data",
            );
            wav.extend_from_slice(&(samples.len() as u32).to_le_bytes());
            wav.extend_from_slice(&samples);
            wav
        };
        let dir = std::env::temp_dir()
            .join(format!("mystify-local-tags-{}", std::process::id()))
            .join("Folder");
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join("Someone - Something.wav");
        let read = |tag, known: Option<&String>| {
            fs::write(&path, tagged(tag)).unwrap();
            local_file_from_path(&path, known, &HashSet::new())
        };
        let names = |f: &LocalFile| [f.artist.clone(), f.title.clone(), f.album.clone()];

        let plain = read(vec![], None);
        assert_eq!(names(&plain), ["Someone", "Something", "Folder"]);
        let title = read(frame(b"TIT2", b"Real title"), None);
        assert_eq!(names(&title), ["Someone", "Real title", "Folder"]);
        let full = [
            frame(b"TIT2", b"Title"),
            frame(b"TPE1", b"Artist"),
            frame(b"TALB", b"Album"),
        ]
        .concat();
        let full = read(full, Some(&plain.uri));
        assert_eq!(names(&full), ["Artist", "Title", "Album"]);
        assert_eq!(
            (full.uri, full.duration_ms),
            (plain.uri, 100),
            "the history still finds it"
        );
        let _ = fs::remove_dir_all(dir.parent().unwrap());
    }

    #[test]
    fn lyrics_in_windows_1251_are_read() {
        let dir = std::env::temp_dir().join(format!("mystify-local-lyrics-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let audio = dir.canonicalize().unwrap().join("song.mp3");
        fs::write(&audio, b"").unwrap();
        fs::write(
            audio.with_extension("lrc"),
            b"[00:01.00]\xc3\xf0\xf3\xef\xef\xe0 \xea\xf0\xee\xe2\xe8",
        )
        .unwrap();
        // A verbatim path, which canonicalize gives on Windows, is refused.
        #[cfg(windows)]
        let audio = dir.join("song.mp3");
        let (timed, bytes) = lyric_sidecar(&audio).unwrap();
        let lyrics = crate::lyrics::parse_lrc(timed, &bytes).unwrap();
        assert_eq!(
            (lyrics.lines[0].start_ms, lyrics.lines[0].words.as_str()),
            (1000, "Группа крови")
        );
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn single_files_are_scanned_among_folders() {
        let dir = std::env::temp_dir().join(format!("mystify-local-single-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        let folder = dir.join("Folder");
        let [inside, single, other] = [
            folder.join("in.mp3"),
            dir.join("Someone - Single.MP3"),
            dir.join("other.mp3"),
        ];
        fs::create_dir_all(&folder).unwrap();
        for path in [&inside, &single, &other] {
            fs::write(path, b"").unwrap();
        }
        let paths = |files: &[LocalFile]| {
            let mut all: Vec<_> = files.iter().map(|f| f.path.clone()).collect();
            all.sort();
            all
        };

        let wanted = [folder.clone(), single.clone()];
        let found = scan(vec![], &wanted).unwrap();
        assert_eq!(
            paths(&found),
            paths(&scan(found.clone(), &wanted).unwrap()),
            "nothing comes twice"
        );
        assert_eq!(
            paths(&found),
            [inside.clone(), single.clone()],
            "and its neighbour is left alone"
        );

        // Deleted, and the folder is still scanned.
        fs::remove_file(&single).unwrap();
        assert_eq!(
            paths(&scan(found.clone(), &wanted).unwrap()),
            [inside.clone()]
        );
        // With its whole drive gone it stays known.
        let away = LocalFile {
            path: dir.join("away").join("x.mp3"),
            ..found[0].clone()
        };
        let kept = scan(vec![away.clone()], &[away.path.clone()]).unwrap();
        assert_eq!(paths(&kept), [away.path]);
        assert!(scan(vec![], &[dir.join("missing")]).is_err());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn registry_roundtrip() {
        let dir = std::env::temp_dir().join(format!("mystify-local-test-{}", std::process::id()));
        let path = dir.join("local_files.json");
        let _ = fs::remove_dir_all(&dir);
        let files = vec![LocalFile {
            uri: "spotify:local:A:Alb:T:100".into(),
            path: PathBuf::from("C:/music/a.mp3"),
            title: "T".into(),
            artist: "A".into(),
            album: "Alb".into(),
            duration_ms: 100,
            track_number: 1,
            disc_number: 1,
        }];
        save_registry_to(&path, &files).unwrap();
        let loaded = load_registry_from(&path);
        assert_eq!(loaded.len(), 1);
        assert_eq!(loaded[0].uri, "spotify:local:A:Alb:T:100");
        assert_eq!(loaded[0].track_number, 1);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn folder_cover_fallback_reads_cover_jpg() {
        let dir = std::env::temp_dir().join(format!("mystify-local-cover-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let audio = dir.join("song.mp3");
        let cover = dir.join("cover.jpg");
        fs::write(&audio, b"").unwrap();
        fs::write(&cover, b"fake-jpeg-bytes").unwrap();
        let found = cover_art_for_path(&audio);
        assert_eq!(found.as_deref(), Some(b"fake-jpeg-bytes".as_slice()));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn parses_converts_and_matches_spotify_local_uris() {
        assert_eq!(
            decode_uri_component("Hello+World%3A+%C3%A9"),
            "Hello World: é"
        );

        let spotify = parse_local_uri("spotify:local:Daft+Punk:RAM:Instant+Crush:337").unwrap();
        assert_eq!(spotify.artist, "Daft Punk");
        assert_eq!(spotify.album, "RAM");
        assert_eq!(spotify.title, "Instant Crush");
        assert_eq!(spotify.duration_raw, 337);
        assert_eq!(spotify.duration_ms, 337_000);
        assert_eq!(spotify.extra_hash, None);

        let mystify =
            parse_local_uri("spotify:local:Daft%20Punk:RAM:Instant%20Crush:337400:deadbeef")
                .unwrap();
        assert_eq!(mystify.duration_raw, 337_400);
        assert_eq!(mystify.duration_ms, 337_400);
        assert_eq!(mystify.extra_hash.as_deref(), Some("deadbeef"));

        let file = LocalFile {
            uri: "spotify:local:Daft%20Punk:RAM:Instant%20Crush:337400".into(),
            path: PathBuf::from("C:/music/instant.mp3"),
            title: "Instant Crush".into(),
            artist: "Daft Punk".into(),
            album: "RAM".into(),
            duration_ms: 337_400,
            track_number: 5,
            disc_number: 1,
        };
        assert_eq!(
            spotify_playlist_uri_for_file(&file),
            "spotify:local:Daft+Punk:RAM:Instant+Crush:337"
        );

        let index = RegistryIndex::from_files(vec![file.clone()]);
        assert_eq!(
            index.lookup(&file.uri).map(|f| f.path.as_path()),
            Some(file.path.as_path())
        );
        assert_eq!(
            index
                .lookup("spotify:local:Daft+Punk:RAM:Instant+Crush:337")
                .map(|f| f.path.as_path()),
            Some(file.path.as_path())
        );
        // Spotify Desktop URI with empty album, different casing, and ±2s rounding.
        assert_eq!(
            index
                .lookup("spotify:local:daft+punk::instant+crush:339")
                .map(|f| f.path.as_path()),
            Some(file.path.as_path())
        );
        // Same title with a different artist or malformed duration must not match.
        assert!(index
            .lookup("spotify:local:Someone+Else:RAM:Instant+Crush:337")
            .is_none());
        assert!(parse_local_uri("spotify:local:Daft+Punk:RAM:Instant+Crush:337x").is_none());
        assert!(index
            .lookup("spotify:local:Daft+Punk:RAM:Instant+Crush:337x")
            .is_none());

        let track = file.as_track();
        assert_eq!(
            spotify_playlist_uri(&track),
            "spotify:local:Daft+Punk:RAM:Instant+Crush:337"
        );
        let desktop_track = Track {
            uri: "spotify:local:Daft+Punk::Instant+Crush:337".into(),
            title: "Instant Crush".into(),
            artist_names: "Daft Punk".into(),
            duration_ms: 337_000,
            ..Default::default()
        };
        assert_eq!(
            spotify_playlist_uri(&desktop_track),
            "spotify:local:Daft+Punk::Instant+Crush:337"
        );
        assert!(same_track_uri(
            "spotify:local:Daft+Punk:RAM:Instant+Crush:337",
            &track
        ));
        assert!(same_track_uri(
            "spotify:local:Daft+Punk:RAM:Instant+Crush:338",
            &track
        ));
        assert!(!same_track_uri(
            "spotify:local:Other:RAM:Instant+Crush:337",
            &track
        ));
    }

    #[test]
    fn short_local_uris_handle_ms_and_seconds_without_false_positives() {
        for dur in [3_000, 30_000, 60_000, 86_400] {
            let uri = make_uri("My Artist", "Alb", "Short Intro", dur);
            let parsed = parse_local_uri(&uri).unwrap();
            assert_eq!(parsed.duration_raw, dur);
            assert_eq!(
                parsed.duration_ms, dur,
                "short Mystify URI {uri} must stay in ms"
            );
        }

        assert_eq!(
            parse_local_uri("spotify:local:My+Artist:Alb:Short+Intro:30")
                .unwrap()
                .duration_ms,
            30_000
        );
        assert_eq!(
            parse_local_uri("spotify:local:Artist:Alb:Intro:60")
                .unwrap()
                .duration_ms,
            60_000
        );

        // Single-word Mystify ms URI <= 86_400 matches in RegistryIndex::lookup (bypassing by_uri)
        // and in same_track_uri.
        let single_word = LocalFile {
            uri: make_uri("Artist", "Album", "Intro", 60_000),
            path: PathBuf::from("C:/music/intro.mp3"),
            title: "Intro".into(),
            artist: "Artist".into(),
            album: "Album".into(),
            duration_ms: 60_000,
            track_number: 1,
            disc_number: 1,
        };
        let index = RegistryIndex::from_files(vec![single_word.clone()]);
        assert_eq!(
            index
                .lookup("spotify:local:Artist::Intro:60000")
                .map(|f| f.path.as_path()),
            Some(single_word.path.as_path())
        );
        assert_eq!(
            index
                .lookup("spotify:local:Artist::Intro:60")
                .map(|f| f.path.as_path()),
            Some(single_word.path.as_path())
        );
        let spotify_short = Track {
            uri: "spotify:local:Artist:Album:Intro:60".into(),
            title: "Intro".into(),
            artist_names: "Artist".into(),
            duration_ms: 60_000,
            ..Default::default()
        };
        assert!(same_track_uri(&single_word.uri, &spotify_short));

        // Multi-word Mystify ms URI matches Spotify seconds URI with ±1s rounding.
        let multi_word_ms = make_uri("My Artist", "Alb", "Short Intro", 30_000);
        let multi_word_spotify = Track {
            uri: "spotify:local:My+Artist:Alb:Short+Intro:31".into(),
            title: "Short Intro".into(),
            artist_names: "My Artist".into(),
            duration_ms: 31_000,
            ..Default::default()
        };
        assert!(same_track_uri(&multi_word_ms, &multi_word_spotify));

        // Short clip must not falsely match a 180s Spotify track with the same artist/title.
        let clip = LocalFile {
            uri: make_uri("Artist", "Album", "Intro", 3_000),
            path: PathBuf::from("C:/music/clip.mp3"),
            title: "Intro".into(),
            artist: "Artist".into(),
            album: "Album".into(),
            duration_ms: 3_000,
            track_number: 1,
            disc_number: 1,
        };
        let clip_index = RegistryIndex::from_files(vec![clip.clone()]);
        assert!(clip_index
            .lookup("spotify:local:Artist:Album:Intro:180")
            .is_none());
        let clip_track = Track {
            uri: "spotify:local:Artist:Album:Intro:3".into(),
            title: "Intro".into(),
            artist_names: "Artist".into(),
            duration_ms: 3_000,
            ..Default::default()
        };
        assert!(!same_track_uri(
            "spotify:local:Artist:Album:Intro:180",
            &clip_track
        ));

        // Tracks > 86.4s continue to parse and match correctly.
        let long_uri = make_uri("Daft Punk", "RAM", "Instant Crush", 337_400);
        assert_eq!(parse_local_uri(&long_uri).unwrap().duration_ms, 337_400);
        assert_eq!(
            parse_local_uri("spotify:local:Daft+Punk:RAM:Instant+Crush:337")
                .unwrap()
                .duration_ms,
            337_000
        );
    }

    #[test]
    fn scan_and_load_deduplicate_overlapping_and_mixed_case_paths() {
        let dir = std::env::temp_dir().join(format!("mystify-local-dedup-{}", std::process::id()));
        let sub = dir.join("Sub");
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&sub).unwrap();
        let song = sub.join("Artist - Track.mp3");
        fs::write(&song, b"").unwrap();

        // Overlapping parent + child folders must never produce duplicate entries.
        let found = scan(vec![], &[dir.clone(), sub.clone(), song.clone()]).unwrap();
        assert_eq!(found.len(), 1);

        // Rescanning with a trailing slash or alternate casing keeps the same single URI.
        let alt_dir = PathBuf::from(format!("{}/", dir.to_string_lossy().replace('\\', "/")));
        let rescanned = scan(found.clone(), &[alt_dir]).unwrap();
        assert_eq!(rescanned.len(), 1);
        assert_eq!(rescanned[0].uri, found[0].uri);

        // Pre-existing duplicate entries in local_files.json are healed on load.
        let reg = dir.join("local_files.json");
        let dup = LocalFile {
            uri: format!("{}:deadbeef", found[0].uri),
            path: PathBuf::from(song.to_string_lossy().replace('\\', "/")),
            ..found[0].clone()
        };
        save_registry_to(&reg, &[found[0].clone(), dup]).unwrap();
        let loaded = load_registry_from(&reg);
        assert_eq!(loaded.len(), 1);
        assert_eq!(loaded[0].uri, found[0].uri);

        let _ = fs::remove_dir_all(&dir);
    }
}
