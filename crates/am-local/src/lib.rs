//! Local library scanning.
//!
//! The scanner is deliberately boring and safe: it walks, filters by extension and
//! size, reads tags, and upserts. It never follows symlink loops, never fails a whole
//! folder because one file is broken, and reports every skip so the UI can show why a
//! track is missing instead of silently dropping it.

mod custom;

pub use custom::{embedded_cover, load_custom, save_custom, CustomError, CustomTrack};

use std::path::{Path, PathBuf};

use am_core::{ChannelLayout, Codec, SampleKind, SourceQuality};
use am_db::{Db, DbError, LocalTrack};
use am_meta::{self, MetaError};
use thiserror::Error;
use walkdir::WalkDir;

/// Scan tuning.
#[derive(Debug, Clone)]
pub struct ScanConfig {
    pub extensions: Vec<String>,
    pub min_file_bytes: u64,
    pub max_depth: usize,
    /// Cap on files visited, to bound a runaway folder.
    pub max_files: usize,
}

impl Default for ScanConfig {
    fn default() -> Self {
        Self {
            extensions: vec![
                "flac".into(),
                "m4a".into(),
                "alac".into(),
                "mp3".into(),
                "aac".into(),
                "wav".into(),
                "aiff".into(),
                "ogg".into(),
                "opus".into(),
            ],
            min_file_bytes: 4096,
            max_depth: 24,
            max_files: 200_000,
        }
    }
}

/// What a scan did.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ScanReport {
    pub visited: usize,
    pub imported: usize,
    pub skipped: usize,
    pub errors: Vec<String>,
}

#[derive(Debug, Error)]
pub enum ScanError {
    #[error("database: {0}")]
    Db(#[from] DbError),
    #[error("`{0}` is not a directory")]
    NotADirectory(String),
}

/// Whether an extension is in the allow list.
pub fn supported(path: &Path, config: &ScanConfig) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .map(|e| e.to_ascii_lowercase())
        .is_some_and(|e| config.extensions.contains(&e))
}

/// Recursively imports every supported file under `folder`.
pub async fn scan_folder(
    db: &Db,
    folder: &Path,
    config: &ScanConfig,
) -> Result<ScanReport, ScanError> {
    scan_folder_inner(db, folder, config, None).await
}

/// Recursively imports a folder and keeps embedded cover art in the app's
/// local cover cache, separate from user-edited track properties.
pub async fn scan_folder_with_covers(
    db: &Db,
    folder: &Path,
    config: &ScanConfig,
    covers_dir: &Path,
) -> Result<ScanReport, ScanError> {
    scan_folder_inner(db, folder, config, Some(covers_dir)).await
}

async fn scan_folder_inner(
    db: &Db,
    folder: &Path,
    config: &ScanConfig,
    covers_dir: Option<&Path>,
) -> Result<ScanReport, ScanError> {
    if !folder.is_dir() {
        return Err(ScanError::NotADirectory(folder.display().to_string()));
    }
    let mut report = ScanReport::default();
    db.add_folder(&folder.display().to_string()).await?;

    for entry in WalkDir::new(folder)
        .max_depth(config.max_depth)
        .follow_links(false)
    {
        if report.visited >= config.max_files {
            break;
        }
        let entry = match entry {
            Ok(e) => e,
            Err(e) => {
                report.errors.push(format!("{e}"));
                continue;
            }
        };
        if !entry.file_type().is_file() {
            continue;
        }
        let path = entry.path();
        if !supported(path, config) {
            continue;
        }
        report.visited += 1;

        match import_file_inner(db, path, config, covers_dir).await {
            Ok(true) => report.imported += 1,
            Ok(false) => report.skipped += 1,
            Err(e) => {
                report.errors.push(format!("{}: {e}", path.display()));
                report.skipped += 1;
            }
        }
    }
    Ok(report)
}

/// Imports one file. `Ok(false)` means "skipped on purpose".
pub async fn import_file(db: &Db, path: &Path, config: &ScanConfig) -> Result<bool, ScanError> {
    import_file_inner(db, path, config, None).await
}

async fn import_file_inner(
    db: &Db,
    path: &Path,
    config: &ScanConfig,
    covers_dir: Option<&Path>,
) -> Result<bool, ScanError> {
    let meta = match std::fs::metadata(path) {
        Ok(m) => m,
        Err(e) => {
            return Err(ScanError::Db(DbError::Dir {
                path: path.display().to_string(),
                source: e,
            }))
        }
    };
    if !meta.is_file() || meta.len() < config.min_file_bytes {
        return Ok(false);
    }

    if db.custom_info(&path.display().to_string()).await?.is_some() {
        return Ok(false);
    }

    let tags = match am_meta::read_tags(path) {
        Ok(t) => t,
        Err(MetaError::Format(_)) => return Ok(false),
        Err(e) => {
            return Err(ScanError::Db(DbError::Dir {
                path: path.display().to_string(),
                source: std::io::Error::other(e.to_string()),
            }))
        }
    };

    let track = track_from_tags(path, &tags, meta.len());
    db.upsert_local_track(&track).await?;
    if let Some(covers_dir) = covers_dir {
        cache_embedded_cover(db, covers_dir, path).await?;
    }
    Ok(true)
}

/// Extracts or refreshes one file's embedded artwork in the app cover cache.
/// Safe to call for tracks that were imported by an older scan.
pub async fn cache_embedded_cover(db: &Db, covers_dir: &Path, audio: &Path) -> Result<(), DbError> {
    let key = audio.display().to_string();
    let Some((bytes, _)) = am_meta::read_artwork(audio) else {
        if let Some(old) = db.set_embedded_cover(&key, None).await? {
            let _ = std::fs::remove_file(old);
        }
        return Ok(());
    };
    if let Some(Some(old)) = db.embedded_cover(&key).await? {
        if std::fs::read(&old).is_ok_and(|cached| cached == bytes) {
            return Ok(());
        }
    }
    let cover = match custom::store_cover(covers_dir, &bytes) {
        Ok(cover) => cover,
        Err(error) => {
            tracing::debug!(path = %audio.display(), %error, "embedded artwork could not be cached");
            return Ok(());
        }
    };
    if let Some(old) = db.set_embedded_cover(&key, Some(&cover)).await? {
        if old != cover {
            let _ = std::fs::remove_file(old);
        }
    }
    Ok(())
}

/// The library row of a file, with fallbacks for the tags it lacks.
fn track_from_tags(path: &Path, tags: &am_meta::Tags, size_bytes: u64) -> LocalTrack {
    let quality = tags
        .quality
        .and_then(|q| q.to_quality())
        .unwrap_or_else(|| {
            SourceQuality::new(Codec::Flac, SampleKind::S16, 44_100, ChannelLayout::Stereo)
        });

    LocalTrack {
        id: 0,
        path: path.display().to_string(),
        title: tags
            .title
            .clone()
            .unwrap_or_else(|| am_meta::fallback_title(path)),
        artist: tags
            .artist
            .clone()
            .unwrap_or_else(|| "Unknown artist".to_string()),
        album: tags
            .album
            .clone()
            .unwrap_or_else(|| am_meta::fallback_album(path)),
        album_artist: tags.album_artist.clone(),
        track_number: tags.track_number,
        disc_number: tags.disc_number,
        year: tags.year,
        genre: tags.genre.clone(),
        duration_ms: tags.duration_ms,
        codec: quality.codec,
        sample_kind: quality.sample_kind,
        sample_rate: quality.sample_rate,
        channels: quality.channels.count(),
        bitrate: quality.bitrate,
        size_bytes,
    }
}

/// Removes database rows whose file is gone.
pub async fn prune_missing(db: &Db) -> Result<usize, DbError> {
    let mut removed = 0;
    for track in db.list_local_tracks().await? {
        if !Path::new(&track.path).exists() {
            removed += db.delete_local_track(&track.path).await? as usize;
        }
    }
    Ok(removed)
}

/// Path helper used by the UI to show a folder compactly.
pub fn short_folder(path: &Path) -> String {
    let parts: Vec<_> = path.components().collect();
    if parts.len() <= 3 {
        return path.display().to_string();
    }
    format!("…/{}", parts[parts.len() - 1].as_os_str().to_string_lossy())
}

/// Collects importable paths under `folder`, sorted, without touching the database.
pub fn list_candidates(folder: &Path, config: &ScanConfig) -> Vec<PathBuf> {
    let mut out: Vec<PathBuf> = WalkDir::new(folder)
        .max_depth(config.max_depth)
        .follow_links(false)
        .into_iter()
        .filter_map(Result::ok)
        .filter(|e| e.file_type().is_file())
        .map(|e| e.path().to_path_buf())
        .filter(|p| supported(p, config))
        .collect();
    out.sort();
    out.truncate(config.max_files);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extension_filter_is_case_insensitive() {
        let config = ScanConfig::default();
        assert!(supported(Path::new("a.FLAC"), &config));
        assert!(supported(Path::new("a.opus"), &config));
        assert!(!supported(Path::new("a.txt"), &config));
        assert!(!supported(Path::new("a"), &config));
    }

    #[test]
    fn short_folder_compacts_long_paths() {
        let p = Path::new("/a/b/c/d");
        assert_eq!(short_folder(p), "…/d");
        assert_eq!(short_folder(Path::new("/a/b")), "/a/b");
    }

    #[tokio::test]
    async fn scanning_a_missing_folder_errors() {
        let db = Db::open_memory().await.expect("db");
        let err = scan_folder(
            &db,
            Path::new("/definitely/not/here"),
            &ScanConfig::default(),
        )
        .await;
        assert!(err.is_err());
    }

    #[tokio::test]
    async fn scan_skips_non_audio_and_keeps_folder() {
        let dir = tempfile::tempdir().expect("tempdir");
        std::fs::write(dir.path().join("notes.txt"), b"hello").expect("write");
        std::fs::write(dir.path().join("tiny.flac"), b"x").expect("write");
        let db = Db::open_memory().await.expect("db");
        let report = scan_folder(&db, dir.path(), &ScanConfig::default())
            .await
            .expect("scan");
        assert_eq!(report.imported, 0);
        assert_eq!(db.folders().await.expect("folders").len(), 1);
    }

    #[test]
    fn candidates_are_sorted_and_filtered() {
        let dir = tempfile::tempdir().expect("tempdir");
        std::fs::write(dir.path().join("b.flac"), b"x").expect("write");
        std::fs::write(dir.path().join("a.mp3"), b"x").expect("write");
        std::fs::write(dir.path().join("c.txt"), b"x").expect("write");
        let found = list_candidates(dir.path(), &ScanConfig::default());
        let names: Vec<_> = found
            .iter()
            .map(|p| p.file_name().unwrap().to_str().unwrap())
            .collect();
        assert_eq!(names, vec!["a.mp3", "b.flac"]);
    }
}
