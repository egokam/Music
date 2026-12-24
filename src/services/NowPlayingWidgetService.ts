import { Directory, File, Paths } from 'expo-file-system';
import Constants from 'expo-constants';
import { Platform } from 'react-native';
import { getMusicApiHeaders } from './MusicCatalogService';
import type { Track } from '../types';
import type { MusiqWidgetSnapshot } from '../../modules/musiq-widget-bridge/src';

type WidgetBridge = {
  readonly widgetDirectory: string | null;
  publishSnapshot: (snapshot: MusiqWidgetSnapshot) => boolean;
};

const savedTrackFile = new File(Paths.document, 'musiqapp-last-played-track.json');
let widgetBridge: WidgetBridge | null = null;
let widgetDirectory = '';
let widgetContainerWarningLogged = false;
let updateGeneration = 0;
let initializationPromise: Promise<void> | null = null;
let sessionTrackId: string | null = null;
let widgetIsDark = true;
let lastPublishedTrack: Track | null = null;
let lastPublishedState = { isPlaying: false, currentTime: 0, durationSeconds: 0 };
const artworkRequests = new Map<string, Promise<string>>();

const safeFileName = (value: string) => value.replace(/[^a-zA-Z0-9_-]/g, '_');

const getDurationSeconds = (track: Track) => {
  if (typeof track.durationSeconds === 'number' && Number.isFinite(track.durationSeconds)) {
    return Math.max(track.durationSeconds, 0);
  }
  const parts = track.duration.split(':').map(Number);
  if (parts.some((part) => !Number.isFinite(part))) return 0;
  if (parts.length === 2) return Math.max(parts[0] * 60 + parts[1], 0);
  if (parts.length === 3) return Math.max(parts[0] * 3600 + parts[1] * 60 + parts[2], 0);
  return 0;
};

const artworkHash = (value: string) => {
  let hash = 5381;
  for (let index = 0; index < value.length; index += 1) {
    hash = ((hash << 5) + hash) ^ value.charCodeAt(index);
  }
  return (hash >>> 0).toString(36);
};

const saveTrack = (track: Track) => {
  const persistedTrack: Track = {
    id: track.id,
    title: track.title,
    artist: track.artist,
    album: track.album,
    duration: track.duration,
    durationSeconds: track.durationSeconds,
    artwork: track.artwork,
    provider: track.provider,
    providerId: track.providerId,
    mixId: track.mixId,
    mixOffset: track.mixOffset,
    streamUrl: track.streamUrl,
    downloadUrl: track.downloadUrl,
    localUri: track.localUri,
  };

  if (savedTrackFile.exists) savedTrackFile.delete();
  savedTrackFile.create({ intermediates: true });
  savedTrackFile.write(JSON.stringify(persistedTrack));
};

const readSavedTrack = async (): Promise<Track | null> => {
  if (!savedTrackFile.exists) return null;
  try {
    const track = JSON.parse(await savedTrackFile.text()) as Track;
    if (
      typeof track.id !== 'string' ||
      typeof track.title !== 'string' ||
      typeof track.artist !== 'string' ||
      typeof track.artwork !== 'string'
    ) {
      return null;
    }
    return track;
  } catch {
    return null;
  }
};

const getWidgetBridge = (): WidgetBridge | null => {
  if (Platform.OS !== 'ios') return null;
  // The native widget bridge is available in development and production builds,
  // but Expo Go does not include this local native module.
  if (Constants.expoGoConfig) return null;
  if (widgetBridge) return widgetBridge;

  try {
    // Keep Expo Go working: it does not contain the local Swift bridge module.
    // eslint-disable-next-line @typescript-eslint/no-require-imports
    const widgetModule = require('../../modules/musiq-widget-bridge/src') as {
      default: WidgetBridge;
    };
    const resolvedWidgetDirectory = widgetModule.default.widgetDirectory;
    if (typeof resolvedWidgetDirectory !== 'string' || !resolvedWidgetDirectory.startsWith('file://')) {
      if (!widgetContainerWarningLogged) {
        widgetContainerWarningLogged = true;
        console.warn(
          '[NowPlayingWidget] iOS did not grant a shared App Group container. The signed app and widget extension need the same accessible application-groups entitlement.',
        );
      }
      return null;
    }

    widgetDirectory = resolvedWidgetDirectory;
    widgetBridge = widgetModule.default;
    return widgetBridge;
  } catch (error) {
    console.warn('[NowPlayingWidget] Could not load the native widget module:', error);
    return null;
  }
};

const getArtworkFile = (track: Track): File | null => {
  if (!track.artwork || !widgetDirectory) return null;

  const artworkName = `${safeFileName(track.id)}-${artworkHash(track.artwork)}.artwork`;
  return new File(widgetDirectory, artworkName);
};

const getCachedArtworkUri = (track: Track) => {
  const targetFile = getArtworkFile(track);
  return targetFile?.exists ? targetFile.uri : '';
};

const getArtworkUri = async (track: Track): Promise<string> => {
  const targetFile = getArtworkFile(track);
  if (!targetFile) return '';
  if (targetFile.exists) return targetFile.uri;

  const existingRequest = artworkRequests.get(targetFile.uri);
  if (existingRequest) return existingRequest;

  const request = (async () => {
    try {
      if (track.artwork.startsWith('file://')) {
        await new File(track.artwork).copy(targetFile);
      } else {
        await File.downloadFileAsync(track.artwork, targetFile, {
          headers: track.provider === 'local' ? getMusicApiHeaders() : undefined,
          idempotent: true,
        });
      }
      return targetFile.exists ? targetFile.uri : '';
    } catch {
      return '';
    }
  })();
  artworkRequests.set(targetFile.uri, request);
  void request.finally(() => {
    if (artworkRequests.get(targetFile.uri) === request) artworkRequests.delete(targetFile.uri);
  });
  return request;
};

const pruneArtworkCache = (currentArtworkUri: string) => {
  if (!widgetDirectory) return;
  try {
    const artworkFiles = new Directory(widgetDirectory).list()
      .filter((entry): entry is File => entry instanceof File && entry.name.endsWith('.artwork'))
      .sort((first, second) => (second.modificationTime ?? 0) - (first.modificationTime ?? 0));
    let retained = 0;
    artworkFiles.forEach((file) => {
      if (file.uri === currentArtworkUri || retained < 12) {
        retained += 1;
      } else {
        file.delete();
      }
    });
  } catch {
    // Artwork cache cleanup is best-effort and must never interrupt playback.
  }
};

const publishTrack = async (
  track: Track,
  isPlaying: boolean,
  generation: number,
  currentTime = 0,
  durationSeconds = getDurationSeconds(track),
) => {
  const widget = getWidgetBridge();
  if (!widget) return;

  const snapshot: MusiqWidgetSnapshot = {
    trackId: track.id,
    title: track.title,
    artist: track.artist,
    artworkUri: getCachedArtworkUri(track),
    isPlaying,
    isDark: widgetIsDark,
    currentTime: Number.isFinite(currentTime) ? Math.max(currentTime, 0) : 0,
    durationSeconds: Number.isFinite(durationSeconds) ? Math.max(durationSeconds, 0) : 0,
  };

  // The widget must receive track metadata immediately. Artwork can be remote,
  // large, or temporarily unavailable, so it must never hold the whole snapshot
  // behind a download.
  widget.publishSnapshot(snapshot);
  if (snapshot.artworkUri) {
    pruneArtworkCache(snapshot.artworkUri);
    return;
  }
  if (!track.artwork) return;

  void getArtworkUri(track).then((artworkUri) => {
    if (!artworkUri || generation !== updateGeneration) return;
    widget.publishSnapshot({ ...snapshot, artworkUri });
    pruneArtworkCache(artworkUri);
  }).catch((error) => {
    console.warn('[NowPlayingWidget] Artwork update failed:', error);
  });
};

export const NowPlayingWidgetService = {
  async initialize(libraryTracks: Track[] = []) {
    if (!getWidgetBridge() || sessionTrackId) return;
    if (initializationPromise) return initializationPromise;

    initializationPromise = (async () => {
      // Restore the last track actually played; selecting a random library item
      // made the widget claim a song was recent even when it had never been played.
      const savedTrack = await readSavedTrack();
      if (!savedTrack || sessionTrackId) return;
      const selectedTrack = libraryTracks.find((track) => track.id === savedTrack.id) ?? savedTrack;
      sessionTrackId = selectedTrack.id;
      lastPublishedTrack = selectedTrack;
      lastPublishedState = {
        isPlaying: false,
        currentTime: 0,
        durationSeconds: getDurationSeconds(selectedTrack),
      };
      try {
        saveTrack(selectedTrack);
      } catch {
        // The widget can still display the track if local metadata persistence fails.
      }

      const generation = ++updateGeneration;
      await publishTrack(selectedTrack, false, generation);
    })();

    try {
      await initializationPromise;
    } finally {
      initializationPromise = null;
    }
  },

  async update(track: Track, isPlaying: boolean, currentTime = 0, durationSeconds = getDurationSeconds(track)) {
    sessionTrackId = track.id;
    lastPublishedTrack = track;
    lastPublishedState = { isPlaying, currentTime, durationSeconds };
    try {
      saveTrack(track);
    } catch {
      // Keep audio playback working if persisting widget metadata fails.
    }

    const generation = ++updateGeneration;
    await publishTrack(track, isPlaying, generation, currentTime, durationSeconds);
  },

  setAppearance(isDark: boolean) {
    if (widgetIsDark === isDark) return;
    widgetIsDark = isDark;
    if (!lastPublishedTrack) return;

    const generation = ++updateGeneration;
    void publishTrack(
      lastPublishedTrack,
      lastPublishedState.isPlaying,
      generation,
      lastPublishedState.currentTime,
      lastPublishedState.durationSeconds,
    ).catch(() => undefined);
  },

  async getSavedTrack(): Promise<Track | null> {
    return readSavedTrack();
  },
};
