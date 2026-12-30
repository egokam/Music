//! How a whole song is built: where its music is, its beat, its bars, where the
//! bass comes in and where a new part begins.

use std::f64::consts::TAU;

use rustfft::{num_complex::Complex32, FftPlanner};

use crate::key;

const FRAME: usize = 1024;
const HOP: usize = 128;
/// Wider window of the key, which needs to tell neighbouring notes apart.
const TONES: usize = 8192;
/// Samples a second the measures are made on: what is asked of [`Small`].
const RATE: f64 = 22_050.0;
/// Seconds of one value of [`Shape::levels`].
pub const STEP: f64 = 0.1;
/// Beats of a bar. Songs in three are left to a plain passage by the plan,
/// since their bars rarely agree with those of the other song.
pub const BAR: f64 = 4.0;
/// Seconds at each end that are measured alone when the song as a whole does
/// not keep one beat.
const SIDE: f64 = 90.0;
/// Below this a beat is not steady enough to be followed.
pub const TRUST: f32 = 0.35;

/// A steady beat, in seconds from the beginning of the song.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Pulse {
    /// Seconds from a beat to the next one.
    pub beat: f64,
    /// Where one of the bars begins.
    pub bar: f64,
    /// How steadily the music follows it, from 0 to 1.
    pub trust: f32,
}

impl Pulse {
    pub fn bpm(&self) -> f64 {
        60.0 / self.beat
    }
}

/// What is heard in a bar.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct Bar {
    /// Loudness of the bass, of the voices and of the cymbals, in dB from the
    /// usual one of the song: around zero where everybody plays.
    pub bass: f32,
    pub middle: f32,
    pub high: f32,
    /// How clearly the beat is marked, 1 being usual for the song.
    pub beat: f32,
    /// How much the music changes here, from 0 to 1.
    pub turn: f32,
    /// How likely a part of eight bars begins here, from 0 to 1.
    pub seam: f32,
    /// How much of the music comes in here, all at once, from 0 to 1.
    pub drop: f32,
    /// How much of each note there is.
    pub notes: [f32; 12],
}

/// Bars that follow one another on a steady beat.
#[derive(Debug, Clone, PartialEq)]
pub struct Grid {
    pub pulse: Pulse,
    /// The first one begins at `pulse.bar`.
    pub bars: Vec<Bar>,
}

impl Grid {
    /// Seconds of a bar.
    pub fn bar(&self) -> f64 {
        self.pulse.beat * BAR
    }

    /// Where a bar begins; also before the first and after the last.
    pub fn at(&self, bar: f64) -> f64 {
        self.pulse.bar + bar * self.bar()
    }

    /// The opposite of [`Grid::at`].
    pub fn when(&self, time: f64) -> f64 {
        (time - self.pulse.bar) / self.bar()
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Shape {
    /// Seconds of the whole song, silence included.
    pub length: f64,
    /// Where the first and the last sound are.
    pub start: f64,
    pub end: f64,
    /// Where the music is last heard at its usual level: before `end` when the
    /// song fades away.
    pub full_until: f64,
    /// The bars at the beginning and those at the end: the same ones, when the
    /// whole song keeps one beat.
    pub head: Option<Grid>,
    pub tail: Option<Grid>,
    /// Loudness every [`STEP`] seconds, in dB.
    pub levels: Vec<f32>,
    /// How much sound begins at each moment, to find the same point in another
    /// copy of the song.
    pub onsets: Vec<f32>,
    /// Values of `onsets` in a second.
    pub every: f64,
}

/// A song made small while it is read: one channel, few samples a second.
pub struct Small {
    samples: Vec<f32>,
    rate: f64,
    every: usize,
    channels: usize,
    sum: f32,
    count: usize,
}

impl Small {
    pub fn new(rate: u32, channels: usize) -> Self {
        let every = (f64::from(rate) / RATE).round().max(1.0) as usize;
        Self {
            samples: Vec::new(),
            rate: f64::from(rate) / every as f64,
            every: every * channels.max(1),
            channels: channels.max(1),
            sum: 0.0,
            count: 0,
        }
    }

    /// Whole frames, one after the other.
    pub fn push(&mut self, samples: &[f32]) {
        debug_assert_eq!(samples.len() % self.channels, 0);
        for sample in samples {
            self.sum += sample;
            self.count += 1;
            if self.count == self.every {
                self.samples.push(self.sum / self.every as f32);
                (self.sum, self.count) = (0.0, 0);
            }
        }
    }

    pub fn seconds(&self) -> f64 {
        self.samples.len() as f64 / self.rate
    }
}

/// Measures a whole song.
pub fn shape(song: &Small) -> Shape {
    let (samples, rate) = (&song.samples[..], song.rate);
    let edges = edges(samples, rate);
    let sound = Sound::measure(samples, rate);
    let every = rate / HOP as f64;
    let whole = grid(&sound, 0.0, song.seconds()).filter(|grid| grid.pulse.trust >= TRUST);
    let (head, tail) = match whole {
        Some(grid) => (Some(grid.clone()), Some(grid)),
        None => {
            let side = |from: f64, to: f64| {
                grid(&sound, from, to).filter(|grid| grid.pulse.trust >= TRUST)
            };
            (
                side(edges.start, (edges.start + SIDE).min(edges.end)),
                side((edges.end - SIDE).max(edges.start), edges.end),
            )
        }
    };
    Shape {
        length: song.seconds(),
        start: edges.start,
        end: edges.end,
        full_until: edges.full_until,
        head,
        tail,
        levels: edges.levels,
        onsets: sound.onset,
        every,
    }
}

impl Shape {
    /// How loud the song usually is, in dB.
    pub fn usual(&self) -> f32 {
        usual(self.levels.iter().copied())
    }

    /// How far another copy of the song is from this one, in seconds. `piece`
    /// is a part of it that should begin at `from`.
    pub fn shift_of(&self, piece: &Small, from: f64) -> f64 {
        /// Encoders add a few hundredths of a second.
        const FARTHEST: f64 = 0.12;
        let (other, _) = onsets(&piece.samples, piece.rate, &mut Vec::new());
        let rate = piece.rate / HOP as f64;
        let likeness = |shift: f64| {
            let pairs = other.iter().enumerate().map(|(index, value)| {
                let time = from + index as f64 / rate - shift;
                f64::from(*value) * at(&self.onsets, time * self.every)
            });
            pairs.sum::<f64>()
        };
        let mut best = 0.0;
        for (reach, count) in [(FARTHEST, 60), (0.003, 12)] {
            let center = best;
            let tried = (-count..=count).map(|i| center + reach * f64::from(i) / f64::from(count));
            best = tried
                .map(|shift| (shift, likeness(shift)))
                .max_by(|a, b| a.1.total_cmp(&b.1))
                .map_or(center, |found| found.0);
        }
        best
    }
}

struct Edges {
    levels: Vec<f32>,
    start: f64,
    end: f64,
    full_until: f64,
}

fn edges(samples: &[f32], rate: f64) -> Edges {
    let length = samples.len() as f64 / rate;
    let step = ((rate * STEP) as usize).max(1);
    let levels: Vec<f32> = samples
        .chunks(step)
        .map(|part| {
            let power = part.iter().map(|x| x * x).sum::<f32>() / part.len() as f32;
            10.0 * power.max(1e-12).log10()
        })
        .collect();
    // The usual level is that of the louder half.
    let usual = usual(levels.iter().copied());
    let audible = (usual - 38.0).max(-62.0);
    let first = levels.iter().position(|level| *level > audible);
    let last = levels.iter().rposition(|level| *level > audible);
    let (Some(first), Some(last)) = (first, last) else {
        return Edges {
            levels,
            start: 0.0,
            end: length,
            full_until: length,
        };
    };
    // Smoothed over a second, so that a rest is not taken for the end.
    let full = (0..levels.len()).rposition(|at| {
        let from = at.saturating_sub(9);
        let mean = levels[from..=at].iter().sum::<f32>() / (at - from + 1) as f32;
        mean > usual - 9.0
    });
    let end = ((last + 1) as f64 * STEP).min(length);
    Edges {
        start: first as f64 * STEP,
        end,
        full_until: full.map_or(end, |at| (at + 1) as f64 * STEP).min(end),
        levels,
    }
}

/// The value that seven in ten are below.
fn usual(values: impl Iterator<Item = f32>) -> f32 {
    let mut sorted: Vec<f32> = values.collect();
    sorted.sort_by(f32::total_cmp);
    sorted.get(sorted.len() * 7 / 10).copied().unwrap_or(-120.0)
}

/// What is measured of the sound, moment by moment.
struct Sound {
    rate: f64,
    /// How much sound begins at each hop: in the whole range, and in the bass.
    onset: Vec<f32>,
    kicks: Vec<f32>,
    /// Power of the bass, of the middle and of the high sounds at each hop.
    bands: Vec<[f32; 3]>,
    /// The notes of each quarter of [`TONES`].
    tones: Vec<[f32; 12]>,
}

impl Sound {
    fn measure(samples: &[f32], rate: f64) -> Self {
        let mut bands = Vec::new();
        let (onset, kicks) = onsets(samples, rate, &mut bands);
        Self {
            rate,
            onset,
            kicks,
            bands,
            tones: tones(samples, rate),
        }
    }

    fn hops(&self) -> f64 {
        self.rate / HOP as f64
    }

    /// The hop heard at `time`, and the opposite.
    fn hop(&self, time: f64) -> f64 {
        (time * self.rate - FRAME as f64 * 0.5) / HOP as f64
    }

    fn time(&self, hop: f64) -> f64 {
        (hop * HOP as f64 + FRAME as f64 * 0.5) / self.rate
    }

    fn notes(&self, time: f64) -> Option<&[f32; 12]> {
        let index = (time * self.rate - TONES as f64 * 0.5) / (TONES / 4) as f64;
        self.tones.get(index.round().max(0.0) as usize)
    }
}

/// The notes of each quarter of a window.
fn tones(samples: &[f32], rate: f64) -> Vec<[f32; 12]> {
    let fft = FftPlanner::new().plan_fft_forward(TONES);
    let window = hann(TONES);
    (0..samples.len().saturating_sub(TONES))
        .step_by(TONES / 4)
        .map(|at| {
            let mut spectrum = windowed(&samples[at..at + TONES], &window);
            fft.process(&mut spectrum);
            let sizes: Vec<f32> = spectrum[..TONES / 2].iter().map(|c| c.norm()).collect();
            key::chroma_from_spectrum(&sizes, (rate / TONES as f64) as f32)
        })
        .collect()
}

fn hann(size: usize) -> Vec<f32> {
    let turn = std::f32::consts::TAU / size as f32;
    (0..size)
        .map(|i| 0.5 - 0.5 * (turn * i as f32).cos())
        .collect()
}

fn windowed(samples: &[f32], window: &[f32]) -> Vec<Complex32> {
    let pairs = samples.iter().zip(window);
    pairs.map(|(x, w)| Complex32::new(x * w, 0.0)).collect()
}

/// How much sound begins at each hop, in the whole range and in the bass; the
/// power of the three bands goes to `powers`.
fn onsets(samples: &[f32], rate: f64, powers: &mut Vec<[f32; 3]>) -> (Vec<f32>, Vec<f32>) {
    const BANDS: usize = 30;
    /// Hops between the two spectra compared, about 20 ms.
    const BACK: usize = 4;
    let fft = FftPlanner::new().plan_fft_forward(FRAME);
    let window = hann(FRAME);
    let hz = rate / FRAME as f64;
    let top = (rate * 0.45).min(10_000.0);
    let edge = |band: usize| {
        let hz_at = 40.0 * (top / 40.0).powf(band as f64 / BANDS as f64);
        (hz_at / hz).round() as usize
    };
    let bands: Vec<_> = (0..BANDS)
        .map(|band| edge(band)..edge(band + 1).max(edge(band) + 1))
        .collect();
    let bin = |hz_at: f64| (hz_at / hz).round() as usize;
    let three = [
        bin(35.0)..bin(150.0),
        bin(250.0)..bin(3_000.0),
        bin(5_000.0)..bin(top),
    ];
    let mut history: Vec<Vec<f32>> = Vec::new();
    let (mut all, mut bass) = (Vec::new(), Vec::new());
    for at in (0..samples.len().saturating_sub(FRAME)).step_by(HOP) {
        let mut spectrum = windowed(&samples[at..at + FRAME], &window);
        fft.process(&mut spectrum);
        let power = |band: &std::ops::Range<usize>| -> f32 {
            spectrum[band.clone()].iter().map(|c| c.norm_sqr()).sum()
        };
        powers.push([power(&three[0]), power(&three[1]), power(&three[2])]);
        let sizes: Vec<f32> = bands
            .iter()
            .map(|band| (1.0 + 4.0 * power(band).sqrt()).ln())
            .collect();
        let now = history.len();
        let rise = |band: usize| {
            let before = now
                .checked_sub(BACK)
                .map_or(sizes[band], |i| history[i][band]);
            (sizes[band] - before).max(0.0)
        };
        all.push((0..BANDS).map(rise).sum());
        let low = (0..BANDS).filter(|band| (bands[*band].start as f64) * hz < 150.0);
        bass.push(low.map(rise).sum());
        history.push(sizes);
    }
    (above_mean(&all, rate), above_mean(&bass, rate))
}

/// What stands out of the mean of the second around, so that a loud part does
/// not count more than a quiet one.
fn above_mean(values: &[f32], rate: f64) -> Vec<f32> {
    let half = (rate / HOP as f64 * 0.5) as usize;
    let mut sums = vec![0.0f64];
    for value in values {
        sums.push(sums[sums.len() - 1] + f64::from(*value));
    }
    (0..values.len())
        .map(|at| {
            let (from, to) = (at.saturating_sub(half), (at + half).min(values.len()));
            let mean = (sums[to] - sums[from]) / (to - from).max(1) as f64;
            ((f64::from(values[at]) - mean) / (mean + 0.05)).clamp(0.0, 6.0) as f32
        })
        .collect()
}

/// Value of `curve` between two hops.
fn at(curve: &[f32], place: f64) -> f64 {
    if place < 0.0 {
        return 0.0;
    }
    let index = place as usize;
    let value = |index: usize| f64::from(curve.get(index).copied().unwrap_or(0.0));
    let part = place - index as f64;
    value(index) * (1.0 - part) + value(index + 1) * part
}

/// Mean of `curve` on a beat of `period` hops that passes by `phase`.
fn comb(curve: &[f32], period: f64, phase: f64) -> f64 {
    let count = ((curve.len() as f64 - phase) / period).max(1.0) as usize;
    let on = |beat: usize| at(curve, phase + beat as f64 * period);
    (0..count).map(on).sum::<f64>() / count as f64
}

/// The best place of a beat of `period` hops, and how strong it is there.
fn best_phase(curve: &[f32], period: f64) -> (f64, f64) {
    let steps = (period * 2.0) as usize;
    (0..steps)
        .map(|step| step as f64 * 0.5)
        .map(|phase| (phase, comb(curve, period, phase)))
        .fold(
            (0.0, 0.0),
            |best, now| if now.1 > best.1 { now } else { best },
        )
}

struct Beat {
    /// In hops.
    period: f64,
    phase: f64,
    trust: f64,
}

/// The beat nearest to one every `rough` hops, and how steadily it is kept.
fn follow(onset: &[f32], mean: f64, rough: f64) -> Beat {
    // The exact period is the one that still agrees after the whole song.
    let strength = |period: f64| {
        let turns = |harmonic: f64| {
            let step = TAU * harmonic / period;
            let (sin, cos) = step.sin_cos();
            let (mut x, mut y, mut a, mut b) = (0.0, 0.0, 1.0, 0.0);
            for value in onset {
                x += f64::from(*value) * a;
                y += f64::from(*value) * b;
                (a, b) = (a * cos - b * sin, a * sin + b * cos);
            }
            x.hypot(y)
        };
        turns(1.0) + turns(2.0)
    };
    let mut period = rough;
    // Steps that cannot jump over the peak, which is as wide as a beat over
    // the whole length.
    let fine = period / onset.len() as f64 / 4.0;
    for (reach, step) in [(0.02, fine), (fine * 1.5, fine / 10.0)] {
        let center = period;
        let count = (reach / step).ceil() as i32;
        let tried = (-count..=count).map(|i| center * (1.0 + step * f64::from(i)));
        period = tried
            .map(|period| (period, strength(period)))
            .max_by(|a, b| a.1.total_cmp(&b.1))
            .map_or(center, |best| best.0);
    }
    let (phase, on_beat) = best_phase(onset, period);

    // Steady means that every part of the song, alone, has its beats at the
    // same places. Parts without any beat do not vote.
    let parts = (onset.len() as f64 / (period * 32.0)).round().max(5.0) as usize;
    let part = onset.len() / parts;
    let (mut agree, mut voting) = (0.0, 0.0);
    for index in 0..parts {
        let from = index * part;
        let piece = &onset[from..from + part];
        let (own, strong) = best_phase(piece, period);
        let level = piece.iter().map(|x| f64::from(*x)).sum::<f64>() / part as f64;
        if level < mean * 0.25 || strong < level * 1.6 {
            continue;
        }
        let off = (own + from as f64 - phase) / period;
        let off = (off - off.round()).abs();
        voting += 1.0;
        if off < 0.09 {
            agree += 1.0;
        }
    }
    let contrast = ((on_beat / mean - 1.4) / 1.6).clamp(0.0, 1.0);
    let trust = if voting >= (parts as f64 * 0.4).max(3.0) {
        (agree / voting) * contrast.sqrt()
    } else {
        0.0
    };
    Beat {
        period,
        phase,
        trust,
    }
}

/// The bars of the song between two moments.
fn grid(sound: &Sound, from: f64, to: f64) -> Option<Grid> {
    let hops = sound.hops();
    let first = sound.hop(from).max(0.0) as usize;
    let last = (sound.hop(to).max(0.0) as usize).min(sound.onset.len());
    let onset = sound.onset.get(first..last)?;
    if (onset.len() as f64) < hops * 12.0 {
        return None;
    }
    let mean = onset.iter().map(|x| f64::from(*x)).sum::<f64>() / onset.len() as f64;
    if mean < 1e-3 {
        return None;
    }
    // Likeness of the sound with itself a while later.
    let lags = (hops * 4.2) as usize;
    let likeness: Vec<f32> = (0..lags)
        .map(|lag| {
            let pairs = onset.iter().zip(&onset[lag..]);
            let sum: f64 = pairs.map(|(a, b)| f64::from(a * b)).sum();
            (sum / (onset.len() - lag) as f64 - mean * mean).max(0.0) as f32
        })
        .collect();
    // Tempos between 66 and 180, preferring those people tap most.
    let score = |lag: f64| {
        let bpm = 60.0 * hops / lag;
        let taste = (-0.5 * ((bpm / 115.0).log2() / 0.65).powi(2)).exp();
        let repeats = (1..=4).map(|times| at(&likeness, lag * f64::from(times)));
        repeats.sum::<f64>() * taste
    };
    let (least, most) = (hops * 60.0 / 180.0, hops * 60.0 / 66.0);
    let places: Vec<f64> = (0..((most - least) * 4.0) as usize)
        .map(|step| least + step as f64 * 0.25)
        .collect();
    let rough = places
        .into_iter()
        .max_by(|a, b| score(*a).total_cmp(&score(*b)))?;
    // Rhythms with dotted notes look alike at two thirds or three quarters of
    // their tempo. Only the right one is followed steadily by the music.
    let mut found: Option<(f64, Beat)> = None;
    for (share, handicap) in [
        (1.0, 1.0),
        (1.5, 0.85),
        (2.0 / 3.0, 0.85),
        (4.0 / 3.0, 0.85),
        (0.75, 0.85),
    ] {
        let period = rough * share;
        if !(least..=most).contains(&period) {
            continue;
        }
        let beat = follow(onset, mean, period);
        let worth = beat.trust * handicap;
        if found.as_ref().is_none_or(|(best, _)| worth > *best) {
            found = Some((worth, beat));
        }
        if share == 1.0 && worth > 0.75 {
            break;
        }
    }
    let beat = found?.1;
    let phase = beat.phase + first as f64;
    let first = first_beat(sound, beat.period, phase, last);
    let bar = sound.time(phase + first as f64 * beat.period);
    let pulse = Pulse {
        beat: beat.period / hops,
        bar,
        trust: beat.trust as f32,
    };
    let count = ((to - bar) / (pulse.beat * BAR)).floor().max(0.0) as usize;
    Some(Grid {
        pulse,
        bars: bars(sound, &pulse, count),
    })
}

/// Which of the first four beats begins a bar: the one where the bass falls and
/// the chord changes.
fn first_beat(sound: &Sound, period: f64, phase: f64, last: usize) -> usize {
    let beats = ((last as f64 - phase) / period).max(0.0) as usize;
    let mut kicks = [0.0f64; 4];
    let mut chords = [0.0f64; 4];
    let side = period / sound.hops() * 0.75;
    for beat in 0..beats {
        let hop = phase + beat as f64 * period;
        kicks[beat % 4] += at(&sound.kicks, hop);
        let time = sound.time(hop);
        if let (Some(before), Some(after)) = (sound.notes(time - side), sound.notes(time + side)) {
            let pairs = before.iter().zip(after);
            let change = pairs.map(|(a, b)| f64::from((a - b).abs()));
            chords[beat % 4] += change.sum::<f64>();
        }
    }
    let share = |values: [f64; 4]| {
        let total = values.iter().sum::<f64>().max(1e-9);
        values.map(|value| value / total)
    };
    let (kicks, chords) = (share(kicks), share(chords));
    let weight = |i: &usize| kicks[*i] + 2.0 * chords[*i];
    (0..4)
        .max_by(|a, b| weight(a).total_cmp(&weight(b)))
        .unwrap_or(0)
}

/// What is heard in each of `count` bars.
fn bars(sound: &Sound, pulse: &Pulse, count: usize) -> Vec<Bar> {
    let long = pulse.beat * BAR;
    let mut bars: Vec<Bar> = (0..count)
        .map(|index| {
            let begins = pulse.bar + index as f64 * long;
            let hop = |time: f64| (sound.hop(time).max(0.0) as usize).min(sound.bands.len());
            let part = &sound.bands[hop(begins)..hop(begins + long)];
            let power = |band: usize| {
                let sum: f32 = part.iter().map(|power| power[band]).sum();
                10.0 * (sum / part.len().max(1) as f32).max(1e-9).log10()
            };
            let mut notes = [0.0f32; 12];
            for quarter in 0..8 {
                let time = begins + long * (f64::from(quarter) + 0.5) / 8.0;
                for (sum, note) in notes
                    .iter_mut()
                    .zip(sound.notes(time).into_iter().flatten())
                {
                    *sum += note / 8.0;
                }
            }
            // The beats against what is between them.
            let on = |beat: f64| {
                let time = begins + beat * pulse.beat;
                let near = [-1.0, 0.0, 1.0].map(|by| at(&sound.onset, sound.hop(time) + by));
                near.into_iter().fold(0.0, f64::max)
            };
            let marked = (0..4).map(|beat| on(f64::from(beat))).sum::<f64>() / 4.0;
            Bar {
                bass: power(0),
                middle: power(1),
                high: power(2),
                beat: marked as f32,
                notes,
                ..Default::default()
            }
        })
        .collect();
    let level = |get: fn(&Bar) -> f32| usual(bars.iter().map(get));
    let usual = [
        level(|bar| bar.bass),
        level(|bar| bar.middle),
        level(|bar| bar.high),
        level(|bar| bar.beat).max(1e-3),
    ];
    for bar in &mut bars {
        bar.bass -= usual[0];
        bar.middle -= usual[1];
        bar.high -= usual[2];
        bar.beat /= usual[3];
    }
    let changes: Vec<f32> = (0..=count).map(|index| change(&bars, index)).collect();
    // A change is felt for some bars around: its place is where it is sharpest.
    let peaks: Vec<f32> = (0..count)
        .map(|index| {
            let before = index.checked_sub(1).map_or(0.0, |before| changes[before]);
            (changes[index] - 0.5 * (before + changes[index + 1])).max(0.0)
        })
        .collect();
    let mut sorted = peaks.clone();
    sorted.sort_by(f32::total_cmp);
    let most = sorted.get(count * 19 / 20).copied().unwrap_or(1.0).max(0.1);
    let turns: Vec<f32> = peaks.iter().map(|peak| (peak / most).min(1.0)).collect();
    // Parts are eight bars long, or multiples: a change every eight bars from
    // here, before and after, tells that one begins here.
    let support = |index: usize| {
        let near = (-4..=4).filter_map(|times: isize| {
            let at = index.checked_add_signed(times * 8)?;
            Some(turns.get(at)? / (1.0 + times.unsigned_abs() as f32 * 0.35))
        });
        near.sum::<f32>()
    };
    let supports: Vec<f32> = (0..count).map(support).collect();
    let drops: Vec<f32> = (0..count).map(|index| drop(&bars, index)).collect();
    for (index, bar) in bars.iter_mut().enumerate() {
        let around = &supports[index.saturating_sub(4)..(index + 4).min(count)];
        let best = around
            .iter()
            .fold(0.05f32, |best, support| best.max(*support));
        bar.turn = turns[index];
        bar.seam = supports[index] / best;
        bar.drop = drops[index];
    }
    bars
}

/// Quieter than this, compared to the usual, is as good as silent.
const FLOOR: f32 = -18.0;

/// How different the four bars from `index` are from the four before.
fn change(bars: &[Bar], index: usize) -> f32 {
    let mean = |from: isize| {
        let mut sum = Bar::default();
        for at in from..from + 4 {
            let bar = usize::try_from(at).ok().and_then(|at| bars.get(at));
            let (bass, middle, high) = bar.map_or((FLOOR, FLOOR, FLOOR), |bar| {
                (bar.bass, bar.middle, bar.high)
            });
            sum.bass += bass.max(FLOOR) / 4.0;
            sum.middle += middle.max(FLOOR) / 4.0;
            sum.high += high.max(FLOOR) / 4.0;
            sum.beat += bar.map_or(0.0, |bar| bar.beat.min(1.5)) / 4.0;
            let notes = bar.map_or([0.0; 12], |bar| bar.notes);
            for (sum, note) in sum.notes.iter_mut().zip(notes) {
                *sum += note / 4.0;
            }
        }
        sum
    };
    let (before, after) = (mean(index as isize - 4), mean(index as isize));
    let notes = before.notes.iter().zip(after.notes);
    let notes: f32 = notes.map(|(a, b)| (a - b).abs()).sum();
    (before.bass - after.bass).abs() / 8.0
        + (before.middle - after.middle).abs() / 8.0
        + (before.high - after.high).abs() / 8.0
        + (before.beat - after.beat).abs()
        + notes
}

/// How much of the music comes in at a bar, to stay.
fn drop(bars: &[Bar], index: usize) -> f32 {
    let silent = Bar {
        bass: FLOOR,
        middle: FLOOR,
        high: FLOOR,
        ..Default::default()
    };
    let here = bars[index];
    let before = index.checked_sub(1).map_or(silent, |before| bars[before]);
    let earlier = index.checked_sub(2).map_or(silent, |before| bars[before]);
    let after = &bars[index..(index + 8).min(bars.len())];
    // What most of the bars after it reach: a bass that leaves out a bar in
    // four is still there.
    let stays = |get: fn(&Bar) -> f32| {
        let mut values: Vec<f32> = after.iter().map(get).collect();
        values.sort_by(f32::total_cmp);
        values[values.len() / 2]
    };
    let came = |get: fn(&Bar) -> f32| {
        let now = get(&here).min(stays(get) + 1.0);
        let was = get(&before).max(get(&earlier) - 4.0).max(FLOOR);
        (now - was).clamp(0.0, 14.0)
    };
    let strong = ((stays(|bar| bar.bass).min(here.bass + 1.0) + 7.0) / 5.0).clamp(0.0, 1.0);
    let sum = came(|bar| bar.bass) + 0.5 * came(|bar| bar.high) + 0.4 * came(|bar| bar.middle);
    ((sum - 3.0) / 9.0).clamp(0.0, 1.0) * strong
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A drum kit in four: a kick on 1 and 3, a snare on 2 and 4, a chord that
    /// changes at each bar. The kick plays from bar `kicks` on.
    fn band(bpm: f64, first_bar: f64, kicks: usize, seconds: f64, rate: u32) -> Vec<f32> {
        let mut out = vec![0.0f32; (seconds * f64::from(rate)) as usize];
        let beat = 60.0 / bpm;
        let mut noise = 1u32;
        for (index, sample) in out.iter_mut().enumerate() {
            let time = index as f64 / f64::from(rate) - first_bar;
            if time < 0.0 {
                continue;
            }
            let (count, into) = ((time / beat) as usize, time % beat);
            noise = noise.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            let hiss = noise as f64 / f64::from(u32::MAX) * 2.0 - 1.0;
            let size = if count % 4 == 0 { 0.6 } else { 0.4 };
            let hit = match count % 2 {
                0 if count / 4 < kicks => 0.0,
                0 => (TAU * 60.0 * into).sin() * size * (-into * 18.0).exp(),
                _ => hiss * 0.3 * (-into * 25.0).exp(),
            };
            let root = [220.0, 174.6, 261.6, 196.0][count / 4 % 4];
            let chord = (TAU * root * time).sin() + (TAU * root * 1.5 * time).sin();
            *sample = (hit + chord * 0.06) as f32;
        }
        out
    }

    fn small(samples: &[f32], rate: u32) -> Small {
        let mut small = Small::new(rate, 1);
        small.push(samples);
        small
    }

    #[test]
    fn the_beat_and_the_bars_are_found() {
        for (bpm, first, rate) in [
            (128.0, 0.7, 44_100),
            (93.4, 1.9, 48_000),
            (140.0, 0.2, 96_000),
        ] {
            let found = shape(&small(&band(bpm, first, 0, 60.0, rate), rate));
            let grid = found.head.expect("a beat");
            let pulse = grid.pulse;
            let heard = pulse.bpm();
            assert!((heard - bpm).abs() < 0.05, "{heard} for {bpm}");
            assert!(pulse.trust > 0.6, "trust {}", pulse.trust);
            let off = (pulse.bar - first) / grid.bar();
            let off = (off - off.round()).abs() * grid.bar();
            assert!(off < 0.03, "bar off by {off} s at {bpm}");
            assert_eq!(
                Some(grid.bars.len()),
                found.tail.map(|tail| tail.bars.len())
            );
        }
    }

    #[test]
    fn a_rest_without_beat_is_not_trusted() {
        let rate = 44_100;
        let pad: Vec<f32> = (0..rate * 60)
            .map(|i| {
                let time = f64::from(i) / f64::from(rate);
                ((TAU * 220.0 * time).sin() * (0.2 + 0.1 * (time * 0.7).sin())) as f32
            })
            .collect();
        let found = shape(&small(&pad, rate as u32));
        assert!(found.head.is_none() && found.tail.is_none());
    }

    #[test]
    fn silence_and_the_fading_end_are_found() {
        let rate = 44_100u32;
        let mut song = vec![0.0; rate as usize * 2];
        song.extend(band(120.0, 0.0, 0, 30.0, rate));
        let from = song.len() - rate as usize * 8;
        let count = song.len() - from;
        for (index, sample) in song[from..].iter_mut().enumerate() {
            *sample *= (1.0 - index as f32 / count as f32).powi(2);
        }
        song.extend(vec![0.0; rate as usize * 3]);
        let found = shape(&small(&song, rate));
        assert!((1.8..2.2).contains(&found.start), "{}", found.start);
        assert!((29.0..32.1).contains(&found.end), "{}", found.end);
        let full = found.full_until;
        assert!((24.0..29.5).contains(&full), "{full}");
    }

    #[test]
    fn the_bass_that_comes_in_is_a_drop_and_the_seam_of_two_parts() {
        let rate = 44_100;
        let found = shape(&small(&band(120.0, 0.4, 16, 80.0, rate), rate));
        let grid = found.head.expect("a beat");
        let (bars, comes) = (&grid.bars, grid.when(32.4).round() as usize);
        let own = bars[comes];
        assert!(own.drop > 0.6 && own.turn > 0.6, "{own:?}");
        assert!(bars[comes - 8].bass < -20.0 && bars[comes + 4].bass.abs() < 1.5);
        for (index, bar) in bars.iter().enumerate() {
            assert!(index == comes || bar.drop < 0.3, "bar {index}: {bar:?}");
        }
        // Every eight bars from there, before and after.
        for index in [comes - 8, comes, comes + 8] {
            let near = index - 3..index + 4;
            let best = near.max_by(|a, b| bars[*a].seam.total_cmp(&bars[*b].seam));
            assert_eq!(best, Some(index));
        }
    }

    #[test]
    fn another_copy_of_the_song_is_put_in_its_place() {
        let rate = 44_100;
        let song = band(121.0, 0.4, 8, 60.0, rate);
        let found = shape(&small(&song, rate));
        for shift in [0.0, 0.048, -0.031] {
            // Ten seconds of a copy in which everything happens later.
            let from = 20.0;
            let first = ((from - shift) * f64::from(rate)).round() as usize;
            let piece = small(&song[first..first + rate as usize * 10], rate);
            let heard = found.shift_of(&piece, from);
            assert!((heard - shift).abs() < 0.004, "{heard} for {shift}");
        }
    }
}
