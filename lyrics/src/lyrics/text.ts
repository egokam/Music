/** Text shaping and per-character presentation shared by the preview and player. */

import {
  KaraokeTimeline,
  graphemes,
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
  lineWave: boolean;
};

export type LyricsTextFrame = {
  character: string;
  fraction: LyricsTextFraction;
  color: string;
  fontScale: number;
  rise: number;
  glow: number;
  shadowRadius: number;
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

/** A soft halo that travels along the shared, line-wide karaoke front. */
export function lyricsWaveGlowAtPosition(
  progress: number,
  fraction: LyricsTextFraction,
  characterCount: number,
) {
  'worklet';
  if (progress >= 1) return 0;

  const softShare = KARAOKE_REVEAL / Math.max(characterCount * 0.52, 1);
  const revealPosition = progress * (1 + softShare) - softShare;
  const characterWidth = Math.max(fraction.end - fraction.start, 1 / Math.max(characterCount, 1));
  const characterCenter = (fraction.start + fraction.end) / 2;
  const distance = (revealPosition - characterCenter) / characterWidth;
  // The overlapping Gaussian halos keep the moving front soft rather than
  // making the glow jump from one character cell to the next.
  return Math.exp(-0.5 * (distance / 0.82) ** 2);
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
  const worded = Boolean(line.words?.length);
  const lineWave = !worded && line.endMs !== undefined;
  const words = worded
    ? line.words!
    : lineWave
      ? [{ text: line.text, startMs: line.startMs, endMs: line.endMs }]
      : [];
  const letters = graphemes(line.text);
  const weights = words.map((word) => Math.max(graphemes(word.text.trim()).length, 1));
  const totalWeight = Math.max(weights.reduce((sum, amount) => sum + amount, 0), letters.length, 1);
  let weightOffset = 0;
  const fractions = words.flatMap((word, wordIndex) => {
    const wordLetters = graphemes(word.text.trim());
    const count = Math.max(wordLetters.length, 1);
    const start = weightOffset / totalWeight;
    weightOffset += count;
    const end = wordIndex === words.length - 1 ? 1 : weightOffset / totalWeight;
    return wordLetters.map((_, letterIndex) => ({
      start: start + ((end - start) * letterIndex) / count,
      end: start + ((end - start) * (letterIndex + 1)) / count,
      wordIndex,
      letterIndex,
      letterCount: count,
    }));
  });

  // Timed word text can omit punctuation or spaces. Keep a continuous row-wide curve.
  while (fractions.length < letters.length) {
    const index = fractions.length;
    fractions.push({
      start: index / letters.length,
      end: (index + 1) / letters.length,
      wordIndex: Math.max(words.length - 1, 0),
      letterIndex: index,
      letterCount: letters.length,
    });
  }
  if (fractions.length > letters.length) fractions.length = letters.length;
  const characterCount = Math.max(letters.length, 1);
  const lineFractions = fractions.map((fraction, index) => ({
    ...fraction,
    start: index / characterCount,
    end: (index + 1) / characterCount,
  }));

  // The visible karaoke fill is one tube for the whole line. Line timing sets
  // the sweep duration; word timestamps never restart it at word edges.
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
    timeline,
    fractions: lineFractions,
    worded,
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
  const revealPosition = progress * (1 + softShare) - softShare;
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
    const edgeProgress = clamp((revealPosition - fraction.start) / Math.max(softShare, 1e-5) + 1, 0, 1);
    const lit = options.visibleKaraoke ? edgeProgress * edgeProgress * (3 - 2 * edgeProgress) : 0;
    const waveGlow = options.visibleKaraoke
      ? lyricsWaveGlowAtPosition(progress, fraction, characters.length)
      : 0;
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
      glow: waveGlow * options.tintOpacity,
      shadowRadius: Math.max(4, BASE_VERSE_SIZE * 0.14) * (quantizedFontSize / Math.max(options.baseSize, 1)),
    };
  });
}
