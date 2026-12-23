import * as AuthSession from 'expo-auth-session';
import { LyricsProviderSettingsService, type SpotifyConnectionSettings } from './LyricsProviderSettingsService';

const spotifyDiscovery = {
  authorizationEndpoint: 'https://accounts.spotify.com/authorize',
  tokenEndpoint: 'https://accounts.spotify.com/api/token',
};
const spotifyRedirectUri = AuthSession.makeRedirectUri({ scheme: 'musiqapp', path: 'spotify-auth' });
const ACCESS_TOKEN_REFRESH_MARGIN_MS = 60_000;
const REFRESH_TOKEN_LIFETIME_MS = 180 * 24 * 60 * 60 * 1_000;

let refreshInFlight: Promise<string | null> | null = null;

const saveConnection = async (connection: SpotifyConnectionSettings, disableProvider = false) => {
  const current = await LyricsProviderSettingsService.get();
  await LyricsProviderSettingsService.update({
    ...current,
    enabled: disableProvider ? { ...current.enabled, spotify: false } : current.enabled,
    connections: { spotify: connection },
  });
};

const invalidGrant = (error: unknown) => {
  if (!error || typeof error !== 'object') return false;
  const params = (error as { params?: unknown }).params;
  return Boolean(params && typeof params === 'object' && (params as Record<string, unknown>).error === 'invalid_grant');
};

const refreshAccessToken = async (forceRefresh = false): Promise<string | null> => {
  const settings = await LyricsProviderSettingsService.get();
  const connection = settings.connections.spotify;
  if (!connection?.clientId || !connection.refreshToken) return null;

  const authorizedAt = connection.authorizedAt ?? 0;
  if (!authorizedAt || Date.now() - authorizedAt >= REFRESH_TOKEN_LIFETIME_MS) {
    await saveConnection({ clientId: connection.clientId }, true);
    return null;
  }

  if (!forceRefresh && connection.accessToken && (connection.accessTokenExpiresAt ?? 0) > Date.now() + ACCESS_TOKEN_REFRESH_MARGIN_MS) {
    return connection.accessToken;
  }

  try {
    const response = await AuthSession.refreshAsync(
      { clientId: connection.clientId, refreshToken: connection.refreshToken },
      { tokenEndpoint: spotifyDiscovery.tokenEndpoint },
    );
    if (!response.accessToken) throw new Error('Spotify did not return an access token.');

    const refreshed: SpotifyConnectionSettings = {
      clientId: connection.clientId,
      accessToken: response.accessToken,
      refreshToken: response.refreshToken ?? connection.refreshToken,
      accessTokenExpiresAt: Date.now() + (response.expiresIn ?? 3_600) * 1_000,
      authorizedAt,
    };
    await saveConnection(refreshed);
    return response.accessToken;
  } catch (error) {
    if (invalidGrant(error)) {
      await saveConnection({ clientId: connection.clientId }, true);
      return null;
    }
    throw error;
  }
};

export const SpotifyAuthService = {
  get redirectUri() {
    return spotifyRedirectUri;
  },

  async connect(clientIdValue: string): Promise<SpotifyConnectionSettings> {
    const clientId = clientIdValue.trim();
    if (!clientId) throw new Error('Enter your Spotify Client ID first.');

    const request = new AuthSession.AuthRequest({
      clientId,
      redirectUri: spotifyRedirectUri,
      responseType: AuthSession.ResponseType.Code,
      codeChallengeMethod: AuthSession.CodeChallengeMethod.S256,
      usePKCE: true,
      scopes: [],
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
    return {
      clientId,
      accessToken: response.accessToken,
      refreshToken: response.refreshToken,
      accessTokenExpiresAt: Date.now() + (response.expiresIn ?? 3_600) * 1_000,
      authorizedAt: Date.now(),
    };
  },

  async getAccessToken(forceRefresh = false): Promise<string | null> {
    if (refreshInFlight) return refreshInFlight;
    refreshInFlight = refreshAccessToken(forceRefresh).finally(() => {
      refreshInFlight = null;
    });
    return refreshInFlight;
  },

  async disconnect(): Promise<void> {
    const settings = await LyricsProviderSettingsService.get();
    await LyricsProviderSettingsService.update({
      ...settings,
      enabled: { ...settings.enabled, spotify: false },
      connections: {},
    });
  },
};
