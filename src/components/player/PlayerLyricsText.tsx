import { memo, useEffect, useMemo, useRef } from 'react';
import { PixelRatio, type TextStyle } from 'react-native';
import Animated, {
  Easing,
  cancelAnimation,
  interpolateColor,
  useAnimatedStyle,
  useSharedValue,
  withTiming,
  type SharedValue,
} from 'react-native-reanimated';
import {
  createLyricsTextData,
  createLyricsTextFrames,
  type LyricsTextData,
} from '../../../lyrics/src/lyrics/text';
import type { TimedLine } from '../../../lyrics/src/lyrics/engine';

const BASE_VERSE_SIZE = 27;
const VERSE_LINE_HEIGHT = 1.25;
const KARAOKE_REVEAL = 1.2;
const ACTIVE_LINE_PULSE_SCALE = 0.08;
const ACTIVE_LINE_PULSE_RISE = 3;
const FOREGROUND = '#f5f5f7';

type LyricsTextStyleProps = {
  baseTint: string;
  activeTint: string;
  tintOpacity: number;
  baseSize: number;
  lineSettle: number;
  visibleKaraoke: boolean;
  rightToLeft: boolean;
  alignRight: boolean;
  animateLetters: boolean;
  linePulseStrength: number;
  fontFamily?: string;
  activation?: SharedValue<number>;
};

type PlayerLyricsTextProps = LyricsTextStyleProps & {
  line: TimedLine;
  positionMs: number;
  pace?: number;
};

function clamp(value: number, low: number, high: number) {
  'worklet';
  return Math.max(low, Math.min(high, value));
}

const LyricsGlyph = memo(({
  character,
  fraction,
  baseTint,
  activeTint,
  tintOpacity,
  activation,
  wavePosition,
  characterCount,
  glow,
  shadowRadius,
  effectDurationMs,
  fontSize,
  lineHeight,
  fontFamily,
}: {
  character: string;
  fraction: LyricsTextData['fractions'][number];
  baseTint: string;
  activeTint: string;
  tintOpacity: number;
  activation?: SharedValue<number>;
  wavePosition: SharedValue<number>;
  characterCount: number;
  glow: number;
  shadowRadius: number;
  effectDurationMs: number;
  fontSize: number;
  lineHeight: number;
  fontFamily?: string;
}) => {
  const animatedGlow = useSharedValue(glow);
  useEffect(() => {
    cancelAnimation(animatedGlow);
    if (effectDurationMs <= 0) {
      animatedGlow.value = glow;
      return;
    }

    animatedGlow.value = withTiming(glow, { duration: effectDurationMs, easing: Easing.linear });
  }, [animatedGlow, effectDurationMs, glow]);
  useEffect(() => () => {
    cancelAnimation(animatedGlow);
  }, [animatedGlow]);

  const animatedStyle = useAnimatedStyle(() => {
    const lineActivation = activation ? clamp(activation.value, 0, 1) : 1;
    const edge = wavePosition.value;
    const softShare = KARAOKE_REVEAL / Math.max(characterCount * 0.52, 1);
    const edgeProgress = clamp((edge - fraction.start) / Math.max(softShare, 1e-5) + 1, 0, 1);
    const easedFill = edgeProgress * edgeProgress * (3 - 2 * edgeProgress);
    const currentBaseTint = interpolateColor(
      lineActivation,
      [0, 1],
      [baseTint, activeTint],
    );
    const color = interpolateColor(
      easedFill * tintOpacity,
      [0, 1],
      [currentBaseTint, FOREGROUND],
    );

    return {
      color,
      textShadowColor: animatedGlow.value > 0
        ? interpolateColor(lineActivation * animatedGlow.value, [0, 1], ['transparent', 'rgba(245,245,247,1)'])
        : 'transparent',
      textShadowOffset: { width: 0, height: 0 },
      textShadowRadius: shadowRadius * lineActivation,
    };
  }, [activeTint, activation, animatedGlow, baseTint, characterCount, fraction.end, fraction.start, shadowRadius, tintOpacity, wavePosition]);

  return (
    <Animated.Text
      style={[
        {
          color: baseTint,
          fontFamily,
          fontSize,
          lineHeight,
          includeFontPadding: false,
        },
        animatedStyle,
      ]}
    >
      {character}
    </Animated.Text>
  );
});
LyricsGlyph.displayName = 'LyricsGlyph';

export const PlayerLyricsText = memo(({
  line,
  positionMs,
  pace,
  baseTint,
  activeTint,
  tintOpacity,
  baseSize,
  lineSettle,
  visibleKaraoke,
  rightToLeft,
  alignRight,
  animateLetters,
  linePulseStrength,
  fontFamily,
  activation,
}: PlayerLyricsTextProps) => {
  const data = useMemo(() => createLyricsTextData(line, pace), [line, pace]);
  const wavePosition = useSharedValue(0);
  const pulsePosition = useSharedValue(0);
  const previousPosition = useRef<number | null>(null);
  const followsPlayback = visibleKaraoke || linePulseStrength > 0;
  const targetPosition = followsPlayback ? data.timeline.positionAt(positionMs) : 0;
  const lineDurationMs = line.endMs !== undefined ? line.endMs - line.startMs : 0;
  const targetPulsePosition = linePulseStrength > 0
    ? lineDurationMs > 0
      ? clamp((positionMs - line.startMs) / lineDurationMs, 0, 1)
      : targetPosition
    : 0;
  const previous = previousPosition.current;
  const playbackDelta = previous === null ? 0 : Math.abs(positionMs - previous);
  const effectDurationMs = playbackDelta === 0 || playbackDelta > 1_500
    ? 0
    : Math.max(30, Math.min(120, playbackDelta));
  const lineHeight = BASE_VERSE_SIZE * VERSE_LINE_HEIGHT;
  const frames = useMemo(() => createLyricsTextFrames(line, data, {
    positionMs,
    visibleKaraoke,
    baseTint,
    tintOpacity,
    baseSize,
    lineSettle,
    animateLetters,
    magnificationStrength: 0,
    pixelRatio: PixelRatio.get(),
  }), [animateLetters, baseSize, baseTint, data, line, lineSettle, positionMs, tintOpacity, visibleKaraoke]);
  const rootStyle = useAnimatedStyle(() => {
    const lineActivation = activation ? clamp(activation.value, 0, 1) : 1;
    const pulse = linePulseStrength > 0
      ? Math.sin(Math.PI * clamp(pulsePosition.value, 0, 1)) * linePulseStrength / 100 * lineActivation
      : 0;

    return {
      transform: [
        { translateY: -ACTIVE_LINE_PULSE_RISE * pulse },
        { scale: 1 + ACTIVE_LINE_PULSE_SCALE * pulse },
      ],
    };
  }, [activation, linePulseStrength, pulsePosition]);

  useEffect(() => {
    const previous = previousPosition.current;
    const delta = previous === null ? 0 : Math.abs(positionMs - previous);
    cancelAnimation(wavePosition);
    cancelAnimation(pulsePosition);

    if (previous === null || delta > 1_500) {
      wavePosition.value = targetPosition;
      pulsePosition.value = targetPulsePosition;
    } else {
      const duration = Math.max(40, Math.min(240, delta));
      wavePosition.value = withTiming(targetPosition, { duration, easing: Easing.linear });
      pulsePosition.value = withTiming(targetPulsePosition, { duration, easing: Easing.linear });
    }

    previousPosition.current = positionMs;
  }, [positionMs, pulsePosition, targetPosition, targetPulsePosition, wavePosition]);

  useEffect(() => () => {
    cancelAnimation(wavePosition);
    cancelAnimation(pulsePosition);
  }, [pulsePosition, wavePosition]);

  const textStyle: TextStyle = {
    color: baseTint,
    fontFamily,
    fontSize: baseSize,
    fontWeight: '600',
    lineHeight,
    writingDirection: rightToLeft ? 'rtl' : 'ltr',
    textAlign: alignRight ? 'right' : 'left',
    includeFontPadding: false,
  };

  return (
    <Animated.Text accessibilityRole="text" accessibilityLabel={line.text} style={[textStyle, rootStyle]}>
      {frames.map((frame, index) => (
        <LyricsGlyph
          key={`${index}-${frame.character}`}
          character={frame.character}
          fraction={frame.fraction}
          baseTint={baseTint}
          activeTint={activeTint}
          tintOpacity={visibleKaraoke ? tintOpacity : 0}
          activation={activation}
          wavePosition={wavePosition}
          characterCount={frames.length}
          glow={animateLetters ? frame.glow : 0}
          shadowRadius={frame.shadowRadius}
          effectDurationMs={effectDurationMs}
          fontSize={baseSize}
          lineHeight={lineHeight}
          fontFamily={fontFamily}
        />
      ))}
    </Animated.Text>
  );
});
PlayerLyricsText.displayName = 'PlayerLyricsText';
