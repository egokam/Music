/** Shared lyric timing and animation math for the mobile lyrics preview. */

export const PACE_LAG_MS = 400;
const PACE_HEADROOM = 2;
const PACE_LEAST = 10;
const CLOCK_SETTLE_SECONDS = 1;
const CLOCK_JUMP_SECONDS = 2;

export type TimedWord = {
  text: string;
  startMs?: number;
  endMs?: number;
};

export type TimedLine = {
  id: string;
  text: string;
  startMs: number;
  endMs?: number;
  words?: TimedWord[];
  romanized?: string;
  secondary?: TimedLine[];
  voice?: 'lead' | 'backing';
};

export type TimeWindow = { startMs: number; endMs: number };
export type WordSpan = { start: number; end: number };
export type SpringState = { position: number; velocity: number };
export type SpringConfig = { stiffness: number; damping: number; mass: number };

export const LYRICS_SCROLL: SpringConfig = { stiffness: 170, damping: 23, mass: 1 };
export const LYRICS_ROW: SpringConfig = { stiffness: 210, damping: 22, mass: 1 };

const f32 = Math.fround;

function clamp(value: number, low: number, high: number) {
  return Math.max(low, Math.min(high, value));
}

function durationMs(milliseconds: number) {
  if (!Number.isFinite(milliseconds) || milliseconds <= 0) return 0;
  return Math.round(milliseconds * 1_000) / 1_000;
}

/** Returns the effective interval for a timed lyric word. */
export function karaokeWindow(
  lineStartMs: number | undefined,
  words: TimedWord[],
  fallbackEndMs: number | undefined,
  wordIndex: number,
): TimeWindow | undefined {
  const word = words[wordIndex];
  if (!word || word.startMs === undefined) return undefined;

  const start = durationMs(wordIndex === 0 && lineStartMs !== undefined
    ? Math.min(lineStartMs, word.startMs)
    : word.startMs);
  const nextStart = words[wordIndex + 1]?.startMs;
  const rawEnd = word.endMs ?? nextStart ?? fallbackEndMs ?? start;
  const sungEnd = Math.max(start, durationMs(rawEnd));
  const end = nextStart === undefined
    ? sungEnd
    : sungEnd > start
      ? Math.max(start, Math.min(durationMs(nextStart), sungEnd))
      : Math.max(durationMs(nextStart), start);
  return { startMs: start, endMs: end };
}

/** Computes the song-wide letter pace cap used to keep fast timestamp slips readable. */
export function paceLimit(lines: TimedLine[]) {
  const paces: number[] = [];
  for (const line of lines) {
    const words = line.words ?? [];
    words.forEach((word, index) => {
      const window = karaokeWindow(line.startMs, words, line.endMs, index);
      if (!window) return;
      const seconds = Math.max((window.endMs - window.startMs) / 1_000, 0.01);
      const letters = Math.max(Array.from(word.text.trim()).length, 1);
      paces.push(f32(letters / seconds));
    });
  }
  if (!paces.length) return undefined;
  paces.sort((a, b) => a - b);
  const middle = paces[Math.floor(paces.length / 2)];
  return f32(Math.max(f32(middle * PACE_HEADROOM), PACE_LEAST));
}

/** Applies the same short-word pacing and 400 ms lag ceiling as the desktop lyrics renderer. */
export function pacedWindows(
  lineStartMs: number | undefined,
  words: TimedWord[],
  fallbackEndMs: number | undefined,
  pace?: number,
) {
  let freeMs = 0;
  return words.map((word, index): TimeWindow | undefined => {
    const window = karaokeWindow(lineStartMs, words, fallbackEndMs, index);
    if (!window) return undefined;
    if (pace === undefined || !Number.isFinite(pace) || pace <= 0) return window;

    const start = window.startMs;
    const end = window.endMs;
    const begin = Math.min(Math.max(start, freeMs), start + PACE_LAG_MS);
    const leastMs = (Math.max(Array.from(word.text.trim()).length, 1) / pace) * 1_000;
    const finish = Math.max(end, begin, Math.min(begin + leastMs, end + PACE_LAG_MS));
    freeMs = finish;
    return { startMs: begin, endMs: finish };
  });
}

/** Monotone cubic interpolation with stable endpoint tangents. */
export function monotone(keys: [number, number][], at: number) {
  const first = keys[0];
  const last = keys[keys.length - 1];
  if (!first || !last) return 0;
  if (at <= first[0]) return 0;
  if (at >= last[0]) return last[1];

  const segment = Math.max(0, keys.findIndex((pair, index) => index > 0 && at < pair[0]) - 1);
  const slope = (index: number) => {
    const from = keys[index];
    const to = keys[index + 1];
    return f32((to[1] - from[1]) / Math.max(to[0] - from[0], 1.1920928955078125e-7));
  };
  const span = (index: number) => f32(keys[index + 1][0] - keys[index][0]);
  const tangent = (index: number) => {
    if (index === 0 || index + 1 >= keys.length) return 0;
    const before = slope(index - 1);
    const after = slope(index);
    if (before <= 0 || after <= 0) return 0;
    const left = span(index - 1);
    const right = span(index);
    const w1 = f32(2 * right + left);
    const w2 = f32(right + 2 * left);
    return f32((w1 + w2) / (w1 / before + w2 / after));
  };

  const [t0, x0] = keys[segment];
  const x1 = keys[segment + 1][1];
  const h = Math.max(span(segment), 1.1920928955078125e-7);
  const s = clamp(f32((at - t0) / h), 0, 1);
  const s2 = f32(s * s);
  const s3 = f32(s2 * s);
  return f32(
    f32(2 * s3 - 3 * s2 + 1) * x0
    + f32(s3 - 2 * s2 + s) * h * tangent(segment)
    + f32(-2 * s3 + 3 * s2) * x1
    + f32(s3 - s2) * h * tangent(segment + 1),
  );
}

/** A precomputed full-line karaoke progress curve. */
export class KaraokeTimeline {
  private readonly points: [number, number][];

  constructor(
    words: TimedWord[],
    spans: WordSpan[],
    lineStartMs?: number,
    fallbackEndMs?: number,
    pace?: number,
  ) {
    const points: [number, number][] = [];
    pacedWindows(lineStartMs, words, fallbackEndMs, pace).forEach((window, index) => {
      const span = spans[index];
      if (!window || !span) return;
      const begin = f32(window.startMs / 1_000);
      const finish = f32(window.endMs / 1_000);
      points.push([begin, f32(span.start)]);
      if (finish > begin) points.push([finish, f32(span.end)]);
    });
    points.sort((a, b) => a[0] - b[0] || a[1] - b[1]);

    this.points = [];
    for (const [time, rawPosition] of points) {
      const previous = this.points[this.points.length - 1];
      const position = previous ? Math.max(previous[1], rawPosition) : rawPosition;
      if (previous && previous[0] === time) previous[1] = position;
      else this.points.push([time, position]);
    }
  }

  positionAt(currentTimeMs: number) {
    return monotone(this.points, f32(currentTimeMs / 1_000));
  }
}

/** Bounded monotonic playback clock used by the preview transport. */
export class LiveClock {
  private baseSeconds = 0;
  private sinceSeconds?: number;
  private playbackRate = 1;
  private correctionSeconds = 0;
  private settleSeconds = CLOCK_SETTLE_SECONDS;

  resetAt(positionSeconds: number, running: boolean, playbackRate: number, nowSeconds: number) {
    this.baseSeconds = finiteNonnegative(positionSeconds);
    this.sinceSeconds = running ? finiteNonnegative(nowSeconds) : undefined;
    this.playbackRate = finiteRate(playbackRate);
    this.correctionSeconds = 0;
    this.settleSeconds = CLOCK_SETTLE_SECONDS;
  }

  setRateAt(playbackRate: number, nowSeconds: number) {
    const now = finiteNonnegative(nowSeconds);
    this.baseSeconds = this.positionAt(now);
    if (this.sinceSeconds !== undefined) this.sinceSeconds = now;
    this.playbackRate = finiteRate(playbackRate);
    this.correctionSeconds = 0;
    this.settleSeconds = CLOCK_SETTLE_SECONDS;
  }

  correctAt(towardSeconds: number, nowSeconds: number) {
    const toward = finiteNonnegative(towardSeconds);
    const now = finiteNonnegative(nowSeconds);
    const shown = this.positionAt(now);
    const gap = toward - shown;
    this.sinceSeconds = now;
    if (Math.abs(gap) > CLOCK_JUMP_SECONDS) {
      this.baseSeconds = toward;
      this.correctionSeconds = 0;
      this.settleSeconds = CLOCK_SETTLE_SECONDS;
      return;
    }
    this.baseSeconds = shown;
    this.correctionSeconds = gap;
    this.settleSeconds = Math.max(
      CLOCK_SETTLE_SECONDS + Math.abs(gap),
      CLOCK_SETTLE_SECONDS + Math.abs(gap) / this.playbackRate,
    );
  }

  positionAt(nowSeconds: number) {
    if (this.sinceSeconds === undefined) return this.baseSeconds;
    const elapsed = Math.max(finiteNonnegative(nowSeconds) - this.sinceSeconds, 0);
    const blend = clamp(elapsed / this.settleSeconds, 0, 1);
    const position = this.baseSeconds + elapsed * this.playbackRate + this.correctionSeconds * blend;
    return Number.isFinite(position) ? Math.max(position, 0) : Number.MAX_VALUE;
  }
}

function finiteNonnegative(value: number) {
  return Number.isFinite(value) ? Math.max(value, 0) : 0;
}

function finiteRate(value: number) {
  return Number.isFinite(value) && value > 0 ? value : 1;
}

export function progressBetween(startMs: number, endMs: number, atMs: number) {
  if (atMs < startMs) return 0;
  if (atMs >= endMs) return 1;
  return clamp((atMs - startMs) / (endMs - startMs), 0, 1);
}

/** Selects the last line whose start is not after the playback time. */
export function activeLineIndex(lines: TimedLine[], atMs: number) {
  for (let index = lines.length - 1; index >= 0; index -= 1) {
    if (lines[index].startMs <= atMs) return index;
  }
  return undefined;
}

/** Finds a five-second-or-longer instrumental gap the sheet promotes to a break row. */
export function activeInstrumentalIndex(lines: TimedLine[], atMs: number) {
  const nextIndex = lines.findIndex((line) => line.startMs > atMs);
  if (nextIndex < 0) return undefined;
  const next = lines[nextIndex];
  const previous = lines[nextIndex - 1];
  const previousEnd = previous ? lineSungEnd(previous) ?? previous.startMs : 0;
  const gap = Math.max(0, next.startMs - previousEnd);
  if (gap < 5_000) return undefined;
  return atMs >= next.startMs - gap ? nextIndex : undefined;
}

/** Duration before a row that is shown as an instrumental break. */
export function instrumentalGapBefore(lines: TimedLine[], index: number) {
  const current = lines[index];
  if (!current) return 0;
  if (index === 0) return Math.max(current.startMs, 0);
  const previous = lines[index - 1];
  return Math.max(current.startMs - (lineSungEnd(previous) ?? previous.endMs ?? previous.startMs), 0);
}

/** The end of a line's own lead vocal, excluding any secondary/backing lanes. */
export function ownSungEnd(line: TimedLine) {
  const lastSpokenWord = [...(line.words ?? [])].reverse().find((word) => word.text.trim().length > 0);
  const end = lastSpokenWord?.endMs ?? line.endMs;
  return end === undefined ? undefined : Math.max(end, lastSpokenWord?.startMs ?? 0, line.startMs);
}

export function lineHasPassed(line: TimedLine, atMs: number) {
  const end = lineSungEnd(line);
  return end !== undefined && atMs >= end;
}

const KARAOKE_TAIL_MS = Math.max(PACE_LAG_MS + 850, 110);

/** A line keeps its karaoke layer through the active handoff and brief post-line settle. */
export function primaryKaraokeVisible(line: TimedLine, active: boolean, atMs: number) {
  if (active) return true;
  const end = ownSungEnd(line);
  return atMs >= line.startMs && end !== undefined && atMs < end + KARAOKE_TAIL_MS;
}

/** The previous karaoke fill fades back to the line colour over Motion::Control (110 ms). */
export function primaryKaraokeOpacity(line: TimedLine, active: boolean, atMs: number) {
  if (active) return 1;
  const end = ownSungEnd(line);
  return end === undefined ? 1 : 1 - progressBetween(end, end + 110, atMs);
}

export function rampAt(startMs: number, atMs: number, durationMsValue = 200) {
  return easeOutExpo(progressBetween(startMs, startMs + durationMsValue, atMs));
}

/** A line ends at its last timed word when available, then its own explicit end. */
export function lineSungEnd(line: TimedLine) {
  const ends = [ownSungEnd(line), ...(line.secondary ?? []).map(ownSungEnd)]
    .filter((end): end is number => end !== undefined);
  return ends.length > 0 ? Math.max(...ends) : undefined;
}

export function easeInOut(progress: number) {
  const value = clamp(progress, 0, 1);
  return value < 0.5 ? 2 * value * value : 1 - ((-2 * value + 2) ** 2) / 2;
}

/** Solves cubic Bezier timing curves used by the lyric text transitions. */
export function cubicBezier(progress: number, x1: number, y1: number, x2: number, y2: number) {
  const p = clamp(progress, 0, 1);
  if (p === 0 || p === 1) return p;
  const axis = (t: number, a: number, b: number) => {
    const remaining = 1 - t;
    return 3 * remaining * remaining * t * a + 3 * remaining * t * t * b + t * t * t;
  };
  const slope = (t: number) => {
    const remaining = 1 - t;
    return 3 * remaining * remaining * x1
      + 6 * remaining * t * (x2 - x1)
      + 3 * t * t * (1 - x2);
  };
  let parameter = p;
  for (let index = 0; index < 6; index += 1) {
    const gradient = slope(parameter);
    if (Math.abs(gradient) <= Number.EPSILON) break;
    parameter = clamp(parameter - (axis(parameter, x1, x2) - p) / gradient, 0, 1);
  }
  return axis(parameter, y1, y2);
}

export function easeOutExpo(progress: number) {
  return cubicBezier(progress, 0.16, 1, 0.3, 1);
}

export function easeOutCubic(progress: number) {
  return cubicBezier(progress, 0.33, 1, 0.68, 1);
}

/** One exact, frame-rate-independent GPUI spring step with retained velocity. */
export function springStep(
  config: SpringConfig,
  state: SpringState,
  target: number,
  deltaSeconds: number,
): SpringState {
  const naturalFrequency = Math.sqrt(config.stiffness / config.mass);
  const dampingRatio = config.damping / (2 * Math.sqrt(config.stiffness * config.mass));
  const dt = Math.max(deltaSeconds, 0);
  let p00: number;
  let p01: number;
  let p10: number;
  let p11: number;
  if (dampingRatio < 1 - 1e-4) {
    const decay = dampingRatio * naturalFrequency;
    const dampedFrequency = naturalFrequency * Math.sqrt(1 - dampingRatio * dampingRatio);
    const exponential = Math.exp(-decay * dt);
    const sine = Math.sin(dampedFrequency * dt);
    const cosine = Math.cos(dampedFrequency * dt);
    const sineOverFrequency = sine / dampedFrequency;
    p00 = exponential * (cosine + decay * sineOverFrequency);
    p01 = exponential * sineOverFrequency;
    p10 = -exponential * naturalFrequency * naturalFrequency * sineOverFrequency;
    p11 = exponential * (cosine - decay * sineOverFrequency);
  } else if (dampingRatio > 1 + 1e-4) {
    const root = Math.sqrt(dampingRatio * dampingRatio - 1);
    const rootSum = dampingRatio + root;
    const slowRoot = -naturalFrequency / rootSum;
    const fastRoot = -naturalFrequency * rootSum;
    const denominator = slowRoot - fastRoot;
    const slowExponential = Math.exp(slowRoot * dt);
    const fastExponential = Math.exp(fastRoot * dt);
    p00 = (-fastRoot * slowExponential + slowRoot * fastExponential) / denominator;
    p01 = (slowExponential - fastExponential) / denominator;
    p10 = (slowRoot * fastRoot * (fastExponential - slowExponential)) / denominator;
    p11 = (slowRoot * slowExponential - fastRoot * fastExponential) / denominator;
  } else {
    const exponential = Math.exp(-naturalFrequency * dt);
    p00 = exponential * (1 + naturalFrequency * dt);
    p01 = exponential * dt;
    p10 = -exponential * naturalFrequency * naturalFrequency * dt;
    p11 = exponential * (1 - naturalFrequency * dt);
  }
  const displacement = state.position - target;
  return {
    position: target + p00 * displacement + p01 * state.velocity,
    velocity: p10 * displacement + p11 * state.velocity,
  };
}

/** Matches the per-word rise, glow, and swelling curves in verse.rs. */
export function wordEffects(
  wordStartMs: number,
  wordEndMs: number,
  atMs: number,
  letterIndex = 0,
  letterCount = 1,
  heldMs = Math.max(wordEndMs - wordStartMs, 0),
) {
  const start = wordStartMs / 1_000;
  const end = Math.max(wordEndMs, wordStartMs) / 1_000;
  const at = atMs / 1_000;
  const held = Math.max(heldMs, 0) / 1_000;
  const riseSpan = Math.max(held, 1.1);
  const riseProgress = progressBetween(start * 1_000, (start + riseSpan) * 1_000, atMs);
  const rise = 1 - (1 - riseProgress) * (1 - riseProgress);

  const glowWeight = clamp((held - 0.6) / (1.2 - 0.6), 0, 1);
  let glow = 0;
  if (glowWeight > 0 && at >= start) {
    const sung = Math.max(0, end - start);
    const fade = Math.min(sung / 3, 0.4);
    const gone = easeInOut(progressBetween(end * 1_000, (end + fade) * 1_000, atMs));
    const longer = easeInOut(clamp((held - 1.2) / (2.2 - 1.2), 0, 1));
    const swell = easeInOut(progressBetween(start * 1_000, (start + sung / 2) * 1_000, atMs));
    glow = (0.25 * glowWeight + (0.35 - 0.25) * longer * swell) * (1 - gone);
  }

  const weight = easeInOut(clamp((held - 1.5) / (2.5 - 1.5), 0, 1));
  const along = letterIndex / Math.max(letterCount, 1);
  const growFrom = start + held * (0.35 * along);
  const grow = easeInOut(progressBetween(growFrom * 1_000, (growFrom + held * 0.5) * 1_000, atMs));
  const settleFrom = end + 0.15 * along;
  const settle = easeInOut(progressBetween(settleFrom * 1_000, (settleFrom + 0.7) * 1_000, atMs));
  return { rise, glow, swell: 0.1 * weight * grow * (1 - settle) };
}

/** Splits visible text into grapheme clusters so combining marks and joined emoji stay intact. */
export function graphemes(text: string) {
  if (typeof Intl !== 'undefined' && 'Segmenter' in Intl) {
    const Segmenter = Intl.Segmenter;
    return Array.from(new Segmenter(undefined, { granularity: 'grapheme' }).segment(text), (item) => item.segment);
  }

  const result: string[] = [];
  for (const point of Array.from(text)) {
    if (/\p{Mark}/u.test(point) || point === '\uFE0F' || point === '\u200D' || result[result.length - 1]?.endsWith('\u200D')) {
      result[result.length - 1] = (result[result.length - 1] ?? '') + point;
    } else {
      result.push(point);
    }
  }
  return result;
}
