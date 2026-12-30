//! The sound of a mix.

use crate::knobs::{turn, Knobs, Lane};
use crate::plan::Mix;
use crate::room::{room, RINGS};
use crate::song::{Cut, Piece, Song};
use crate::stretch::{along, Path};

/// What is done to the two songs of a mix, from its beginning.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Score {
    /// The hands on the current song and on the next one.
    pub knobs: [Knobs; 2],
    /// What is left out of each of them, or heard again.
    pub cuts: [Vec<Cut>; 2],
    /// Half tones from the key of the current song to one that suits the next.
    /// They meet in the first, then both pass to the second before the swap.
    pub shift: f64,
    /// Seconds from an echo to the next one.
    pub echo: f64,
    /// How much louder the next song is, in dB: both sound alike in the mix,
    /// which goes from the loudness of the one to that of the other.
    pub louder: f32,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Rendered {
    /// From the beginning of the mix until the next song is alone, at its own
    /// speed.
    pub samples: Vec<f32>,
    /// The frame of the song, counted from its beginning, that comes after
    /// them.
    pub next: usize,
}

impl Score {
    /// The knobs that send the sound of the two songs somewhere else.
    fn silent(&self, lane: fn(&Knobs) -> &Lane) -> bool {
        self.knobs.iter().all(|knobs| lane(knobs).stays(0.0))
    }

    /// Seconds in which something still rings once the current song is over.
    fn rings(&self) -> f64 {
        if self.silent(|knobs| &knobs.reverb) && self.silent(|knobs| &knobs.echo) {
            0.0
        } else {
            RINGS
        }
    }

    /// Seconds from the beginning of the mix until the next song is alone and
    /// as it is.
    pub fn lasts(&self, mix: &Mix) -> f64 {
        (mix.length + self.rings()).max(mix.path.settled())
    }

    /// The parts of the two songs that are heard in the mix: from where to
    /// where.
    pub fn parts(&self, mix: &Mix) -> [(f64, f64); 2] {
        let paths = [(&mix.leaving, mix.length), (&mix.path, self.lasts(mix))];
        let part = |index: usize| {
            let (path, lasts) = paths[index];
            let (from, to) = (path.at(0.0), path.at(lasts));
            let cuts = &self.cuts[index];
            // Each stretch goes from a cut to the next one.
            let mut heard = (f64::MAX, f64::MIN);
            let mut add = |from: f64, to: f64| {
                heard = (heard.0.min(from), heard.1.max(to));
            };
            let first = cuts.first().map_or(to, |cut| cut.at.min(to));
            if first > from {
                add(from, first);
            }
            for (index, cut) in cuts.iter().enumerate() {
                let next = cuts.get(index + 1).map_or(to, |next| next.at.min(to));
                if next > cut.at {
                    add(cut.from, cut.from + next - cut.at);
                }
            }
            heard
        };
        [part(0), part(1)]
    }
}

/// How loud the room and the echo are, compared to what is sent to them.
const ROOM: f32 = 0.9;
/// What is left of an echo in the next one.
const KEPT: f32 = 0.66;

/// How much the pitch of the current song and of the next one is moved.
fn pitches(mix: &Mix, shift: f64, time: f64) -> (f64, f64) {
    if shift == 0.0 {
        return (1.0, 1.0);
    }
    // Within a bar, about.
    let glide = 2.0f64.min(mix.swap);
    let part = ((time - mix.swap) / glide + 1.0).clamp(0.0, 1.0);
    let part = part * part * (3.0 - 2.0 * part);
    let by = |tones: f64| {
        if tones == 0.0 {
            1.0
        } else {
            2f64.powf(tones / 12.0)
        }
    };
    (by(shift * part), by(shift * (part - 1.0)))
}

/// Mixes a piece of the current song with one of the next, which has the same
/// rate and as many channels.
pub fn render(current: Piece, next: Piece, mix: &Mix, score: &Score) -> Rendered {
    let rate = current.pcm.rate;
    let hz = f64::from(rate);
    let channels = current.pcm.channels;
    let count = |seconds: f64| (seconds * hz).round() as i64;
    let frames = count(mix.length).max(1) as usize;
    let (dry, still) = (score.silent(|k| &k.reverb), score.silent(|k| &k.echo));
    let whole = (count(score.lasts(mix)) as usize).max(frames);

    // Each song alone, at the tempo and in the key of the mix.
    let [leaving, coming] = [
        Song::new(current, &score.cuts[0]),
        Song::new(next, &score.cuts[1]),
    ];
    let ((mut old, _), (mut new, place)) = std::thread::scope(|scope| {
        let new = scope.spawn(|| {
            let pitch = |time| pitches(mix, score.shift, time).1;
            along(&coming, &mix.path, &pitch, whole)
        });
        let path = Path {
            // On the frame at which the song is left.
            enters: count(mix.leaves) as f64 / hz,
            ..mix.leaving
        };
        let pitch = |time| pitches(mix, score.shift, time).0;
        let old = along(&leaving, &path, &pitch, frames);
        (old, new.join().expect("the next song"))
    });
    old.resize(whole * channels, 0.0);
    // Both at the same loudness, then the hands.
    let trims = trims(mix, score.louder);
    let each = |samples: &mut Vec<f32>, trim: Lane, knobs: &Knobs| {
        let trim = Knobs {
            volume: trim,
            ..Default::default()
        };
        turn(samples, channels, rate, &trim);
        let own = Loudness::of(samples, channels, rate);
        turn(samples, channels, rate, knobs);
        own
    };
    let [trim, other] = trims;
    let loudest = std::thread::scope(|scope| {
        let new = scope.spawn(|| each(&mut new, other, &score.knobs[1]));
        let old = each(&mut old, trim, &score.knobs[0]);
        old.max(&new.join().expect("the next song"))
    });

    let mut made = vec![0.0f32; whole * channels];
    if !dry {
        made = room(
            &sent(&old, &new, channels, rate, score, |k| &k.reverb),
            channels,
            rate,
        );
        made.iter_mut().for_each(|x| *x *= ROOM);
    }
    if !still {
        let sent = sent(&old, &new, channels, rate, score, |k| &k.echo);
        echo(&sent, channels, rate, score.echo, &mut made);
    }
    // Whatever still rings goes before the song is alone.
    if !(dry && still) {
        let gone = (whole as f64 / hz).max(1.0);
        let lane = Lane::still(1.0).to(gone - 1.0, 1.0).to(gone, 0.0);
        let fade = Knobs {
            volume: lane,
            ..Default::default()
        };
        turn(&mut made, channels, rate, &fade);
    }
    for ((made, old), new) in made.iter_mut().zip(&old).zip(&new) {
        *made += old + new;
    }
    loudest.keep(&mut made, channels, rate);
    keep_below_full(&mut made, channels, rate);
    Rendered {
        samples: made,
        next: place.max(0) as usize,
    }
}

/// The volumes that bring both songs to the same loudness, which goes from
/// that of the current one to that of the next.
fn trims(mix: &Mix, louder: f32) -> [Lane; 2] {
    let louder = louder.clamp(-8.0, 8.0);
    if louder.abs() < 0.5 {
        return [Lane::still(1.0), Lane::still(1.0)];
    }
    let gain = |db: f32| 10f32.powf(db / 20.0);
    let (mut old, mut new) = (Lane::still(1.0), Lane::still(gain(-louder)));
    for step in 1..=24 {
        let part = step as f32 / 24.0;
        let time = mix.length * f64::from(part);
        old = old.to(time, gain(louder * part));
        new = new.to(time, gain(louder * (part - 1.0)));
    }
    [old, new.to(mix.length, 1.0)]
}

/// What both songs send to the room, or to the echo.
fn sent(
    old: &[f32],
    new: &[f32],
    channels: usize,
    rate: u32,
    score: &Score,
    lane: fn(&Knobs) -> &Lane,
) -> Vec<f32> {
    let mut sum = vec![0.0; old.len()];
    for (samples, knobs) in [old, new].into_iter().zip(&score.knobs) {
        let lane = lane(knobs);
        if lane.stays(0.0) {
            continue;
        }
        for (frame, sum) in sum.chunks_exact_mut(channels).enumerate() {
            // What a knob does at its middle is almost what it does at the end.
            let part = lane.at(frame as f64 / f64::from(rate)).clamp(0.0, 1.0);
            if part > 0.0 {
                let gain = (part * std::f32::consts::FRAC_PI_2).sin();
                for (channel, sum) in sum.iter_mut().enumerate() {
                    *sum += samples[frame * channels + channel] * gain;
                }
            }
        }
    }
    sum
}

/// Adds to `made` the echoes of `sent`, each weaker and thinner than the one
/// before.
fn echo(sent: &[f32], channels: usize, rate: u32, delay: f64, made: &mut [f32]) {
    let hz = rate as f32;
    let share = |hz_at: f32| 1.0 - (-std::f32::consts::TAU * hz_at / hz).exp();
    let (low, high) = (share(220.0), share(4_500.0));
    let back = ((delay * f64::from(rate)).round() as usize).max(1) * channels;
    let mut line = vec![0.0f32; back];
    let mut state = vec![[0.0f32; 2]; channels];
    for (index, (sent, made)) in sent.iter().zip(made).enumerate() {
        let heard = line[index % back];
        let state = &mut state[index % channels];
        state[0] += high * (heard - state[0]);
        state[1] += low * (state[0] - state[1]);
        let thin = state[0] - state[1];
        line[index % back] = sent + thin * KEPT;
        *made += heard * 0.8;
    }
}

/// How loud something is every few hundredths of a second.
struct Loudness(Vec<f32>);

impl Loudness {
    const STEP: f64 = 0.05;
    /// Steps before and after each that count for it.
    const AROUND: usize = 12;

    fn of(samples: &[f32], channels: usize, rate: u32) -> Self {
        let size = (f64::from(rate) * Self::STEP) as usize * channels;
        let powers = samples
            .chunks(size)
            .map(|part| part.iter().map(|x| x * x).sum::<f32>() / part.len() as f32);
        let powers: Vec<f32> = powers.collect();
        let around = |index: usize| {
            let from = index.saturating_sub(Self::AROUND);
            let part = &powers[from..(index + Self::AROUND + 1).min(powers.len())];
            part.iter().sum::<f32>() / part.len() as f32
        };
        Self((0..powers.len()).map(around).collect())
    }

    fn max(self, other: &Self) -> Self {
        let pairs = self.0.iter().zip(&other.0);
        Self(pairs.map(|(a, b)| a.max(*b)).collect())
    }

    /// Lowers the moments in which `made` is louder than this, little by
    /// little, as a hand would do.
    fn keep(&self, made: &mut [f32], channels: usize, rate: u32) {
        /// A mix may be a little louder than its songs.
        const MORE: f32 = 1.2;
        let own = Self::of(made, channels, rate);
        let last = own.0.len().saturating_sub(1);
        let mut lane = Lane::default();
        for (index, (own, wanted)) in own.0.iter().zip(&self.0).enumerate() {
            let gain = (wanted * MORE / own.max(1e-9)).sqrt().clamp(0.4, 1.0);
            // The ends belong to the songs alone.
            let ends = index.min(last - index) as f32 / 12.0;
            let gain = 1.0 + (gain - 1.0) * ends.min(1.0);
            lane = lane.to((index as f64 + 0.5) * Self::STEP, gain);
        }
        let knobs = Knobs {
            volume: lane,
            ..Default::default()
        };
        turn(made, channels, rate, &knobs);
    }
}

/// Lowers the few moments in which two songs together are too loud.
fn keep_below_full(samples: &mut [f32], channels: usize, rate: u32) {
    const TOP: f32 = 0.98;
    let block = (rate as usize / 200).max(1) * channels;
    let wanted: Vec<f32> = samples
        .chunks(block)
        .map(|part| TOP / part.iter().fold(TOP, |peak, x| peak.max(x.abs())))
        .collect();
    if wanted.iter().all(|gain| *gain >= 1.0) {
        return;
    }
    // Ready before each peak and released slowly after it.
    let mut gains = wanted.clone();
    for index in 1..gains.len() {
        gains[index] = gains[index].min(gains[index - 1] + 0.01);
    }
    for index in (0..gains.len() - 1).rev() {
        gains[index] = gains[index].min(gains[index + 1] + 0.05);
    }
    let edge = |index: usize| {
        let before = index.checked_sub(1).map_or(1.0, |i| gains[i]);
        before.min(gains.get(index).copied().unwrap_or(1.0))
    };
    for (index, part) in samples.chunks_mut(block).enumerate() {
        let (from, to) = (edge(index), edge(index + 1));
        let count = part.len() as f32;
        for (at, sample) in part.iter_mut().enumerate() {
            *sample *= from + (to - from) * at as f32 / count;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::plan::Style;
    use crate::song::Pcm;

    const HZ: usize = 44_100;

    fn noise(seed: u32, seconds: usize, size: f32) -> Pcm {
        let mut state = seed;
        let samples = (0..seconds * HZ * 2)
            .map(|_| {
                state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                (state as f32 / u32::MAX as f32 * 2.0 - 1.0) * size
            })
            .collect();
        Pcm::new(HZ as u32, 2, samples)
    }

    fn tone(hz: f64, seconds: usize, size: f32) -> Pcm {
        let wave = |i: usize| (i as f64 / HZ as f64 * hz * std::f64::consts::TAU).sin();
        let samples = (0..seconds * HZ * 2).map(|i| wave(i / 2) as f32 * size);
        Pcm::new(HZ as u32, 2, samples.collect())
    }

    /// Four seconds from the first second of a song decoded from its 100th on.
    fn mix(speed: f64) -> Mix {
        let ride = |enters: f64, speed: f64, ends: f64| Path {
            enters,
            speed,
            holds: 0.0,
            settles: 4.0,
            ends,
        };
        Mix {
            leaving: ride(101.0, 1.0, 1.0 / speed),
            path: ride(0.5, speed, 1.0),
            ..Mix::simple(Style::Swap, 101.0, 4.0, 0.5)
        }
    }

    /// The bass passes at the middle and one song fades into the other.
    fn hands() -> Score {
        let old = Knobs {
            volume: Lane::still(1.0).to(2.0, 1.0).to(4.0, 0.0),
            bass: Lane::still(0.0).jump(2.0, -1.0),
            ..Default::default()
        };
        let new = Knobs {
            volume: Lane::still(0.0).to(2.0, 1.0),
            bass: Lane::still(-1.0).jump(2.0, 0.0),
            ..Default::default()
        };
        Score {
            knobs: [old, new],
            ..Default::default()
        }
    }

    fn made(current: &Pcm, next: &Pcm, mix: &Mix, score: &Score) -> Rendered {
        let current = Piece {
            pcm: current,
            from: 100.0,
        };
        let next = Piece {
            pcm: next,
            from: 0.0,
        };
        render(current, next, mix, score)
    }

    fn loudest(samples: &[f32]) -> f32 {
        samples.iter().fold(0.0, |peak, x| peak.max(x.abs()))
    }

    #[test]
    fn it_begins_as_the_one_and_ends_as_the_other() {
        let (current, next) = (noise(1, 6, 0.3), noise(7, 16, 0.3));
        let plain = (mix(1.0), hands());
        let faster = (mix(1.05), hands());
        let mut full = (mix(1.1), hands());
        full.1.shift = 2.0;
        full.1.echo = 0.3;
        full.1.louder = 4.0;
        full.1.knobs[0].reverb = Lane::still(0.0).to(3.0, 0.5);
        full.1.knobs[0].echo = Lane::still(0.0).to(3.0, 0.5);
        full.1.cuts[0] = vec![crate::song::Cut {
            at: 102.0,
            from: 101.0,
        }];
        for (mix, score) in [plain, faster, full] {
            let made = made(&current, &next, &mix, &score);
            for index in 0..200 {
                let before = current.samples[HZ * 2 + index];
                assert!((made.samples[index] - before).abs() < 0.02, "{mix:?}");
            }
            // The rest of the next song goes on from there without a step.
            let last = made.samples.len() - 40;
            let from = made.next * 2 - 40;
            for index in 0..40 {
                let step = made.samples[last + index] - next.samples[from + index];
                assert!(step.abs() < 0.004, "{step} in {mix:?}");
            }
        }
    }

    #[test]
    fn the_parts_it_needs_are_known_before() {
        let (mix, mut score) = (mix(1.1), hands());
        let [old, new] = score.parts(&mix);
        assert_eq!(old.0, 101.0);
        assert!((old.1 - mix.leaving.at(4.0)).abs() < 1e-9);
        assert_eq!(new, (0.5, mix.path.at(4.0)));
        // A second held again and again, and a piece from elsewhere.
        let cut = |at: f64, from: f64| crate::song::Cut { at, from };
        score.cuts = [
            vec![cut(102.0, 101.0), cut(103.0, 101.0), cut(104.0, 101.0)],
            vec![cut(0.5, 20.5), cut(2.0, 2.0)],
        ];
        let [old, new] = score.parts(&mix);
        assert!(old.0 == 101.0 && old.1 <= 102.0 + 1e-9, "{old:?}");
        assert_eq!(new, (2.0, 22.0));
        // What rings lasts longer than the current song.
        score.knobs[0].reverb = Lane::still(1.0);
        assert_eq!(score.lasts(&mix), 4.0 + RINGS);
    }

    #[test]
    fn echoes_go_on_after_the_end_and_die() {
        let (current, next) = (tone(630.0, 6, 0.5), tone(100.0, 16, 0.0));
        let mut score = hands();
        score.echo = 0.375;
        score.knobs[0].echo = Lane::still(1.0);
        let made = made(&current, &next, &mix(1.0), &score);
        let loud = |from: f64| {
            let from = (from * HZ as f64) as usize * 2;
            loudest(&made.samples[from..from + 8_820])
        };
        assert!(loud(4.1) > 0.03, "{}", loud(4.1));
        assert!(loud(6.0) < loud(4.1) * 0.5 && loud(8.2) < 0.01);
    }

    #[test]
    fn the_bass_is_never_doubled() {
        let (current, next) = (tone(50.0, 6, 0.6), tone(55.0, 16, 0.6));
        let made = made(&current, &next, &mix(1.0), &hands());
        // Instead of the 1.2 of both together.
        let peak = loudest(&made.samples);
        assert!(peak < 0.8, "{peak}");
    }

    #[test]
    fn two_loud_songs_are_not_twice_as_loud() {
        let (current, next) = (noise(1, 6, 0.99), noise(7, 16, 0.99));
        let made = made(&current, &next, &mix(1.0), &hands());
        let middle = &made.samples[HZ * 2..HZ * 6];
        assert!(loudest(middle) <= 0.995, "{}", loudest(middle));
        let power = middle.iter().map(|x| x * x).sum::<f32>() / middle.len() as f32;
        // The power of such noise alone is about a third.
        assert!((0.15..0.45).contains(&power), "{power}");
    }

    #[test]
    fn the_loudness_goes_from_one_song_to_the_other() {
        // The next one is half as loud: 6 dB.
        let (current, next) = (noise(1, 6, 0.4), noise(7, 16, 0.2));
        let mut score = hands();
        score.louder = -6.0;
        let made = made(&current, &next, &mix(1.0), &score);
        let power = |from: f64, to: f64| {
            let at = |time: f64| (time * HZ as f64) as usize * 2;
            let part = &made.samples[at(from)..at(to)];
            10.0 * (part.iter().map(|x| x * x).sum::<f32>() / part.len() as f32).log10()
        };
        let levels = [power(0.0, 0.5), power(1.8, 2.2), power(3.5, 4.0)];
        assert!((levels[0] - levels[2] - 5.4).abs() < 1.2, "{levels:?}");
        assert!(
            levels[1] < levels[0] + 1.0 && levels[1] > levels[2] - 1.0,
            "{levels:?}"
        );
    }
}
