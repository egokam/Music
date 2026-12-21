import * as SecureStore from 'expo-secure-store';

export const LYRICS_PROVIDER_DEFINITIONS = [
  { id: 'local-files', name: 'Local files', defaultEnabled: true },
  { id: 'subsonic', name: 'Subsonic', defaultEnabled: false },
  { id: 'jellyfin', name: 'Jellyfin', defaultEnabled: false },
  { id: 'plex', name: 'Plex', defaultEnabled: false },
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
  'subsonic',
  'jellyfin',
  'plex',
  'unison',
  'lrc-red',
  'spotify',
  'youtube-music',
  'lrclib',
  'kugou',
] as const;
export type LyricsProviderOrderId = (typeof LYRICS_PROVIDER_DEFAULT_ORDER)[number];
export type LyricsProviderConnectionSettings = Partial<Record<'subsonic' | 'jellyfin' | 'plex' | 'spotify', {
  serverUrl?: string;
  username?: string;
  password?: string;
  token?: string;
}>>;

export type LyricsProviderSettings = {
  enabled: Record<LyricsProviderId, boolean>;
  order: LyricsProviderOrderId[];
  preferWordSynced: boolean;
  connections: LyricsProviderConnectionSettings;
};

export const lyricsProviderServerUrl = (value?: string) => {
  if (!value) return null;
  try {
    const url = new URL(value.trim());
    const host = url.hostname.toLowerCase().replace(/^\[|\]$/g, '');
    const isPrivateNetwork = host === 'localhost'
      || host.endsWith('.local')
      || host === '::1'
      || host.startsWith('127.')
      || host.startsWith('10.')
      || host.startsWith('192.168.')
      || /^172\.(1[6-9]|2\d|3[01])\./.test(host);
    return url.protocol === 'https:' || (url.protocol === 'http:' && isPrivateNetwork)
      ? url.toString().replace(/\/$/, '')
      : null;
  } catch {
    return null;
  }
};

export const isLyricsProviderConfigured = (
  provider: LyricsProviderId,
  connections: LyricsProviderConnectionSettings,
) => {
  if (provider === 'spotify') return Boolean(connections.spotify?.token?.trim());
  if (provider === 'subsonic') {
    const connection = connections.subsonic;
    return Boolean(lyricsProviderServerUrl(connection?.serverUrl) && connection?.username?.trim() && connection.password);
  }
  if (provider === 'jellyfin' || provider === 'plex') {
    const connection = connections[provider];
    return Boolean(lyricsProviderServerUrl(connection?.serverUrl) && connection?.token?.trim());
  }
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
    result.connections = settings.connections as LyricsProviderSettings['connections'];
  }
  for (const provider of ['subsonic', 'jellyfin', 'plex', 'spotify'] as const) {
    if (!isLyricsProviderConfigured(provider, result.connections)) result.enabled[provider] = false;
  }
  return result;
};

export const LyricsProviderSettingsService = {
  async get(): Promise<LyricsProviderSettings> {
    const stored = await SecureStore.getItemAsync(STORAGE_KEY).catch(() => null);
    if (!stored) return defaults();
    try {
      return normalize(JSON.parse(stored));
    } catch {
      return defaults();
    }
  },

  async update(next: LyricsProviderSettings): Promise<void> {
    await SecureStore.setItemAsync(STORAGE_KEY, JSON.stringify(normalize(next)));
  },
};
