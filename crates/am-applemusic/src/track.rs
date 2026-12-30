//! Apple Music as an engine source.
//!
//! The engine has no idea where samples come from, so an Apple track is simply a
//! [`TrackSource`] like any other. Opening one performs the full network path:
//!
//! ```text
//! song id -> metadata -> enhancedHls master -> rendition -> media playlist
//!         -> progressive fragments -> FairPlay sample decryption -> decoder
//! ```
//!
//! Playback starts after the first fragment; the rest arrives continuously through a
//! bounded channel.

use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::Duration;

use am_audio::source::{FileTrackSource, TrackSource};
use am_core::{AudioFormat, Codec, Id, SourceQuality};

use crate::client::AppleClient;
use crate::error::Result;
use crate::key_source::KeySource;
use crate::manifest;

/// An Apple track streamed fragment by fragment into the decoder.
pub struct AppleTrackSource {
    file: FileTrackSource,
    label: String,
    bytes: Arc<AtomicU64>,
    plan: Arc<crate::stream::StreamPlan>,
    runtime: tokio::runtime::Handle,
    worker: Option<crate::stream::WorkerGuard>,
}

impl AppleTrackSource {
    /// Resolves `song_id` and opens its progressive playback stream.
    pub async fn open(
        client: &AppleClient,
        song_id: &str,
        keys: Arc<dyn KeySource>,
        preferred: Option<SourceQuality>,
        format: AudioFormat,
        max_bytes: Option<u64>,
        ram_cache: Option<Arc<crate::stream::RamCachePolicy>>,
    ) -> Result<Self> {
        let runtime = tokio::runtime::Handle::current();
        let handle = crate::stream::open_stream(
            client, keys, song_id, preferred, format, max_bytes, ram_cache,
        )
        .await?;
        Ok(Self {
            file: handle.source,
            label: format!("apple:{song_id}"),
            bytes: handle.bytes,
            plan: handle.plan,
            runtime,
            worker: Some(handle.worker),
        })
    }

    /// Bytes decrypted so far, for diagnostics.
    pub fn downloaded_bytes(&self) -> u64 {
        self.bytes.load(Ordering::Relaxed)
    }
}

impl TrackSource for AppleTrackSource {
    fn describe(&self) -> String {
        self.label.clone()
    }

    fn quality(&self) -> SourceQuality {
        // Measured, but for what only the manifest says.
        let declared = &self.plan.quality;
        SourceQuality {
            bitrate: declared.bitrate,
            dolby: declared.dolby,
            ..self.file.quality()
        }
    }

    fn duration(&self) -> Option<Duration> {
        // The header of a live channel only counts what its playlist holds.
        if self.plan.is_live() {
            return None;
        }
        self.file.duration()
    }

    fn read(&mut self, out: &mut [u8]) -> am_audio::error::Result<usize> {
        self.file.read(out)
    }

    fn seek(&mut self, to: Duration) -> am_audio::error::Result<()> {
        let plan = self.plan.clone();
        if plan.is_live() {
            return Ok(());
        }
        let (index, offset) = plan.seek_position(to);
        // Stop prefetching from the old position before opening the new one.
        if let Some(worker) = self.worker.take() {
            worker.abort();
        }
        let runtime = self.runtime.clone();
        let mut reopened = runtime
            .block_on(async move { plan.reopen(index).await })
            .map_err(|error| am_audio::error::EngineError::Source(error.to_string()))?;

        let quality = am_audio::TrackSource::quality(&reopened.source);
        let frame_bytes = quality.sample_kind.bytes() * usize::from(quality.channels.count());
        let mut remaining = ((offset.as_secs_f64() * f64::from(quality.sample_rate)).round()
            as u64)
            * frame_bytes as u64;
        let mut buffer = vec![0u8; 64 * 1024];
        while remaining > 0 {
            let want = remaining.min(buffer.len() as u64) as usize;
            let read = am_audio::TrackSource::read(&mut reopened.source, &mut buffer[..want])
                .map_err(|error| am_audio::error::EngineError::Source(error.to_string()))?;
            if read == 0 {
                break;
            }
            remaining -= read as u64;
        }

        self.file = reopened.source;
        self.bytes = reopened.bytes;
        self.worker = Some(reopened.worker);
        Ok(())
    }

    fn is_exhausted(&self) -> bool {
        self.file.is_exhausted()
    }

    fn loudness(&self) -> Option<am_audio::Loudness> {
        self.plan.loudness()
    }
}

/// The codec an Apple rendition decodes to.
pub fn codec_of(quality: &SourceQuality) -> Codec {
    quality.codec
}

/// Parses a rendition list into qualities, best first.
pub fn qualities(master: &manifest::MasterPlaylist) -> Vec<SourceQuality> {
    manifest::all_qualities(master)
}

/// Song entry point helper.
pub fn song_id(id: &str) -> Id {
    Id::new(id)
}

/// Path used by the diagnostics panel to describe the fetch target.
pub fn describe_source(id: &str) -> PathBuf {
    PathBuf::from(format!("apple://{id}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn id_wraps() {
        assert_eq!(song_id("123").as_str(), "123");
    }

    #[test]
    fn codec_reports_through() {
        let q = SourceQuality::new(
            Codec::Alac,
            am_core::SampleKind::S24,
            192_000,
            am_core::ChannelLayout::Stereo,
        );
        assert_eq!(codec_of(&q), Codec::Alac);
    }
}
