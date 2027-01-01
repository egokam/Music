import { Circle, Defs, LinearGradient, Path, Rect, Stop, Svg } from 'react-native-svg';
import { ThemedText as Text, ThemedView as View } from '../../contexts/AppearanceThemeContext';
import type { PlaylistCoverDesignId } from '../../types';

type PlaylistArtworkDesign = {
  id: PlaylistCoverDesignId;
  name: string;
  colors: [string, string, string];
  theme: [string, string, string];
};

export const PLAYLIST_ARTWORK_DESIGNS: PlaylistArtworkDesign[] = [
  { id: 'aurora', name: 'Aurora', colors: ['#10283B', '#237B86', '#B5E2CB'], theme: ['#10212A', '#124044', '#225852'] },
  { id: 'orbit', name: 'Orbit', colors: ['#171436', '#4D3A96', '#8FE6EE'], theme: ['#17142B', '#272049', '#173C48'] },
  { id: 'bloom', name: 'Bloom', colors: ['#381429', '#B83E68', '#F4B078'], theme: ['#301522', '#502039', '#533321'] },
  { id: 'sunset', name: 'Sunset', colors: ['#35172B', '#D44B54', '#FFBE72'], theme: ['#32172A', '#5B232D', '#563621'] },
];

export const getPlaylistArtworkDesignPalette = (designId: PlaylistCoverDesignId) =>
  PLAYLIST_ARTWORK_DESIGNS.find((design) => design.id === designId)?.theme ?? PLAYLIST_ARTWORK_DESIGNS[0]!.theme;

export const PlaylistDesignArtwork = ({
  designId,
  title,
  size,
  borderRadius = 16,
}: {
  designId: PlaylistCoverDesignId;
  title: string;
  size: number;
  borderRadius?: number;
}) => {
  const design = PLAYLIST_ARTWORK_DESIGNS.find((item) => item.id === designId) ?? PLAYLIST_ARTWORK_DESIGNS[0]!;
  const gradientId = `playlist-design-${designId}`;
  const titleSize = Math.max(8, Math.min(22, size * 0.105));

  return (
    <View style={{ width: size, height: size, borderRadius, backgroundColor: design.colors[0], overflow: 'hidden' }}>
      <Svg width="100%" height="100%" viewBox="0 0 300 300" style={{ position: 'absolute', top: 0, right: 0, bottom: 0, left: 0 }}>
        <Defs>
          <LinearGradient id={gradientId} x1="0" y1="0" x2="1" y2="1">
            <Stop offset="0" stopColor={design.colors[0]} />
            <Stop offset="0.55" stopColor={design.colors[1]} />
            <Stop offset="1" stopColor={design.colors[2]} />
          </LinearGradient>
        </Defs>
        <Rect width="300" height="300" fill={`url(#${gradientId})`} />
        {designId === 'aurora' ? (
          <>
            <Circle cx="246" cy="44" r="92" fill={design.colors[2]} opacity="0.24" />
            <Path d="M-20 203C54 107 118 260 187 166c42-57 78-48 134-104v260H-20Z" fill={design.colors[2]} opacity="0.18" />
            <Path d="M-24 238c84-90 135 44 211-48 41-49 71-38 126-81v211H-24Z" fill={design.colors[0]} opacity="0.66" />
          </>
        ) : null}
        {designId === 'orbit' ? (
          <>
            <Circle cx="150" cy="138" r="106" fill="none" stroke={design.colors[2]} strokeWidth="2" opacity="0.55" />
            <Circle cx="150" cy="138" r="76" fill="none" stroke={design.colors[2]} strokeWidth="1.5" opacity="0.36" />
            <Circle cx="236" cy="70" r="22" fill={design.colors[2]} opacity="0.88" />
            <Circle cx="75" cy="198" r="11" fill={design.colors[1]} opacity="0.9" />
            <Path d="M31 236c45-33 92-41 151-27 34 8 62 6 94-8" fill="none" stroke={design.colors[2]} strokeWidth="3" opacity="0.48" />
          </>
        ) : null}
        {designId === 'bloom' ? (
          <>
            <Circle cx="150" cy="120" r="34" fill={design.colors[2]} opacity="0.92" />
            {[0, 60, 120, 180, 240, 300].map((angle) => {
              const radians = (angle * Math.PI) / 180;
              return <Circle key={angle} cx={150 + Math.cos(radians) * 54} cy={120 + Math.sin(radians) * 54} r="31" fill={design.colors[2]} opacity="0.48" />;
            })}
            <Path d="M150 184c-13 43-45 65-84 78m84-78c13 43 45 65 84 78" fill="none" stroke="#F3D6C5" strokeWidth="4" opacity="0.5" />
          </>
        ) : null}
        {designId === 'sunset' ? (
          <>
            <Circle cx="150" cy="122" r="62" fill={design.colors[2]} opacity="0.9" />
            <Path d="M0 178h300M0 195h300M0 217h300" stroke={design.colors[0]} strokeWidth="8" opacity="0.72" />
            <Path d="M-15 229c52-32 91-32 143 0s91 32 187 0v86H-15Z" fill={design.colors[0]} opacity="0.78" />
          </>
        ) : null}
        <Rect y="198" width="300" height="102" fill="#05040B" opacity="0.36" />
      </Svg>
      <View pointerEvents="none" style={{ position: 'absolute', left: 12, right: 12, top: '50%', transform: [{ translateY: -36 }], alignItems: 'center', justifyContent: 'center' }}>
        <Text numberOfLines={3} style={{ color: 'white', fontSize: titleSize, lineHeight: titleSize * 1.13, fontWeight: '800', textAlign: 'center', textShadowColor: 'rgba(0,0,0,0.5)', textShadowOffset: { width: 0, height: 2 }, textShadowRadius: 5 }}>
          {title}
        </Text>
      </View>
    </View>
  );
};
