//! Account validation and end-to-end playback probe.
//!
//! `validate` proves the credentials work against a real, account-scoped endpoint.
//! `probe` is the important one: it resolves a track, decrypts it and decodes the
//! first second, reporting the measured format and level. A successful probe with
//! non-silent PCM is the only honest proof that the lossless path works end to end.
//!
//! Both are deliberately CLI-callable so they can be checked without the UI.

use std::sync::Arc;
use std::time::{Duration, Instant};

use am_core::SourceQuality;

use crate::client::AppleClient;
use crate::error::{AppleError, Result};
use crate::key_source::KeySource;
use crate::manifest;
use crate::track::AppleTrackSource;

/// What the API says about the signed-in account.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AccountInfo {
    pub storefront: String,
    pub display_name: Option<String>,
}

/// Confirms the credentials by asking for the account storefront.
pub async fn validate(client: &AppleClient) -> Result<AccountInfo> {
    let body: serde_json::Value = client
        .request(reqwest::Method::GET, "/v1/me/storefront", &[], true, None)
        .await?;
    let storefront = body
        .get("data")
        .and_then(|d| d.as_array())
        .and_then(|a| a.first())
        .and_then(|first| first.get("id"))
        .and_then(|id| id.as_str())
        .ok_or_else(|| AppleError::Rejected {
            status: 200,
            body: "no storefront in response".into(),
        })?;
    Ok(AccountInfo {
        storefront: storefront.to_string(),
        display_name: None,
    })
}

/// Result of a real playback round trip.
#[derive(Debug, Clone, PartialEq)]
pub struct ProbeReport {
    /// Quality the manifest declared, i.e. what we *should* get.
    pub declared: SourceQuality,
    /// Quality the decoder actually produced from the plaintext.
    pub decoded: SourceQuality,
    pub bytes_downloaded: u64,
    pub frames_decoded: u64,
    pub rms_dbfs: f32,
    pub peak_dbfs: f32,
    pub elapsed: Duration,
    pub key_source: String,
    /// True when the declared and decoded formats agree.
    pub format_matches: bool,
}

impl ProbeReport {
    /// A probe passes when the signal is real, not silence, and the format survived.
    pub fn passes(&self) -> bool {
        self.format_matches && self.frames_decoded > 0 && self.rms_dbfs > -60.0
    }

    pub fn summary(&self) -> String {
        format!(
            "{} {} Hz/{} bit → {} {} Hz | {} bytes in {:.1}s | {} frames | RMS {:.1} dBFS | peak {:.1} dBFS | {}",
            self.declared.codec.as_str(),
            self.declared.sample_rate,
            self.declared.bit_depth().unwrap_or(0),
            self.decoded.codec.as_str(),
            self.decoded.sample_rate,
            self.bytes_downloaded,
            self.elapsed.as_secs_f32(),
            self.frames_decoded,
            self.rms_dbfs,
            self.peak_dbfs,
            if self.format_matches {
                "format kept"
            } else {
                "DIFFERENT FORMAT"
            }
        )
    }
}

/// Downloads, decrypts and decodes the first `seconds` of a track.
pub async fn probe(
    client: &AppleClient,
    keys: Arc<dyn KeySource>,
    song_id: &str,
    seconds: f64,
) -> Result<ProbeReport> {
    let started = Instant::now();

    // Resolve the manifest first, so we know what quality to expect.
    let song = client.song(song_id).await?;
    let master_url = song
        .attributes
        .extended_asset_urls
        .and_then(|u| u.enhanced_hls)
        .ok_or_else(|| AppleError::NoRendition(song_id.to_string()))?;
    let master = manifest::parse_master(&client.get_text(&master_url).await?);
    let rendition = manifest::select_rendition(&master, am_core::AudioFormat::HiRes)
        .ok_or_else(|| AppleError::NoRendition("no rendition".into()))?;
    let declared = rendition.quality;
    if !declared.is_lossless() {
        return Err(AppleError::NoRendition(format!(
            "the best rendition is {} ({} Hz)",
            declared.codec.as_str(),
            declared.sample_rate
        )));
    }

    // Full path through the real source implementation, bounded so a probe stays quick.
    let per_second = u64::from(decoded_estimate(&declared));
    let bound = (seconds * per_second as f64).round() as u64;
    let source = AppleTrackSource::open(
        client,
        song_id,
        keys.clone(),
        Some(declared),
        am_core::AudioFormat::HiRes,
        Some(bound),
        None,
    )
    .await?;
    let decoded = am_audio::TrackSource::quality(&source);

    // Decode a bounded prefix and measure it.
    let target_frames = ((decoded.sample_rate as f64 * seconds).round() as u64).max(1);
    let (frames, sum_sq, peak, bytes) = tokio::task::spawn_blocking(move || -> Result<_> {
        let mut source = source;
        let mut buffer = vec![0u8; 64 * 1024];
        let mut sum_sq = 0f64;
        let mut peak = 0f32;
        let mut frames = 0u64;
        while frames < target_frames {
            let read = am_audio::TrackSource::read(&mut source, &mut buffer)?;
            if read == 0 {
                break;
            }
            let samples = read / decoded.sample_kind.bytes();
            for chunk in buffer[..read].chunks_exact(decoded.sample_kind.bytes()) {
                let value = am_output::fmt::to_f32(chunk, decoded.sample_kind);
                sum_sq += f64::from(value) * f64::from(value);
                peak = peak.max(value.abs());
            }
            frames += (samples / usize::from(decoded.channels.count())) as u64;
        }
        Ok((frames, sum_sq, peak, source.downloaded_bytes()))
    })
    .await
    .map_err(|error| AppleError::FairPlay(format!("probe decoder: {error}")))??;

    let count = (frames * u64::from(decoded.channels.count())).max(1);
    let rms = (sum_sq / count as f64).sqrt() as f32;
    Ok(ProbeReport {
        declared,
        format_matches: declared.codec == decoded.codec
            && declared.sample_rate == decoded.sample_rate,
        decoded,
        bytes_downloaded: bytes,
        frames_decoded: frames,
        rms_dbfs: to_db(rms),
        peak_dbfs: to_db(peak),
        elapsed: started.elapsed(),
        key_source: keys.describe(),
    })
}

fn to_db(value: f32) -> f32 {
    if value <= f32::EPSILON {
        -120.0
    } else {
        (20.0 * value.log10()).max(-120.0)
    }
}

/// Qualities a track really advertises, best first, without downloading audio.
///
/// One metadata call plus one manifest fetch: cheap enough to run for a whole result
/// page, so the UI can badge tracks before anything is played.
pub async fn available_qualities(
    client: &AppleClient,
    song_id: &str,
) -> Result<Vec<SourceQuality>> {
    let song = client.song(song_id).await?;
    let Some(master_url) = song
        .attributes
        .extended_asset_urls
        .and_then(|u| u.enhanced_hls)
    else {
        return Ok(Vec::new());
    };
    let master = manifest::parse_master(&client.get_text(&master_url).await?);
    Ok(manifest::all_qualities(&master))
}

/// Rough bytes per second of decoded audio, used to bound a probe download.
fn decoded_estimate(quality: &SourceQuality) -> u32 {
    let depth = quality.sample_kind.bytes() as u32;
    quality
        .sample_rate
        .saturating_mul(depth)
        .saturating_mul(u32::from(quality.channels.count()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use am_core::{ChannelLayout, Codec, SampleKind};

    fn report(rms: f32, matches: bool) -> ProbeReport {
        let q = SourceQuality::new(Codec::Alac, SampleKind::S24, 96_000, ChannelLayout::Stereo);
        ProbeReport {
            declared: q,
            decoded: q,
            bytes_downloaded: 1024,
            frames_decoded: 480,
            rms_dbfs: rms,
            peak_dbfs: -1.0,
            elapsed: Duration::from_millis(100),
            key_source: "test".into(),
            format_matches: matches,
        }
    }

    #[test]
    fn a_loud_matching_probe_passes() {
        assert!(report(-18.0, true).passes());
    }

    #[test]
    fn silence_fails() {
        assert!(!report(-90.0, true).passes());
    }

    #[test]
    fn a_format_change_fails() {
        assert!(!report(-18.0, false).passes());
    }

    #[test]
    fn summary_names_both_codecs() {
        let text = report(-18.0, true).summary();
        assert!(text.contains("alac 96000 Hz"), "{text}");
        assert!(text.contains("alac 96000 Hz"), "{text}");
        assert!(text.contains("format kept"));
    }

    #[test]
    fn near_silence_converts_to_the_floor() {
        assert_eq!(to_db(0.0), -120.0);
    }
}
