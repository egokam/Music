//! Shared domain model.
//!
//! Everything that more than one crate needs to agree on lives here: identifiers,
//! library entities, and — most importantly — the **audio format descriptors**
//! that travel from the Apple Music manifest all the way to the output device.
//!
//! Design rule: an audio format is never *assumed*. It is either measured on the
//! source (see [`SourceQuality`]) or negotiated on the device (see `am-output`).
//! A path that silently upgrades or downgrades one of the two is a bug.

pub mod effect;
pub mod equalizer;

use std::fmt;

use serde::{Deserialize, Serialize};
use thiserror::Error;

/// Stable identifier of a catalog entity.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct Id(pub String);

impl Id {
    pub fn new(value: impl Into<String>) -> Self {
        Self(value.into())
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for Id {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// ISO-639 storefront, lower case (`us`, `it`, `jp`, ...).
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct Storefront(pub String);

impl Storefront {
    /// Returns the default storefront when the input is not a plausible code.
    pub fn new(value: impl Into<String>) -> Self {
        let value = value.into().to_ascii_lowercase();
        if value.len() == 2 && value.chars().all(|c| c.is_ascii_alphabetic()) {
            Self(value)
        } else {
            Self::default()
        }
    }
}

impl Default for Storefront {
    fn default() -> Self {
        Self("us".to_string())
    }
}

impl fmt::Display for Storefront {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// Codec of an audio source, as declared by the manifest.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Codec {
    /// Free lossless audio codec, used by local files and by tests.
    Flac,
    /// Apple Lossless, the only lossless codec offered by Apple Music.
    Alac,
    /// Advanced Audio Coding.
    Aac,
    /// Dolby Digital.
    Ac3,
    /// Dolby Digital Plus (possibly with Atmos metadata).
    Ec3,
    /// MPEG audio (the format of many uploads to the iCloud library).
    Mp3,
    /// Uncompressed integer PCM (WAV/AIFF) and float PCM.
    Pcm,
    /// Ogg Vorbis.
    Vorbis,
    /// Opus.
    Opus,
}

impl Codec {
    /// Whether the codec is mathematically lossless.
    pub const fn is_lossless(self) -> bool {
        matches!(self, Codec::Flac | Codec::Alac | Codec::Pcm)
    }

    pub const fn as_str(self) -> &'static str {
        match self {
            Codec::Flac => "flac",
            Codec::Alac => "alac",
            Codec::Aac => "aac",
            Codec::Mp3 => "mp3",
            Codec::Ac3 => "ac3",
            Codec::Ec3 => "ec3",
            Codec::Pcm => "pcm",
            Codec::Vorbis => "vorbis",
            Codec::Opus => "opus",
        }
    }
}

/// Integer sample representation of an audio source.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum SampleKind {
    U8,
    S16,
    S24,
    S32,
    F32,
    F64,
}

impl SampleKind {
    /// Bytes occupied by one sample of this kind.
    pub const fn bytes(self) -> usize {
        match self {
            SampleKind::U8 => 1,
            SampleKind::S16 => 2,
            SampleKind::S24 => 3,
            SampleKind::S32 | SampleKind::F32 => 4,
            SampleKind::F64 => 8,
        }
    }

    /// Container integer width in bits, when the kind has one.
    pub const fn bit_depth(self) -> Option<u32> {
        match self {
            SampleKind::U8 => Some(8),
            SampleKind::S16 => Some(16),
            SampleKind::S24 => Some(24),
            SampleKind::S32 => Some(32),
            SampleKind::F32 | SampleKind::F64 => None,
        }
    }

    pub const fn is_float(self) -> bool {
        matches!(self, SampleKind::F32 | SampleKind::F64)
    }

    pub const fn as_str(self) -> &'static str {
        match self {
            SampleKind::U8 => "u8",
            SampleKind::S16 => "i16",
            SampleKind::S24 => "i24",
            SampleKind::S32 => "i32",
            SampleKind::F32 => "f32",
            SampleKind::F64 => "f64",
        }
    }
}

/// Channel layout of a source.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ChannelLayout {
    Mono,
    Stereo,
    /// Multichannel with an explicit count (Atmos renders to many).
    Multi(u8),
}

impl ChannelLayout {
    pub const fn count(self) -> u8 {
        match self {
            ChannelLayout::Mono => 1,
            ChannelLayout::Stereo => 2,
            ChannelLayout::Multi(n) => n,
        }
    }
}

/// Everything we know about a source stream **before** decoding a single sample.
///
/// This is the central anti-simulation type: the UI renders it, the engine
/// validates it against the device, and bit-perfect decisions are derived from it.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct SourceQuality {
    pub codec: Codec,
    pub sample_kind: SampleKind,
    pub sample_rate: u32,
    pub channels: ChannelLayout,
    /// Declared average bitrate in bits per second, when the manifest states one.
    pub bitrate: Option<u32>,
    /// Whether this is the Dolby Atmos mix, which Apple renders to two channels.
    #[serde(default)]
    pub dolby: bool,
}

impl SourceQuality {
    pub fn new(
        codec: Codec,
        sample_kind: SampleKind,
        sample_rate: u32,
        channels: ChannelLayout,
    ) -> Self {
        Self {
            codec,
            sample_kind,
            sample_rate,
            channels,
            bitrate: None,
            dolby: false,
        }
    }

    /// Bit depth as declared by the sample kind.
    pub fn bit_depth(&self) -> Option<u32> {
        self.sample_kind.bit_depth()
    }

    pub fn is_lossless(&self) -> bool {
        self.codec.is_lossless()
    }

    /// Whether this is above 48 kHz, i.e. the Hi-Res envelope.
    pub fn is_high_res(&self) -> bool {
        self.sample_rate > 48_000
    }

    /// Approximate bitrate derived from format when the manifest gives none.
    pub fn estimated_bitrate(&self) -> u64 {
        match self.bitrate {
            Some(b) => u64::from(b),
            None => {
                let depth = u64::from(self.sample_kind.bit_depth().unwrap_or(16));
                u64::from(self.sample_rate) * depth * u64::from(self.channels.count())
            }
        }
    }
}

/// Quality tier as the user should see it, derived from a measured source.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub enum QualityTier {
    Unknown,
    Standard,
    Lossless,
    HiResLossless,
}

impl QualityTier {
    /// Classifies a measured source. Note that a lossy codec is never reported as
    /// lossless even if the manifest advertised a lossless group for the track.
    pub fn from_source(source: Option<&SourceQuality>) -> Self {
        match source {
            None => QualityTier::Unknown,
            Some(s) if !s.is_lossless() => QualityTier::Standard,
            Some(s) if s.is_high_res() => QualityTier::HiResLossless,
            Some(_) => QualityTier::Lossless,
        }
    }

    pub const fn label(self) -> &'static str {
        match self {
            QualityTier::Unknown => "Unknown quality",
            QualityTier::Standard => "Standard",
            QualityTier::Lossless => "Lossless",
            QualityTier::HiResLossless => "Hi-Res Lossless",
        }
    }

    /// Short badge text; `None` for the unknown tier.
    pub const fn badge(self) -> Option<&'static str> {
        match self {
            QualityTier::Unknown => None,
            QualityTier::Standard => Some("AAC"),
            QualityTier::Lossless => Some("ALAC"),
            QualityTier::HiResLossless => Some("HI-RES"),
        }
    }
}

/// The format songs are asked for in. A song that lacks it is played in the
/// best one it has.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum AudioFormat {
    /// AAC, the lightest on the network.
    Normal,
    /// ALAC up to 48 kHz.
    Lossless,
    /// ALAC up to 192 kHz.
    #[default]
    HiRes,
    /// The Dolby Atmos mix, as Apple renders it for headphones.
    Dolby,
}

impl AudioFormat {
    pub fn is_default(&self) -> bool {
        *self == Self::default()
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Artist {
    pub id: Id,
    pub name: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Artwork {
    /// Url template containing `{w}` and `{h}` placeholders, as Apple returns it.
    pub url_template: String,
    pub width: Option<u32>,
    pub height: Option<u32>,
}

impl Artwork {
    /// Builds a concrete url for the requested square size.
    pub fn sized(&self, size: u32) -> String {
        self.url_template
            .replace("{w}", &size.to_string())
            .replace("{h}", &size.to_string())
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Album {
    pub id: Id,
    pub title: String,
    pub artist: String,
    pub artwork: Option<Artwork>,
    pub track_count: Option<u32>,
    pub release_date: Option<String>,
    /// Best quality advertised by the album's tracks, when known.
    pub best_quality: Option<QualityTier>,
    /// What the catalog tells about it, shown on its page.
    #[serde(default)]
    pub about: AlbumAbout,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct AlbumAbout {
    pub genre: Option<String>,
    /// Sound formats it is offered in, in the order they are shown.
    pub formats: Vec<AudioBadge>,
    pub description: Option<String>,
    pub copyright: Option<String>,
    /// Its page on Apple Music.
    pub url: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Playlist {
    pub id: Id,
    pub name: String,
    pub description: Option<String>,
    pub artwork: Option<Artwork>,
    pub track_count: Option<u32>,
    /// Who curates it, for editorial playlists.
    pub curator: Option<String>,
    /// Last change (or creation), as the ISO date Apple sends.
    pub modified: Option<String>,
    pub copyright: Option<String>,
    /// A playlist of the account whose tracks can be changed.
    #[serde(default)]
    pub editable: bool,
}

/// The sound format the catalog advertises for a track.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum AudioBadge {
    Lossless,
    HiResLossless,
    DolbyAtmos,
}

/// What the catalog says about a track, shown beside it.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct TrackInfo {
    pub explicit: bool,
    pub genre: Option<String>,
    /// Advertised, not measured: playback still reads the manifest.
    pub audio: Option<AudioBadge>,
}

/// A track that is playable right now.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Track {
    pub id: Id,
    pub title: String,
    pub artist: String,
    pub album: String,
    pub album_id: Option<Id>,
    pub artist_id: Option<Id>,
    pub artwork: Option<Artwork>,
    pub duration_ms: Option<u64>,
    pub disc_number: Option<u32>,
    pub track_number: Option<u32>,
    /// Measured qualities for this track, highest first.
    pub qualities: Vec<SourceQuality>,
    pub has_lyrics: bool,
    pub is_favourite: bool,
    #[serde(default)]
    pub info: TrackInfo,
}

impl Track {
    /// The best measured quality, if the manifest listed any.
    pub fn best_quality(&self) -> Option<&SourceQuality> {
        self.qualities.first()
    }

    pub fn tier(&self) -> QualityTier {
        QualityTier::from_source(self.best_quality())
    }

    pub fn duration(&self) -> Option<std::time::Duration> {
        self.duration_ms.map(std::time::Duration::from_millis)
    }
}

/// A source of audio the engine can play.
#[derive(Debug, Clone, PartialEq)]
pub enum AudioSource {
    /// A local file, seeded from the local library.
    LocalFile(std::path::PathBuf),
    /// A remote Apple Music track, resolved on demand.
    AppleMusic(Id),
}

impl AudioSource {
    pub fn describe(&self) -> String {
        match self {
            AudioSource::LocalFile(p) => p.display().to_string(),
            AudioSource::AppleMusic(id) => format!("apple-music:{id}"),
        }
    }
}

#[derive(Debug, Error)]
pub enum CoreError {
    #[error("storefront `{0}` is not a valid two letter code")]
    BadStorefront(String),
    #[error("sample rate {0} Hz is not supported by the engine")]
    UnsupportedSampleRate(u32),
    #[error("bit depth {0} is not representable")]
    BadBitDepth(u32),
    #[error("channel count {0} is invalid")]
    BadChannels(u8),
    #[error("invalid identifier: {0}")]
    BadId(String),
    #[error("{0}")]
    Message(String),
}

/// Parses the numeric part of an Apple "audio-*" group identifier.
///
/// Kept here because both the manifest parser and the quality report need it and
/// both must agree exactly.
pub fn parse_group_numeric(part: &str) -> Option<u32> {
    part.parse::<u32>().ok()
}

/// Formats an error and its immediate causes without hiding TLS/proxy failures.
///
/// Kept transport-agnostic so every crate can show the same actionable message.
pub fn error_chain(error: &(dyn std::error::Error + 'static)) -> String {
    let mut message = error.to_string();
    let mut source = error.source();
    let mut depth = 0;
    while let Some(cause) = source {
        message.push_str(": ");
        message.push_str(&cause.to_string());
        source = cause.source();
        depth += 1;
        if depth == 4 {
            break;
        }
    }
    message
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn storefront_accepts_two_letters() {
        assert_eq!(Storefront::new("IT").0, "it");
        assert_eq!(Storefront::new("zzz"), Storefront::default());
    }

    #[test]
    fn lossless_codec_detection() {
        assert!(Codec::Alac.is_lossless());
        assert!(Codec::Flac.is_lossless());
        assert!(!Codec::Aac.is_lossless());
    }

    #[test]
    fn tier_never_claims_hi_res_for_lossy() {
        let lossy = SourceQuality::new(Codec::Aac, SampleKind::S16, 192_000, ChannelLayout::Stereo);
        assert_eq!(
            QualityTier::from_source(Some(&lossy)),
            QualityTier::Standard
        );

        let hi = SourceQuality::new(Codec::Alac, SampleKind::S24, 192_000, ChannelLayout::Stereo);
        assert_eq!(
            QualityTier::from_source(Some(&hi)),
            QualityTier::HiResLossless
        );

        let cd = SourceQuality::new(Codec::Alac, SampleKind::S16, 44_100, ChannelLayout::Stereo);
        assert_eq!(QualityTier::from_source(Some(&cd)), QualityTier::Lossless);
    }

    #[test]
    fn artwork_sizing_replaces_placeholders() {
        let art = Artwork {
            url_template: "https://x/{w}x{h}bb.jpg".into(),
            width: None,
            height: None,
        };
        assert_eq!(art.sized(600), "https://x/600x600bb.jpg");
    }
}
