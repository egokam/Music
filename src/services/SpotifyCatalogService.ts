import type { Track } from '../types';
import { SpotifyAccountAuthService } from './SpotifyAccountAuthService';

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

type SpotifyImage = { url?: string | null };
type SpotifyPaging<T> = { items?: T[] | null };
type SpotifyArtistPayload = {
  id?: string | null;
  name?: string | null;
  images?: SpotifyImage[] | null;
  external_urls?: { spotify?: string | null } | null;
};
type SpotifyAlbumPayload = {
  id?: string | null;
  name?: string | null;
  images?: SpotifyImage[] | null;
  artists?: SpotifyArtistPayload[] | null;
  release_date?: string | null;
  total_tracks?: number | null;
  external_urls?: { spotify?: string | null } | null;
};
type SpotifyPlaylistPayload = {
  id?: string | null;
  name?: string | null;
  images?: SpotifyImage[] | null;
  owner?: { display_name?: string | null } | null;
  items?: { total?: number | null } | null;
  tracks?: { total?: number | null } | null;
  external_urls?: { spotify?: string | null } | null;
};
type SpotifyTrackPayload = {
  id?: string | null;
  name?: string | null;
  duration_ms?: number | null;
  artists?: SpotifyArtistPayload[] | null;
  album?: SpotifyAlbumPayload | null;
  external_urls?: { spotify?: string | null } | null;
  is_local?: boolean | null;
};
type SpotifySearchPayload = {
  tracks?: SpotifyPaging<SpotifyTrackPayload> | null;
  albums?: SpotifyPaging<SpotifyAlbumPayload> | null;
  artists?: SpotifyPaging<SpotifyArtistPayload> | null;
};

const SPOTIFY_API = 'https://api.spotify.com/v1';
const SPOTIFY_PATHFINDER = 'https://api-partner.spotify.com/pathfinder/v2/query';
const SPOTIFY_HOME_QUERY_HASH = 'b15801631eddd11480e2ffff75f2e7e68678c3f2fa4e9893829ee6b7dff1ff0b';
const HOME_PAGE_SIZE = 24;

const getSpotifyErrorDetail = async (response: Response): Promise<string> => {
  const body = await response.text().catch(() => '');
  if (!body) return '';
  try {
    const payload = JSON.parse(body) as { error?: { message?: unknown } | string; message?: unknown };
    const detail = typeof payload.error === 'string'
      ? payload.error
      : payload.error && typeof payload.error === 'object' && typeof payload.error.message === 'string'
        ? payload.error.message
        : typeof payload.message === 'string' ? payload.message : '';
    return detail.replace(/\s+/g, ' ').trim().slice(0, 180);
  } catch {
    return body.replace(/\s+/g, ' ').trim().slice(0, 180);
  }
};

const describeSpotifyError = (path: string, status: number, detail: string) => {
  const endpoint = path.split('?')[0];
  const normalized = detail.toLowerCase();
  if (status === 403 && /user may not be registered|not on (?:the )?allowlist|not allowlisted/.test(normalized)) {
    return 'This Spotify account is not on the app’s tester list. In Spotify Developer Dashboard, open the app → User Management and add the exact email for the account you signed in with, then tap Retry.';
  }
  if (status === 403 && /scope|permission|insufficient/.test(normalized)) {
    return `Spotify denied ${endpoint} because this connection is missing permission. Tap Reconnect Spotify and approve the requested access.${detail ? ` Spotify: ${detail}` : ''}`;
  }
  if (status === 403) {
    return `Spotify denied ${endpoint} (403)${detail ? `: ${detail}` : '.'} Check this account in your app’s Developer Dashboard → User Management. If the Spotify message mentions permission or scope, reconnect and approve access.`;
  }
  if (status === 429) return 'Spotify is temporarily rate-limiting requests. Try again shortly.';
  return `Spotify returned ${status} while loading ${endpoint}${detail ? `: ${detail}` : '.'}`;
};

const formatDuration = (durationMs: number) => {
  const seconds = Math.max(0, Math.floor(durationMs / 1_000));
  return `${Math.floor(seconds / 60)}:${String(seconds % 60).padStart(2, '0')}`;
};

const mapPlaylist = (playlist: SpotifyPlaylistPayload): SpotifyPlaylist | null => {
  const id = playlist.id?.trim();
  if (!id) return null;
  return {
    id,
    name: playlist.name?.trim() || 'Spotify playlist',
    artwork: playlist.images?.find((image) => image.url)?.url ?? '',
    owner: playlist.owner?.display_name?.trim() || 'Spotify',
    trackCount: playlist.items?.total ?? playlist.tracks?.total ?? 0,
    url: playlist.external_urls?.spotify || `https://open.spotify.com/playlist/${encodeURIComponent(id)}`,
  };
};

const mapTrack = (
  item: SpotifyTrackPayload | null | undefined,
  options: { dateAdded?: string | null; albumName?: string; artwork?: string } = {},
): Track | null => {
  const id = item?.id?.trim();
  const title = item?.name?.trim();
  if (!item || !id || !title || item.is_local) return null;

  const durationSeconds = Math.max(0, Math.floor((item.duration_ms ?? 0) / 1_000));
  const artist = item.artists?.map((entry) => entry.name?.trim()).filter(Boolean).join(', ') || 'Unknown artist';
  const albumName = item.album?.name?.trim() || options.albumName || 'Spotify';
  return {
    id: `spotify:${id}`,
    provider: 'spotify',
    providerId: id,
    title,
    artist,
    album: albumName,
    durationSeconds,
    duration: durationSeconds > 0 ? formatDuration(item.duration_ms ?? 0) : '—',
    artwork: item.album?.images?.find((image) => image.url)?.url ?? options.artwork ?? '',
    shareUrl: item.external_urls?.spotify || `https://open.spotify.com/track/${encodeURIComponent(id)}`,
    dateAdded: options.dateAdded ?? undefined,
    downloadUrl: null,
    downloadAllowed: false,
  };
};

const mapAlbum = (album: SpotifyAlbumPayload): SpotifyAlbumResult | null => {
  const id = album.id?.trim();
  if (!id) return null;
  return {
    id,
    name: album.name?.trim() || 'Spotify album',
    artist: album.artists?.map((artist) => artist.name?.trim()).filter(Boolean).join(', ') || 'Unknown artist',
    artwork: album.images?.find((image) => image.url)?.url ?? '',
    releaseDate: album.release_date?.trim() ?? '',
    trackCount: album.total_tracks ?? 0,
    url: album.external_urls?.spotify || `https://open.spotify.com/album/${encodeURIComponent(id)}`,
  };
};

const mapArtist = (artist: SpotifyArtistPayload): SpotifyArtistResult | null => {
  const id = artist.id?.trim();
  if (!id) return null;
  return {
    id,
    name: artist.name?.trim() || 'Spotify artist',
    artwork: artist.images?.find((image) => image.url)?.url ?? '',
    url: artist.external_urls?.spotify || `https://open.spotify.com/artist/${encodeURIComponent(id)}`,
  };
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

const fetchSpotify = async <T,>(path: string, signal?: AbortSignal): Promise<T> => {
  const request = (token: string) => fetch(`${SPOTIFY_API}${path}`, {
    headers: { Accept: 'application/json', Authorization: `Bearer ${token}` },
    ...(signal ? { signal } : {}),
  });

  let token = await SpotifyAccountAuthService.getAccessToken();
  if (!token) throw new Error('Connect Spotify to search and load your music.');
  let response = await request(token);
  if (response.status === 401) {
    token = await SpotifyAccountAuthService.getAccessToken(true);
    if (!token) throw new Error('Your Spotify session expired. Reconnect Spotify to continue.');
    response = await request(token);
  }
  if (!response.ok) {
    const detail = await getSpotifyErrorDetail(response);
    throw new Error(describeSpotifyError(path, response.status, detail));
  }
  return await response.json() as T;
};

// Mirrors the PC app's Mystify Pathfinder home query to read Spotify's home shelves.
// Spotify may change this private endpoint; top-mix cards are only available while it works.
const fetchMystifyHomeFeed = async (): Promise<Pick<SpotifyHomeContent, 'madeForYouTitle' | 'madeForYou' | 'topMixesTitle' | 'topMixes'>> => {
  const makeRequest = (token: string) => fetch(SPOTIFY_PATHFINDER, {
    method: 'POST',
    headers: {
      Accept: 'application/json',
      'Content-Type': 'application/json',
      Authorization: `Bearer ${token}`,
      'App-Platform': 'Win32',
      'Spotify-App-Version': '1.3.14.3042',
    },
    body: JSON.stringify({
      operationName: 'home',
      extensions: { persistedQuery: { version: 1, sha256Hash: SPOTIFY_HOME_QUERY_HASH } },
      variables: {
        includeHomeChapterVideoCards: false,
        homeEndUserIntegration: 'INTEGRATION_DESKTOP',
        timeZone: Intl.DateTimeFormat().resolvedOptions().timeZone || 'UTC',
        sp_t: '',
        facet: '',
        sectionItemsLimit: 10,
        includeEpisodeContentRatingsV2: false,
      },
    }),
  });

  let token = await SpotifyAccountAuthService.getAccessToken();
  if (!token) return parseSpotifyHomeSections(null);
  let response = await makeRequest(token);
  if (response.status === 401) {
    token = await SpotifyAccountAuthService.getAccessToken(true);
    if (!token) return parseSpotifyHomeSections(null);
    response = await makeRequest(token);
  }
  if (!response.ok) return parseSpotifyHomeSections(null);
  return parseSpotifyHomeSections(await response.json());
};

export const SpotifyCatalogService = {
  async getHomeContent(): Promise<SpotifyHomeContent> {
    const query = `?limit=${HOME_PAGE_SIZE}&offset=0`;
    const [playlistResult, topTrackPage, personalizedHome] = await Promise.all([
      fetchSpotify<SpotifyPaging<SpotifyPlaylistPayload>>(`/me/playlists${query}`)
        .then((page) => ({ page, error: '' }))
        .catch((error: unknown) => ({
          page: null,
          error: error instanceof Error ? error.message : 'Spotify playlists could not be loaded.',
        })),
      fetchSpotify<SpotifyPaging<SpotifyTrackPayload>>('/me/top/tracks?limit=20&time_range=medium_term').catch(() => ({ items: [] })),
      fetchMystifyHomeFeed().catch(() => ({ ...parseSpotifyHomeSections(null) })),
    ]);

    return {
      playlists: (playlistResult.page?.items ?? []).map(mapPlaylist).filter((item): item is SpotifyPlaylist => item !== null),
      playlistsError: playlistResult.error,
      topTracks: (topTrackPage.items ?? []).map((track) => mapTrack(track)).filter((item): item is Track => item !== null),
      ...personalizedHome,
    };
  },

  async search(query: string, signal?: AbortSignal): Promise<SpotifySearchResults> {
    const trimmed = query.trim();
    if (!trimmed) return { tracks: [], albums: [], artists: [] };
    const params = new URLSearchParams({ q: trimmed, type: 'track,album,artist', limit: '8' });
    const data = await fetchSpotify<SpotifySearchPayload>(`/search?${params.toString()}`, signal);
    return {
      tracks: (data.tracks?.items ?? []).map((track) => mapTrack(track)).filter((track): track is Track => track !== null),
      albums: (data.albums?.items ?? []).map(mapAlbum).filter((album): album is SpotifyAlbumResult => album !== null),
      artists: (data.artists?.items ?? []).map(mapArtist).filter((artist): artist is SpotifyArtistResult => artist !== null),
    };
  },

  async getTrackById(trackId: string): Promise<Track | null> {
    const payload = await fetchSpotify<SpotifyTrackPayload>(`/tracks/${encodeURIComponent(trackId)}`);
    return mapTrack(payload);
  },

  async getAlbumTracks(album: SpotifyAlbumResult): Promise<Track[]> {
    const params = new URLSearchParams({ limit: '50' });
    const page = await fetchSpotify<SpotifyPaging<SpotifyTrackPayload>>(`/albums/${encodeURIComponent(album.id)}/tracks?${params.toString()}`);
    return (page.items ?? []).map((track) => mapTrack(track, { albumName: album.name, artwork: album.artwork })).filter((track): track is Track => track !== null);
  },

  async getArtistTracks(artist: SpotifyArtistResult): Promise<Track[]> {
    // Spotify removed the artist top-tracks endpoint. A scoped catalog search
    // keeps artist results on the supported Web API surface.
    const params = new URLSearchParams({
      q: `artist:"${artist.name.replace(/["\\]/g, ' ').trim()}"`,
      type: 'track',
      limit: '50',
    });
    const page = await fetchSpotify<SpotifySearchPayload>(`/search?${params.toString()}`);
    return (page.tracks?.items ?? []).map((track) => mapTrack(track)).filter((track): track is Track => track !== null);
  },
};
