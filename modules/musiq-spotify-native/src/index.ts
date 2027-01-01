import { requireOptionalNativeModule } from 'expo-modules-core';

type NativeSpotifyPlaybackModule = {
  prepareTrack(trackUri: string, accessToken: string, refreshToken: string, expiresAtMs: number): Promise<string>;
  loadPlaylistTracks(playlistUri: string, accessToken: string, refreshToken: string, expiresAtMs: number): Promise<string>;
};

export type SpotifyNativeTrack = {
  uri: string;
  title: string;
  artist: string;
  album: string;
  durationMs: number;
  artwork: string;
};

const nativeModule = requireOptionalNativeModule<NativeSpotifyPlaybackModule>('MusiqSpotifyPlayback');

export const SpotifyNativePlaybackService = {
  get isAvailable() {
    return nativeModule !== null;
  },

  async prepareTrack(trackUri: string, accessToken: string, refreshToken: string, expiresAtMs: number): Promise<string> {
    if (!nativeModule) {
      throw new Error('Spotify in-app playback needs the Music development build. Expo Go cannot load the Mystify audio engine.');
    }
    return nativeModule.prepareTrack(trackUri, accessToken, refreshToken, expiresAtMs);
  },

  async loadPlaylistTracks(playlistUri: string, accessToken: string, refreshToken: string, expiresAtMs: number): Promise<SpotifyNativeTrack[]> {
    if (!nativeModule) {
      throw new Error('Spotify in-app playback needs the Music development build. Expo Go cannot load the Mystify audio engine.');
    }
    const json = await nativeModule.loadPlaylistTracks(playlistUri, accessToken, refreshToken, expiresAtMs);
    const tracks = JSON.parse(json) as SpotifyNativeTrack[];
    return Array.isArray(tracks) ? tracks : [];
  },
};
