//! Tracks added or corrected by hand: every field is what the user typed, and a
//! later scan leaves it alone.

use std::path::{Path, PathBuf};

use am_db::{CustomInfo, Db};
use thiserror::Error;

use crate::track_from_tags;

/// Longest side of a stored cover.
const COVER_SIZE: u32 = 1200;

/// What the user can choose for a track. Empty text means "not set".
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CustomTrack {
    pub audio: PathBuf,
    /// A new cover image. `None` keeps the current one, or takes the one
    /// embedded in the audio file.
    pub cover: Option<PathBuf>,
    pub title: String,
    pub artist: String,
    pub album: String,
    pub album_artist: String,
    pub composer: String,
    pub genre: String,
    pub comment: String,
    pub year: Option<u32>,
    pub track_number: Option<u32>,
    pub disc_number: Option<u32>,
}

#[derive(Debug, Error)]
pub enum CustomError {
    #[error("database: {0}")]
    Db(#[from] am_db::DbError),
    #[error("audio file not found: {0}")]
    Missing(String),
    #[error("unsupported audio format: {0}")]
    Unsupported(String),
    #[error("invalid cover: {0}")]
    Cover(String),
}

fn filled(value: &str) -> Option<String> {
    Some(value.trim().to_string()).filter(|v| !v.is_empty())
}

/// The form of a file: what was saved before, or else what its tags say.
pub async fn load_custom(db: &Db, audio: &Path) -> Result<CustomTrack, CustomError> {
    let key = audio.display().to_string();
    let saved = db
        .list_local_tracks()
        .await?
        .into_iter()
        .find(|row| row.path == key);
    let info = db.custom_info(&key).await?.unwrap_or_default();
    let row = match saved {
        Some(row) => row,
        None => read_row(audio)?,
    };
    Ok(CustomTrack {
        audio: audio.to_path_buf(),
        cover: None,
        title: row.title,
        artist: row.artist,
        album: row.album,
        album_artist: row.album_artist.unwrap_or_default(),
        composer: info.composer.unwrap_or_default(),
        genre: row.genre.unwrap_or_default(),
        comment: info.comment.unwrap_or_default(),
        year: row.year,
        track_number: row.track_number,
        disc_number: row.disc_number,
    })
}

/// The picture inside an audio file.
pub fn embedded_cover(audio: &Path) -> Option<Vec<u8>> {
    am_meta::read_artwork(audio).map(|(bytes, _)| bytes)
}

fn read_row(audio: &Path) -> Result<am_db::LocalTrack, CustomError> {
    let shown = audio.display().to_string();
    let size = std::fs::metadata(audio)
        .ok()
        .filter(std::fs::Metadata::is_file)
        .ok_or_else(|| CustomError::Missing(shown.clone()))?
        .len();
    let tags = am_meta::read_tags(audio).map_err(|_| CustomError::Unsupported(shown))?;
    Ok(track_from_tags(audio, &tags, size))
}

/// Stores the track with the user's fields. The cover is copied into
/// `covers_dir`, so it survives the original image being moved or deleted.
pub async fn save_custom(
    db: &Db,
    covers_dir: &Path,
    form: &CustomTrack,
) -> Result<i64, CustomError> {
    let mut row = read_row(&form.audio)?;
    if let Some(title) = filled(&form.title) {
        row.title = title;
    }
    if let Some(artist) = filled(&form.artist) {
        row.artist = artist;
    }
    if let Some(album) = filled(&form.album) {
        row.album = album;
    }
    row.album_artist = filled(&form.album_artist);
    row.genre = filled(&form.genre);
    row.year = form.year;
    row.track_number = form.track_number;
    row.disc_number = form.disc_number;

    let previous = db.custom_info(&row.path).await?.and_then(|info| info.cover);
    let picture = match &form.cover {
        Some(image) => Some(std::fs::read(image).map_err(|e| CustomError::Cover(e.to_string()))?),
        None if previous.is_none() => am_meta::read_artwork(&form.audio).map(|(bytes, _)| bytes),
        None => None,
    };
    let stored = match picture.map(|bytes| store_cover(covers_dir, &bytes)) {
        Some(Ok(path)) => Some(path),
        // A broken embedded picture is not worth refusing the track for.
        Some(Err(error)) if form.cover.is_some() => return Err(error),
        _ => None,
    };

    let id = db.upsert_local_track(&row).await?;
    db.set_custom_info(
        &row.path,
        &CustomInfo {
            composer: filled(&form.composer),
            comment: filled(&form.comment),
            cover: stored.clone().or_else(|| previous.clone()),
        },
    )
    .await?;
    if let (Some(_), Some(old)) = (stored, previous) {
        let _ = std::fs::remove_file(old);
    }
    Ok(id)
}

pub(super) fn store_cover(dir: &Path, bytes: &[u8]) -> Result<String, CustomError> {
    let bad = |e: String| CustomError::Cover(e);
    let mut image = image::load_from_memory(bytes).map_err(|e| bad(e.to_string()))?;
    if image.width() > COVER_SIZE || image.height() > COVER_SIZE {
        image = image.thumbnail(COVER_SIZE, COVER_SIZE);
    }
    std::fs::create_dir_all(dir).map_err(|e| bad(e.to_string()))?;
    // A new name every time: the interface caches covers by their address.
    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or_default();
    let path = dir.join(format!("{stamp}.png"));
    image
        .to_rgba8()
        .save(&path)
        .map_err(|e| bad(e.to_string()))?;
    Ok(path.display().to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// One second of silence in a WAV file.
    fn wav(path: &Path) {
        let data = 8_000_u32 * 2;
        let mut bytes = b"RIFF".to_vec();
        bytes.extend((36 + data).to_le_bytes());
        bytes.extend(b"WAVEfmt ");
        bytes.extend(16_u32.to_le_bytes());
        bytes.extend(1_u16.to_le_bytes());
        bytes.extend(1_u16.to_le_bytes());
        bytes.extend(8_000_u32.to_le_bytes());
        bytes.extend(16_000_u32.to_le_bytes());
        bytes.extend(2_u16.to_le_bytes());
        bytes.extend(16_u16.to_le_bytes());
        bytes.extend(b"data");
        bytes.extend(data.to_le_bytes());
        bytes.resize(bytes.len() + data as usize, 0);
        std::fs::write(path, bytes).expect("wav");
    }

    #[tokio::test]
    async fn typed_fields_survive_a_new_scan() {
        let dir = tempfile::tempdir().expect("tempdir");
        let audio = dir.path().join("song.wav");
        wav(&audio);
        let cover = dir.path().join("cover.png");
        image::RgbaImage::new(4, 4).save(&cover).expect("cover");
        let db = Db::open_memory().await.expect("db");

        let form = CustomTrack {
            audio: audio.clone(),
            cover: Some(cover),
            title: "My title".into(),
            composer: "Artist".into(),
            year: Some(1999),
            ..CustomTrack::default()
        };
        let covers = dir.path().join("covers");
        save_custom(&db, &covers, &form).await.expect("save");

        crate::scan_folder(&db, dir.path(), &crate::ScanConfig::default())
            .await
            .expect("scan");
        let loaded = load_custom(&db, &audio).await.expect("load");
        assert_eq!(loaded.title, "My title");
        assert_eq!(loaded.composer, "Artist");
        assert_eq!(loaded.year, Some(1999));
        assert_eq!(db.custom_covers().await.expect("covers").len(), 1);
    }
}
