import { Asset } from 'expo-asset';
import { uniffiInitAsync } from './generated-web';
// Created and staged by `npm run lyrics-engine:web` before starting Expo Web.
// eslint-disable-next-line import/no-unresolved
import wasmModule from './generated-web/liblyrics_engine.wasm';

export * from './generated-web';

const wasmAsset = Asset.fromModule(wasmModule);

export const ready = wasmAsset.downloadAsync().then((asset) =>
  uniffiInitAsync(asset.localUri ?? asset.uri),
);
