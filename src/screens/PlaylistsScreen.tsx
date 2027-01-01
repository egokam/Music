import { useMemo, useState } from 'react';
import { ThemedSafeAreaView as SafeAreaView, ThemedTouchableOpacity as TouchableOpacity, ThemedIcon as ThemedIonicons, ThemedActivityIndicator as ActivityIndicator, ThemedText as Text, ThemedTextInput as TextInput, ThemedView as View, useAppearanceTheme } from '../contexts/AppearanceThemeContext';
import {
  Animated,
  Alert,
  Image,
  KeyboardAvoidingView,
  Modal,
  Platform,
  StyleSheet,
  Switch,
} from 'react-native';
import { LinearGradient } from 'expo-linear-gradient';
import { useSafeAreaInsets } from 'react-native-safe-area-context';
import { Button as SwiftUIButton, Host, Image as SwiftUIImage } from '@expo/ui/swift-ui';
import { accessibilityLabel, buttonBorderShape, buttonStyle, controlSize, frame, labelStyle, tint } from '@expo/ui/swift-ui/modifiers';
import * as ImagePicker from 'expo-image-picker';

import { SkeletonBlock, SkeletonPulse } from '../components/Skeleton';
import { PlaylistDesignArtwork } from '../components/library/PlaylistDesignArtwork';
import { SongsHeader } from '../components/songs/SongsHeader';
import { getMusicApiHeaders } from '../services/MusicCatalogService';
import { LOCAL_FAVORITES_PLAYLIST_ID, type PlaylistCoverSelection, type PlaylistSummary } from '../types';

const IOS_MAJOR_VERSION = Number.parseFloat(String(Platform.Version));

export const PlaylistsScreen = ({
  onBack,
  playlists,
  loading,
  onCreate,
  onOpen,
  onDelete,
}: {
  onBack: () => void;
  playlists: PlaylistSummary[];
  loading: boolean;
  onCreate: (name: string, cover?: PlaylistCoverSelection, showOnProfileAndSearch?: boolean) => Promise<PlaylistSummary>;
  onOpen: (playlist: PlaylistSummary) => void;
  onDelete: (playlistId: string) => Promise<void>;
}) => {
  const { colors, isDark } = useAppearanceTheme();
  const insets = useSafeAreaInsets();
  const topInsetCompensation = Math.max(0, insets.top - 24);
  const [name, setName] = useState('');
  const [cover, setCover] = useState<PlaylistCoverSelection | null>(null);
  const [showOnProfile, setShowOnProfile] = useState(true);
  const [busy, setBusy] = useState(false);
  const [createVisible, setCreateVisible] = useState(false);
  const scrollY = useMemo(() => new Animated.Value(0), []);
  const scrollHandler = useMemo(
    () => Animated.event([{ nativeEvent: { contentOffset: { y: scrollY } } }], { useNativeDriver: true }),
    [scrollY],
  );
  const topFadeOpacity = scrollY.interpolate({
    inputRange: [0, 10, 26],
    outputRange: [0, 0.75, 1],
    extrapolate: 'clamp',
  });
  const orderedPlaylists = useMemo(
    () => [
      {
        id: LOCAL_FAVORITES_PLAYLIST_ID,
        name: 'Favorites',
        description: 'Starred local tracks',
        trackCount: 0,
        showOnProfileAndSearch: false,
      },
      ...playlists
        .filter((playlist) => playlist.id !== LOCAL_FAVORITES_PLAYLIST_ID)
        .sort((first, second) => Number(Boolean(second.isPinned)) - Number(Boolean(first.isPinned))),
    ],
    [playlists],
  );

  const chooseCover = async () => {
    try {
      const result = await ImagePicker.launchImageLibraryAsync({
        mediaTypes: ['images'],
        allowsEditing: true,
        aspect: [1, 1],
        quality: 0.85,
      });
      if (result.canceled) return;
      const asset = result.assets[0];
      if (asset) setCover({ uri: asset.uri, mimeType: asset.mimeType ?? 'image/jpeg' });
    } catch (error) {
      Alert.alert('Could not open Photos', error instanceof Error ? error.message : 'Try again.');
    }
  };

  const create = async () => {
    const trimmedName = name.trim();
    if (!trimmedName || busy) return;
    setBusy(true);
    try {
      await onCreate(trimmedName, cover ?? undefined, showOnProfile);
      setName('');
      setCover(null);
      setShowOnProfile(true);
      setCreateVisible(false);
    } catch (error) {
      Alert.alert('Could not create playlist', error instanceof Error ? error.message : 'Try again.');
    } finally {
      setBusy(false);
    }
  };

  const closeCreate = () => {
    if (busy) return;
    setCreateVisible(false);
    setName('');
    setCover(null);
    setShowOnProfile(true);
  };

  const confirmDelete = (playlist: PlaylistSummary) => {
    Alert.alert('Delete playlist?', `“${playlist.name}” will be deleted. Its tracks will stay in your library. This cannot be undone.`, [
      { text: 'Cancel', style: 'cancel' },
      {
        text: 'Delete',
        style: 'destructive',
        onPress: () => void onDelete(playlist.id).catch((error) => {
          Alert.alert('Could not delete playlist', error instanceof Error ? error.message : 'Try again.');
        }),
      },
    ]);
  };

  return (
    <SafeAreaView style={{ flex: 1, backgroundColor: '#000000' }} edges={['top']}>
      <View style={{ flex: 1, marginTop: -topInsetCompensation }}>
        <Animated.ScrollView
          style={StyleSheet.absoluteFill}
          contentContainerStyle={{ paddingHorizontal: 20, paddingTop: 84, paddingBottom: 190 }}
          onScroll={scrollHandler}
          scrollEventThrottle={16}
          showsVerticalScrollIndicator={false}
        >
          <Text style={{ color: 'white', fontSize: 38, lineHeight: 46, fontWeight: '800' }}>Playlists</Text>
          <Text style={{ color: '#A1A1A6', fontSize: 15, lineHeight: 22, marginTop: 4, marginBottom: 20 }}>
            Your playlists and covers stay on this phone.
          </Text>

          {loading ? (
            <SkeletonPulse style={{ marginTop: 4 }}>
              {[0, 1, 2, 3, 4].map((index) => (
                <View key={index} style={{ minHeight: 82, marginBottom: 10, paddingHorizontal: 12, paddingVertical: 12, borderRadius: 19, backgroundColor: '#1C1C1E', flexDirection: 'row', alignItems: 'center' }}>
                  <SkeletonBlock style={{ width: 58, height: 58, borderRadius: 12 }} />
                  <View style={{ flex: 1, marginLeft: 13 }}>
                    <SkeletonBlock style={{ width: `${index % 2 === 0 ? 67 : 49}%`, height: 15, borderRadius: 8 }} />
                    <SkeletonBlock style={{ width: '28%', height: 11, borderRadius: 6, marginTop: 9 }} />
                  </View>
                </View>
              ))}
            </SkeletonPulse>
          ) : null}
          {!loading && playlists.length === 0 ? (
            <TouchableOpacity
              onPress={() => setCreateVisible(true)}
              style={{ marginTop: 16, padding: 24, borderRadius: 22, backgroundColor: '#1C1C1E', alignItems: 'center' }}
            >
              <ThemedIonicons name="musical-notes-outline" size={34} color="#FA5265" />
              <Text style={{ color: 'white', fontSize: 17, fontWeight: '700', marginTop: 12 }}>Create your first playlist</Text>
              <Text style={{ color: '#A1A1A6', fontSize: 14, textAlign: 'center', marginTop: 6 }}>
                Add a name and choose a cover from Photos.
              </Text>
            </TouchableOpacity>
          ) : null}

          {orderedPlaylists.map((playlist) => {
            const isLocalFavorites = playlist.id === LOCAL_FAVORITES_PLAYLIST_ID;
            const artwork = playlist.coverUri
              ? { uri: playlist.coverUri }
              : playlist.coverUrl
                ? { uri: playlist.coverUrl, headers: getMusicApiHeaders() }
                : null;
            return (
              <View key={playlist.id} style={{ minHeight: 82, marginBottom: 10, paddingLeft: 12, paddingRight: 8, borderRadius: 19, backgroundColor: '#1C1C1E', flexDirection: 'row', alignItems: 'center' }}>
                <TouchableOpacity onPress={() => onOpen(playlist)} style={{ flex: 1, minWidth: 0, flexDirection: 'row', alignItems: 'center', paddingVertical: 12 }}>
                  {isLocalFavorites ? (
                    <View style={{ width: 58, height: 58, borderRadius: 12, backgroundColor: '#FFFFFF', alignItems: 'center', justifyContent: 'center' }}>
                      <ThemedIonicons name="star" size={31} color="#FA5265" />
                    </View>
                  ) : playlist.coverDesign ? (
                    <PlaylistDesignArtwork designId={playlist.coverDesign} title={playlist.name} size={58} borderRadius={12} />
                  ) : artwork ? (
                    <Image source={artwork} style={{ width: 58, height: 58, borderRadius: 12, backgroundColor: '#2C2C2E' }} />
                  ) : (
                    <View style={{ width: 58, height: 58, borderRadius: 12, backgroundColor: '#3A2027', alignItems: 'center', justifyContent: 'center' }}>
                      <ThemedIonicons name="musical-notes" size={25} color="#FA5265" />
                    </View>
                  )}
                  <View style={{ flex: 1, marginLeft: 13 }}>
                    <View style={{ flexDirection: 'row', alignItems: 'center' }}>
                      <Text numberOfLines={1} style={{ flexShrink: 1, color: 'white', fontSize: 17, fontWeight: '700' }}>{playlist.name}</Text>
                      {playlist.isPinned ? <ThemedIonicons name="pin" size={14} color="#FA5265" style={{ marginLeft: 6 }} /> : null}
                    </View>
                    <Text style={{ color: '#A1A1A6', fontSize: 14, marginTop: 4 }}>
                      {isLocalFavorites ? 'Starred local tracks' : `${playlist.trackCount} ${playlist.trackCount === 1 ? 'song' : 'songs'}`}
                    </Text>
                  </View>
                </TouchableOpacity>
                {!isLocalFavorites ? (
                  <TouchableOpacity onPress={() => confirmDelete(playlist)} hitSlop={10} accessibilityRole="button" accessibilityLabel={`Delete ${playlist.name}`} style={{ width: 46, height: 52, alignItems: 'center', justifyContent: 'center' }}>
                    <ThemedIonicons name="trash-outline" size={21} color="#FA5265" />
                  </TouchableOpacity>
                ) : null}
              </View>
            );
          })}
        </Animated.ScrollView>

        <Animated.View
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
        </Animated.View>

        <SongsHeader
          onBack={onBack}
          onToggleSort={() => undefined}
          showSortButton={false}
          showMoreButton={false}
        />
        <View style={{ position: 'absolute', top: 16, right: 16, width: 44, height: 44, zIndex: 22, elevation: 22 }}>
          {Platform.OS === 'ios' ? (
            <Host style={{ width: 30, height: 44 }} alignment="center" colorScheme={isDark ? 'dark' : 'light'}>
              <SwiftUIButton
                onPress={() => setCreateVisible(true)}
                modifiers={[
                  buttonStyle(IOS_MAJOR_VERSION >= 26 ? 'glassProminent' : 'borderedProminent'),
                  buttonBorderShape('circle'),
                  controlSize('large'),
                  labelStyle('iconOnly'),
                  tint('transparent'),
                  frame({ width: 30, height: 44, alignment: 'center' }),
                  accessibilityLabel('Create playlist'),
                ]}
              >
                <SwiftUIImage
                  systemName="plus"
                  size={25}
                  color={isDark ? '#FFFFFF' : '#1C1C1E'}
                  modifiers={[frame({ width: 10, height: 44, alignment: 'center' })]}
                />
              </SwiftUIButton>
            </Host>
          ) : (
            <TouchableOpacity
              onPress={() => setCreateVisible(true)}
              accessibilityRole="button"
              accessibilityLabel="Create playlist"
              style={{ width: 44, height: 44, borderRadius: 22, alignItems: 'center', justifyContent: 'center', backgroundColor: isDark ? colors.surface : colors.raisedSurface }}
            >
              <ThemedIonicons name="add" size={27} color={isDark ? '#FFFFFF' : '#1C1C1E'} />
            </TouchableOpacity>
          )}
        </View>
        <Modal
          visible={createVisible}
          transparent
          animationType="slide"
          onRequestClose={closeCreate}
          statusBarTranslucent
        >
          <KeyboardAvoidingView
            behavior={Platform.OS === 'android' ? 'padding' : undefined}
            style={{ flex: 1, justifyContent: 'flex-end', backgroundColor: 'rgba(0,0,0,0.58)' }}
          >
            <View style={{ height: '92%', maxHeight: '96%', backgroundColor: colors.surface, borderTopLeftRadius: 28, borderTopRightRadius: 28, paddingHorizontal: 24, paddingTop: 10, paddingBottom: Math.max(insets.bottom, 12), overflow: 'hidden' }}>
              <View style={{ height: 48, flexDirection: 'row', alignItems: 'center', justifyContent: 'space-between' }}>
                <TouchableOpacity onPress={closeCreate} disabled={busy} style={{ width: 64, height: 44, justifyContent: 'center' }}>
                  <Text style={{ color: colors.accent, fontSize: 16 }}>Cancel</Text>
                </TouchableOpacity>
                <Text style={{ color: colors.text, fontSize: 16, fontWeight: '700' }}>New Playlist</Text>
                <TouchableOpacity onPress={() => void create()} disabled={busy || !name.trim()} style={{ width: 64, height: 44, alignItems: 'flex-end', justifyContent: 'center' }}>
                  {busy ? <ActivityIndicator color={colors.accent} /> : <Text style={{ color: name.trim() ? colors.accent : colors.mutedText, fontSize: 16, fontWeight: '600' }}>Create</Text>}
                </TouchableOpacity>
              </View>

              <View style={{ flex: 1, paddingTop: 22 }}>
                <TouchableOpacity
                  onPress={() => void chooseCover()}
                  accessibilityRole="button"
                  accessibilityLabel={cover ? 'Change playlist cover' : 'Choose playlist cover'}
                  style={{ alignSelf: 'center', width: 122, height: 122, borderRadius: 14, backgroundColor: colors.raisedSurface, alignItems: 'center', justifyContent: 'center', overflow: 'hidden' }}
                >
                  {cover ? <Image source={{ uri: cover.uri }} style={{ width: '100%', height: '100%' }} /> : null}
                  <View style={{ width: 48, height: 48, borderRadius: 24, backgroundColor: colors.accent, alignItems: 'center', justifyContent: 'center' }}>
                    <ThemedIonicons name="camera" size={22} color="white" />
                  </View>
                </TouchableOpacity>

                <TextInput
                  value={name}
                  onChangeText={setName}
                  placeholder="Playlist Name"
                  placeholderTextColor={colors.mutedText}
                  maxLength={80}
                  returnKeyType="done"
                  onSubmitEditing={() => void create()}
                  autoFocus
                  style={{ minHeight: 54, marginTop: 24, paddingHorizontal: 2, color: colors.text, fontSize: 18, fontWeight: '500', textAlign: 'center', borderBottomWidth: 1, borderBottomColor: colors.separator }}
                />

                <View style={{ minHeight: 52, marginTop: 12, flexDirection: 'row', alignItems: 'center', justifyContent: 'space-between' }}>
                  <Text style={{ flex: 1, color: colors.secondaryText, fontSize: 14, marginRight: 14 }}>Show on My Profile and in Search</Text>
                  <Switch
                    style={{ transform: [{ translateY: 12 }] }}
                    value={showOnProfile}
                    onValueChange={setShowOnProfile}
                    trackColor={{ false: colors.separator, true: '#34C759' }}
                    thumbColor="white"
                    ios_backgroundColor={colors.separator}
                    accessibilityLabel="Show on My Profile and in Search"
                  />
                </View>
              </View>
            </View>
          </KeyboardAvoidingView>
        </Modal>
      </View>
    </SafeAreaView>
  );
};
