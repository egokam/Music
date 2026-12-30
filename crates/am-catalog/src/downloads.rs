//! Persistent offline downloads for Apple Music tracks.
//!
//! The network and decryption live in `am-applemusic`; this module owns the
//! filesystem lifecycle and the SQLite registry. A download is written to a
//! unique temporary file and is renamed to its final path only after the whole
//! track has been fetched. Consequently `completed` always means that a complete
//! local file was produced, never a partial streaming prefix.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use am_applemusic::{AppleClient, KeySource};
use am_core::SourceQuality;
use am_db::{Db, DbError};
use thiserror::Error;

pub use am_db::{DownloadRecord, DownloadStatus};

/// Selection of a rendition for an offline download.
#[derive(Debug, Clone, Default)]
pub struct DownloadOptions {
    /// `None` asks Apple for the best rendition, as streaming does.
    pub quality: Option<SourceQuality>,
    pub format: am_core::AudioFormat,
}

#[derive(Debug, Error)]
pub enum DownloadError {
    #[error("apple music: {0}")]
    Apple(#[from] am_applemusic::AppleError),
    #[error("database: {0}")]
    Db(#[from] DbError),
    #[error("io: {0}")]
    Io(#[from] std::io::Error),
    #[error("invalid Apple track id `{0}`")]
    InvalidAppleId(String),
}

/// Filesystem and registry façade used by the UI or another application layer.
///
/// Clones share the same per-manager async lock, so concurrent downloads and
/// removals through one manager cannot overwrite each other's temporary files.
#[derive(Clone)]
pub struct DownloadManager {
    db: Db,
    directory: PathBuf,
    lock: Arc<tokio::sync::Mutex<()>>,
}

impl DownloadManager {
    pub fn new(db: Db, directory: impl Into<PathBuf>) -> Self {
        Self {
            db,
            directory: directory.into(),
            lock: Arc::new(tokio::sync::Mutex::new(())),
        }
    }

    pub fn directory(&self) -> &Path {
        &self.directory
    }

    pub async fn get(&self, apple_id: &str) -> Result<Option<DownloadRecord>, DownloadError> {
        Ok(self.db.apple_download(apple_id).await?)
    }

    /// Lists completed, failed, pending and in-progress registry entries.
    pub async fn list(&self) -> Result<Vec<DownloadRecord>, DownloadError> {
        Ok(self.db.list_apple_downloads().await?)
    }

    /// Resolves an Apple id to a local file only for a completed row whose file
    /// still exists. Missing files are reported as `None`, not as playable paths.
    pub async fn resolve(&self, apple_id: &str) -> Result<Option<PathBuf>, DownloadError> {
        let Some(record) = self.get(apple_id).await? else {
            return Ok(None);
        };
        if record.status != DownloadStatus::Completed {
            return Ok(None);
        }
        let path = PathBuf::from(record.path);
        Ok(path_is_file(&path).await?.then_some(path))
    }

    /// Removes both the registered file and its row. Removal is idempotent at
    /// the file level; the boolean reports whether a registry row existed.
    pub async fn remove(&self, apple_id: &str) -> Result<bool, DownloadError> {
        let _guard = self.lock.lock().await;
        let Some(record) = self.db.apple_download(apple_id).await? else {
            return Ok(false);
        };
        remove_file_if_exists(Path::new(&record.path)).await?;
        Ok(self.db.delete_apple_download(apple_id).await?)
    }

    /// Downloads a complete track, or returns an already completed local row.
    pub async fn download(
        &self,
        client: &AppleClient,
        keys: Arc<dyn KeySource>,
        apple_id: &str,
        options: DownloadOptions,
    ) -> Result<DownloadRecord, DownloadError> {
        self.download_with_progress(client, keys, apple_id, options, |_, _| {})
            .await
    }

    /// Download variant with byte progress for a progress bar or diagnostics.
    pub async fn download_with_progress(
        &self,
        client: &AppleClient,
        keys: Arc<dyn KeySource>,
        apple_id: &str,
        options: DownloadOptions,
        mut on_progress: impl FnMut(u64, Option<u64>),
    ) -> Result<DownloadRecord, DownloadError> {
        if apple_id.trim().is_empty() {
            return Err(DownloadError::InvalidAppleId(apple_id.to_string()));
        }
        let _guard = self.lock.lock().await;
        tokio::fs::create_dir_all(&self.directory).await?;
        let initial_path = self.final_path(apple_id, "m4a");

        if let Some(existing) = self.db.apple_download(apple_id).await? {
            if existing.status == DownloadStatus::Completed
                && path_is_file(Path::new(&existing.path)).await?
            {
                return Ok(existing);
            }
        }

        let mut pending = DownloadRecord {
            apple_id: apple_id.to_string(),
            path: initial_path.to_string_lossy().into_owned(),
            quality: options.quality,
            status: DownloadStatus::Downloading,
            size_bytes: 0,
            error: None,
        };
        self.db.upsert_apple_download(&pending).await?;
        let temporary_path = temporary_path(&initial_path);

        let fetched = am_applemusic::download_track(
            client,
            keys,
            apple_id,
            &temporary_path,
            options.quality,
            options.format,
            &mut on_progress,
        )
        .await;

        let result = match fetched {
            Ok(download) => {
                let final_path = self.final_path(apple_id, &download.file_extension);
                // If a later filesystem or DB step fails, the failed row still
                // points at the file that was actually renamed.
                pending.path = final_path.to_string_lossy().into_owned();
                let quality = download.quality;
                let completed = async {
                    replace_file(&temporary_path, &final_path).await?;
                    let size_bytes = tokio::fs::metadata(&final_path).await?.len();
                    let completed = DownloadRecord {
                        apple_id: pending.apple_id.clone(),
                        path: final_path.to_string_lossy().into_owned(),
                        quality,
                        status: DownloadStatus::Completed,
                        size_bytes,
                        error: None,
                    };
                    self.db.upsert_apple_download(&completed).await?;
                    if initial_path != final_path {
                        if let Err(error) = remove_file_if_exists(&initial_path).await {
                            tracing::warn!(%error, path = %initial_path.display(), "cannot remove stale download path");
                        }
                    }
                    Ok::<DownloadRecord, DownloadError>(completed)
                }
                .await;
                completed
            }
            Err(error) => Err(DownloadError::Apple(error)),
        };

        match result {
            Ok(record) => Ok(record),
            Err(error) => {
                // A failed fetch must not leave a temporary file that looks like
                // a completed download. The final file, if already renamed, is
                // deliberately retained with a failed row for diagnostics/retry.
                let _ = tokio::fs::remove_file(&temporary_path).await;
                let mut failed = pending;
                failed.status = DownloadStatus::Failed;
                failed.error = Some(error.to_string());
                if let Err(db_error) = self.db.upsert_apple_download(&failed).await {
                    tracing::warn!(%db_error, apple_id, "cannot record failed download");
                }
                Err(error)
            }
        }
    }

    fn final_path(&self, apple_id: &str, extension: &str) -> PathBuf {
        self.directory
            .join(format!("{}.{}", safe_file_stem(apple_id), extension))
    }
}

async fn path_is_file(path: &Path) -> Result<bool, std::io::Error> {
    match tokio::fs::metadata(path).await {
        Ok(metadata) => Ok(metadata.is_file()),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(false),
        Err(error) => Err(error),
    }
}

async fn remove_file_if_exists(path: &Path) -> Result<(), std::io::Error> {
    match tokio::fs::remove_file(path).await {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(error),
    }
}

async fn replace_file(temporary: &Path, final_path: &Path) -> Result<(), std::io::Error> {
    // `rename` does not replace an existing target on all supported platforms.
    remove_file_if_exists(final_path).await?;
    tokio::fs::rename(temporary, final_path).await
}

fn temporary_path(final_path: &Path) -> PathBuf {
    let name = final_path
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or("apple-track.m4a");
    final_path.with_file_name(format!(".{name}.{}.part", uuid::Uuid::new_v4()))
}

/// Keeps ids readable without allowing slashes, `..` components or platform
/// separators to escape the downloads directory. Unsafe bytes are escaped with
/// a `~xx` form; literal `~` is escaped too, so distinct ids cannot collide.
fn safe_file_stem(apple_id: &str) -> String {
    // A lone `~` cannot be produced by encoding any non-empty id, so it is a
    // collision-free representation for the empty id as well.
    if apple_id.is_empty() {
        return "~".into();
    }
    let encode_dots = matches!(apple_id, "." | "..");
    let mut stem = String::with_capacity(apple_id.len());
    for byte in apple_id.bytes() {
        let safe = byte.is_ascii_alphanumeric()
            || matches!(byte, b'-' | b'_')
            || (byte == b'.' && !encode_dots);
        if safe {
            stem.push(char::from(byte));
        } else {
            stem.push_str(&format!("~{byte:02x}"));
        }
    }
    stem
}

#[cfg(test)]
mod tests {
    use super::*;
    use am_core::{ChannelLayout, Codec, SampleKind};

    fn test_directory() -> PathBuf {
        let directory =
            std::env::temp_dir().join(format!("am-catalog-downloads-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&directory).expect("test directory");
        directory
    }

    fn record(apple_id: &str, path: &Path, status: DownloadStatus) -> DownloadRecord {
        DownloadRecord {
            apple_id: apple_id.into(),
            path: path.to_string_lossy().into_owned(),
            quality: Some(SourceQuality::new(
                Codec::Alac,
                SampleKind::S24,
                48_000,
                ChannelLayout::Stereo,
            )),
            status,
            size_bytes: 12,
            error: (status == DownloadStatus::Failed).then(|| "test error".into()),
        }
    }

    #[tokio::test]
    async fn resolve_requires_a_completed_existing_file_and_remove_deletes_both() {
        let directory = test_directory();
        let db = Db::open_memory().await.expect("db");
        let manager = DownloadManager::new(db.clone(), directory.clone());
        let path = directory.join("123.m4a");
        tokio::fs::write(&path, b"clear audio")
            .await
            .expect("audio");
        db.upsert_apple_download(&record("123", &path, DownloadStatus::Completed))
            .await
            .expect("row");

        assert_eq!(
            manager.resolve("123").await.expect("resolve"),
            Some(path.clone())
        );
        assert!(manager.remove("123").await.expect("remove"));
        assert!(!path.exists());
        assert_eq!(manager.resolve("123").await.expect("resolve"), None);
        assert!(!manager.remove("123").await.expect("remove again"));
        std::fs::remove_dir_all(directory).expect("cleanup");
    }

    #[tokio::test]
    async fn failed_and_missing_rows_are_not_playable() {
        let directory = test_directory();
        let db = Db::open_memory().await.expect("db");
        let manager = DownloadManager::new(db.clone(), directory.clone());
        let failed_path = directory.join("failed.m4a");
        tokio::fs::write(&failed_path, b"partial")
            .await
            .expect("partial");
        db.upsert_apple_download(&record("failed", &failed_path, DownloadStatus::Failed))
            .await
            .expect("failed row");
        let missing_path = directory.join("missing.m4a");
        db.upsert_apple_download(&record("missing", &missing_path, DownloadStatus::Completed))
            .await
            .expect("completed row");

        assert_eq!(manager.resolve("failed").await.expect("resolve"), None);
        assert_eq!(manager.resolve("missing").await.expect("resolve"), None);
        assert_eq!(manager.list().await.expect("list").len(), 2);
        std::fs::remove_dir_all(directory).expect("cleanup");
    }

    #[test]
    fn file_stems_cannot_escape_or_collide() {
        assert_eq!(safe_file_stem("123"), "123");
        assert_eq!(safe_file_stem("i.a/b"), "i.a~2fb");
        assert_ne!(safe_file_stem("a/b"), safe_file_stem("a~2fb"));
        assert_ne!(safe_file_stem("."), safe_file_stem("._"));
        assert_ne!(safe_file_stem(""), safe_file_stem("~"));
        assert!(!safe_file_stem("../secret").contains('/'));
        assert!(!safe_file_stem("../secret").contains('\\'));
    }
}
