//! How loud five bands of the music are right now, for the bars that move
//! beside the song being played. Reads what goes to the device and changes none
//! of it: the output stays bit-perfect.

use std::f32::consts::TAU;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::Arc;

use am_core::SampleKind;

pub const BANDS: usize = 5;

/// Centre of each band in hertz: kick, bass, voices, presence, cymbals.
const CENTRES: [f32; BANDS] = [80.0, 240.0, 750.0, 2200.0, 6500.0];
/// Seconds an envelope takes to fall to about a third.
const RELEASE: f32 = 0.08;
/// How fast a band forgets its loudest moment, in dB a second. The bars are
/// measured against it, so quiet songs move as much as loud ones.
const FORGET: f32 = 2.0;
/// Below the loudest moment by this many dB, a bar is at rest.
const RANGE: f32 = 22.0;
/// A band never counts anything quieter than this as loud: silence is still.
const QUIETEST_PEAK: f32 = -48.0;

/// The latest levels, shared between the audio callback and the interface.
#[derive(Debug, Default)]
pub struct Levels([AtomicU32; BANDS], AtomicU32);

impl Levels {
    /// From 0, at rest, to 1, as loud as the band has been lately.
    pub fn get(&self) -> [f32; BANDS] {
        std::array::from_fn(|band| f32::from_bits(self.0[band].load(Ordering::Relaxed)))
    }

    /// How much the limiter is lowering the sound, in dB.
    pub fn held(&self) -> f32 {
        f32::from_bits(self.1.load(Ordering::Relaxed))
    }

    /// Notes the lowest gain of a piece that lasts so many seconds.
    pub(crate) fn hold(&self, gain: f32, seconds: f32) {
        let down = -20.0 * gain.clamp(1e-3, 1.0).log10();
        let held = (self.held() - 12.0 * seconds).max(down).max(0.0);
        self.1.store(held.to_bits(), Ordering::Relaxed);
    }
}

/// A band-pass filter and the envelope of what it lets through.
#[derive(Clone, Copy, Default)]
struct Band {
    b0: f32,
    a1: f32,
    a2: f32,
    z1: f32,
    z2: f32,
    envelope: f32,
    peak: f32,
}

impl Band {
    fn new(centre: f32, rate: f32) -> Self {
        // The usual biquad with a peak of 0 dB; Q of about an octave and a half.
        let w = TAU * (centre / rate).min(0.45);
        let alpha = w.sin() / (2.0 * 0.9);
        let a0 = 1.0 + alpha;
        Self {
            b0: alpha / a0,
            a1: -2.0 * w.cos() / a0,
            a2: (1.0 - alpha) / a0,
            peak: QUIETEST_PEAK,
            ..Self::default()
        }
    }

    fn step(&mut self, x: f32, fall: f32) {
        let y = self.b0 * x + self.z1;
        self.z1 = self.z2 - self.a1 * y;
        self.z2 = -self.b0 * x - self.a2 * y;
        self.envelope = y.abs().max(self.envelope * fall);
    }

    fn level(&mut self, seconds: f32) -> f32 {
        let loud = 20.0 * self.envelope.max(1e-6).log10();
        self.peak = (self.peak - FORGET * seconds).max(loud).max(QUIETEST_PEAK);
        ((loud - self.peak + RANGE) / RANGE).clamp(0.0, 1.0)
    }
}

/// Follows the audio. It allocates nothing, since it runs in the callback.
pub struct Meter {
    levels: Arc<Levels>,
    bands: [Band; BANDS],
    rate: u32,
    fall: f32,
}

impl Meter {
    pub fn new(levels: Arc<Levels>) -> Self {
        Self {
            levels,
            bands: [Band::default(); BANDS],
            rate: 0,
            fall: 0.0,
        }
    }

    /// Reads interleaved `audio` on its way to the device.
    pub fn follow(&mut self, audio: &[u8], kind: SampleKind, channels: usize, rate: u32) {
        let width = kind.bytes();
        let frame = width * channels;
        if frame == 0 || rate == 0 || audio.len() < frame {
            return;
        }
        if rate != self.rate {
            self.rate = rate;
            self.fall = (-1.0 / (RELEASE * rate as f32)).exp();
            self.bands = CENTRES.map(|centre| Band::new(centre, rate as f32));
        }
        for frame in audio.chunks_exact(frame) {
            let sum: f32 = frame
                .chunks_exact(width)
                .take(2)
                .map(|sample| am_output::fmt::to_f32(sample, kind))
                .sum();
            // Filters fed on exact silence end in denormals, which are slow.
            let x = sum / channels.min(2) as f32 + 1e-12;
            for band in &mut self.bands {
                band.step(x, self.fall);
            }
        }
        let seconds = (audio.len() / frame) as f32 / rate as f32;
        for (band, level) in self.bands.iter_mut().zip(&self.levels.0) {
            level.store(band.level(seconds).to_bits(), Ordering::Relaxed);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const RATE: u32 = 48_000;

    /// Stereo 16 bit audio in pieces of 10 ms, as a device asks for it.
    fn play(meter: &mut Meter, seconds: f32, wave: impl Fn(f32) -> f32) {
        let samples: Vec<u8> = (0..(seconds * RATE as f32) as usize)
            .flat_map(|index| {
                let sample = (wave(index as f32 / RATE as f32) * 32_000.0) as i16;
                let [low, high] = sample.to_le_bytes();
                [low, high, low, high]
            })
            .collect();
        for piece in samples.chunks(480 * 4) {
            meter.follow(piece, SampleKind::S16, 2, RATE);
        }
    }

    fn tone(hertz: f32) -> impl Fn(f32) -> f32 {
        move |t| 0.6 * (TAU * hertz * t).sin()
    }

    #[test]
    fn each_bar_follows_its_own_part_of_the_sound() {
        for (band, centre) in CENTRES.into_iter().enumerate() {
            let mut meter = Meter::new(Arc::default());
            // Everything first, so that every band knows what loud is.
            play(&mut meter, 0.5, |t| {
                CENTRES.iter().map(|c| 0.2 * (TAU * c * t).sin()).sum()
            });
            play(&mut meter, 0.5, move |t| 0.2 * (TAU * centre * t).sin());
            let levels = meter.levels.get();
            for (other, level) in levels.into_iter().enumerate() {
                assert!(other == band || level < levels[band], "{band}: {levels:?}");
            }
            assert!(levels[band] > 0.7, "{band}: {levels:?}");
        }
    }

    #[test]
    fn silence_brings_the_bars_to_rest() {
        let mut meter = Meter::new(Arc::default());
        play(&mut meter, 0.5, tone(750.0));
        assert!(meter.levels.get()[2] > 0.9);
        play(&mut meter, 0.5, |_| 0.0);
        assert_eq!(meter.levels.get(), [0.0; BANDS]);
    }

    #[test]
    fn a_beat_is_seen_and_a_quiet_song_moves_as_much() {
        for volume in [1.0, 0.1] {
            let mut meter = Meter::new(Arc::default());
            let kick = |t: f32| volume * 0.8 * (TAU * 80.0 * t).sin();
            play(&mut meter, 0.1, kick);
            let hit = meter.levels.get()[0];
            play(&mut meter, 0.25, |_| 0.0);
            let rest = meter.levels.get()[0];
            assert!(hit > 0.9 && rest < 0.2, "{volume}: {hit} {rest}");
        }
    }
}
