import { Alert } from 'react-native';
import * as SecureStore from 'expo-secure-store';
import * as WebBrowser from 'expo-web-browser';
import { SpotifyNativePlaybackService } from 'musiq-spotify-native';

const STORAGE_KEY = 'musiqapp-spotify-account-v1';
const ACCESS_TOKEN_REFRESH_MARGIN_MS = 60_000;

type SpotifyAccountConnection = {
  accessToken: string;
  refreshToken: string;
  accessTokenExpiresAt: number;
  authorizedAt: number;
  scopes: string[];
};

export type SpotifyPlaybackCredentials = Pick<SpotifyAccountConnection, 'accessToken' | 'refreshToken' | 'accessTokenExpiresAt'>;

type SpotifyTokenPayload = {
  access_token?: string;
  refresh_token?: string;
  expires_in?: number;
  expires_at_ms?: number;
  scope?: string;
  error?: string;
  error_description?: string;
};

type SpotifyDeviceCodePayload = {
  device_code?: string;
  user_code?: string;
  verification_uri?: string;
  verification_uri_complete?: string;
  expires_in?: number;
  interval?: number;
  error?: string;
  error_description?: string;
};

const scopesFromResponse = (scope: string | undefined, fallback: string[]) => {
  const grantedScopes = scope?.trim().split(/\s+/).filter(Boolean);
  return grantedScopes?.length ? grantedScopes : [...fallback];
};

const sleep = (milliseconds: number) => new Promise<void>((resolve) => setTimeout(resolve, milliseconds));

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

const readSpotifyError = (payload: SpotifyTokenPayload | SpotifyDeviceCodePayload, fallback: string) => {
  const detail = payload.error_description?.trim() || payload.error?.trim();
  return detail ? `${fallback} ${detail}` : fallback;
};

const requestDeviceCode = async (): Promise<Required<Pick<SpotifyDeviceCodePayload, 'device_code' | 'verification_uri'>> & SpotifyDeviceCodePayload> => {
  const payload = await SpotifyNativePlaybackService.authAction<SpotifyDeviceCodePayload>('start');
  if (!payload.device_code || !payload.verification_uri) {
    throw new Error(readSpotifyError(payload, 'Spotify could not start device sign-in.'));
  }
  return payload as Required<Pick<SpotifyDeviceCodePayload, 'device_code' | 'verification_uri'>> & SpotifyDeviceCodePayload;
};

const pollForDeviceApproval = async (
  deviceCode: string,
  expiresInSeconds: number,
  initialIntervalSeconds: number,
): Promise<SpotifyTokenPayload> => {
  const deadline = Date.now() + Math.max(60, expiresInSeconds) * 1_000;
  let intervalMs = Math.max(1, initialIntervalSeconds) * 1_000;

  while (Date.now() < deadline) {
    await sleep(intervalMs);
    const payload = await SpotifyNativePlaybackService.authAction<SpotifyTokenPayload & { state?: string }>('poll', deviceCode);
    if (payload.state === 'approved' && payload.access_token && payload.refresh_token) return payload;
    if (payload.state === 'pending') continue;
    if (payload.state === 'slow_down') {
      intervalMs = Math.min(intervalMs + 5_000, 60_000);
      continue;
    }
    if (payload.state === 'expired') throw new Error('Spotify pairing expired. Please tap Connect Spotify and try again.');
    if (payload.state === 'denied') throw new Error('Spotify sign-in was cancelled.');
    throw new Error(readSpotifyError(payload, 'Spotify sign-in failed.'));
  }
  throw new Error('Spotify pairing expired. Please tap Connect Spotify and try again.');
};

let refreshInFlight: Promise<string | null> | null = null;

const refreshAccessToken = async (forceRefresh = false): Promise<string | null> => {
  const connection = await readConnection();
  if (!connection?.refreshToken) return null;
  if (!forceRefresh && connection.accessTokenExpiresAt > Date.now() + ACCESS_TOKEN_REFRESH_MARGIN_MS) {
    return connection.accessToken;
  }

  let payload: SpotifyTokenPayload;
  try {
    payload = await SpotifyNativePlaybackService.authAction<SpotifyTokenPayload>('refresh', connection.refreshToken);
  } catch (error) {
    if (error instanceof Error && /invalid_grant/i.test(error.message)) {
      await SecureStore.deleteItemAsync(STORAGE_KEY).catch(() => undefined);
      return null;
    }
    throw error;
  }
  if (!payload.access_token) throw new Error(readSpotifyError(payload, 'Spotify session renewal failed.'));

  await saveConnection({
    accessToken: payload.access_token,
    refreshToken: payload.refresh_token || connection.refreshToken,
    accessTokenExpiresAt: payload.expires_at_ms ?? Date.now() + (payload.expires_in ?? 3_600) * 1_000,
    authorizedAt: connection.authorizedAt,
    scopes: scopesFromResponse(payload.scope, connection.scopes),
  });
  return payload.access_token;
};

const getSharedAccessToken = (forceRefresh = false): Promise<string | null> => {
  if (refreshInFlight) return refreshInFlight;
  refreshInFlight = refreshAccessToken(forceRefresh).finally(() => {
    refreshInFlight = null;
  });
  return refreshInFlight;
};

export const SpotifyAccountAuthService = {
  // Retained for existing callers. Device authorization intentionally has no
  // callback/redirect URI.
  get redirectUri() {
    return '';
  },

  async connectAndSave(): Promise<void> {
    const device = await requestDeviceCode();
    if (!device.verification_uri_complete && device.user_code) {
      await new Promise<void>((resolve, reject) => {
        Alert.alert(
          'Connect Spotify',
          `Open Spotify pairing and enter code ${device.user_code}.`,
          [
            { text: 'Cancel', style: 'cancel', onPress: () => reject(new Error('Spotify sign-in was cancelled.')) },
            { text: 'Open Spotify', onPress: resolve },
          ],
        );
      });
    }
    const verificationUrl = device.verification_uri_complete || device.verification_uri;
    let browserError: unknown;
    const browserTask = WebBrowser.openBrowserAsync(verificationUrl).catch((error: unknown) => {
      browserError = error;
      return null;
    });

    try {
      // Let iOS Safari View Controller / Android Custom Tabs launch before the
      // first poll. Spotify's response interval is normally five seconds.
      await sleep(350);
      if (browserError) throw new Error('Could not open Spotify sign-in in the in-app browser.');
      const token = await pollForDeviceApproval(
        device.device_code,
        device.expires_in ?? 300,
        device.interval ?? 5,
      );
      await SpotifyNativePlaybackService.authAction<{ ok: boolean }>('reset');
      await saveConnection({
        accessToken: token.access_token!,
        refreshToken: token.refresh_token!,
        accessTokenExpiresAt: token.expires_at_ms ?? Date.now() + (token.expires_in ?? 3_600) * 1_000,
        authorizedAt: Date.now(),
        scopes: scopesFromResponse(token.scope, []),
      });
      WebBrowser.dismissBrowser();
    } catch (error) {
      WebBrowser.dismissBrowser();
      throw error;
    } finally {
      void browserTask;
    }
  },

  async hasHomeAccess(): Promise<boolean> {
    const connection = await readConnection();
    return Boolean(connection?.refreshToken);
  },

  async getAccessToken(forceRefresh = false): Promise<string | null> {
    return getSharedAccessToken(forceRefresh);
  },

  async getPlaybackCredentials(): Promise<SpotifyPlaybackCredentials | null> {
    const accessToken = await getSharedAccessToken(false);
    if (!accessToken) return null;
    const connection = await readConnection();
    if (!connection?.refreshToken) return null;
    return {
      accessToken,
      refreshToken: connection.refreshToken,
      accessTokenExpiresAt: connection.accessTokenExpiresAt,
    };
  },

  async disconnect(): Promise<void> {
    await SecureStore.deleteItemAsync(STORAGE_KEY);
    await SpotifyNativePlaybackService.authAction<{ ok: boolean }>('reset').catch(() => undefined);
  },
};
