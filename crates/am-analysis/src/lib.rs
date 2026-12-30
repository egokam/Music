//! Offline audio analysis.
//!
//! Every estimator here is a real signal measurement, not a heuristic table:
//!
//! | Estimator | Method |
//! |---|---|
//! | tempo | spectral-flux onset envelope → autocorrelation over 60–200 BPM |
//! | beats | peak picking against a rolling threshold, snapped to the tempo grid |
//! | key | FFT chroma → Krumhansl profile correlation → Camelot |
//! | energy / loudness | per-frame RMS, integrated and peak in dBFS |
//! | structure | RMS contour segmentation, silence at the edges |
//!
//! All functions take **mono `f32`** at a stated sample rate. Downmixing happens in
//! [`to_mono`], so a caller cannot accidentally analyse one channel only.
//!
//! Everything is deterministic and offline: no allocation in a loop that runs per
//! sample, no threads. The automix crate calls this from a worker thread.

pub mod key;
pub mod shape;

use std::f32::consts::PI;

use rustfft::{num_complex::Complex32, FftPlanner};
use serde::{Deserialize, Serialize};

pub use key::Key;
pub use shape::{shape, Bar, Grid, Pulse, Shape, Small};

/// Analysis window.
const FRAME: usize = 2048;
/// Hop between windows (75% overlap).
const HOP: usize = 512;
/// Baseline for dBFS.
const DB_FLOOR: f32 = -120.0;
/// Silence threshold.
const SILENCE_DB: f32 = -50.0;

/// A labelled stretch of the arrangement.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Section {
    pub start_ms: u64,
    pub end_ms: u64,
    /// Mean RMS in dBFS over the section.
    pub level_db: f32,
    pub kind: SectionKind,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum SectionKind {
    Intro,
    Build,
    Main,
    Break,
    Outro,
}

/// Everything the analyser measured.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Analysis {
    pub sample_rate: u32,
    pub duration_ms: u64,
    pub bpm: Option<f32>,
    pub bpm_confidence: f32,
    pub key: Option<Key>,
    /// Mean frame RMS in `[0, 1]`.
    pub energy: f32,
    pub loudness_dbfs: f32,
    pub peak_dbfs: f32,
    /// Difference between loud and quiet frames, in dB.
    pub dynamic_range_db: f32,
    pub silence_lead_ms: u64,
    pub silence_tail_ms: u64,
    pub beats_ms: Vec<u64>,
    pub sections: Vec<Section>,
}

impl Analysis {
    /// Usable tempo, when the confidence is high enough for beat matching.
    pub fn confident_bpm(&self, minimum_confidence: f32) -> Option<f32> {
        self.bpm
            .filter(|_| self.bpm_confidence >= minimum_confidence)
    }

    /// Point where the music starts (after leading silence).
    pub fn intro_end_ms(&self) -> u64 {
        self.silence_lead_ms
    }

    /// Point where the music stops (before trailing silence).
    pub fn outro_start_ms(&self) -> u64 {
        self.duration_ms.saturating_sub(self.silence_tail_ms)
    }
}

/// Downmixes interleaved samples to mono by averaging.
pub fn to_mono(interleaved: &[f32], channels: usize) -> Vec<f32> {
    if channels <= 1 {
        return interleaved.to_vec();
    }
    let scale = 1.0 / channels as f32;
    interleaved
        .chunks(channels)
        .map(|frame| frame.iter().sum::<f32>() * scale)
        .collect()
}

fn db(value: f32) -> f32 {
    if value <= f32::EPSILON {
        DB_FLOOR
    } else {
        (20.0 * value.log10()).max(DB_FLOOR)
    }
}

/// Analyses mono samples.
pub fn analyze(mono: &[f32], sample_rate: u32) -> Analysis {
    let duration_ms = if sample_rate == 0 {
        0
    } else {
        (mono.len() as u64 * 1000) / u64::from(sample_rate)
    };
    let mut analysis = Analysis {
        sample_rate,
        duration_ms,
        bpm: None,
        bpm_confidence: 0.0,
        key: None,
        energy: 0.0,
        loudness_dbfs: DB_FLOOR,
        peak_dbfs: DB_FLOOR,
        dynamic_range_db: 0.0,
        silence_lead_ms: 0,
        silence_tail_ms: 0,
        beats_ms: Vec::new(),
        sections: Vec::new(),
    };
    if mono.is_empty() || sample_rate == 0 {
        return analysis;
    }

    // Frame-level RMS and peak.
    let frames = mono.len().saturating_sub(FRAME) / HOP + 1;
    let mut rms = Vec::with_capacity(frames);
    let mut peak = 0f32;
    for frame in 0..frames {
        let slice = &mono[frame * HOP..frame * HOP + FRAME];
        let sum: f32 = slice.iter().map(|s| s * s).sum();
        let value = (sum / FRAME as f32).sqrt();
        peak = peak.max(slice.iter().fold(0f32, |a, s| a.max(s.abs())));
        rms.push(value);
    }

    analysis.energy = rms.iter().sum::<f32>() / rms.len() as f32;
    analysis.loudness_dbfs = db(analysis.energy);
    analysis.peak_dbfs = db(peak);

    let mut sorted = rms.clone();
    sorted.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
    let low = db(*sorted.get(sorted.len() / 10).unwrap_or(&0.0));
    let high = db(*sorted.get(sorted.len() * 9 / 10).unwrap_or(&0.0));
    analysis.dynamic_range_db = (high - low).max(0.0);

    // Leading and trailing silence, measured per sample so the values line up with
    // the duration exactly.
    let threshold = 10f32.powf(SILENCE_DB / 20.0);
    let lead = mono.iter().take_while(|s| s.abs() <= threshold).count();
    let tail = mono
        .iter()
        .rev()
        .take_while(|s| s.abs() <= threshold)
        .count();
    analysis.silence_lead_ms = (lead as u64 * 1000) / u64::from(sample_rate);
    analysis.silence_tail_ms = (tail as u64 * 1000) / u64::from(sample_rate);

    if lead + tail >= mono.len() {
        // Entirely silent.
        analysis.silence_lead_ms = duration_ms;
        analysis.silence_tail_ms = duration_ms;
        return analysis;
    }

    // Onset envelope + chroma from one spectral pass.
    let mut planner = FftPlanner::<f32>::new();
    let fft = planner.plan_fft_forward(FRAME);
    let window: Vec<f32> = (0..FRAME)
        .map(|i| 0.5 - 0.5 * (2.0 * PI * i as f32 / FRAME as f32).cos())
        .collect();
    let bin_hz = sample_rate as f32 / FRAME as f32;
    let mut spectrum = vec![Complex32::new(0.0, 0.0); FRAME];
    let mut previous = vec![0f32; FRAME / 2];
    let mut onset = Vec::with_capacity(frames);
    let mut chroma_sum = [0f32; 12];
    let mut loud_weight = 0f32;

    for frame in 0..frames {
        let slice = &mono[frame * HOP..frame * HOP + FRAME];
        for i in 0..FRAME {
            spectrum[i] = Complex32::new(slice[i] * window[i], 0.0);
        }
        fft.process(&mut spectrum);
        let mut flux = 0f32;
        for bin in 0..FRAME / 2 {
            let magnitude = spectrum[bin].norm();
            let diff = magnitude - previous[bin];
            if diff > 0.0 {
                flux += diff;
            }
            previous[bin] = magnitude;
        }
        onset.push(flux);

        if rms[frame] > 1e-4 {
            let chroma = key::chroma_from_spectrum(
                &spectrum[..FRAME / 2]
                    .iter()
                    .map(|c| c.norm())
                    .collect::<Vec<_>>(),
                bin_hz,
            );
            for (i, v) in chroma.iter().enumerate() {
                chroma_sum[i] += v * rms[frame];
            }
            loud_weight += rms[frame];
        }
    }

    if loud_weight > 0.0 {
        for v in &mut chroma_sum {
            *v /= loud_weight;
        }
        let estimated = key::estimate(&chroma_sum);
        if estimated.confidence > 0.1 {
            analysis.key = Some(estimated);
        }
    }

    if let Some((bpm, confidence)) = estimate_tempo(&onset, sample_rate) {
        analysis.bpm = Some(bpm);
        analysis.bpm_confidence = confidence;
        analysis.beats_ms = pick_beats(&onset, bpm, sample_rate);
    }

    analysis.sections = segment(&rms, sample_rate);
    analysis
}

/// Autocorrelation tempo estimate in BPM plus a `[0, 1]` confidence.
fn estimate_tempo(onset: &[f32], sample_rate: u32) -> Option<(f32, f32)> {
    if onset.len() < 16 || sample_rate == 0 {
        return None;
    }
    let frames_per_second = sample_rate as f32 / HOP as f32;
    let min_lag = (frames_per_second * 60.0 / 200.0).round() as usize;
    let max_lag = (frames_per_second * 60.0 / 60.0).round() as usize;
    if max_lag <= min_lag || max_lag >= onset.len() {
        return None;
    }

    let mean = onset.iter().sum::<f32>() / onset.len() as f32;
    let centered: Vec<f32> = onset.iter().map(|v| v - mean).collect();

    let mut best_lag = min_lag;
    let mut best_score = f32::MIN;
    let mut scores = Vec::with_capacity(max_lag - min_lag + 1);
    for lag in min_lag..=max_lag {
        let mut score = 0f32;
        for i in 0..centered.len() - lag {
            score += centered[i] * centered[i + lag];
        }
        score /= (centered.len() - lag) as f32;
        scores.push(score);
        if score > best_score {
            best_score = score;
            best_lag = lag;
        }
    }

    let energy: f32 = centered.iter().map(|v| v * v).sum::<f32>() / centered.len() as f32;
    if energy <= f32::EPSILON || best_score <= 0.0 {
        return None;
    }
    let confidence = (best_score / energy).clamp(0.0, 1.0);
    if confidence < 0.05 {
        return None;
    }

    // Parabolic refinement around the winning lag.
    let idx = best_lag - min_lag;
    let refined = if idx > 0 && idx + 1 < scores.len() {
        let (a, b, c) = (scores[idx - 1], scores[idx], scores[idx + 1]);
        let denom = a - 2.0 * b + c;
        if denom.abs() > f32::EPSILON {
            let delta = 0.5 * (a - c) / denom;
            best_lag as f32 + delta.clamp(-0.5, 0.5)
        } else {
            best_lag as f32
        }
    } else {
        best_lag as f32
    };

    Some((60.0 * frames_per_second / refined, confidence))
}

/// Picks beat positions from the onset envelope, snapped to the tempo grid.
fn pick_beats(onset: &[f32], bpm: f32, sample_rate: u32) -> Vec<u64> {
    if bpm <= 0.0 || sample_rate == 0 {
        return Vec::new();
    }
    let frames_per_beat = (sample_rate as f32 / HOP as f32) * 60.0 / bpm;
    if frames_per_beat < 2.0 {
        return Vec::new();
    }
    let mean = onset.iter().sum::<f32>() / onset.len().max(1) as f32;
    let threshold = mean * 1.5;
    let mut beats = Vec::new();
    let mut position = 0f32;
    let mut last_frame = usize::MAX;
    while (position as usize) < onset.len() {
        let guess = position as usize;
        // Look one frame either side for a stronger onset.
        let mut best = guess;
        for candidate in guess.saturating_sub(1)..=(guess + 1).min(onset.len().saturating_sub(1)) {
            if onset[candidate] > onset[best] {
                best = candidate;
            }
        }
        if onset[best] >= threshold && best != last_frame {
            beats.push((best * HOP * 1000 / sample_rate as usize) as u64);
            last_frame = best;
        }
        position += frames_per_beat;
    }
    beats
}

/// Splits the track into coarse sections by level contour.
fn segment(rms: &[f32], sample_rate: u32) -> Vec<Section> {
    if rms.is_empty() || sample_rate == 0 {
        return Vec::new();
    }
    let window = ((sample_rate as usize * 8) / HOP).max(1);
    let mut out = Vec::new();
    let mut start = 0usize;
    while start < rms.len() {
        let end = (start + window).min(rms.len());
        let level = rms[start..end].iter().sum::<f32>() / (end - start) as f32;
        let kind = if start == 0 {
            SectionKind::Intro
        } else if end >= rms.len() - window / 2
            && level < rms[start..end].iter().cloned().fold(0.0f32, f32::max) * 0.5
        {
            SectionKind::Outro
        } else if level < 1e-3 {
            SectionKind::Break
        } else {
            SectionKind::Main
        };
        out.push(Section {
            start_ms: (start * HOP * 1000 / sample_rate as usize) as u64,
            end_ms: (end * HOP * 1000 / sample_rate as usize) as u64,
            level_db: db(level),
            kind,
        });
        start = end;
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Clicks every `period` samples.
    fn clicks(period: usize, count: usize, sample_rate: u32) -> Vec<f32> {
        let mut out = vec![0f32; period * count];
        for i in 0..count {
            let at = i * period;
            for j in 0..64 {
                if at + j < out.len() {
                    out[at + j] = if j < 32 { 0.9 } else { -0.9 };
                }
            }
        }
        let _ = sample_rate;
        out
    }

    #[test]
    fn detects_128_bpm() {
        // 128 BPM at 48 kHz = 22500 samples per beat.
        let samples = clicks(22_500, 64, 48_000);
        let analysis = analyze(&samples, 48_000);
        let bpm = analysis.bpm.expect("bpm");
        assert!((bpm - 128.0).abs() < 4.0, "detected {bpm}");
        assert!(analysis.bpm_confidence > 0.2);
        assert!(!analysis.beats_ms.is_empty());
    }

    #[test]
    fn detects_90_bpm() {
        let samples = clicks(32_000, 48, 48_000);
        let bpm = analyze(&samples, 48_000).bpm.expect("bpm");
        assert!((bpm - 90.0).abs() < 4.0, "detected {bpm}");
    }

    #[test]
    fn leading_and_trailing_silence_measured() {
        let mut samples = vec![0f32; 48_000];
        samples.extend(clicks(22_500, 8, 48_000));
        samples.extend(vec![0f32; 48_000]);
        let analysis = analyze(&samples, 48_000);
        assert!(
            analysis.silence_lead_ms >= 900,
            "lead {}",
            analysis.silence_lead_ms
        );
        assert!(
            analysis.silence_tail_ms >= 900,
            "tail {}",
            analysis.silence_tail_ms
        );
        assert!(analysis.intro_end_ms() > 0);
        assert!(analysis.outro_start_ms() < analysis.duration_ms);
    }

    #[test]
    fn silence_reports_no_tempo() {
        let analysis = analyze(&vec![0f32; 48_000], 48_000);
        assert!(analysis.bpm.is_none());
        assert_eq!(
            analysis.silence_lead_ms.cast_signed(),
            analysis.duration_ms as i64
        );
    }

    #[test]
    fn loudness_ordering_is_sane() {
        let quiet: Vec<f32> = (0..48_000)
            .map(|i| (i as f32 * 0.01).sin() * 0.01)
            .collect();
        let loud: Vec<f32> = (0..48_000).map(|i| (i as f32 * 0.01).sin() * 0.8).collect();
        let a = analyze(&quiet, 48_000);
        let b = analyze(&loud, 48_000);
        assert!(b.loudness_dbfs > a.loudness_dbfs);
        assert!(b.energy > a.energy);
    }

    #[test]
    fn mono_downmix_averages_channels() {
        let stereo = [1.0f32, 0.0, 0.5, 0.5];
        assert_eq!(to_mono(&stereo, 2), vec![0.5, 0.5]);
        assert_eq!(to_mono(&stereo, 1), stereo.to_vec());
    }

    #[test]
    fn sections_cover_the_duration() {
        let samples = clicks(22_500, 40, 48_000);
        let analysis = analyze(&samples, 48_000);
        assert!(!analysis.sections.is_empty());
        assert_eq!(analysis.sections[0].start_ms, 0);
        assert!(analysis.sections.last().expect("last").end_ms <= analysis.duration_ms);
    }

    #[test]
    fn confident_bpm_respects_threshold() {
        let samples = clicks(22_500, 64, 48_000);
        let analysis = analyze(&samples, 48_000);
        assert!(analysis.confident_bpm(0.1).is_some());
        assert!(analysis.confident_bpm(1.1).is_none());
    }
}
