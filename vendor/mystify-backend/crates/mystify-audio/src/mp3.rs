//! A pull-driven MPEG-1 Layer III stream for Cast. The caller sets the pace
//! by requesting one frame at a time.

use crate::eq::{Biquad, State};
use crate::StreamDecoder;
use rusty_mp3::encode::lametag::{frames_for, ENCODER_DELAY};
use rusty_mp3::{encoder_header, Error, Mp3Encoder, Mp3EncoderConfig};

const KBPS: u32 = 192;
const SAMPLES: usize = 1152; // per channel in one MPEG-1 audio frame

/// Transcodes the current track on demand using a bounded PCM buffer.
pub struct Mp3Stream {
    source: StreamDecoder,
    encoder: Mp3Encoder,
    rate: u32,
    bytes: Option<u64>,
    offset: usize,
    skip_tag: bool,
    convert: Option<Convert>,
}

impl Mp3Stream {
    pub fn new(source: StreamDecoder) -> Result<Self, String> {
        let rate = match source.rate {
            32_000 | 44_100 | 48_000 => source.rate,
            11_025 | 22_050 | 88_200 | 176_400 => 44_100,
            _ => 48_000,
        };
        let header =
            encoder_header(rate, source.channels.min(2) as u16, KBPS).map_err(|e| e.to_string())?;
        let bytes = source.exact_frames().and_then(|frames| {
            let count = frames
                .checked_mul(rate as u64)?
                .div_ceil(source.rate as u64);
            frames_for(count, ENCODER_DELAY, SAMPLES).checked_mul(header.frame_size() as u64)
        });
        let convert =
            (source.rate != rate || source.channels > 2).then(|| Convert::new(&source, rate));
        Ok(Self {
            offset: if convert.is_some() {
                source.channels
            } else {
                0
            },
            source,
            encoder: Mp3Encoder::new(Mp3EncoderConfig {
                bitrate_kbps: KBPS,
                vbr_quality: None,
            }),
            rate,
            bytes,
            skip_tag: true,
            convert,
        })
    }

    /// Total bytes of CBR audio, including the encoder's final padded frames,
    /// when the source declares an exact sample count.
    pub fn byte_len(&self) -> Option<u64> {
        self.bytes
    }

    /// Sample rate after any conversion to an MPEG-1 rate.
    pub fn sample_rate(&self) -> u32 {
        self.rate
    }

    /// Multichannel sources are mixed down to stereo before encoding.
    pub fn channel_count(&self) -> u16 {
        self.source.channel_count().min(2) as u16
    }

    /// Pull a complete MP3 audio frame, including any tail left at EOF.
    pub fn next_frame(&mut self) -> Result<Option<Vec<u8>>, String> {
        loop {
            match self.encoder.next_packet() {
                // Packet zero is an Info placeholder meant to be rewritten at
                // EOF. Sending its zero counts would confuse some receivers.
                Ok(_) if self.skip_tag => self.skip_tag = false,
                Ok(frame) => return Ok(Some(frame)),
                Err(Error::Again) => self.feed()?,
                Err(Error::Eof) => return Ok(None),
                Err(e) => return Err(e.to_string()),
            }
        }
    }

    fn feed(&mut self) -> Result<(), String> {
        let source = &mut self.source;
        let mut eof = false;
        if self.offset == source.samples().len() {
            eof = !source.advance()?;
            self.offset = 0;
        }
        let channels = source.channels;
        let input = &source.samples()[self.offset..];
        let pcm = if let Some(convert) = &mut self.convert {
            convert.buffer.clear();
            if eof {
                // Hold the final source sample through its remaining duration.
                convert.push(convert.previous, channels, source.rate, self.rate);
            } else {
                for frame in input.chunks_exact(channels) {
                    let next = convert.sample(frame);
                    convert.push(next, channels, source.rate, self.rate);
                    self.offset += channels;
                    if convert.buffer.len() >= SAMPLES * channels.min(2) {
                        break;
                    }
                }
            }
            &convert.buffer[..]
        } else if eof {
            &[]
        } else {
            // The common mono/stereo path reads directly from Symphonia.
            let take = input.len().min(SAMPLES * channels);
            self.offset += take;
            &input[..take]
        };
        if !pcm.is_empty() {
            self.encoder
                .push_pcm_f32(pcm, channels.min(2) as u16, self.rate)
                .map_err(|e| e.to_string())?;
        }
        if eof {
            self.encoder.finish();
        }
        Ok(())
    }
}

/// Carry a sample and the fractional source position across decoder packets.
struct Convert {
    previous: [f32; 2],
    phase: u64,
    buffer: Vec<f32>,
    lowpass: Vec<(Biquad, [State; 2])>,
}

impl Convert {
    fn new(source: &StreamDecoder, rate: u32) -> Self {
        let mut lowpass = Vec::new();
        if source.rate > rate {
            // Eighth-order Butterworth at 80% of the new Nyquist frequency.
            // Filter before decimation so ultrasonics don't fold into the music.
            for i in 0..4 {
                let q = 0.5 / ((2 * i + 1) as f32 * std::f32::consts::PI / 16.).cos();
                let filter = Biquad::lowpass(source.rate as f32, rate as f32 * 0.4, q);
                lowpass.push((filter, [State::default(); 2]));
            }
        }
        let mut convert = Self {
            previous: [0.; 2],
            phase: 0,
            buffer: Vec::with_capacity(SAMPLES * 2),
            lowpass,
        };
        convert.previous = convert.sample(&source.samples()[..source.channels]);
        convert
    }

    fn sample(&mut self, frame: &[f32]) -> [f32; 2] {
        let mut pair = stereo(frame);
        for (i, sample) in pair.iter_mut().take(frame.len()).enumerate() {
            let mut x = *sample as f64;
            for (filter, state) in &mut self.lowpass {
                x = state[i].run(*filter, x);
            }
            *sample = x as f32;
        }
        pair
    }

    fn push(&mut self, next: [f32; 2], channels: usize, from: u32, to: u32) {
        while self.phase < to as u64 {
            let frac = self.phase as f32 / to as f32;
            for (&a, b) in self.previous.iter().zip(next).take(channels) {
                self.buffer.push(a + (b - a) * frac);
            }
            self.phase += from as u64;
        }
        self.phase -= to as u64;
        self.previous = next;
    }
}

fn stereo(frame: &[f32]) -> [f32; 2] {
    let left = frame[0];
    let right = frame.get(1).copied().unwrap_or(left);
    if frame.len() <= 2 {
        return [left, right];
    }
    // Retain the centre and surround channels in the stereo mix.
    let rest = frame[2..].iter().sum::<f32>() / (frame.len() - 2) as f32;
    [(left + rest) * 0.5, (right + rest) * 0.5]
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{decode_file_bytes, playback::clicks::wav, GrowingAudio};
    use std::io::Cursor;

    fn encode(source: StreamDecoder) -> Vec<u8> {
        assert!(!source.is_mp3());
        let mut mp3 = Mp3Stream::new(source).unwrap();
        let expected = mp3.byte_len().expect("sample count known at open");
        let mut bytes = Vec::new();
        while let Some(frame) = mp3.next_frame().unwrap() {
            assert_eq!(frame[..2], [0xff, 0xfb]); // MPEG-1 Layer III
            assert_eq!(frame[2] >> 4, 11); // 192 kbps
            let rate = [44_100, 48_000, 32_000][usize::from((frame[2] >> 2) & 3)];
            assert_eq!(mp3.sample_rate(), rate);
            assert_eq!(mp3.channel_count(), if frame[3] >> 6 == 3 { 1 } else { 2 });
            bytes.extend(frame);
        }
        assert_eq!(bytes.len() as u64, expected);
        assert!(mp3.next_frame().unwrap().is_none());
        bytes
    }

    #[test]
    fn cbr_length_and_audio_survive_packet_boundaries_and_rate_changes() {
        for (rate, channels, output_rate) in [
            (44_100, 2, 44_100),
            (48_000, 1, 48_000),
            (32_000, 2, 32_000),
            (22_050, 1, 44_100),
            (96_000, 4, 48_000),
            (37_777, 2, 48_000),
        ] {
            let frames = 5_123;
            let tone = (0..frames).flat_map(|i| {
                // In the multichannel case only the centre has a signal.
                let sample = (i as f32 * 0.1).sin() * 0.7;
                (0..channels).map(move |c| if channels <= 2 || c == 2 { sample } else { 0. })
            });
            let bytes = encode(wav(rate, channels, tone));
            let output = decode_file_bytes(bytes, "mp3").unwrap();
            assert_eq!(output.channels, channels.min(2));
            assert_eq!(output.sample_rate, output_rate);
            let count = (frames * output_rate).div_ceil(rate);
            // With no Info tag the decoder keeps the 528 + 529 samples
            // of priming and the complete final frame.
            assert_eq!(
                output.samples.len() / output.channels as usize,
                (count as usize + 1057).div_ceil(SAMPLES) * SAMPLES
            );
            assert!(output.samples.iter().any(|x| x.abs() > 0.1));
        }
    }

    #[test]
    fn downsampling_keeps_16_khz_and_rejects_its_32_khz_alias() {
        let rms = |frequency: f32| {
            let step = std::f32::consts::TAU * frequency / 96_000.;
            let tone = (0..16_384).map(|i| 0.7 * (i as f32 * step).sin());
            let bytes = encode(wav(96_000, 1, tone));
            let audio = decode_file_bytes(bytes, "mp3").unwrap();
            let steady = &audio.samples[2048..8192];
            (steady.iter().map(|x| x * x).sum::<f32>() / steady.len() as f32).sqrt()
        };
        let audible = rms(16_000.);
        assert!(audible > 0.35, "16 kHz attenuated to {audible}");
        let alias = rms(32_000.);
        assert!(
            alias < audible * 0.01,
            "32 kHz folded into 16 kHz at {alias}"
        );
    }

    #[test]
    fn even_a_one_sample_file_flushes_and_the_codec_detects_mp3() {
        let bytes = encode(wav(44_100, 1, std::iter::once(0.5)));
        assert_eq!(bytes.len(), 2 * 626);
        assert!(StreamDecoder::open(Box::new(Cursor::new(bytes)), "wav")
            .unwrap()
            .is_mp3());
    }

    #[test]
    fn compressed_sources_report_the_right_length() {
        for source in [
            &include_bytes!("../testdata/sweep.flac")[..],
            &include_bytes!("../testdata/sweep.ogg")[..],
            &include_bytes!("loud.ogg")[..],
        ] {
            encode(StreamDecoder::open(Box::new(Cursor::new(source)), "").unwrap());
        }
    }

    #[test]
    fn a_partial_download_plays_then_reports_the_read_error() {
        let audio = GrowingAudio::in_memory();
        let source = include_bytes!("../testdata/sweep.ogg");
        audio.push(&source[..source.len() / 2]).unwrap();
        audio.fail("interrupted");
        let mut mp3 = Mp3Stream::new(StreamDecoder::growing(audio).unwrap()).unwrap();
        assert_eq!(mp3.byte_len(), None);
        assert!(mp3.next_frame().unwrap().is_some());
        loop {
            match mp3.next_frame() {
                Ok(Some(_)) => continue,
                Ok(None) => panic!("download failure treated as EOF"),
                Err(e) => {
                    assert!(e.contains("interrupted"), "{e}");
                    break;
                }
            }
        }
    }
}
