//! Which passage suits two songs, and where in them. Times are in seconds from
//! the beginning of each song.

use std::rc::Rc;

use am_analysis::shape::TRUST;
use am_analysis::{Bar, Grid, Pulse, Shape};

use crate::moves::{self, Moment};
use crate::render::Score;
use crate::stretch::Path;

/// Up to this the next song can wait for its moment at the tempo of the
/// current one.
const NEAR: f64 = 0.12;
/// A voice that is this much faster or slower than its own begins to sound
/// strange.
const STRANGE: f64 = 0.12;
/// How much the tempo changes in a second, when it is not to be noticed.
const SLOWLY: f64 = 0.008;
/// More times than this, the same piece of music gets tiring.
const TIMES: i64 = 8;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Style {
    /// The next song grows without its bass until it takes that of the current
    /// one, which stays on top of it for a while.
    Swap,
    /// The current song is cut, comes back without bass, and both grow until
    /// the next one drops.
    Build,
    /// The current song is held on a few beats, thinner and thinner, while the
    /// next one arrives.
    Loop,
    /// One goes away while the other comes in.
    Fade,
    /// One after the other without the silence between them.
    Joined,
}

/// How long a passage on the beat should be.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Length {
    Short,
    #[default]
    Medium,
    Long,
}

impl Length {
    /// Seconds: less than the first is not a mix, from the second it is a
    /// good one, after the third it drags on, and it never gets to the last.
    fn seconds(self) -> [f64; 4] {
        match self {
            Length::Short => [6.0, 8.0, 12.0, 16.0],
            Length::Medium => [13.0, 17.0, 23.0, 29.0],
            Length::Long => [18.0, 26.0, 42.0, 56.0],
        }
    }

    /// The shortest fade and the longest one, for songs without a beat.
    fn fade(self) -> (f64, f64) {
        match self {
            Length::Short => (5.0, 10.0),
            Length::Medium => (8.0, 18.0),
            Length::Long => (10.0, 25.0),
        }
    }

    /// How good a mix is for how long it is, in points. `heard` is for how
    /// long there is something of both songs.
    fn worth(self, length: f64, heard: f64) -> Option<f64> {
        let [least, enough, much, most] = self.seconds();
        if length < least || length > most {
            return None;
        }
        let short = ((enough - heard) / (enough - least)).clamp(0.0, 1.5);
        let long = ((length - much) / (most - much)).max(0.0);
        Some(1.2 - 1.4 * short - 1.6 * long)
    }
}

/// When a mix happens, and where its two songs are during it.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Mix {
    pub style: Style,
    /// Bars it lasts, when it follows a beat.
    pub bars: u32,
    /// Where the current song begins to give way.
    pub leaves: f64,
    /// How long both are heard.
    pub length: f64,
    /// Seconds from the beginning of the mix after which the next song is the
    /// one people are listening to.
    pub swap: f64,
    /// Where each song is at each moment of the mix.
    pub leaving: Path,
    pub path: Path,
    /// Beats per minute of the current song and of the next one.
    pub tempo: Option<(f64, f64)>,
}

impl Mix {
    /// A passage without any change of tempo.
    pub fn simple(style: Style, leaves: f64, length: f64, enters: f64) -> Self {
        Self {
            style,
            bars: 0,
            leaves,
            length,
            swap: length * 0.5,
            leaving: Path::plain(leaves),
            path: Path::plain(enters),
            tempo: None,
        }
    }

    /// Where the current song goes on when the mix is given up `time` seconds
    /// after its beginning. While it is held on a few beats, it does not move.
    pub fn goes_on(&self, time: f64) -> f64 {
        let place = self.leaving.at(time);
        match (self.style, self.tempo) {
            (Style::Loop, Some((tempo, _))) => place.min(self.leaves + 240.0 / tempo),
            _ => place,
        }
    }

    /// Beats per minute `time` seconds after the beginning.
    pub fn bpm(&self, time: f64) -> Option<f64> {
        let (from, _) = self.tempo?;
        Some(from * self.leaving.pace(time))
    }

    /// The same mix of two copies of the songs that begin so many seconds
    /// later.
    pub fn moved(&mut self, score: &mut Score, current: f64, next: f64) {
        self.leaves += current;
        self.leaving.enters += current;
        self.path.enters += next;
        for (cuts, by) in score.cuts.iter_mut().zip([current, next]) {
            for cut in cuts {
                cut.at += by;
                cut.from += by;
            }
        }
    }
}

/// When words are sung in a song: the beginning and the end of each line.
pub type Words = [(f64, f64)];

pub struct Request<'a> {
    pub current: &'a Shape,
    pub next: &'a Shape,
    /// The words of the two songs, when they are known.
    pub current_words: Option<&'a Words>,
    pub next_words: Option<&'a Words>,
    /// The mix cannot begin before this moment of the current song.
    pub earliest: f64,
    /// Music that is not to be mixed: only the silence goes.
    pub untouched: bool,
    pub length: Length,
    /// How the last mix was made, not to make them all alike.
    pub last: Option<Style>,
}

/// `None` when there is no time left for any passage.
pub fn plan(request: &Request) -> Option<(Mix, Score)> {
    let made = if request.untouched {
        joined(request)
    } else {
        on_the_beat(request).unwrap_or_else(|| fade(request))
    };
    (made.0.leaves >= request.earliest).then_some(made)
}

fn joined(request: &Request) -> (Mix, Score) {
    let length = 0.03;
    let leaves = request.current.end - length;
    let mix = Mix::simple(Style::Joined, leaves, length, request.next.start);
    (mix, moves::joined(length))
}

/// A song as the plan sees it: its bars, with what is sung in each.
pub(crate) struct View {
    pub grid: Rc<Grid>,
    /// How much of each bar is sung.
    voice: Rc<[f32]>,
    /// Music from near its beginning, that can be heard again and again
    /// before the song itself: its first bar and how many bars.
    pub piece: Option<(i64, i64)>,
    /// The bar from which the song is heard as it is.
    pub begins: i64,
    /// Where the music begins, where it is last at its usual level and where
    /// it ends.
    pub start: f64,
    full_until: f64,
    end: f64,
}

const SILENT: Bar = Bar {
    bass: -40.0,
    middle: -40.0,
    high: -40.0,
    beat: 0.0,
    turn: 0.0,
    seam: 0.0,
    drop: 0.0,
    notes: [0.0; 12],
};

impl View {
    fn new(grid: &Grid, shape: &Shape, words: Option<&Words>) -> Self {
        let voice = |index: usize| {
            let (from, to) = (grid.at(index as f64), grid.at(index as f64 + 1.0));
            match words {
                Some(words) => {
                    let lines = words.iter();
                    let sung = lines.map(|line| (line.1.min(to) - line.0.max(from)).max(0.0));
                    (sung.sum::<f64>() / (to - from) * 1.2).min(1.0) as f32
                }
                // Nobody knows: maybe.
                None if grid.bars[index].middle > -6.0 => 0.4,
                None => 0.1,
            }
        };
        let view = Self {
            voice: (0..grid.bars.len()).map(voice).collect(),
            grid: Rc::new(grid.clone()),
            piece: None,
            begins: 0,
            start: shape.start,
            full_until: shape.full_until,
            end: shape.end,
        };
        view.with_piece()
    }

    /// The same song that begins with one of its bars.
    fn from(&self, begins: i64) -> Self {
        Self {
            grid: self.grid.clone(),
            voice: self.voice.clone(),
            begins,
            ..*self
        }
    }

    fn with_piece(mut self) -> Self {
        // Its very first bars, or some within its first minute: with words in
        // them only if there is nothing else.
        let last = self.grid.when(self.start + 60.0) as i64;
        let any = || self.piece_of(0, 0, last, 1.0);
        self.piece = self.alone(0, 0, last).or_else(any);
        self
    }

    /// The bars without words nearest to `near`, between two others, that go
    /// on well from themselves.
    fn alone(&self, near: i64, from: i64, to: i64) -> Option<(i64, i64)> {
        self.piece_of(near, from, to, 0.2)
    }

    fn piece_of(&self, near: i64, from: i64, to: i64, sung: f32) -> Option<(i64, i64)> {
        let plays = |bar: i64| {
            let own = self.bar(bar);
            self.voice(bar) <= sung && own.middle.max(own.high) > -9.0 && own.beat > 0.35
        };
        [4, 2, 1].into_iter().find_map(|long| {
            // At the same point of a phrase as `near`.
            let first = near - (near - from) / long * long;
            let places = (first.max(from)..=to - long).step_by(long as usize);
            places
                .filter(|start| (*start..*start + long).all(plays))
                .min_by_key(|start| (start - near).abs())
                .map(|start| (start, long))
        })
    }

    /// The same song counted at half its tempo.
    fn halved(&self) -> Self {
        let seams = |from: usize| {
            let bars = self.grid.bars.iter().skip(from).step_by(2);
            bars.map(|bar| bar.turn).sum::<f32>()
        };
        let first = usize::from(seams(1) > seams(0));
        let pairs = self.grid.bars[first.min(self.grid.bars.len())..].chunks_exact(2);
        let bars = pairs.map(|pair| {
            let mean = |get: fn(&Bar) -> f32| (get(&pair[0]) + get(&pair[1])) * 0.5;
            let mut notes = pair[0].notes;
            for (note, other) in notes.iter_mut().zip(pair[1].notes) {
                *note = (*note + other) * 0.5;
            }
            Bar {
                bass: mean(|bar| bar.bass),
                middle: mean(|bar| bar.middle),
                high: mean(|bar| bar.high),
                beat: mean(|bar| bar.beat),
                turn: pair[0].turn,
                seam: pair[0].seam,
                drop: pair[0].drop,
                notes,
            }
        });
        let pulse = Pulse {
            beat: self.grid.pulse.beat * 2.0,
            bar: self.grid.at(first as f64),
            trust: self.grid.pulse.trust,
        };
        let view = Self {
            grid: Rc::new(Grid {
                pulse,
                bars: bars.collect(),
            }),
            voice: self.voice[first.min(self.voice.len())..]
                .chunks_exact(2)
                .map(|pair| (pair[0] + pair[1]) * 0.5)
                .collect(),
            ..*self
        };
        view.with_piece()
    }

    /// The bar of the song that is heard at `index`: before it begins, one of
    /// its piece.
    pub fn heard(&self, index: i64) -> Option<i64> {
        let into = index - self.begins;
        match self.piece {
            _ if into >= 0 => Some(index),
            Some((start, long)) if self.waits(index) == 0 => Some(start + into.rem_euclid(long)),
            _ => None,
        }
    }

    pub fn bar(&self, index: i64) -> &Bar {
        let bar = self
            .heard(index)
            .and_then(|bar| self.grid.bars.get(bar as usize));
        bar.unwrap_or(&SILENT)
    }

    pub fn voice(&self, index: i64) -> f32 {
        let voice = self
            .heard(index)
            .and_then(|bar| self.voice.get(bar as usize));
        voice.copied().unwrap_or(0.0)
    }

    /// The bars of silence before something of it is heard, when it is entered
    /// at `bar`.
    pub fn waits(&self, bar: i64) -> i64 {
        let pieces = self.piece.map_or(0, |(_, long)| long * TIMES);
        (self.begins - bar - pieces).max(0)
    }

    pub fn mean(&self, from: i64, to: i64, get: impl Fn(&Self, i64) -> f32) -> f32 {
        (from..to).map(|index| get(self, index)).sum::<f32>() / (to - from).max(1) as f32
    }

    /// Seconds sung before a moment.
    fn sung_before(&self, bar: i64) -> f64 {
        let sung = (0..bar).map(|index| f64::from(self.voice(index)));
        sung.sum::<f64>() * self.grid.bar()
    }
}

/// Speed the next song needs to follow the current one, and which of the two
/// is to be counted at half its tempo.
fn speeds(current: &Pulse, next: &Pulse) -> (f64, Option<bool>) {
    let ratio = next.beat / current.beat;
    [
        (ratio, None),
        (ratio * 2.0, Some(false)),
        (ratio * 0.5, Some(true)),
    ]
    .into_iter()
    .min_by(|a, b| a.0.ln().abs().total_cmp(&b.0.ln().abs()))
    .expect("three of them")
}

/// How well the notes of two bars go together, the first one moved by some
/// half tones: 1 when they are the same, below 0 when they fight.
fn alike(a: &[f32; 12], by: i64, b: &[f32; 12]) -> f32 {
    let mean = |notes: &[f32; 12]| notes.iter().sum::<f32>() / 12.0;
    let (first, second) = (mean(a), mean(b));
    let (mut both, mut one, mut other) = (0.0, 1e-9, 1e-9);
    for note in 0..12 {
        let x = a[(note - by).rem_euclid(12) as usize] - first;
        let y = b[note as usize] - second;
        both += x * y;
        one += x * x;
        other += y * y;
    }
    both / (one * other).sqrt()
}

/// How well the two songs sound together during a mix, and the half tones
/// that bring the current one to the key of the next.
fn harmony(old: &View, new: &View, idea: &Idea) -> (f32, i64) {
    // A voice moved far from its own key is not that voice any more.
    let sings = old.mean(
        idea.current + idea.swap,
        idea.current + idea.bars,
        View::voice,
    );
    let farthest = if sings > 0.3 && idea.held.is_none() {
        1
    } else {
        2
    };
    let together = |by: i64| {
        let (mut sum, mut weight) = (0.0, 1e-6);
        for bar in 0..idea.bars {
            let (a, b) = (old.bar(idea.current + bar), new.bar(idea.next + bar));
            let heard = ((a.middle.min(b.middle) + 14.0) / 10.0).clamp(0.0, 1.0);
            sum += heard * alike(&a.notes, by, &b.notes);
            weight += heard;
        }
        sum / weight * (weight / 4.0).min(1.0)
    };
    let mut best = (together(0), 0);
    for by in [1i64, -1, 2, -2] {
        if by.abs() > farthest {
            continue;
        }
        let found = together(by) - 0.12 * by.abs() as f32;
        if found > best.0 {
            best = (found, by);
        }
    }
    best
}

/// A mix that could be made: what is done, and the bar of each song with
/// which it begins.
#[derive(Debug, Clone, Copy)]
struct Idea {
    style: Style,
    /// Bars until the next song has the bass, and bars of it all.
    swap: i64,
    bars: i64,
    current: i64,
    next: i64,
    /// The bar of the next song from which it is heard as it is: before that,
    /// there is a piece of it.
    begins: i64,
    /// Bars of the current song, and how many, that are heard again and again
    /// in its place: once the next one has the bass, or for the whole loop.
    held: Option<(i64, i64)>,
    worth: f64,
}

fn on_the_beat(request: &Request) -> Option<(Mix, Score)> {
    let trusted = |grid: &'_ Option<Grid>| {
        let grid = grid.as_ref().filter(|grid| grid.pulse.trust >= TRUST);
        grid.filter(|grid| grid.bars.len() > 8).cloned()
    };
    let (old, new) = (
        trusted(&request.current.tail)?,
        trusted(&request.next.head)?,
    );
    let mut old = View::new(&old, request.current, request.current_words);
    let mut new = View::new(&new, request.next, request.next_words);
    let (speed, half) = speeds(&old.grid.pulse, &new.grid.pulse);
    match half {
        // A bar of the one is then as long as a bar of the other.
        Some(true) => old = old.halved(),
        Some(false) => new = new.halved(),
        None => {}
    }
    // Which one is halved is the one that beats faster.
    debug_assert!((new.grid.bar() / old.grid.bar() / speed - 1.0).abs() < 1e-6);

    let best = ideas(request, &old, &new, speed)?;
    let new = new.from(best.begins);
    Some(made(&best, request, &old, &new, speed))
}

/// Where the current song is during a mix with these bars, from its first one.
fn leading(swap: i64, bars: i64, bar: f64, speed: f64) -> Path {
    // The tempo waits for the moment in which the next song takes the lead,
    // unless there is much to change.
    let much = (speed - 1.0).abs();
    let (holds, settles) = if much <= NEAR {
        (swap as f64 * bar, (much / SLOWLY).max(4.0 * bar))
    } else {
        (0.0, bars as f64 * bar)
    };
    Path {
        enters: 0.0,
        speed: 1.0,
        holds,
        settles,
        ends: 1.0 / speed,
    }
}

/// The best place for the best of the ideas.
fn ideas(request: &Request, old: &View, new: &View, speed: f64) -> Option<Idea> {
    let bar = old.grid.bar();
    let swaps = [
        (2, 4),
        (4, 6),
        (4, 8),
        (4, 12),
        (8, 10),
        (8, 12),
        (8, 16),
        (8, 24),
        (12, 16),
        (12, 20),
        (16, 20),
        (16, 24),
        (16, 32),
    ];
    let mut recipes: Vec<_> = swaps.map(|(swap, bars)| (Style::Swap, swap, bars)).into();
    recipes.extend([(Style::Build, 4, 16), (Style::Build, 2, 8)]);
    recipes.extend([4, 8, 12, 16].map(|bars| (Style::Loop, bars, bars)));

    let first = old.grid.when(request.earliest).ceil() as i64;
    // Most of a song is to be heard.
    let most = old.start + (old.end - old.start) * 0.55;
    let first = first.max(old.grid.when(most).ceil() as i64);
    let last = old.grid.when(old.end).floor() as i64;
    let farthest = new
        .grid
        .when(new.start + ((new.end - new.start) * 0.35).min(80.0)) as i64;

    let mut best: Option<Idea> = None;
    for (style, swap, bars) in recipes {
        let length = leading(swap, bars, bar, speed).when(bars as f64 * bar);
        let points = |heard: f32| {
            let heard = f64::from(heard) / bars as f64 * length;
            // The same few beats get tiring sooner.
            let tires = if style == Style::Loop { 1.3 } else { 1.0 };
            request.length.worth(length * tires, heard)
        };
        if points(0.0).is_none() || style == Style::Loop && length > 26.0 {
            continue;
        }
        let again = if request.last == Some(style) {
            0.4
        } else {
            0.0
        };
        for current in first..=last {
            for next in -swap..=farthest {
                let mut idea = Idea {
                    style,
                    swap,
                    bars,
                    current,
                    next,
                    begins: 0,
                    held: None,
                    worth: 0.0,
                };
                // Its bars before the swap, or a piece of it in their place.
                let takes = next + swap;
                let entered = (style == Style::Swap && takes > 0).then(|| new.from(takes));
                let mut consider = |mut idea: Idea| {
                    let new = match &entered {
                        Some(entered) if idea.begins > 0 => entered,
                        _ => new,
                    };
                    let Some(worth) = worth(&idea, old, new, speed) else {
                        return;
                    };
                    let points = points(heard(&idea, old, new)).unwrap_or_default();
                    idea.worth = worth + points - again;
                    if best.is_none_or(|best| idea.worth > best.worth) {
                        best = Some(idea);
                    }
                };
                if style == Style::Loop {
                    let piece = old.alone(current, (current - 16).max(0), current + 8);
                    idea.held = piece.or(Some((current, 1)));
                }
                consider(idea);
                if style != Style::Swap {
                    continue;
                }
                let later = Idea {
                    begins: takes.max(0),
                    ..idea
                };
                if later.begins > 0 {
                    consider(later);
                }
                // Music of the last minute, if there is some without words.
                let swaps = current + swap;
                let held = old.alone(swaps, (current - 24).max(0), swaps + 8);
                if held.is_some() {
                    consider(Idea { held, ..idea });
                    if later.begins > 0 {
                        consider(Idea { held, ..later });
                    }
                }
            }
        }
    }
    // Worse than this, a fade is better.
    best.filter(|idea| idea.worth > -1.5)
}

/// The bars in which both songs are heard.
fn heard(idea: &Idea, old: &View, new: &View) -> f32 {
    let both = (0..idea.bars).map(|bar| {
        let stays = match idea.held {
            Some(_) if idea.style == Style::Loop || bar >= idea.swap => 1.0,
            _ => 1.0 - gone(old, idea.current + bar),
        };
        // Before it has the bass, only the rest of the next one is there.
        let own = new.bar(idea.next + bar);
        let shown = if bar < idea.swap {
            ((own.middle.max(own.high) + 14.0) / 7.0).clamp(0.0, 1.0)
        } else {
            1.0
        };
        stays * shown
    });
    both.sum()
}

/// How much a bar is missing, from 0 to 1: silence, or an end that fades away.
fn gone(view: &View, at: i64) -> f32 {
    let bar = view.bar(at);
    ((-7.0 - bar.middle.max(bar.bass)) / 6.0).clamp(0.0, 1.0)
}

/// How much the bass is missing around a bar, from 0 to 1.
fn empty(view: &View, at: i64) -> f32 {
    let bass = view.bar(at).bass.max(view.bar(at + 1).bass - 3.0);
    ((-4.0 - bass) / 10.0).clamp(0.0, 1.0)
}

/// Whether the current song has to go right after the swap, because there are
/// words in both.
pub(crate) fn crowded(old: (&View, i64), new: (&View, i64), swap: i64, bars: i64) -> bool {
    let sings = |(view, from): (&View, i64)| view.mean(from + swap, from + bars, View::voice);
    sings(old) > 0.3 && sings(new) > 0.45
}

/// Whether both songs sing before the swap: the next one is then kept behind
/// its wall for longer.
pub(crate) fn hidden(old: (&View, i64), new: (&View, i64), swap: i64) -> bool {
    let sings = |(view, from): (&View, i64)| view.mean(from, from + swap, View::voice);
    sings(old) > 0.3 && sings(new) > 0.3
}

/// How much of a voice is heard in a bar of the mix.
fn exposed(idea: &Idea, bar: i64, hidden: bool) -> (f32, f32) {
    let left = (idea.bars - bar) as f32 / (idea.bars - idea.swap).max(1) as f32;
    let done = bar as f32 / idea.swap as f32;
    match idea.style {
        // From behind the wall little by little.
        Style::Swap if bar < idea.swap && hidden => (1.0, 0.1 + 0.5 * done.powi(3)),
        Style::Swap if bar < idea.swap => (1.0, 0.2 + 0.7 * done),
        Style::Swap if idea.held.is_some() => (0.0, 1.0),
        Style::Swap => ((0.35 + left).min(1.0), 1.0),
        Style::Build if bar * 4 < idea.bars => (if bar < 2 { 1.0 } else { 0.2 }, 0.6),
        Style::Build => (0.9, 1.0),
        _ => (0.25, 1.0),
    }
}

/// How good an idea is, in points. `None` when it cannot be done.
fn worth(idea: &Idea, old: &View, new: &View, speed: f64) -> Option<f64> {
    let Idea {
        style,
        swap,
        bars,
        current,
        next,
        ..
    } = *idea;
    let (swaps, takes) = (current + swap, next + swap);
    // The moment everything leads to: the next song in full.
    let arrives = if style == Style::Build {
        next + bars
    } else {
        takes
    };
    let (ends, drops) = (current + bars, new.bar(arrives));
    if arrives < 0 {
        return None;
    }
    let mut worth = 1.8 * f64::from(drops.drop) + 0.7 * f64::from(drops.seam);

    // From there on it has to hold the music alone.
    worth -= 2.2 * f64::from(new.mean(arrives, arrives + 8, empty));
    let quiet = |view: &View, at: i64| ((-5.0 - view.bar(at).middle) / 8.0).clamp(0.0, 1.0);
    worth -= 0.8 * f64::from(new.mean(arrives, arrives + 4, quiet));
    worth -= 0.8 * f64::from(new.mean(arrives, arrives + 8, gone));

    // What the current song has to play in the meantime.
    let held = match style {
        Style::Loop => current,
        _ if idea.held.is_some() => swaps,
        _ => ends,
    };
    let missing = old.mean(current, held.min(swaps).max(current + 1), gone);
    if missing > 0.6 {
        return None;
    }
    worth -= 3.0 * f64::from(missing);
    match style {
        Style::Swap => {
            // Without its bass there is little of it.
            worth -= 1.6 * f64::from(old.mean(current, swaps, empty));
            worth += 0.7 * f64::from(old.bar(swaps).seam) + 0.3 * f64::from(old.bar(swaps).turn);
            worth += 0.3 * f64::from(old.bar(current).seam);
            // Better its own beginning than a piece of it.
            worth -= if new.begins > 0 { 0.4 } else { 0.0 };
            // A voice over the music of the other: what a mix is made for.
            let alone = |at: i64| f64::from(old.voice(swaps + at) * (1.0 - new.voice(takes + at)));
            let over = (0..bars - swap).map(alone).sum::<f64>();
            let over = over / (bars - swap).clamp(4, 8) as f64;
            if idea.held.is_some() {
                worth -= 0.4;
            } else if crowded((old, current), (new, next), swap, bars) {
                // It leaves in a few bars.
                if bars - swap > 4 {
                    return None;
                }
            } else {
                worth -= 1.2 * f64::from(old.mean(swaps, ends, gone));
                if old.voice.iter().any(|voice| *voice > 0.5) {
                    worth += 1.8 * over.min(1.0);
                }
            }
        }
        Style::Build => {
            // Worth it only when the next song itself grows up to its drop.
            let before = new.mean(arrives - bars * 3 / 4, arrives, empty);
            if drops.drop < 0.6 || before < 0.6 {
                return None;
            }
            // For some bars there is almost nothing else.
            worth -= 1.2 * f64::from(new.mean(next + 1, next + swap, quiet));
            worth -= 1.2 * f64::from(new.mean(next + swap, arrives, quiet));
            // Best of all when the current one was about to drop as well.
            let own = old.mean(current + swap, ends, empty) * old.bar(ends).drop;
            worth += 0.7 + 1.2 * f64::from(own);
            worth += 0.4 * f64::from(old.bar(current + swap).seam + old.bar(current).seam);
            worth -= 4.0 * f64::from(old.mean(current + swap, ends, gone));
        }
        Style::Loop => {
            // A few beats again and again get tiring.
            let (start, long) = idea.held?;
            worth -= 0.5 + 0.05 * bars as f64 + if long < 4 { 0.4 } else { 0.0 };
            worth += 0.8 * f64::from(old.bar(current).seam);
            worth -= 0.5 * f64::from(old.voice(start));
            worth -= 1.0 * f64::from(old.mean(start, start + long, empty));
            // Something of the next one is heard over them.
            if new.waits(next) * 4 > bars {
                return None;
            }
            let shown = new.mean(next + bars / 4, next + bars, |view, at| {
                1.0 - gone(view, at)
            });
            worth += 1.6 * f64::from(shown) - 1.2;
        }
        _ => {}
    }

    worth += 1.1 * f64::from(harmony(old, new, idea).0);

    // Two people singing at once, and words that cannot be made out.
    let bar_long = old.grid.bar();
    let (mut both, mut covered, mut strange) = (0.0, 0.0, 0.0);
    // How far each song is from its own tempo, when it changes for all the mix.
    let far = |speed: f64| ((speed - 1.0).abs() - STRANGE).max(0.0);
    let hidden = hidden((old, current), (new, next), swap);
    for bar in 0..bars {
        let (a, b) = exposed(idea, bar, hidden);
        let (sings, other) = (old.voice(current + bar), new.voice(next + bar));
        both += f64::from(a * sings * b * other);
        if bar < swap && next + bar >= new.begins {
            covered += f64::from(other * (1.0 - b));
        }
        let gone = bar as f64 / bars as f64;
        strange += f64::from(a * sings) * far(1.0 + (1.0 / speed - 1.0) * gone);
        strange += f64::from(b * other) * far(speed + (1.0 - speed) * gone);
    }
    worth -= 0.24 * both * bar_long;
    worth -= 0.05 * covered * bar_long;
    worth -= 0.6 * strange * bar_long;
    // The last words are not to be cut in the middle.
    let ending = old.voice(ends - 1).min(old.voice(ends));
    if held == ends && ends < old.voice.len() as i64 {
        worth -= 0.5 * f64::from(ending);
    }

    // What nobody will hear: the end of the one, the beginning of the other.
    let left = (old.full_until - old.grid.at(held as f64)).max(0.0);
    let unheard = |seconds: f64, free: f64, much: f64| {
        0.025 * (seconds - free).max(0.0) + 0.08 * (seconds - much).max(0.0)
    };
    worth -= unheard(left, 12.0, 55.0);
    let enters = next.max(new.begins);
    let skipped = (new.grid.at(enters as f64) - new.start).max(0.0);
    worth -= unheard(skipped, 4.0, 45.0) + 0.05 * new.sung_before(enters);
    if left > 95.0 {
        return None;
    }
    Some(worth)
}

/// The mix an idea becomes.
fn made(idea: &Idea, request: &Request, old: &View, new: &View, speed: f64) -> (Mix, Score) {
    let bar = old.grid.bar();
    let leaves = old.grid.at(idea.current as f64);
    let enters = new.grid.at(idea.next as f64);
    let leaving = Path {
        enters: leaves,
        ..leading(idea.swap, idea.bars, bar, speed)
    };
    let path = Path {
        enters,
        speed,
        ends: 1.0,
        ..leaving
    };
    let time = |bars: f64| leaving.when(leaves + bars * bar);
    let (from, to) = (60.0 / old.grid.pulse.beat, 60.0 / new.grid.pulse.beat);
    let mix = Mix {
        style: idea.style,
        bars: idea.bars as u32,
        leaves,
        length: time(idea.bars as f64),
        swap: time(match idea.style {
            Style::Build => idea.bars as f64,
            _ => idea.swap as f64,
        }),
        leaving,
        path,
        tempo: Some((from, to)),
    };
    let (alike, shift) = harmony(old, new, idea);
    let moment = Moment {
        old,
        new,
        current: idea.current,
        next: idea.next,
        swap: idea.swap,
        bars: idea.bars,
        held: idea.held,
        time: &time,
    };
    let score = Score {
        shift: shift as f64,
        echo: time(0.75 / 4.0),
        louder: request.next.usual() - request.current.usual(),
        ..moves::score(idea.style, &moment)
    };
    tracing::debug!(?idea, speed, shift, alike, "mix on the beat");
    (mix, score)
}

fn fade(request: &Request) -> (Mix, Score) {
    let (old, new) = (request.current, request.next);
    let (end, full) = (old.end, old.full_until);
    // The music without words at the end of the one and at the beginning of
    // the other is all for the passage.
    let last = request.current_words.and_then(|words| words.last());
    let first = request.next_words.and_then(|words| words.first());
    let after = last.map_or(5.0, |words| end - words.1);
    let before = first.map_or(4.0, |words| words.0 - new.start);
    let length = (after.max(0.0) + before.max(0.0)).max(end - full + 1.0);
    let (least, most) = request.length.fade();
    let length = length.clamp(least, most);
    let mut leaves = (end - length).max(request.earliest.min(end - 1.0));
    let mut echo = 0.0;
    // The next one still begins on a beat of the current one.
    if let Some(grid) = old.tail.as_ref().filter(|grid| grid.pulse.trust >= TRUST) {
        let pulse = grid.pulse;
        let near = pulse.bar + ((leaves - pulse.bar) / pulse.beat).round() * pulse.beat;
        if near >= request.earliest && end - near > 0.8 {
            leaves = near;
        }
        echo = pulse.beat * 0.75;
    }
    let length = end - leaves;
    let mix = Mix::simple(Style::Fade, leaves, length, new.start);
    let rings = after < 3.0 && end - full < 2.0;
    let score = Score {
        echo,
        louder: new.usual() - old.usual(),
        ..moves::fade(length, rings, echo > 0.0)
    };
    (mix, score)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A bar in which everybody plays, over the notes of A minor.
    const FULL: Bar = Bar {
        bass: 0.0,
        middle: 0.0,
        high: 0.0,
        beat: 1.0,
        turn: 0.0,
        seam: 0.0,
        drop: 0.0,
        notes: [0.7, 0.0, 0.0, 0.0, 0.7, 0.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0],
    };

    /// A song in parts of eight bars, each made as `part` tells.
    fn song(bpm: f64, parts: usize, part: impl Fn(usize) -> Bar) -> Shape {
        let pulse = Pulse {
            beat: 60.0 / bpm,
            bar: 0.3,
            trust: 0.9,
        };
        let bars = (0..parts * 8).map(|index| {
            let seam = if index % 8 == 0 { 1.0 } else { 0.1 };
            let own = part(index / 8);
            Bar {
                seam,
                turn: seam,
                drop: if index % 8 == 0 { own.drop } else { 0.0 },
                ..own
            }
        });
        let grid = Grid {
            pulse,
            bars: bars.collect(),
        };
        let end = grid.at(grid.bars.len() as f64);
        Shape {
            length: end + 0.5,
            start: 0.3,
            end,
            full_until: end,
            head: Some(grid.clone()),
            tail: Some(grid),
            levels: vec![-10.0; (end * 10.0) as usize],
            onsets: Vec::new(),
            every: 170.0,
        }
    }

    /// Two parts without bass, then the drop.
    fn grows(bpm: f64) -> Shape {
        song(bpm, 14, |part| match part {
            0 | 1 => Bar {
                bass: -25.0,
                ..FULL
            },
            2 => Bar { drop: 1.0, ..FULL },
            _ => FULL,
        })
    }

    fn request<'a>(current: &'a Shape, next: &'a Shape) -> Request<'a> {
        Request {
            current,
            next,
            current_words: Some(&[]),
            next_words: Some(&[]),
            earliest: 10.0,
            untouched: false,
            length: Length::default(),
            last: None,
        }
    }

    /// Both songs begin a bar together at the beginning of the mix and when
    /// they change hands.
    fn together(mix: &Mix, current: &Shape, next: &Shape) {
        let off = |time: f64, shape: &Shape| {
            let bars = shape.head.as_ref().expect("a beat").when(time);
            (bars - bars.round()).abs()
        };
        for time in [0.0, mix.swap] {
            assert!(off(mix.leaving.at(time), current) < 1e-6, "{mix:?}");
            assert!(off(mix.path.at(time), next) < 1e-6, "{mix:?}");
        }
    }

    #[test]
    fn the_next_song_drops_when_it_takes_over() {
        let (current, next) = (song(124.0, 14, |_| FULL), grows(120.0));
        let (mix, score) = plan(&request(&current, &next)).expect("a mix");
        together(&mix, &current, &next);
        let drop = next.head.as_ref().expect("a beat").at(16.0);
        assert!((mix.path.at(mix.swap) - drop).abs() < 1e-6, "{mix:?}");
        // Each one is at its own tempo when it is alone.
        assert_eq!((mix.leaving.speed, mix.path.ends), (1.0, 1.0));
        assert!((mix.leaving.ends - 120.0 / 124.0).abs() < 1e-9);
        assert!((mix.path.speed - 124.0 / 120.0).abs() < 1e-9);
        assert_eq!(mix.bpm(0.0).map(f64::round), Some(124.0));
        assert_eq!(mix.bpm(99.0).map(f64::round), Some(120.0));
        // The bass is of one of them at a time.
        let bass = |song: usize, time: f64| score.knobs[song].bass.at(time);
        assert_eq!((bass(0, 0.1), bass(1, 0.1)), (0.0, -1.0));
        let after = mix.length - 0.1;
        assert!(bass(0, after) == -1.0 && bass(1, after) >= 0.0);
        assert!(mix.leaves + mix.length <= current.end + 1.0, "{mix:?}");
    }

    #[test]
    fn a_mix_lasts_as_long_as_wanted() {
        for bpm in [72.0, 90.0, 110.0, 128.0, 150.0, 174.0] {
            let (current, next) = (song(bpm, 16, |_| FULL), grows(bpm * 1.04));
            let mut request = request(&current, &next);
            let lengths = [Length::Short, Length::Medium, Length::Long].map(|length| {
                request.length = length;
                let (mix, _) = plan(&request).expect("a mix");
                let [least, _, _, most] = length.seconds();
                assert_ne!(mix.style, Style::Fade, "{bpm} {length:?}");
                assert!((least..=most).contains(&mix.length), "{bpm}: {mix:?}");
                mix.length
            });
            assert!(lengths.is_sorted(), "{bpm}: {lengths:?}");
            assert!((14.0..26.0).contains(&lengths[1]), "{bpm}: {lengths:?}");
        }
    }

    #[test]
    fn a_piece_of_the_next_song_takes_the_place_of_its_quiet_bars() {
        let current = song(120.0, 14, |_| FULL);
        // It plays for a while, almost stops, then drops.
        let quiet = Bar {
            bass: -30.0,
            middle: -25.0,
            high: -25.0,
            beat: 0.0,
            ..FULL
        };
        let next = song(120.0, 14, |part| match part {
            0 => FULL,
            1 => quiet,
            2 => Bar { drop: 1.0, ..FULL },
            _ => FULL,
        });
        let (mix, score) = plan(&request(&current, &next)).expect("a mix");
        let at = |bar: f64| next.head.as_ref().expect("a beat").at(bar);
        assert!((mix.path.at(mix.swap) - at(16.0)).abs() < 1e-6, "{mix:?}");
        // Bars of the first part up to the drop, which is heard as it is.
        let (last, pieces) = score.cuts[1].split_last().expect("some pieces");
        assert_eq!((last.at, last.from), (at(16.0), at(16.0)));
        assert!(!pieces.is_empty() && pieces.iter().all(|piece| piece.from < at(8.0)));
        assert!(pieces[0].at <= mix.path.enters + 1e-6, "{pieces:?}");
    }

    #[test]
    fn half_the_tempo_is_the_same_tempo() {
        let (current, next) = (song(140.0, 16, |_| FULL), song(71.0, 8, |_| FULL));
        let (mix, _) = plan(&request(&current, &next)).expect("a mix");
        assert!((mix.path.speed - 70.0 / 71.0).abs() < 1e-9);
        let (mix, _) = plan(&request(&next, &current)).expect("a mix");
        assert!((mix.path.speed - 71.0 / 70.0).abs() < 1e-9);
    }

    #[test]
    fn far_tempos_meet_during_the_mix() {
        let (current, next) = (song(120.0, 12, |_| FULL), song(88.0, 10, |_| FULL));
        let (mix, _) = plan(&request(&current, &next)).expect("a mix");
        assert_ne!(mix.style, Style::Fade);
        together(&mix, &current, &next);
        assert!((mix.path.pace(0.0) - 120.0 / 88.0).abs() < 1e-9, "{mix:?}");
        assert!((mix.path.pace(mix.length) - 1.0).abs() < 1e-9, "{mix:?}");
        assert!((mix.bpm(mix.length).expect("a tempo") - 88.0).abs() < 1e-6);
    }

    /// The current song held on four of its bars for eight.
    fn held(current: &Shape, next: &Shape) -> (Mix, Score) {
        let view = |shape: &Shape| {
            let grid = shape.head.as_ref().expect("a beat");
            View::new(grid, shape, Some(&[]))
        };
        let (old, new) = (view(current), view(next));
        let (speed, _) = speeds(&old.grid.pulse, &new.grid.pulse);
        let idea = Idea {
            style: Style::Loop,
            swap: 8,
            bars: 8,
            current: 64,
            next: -8,
            begins: 0,
            held: Some((60, 4)),
            worth: 0.0,
        };
        made(&idea, &request(current, next), &old, &new, speed)
    }

    #[test]
    fn a_song_held_on_some_bars_does_not_go_on() {
        let (current, next) = (song(120.0, 12, |_| FULL), song(88.0, 10, |_| FULL));
        let (mix, score) = held(&current, &next);
        assert!(score.cuts[0].len() > 8, "{:?}", score.cuts[0]);
        let from = current.head.as_ref().expect("a beat").at(60.0);
        assert!(score.cuts[0].iter().all(|cut| cut.from == from));
        // So that is where it can be taken back.
        assert!(mix.goes_on(15.0) <= mix.leaves + 2.0 + 1e-9);
        assert_eq!(mix.goes_on(0.5), mix.leaving.at(0.5));
        // Meanwhile the next one has a piece of itself before its beginning.
        assert_eq!(
            score.cuts[1].last().map(|cut| (cut.at, cut.from)),
            Some((0.3, 0.3))
        );
        assert!(score.cuts[1].len() > 1, "{:?}", score.cuts[1]);
    }

    #[test]
    fn some_music_comes_before_the_first_bar() {
        // Sung from the beginning to the end, but for two bars.
        let shape = song(120.0, 4, |_| FULL);
        let grid = shape.head.as_ref().expect("a beat");
        let words = [(0.0, grid.at(12.0)), (grid.at(14.0), 100.0)];
        let view = View::new(grid, &shape, Some(&words));
        assert_eq!(view.piece, Some((12, 2)));
        assert_eq!(view.heard(5), Some(5));
        assert_eq!(
            [-1, -2, -3].map(|bar| view.heard(bar)),
            [13, 12, 13].map(Some)
        );
        assert_eq!((view.waits(-16), view.waits(-20), view.waits(3)), (0, 4, 0));
        assert_eq!((view.heard(-17), view.voice(-2)), (None, 0.0));
        // Without any, its first bars are better than nothing.
        let view = View::new(grid, &shape, Some(&[(0.0, 100.0)]));
        assert_eq!(view.piece, Some((0, 4)));
        assert_eq!(view.voice(-1), 1.0);
    }

    #[test]
    fn songs_without_a_beat_are_faded() {
        let current = song(120.0, 10, |_| FULL);
        let mut loose = song(120.0, 10, |_| FULL);
        loose.head = None;
        let words = [(20.0, 23.0)];
        let mut request = request(&current, &loose);
        request.next_words = Some(&words);
        let (mix, _) = plan(&request).expect("a mix");
        assert_eq!((mix.style, mix.path.speed), (Style::Fade, 1.0));
        assert!((mix.leaves + mix.length - current.end).abs() < 1e-9);
        assert!((8.0..=18.5).contains(&mix.length), "{mix:?}");
        assert_eq!(mix.path.enters, loose.start);
        request.length = Length::Short;
        let (short, _) = plan(&request).expect("a mix");
        assert!(short.length < mix.length, "{short:?}");
    }

    #[test]
    fn nobody_sings_over_somebody_else() {
        let (current, next) = (song(120.0, 14, |_| FULL), song(120.0, 14, |_| FULL));
        // Words up to the last part of the one and from the third of the other.
        let lines = |from: f64, to: f64| -> Vec<(f64, f64)> {
            let count = ((to - from) / 4.0) as usize;
            let begin = move |line: usize| from + line as f64 * 4.0;
            (0..count)
                .map(|line| (begin(line), begin(line) + 3.5))
                .collect()
        };
        let (old, new) = (lines(16.3, 208.3), lines(32.3, 200.3));
        let mut request = request(&current, &next);
        request.current_words = Some(&old);
        request.next_words = Some(&new);
        let (mix, _) = plan(&request).expect("a mix");
        assert!(mix.length > 14.0, "{mix:?}");
        let sings =
            |words: &Words, time: f64| words.iter().any(|line| (line.0..line.1).contains(&time));
        let moments = (0..(mix.length * 10.0) as usize).map(|step| step as f64 / 10.0);
        let both = moments
            .filter(|time| sings(&old, mix.leaving.at(*time)) && sings(&new, mix.path.at(*time)));
        let both = both.count() as f64 / 10.0;
        assert!(both < 4.0, "{both} s of two voices in {mix:?}");
    }

    #[test]
    fn the_key_moves_as_little_as_it_can() {
        let higher = |by: usize| {
            let mut bar = FULL;
            bar.notes = std::array::from_fn(|note| FULL.notes[(note + 12 - by) % 12]);
            bar
        };
        let current = song(120.0, 14, |_| FULL);
        for (by, wanted) in [(0, 0.0), (1, 1.0), (11, -1.0), (2, 2.0)] {
            let next = song(120.0, 14, |_| higher(by));
            let (_, score) = plan(&request(&current, &next)).expect("a mix");
            assert_eq!(score.shift, wanted, "{by}");
        }
        // A voice that stays is not moved by a whole tone.
        let words: Vec<(f64, f64)> = (0..56)
            .map(|line| (f64::from(line) * 4.0, f64::from(line) * 4.0 + 3.9))
            .collect();
        let next = song(120.0, 14, |_| higher(2));
        let mut request = request(&current, &next);
        request.current_words = Some(&words);
        let (mix, score) = plan(&request).expect("a mix");
        assert!(
            score.shift.abs() < 1.5 || !score.cuts[0].is_empty(),
            "{mix:?}"
        );
    }

    #[test]
    fn little_of_the_songs_is_left_out() {
        let (current, next) = (song(120.0, 16, |_| FULL), song(126.0, 16, |_| FULL));
        let (mix, _) = plan(&request(&current, &next)).expect("a mix");
        let after = current.end - mix.leaves - mix.length;
        assert!(after < 16.0 && mix.path.enters < 10.0, "{mix:?}");
    }

    #[test]
    fn a_late_or_untouched_passage() {
        let (current, next) = (song(120.0, 10, |_| FULL), grows(120.0));
        let mut late = request(&current, &next);
        late.earliest = current.end - 7.0;
        let (mix, _) = plan(&late).expect("a mix");
        assert!(mix.leaves >= late.earliest);
        late.earliest = current.end - 0.1;
        assert!(plan(&late).is_none());
        late.untouched = true;
        late.earliest = 100.0;
        let (mix, _) = plan(&late).expect("a mix");
        assert_eq!((mix.style, mix.path.enters), (Style::Joined, 0.3));
    }

    #[test]
    fn another_copy_of_the_songs_moves_the_mix() {
        let (current, next) = (song(120.0, 12, |_| FULL), song(88.0, 10, |_| FULL));
        let (first, mut score) = held(&current, &next);
        let (mut mix, cuts) = (first, score.cuts.clone());
        mix.moved(&mut score, 0.05, -0.02);
        assert!((mix.leaves - first.leaves - 0.05).abs() < 1e-9);
        assert!((mix.leaving.at(9.0) - first.leaving.at(9.0) - 0.05).abs() < 1e-9);
        assert!((mix.path.at(9.0) - first.path.at(9.0) + 0.02).abs() < 1e-9);
        assert!((score.cuts[0][3].from - cuts[0][3].from - 0.05).abs() < 1e-9);
        assert!((score.cuts[1][1].at - cuts[1][1].at + 0.02).abs() < 1e-9);
    }
}
