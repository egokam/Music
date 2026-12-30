//! What is done to the sound of a song on its way out: the equalizer of the
//! listener, the same loudness for every song, and what a song asks for itself.
//!
//! It is applied to the samples being handed to the device, so a change is heard
//! at once. With nothing to do the samples are not touched.

use std::sync::Arc;
use std::time::Duration;

use am_core::equalizer::{Point, PointKind, MOST_POINTS};
use am_core::SourceQuality;

use crate::error::Result;
use crate::source::TrackSource;

pub const BANDS: usize = 10;
/// The gain of each band, in dB.
pub type Gains = [f32; BANDS];
/// The middle of each band, in Hz.
pub const FREQUENCIES: [f32; BANDS] = [
    32.0, 64.0, 125.0, 250.0, 500.0, 1_000.0, 2_000.0, 4_000.0, 8_000.0, 16_000.0,
];
/// Most a band can be raised or lowered, in dB.
pub const MOST: f32 = 12.0;
/// The loudness every song is brought to, the one Apple uses.
const LEVEL: f32 = -16.0;
/// An octave wide, as far as the next band.
const Q: f32 = std::f32::consts::SQRT_2;
/// Seconds a change made by the listener takes, so that it makes no noise.
const GLIDE: f32 = 0.04;
const MOST_CHANNELS: usize = 8;

/// The presets of Apple Music, with the names its library uses.
pub const PRESETS: [(&str, Gains); 22] = [
    (
        "Acoustic",
        [5.0, 4.9, 3.95, 1.05, 2.15, 1.75, 3.5, 4.1, 3.55, 2.15],
    ),
    (
        "Bass Booster",
        [5.5, 4.25, 3.5, 2.5, 1.25, 0.0, 0.0, 0.0, 0.0, 0.0],
    ),
    (
        "Bass Reducer",
        [-5.5, -4.25, -3.5, -2.5, -1.25, 0.0, 0.0, 0.0, 0.0, 0.0],
    ),
    (
        "Classical",
        [4.75, 3.75, 3.0, 2.5, -1.5, -1.5, 0.0, 2.25, 3.25, 3.75],
    ),
    (
        "Dance",
        [3.57, 6.55, 4.99, 0.0, 1.92, 3.65, 5.15, 4.54, 3.59, 0.0],
    ),
    (
        "Deep",
        [4.95, 3.55, 1.75, 1.0, 2.85, 2.5, 1.45, -2.15, -3.55, -4.6],
    ),
    (
        "Electronic",
        [4.25, 3.8, 1.2, 0.0, -2.15, 2.25, 0.85, 1.25, 3.95, 4.8],
    ),
    ("Flat", [0.0; BANDS]),
    (
        "Hip-Hop",
        [5.0, 4.25, 1.5, 3.0, -1.0, -1.0, 1.5, -0.5, 2.0, 3.0],
    ),
    (
        "Jazz",
        [4.0, 3.0, 1.5, 2.25, -1.5, -1.5, 0.0, 1.5, 3.0, 3.75],
    ),
    (
        "Latin",
        [4.5, 3.0, 0.0, 0.0, -1.5, -1.5, -1.5, 0.0, 3.0, 4.5],
    ),
    (
        "Loudness",
        [6.0, 4.0, 0.0, 0.0, -2.0, 0.0, -1.0, -5.0, 5.0, 1.0],
    ),
    (
        "Lounge",
        [-3.0, -1.5, -0.5, 1.5, 4.0, 2.5, 0.0, -1.5, 2.0, 1.0],
    ),
    ("Piano", [3.0, 2.0, 0.0, 2.5, 3.0, 1.5, 3.5, 4.5, 3.0, 3.5]),
    (
        "Pop",
        [-1.5, -1.0, 0.0, 2.0, 4.0, 4.0, 2.0, 0.0, -1.0, -1.5],
    ),
    (
        "R&B",
        [2.62, 6.92, 5.65, 1.33, -2.19, -1.5, 2.32, 2.65, 3.0, 3.75],
    ),
    ("Rock", [5.0, 4.0, 3.0, 1.5, -0.5, -1.0, 0.5, 2.5, 3.5, 4.5]),
    (
        "Small Speakers",
        [5.5, 4.25, 3.5, 2.5, 1.25, 0.0, -1.25, -2.5, -3.5, -4.25],
    ),
    (
        "Spoken Word",
        [-3.46, -0.47, 0.0, 0.69, 3.46, 4.61, 4.84, 4.28, 2.54, 0.0],
    ),
    (
        "Treble Booster",
        [0.0, 0.0, 0.0, 0.0, 0.0, 1.25, 2.5, 3.5, 4.25, 5.5],
    ),
    (
        "Treble Reducer",
        [0.0, 0.0, 0.0, 0.0, 0.0, -1.25, -2.5, -3.5, -4.25, -5.5],
    ),
    (
        "Vocal Booster",
        [-1.5, -3.0, -3.0, 1.5, 3.75, 3.75, 3.0, 1.5, 0.0, -1.5],
    ),
];

/// The gains of a preset of Apple Music.
pub fn preset(name: &str) -> Option<Gains> {
    let known = PRESETS.iter().find(|preset| preset.0 == name);
    known.map(|preset| preset.1)
}

/// The sliders of the ten bands, or filters chosen one by one.
#[derive(Debug, Clone, PartialEq)]
pub enum Curve {
    Bands(Gains),
    Points(Arc<[Point]>),
}

impl Curve {
    /// The filters that make it, for a sound with so many samples a second.
    fn points(&self, rate: u32) -> ([Point; MOST_POINTS], usize) {
        let mut all = [Point::default(); MOST_POINTS];
        match self {
            Self::Bands(gains) => {
                for (point, gain) in all.iter_mut().zip(band_gains(gains, rate)) {
                    point.gain = gain;
                }
                for (point, frequency) in all.iter_mut().zip(FREQUENCIES) {
                    point.frequency = frequency;
                    point.q = Q;
                }
                (all, BANDS)
            }
            Self::Points(points) => {
                let count = points.len().min(MOST_POINTS);
                all[..count].copy_from_slice(&points[..count]);
                (all.map(Point::sane), count)
            }
        }
    }

    /// The same sound as filters that can be changed one by one.
    pub fn as_points(&self) -> Vec<Point> {
        let (points, count) = self.points(48_000);
        let round = |point: &Point| Point {
            gain: (point.gain * 10.0).round() / 10.0,
            ..*point
        };
        points[..count].iter().map(round).collect()
    }

    /// Its gain at each frequency, in dB.
    pub fn response(&self, rate: u32, frequencies: &[f32]) -> Vec<f32> {
        let (points, count) = self.points(rate);
        let filters: Vec<Filter> = points[..count]
            .iter()
            .filter_map(|point| Filter::of(point, rate))
            .collect();
        let turn = |hertz: f32| std::f64::consts::TAU * f64::from(hertz) / f64::from(rate.max(1));
        let sum = |hertz: &f32| filters.iter().map(|f| f.at(turn(*hertz))).sum::<f64>() as f32;
        frequencies.iter().map(sum).collect()
    }

    /// The most it raises, in dB, or 0 when it only lowers.
    pub fn highest(&self, rate: u32) -> f32 {
        let (points, count) = self.points(rate);
        let mut filters = [Filter::default(); MOST_POINTS];
        let mut used = 0;
        for filter in points[..count].iter().filter_map(|p| Filter::of(p, rate)) {
            filters[used] = filter;
            used += 1;
        }
        let top = f64::from(rate) * 0.49;
        let even = (0..160).map(|step| 20.0 * 1_000f64.powf(f64::from(step) / 159.0));
        let own = points[..count].iter().map(|p| f64::from(p.frequency));
        let at = |hertz: f64| {
            let turn = std::f64::consts::TAU * hertz / f64::from(rate.max(1));
            filters[..used].iter().map(|f| f.at(turn)).sum::<f64>()
        };
        even.chain(own)
            .filter(|f| *f < top)
            .map(at)
            .fold(0.0, f64::max) as f32
    }
}

/// Neighbouring bands add up: these gains make the sum pass through the ones
/// that were asked, so that a slider at +6 is heard as +6.
fn band_gains(asked: &Gains, rate: u32) -> Gains {
    let mut gains = *asked;
    if *asked == [0.0; BANDS] {
        return gains;
    }
    let turn =
        |band: usize| std::f64::consts::TAU * f64::from(FREQUENCIES[band]) / f64::from(rate.max(1));
    for _ in 0..40 {
        let filters: [Option<Filter>; BANDS] = std::array::from_fn(|band| {
            let point = Point {
                frequency: FREQUENCIES[band],
                gain: gains[band],
                q: Q,
                ..Point::default()
            };
            Filter::of(&point, rate)
        });
        let mut wrong = 0f32;
        for band in (0..BANDS).filter(|band| turn(*band) < 0.98 * std::f64::consts::PI) {
            let sum: f64 = filters.iter().flatten().map(|f| f.at(turn(band))).sum();
            let missing = asked[band].clamp(-MOST, MOST) - sum as f32;
            gains[band] = (gains[band] + missing).clamp(-Point::GAIN, Point::GAIN);
            wrong = wrong.max(missing.abs());
        }
        if wrong < 0.01 {
            break;
        }
    }
    gains
}

/// How the listener wants every song.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Tone {
    /// `None` when the equalizer is off.
    pub equalizer: Option<Curve>,
    /// Gain before the equalizer, in dB.
    pub preamp: f32,
    /// Lower everything as much as the equalizer raises most, so that nothing
    /// is left to the limiter.
    pub fit: bool,
    /// Every song as loud as the others.
    pub level: bool,
}

/// What one song asks for itself.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct Rules {
    /// From -100 to 100: half as loud, twice as loud.
    pub volume: i8,
    /// Instead of the one of the listener.
    pub equalizer: Option<Gains>,
    pub start: Option<Duration>,
    pub stop: Option<Duration>,
}

/// How loud a whole song is, as measured by who published it.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Loudness {
    pub lufs: f32,
    /// The highest point of the wave, in dB from the most there can be.
    pub peak: f32,
}

impl Loudness {
    /// Reads the loudness box (`ludt`, ISO 14496-12) that Apple puts in the
    /// header of its songs.
    pub fn in_header(header: &[u8]) -> Option<Self> {
        let at = header.windows(4).position(|name| name == b"tlou")?;
        let mut body = header.get(at + 4..)?;
        let mut take = |count: usize| {
            let (taken, rest) = body.split_at_checked(count)?;
            body = rest;
            Some(taken)
        };
        let version = take(4)?[0];
        if version >= 1 && take(1)?[0] & 0x3f == 0 {
            return None;
        }
        // The equalisation, then the downmix and the compression they are for.
        take(if version >= 1 { 3 } else { 2 })?;
        let peaks = take(3)?;
        let peak = |code: u16| (code != 0).then(|| 20.0 - f32::from(code) * 0.031_25);
        let sample = peak(u16::from(peaks[0]) << 4 | u16::from(peaks[1] >> 4));
        let real = peak(u16::from(peaks[1] & 15) << 8 | u16::from(peaks[2]));
        take(1)?;
        let count = take(1)?[0];
        for _ in 0..count {
            let measure = take(3)?;
            // The loudness of the whole programme.
            if measure[0] == 1 {
                return Some(Self {
                    lufs: -57.75 + f32::from(measure[1]) * 0.25,
                    peak: real.or(sample).unwrap_or(0.0),
                });
            }
        }
        None
    }

    /// From the tags other players write: the gain to reach -18 LUFS and the
    /// highest sample.
    pub fn from_replay_gain(gain: &str, peak: Option<&str>) -> Option<Self> {
        let number = |text: &str| -> Option<f32> {
            let text = text.trim().trim_end_matches(['d', 'D', 'b', 'B']);
            text.trim()
                .parse()
                .ok()
                .filter(|value: &f32| value.is_finite())
        };
        let peak = peak.and_then(number).filter(|peak| *peak > 0.0);
        Some(Self {
            lufs: -18.0 - number(gain)?,
            peak: peak.map_or(0.0, |peak| 20.0 * peak.log10()),
        })
    }

    /// The gain that brings the song to the common level. Quiet songs are not
    /// raised beyond what fits.
    fn gain(&self) -> f32 {
        let gain = LEVEL - self.lufs;
        gain.min((-self.peak).max(0.0)).clamp(-24.0, 12.0)
    }
}

#[derive(Clone, Copy, Default)]
struct Filter {
    b: [f64; 3],
    a: [f64; 2],
}

impl Filter {
    /// `None` when it does nothing.
    fn of(point: &Point, rate: u32) -> Option<Self> {
        let part = f64::from(point.frequency) / f64::from(rate.max(1));
        let still = point.kind.has_gain() && point.gain.abs() < 0.005;
        if !point.on || still || part >= 0.49 {
            return None;
        }
        let turn = part * std::f64::consts::TAU;
        let q = f64::from(point.q);
        // The square root of the gain.
        let height = 10f64.powf(f64::from(point.gain) / 40.0);
        let digital = Self::warped(point.kind, turn, q, height);
        Some(Self::matched(point.kind, turn, q, height).unwrap_or(digital))
    }

    /// The usual formulas (R. Bristow-Johnson), exact at their frequency but
    /// squeezed near the highest one there can be.
    fn warped(kind: PointKind, turn: f64, q: f64, height: f64) -> Self {
        let (sin, cos) = turn.sin_cos();
        let alpha = sin / (2.0 * q);
        let slope = 2.0 * height.sqrt() * alpha;
        let (up, down) = (height + 1.0, height - 1.0);
        let (b, a) = match kind {
            PointKind::Peak => (
                [1.0 + alpha * height, -2.0 * cos, 1.0 - alpha * height],
                [1.0 + alpha / height, -2.0 * cos, 1.0 - alpha / height],
            ),
            PointKind::LowShelf => (
                [
                    height * (up - down * cos + slope),
                    2.0 * height * (down - up * cos),
                    height * (up - down * cos - slope),
                ],
                [
                    up + down * cos + slope,
                    -2.0 * (down + up * cos),
                    up + down * cos - slope,
                ],
            ),
            PointKind::HighShelf => (
                [
                    height * (up + down * cos + slope),
                    -2.0 * height * (down + up * cos),
                    height * (up + down * cos - slope),
                ],
                [
                    up - down * cos + slope,
                    2.0 * (down - up * cos),
                    up - down * cos - slope,
                ],
            ),
            PointKind::LowPass => (
                [(1.0 - cos) / 2.0, 1.0 - cos, (1.0 - cos) / 2.0],
                [1.0 + alpha, -2.0 * cos, 1.0 - alpha],
            ),
            PointKind::HighPass => (
                [(1.0 + cos) / 2.0, -1.0 - cos, (1.0 + cos) / 2.0],
                [1.0 + alpha, -2.0 * cos, 1.0 - alpha],
            ),
            PointKind::Notch => (
                [1.0, -2.0 * cos, 1.0],
                [1.0 + alpha, -2.0 * cos, 1.0 - alpha],
            ),
        };
        Self {
            b: b.map(|x| x / a[0]),
            a: [a[1] / a[0], a[2] / a[0]],
        }
    }

    /// The square of the gain of the analog filter, `x` times its frequency.
    fn analog(kind: PointKind, x: f64, q: f64, height: f64) -> f64 {
        let power = |s0: f64, s1: f64, s2: f64| (s0 - s2 * x * x).powi(2) + (s1 * x).powi(2);
        let side = height.sqrt() / q;
        match kind {
            PointKind::LowShelf => {
                height * height * power(height, side, 1.0) / power(1.0, side, height)
            }
            PointKind::HighShelf => {
                height * height * power(1.0, side, height) / power(height, side, 1.0)
            }
            _ => power(1.0, height / q, 1.0) / power(1.0, 1.0 / (height * q), 1.0),
        }
    }

    /// The same gain as the analog filter up to the highest frequencies: the
    /// poles are its own, the rest is matched at three points (after M.
    /// Vicanek, "Matched Second Order Digital Filters").
    fn matched(kind: PointKind, turn: f64, q: f64, height: f64) -> Option<Self> {
        let (pole, damping) = match kind {
            PointKind::Peak => (turn, 1.0 / (2.0 * height * q)),
            PointKind::LowShelf => (turn / height.sqrt(), 1.0 / (2.0 * q)),
            PointKind::HighShelf => (turn * height.sqrt(), 1.0 / (2.0 * q)),
            _ => return None,
        };
        // A narrow shelf has bumps that three points do not follow.
        let bumpy = kind != PointKind::Peak && q > 1.0;
        if bumpy || pole > 0.95 * std::f64::consts::PI {
            return None;
        }
        let fall = (-damping * pole).exp();
        let a1 = if damping <= 1.0 {
            -2.0 * fall * ((1.0 - damping * damping).sqrt() * pole).cos()
        } else {
            let apart = (damping * damping - 1.0).sqrt() * pole;
            -((apart - damping * pole).exp() + (-apart - damping * pole).exp())
        };
        let a2 = fall * fall;
        let squares = [(1.0 + a1 + a2).powi(2), (1.0 - a1 + a2).powi(2), -4.0 * a2];
        let high = (turn / 2.0).sin().powi(2);
        let parts = [1.0 - high, high, 4.0 * high * (1.0 - high)];
        let below: f64 = squares.iter().zip(parts).map(|(a, part)| a * part).sum();
        let gain = |x: f64| Self::analog(kind, x, q, height);
        let first = squares[0] * gain(0.0);
        let last = squares[1] * gain(std::f64::consts::PI / turn);
        let middle = (below * gain(1.0) - first * parts[0] - last * parts[1]) / parts[2];
        let (first, last) = (first.sqrt(), last.sqrt());
        let half = (first + last) / 2.0;
        let root = half * half + middle;
        if root < 0.0 {
            return None;
        }
        let b0 = (half + root.sqrt()) / 2.0;
        Some(Self {
            b: [b0, (first - last) / 2.0, -middle / (4.0 * b0)],
            a: [a1, a2],
        })
    }

    /// Its gain at another point, in dB.
    fn at(&self, turn: f64) -> f64 {
        // With the sine of the half angle nothing is lost at low frequencies.
        let high = (turn / 2.0).sin().powi(2);
        let power = |c0: f64, c1: f64, c2: f64| {
            (c0 + c1 + c2).powi(2) - 4.0 * (c0 * c1 + c1 * c2 + 4.0 * c0 * c2) * high
                + 16.0 * c0 * c2 * high * high
        };
        let [b0, b1, b2] = self.b;
        let gain = power(b0, b1, b2) / power(1.0, self.a[0], self.a[1]);
        10.0 * gain.max(1e-12).log10()
    }
}

/// Everything done to the samples, with what each filter remembers.
#[derive(Clone)]
struct Chain {
    gain: f64,
    /// Every filter keeps its place, also when it does nothing.
    filters: [Option<Filter>; MOST_POINTS],
    count: usize,
    memory: [[[f64; 2]; MOST_CHANNELS]; MOST_POINTS],
}

impl Default for Chain {
    fn default() -> Self {
        Self {
            gain: 1.0,
            filters: [None; MOST_POINTS],
            count: 0,
            memory: [[[0.0; 2]; MOST_CHANNELS]; MOST_POINTS],
        }
    }
}

impl Chain {
    fn is_plain(&self) -> bool {
        self.gain == 1.0 && self.filters[..self.count].iter().all(Option::is_none)
    }

    fn pass(&mut self, sample: f64, channel: usize) -> f64 {
        let mut value = sample * self.gain;
        for (filter, memory) in self.filters[..self.count].iter().zip(&mut self.memory) {
            let Some(Filter { b, a }) = filter else {
                continue;
            };
            let [first, second] = memory[channel];
            let out = b[0] * value + first;
            memory[channel] = [
                b[1] * value - a[0] * out + second,
                b[2] * value - a[1] * out,
            ];
            value = out;
        }
        value
    }

    /// Numbers too small to be heard are slow to compute.
    fn settle(&mut self) {
        for value in self.memory[..self.count].iter_mut().flatten().flatten() {
            if value.abs() < 1e-30 {
                *value = 0.0;
            }
        }
    }
}

/// The tone of one song while it plays.
pub(crate) struct Voice {
    pub rules: Rules,
    loudness: Option<Loudness>,
    now: Option<Box<Chain>>,
    /// The one taking its place, and how much of it is heard.
    next: Box<Chain>,
    changing: bool,
    part: f64,
    step: f64,
    /// What the last chain was made from.
    asked: Option<(Tone, Rules)>,
    /// How long the first change takes, for a song that begins inside another.
    slowly: f32,
    rate: u32,
    scratch: Vec<u8>,
}

impl Voice {
    pub fn new(rules: Rules, loudness: Option<Loudness>) -> Self {
        Self {
            rules,
            loudness,
            now: None,
            next: Box::default(),
            changing: false,
            part: 0.0,
            step: 0.0,
            asked: None,
            slowly: 0.0,
            rate: 0,
            scratch: Vec::new(),
        }
    }

    /// Begins with the sound of `other` and takes its own in so many seconds.
    pub fn coming_from(mut self, other: &Self, seconds: f64) -> Self {
        self.now = if other.changing {
            Some(other.next.clone())
        } else {
            other.now.clone()
        };
        self.rate = other.rate;
        self.slowly = seconds as f32;
        self
    }

    /// Whether the samples are being changed.
    pub fn is_shaping(&self) -> bool {
        self.changing || self.now.as_ref().is_some_and(|now| !now.is_plain())
    }

    /// Makes the chain for `tone` in `next`.
    fn build(&mut self, tone: &Tone) {
        let own = self.rules.equalizer.map(Curve::Bands);
        let mut gain = if own.is_none() && tone.equalizer.is_some() {
            tone.preamp.clamp(-Point::GAIN, Point::GAIN)
        } else {
            0.0
        };
        let curve = own.or_else(|| tone.equalizer.clone());
        if let Some(curve) = curve.as_ref().filter(|_| tone.fit) {
            gain -= curve.highest(self.rate);
        }
        let level = self.loudness.filter(|_| tone.level);
        gain += level.map_or(0.0, |loudness| loudness.gain());
        let own = (1.0 + f64::from(self.rules.volume) / 100.0).max(0.001);
        let next = &mut *self.next;
        next.gain = own * 10f64.powf(f64::from(gain) / 20.0);
        next.count = 0;
        next.filters = [None; MOST_POINTS];
        if let Some(curve) = curve {
            let (points, count) = curve.points(self.rate);
            next.count = count;
            for (filter, point) in next.filters.iter_mut().zip(&points[..count]) {
                *filter = Filter::of(point, self.rate);
            }
        }
        // It goes on from where the other is, so that it needs no time to
        // begin.
        next.memory = Default::default();
        if let Some(now) = &self.now {
            for slot in 0..next.count.min(now.count) {
                if next.filters[slot].is_some() && now.filters[slot].is_some() {
                    next.memory[slot] = now.memory[slot];
                }
            }
        }
    }

    fn aim(&mut self, tone: &Tone) {
        let same = |asked: &(Tone, Rules)| asked.0 == *tone && asked.1 == self.rules;
        if self.asked.as_ref().is_some_and(same) {
            return;
        }
        let quick = 1.0 / (f64::from(GLIDE) * f64::from(self.rate.max(1)));
        if self.changing {
            // One change at a time: this one ends soon, then comes the next.
            self.step = self.step.max((1.0 - self.part) * quick);
            return;
        }
        self.asked = Some((tone.clone(), self.rules));
        self.build(tone);
        if self.now.is_none() {
            self.now = Some(self.next.clone());
            return;
        }
        let slowly = f64::from(std::mem::take(&mut self.slowly).max(GLIDE));
        self.step = 1.0 / (slowly * f64::from(self.rate.max(1)));
        self.part = 0.0;
        self.changing = true;
    }

    /// Room for so many bytes, to be given back to [`Voice::apply`].
    pub fn room(&mut self, bytes: usize) -> Vec<u8> {
        let mut room = std::mem::take(&mut self.scratch);
        room.resize(bytes, 0);
        room
    }

    /// Writes the whole frames of `sound` in `out` as 32 bit floats, which can
    /// go beyond the most a device takes: the limiter comes after.
    pub fn apply(
        &mut self,
        sound: Vec<u8>,
        length: usize,
        out: &mut [u8],
        quality: &SourceQuality,
        tone: &Tone,
    ) {
        let kind = quality.sample_kind;
        let channels = usize::from(quality.channels.count()).max(1);
        let samples = sound[..length].chunks_exact(kind.bytes());
        let pairs = samples.zip(out.chunks_exact_mut(4));
        if self.rate != quality.sample_rate {
            self.rate = quality.sample_rate;
            self.asked = None;
            self.now = None;
            self.changing = false;
        }
        if length > 0 {
            self.aim(tone);
        }
        let shaping = self.is_shaping() && channels <= MOST_CHANNELS;
        let Some(now) = self.now.as_mut().filter(|_| shaping) else {
            for (sample, slot) in pairs {
                slot.copy_from_slice(&am_output::fmt::to_f32(sample, kind).to_le_bytes());
            }
            self.scratch = sound;
            return;
        };
        for (index, (sample, slot)) in pairs.enumerate() {
            let channel = index % channels;
            if self.changing && channel == 0 {
                self.part += self.step;
                if self.part >= 1.0 {
                    std::mem::swap(now, &mut self.next);
                    self.changing = false;
                }
            }
            let sample = f64::from(am_output::fmt::to_f32(sample, kind));
            let mut value = now.pass(sample, channel);
            if self.changing {
                value += (self.next.pass(sample, channel) - value) * self.part;
            }
            slot.copy_from_slice(&(value as f32).to_le_bytes());
        }
        now.settle();
        self.next.settle();
        self.scratch = sound;
    }
}

/// A song that follows its own [`Rules`]: it ends where they say, and carries
/// the others to the engine.
pub struct Ruled {
    source: Box<dyn TrackSource>,
    rules: Rules,
    /// Bytes from the beginning of the song.
    at: u64,
    stop: Option<u64>,
}

impl Ruled {
    /// `source` itself when the song asks for nothing.
    pub fn over(source: Box<dyn TrackSource>, mut rules: Rules) -> Box<dyn TrackSource> {
        let length = source.duration();
        // Points outside the song, or in the wrong order, mean nothing.
        rules.stop = rules
            .stop
            .filter(|stop| length.is_none_or(|end| *stop < end));
        let end = rules.stop.or(length);
        rules.start = rules
            .start
            .filter(|start| end.is_none_or(|end| *start + Duration::from_secs(1) < end));
        if rules == Rules::default() {
            return source;
        }
        let mut ruled = Self {
            source,
            rules,
            at: 0,
            stop: None,
        };
        ruled.stop = rules.stop.map(|stop| ruled.byte_of(stop));
        Box::new(ruled)
    }

    fn byte_of(&self, time: Duration) -> u64 {
        let quality = self.source.quality();
        let width = quality.sample_kind.bytes() as u64 * u64::from(quality.channels.count());
        (time.as_secs_f64() * f64::from(quality.sample_rate)).round() as u64 * width
    }
}

impl TrackSource for Ruled {
    fn describe(&self) -> String {
        self.source.describe()
    }

    fn quality(&self) -> SourceQuality {
        self.source.quality()
    }

    fn duration(&self) -> Option<Duration> {
        self.rules.stop.or_else(|| self.source.duration())
    }

    fn read(&mut self, out: &mut [u8]) -> Result<usize> {
        let most = self.stop.map_or(out.len(), |stop| {
            usize::try_from(stop.saturating_sub(self.at))
                .map_or(out.len(), |left| left.min(out.len()))
        });
        if most == 0 {
            return Ok(0);
        }
        let read = self.source.read(&mut out[..most])?;
        self.at += read as u64;
        Ok(read)
    }

    fn seek(&mut self, to: Duration) -> Result<()> {
        self.source.seek(to)?;
        self.at = self.byte_of(to);
        Ok(())
    }

    fn is_exhausted(&self) -> bool {
        self.stop.is_some_and(|stop| self.at >= stop) || self.source.is_exhausted()
    }

    fn loudness(&self) -> Option<Loudness> {
        self.source.loudness()
    }

    fn rules(&self) -> Rules {
        self.rules
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use am_core::{ChannelLayout, Codec, SampleKind};

    fn quality(rate: u32) -> SourceQuality {
        SourceQuality::new(Codec::Alac, SampleKind::F32, rate, ChannelLayout::Mono)
    }

    fn wave(frequency: f32, rate: u32, seconds: f32, height: f32) -> Vec<u8> {
        (0..(rate as f32 * seconds) as usize)
            .flat_map(|i| {
                let turn = std::f32::consts::TAU * frequency * i as f32 / rate as f32;
                (turn.sin() * height).to_le_bytes()
            })
            .collect()
    }

    fn heard(voice: &mut Voice, sound: &[u8], rate: u32, tone: &Tone) -> Vec<u8> {
        let mut out = vec![0; sound.len()];
        voice.apply(sound.to_vec(), sound.len(), &mut out, &quality(rate), tone);
        out
    }

    /// How much louder the second half got, in dB.
    fn change(voice: &mut Voice, tone: &Tone, frequency: f32, rate: u32) -> f32 {
        let before = wave(frequency, rate, 1.0, 0.1);
        let after = heard(voice, &before, rate, tone);
        let power = |sound: &[u8]| -> f32 {
            sound[sound.len() / 2..]
                .chunks_exact(4)
                .map(|b| f32::from_le_bytes([b[0], b[1], b[2], b[3]]).powi(2))
                .sum()
        };
        10.0 * (power(&after) / power(&before)).log10()
    }

    fn with(curve: Curve) -> Tone {
        Tone {
            equalizer: Some(curve),
            ..Tone::default()
        }
    }

    #[test]
    fn nothing_to_do_changes_no_sample() {
        let sound: Vec<u8> = (0..252).collect();
        let mut voice = Voice::new(Rules::default(), None);
        let format =
            SourceQuality::new(Codec::Alac, SampleKind::S24, 192_000, ChannelLayout::Stereo);
        let tone = Tone {
            level: true,
            preamp: 5.0,
            ..Tone::default()
        };
        let mut out = vec![0; 84 * 4];
        voice.apply(sound.clone(), sound.len(), &mut out, &format, &tone);
        let back = out.chunks_exact(4).flat_map(|b| {
            let value = f32::from_le_bytes([b[0], b[1], b[2], b[3]]);
            let (bytes, length) = am_output::fmt::encode_f32(value, SampleKind::S24);
            bytes[..length].to_vec()
        });
        assert_eq!(back.collect::<Vec<u8>>(), sound);
        assert!(!voice.is_shaping());
    }

    #[test]
    fn raising_the_bass_raises_the_bass_and_nothing_else() {
        for rate in [44_100, 192_000] {
            let mut bands = [0.0; BANDS];
            (bands[0], bands[1]) = (12.0, 12.0);
            let tone = with(Curve::Bands(bands));
            let at = |hertz| change(&mut Voice::new(Rules::default(), None), &tone, hertz, rate);
            assert!((at(32.0) - 12.0).abs() < 0.2, "{}", at(32.0));
            assert!((at(64.0) - 12.0).abs() < 0.2, "{}", at(64.0));
            assert!(at(1_000.0).abs() < 0.2, "{}", at(1_000.0));
            // Unless one asks for no limiter at all.
            let fit = Tone {
                fit: true,
                ..tone.clone()
            };
            let mut voice = Voice::new(Rules::default(), None);
            let far = change(&mut voice, &fit, 1_000.0, rate);
            assert!((-13.5..-11.8).contains(&far), "{far}");
        }
    }

    #[test]
    fn every_slider_is_heard_as_it_is_set() {
        for (name, gains) in PRESETS {
            for rate in [44_100, 48_000, 96_000, 192_000] {
                let heard = Curve::Bands(gains).response(rate, &FREQUENCIES);
                for (heard, asked) in heard.iter().zip(gains) {
                    assert!(
                        (heard - asked).abs() < 0.1,
                        "{name} {rate}: {heard} {asked}"
                    );
                }
            }
        }
        let zigzag = std::array::from_fn(|band| if band % 2 == 0 { MOST } else { -MOST });
        let heard = Curve::Bands(zigzag).response(48_000, &FREQUENCIES);
        assert!(
            heard.iter().zip(zigzag).all(|(a, b)| (a - b).abs() < 3.0),
            "{heard:?}"
        );
    }

    #[test]
    fn the_filters_are_those_of_an_analog_equalizer() {
        for kind in [PointKind::Peak, PointKind::LowShelf, PointKind::HighShelf] {
            for frequency in [25.0, 105.0, 1_000.0, 6_000.0, 12_000.0] {
                for (gain, q) in [(6.0, 0.7), (-9.0, 1.4), (12.0, 0.7), (3.0, 5.0)] {
                    if kind != PointKind::Peak && q > 1.0 {
                        continue;
                    }
                    let point = Point {
                        on: true,
                        kind,
                        frequency,
                        gain,
                        q,
                    };
                    let curve = Curve::Points(vec![point].into());
                    let hertz = [20.0, 60.0, 300.0, 1_000.0, 3_000.0, 8_000.0, 14_000.0];
                    let height = 10f64.powf(f64::from(gain) / 40.0);
                    let heard = curve.response(44_100, &hertz);
                    for (hertz, heard) in hertz.iter().zip(heard) {
                        let x = f64::from(hertz / frequency);
                        let real = Filter::analog(kind, x, f64::from(q), height);
                        let real = 10.0 * real.log10() as f32;
                        let near = if frequency < 7_000.0 { 0.7 } else { 1.5 };
                        assert!(
                            (heard - real).abs() < near,
                            "{point:?} {hertz}: {heard} {real}"
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn every_filter_is_stable() {
        for kind in PointKind::ALL {
            for frequency in [20.0, 300.0, 15_000.0, 20_000.0] {
                for (gain, q) in [(24.0, 0.1), (-24.0, 0.1), (24.0, 20.0), (-24.0, 20.0)] {
                    for rate in [44_100, 192_000] {
                        let point = Point {
                            on: true,
                            kind,
                            frequency,
                            gain,
                            q,
                        };
                        let filter = Filter::of(&point, rate).expect("filter");
                        let [a1, a2] = filter.a;
                        assert!(a2.abs() < 1.0 && a1.abs() < 1.0 + a2, "{point:?} {rate}");
                        assert!(filter.b.iter().all(|x| x.is_finite()), "{point:?} {rate}");
                    }
                }
            }
        }
    }

    #[test]
    fn songs_are_brought_to_one_level() {
        let tone = Tone {
            level: true,
            ..Tone::default()
        };
        let heard = |lufs, peak| {
            let mut voice = Voice::new(Rules::default(), Some(Loudness { lufs, peak }));
            change(&mut voice, &tone, 1_000.0, 48_000)
        };
        assert!((heard(-8.0, 0.0) + 8.0).abs() < 0.05);
        // A quiet one is raised as far as its peaks allow.
        assert!((heard(-20.0, -10.0) - 4.0).abs() < 0.05);
        assert!((heard(-20.0, -1.0) - 1.0).abs() < 0.05);
    }

    #[test]
    fn a_song_has_the_last_word_on_its_sound() {
        let rules = Rules {
            volume: 100,
            equalizer: preset("Flat"),
            ..Rules::default()
        };
        let mut tone = with(Curve::Bands(preset("Bass Booster").expect("preset")));
        tone.preamp = -9.0;
        let louder = change(&mut Voice::new(rules, None), &tone, 64.0, 48_000);
        assert!((louder - 6.02).abs() < 0.05, "{louder}");
    }

    #[test]
    fn a_change_makes_no_step() {
        let rate = 48_000;
        let mut voice = Voice::new(Rules::default(), None);
        let sound = wave(100.0, rate, 1.5, 0.5);
        let mut tone = Tone::default();
        let mut out = Vec::new();
        // The hand goes up and down with a slider, then a filter is added.
        for (index, piece) in sound.chunks(480 * 4).enumerate() {
            if index > 20 {
                let mut bands = preset("Loudness").expect("preset");
                bands[1] = (index % 24) as f32 - 12.0;
                tone = with(Curve::Bands(bands));
            }
            if index > 100 {
                tone = with(Curve::Points(vec![Point::default(); 3].into()));
            }
            out.extend(heard(&mut voice, piece, rate, &tone));
        }
        let values: Vec<f32> = out
            .chunks_exact(4)
            .map(|b| f32::from_le_bytes([b[0], b[1], b[2], b[3]]))
            .collect();
        // A noise is a sudden bend; the wave, four times higher, has 0.0004.
        let bends = values.windows(3).map(|w| (w[2] - 2.0 * w[1] + w[0]).abs());
        let most = bends.fold(0.0, f32::max);
        assert!(most < 0.002, "{most}");
        assert_eq!(out[out.len() - 400..], sound[sound.len() - 400..]);
    }

    #[test]
    fn the_loudness_is_read_from_the_header_of_a_song() {
        // From "Time" by Pink Floyd.
        let header = [
            0, 0, 0, 0x27, b't', b'l', b'o', b'u', 1, 0, 0, 0, 1, 0, 0, 0, 0x2b, 0xe2, 0xbd, 0x23,
            6, 1, 0xac, 0x23, 3, 0xb6, 0x13,
        ];
        let loudness = Loudness::in_header(&header).expect("loudness");
        assert_eq!(loudness.lufs, -14.75);
        assert!((loudness.peak + 1.9).abs() < 0.01, "{}", loudness.peak);
        for end in 0..23 {
            assert_eq!(Loudness::in_header(&header[..end]), None);
        }
        let tags = Loudness::from_replay_gain("-6.50 dB", Some("0.5")).expect("tags");
        assert_eq!(tags.lufs, -11.5);
        assert!((tags.peak + 6.02).abs() < 0.01);
        assert_eq!(Loudness::from_replay_gain("loud", None), None);
    }

    struct Steady(u64);

    impl TrackSource for Steady {
        fn describe(&self) -> String {
            String::new()
        }
        fn quality(&self) -> SourceQuality {
            quality(8_000)
        }
        fn duration(&self) -> Option<Duration> {
            Some(Duration::from_secs(10))
        }
        fn read(&mut self, out: &mut [u8]) -> Result<usize> {
            let count = (out.len() as u64).min(320_000 - self.0) as usize;
            self.0 += count as u64;
            Ok(count)
        }
        fn seek(&mut self, to: Duration) -> Result<()> {
            self.0 = to.as_millis() as u64 * 32;
            Ok(())
        }
        fn is_exhausted(&self) -> bool {
            self.0 == 320_000
        }
    }

    #[test]
    fn a_song_ends_where_it_was_asked_to() {
        let rules = Rules {
            start: Some(Duration::from_secs(2)),
            stop: Some(Duration::from_secs(4)),
            ..Rules::default()
        };
        let mut song = Ruled::over(Box::new(Steady(0)), rules);
        assert_eq!(song.duration(), Some(Duration::from_secs(4)));
        song.seek(Duration::from_secs(2)).expect("seek");
        let (mut buffer, mut total) = (vec![0; 1_000], 0);
        loop {
            let read = song.read(&mut buffer).expect("read");
            if read == 0 {
                break;
            }
            total += read;
        }
        assert_eq!(total, 64_000);
        assert!(song.is_exhausted());
        // A point after the end of the song is no point at all.
        let late = Rules {
            stop: Some(Duration::from_secs(11)),
            start: Some(Duration::from_secs(12)),
            ..Rules::default()
        };
        assert_eq!(
            Ruled::over(Box::new(Steady(0)), late).rules(),
            Rules::default()
        );
    }
}
