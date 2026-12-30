//! The room of [`am_core::effect::Effect`], around the sound that goes to the
//! device, after songs were mixed. The speed is a change of the rate conversion.
//!
//! It is a network of eight delays that feed each other (after J. Stautner and M. Puckette), whose
//! echoes are first scattered and get darker as they fade.

const LINES: usize = 8;
/// How long each delay is, in seconds: with nothing in common, so that no echo
/// falls on another.
const DELAYS: [f32; LINES] = [
    0.0371, 0.0413, 0.0467, 0.0539, 0.0593, 0.0679, 0.0743, 0.0831,
];
/// The scattering of the sound that comes in.
const SCATTER: [f32; 4] = [0.0047, 0.0036, 0.0127, 0.0093];
/// Between the sound and its first echo.
const BEFORE: f32 = 0.018;
/// How much the delays breathe, in seconds: without it the tail would ring.
const DRIFT: f32 = 0.000_25;
/// Samples between two steps of that.
const PACE: usize = 32;
/// Below this the tail is over.
const SILENCE: f32 = 1e-5;

/// A ring of samples.
#[derive(Default)]
struct Line {
    samples: Vec<f32>,
    at: usize,
}

impl Line {
    fn new(seconds: f32, rate: f32) -> Self {
        Self {
            samples: vec![0.0; (seconds * rate).ceil() as usize + 4],
            at: 0,
        }
    }

    fn push(&mut self, sample: f32) {
        self.at = if self.at + 1 == self.samples.len() {
            0
        } else {
            self.at + 1
        };
        self.samples[self.at] = sample;
    }

    /// The sample of so many steps ago.
    fn ago(&self, steps: usize) -> f32 {
        let length = self.samples.len();
        self.samples[(self.at + length - steps.min(length - 1)) % length]
    }

    /// Between two of them.
    fn between(&self, steps: f32) -> f32 {
        let whole = steps as usize;
        let (near, far) = (self.ago(whole), self.ago(whole + 1));
        near + (far - near) * (steps - whole as f32)
    }
}

#[derive(Default)]
pub(crate) struct Reverb {
    rate: u32,
    lines: [Line; LINES],
    before: Line,
    scatter: [Line; 4],
    /// The echo each line is about to give, softened.
    soft: [f32; LINES],
    /// What of the deep bass goes out of the way, or it would cover the rest.
    deep: f32,
    /// How long each delay is now, and how it changes at each sample.
    length: [f32; LINES],
    slope: [f32; LINES],
    phase: [f32; LINES],
    pace: usize,
    /// How much of it is heard, on its way to what was asked.
    amount: f32,
    /// The highest echo lately.
    tail: f32,
}

impl Reverb {
    pub fn is_heard(&self) -> bool {
        self.amount > 0.0 || self.tail > SILENCE
    }

    fn reset(&mut self, rate: u32) {
        let per_second = rate as f32;
        *self = Self {
            rate,
            lines: DELAYS.map(|delay| Line::new(delay + DRIFT * 2.0, per_second)),
            before: Line::new(BEFORE, per_second),
            scatter: SCATTER.map(|delay| Line::new(delay, per_second)),
            length: DELAYS.map(|delay| delay * per_second),
            phase: std::array::from_fn(|line| line as f32 * 0.79),
            ..Self::default()
        };
    }

    /// Adds the room to the `got` frames of `sound`, made of 32 bit floats; the
    /// echoes go on after the end of the sound. Returns the frames there are.
    pub fn apply(
        &mut self,
        sound: &mut [u8],
        got: usize,
        (channels, rate): (usize, u32),
        asked: f32,
    ) -> usize {
        if channels == 0 || rate == 0 || (asked <= 0.0 && !self.is_heard()) {
            return got;
        }
        if self.rate != rate {
            self.reset(rate);
        }
        let width = channels * 4;
        let frames = if self.tail > SILENCE {
            sound.len() / width
        } else {
            got
        };
        let per_second = rate as f32;
        // Seconds until the echoes are a thousandth, and how dark they get.
        let decay = 1.2 + 3.6 * asked.max(self.amount);
        let gains = DELAYS.map(|delay| 10f32.powf(-3.0 * delay / decay));
        let pass = |hertz: f32| 1.0 - (-std::f32::consts::TAU * hertz / per_second).exp();
        let (soften, deepen) = (pass(5_200.0), pass(140.0));
        let approach = 1.0 - (-1.0 / (0.06 * per_second)).exp();
        let forget = (-1.0 / (0.2 * per_second)).exp();
        let scatter = SCATTER.map(|delay| (delay * per_second) as usize);
        let before = (BEFORE * per_second) as usize;
        for (index, frame) in sound.chunks_exact_mut(width).take(frames).enumerate() {
            if index >= got {
                frame.fill(0);
            }
            let read = |at: usize, frame: &[u8]| {
                let at = at * 4;
                f32::from_le_bytes([frame[at], frame[at + 1], frame[at + 2], frame[at + 3]])
            };
            let left = read(0, frame);
            let right = if channels > 1 { read(1, frame) } else { left };
            self.amount += (asked - self.amount) * approach;
            if asked <= 0.0 && self.amount < 1e-4 {
                self.amount = 0.0;
            }

            if self.pace == 0 {
                for (line, delay) in DELAYS.into_iter().enumerate() {
                    // Each at its own pace, a few times in ten seconds.
                    let step = 0.31 + 0.083 * line as f32;
                    self.phase[line] = (self.phase[line]
                        + std::f32::consts::TAU * step * PACE as f32 / per_second)
                        % std::f32::consts::TAU;
                    let goal = (delay + DRIFT * self.phase[line].sin()) * per_second;
                    self.slope[line] = (goal - self.length[line]) / PACE as f32;
                }
            }
            self.pace = (self.pace + 1) % PACE;

            let middle = (left + right) * 0.5 * self.amount.min(1.0).sqrt();
            self.deep += (middle - self.deep) * deepen;
            self.before.push(middle - self.deep);
            let mut inside = self.before.ago(before);
            for (line, delay) in self.scatter.iter_mut().zip(scatter) {
                let held = line.ago(delay.saturating_sub(1));
                let new = inside - held * 0.62;
                line.push(new);
                inside = held + new * 0.62;
            }

            let echoes: [f32; LINES] = std::array::from_fn(|line| {
                self.length[line] += self.slope[line];
                let echo = self.lines[line].between(self.length[line] - 1.0) * gains[line];
                self.soft[line] += (echo - self.soft[line]) * soften;
                self.soft[line]
            });
            // Every line hears all the others, and nothing is gained or lost.
            let mut spread = echoes;
            for half in [4, 2, 1] {
                for start in (0..LINES).filter(|at| at & half == 0) {
                    let (a, b) = (spread[start], spread[start + half]);
                    (spread[start], spread[start + half]) = (a + b, a - b);
                }
            }
            for (line, spread) in spread.into_iter().enumerate() {
                let side = if line % 2 == 0 { inside } else { -inside };
                // A small steady number keeps the arithmetic fast in silence.
                let new = spread * std::f32::consts::FRAC_1_SQRT_2 * 0.5 + side * 0.35;
                self.lines[line].push(new + 1e-18);
            }

            let [a, b, c, d, e, f, g, h] = echoes;
            let wide = (a - c + e - g, b - d + f - h);
            self.tail = wide.0.abs().max(wide.1.abs()).max(self.tail * forget);
            // The song steps back a little into the room.
            let near = 1.0 - 0.28 * self.amount;
            let mut write = |at: usize, value: f32| {
                frame[at * 4..at * 4 + 4].copy_from_slice(&value.to_le_bytes());
            };
            if channels > 1 {
                write(0, left * near + wide.0);
                write(1, right * near + wide.1);
            } else {
                write(0, left * near + (wide.0 + wide.1) * 0.5);
            }
        }
        if !self.is_heard() {
            // Nothing is left of it for the next time.
            self.rate = 0;
        }
        frames
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const RATE: u32 = 48_000;

    fn run(reverb: &mut Reverb, sound: &[(f32, f32)], asked: f32) -> Vec<(f32, f32)> {
        let mut bytes: Vec<u8> = sound
            .iter()
            .flat_map(|(l, r)| [l.to_le_bytes(), r.to_le_bytes()].concat())
            .collect();
        for piece in bytes.chunks_mut(480 * 8) {
            let frames = piece.len() / 8;
            assert_eq!(reverb.apply(piece, frames, (2, RATE), asked), frames);
        }
        let read = |b: &[u8]| f32::from_le_bytes([b[0], b[1], b[2], b[3]]);
        bytes
            .chunks_exact(8)
            .map(|b| (read(b), read(&b[4..])))
            .collect()
    }

    fn power(sound: &[(f32, f32)]) -> f32 {
        let sum: f32 = sound.iter().map(|(l, r)| l * l + r * r).sum();
        10.0 * (sum / sound.len() as f32 + 1e-20).log10()
    }

    /// A noise that is always the same.
    fn noise(frames: usize) -> Vec<(f32, f32)> {
        let mut seed = 1u32;
        let mut next = || {
            seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            seed as f32 / u32::MAX as f32 - 0.5
        };
        (0..frames).map(|_| (next(), next())).collect()
    }

    #[test]
    fn without_reverb_no_sample_changes() {
        let sound = noise(9_600);
        assert_eq!(run(&mut Reverb::default(), &sound, 0.0), sound);
    }

    #[test]
    fn the_echoes_fade_and_never_grow() {
        for asked in [0.2, 0.6, 1.0] {
            let mut reverb = Reverb::default();
            let sound = noise(RATE as usize * 2);
            let heard = run(&mut reverb, &sound, asked);
            let louder = power(&heard[RATE as usize..]) - power(&sound);
            assert!(louder.abs() < 6.0, "{asked}: {louder}");
            let silence = vec![(0.0, 0.0); RATE as usize * 10];
            let tail = run(&mut reverb, &silence, asked);
            let at = |second: f32| {
                let from = (second * RATE as f32) as usize;
                power(&tail[from..from + 9_600])
            };
            // As long as it was said, and then nothing.
            let lost = at(0.1) - at(1.1);
            let expected = 60.0 / (1.2 + 3.6 * asked);
            assert!(
                lost > expected * 0.7 && lost < expected * 3.0,
                "{asked}: {lost}"
            );
            assert!(at(0.1) > at(0.6) && at(2.0) < at(1.1));
            assert!(at(9.0) < at(0.1) - 50.0);
        }
    }

    #[test]
    fn the_room_is_wide_and_has_no_steady_ring() {
        let mut reverb = Reverb::default();
        run(&mut reverb, &noise(RATE as usize), 1.0);
        let tail = run(&mut reverb, &vec![(0.0, 0.0); RATE as usize], 1.0);
        let (mut both, mut left, mut right) = (0f32, 0f32, 0f32);
        for (l, r) in &tail {
            (both, left, right) = (both + l * r, left + l * l, right + r * r);
        }
        let alike = both / (left * right).sqrt();
        assert!(alike.abs() < 0.3, "{alike}");
    }

    #[test]
    fn it_goes_away_when_it_is_turned_off_and_goes_on_after_the_end() {
        let mut reverb = Reverb::default();
        run(&mut reverb, &noise(RATE as usize), 0.8);
        // The song is over: the room still answers.
        let mut rest = vec![0u8; 480 * 8];
        assert_eq!(reverb.apply(&mut rest, 0, (2, RATE), 0.8), 480);
        assert!(rest.iter().any(|byte| *byte != 0));
        run(&mut reverb, &vec![(0.0, 0.0); RATE as usize * 9], 0.0);
        assert!(!reverb.is_heard());
        assert_eq!(reverb.apply(&mut rest, 0, (2, RATE), 0.0), 0);
        let sound = noise(960);
        assert_eq!(run(&mut reverb, &sound, 0.0), sound);
    }

    #[test]
    fn a_change_makes_no_step() {
        let mut reverb = Reverb::default();
        let sound: Vec<(f32, f32)> = (0..48_000)
            .map(|i| (std::f32::consts::TAU * 200.0 * i as f32 / 48_000.0).sin() * 0.5)
            .map(|x| (x, x))
            .collect();
        let mut out = run(&mut reverb, &sound[..14_400], 0.0);
        out.extend(run(&mut reverb, &sound[14_400..28_800], 1.0));
        out.extend(run(&mut reverb, &sound[28_800..], 0.2));
        let steps = out.windows(2).map(|w| (w[1].0 - w[0].0).abs());
        // The wave alone moves by 0.013.
        assert!(steps.fold(0f32, f32::max) < 0.05);
    }
}
