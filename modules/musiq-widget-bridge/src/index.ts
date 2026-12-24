import { requireNativeModule } from 'expo';

export type MusiqWidgetSnapshot = {
  trackId: string;
  title: string;
  artist: string;
  artworkUri: string;
  isPlaying: boolean;
  isDark: boolean;
  currentTime: number;
  durationSeconds: number;
};

type MusiqWidgetBridgeNativeModule = {
  readonly widgetDirectory: string | null;
  publishSnapshot: (snapshot: MusiqWidgetSnapshot) => boolean;
};

const MusiqWidgetBridge = requireNativeModule<MusiqWidgetBridgeNativeModule>('MusiqWidgetBridge');

export default MusiqWidgetBridge;
