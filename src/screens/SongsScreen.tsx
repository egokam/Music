import { useCallback, useContext, useEffect, useMemo, useRef, useState } from 'react';
import { ThemedSafeAreaView as SafeAreaView, ThemedScrollView as ScrollView, ThemedTouchableOpacity as TouchableOpacity, ThemedActivityIndicator as ActivityIndicator, ThemedText as Text, ThemedTextInput as TextInput, ThemedView as View, ThemedIcon as ThemedIonicons, useAppearanceTheme } from '../contexts/AppearanceThemeContext';
import {
  Alert,
  Animated,
  Platform,
  Easing,
  StyleSheet,
  useWindowDimensions,
} from 'react-native';
import { Button as SwiftUIButton, HStack as SwiftUIHStack, Host as SwiftUIHost, Image as SwiftUIImage, Text as SwiftUIText } from '@expo/ui/swift-ui';
import { accessibilityLabel, buttonBorderShape, buttonStyle, controlSize, disabled, font, foregroundColor, frame, labelStyle, tint } from '@expo/ui/swift-ui/modifiers';
import { Image as ExpoImage } from 'expo-image';
import { BlurView } from 'expo-blur';
import { LinearGradient } from 'expo-linear-gradient';
import Svg, { Path } from 'react-native-svg';
import { useFocusEffect } from '@react-navigation/native';
import { useSafeAreaInsets } from 'react-native-safe-area-context';
import { AlphabetIndex } from '../components/songs/AlphabetIndex';
import { SongListItem, type SongMenuAnchor } from '../components/songs/SongListItem';
import type { TrackActionsContextMenuOptions } from '../components/songs/TrackActionsSheet';
import { SongsControls } from '../components/songs/SongsControls';
import { SongsHeader, type SongsHeaderMenuItem } from '../components/songs/SongsHeader';
import { TrackActionsSheet } from '../components/songs/TrackActionsSheet';
import { SkeletonBlock, SkeletonPulse, TrackListSkeleton } from '../components/Skeleton';
import type { PlaylistCoverDesignId, PlaylistSummary, Track } from '../types';
import { getMusicApiHeaders, type TrackEditChanges } from '../services/MusicCatalogService';
import { LibrarySelectionBarContext } from '../contexts/PlaybackContext';
import { PlaylistDesignArtwork } from '../components/library/PlaylistDesignArtwork';

type SongSection = { title: string; data: Track[] };
type SongSortMode = 'playlist' | 'name' | 'dateAdded' | 'artist' | 'album' | 'releaseDate';

export type PlaylistDetailPresentation = {
  id: string;
  title: string;
  description?: string;
  artwork?: string | null;
  designId?: PlaylistCoverDesignId;
  palette: [string, string, string];
  isLocalFavorites?: boolean;
  isYouTubeMusicPlaylist?: boolean;
};

const collator = new Intl.Collator(undefined, { sensitivity: 'base', numeric: true });
const IOS_MAJOR_VERSION = Number.parseFloat(String(Platform.Version));
const SONGS_SKELETON_DELAY_MS = 300;
const EMPTY_TRACK_MENU_ANCHOR: SongMenuAnchor = { x: 0, y: 0, width: 0, height: 0 };

const normalizeSearchText = (value: string) => value.normalize('NFKD').replace(/\p{M}/gu, '').toLocaleLowerCase();

const getSectionTitle = (value: string) => {
  const firstVisibleCharacter = Array.from(value.normalize('NFKC').trim())
    .find((character) => !/[\p{M}\p{Cf}]/u.test(character));
  return firstVisibleCharacter && /\p{L}/u.test(firstVisibleCharacter)
    ? firstVisibleCharacter.toLocaleUpperCase()
    : '#';
};

const getDateAddedTimestamp = (track: Track) => {
  if (typeof track.dateAdded === 'number') return Number.isFinite(track.dateAdded) ? track.dateAdded : null;
  if (typeof track.dateAdded === 'string') {
    const timestamp = Date.parse(track.dateAdded);
    return Number.isFinite(timestamp) ? timestamp : null;
  }
  return null;
};

const rgbaFromHex = (hex: string, alpha: number) => {
  const normalized = hex.replace('#', '');
  const red = Number.parseInt(normalized.slice(0, 2), 16) || 0;
  const green = Number.parseInt(normalized.slice(2, 4), 16) || 0;
  const blue = Number.parseInt(normalized.slice(4, 6), 16) || 0;
  return `rgba(${red}, ${green}, ${blue}, ${alpha})`;
};

const mixHexWithTheme = (hex: string, isDark: boolean) => {
  const normalized = hex.replace('#', '');
  const target = isDark ? 0 : 255;
  const amount = isDark ? 0.16 : 0.42;
  const channel = (offset: number) => {
    const value = Number.parseInt(normalized.slice(offset, offset + 2), 16) || 0;
    return Math.round(value + (target - value) * amount).toString(16).padStart(2, '0');
  };
  return `#${channel(0)}${channel(2)}${channel(4)}`;
};

const saturateHex = (hex: string, amount: number) => {
  const normalized = hex.replace('#', '');
  const channels = [0, 2, 4].map((offset) => Number.parseInt(normalized.slice(offset, offset + 2), 16) || 0);
  const [red = 0, green = 0, blue = 0] = channels;
  const gray = red * 0.299 + green * 0.587 + blue * 0.114;
  const channel = (value: number) => Math.max(0, Math.min(255, Math.round(gray + (value - gray) * amount))).toString(16).padStart(2, '0');
  return `#${channel(red)}${channel(green)}${channel(blue)}`;
};

const PlaylistBackdropLayer = ({
  palette,
  isDark,
  backgroundColor,
}: {
  palette: [string, string, string];
  isDark: boolean;
  backgroundColor: string;
}) => {
  const waveDrift = useMemo(() => new Animated.ValueXY({ x: 0, y: 0 }), []);
  const wavePalette = palette.map((color) => saturateHex(mixHexWithTheme(color, isDark), isDark ? 1.24 : 1.2)) as [string, string, string];
  const waveOpacity = isDark ? 0.34 : 0.38;

  useEffect(() => {
    let stopped = false;
    let animation: Animated.CompositeAnimation | undefined;
    const driftToNextPoint = () => {
      if (stopped) return;
      animation = Animated.timing(waveDrift, {
        toValue: { x: (Math.random() - 0.5) * 34, y: (Math.random() - 0.5) * 26 },
        duration: 28000 + Math.random() * 18000,
        easing: Easing.inOut(Easing.ease),
        isInteraction: false,
        useNativeDriver: true,
      });
      animation.start(({ finished }) => {
        if (finished && !stopped) driftToNextPoint();
      });
    };
    driftToNextPoint();
    return () => {
      stopped = true;
      animation?.stop();
      waveDrift.stopAnimation();
    };
  }, [waveDrift]);

  return (
    <View pointerEvents="none" style={StyleSheet.absoluteFill}>
      <LinearGradient
        colors={[
          rgbaFromHex(wavePalette[0], isDark ? 0.92 : 0.84),
          rgbaFromHex(wavePalette[1], isDark ? 0.78 : 0.68),
          rgbaFromHex(wavePalette[2], isDark ? 0.54 : 0.48),
          backgroundColor,
        ]}
        locations={[0, 0.38, 0.68, 1]}
        start={{ x: 0.15, y: 0 }}
        end={{ x: 0.85, y: 1 }}
        style={StyleSheet.absoluteFill}
      />
      <Animated.View pointerEvents="none" style={[StyleSheet.absoluteFill, { transform: waveDrift.getTranslateTransform() }]}>
        <Svg width="100%" height="100%" viewBox="0 0 420 900" preserveAspectRatio="xMidYMid slice" style={StyleSheet.absoluteFill}>
          <Path
            d="M-35 255C45 185 115 365 205 290c94-79 160-29 250-104v246c-92 75-155 42-245 119-87 74-130-92-245-4Z"
            fill={rgbaFromHex(wavePalette[0], waveOpacity)}
          />
          <Path
            d="M-35 515c95-88 153 83 248 10 91-71 161-22 242-99v245c-90 68-160 31-244 106-93 83-151-83-246 4Z"
            fill={rgbaFromHex(wavePalette[1], waveOpacity * 0.9)}
          />
          <Path
            d="M-24 715c82-62 144 69 235 1 90-67 156-27 236-89"
            fill="none"
            stroke={rgbaFromHex(wavePalette[2], isDark ? 0.66 : 0.72)}
            strokeWidth="4"
          />
        </Svg>
      </Animated.View>
      <BlurView intensity={isDark ? 38 : 30} tint={isDark ? 'dark' : 'light'} style={StyleSheet.absoluteFill} />
      <LinearGradient
        colors={isDark
          ? ['rgba(0,0,0,0.06)', 'rgba(0,0,0,0.18)', 'rgba(0,0,0,0.64)']
          : ['rgba(255,255,255,0.02)', 'rgba(255,255,255,0.10)', 'rgba(255,255,255,0.40)']}
        locations={[0, 0.54, 1]}
        start={{ x: 0, y: 0 }}
        end={{ x: 0, y: 1 }}
        style={StyleSheet.absoluteFill}
      />
    </View>
  );
};

const PlaylistBackdrop = ({ palette }: { palette: [string, string, string] }) => {
  const { colors, isDark } = useAppearanceTheme();
  const backgroundColor = isDark ? '#08090B' : colors.background;
  const [visiblePalette, setVisiblePalette] = useState(palette);
  const [incomingPalette, setIncomingPalette] = useState<[string, string, string] | null>(null);
  const incomingOpacity = useMemo(() => new Animated.Value(0), []);
  const visiblePaletteKey = useRef(palette.join('|'));

  useEffect(() => {
    const nextKey = palette.join('|');
    if (visiblePaletteKey.current === nextKey) return;
    visiblePaletteKey.current = nextKey;
    let cancelled = false;
    let secondFrame: number | undefined;
    const firstFrame = requestAnimationFrame(() => {
      if (cancelled) return;
      setIncomingPalette(palette);
      incomingOpacity.setValue(0);
      secondFrame = requestAnimationFrame(() => {
        if (cancelled) return;
        Animated.timing(incomingOpacity, {
          toValue: 1,
          duration: 680,
          easing: Easing.out(Easing.cubic),
          useNativeDriver: true,
        }).start(({ finished }) => {
          if (!finished || cancelled) return;
          setVisiblePalette(palette);
          setIncomingPalette(null);
          incomingOpacity.setValue(0);
        });
      });
    });

    return () => {
      cancelled = true;
      cancelAnimationFrame(firstFrame);
      if (secondFrame !== undefined) cancelAnimationFrame(secondFrame);
      incomingOpacity.stopAnimation();
    };
  }, [incomingOpacity, palette]);

  return (
    <View pointerEvents="none" style={[StyleSheet.absoluteFill, { top: -24 }]}>
      <PlaylistBackdropLayer palette={visiblePalette} isDark={isDark} backgroundColor={backgroundColor} />
      {incomingPalette ? (
        <Animated.View pointerEvents="none" style={[StyleSheet.absoluteFill, { opacity: incomingOpacity }]}>
          <PlaylistBackdropLayer palette={incomingPalette} isDark={isDark} backgroundColor={backgroundColor} />
        </Animated.View>
      ) : null}
    </View>
  );
};

const PlaylistHero = ({
  playlist,
  onPlay,
  onShuffle,
  onAddSongs,
  trackCount,
}: {
  playlist: PlaylistDetailPresentation;
  onPlay: () => void;
  onShuffle: () => void;
  onAddSongs?: () => void;
  trackCount: number;
}) => {
  const { colors, isDark } = useAppearanceTheme();
  const { width } = useWindowDimensions();
  const coverSize = Math.max(200, Math.min(width * 0.56, 350));
  const playButtonWidth = Math.min(130, Math.max(120, width - 200));
  const primaryText = isDark ? '#FFFFFF' : colors.text;
  const secondaryText = isDark ? 'rgba(255,255,255,0.66)' : colors.secondaryText;
  const quietControlBackground = isDark ? 'rgba(255,255,255,0.10)' : 'rgba(0,0,0,0.08)';
  const playForeground = isDark ? '#211619' : '#FFFFFF';
  const artworkSource = playlist.artwork
    ? { uri: playlist.artwork, ...(playlist.artwork.startsWith('http') && !playlist.isYouTubeMusicPlaylist ? { headers: getMusicApiHeaders() } : {}) }
    : null;

  return (
    <View style={{ alignItems: 'center', paddingHorizontal: 24, paddingTop: 22, paddingBottom: 28 }}>
      {playlist.isLocalFavorites ? (
        <View style={{ width: coverSize, height: coverSize, borderRadius: 17, backgroundColor: '#FFFFFF', alignItems: 'center', justifyContent: 'center' }}>
          <ThemedIonicons name="star" size={Math.round(coverSize * 0.34)} color="#FA5265" />
        </View>
      ) : playlist.designId ? (
        <PlaylistDesignArtwork designId={playlist.designId} title={playlist.title} size={coverSize} borderRadius={17} />
      ) : artworkSource ? (
        <ExpoImage
          source={artworkSource}
          contentFit="cover"
          transition={420}
          style={{ width: coverSize, height: coverSize, borderRadius: 17, backgroundColor: 'rgba(255,255,255,0.08)' }}
        />
      ) : (
        <View style={{ width: coverSize, height: coverSize, borderRadius: 17, backgroundColor: 'rgba(255,255,255,0.08)', alignItems: 'center', justifyContent: 'center' }}>
          <ThemedIonicons name="musical-notes" size={52} color="rgba(255,255,255,0.68)" />
        </View>
      )}
      <Text
        accessibilityRole="header"
        style={{ color: primaryText, fontSize: 25, lineHeight: 32, fontWeight: '800', textAlign: 'center', marginTop: 20, maxWidth: '100%' }}
      >
        {playlist.title}
      </Text>
      <Text numberOfLines={3} style={{ color: secondaryText, fontSize: 16, lineHeight: 21, fontWeight: '600', textAlign: 'center', marginTop: 7 }}>
        {playlist.description?.trim() || 'Playlist'}
      </Text>

      <View style={{ width: '100%', flexDirection: 'row', alignItems: 'center', justifyContent: 'center', gap: 23, marginTop: 18 }}>
        {Platform.OS === 'ios' ? (
          <>
            <SwiftUIHost style={{ width: 58, height: 58 }} alignment="center" colorScheme={isDark ? 'dark' : 'light'}>
              <SwiftUIButton
                label="Shuffle playlist"
                systemImage="shuffle"
                onPress={onShuffle}
                modifiers={[
                  buttonStyle(IOS_MAJOR_VERSION >= 26 ? 'glass' : 'bordered'),
                  buttonBorderShape('circle'),
                  controlSize('large'),
                  labelStyle('iconOnly'),
                  tint(primaryText),
                  frame({ width: 54, height: 54, alignment: 'center' }),
                  accessibilityLabel('Shuffle playlist'),
                  disabled(trackCount === 0),
                ]}
              />
            </SwiftUIHost>
            <SwiftUIHost style={{ width: playButtonWidth + 8, height: 62 }} alignment="center" colorScheme={isDark ? 'dark' : 'light'}>
              <SwiftUIButton
                onPress={onPlay}
                modifiers={[
                  buttonStyle(IOS_MAJOR_VERSION >= 26 ? 'glassProminent' : 'borderedProminent'),
                  buttonBorderShape('capsule'),
                  controlSize('large'),
                  tint(isDark ? 'white' : colors.accent),
                  accessibilityLabel('Play playlist'),
                  disabled(trackCount === 0),
                ]}
              >
                <SwiftUIHStack
                  spacing={8}
                  alignment="center"
                  modifiers={[frame({ width: playButtonWidth, height: 23, alignment: 'center' })]}
                >
                  <SwiftUIImage systemName="play.fill" size={19} color={playForeground} />
                  <SwiftUIText modifiers={[font({ size: 17, weight: 'bold' }), foregroundColor(playForeground)]}>Play</SwiftUIText>
                </SwiftUIHStack>
              </SwiftUIButton>
            </SwiftUIHost>
            {onAddSongs ? (
              <SwiftUIHost style={{ width: 58, height: 58 }} alignment="center" colorScheme={isDark ? 'dark' : 'light'}>
                <SwiftUIButton
                  label="Add songs to playlist"
                  systemImage="plus"
                  onPress={onAddSongs}
                  modifiers={[
                    buttonStyle(IOS_MAJOR_VERSION >= 26 ? 'glass' : 'bordered'),
                    buttonBorderShape('circle'),
                    controlSize('large'),
                    labelStyle('iconOnly'),
                    tint(primaryText),
                    frame({ width: 54, height: 54, alignment: 'center' }),
                    accessibilityLabel('Add songs to playlist'),
                  ]}
                />
              </SwiftUIHost>
            ) : null}
          </>
        ) : (
          <>
            <TouchableOpacity
              onPress={onShuffle}
              disabled={trackCount === 0}
              accessibilityRole="button"
              accessibilityLabel="Shuffle playlist"
              style={{ width: 54, height: 54, borderRadius: 27, alignItems: 'center', justifyContent: 'center', backgroundColor: quietControlBackground, opacity: trackCount === 0 ? 0.45 : 1 }}
            >
              <ThemedIonicons name="shuffle" size={24} color={primaryText} />
            </TouchableOpacity>
            <TouchableOpacity
              onPress={onPlay}
              disabled={trackCount === 0}
              accessibilityRole="button"
              accessibilityLabel="Play playlist"
              style={{ minWidth: 156, height: 54, borderRadius: 28, paddingHorizontal: 28, flexDirection: 'row', alignItems: 'center', justifyContent: 'center', gap: 8, backgroundColor: isDark ? '#FFFFFF' : colors.accent, opacity: trackCount === 0 ? 0.55 : 1 }}
            >
              <ThemedIonicons name="play" size={20} color={playForeground} />
              <Text style={{ color: playForeground, fontSize: 17, fontWeight: '800' }}>Play</Text>
            </TouchableOpacity>
            {onAddSongs ? (
              <TouchableOpacity
                onPress={onAddSongs}
                accessibilityRole="button"
                accessibilityLabel="Add songs to playlist"
                style={{ width: 54, height: 54, borderRadius: 27, alignItems: 'center', justifyContent: 'center', backgroundColor: quietControlBackground }}
              >
                <ThemedIonicons name="add" size={28} color={primaryText} />
              </TouchableOpacity>
            ) : null}
          </>
        )}
      </View>
      <View style={{ width: '100%', height: StyleSheet.hairlineWidth, backgroundColor: isDark ? 'rgba(255,255,255,0.20)' : colors.separator, marginTop: 28 }} />
    </View>
  );
};

const SongsLoadingSkeleton = ({
  onBack,
  title,
  topInsetCompensation,
  showHeaderMoreButton = true,
}: {
  onBack: () => void;
  title: string;
  topInsetCompensation: number;
  showHeaderMoreButton?: boolean;
}) => {
  const [visible, setVisible] = useState(false);

  useEffect(() => {
    const timeout = setTimeout(() => setVisible(true), SONGS_SKELETON_DELAY_MS);
    return () => clearTimeout(timeout);
  }, []);

  if (!visible) return <SafeAreaView style={{ flex: 1, backgroundColor: '#000000' }} edges={['top']} />;

  return (
    <SafeAreaView style={{ flex: 1, backgroundColor: '#000000' }} edges={['top']}>
      <View style={{ flex: 1, marginTop: -topInsetCompensation }}>
      <ScrollView
        style={StyleSheet.absoluteFill}
        showsVerticalScrollIndicator={false}
        contentContainerStyle={{ paddingTop: 58, paddingBottom: 190 }}
      >
        <SkeletonPulse style={{ paddingHorizontal: 20, paddingTop: 12, paddingBottom: 8 }}>
          <View style={{ height: 46 }} />
          <SkeletonBlock style={{ height: 44, borderRadius: 24, marginTop: 14 }} />
          <View style={{ flexDirection: 'row', gap: 14, marginTop: 24 }}>
            <SkeletonBlock style={{ flex: 1, height: 46, borderRadius: 24 }} />
            <SkeletonBlock style={{ flex: 1, height: 46, borderRadius: 24 }} />
          </View>
        </SkeletonPulse>

        <SkeletonPulse style={{ paddingTop: 20 }}>
          <View style={{ height: 27, paddingHorizontal: 20, justifyContent: 'center' }}>
            <SkeletonBlock style={{ width: 23, height: 23, borderRadius: 7 }} />
          </View>
          {Array.from({ length: 9 }, (_, index) => (
            <View
              key={index}
              style={{ minHeight: 64, paddingLeft: 20, flexDirection: 'row', alignItems: 'center' }}
            >
              <SkeletonBlock style={{ width: 50, height: 50, borderRadius: 7 }} />
              <View
                style={{
                  flex: 1,
                  minWidth: 0,
                  height: 64,
                  marginLeft: 12,
                  paddingRight: 8,
                  borderBottomWidth: index === 8 ? 0 : 1,
                  borderBottomColor: '#2C2C2E',
                  justifyContent: 'center',
                }}
              >
                <SkeletonBlock style={{ width: `${index % 2 === 0 ? 72 : 60}%`, height: 18, borderRadius: 8 }} />
                <SkeletonBlock style={{ width: '42%', height: 14, borderRadius: 7, marginTop: 4 }} />
              </View>
              <View
                style={{
                  width: 86,
                  height: 64,
                  paddingLeft: 8,
                  paddingRight: 16,
                  borderBottomWidth: index === 8 ? 0 : 1,
                  borderBottomColor: '#2C2C2E',
                  flexDirection: 'row',
                  alignItems: 'center',
                  justifyContent: 'space-between',
                }}
              >
                <SkeletonBlock style={{ width: 19, height: 19, borderRadius: 10 }} />
                <SkeletonBlock style={{ width: 26, height: 26, borderRadius: 13 }} />
              </View>
            </View>
          ))}
        </SkeletonPulse>
      </ScrollView>

      <View
        pointerEvents="none"
        style={{ position: 'absolute', top: 80, left: 20, right: 20, height: 46, zIndex: 16, elevation: 16 }}
      >
        <SkeletonPulse>
          <SkeletonBlock style={{ width: Math.min(230, Math.max(116, title.length * 21)), height: 40, borderRadius: 10 }} />
        </SkeletonPulse>
      </View>
      <SongsHeader onBack={onBack} onToggleSort={() => undefined} showMoreButton={showHeaderMoreButton} liquidGlass />
      </View>
    </SafeAreaView>
  );
};

export const SongsScreen = ({
  title = 'Songs',
  onBack,
  onSelectTrack,
  onPlayAll,
  onShuffle,
  tracks,
  apiConnected,
  apiInitializing,
  isLoadingTracks,
  loadError,
  downloadedTrackIds,
  downloadingTrackIds,
  onSearch,
  onConnect,
  onDownload,
  onPlayNext,
  onToggleFavorite,
  onAddToPlaylist,
  onCreatePlaylist,
  onSaveTrack,
  onDeleteTrack,
  onDeleteDownloadedTracks,
  onOpenAddSongs,
  addToPlaylistMode = false,
  addedPlaylistTrackIds = [],
  addingPlaylistTrackIds = [],
  onAddPlaylistTrack,
  playlists = [],
  hasActiveTrack = false,
  offlineMode = false,
  showTrackActions = true,
  playlistMode = false,
  onRemoveFromPlaylist,
  emptyMessage = 'No songs found',
  headerMenuItems = [],
  playlistDetail,
  showHeaderMoreButton = true,
}: {
  title?: string;
  onBack: () => void;
  onSelectTrack: (track: Track, queue?: Track[]) => void;
  onPlayAll: (queue?: Track[]) => void;
  onShuffle: (queue?: Track[]) => void;
  tracks: Track[];
  apiConnected: boolean;
  apiInitializing: boolean;
  isLoadingTracks: boolean;
  loadError: string | null;
  downloadedTrackIds: string[];
  downloadingTrackIds: string[];
  onSearch: (query?: string) => Promise<void>;
  onConnect: (token: string) => Promise<void>;
  onDownload: (track: Track) => Promise<Track>;
  onPlayNext: (track: Track) => void;
  onToggleFavorite: (track: Track) => Promise<Track>;
  onAddToPlaylist: (playlistId: string, track: Track) => Promise<void>;
  onCreatePlaylist: (name: string) => Promise<PlaylistSummary>;
  onSaveTrack: (track: Track, changes: TrackEditChanges) => Promise<void>;
  onDeleteTrack: (track: Track) => Promise<void>;
  onDeleteDownloadedTracks?: (trackIds: string[]) => Promise<number>;
  onOpenAddSongs?: () => void;
  addToPlaylistMode?: boolean;
  addedPlaylistTrackIds?: string[];
  addingPlaylistTrackIds?: string[];
  onAddPlaylistTrack?: (track: Track) => Promise<void>;
  playlists?: PlaylistSummary[];
  hasActiveTrack?: boolean;
  offlineMode?: boolean;
  showTrackActions?: boolean;
  playlistMode?: boolean;
  onRemoveFromPlaylist?: (track: Track) => Promise<void>;
  emptyMessage?: string;
  headerMenuItems?: SongsHeaderMenuItem[];
  playlistDetail?: PlaylistDetailPresentation;
  showHeaderMoreButton?: boolean;
}) => {
  const { colors, isDark } = useAppearanceTheme();
  const listRef = useRef<Animated.SectionList<Track, SongSection>>(null);
  const pendingLetterSection = useRef<number | null>(null);
  const letterScrollRetries = useRef(0);
  const letterScrollRetryTimeout = useRef<ReturnType<typeof setTimeout> | null>(null);
  const scrollY = useMemo(() => new Animated.Value(0), []);
  const insets = useSafeAreaInsets();
  const topInsetCompensation = Math.max(0, insets.top - 24);
  const [search, setSearch] = useState('');
  const [ascending, setAscending] = useState(true);
  const [sortMode, setSortMode] = useState<SongSortMode>(playlistDetail ? 'playlist' : 'name');
  const [pairingCode, setPairingCode] = useState('');
  const [showPairingForm, setShowPairingForm] = useState(false);
  const [connectionError, setConnectionError] = useState<string | null>(null);
  const [connecting, setConnecting] = useState(false);
  const [selectedTrack, setSelectedTrack] = useState<{
    track: Track;
    anchor: SongMenuAnchor;
    initialPage?: 'edit' | 'playlist';
  } | null>(null);
  const [selectionMode, setSelectionMode] = useState(false);
  const [selectionType, setSelectionType] = useState<'songs' | 'favorites' | 'downloads' | null>(null);
  const [selectedDownloadIds, setSelectedDownloadIds] = useState<Set<string>>(() => new Set());
  const [deletingSelected, setDeletingSelected] = useState(false);
  const [freedStorageMessage, setFreedStorageMessage] = useState<string | null>(null);
  const waitingForInitialTracks = (apiInitializing || isLoadingTracks) && tracks.length === 0;
  const freedMessageTimeout = useRef<ReturnType<typeof setTimeout> | null>(null);
  const selectionToolbarActive = selectionMode && selectionType !== null;
  const selectionBarContext = useContext(LibrarySelectionBarContext);
  const setSelectionBar = selectionBarContext?.setBar;

  useEffect(() => () => {
    if (freedMessageTimeout.current) clearTimeout(freedMessageTimeout.current);
    if (letterScrollRetryTimeout.current) clearTimeout(letterScrollRetryTimeout.current);
  }, []);

  useEffect(() => {
    if (!apiConnected) return;
    const timeout = setTimeout(() => void onSearch(search), 250);
    return () => clearTimeout(timeout);
  }, [apiConnected, onSearch, search]);

  const sections = useMemo(() => {
    const normalizedSearch = normalizeSearchText(search.trim());
    const filteredTracks = tracks.filter((track) =>
      normalizeSearchText(`${track.title} ${track.artist} ${track.album}`).includes(normalizedSearch),
    );

    const catalogOrder = new Map(tracks.map((track, index) => [track.id, index]));
    if (sortMode === 'dateAdded') {
      const allTracksHaveDates = filteredTracks.every((track) => getDateAddedTimestamp(track) !== null);
      filteredTracks.sort((first, second) => {
        const firstDate = getDateAddedTimestamp(first);
        const secondDate = getDateAddedTimestamp(second);
        const order = allTracksHaveDates && firstDate !== null && secondDate !== null
          ? firstDate - secondDate
          : (catalogOrder.get(first.id) ?? 0) - (catalogOrder.get(second.id) ?? 0);
        return ascending ? order : -order;
      });
    } else if (sortMode !== 'playlist') {
      const sortValue = (track: Track) => {
        if (sortMode === 'artist') return track.artist;
        if (sortMode === 'album') return track.album;
        if (sortMode === 'releaseDate') return String(track.year ?? '');
        return track.title;
      };
      filteredTracks.sort((first, second) => {
        if (sortMode === 'releaseDate') {
          const order = (first.year ?? 0) - (second.year ?? 0);
          return ascending ? order : -order;
        }
        const firstValue = sortValue(first);
        const secondValue = sortValue(second);
        const firstSection = getSectionTitle(firstValue);
        const secondSection = getSectionTitle(secondValue);
        let order = 0;

        if (firstSection === '#' && secondSection !== '#') order = 1;
        else if (firstSection !== '#' && secondSection === '#') order = -1;
        else order = collator.compare(firstSection, secondSection);

        if (order === 0) order = collator.compare(firstValue, secondValue);
        if (order === 0 && sortMode !== 'name') order = collator.compare(first.title, second.title);
        return ascending ? order : -order;
      });
    }

    if (playlistDetail) return [{ title: '', data: filteredTracks }];

    const groups = new Map<string, Track[]>();
    filteredTracks.forEach((track) => {
      const sectionTitle = sortMode === 'dateAdded'
        ? 'Recently Added'
        : getSectionTitle(sortMode === 'artist' ? track.artist : track.title);
      const currentSongs = groups.get(sectionTitle) ?? [];
      currentSongs.push(track);
      groups.set(sectionTitle, currentSongs);
    });

    return Array.from(groups, ([title, data]) => ({ title, data }));
  }, [ascending, playlistDetail, search, sortMode, tracks]);
  const playQueue = useMemo(() => sections.flatMap((section) => section.data), [sections]);

  const downloadIds = useMemo(() => new Set(downloadedTrackIds), [downloadedTrackIds]);
  const downloadingIds = useMemo(() => new Set(downloadingTrackIds), [downloadingTrackIds]);
  const addedPlaylistIds = useMemo(() => new Set(addedPlaylistTrackIds), [addedPlaylistTrackIds]);
  const addingPlaylistIds = useMemo(() => new Set(addingPlaylistTrackIds), [addingPlaylistTrackIds]);
  const allTracksSelected = tracks.length > 0 && selectedDownloadIds.size === tracks.length;
  const canReplacePairingCode = Boolean(loadError && /valid.*musiqapp.*api.*token|api token.*required|\b401\b/i.test(loadError));

  const toggleSelectAllTracks = useCallback(() => {
    if (allTracksSelected) {
      setSelectedDownloadIds(new Set());
      return;
    }
    setSelectedDownloadIds(new Set(tracks.map((track) => track.id)));
  }, [allTracksSelected, tracks]);

  const deleteSelectedDownloads = useCallback(async () => {
    if (!onDeleteDownloadedTracks || selectedDownloadIds.size === 0 || deletingSelected) return;
    setDeletingSelected(true);
    try {
      const freedBytes = await onDeleteDownloadedTracks([...selectedDownloadIds]);
      setSelectionMode(false);
      setSelectionType(null);
      setSelectedDownloadIds(new Set());
      setFreedStorageMessage(`${(freedBytes / (1024 * 1024)).toFixed(2)} MB has been freed`);
      if (freedMessageTimeout.current) clearTimeout(freedMessageTimeout.current);
      freedMessageTimeout.current = setTimeout(() => setFreedStorageMessage(null), 1000);
    } catch (error) {
      Alert.alert('Could not delete downloads', error instanceof Error ? error.message : 'Please try again.');
    } finally {
      setDeletingSelected(false);
    }
  }, [deletingSelected, onDeleteDownloadedTracks, selectedDownloadIds]);

  const cancelDownloadSelection = useCallback(() => {
    setSelectionMode(false);
    setSelectionType(null);
    setSelectedDownloadIds(new Set());
  }, []);

  const deleteSelectedSongs = useCallback(async () => {
    if (selectedDownloadIds.size === 0 || deletingSelected) return;
    setDeletingSelected(true);
    const failedIds = new Set<string>();
    const errors: string[] = [];
    try {
      for (const trackId of selectedDownloadIds) {
        const track = tracks.find((item) => item.id === trackId);
        if (!track) continue;
        try {
          await onDeleteTrack(track);
        } catch (error) {
          failedIds.add(trackId);
          errors.push(`${track.title}: ${error instanceof Error ? error.message : 'Please try again.'}`);
        }
      }

      setSelectedDownloadIds(failedIds);
      if (failedIds.size === 0) {
        setSelectionMode(false);
        setSelectionType(null);
      } else {
        Alert.alert(
          'Some songs could not be deleted',
          `${selectedDownloadIds.size - failedIds.size} deleted.\n${errors.join('\n')}`,
        );
      }
    } finally {
      setDeletingSelected(false);
    }
  }, [deletingSelected, onDeleteTrack, selectedDownloadIds, tracks]);

  const confirmDeleteSelectedSongs = useCallback(() => {
    if (selectedDownloadIds.size === 0 || deletingSelected) return;
    Alert.alert(
      'Delete selected songs?',
      `${selectedDownloadIds.size} ${selectedDownloadIds.size === 1 ? 'song' : 'songs'} will be deleted from your library. This cannot be undone.`,
      [
        { text: 'Cancel', style: 'cancel' },
        { text: 'Delete', style: 'destructive', onPress: () => void deleteSelectedSongs() },
      ],
    );
  }, [deleteSelectedSongs, deletingSelected, selectedDownloadIds]);

  const removeSelectedFavorites = useCallback(async () => {
    if (selectedDownloadIds.size === 0 || deletingSelected) return;
    setDeletingSelected(true);
    const failedIds = new Set<string>();
    const errors: string[] = [];
    try {
      for (const trackId of selectedDownloadIds) {
        const track = tracks.find((item) => item.id === trackId);
        if (!track) continue;
        try {
          await onToggleFavorite(track);
        } catch (error) {
          failedIds.add(trackId);
          errors.push(`${track.title}: ${error instanceof Error ? error.message : 'Please try again.'}`);
        }
      }

      setSelectedDownloadIds(failedIds);
      if (failedIds.size === 0) {
        setSelectionMode(false);
        setSelectionType(null);
      } else {
        Alert.alert(
          'Some favorites could not be removed',
          `${selectedDownloadIds.size - failedIds.size} removed.\n${errors.join('\n')}`,
        );
      }
    } finally {
      setDeletingSelected(false);
    }
  }, [deletingSelected, onToggleFavorite, selectedDownloadIds, tracks]);

  const confirmRemoveSelectedFavorites = useCallback(() => {
    if (selectedDownloadIds.size === 0 || deletingSelected) return;
    const count = selectedDownloadIds.size;
    Alert.alert(
      'Remove selected favorites?',
      `${count} ${count === 1 ? 'song' : 'songs'} will be removed from Favorites. They will stay in your library.`,
      [
        { text: 'Cancel', style: 'cancel' },
        { text: 'Remove', onPress: () => void removeSelectedFavorites() },
      ],
    );
  }, [deletingSelected, removeSelectedFavorites, selectedDownloadIds]);

  useEffect(() => {
    if (!setSelectionBar) return;
    if (!selectionToolbarActive || !selectionType) {
      setSelectionBar(null);
      return;
    }

    setSelectionBar({
      selectionType,
      selectedCount: selectedDownloadIds.size,
      allSelected: allTracksSelected,
      canSelectAll: tracks.length > 0,
      deleting: deletingSelected,
      actionLabel: selectionType === 'favorites' ? 'Remove' : undefined,
      onToggleSelectAll: toggleSelectAllTracks,
      onCancel: cancelDownloadSelection,
      onDelete: selectionType === 'songs'
        ? confirmDeleteSelectedSongs
        : selectionType === 'favorites' ? confirmRemoveSelectedFavorites : () => { void deleteSelectedDownloads(); },
    });
  }, [
    allTracksSelected,
    cancelDownloadSelection,
    confirmDeleteSelectedSongs,
    confirmRemoveSelectedFavorites,
    deleteSelectedDownloads,
    deletingSelected,
    selectedDownloadIds.size,
    selectionToolbarActive,
    selectionType,
    setSelectionBar,
    toggleSelectAllTracks,
    tracks.length,
  ]);

  useFocusEffect(useCallback(() => () => {
    setSelectionBar?.(null);
    setSelectionMode(false);
    setSelectionType(null);
    setSelectedDownloadIds(new Set());
  }, [setSelectionBar]));

  const download = async (track: Track) => {
    try {
      await onDownload(track);
    } catch (error) {
      Alert.alert('Download failed', error instanceof Error ? error.message : 'Could not save this track.');
    }
  };

  const connect = async () => {
    setConnecting(true);
    setConnectionError(null);
    try {
      await onConnect(pairingCode);
      setPairingCode('');
      setShowPairingForm(false);
    } catch (error) {
      setConnectionError(error instanceof Error ? error.message : 'Could not connect to your VPS library.');
    } finally {
      setConnecting(false);
    }
  };

  const jumpToLetter = (letter: string) => {
    if (sections.length === 0) return;

    const exactSection = sections.findIndex((section) => section.title === letter);
    const nextSection = sections.findIndex((section) =>
      ascending ? section.title >= letter : section.title <= letter,
    );
    const sectionIndex = exactSection >= 0 ? exactSection : nextSection >= 0 ? nextSection : sections.length - 1;

    pendingLetterSection.current = sectionIndex;
    letterScrollRetries.current = 0;
    if (letterScrollRetryTimeout.current) clearTimeout(letterScrollRetryTimeout.current);
    listRef.current?.scrollToLocation({ sectionIndex, itemIndex: 0, animated: true, viewPosition: 0 });
  };

  const recoverLetterScroll = ({ index, averageItemLength }: {
    index: number;
    highestMeasuredFrameIndex: number;
    averageItemLength: number;
  }) => {
    const list = listRef.current;
    const sectionIndex = pendingLetterSection.current;
    if (!list || sectionIndex === null) return;

    // First move near the unmeasured row, then retry once it has entered the render window.
    if (averageItemLength > 0) {
      list.getScrollResponder()?.scrollTo({ y: Math.max(0, index * averageItemLength), animated: false });
    }
    if (letterScrollRetries.current >= 2) {
      pendingLetterSection.current = null;
      return;
    }

    letterScrollRetries.current += 1;
    letterScrollRetryTimeout.current = setTimeout(() => {
      listRef.current?.scrollToLocation({
        sectionIndex,
        itemIndex: 0,
        animated: false,
        viewPosition: 0,
      });
    }, 80);
  };

  const scrollHandler = useMemo(
    () => Animated.event([{ nativeEvent: { contentOffset: { y: scrollY } } }], { useNativeDriver: true }),
    [scrollY],
  );
  const songsBannerOffset = scrollY.interpolate({
    inputRange: [0, 22, 72, 204],
    outputRange: [22, 0, 0, -132],
    extrapolate: 'clamp',
  });
  const topFadeOpacity = scrollY.interpolate({
    inputRange: [0, 10, 26],
    outputRange: [0, 0.75, 1],
    extrapolate: 'clamp',
  });
  const catalogSortMenuItem: SongsHeaderMenuItem = {
    label: 'Sort By',
    icon: 'swap-vertical',
    onPress: () => undefined,
    submenu: [
      {
        label: 'Name A–Z–#',
        icon: sortMode === 'name' && ascending ? 'checkmark' : 'radio-button-off',
        onPress: () => { setSortMode('name'); setAscending(true); },
      },
      {
        label: 'Name #–A–Z',
        icon: sortMode === 'name' && !ascending ? 'checkmark' : 'radio-button-off',
        onPress: () => { setSortMode('name'); setAscending(false); },
      },
      {
        label: 'Date Added',
        icon: sortMode === 'dateAdded' ? 'checkmark' : 'radio-button-off',
        onPress: () => { setSortMode('dateAdded'); setAscending(false); },
      },
      {
        label: 'Artist',
        icon: sortMode === 'artist' && ascending ? 'checkmark' : 'radio-button-off',
        onPress: () => { setSortMode('artist'); setAscending(true); },
      },
    ],
  };

  if (waitingForInitialTracks && !playlistDetail) {
    return <SongsLoadingSkeleton onBack={onBack} title={title} topInsetCompensation={topInsetCompensation} showHeaderMoreButton={showHeaderMoreButton} />;
  }

  if ((!apiConnected || showPairingForm) && !offlineMode) {
    return (
      <SafeAreaView style={{ flex: 1, backgroundColor: '#000000' }} edges={['top']}>
        <SongsHeader onBack={onBack} onToggleSort={() => undefined} showMoreButton={showHeaderMoreButton} liquidGlass />
        <View style={{ flex: 1, justifyContent: 'center', paddingHorizontal: 28, paddingBottom: 90 }}>
          <Text style={{ color: 'white', fontSize: 34, fontWeight: '800', marginBottom: 12 }}>{title}</Text>
          <Text style={{ color: '#A1A1A6', fontSize: 16, lineHeight: 23, marginBottom: 22 }}>
            Your local music folder is still loading. No pairing code is needed.
          </Text>
          <TextInput
            value={pairingCode}
            onChangeText={setPairingCode}
            placeholder="No pairing code needed"
            placeholderTextColor="#8E8E93"
            autoCapitalize="none"
            autoCorrect={false}
            secureTextEntry
            style={{
              height: 52,
              borderRadius: 16,
              paddingHorizontal: 16,
              color: 'white',
              backgroundColor: '#1C1C1E',
              fontSize: 16,
              marginBottom: 14,
            }}
          />
          <TouchableOpacity
            onPress={() => void connect()}
            disabled={connecting || !pairingCode.trim()}
            style={{
              height: 52,
              borderRadius: 16,
              alignItems: 'center',
              justifyContent: 'center',
              backgroundColor: '#FA243C',
              opacity: connecting || !pairingCode.trim() ? 0.55 : 1,
            }}
          >
            {connecting ? <ActivityIndicator color="white" /> : <Text style={{ color: 'white', fontSize: 17, fontWeight: '700' }}>Connect</Text>}
          </TouchableOpacity>
          {connectionError ? (
            <Text style={{ color: '#FA5265', fontSize: 14, marginTop: 14 }}>{connectionError}</Text>
          ) : null}
        </View>
      </SafeAreaView>
    );
  }

  return (
    <SafeAreaView style={{ flex: 1, backgroundColor: playlistDetail ? (isDark ? '#08090B' : colors.background) : '#000000' }} edges={['top']}>
      <View style={{ flex: 1, marginTop: -topInsetCompensation }}>
        {playlistDetail ? (
          <PlaylistBackdrop palette={playlistDetail.palette} />
        ) : null}
        <Animated.SectionList
          ref={listRef}
          sections={sections}
          keyExtractor={(item) => item.id}
          renderItem={({ item, index, section }) => (
            <SongListItem
              track={item}
              onPress={() => onSelectTrack(item, playQueue)}
              onDownload={() => void download(item)}
              addMode={addToPlaylistMode}
              alreadyAdded={addedPlaylistIds.has(item.id)}
              adding={addingPlaylistIds.has(item.id)}
              onAddToPlaylist={() => onAddPlaylistTrack?.(item)}
              selectionMode={selectionMode}
              selected={selectedDownloadIds.has(item.id)}
              onToggleSelected={() => setSelectedDownloadIds((current) => {
                const next = new Set(current);
                if (next.has(item.id)) next.delete(item.id);
                else next.add(item.id);
                return next;
              })}
              onMore={showTrackActions ? (anchor) => setSelectedTrack({ track: item, anchor }) : undefined}
              nativeActions={showTrackActions ? {
                playlists: playlists ?? [],
                hasActiveTrack: Boolean(hasActiveTrack),
                playlistMode,
                onEdit: () => setSelectedTrack({ track: item, anchor: EMPTY_TRACK_MENU_ANCHOR, initialPage: 'edit' }),
                onOpenPlaylistManager: () => setSelectedTrack({ track: item, anchor: EMPTY_TRACK_MENU_ANCHOR, initialPage: 'playlist' }),
                onPlayNext,
                onToggleFavorite,
                onAddToPlaylist,
                onDeleteTrack,
                onRemoveFromPlaylist,
              } satisfies TrackActionsContextMenuOptions : undefined}
              showMore={showTrackActions}
              downloaded={downloadIds.has(item.id)}
              downloading={downloadingIds.has(item.id)}
              showDownload={!playlistDetail}
              isLast={index === section.data.length - 1}
            />
          )}
          renderSectionHeader={({ section }) => playlistDetail ? null : (
            <Text
              style={{
                color: 'white',
                fontSize: 20,
                lineHeight: 26,
                fontWeight: '700',
                marginTop: 20,
                marginBottom: 1,
                paddingHorizontal: 20,
              }}
            >
              {section.title}
            </Text>
          )}
          ListHeaderComponent={
            playlistDetail ? (
              <PlaylistHero
                playlist={playlistDetail}
                onPlay={() => onPlayAll(playQueue)}
                onShuffle={() => onShuffle(playQueue)}
                onAddSongs={onOpenAddSongs}
                trackCount={playQueue.length}
              />
            ) : (
              <View>
                <SongsControls
                  search={search}
                  onSearchChange={setSearch}
                  onPlay={() => onPlayAll(playQueue)}
                  onShuffle={() => onShuffle(playQueue)}
                  selectionMode={selectionMode}
                />
              </View>
            )
          }
          ListEmptyComponent={
            isLoadingTracks ? <TrackListSkeleton count={8} /> : (
              <View style={{ paddingHorizontal: 20, paddingTop: 22 }}>
              {canReplacePairingCode ? (
                <TouchableOpacity
                  onPress={() => {
                    setConnectionError(null);
                    setShowPairingForm(true);
                  }}
                  accessibilityRole="button"
                  accessibilityLabel="Enter a new Musiqapp API pairing code"
                >
                  <Text style={{ color: '#8E8E93', fontSize: 16, textDecorationLine: 'underline' }}>
                    {loadError} Tap to enter a new code.
                  </Text>
                </TouchableOpacity>
              ) : (
                <Text style={{ color: '#8E8E93', fontSize: 16 }}>{loadError ?? emptyMessage}</Text>
              )}
              </View>
            )
          }
          stickySectionHeadersEnabled={false}
          keyboardShouldPersistTaps="handled"
          showsVerticalScrollIndicator={false}
          onScroll={scrollHandler}
          onScrollToIndexFailed={recoverLetterScroll}
          scrollEventThrottle={16}
          style={StyleSheet.absoluteFill}
          contentContainerStyle={{ paddingTop: 58, paddingBottom: 190 }}
          initialNumToRender={12}
          windowSize={7}
        />

        {!playlistDetail ? <Animated.View
          pointerEvents="none"
          style={{
            position: 'absolute',
            top: -24,
            left: 0,
            right: 0,
            height: 170,
            zIndex: 15,
            elevation: 15,
            opacity: topFadeOpacity,
          }}
        >
          <LinearGradient
            colors={colors.scrollFade}
            locations={[0, 0.32, 0.68, 1]}
            start={{ x: 0, y: 0 }}
            end={{ x: 0, y: 1 }}
            style={StyleSheet.absoluteFill}
          />
        </Animated.View> : null}

        {!playlistDetail ? <Animated.View
          pointerEvents="none"
          style={{
            position: 'absolute',
            top: 58,
            left: 0,
            right: 0,
            height: 46,
            zIndex: 16,
            elevation: 16,
            transform: [{ translateY: songsBannerOffset }],
          }}
        >
          <View
            style={{
              flex: 1,
              justifyContent: 'center',
              paddingHorizontal: 20,
              backgroundColor: '#000000',
            }}
          >
            <Text style={{ color: 'white', fontSize: 38, lineHeight: 46, fontWeight: '800' }}>
              {title}
            </Text>
          </View>
        </Animated.View> : null}

        <SongsHeader
          onBack={onBack}
          onToggleSort={() => setAscending((value) => !value)}
          showSortButton={false}
          showMoreButton={showHeaderMoreButton}
          sortAccessibilityLabel="Reverse song order"
          liquidGlass
          moreMenuItems={[
            ...(playlistMode ? [
              {
                label: 'Sort By',
                icon: 'swap-vertical' as const,
                onPress: () => undefined,
                submenu: [
                  {
                    label: 'Playlist Order',
                    icon: sortMode === 'playlist' ? 'checkmark' as const : 'radio-button-off' as const,
                    onPress: () => { setSortMode('playlist'); setAscending(true); },
                  },
                  {
                    label: 'Title A–Z',
                    icon: sortMode === 'name' && ascending ? 'checkmark' as const : 'radio-button-off' as const,
                    onPress: () => { setSortMode('name'); setAscending(true); },
                  },
                  {
                    label: 'Title Z–A',
                    icon: sortMode === 'name' && !ascending ? 'checkmark' as const : 'radio-button-off' as const,
                    onPress: () => { setSortMode('name'); setAscending(false); },
                  },
                  {
                    label: 'Artist A–Z',
                    icon: sortMode === 'artist' && ascending ? 'checkmark' as const : 'radio-button-off' as const,
                    onPress: () => { setSortMode('artist'); setAscending(true); },
                  },
                  {
                    label: 'Artist Z–A',
                    icon: sortMode === 'artist' && !ascending ? 'checkmark' as const : 'radio-button-off' as const,
                    onPress: () => { setSortMode('artist'); setAscending(false); },
                  },
                  {
                    label: 'Album A–Z',
                    icon: sortMode === 'album' && ascending ? 'checkmark' as const : 'radio-button-off' as const,
                    onPress: () => { setSortMode('album'); setAscending(true); },
                  },
                  {
                    label: 'Release Date: Newest First',
                    icon: sortMode === 'releaseDate' && !ascending ? 'checkmark' as const : 'radio-button-off' as const,
                    onPress: () => { setSortMode('releaseDate'); setAscending(false); },
                  },
                  {
                    label: 'Release Date: Oldest First',
                    icon: sortMode === 'releaseDate' && ascending ? 'checkmark' as const : 'radio-button-off' as const,
                    onPress: () => { setSortMode('releaseDate'); setAscending(true); },
                  },
                ],
              },
            ] : headerMenuItems.length > 0 && title !== 'Songs' && title !== 'Favorites' ? [catalogSortMenuItem] : []),
            ...headerMenuItems,
            ...(!playlistDetail && (title === 'Songs' || title === 'Favorites') ? [
              {
                label: selectionMode && selectionType === (title === 'Favorites' ? 'favorites' : 'songs') ? 'Cancel Selection' : 'Select',
                icon: selectionMode && selectionType === (title === 'Favorites' ? 'favorites' : 'songs') ? 'close' as const : 'checkbox-outline' as const,
                onPress: selectionMode && selectionType === (title === 'Favorites' ? 'favorites' : 'songs') ? cancelDownloadSelection : () => {
                  setSelectedDownloadIds(new Set());
                  setSelectionType(title === 'Favorites' ? 'favorites' : 'songs');
                  setSelectionMode(true);
                },
              },
              catalogSortMenuItem,
            ] : []),
            ...(onOpenAddSongs ? [{ label: 'Add a Song', icon: 'add-circle-outline' as const, onPress: onOpenAddSongs }] : []),
            ...(onDeleteDownloadedTracks ? [{
              label: selectionMode && selectionType === 'downloads' ? 'Cancel Selection' : 'Clear Storage',
              icon: selectionMode && selectionType === 'downloads' ? 'close' as const : 'trash-outline' as const,
              onPress: selectionMode && selectionType === 'downloads' ? cancelDownloadSelection : () => {
                setSelectedDownloadIds(new Set());
                setSelectionType('downloads');
                setSelectionMode(true);
              },
              destructive: !(selectionMode && selectionType === 'downloads'),
            }] : []),
          ]}
        />
        {!playlistDetail ? <AlphabetIndex onSelectLetter={jumpToLetter} /> : null}

        {freedStorageMessage ? (
          <View
            pointerEvents="none"
            accessibilityRole="alert"
            style={{
              position: 'absolute',
              alignSelf: 'center',
              bottom: 174,
              paddingHorizontal: 16,
              paddingVertical: 11,
              borderRadius: 24,
              backgroundColor: '#303034',
              borderWidth: 1,
              borderColor: 'rgba(255,255,255,0.10)',
              zIndex: 35,
              elevation: 35,
            }}
          >
            <Text style={{ color: 'white', fontSize: 14, fontWeight: '700' }}>{freedStorageMessage}</Text>
          </View>
        ) : null}
      </View>
      {selectedTrack ? (
        <TrackActionsSheet
          key={selectedTrack.track.id}
          track={selectedTrack.track}
          anchor={selectedTrack.anchor}
          initialPage={selectedTrack.initialPage}
          playlistMode={playlistMode}
          visible
          playlists={playlists}
          hasActiveTrack={hasActiveTrack}
          onClose={() => setSelectedTrack(null)}
          onPlayNext={onPlayNext}
          onToggleFavorite={onToggleFavorite}
          onAddToPlaylist={onAddToPlaylist}
          onCreatePlaylist={onCreatePlaylist}
          onSaveTrack={onSaveTrack}
          onDeleteTrack={onDeleteTrack}
          onRemoveFromPlaylist={onRemoveFromPlaylist}
        />
      ) : null}
    </SafeAreaView>
  );
};
