//! Ogg Vorbis decoding and audio playback for the Rust Spotify engine.
//!
//! This vendored build is used as backend decoder/streaming support. The app
//! uses its existing `am-output` crate, so Mystify's output/mixer internals
//! are intentionally not linked by default.

#![allow(dead_code)]

pub mod eq;
pub mod flac;
pub mod growing;
pub mod local;
mod loudness;
mod mix;
mod mp3;
pub mod ogg;
#[cfg(feature = "output")]
pub mod playback;
#[cfg(all(feature = "output", target_os = "linux"))]
mod pulse;
mod spectrum;
pub mod text;
pub use spectrum::Spectrum;

pub use eq::{EqShared, EQ_BANDS, EQ_FREQUENCIES, EQ_MAX_DB};
pub use flac::decode_flac;
pub use growing::{GrowingAudio, GrowingReader};
pub use local::{decode_file, decode_file_bytes, probe_info, AudioInfo, StreamDecoder};
pub use loudness::Loudness;
pub use mix::{Blend, Curve, CurvePoint, EqBlend, FilterBlend, VolumeBlend};
pub use mp3::Mp3Stream;
pub use ogg::{decode_ogg_vorbis, vorbis_info, DecodedAudio};
#[cfg(feature = "output")]
pub use playback::Player;
