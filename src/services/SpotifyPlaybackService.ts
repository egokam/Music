import { SpotifyAccountAuthService } from './SpotifyAccountAuthService';

const PLAYER_API = 'https://api.spotify.com/v1/me/player';

export type SpotifyRemotePlaybackState = {
  isPlaying: boolean;
  progressSeconds: number;
  durationSeconds: number;
  trackId: string | null;
};

type SpotifyPlaybackPayload = {
  is_playing?: boolean;
  progress_ms?: number | null;
  item?: { id?: string | null; duration_ms?: number | null } | null;
};

const spotifyErrorMessage = (status: number) => {
  if (status === 403) return 'Spotify playback controls require Spotify Premium and playback access. Reconnect Spotify if you have already granted access.';
  if (status === 404) return 'No active Spotify device was found. Open Spotify and start playback on a device, then try again.';
  if (status === 429) return 'Spotify is temporarily rate-limiting playback commands. Try again shortly.';
  if (status === 401) return 'Your Spotify session expired. Reconnect Spotify to continue.';
  return `Spotify playback returned ${status}.`;
};

const request = async (path: string, init: RequestInit = {}): Promise<Response> => {
  const send = (token: string) => fetch(`${PLAYER_API}${path}`, {
    ...init,
    headers: {
      Accept: 'application/json',
      ...(init.body ? { 'Content-Type': 'application/json' } : {}),
      Authorization: `Bearer ${token}`,
    },
  });

  let token = await SpotifyAccountAuthService.getAccessToken();
  if (!token) throw new Error('Connect Spotify before using Spotify playback.');
  let response = await send(token);
  if (response.status === 401) {
    token = await SpotifyAccountAuthService.getAccessToken(true);
    if (!token) throw new Error(spotifyErrorMessage(401));
    response = await send(token);
  }
  if (!response.ok && response.status !== 204) throw new Error(spotifyErrorMessage(response.status));
  return response;
};

export const SpotifyPlaybackService = {
  async playTrack(trackId: string): Promise<void> {
    const response = await request('/play', {
      method: 'PUT',
      body: JSON.stringify({ uris: [`spotify:track:${trackId}`] }),
    });
    if (response.status !== 204) throw new Error('Spotify did not start playback.');
  },

  async pause(): Promise<void> {
    await request('/pause', { method: 'PUT' });
  },

  async resume(): Promise<void> {
    await request('/play', { method: 'PUT' });
  },

  async next(): Promise<void> {
    await request('/next', { method: 'POST' });
  },

  async previous(): Promise<void> {
    await request('/previous', { method: 'POST' });
  },

  async seek(seconds: number): Promise<void> {
    const positionMs = Math.max(0, Math.round(seconds * 1_000));
    await request(`/seek?position_ms=${positionMs}`, { method: 'PUT' });
  },

  async setVolume(volume: number): Promise<void> {
    const volumePercent = Math.max(0, Math.min(100, Math.round(volume * 100)));
    await request(`/volume?volume_percent=${volumePercent}`, { method: 'PUT' });
  },

  async getPlaybackState(): Promise<SpotifyRemotePlaybackState | null> {
    const response = await request('');
    if (response.status === 204) return null;
    const payload = await response.json() as SpotifyPlaybackPayload;
    return {
      isPlaying: Boolean(payload.is_playing),
      progressSeconds: Math.max(0, (payload.progress_ms ?? 0) / 1_000),
      durationSeconds: Math.max(0, (payload.item?.duration_ms ?? 0) / 1_000),
      trackId: payload.item?.id ?? null,
    };
  },
};
