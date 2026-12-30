//! Tag and artwork extraction.
//!
//! Reading a file is split in two calls on purpose:
//!
//! * [`read_tags`] returns editable text/number fields for the database;
//! * [`read_artwork`] returns the embedded picture separately, because artwork is
//!   large and most scans do not need it immediately.
//!
//! Technical properties (sample rate, depth, channels, duration) come from the same
//! probe, so the library records *measured* values and never guesses from a filename.

use std::path::Path;

use am_core::{ChannelLayout, Codec, SampleKind, SourceQuality};
use lofty::file::{AudioFile, TaggedFileExt};
use lofty::probe::Probe;
use lofty::tag::Accessor;
use thiserror::Error;

/// Text and number fields read from a file.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Tags {
    pub title: Option<String>,
    pub artist: Option<String>,
    pub album: Option<String>,
    pub album_artist: Option<String>,
    pub track_number: Option<u32>,
    pub disc_number: Option<u32>,
    pub year: Option<u32>,
    pub genre: Option<String>,
    pub duration_ms: Option<u64>,
    /// Technical format, when the container declares it.
    pub quality: Option<TagQuality>,
}

/// Technical facts declared by the container.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TagQuality {
    pub codec: Codec,
    pub sample_kind: Option<SampleKind>,
    pub sample_rate: Option<u32>,
    pub channels: u8,
    pub bitrate: Option<u32>,
}

impl TagQuality {
    /// Domain quality, when every required field is present.
    pub fn to_quality(self) -> Option<SourceQuality> {
        let rate = self.sample_rate?;
        let kind = self.sample_kind?;
        let layout = match self.channels {
            1 => ChannelLayout::Mono,
            2 => ChannelLayout::Stereo,
            n => ChannelLayout::Multi(n),
        };
        let mut q = SourceQuality::new(self.codec, kind, rate, layout);
        q.bitrate = self.bitrate;
        Some(q)
    }
}

#[derive(Debug, Error)]
pub enum MetaError {
    #[error("cannot read {path}: {source}")]
    Io {
        path: String,
        source: std::io::Error,
    },
    #[error("unsupported or malformed file {0}")]
    Format(String),
    #[error("lofty: {0}")]
    Lofty(#[from] lofty::error::LoftyError),
}

/// Reads tags and technical properties.
pub fn read_tags(path: &Path) -> Result<Tags, MetaError> {
    let tagged = Probe::open(path)
        .map_err(|_| MetaError::Format(path.display().to_string()))?
        .read()
        .map_err(|_| MetaError::Format(path.display().to_string()))?;

    let properties = tagged.properties();
    let codec = codec_for(path).ok_or_else(|| MetaError::Format(path.display().to_string()))?;
    let channels = properties.channels().unwrap_or(2);
    let quality = TagQuality {
        codec,
        sample_kind: match (properties.bit_depth(), codec) {
            (Some(16), _) => Some(SampleKind::S16),
            (Some(24), _) => Some(SampleKind::S24),
            (Some(32), _) => Some(SampleKind::S32),
            (
                None,
                Codec::Flac | Codec::Alac | Codec::Pcm | Codec::Aac | Codec::Opus | Codec::Vorbis,
            ) => None,
            _ => None,
        },
        sample_rate: properties.sample_rate(),
        channels,
        bitrate: properties.audio_bitrate(),
    };

    let mut tags = Tags {
        duration_ms: {
            let ms = properties.duration().as_millis() as u64;
            (ms > 0).then_some(ms)
        },
        quality: Some(quality),
        ..Tags::default()
    };

    if let Some(tag) = tagged.primary_tag().or_else(|| tagged.first_tag()) {
        tags.title = non_empty(tag.title().map(|c| c.to_string()));
        tags.artist = non_empty(tag.artist().map(|c| c.to_string()));
        tags.album = non_empty(tag.album().map(|c| c.to_string()));
        tags.genre = non_empty(tag.genre().map(|c| c.to_string()));
        tags.track_number = tag.track();
        tags.disc_number = tag.disk();
        tags.year = tag.year();
        tags.album_artist = tag
            .get_string(&lofty::tag::ItemKey::AlbumArtist)
            .map(|v| v.to_string())
            .filter(|v| !v.is_empty());
    }
    Ok(tags)
}

/// Reads the first embedded picture as `(bytes, mime)`.
pub fn read_artwork(path: &Path) -> Option<(Vec<u8>, String)> {
    let tagged = Probe::open(path).ok()?.read().ok()?;
    let tag = tagged.primary_tag().or_else(|| tagged.first_tag())?;
    let picture = tag.pictures().first()?;
    let mime = picture
        .mime_type()
        .map(|m| m.to_string())
        .unwrap_or_else(|| "image/jpeg".to_string());
    Some((picture.data().to_vec(), mime))
}

fn non_empty(value: Option<String>) -> Option<String> {
    value
        .map(|v| v.trim().to_string())
        .filter(|v| !v.is_empty())
}

/// Codec from the file extension. `alac` lives inside `.m4a`, so the extension alone
/// cannot tell it from AAC; the decoder later reports the truth.
fn codec_for(path: &Path) -> Option<Codec> {
    Some(
        match path.extension()?.to_str()?.to_ascii_lowercase().as_str() {
            "flac" => Codec::Flac,
            "m4a" | "alac" | "mp4" => Codec::Alac,
            "mp3" | "aac" => Codec::Aac,
            "wav" | "aiff" | "aif" => Codec::Pcm,
            "ogg" => Codec::Vorbis,
            "opus" => Codec::Opus,
            _ => return None,
        },
    )
}

/// Title fallback: the file stem.
pub fn fallback_title(path: &Path) -> String {
    path.file_stem()
        .and_then(|s| s.to_str())
        .map(|s| s.replace('_', " ").trim().to_string())
        .unwrap_or_else(|| path.display().to_string())
}

/// Album fallback: the parent directory name.
pub fn fallback_album(path: &Path) -> String {
    path.parent()
        .and_then(|p| p.file_name())
        .and_then(|s| s.to_str())
        .unwrap_or("Unknown album")
        .to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn codec_detection_by_extension() {
        assert_eq!(codec_for(Path::new("a.FLAC")), Some(Codec::Flac));
        assert_eq!(codec_for(Path::new("a.m4a")), Some(Codec::Alac));
        assert_eq!(codec_for(Path::new("a.wav")), Some(Codec::Pcm));
        assert_eq!(codec_for(Path::new("a.txt")), None);
    }

    #[test]
    fn fallbacks_use_the_path() {
        assert_eq!(fallback_title(Path::new("/music/My_Song.flac")), "My Song");
        assert_eq!(
            fallback_album(Path::new("/music/Album/track.flac")),
            "Album"
        );
    }

    #[test]
    fn tag_quality_needs_rate_and_depth() {
        let q = TagQuality {
            codec: Codec::Flac,
            sample_kind: None,
            sample_rate: Some(44_100),
            channels: 2,
            bitrate: None,
        };
        assert!(q.to_quality().is_none());
        let q = TagQuality {
            codec: Codec::Flac,
            sample_kind: Some(SampleKind::S24),
            sample_rate: Some(96_000),
            channels: 2,
            bitrate: None,
        };
        let quality = q.to_quality().expect("quality");
        assert_eq!(quality.sample_rate, 96_000);
        assert_eq!(quality.channels, ChannelLayout::Stereo);
    }

    #[test]
    fn reading_a_non_audio_file_fails() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("x.flac");
        std::fs::write(&path, b"nope").expect("write");
        assert!(matches!(read_tags(&path), Err(MetaError::Format(_))));
    }
}
