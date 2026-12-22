/** Text shaping and per-character presentation shared by the preview and player. */

import {
  KaraokeTimeline,
  graphemes,
  karaokeWindow,
  pacedWindows,
  wordEffects,
  type TimedLine,
  type TimedWord,
  type TimeWindow,
} from './engine';

export type LyricsTextFraction = {
  start: number;
  end: number;
  wordIndex: number;
  letterIndex: number;
  letterCount: number;
};

export type LyricsTextData = {
  words: TimedWord[];
  windows: (TimeWindow | undefined)[];
  timeline: KaraokeTimeline;
  fractions: LyricsTextFraction[];
  worded: boolean;
  wordTimed: boolean;
  karaokeWindows: (TimeWindow | undefined)[];
  lineWave: boolean;
};

export type LyricsTextFrame = {
  character: string;
  fraction: LyricsTextFraction;
  color: string;
  fontScale: number;
  rise: number;
};

export type LyricsTextFrameOptions = {
  positionMs: number;
  visibleKaraoke: boolean;
  baseTint: string;
  tintOpacity: number;
  baseSize: number;
  lineSettle: number;
  animateLetters?: boolean;
  magnificationStrength?: number;
  pixelRatio?: number;
};

const BASE_VERSE_SIZE = 27;
const KARAOKE_REVEAL = 1.2;
const LETTER_RISE = 0.07;
const SIZE_STEP = 0.125;
const FOREGROUND = '#f5f5f7';

function clamp(value: number, low: number, high: number) {
  return Math.max(low, Math.min(high, value));
}

/** Keeps line-synced reveal start/end aligned with the line's exact timing. */
export function karaokeRevealPosition(
  progress: number,
  softShare: number,
  characterCount: number,
  lineWave: boolean,
) {
  'worklet';
  const lastGlyphStart = lineWave
    ? Math.max(0, (characterCount - 1) / Math.max(characterCount, 1))
    : 1;
  return progress * (lastGlyphStart + softShare) - softShare;
}

/** Per-character reveal within one explicitly timed word, eased over its time window. */
export function timedWordCharacterEdge(
  positionMs: number,
  startMs: number,
  endMs: number,
  letterIndex: number,
  letterCount: number,
) {
  'worklet';
  const duration = Math.max(endMs - startMs, 1);
  const linearProgress = Math.max(0, Math.min(1, (positionMs - startMs) / duration));
  const wordProgress = linearProgress * linearProgress * (3 - 2 * linearProgress);
  const count = Math.max(letterCount, 1);
  const softShare = KARAOKE_REVEAL / Math.max(count * 0.52, 1);
  const revealPosition = karaokeRevealPosition(wordProgress, softShare, count, true);
  const letterStart = Math.max(0, Math.min(count - 1, letterIndex)) / count;
  const edgeProgress = (revealPosition - letterStart) / Math.max(softShare, 1e-5) + 1;
  return Math.max(0, Math.min(1, edgeProgress));
}

export function mixLyricsColor(from: string, to: string, share: number, forcedAlpha?: number) {
  const parseColor = (value: string) => {
    const rgba = value.match(/^rgba?\(\s*(\d+)\s*,\s*(\d+)\s*,\s*(\d+)\s*(?:,\s*([\d.]+))?/i);
    if (rgba) {
      return {
        r: Number(rgba[1]),
        g: Number(rgba[2]),
        b: Number(rgba[3]),
        a: rgba[4] === undefined ? 1 : Number(rgba[4]),
      };
    }

    const raw = value.replace('#', '');
    const hex = raw.length === 3 ? raw.split('').map((part) => `${part}${part}`).join('') : raw;
    return {
      r: Number.parseInt(hex.slice(0, 2), 16),
      g: Number.parseInt(hex.slice(2, 4), 16),
      b: Number.parseInt(hex.slice(4, 6), 16),
      a: 1,
    };
  };

  const first = parseColor(from);
  const second = parseColor(to);
  const progress = clamp(share, 0, 1);
  const channel = (left: number, right: number) => Math.round(left + (right - left) * progress);
  const alpha = forcedAlpha ?? first.a + (second.a - first.a) * progress;
  return `rgba(${channel(first.r, second.r)}, ${channel(first.g, second.g)}, ${channel(first.b, second.b)}, ${clamp(alpha, 0, 1)})`;
}

/** Builds the same song-paced character map used by the React Native preview. */
export function createLyricsTextData(line: TimedLine, pace?: number): LyricsTextData {
  const worded = Boolean(line.words?.some((word) => word.startMs !== undefined));
  const words = worded
    ? line.words!
    : line.endMs !== undefined
      ? [{ text: line.text, startMs: line.startMs, endMs: line.endMs }]
      : [];
  const letters = graphemes(line.text);
  const characterCount = Math.max(letters.length, 1);
  let wordSearchFrom = 0;
  const wordRanges = words.map((word) => {
    const target = graphemes(word.text.trim());
    if (!target.length) return undefined;
    for (let start = wordSearchFrom; start <= letters.length - target.length; start += 1) {
      if (target.every((character, offset) => letters[start + offset] === character)) {
        wordSearchFrom = start + target.length;
        return { start, end: start + target.length };
      }
    }
    return undefined;
  });
  let previousEnd = 0;
  const orderedWordRanges = wordRanges.map((range) => {
    if (!range || range.start < previousEnd) return undefined;
    previousEnd = range.end;
    return range;
  });
  const lineFractions = letters.map((_, index) => {
    const directWordIndex = orderedWordRanges.findIndex((range) => range && index >= range.start && index < range.end);
    const previousWordIndex = orderedWordRanges.reduce((found, range, wordIndex) => (
      range && range.end <= index ? wordIndex : found
    ), -1);
    const nextWordIndex = orderedWordRanges.findIndex((range) => range && range.start > index);
    const wordIndex = directWordIndex >= 0
      ? directWordIndex
      : previousWordIndex >= 0
        ? previousWordIndex
        : Math.max(nextWordIndex, 0);
    const range = orderedWordRanges[wordIndex];
    const letterCount = range ? range.end - range.start : characterCount;
    const letterIndex = range
      ? Math.max(0, Math.min(letterCount - 1, index - range.start))
      : index;
    return {
      start: index / characterCount,
      end: (index + 1) / characterCount,
      wordIndex,
      letterIndex,
      letterCount,
    };
  });

  const karaokeWindows = words.map((_, index) => karaokeWindow(undefined, words, line.endMs, index));
  const distinctWordWindows = new Set(
    karaokeWindows
      .filter((window): window is TimeWindow => Boolean(window && window.endMs > window.startMs))
      .map((window) => `${window.startMs}:${window.endMs}`),
  ).size;
  const wordTimed = worded
    && words.length > 1
    && orderedWordRanges.length === words.length
    && orderedWordRanges.every(Boolean)
    && words.every((word) => word.startMs !== undefined)
    && karaokeWindows.every((window) => window && window.endMs > window.startMs)
    && distinctWordWindows > 1;
  const lineWave = !wordTimed && line.endMs !== undefined;

  // Keep a line-wide clock for unworded lines and as a fallback when word timing
  // is incomplete. Fully timed words use their own windows in the reveal below.
  const explicitWordEnds = words
    .map((word) => word.endMs)
    .filter((end): end is number => end !== undefined && Number.isFinite(end));
  const lineProgressEndMs = Math.max(
    line.startMs,
    line.endMs ?? (explicitWordEnds.length ? Math.max(...explicitWordEnds) : line.startMs),
  );
  const timeline = new KaraokeTimeline(
    [{ text: line.text, startMs: line.startMs, endMs: lineProgressEndMs }],
    [{ start: 0, end: 1 }],
    line.startMs,
    lineProgressEndMs,
  );
  return {
    words,
    windows: pacedWindows(line.startMs, words, line.endMs, pace),
    karaokeWindows,
    timeline,
    fractions: lineFractions,
    worded,
    wordTimed,
    lineWave,
  };
}

/** Computes the preview's base tint, eased karaoke fill, and word motion for each glyph. */
export function createLyricsTextFrames(
  line: TimedLine,
  data: LyricsTextData,
  options: LyricsTextFrameOptions,
): LyricsTextFrame[] {
  const characters = graphemes(line.text);
  const progress = options.visibleKaraoke ? data.timeline.positionAt(options.positionMs) : 0;
  const softShare = KARAOKE_REVEAL / Math.max(characters.length * 0.52, 1);
  const revealPosition = karaokeRevealPosition(progress, softShare, characters.length, data.lineWave);
  const pixelRatio = options.pixelRatio ?? 1;
  const strength = clamp(options.magnificationStrength ?? 100, 0, 100) / 100;

  return characters.map((character, index) => {
    const fraction = data.fractions[index] ?? {
      start: index / Math.max(characters.length, 1),
      end: (index + 1) / Math.max(characters.length, 1),
      wordIndex: 0,
      letterIndex: index,
      letterCount: characters.length,
    };
    const window = data.windows[fraction.wordIndex];
    const startMs = window?.startMs ?? line.startMs;
    const endMs = window?.endMs ?? line.endMs ?? line.startMs;
    const effects = options.animateLetters
      ? wordEffects(startMs, endMs, options.positionMs, fraction.letterIndex, fraction.letterCount)
      : { rise: 0, glow: 0, swell: 0 };
    const wordWindow = data.karaokeWindows[fraction.wordIndex];
    const edgeProgress = data.wordTimed && wordWindow
      ? timedWordCharacterEdge(
        options.positionMs,
        wordWindow.startMs,
        wordWindow.endMs,
        fraction.letterIndex,
        fraction.letterCount,
      )
      : clamp((revealPosition - fraction.start) / Math.max(softShare, 1e-5) + 1, 0, 1);
    const lit = options.visibleKaraoke ? edgeProgress * edgeProgress * (3 - 2 * edgeProgress) : 0;
    const color = mixLyricsColor(options.baseTint, FOREGROUND, lit * options.tintOpacity);
    const estimatedWordWidth = fraction.letterCount * options.baseSize * 0.54;
    const swellRoom = index === characters.length - 1
      ? 1
      : Math.min((2 * options.baseSize) / Math.max(estimatedWordWidth, 1), 1);
    const grown = options.animateLetters && data.worded ? effects.swell * swellRoom * strength : 0;
    const quantizedFontSize = Math.round(options.baseSize * (1 + grown) * pixelRatio / SIZE_STEP)
      * SIZE_STEP / pixelRatio;
    const maxRise = Math.max(Math.round(BASE_VERSE_SIZE * LETTER_RISE * pixelRatio), 1) / pixelRatio;
    const riseSteps = Math.max(Math.ceil(maxRise * pixelRatio / SIZE_STEP), 1);
    const rise = options.animateLetters && data.worded
      ? maxRise * (Math.round(effects.rise * riseSteps) / riseSteps) * options.lineSettle * strength
      : 0;

    return {
      character,
      fraction,
      color,
      fontScale: quantizedFontSize / Math.max(options.baseSize, 1),
      rise,
    };
  });
}
