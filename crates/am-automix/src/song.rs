//! Decoded songs, and how a mix hears them.

/// Decoded sound, frame by frame.
#[derive(Debug, Clone, PartialEq)]
pub struct Pcm {
    pub rate: u32,
    pub channels: usize,
    pub samples: Vec<f32>,
}

impl Pcm {
    pub fn new(rate: u32, channels: usize, samples: Vec<f32>) -> Self {
        Self {
            rate,
            channels: channels.max(1),
            samples,
        }
    }

    pub fn frames(&self) -> usize {
        self.samples.len() / self.channels
    }

    pub fn seconds(&self) -> f64 {
        self.frames() as f64 / f64::from(self.rate)
    }

    /// Silence outside of what is known.
    fn sample(&self, frame: i64, channel: usize) -> f32 {
        let frame = usize::try_from(frame).ok();
        let at = frame.map(|frame| frame * self.channels + channel);
        at.and_then(|at| self.samples.get(at))
            .copied()
            .unwrap_or(0.0)
    }
}

/// A piece of a song: what was decoded, and where in the song it begins, in
/// seconds.
#[derive(Debug, Clone, Copy)]
pub struct Piece<'a> {
    pub pcm: &'a Pcm,
    pub from: f64,
}

/// When the song gets to `at` it goes on from `from`: something left out, or
/// something heard again. Both are seconds of the song.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Cut {
    pub at: f64,
    pub from: f64,
}

/// A song with its cuts.
pub(crate) struct Song<'a> {
    pub pcm: &'a Pcm,
    from: i64,
    /// In frames, in order.
    cuts: Vec<(i64, i64)>,
}

impl<'a> Song<'a> {
    pub fn new(piece: Piece<'a>, cuts: &[Cut]) -> Self {
        let rate = f64::from(piece.pcm.rate);
        let count = |seconds: f64| (seconds * rate).round() as i64;
        Self {
            pcm: piece.pcm,
            from: count(piece.from),
            cuts: cuts
                .iter()
                .map(|cut| (count(cut.at), count(cut.from)))
                .collect(),
        }
    }

    pub fn sample(&self, frame: i64, channel: usize) -> f32 {
        let passed = self.cuts.partition_point(|cut| cut.0 <= frame);
        let place = match passed.checked_sub(1).map(|last| self.cuts[last]) {
            Some((at, from)) => from + frame - at,
            None => frame,
        };
        let sound = self.pcm.sample(place - self.from, channel);
        // What is left melts into what comes before the place it goes to, so
        // that the place itself is heard whole.
        let join = i64::from(self.pcm.rate) / 125;
        match self.cuts.get(passed) {
            Some((at, from)) if at - frame <= join => {
                let left = at - frame;
                let before = self.pcm.sample(from - left - self.from, channel);
                let part = 1.0 - left as f32 / join as f32;
                sound + (before - sound) * part
            }
            _ => sound,
        }
    }

    /// The sound between two frames, along a curve that passes by both.
    pub fn between(&self, place: f64, channel: usize) -> f32 {
        let frame = place.floor();
        let part = (place - frame) as f32;
        let at = |by: i64| self.sample(frame as i64 + by, channel);
        if part == 0.0 {
            return at(0);
        }
        let (a, b, c, d) = (at(-1), at(0), at(1), at(2));
        let slope = 0.5 * (c - a);
        let square = a - 2.5 * b + 2.0 * c - 0.5 * d;
        let cube = 0.5 * (d - a) + 1.5 * (b - c);
        ((cube * part + square) * part + slope) * part + b
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_loop_goes_back_to_the_same_sound() {
        let mut state = 7u32;
        let samples: Vec<f32> = (0..44_100 * 2)
            .map(|_| {
                state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                state as f32 / u32::MAX as f32 - 0.5
            })
            .collect();
        let pcm = Pcm::new(44_100, 1, samples);
        // Half a second heard three times, in a song decoded from its tenth
        // second on.
        let cuts = [11.0, 11.5].map(|at| Cut { at, from: 10.5 });
        let piece = Piece {
            pcm: &pcm,
            from: 10.0,
        };
        let song = Song::new(piece, &cuts);
        let frame = |time: f64| (time * 44_100.0) as i64;
        for index in 0..500 {
            let first = song.sample(frame(10.5) + index, 0);
            assert_eq!(first, pcm.samples[22_050 + index as usize]);
            assert_eq!(song.sample(frame(11.0) + index, 0), first);
            assert_eq!(song.sample(frame(11.5) + index, 0), first);
        }
        // Just before the seam it is what comes before the piece.
        let seam = song.sample(frame(11.0) - 1, 0);
        assert!((seam - pcm.samples[22_049]).abs() < 0.01);
        assert_eq!(song.sample(frame(9.0), 0), 0.0);
    }
}
