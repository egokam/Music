/* Reanimated scroll handlers update a shared value on the UI thread by design. */
/* eslint-disable react-hooks/immutability */

import React, { useCallback, useEffect, useMemo, useRef } from 'react';
import { Linking, ScrollView, Text, TouchableOpacity, View } from 'react-native';
import MaskedView from '@react-native-masked-view/masked-view';
import { LinearGradient } from 'expo-linear-gradient';
import { Gesture, GestureDetector, type NativeGesture } from 'react-native-gesture-handler';
import { scheduleOnRN } from 'react-native-worklets';
import Animated, {
  Easing,
  cancelAnimation,
  interpolate,
  interpolateColor,
  scrollTo,
  useAnimatedRef,
  useAnimatedReaction,
  useAnimatedScrollHandler,
  useAnimatedStyle,
  useDerivedValue,
  useSharedValue,
  withDelay,
  withSpring,
  withTiming,
  type SharedValue,
} from 'react-native-reanimated';
import { KaraokeTimeline, PlaybackClock, mobilePaceLimit } from '@musiqapp/lyrics-engine';
import type { LyricsAttribution, LyricLine, LyricVoice, LyricWord } from '../../types';
import { readPlayerPlaybackSeekRevision, usePlayerPlaybackStatus } from '../../services/PlayerStatusStore';

type PlayerLyricsProps = {
  trackId: string;
  lyrics: LyricLine[];
  pauseAutoScroll: SharedValue<boolean>;
  viewportHeight: number;
  scrollGesture: NativeGesture;
  scrollOffset: SharedValue<number>;
  onSeek: (seconds: number) => void;
  lyricsAttribution?: LyricsAttribution;
  lyricsSource?: string;
  lyricsFileUri?: string;
  lineSyncedWordWaveEnabled: boolean;
  lyricCascadeEnabled: boolean;
  lyricCascadeStrength: number;
  activeWordMagnificationEnabled: boolean;
  activeWordMagnificationStrength: number;
};

type PlayerLyricsListProps = PlayerLyricsProps & {
  activeLineIndex: number;
  currentTimeMs: number;
  durationMs: number;
};

type LyricLineItemProps = {
  line: LyricLine;
  index: number;
  active: boolean;
  activeLineIndex: number;
  activeLinePosition: SharedValue<number>;
  scrollPosition: SharedValue<number>;
  scrollTarget: SharedValue<number>;
  scrollCascadeEnabled: SharedValue<boolean>;
  scrollOffset: SharedValue<number>;
  viewportHeight: number;
  currentTimeMs: number;
  lineEndTimeMs: number | null;
  karaokePace: number | undefined;
  lineSyncedWordWaveEnabled: boolean;
  lyricCascadeEnabled: boolean;
  lyricCascadeStrength: number;
  activeWordMagnificationEnabled: boolean;
  activeWordMagnificationStrength: number;
  onSeek: (seconds: number) => void;
  onLineLayout: (index: number, y: number, height: number) => void;
};

const LYRIC_FONT_SIZE = 22;
const LYRIC_ACTIVE_COLOR = '#FA5265';
const LYRIC_CLOCK_SAMPLE_INTERVAL_MS = 1000 / 45;
const LYRIC_GAP_ELLIPSIS_THRESHOLD_MS = 2_000;
const LYRIC_ACTIVE_HANDOFF_MS = 200;
const LYRIC_ACTIVE_HANDOFF_MIN_MS = 60;
const LYRIC_ACTIVE_FOCUS_WIDTH = 0.55;
const LYRIC_SCROLL_ANCHOR = 0.38;
const LYRIC_SCROLL_SPRING = { stiffness: 170, damping: 23, mass: 1 };
const LYRIC_ROW_SPRING = { stiffness: 210, damping: 22, mass: 1 };
const LYRIC_ROW_STAGGER = 35;
const LYRIC_ROW_STAGGER_MAX = 140;
const LYRIC_ROW_LAG = 0.28;
const wordEndTime = (words: LyricWord[], index: number, fallbackEndTimeMs: number | null) =>
  words[index].endTimeMs ?? words[index + 1]?.startTimeMs ?? fallbackEndTimeMs;

const lyricHandoffDuration = (lineStartTimeMs: number | null, lineEndTimeMs: number | null) => {
  if (lineStartTimeMs === null || lineEndTimeMs === null || lineEndTimeMs <= lineStartTimeMs) {
    return LYRIC_ACTIVE_HANDOFF_MS;
  }
  return Math.min(
    LYRIC_ACTIVE_HANDOFF_MS,
    Math.max(LYRIC_ACTIVE_HANDOFF_MIN_MS, (lineEndTimeMs - lineStartTimeMs) * 0.25),
  );
};

const explicitLyricEndTime = (line: LyricLine) => {
  const endTimes = [line.endTimeMs];
  const addWordEndTimes = (words?: LyricWord[]) => words?.forEach((word) => {
    endTimes.push(word.endTimeMs);
    word.syllables?.forEach((syllable) => endTimes.push(syllable.endTimeMs));
  });
  addWordEndTimes(line.words);
  line.background?.forEach((voice) => addWordEndTimes(voice.words));

  const validEndTimes = endTimes.filter((time): time is number => typeof time === 'number' && Number.isFinite(time));
  return validEndTimes.length ? Math.max(...validEndTimes) : null;
};

const createEllipsisLine = (startTimeMs: number, endTimeMs: number): LyricLine => ({
  timeMs: startTimeMs,
  endTimeMs,
  text: '. . .',
});

const lyricStorageLabel = (source?: string, lyricsFileUri?: string) => {
  if (source?.startsWith('embedded_')) return 'Lyrics source · Embedded';
  if (lyricsFileUri || source?.startsWith('local_')) return 'Lyrics source · Sidecar';
  return undefined;
};

const createDisplayLyrics = (lyrics: LyricLine[], durationMs: number) => {
  const timedLines = lyrics
    .map((line, index) => ({ line, index }))
    .filter(({ line }) => line.text.trim().length > 0 && line.timeMs !== null)
    .sort((first, second) => first.line.timeMs! - second.line.timeMs! || first.index - second.index);
  const ellipsesAfterIndex = new Map<number, LyricLine>();
  const firstTimedLine = timedLines[0]?.line;
  const leadingEllipsis = firstTimedLine?.timeMs !== null && firstTimedLine?.timeMs !== undefined
    && firstTimedLine.timeMs > 1_000
    ? createEllipsisLine(0, firstTimedLine.timeMs)
    : null;

  for (let index = 0; index < timedLines.length - 1; index += 1) {
    const current = timedLines[index];
    const next = timedLines[index + 1];
    const explicitEndTimeMs = explicitLyricEndTime(current.line);
    if (explicitEndTimeMs === null || current.line.timeMs === null || next.line.timeMs === null) continue;

    const gapStartTimeMs = Math.max(current.line.timeMs, explicitEndTimeMs);
    if (next.line.timeMs - gapStartTimeMs <= LYRIC_GAP_ELLIPSIS_THRESHOLD_MS) continue;
    ellipsesAfterIndex.set(current.index, createEllipsisLine(gapStartTimeMs, next.line.timeMs));
  }

  const lastTimedLine = timedLines[timedLines.length - 1]?.line;
  const lastLineEndTimeMs = lastTimedLine ? explicitLyricEndTime(lastTimedLine) : null;
  const trailingEllipsis = lastTimedLine?.timeMs !== null && lastTimedLine?.timeMs !== undefined
    && lastLineEndTimeMs !== null
    && durationMs - Math.max(lastTimedLine.timeMs, lastLineEndTimeMs) > LYRIC_GAP_ELLIPSIS_THRESHOLD_MS
    ? createEllipsisLine(Math.max(lastTimedLine.timeMs, lastLineEndTimeMs), durationMs)
    : null;

  return [
    ...(leadingEllipsis ? [leadingEllipsis] : []),
    ...lyrics.flatMap((line, index) => [line, ...(ellipsesAfterIndex.has(index) ? [ellipsesAfterIndex.get(index)!] : [])]),
    ...(trailingEllipsis ? [trailingEllipsis] : []),
  ];
};

type LyricWordSpan = { start: number; end: number };

const splitLyricGraphemes = (text: string) => {
  const codePoints = Array.from(text);
  const graphemes: string[] = [];
  const isGraphemeExtender = /[\p{M}\uFE00-\uFE0F\u{E0100}-\u{E01EF}\u{1F3FB}-\u{1F3FF}]/u;

  codePoints.forEach((character) => {
    const previousIndex = graphemes.length - 1;
    const joinsPrevious = previousIndex >= 0 && (
      isGraphemeExtender.test(character)
      || character === '\u200D'
      || graphemes[previousIndex].endsWith('\u200D')
    );

    if (joinsPrevious) graphemes[previousIndex] += character;
    else graphemes.push(character);
  });

  return graphemes;
};

const getLyricWordSpans = (words: LyricWord[]): LyricWordSpan[] => {
  const gap = 0.8;
  const widths = words.map((word) => Math.max(1, splitLyricGraphemes(word.text.trim()).length));
  const totalWidth = widths.reduce((total, width) => total + width, 0) + gap * Math.max(0, words.length - 1);
  let cursor = 0;

  return widths.map((width) => {
    const span = { start: cursor / totalWidth, end: (cursor + width) / totalWidth };
    cursor += width + gap;
    return span;
  });
};

const getLyricCharacterSpans = (text: string, wordSpan: LyricWordSpan) => {
  const characters = splitLyricGraphemes(text);
  const wordWidth = wordSpan.end - wordSpan.start;

  return characters.map((character, index) => ({
    character,
    span: {
      start: wordSpan.start + wordWidth * (index / characters.length),
      end: wordSpan.start + wordWidth * ((index + 1) / characters.length),
    },
  }));
};

const createLineWaveWords = (text: string, lineStartTimeMs: number, lineEndTimeMs: number | null) => {
  if (!text.trim() || lineEndTimeMs === null || lineEndTimeMs <= lineStartTimeMs) return [];

  // PcVersion times an unworded line as one lyric object. Keep that same full
  // interval here; the shared Rust timeline then advances the fill across the
  // rendered line instead of restarting its timing at each synthetic word.
  return [{ text, startTimeMs: lineStartTimeMs, endTimeMs: lineEndTimeMs }];
};

const createTimedWords = (words: LyricWord[]) => words.map((word) => ({
  startMs: word.startTimeMs ?? undefined,
  endMs: word.endTimeMs ?? undefined,
  letters: Math.max(1, Array.from(word.text.trim()).length),
}));

const WaveLyricCharacter = ({
  character,
  span,
  wavePosition,
  waveActivation,
  highlightEnabled,
  hidden = false,
}: {
  character: string;
  span: LyricWordSpan;
  wavePosition: SharedValue<number>;
  waveActivation?: SharedValue<number>;
  highlightEnabled: boolean;
  hidden?: boolean;
}) => {
  const waveTextStyle = useAnimatedStyle(() => {
    if (hidden) {
      return {
        color: 'transparent',
        textShadowColor: 'transparent',
        textShadowRadius: 0,
      };
    }
    if (!highlightEnabled) {
      return {
        color: '#FFFFFF',
        textShadowColor: 'transparent',
        textShadowRadius: 0,
      };
    }

    const edge = wavePosition.value;
    const activation = waveActivation?.value ?? 1;
    const width = Math.max(0.001, span.end - span.start);
    const center = (span.start + span.end) / 2;
    const fadeWidth = Math.max(0.018, width * 2.2);
    const fillPosition = Math.max(0, Math.min(1, 0.5 + (edge - center) / fadeWidth));
    const fill = fillPosition * fillPosition * (3 - 2 * fillPosition);
    const fillStrength = fill * activation;
    const glowDistance = Math.abs(edge - center);
    const glowRadius = Math.max(0.012, width * 1.25);
    const glow = Math.exp(-0.5 * Math.pow(glowDistance / glowRadius, 2)) * activation;
    const baseAlpha = 1 - activation * 0.66;

    return {
      color: interpolateColor(
        fillStrength,
        [0, 1],
        [`rgba(255,255,255,${baseAlpha})`, '#FFFFFF'],
      ),
      textShadowColor: interpolateColor(
        glow,
        [0, 1],
        ['rgba(250,82,101,0)', 'rgba(228, 212, 214, 0.62)'],
      ),
      textShadowOffset: { width: 0, height: 0 },
      textShadowRadius: interpolate(glow, [0, 1], [0, 10]),
    };
  }, [hidden, highlightEnabled]);

  return <Animated.Text style={waveTextStyle}>{character}</Animated.Text>;
};

const WaveLyricWord = ({
  text,
  span,
  wavePosition,
  color,
  fontSize,
  waveActivation,
  highlightEnabled,
  magnificationEnabled,
  magnificationStrength,
  spaceBefore,
  hidden = false,
}: {
  text: string;
  span: LyricWordSpan;
  wavePosition: SharedValue<number>;
  color: string;
  fontSize: number;
  waveActivation?: SharedValue<number>;
  highlightEnabled: boolean;
  magnificationEnabled: boolean;
  magnificationStrength: number;
  spaceBefore: boolean;
  hidden?: boolean;
}) => {
  const characterSpans = useMemo(() => getLyricCharacterSpans(text, span), [span, text]);
  const magnificationStyle = useAnimatedStyle(() => {
    if (!magnificationEnabled || hidden) return { transform: [{ translateY: 0 }, { scale: 1 }] };

    const wordWidth = Math.max(0.001, span.end - span.start);
    const progress = Math.max(0, Math.min(1, (wavePosition.value - span.start) / wordWidth));
    // Start lifting the next word shortly before the wave reaches it, then
    // let the previous word settle just after the boundary. That overlap
    // keeps the handoff continuous instead of popping at word edges.
    const rampIn = Math.max(0, Math.min(1, (progress + 0.18) / 0.18));
    const rampOut = 1 - Math.max(0, Math.min(1, (progress - 1) / 0.18));
    const ease = (value: number) => value * value * (3 - 2 * value);
    const pulse = ease(rampIn) * ease(rampOut);
    const amount = pulse * (waveActivation?.value ?? 1) * Math.max(0, Math.min(100, magnificationStrength)) / 100;

    return {
      transform: [
        { translateY: -4 * amount },
        { scale: 1 + 0.06 * amount },
      ],
    };
  }, [hidden, magnificationEnabled, magnificationStrength, span.end, span.start, waveActivation, wavePosition]);

  return (
    <Animated.View
      style={[{ marginLeft: spaceBefore ? 6 : 0 }, magnificationStyle]}
    >
      <Animated.Text style={{ color, fontSize, lineHeight: 32, fontWeight: '700' }}>
        {characterSpans.map(({ character, span: characterSpan }, index) => (
          <WaveLyricCharacter
            key={`character-${index}`}
            character={character}
            span={characterSpan}
            wavePosition={wavePosition}
            waveActivation={waveActivation}
            highlightEnabled={highlightEnabled}
            hidden={hidden}
          />
        ))}
      </Animated.Text>
    </Animated.View>
  );
};

const lyricWordColor = (
  word: LyricWord,
  currentTimeMs: number,
  active: boolean,
  quiet: boolean,
  endTimeMs: number | null,
) => {
  if (!active) return '#FFFFFF';
  if (word.startTimeMs === null) return '#FFFFFF';
  if (currentTimeMs < word.startTimeMs) return quiet ? 'rgba(255,255,255,0.36)' : 'rgba(255,255,255,0.34)';
  if (endTimeMs !== null && currentTimeMs >= endTimeMs) return quiet ? 'rgba(255,255,255,0.82)' : '#FFFFFF';
  return quiet ? 'rgba(255,255,255,0.88)' : LYRIC_ACTIVE_COLOR;
};

const renderVoiceWords = (
  words: LyricWord[],
  text: string,
  currentTimeMs: number,
  active: boolean,
  quiet: boolean,
  fallbackEndTimeMs: number | null = null,
  fontSize = LYRIC_FONT_SIZE,
) => {
  if (!words.length) return text;
  if (!words.some((word) => word.startTimeMs !== null)) return text;

  return words.map((word, wordIndex) => {
    const hasSyllableTiming = word.syllables?.some((syllable) => syllable.startTimeMs !== null);
    const endTimeMs = wordEndTime(words, wordIndex, fallbackEndTimeMs);
    const wordColor = lyricWordColor(word, currentTimeMs, active, quiet, endTimeMs);
    const activeSyllableIndex = hasSyllableTiming && active
      ? word.syllables!.findIndex((syllable, syllableIndex) => {
          if (syllable.startTimeMs === null || currentTimeMs < syllable.startTimeMs) return false;
          const syllableEnd = syllable.endTimeMs
            ?? word.syllables![syllableIndex + 1]?.startTimeMs
            ?? endTimeMs;
          return syllableEnd === null || currentTimeMs < syllableEnd;
        })
      : -1;
    const contents = hasSyllableTiming
      ? word.syllables!.map((syllable, syllableIndex) => {
          const color = !active
            ? wordColor
            : syllableIndex === activeSyllableIndex
              ? (quiet ? 'rgba(255,255,255,0.92)' : LYRIC_ACTIVE_COLOR)
              : activeSyllableIndex >= 0 && syllableIndex < activeSyllableIndex
                ? '#FFFFFF'
                : activeSyllableIndex < 0 && syllable.startTimeMs !== null && currentTimeMs >= syllable.startTimeMs
                  ? '#FFFFFF'
              : quiet
                ? 'rgba(255,255,255,0.36)'
                : 'rgba(255,255,255,0.34)';
          return (
            <Text
              key={`syllable-${wordIndex}-${syllableIndex}`}
              style={{ color }}
            >
              {syllable.text}
            </Text>
          );
        })
      : <Text style={{ color: wordColor }}>{word.text}</Text>;
    const wordContents = (
      <>
        {wordIndex > 0 && !/^[,.;!?…%)\]}،؛؟]/.test(word.text) ? ' ' : ''}
        {contents}
      </>
    );
    const wordStyle = { color: wordColor, fontSize };
    return <Text key={`word-${wordIndex}`} style={wordStyle}>{wordContents}</Text>;
  });
};

const ActiveLeadLyrics = ({
  words,
  text,
  currentTimeMs,
  lineEndTimeMs,
  lineStartTimeMs,
  karaokePace,
  waveActivation,
  highlightEnabled,
  magnificationEnabled,
  magnificationStrength,
}: {
  words: LyricWord[];
  text: string;
  currentTimeMs: number;
  lineEndTimeMs: number | null;
  lineStartTimeMs: number | null;
  karaokePace: number | undefined;
  waveActivation: SharedValue<number>;
  highlightEnabled: boolean;
  magnificationEnabled: boolean;
  magnificationStrength: number;
}) => {
  const wordSpans = useMemo(() => getLyricWordSpans(words), [words]);
  const timedWords = useMemo(() => createTimedWords(words), [words]);
  const engineSpans = useMemo(
    () => wordSpans.map((span) => ({ start: span.start, end: span.end })),
    [wordSpans],
  );
  const timeline = useMemo(
    () => new KaraokeTimeline(
      timedWords,
      engineSpans,
      lineStartTimeMs ?? undefined,
      lineEndTimeMs ?? undefined,
      karaokePace,
    ),
    [engineSpans, karaokePace, lineEndTimeMs, lineStartTimeMs, timedWords],
  );
  const wavePosition = useSharedValue(0);
  const targetWavePosition = timeline.positionAt(currentTimeMs);

  useEffect(() => {
    // The playback clock below is interpolated to 45 fps. Writing its sampled
    // position directly avoids restarting a longer timing animation on every
    // audio status tick, which made fast words appear late or stop advancing.
    cancelAnimation(wavePosition);
    wavePosition.value = targetWavePosition;
  }, [currentTimeMs, targetWavePosition, wavePosition]);

  useEffect(() => () => cancelAnimation(wavePosition), [wavePosition]);

  let textCursor = 0;
  const wordContent: React.ReactNode[] = [];
  words.forEach((word, wordIndex) => {
    const matchIndex = text.indexOf(word.text, textCursor);
    if (matchIndex < 0) return;

    const separator = text.slice(textCursor, matchIndex);
    if (/[\r\n]/u.test(separator)) {
      wordContent.push(<View key={`line-break-${wordIndex}`} style={{ width: '100%', height: 0 }} />);
    }
    wordContent.push(
      <WaveLyricWord
        key={`wave-word-${wordIndex}`}
        text={word.text}
        span={wordSpans[wordIndex]}
        wavePosition={wavePosition}
        waveActivation={waveActivation}
        color={lyricWordColor(word, currentTimeMs, true, false, wordEndTime(words, wordIndex, lineEndTimeMs))}
        fontSize={LYRIC_FONT_SIZE}
        highlightEnabled={highlightEnabled}
        magnificationEnabled={magnificationEnabled}
        magnificationStrength={magnificationStrength}
        spaceBefore={/\s/u.test(separator) && !/[\r\n]/u.test(separator)}
      />,
    );
    textCursor = matchIndex + word.text.length;
  });

  return (
    <View
      style={{
        alignSelf: 'stretch',
        flexDirection: 'row',
        flexWrap: 'wrap',
        alignItems: 'center',
      }}
    >
      {wordContent}
    </View>
  );
};

const BackgroundVoice = ({ voice, currentTimeMs, active }: {
  voice: LyricVoice;
  currentTimeMs: number;
  active: boolean;
}) => (
  <Text
    style={{
      marginTop: 3,
      fontSize: 14,
      lineHeight: 20,
      fontWeight: '600',
      letterSpacing: 0.1,
      color: 'rgba(255,255,255,0.66)',
    }}
  >
    {renderVoiceWords(voice.words ?? [], voice.text, currentTimeMs, active, true, null, 14)}
  </Text>
);

const LyricLineItem = React.memo(({
  line,
  index,
  active,
  activeLineIndex,
  activeLinePosition,
  scrollPosition,
  scrollTarget,
  scrollCascadeEnabled,
  scrollOffset,
  viewportHeight,
  currentTimeMs,
  lineEndTimeMs,
  karaokePace,
  lineSyncedWordWaveEnabled,
  lyricCascadeEnabled,
  lyricCascadeStrength,
  activeWordMagnificationEnabled,
  activeWordMagnificationStrength,
  onSeek,
  onLineLayout,
}: LyricLineItemProps) => {
  const waveActivation = useSharedValue(0);
  const lineLagPosition = useSharedValue(0);
  const showActiveLead = activeLineIndex >= 0 && Math.abs(index - activeLineIndex) <= 2;
  useEffect(() => {
    waveActivation.value = withTiming(active ? 1 : 0, {
      duration: lyricHandoffDuration(line.timeMs, lineEndTimeMs),
      easing: Easing.inOut(Easing.cubic),
    });
  }, [active, line.timeMs, lineEndTimeMs, waveActivation]);

  useAnimatedReaction(
    () => ({
      enabled: scrollCascadeEnabled.value && lyricCascadeEnabled,
      strength: lyricCascadeStrength / 100,
      target: scrollTarget.value,
      activeIndex: activeLineIndex,
    }),
    (next, previous) => {
      if (!next.enabled) {
        cancelAnimation(lineLagPosition);
        lineLagPosition.value = scrollOffset.value;
        return;
      }

      if (
        previous?.enabled
        && previous.target === next.target
        && previous.activeIndex === next.activeIndex
        && previous.strength === next.strength
      ) return;

      if (!previous?.enabled) lineLagPosition.value = scrollOffset.value;
      cancelAnimation(lineLagPosition);

      const distance = Math.abs(index - next.activeIndex);
      const along = Math.min(1, distance / 4) * next.strength;
      const frequency = 1 - 0.35 * along;
      const delay = Math.min(LYRIC_ROW_STAGGER_MAX, distance * LYRIC_ROW_STAGGER) * next.strength;
      lineLagPosition.value = withDelay(
        delay,
        withSpring(next.target, {
          stiffness: LYRIC_ROW_SPRING.stiffness * frequency * frequency,
          damping: LYRIC_ROW_SPRING.damping * frequency,
          mass: LYRIC_ROW_SPRING.mass,
        }),
      );
    },
    [activeLineIndex, index, lineLagPosition, lyricCascadeEnabled, lyricCascadeStrength, scrollCascadeEnabled, scrollOffset, scrollTarget],
  );

  const lineEmphasisStyle = useAnimatedStyle(() => {
    const distance = Math.abs(activeLinePosition.value - index);
    const focus = Math.exp(-0.5 * Math.pow(distance / LYRIC_ACTIVE_FOCUS_WIDTH, 2));
    const maxLag = viewportHeight * LYRIC_ROW_LAG * lyricCascadeStrength / 100;
    const lag = lyricCascadeEnabled && scrollCascadeEnabled.value && index !== activeLineIndex
      ? Math.max(-maxLag, Math.min(maxLag, scrollPosition.value - lineLagPosition.value))
      : 0;

    return {
      opacity: interpolate(focus, [0, 1], [0.52, 1]),
      // Keep the row's spring cascade as translation; the active text node
      // handles the single, shared karaoke magnification transform.
      transform: [{ translateY: lag }],
    };
  }, [activeLineIndex, activeLinePosition, index, lineLagPosition, lyricCascadeEnabled, lyricCascadeStrength, scrollCascadeEnabled, scrollPosition, viewportHeight]);
  const hasWordTiming = Boolean(line.words?.some((word) => word.startTimeMs !== null));
  const lineWaveWords = useMemo(() => (
    activeLineIndex >= 0
      && Math.abs(index - activeLineIndex) <= 2
      && (lineSyncedWordWaveEnabled || activeWordMagnificationEnabled)
      && !hasWordTiming
      && line.timeMs !== null
      ? createLineWaveWords(line.text, line.timeMs, lineEndTimeMs)
      : []
  ), [activeLineIndex, activeWordMagnificationEnabled, hasWordTiming, index, line.text, line.timeMs, lineEndTimeMs, lineSyncedWordWaveEnabled]);
  const activeWaveWords = hasWordTiming ? line.words! : lineWaveWords;
  const mainText = hasWordTiming && !showActiveLead
    ? renderVoiceWords(line.words!, line.text, currentTimeMs, false, false, lineEndTimeMs)
    : line.text;

  return (
    <Animated.View
      onLayout={(event) => {
        const { y, height } = event.nativeEvent.layout;
        onLineLayout(index, y, height);
      }}
      style={[{ marginBottom: line.background?.length ? 16 : 12 }, lineEmphasisStyle]}
    >
      <TouchableOpacity
        disabled={line.timeMs === null}
        onPress={() => {
          if (line.timeMs !== null) onSeek(line.timeMs / 1000);
        }}
        activeOpacity={0.72}
        accessibilityRole={line.timeMs === null ? undefined : 'button'}
        accessibilityLabel={line.timeMs === null ? line.text : `Seek to ${line.text}`}
        style={{ alignSelf: 'stretch' }}
      >
        {showActiveLead && activeWaveWords.length > 0 ? (
          <ActiveLeadLyrics
            words={activeWaveWords}
            text={line.text}
            currentTimeMs={currentTimeMs}
            lineEndTimeMs={lineEndTimeMs}
            lineStartTimeMs={line.timeMs}
            karaokePace={karaokePace}
            waveActivation={waveActivation}
            highlightEnabled={hasWordTiming || lineSyncedWordWaveEnabled}
            magnificationEnabled={activeWordMagnificationEnabled}
            magnificationStrength={activeWordMagnificationStrength}
          />
        ) : (
          <Text
            style={{
              color: '#FFFFFF',
              fontSize: LYRIC_FONT_SIZE,
              lineHeight: 32,
              fontWeight: '700',
            }}
          >
            {mainText}
          </Text>
        )}
        {line.background?.map((voice, voiceIndex) => (
          <BackgroundVoice
            key={`background-${voiceIndex}`}
            voice={voice}
            currentTimeMs={currentTimeMs}
            active={active}
          />
        ))}
      </TouchableOpacity>
    </Animated.View>
  );
}, (previous, next) => (
  previous.line === next.line
  && previous.index === next.index
  && previous.active === next.active
  && previous.activeLineIndex === next.activeLineIndex
  && previous.lineEndTimeMs === next.lineEndTimeMs
  && previous.karaokePace === next.karaokePace
  && previous.lineSyncedWordWaveEnabled === next.lineSyncedWordWaveEnabled
  && previous.lyricCascadeEnabled === next.lyricCascadeEnabled
  && previous.lyricCascadeStrength === next.lyricCascadeStrength
  && previous.activeWordMagnificationEnabled === next.activeWordMagnificationEnabled
  && previous.activeWordMagnificationStrength === next.activeWordMagnificationStrength
  && (!next.active || previous.currentTimeMs === next.currentTimeMs)
  && previous.onSeek === next.onSeek
  && previous.onLineLayout === next.onLineLayout
));
LyricLineItem.displayName = 'LyricLineItem';

const PlayerLyricsView = ({
  trackId,
  lyrics,
  activeLineIndex,
  currentTimeMs,
  pauseAutoScroll,
  viewportHeight,
  scrollGesture,
  scrollOffset,
  onSeek,
  lyricsAttribution,
  lyricsSource,
  lyricsFileUri,
  durationMs,
  lineSyncedWordWaveEnabled,
  lyricCascadeEnabled,
  lyricCascadeStrength,
  activeWordMagnificationEnabled,
  activeWordMagnificationStrength,
}: PlayerLyricsListProps) => {
  const scrollRef = useAnimatedRef<ScrollView>();
  const lineLayouts = useRef(new Map<number, { y: number; height: number }>());
  const contentHeight = useRef(0);
  const activeLineRef = useRef(activeLineIndex);
  const viewportHeightRef = useRef(viewportHeight);
  const hasCenteredInitialLine = useRef(false);
  const layoutTrackId = useRef(trackId);
  const isManuallyScrolling = useRef(false);
  const pauseAutoScrollRef = useRef(false);
  const autoScrollFrame = useRef<number | null>(null);
  const recenterTimer = useRef<ReturnType<typeof setTimeout> | null>(null);
  const scrollAnimationY = useSharedValue(0);
  const scrollTargetY = useSharedValue(0);
  const scrollAnimationEnabled = useSharedValue(false);
  const scrollCascadeEnabled = useSharedValue(false);
  const activeLinePosition = useSharedValue(activeLineIndex);
  const previousLineMotion = useRef({ activeLineIndex, currentTimeMs });
  const lineEndTimesByIndex = useMemo(() => {
    const timedStarts = [...new Set(
      lyrics.flatMap((line) => line.timeMs === null ? [] : [line.timeMs]),
    )].sort((first, second) => first - second);
    const endTimeByStart = new Map<number, number | null>();

    timedStarts.forEach((startTime, index) => {
      const nextStartTime = timedStarts[index + 1];
      endTimeByStart.set(
        startTime,
        nextStartTime ?? (durationMs > startTime ? durationMs : null),
      );
    });

    return lyrics.map((line) => line.timeMs === null
      ? null
      : line.endTimeMs ?? endTimeByStart.get(line.timeMs) ?? null);
  }, [durationMs, lyrics]);
  const karaokePace = useMemo(() => mobilePaceLimit(lyrics.map((line, index) => ({
    startMs: line.timeMs ?? undefined,
    endMs: lineEndTimesByIndex[index] ?? undefined,
    words: createTimedWords(line.words ?? []),
  }))), [lineEndTimesByIndex, lyrics]);
  const activeLineHandoffDuration = lyricHandoffDuration(
    activeLineIndex >= 0 ? lyrics[activeLineIndex]?.timeMs ?? null : null,
    activeLineIndex >= 0 ? lineEndTimesByIndex[activeLineIndex] ?? null : null,
  );
  const sourceLabel = lyricStorageLabel(lyricsSource, lyricsFileUri);
  const animatedScrollHandler = useAnimatedScrollHandler({
    onScroll: (event) => {
      scrollOffset.value = event.contentOffset.y;
    },
  });
  useDerivedValue(() => {
    if (!scrollAnimationEnabled.value) return;
    scrollTo(scrollRef, 0, scrollAnimationY.value, false);
  });
  useEffect(() => {
    activeLineRef.current = activeLineIndex;
    viewportHeightRef.current = viewportHeight;
  }, [activeLineIndex, viewportHeight]);

  useEffect(() => {
    const previous = previousLineMotion.current;
    previousLineMotion.current = { activeLineIndex, currentTimeMs };
    if (previous.activeLineIndex === activeLineIndex) return;

    const playbackJumped = Math.abs(currentTimeMs - previous.currentTimeMs) > 1_500;

    if (activeLineIndex < 0 || previous.activeLineIndex < 0 || playbackJumped) {
      activeLinePosition.value = activeLineIndex;
      return;
    }

    activeLinePosition.value = withTiming(activeLineIndex, {
      duration: activeLineHandoffDuration,
      easing: Easing.inOut(Easing.cubic),
    });
  }, [activeLineHandoffDuration, activeLineIndex, activeLinePosition, currentTimeMs]);

  const clearRecenterTimer = useCallback(() => {
    if (recenterTimer.current) {
      clearTimeout(recenterTimer.current);
      recenterTimer.current = null;
    }
  }, []);

  const stopScrollAnimation = useCallback(() => {
    cancelAnimation(scrollAnimationY);
    scrollCascadeEnabled.value = false;
    scrollAnimationEnabled.value = false;
  }, [scrollAnimationEnabled, scrollAnimationY, scrollCascadeEnabled]);

  const centerLine = useCallback((lineIndex: number, animated: boolean) => {
    const layout = lineLayouts.current.get(lineIndex);
    const visibleHeight = viewportHeightRef.current;
    if (!layout || lineIndex < 0 || visibleHeight <= 0) return;

    const maxScrollY = Math.max(0, contentHeight.current - visibleHeight);
    const targetY = Math.min(
      maxScrollY,
      Math.max(0, layout.y - visibleHeight * LYRIC_SCROLL_ANCHOR),
    );
    const continueCurrentMotion = scrollAnimationEnabled.value && !isManuallyScrolling.current;
    stopScrollAnimation();

    if (!animated) {
      scrollAnimationY.value = targetY;
      scrollTargetY.value = targetY;
      scrollCascadeEnabled.value = false;
      scrollAnimationEnabled.value = true;
      return;
    }

    if (!continueCurrentMotion) scrollAnimationY.value = scrollOffset.value;
    scrollTargetY.value = targetY;
    scrollCascadeEnabled.value = true;
    scrollAnimationEnabled.value = true;
    const lineStartTimeMs = lyrics[lineIndex]?.timeMs ?? null;
    const lineEndTimeMs = lineEndTimesByIndex[lineIndex] ?? null;
    const lineDurationMs = lineStartTimeMs !== null && lineEndTimeMs !== null
      ? lineEndTimeMs - lineStartTimeMs
      : null;
    const perceptualDurationMs = lineDurationMs !== null && lineDurationMs > 0
      ? Math.max(40, Math.min(220, lineDurationMs * 0.3))
      : null;
    // Fast lyrics need a fast anchor. A fixed spring takes longer than many
    // short lines, so it keeps chasing them and makes the lyrics feel late.
    scrollAnimationY.value = withSpring(
      targetY,
      perceptualDurationMs === null
        ? LYRIC_SCROLL_SPRING
        : { duration: perceptualDurationMs, dampingRatio: 1, overshootClamping: true },
    );
  }, [
    lineEndTimesByIndex,
    lyrics,
    scrollAnimationEnabled,
    scrollAnimationY,
    scrollCascadeEnabled,
    scrollTargetY,
    scrollOffset,
    stopScrollAnimation,
  ]);

  const scheduleCenterLine = useCallback((lineIndex = activeLineRef.current) => {
    if (autoScrollFrame.current !== null) cancelAnimationFrame(autoScrollFrame.current);
    autoScrollFrame.current = requestAnimationFrame(() => {
      autoScrollFrame.current = null;
      if (!pauseAutoScrollRef.current && !isManuallyScrolling.current) {
        centerLine(lineIndex, true);
      }
    });
  }, [centerLine]);

  const handleContentSizeChange = useCallback((_: number, height: number) => {
    const changed = Math.abs(contentHeight.current - height) > 0.5;
    contentHeight.current = height;
    if (
      changed
      && hasCenteredInitialLine.current
      && activeLineRef.current >= 0
      && !pauseAutoScrollRef.current
      && !isManuallyScrolling.current
    ) {
      scheduleCenterLine(activeLineRef.current);
    }
  }, [scheduleCenterLine]);

  const handleLineLayout = useCallback((lineIndex: number, y: number, height: number) => {
    lineLayouts.current.set(lineIndex, { y, height });
    if (
      lineIndex === activeLineRef.current
      && !isManuallyScrolling.current
      && !pauseAutoScrollRef.current
    ) {
      if (!hasCenteredInitialLine.current) {
        hasCenteredInitialLine.current = true;
        centerLine(lineIndex, false);
      } else {
        scheduleCenterLine(lineIndex);
      }
    }
  }, [centerLine, scheduleCenterLine]);

  const handlePauseAutoScrollChange = useCallback((paused: boolean) => {
    pauseAutoScrollRef.current = paused;
    if (paused) {
      stopScrollAnimation();
      clearRecenterTimer();
      isManuallyScrolling.current = false;
      if (autoScrollFrame.current !== null) {
        cancelAnimationFrame(autoScrollFrame.current);
        autoScrollFrame.current = null;
      }
      return;
    }

    if (activeLineRef.current >= 0) scheduleCenterLine();
  }, [clearRecenterTimer, scheduleCenterLine, stopScrollAnimation]);

  useAnimatedReaction(
    () => pauseAutoScroll.value,
    (paused, previous) => {
      if (paused !== previous) scheduleOnRN(handlePauseAutoScrollChange, paused);
    },
    [handlePauseAutoScrollChange, pauseAutoScroll],
  );

  const recenterAfterManualScroll = useCallback(() => {
    clearRecenterTimer();
    recenterTimer.current = setTimeout(() => {
      if (pauseAutoScrollRef.current) return;
      isManuallyScrolling.current = false;
      centerLine(activeLineRef.current, true);
    }, 2000);
  }, [centerLine, clearRecenterTimer]);

  useEffect(() => {
    if (!pauseAutoScrollRef.current && !isManuallyScrolling.current && activeLineIndex >= 0) {
      scheduleCenterLine(activeLineIndex);
    }
  }, [activeLineIndex, scheduleCenterLine, viewportHeight]);

  useEffect(() => {
    if (layoutTrackId.current !== trackId) {
      layoutTrackId.current = trackId;
      lineLayouts.current.clear();
      hasCenteredInitialLine.current = false;
    }

    return () => {
      clearRecenterTimer();
      stopScrollAnimation();
      if (autoScrollFrame.current !== null) cancelAnimationFrame(autoScrollFrame.current);
    };
  }, [clearRecenterTimer, stopScrollAnimation, trackId]);

  return (
    <MaskedView
      style={{ flex: 1 }}
      maskElement={(
        <LinearGradient
          colors={[
            'transparent',
            'rgba(0,0,0,0.08)',
            'rgba(0,0,0,0.55)',
            '#000000',
            '#000000',
            'rgba(0,0,0,0.55)',
            'rgba(0,0,0,0.08)',
            'transparent',
          ]}
          locations={[0, 0.05, 0.13, 0.25, 0.75, 0.87, 0.95, 1]}
          start={{ x: 0.5, y: 0 }}
          end={{ x: 0.5, y: 1 }}
          style={{ flex: 1 }}
        />
      )}
    >
      <GestureDetector gesture={scrollGesture}>
        <Animated.ScrollView
          ref={scrollRef}
          style={{ flex: 1 }}
          contentContainerStyle={{
            paddingTop: Math.max(0, viewportHeight * LYRIC_SCROLL_ANCHOR),
            paddingBottom: Math.max(0, viewportHeight * (1 - LYRIC_SCROLL_ANCHOR)),
            paddingHorizontal: 12,
          }}
          showsVerticalScrollIndicator={false}
          scrollEventThrottle={16}
          onContentSizeChange={handleContentSizeChange}
          onScroll={animatedScrollHandler}
          onScrollBeginDrag={() => {
            if (pauseAutoScrollRef.current) return;
            stopScrollAnimation();
            clearRecenterTimer();
            isManuallyScrolling.current = true;
          }}
          onScrollEndDrag={recenterAfterManualScroll}
          onMomentumScrollBegin={clearRecenterTimer}
          onMomentumScrollEnd={recenterAfterManualScroll}
        >
          {lyrics.map((line, index) =>
            line.text.trim().length === 0 ? (
              <View
                key={`${trackId}-lyric-gap-${index}`}
                onLayout={(event) => lineLayouts.current.set(index, event.nativeEvent.layout)}
                style={{ height: 40 }}
              />
            ) : (
              <LyricLineItem
                key={`${trackId}-lyric-${index}`}
                line={line}
                index={index}
                active={index === activeLineIndex}
                activeLineIndex={activeLineIndex}
                activeLinePosition={activeLinePosition}
                scrollPosition={scrollAnimationY}
                scrollTarget={scrollTargetY}
                scrollCascadeEnabled={scrollCascadeEnabled}
                scrollOffset={scrollOffset}
                viewportHeight={viewportHeight}
                currentTimeMs={currentTimeMs}
                lineEndTimeMs={lineEndTimesByIndex[index]}
                karaokePace={karaokePace}
                lineSyncedWordWaveEnabled={lineSyncedWordWaveEnabled}
                lyricCascadeEnabled={lyricCascadeEnabled}
                lyricCascadeStrength={lyricCascadeStrength}
                activeWordMagnificationEnabled={activeWordMagnificationEnabled}
                activeWordMagnificationStrength={activeWordMagnificationStrength}
                onSeek={onSeek}
                onLineLayout={handleLineLayout}
              />
            ),
          )}
          {lyricsAttribution || sourceLabel ? (
            <View style={{ alignItems: 'flex-start', marginTop: 18, paddingBottom: 10 }}>
              {lyricsAttribution ? (
                lyricsAttribution.providerUrl?.startsWith('https://') ? (
                  <TouchableOpacity
                    accessibilityRole="link"
                    accessibilityLabel={`Open lyrics provider ${lyricsAttribution.provider}`}
                    onPress={() => {
                      if (lyricsAttribution.providerUrl?.startsWith('https://')) {
                        void Linking.openURL(lyricsAttribution.providerUrl).catch(() => undefined);
                      }
                    }}
                    style={{ paddingVertical: 2 }}
                  >
                    <Text style={{ color: 'rgba(255,255,255,0.7)', fontSize: 12, lineHeight: 18 }}>
                      Lyrics from {lyricsAttribution.provider || 'unknown source'}
                    </Text>
                  </TouchableOpacity>
                ) : (
                  <Text style={{ color: 'rgba(255,255,255,0.58)', fontSize: 12, lineHeight: 18 }}>
                    Lyrics from {lyricsAttribution.provider || 'unknown source'}
                  </Text>
                )
              ) : null}
              {lyricsAttribution?.uploader ? (
                <TouchableOpacity
                  accessibilityRole="link"
                  accessibilityLabel={`Open lyrics contributor ${lyricsAttribution.uploader.username}`}
                  onPress={() => {
                    if (lyricsAttribution.uploader?.url.startsWith('https://')) {
                      void Linking.openURL(lyricsAttribution.uploader.url).catch(() => undefined);
                    }
                  }}
                  style={{ paddingVertical: 4 }}
                >
                  <Text style={{ color: 'rgba(255,255,255,0.72)', fontSize: 12 }}>
                    Uploaded by {lyricsAttribution.uploader.username}
                  </Text>
                </TouchableOpacity>
              ) : null}
              {lyricsAttribution?.maker ? (
                <TouchableOpacity
                  accessibilityRole="link"
                  accessibilityLabel={`Open lyrics maker ${lyricsAttribution.maker.username}`}
                  onPress={() => {
                    if (lyricsAttribution.maker?.url.startsWith('https://')) {
                      void Linking.openURL(lyricsAttribution.maker.url).catch(() => undefined);
                    }
                  }}
                  style={{ paddingVertical: 4 }}
                >
                  <Text style={{ color: 'rgba(255,255,255,0.72)', fontSize: 12 }}>
                    Made by {lyricsAttribution.maker.username}
                  </Text>
                </TouchableOpacity>
              ) : null}
              {sourceLabel ? (
                <Text style={{ color: 'rgba(255,255,255,0.42)', fontSize: 10, lineHeight: 14, letterSpacing: 0.15, marginTop: 6 }}>
                  {sourceLabel}
                </Text>
              ) : null}
            </View>
          ) : null}
        </Animated.ScrollView>
      </GestureDetector>
    </MaskedView>
  );
};

const areLyricsListPropsEqual = (previous: PlayerLyricsListProps, next: PlayerLyricsListProps) =>
  previous.trackId === next.trackId &&
  previous.lyrics === next.lyrics &&
  previous.activeLineIndex === next.activeLineIndex &&
  previous.currentTimeMs === next.currentTimeMs &&
  previous.durationMs === next.durationMs &&
  previous.lineSyncedWordWaveEnabled === next.lineSyncedWordWaveEnabled &&
  previous.lyricCascadeEnabled === next.lyricCascadeEnabled &&
  previous.lyricCascadeStrength === next.lyricCascadeStrength &&
  previous.activeWordMagnificationEnabled === next.activeWordMagnificationEnabled &&
  previous.activeWordMagnificationStrength === next.activeWordMagnificationStrength &&
  previous.pauseAutoScroll === next.pauseAutoScroll &&
  previous.viewportHeight === next.viewportHeight &&
  previous.scrollGesture === next.scrollGesture &&
  previous.scrollOffset === next.scrollOffset &&
  previous.lyricsAttribution === next.lyricsAttribution &&
  previous.lyricsSource === next.lyricsSource &&
  previous.lyricsFileUri === next.lyricsFileUri &&
  previous.onSeek === next.onSeek;

const PlayerLyricsList = React.memo(PlayerLyricsView, areLyricsListPropsEqual);

const LYRICS_PREVIEW_TEXT = [
  'Drag me so deep into hell',
  'I will never make it back',
  "But I'ma walk right through hell",
  'And make it back home',
  "'Cause not gonna go out all bad",
];

const LYRICS_PREVIEW_LINES: LyricLine[] = LYRICS_PREVIEW_TEXT.map((text, lineIndex) => {
  const timeMs = lineIndex * 1_250;
  const wordTexts = text.match(/\S+/gu) ?? [];
  const wordDurationMs = 1_050 / Math.max(1, wordTexts.length);
  const words: LyricWord[] = wordTexts.map((word, wordIndex) => ({
    text: word,
    startTimeMs: timeMs + 100 + wordIndex * wordDurationMs,
    endTimeMs: timeMs + 100 + (wordIndex + 1) * wordDurationMs,
  }));
  return { timeMs, endTimeMs: timeMs + 1_180, text, words };
});

export const PlayerLyricsMotionPreview = ({
  lineSyncedWordWaveEnabled,
  lyricCascadeEnabled,
  lyricCascadeStrength,
  activeWordMagnificationEnabled,
  activeWordMagnificationStrength,
}: Pick<PlayerLyricsProps,
  | 'lineSyncedWordWaveEnabled'
  | 'lyricCascadeEnabled'
  | 'lyricCascadeStrength'
  | 'activeWordMagnificationEnabled'
  | 'activeWordMagnificationStrength'
>) => {
  const [currentTimeMs, setCurrentTimeMs] = React.useState(0);
  const pauseAutoScroll = useSharedValue(false);
  const scrollOffset = useSharedValue(0);
  const scrollGesture = useMemo(() => Gesture.Native(), []);
  const onSeek = useCallback(() => undefined, []);

  useEffect(() => {
    const previewDurationMs = 6_250;
    const timer = setInterval(() => {
      setCurrentTimeMs((timeMs) => (timeMs + 50) % previewDurationMs);
    }, 50);
    return () => clearInterval(timer);
  }, []);

  const activeLineIndex = LYRICS_PREVIEW_LINES.reduce((activeIndex, line, index) =>
    line.timeMs !== null && line.timeMs <= currentTimeMs ? index : activeIndex,
  -1);

  return (
    <PlayerLyricsList
      trackId="lyrics-motion-preview"
      lyrics={LYRICS_PREVIEW_LINES}
      activeLineIndex={activeLineIndex}
      currentTimeMs={currentTimeMs}
      durationMs={6_250}
      pauseAutoScroll={pauseAutoScroll}
      viewportHeight={238}
      scrollGesture={scrollGesture as unknown as PlayerLyricsProps['scrollGesture']}
      scrollOffset={scrollOffset}
      onSeek={onSeek}
      lineSyncedWordWaveEnabled={lineSyncedWordWaveEnabled}
      lyricCascadeEnabled={lyricCascadeEnabled}
      lyricCascadeStrength={lyricCascadeStrength}
      activeWordMagnificationEnabled={activeWordMagnificationEnabled}
      activeWordMagnificationStrength={activeWordMagnificationStrength}
    />
  );
};

const usePlaybackClockTimeMs = (status: ReturnType<typeof usePlayerPlaybackStatus>, trackId: string) => {
  const clock = useRef<PlaybackClock | null>(null);
  const observedPlayback = useRef({
    initialized: false,
    trackId,
    playing: status.playing,
    playbackRate: status.playbackRate,
    seekRevision: readPlayerPlaybackSeekRevision(),
  });
  const [currentTimeMs, setCurrentTimeMs] = React.useState(status.currentTime * 1000);

  useEffect(() => {
    const nowSeconds = performance.now() / 1_000;
    const seekRevision = readPlayerPlaybackSeekRevision();
    const previous = observedPlayback.current;
    const seeked = previous.seekRevision !== seekRevision;
    const trackChanged = previous.trackId !== trackId;
    const playbackStateChanged = previous.playing !== status.playing;
    const playbackRateChanged = previous.playbackRate !== status.playbackRate;

    if (!clock.current) clock.current = new PlaybackClock();
    if (!previous.initialized || trackChanged || seeked || playbackStateChanged || playbackRateChanged) {
      clock.current.resetAt(status.currentTime, status.playing, status.playbackRate, nowSeconds);
    } else if (status.playing) {
      // Audio status is delivered in batches. Fold each report into the
      // monotone clock instead of resetting its anchor and making the lyrics
      // step backwards when a report arrives late.
      clock.current.correctAt(status.currentTime, nowSeconds);
    } else {
      clock.current.resetAt(status.currentTime, false, status.playbackRate, nowSeconds);
    }

    observedPlayback.current = {
      initialized: true,
      trackId,
      playing: status.playing,
      playbackRate: status.playbackRate,
      seekRevision,
    };

    if (!status.playing) {
      const durationMs = status.duration > 0 ? status.duration * 1000 : Number.POSITIVE_INFINITY;
      const frame = requestAnimationFrame(() => {
        const nextTimeMs = Math.max(
          0,
          Math.min(durationMs, (clock.current?.positionAt(performance.now() / 1_000) ?? 0) * 1_000),
        );
        setCurrentTimeMs(nextTimeMs);
      });
      return () => cancelAnimationFrame(frame);
    }
    return undefined;
  }, [status, trackId]);

  useEffect(() => {
    if (!status.playing) return undefined;

    let animationFrame = 0;
    let lastPublishedFrameMs = Number.NEGATIVE_INFINITY;
    const updatePlaybackClock = (frameTimeMs: number) => {
      if (frameTimeMs - lastPublishedFrameMs >= LYRIC_CLOCK_SAMPLE_INTERVAL_MS) {
        const durationMs = status.duration > 0 ? status.duration * 1000 : Number.POSITIVE_INFINITY;
        const playbackTimeMs = Math.max(
          0,
          Math.min(durationMs, (clock.current?.positionAt(frameTimeMs / 1_000) ?? 0) * 1_000),
        );
        setCurrentTimeMs((previousTimeMs) =>
          Math.abs(previousTimeMs - playbackTimeMs) < 0.5 ? previousTimeMs : playbackTimeMs,
        );
        lastPublishedFrameMs = frameTimeMs;
      }
      animationFrame = requestAnimationFrame(updatePlaybackClock);
    };

    animationFrame = requestAnimationFrame(updatePlaybackClock);
    return () => cancelAnimationFrame(animationFrame);
  }, [status.duration, status.playing]);

  return currentTimeMs;
};

const PlayerLyricsStatusView = (props: PlayerLyricsProps) => {
  const status = usePlayerPlaybackStatus();
  const currentTimeMs = usePlaybackClockTimeMs(status, props.trackId);
  const displayLyrics = useMemo(
    () => createDisplayLyrics(props.lyrics, status.duration * 1000),
    [props.lyrics, status.duration],
  );
  const activeLineIndex = displayLyrics.reduce((activeIndex, line, index) =>
    line.text.trim().length > 0 && line.timeMs !== null && line.timeMs <= currentTimeMs
      ? index
      : activeIndex,
  -1);

  return (
    <PlayerLyricsList
      {...props}
      lyrics={displayLyrics}
      activeLineIndex={activeLineIndex}
      currentTimeMs={currentTimeMs}
      durationMs={status.duration * 1000}
    />
  );
};

export const PlayerLyrics = React.memo(PlayerLyricsStatusView, (previous, next) =>
  previous.trackId === next.trackId &&
  previous.lyrics === next.lyrics &&
  previous.pauseAutoScroll === next.pauseAutoScroll &&
  previous.viewportHeight === next.viewportHeight &&
  previous.scrollGesture === next.scrollGesture &&
  previous.scrollOffset === next.scrollOffset &&
  previous.lyricsAttribution === next.lyricsAttribution &&
  previous.lyricsSource === next.lyricsSource &&
  previous.lyricsFileUri === next.lyricsFileUri &&
  previous.lineSyncedWordWaveEnabled === next.lineSyncedWordWaveEnabled &&
  previous.lyricCascadeEnabled === next.lyricCascadeEnabled &&
  previous.lyricCascadeStrength === next.lyricCascadeStrength &&
  previous.activeWordMagnificationEnabled === next.activeWordMagnificationEnabled &&
  previous.activeWordMagnificationStrength === next.activeWordMagnificationStrength &&
  previous.onSeek === next.onSeek,
);
