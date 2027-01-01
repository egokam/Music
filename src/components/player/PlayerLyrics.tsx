/* Reanimated scroll handlers update a shared value on the UI thread by design. */
/* eslint-disable react-hooks/immutability */

import React, { useCallback, useEffect, useMemo, useRef } from 'react';
import { Linking, ScrollView, Text, TouchableOpacity, View } from 'react-native';
import MaskedView from '@react-native-masked-view/masked-view';
import { useFonts } from 'expo-font';
import { LinearGradient } from 'expo-linear-gradient';
import { Gesture, GestureDetector, type NativeGesture } from 'react-native-gesture-handler';
import { scheduleOnRN } from 'react-native-worklets';
import Animated, {
  Easing,
  cancelAnimation,
  interpolate,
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
import type { LyricsAttribution, LyricLine, LyricWord } from '../../types';
import {
  PLAYER_STATUS_UPDATE_INTERVAL_MS,
  useInterpolatedPlayerPlaybackStatus,
} from '../../services/PlayerStatusStore';
import {
  easeOutCubic,
  lineHasPassed,
  ownSungEnd,
  paceLimit,
  primaryKaraokeOpacity,
  primaryKaraokeVisible,
  progressBetween,
  type TimedLine,
  type TimedWord,
} from '../../../lyrics/src/lyrics/engine';
import { PlayerLyricsText } from './PlayerLyricsText';

type PlayerLyricsProps = {
  trackId: string;
  lyrics: LyricLine[];
  freezePlayback?: boolean;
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
  activeLineMagnificationEnabled: boolean;
  activeLineMagnificationStrength: number;
  lyricsFontSize: number;
  lyricsFontFamily: string;
};

type PlayerLyricsListProps = PlayerLyricsProps & {
  activeLineIndex: number;
  scrollLineIndex: number;
  currentTimeMs: number;
  durationMs: number;
};

type LyricLineItemProps = {
  line: LyricLine;
  index: number;
  active: boolean;
  activeLineIndex: number;
  scrollLineIndex: number;
  activeLinePosition: SharedValue<number>;
  scrollPosition: SharedValue<number>;
  scrollTarget: SharedValue<number>;
  scrollCascadeEnabled: SharedValue<boolean>;
  scrollOffset: SharedValue<number>;
  viewportHeight: number;
  currentTimeMs: number;
  lineEndTimeMs: number | null;
  textPace?: number;
  lyricFontLoaded: boolean;
  lineSyncedWordWaveEnabled: boolean;
  lyricCascadeEnabled: boolean;
  lyricCascadeStrength: number;
  activeLineMagnificationEnabled: boolean;
  activeLineMagnificationStrength: number;
  lyricsFontSize: number;
  lyricsFontFamily: string;
  onSeek: (seconds: number) => void;
  onLineLayout: (index: number, y: number, height: number) => void;
};

const LYRIC_GAP_ELLIPSIS_THRESHOLD_MS = 2_000;
const LYRIC_ACTIVE_HANDOFF_MS = 200;
const LYRIC_PRESENTATION_LEAD_MS = PLAYER_STATUS_UPDATE_INTERVAL_MS + 250;
// Start centering and the row cascade just ahead of the active-line handoff.
const LYRIC_SCROLL_LEAD_MS = 100;
const LYRIC_LINE_SETTLE_MS = 110;
const LYRIC_ACTIVE_FOCUS_WIDTH = 0.55;
const LYRIC_SCROLL_ANCHOR = 0.38;
const LYRIC_SCROLL_SPRING = { stiffness: 170, damping: 23, mass: 1 };
const LYRIC_ROW_SPRING = { stiffness: 210, damping: 22, mass: 1 };
const LYRIC_ROW_STAGGER = 35;
const LYRIC_ROW_STAGGER_MAX = 140;
const LYRIC_ROW_LAG = 0.28;
const absoluteLyricEndTimeMs = (
  startTimeMs: number | null | undefined,
  endTimeMs: number | null | undefined,
) => {
  if (typeof endTimeMs !== 'number' || !Number.isFinite(endTimeMs)) return null;
  // A few lyric sources send an end offset/duration instead of an absolute
  // song timestamp. An absolute end cannot precede its line/word start.
  if (typeof startTimeMs === 'number' && Number.isFinite(startTimeMs) && endTimeMs < startTimeMs) {
    return startTimeMs + Math.max(0, endTimeMs);
  }
  return endTimeMs;
};

const explicitLyricEndTime = (line: LyricLine) => {
  const endTimes: number[] = [];
  const addEndTime = (startTimeMs: number | null | undefined, endTimeMs: number | null | undefined) => {
    const absoluteEndTimeMs = absoluteLyricEndTimeMs(startTimeMs, endTimeMs);
    if (absoluteEndTimeMs !== null) endTimes.push(absoluteEndTimeMs);
  };
  addEndTime(line.timeMs, line.endTimeMs);
  const addWordEndTimes = (words?: LyricWord[]) => words?.forEach((word) => {
    addEndTime(word.startTimeMs, word.endTimeMs);
    word.syllables?.forEach((syllable) => addEndTime(syllable.startTimeMs, syllable.endTimeMs));
  });
  addWordEndTimes(line.words);
  line.background?.forEach((voice) => {
    addEndTime(voice.timeMs ?? line.timeMs, voice.endTimeMs);
    addWordEndTimes(voice.words);
  });

  return endTimes.length ? Math.max(...endTimes) : null;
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

const readsRightToLeft = (text: string) => {
  for (const character of text) {
    if (/[\u0590-\u08ff\ufb1d-\ufdff\ufe70-\ufeff]/u.test(character)) return true;
    if (/[A-Za-z\u00c0-\u02af\u0370-\u058f]/u.test(character)) return false;
  }
  return false;
};

const toTimedWords = (words?: LyricWord[]): TimedWord[] | undefined => words?.map((word) => ({
  text: word.text,
  startMs: word.startTimeMs ?? undefined,
  endMs: absoluteLyricEndTimeMs(word.startTimeMs, word.endTimeMs) ?? undefined,
}));

const toTimedLine = (line: LyricLine, index: number, endTimeMs: number | null): TimedLine => ({
  id: `mobile-${index}`,
  text: line.text,
  startMs: line.timeMs ?? 0,
  endMs: line.timeMs === null ? undefined : absoluteLyricEndTimeMs(line.timeMs, endTimeMs) ?? undefined,
  words: toTimedWords(line.words),
});

const QUIET_LYRIC_COLOR = '#f5f5f7';
const QUIET_LYRIC_ALPHA = 0.56;
const lyricLineShade = (ended: boolean) => `rgba(245,245,247,${QUIET_LYRIC_ALPHA * (ended ? 0.4 : 0.6)})`;

const LyricLineItem = React.memo(({
  line,
  index,
  active,
  activeLineIndex,
  scrollLineIndex,
  activeLinePosition,
  scrollPosition,
  scrollTarget,
  scrollCascadeEnabled,
  scrollOffset,
  viewportHeight,
  currentTimeMs,
  lineEndTimeMs,
  lineSyncedWordWaveEnabled,
  lyricCascadeEnabled,
  lyricCascadeStrength,
  activeLineMagnificationEnabled,
  activeLineMagnificationStrength,
  lyricsFontSize,
  lyricsFontFamily,
  textPace,
  lyricFontLoaded,
  onSeek,
  onLineLayout,
}: LyricLineItemProps) => {
  const lineLagPosition = useSharedValue(0);
  const showAnimatedText = activeLineIndex >= 0 && Math.abs(index - activeLineIndex) <= 1;
  const textActivation = useDerivedValue(() => (
    activeLineIndex < 0
      ? 0
      : Math.max(0, Math.min(1, 1 - Math.abs(activeLinePosition.value - index)))
  ));

  useAnimatedReaction(
    () => ({
      enabled: scrollCascadeEnabled.value && lyricCascadeEnabled && lyricCascadeStrength > 0,
      strength: Math.max(0, Math.min(100, lyricCascadeStrength)) / 100,
      target: scrollTarget.value,
      activeIndex: scrollLineIndex,
    }),
    (next, previous) => {
      if (!next.enabled) {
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
  );

  const lineEmphasisStyle = useAnimatedStyle(() => {
    const distance = Math.abs(activeLinePosition.value - index);
    const focus = Math.exp(-0.5 * Math.pow(distance / LYRIC_ACTIVE_FOCUS_WIDTH, 2));
    const strength = Math.max(0, Math.min(100, lyricCascadeStrength)) / 100;
    const maxLag = viewportHeight * LYRIC_ROW_LAG * strength;
    const lag = lyricCascadeEnabled && scrollCascadeEnabled.value && index !== scrollLineIndex
      ? Math.max(-maxLag, Math.min(maxLag, scrollPosition.value - lineLagPosition.value))
      : 0;
    return {
      opacity: interpolate(focus, [0, 1], [0.52, 1]),
      // Keep the row's spring cascade as translation; the text node applies one
      // shared pulse transform to the full active lyric line.
      transform: [{ translateY: lag }],
    };
  });
  const timedLine = useMemo(() => toTimedLine(line, index, lineEndTimeMs), [index, line, lineEndTimeMs]);
  const hasWordTiming = Boolean(timedLine.words?.some((word) => word.startMs !== undefined));
  const hasLineWave = !hasWordTiming && timedLine.endMs !== undefined;
  const visibleKaraoke = (hasWordTiming || (hasLineWave && lineSyncedWordWaveEnabled))
    && primaryKaraokeVisible(timedLine, active, currentTimeMs);
  const ended = activeLineIndex >= 0
    ? index < activeLineIndex || lineHasPassed(timedLine, currentTimeMs)
    : lineHasPassed(timedLine, currentTimeMs);
  const baseTint = lyricLineShade(ended);
  const activeTint = visibleKaraoke
    ? `rgba(245,245,247,${QUIET_LYRIC_ALPHA})`
    : QUIET_LYRIC_COLOR;
  const tintOpacity = primaryKaraokeOpacity(timedLine, active, currentTimeMs);
  const lineEnd = ownSungEnd(timedLine);
  const lineSettle = active || lineEnd === undefined
    ? 1
    : 1 - easeOutCubic(progressBetween(lineEnd, lineEnd + LYRIC_LINE_SETTLE_MS, currentTimeMs));
  const rightToLeft = readsRightToLeft(line.text);
  const lyricsLineHeight = lyricsFontSize * (36.25 / 27);
  const animatedLyricsLineHeight = lyricsLineHeight;
  const backgroundFontSize = lyricsFontSize * (14.175 / 27);
  const resolvedLyricsFontFamily = lyricsFontFamily === 'musiqapp-inter'
    ? lyricFontLoaded ? 'LyricsInter' : undefined
    : lyricsFontFamily === 'system-default' ? undefined : lyricsFontFamily;
  const lyricTextStyle = {
    color: baseTint,
    fontFamily: resolvedLyricsFontFamily,
    fontSize: lyricsFontSize,
    fontWeight: '600' as const,
    lineHeight: lyricsLineHeight,
    writingDirection: rightToLeft ? 'rtl' as const : 'ltr' as const,
    textAlign: rightToLeft ? 'right' as const : 'left' as const,
    includeFontPadding: false,
  };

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
        {showAnimatedText ? (
          <PlayerLyricsText
            line={timedLine}
            positionMs={currentTimeMs}
            pace={textPace}
            baseTint={baseTint}
            activeTint={activeTint}
            tintOpacity={tintOpacity}
            baseSize={lyricsFontSize}
            lineHeight={animatedLyricsLineHeight}
            lineSettle={lineSettle}
            visibleKaraoke={visibleKaraoke}
            rightToLeft={rightToLeft}
            alignRight={rightToLeft}
            animateLetters={hasWordTiming}
            linePulseStrength={activeLineMagnificationEnabled ? activeLineMagnificationStrength : 0}
            fontFamily={resolvedLyricsFontFamily}
            activation={textActivation}
          />
        ) : (
          <Text accessibilityRole="text" accessibilityLabel={line.text} style={lyricTextStyle}>
            {line.text}
          </Text>
        )}
        {line.background?.map((voice, voiceIndex) => {
          const voiceStartMs = voice.timeMs ?? timedLine.startMs;
          const voiceLine: TimedLine = {
            id: `mobile-${index}-background-${voiceIndex}`,
            text: voice.text,
            startMs: voiceStartMs,
            endMs: absoluteLyricEndTimeMs(voiceStartMs, voice.endTimeMs) ?? timedLine.endMs,
            words: toTimedWords(voice.words),
          };
          const voiceHasWordTiming = Boolean(voiceLine.words?.some((word) => word.startMs !== undefined));
          const voiceActive = active
            && currentTimeMs >= voiceLine.startMs
            && (ownSungEnd(voiceLine) === undefined || currentTimeMs < (ownSungEnd(voiceLine) ?? 0));
          const voiceVisibleKaraoke = voiceHasWordTiming
            && primaryKaraokeVisible(voiceLine, voiceActive, currentTimeMs);
          const voiceEnded = activeLineIndex >= 0
            ? index < activeLineIndex || lineHasPassed(voiceLine, currentTimeMs)
            : lineHasPassed(voiceLine, currentTimeMs);
          const voiceBaseTint = lyricLineShade(voiceEnded);
          const voiceTint = voiceHasWordTiming
            ? `rgba(245,245,247,${QUIET_LYRIC_ALPHA})`
            : voiceActive ? QUIET_LYRIC_COLOR : voiceBaseTint;
          const voiceStyle = {
            color: voiceBaseTint,
            fontFamily: resolvedLyricsFontFamily,
            fontSize: backgroundFontSize,
            fontWeight: '600' as const,
            lineHeight: lyricsLineHeight,
            writingDirection: readsRightToLeft(voice.text) ? 'rtl' as const : 'ltr' as const,
            textAlign: rightToLeft ? 'right' as const : 'left' as const,
            includeFontPadding: false,
            marginTop: 4,
          };

          return showAnimatedText ? (
            <PlayerLyricsText
              key={`background-${voiceIndex}`}
              line={voiceLine}
              positionMs={currentTimeMs}
              pace={textPace}
              baseTint={voiceBaseTint}
              activeTint={voiceTint}
              tintOpacity={primaryKaraokeOpacity(voiceLine, voiceActive, currentTimeMs)}
              baseSize={backgroundFontSize}
              lineHeight={animatedLyricsLineHeight}
              lineSettle={1}
              visibleKaraoke={voiceVisibleKaraoke}
              rightToLeft={readsRightToLeft(voice.text)}
              alignRight={rightToLeft}
              animateLetters={false}
              linePulseStrength={0}
              fontFamily={resolvedLyricsFontFamily}
              activation={textActivation}
            />
          ) : (
            <Text key={`background-${voiceIndex}`} style={voiceStyle}>{voice.text}</Text>
          );
        })}
      </TouchableOpacity>
    </Animated.View>
  );
}, (previous, next) => (
  previous.line === next.line
  && previous.index === next.index
  && previous.active === next.active
  && previous.activeLineIndex === next.activeLineIndex
  && previous.scrollLineIndex === next.scrollLineIndex
  && previous.lineEndTimeMs === next.lineEndTimeMs
  && previous.textPace === next.textPace
  && previous.lyricFontLoaded === next.lyricFontLoaded
  && previous.lineSyncedWordWaveEnabled === next.lineSyncedWordWaveEnabled
  && previous.lyricCascadeEnabled === next.lyricCascadeEnabled
  && previous.lyricCascadeStrength === next.lyricCascadeStrength
  && previous.activeLineMagnificationEnabled === next.activeLineMagnificationEnabled
  && previous.activeLineMagnificationStrength === next.activeLineMagnificationStrength
  && previous.lyricsFontSize === next.lyricsFontSize
  && previous.lyricsFontFamily === next.lyricsFontFamily
  && (!(next.active || (next.activeLineIndex >= 0 && Math.abs(next.index - next.activeLineIndex) <= 1))
    || previous.currentTimeMs === next.currentTimeMs)
  && previous.onSeek === next.onSeek
  && previous.onLineLayout === next.onLineLayout
));
LyricLineItem.displayName = 'LyricLineItem';

const PlayerLyricsView = ({
  trackId,
  lyrics,
  activeLineIndex,
  scrollLineIndex,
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
  activeLineMagnificationEnabled,
  activeLineMagnificationStrength,
  lyricsFontSize,
  lyricsFontFamily,
}: PlayerLyricsListProps) => {
  const [lyricFontLoaded] = useFonts({
    LyricsInter: require('../../../lyrics/assets/fonts/Inter-SemiBold.ttf'),
  });
  const scrollRef = useAnimatedRef<ScrollView>();
  const lineLayouts = useRef(new Map<number, { y: number; height: number }>());
  const contentHeight = useRef(0);
  const activeLineRef = useRef(scrollLineIndex);
  const viewportHeightRef = useRef(viewportHeight);
  const hasCenteredInitialLine = useRef(false);
  const layoutTrackId = useRef(trackId);
  const isManuallyScrolling = useRef(false);
  const pauseAutoScrollRef = useRef(false);
  const autoScrollFrame = useRef<number | null>(null);
  const scrollAnimationFrame = useRef<number | null>(null);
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
      : absoluteLyricEndTimeMs(line.timeMs, line.endTimeMs) ?? endTimeByStart.get(line.timeMs) ?? null);
  }, [durationMs, lyrics]);
  const timedLyrics = useMemo(() => lyrics.flatMap((line, index) => {
    const mainLine = toTimedLine(line, index, lineEndTimesByIndex[index] ?? null);
    const backgroundLines: TimedLine[] = (line.background ?? []).map((voice, voiceIndex) => {
      const voiceStartMs = voice.timeMs ?? mainLine.startMs;
      return {
        id: `${mainLine.id}-background-${voiceIndex}`,
        text: voice.text,
        startMs: voiceStartMs,
        endMs: absoluteLyricEndTimeMs(voiceStartMs, voice.endTimeMs) ?? mainLine.endMs,
        words: toTimedWords(voice.words),
      };
    });
    return [mainLine, ...backgroundLines];
  }), [lineEndTimesByIndex, lyrics]);
  const textPace = useMemo(() => paceLimit(timedLyrics), [timedLyrics]);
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
    activeLineRef.current = scrollLineIndex;
    viewportHeightRef.current = viewportHeight;
  }, [scrollLineIndex, viewportHeight]);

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
      duration: LYRIC_ACTIVE_HANDOFF_MS,
      easing: Easing.inOut(Easing.cubic),    /*kamal was here hhh*/
    });
  }, [activeLineIndex, activeLinePosition, currentTimeMs]);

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
    if (scrollAnimationFrame.current !== null) {
      cancelAnimationFrame(scrollAnimationFrame.current);
      scrollAnimationFrame.current = null;
    }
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
    stopScrollAnimation();

    if (!animated) {
      scrollAnimationY.value = targetY;
      scrollTargetY.value = targetY;
      scrollCascadeEnabled.value = false;
      scrollAnimationEnabled.value = true;
      return;
    }

    scrollAnimationY.value = scrollOffset.value;
    scrollTargetY.value = targetY;
    scrollCascadeEnabled.value = true;
    scrollAnimationEnabled.value = true;
    scrollAnimationFrame.current = requestAnimationFrame(() => {
      scrollAnimationFrame.current = null;
      scrollAnimationY.value = withSpring(targetY, LYRIC_SCROLL_SPRING);
    });
  }, [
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
    if (!pauseAutoScrollRef.current && !isManuallyScrolling.current && scrollLineIndex >= 0) {
      scheduleCenterLine(scrollLineIndex);
    }
  }, [scrollLineIndex, scheduleCenterLine, viewportHeight]);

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
                scrollLineIndex={scrollLineIndex}
                activeLinePosition={activeLinePosition}
                scrollPosition={scrollAnimationY}
                scrollTarget={scrollTargetY}
                scrollCascadeEnabled={scrollCascadeEnabled}
                scrollOffset={scrollOffset}
                viewportHeight={viewportHeight}
                currentTimeMs={currentTimeMs}
                lineEndTimeMs={lineEndTimesByIndex[index]}
                textPace={textPace}
                lyricFontLoaded={lyricFontLoaded}
                lineSyncedWordWaveEnabled={lineSyncedWordWaveEnabled}
                lyricCascadeEnabled={lyricCascadeEnabled}
                lyricCascadeStrength={lyricCascadeStrength}
                activeLineMagnificationEnabled={activeLineMagnificationEnabled}
                activeLineMagnificationStrength={activeLineMagnificationStrength}
                lyricsFontSize={lyricsFontSize}
                lyricsFontFamily={lyricsFontFamily}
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
  previous.scrollLineIndex === next.scrollLineIndex &&
  previous.currentTimeMs === next.currentTimeMs &&
  previous.durationMs === next.durationMs &&
  previous.lineSyncedWordWaveEnabled === next.lineSyncedWordWaveEnabled &&
  previous.lyricCascadeEnabled === next.lyricCascadeEnabled &&
  previous.lyricCascadeStrength === next.lyricCascadeStrength &&
  previous.activeLineMagnificationEnabled === next.activeLineMagnificationEnabled &&
  previous.activeLineMagnificationStrength === next.activeLineMagnificationStrength &&
  previous.lyricsFontSize === next.lyricsFontSize &&
  previous.lyricsFontFamily === next.lyricsFontFamily &&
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
  "But I’m walking right through hell",
  'And make it back home',
  "’Cause I’m not gonna go out all bad",
];

const LYRICS_PREVIEW_DURATION_MS = LYRICS_PREVIEW_TEXT.length * 1_250;
const LYRICS_PREVIEW_CYCLE_MS = LYRICS_PREVIEW_DURATION_MS + LYRIC_PRESENTATION_LEAD_MS;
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
  activeLineMagnificationEnabled,
  activeLineMagnificationStrength,
  lyricsFontSize,
  lyricsFontFamily,
}: Pick<PlayerLyricsProps,
  | 'lineSyncedWordWaveEnabled'
  | 'lyricCascadeEnabled'
  | 'lyricCascadeStrength'
  | 'activeLineMagnificationEnabled'
  | 'activeLineMagnificationStrength'
  | 'lyricsFontSize'
  | 'lyricsFontFamily'
>) => {
  const [currentTimeMs, setCurrentTimeMs] = React.useState(0);
  const previewStartedAt = useRef<number | null>(null);
  const pauseAutoScroll = useSharedValue(false);
  const scrollOffset = useSharedValue(0);
  const scrollGesture = useMemo(() => Gesture.Native(), []);
  const onSeek = useCallback(() => undefined, []);

  useEffect(() => {
    previewStartedAt.current = performance.now();
    let frame = 0;
    const tick = () => {
      setCurrentTimeMs((performance.now() - (previewStartedAt.current ?? 0)) % LYRICS_PREVIEW_CYCLE_MS);
      frame = requestAnimationFrame(tick);
    };
    frame = requestAnimationFrame(tick);
    return () => cancelAnimationFrame(frame);
  }, []);

  const presentationTimeMs = Math.min(currentTimeMs, LYRICS_PREVIEW_DURATION_MS)
    + LYRIC_PRESENTATION_LEAD_MS;
  const activeLineIndex = LYRICS_PREVIEW_LINES.reduce((activeIndex, line, index) =>
    line.timeMs !== null && line.timeMs <= presentationTimeMs ? index : activeIndex,
  -1);
  const scrollLineIndex = LYRICS_PREVIEW_LINES.reduce((activeIndex, line, index) =>
    line.timeMs !== null && line.timeMs <= presentationTimeMs + LYRIC_SCROLL_LEAD_MS ? index : activeIndex,
  -1);

  return (
    <PlayerLyricsList
      trackId="lyrics-motion-preview"
      lyrics={LYRICS_PREVIEW_LINES}
      activeLineIndex={activeLineIndex}
      scrollLineIndex={scrollLineIndex}
      currentTimeMs={presentationTimeMs}
      durationMs={LYRICS_PREVIEW_DURATION_MS}
      pauseAutoScroll={pauseAutoScroll}
      viewportHeight={238}
      scrollGesture={scrollGesture as unknown as PlayerLyricsProps['scrollGesture']}
      scrollOffset={scrollOffset}
      onSeek={onSeek}
      lineSyncedWordWaveEnabled={lineSyncedWordWaveEnabled}
      lyricCascadeEnabled={lyricCascadeEnabled}
      lyricCascadeStrength={lyricCascadeStrength}
      activeLineMagnificationEnabled={activeLineMagnificationEnabled}
      activeLineMagnificationStrength={activeLineMagnificationStrength}
      lyricsFontSize={lyricsFontSize}
      lyricsFontFamily={lyricsFontFamily}
    />
  );
};

const PlayerLyricsStatusView = (props: PlayerLyricsProps) => {
  const { currentTime, duration, playing } = useInterpolatedPlayerPlaybackStatus();
  const lastLivePlayback = useRef({
    trackId: props.trackId,
    currentTime,
    duration,
    playing,
  });
  if (!props.freezePlayback) {
    lastLivePlayback.current = {
      trackId: props.trackId,
      currentTime,
      duration,
      playing,
    };
  }
  const frozenPlayback = lastLivePlayback.current.trackId === props.trackId
    ? lastLivePlayback.current
    : { trackId: props.trackId, currentTime, duration, playing };
  const lyricTime = props.freezePlayback ? frozenPlayback.currentTime : currentTime;
  const lyricDuration = props.freezePlayback ? frozenPlayback.duration : duration;
  const lyricPlaying = props.freezePlayback ? false : playing;
  const displayLyrics = useMemo(
    () => createDisplayLyrics(props.lyrics, lyricDuration * 1000),
    [lyricDuration, props.lyrics],
  );
  const currentTimeMs = lyricTime * 1000
    + (lyricPlaying ? LYRIC_PRESENTATION_LEAD_MS : 0);
  const activeLineIndex = displayLyrics.reduce((activeIndex, line, index) =>
    line.text.trim().length > 0 && line.timeMs !== null && line.timeMs <= currentTimeMs
      ? index
      : activeIndex,
  -1);
  const scrollTimeMs = currentTimeMs + (lyricPlaying ? LYRIC_SCROLL_LEAD_MS : 0);
  const scrollLineIndex = displayLyrics.reduce((activeIndex, line, index) =>
    line.text.trim().length > 0 && line.timeMs !== null && line.timeMs <= scrollTimeMs
      ? index
      : activeIndex,
  -1);

  return (
    <PlayerLyricsList
      {...props}
      lyrics={displayLyrics}
      activeLineIndex={activeLineIndex}
      scrollLineIndex={scrollLineIndex}
      currentTimeMs={currentTimeMs}
      durationMs={lyricDuration * 1000}
    />
  );
};

export const PlayerLyrics = React.memo(PlayerLyricsStatusView, (previous, next) =>
  previous.trackId === next.trackId &&
  previous.lyrics === next.lyrics &&
  previous.freezePlayback === next.freezePlayback &&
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
  previous.activeLineMagnificationEnabled === next.activeLineMagnificationEnabled &&
  previous.activeLineMagnificationStrength === next.activeLineMagnificationStrength &&
  previous.onSeek === next.onSeek,
);
