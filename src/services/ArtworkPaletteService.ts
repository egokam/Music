import { ImageManipulator, SaveFormat } from 'expo-image-manipulator';
import { Directory, File, Paths } from 'expo-file-system';
import * as jpeg from 'jpeg-js';

export type ArtworkPalette = [string, string, string];

export const DEFAULT_ARTWORK_PALETTE: ArtworkPalette = ['#4A1920', '#28203A', '#152936'];

const paletteCache = new Map<string, ArtworkPalette>();
const paletteRequests = new Map<string, Promise<ArtworkPalette>>();
const BASE64_ALPHABET = 'ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/';
const cacheDirectory = new Directory(Paths.cache, 'musiqapp-artwork-palette');

const uriHash = (value: string) => {
  let hash = 2166136261;
  for (let index = 0; index < value.length; index += 1) {
    hash ^= value.charCodeAt(index);
    hash = Math.imul(hash, 16777619);
  }
  return (hash >>> 0).toString(16);
};

const decodeBase64 = (value: string) => {
  const encoded = value.replace(/[^A-Za-z0-9+/=]/g, '');
  const bytes = new Uint8Array(Math.floor(encoded.length * 3 / 4));
  let outputIndex = 0;
  let accumulator = 0;
  let bits = 0;

  for (const character of encoded) {
    if (character === '=') break;
    const digit = BASE64_ALPHABET.indexOf(character);
    if (digit < 0) continue;
    accumulator = (accumulator << 6) | digit;
    bits += 6;
    if (bits >= 8) {
      bits -= 8;
      bytes[outputIndex++] = (accumulator >> bits) & 0xff;
    }
  }

  return bytes.subarray(0, outputIndex);
};

const toHex = (red: number, green: number, blue: number) => {
  const channel = (value: number) => Math.round(value).toString(16).padStart(2, '0');
  return `#${channel(red)}${channel(green)}${channel(blue)}`;
};

const getDominantColors = (rgba: Uint8Array): ArtworkPalette => {
  const bins = new Map<string, { red: number; green: number; blue: number; count: number; score: number }>();
  for (let index = 0; index + 3 < rgba.length; index += 4) {
    const red = rgba[index] ?? 0;
    const green = rgba[index + 1] ?? 0;
    const blue = rgba[index + 2] ?? 0;
    const alpha = rgba[index + 3] ?? 0;
    const brightness = (red + green + blue) / 3;
    if (alpha < 128 || brightness < 20 || brightness > 248) continue;

    const key = `${red >> 4}:${green >> 4}:${blue >> 4}`;
    const bin = bins.get(key) ?? { red: 0, green: 0, blue: 0, count: 0, score: 0 };
    bin.red += red;
    bin.green += green;
    bin.blue += blue;
    bin.count += 1;
    bins.set(key, bin);
  }

  const candidates = [...bins.values()].map((bin) => {
    const red = bin.red / bin.count;
    const green = bin.green / bin.count;
    const blue = bin.blue / bin.count;
    const saturation = (Math.max(red, green, blue) - Math.min(red, green, blue)) / Math.max(1, Math.max(red, green, blue));
    return { red, green, blue, count: bin.count, score: bin.count * (0.55 + saturation * 0.9) };
  }).sort((first, second) => second.score - first.score);

  const selected: typeof candidates = [];
  for (const candidate of candidates) {
    if (selected.every((current) => Math.hypot(current.red - candidate.red, current.green - candidate.green, current.blue - candidate.blue) > 48)) {
      selected.push(candidate);
    }
    if (selected.length === 3) break;
  }
  if (selected.length === 0) return DEFAULT_ARTWORK_PALETTE;
  const darkened = selected.map(({ red, green, blue }) => toHex(red * 0.48, green * 0.43, blue * 0.5));
  while (darkened.length < 3) darkened.push(DEFAULT_ARTWORK_PALETTE[darkened.length] ?? DEFAULT_ARTWORK_PALETTE[0]);
  return [darkened[0] ?? DEFAULT_ARTWORK_PALETTE[0], darkened[1] ?? DEFAULT_ARTWORK_PALETTE[1], darkened[2] ?? DEFAULT_ARTWORK_PALETTE[2]];
};

const extractPalette = async (uri: string, headers: Record<string, string>): Promise<ArtworkPalette> => {
  let manipulator: ReturnType<typeof ImageManipulator.manipulate> | undefined;
  let rendered: Awaited<ReturnType<NonNullable<typeof manipulator>['renderAsync']>> | undefined;
  let downloadedImage: File | undefined;
  try {
    let sourceUri = uri;
    if (/^https?:\/\//i.test(uri)) {
      if (!cacheDirectory.exists) cacheDirectory.create({ idempotent: true, intermediates: true });
      const extension = uri.split('?')[0]?.split('.').pop()?.toLowerCase();
      const imageExtension = extension && ['jpg', 'jpeg', 'png', 'webp'].includes(extension) ? extension : 'jpg';
      downloadedImage = new File(cacheDirectory, `source-${uriHash(uri)}.${imageExtension}`);
      await File.downloadFileAsync(uri, downloadedImage, { headers, idempotent: true });
      sourceUri = downloadedImage.uri;
    }
    manipulator = ImageManipulator.manipulate(sourceUri, { maxWidth: 256, maxHeight: 256 });
    manipulator.resize({ width: 28, height: 28 });
    rendered = await manipulator.renderAsync();
    const smallImage = await rendered.saveAsync({ format: SaveFormat.JPEG, compress: 0.72, base64: true });
    if (!smallImage.base64) return DEFAULT_ARTWORK_PALETTE;
    const jpegBytes = decodeBase64(smallImage.base64);
    const decoded = jpeg.decode(jpegBytes, { useTArray: true, maxResolutionInMP: 1, maxMemoryUsageInMB: 8, tolerantDecoding: true });
    return getDominantColors(decoded.data);
  } finally {
    rendered?.release();
    manipulator?.release();
    if (downloadedImage?.exists) downloadedImage.delete();
  }
};

export const getArtworkPalette = (uri?: string | null, headers: Record<string, string> = {}): Promise<ArtworkPalette> => {
  if (!uri) return Promise.resolve(DEFAULT_ARTWORK_PALETTE);
  const cached = paletteCache.get(uri);
  if (cached) return Promise.resolve(cached);
  const existing = paletteRequests.get(uri);
  if (existing) return existing;

  const request = extractPalette(uri, headers)
    .catch(() => DEFAULT_ARTWORK_PALETTE)
    .then((palette) => {
      paletteCache.set(uri, palette);
      paletteRequests.delete(uri);
      return palette;
    });
  paletteRequests.set(uri, request);
  return request;
};

export const rememberArtworkPalette = (uri: string | null | undefined, palette: ArtworkPalette) => {
  if (uri) paletteCache.set(uri, palette);
};
