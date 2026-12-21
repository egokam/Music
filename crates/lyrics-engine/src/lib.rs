//! Timing rules shared by Music's desktop and mobile lyrics renderers.

use std::time::Duration;

#[cfg(feature = "mobile-bindings")]
use std::sync::Mutex;

#[cfg(target_arch = "wasm32")]
extern crate uniffi_runtime_wasm as _;

const PACE_HEADROOM: f32 = 2.;
const PACE_LEAST: f32 = 10.;
pub const PACE_LAG: Duration = Duration::from_millis(400);
const CLOCK_SETTLE_SECONDS: f64 = 1.;
const CLOCK_JUMP_SECONDS: f64 = 2.;

#[cfg(feature = "mobile-bindings")]
uniffi::setup_scaffolding!();

/// A timed lyric word. Missing timestamps mark lyrics that cannot drive a karaoke sweep.
#[derive(Clone, Debug, Default, PartialEq)]
#[cfg_attr(feature = "mobile-bindings", derive(uniffi::Record))]
pub struct TimedWord {
    pub start_ms: Option<f64>,
    pub end_ms: Option<f64>,
    pub letters: u32,
}

/// One line and the word timings used to build a song-wide karaoke pace limit.
#[derive(Clone, Debug, Default, PartialEq)]
#[cfg_attr(feature = "mobile-bindings", derive(uniffi::Record))]
pub struct TimedLine {
    pub start_ms: Option<f64>,
    pub end_ms: Option<f64>,
    pub words: Vec<TimedWord>,
}

/// A word's horizontal share of a rendered lyric line.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
#[cfg_attr(feature = "mobile-bindings", derive(uniffi::Record))]
pub struct WordSpan {
    pub start: f64,
    pub end: f64,
}

/// The time interval used to reveal one word.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
#[cfg_attr(feature = "mobile-bindings", derive(uniffi::Record))]
pub struct TimeWindow {
    pub start_ms: f64,
    pub end_ms: f64,
}

/// A playback clock that interpolates between audio position reports.
///
/// Inputs are seconds on a monotonic time base. Desktop passes time derived from `Instant`,
/// while Mobile passes `performance.now() / 1000`, so both frontends use the same correction
/// and interpolation rules without asking JavaScript for audio position on every frame.
#[derive(Clone, Debug)]
pub struct LiveClock {
    base_seconds: f64,
    since_seconds: Option<f64>,
    playback_rate: f64,
    correction_seconds: f64,
    settle_seconds: f64,
}

impl Default for LiveClock {
    fn default() -> Self {
        Self {
            base_seconds: 0.,
            since_seconds: None,
            playback_rate: 1.,
            correction_seconds: 0.,
            settle_seconds: CLOCK_SETTLE_SECONDS,
        }
    }
}

impl LiveClock {
    /// Puts the clock at `position_seconds`, running from `now_seconds` or parked there.
    pub fn reset_at(
        &mut self,
        position_seconds: f64,
        running: bool,
        playback_rate: f64,
        now_seconds: f64,
    ) {
        self.base_seconds = finite_nonnegative(position_seconds);
        self.since_seconds = running.then_some(finite_nonnegative(now_seconds));
        self.playback_rate = finite_rate(playback_rate);
        self.correction_seconds = 0.;
        self.settle_seconds = CLOCK_SETTLE_SECONDS;
    }

    /// Changes playback rate while preserving the position already displayed.
    pub fn set_rate_at(&mut self, playback_rate: f64, now_seconds: f64) {
        let now_seconds = finite_nonnegative(now_seconds);
        self.base_seconds = self.position_at(now_seconds);
        if self.since_seconds.is_some() {
            self.since_seconds = Some(now_seconds);
        }
        self.playback_rate = finite_rate(playback_rate);
        self.correction_seconds = 0.;
        self.settle_seconds = CLOCK_SETTLE_SECONDS;
    }

    /// Folds an audio report in without a jump, unless it signals a seek or track change.
    pub fn correct_at(&mut self, toward_seconds: f64, now_seconds: f64) {
        let toward_seconds = finite_nonnegative(toward_seconds);
        let now_seconds = finite_nonnegative(now_seconds);
        let shown = self.position_at(now_seconds);
        let gap = toward_seconds - shown;
        self.since_seconds = Some(now_seconds);

        if gap.abs() > CLOCK_JUMP_SECONDS {
            self.base_seconds = toward_seconds;
            self.correction_seconds = 0.;
            self.settle_seconds = CLOCK_SETTLE_SECONDS;
            return;
        }

        self.base_seconds = shown;
        self.correction_seconds = gap;
        // Extending a negative correction by its own size keeps the displayed clock moving
        // forward while it converges, rather than ever snapping back.
        self.settle_seconds = (CLOCK_SETTLE_SECONDS + gap.abs())
            .max(CLOCK_SETTLE_SECONDS + gap.abs() / self.playback_rate);
    }

    /// Reads the extrapolated playback position in seconds.
    pub fn position_at(&self, now_seconds: f64) -> f64 {
        let Some(since_seconds) = self.since_seconds else {
            return self.base_seconds;
        };
        let elapsed = (finite_nonnegative(now_seconds) - since_seconds).max(0.);
        let blend = (elapsed / self.settle_seconds).clamp(0., 1.);
        let position =
            self.base_seconds + elapsed * self.playback_rate + self.correction_seconds * blend;
        if position.is_finite() {
            position.max(0.)
        } else {
            f64::MAX
        }
    }
}

fn finite_nonnegative(value: f64) -> f64 {
    if value.is_finite() { value.max(0.) } else { 0. }
}

fn finite_rate(rate: f64) -> f64 {
    if rate.is_finite() && rate > 0. {
        rate
    } else {
        1.
    }
}

/// UniFFI/JSI handle around the shared clock for Mobile and Web.
#[cfg(feature = "mobile-bindings")]
#[derive(Debug, uniffi::Object)]
pub struct PlaybackClock {
    inner: Mutex<LiveClock>,
}

#[cfg(feature = "mobile-bindings")]
#[uniffi::export]
impl PlaybackClock {
    #[uniffi::constructor]
    pub fn new() -> Self {
        Self {
            inner: Mutex::new(LiveClock::default()),
        }
    }

    pub fn reset_at(
        &self,
        position_seconds: f64,
        running: bool,
        playback_rate: f64,
        now_seconds: f64,
    ) {
        self.inner
            .lock()
            .expect("playback clock mutex poisoned")
            .reset_at(position_seconds, running, playback_rate, now_seconds);
    }

    pub fn set_rate_at(&self, playback_rate: f64, now_seconds: f64) {
        self.inner
            .lock()
            .expect("playback clock mutex poisoned")
            .set_rate_at(playback_rate, now_seconds);
    }

    pub fn correct_at(&self, position_seconds: f64, now_seconds: f64) {
        self.inner
            .lock()
            .expect("playback clock mutex poisoned")
            .correct_at(position_seconds, now_seconds);
    }

    pub fn position_at(&self, now_seconds: f64) -> f64 {
        self.inner
            .lock()
            .expect("playback clock mutex poisoned")
            .position_at(now_seconds)
    }
}

/// Converts a nonnegative millisecond timestamp to the desktop engine's duration precision.
fn time(milliseconds: f64) -> Duration {
    let seconds = milliseconds / 1000.;
    if seconds.is_finite() && seconds > 0. {
        Duration::try_from_secs_f64(seconds).unwrap_or(Duration::MAX)
    } else {
        Duration::ZERO
    }
}

/// Converts a duration back to the shared millisecond time base.
fn milliseconds(duration: Duration) -> f64 {
    duration.as_secs_f64() * 1000.
}

/// Returns the interval through which the karaoke fill reveals `word_index`.
pub fn karaoke_window(
    line_start_ms: Option<f64>,
    words: &[TimedWord],
    fallback_end_ms: Option<f64>,
    word_index: usize,
) -> Option<TimeWindow> {
    let word = words.get(word_index)?;
    let word_start = word.start_ms?;
    let start = if word_index == 0 {
        line_start_ms.map_or(word_start, |line_start| line_start.min(word_start))
    } else {
        word_start
    };
    let start = time(start);
    let next_start = words
        .get(word_index + 1)
        .and_then(|next| next.start_ms)
        .map(time);
    let sung_end = word
        .end_ms
        .map(time)
        .or(next_start)
        .or(fallback_end_ms.map(time))
        .unwrap_or(start)
        .max(start);
    let end = match next_start {
        Some(next_start) if sung_end > start => next_start.max(start).min(sung_end),
        Some(next_start) => next_start.max(start),
        None => sung_end,
    };

    Some(TimeWindow {
        start_ms: milliseconds(start),
        end_ms: milliseconds(end),
    })
}

/// Returns the song's karaoke pace cap, or `None` when no word timings exist.
pub fn pace_limit(lines: &[TimedLine]) -> Option<f64> {
    let mut paces = lines
        .iter()
        .flat_map(|line| {
            line.words
                .iter()
                .enumerate()
                .filter_map(move |(index, word)| {
                    let window = karaoke_window(line.start_ms, &line.words, line.end_ms, index)?;
                    let seconds = (time(window.end_ms) - time(window.start_ms))
                        .as_secs_f32()
                        .max(0.01);
                    Some(word.letters.max(1) as f32 / seconds)
                })
        })
        .collect::<Vec<_>>();
    if paces.is_empty() {
        return None;
    }

    let middle = paces.len() / 2;
    let (_, median, _) = paces.select_nth_unstable_by(middle, f32::total_cmp);
    Some(f64::from((*median * PACE_HEADROOM).max(PACE_LEAST)))
}

/// Retimes word intervals so a karaoke sweep cannot rush through unusually short timestamps.
pub fn paced_windows(
    line_start_ms: Option<f64>,
    words: &[TimedWord],
    fallback_end_ms: Option<f64>,
    pace: Option<f64>,
) -> Vec<Option<TimeWindow>> {
    let mut free = Duration::ZERO;
    words
        .iter()
        .enumerate()
        .map(|(index, word)| {
            let window = karaoke_window(line_start_ms, words, fallback_end_ms, index)?;
            let Some(pace) = pace.filter(|pace| pace.is_finite() && *pace > 0.) else {
                return Some(window);
            };

            let start = time(window.start_ms);
            let end = time(window.end_ms);
            let begin = start.max(free).min(start + PACE_LAG);
            let least = Duration::from_secs_f32(word.letters.max(1) as f32 / pace as f32);
            let finish = (begin + least).min(end + PACE_LAG).max(end).max(begin);
            free = finish;
            Some(TimeWindow {
                start_ms: milliseconds(begin),
                end_ms: milliseconds(finish),
            })
        })
        .collect()
}

/// Returns a monotone cubic interpolation through timing and progress keys without overshoot.
pub fn monotone(keys: &[(f32, f32)], at: f32) -> f32 {
    let (Some(&(first, _)), Some(&(end, last))) = (keys.first(), keys.last()) else {
        return 0.;
    };
    if at <= first {
        return 0.;
    }
    if at >= end {
        return last;
    }
    let segment = keys.windows(2).position(|pair| at < pair[1].0).unwrap_or(0);
    let slope = |index: usize| {
        let (t0, x0) = keys[index];
        let (t1, x1) = keys[index + 1];
        (x1 - x0) / (t1 - t0).max(f32::EPSILON)
    };
    let span = |index: usize| keys[index + 1].0 - keys[index].0;
    let tangent = |index: usize| {
        if index == 0 || index + 1 >= keys.len() {
            return 0.;
        }
        let (before, after) = (slope(index - 1), slope(index));
        if before <= 0. || after <= 0. {
            return 0.;
        }
        let (left, right) = (span(index - 1), span(index));
        let (w1, w2) = (2. * right + left, right + 2. * left);
        (w1 + w2) / (w1 / before + w2 / after)
    };
    let (t0, x0) = keys[segment];
    let (_, x1) = keys[segment + 1];
    let h = span(segment).max(f32::EPSILON);
    let s = ((at - t0) / h).clamp(0., 1.);
    let (s2, s3) = (s * s, s * s * s);
    (2. * s3 - 3. * s2 + 1.) * x0
        + (s3 - 2. * s2 + s) * h * tangent(segment)
        + (-2. * s3 + 3. * s2) * x1
        + (s3 - s2) * h * tangent(segment + 1)
}

/// Stores one line's pace-limited karaoke curve so each playback frame only evaluates it.
#[derive(Debug)]
#[cfg_attr(feature = "mobile-bindings", derive(uniffi::Object))]
pub struct KaraokeTimeline {
    points: Vec<(f32, f32)>,
}

#[cfg_attr(feature = "mobile-bindings", uniffi::export)]
impl KaraokeTimeline {
    /// Builds a line's immutable progress curve using the shared pace and timing rules.
    #[cfg_attr(feature = "mobile-bindings", uniffi::constructor)]
    pub fn new(
        words: Vec<TimedWord>,
        spans: Vec<WordSpan>,
        line_start_ms: Option<f64>,
        fallback_end_ms: Option<f64>,
        pace: Option<f64>,
    ) -> Self {
        let windows = paced_windows(line_start_ms, &words, fallback_end_ms, pace);
        let mut points = Vec::with_capacity(words.len() * 2);
        for (index, window) in windows.into_iter().enumerate() {
            let (Some(window), Some(span)) = (window, spans.get(index)) else {
                continue;
            };
            let begin = window.start_ms as f32 / 1000.;
            let finish = window.end_ms as f32 / 1000.;
            points.push((begin, span.start as f32));
            if finish > begin {
                points.push((finish, span.end as f32));
            }
        }
        points.sort_by(|first, second| {
            first
                .0
                .total_cmp(&second.0)
                .then(first.1.total_cmp(&second.1))
        });
        let mut ordered = Vec::with_capacity(points.len());
        for (time, position) in points {
            let position = ordered
                .last()
                .map_or(position, |previous: &(f32, f32)| previous.1.max(position));
            match ordered.last_mut() {
                Some(previous) if previous.0 == time => previous.1 = position,
                _ => ordered.push((time, position)),
            }
        }
        Self { points: ordered }
    }

    /// Returns the line-wide karaoke fill position at a playback time, from zero through one.
    pub fn position_at(&self, current_time_ms: f64) -> f64 {
        f64::from(monotone(&self.points, current_time_ms as f32 / 1000.))
    }
}

#[cfg(feature = "mobile-bindings")]
#[uniffi::export]
pub fn mobile_pace_limit(lines: Vec<TimedLine>) -> Option<f64> {
    pace_limit(&lines)
}
