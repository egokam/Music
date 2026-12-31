import * as AuthSession from 'expo-auth-session';
import * as SecureStore from 'expo-secure-store';

const spotifyDiscovery = {
  authorizationEndpoint: 'https://accounts.spotify.com/authorize',
  tokenEndpoint: 'https://accounts.spotify.com/api/token',
};
const spotifyRedirectUri = AuthSession.makeRedirectUri({ scheme: 'musiqapp', path: 'spotify-auth' });
const SPOTIFY_ACCOUNT_SCOPES = [
  'playlist-read-private',
  'playlist-read-collaborative',
  'user-library-read',
  'user-top-read',
  'user-read-playback-state',
  'user-modify-playback-state',
];
const STORAGE_KEY = 'musiqapp-spotify-account-v1';
const ACCESS_TOKEN_REFRESH_MARGIN_MS = 60_000;

const scopesFromResponse = (scope: string | undefined, fallback: string[]) => {
  const grantedScopes = scope?.trim().split(/\s+/).filter(Boolean);
  return grantedScopes?.length ? grantedScopes : [...fallback];
};

type SpotifyAccountConnection = {
  accessToken: string;
  refreshToken: string;
  accessTokenExpiresAt: number;
  authorizedAt: number;
  scopes: string[];
};

let refreshInFlight: Promise<string | null> | null = null;

const getClientId = () => process.env.EXPO_PUBLIC_SPOTIFY_CLIENT_ID?.trim() ?? '';

const readConnection = async (): Promise<SpotifyAccountConnection | null> => {
  const stored = await SecureStore.getItemAsync(STORAGE_KEY).catch(() => null);
  if (!stored) return null;
  try {
    const value = JSON.parse(stored) as Partial<SpotifyAccountConnection>;
    if (
      typeof value.accessToken !== 'string'
      || typeof value.refreshToken !== 'string'
      || typeof value.accessTokenExpiresAt !== 'number'
      || typeof value.authorizedAt !== 'number'
      || !Array.isArray(value.scopes)
    ) return null;
    return {
      accessToken: value.accessToken,
      refreshToken: value.refreshToken,
      accessTokenExpiresAt: value.accessTokenExpiresAt,
      authorizedAt: value.authorizedAt,
      scopes: value.scopes.filter((scope): scope is string => typeof scope === 'string'),
    };
  } catch {
    return null;
  }
};

const saveConnection = (connection: SpotifyAccountConnection) =>
  SecureStore.setItemAsync(STORAGE_KEY, JSON.stringify(connection));

const invalidGrant = (error: unknown) => {
  if (!error || typeof error !== 'object') return false;
  const params = (error as { params?: unknown }).params;
  return Boolean(params && typeof params === 'object' && (params as Record<string, unknown>).error === 'invalid_grant');
};

const refreshAccessToken = async (forceRefresh = false): Promise<string | null> => {
  const clientId = getClientId();
  const connection = await readConnection();
  if (!clientId || !connection?.refreshToken) return null;
  if (!forceRefresh && connection.accessTokenExpiresAt > Date.now() + ACCESS_TOKEN_REFRESH_MARGIN_MS) {
    return connection.accessToken;
  }

  try {
    const response = await AuthSession.refreshAsync(
      { clientId, refreshToken: connection.refreshToken },
      { tokenEndpoint: spotifyDiscovery.tokenEndpoint },
    );
    if (!response.accessToken) throw new Error('Spotify did not return an access token.');
    const refreshed: SpotifyAccountConnection = {
      accessToken: response.accessToken,
      refreshToken: response.refreshToken ?? connection.refreshToken,
      accessTokenExpiresAt: Date.now() + (response.expiresIn ?? 3_600) * 1_000,
      authorizedAt: connection.authorizedAt,
      scopes: scopesFromResponse(response.scope, connection.scopes),
    };
    await saveConnection(refreshed);
    return response.accessToken;
  } catch (error) {
    if (invalidGrant(error)) {
      await SecureStore.deleteItemAsync(STORAGE_KEY).catch(() => undefined);
      return null;
    }
    throw error;
  }
};

export const SpotifyAccountAuthService = {
  get redirectUri() {
    return spotifyRedirectUri;
  },

  async connectAndSave(): Promise<void> {
    const clientId = getClientId();
    if (!clientId) throw new Error('Spotify sign-in is not configured for this app build yet.');

    const request = new AuthSession.AuthRequest({
      clientId,
      redirectUri: spotifyRedirectUri,
      responseType: AuthSession.ResponseType.Code,
      codeChallengeMethod: AuthSession.CodeChallengeMethod.S256,
      usePKCE: true,
      scopes: SPOTIFY_ACCOUNT_SCOPES,
    });
    const result = await request.promptAsync(spotifyDiscovery);
    if (result.type !== 'success') {
      if (result.type === 'error') throw new Error(result.error?.description ?? 'Spotify sign-in failed.');
      throw new Error('Spotify sign-in was cancelled.');
    }
    if (result.params.error) throw new Error(`Spotify sign-in failed: ${result.params.error}`);
    if (!request.state || result.params.state !== request.state) throw new Error('Spotify sign-in could not be verified. Please try again.');
    const code = result.params.code;
    if (!code || !request.codeVerifier) throw new Error('Spotify did not complete the secure sign-in response.');

    const response = await AuthSession.exchangeCodeAsync({
      clientId,
      code,
      redirectUri: spotifyRedirectUri,
      extraParams: { code_verifier: request.codeVerifier },
    }, { tokenEndpoint: spotifyDiscovery.tokenEndpoint });
    if (!response.accessToken || !response.refreshToken) {
      throw new Error('Spotify did not return the tokens required for automatic renewal.');
    }

    await saveConnection({
      accessToken: response.accessToken,
      refreshToken: response.refreshToken,
      accessTokenExpiresAt: Date.now() + (response.expiresIn ?? 3_600) * 1_000,
      authorizedAt: Date.now(),
      scopes: scopesFromResponse(response.scope, SPOTIFY_ACCOUNT_SCOPES),
    });
  },

  async hasHomeAccess(): Promise<boolean> {
    if (!getClientId()) return false;
    const connection = await readConnection();
    return Boolean(
      connection?.refreshToken
      && SPOTIFY_ACCOUNT_SCOPES.every((scope) => connection.scopes.includes(scope)),
    );
  },

  async getAccessToken(forceRefresh = false): Promise<string | null> {
    if (refreshInFlight) return refreshInFlight;
    refreshInFlight = refreshAccessToken(forceRefresh).finally(() => {
      refreshInFlight = null;
    });
    return refreshInFlight;
  },

  async disconnect(): Promise<void> {
    await SecureStore.deleteItemAsync(STORAGE_KEY);
  },
};
