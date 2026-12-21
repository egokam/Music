import { registerRootComponent } from 'expo';
import { ready as lyricsEngineReady } from '@musiqapp/lyrics-engine';
import App from './App';

// تم إيقاف استدعاء TrackPlayer مؤقتاً لتمكين المعاينة على Expo Go
lyricsEngineReady.then(() => registerRootComponent(App));
