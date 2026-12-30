//! Rate conversion for the shared path.
//!
//! Needed whenever the device runs at a rate different from the source — which is the
//! norm in shared mode, because the OS mix format belongs to the OS, not to us.
//! Exclusive mode never uses this module: the device is opened at the source rate.
//!
//! The kernel is a Blackman-windowed sinc with linear interpolation between
//! fractional positions, normalised per output sample. That is a real anti-imaging /
//! anti-aliasing filter, not a drop-and-duplicate resampler, so 4x upsampling does not
//! fold the image back into the audible band.

use am_core::SampleKind;

/// Taps per side of the kernel.
pub(crate) const HALF: usize = 24;
const TAPS: usize = HALF * 2;
/// Fractional positions the kernel is worked out for. Between two of them it is
/// interpolated, with an error below that of 16 bit samples.
const PHASES: usize = 1024;

/// Streaming resampler over interleaved `f32` samples.
pub struct Resampler {
    ratio: f64,
    /// The ratio the kernel was worked out for.
    shaped: f64,
    /// The kernel at each fractional position, one after the other.
    kernel: Vec<[f32; TAPS]>,
    channels: usize,
    /// Interleaved history, in source frames.
    history: Vec<f32>,
    /// Fractional read position, in frames, relative to `history`.
    position: f64,
    /// Fractional source frames still to request for the next callbacks, plus the
    /// initial look-ahead needed by the kernel.
    input_credit: f64,
}

/// Source frames requested up front to satisfy the kernel's look-ahead window.
const INPUT_LOOKAHEAD: usize = HALF * 2 + 16;

impl Resampler {
    pub fn new(src_rate: u32, dst_rate: u32, channels: u8) -> Self {
        Self::at(f64::from(src_rate) / f64::from(dst_rate.max(1)), channels)
    }

    /// Reads so many source frames for each one it gives.
    pub(crate) fn at(ratio: f64, channels: u8) -> Self {
        let channels = usize::from(channels.max(1));
        Self {
            ratio,
            shaped: ratio,
            kernel: kernel(ratio).collect(),
            channels,
            // Reserve enough for the kernel context and ordinary device callbacks so
            // the realtime callback does not grow this Vec during playback.
            history: Vec::with_capacity((INPUT_LOOKAHEAD + 8_192) * channels),
            position: HALF as f64,
            input_credit: INPUT_LOOKAHEAD as f64,
        }
    }

    /// Whether conversion is a no-op.
    pub fn is_identity(&self) -> bool {
        (self.ratio - 1.0).abs() < 1e-9
    }

    /// Goes towards another ratio, a step at each call, so that the pitch bends
    /// like that of a turntable instead of jumping.
    pub(crate) fn approach(&mut self, ratio: f64) {
        self.ratio += (ratio - self.ratio) * 0.3;
        if (self.ratio / ratio - 1.0).abs() < 1e-4 {
            self.ratio = ratio;
        }
        // What the kernel cuts depends on it only when it is above 1. Working it
        // out takes long, so not at every small step.
        let cut = |ratio: f64| ratio.max(1.0);
        let apart = (cut(self.ratio) / cut(self.shaped) - 1.0).abs();
        if apart > 0.03 || (self.ratio == ratio && apart > 1e-6) {
            self.shaped = self.ratio;
            for (row, new) in self.kernel.iter_mut().zip(kernel(self.ratio)) {
                *row = new;
            }
        }
    }

    pub(crate) fn ratio(&self) -> f64 {
        self.ratio
    }

    /// Source frames to pull for `output_frames` device frames.
    ///
    /// The fractional remainder is carried between callbacks so the resampler consumes
    /// exactly its ratio on average instead of accumulating look-ahead every callback
    /// (which used to grow the history for the whole playback).
    pub(crate) fn input_frames_to_pull(&mut self, output_frames: usize) -> usize {
        let wanted = output_frames as f64 * self.ratio;
        // However long the source was late, only what is about to be heard is
        // missing, and the look-ahead.
        self.input_credit = (self.input_credit + wanted).min(wanted + INPUT_LOOKAHEAD as f64);
        let frames = self.input_credit.floor() as usize;
        self.input_credit -= frames as f64;
        frames
    }

    /// Returns source frames that could not be pulled from the deck this callback.
    pub(crate) fn refund_input(&mut self, missing: usize) {
        self.input_credit += missing as f64;
    }

    /// Source frames currently buffered (past context plus look-ahead).
    #[cfg(test)]
    pub(crate) fn history_frames(&self) -> usize {
        self.history.len() / self.channels
    }

    /// Appends source frames.
    pub fn push(&mut self, bytes: &[u8], kind: SampleKind) {
        let width = kind.bytes();
        self.history.reserve(bytes.len() / width);
        for sample in bytes.chunks_exact(width) {
            self.history.push(am_output::fmt::to_f32(sample, kind));
        }
    }

    /// Writes up to `frames` device frames; returns how many were produced.
    pub fn produce(&mut self, out: &mut [u8], frames: usize, kind: SampleKind) -> usize {
        let width = kind.bytes();
        let available = self.history.len() / self.channels;
        let mut produced = 0usize;

        while produced < frames {
            let base = self.position.floor() as usize;
            if base + HALF + 1 > available {
                break;
            }
            let phase = (self.position - base as f64) * PHASES as f64;
            let row = (phase as usize).min(PHASES - 1);
            let part = (phase - row as f64) as f32;
            let (low, high) = (&self.kernel[row], &self.kernel[row + 1]);
            let start = (base + 1 - HALF) * self.channels;
            let around = &self.history[start..start + TAPS * self.channels];

            for channel in 0..self.channels {
                let samples = around[channel..].iter().step_by(self.channels);
                let value = samples
                    .zip(low.iter().zip(high))
                    .map(|(sample, (low, high))| sample * (low + (high - low) * part))
                    .sum::<f32>();
                let (encoded, _) = am_output::fmt::encode_f32(value, kind);
                let at = (produced * self.channels + channel) * width;
                out[at..at + width].copy_from_slice(&encoded[..width]);
            }
            produced += 1;
            self.position += self.ratio;
        }

        // Drop history that is now behind the kernel window.
        let keep_from = base_keep(self.position);
        if keep_from > 0 {
            let samples = keep_from * self.channels;
            if samples <= self.history.len() {
                self.history.drain(..samples);
                self.position -= keep_from as f64;
            }
        }
        produced
    }
}

/// The weights of the samples around each fractional position, which add up to
/// one.
fn kernel(ratio: f64) -> impl Iterator<Item = [f32; TAPS]> {
    use std::f64::consts::PI;
    // Cutoff is relative to the source Nyquist: full band when upsampling, and
    // src/dst when downsampling so the extra band is filtered instead of aliased.
    let scale = (1.0 / ratio).min(1.0);
    let weights = move |phase: usize| {
        let frac = phase as f64 / PHASES as f64;
        let row: [f64; TAPS] = std::array::from_fn(|tap| {
            // Distance of this tap from the fractional read point.
            let z = (tap as f64 - (HALF as f64 - 1.0) - frac) * scale;
            let sinc = if z.abs() < 1e-9 {
                1.0
            } else {
                (PI * z).sin() / (PI * z)
            };
            let t = tap as f64 / (TAPS - 1) as f64;
            sinc * (0.42 - 0.5 * (2.0 * PI * t).cos() + 0.08 * (4.0 * PI * t).cos())
        });
        let sum: f64 = row.iter().sum();
        row.map(|weight| (weight / sum) as f32)
    };
    (0..=PHASES).map(weights)
}

/// Frames that can be discarded while keeping `HALF` frames of context.
fn base_keep(position: f64) -> usize {
    let base = position.floor() as usize;
    base.saturating_sub(HALF)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tone(freq: f32, len: usize, rate: u32) -> Vec<u8> {
        let mut out = Vec::with_capacity(len * 4);
        for i in 0..len {
            let v = (2.0 * std::f32::consts::PI * freq * i as f32 / rate as f32).sin() * 0.5;
            out.extend_from_slice(&v.to_le_bytes());
        }
        out
    }

    fn estimate_freq(bytes: &[u8], rate: u32) -> f32 {
        let values: Vec<f32> = bytes
            .as_chunks::<4>()
            .0
            .iter()
            .map(|c| f32::from_le_bytes([c[0], c[1], c[2], c[3]]))
            .collect();
        let crossings = values
            .windows(2)
            .filter(|w| w[0] <= 0.0 && w[1] > 0.0)
            .count();
        crossings as f32 * rate as f32 / values.len() as f32
    }

    #[test]
    fn identity_ratio_reports_itself() {
        assert!(Resampler::new(48_000, 48_000, 2).is_identity());
        assert!(!Resampler::new(48_000, 192_000, 2).is_identity());
    }

    #[test]
    fn upsamples_to_the_right_length_and_pitch() {
        let input = tone(440.0, 4_800, 48_000);
        let mut resampler = Resampler::new(48_000, 192_000, 1);
        resampler.push(&input, SampleKind::F32);
        let mut out = vec![0u8; 4_800 * 4 * 4];
        let produced = resampler.produce(&mut out, 4_800 * 4, SampleKind::F32);
        // The kernel needs HALF frames of context on both sides, so a tail of a few
        // dozen frames is expected to be short.
        assert!(produced >= 4_800 * 4 - 256, "produced {produced}");
        out.truncate(produced * 4);
        let freq = estimate_freq(&out, 192_000);
        assert!((freq - 440.0).abs() < 15.0, "estimated {freq}");
    }

    #[test]
    fn downsamples_a_low_tone_intact() {
        let input = tone(300.0, 19_200, 192_000);
        let mut resampler = Resampler::new(192_000, 48_000, 1);
        resampler.push(&input, SampleKind::F32);
        let mut out = vec![0u8; 4_800 * 4];
        let produced = resampler.produce(&mut out, 4_800, SampleKind::F32);
        assert!(produced >= 4_800 - 64, "produced {produced}");
        out.truncate(produced * 4);
        let freq = estimate_freq(&out, 48_000);
        assert!((freq - 300.0).abs() < 12.0, "estimated {freq}");
    }

    #[test]
    fn stereo_channels_stay_independent() {
        let mut input = Vec::new();
        for _ in 0..2_000 {
            input.extend_from_slice(&0.5f32.to_le_bytes());
            input.extend_from_slice(&(-0.5f32).to_le_bytes());
        }
        let mut resampler = Resampler::new(48_000, 96_000, 2);
        resampler.push(&input, SampleKind::F32);
        let mut out = vec![0u8; 4_000 * 8];
        let produced = resampler.produce(&mut out, 4_000, SampleKind::F32);
        assert!(produced > 3_900);
        let left = f32::from_le_bytes([
            out[400 * 8],
            out[400 * 8 + 1],
            out[400 * 8 + 2],
            out[400 * 8 + 3],
        ]);
        let right = f32::from_le_bytes([
            out[400 * 8 + 4],
            out[400 * 8 + 5],
            out[400 * 8 + 6],
            out[400 * 8 + 7],
        ]);
        assert!((left - 0.5).abs() < 0.02, "left {left}");
        assert!((right + 0.5).abs() < 0.02, "right {right}");
    }

    #[test]
    fn short_input_produces_nothing_until_warm() {
        let mut resampler = Resampler::new(48_000, 192_000, 1);
        resampler.push(&tone(440.0, 4, 48_000), SampleKind::F32);
        let mut out = vec![0u8; 64];
        assert_eq!(resampler.produce(&mut out, 16, SampleKind::F32), 0);
    }

    #[test]
    fn input_scheduler_keeps_history_bounded_across_callback_sizes() {
        let patterns = [
            (44_100, 48_000),
            (192_000, 48_000),
            (8_000, 48_000),
            (48_000, 44_100),
        ];
        let sizes = [480usize, 512, 960, 1024, 2048];
        for (src, dst) in patterns {
            let channels = 2usize;
            let mut resampler = Resampler::new(src, dst, 2);
            for (index, requested) in sizes.iter().copied().cycle().take(500).enumerate() {
                let needed = resampler.input_frames_to_pull(requested);
                let input = vec![0u8; needed * channels * 4];
                resampler.push(&input, SampleKind::F32);
                let mut output = vec![0u8; requested * channels * 4];
                let produced = resampler.produce(&mut output, requested, SampleKind::F32);
                assert_eq!(
                    produced, requested,
                    "{src}->{dst} callback {index} produced {produced} of {requested}"
                );
                let history = resampler.history_frames();
                assert!(
                    history <= 512,
                    "{src}->{dst} retained {history} source frames"
                );
            }
        }
    }

    #[test]
    fn a_source_that_was_late_is_not_asked_for_all_it_owes() {
        let mut resampler = Resampler::new(48_000, 48_000, 1);
        let usual = 480 + INPUT_LOOKAHEAD;
        for _ in 0..1_000 {
            let needed = resampler.input_frames_to_pull(480);
            assert!(needed <= usual, "{needed}");
            resampler.refund_input(needed);
        }
        // And then it goes on without a gap.
        let mut out = vec![0u8; 480 * 4];
        for _ in 0..100 {
            let needed = resampler.input_frames_to_pull(480);
            resampler.push(&vec![0u8; needed * 4], SampleKind::F32);
            assert_eq!(resampler.produce(&mut out, 480, SampleKind::F32), 480);
        }
        assert!(resampler.history_frames() <= 512);
    }

    #[test]
    fn chunked_resampling_is_sample_identical_to_a_single_pass() {
        let src_rate = 44_100u32;
        let dst_rate = 192_000u32;
        let total_source = 1_000_000usize;
        let source: Vec<u8> = (0..total_source)
            .flat_map(|index| {
                let value = (2.0 * std::f32::consts::PI * 440.0 * index as f32 / src_rate as f32)
                    .sin()
                    * 0.5;
                value.to_le_bytes()
            })
            .collect();
        let sizes = [480usize, 512, 1024, 2048, 960];
        let callbacks = 1_000usize;

        let mut streaming = Resampler::new(src_rate, dst_rate, 1);
        let mut cursor = 0usize;
        let mut streamed = Vec::new();
        for (index, frames) in sizes.iter().copied().cycle().take(callbacks).enumerate() {
            let needed = streaming.input_frames_to_pull(frames);
            assert!(
                cursor + needed <= total_source,
                "source exhausted at callback {index}"
            );
            streaming.push(&source[cursor * 4..(cursor + needed) * 4], SampleKind::F32);
            cursor += needed;
            let mut out = vec![0u8; frames * 4];
            let produced = streaming.produce(&mut out, frames, SampleKind::F32);
            assert_eq!(produced, frames);
            streamed.extend_from_slice(&out);
        }

        let mut reference = Resampler::new(src_rate, dst_rate, 1);
        reference.push(&source[..cursor * 4], SampleKind::F32);
        let mut expected = vec![0u8; streamed.len()];
        let produced = reference.produce(&mut expected, streamed.len() / 4, SampleKind::F32);
        assert_eq!(produced, streamed.len() / 4);
        let decode = |bytes: &[u8]| f32::from_le_bytes(bytes.try_into().expect("f32"));
        let mut max_difference = 0f32;
        let mut max_step = 0f32;
        let mut previous: Option<f32> = None;
        for (left, right) in streamed
            .as_chunks::<4>()
            .0
            .iter()
            .zip(expected.as_chunks::<4>().0)
        {
            let value = decode(left);
            let expected_value = decode(right);
            max_difference = max_difference.max((value - expected_value).abs());
            if let Some(previous) = previous {
                max_step = max_step.max((value - previous).abs());
            }
            previous = Some(value);
        }
        assert!(
            max_difference < 1e-3,
            "chunking changed a sample by {max_difference}"
        );
        assert!(
            max_step < 0.05,
            "a discontinuity of {max_step} appeared in the resampled tone"
        );
    }
}
