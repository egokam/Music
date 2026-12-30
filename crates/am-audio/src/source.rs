//! Decoded sample sources.
//!
//! The engine never knows whether audio comes from a local file or from Apple
//! Music: it only sees [`TrackSource`]. Implementations are expected to be cheap to
//! *open* and to block only in [`TrackSource::read`], which runs on the decoder
//! thread — never on the audio callback.
//!
//! The `FileTrackSource` here is a thin wrapper over Symphonia. Its job is to hand
//! out samples **in the container's native sample kind**, so the engine can decide
//! later whether the path stays bit-exact or not.

use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::Path;
use std::time::Duration;

use am_core::{ChannelLayout, Codec, SampleKind, SourceQuality};
use symphonia::core::audio::{AudioBufferRef, Signal};
use symphonia::core::codecs::{Decoder, DecoderOptions, CODEC_TYPE_NULL};
use symphonia::core::errors::Error as SymphoniaError;
use symphonia::core::formats::{FormatOptions, FormatReader, SeekMode, SeekTo};
use symphonia::core::io::{MediaSource, MediaSourceStream, MediaSourceStreamOptions};
use symphonia::core::meta::{MetadataOptions, MetadataRevision, StandardTagKey};
use symphonia::core::probe::Hint;
use symphonia::core::sample::SampleFormat;
use symphonia::core::units::Time;

use crate::error::{EngineError, Result};
use crate::tone::{Loudness, Rules};

/// A playable, decodable stream.
pub trait TrackSource: Send + 'static {
    /// Short description for the diagnostics panel.
    fn describe(&self) -> String;
    /// Measured quality of the samples this source yields.
    fn quality(&self) -> SourceQuality;
    /// Total duration when the container states it.
    fn duration(&self) -> Option<Duration>;
    /// Fills `out` with whole frames; returns bytes written.
    fn read(&mut self, out: &mut [u8]) -> Result<usize>;
    /// Repositions the source; the next `read` continues from `to`.
    fn seek(&mut self, to: Duration) -> Result<()>;
    /// Whether the source can be decoded at all (false after a fatal error).
    fn is_exhausted(&self) -> bool;
    /// How loud the song is, when who published it says so.
    fn loudness(&self) -> Option<Loudness> {
        None
    }
    /// What the song asks for itself.
    fn rules(&self) -> Rules {
        Rules::default()
    }
}

/// Format detail the container does not always state (`ALAC` leaves the width implicit).
///
/// A hint is trusted for fields the probe reported as missing or implausible, and only
/// when the probed codec matches, so it never overrides valid header data.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SourceHint {
    pub codec: Codec,
    pub sample_kind: SampleKind,
    pub sample_rate: u32,
    pub channels: ChannelLayout,
}

impl SourceHint {
    pub fn from_quality(quality: &SourceQuality) -> Self {
        Self {
            codec: quality.codec,
            sample_kind: quality.sample_kind,
            sample_rate: quality.sample_rate,
            channels: quality.channels,
        }
    }
}

/// Symphonia-backed source (a file or a progressive byte stream).
pub struct FileTrackSource {
    label: String,
    format: Box<dyn FormatReader>,
    decoder: Box<dyn Decoder>,
    track_id: u32,
    quality: SourceQuality,
    duration: Option<Duration>,
    exhausted: bool,
    /// Packets in a row that could not be decoded.
    damaged: u32,
    scratch: Vec<u8>,
    /// Bytes of `scratch` already handed out.
    sent: usize,
    /// Frames before the point asked by the last seek, still to be dropped.
    skip: u64,
    loudness: Option<Loudness>,
}

/// As much of a file as is searched for its loudness.
const HEAD: u64 = 64 * 1024;

fn tagged_loudness(metadata: &MetadataRevision) -> Option<Loudness> {
    let find = |key| {
        let tag = metadata
            .tags()
            .iter()
            .find(|tag| tag.std_key == Some(key))?;
        Some(tag.value.to_string())
    };
    let peak = find(StandardTagKey::ReplayGainTrackPeak);
    Loudness::from_replay_gain(&find(StandardTagKey::ReplayGainTrackGain)?, peak.as_deref())
}

/// Packets in a row after which a source is given up as unreadable.
const MAX_DAMAGED: u32 = 20;

impl FileTrackSource {
    /// Probes `path` and prepares a decoder.
    pub fn open(path: impl AsRef<Path>) -> Result<Self> {
        Self::open_with_hint(path, None)
    }

    /// Probes `path`, filling fields the container omitted from `hint`.
    ///
    /// ALAC leaves the sample width implicit, so a hint is the only way to report it
    /// without decoding. The hint is used only where the probe has nothing, and only
    /// when the probed codec matches, so real header data always wins.
    pub fn open_with_hint(path: impl AsRef<Path>, source_hint: Option<SourceHint>) -> Result<Self> {
        let path = path.as_ref().to_path_buf();
        let unreadable = |e| EngineError::Source(format!("{}: {e}", path.display()));
        let mut file = File::open(&path).map_err(unreadable)?;
        let mut head = Vec::new();
        let read = file.by_ref().take(HEAD).read_to_end(&mut head);
        read.and_then(|_| file.seek(SeekFrom::Start(0)))
            .map_err(unreadable)?;
        let stream = MediaSourceStream::new(Box::new(file), MediaSourceStreamOptions::default());

        let mut hint = Hint::new();
        if let Some(ext) = path.extension().and_then(|e| e.to_str()) {
            hint.with_extension(ext);
        }
        let mut source =
            Self::from_stream(stream, hint, path.display().to_string(), source_hint, None)?;
        source.loudness = Loudness::in_header(&head).or(source.loudness);
        Ok(source)
    }

    /// Probes a progressive byte stream (an HLS fragment stream) and prepares a decoder.
    pub fn from_media_source(
        source: Box<dyn MediaSource>,
        label: impl Into<String>,
        source_hint: Option<SourceHint>,
        duration: Option<Duration>,
    ) -> Result<Self> {
        let stream = MediaSourceStream::new(source, MediaSourceStreamOptions::default());
        let mut hint = Hint::new();
        hint.with_extension("m4a");
        Self::from_stream(stream, hint, label.into(), source_hint, duration)
    }

    fn from_stream(
        stream: MediaSourceStream,
        hint: Hint,
        label: String,
        source_hint: Option<SourceHint>,
        duration: Option<Duration>,
    ) -> Result<Self> {
        let mut probed = symphonia::default::get_probe()
            .format(
                &hint,
                stream,
                &FormatOptions::default(),
                &MetadataOptions::default(),
            )
            .map_err(|e| EngineError::Source(describe_probe(e)))?;
        let mut format = probed.format;
        let outside = probed.metadata.get();
        let loudness = outside
            .as_ref()
            .and_then(|metadata| metadata.current())
            .and_then(tagged_loudness)
            .or_else(|| format.metadata().current().and_then(tagged_loudness));

        let track = format
            .tracks()
            .iter()
            .find(|t| t.codec_params.codec != CODEC_TYPE_NULL)
            .ok_or_else(|| EngineError::UnsupportedFormat(label.clone()))?;
        let track_id = track.id;
        let mut codec_params = track.codec_params.clone();

        let codec = codec_from_symphonia(codec_params.codec)
            .ok_or_else(|| EngineError::UnsupportedFormat(label.clone()))?;
        let cookie = (codec == Codec::Alac)
            .then(|| codec_params.extra_data.as_deref().and_then(alac_cookie))
            .flatten();
        let source_hint = cookie.or(source_hint.filter(|h| h.codec == codec));
        let sample_kind = match sample_kind_from(&codec_params) {
            Some(kind) => kind,
            None => match source_hint.map(|h| h.sample_kind) {
                Some(kind) => kind,
                // Lossless decoders hand back 32 bit regardless of the real depth, and the
                // converter re-encodes to whatever we declare, so 24 bit is the safe claim.
                None => match codec {
                    Codec::Alac | Codec::Flac => SampleKind::S24,
                    _ => SampleKind::S16,
                },
            },
        };
        let sample_rate = match cookie {
            Some(cookie) => cookie.sample_rate,
            None => resolve_sample_rate(codec_params.sample_rate, source_hint),
        };
        // Apple's Hi-Res ALAC init segments use a placeholder 1 in the sample-entry
        // rate (the real rate lives in the ALAC cookie/mdhd). Keep the decoder and the
        // measured quality on the same, usable rate.
        codec_params.sample_rate = Some(sample_rate);
        let channels = codec_params
            .channels
            .map(|c| match c.count() {
                1 => ChannelLayout::Mono,
                2 => ChannelLayout::Stereo,
                n => ChannelLayout::Multi(n as u8),
            })
            .or(source_hint.map(|h| h.channels))
            // Lossless codecs are mono or stereo; assume stereo rather than refuse the file.
            .unwrap_or(ChannelLayout::Stereo);

        let computed_duration = codec_params
            .n_frames
            .map(|frames| Duration::from_secs_f64(frames as f64 / f64::from(sample_rate)));
        let duration = duration.or(computed_duration);

        let decoder = symphonia::default::get_codecs()
            .make(&codec_params, &DecoderOptions::default())
            .map_err(|e| EngineError::Source(describe_probe(e)))?;

        Ok(Self {
            label,
            format,
            decoder,
            track_id,
            quality: SourceQuality::new(codec, sample_kind, sample_rate, channels),
            duration,
            exhausted: false,
            damaged: 0,
            scratch: Vec::new(),
            sent: 0,
            skip: 0,
            loudness,
        })
    }
}

/// What the header of the ALAC codec itself says, which is what the decoder follows.
/// The container has no room for rates over 65535 Hz: some write 1 there, others 44100.
fn alac_cookie(cookie: &[u8]) -> Option<SourceHint> {
    let sample_rate = u32::from_be_bytes(cookie.get(20..24)?.try_into().ok()?);
    Some(SourceHint {
        codec: Codec::Alac,
        sample_kind: match cookie[5] {
            16 => SampleKind::S16,
            20 | 24 => SampleKind::S24,
            32 => SampleKind::S32,
            _ => return None,
        },
        sample_rate: Some(sample_rate).filter(|rate| (8_000..=768_000).contains(rate))?,
        channels: match cookie[9] {
            0 => return None,
            1 => ChannelLayout::Mono,
            2 => ChannelLayout::Stereo,
            count => ChannelLayout::Multi(count),
        },
    })
}

/// Chooses the sample rate to report and give the decoder.
///
/// Container-facing fields can be missing or use a placeholder (Apple Hi-Res ALAC
/// writes `1` in the sample-entry rate because the real rate does not fit the 16.16
/// field). A matching source hint is therefore allowed to replace an implausible
/// value; when the container value is valid, it still wins.
fn resolve_sample_rate(reported: Option<u32>, hint: Option<SourceHint>) -> u32 {
    fn plausible(rate: u32) -> bool {
        (8_000..=768_000).contains(&rate)
    }
    reported
        .filter(|rate| plausible(*rate))
        .or_else(|| hint.map(|h| h.sample_rate).filter(|rate| plausible(*rate)))
        .unwrap_or(44_100)
}

impl TrackSource for FileTrackSource {
    fn describe(&self) -> String {
        self.label.clone()
    }

    fn quality(&self) -> SourceQuality {
        self.quality
    }

    fn duration(&self) -> Option<Duration> {
        self.duration
    }

    fn read(&mut self, out: &mut [u8]) -> Result<usize> {
        loop {
            // What did not fit in the previous call comes first.
            if self.sent < self.scratch.len() {
                let count = out.len().min(self.scratch.len() - self.sent);
                out[..count].copy_from_slice(&self.scratch[self.sent..self.sent + count]);
                self.sent += count;
                return Ok(count);
            }
            if self.exhausted {
                return Ok(0);
            }
            let packet = match self.format.next_packet() {
                Ok(p) => p,
                Err(SymphoniaError::IoError(e))
                    if e.kind() == std::io::ErrorKind::UnexpectedEof =>
                {
                    self.exhausted = true;
                    return Ok(0);
                }
                Err(SymphoniaError::ResetRequired) => {
                    self.exhausted = true;
                    return Ok(0);
                }
                Err(e) => return Err(EngineError::Decode(format!("{e}"))),
            };
            if packet.track_id() != self.track_id {
                continue;
            }
            let decoded = match self.decoder.decode(&packet) {
                Ok(decoded) => decoded,
                // A radio is joined in the middle and may lose a packet: the
                // next ones are still good.
                Err(SymphoniaError::DecodeError(error)) if self.damaged < MAX_DAMAGED => {
                    tracing::debug!(error, "damaged packet skipped");
                    self.damaged += 1;
                    continue;
                }
                Err(e) => return Err(EngineError::Decode(format!("{e}"))),
            };
            self.damaged = 0;
            self.scratch.clear();
            write_samples(&decoded, self.quality.sample_kind, &mut self.scratch);
            let width =
                self.quality.sample_kind.bytes() * usize::from(self.quality.channels.count());
            let frames = (self.scratch.len() / width.max(1)) as u64;
            let skipped = self.skip.min(frames);
            self.skip -= skipped;
            self.sent = skipped as usize * width;
        }
    }

    fn seek(&mut self, to: Duration) -> Result<()> {
        let seeked = self
            .format
            .seek(
                SeekMode::Accurate,
                SeekTo::Time {
                    time: Time::from(to.as_secs_f64()),
                    track_id: Some(self.track_id),
                },
            )
            .map_err(|e| EngineError::Decode(format!("{e}")))?;
        self.decoder.reset();
        self.exhausted = false;
        self.scratch.clear();
        self.sent = 0;
        // A packet begins before the point asked: the frames in between go.
        let early = seeked.required_ts.saturating_sub(seeked.actual_ts);
        let params = self.format.tracks().iter().find(|t| t.id == self.track_id);
        let unit = params.and_then(|track| track.codec_params.time_base);
        let rate = f64::from(self.quality.sample_rate);
        self.skip = unit.map_or(0, |unit| {
            let time = unit.calc_time(early);
            ((time.seconds as f64 + time.frac) * rate).round() as u64
        });
        tracing::debug!(?seeked, ?to, "seeked source");
        Ok(())
    }

    fn is_exhausted(&self) -> bool {
        self.exhausted
    }

    fn loudness(&self) -> Option<Loudness> {
        self.loudness
    }
}

/// Maps a Symphonia codec id to ours.
fn codec_from_symphonia(codec: symphonia::core::codecs::CodecType) -> Option<Codec> {
    use symphonia::core::codecs as sc;
    if codec == sc::CODEC_TYPE_FLAC {
        Some(Codec::Flac)
    } else if codec == sc::CODEC_TYPE_ALAC {
        Some(Codec::Alac)
    } else if codec == sc::CODEC_TYPE_AAC {
        Some(Codec::Aac)
    } else if codec == sc::CODEC_TYPE_MP3 {
        // An upload kept in the iCloud library as the file the user sent.
        Some(Codec::Mp3)
    } else if codec == sc::CODEC_TYPE_EAC3 {
        Some(Codec::Ec3)
    } else if codec == sc::CODEC_TYPE_VORBIS {
        Some(Codec::Vorbis)
    } else if codec == sc::CODEC_TYPE_OPUS {
        Some(Codec::Opus)
    } else if codec == sc::CODEC_TYPE_PCM_U8
        || codec == sc::CODEC_TYPE_PCM_S16LE
        || codec == sc::CODEC_TYPE_PCM_S24LE
        || codec == sc::CODEC_TYPE_PCM_S32LE
        || codec == sc::CODEC_TYPE_PCM_F32LE
        || codec == sc::CODEC_TYPE_PCM_F64LE
        // AIFF keeps the bytes of a sample big-endian.
        || codec == sc::CODEC_TYPE_PCM_S16BE
        || codec == sc::CODEC_TYPE_PCM_S24BE
        || codec == sc::CODEC_TYPE_PCM_S32BE
        || codec == sc::CODEC_TYPE_PCM_F32BE
        || codec == sc::CODEC_TYPE_PCM_F64BE
    {
        Some(Codec::Pcm)
    } else {
        None
    }
}

/// Sample kind from the codec parameters.
fn sample_kind_from(params: &symphonia::core::codecs::CodecParameters) -> Option<SampleKind> {
    if let Some(format) = params.sample_format {
        return Some(match format {
            SampleFormat::U8 => SampleKind::U8,
            SampleFormat::S16 => SampleKind::S16,
            SampleFormat::S24 => SampleKind::S24,
            SampleFormat::S32 => SampleKind::S32,
            SampleFormat::F32 => SampleKind::F32,
            SampleFormat::F64 => SampleKind::F64,
            _ => return None,
        });
    }
    // Integer PCM leaves `sample_format` unset; the width is still authoritative.
    Some(match params.bits_per_sample? {
        8 => SampleKind::U8,
        16 => SampleKind::S16,
        24 => SampleKind::S24,
        32 => SampleKind::S32,
        _ => return None,
    })
}

/// Serialises a decoded buffer into `out` in `kind` (already the native kind).
/// Encodes a decoded buffer **in `kind`**, whatever the decoder handed back.
///
/// The decoder buffer type and the declared format do not always agree: ALAC decodes to
/// 32 bit samples even for a 24 bit stream. Writing the raw buffer would then leave the
/// sink reading three byte frames out of four byte data, which sounds like noise and
/// shifts the channels.
fn write_samples(buf: &AudioBufferRef, kind: SampleKind, out: &mut Vec<u8>) {
    use symphonia::core::audio::AudioBufferRef as B;
    macro_rules! planar {
        ($variant:ident, $ty:ty, $to_f32:expr) => {{
            if let B::$variant(src) = buf {
                let src: &symphonia::core::audio::AudioBuffer<$ty> = src;
                let convert: fn($ty) -> f32 = $to_f32;
                out.reserve(src.frames() * src.spec().channels.count() * kind.bytes());
                for frame in 0..src.frames() {
                    for ch in 0..src.spec().channels.count() {
                        let (encoded, len) =
                            am_output::fmt::encode_f32(convert(src.chan(ch)[frame]), kind);
                        out.extend_from_slice(&encoded[..len]);
                    }
                }
                return;
            }
        }};
    }
    if let (B::S32(src), SampleKind::S32) = (buf, kind) {
        // A float has no room for all of them.
        let channels = src.spec().channels.count();
        for frame in 0..src.frames() {
            for channel in 0..channels {
                out.extend_from_slice(&src.chan(channel)[frame].to_le_bytes());
            }
        }
        return;
    }
    planar!(U8, u8, |v: u8| (f32::from(v) - 128.0) / 128.0);
    planar!(S8, i8, |v: i8| f32::from(v) / 128.0);
    planar!(S16, i16, |v: i16| f32::from(v) / 32_768.0);
    planar!(
        S24,
        symphonia::core::sample::i24,
        |v: symphonia::core::sample::i24| { v.inner() as f32 / 8_388_608.0 }
    );
    planar!(S32, i32, |v: i32| (f64::from(v) / 2_147_483_648.0) as f32);
    planar!(F32, f32, |v: f32| v);
    planar!(F64, f64, |v: f64| v as f32);
}

fn describe_probe(e: symphonia::core::errors::Error) -> String {
    format!("{e}")
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    /// The bytes of a file as a progressive stream, the way an upload kept in
    /// the iCloud library arrives: without seeking and without a known length.
    struct Bytes(std::io::Cursor<Vec<u8>>);

    impl std::io::Read for Bytes {
        fn read(&mut self, out: &mut [u8]) -> std::io::Result<usize> {
            self.0.read(out)
        }
    }

    impl std::io::Seek for Bytes {
        fn seek(&mut self, to: std::io::SeekFrom) -> std::io::Result<u64> {
            self.0.seek(to)
        }
    }

    impl symphonia::core::io::MediaSource for Bytes {
        fn is_seekable(&self) -> bool {
            false
        }

        fn byte_len(&self) -> Option<u64> {
            None
        }
    }

    /// A custom upload kept as the plain file the user sent (an MP3 here)
    /// must decode from the progressive stream even with a hint that names
    /// another codec: the real headers win.
    #[test]
    fn an_upload_mp3_decodes_as_a_stream() {
        let path = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/assets/upload.mp3");
        let bytes = std::fs::read(&path).expect("fixture");
        let hint = SourceHint {
            codec: Codec::Aac,
            sample_kind: SampleKind::S16,
            sample_rate: 44_100,
            channels: ChannelLayout::Stereo,
        };
        let mut source = FileTrackSource::from_media_source(
            Box::new(Bytes(std::io::Cursor::new(bytes))),
            "upload.mp3",
            Some(hint),
            None,
        )
        .expect("the mp3 is probed and opened");
        let quality = TrackSource::quality(&source);
        assert_eq!(quality.codec, Codec::Mp3);
        assert_eq!(quality.sample_rate, 44_100);
        assert_eq!(quality.channels, ChannelLayout::Stereo);
        let mut buffer = vec![0u8; 4096];
        let read = TrackSource::read(&mut source, &mut buffer).expect("decoded samples");
        assert!(read > 0, "an mp3 stream hands out samples");
    }

    /// The file was made from these very samples: noise, quiet at first so that the
    /// codec packs it.
    #[test]
    fn a_lossless_song_gives_back_the_samples_it_was_made_from() {
        let mut seed = 11u32;
        let mut made = Vec::new();
        for sample in 0..12_000 {
            seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            let value = seed as i32 >> if sample < 6_000 { 17 } else { 8 };
            made.extend_from_slice(&value.to_le_bytes()[..3]);
        }
        let path = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/assets/noise-24.m4a");
        let mut source = FileTrackSource::open(&path).expect("open");
        let quality = TrackSource::quality(&source);
        assert_eq!(quality.sample_kind, SampleKind::S24);
        assert_eq!(quality.sample_rate, 96_000);
        let (mut read, mut buffer) = (Vec::new(), vec![0u8; 4096]);
        loop {
            match TrackSource::read(&mut source, &mut buffer).expect("read") {
                0 => break,
                count => read.extend_from_slice(&buffer[..count]),
            }
        }
        assert!(read == made, "{} bytes of {}", read.len(), made.len());
    }

    /// However small the reads, nothing is lost, and a seek lands on the frame
    /// asked and not on the packet it is in.
    #[test]
    fn small_reads_and_seeks_are_exact() {
        let path = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/assets/upload.mp3");
        let all = |source: &mut FileTrackSource, size: usize| {
            let (mut out, mut buffer) = (Vec::new(), vec![0u8; size]);
            loop {
                let read = TrackSource::read(source, &mut buffer).expect("read");
                if read == 0 {
                    return out;
                }
                out.extend_from_slice(&buffer[..read]);
            }
        };
        let open = || FileTrackSource::open(&path).expect("open");
        let whole = all(&mut open(), 256 * 1024);
        assert_eq!(all(&mut open(), 700), whole);

        let mut source = open();
        let quality = TrackSource::quality(&source);
        let width = quality.sample_kind.bytes() * usize::from(quality.channels.count());
        let frame = whole.len() / width / 2 + 123;
        let to = frame as f64 / f64::from(quality.sample_rate);
        source.seek(Duration::from_secs_f64(to)).expect("seek");
        let rest = all(&mut source, 4_096);
        let missing = (whole.len() - rest.len()) / width;
        assert!(missing.abs_diff(frame) <= 1, "{missing} for {frame}");
    }

    /// A 32 bit decoder buffer must come out as three byte samples when 24 bit is asked.
    #[test]
    fn samples_follow_the_requested_kind() {
        use symphonia::core::audio::{AudioBuffer, Channels, SignalSpec};

        let spec = SignalSpec::new(48_000, Channels::FRONT_LEFT | Channels::FRONT_RIGHT);
        let mut buffer = AudioBuffer::<i32>::new(2, spec);
        buffer.render_reserved(Some(2));
        buffer.chan_mut(0)[0] = 1_073_741_824; // +0.5
        buffer.chan_mut(0)[1] = -1_073_741_824; // -0.5
        buffer.chan_mut(1)[0] = 536_870_912; // +0.25
        buffer.chan_mut(1)[1] = -536_870_912; // -0.25

        let mut out = Vec::new();
        write_samples(
            &AudioBufferRef::S32(std::borrow::Cow::Owned(buffer)),
            SampleKind::S24,
            &mut out,
        );

        assert_eq!(out.len(), 4 * 3, "one three byte sample per value");
        let read = |at: usize| {
            let raw =
                i32::from(out[at]) | (i32::from(out[at + 1]) << 8) | (i32::from(out[at + 2]) << 16);
            (raw << 8) >> 8
        };
        // Interleaved: L0, R0, L1, R1.
        assert!((read(0) - 4_194_304).abs() < 64, "left {}", read(0));
        assert!((read(3) - 2_097_152).abs() < 64, "right {}", read(3));
        assert!((read(6) + 4_194_304).abs() < 64, "left {}", read(6));
    }

    /// Writes a short WAV and checks that read() reproduces it byte for byte.
    fn write_wav(dir: &Path, kind: SampleKind) -> PathBuf {
        let path = dir.join(format!("tone-{}.wav", kind.as_str()));
        let spec = hound::WavSpec {
            channels: 2,
            sample_rate: 48_000,
            bits_per_sample: kind.bit_depth().unwrap_or(16) as u16,
            sample_format: if kind.is_float() {
                hound::SampleFormat::Float
            } else {
                hound::SampleFormat::Int
            },
        };
        let mut w = hound::WavWriter::create(&path, spec).expect("wav");
        for frame in 0..256u32 {
            let v = (frame as f32 * 0.05).sin();
            match kind {
                SampleKind::S16 => {
                    w.write_sample((v * 32_767.0) as i16).expect("sample");
                    w.write_sample((v * 32_767.0) as i16).expect("sample");
                }
                SampleKind::S24 | SampleKind::S32 => {
                    w.write_sample((v * 8_388_607.0) as i32).expect("sample");
                    w.write_sample((v * 8_388_607.0) as i32).expect("sample");
                }
                SampleKind::F32 => {
                    w.write_sample(v).expect("sample");
                    w.write_sample(v).expect("sample");
                }
                _ => unreachable!(),
            }
        }
        w.finalize().expect("finalize");
        path
    }

    #[test]
    fn reports_measured_quality_from_header() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = write_wav(dir.path(), SampleKind::S24);
        let src = FileTrackSource::open(&path).expect("open");
        let q = src.quality();
        assert_eq!(q.codec, Codec::Pcm);
        assert_eq!(q.sample_kind, SampleKind::S24);
        assert_eq!(q.sample_rate, 48_000);
        assert_eq!(q.channels, ChannelLayout::Stereo);
        assert!(q.is_lossless());
        assert!(!q.is_high_res());
    }

    #[test]
    fn reads_all_samples() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = write_wav(dir.path(), SampleKind::S16);
        let mut src = FileTrackSource::open(&path).expect("open");
        let mut out = vec![0u8; 4096];
        let mut total = 0;
        loop {
            let n = src.read(&mut out).expect("read");
            if n == 0 {
                break;
            }
            total += n;
        }
        // 256 frames * 2 channels * 2 bytes.
        assert_eq!(total, 1024);
        assert!(src.is_exhausted());
    }

    #[test]
    fn seek_replays_from_start() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = write_wav(dir.path(), SampleKind::S16);
        let mut src = FileTrackSource::open(&path).expect("open");
        let mut first = [0u8; 16];
        src.read(&mut first).expect("read");
        src.seek(Duration::ZERO).expect("seek");
        let mut again = [0u8; 16];
        src.read(&mut again).expect("read");
        assert_eq!(first, again);
    }

    #[test]
    fn rejects_garbage() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("junk.bin");
        std::fs::write(&path, b"not audio at all").expect("write");
        assert!(FileTrackSource::open(&path).is_err());
    }

    #[test]
    fn implausible_container_rate_falls_back_to_the_matching_hint() {
        let hint = SourceHint {
            codec: Codec::Alac,
            sample_kind: SampleKind::S24,
            sample_rate: 192_000,
            channels: ChannelLayout::Stereo,
        };
        // Apple's Hi-Res ALAC init has a placeholder 1 Hz in the sample entry.
        assert_eq!(resolve_sample_rate(Some(1), Some(hint)), 192_000);
        assert_eq!(resolve_sample_rate(Some(0), Some(hint)), 192_000);
        assert_eq!(resolve_sample_rate(None, Some(hint)), 192_000);
        // A valid container value still wins over the hint.
        assert_eq!(resolve_sample_rate(Some(44_100), Some(hint)), 44_100);
        assert_eq!(resolve_sample_rate(Some(1), None), 44_100);
    }
}
