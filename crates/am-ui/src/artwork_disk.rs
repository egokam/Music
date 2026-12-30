//! Downloaded covers kept on disk, so they are not fetched again.

use std::path::{Path, PathBuf};

/// Room the covers may take before the oldest are deleted.
pub(crate) const LIMIT: u64 = 200 * 1024 * 1024;
const EXTENSION: &str = "art";

/// The file of `url`, named by its FNV-1a hash.
fn file(dir: &Path, url: &str) -> PathBuf {
    let hash = url.bytes().fold(0xcbf2_9ce4_8422_2325_u64, |hash, byte| {
        (hash ^ u64::from(byte)).wrapping_mul(0x0100_0000_01b3)
    });
    dir.join(format!("{hash:016x}.{EXTENSION}"))
}

pub(crate) async fn read(dir: &Path, url: &str) -> Option<Vec<u8>> {
    let bytes = tokio::fs::read(file(dir, url)).await.ok()?;
    (!bytes.is_empty()).then_some(bytes)
}

/// Best effort: a cover that cannot be stored is downloaded again next time.
pub(crate) async fn write(dir: &Path, url: &str, bytes: &[u8]) {
    let path = file(dir, url);
    // Renamed into place, so a reader never sees half a file.
    let part = path.with_extension("part");
    let stored = async {
        tokio::fs::create_dir_all(dir).await?;
        tokio::fs::write(&part, bytes).await?;
        tokio::fs::rename(&part, &path).await
    };
    if let Err(error) = stored.await {
        tracing::debug!(%error, "cover not cached on disk");
    }
}

/// Bytes taken by the covers in the folder.
pub(crate) fn size(dir: &Path) -> u64 {
    let entries = std::fs::read_dir(dir).into_iter().flatten().flatten();
    entries
        .filter(|entry| entry.path().extension().is_some_and(|e| e == EXTENSION))
        .filter_map(|entry| Some(entry.metadata().ok()?.len()))
        .sum()
}

/// Deletes the covers written longest ago until the rest fit in `limit` bytes.
/// Other files in the folder are left alone.
pub(crate) fn prune(dir: &Path, limit: u64) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    let mut covers: Vec<_> = entries
        .flatten()
        .filter(|entry| entry.path().extension().is_some_and(|e| e == EXTENSION))
        .filter_map(|entry| {
            let meta = entry.metadata().ok()?;
            Some((meta.modified().ok()?, meta.len(), entry.path()))
        })
        .collect();
    // Newest first: these are the ones to keep.
    covers.sort_by_key(|cover| std::cmp::Reverse(cover.0));
    let mut total = 0;
    for (_, size, path) in covers {
        total += size;
        if total > limit {
            if let Err(error) = std::fs::remove_file(&path) {
                tracing::debug!(%error, "old cover not deleted");
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn folder(name: &str) -> PathBuf {
        let dir = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../target/tmp")
            .join(format!("artwork-{name}-{}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("test folder");
        dir
    }

    #[tokio::test]
    async fn a_written_cover_is_read_back() {
        let dir = folder("read");
        assert_eq!(read(&dir, "https://a").await, None);
        write(&dir, "https://a", b"cover").await;
        assert_eq!(read(&dir, "https://a").await, Some(b"cover".to_vec()));
        assert_eq!(read(&dir, "https://b").await, None);
        std::fs::remove_dir_all(dir).expect("clean up");
    }

    #[tokio::test]
    async fn pruning_keeps_the_newest_covers_and_other_files() {
        let dir = folder("prune");
        std::fs::write(dir.join("keep.txt"), [0; 64]).expect("other file");
        write(&dir, "old", &[1; 10]).await;
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        write(&dir, "new", &[2; 10]).await;
        prune(&dir, 15);
        assert_eq!(read(&dir, "old").await, None);
        assert!(read(&dir, "new").await.is_some());
        assert!(dir.join("keep.txt").exists());
        std::fs::remove_dir_all(dir).expect("clean up");
    }
}
