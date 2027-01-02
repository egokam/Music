import { requireNativeModule } from 'expo-modules-core';

export type NativeGuestTrack = {
  id: string;
  kind: 'song';
  provider: 'youtube-music';
  providerId: string;
  videoId: string;
  title: string;
  artist: string;
  artists: { id?: string; name: string }[];
  album: string;
  albumId?: string | null;
  duration: string;
  durationSeconds: number;
  artwork?: string | null;
  isExplicit: boolean;
  availability: boolean;
  shareUrl?: string | null;
  downloadAllowed: false;
};

export type GuestPlaybackStatus = {
  currentTimeSeconds: number;
  durationSeconds: number;
  playing: boolean;
  error: string | null;
  finishSequence: number;
};

type NativeEngineModule = {
  initialize(): Promise<boolean>;
  search(query: string): Promise<string>;
  catalog(request: string): Promise<string>;
  load(trackId: string, atMillis: number): Promise<string>;
  play(): Promise<string>;
  pause(): Promise<string>;
  seek(atMillis: number): Promise<string>;
  setGain(gain: number): Promise<string>;
  status(): Promise<string>;
  nextTokenRequest(): Promise<string>;
  provideToken(binding: string, token: string | null): Promise<string>;
};

type NativeEnvelope<T> = { ok: true; value: T } | { ok: false; error: string };

const getNativeModule = (): NativeEngineModule | null => {
  if (typeof document !== 'undefined') return null;
  try {
    return requireNativeModule<NativeEngineModule>('MusiqYouTubeGuestEngine');
  } catch {
    return null;
  }
};

const nativeModule = getNativeModule();

const unwrap = <T,>(serialized: string): T => {
  let envelope: NativeEnvelope<T>;
  try {
    envelope = JSON.parse(serialized) as NativeEnvelope<T>;
  } catch {
    throw new Error('The native YouTube Music engine returned invalid data.');
  }
  if (!envelope.ok) throw new Error(envelope.error || 'The YouTube Music engine failed.');
  return envelope.value;
};

let initialization: Promise<void> | null = null;

const requireModule = (): NativeEngineModule => {
  if (!nativeModule) {
    throw new Error('YouTube Music playback needs the app development build; this native engine is not included in Expo Go.');
  }
  return nativeModule;
};

export const YouTubeGuestEngine = {
  get available() {
    return nativeModule !== null;
  },

  async initialize() {
    const module = requireModule();
    if (!initialization) {
      initialization = module.initialize().then(() => undefined).catch((error) => {
        initialization = null;
        throw error;
      });
    }
    return initialization;
  },

  async search(query: string): Promise<NativeGuestTrack[]> {
    await this.initialize();
    return unwrap<NativeGuestTrack[]>(await requireModule().search(query));
  },

  async catalog<T>(operation: string, values: Record<string, string | number> = {}): Promise<T> {
    await this.initialize();
    const request = JSON.stringify({ operation, ...values });
    return unwrap<T>(await requireModule().catalog(request));
  },

  async load(trackId: string, atSeconds = 0) {
    await this.initialize();
    unwrap(await requireModule().load(trackId, Math.max(0, atSeconds * 1000)));
  },

  async play() {
    await this.initialize();
    unwrap(await requireModule().play());
  },

  async pause() {
    if (!nativeModule || !initialization) return;
    unwrap(await nativeModule.pause());
  },

  async seek(atSeconds: number) {
    if (!nativeModule || !initialization) return;
    unwrap(await nativeModule.seek(Math.max(0, atSeconds * 1000)));
  },

  async setGain(gain: number) {
    if (!nativeModule || !initialization) return;
    unwrap(await nativeModule.setGain(Math.max(0, Math.min(1, gain))));
  },

  async status(): Promise<GuestPlaybackStatus> {
    if (!nativeModule || !initialization) {
      return { currentTimeSeconds: 0, durationSeconds: 0, playing: false, error: null, finishSequence: 0 };
    }
    return unwrap<GuestPlaybackStatus>(await nativeModule.status());
  },

  async nextTokenRequest(): Promise<string | null> {
    if (!nativeModule || !initialization) return null;
    return unwrap<string | null>(await nativeModule.nextTokenRequest());
  },

  async provideToken(binding: string, token: string | null) {
    if (!nativeModule || !initialization) return;
    unwrap(await nativeModule.provideToken(binding, token));
  },
};
