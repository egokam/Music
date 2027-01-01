import { requireOptionalNativeModule } from 'expo-modules-core';

type NativeSpotifyPlaybackModule = {
  prepareKeepAliveTrack(durationSeconds: number): Promise<string>;
  prepareTrack(trackUri: string, accessToken: string, refreshToken: string, expiresAtMs: number, durationSeconds: number): Promise<string>;
  startTrack(trackUri: string, accessToken: string, refreshToken: string, expiresAtMs: number, durationSeconds: number): Promise<string>;
  playerAction(action: string, value: string): Promise<string>;
  loadPlaylistTracks(playlistUri: string, accessToken: string, refreshToken: string, expiresAtMs: number): Promise<string>;
  queryCatalog(operation: string, variablesJson: string, accessToken: string, refreshToken: string, expiresAtMs: number): Promise<string>;
  authAction(action: string, value: string): Promise<string>;
};

export type SpotifyNativeTrack = {
  uri: string;
  title: string;
  artist: string;
  album: string;
  durationMs: number;
  artwork: string;
};

export type SpotifyNativePlaybackStatus = {
  currentTime: number;
  duration: number;
  playing: boolean;
  didJustFinish: boolean;
  error: string | null;
};

const nativeModule = requireOptionalNativeModule<NativeSpotifyPlaybackModule>('MusiqSpotifyPlayback');

export const SpotifyNativePlaybackService = {
  get isAvailable() {
    return nativeModule !== null;
  },

  async prepareTrack(trackUri: string, accessToken: string, refreshToken: string, expiresAtMs: number, durationSeconds: number): Promise<string> {
    if (!nativeModule) {
      throw new Error('Spotify in-app playback needs the Music development build. Expo Go cannot load the Mystify audio engine.');
    }
    return nativeModule.prepareTrack(trackUri, accessToken, refreshToken, expiresAtMs, durationSeconds);
  },

  async prepareKeepAliveTrack(durationSeconds: number): Promise<string> {
    if (!nativeModule) {
      throw new Error('Spotify background playback needs the Music development build. Expo Go cannot load the native audio session.');
    }
    return nativeModule.prepareKeepAliveTrack(durationSeconds);
  },

  async startTrack(trackUri: string, accessToken: string, refreshToken: string, expiresAtMs: number, durationSeconds: number): Promise<SpotifyNativePlaybackStatus> {
    if (!nativeModule) {
      throw new Error('Spotify in-app playback needs the Music development build. Expo Go cannot load the desktop Rust audio engine.');
    }
    const json = await nativeModule.startTrack(trackUri, accessToken, refreshToken, expiresAtMs, durationSeconds);
    return JSON.parse(json) as SpotifyNativePlaybackStatus;
  },

  async playerAction(action: 'status' | 'play' | 'pause' | 'toggle' | 'seek' | 'volume' | 'stop', value = ''): Promise<SpotifyNativePlaybackStatus> {
    if (!nativeModule) {
      throw new Error('Spotify in-app playback needs the Music development build. Expo Go cannot load the desktop Rust audio engine.');
    }
    const json = await nativeModule.playerAction(action, value);
    return JSON.parse(json) as SpotifyNativePlaybackStatus;
  },

  async loadPlaylistTracks(playlistUri: string, accessToken: string, refreshToken: string, expiresAtMs: number): Promise<SpotifyNativeTrack[]> {
    if (!nativeModule) {
      throw new Error('Spotify in-app playback needs the Music development build. Expo Go cannot load the Mystify audio engine.');
    }
    const json = await nativeModule.loadPlaylistTracks(playlistUri, accessToken, refreshToken, expiresAtMs);
    const tracks = JSON.parse(json) as SpotifyNativeTrack[];
    return Array.isArray(tracks) ? tracks : [];
  },

  async queryCatalog<T>(operation: string, variables: Record<string, unknown>, accessToken: string, refreshToken: string, expiresAtMs: number): Promise<T> {
    if (!nativeModule) {
      throw new Error('Spotify catalog access needs the Music development build so Mystify can handle the request. Expo Go cannot load the native Spotify backend.');
    }
    const json = await nativeModule.queryCatalog(operation, JSON.stringify(variables), accessToken, refreshToken, expiresAtMs);
    return JSON.parse(json) as T;
  },

  async authAction<T>(action: 'start' | 'poll' | 'refresh' | 'reset', value = ''): Promise<T> {
    if (!nativeModule) {
      throw new Error('Spotify sign-in needs the Music development build so Mystify can handle the request. Expo Go cannot load the native Spotify backend.');
    }
    const json = await nativeModule.authAction(action, value);
    return JSON.parse(json) as T;
  },
};
