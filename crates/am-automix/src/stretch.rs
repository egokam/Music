//! Changing the tempo and the pitch of a song, each without the other.
//!
//! The song is played as it is, and from time to time it jumps a few
//! milliseconds ahead or back, where the sound goes on in the same way. The
//! place wanted at each moment is always counted from the beginning, so the
//! beats never drift away.

use crate::song::Song;

/// Where a song is during a mix and after it.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Path {
    /// Its point when the mix begins. Below zero, some silence comes first.
    pub enters: f64,
    /// Its speed, 1 being its own.
    pub speed: f64,
    /// How long that speed is held.
    pub holds: f64,
    /// How long it then takes to reach the last speed, little by little.
    pub settles: f64,
    /// The last speed: its own, for a song that goes on after the mix.
    pub ends: f64,
}

impl Path {
    /// At its own speed from the beginning.
    pub fn plain(enters: f64) -> Self {
        Self {
            enters,
            speed: 1.0,
            holds: 0.0,
            settles: 0.0,
            ends: 1.0,
        }
    }

    /// The point of the song `time` seconds after the beginning of the mix.
    pub fn at(&self, time: f64) -> f64 {
        let held = time.min(self.holds);
        let after = (time - self.holds).clamp(0.0, self.settles);
        let rest = (time - self.holds - self.settles).max(0.0);
        let mut point = self.enters + held * self.speed + rest * self.ends + after * self.speed;
        if self.settles > 0.0 {
            // The speed changes along a straight line.
            point += (self.ends - self.speed) * after * after / (2.0 * self.settles);
        }
        point
    }

    /// When the song reaches `point`, the opposite of [`Path::at`].
    pub fn when(&self, point: f64) -> f64 {
        let settled = self.holds + self.settles;
        let beyond = point - self.at(settled);
        if beyond >= 0.0 {
            return settled + beyond / self.ends;
        }
        let (mut low, mut high) = (0.0, settled);
        for _ in 0..50 {
            let middle = (low + high) * 0.5;
            if self.at(middle) < point {
                low = middle;
            } else {
                high = middle;
            }
        }
        low
    }

    /// Its speed at a moment, compared to its own.
    pub fn pace(&self, time: f64) -> f64 {
        if time <= self.holds {
            return self.speed;
        }
        let part = ((time - self.holds) / self.settles.max(1e-6)).min(1.0);
        self.speed + (self.ends - self.speed) * part
    }

    /// When it is back at its own speed.
    pub fn settled(&self) -> f64 {
        if self.speed == 1.0 {
            0.0
        } else {
            self.holds + self.settles
        }
    }
}

/// How far from the wanted place it may be before a jump, in seconds.
const LOOSE: f64 = 0.008;
/// How far around the wanted place a good point to land is looked for.
const REACH: f64 = 0.011;
/// Length of the passage from one place to the other.
const JOIN: f64 = 0.012;

/// `frames` of `song` along `path`, and the frame of the song that comes next.
/// `pitch` tells how much faster its waves are at each moment, 1 being their
/// own: there, and at its own speed, the song is copied as it is.
pub(crate) fn along(
    song: &Song,
    path: &Path,
    pitch: &dyn Fn(f64) -> f64,
    frames: usize,
) -> (Vec<f32>, i64) {
    let rate = f64::from(song.pcm.rate);
    let count = |seconds: f64| (seconds * rate).round() as i64;
    let (join, reach, loose) = (count(JOIN), count(REACH), LOOSE * rate);
    let channels = song.pcm.channels;
    let mut out = Vec::with_capacity(frames * channels);
    let mut place = count(path.enters) as f64;
    let mut done = 0i64;
    let total = frames as i64;
    while done < total {
        let time = done as f64 / rate;
        let (ratio, wanted) = (pitch(time), path.at(time) * rate);
        let far = (wanted - place).abs() > loose;
        // Back to its own pitch, it lands on a frame of its own as well.
        let between = ratio == 1.0 && place.fract() != 0.0;
        if (far || between) && done + join < total {
            let target = if far {
                best(
                    song,
                    place.round() as i64,
                    wanted.round() as i64,
                    reach,
                    join,
                ) as f64
            } else {
                place.round()
            };
            for index in 0..join {
                let into = (index as f32 + 0.5) / join as f32;
                let ahead = index as f64 * ratio;
                for channel in 0..channels {
                    let old = song.between(place + ahead, channel);
                    let new = song.between(target + ahead, channel);
                    out.push(old + (new - old) * into);
                }
            }
            place = target + join as f64 * ratio;
            done += join;
        } else {
            let step = join.min(total - done);
            for index in 0..step {
                for channel in 0..channels {
                    out.push(song.between(place + index as f64 * ratio, channel));
                }
            }
            place += step as f64 * ratio;
            done += step;
        }
    }
    (out, place.round() as i64)
}

/// The place near `wanted` where the sound is most like the one at `place`.
fn best(song: &Song, place: i64, wanted: i64, reach: i64, join: i64) -> i64 {
    // Every fourth frame is enough to choose, then the neighbours are tried.
    let every = (song.pcm.rate / 11_025).max(1) as i64;
    let mono = |frame: i64| {
        let sum: f32 = (0..song.pcm.channels).map(|c| song.sample(frame, c)).sum();
        sum
    };
    // Twice the join, so that the bass is compared as well.
    let model: Vec<f32> = (0..join * 2 / every)
        .map(|i| mono(place + i * every))
        .collect();
    let likeness = |target: i64| {
        let (mut product, mut power) = (0.0f32, 1e-9f32);
        for (index, sample) in model.iter().enumerate() {
            let other = mono(target + index as i64 * every);
            product += sample * other;
            power += other * other;
        }
        product / power.sqrt()
    };
    let choose = |places: &mut dyn Iterator<Item = i64>| {
        let mut found = (wanted, f32::MIN);
        for place in places {
            let value = likeness(place);
            if value > found.1 {
                found = (place, value);
            }
        }
        found.0
    };
    let rough = choose(&mut (-reach / every..=reach / every).map(|i| wanted + i * every));
    choose(&mut (rough - every..=rough + every))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::song::{Pcm, Piece};
    use std::f64::consts::TAU;

    fn tone(hz: f64, seconds: f64) -> Pcm {
        let rate = 44_100;
        let samples = (0..(seconds * f64::from(rate)) as usize)
            .map(|i| ((TAU * hz * i as f64 / f64::from(rate)).sin() * 0.5) as f32)
            .collect();
        Pcm::new(rate, 1, samples)
    }

    fn whole(pcm: &Pcm) -> Song<'_> {
        Song::new(Piece { pcm, from: 0.0 }, &[])
    }

    #[test]
    fn the_path_goes_back_to_its_own_speed() {
        let path = Path {
            enters: 2.0,
            speed: 1.06,
            holds: 10.0,
            settles: 8.0,
            ends: 1.0,
        };
        assert_eq!(path.at(0.0), 2.0);
        assert!((path.at(10.0) - 12.6).abs() < 1e-9);
        assert!((path.at(18.0) - (12.6 + 8.0 + 0.24)).abs() < 1e-9);
        assert!((path.at(30.0) - path.at(18.0) - 12.0).abs() < 1e-9);
        for time in [0.5, 9.0, 13.0, 18.0, 40.0] {
            assert!((path.when(path.at(time)) - time).abs() < 1e-6);
        }
    }

    #[test]
    fn the_pitch_stays_and_the_sound_is_whole() {
        for (hz, speed) in [(440.0, 1.08), (440.0, 0.92), (70.0, 1.05)] {
            let song = tone(hz, 12.0);
            let path = Path {
                enters: 0.0,
                speed,
                holds: 10.0,
                settles: 0.0,
                ends: 1.0,
            };
            let (out, next) = along(&whole(&song), &path, &|_| 1.0, 44_100 * 8);
            let passes = out.windows(2).filter(|w| w[0] <= 0.0 && w[1] > 0.0).count();
            let heard = passes as f64 / 8.0;
            assert!((heard - hz).abs() < hz * 0.01, "{heard} for {hz}");
            // It is where it should be, give or take what is not heard.
            let place = next as f64 / 44_100.0;
            assert!((place - 8.0 * speed).abs() < 0.02, "{place}");
            // No clicks and no holes.
            let step = out.windows(2).map(|w| (w[1] - w[0]).abs());
            assert!(step.fold(0.0, f32::max) < 0.06);
            let power = |part: &[f32]| part.iter().map(|x| x * x).sum::<f32>() / part.len() as f32;
            for part in out.chunks_exact(4_410) {
                assert!((0.1..0.15).contains(&power(part)), "{}", power(part));
            }
        }
    }

    #[test]
    fn its_own_speed_changes_nothing() {
        let song = tone(330.0, 3.0);
        let (out, next) = along(&whole(&song), &Path::plain(1.0), &|_| 1.0, 44_100);
        assert_eq!(next, 88_200);
        assert_eq!(out[..], song.samples[44_100..88_200]);
    }

    #[test]
    fn a_ride_ends_at_the_other_tempo() {
        let path = Path {
            enters: 10.0,
            speed: 1.0,
            holds: 0.0,
            settles: 20.0,
            ends: 1.2,
        };
        assert!((path.at(20.0) - 32.0).abs() < 1e-9);
        assert!((path.at(30.0) - 44.0).abs() < 1e-9);
        assert!((path.when(44.0) - 30.0).abs() < 1e-6);
    }

    #[test]
    fn the_pitch_moves_alone_and_comes_back() {
        for (hz, half_tones) in [(440.0, 2.0), (440.0, -2.0), (90.0, 1.0)] {
            let song = tone(hz, 12.0);
            let higher = 2f64.powf(half_tones / 12.0);
            // Shifted for five seconds, a second of glide, then its own again.
            let pitch = |time: f64| higher.powf((6.0 - time).clamp(0.0, 1.0));
            let (out, next) = along(&whole(&song), &Path::plain(0.0), &pitch, 44_100 * 8);
            let heard = |part: &[f32]| {
                let passes = part.windows(2).filter(|w| w[0] <= 0.0 && w[1] > 0.0);
                passes.count() as f64 / (part.len() as f64 / 44_100.0)
            };
            let shifted = heard(&out[..44_100 * 4]);
            assert!((shifted / (hz * higher) - 1.0).abs() < 0.012, "{shifted}");
            let own = heard(&out[44_100 * 6 + 5_000..]);
            assert!((own / hz - 1.0).abs() < 0.012, "{own}");
            let place = next as usize;
            assert!(place.abs_diff(44_100 * 8) < 800, "{place}");
            // The last of it is the song itself, frame by frame.
            assert_eq!(out[out.len() - 100..], song.samples[place - 100..place]);
            let step = out.windows(2).map(|w| (w[1] - w[0]).abs());
            assert!(step.fold(0.0, f32::max) < 0.06);
        }
    }
}
