import type { Track } from '../types';
import { YouTubeGuestEngine, type NativeGuestTrack } from '../../modules/musiq-youtube-guest-engine/src';

export type YouTubeMusicSearchFilter = 'songs' | 'albums' | 'artists' | 'playlists' | 'videos';
export type YouTubeMusicKind = 'song' | 'video' | 'album' | 'artist' | 'playlist';

export type YouTubeMusicCollection = {
  id: string;
  kind: 'album' | 'artist' | 'playlist';
  title: string;
  subtitle: string;
  artwork: string;
  trackCount?: number | null;
  owner?: string;
  playlistId?: string | null;
  browseId?: string | null;
  shareUrl?: string | null;
};

export type YouTubeMusicTrack = Track & {
  kind: 'song' | 'video';
  provider: 'youtube-music';
  providerId: string;
  videoId: string;
  artists: { id?: string; name: string }[];
  albumId?: string;
  isExplicit?: boolean | null;
  availability?: boolean | null;
};

export type YouTubeMusicItem = YouTubeMusicTrack | YouTubeMusicCollection;

export type YouTubeMusicSection = {
  title: string;
  items: YouTubeMusicItem[];
};

export type YouTubeMusicSearchResults = {
  tracks: YouTubeMusicTrack[];
  albums: YouTubeMusicCollection[];
  artists: YouTubeMusicCollection[];
  playlists: YouTubeMusicCollection[];
  issues: string[];
};

type JsonRecord = Record<string, unknown>;

const API_BASE_URL = (process.env.EXPO_PUBLIC_YTMUSIC_API_URL ?? '').trim().replace(/\/+$/, '');
const REQUEST_TIMEOUT_MS = 20_000;
const CACHE_TTL_MS = 120_000;
const responseCache = new Map<string, { expiresAt: number; value: unknown }>();
let nativeHomeSectionsCache: { expiresAt: number; value: Promise<YouTubeMusicSection[]> } | null = null;
const shouldUseNativeCatalog = () => YouTubeGuestEngine.available && !API_BASE_URL;

const asRecord = (value: unknown): JsonRecord | null => (
  value && typeof value === 'object' && !Array.isArray(value) ? value as JsonRecord : null
);

const asText = (value: unknown) => typeof value === 'string' ? value.trim() : '';

const formatDuration = (durationSeconds: number | undefined) => {
  if (!durationSeconds || !Number.isFinite(durationSeconds)) return '—';
  const seconds = Math.max(0, Math.floor(durationSeconds));
  return `${Math.floor(seconds / 60)}:${String(seconds % 60).padStart(2, '0')}`;
};

const mergeAbortSignal = (externalSignal?: AbortSignal) => {
  const controller = new AbortController();
  const abortFromExternal = () => controller.abort(externalSignal?.reason);
  if (externalSignal?.aborted) abortFromExternal();
  else externalSignal?.addEventListener('abort', abortFromExternal, { once: true });
  const timeout = setTimeout(() => controller.abort(new Error('YouTube Music request timed out.')), REQUEST_TIMEOUT_MS);
  return {
    signal: controller.signal,
    cleanup: () => {
      clearTimeout(timeout);
      externalSignal?.removeEventListener('abort', abortFromExternal);
    },
  };
};

const requestJson = async <T>(path: string, signal?: AbortSignal): Promise<T> => {
  if (!API_BASE_URL) {
    throw new Error('The YouTube Music catalog needs the native engine or an explicitly configured catalog server. Rebuild the app with the native engine enabled.');
  }
  const url = `${API_BASE_URL}${path}`;
  const cacheKey = path;
  if (!signal) {
    const cached = responseCache.get(cacheKey);
    if (cached && cached.expiresAt > Date.now()) return cached.value as T;
    responseCache.delete(cacheKey);
  }

  const request = mergeAbortSignal(signal);
  try {
    const response = await fetch(url, { signal: request.signal, headers: { Accept: 'application/json' } });
    const payload = await response.json().catch(() => ({})) as unknown;
    if (!response.ok) {
      const errorBody = asRecord(payload);
      const detail = asText(errorBody?.detail);
      throw new Error(detail || 'YouTube Music catalog is temporarily unavailable.');
    }
    if (!signal) responseCache.set(cacheKey, { expiresAt: Date.now() + CACHE_TTL_MS, value: payload });
    return payload as T;
  } catch (error) {
    if (request.signal.aborted && signal?.aborted) throw error;
    if (request.signal.aborted) throw new Error('YouTube Music catalog request timed out.');
    throw error instanceof Error ? error : new Error('YouTube Music catalog is temporarily unavailable.');
  } finally {
    request.cleanup();
  }
};

const mapTrack = (value: unknown): YouTubeMusicTrack | null => {
  const item = asRecord(value);
  const videoId = asText(item?.videoId);
  const title = asText(item?.title);
  if (!item || !videoId || !title) return null;

  const artists = Array.isArray(item.artists)
    ? item.artists.flatMap((value) => {
      const artist = asRecord(value);
      const name = asText(artist?.name);
      return name ? [{ name, ...(asText(artist?.id) ? { id: asText(artist?.id) } : {}) }] : [];
    })
    : [];
  const album = asRecord(item.album);
  const durationSeconds = typeof item.durationSeconds === 'number' && Number.isFinite(item.durationSeconds)
    ? Math.max(0, item.durationSeconds)
    : undefined;
  const artist = asText(item.artist) || artists.map(({ name }) => name).join(', ') || 'Unknown artist';

  return {
    id: asText(item.id) || `youtube-music:track:${videoId}`,
    kind: item.kind === 'video' ? 'video' : 'song',
    provider: 'youtube-music',
    providerId: videoId,
    videoId,
    title,
    artist,
    artists,
    album: asText(album?.name),
    ...(asText(album?.id) ? { albumId: asText(album?.id) } : {}),
    duration: asText(item.duration) || formatDuration(durationSeconds),
    ...(durationSeconds === undefined ? {} : { durationSeconds }),
    artwork: asText(item.artwork),
    isExplicit: typeof item.isExplicit === 'boolean' ? item.isExplicit : null,
    availability: typeof item.availability === 'boolean' ? item.availability : null,
    shareUrl: asText(item.shareUrl) || `https://music.youtube.com/watch?v=${encodeURIComponent(videoId)}`,
    downloadAllowed: false,
  };
};

const mapCollection = (value: unknown): YouTubeMusicCollection | null => {
  const item = asRecord(value);
  const kind = asText(item?.kind) as YouTubeMusicKind;
  const title = asText(item?.title);
  const id = asText(item?.id);
  if (!item || !id || !title || (kind !== 'album' && kind !== 'artist' && kind !== 'playlist')) return null;
  return {
    id,
    kind,
    title,
    subtitle: asText(item.subtitle),
    artwork: asText(item.artwork),
    ...(typeof item.trackCount === 'number' ? { trackCount: item.trackCount } : {}),
    ...(asText(item.owner) ? { owner: asText(item.owner) } : {}),
    ...(asText(item.playlistId) ? { playlistId: asText(item.playlistId) } : {}),
    ...(asText(item.browseId) ? { browseId: asText(item.browseId) } : {}),
    ...(asText(item.shareUrl) ? { shareUrl: asText(item.shareUrl) } : {}),
  };
};

const mapItem = (value: unknown): YouTubeMusicItem | null => mapTrack(value) ?? mapCollection(value);

const mapTracks = (value: unknown): YouTubeMusicTrack[] => (
  Array.isArray(value) ? value.flatMap((item) => {
    const track = mapTrack(item);
    return track ? [track] : [];
  }) : []
);

const mapNativeTrack = (item: NativeGuestTrack): YouTubeMusicTrack => ({
  id: item.id,
  kind: 'song',
  provider: 'youtube-music',
  providerId: item.providerId,
  videoId: item.videoId,
  title: item.title,
  artist: item.artist,
  artists: item.artists,
  album: item.album,
  ...(item.albumId ? { albumId: item.albumId } : {}),
  duration: item.duration,
  durationSeconds: item.durationSeconds,
  artwork: item.artwork ?? '',
  isExplicit: item.isExplicit,
  availability: item.availability,
  shareUrl: item.shareUrl || `https://music.youtube.com/watch?v=${encodeURIComponent(item.videoId)}`,
  downloadAllowed: false,
});

const mapSections = (value: unknown): YouTubeMusicSection[] => {
  const payload = asRecord(value);
  const sections = payload?.sections;
  if (!Array.isArray(sections)) return [];
  return sections.flatMap((sectionValue) => {
    const section = asRecord(sectionValue);
    if (!section || !Array.isArray(section.items)) return [];
    const items = section.items.flatMap((value) => {
      const item = mapItem(value);
      return item ? [item] : [];
    });
    return items.length ? [{ title: asText(section.title) || 'YouTube Music', items }] : [];
  });
};

const getNativeHomeSections = () => {
  if (nativeHomeSectionsCache && nativeHomeSectionsCache.expiresAt > Date.now()) {
    return nativeHomeSectionsCache.value;
  }
  const value = YouTubeGuestEngine.catalog('home').then(mapSections).catch((error: unknown) => {
    nativeHomeSectionsCache = null;
    throw error;
  });
  nativeHomeSectionsCache = { expiresAt: Date.now() + CACHE_TTL_MS, value };
  return value;
};

const makeSearchPath = (query: string, filter: YouTubeMusicSearchFilter) => (
  `/api/search?q=${encodeURIComponent(query)}&filter=${filter}&limit=20`
);

export const YouTubeMusicCatalogService = {
  async search(query: string, signal?: AbortSignal): Promise<YouTubeMusicSearchResults> {
    if (shouldUseNativeCatalog()) {
      const result = await YouTubeGuestEngine.catalog<{
        tracks?: NativeGuestTrack[];
        albums?: unknown[];
        artists?: unknown[];
        playlists?: unknown[];
        issues?: string[];
      }>('search', { query });
      const issues = Array.isArray(result.issues) ? result.issues : [];
      const tracks = Array.isArray(result.tracks) ? result.tracks.map(mapNativeTrack) : [];
      if (issues.length === 4 && !tracks.length) throw new Error(issues[0] || 'YouTube Music search failed.');
      return {
        tracks,
        albums: (result.albums ?? []).flatMap((item) => {
          const collection = mapCollection(item);
          return collection?.kind === 'album' ? [collection] : [];
        }),
        artists: (result.artists ?? []).flatMap((item) => {
          const collection = mapCollection(item);
          return collection?.kind === 'artist' ? [collection] : [];
        }),
        playlists: (result.playlists ?? []).flatMap((item) => {
          const collection = mapCollection(item);
          return collection?.kind === 'playlist' ? [collection] : [];
        }),
        issues,
      };
    }

    const filters: YouTubeMusicSearchFilter[] = ['songs', 'videos', 'albums', 'artists', 'playlists'];
    const responses = await Promise.allSettled(filters.map((filter) => (
      requestJson<{ items?: unknown[] }>(makeSearchPath(query, filter), signal)
    )));
    const items: Partial<Record<YouTubeMusicSearchFilter, YouTubeMusicItem[]>> = {};
    const issues: string[] = [];
    responses.forEach((response, index) => {
      const filter = filters[index];
      if (!filter) return;
      if (response.status === 'fulfilled') {
        items[filter] = Array.isArray(response.value.items)
          ? response.value.items.flatMap((item) => {
            const normalized = mapItem(item);
            return normalized ? [normalized] : [];
          })
          : [];
      } else {
        issues.push(response.reason instanceof Error ? response.reason.message : `YouTube Music ${filter} search failed.`);
      }
    });
    if (issues.length === filters.length) {
      throw new Error(issues[0] || 'YouTube Music search failed.');
    }

    const uniqueTracks = new Map<string, YouTubeMusicTrack>();
    [...(items.songs ?? []), ...(items.videos ?? [])].forEach((item) => {
      if ('videoId' in item && !uniqueTracks.has(item.videoId)) uniqueTracks.set(item.videoId, item);
    });
    return {
      tracks: [...uniqueTracks.values()],
      albums: (items.albums ?? []).filter((item): item is YouTubeMusicCollection => 'kind' in item && item.kind === 'album'),
      artists: (items.artists ?? []).filter((item): item is YouTubeMusicCollection => 'kind' in item && item.kind === 'artist'),
      playlists: (items.playlists ?? []).filter((item): item is YouTubeMusicCollection => 'kind' in item && item.kind === 'playlist'),
      issues,
    };
  },

  async getSong(videoId: string): Promise<YouTubeMusicTrack | null> {
    if (shouldUseNativeCatalog()) {
      const track = await YouTubeGuestEngine.catalog<NativeGuestTrack | null>('song', { id: videoId });
      return track ? mapNativeTrack(track) : null;
    }
    return mapTrack(await requestJson(`/api/songs/${encodeURIComponent(videoId)}`));
  },

  async getAlbumTracks(browseId: string): Promise<YouTubeMusicTrack[]> {
    if (shouldUseNativeCatalog()) {
      const tracks = await YouTubeGuestEngine.catalog<NativeGuestTrack[]>('albumTracks', { id: browseId });
      return tracks.map(mapNativeTrack);
    }
    const payload = asRecord(await requestJson(`/api/albums/${encodeURIComponent(browseId)}`));
    return mapTracks(payload?.tracks);
  },

  async getArtistTracks(browseId: string): Promise<YouTubeMusicTrack[]> {
    if (shouldUseNativeCatalog()) {
      const tracks = await YouTubeGuestEngine.catalog<NativeGuestTrack[]>('artistTracks', { id: browseId });
      return tracks.map(mapNativeTrack);
    }
    const payload = asRecord(await requestJson(`/api/artists/${encodeURIComponent(browseId)}`));
    return mapTracks(payload?.tracks);
  },

  async getPlaylist(playlistId: string, limit = 100): Promise<{ playlist: YouTubeMusicCollection | null; tracks: YouTubeMusicTrack[] }> {
    if (shouldUseNativeCatalog()) {
      const payload = await YouTubeGuestEngine.catalog<{ playlist?: unknown; tracks?: NativeGuestTrack[] }>('playlist', { id: playlistId, limit });
      return {
        playlist: mapCollection(payload.playlist),
        tracks: (payload.tracks ?? []).map(mapNativeTrack),
      };
    }
    const payload = asRecord(await requestJson(`/api/playlists/${encodeURIComponent(playlistId)}?limit=${limit}`));
    return {
      playlist: mapCollection(payload?.playlist),
      tracks: mapTracks(payload?.tracks),
    };
  },

  async getRecommendations(): Promise<YouTubeMusicSection[]> {
    if (shouldUseNativeCatalog()) {
      return getNativeHomeSections();
    }
    return mapSections(await requestJson('/api/recommendations'));
  },

  async getCharts(country = 'US'): Promise<YouTubeMusicSection[]> {
    if (shouldUseNativeCatalog()) {
      return mapSections(await YouTubeGuestEngine.catalog('charts', { country }));
    }
    return mapSections(await requestJson(`/api/charts?country=${encodeURIComponent(country)}`));
  },
};
