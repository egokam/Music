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
} from 'react-native';
import { LinearGradient } from 'expo-linear-gradient';
import { useSafeAreaInsets } from 'react-native-safe-area-context';
import { Button as SwiftUIButton, Host, Image as SwiftUIImage } from '@expo/ui/swift-ui';
import { accessibilityLabel, buttonBorderShape, buttonStyle, controlSize, frame, labelStyle, tint } from '@expo/ui/swift-ui/modifiers';
import * as ImagePicker from 'expo-image-picker';

import { SkeletonBlock, SkeletonPulse } from '../components/Skeleton';
import { SongsHeader } from '../components/songs/SongsHeader';
import { getMusicApiHeaders } from '../services/MusicCatalogService';
import type { PlaylistCoverSelection, PlaylistSummary } from '../types';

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
  onCreate: (name: string, cover?: PlaylistCoverSelection) => Promise<PlaylistSummary>;
  onOpen: (playlist: PlaylistSummary) => void;
  onDelete: (playlistId: string) => Promise<void>;
}) => {
  const { colors, isDark } = useAppearanceTheme();
  const insets = useSafeAreaInsets();
  const topInsetCompensation = Math.max(0, insets.top - 24);
  const [name, setName] = useState('');
  const [cover, setCover] = useState<PlaylistCoverSelection | null>(null);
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
      await onCreate(trimmedName, cover ?? undefined);
      setName('');
      setCover(null);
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

          {playlists.map((playlist) => {
            const artwork = playlist.coverUri
              ? { uri: playlist.coverUri }
              : playlist.coverUrl
                ? { uri: playlist.coverUrl, headers: getMusicApiHeaders() }
                : null;
            return (
              <View key={playlist.id} style={{ minHeight: 82, marginBottom: 10, paddingLeft: 12, paddingRight: 8, borderRadius: 19, backgroundColor: '#1C1C1E', flexDirection: 'row', alignItems: 'center' }}>
                <TouchableOpacity onPress={() => onOpen(playlist)} style={{ flex: 1, minWidth: 0, flexDirection: 'row', alignItems: 'center', paddingVertical: 12 }}>
                  {artwork ? (
                    <Image source={artwork} style={{ width: 58, height: 58, borderRadius: 12, backgroundColor: '#2C2C2E' }} />
                  ) : (
                    <View style={{ width: 58, height: 58, borderRadius: 12, backgroundColor: '#3A2027', alignItems: 'center', justifyContent: 'center' }}>
                      <ThemedIonicons name="musical-notes" size={25} color="#FA5265" />
                    </View>
                  )}
                  <View style={{ flex: 1, marginLeft: 13 }}>
                    <Text numberOfLines={1} style={{ color: 'white', fontSize: 17, fontWeight: '700' }}>{playlist.name}</Text>
                    <Text style={{ color: '#A1A1A6', fontSize: 14, marginTop: 4 }}>{playlist.trackCount} {playlist.trackCount === 1 ? 'song' : 'songs'}</Text>
                  </View>
                </TouchableOpacity>
                <TouchableOpacity onPress={() => confirmDelete(playlist)} hitSlop={10} accessibilityRole="button" accessibilityLabel={`Delete ${playlist.name}`} style={{ width: 46, height: 52, alignItems: 'center', justifyContent: 'center' }}>
                  <ThemedIonicons name="trash-outline" size={21} color="#FA5265" />
                </TouchableOpacity>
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
                  color="white"
                  modifiers={[frame({ width: 10, height: 44, alignment: 'center' })]}
                />
              </SwiftUIButton>
            </Host>
          ) : (
            <TouchableOpacity
              onPress={() => setCreateVisible(true)}
              accessibilityRole="button"
              accessibilityLabel="Create playlist"
              style={{ width: 44, height: 44, borderRadius: 22, alignItems: 'center', justifyContent: 'center', backgroundColor: '#1C1C1E' }}
            >
              <ThemedIonicons name="add" size={27} color="#FA5265" />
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
            behavior={Platform.OS === 'ios' ? 'padding' : undefined}
            style={{ flex: 1, justifyContent: 'flex-end', backgroundColor: 'rgba(0,0,0,0.58)' }}
          >
            <View style={{ backgroundColor: '#1C1C1E', borderTopLeftRadius: 30, borderTopRightRadius: 30, paddingHorizontal: 24, paddingTop: 13, paddingBottom: 30 }}>
              <View style={{ alignSelf: 'center', width: 38, height: 5, borderRadius: 3, backgroundColor: '#636366', marginBottom: 18 }} />
              <View style={{ flexDirection: 'row', alignItems: 'center', justifyContent: 'space-between', marginBottom: 22 }}>
                <TouchableOpacity onPress={closeCreate} disabled={busy}>
                  <Text style={{ color: '#FA5265', fontSize: 17 }}>Cancel</Text>
                </TouchableOpacity>
                <Text style={{ color: 'white', fontSize: 18, fontWeight: '700' }}>New Playlist</Text>
                <TouchableOpacity onPress={() => void create()} disabled={busy || !name.trim()} style={{ minWidth: 48, alignItems: 'flex-end' }}>
                  {busy ? <ActivityIndicator color="#FA5265" /> : <Text style={{ color: name.trim() ? '#FA5265' : '#6E6E73', fontSize: 17, fontWeight: '700' }}>Create</Text>}
                </TouchableOpacity>
              </View>

              <View style={{ flexDirection: 'row', alignItems: 'center', marginBottom: 22 }}>
                <TouchableOpacity
                  onPress={() => void chooseCover()}
                  accessibilityLabel="Choose playlist cover"
                  style={{ width: 122, height: 122, borderRadius: 15, backgroundColor: '#2C2C2E', alignItems: 'center', justifyContent: 'center', overflow: 'hidden' }}
                >
                  {cover ? (
                    <Image source={{ uri: cover.uri }} style={{ width: '100%', height: '100%' }} />
                  ) : (
                    <>
                      <ThemedIonicons name="musical-note" size={35} color="#FA5265" />
                      <Text style={{ color: '#D1D1D6', fontSize: 12, fontWeight: '600', marginTop: 7 }}>Add Cover</Text>
                    </>
                  )}
                  <View style={{ position: 'absolute', right: 7, bottom: 7, width: 28, height: 28, borderRadius: 14, backgroundColor: 'rgba(0,0,0,0.72)', alignItems: 'center', justifyContent: 'center' }}>
                    <ThemedIonicons name="camera" size={15} color="white" />
                  </View>
                </TouchableOpacity>
                <TextInput
                  value={name}
                  onChangeText={setName}
                  placeholder="Playlist Name"
                  placeholderTextColor="#77777D"
                  maxLength={80}
                  returnKeyType="done"
                  onSubmitEditing={() => void create()}
                  autoFocus
                  style={{ flex: 1, minHeight: 54, marginLeft: 18, paddingHorizontal: 2, color: 'white', fontSize: 19, fontWeight: '600', borderBottomWidth: 1, borderBottomColor: '#48484A' }}
                />
              </View>

              <Text style={{ color: '#8E8E93', fontSize: 13, lineHeight: 18, textAlign: 'center' }}>
                The playlist and its cover are saved on this phone.
              </Text>
            </View>
          </KeyboardAvoidingView>
        </Modal>
      </View>
    </SafeAreaView>
  );
};
