import { memo, useCallback, useEffect, useMemo, useRef, useState } from 'react';
import {
  Platform,
  PixelRatio,
  Pressable,
  ScrollView,
  StyleSheet,
  Text,
  View,
  type LayoutChangeEvent,
  type GestureResponderEvent,
  type NativeScrollEvent,
  type NativeSyntheticEvent,
  type ScrollViewInstance,
  type ViewStyle,
} from 'react-native';
import { BlurView } from 'expo-blur';

import { DEMO_DURATION_MS, DEMO_LYRICS } from './demo';
import {
  LYRICS_SCROLL,
  LYRICS_ROW,
  KaraokeTimeline,
  LiveClock,
  activeInstrumentalIndex,
  activeLineIndex,
  easeInOut,
  easeOutCubic,
  graphemes,
  instrumentalGapBefore,
  lineHasPassed,
  ownSungEnd,
  pacedWindows,
  paceLimit,
  primaryKaraokeOpacity,
  primaryKaraokeVisible,
  progressBetween,
  rampAt,
  springStep,
  wordEffects,
  type SpringState,
  type TimedLine,
  type TimedWord,
} from './engine';

const BASE_VERSE_SIZE = 27;
const ACTIVE_VERSE_GROWTH = 2;
const VERSE_LINE_HEIGHT = 1.25;
const VERSE_PADDING = 0.15;
const VERSE_SIDE_PADDING = 0.45;
const VERSE_GAP = 0.6;
const PIN = 0.3;
const LAG_TRAIL = 0.9;
const LAG_SHARE = 0.28;
const LAG_STAGGER = 0.35;
const LAG_LEAST = 0.05;
const LAG_STALL = 0.064;
const BLUR = 0.13;
const HAZE_EXPONENT = 0.45;
const CONTROL_MS = 110;
const BASE_MS = 200;
const KARAOKE_REVEAL = 1.2;
const LETTER_RISE = 0.07;
const SIZE_STEP = 0.125;

type SheetItem =
  | { kind: 'verse'; index: number; lineIndex: number; line: TimedLine }
  | { kind: 'break'; index: number; lineIndex: number; atMs: number; endMs: number };

type ActiveTransition = {
  activeLine?: number;
  departingLine?: number;
  changedAtMs: number;
};

type PreviewFrame = {
  positionMs: number;
  nowMs: number;
  scrollY: number;
  viewportHeight: number;
  layouts: Record<number, { y: number; height: number }>;
  drifts: Record<number, number>;
  pinned: boolean;
  activeLine?: number;
  activeBreak?: number;
  transition: ActiveTransition;
};

type LineData = {
  words: TimedWord[];
  windows: ReturnType<typeof pacedWindows>;
  timeline: KaraokeTimeline;
  fractions: { start: number; end: number; wordIndex: number; letterIndex: number; letterCount: number }[];
  worded: boolean;
  lineWave: boolean;
};

const FOREGROUND = '#f5f5f7';
const QUIET = FOREGROUND;
const QUIET_ALPHA = 0.56;

function clamp(value: number, low: number, high: number) {
  return Math.max(low, Math.min(high, value));
}

function quantize(value: number, step = SIZE_STEP) {
  return Math.round(value / step) * step;
}

function hexRgb(value: string) {
  const rgba = value.match(/^rgba?\(\s*(\d+)\s*,\s*(\d+)\s*,\s*(\d+)\s*(?:,\s*([\d.]+))?/i);
  if (rgba) {
    return { r: Number(rgba[1]), g: Number(rgba[2]), b: Number(rgba[3]), a: rgba[4] === undefined ? 1 : Number(rgba[4]) };
  }
  const raw = value.replace('#', '');
  const hex = raw.length === 3 ? raw.split('').map((part) => `${part}${part}`).join('') : raw;
  return {
    r: Number.parseInt(hex.slice(0, 2), 16),
    g: Number.parseInt(hex.slice(2, 4), 16),
    b: Number.parseInt(hex.slice(4, 6), 16),
    a: 1,
  };
}

function colorMix(from: string, to: string, share: number, forcedAlpha?: number) {
  const a = hexRgb(from);
  const b = hexRgb(to);
  const p = clamp(share, 0, 1);
  const channel = (left: number, right: number) => Math.round(left + (right - left) * p);
  const alpha = forcedAlpha ?? (a.a + (b.a - a.a) * p);
  return `rgba(${channel(a.r, b.r)}, ${channel(a.g, b.g)}, ${channel(a.b, b.b)}, ${clamp(alpha, 0, 1)})`;
}

function makeSheetItems(lines: TimedLine[]): SheetItem[] {
  const items: SheetItem[] = [];
  lines.forEach((line, index) => {
    const gap = instrumentalGapBefore(lines, index);
    if (gap >= 5_000) {
      items.push({
        kind: 'break',
        index: items.length,
        lineIndex: index,
        atMs: line.startMs - gap,
        endMs: line.startMs,
      });
    }
    items.push({ kind: 'verse', index: items.length, line, lineIndex: index });
  });
  return items;
}

function buildLineData(line: TimedLine, pace?: number): LineData {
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

  // Timed word text can omit punctuation or spaces. Place those characters between word spans
  // according to their reading position while keeping one continuous row-wide karaoke curve.
  while (fractions.length < letters.length) {
    const index = fractions.length;
    const start = index / letters.length;
    fractions.push({
      start,
      end: (index + 1) / letters.length,
      wordIndex: Math.max(words.length - 1, 0),
      letterIndex: index,
      letterCount: letters.length,
    });
  }
  if (fractions.length > letters.length) fractions.length = letters.length;

  const spans = words.map((_, index) => {
    const matching = fractions.filter((fraction) => fraction.wordIndex === index);
    return {
      start: matching[0]?.start ?? 0,
      end: matching[matching.length - 1]?.end ?? 0,
    };
  });
  const windows = pacedWindows(line.startMs, words, line.endMs, pace);
  return {
    words,
    windows,
    timeline: new KaraokeTimeline(
      words,
      spans,
      line.startMs,
      line.endMs,
      pace,
    ),
    fractions,
    worded,
    lineWave,
  };
}

function rowSoftness(top: number, viewportHeight: number) {
  const travel = top - viewportHeight * PIN;
  const reach = viewportHeight * (travel >= 0 ? 1 - PIN : PIN);
  return Math.pow(clamp(Math.abs(travel / Math.max(reach, 1)), 0, 1), HAZE_EXPONENT);
}

function lineShade(ended: boolean) {
  return colorMix(QUIET, QUIET, 0, QUIET_ALPHA * (ended ? 0.4 : 0.6));
}

function readsRightToLeft(text: string) {
  for (const character of text) {
    if (/[\u0590-\u08ff\ufb1d-\ufdff\ufe70-\ufeff]/u.test(character)) return true;
    if (/[A-Za-z\u00c0-\u02af\u0370-\u058f]/u.test(character)) return false;
  }
  return false;
}

function LyricText({
  line,
  data,
  positionMs,
  visibleKaraoke,
  baseTint,
  tintOpacity,
  baseSize,
  lineSettle,
  rightToLeft,
  alignRight,
  animateLetters = true,
}: {
  line: TimedLine;
  data: LineData;
  positionMs: number;
  visibleKaraoke: boolean;
  baseTint: string;
  tintOpacity: number;
  baseSize: number;
  lineSettle: number;
  rightToLeft: boolean;
  alignRight: boolean;
  animateLetters?: boolean;
}) {
  const chars = useMemo(() => graphemes(line.text), [line.text]);
  const progress = visibleKaraoke
    ? data.timeline.positionAt(positionMs)
    : 0;
  const softShare = KARAOKE_REVEAL / Math.max(chars.length * 0.52, 1);

  return (
    <Text
      accessibilityRole="text"
      accessibilityLabel={line.text}
      style={[
        styles.lyricText,
        {
          fontSize: baseSize,
          lineHeight: (BASE_VERSE_SIZE + ACTIVE_VERSE_GROWTH) * VERSE_LINE_HEIGHT,
          color: baseTint,
          writingDirection: rightToLeft ? 'rtl' : 'ltr',
          textAlign: alignRight ? 'right' : 'left',
        },
      ]}
    >
      {chars.map((character, index) => {
        const fraction = data.fractions[index] ?? {
          start: index / Math.max(chars.length, 1),
          end: (index + 1) / Math.max(chars.length, 1),
          wordIndex: 0,
          letterIndex: index,
          letterCount: chars.length,
        };
        const window = data.windows[fraction.wordIndex];
        const startMs = window?.startMs ?? line.startMs;
        const endMs = window?.endMs ?? line.endMs ?? line.startMs;
        const effects = animateLetters ? wordEffects(
          startMs,
          endMs,
          positionMs,
          fraction.letterIndex,
          fraction.letterCount,
        ) : { rise: 0, glow: 0, swell: 0 };
        const edgeProgress = clamp((progress - fraction.start) / Math.max(softShare, 1e-5) + 1, 0, 1);
        const lit = visibleKaraoke ? edgeProgress * edgeProgress * (3 - 2 * edgeProgress) : 0;
        const color = colorMix(baseTint, FOREGROUND, lit * tintOpacity);
        const estimatedWordWidth = fraction.letterCount * baseSize * 0.54;
        const swellRoom = index === chars.length - 1
          ? 1
          : Math.min((2 * baseSize) / Math.max(estimatedWordWidth, 1), 1);
        const grown = animateLetters && data.worded ? effects.swell * swellRoom : 0;
        const density = PixelRatio.get();
        const fontSize = quantize(baseSize * (1 + grown) * density, SIZE_STEP) / density;
        const glow = animateLetters && data.worded ? effects.glow : 0;
        const maxRise = Math.max(Math.round(BASE_VERSE_SIZE * LETTER_RISE * density), 1) / density;
        const riseSteps = Math.max(Math.ceil(maxRise * density / SIZE_STEP), 1);
        const riseShare = Math.round(effects.rise * riseSteps) / riseSteps;
        const rise = animateLetters && data.worded ? maxRise * riseShare * lineSettle : 0;
        const shadowRadius = Math.max(4, BASE_VERSE_SIZE * 0.14) * (fontSize / Math.max(baseSize, 1));

        return (
          <Text
            key={`${index}-${character}`}
            style={{
              color,
              fontSize,
              lineHeight: (BASE_VERSE_SIZE + ACTIVE_VERSE_GROWTH) * VERSE_LINE_HEIGHT,
              transform: [{ translateY: -rise }],
              textShadowColor: glow > 0 ? colorMix(FOREGROUND, FOREGROUND, 0, glow) : 'transparent',
              textShadowRadius: glow > 0 ? shadowRadius : 0,
              includeFontPadding: false,
            }}
          >
            {character}
          </Text>
        );
      })}
    </Text>
  );
}

type LyricRowProps = {
  item: SheetItem;
  data?: LineData;
  lineData: ReadonlyMap<string, LineData>;
  frame: PreviewFrame;
  viewportHeight: number;
  layoutY?: number;
  rowHeight?: number;
};

function rowIsActive(item: SheetItem, frame: PreviewFrame) {
  return item.kind === 'verse'
    ? frame.activeLine === item.lineIndex
    : frame.activeBreak === item.lineIndex;
}

function rowIsDeparting(item: SheetItem, frame: PreviewFrame) {
  return item.kind === 'verse'
    && frame.transition.departingLine === item.lineIndex
    && frame.activeLine !== item.lineIndex
    && frame.nowMs - frame.transition.changedAtMs < BASE_MS;
}

function LyricRowContent({
  item,
  data,
  lineData,
  frame,
  viewportHeight,
  layoutY,
  rowHeight,
}: LyricRowProps) {
  const line = item.kind === 'verse' ? item.line : undefined;
  const isActive = line ? frame.activeLine === item.lineIndex : frame.activeBreak === item.lineIndex;
  const departing = line && rowIsDeparting(item, frame);
  const activeTransition = line
    && frame.transition.activeLine === item.lineIndex
    && isActive
    && frame.nowMs - frame.transition.changedAtMs < BASE_MS;
  const shadeEnded = line ? (frame.activeLine !== undefined
    ? item.lineIndex < frame.activeLine || lineHasPassed(line, frame.positionMs)
    : lineHasPassed(line, frame.positionMs)) : false;
  const previousShade = lineShade(shadeEnded);
  const worded = Boolean(data?.worded);
  const lineWave = Boolean(data?.lineWave);
  const visibleKaraoke = Boolean(line && data && ((worded || lineWave)
    && primaryKaraokeVisible(line, isActive, frame.positionMs)));
  const activeTint = visibleKaraoke ? colorMix(QUIET, QUIET, 0, QUIET_ALPHA) : FOREGROUND;
  const transitionProgress = activeTransition || departing
    ? rampAt(frame.transition.changedAtMs, frame.nowMs, BASE_MS)
    : 1;
  const tint = isActive
    ? colorMix(previousShade, activeTint, transitionProgress)
    : previousShade;
  const targetSize = isActive ? BASE_VERSE_SIZE + ACTIVE_VERSE_GROWTH : BASE_VERSE_SIZE;
  const size = isActive
    ? quantize(BASE_VERSE_SIZE + (targetSize - BASE_VERSE_SIZE) * transitionProgress)
    : departing
      ? quantize(BASE_VERSE_SIZE + ACTIVE_VERSE_GROWTH * (1 - transitionProgress))
      : BASE_VERSE_SIZE;
  const sungEnd = line ? ownSungEnd(line) : undefined;
  const lineSettle = !line || isActive
    ? 1
    : Math.max(
      sungEnd === undefined
        ? 1
        : 1 - easeOutCubic(progressBetween(sungEnd, sungEnd + CONTROL_MS, frame.positionMs)),
      departing ? 1 - transitionProgress : 0,
    );
  const topOnScreen = (layoutY ?? 0) - frame.scrollY + (frame.drifts[item.index] ?? 0);
  const rowBoundsHeight = rowHeight ?? size * VERSE_LINE_HEIGHT;
  const outOfView = topOnScreen + rowBoundsHeight + BASE_VERSE_SIZE * BLUR < 0
    || topOnScreen - BASE_VERSE_SIZE * BLUR > viewportHeight;
  const softness = isActive || !frame.pinned || viewportHeight <= 0 || layoutY === undefined || outOfView
    ? 0
    : rowSoftness(topOnScreen, viewportHeight);
  const blurPixels = softness > 0
    ? Math.round((BASE_VERSE_SIZE * BLUR * softness) / 0.25) * 0.25
    : 0;
  const opacity = Math.round((1 - 0.3 * softness) * 255) / 255;
  const rowDrift = frame.drifts[item.index] ?? 0;

  if (item.kind === 'break') {
    const progress = progressBetween(item.atMs, item.endMs, frame.positionMs);
    const past = frame.positionMs >= item.endMs;
    return (
      <View
        style={[styles.breakRow, { paddingVertical: BASE_VERSE_SIZE * 0.45, transform: [{ translateY: rowDrift }] }]}
      >
        {['♪', '♪', '♪'].map((note, index) => {
          const noteProgress = clamp(progress * 3 - index, 0, 1);
          return (
            <Text
              key={`${item.index}-${index}`}
              style={{ color: past ? lineShade(true) : colorMix(QUIET, '#ff4e70', noteProgress, QUIET_ALPHA * 0.6), fontFamily: 'Inter', fontSize: BASE_VERSE_SIZE }}
            >
              {note}
            </Text>
          );
        })}
      </View>
    );
  }

  if (!line || !data) return null;

  const secondary = isActive || departing ? (line.secondary ?? []) : [];
  const laneMotion = activeTransition
    ? easeInOut(progressBetween(frame.transition.changedAtMs, frame.transition.changedAtMs + BASE_MS, frame.nowMs))
    : departing
      ? 1 - easeInOut(progressBetween(frame.transition.changedAtMs, frame.transition.changedAtMs + BASE_MS, frame.nowMs))
      : 1;
  const sizeForText = size;
  const rightToLeft = readsRightToLeft(line.text);
  const alignRight = line.voice === 'backing' ? !rightToLeft : rightToLeft;

  return (
    <View
      style={[
        styles.verseRow,
        {
          paddingHorizontal: BASE_VERSE_SIZE * VERSE_SIDE_PADDING,
          paddingVertical: BASE_VERSE_SIZE * VERSE_PADDING,
          marginBottom: BASE_VERSE_SIZE * VERSE_GAP,
          opacity,
          transform: [{ translateY: rowDrift }],
        },
      ]}
    >
      <View
        style={{
          width: `${(sizeForText / (BASE_VERSE_SIZE + ACTIVE_VERSE_GROWTH)) * 100}%`,
          minHeight: (BASE_VERSE_SIZE + ACTIVE_VERSE_GROWTH) * VERSE_LINE_HEIGHT,
          alignSelf: alignRight ? 'flex-end' : 'flex-start',
          overflow: 'visible',
        }}
      >
        <LyricText
          line={line}
          data={data}
          positionMs={frame.positionMs}
          visibleKaraoke={visibleKaraoke}
          baseTint={tint}
          tintOpacity={line ? primaryKaraokeOpacity(line, isActive, frame.positionMs) : 1}
          baseSize={sizeForText}
          lineSettle={lineSettle}
          rightToLeft={rightToLeft}
          alignRight={alignRight}
        />
      </View>
      {secondary.map((lane) => {
        const laneData = lineData.get(lane.id);
        if (!laneData) return null;
        const laneKaraoke = laneData.worded;
        const laneActive = frame.positionMs >= lane.startMs
          && (ownSungEnd(lane) === undefined || frame.positionMs < (ownSungEnd(lane) ?? 0));
        const laneEnded = frame.activeLine !== undefined
          ? item.lineIndex < frame.activeLine || lineHasPassed(lane, frame.positionMs)
          : lineHasPassed(lane, frame.positionMs);
        const laneTint = laneKaraoke
          ? colorMix(QUIET, QUIET, 0, QUIET_ALPHA)
          : laneActive
            ? FOREGROUND
            : lineShade(laneEnded);
        const laneRightToLeft = readsRightToLeft(lane.text);
        const laneSize = BASE_VERSE_SIZE * 0.525;
        const laneRows = Math.max(1, Math.ceil(graphemes(lane.text).length / 42));
        const romanizedRows = lane.romanized?.trim()
          ? Math.max(1, Math.ceil(graphemes(lane.romanized).length / 52))
          : 0;
        const laneRoom = (laneRows + romanizedRows) * (BASE_VERSE_SIZE + ACTIVE_VERSE_GROWTH) * VERSE_LINE_HEIGHT
          + (lane.romanized ? 4 : 0);
        return (
          <View
            key={lane.id}
            style={{
              width: '100%',
              alignItems: alignRight ? 'flex-end' : 'flex-start',
              marginTop: 4,
              maxHeight: laneRoom * laneMotion,
              overflow: 'hidden',
              opacity: laneMotion,
            }}
          >
            <LyricText
              line={lane}
              data={laneData}
              positionMs={frame.positionMs}
              visibleKaraoke={laneKaraoke}
              baseTint={laneTint}
              tintOpacity={primaryKaraokeOpacity(line, isActive, frame.positionMs)}
              baseSize={laneSize}
              lineSettle={1}
              rightToLeft={laneRightToLeft}
              alignRight={alignRight}
              animateLetters={false}
            />
            {lane.romanized?.trim() ? <Text style={styles.romanizedLane}>{lane.romanized}</Text> : null}
          </View>
        );
      })}
      {blurPixels > 0.3 ? (
        Platform.OS === 'web' ? (
          <View
            pointerEvents="none"
            style={[
              StyleSheet.absoluteFill,
              webBlur(blurPixels),
            ]}
          />
        ) : (
          <BlurView
            pointerEvents="none"
            tint="systemUltraThinMaterialDark"
            intensity={Math.min(100, blurPixels * 5)}
            blurMethod="dimezisBlurView"
            style={StyleSheet.absoluteFill}
          />
        )
      ) : null}
    </View>
  );
}

const LyricRow = memo(LyricRowContent, (previous, next) => {
  if (previous.item.index !== next.item.index || previous.item.kind !== next.item.kind) return false;
  if (previous.item.kind === 'verse' && next.item.kind === 'verse' && previous.item.line.id !== next.item.line.id) return false;
  if (previous.viewportHeight !== next.viewportHeight
    || previous.layoutY !== next.layoutY
    || previous.rowHeight !== next.rowHeight
    || previous.frame.scrollY !== next.frame.scrollY
    || previous.frame.drifts[previous.item.index] !== next.frame.drifts[next.item.index]
    || previous.frame.pinned !== next.frame.pinned) return false;

  const beforeActive = rowIsActive(previous.item, previous.frame);
  const afterActive = rowIsActive(next.item, next.frame);
  if (beforeActive !== afterActive) return false;
  const beforeDeparting = rowIsDeparting(previous.item, previous.frame);
  const afterDeparting = rowIsDeparting(next.item, next.frame);
  if (beforeDeparting !== afterDeparting) return false;

  if (previous.item.kind === 'break' && next.item.kind === 'break') {
    const beforePast = previous.frame.positionMs >= previous.item.endMs;
    const afterPast = next.frame.positionMs >= next.item.endMs;
    if (beforePast !== afterPast || (beforeActive && previous.frame.positionMs !== next.frame.positionMs)) return false;
    return true;
  }

  if (previous.item.kind !== 'verse' || next.item.kind !== 'verse' || !previous.data || !next.data) return false;
  const line = previous.item.line;
  const beforeEnded = previous.frame.activeLine !== undefined
    ? previous.item.lineIndex < previous.frame.activeLine || lineHasPassed(line, previous.frame.positionMs)
    : lineHasPassed(line, previous.frame.positionMs);
  const afterEnded = next.frame.activeLine !== undefined
    ? next.item.lineIndex < next.frame.activeLine || lineHasPassed(line, next.frame.positionMs)
    : lineHasPassed(line, next.frame.positionMs);
  const beforeKaraoke = (previous.data.worded || previous.data.lineWave)
    && primaryKaraokeVisible(line, beforeActive, previous.frame.positionMs);
  const afterKaraoke = (next.data.worded || next.data.lineWave)
    && primaryKaraokeVisible(line, afterActive, next.frame.positionMs);
  if (beforeEnded !== afterEnded || beforeKaraoke !== afterKaraoke) return false;

  let secondaryKaraoke = false;
  const visibleSecondary = (atMs: number, isActive: boolean) => (line.secondary ?? []).filter((lane) => {
    const end = ownSungEnd(lane);
    const visible = atMs >= lane.startMs - 150 && (end === undefined || atMs < end + CONTROL_MS);
    if (visible && isActive) {
      const laneData = previous.lineData.get(lane.id);
      secondaryKaraoke ||= Boolean(laneData && (laneData.worded || laneData.lineWave));
    }
    return visible;
  }).map((lane) => lane.id).join('|');
  if (visibleSecondary(previous.frame.positionMs, beforeActive) !== visibleSecondary(next.frame.positionMs, afterActive)) return false;
  if ((beforeKaraoke || afterKaraoke || secondaryKaraoke) && previous.frame.positionMs !== next.frame.positionMs) return false;

  if (beforeActive || beforeDeparting || afterDeparting) {
    const previousRamp = rampAt(previous.frame.transition.changedAtMs, previous.frame.nowMs, BASE_MS);
    const nextRamp = rampAt(next.frame.transition.changedAtMs, next.frame.nowMs, BASE_MS);
    if (previousRamp !== nextRamp) return false;
  }
  return true;
});

function webBlur(blurPixels: number): ViewStyle {
  const value = { backdropFilter: `blur(${blurPixels}px)`, WebkitBackdropFilter: `blur(${blurPixels}px)` };
  return value as unknown as ViewStyle;
}

export function LyricsPreview() {
  const items = useMemo(() => makeSheetItems(DEMO_LYRICS), []);
  const pace = useMemo(() => paceLimit(DEMO_LYRICS), []);
  const allLines = useMemo(() => DEMO_LYRICS.flatMap((line) => [line, ...(line.secondary ?? [])]), []);
  const lineData = useMemo(() => new Map(allLines.map((line) => [line.id, buildLineData(line, pace)])), [allLines, pace]);
  const lineItemIndexes = useMemo(() => {
    const indexes = new Map<number, number>();
    items.forEach((item) => {
      if (item.kind === 'verse') indexes.set(item.lineIndex, item.index);
    });
    return indexes;
  }, [items]);
  const breakItemIndexes = useMemo(() => {
    const indexes = new Map<number, number>();
    items.forEach((item) => {
      if (item.kind === 'break') indexes.set(item.lineIndex, item.index);
    });
    return indexes;
  }, [items]);

  const scrollRef = useRef<ScrollViewInstance | null>(null);
  const clockRef = useRef(new LiveClock());
  const runningRef = useRef(true);
  const scrollSpringRef = useRef<SpringState>({ position: 0, velocity: 0 });
  const scrollYRef = useRef(0);
  const scrollTargetRef = useRef(0);
  const layoutRef = useRef<Record<number, { y: number; height: number }>>({});
  const contentHeightRef = useRef(0);
  const viewportHeightRef = useRef(0);
  const manualUntilRef = useRef(0);
  const lastTickRef = useRef(0);
  const previousActiveRef = useRef<number | undefined>(undefined);
  const previousBreakRef = useRef<number | undefined>(undefined);
  const transitionRef = useRef<ActiveTransition>({ changedAtMs: 0 });
  const driftsRef = useRef(new Map<number, SpringState>());
  const pinnedRef = useRef(true);
  const [running, setRunning] = useState(true);
  const [frame, setFrame] = useState<PreviewFrame>({
    positionMs: 0,
    nowMs: 0,
    scrollY: 0,
    viewportHeight: 0,
    layouts: {},
    drifts: {},
    pinned: true,
    transition: { changedAtMs: 0 },
  });
  const [trackWidth, setTrackWidth] = useState(0);

  const nowSeconds = useCallback(() => performance.now() / 1_000, []);

  useEffect(() => {
    clockRef.current.resetAt(0, true, 1, nowSeconds());
    let request = 0;
    let lastPublished = 0;
    const tick = (nowMs: number) => {
      const now = nowSeconds();
      const dt = lastTickRef.current === 0
        ? 1 / 60
        : Math.min(Math.max((nowMs - lastTickRef.current) / 1_000, 0), LAG_STALL);
      lastTickRef.current = nowMs;
      let positionMs = clockRef.current.positionAt(now) * 1_000;
      if (positionMs >= DEMO_DURATION_MS && runningRef.current) {
        positionMs = DEMO_DURATION_MS;
        clockRef.current.resetAt(DEMO_DURATION_MS / 1_000, false, 1, now);
        runningRef.current = false;
        setRunning(false);
      }

      const activeBreak = activeInstrumentalIndex(DEMO_LYRICS, positionMs);
      const activeLine = activeBreak === undefined ? activeLineIndex(DEMO_LYRICS, positionMs) : undefined;
      if (activeLine !== previousActiveRef.current || activeBreak !== previousBreakRef.current) {
        transitionRef.current = {
          activeLine,
          departingLine: previousActiveRef.current,
          changedAtMs: nowMs,
        };
        previousActiveRef.current = activeLine;
        previousBreakRef.current = activeBreak;
      }

      let pinned = pinnedRef.current;
      if (!pinned && nowMs >= manualUntilRef.current) {
        pinned = true;
        pinnedRef.current = true;
      }

      const viewportHeight = viewportHeightRef.current;
      const activeItem = activeBreak !== undefined
        ? breakItemIndexes.get(activeBreak)
        : activeLine === undefined
          ? undefined
          : lineItemIndexes.get(activeLine);
      if (pinned && viewportHeight > 0 && activeItem !== undefined) {
        const layout = layoutRef.current[activeItem];
        if (layout) {
          scrollTargetRef.current = clamp(
            layout.y - viewportHeight * PIN,
            0,
            Math.max(contentHeightRef.current - viewportHeight, 0),
          );
        }
      }

      let scrollY = scrollYRef.current;
      if (pinned) {
        const before = scrollSpringRef.current.position;
        scrollSpringRef.current = springStep(LYRICS_SCROLL, scrollSpringRef.current, scrollTargetRef.current, dt);
        scrollY = clamp(
          scrollSpringRef.current.position,
          0,
          Math.max(contentHeightRef.current - viewportHeight, 0),
        );
        scrollSpringRef.current.position = scrollY;
        const scrollStep = scrollY - before;
        const most = Math.min(BASE_VERSE_SIZE * 24, viewportHeight * LAG_SHARE);
        if (Math.abs(scrollStep) > 0.001 && viewportHeight > 0) {
          items.forEach((item) => {
            const row = layoutRef.current[item.index];
            if (!row) return;
            const top = row.y - scrollY + (driftsRef.current.get(item.index)?.position ?? 0);
            const along = clamp(top / viewportHeight, 0, 1);
            const stagger = scrollStep > 0 ? along : 1 - along;
            const frequency = 1 - LAG_STAGGER * stagger;
            const spring = {
              stiffness: LYRICS_ROW.stiffness * frequency * frequency,
              damping: LYRICS_ROW.damping * frequency,
              mass: LYRICS_ROW.mass,
            };
            const state = driftsRef.current.get(item.index) ?? { position: 0, velocity: 0 };
            state.position = clamp(state.position - scrollStep * (LAG_TRAIL * stagger), -most, most);
            const moved = springStep(spring, state, 0, dt);
            if (Math.abs(moved.position) < LAG_LEAST && Math.abs(moved.velocity) < LAG_LEAST) {
              driftsRef.current.delete(item.index);
            } else {
              driftsRef.current.set(item.index, moved);
            }
          });
        } else {
          driftsRef.current.forEach((state, index) => {
            const row = layoutRef.current[index];
            const top = row ? row.y - scrollY + state.position : 0;
            const along = row && viewportHeight > 0 ? clamp(top / viewportHeight, 0, 1) : 0;
            const spring = {
              stiffness: LYRICS_ROW.stiffness * (1 - LAG_STAGGER * along) ** 2,
              damping: LYRICS_ROW.damping * (1 - LAG_STAGGER * along),
              mass: LYRICS_ROW.mass,
            };
            const moved = springStep(spring, state, 0, dt);
            if (Math.abs(moved.position) < LAG_LEAST && Math.abs(moved.velocity) < LAG_LEAST) driftsRef.current.delete(index);
            else driftsRef.current.set(index, moved);
          });
        }
        if (Math.abs(scrollY - scrollYRef.current) > 0.1) {
          scrollYRef.current = scrollY;
          scrollRef.current?.scrollTo({ y: scrollY, animated: false });
        }
      }
      if (nowMs - lastPublished >= 1_000 / 45) {
        lastPublished = nowMs;
        const drifts = Object.fromEntries(
          Array.from(driftsRef.current, ([index, state]) => [index, state.position]),
        );
        setFrame({
          positionMs,
          nowMs,
          scrollY,
          viewportHeight,
          layouts: { ...layoutRef.current },
          drifts,
          pinned,
          activeLine,
          activeBreak,
          transition: { ...transitionRef.current },
        });
      }
      request = requestAnimationFrame(tick);
    };
    request = requestAnimationFrame(tick);
    return () => cancelAnimationFrame(request);
  }, [breakItemIndexes, items, lineItemIndexes, nowSeconds]);

  const onViewportLayout = (event: LayoutChangeEvent) => {
    viewportHeightRef.current = event.nativeEvent.layout.height;
  };

  const onContentSizeChange = (_width: number, height: number) => {
    contentHeightRef.current = height;
  };

  const onScroll = (event: NativeSyntheticEvent<NativeScrollEvent>) => {
    const next = event.nativeEvent.contentOffset.y;
    scrollYRef.current = next;
    if (Math.abs(next - scrollSpringRef.current.position) > 2) {
      pinnedRef.current = false;
      manualUntilRef.current = performance.now() + 4_000;
      scrollSpringRef.current = { position: next, velocity: 0 };
      setFrame((previous) => ({ ...previous, pinned: false, scrollY: next }));
    }
  };

  const recordItemLayout = (index: number, event: LayoutChangeEvent) => {
    const { y, height } = event.nativeEvent.layout;
    const previous = layoutRef.current[index];
    if (!previous || Math.abs(previous.y - y) > 0.5 || Math.abs(previous.height - height) > 0.5) {
      layoutRef.current[index] = { y, height };
    }
  };

  const togglePlayback = () => {
    const now = nowSeconds();
    if (running) {
      const position = clockRef.current.positionAt(now);
      clockRef.current.resetAt(position, false, 1, now);
      runningRef.current = false;
      setRunning(false);
    } else {
      const position = frame.positionMs / 1_000;
      clockRef.current.resetAt(position, true, 1, now);
      runningRef.current = true;
      setRunning(true);
    }
  };

  const seekTo = (positionMs: number) => {
    const bounded = clamp(positionMs, 0, DEMO_DURATION_MS);
    clockRef.current.resetAt(bounded / 1_000, runningRef.current, 1, nowSeconds());
    setFrame((previous) => ({ ...previous, positionMs: bounded, nowMs: performance.now() }));
  };

  const onSeekPress = (event: GestureResponderEvent) => {
    if (trackWidth <= 0) return;
    seekTo((event.nativeEvent.locationX / trackWidth) * DEMO_DURATION_MS);
  };

  const followLyrics = () => {
    manualUntilRef.current = 0;
    pinnedRef.current = true;
    setFrame((previous) => ({ ...previous, pinned: true }));
  };

  const elapsed = Math.floor(frame.positionMs / 1_000);
  const remaining = Math.max(0, Math.floor((DEMO_DURATION_MS - frame.positionMs) / 1_000));
  const elapsedLabel = `${Math.floor(elapsed / 60)}:${String(elapsed % 60).padStart(2, '0')}`;
  const remainingLabel = `-${Math.floor(remaining / 60)}:${String(remaining % 60).padStart(2, '0')}`;
  const fillWidth = `${clamp(frame.positionMs / DEMO_DURATION_MS, 0, 1) * 100}%` as `${number}%`;

  return (
    <View style={styles.screen}>
      <View style={styles.topHeader}>
        <View style={styles.headerIdentity}>
          <Text style={styles.eyebrow}>NOW PLAYING</Text>
          <Text style={styles.screenTitle}>Lyrics</Text>
        </View>
        <View style={styles.headerTrack}>
          <Text numberOfLines={1} style={styles.trackTitle}>A quiet road beneath the evening sky</Text>
          <Text style={styles.trackArtist}>Music · Demo</Text>
        </View>
      </View>

      <View style={styles.sheetHeader}>
        <Text style={styles.sheetLabel}>LYRICS</Text>
        {!frame.pinned ? (
          <Pressable accessibilityRole="button" onPress={followLyrics} style={styles.followButton}>
            <Text style={styles.followButtonText}>Follow lyrics</Text>
          </Pressable>
        ) : null}
      </View>

      <View style={styles.lyricsViewport} onLayout={onViewportLayout}>
        <ScrollView
          ref={scrollRef}
          onContentSizeChange={onContentSizeChange}
          onScroll={onScroll}
          scrollEventThrottle={16}
          showsVerticalScrollIndicator={false}
          contentContainerStyle={styles.lyricsContent}
        >
          {items.map((item) => {
            const line = item.kind === 'verse' ? item.line : undefined;
            const data = line ? lineData.get(line.id) : undefined;
            const bounds = frame.layouts[item.index];
            return (
              <View key={`${item.kind}-${item.kind === 'verse' ? item.line.id : item.lineIndex}`} onLayout={(event) => recordItemLayout(item.index, event)}>
                <LyricRow
                  item={item}
                  data={data}
                  lineData={lineData}
                  frame={frame}
                  viewportHeight={frame.viewportHeight}
                  layoutY={bounds?.y}
                  rowHeight={bounds?.height}
                />
              </View>
            );
          })}
          <Text style={styles.lyricsCredit}>Lyrics source · Demo</Text>
          <View style={{ height: 48 }} />
        </ScrollView>
      </View>

      <View style={styles.playerBar}>
        <View style={styles.timeLabels}>
          <Text style={styles.timeLabel}>{elapsedLabel}</Text>
          <Text style={styles.timeLabel}>{remainingLabel}</Text>
        </View>
        <Pressable
          accessibilityRole="adjustable"
          accessibilityLabel="Seek through demo song"
          onLayout={(event) => setTrackWidth(event.nativeEvent.layout.width)}
          onPress={onSeekPress}
          style={styles.seekTrack}
        >
          <View style={[styles.seekFill, { width: fillWidth }]} />
        </Pressable>
        <View style={styles.controls}>
          <Pressable accessibilityRole="button" onPress={() => seekTo(frame.positionMs - 10_000)} style={styles.smallControl}>
            <Text style={styles.skipGlyph}>‹‹</Text>
          </Pressable>
          <Pressable accessibilityRole="button" accessibilityLabel={running ? 'Pause preview' : 'Play preview'} onPress={togglePlayback} style={styles.playButton}>
            <Text style={styles.playGlyph}>{running ? 'Ⅱ' : '▶'}</Text>
          </Pressable>
          <Pressable accessibilityRole="button" onPress={() => seekTo(frame.positionMs + 10_000)} style={styles.smallControl}>
            <Text style={styles.skipGlyph}>››</Text>
          </Pressable>
        </View>
        <Text style={styles.transportHint}>Timing, easing, row spring and karaoke math · preview transport</Text>
      </View>
    </View>
  );
}

const styles = StyleSheet.create({
  screen: {
    flex: 1,
    backgroundColor: '#080809',
    paddingTop: Platform.OS === 'web' ? 28 : 14,
    paddingHorizontal: 30,
  },
  topHeader: {
    minHeight: 88,
    flexDirection: 'row',
    justifyContent: 'space-between',
    alignItems: 'center',
    gap: 20,
  },
  headerIdentity: { gap: 4 },
  eyebrow: { color: '#8c8c94', fontFamily: 'Inter', fontSize: 10, fontWeight: '700', letterSpacing: 1.8 },
  screenTitle: { color: '#f5f5f7', fontFamily: 'Inter', fontSize: 26, fontWeight: '700', letterSpacing: -0.5 },
  headerTrack: { flex: 1, alignItems: 'flex-end', minWidth: 0 },
  trackTitle: { color: '#eeeeef', fontFamily: 'Inter', fontSize: 14, fontWeight: '600', maxWidth: '100%' },
  trackArtist: { color: '#85858d', fontFamily: 'Inter', fontSize: 12, marginTop: 4 },
  sheetHeader: {
    flexDirection: 'row',
    justifyContent: 'space-between',
    alignItems: 'center',
    height: 34,
    marginBottom: 8,
  },
  sheetLabel: { color: '#77777e', fontFamily: 'Inter', fontSize: 11, fontWeight: '700', letterSpacing: 1.6 },
  followButton: { backgroundColor: '#202024', borderRadius: 18, paddingHorizontal: 13, paddingVertical: 7 },
  followButtonText: { color: '#eeeeef', fontFamily: 'Inter', fontSize: 12, fontWeight: '600' },
  lyricsViewport: { flex: 1, overflow: 'visible' },
  lyricsContent: { paddingTop: 20, paddingBottom: 30, overflow: 'visible' },
  verseRow: { position: 'relative', overflow: 'visible' },
  lyricText: { fontFamily: 'Inter', fontWeight: '600', includeFontPadding: false },
  romanizedLane: {
    color: 'rgba(245,245,247,0.68)',
    fontFamily: 'Inter',
    fontSize: BASE_VERSE_SIZE * 0.525,
    fontWeight: '600',
    lineHeight: (BASE_VERSE_SIZE + ACTIVE_VERSE_GROWTH) * VERSE_LINE_HEIGHT,
    marginTop: 4,
  },
  breakRow: { flexDirection: 'row', alignItems: 'center', gap: 12, paddingHorizontal: BASE_VERSE_SIZE * VERSE_SIDE_PADDING },
  lyricsCredit: { color: '#66666d', fontFamily: 'Inter', fontSize: 11, paddingHorizontal: BASE_VERSE_SIZE * VERSE_SIDE_PADDING, paddingTop: 22 },
  playerBar: { paddingTop: 16, paddingBottom: Platform.OS === 'web' ? 20 : 28, borderTopWidth: StyleSheet.hairlineWidth, borderTopColor: '#242428' },
  timeLabels: { flexDirection: 'row', justifyContent: 'space-between', marginBottom: 9 },
  timeLabel: { color: '#8b8b92', fontFamily: 'Inter', fontSize: 11, fontVariant: ['tabular-nums'] },
  seekTrack: { height: 4, borderRadius: 3, backgroundColor: '#37373d', overflow: 'hidden' },
  seekFill: { height: '100%', backgroundColor: '#f3f3f5', borderRadius: 3 },
  controls: { height: 60, flexDirection: 'row', justifyContent: 'center', alignItems: 'center', gap: 25 },
  smallControl: { width: 42, height: 42, alignItems: 'center', justifyContent: 'center' },
  skipGlyph: { color: '#d7d7da', fontFamily: 'Inter', fontSize: 23, fontWeight: '500', letterSpacing: -4 },
  playButton: { width: 44, height: 44, borderRadius: 22, backgroundColor: '#26262b', alignItems: 'center', justifyContent: 'center' },
  playGlyph: { color: '#fff', fontFamily: 'Inter', fontSize: 19, fontWeight: '700' },
  transportHint: { textAlign: 'center', color: '#55555d', fontFamily: 'Inter', fontSize: 10, marginTop: 5 },
});
