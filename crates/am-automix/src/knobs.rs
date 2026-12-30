//! What a DJ turns while a song plays: its volume, its bass, one filter, and
//! how much of it goes to the reverb and to the echo.

use std::f64::consts::PI;

/// A knob during the mix: its places, in seconds and in order, with straight
/// lines from each to the next. Empty, it stays where it always is.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Lane(Vec<(f64, f32)>);

impl Lane {
    /// Still, at one place.
    pub fn still(value: f32) -> Self {
        Self(vec![(0.0, value)])
    }

    /// Goes to `value` along a line that ends at `time`.
    pub fn to(mut self, time: f64, value: f32) -> Self {
        let last = self.0.last().map_or(0.0, |last| last.0);
        self.0.push((time.max(last), value));
        self
    }

    /// Stays where it is until `time`, then jumps to `value`. It is there at
    /// `time` already, so that a beat is heard whole.
    pub fn jump(self, time: f64, value: f32) -> Self {
        /// Quick enough for the ear, slow enough not to click.
        const JUMP: f64 = 0.008;
        let now = self.0.last().map_or(value, |last| last.1);
        self.to(time - JUMP, now).to(time, value)
    }

    /// From where it is to `value` between two moments, slowly at both ends.
    pub fn ease(mut self, from: f64, to: f64, value: f32) -> Self {
        let start = self.0.last().map_or(value, |last| last.1);
        self = self.to(from, start);
        for step in 1..=8 {
            let part = f64::from(step) / 8.0;
            let smooth = (part * part * (3.0 - 2.0 * part)) as f32;
            self = self.to(from + (to - from) * part, start + (value - start) * smooth);
        }
        self
    }

    pub fn at(&self, time: f64) -> f32 {
        let next = self.0.partition_point(|place| place.0 <= time);
        let Some(before) = next.checked_sub(1).map(|last| self.0[last]) else {
            return self.0.first().map_or(0.0, |first| first.1);
        };
        let Some(after) = self.0.get(next) else {
            return before.1;
        };
        let part = (time - before.0) / (after.0 - before.0);
        before.1 + (after.1 - before.1) * part as f32
    }

    /// What it does from `time` on.
    pub fn after(&self, time: f64) -> Self {
        let mut places = vec![(time, self.at(time))];
        places.extend(self.0.iter().filter(|place| place.0 > time));
        Self(places)
    }

    /// Goes on as `rest` does.
    pub fn then(mut self, rest: Self) -> Self {
        self.0.extend(rest.0);
        self
    }

    /// Whether it never leaves `value`.
    pub fn stays(&self, value: f32) -> bool {
        self.0.iter().all(|place| place.1 == value)
    }
}

/// The knobs of one song.
#[derive(Debug, Clone, PartialEq)]
pub struct Knobs {
    /// From 0 to 1.
    pub volume: Lane,
    /// From -1, none of it, to 1; 0 is the song as it is.
    pub bass: Lane,
    /// Below 0 it closes on the bass, above 0 it leaves only the high sounds.
    pub filter: Lane,
    /// From 0 to 1.
    pub reverb: Lane,
    pub echo: Lane,
}

impl Default for Knobs {
    /// The song as it is.
    fn default() -> Self {
        Self {
            volume: Lane::still(1.0),
            bass: Lane::still(0.0),
            filter: Lane::still(0.0),
            reverb: Lane::still(0.0),
            echo: Lane::still(0.0),
        }
    }
}

/// Frames for which a knob is taken as still.
const EVERY: usize = 16;

/// Turns the bass, the filter and the volume of a song.
pub(crate) fn turn(samples: &mut [f32], channels: usize, rate: u32, knobs: &Knobs) {
    if !knobs.bass.stays(0.0) {
        bass(samples, channels, rate, &knobs.bass);
    }
    if !knobs.filter.stays(0.0) {
        filter(samples, channels, rate, &knobs.filter);
    }
    if !knobs.volume.stays(1.0) {
        volume(samples, channels, rate, &knobs.volume);
    }
}

/// Passes over the sound with two values of a lane: at the beginning of each
/// few frames and at their end.
fn along(
    samples: &mut [f32],
    channels: usize,
    rate: u32,
    lane: &Lane,
    mut each: impl FnMut(usize, &mut [f32], f32, f32),
) {
    let time = |frame: usize| frame as f64 / f64::from(rate);
    let mut now = lane.at(0.0);
    for (index, part) in samples.chunks_mut(EVERY * channels).enumerate() {
        let next = lane.at(time((index + 1) * EVERY));
        each(index * EVERY * channels, part, now, next);
        now = next;
    }
}

fn volume(samples: &mut [f32], channels: usize, rate: u32, lane: &Lane) {
    along(samples, channels, rate, lane, |_, part, from, to| {
        if (from, to) == (1.0, 1.0) {
            return;
        }
        for (index, sample) in part.iter_mut().enumerate() {
            *sample *= from + (to - from) * (index / channels) as f32 / EVERY as f32;
        }
    });
}

/// Below this is the bass.
const BASS: f64 = 280.0;

/// How loud the bass is at one place of its knob.
fn bass_gain(knob: f32) -> f32 {
    if knob < 0.0 {
        (1.0 + knob).max(0.0).powi(2)
    } else {
        10f32.powf(knob * 7.0 / 20.0)
    }
}

/// The bass is found going over the sound in both directions, so that it can
/// be taken away from it without anything else changing.
fn bass(samples: &mut [f32], channels: usize, rate: u32, lane: &Lane) {
    let g = (PI * BASS / f64::from(rate)).tan();
    let k = std::f64::consts::SQRT_2;
    let (a1, a2, a3) = {
        let a1 = 1.0 / (1.0 + g * (g + k));
        (a1, g * a1, g * g * a1)
    };
    let frames = samples.len() / channels;
    let mut low = vec![0.0f32; frames];
    for channel in 0..channels {
        let pass = |state: &mut [f64; 2], x: f64| {
            let v3 = x - state[1];
            let band = a1 * state[0] + a2 * v3;
            let deep = state[1] + a2 * state[0] + a3 * v3;
            *state = [2.0 * band - state[0], 2.0 * deep - state[1]];
            deep
        };
        let mut state = [0.0; 2];
        for (frame, low) in low.iter_mut().enumerate() {
            *low = pass(&mut state, f64::from(samples[frame * channels + channel])) as f32;
        }
        // Still, on the way back, at what it was at the end.
        let mut state = [0.0, low.last().copied().unwrap_or(0.0).into()];
        for low in low.iter_mut().rev() {
            *low = pass(&mut state, f64::from(*low)) as f32;
        }
        along(samples, channels, rate, lane, |start, part, from, to| {
            if (from, to) == (0.0, 0.0) {
                return;
            }
            let (from, to) = (bass_gain(from), bass_gain(to));
            for (index, frame) in part.chunks_exact_mut(channels).enumerate() {
                let gain = from + (to - from) * index as f32 / EVERY as f32;
                frame[channel] += (gain - 1.0) * low[start / channels + index];
            }
        });
    }
}

/// One of the two halves of the filter.
#[derive(Clone, Copy, Default)]
struct Half([f32; 2]);

#[derive(Clone, Copy)]
struct Turned {
    /// Numbers of each half: how open it is and how much it rings.
    halves: [[f32; 4]; 2],
    high: bool,
    /// How much of the sound passes by the filter.
    wet: f32,
}

impl Turned {
    fn at(knob: f32, rate: u32) -> Self {
        let size = knob.abs().min(1.0);
        let hz = if knob > 0.0 {
            20.0 * 350f32.powf(size)
        } else {
            20_000.0 * 0.006f32.powf(size)
        };
        let hz = hz.min(rate as f32 * 0.45);
        let g = (std::f32::consts::PI * hz / rate as f32).tan();
        // Together they ring a little where the filter is, as those of the
        // mixers do.
        let halves = [0.54f32, 2.4].map(|ring| {
            let k = 1.0 / ring;
            let a1 = 1.0 / (1.0 + g * (g + k));
            [a1, g * a1, g * g * a1, k]
        });
        // Near its centre the filter fades out.
        let part = (size / 0.07).min(1.0);
        Self {
            halves,
            high: knob > 0.0,
            wet: part * part * (3.0 - 2.0 * part),
        }
    }
}

impl Half {
    fn pass(&mut self, x: f32, [a1, a2, a3, k]: [f32; 4], high: bool) -> f32 {
        let v3 = x - self.0[1];
        let band = a1 * self.0[0] + a2 * v3;
        let low = self.0[1] + a2 * self.0[0] + a3 * v3;
        self.0 = [2.0 * band - self.0[0], 2.0 * low - self.0[1]];
        if high {
            x - k * band - low
        } else {
            low
        }
    }
}

fn filter(samples: &mut [f32], channels: usize, rate: u32, lane: &Lane) {
    let mut halves = vec![[Half::default(); 2]; channels];
    let mut was_high = None;
    let mut wet = 0.0;
    along(samples, channels, rate, lane, |_, part, from, to| {
        if (from, to) == (0.0, 0.0) {
            wet = 0.0;
            was_high = None;
            return;
        }
        let turned = Turned::at((from + to) * 0.5, rate);
        if was_high.replace(turned.high) != Some(turned.high) {
            halves.fill([Half::default(); 2]);
            wet = 0.0;
        }
        for (index, frame) in part.chunks_exact_mut(channels).enumerate() {
            let wet = wet + (turned.wet - wet) * (index + 1) as f32 / EVERY as f32;
            for (sample, halves) in frame.iter_mut().zip(&mut halves) {
                let mut sound = *sample;
                for (half, numbers) in halves.iter_mut().zip(turned.halves) {
                    sound = half.pass(sound, numbers, turned.high);
                }
                *sample += (sound - *sample) * wet;
            }
        }
        wet = turned.wet;
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    const RATE: u32 = 44_100;

    fn tone(hz: f64, seconds: f64) -> Vec<f32> {
        let step = std::f64::consts::TAU * hz / f64::from(RATE);
        (0..(seconds * f64::from(RATE)) as usize)
            .map(|i| ((step * i as f64).sin() * 0.5) as f32)
            .collect()
    }

    fn db(samples: &[f32]) -> f32 {
        let power = samples.iter().map(|x| x * x).sum::<f32>() / samples.len() as f32;
        10.0 * (power / 0.125).max(1e-9).log10()
    }

    /// How loud a tone is after the knobs, away from the ends.
    fn heard(hz: f64, knobs: &Knobs) -> f32 {
        let mut samples = tone(hz, 2.0);
        turn(&mut samples, 1, RATE, knobs);
        db(&samples[22_050..66_150])
    }

    #[test]
    fn a_lane_moves_and_jumps() {
        let lane = Lane::still(0.0).jump(1.0, 1.0).to(3.0, 0.0);
        assert_eq!((lane.at(-1.0), lane.at(0.9), lane.at(1.0)), (0.0, 0.0, 1.0));
        assert!((lane.at(2.0) - 0.5).abs() < 1e-6);
        assert_eq!((lane.at(3.0), lane.at(9.0)), (0.0, 0.0));
        let slow = Lane::still(1.0).ease(1.0, 2.0, 0.0);
        assert!((slow.at(1.5) - 0.5).abs() < 1e-6 && slow.at(1.1) > 0.94);
    }

    #[test]
    fn untouched_knobs_change_nothing() {
        let mut samples = tone(300.0, 0.5);
        turn(&mut samples, 1, RATE, &Knobs::default());
        assert_eq!(samples, tone(300.0, 0.5));
    }

    #[test]
    fn the_bass_goes_and_the_rest_stays() {
        let without = Knobs {
            bass: Lane::still(-1.0),
            ..Default::default()
        };
        assert!(heard(60.0, &without) < -45.0);
        assert!((-7.0..-5.0).contains(&heard(280.0, &without)));
        assert!(heard(1_000.0, &without).abs() < 0.2);
        let more = Knobs {
            bass: Lane::still(1.0),
            ..Default::default()
        };
        assert!((6.5..7.1).contains(&heard(60.0, &more)));
    }

    #[test]
    fn the_filter_opens_and_closes() {
        let at = |place: f32, hz: f64| {
            let knobs = Knobs {
                filter: Lane::still(place),
                ..Default::default()
            };
            heard(hz, &knobs)
        };
        assert!(at(1.0, 500.0) < -60.0 && at(0.5, 100.0) < -40.0);
        assert!(at(0.5, 3_000.0).abs() < 0.5);
        assert!(at(-1.0, 1_000.0) < -60.0 && at(-0.65, 6_000.0) < -45.0);
        assert!(at(-0.65, 100.0).abs() < 0.5);
        // It rings where it is.
        assert!((1.5..4.5).contains(&at(0.5, 410.0)));
    }

    #[test]
    fn no_knob_clicks() {
        let knobs = Knobs {
            volume: Lane::still(0.0).jump(0.3, 1.0).jump(1.7, 0.0),
            bass: Lane::still(-1.0).jump(0.6, 0.0),
            filter: Lane::still(-0.8).to(0.9, 0.0).jump(1.0, 0.4).to(1.5, 0.6),
            ..Default::default()
        };
        let mut samples = tone(150.0, 2.0);
        let steepest = |samples: &[f32]| {
            let steps = samples.windows(2).map(|pair| (pair[1] - pair[0]).abs());
            steps.fold(0.0, f32::max)
        };
        let own = steepest(&samples);
        turn(&mut samples, 1, RATE, &knobs);
        assert!(steepest(&samples) < own * 3.0, "{}", steepest(&samples));
    }
}
