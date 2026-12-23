import * as SecureStore from 'expo-secure-store';

export const LYRICS_PROVIDER_DEFINITIONS = [
  { id: 'local-files', name: 'Local files', defaultEnabled: true },
  { id: 'unison', name: 'Unison', defaultEnabled: true },
  { id: 'lrc-red', name: 'lrc.red', defaultEnabled: true },
  { id: 'spotify', name: 'Spotify', defaultEnabled: false },
  { id: 'youtube-music', name: 'YouTube Music', defaultEnabled: true },
  { id: 'lrclib', name: 'LRCLIB', defaultEnabled: true },
  { id: 'kugou', name: 'Kugou', defaultEnabled: false },
  { id: 'netease', name: 'NetEase', defaultEnabled: false },
] as const;

export type LyricsProviderId = (typeof LYRICS_PROVIDER_DEFINITIONS)[number]['id'];
export const LYRICS_PROVIDER_DEFAULT_ORDER = [
  'netease',
  'unison',
  'lrc-red',
  'spotify',
  'youtube-music',
  'lrclib',
  'kugou',
] as const;
export type LyricsProviderOrderId = (typeof LYRICS_PROVIDER_DEFAULT_ORDER)[number];
export type SpotifyConnectionSettings = {
  clientId: string;
  accessToken?: string;
  refreshToken?: string;
  accessTokenExpiresAt?: number;
  authorizedAt?: number;
};
export type LyricsProviderConnectionSettings = { spotify?: SpotifyConnectionSettings };

export type LyricsProviderSettings = {
  enabled: Record<LyricsProviderId, boolean>;
  order: LyricsProviderOrderId[];
  preferWordSynced: boolean;
  connections: LyricsProviderConnectionSettings;
};

export const isLyricsProviderConfigured = (
  provider: LyricsProviderId,
  connections: LyricsProviderConnectionSettings,
) => {
  if (provider === 'spotify') return Boolean(
    connections.spotify?.clientId.trim()
      && connections.spotify.refreshToken?.trim()
      && connections.spotify.accessToken?.trim(),
  );
  return true;
};

const STORAGE_KEY = 'musiqapp-lrc-provider-settings-v1';
const defaults = (): LyricsProviderSettings => ({
  enabled: Object.fromEntries(LYRICS_PROVIDER_DEFINITIONS.map(({ id, defaultEnabled }) => [id, defaultEnabled])) as Record<LyricsProviderId, boolean>,
  order: [...LYRICS_PROVIDER_DEFAULT_ORDER],
  preferWordSynced: true,
  connections: {},
});

const normalize = (value: unknown): LyricsProviderSettings => {
  const result = defaults();
  if (!value || typeof value !== 'object') return result;
  const settings = value as { enabled?: unknown; order?: unknown; preferWordSynced?: unknown; connections?: unknown };
  if (settings.enabled && typeof settings.enabled === 'object') {
    const enabled = settings.enabled as Record<string, unknown>;
    for (const { id } of LYRICS_PROVIDER_DEFINITIONS) {
      if (typeof enabled[id] === 'boolean') result.enabled[id] = enabled[id] as boolean;
    }
  }
  if (Array.isArray(settings.order)) {
    const allowed = new Set<string>(LYRICS_PROVIDER_DEFAULT_ORDER);
    const requested = settings.order.filter((id): id is LyricsProviderOrderId => typeof id === 'string' && allowed.has(id));
    result.order = [...new Set(requested), ...LYRICS_PROVIDER_DEFAULT_ORDER.filter((id) => !requested.includes(id))];
  }
  if (typeof settings.preferWordSynced === 'boolean') result.preferWordSynced = settings.preferWordSynced;
  if (settings.connections && typeof settings.connections === 'object') {
    const rawConnections = settings.connections as Record<string, unknown>;
    const rawSpotify = rawConnections.spotify;
    if (rawSpotify && typeof rawSpotify === 'object') {
      const spotify = rawSpotify as Record<string, unknown>;
      const clientId = typeof spotify.clientId === 'string' ? spotify.clientId.trim() : '';
      const accessToken = typeof spotify.accessToken === 'string' ? spotify.accessToken : '';
      const refreshToken = typeof spotify.refreshToken === 'string' ? spotify.refreshToken : '';
      const accessTokenExpiresAt = typeof spotify.accessTokenExpiresAt === 'number' ? spotify.accessTokenExpiresAt : undefined;
      const authorizedAt = typeof spotify.authorizedAt === 'number' ? spotify.authorizedAt : undefined;
      if (clientId) {
        result.connections.spotify = {
          clientId,
          ...(accessToken ? { accessToken } : {}),
          ...(refreshToken ? { refreshToken } : {}),
          ...(accessTokenExpiresAt !== undefined ? { accessTokenExpiresAt } : {}),
          ...(authorizedAt !== undefined ? { authorizedAt } : {}),
        };
      }
    }
  }
  if (!isLyricsProviderConfigured('spotify', result.connections)) result.enabled.spotify = false;
  return result;
};

export const LyricsProviderSettingsService = {
  async get(): Promise<LyricsProviderSettings> {
    const stored = await SecureStore.getItemAsync(STORAGE_KEY).catch(() => null);
    if (!stored) return defaults();
    try {
      const normalized = normalize(JSON.parse(stored));
      const serialized = JSON.stringify(normalized);
      if (serialized !== stored) await SecureStore.setItemAsync(STORAGE_KEY, serialized).catch(() => undefined);
      return normalized;
    } catch {
      return defaults();
    }
  },

  async update(next: LyricsProviderSettings): Promise<void> {
    await SecureStore.setItemAsync(STORAGE_KEY, JSON.stringify(normalize(next)));
  },
};
