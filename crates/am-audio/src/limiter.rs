//! The last step before the device: peaks that would not fit are lowered
//! smoothly instead of being cut. It knows the volume, so what the volume
//! already makes fit is left alone.
//!
//! It looks a few milliseconds ahead, so the sound comes out that much later;
//! when nothing changes the sound it steps aside and the samples are exact.

use std::collections::VecDeque;

/// How far it looks ahead, in seconds.
const AHEAD: f32 = 0.005;
/// How long the gain stays down after a peak, longer than a wave of the
/// deepest bass, so that it does not follow the wave itself.
const HOLD: f32 = 0.030;
/// How long it takes to come back.
const RELEASE: f32 = 0.160;
/// How long it takes to step in or aside.
const ENTER: f32 = 0.010;
/// The highest point allowed, -0.2 dB.
const CEILING: f32 = 0.977;

#[derive(Default)]
pub(crate) struct Limiter {
    channels: usize,
    rate: u32,
    ahead: usize,
    window: usize,
    /// The frames that wait, as a ring.
    line: Vec<f32>,
    /// The gains of the last steps, whose average is the one used.
    gains: Vec<f64>,
    sum: f64,
    at: usize,
    /// The smallest gain asked by the frames of the window, and when.
    least: VecDeque<(u64, f64)>,
    clock: u64,
    gain: f64,
    back: f64,
    /// The last samples of each channel, to find the peaks between them.
    last: Vec<[f32; 3]>,
    /// Frames of real sound still in the line.
    waiting: usize,
    /// Frames since it was wanted, and how much of it is heard.
    since: usize,
    part: f32,
    /// The lowest gain since it was last read.
    pub lowest: f32,
}

impl Limiter {
    fn reset(&mut self, channels: usize, rate: u32) {
        let frames = |seconds: f32| (seconds * rate as f32).ceil().max(1.0) as usize;
        self.channels = channels;
        self.rate = rate;
        self.ahead = frames(AHEAD);
        self.window = self.ahead + frames(HOLD) + 4;
        self.line.clear();
        self.line.resize(self.ahead * channels, 0.0);
        self.gains.clear();
        self.gains.resize(self.ahead, 1.0);
        self.sum = self.ahead as f64;
        self.at = 0;
        self.least.clear();
        self.least.reserve(self.window + 2);
        self.clock = 0;
        self.gain = 1.0;
        self.back = 1.0 - (-1.0 / (f64::from(RELEASE) * f64::from(rate.max(1)))).exp();
        self.last.clear();
        self.last.resize(channels, [0.0; 3]);
        self.waiting = 0;
        self.since = 0;
        self.part = 0.0;
        self.lowest = 1.0;
    }

    /// The gain for the frame that leaves, given the peak of the one coming in.
    fn step(&mut self, peak: f32, most: f32) -> f64 {
        let asked = if peak > most {
            f64::from(most / peak)
        } else {
            1.0
        };
        while self.least.back().is_some_and(|(_, gain)| *gain >= asked) {
            self.least.pop_back();
        }
        self.least.push_back((self.clock, asked));
        let window = self.window as u64;
        while self
            .least
            .front()
            .is_some_and(|(at, _)| at + window <= self.clock)
        {
            self.least.pop_front();
        }
        self.clock += 1;
        let least = self.least.front().map_or(1.0, |(_, gain)| *gain);
        self.gain = if least < self.gain {
            least
        } else {
            let next = self.gain + (least - self.gain) * self.back;
            if least - next < 1e-6 {
                least
            } else {
                next
            }
        };
        self.sum += self.gain - self.gains[self.at];
        self.gains[self.at] = self.gain;
        (self.sum / self.ahead as f64).min(1.0)
    }

    /// Changes the `got` frames at the beginning of `sound`, made of 32 bit
    /// floats, to stay below what `volume` lets through. When the sound is over
    /// what waits follows it, as far as there is room; returns the frames.
    pub fn apply(
        &mut self,
        sound: &mut [u8],
        got: usize,
        (channels, rate): (usize, u32),
        volume: f32,
        wanted: bool,
    ) -> usize {
        let width = channels * 4;
        if width == 0 || (!wanted && self.part == 0.0 && self.since == 0) {
            return got;
        }
        if self.channels != channels || self.rate != rate || self.line.is_empty() {
            self.reset(channels, rate);
        }
        let most = CEILING / volume.max(1e-3);
        let room = (sound.len() / width).saturating_sub(got);
        let extra = if self.part > 0.0 {
            self.waiting.min(room)
        } else {
            0
        };
        let change = 1.0 / (ENTER * rate.max(1) as f32);
        for (index, frame) in sound.chunks_exact_mut(width).take(got + extra).enumerate() {
            if index >= got {
                frame.fill(0);
                self.waiting -= 1;
            } else {
                self.waiting = (self.waiting + 1).min(self.ahead);
            }
            let mut peak = 0f32;
            for (bytes, last) in frame.chunks_exact(4).zip(&mut self.last) {
                let x = f32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]);
                let [a, b, c] = *last;
                // Halfway between the two samples before this one.
                let between = (9.0 * (b + c) - a - x) / 16.0;
                peak = peak.max(x.abs()).max(between.abs());
                *last = [b, c, x];
            }
            let gain = self.step(peak, most) as f32;
            // The line is first filled, then heard more and more.
            self.since += 1;
            let goal = if wanted { 1.0 } else { 0.0 };
            if self.since > self.ahead {
                self.part += (goal - self.part).clamp(-change, change);
            }
            if self.part > 0.0 {
                self.lowest = self.lowest.min(gain);
            }
            let start = self.at * channels;
            for (bytes, held) in frame.chunks_exact_mut(4).zip(&mut self.line[start..]) {
                let x = f32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]);
                let late = std::mem::replace(held, x) * gain;
                let out = if self.part >= 1.0 {
                    late
                } else {
                    x + (late - x) * self.part
                };
                bytes.copy_from_slice(&out.to_le_bytes());
            }
            self.at = (self.at + 1) % self.ahead;
        }
        if !wanted && self.part == 0.0 && got > 0 {
            self.reset(channels, rate);
        }
        got + extra
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const RATE: u32 = 48_000;

    fn bytes(sound: &[f32]) -> Vec<u8> {
        sound.iter().flat_map(|x| x.to_le_bytes()).collect()
    }

    fn floats(sound: &[u8]) -> Vec<f32> {
        sound
            .chunks_exact(4)
            .map(|b| f32::from_le_bytes([b[0], b[1], b[2], b[3]]))
            .collect()
    }

    fn sine(hertz: f32, height: f32, frames: usize) -> Vec<f32> {
        (0..frames)
            .map(|i| (std::f32::consts::TAU * hertz * i as f32 / RATE as f32).sin() * height)
            .collect()
    }

    fn run(limiter: &mut Limiter, sound: &[f32], volume: f32, wanted: bool) -> Vec<f32> {
        let mut out = bytes(sound);
        for piece in out.chunks_mut(480 * 4) {
            let frames = piece.len() / 4;
            assert_eq!(
                limiter.apply(piece, frames, (1, RATE), volume, wanted),
                frames
            );
        }
        floats(&out)
    }

    #[test]
    fn nothing_goes_over_and_the_wave_keeps_its_shape() {
        let mut limiter = Limiter::default();
        let out = run(&mut limiter, &sine(50.0, 3.0, 96_000), 1.0, true);
        let settled = &out[24_000..];
        let most = settled.iter().fold(0f32, |most, x| most.max(x.abs()));
        assert!(most <= CEILING + 1e-4 && most > 0.95, "{most}");
        // A cut wave is square: its power would be far above that of a sine.
        let power = settled.iter().map(|x| x * x).sum::<f32>() / settled.len() as f32;
        assert!((power / (most * most / 2.0) - 1.0).abs() < 0.02, "{power}");
        // A sudden hit too.
        let mut hit = vec![0.1; 4_800];
        hit[3_000..3_010].fill(-6.0);
        let out = run(&mut Limiter::default(), &hit, 1.0, true);
        assert!(out[2_000..].iter().all(|x| x.abs() <= CEILING + 1e-4));
    }

    #[test]
    fn what_the_volume_makes_fit_is_left_alone() {
        let mut limiter = Limiter::default();
        let sound = sine(50.0, 3.0, 9_600);
        let out = run(&mut limiter, &sound, 0.3, true);
        let late = limiter.ahead;
        for at in 2_000..9_600 {
            assert!((out[at] - sound[at - late]).abs() < 1e-5);
        }
        assert_eq!(limiter.lowest, 1.0);
    }

    #[test]
    fn it_steps_in_and_aside_without_a_noise() {
        let mut limiter = Limiter::default();
        let sound = sine(100.0, 0.5, 14_400);
        let mut out = run(&mut limiter, &sound[..4_800], 1.0, false);
        assert_eq!(out, sound[..4_800]);
        out.extend(run(&mut limiter, &sound[4_800..9_600], 1.0, true));
        out.extend(run(&mut limiter, &sound[9_600..], 1.0, false));
        assert_eq!(out[12_000..], sound[12_000..]);
        let steps = out.windows(2).map(|w| (w[1] - w[0]).abs());
        assert!(steps.fold(0f32, f32::max) < 0.012);
    }

    #[test]
    fn the_end_of_the_sound_is_not_lost() {
        let mut limiter = Limiter::default();
        run(&mut limiter, &[0.5; 4_800], 1.0, true);
        let mut rest = bytes(&[0.0; 1_000]);
        let left = limiter.apply(&mut rest, 0, (1, RATE), 1.0, true);
        assert_eq!(left, limiter.ahead);
        assert!(floats(&rest)[..left].iter().all(|x| (x - 0.5).abs() < 1e-5));
        assert_eq!(limiter.apply(&mut rest, 0, (1, RATE), 1.0, true), 0);
    }
}
