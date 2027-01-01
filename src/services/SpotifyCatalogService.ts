import type { Track } from '../types';
import { SpotifyAccountAuthService } from './SpotifyAccountAuthService';
import { SpotifyNativePlaybackService } from 'musiq-spotify-native';

export type SpotifyPlaylist = {
  id: string;
  name: string;
  artwork: string;
  owner: string;
  trackCount: number;
  url: string;
};

export type SpotifyHomeContent = {
  playlists: SpotifyPlaylist[];
  playlistsError?: string;
  homeError?: string;
  topTracks: Track[];
  madeForYouTitle: string;
  madeForYou: SpotifyMadeForYouCard[];
  topMixesTitle: string;
  topMixes: SpotifyMadeForYouCard[];
};

export type SpotifyMadeForYouCard = {
  id: string;
  title: string;
  subtitle: string;
  artwork: string;
  url: string;
};

export type SpotifyAlbumResult = {
  id: string;
  name: string;
  artist: string;
  artwork: string;
  releaseDate: string;
  trackCount: number;
  url: string;
};

export type SpotifyArtistResult = {
  id: string;
  name: string;
  artwork: string;
  url: string;
};

export type SpotifySearchResults = {
  tracks: Track[];
  albums: SpotifyAlbumResult[];
  artists: SpotifyArtistResult[];
};

export type MystifyLyrics = {
  sync_type?: string;
  provider?: string | null;
  provider_display_name?: string | null;
  language?: string | null;
  is_rtl?: boolean;
  lines?: {
    start_ms?: number;
    end_ms?: number | null;
    words?: string;
    syllables?: { start?: number; start_ms?: number; end_ms?: number | null }[];
    background_words?: string | null;
    background_syllables?: { start?: number; start_ms?: number; end_ms?: number | null }[];
    is_background?: boolean;
  }[];
};

const formatDuration = (durationMs: number) => {
  const seconds = Math.max(0, Math.floor(durationMs / 1_000));
  return `${Math.floor(seconds / 60)}:${String(seconds % 60).padStart(2, '0')}`;
};

const findImageUrl = (value: unknown, depth = 0): string => {
  if (depth > 8 || value === null || typeof value !== 'object') return '';
  if (Array.isArray(value)) {
    for (const item of value) {
      const found = findImageUrl(item, depth + 1);
      if (found) return found;
    }
    return '';
  }
  const record = value as Record<string, unknown>;
  if (typeof record.url === 'string' && /^https:\/\//.test(record.url)) return record.url;
  for (const child of Object.values(record)) {
    const found = findImageUrl(child, depth + 1);
    if (found) return found;
  }
  return '';
};

const spotifyUrlFromUri = (uri: string): string => {
  const match = uri.match(/^spotify:(track|album|artist|playlist):([^:?]+)/);
  return match
    ? `https://open.spotify.com/${match[1]}/${encodeURIComponent(match[2])}`
    : 'https://open.spotify.com';
};

const getHomeSectionTitle = (section: unknown): string => {
  if (!section || typeof section !== 'object') return '';
  const data = (section as Record<string, unknown>).data;
  if (!data || typeof data !== 'object') return '';
  const title = (data as Record<string, unknown>).title;
  if (!title || typeof title !== 'object') return '';
  const label = title as Record<string, unknown>;
  return (typeof label.transformedLabel === 'string' && label.transformedLabel)
    || (typeof label.translatedBaseText === 'string' && label.translatedBaseText)
    || '';
};

const parseMadeForYouCard = (wrapper: unknown): SpotifyMadeForYouCard | null => {
  if (!wrapper || typeof wrapper !== 'object') return null;
  const outer = wrapper as Record<string, unknown>;
  const candidate = outer.item && typeof outer.item === 'object' ? outer.item as Record<string, unknown> : outer;
  const nestedData = candidate.data && typeof candidate.data === 'object' ? candidate.data as Record<string, unknown> : null;
  const entity = nestedData?.__typename ? nestedData : candidate;
  const uri = (typeof entity.uri === 'string' && entity.uri) || (typeof candidate.uri === 'string' && candidate.uri) || '';
  const attrs = Array.isArray(entity.attributes) ? entity.attributes as Record<string, unknown>[] : [];
  const attribute = (name: string) => attrs.find((item) => item.key === name)?.value;
  const title = (typeof entity.name === 'string' && entity.name)
    || (typeof attribute('name') === 'string' && attribute('name') as string)
    || '';
  if (!uri || !title) return null;
  const ownerData = entity.ownerV2 && typeof entity.ownerV2 === 'object'
    ? (entity.ownerV2 as Record<string, unknown>).data as Record<string, unknown> | undefined
    : undefined;
  const subtitle = (typeof ownerData?.name === 'string' && ownerData.name)
    || (typeof entity.subtitle === 'string' && entity.subtitle)
    || (typeof entity.description === 'string' && entity.description)
    || 'Spotify';
  const artwork = findImageUrl(entity.images)
    || findImageUrl(entity.coverArt)
    || findImageUrl(entity.visualIdentity)
    || (typeof attribute('image_url') === 'string' ? attribute('image_url') as string : '');
  return {
    id: uri,
    title,
    subtitle,
    artwork,
    url: spotifyUrlFromUri(uri),
  };
};

const parseSpotifyHomeSections = (payload: unknown): Pick<SpotifyHomeContent, 'madeForYouTitle' | 'madeForYou' | 'topMixesTitle' | 'topMixes'> => {
  const empty = { madeForYouTitle: '', madeForYou: [], topMixesTitle: '', topMixes: [] };
  if (!payload || typeof payload !== 'object') return empty;
  const root = (payload as Record<string, unknown>).data;
  if (!root || typeof root !== 'object') return empty;
  const home = (root as Record<string, unknown>).home;
  if (!home || typeof home !== 'object') return empty;
  const sectionContainer = (home as Record<string, unknown>).sectionContainer;
  if (!sectionContainer || typeof sectionContainer !== 'object') return empty;
  const sections = (sectionContainer as Record<string, unknown>).sections;
  if (!sections || typeof sections !== 'object') return empty;
  const sectionItems = (sections as Record<string, unknown>).items;
  if (!Array.isArray(sectionItems)) return empty;

  const madeForYou: SpotifyMadeForYouCard[] = [];
  const topMixes: SpotifyMadeForYouCard[] = [];
  let madeForYouTitle = '';
  let topMixesTitle = '';
  for (const section of sectionItems) {
    const currentTitle = getHomeSectionTitle(section);
    const isMadeForYou = /made\s*for/i.test(currentTitle);
    const isTopMixes = /top\s+mix/i.test(currentTitle);
    if (!isMadeForYou && !isTopMixes) continue;
    if (isMadeForYou && !madeForYouTitle) madeForYouTitle = currentTitle;
    if (isTopMixes && !topMixesTitle) topMixesTitle = currentTitle;
    if (!section || typeof section !== 'object') continue;
    const items = (section as Record<string, unknown>).sectionItems;
    const entries = items && typeof items === 'object' ? (items as Record<string, unknown>).items : null;
    if (!Array.isArray(entries)) continue;
    for (const item of entries) {
      if (!item || typeof item !== 'object') continue;
      const content = (item as Record<string, unknown>).content;
      const parsed = parseMadeForYouCard(content);
      if (parsed) (isTopMixes ? topMixes : madeForYou).push(parsed);
      const contentRecord = content && typeof content === 'object' ? content as Record<string, unknown> : null;
      const nestedItems = contentRecord?.data && typeof contentRecord.data === 'object'
        ? (contentRecord.data as Record<string, unknown>).items
        : null;
      const nestedEntries = nestedItems && typeof nestedItems === 'object'
        ? (nestedItems as Record<string, unknown>).items
        : null;
      if (Array.isArray(nestedEntries)) {
        for (const nested of nestedEntries) {
          const nestedCard = parseMadeForYouCard(nested);
          if (nestedCard) (isTopMixes ? topMixes : madeForYou).push(nestedCard);
        }
      }
    }
  }
  return {
    madeForYouTitle,
    madeForYou: [...new Map(madeForYou.map((card) => [card.id, card])).values()],
    topMixesTitle,
    topMixes: [...new Map(topMixes.map((card) => [card.id, card])).values()],
  };
};

const fetchMystifyQuery = async <T,>(
  operationName: string,
  variables: Record<string, unknown>,
  signal?: AbortSignal,
): Promise<T> => {
  if (signal?.aborted) {
    const error = new Error('Spotify search was cancelled.');
    error.name = 'AbortError';
    throw error;
  }
  const credentials = await SpotifyAccountAuthService.getPlaybackCredentials();
  if (!credentials) throw new Error('Connect Spotify to search and load your music.');
  const payload = await SpotifyNativePlaybackService.queryCatalog<T>(
    operationName,
    variables,
    credentials.accessToken,
    credentials.refreshToken,
    credentials.accessTokenExpiresAt,
  );
  if (signal?.aborted) {
    const error = new Error('Spotify search was cancelled.');
    error.name = 'AbortError';
    throw error;
  }
  return payload;
};

const spotifyIdFromUri = (uri: string, expectedType: string): string => {
  const match = uri.match(new RegExp(`^spotify:${expectedType}:([^:?]+)`));
  return match?.[1] ?? '';
};

const entityFromWrapper = (value: unknown): Record<string, unknown> | null => {
  if (!value || typeof value !== 'object') return null;
  const wrapper = value as Record<string, unknown>;
  const item = wrapper.item && typeof wrapper.item === 'object' ? wrapper.item as Record<string, unknown> : wrapper;
  const data = item.data && typeof item.data === 'object' ? item.data as Record<string, unknown> : null;
  return data?.__typename ? data : item;
};

const nestedItems = (value: unknown): unknown[] => {
  if (!value || typeof value !== 'object') return [];
  const items = (value as Record<string, unknown>).items;
  return Array.isArray(items) ? items : [];
};

const getString = (value: unknown, key: string): string => {
  if (!value || typeof value !== 'object') return '';
  const result = (value as Record<string, unknown>)[key];
  return typeof result === 'string' ? result.trim() : '';
};

const getWrappedUri = (value: unknown): string => {
  const direct = getString(value, 'uri') || getString(value, '_uri');
  if (direct || !value || typeof value !== 'object') return direct;
  const item = (value as Record<string, unknown>).item;
  return getString(item, 'uri') || getString(item, '_uri');
};

const mapMystifyTrack = (wrapper: unknown, fallback: { albumName?: string; artwork?: string } = {}): Track | null => {
  const entity = entityFromWrapper(wrapper);
  if (!entity) return null;
  const uri = getString(entity, 'uri') || getString(entity, '_uri') || getWrappedUri(wrapper);
  const id = spotifyIdFromUri(uri, 'track');
  const title = getString(entity, 'name');
  if (!id || !title) return null;

  const artistRows = [
    ...nestedItems(entity.artists),
    ...nestedItems(entity.firstArtist),
    ...nestedItems(entity.otherArtists),
  ];
  const artists = artistRows.map((row) => {
    if (!row || typeof row !== 'object') return '';
    const artist = row as Record<string, unknown>;
    const profile = artist.profile && typeof artist.profile === 'object' ? artist.profile as Record<string, unknown> : null;
    return getString(profile, 'name') || getString(artist, 'name');
  }).filter(Boolean);
  const album = entity.albumOfTrack && typeof entity.albumOfTrack === 'object'
    ? entity.albumOfTrack as Record<string, unknown>
    : null;
  const duration = entity.duration && typeof entity.duration === 'object'
    ? Number((entity.duration as Record<string, unknown>).totalMilliseconds ?? 0)
    : entity.trackDuration && typeof entity.trackDuration === 'object'
      ? Number((entity.trackDuration as Record<string, unknown>).totalMilliseconds ?? 0)
      : 0;
  const durationMs = Number.isFinite(duration) ? Math.max(0, Math.floor(duration)) : 0;
  const albumName = getString(album, 'name') || fallback.albumName || 'Spotify';
  const albumArt = album?.coverArt ?? entity.coverArt;
  return {
    id: `spotify:${id}`,
    provider: 'spotify',
    providerId: id,
    title,
    artist: artists.join(', ') || 'Unknown artist',
    album: albumName,
    durationSeconds: durationMs / 1_000,
    duration: durationMs > 0 ? formatDuration(durationMs) : '—',
    artwork: findImageUrl(albumArt) || fallback.artwork || '',
    shareUrl: `https://open.spotify.com/track/${encodeURIComponent(id)}`,
    downloadUrl: null,
    downloadAllowed: false,
  };
};

const mapMystifyAlbum = (wrapper: unknown): SpotifyAlbumResult | null => {
  const entity = entityFromWrapper(wrapper);
  if (!entity) return null;
  const uri = getString(entity, 'uri') || getWrappedUri(wrapper);
  const id = spotifyIdFromUri(uri, 'album');
  if (!id) return null;
  const artists = nestedItems(entity.artists).map((row) => {
    if (!row || typeof row !== 'object') return '';
    const value = row as Record<string, unknown>;
    const profile = value.profile && typeof value.profile === 'object' ? value.profile as Record<string, unknown> : null;
    return getString(profile, 'name') || getString(value, 'name');
  }).filter(Boolean);
  const dateObject = entity.date && typeof entity.date === 'object' ? entity.date as Record<string, unknown> : null;
  const year = dateObject && typeof dateObject.year === 'number' ? String(dateObject.year) : getString(dateObject, 'year');
  const releaseDate = getString(dateObject, 'isoString').split('T')[0]
    || year
    || '';
  const tracks = entity.tracksV2 && typeof entity.tracksV2 === 'object' ? entity.tracksV2 as Record<string, unknown> : null;
  const total = Number(tracks?.totalCount ?? entity.totalTracks ?? 0);
  return {
    id,
    name: getString(entity, 'name') || 'Spotify album',
    artist: artists.join(', ') || 'Unknown artist',
    artwork: findImageUrl(entity.coverArt),
    releaseDate,
    trackCount: Number.isFinite(total) ? total : 0,
    url: `https://open.spotify.com/album/${encodeURIComponent(id)}`,
  };
};

const mapMystifyArtist = (wrapper: unknown): SpotifyArtistResult | null => {
  const entity = entityFromWrapper(wrapper);
  if (!entity) return null;
  const uri = getString(entity, 'uri') || getWrappedUri(wrapper);
  const id = spotifyIdFromUri(uri, 'artist');
  if (!id) return null;
  const profile = entity.profile && typeof entity.profile === 'object' ? entity.profile as Record<string, unknown> : null;
  const visuals = entity.visuals && typeof entity.visuals === 'object' ? entity.visuals as Record<string, unknown> : null;
  return {
    id,
    name: getString(profile, 'name') || getString(entity, 'name') || 'Spotify artist',
    artwork: findImageUrl(visuals?.avatarImage) || findImageUrl(entity.visualIdentity),
    url: `https://open.spotify.com/artist/${encodeURIComponent(id)}`,
  };
};

const mapMystifyPlaylist = (wrapper: unknown): SpotifyPlaylist | null => {
  const uri = getString(wrapper, 'uri');
  const id = spotifyIdFromUri(uri, 'playlist');
  if (!id) return null;
  const count = Number((wrapper as Record<string, unknown>).trackCount ?? 0);
  return {
    id,
    name: getString(wrapper, 'name') || 'Spotify playlist',
    artwork: getString(wrapper, 'artwork'),
    owner: getString(wrapper, 'owner') || 'Spotify',
    trackCount: Number.isFinite(count) ? count : 0,
    url: `https://open.spotify.com/playlist/${encodeURIComponent(id)}`,
  };
};

// Mirrors the PC app's Mystify Pathfinder home query to read Spotify's home shelves.
// Spotify may change this private endpoint; top-mix cards are only available while it works.
const fetchMystifyHomeFeed = async (): Promise<Pick<SpotifyHomeContent, 'madeForYouTitle' | 'madeForYou' | 'topMixesTitle' | 'topMixes'>> => {
  const payload = await fetchMystifyQuery<unknown>('home', {
    includeHomeChapterVideoCards: false,
    homeEndUserIntegration: 'INTEGRATION_DESKTOP',
    timeZone: Intl.DateTimeFormat().resolvedOptions().timeZone || 'UTC',
    sp_t: '',
    facet: '',
    sectionItemsLimit: 10,
    includeEpisodeContentRatingsV2: false,
  });
  return parseSpotifyHomeSections(payload);
};

export const SpotifyCatalogService = {
  async getHomeContent(): Promise<SpotifyHomeContent> {
    const [playlistResult, homeResult] = await Promise.all([
      fetchMystifyQuery<{ items?: unknown[] }>('libraryV3', {})
        .then((payload) => ({ payload, error: '' }))
        .catch((error: unknown) => ({
          payload: null,
          error: error instanceof Error ? error.message : 'Spotify playlists could not be loaded.',
        })),
      fetchMystifyHomeFeed()
        .then((content) => ({ content, error: '' }))
        .catch((error: unknown) => ({
          content: parseSpotifyHomeSections(null),
          error: error instanceof Error ? error.message : 'Spotify recommendations could not be loaded.',
        })),
    ]);

    const libraryItems = Array.isArray(playlistResult.payload?.items) ? playlistResult.payload.items : [];
    const playlists = libraryItems
      .map((entry) => mapMystifyPlaylist(entry))
      .filter((entry): entry is SpotifyPlaylist => entry !== null);

    return {
      playlists,
      playlistsError: playlistResult.error,
      homeError: homeResult.error,
      topTracks: [],
      ...homeResult.content,
    };
  },

  async search(query: string, signal?: AbortSignal): Promise<SpotifySearchResults> {
    const trimmed = query.trim();
    if (!trimmed) return { tracks: [], albums: [], artists: [] };
    const data = await fetchMystifyQuery<unknown>('searchDesktop', {
      searchTerm: trimmed,
      offset: 0,
      limit: 30,
      numberOfTopResults: 5,
      includeAudiobooks: true,
      includeArtistHasConcertsField: false,
      includePreReleases: true,
      includeAlbumPreReleases: false,
      includeAuthors: true,
      includeEpisodeContentRatingsV2: false,
      isPrefix: null,
      sectionFilters: ['GENERIC'],
      clientFeatures: [],
    }, signal);
    const root = data && typeof data === 'object' ? (data as Record<string, unknown>).data : null;
    const search = root && typeof root === 'object' ? (root as Record<string, unknown>).searchV2 : null;
    const searchData = search && typeof search === 'object' ? search as Record<string, unknown> : {};
    const tracksV2 = searchData.tracksV2 && typeof searchData.tracksV2 === 'object'
      ? searchData.tracksV2 as Record<string, unknown>
      : null;
    const albumsV2 = searchData.albumsV2 && typeof searchData.albumsV2 === 'object'
      ? searchData.albumsV2 as Record<string, unknown>
      : null;
    return {
      tracks: nestedItems(tracksV2).map((track) => mapMystifyTrack(track)).filter((track): track is Track => track !== null),
      albums: nestedItems(albumsV2).map(mapMystifyAlbum).filter((album): album is SpotifyAlbumResult => album !== null),
      artists: nestedItems(searchData.artists).map(mapMystifyArtist).filter((artist): artist is SpotifyArtistResult => artist !== null),
    };
  },

  async getTrackById(trackId: string): Promise<Track | null> {
    const payload = await fetchMystifyQuery<unknown>('getTrack', {
      uri: `spotify:track:${trackId}`,
    });
    const data = payload && typeof payload === 'object' ? (payload as Record<string, unknown>).data : null;
    const track = data && typeof data === 'object' ? (data as Record<string, unknown>).trackUnion : null;
    return mapMystifyTrack(track);
  },

  async getAlbumTracks(album: SpotifyAlbumResult): Promise<Track[]> {
    const payload = await fetchMystifyQuery<unknown>('getAlbum', {
      uri: `spotify:album:${album.id}`,
      locale: '',
      offset: 0,
      limit: 50,
    });
    const data = payload && typeof payload === 'object' ? (payload as Record<string, unknown>).data : null;
    const albumUnion = data && typeof data === 'object' ? (data as Record<string, unknown>).albumUnion : null;
    const tracksV2 = albumUnion && typeof albumUnion === 'object'
      ? (albumUnion as Record<string, unknown>).tracksV2
      : null;
    return nestedItems(tracksV2).map((entry) => {
      if (!entry || typeof entry !== 'object') return null;
      const track = (entry as Record<string, unknown>).track ?? entry;
      return mapMystifyTrack(track, { albumName: album.name, artwork: album.artwork });
    }).filter((track): track is Track => track !== null);
  },

  async getArtistTracks(artist: SpotifyArtistResult): Promise<Track[]> {
    const payload = await fetchMystifyQuery<unknown>('queryArtistOverview', {
      uri: `spotify:artist:${artist.id}`,
      locale: '',
      preReleaseV2: false,
      includeMusicVideoPreviews: false,
    });
    const data = payload && typeof payload === 'object' ? (payload as Record<string, unknown>).data : null;
    const artistUnion = data && typeof data === 'object' ? (data as Record<string, unknown>).artistUnion : null;
    const discography = artistUnion && typeof artistUnion === 'object'
      ? (artistUnion as Record<string, unknown>).discography
      : null;
    const topTracks = discography && typeof discography === 'object'
      ? (discography as Record<string, unknown>).topTracks
      : null;
    return nestedItems(topTracks).map((entry) => {
      if (!entry || typeof entry !== 'object') return null;
      return mapMystifyTrack((entry as Record<string, unknown>).track ?? entry);
    }).filter((track): track is Track => track !== null);
  },

  async getLyrics(trackId: string): Promise<MystifyLyrics> {
    return fetchMystifyQuery<MystifyLyrics>('lyrics', { uri: `spotify:track:${trackId}` });
  },
};
