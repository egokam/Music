import { File } from 'expo-file-system';
import { parse as parseYaml } from 'yaml';
import type { LyricsAttribution, LyricsFormat, LyricsLookupDiagnostic, LyricLine, LyricSyllable, LyricVoice, LyricWord, PlaylistSummary, Track } from '../types';
import { deduplicateSyncedLyrics, parseLyrics } from './LyricsParser';
import { OfflineMusicService } from './OfflineMusicService';
import { PlaylistStorageService } from './PlaylistStorageService';
import {
  isLyricsProviderConfigured,
  lyricsProviderServerUrl,
  LyricsProviderSettingsService,
  type LyricsProviderOrderId,
} from './LyricsProviderSettingsService';

/** Local library boundary kept under the old service name for screen compatibility. */

let apiToken = '';
const sleep = (durationMs: number) => new Promise<void>((resolve) => setTimeout(resolve, durationMs));
const asRecord = (value: unknown): Record<string, unknown> | null =>
  value && typeof value === 'object' && !Array.isArray(value) ? value as Record<string, unknown> : null;

type EmbeddedLyricsLookup = {
  text: string;
  format: 'ttml' | 'line' | 'plain';
  source: string;
  attribution?: LyricsAttribution;
} | null;
const embeddedLyricsLookups = new Map<string, Promise<EmbeddedLyricsLookup>>();

// Compatibility no-ops: local files never need a pairing code or auth header.
export const setMusicApiToken = (token: string) => { apiToken = token.trim(); };
export const getMusicApiHeaders = (): Record<string, string> => (apiToken ? {} : {});

export type MediaLinkMetadata = {
  provider: 'Spotify' | 'SoundCloud';
  title: string;
  artist: string;
  artwork: string;
};

export type ImportProgress = {
  progress: number | null;
  message: string;
  bytesDownloaded: number;
  totalBytes: number | null;
};

export type TrackEditChanges = {
  title: string;
  artist: string;
  album: string;
  artworkUri?: string;
  artworkMimeType?: string;
  lyrics?: string;
};

const localTracks = () => OfflineMusicService.getDownloadedTracks();

const mergeTrackChanges = (track: Track, changes: TrackEditChanges): Track => {
  if (changes.lyrics === undefined) {
    return {
      ...track,
      title: changes.title.trim() || track.title,
      artist: changes.artist.trim() || track.artist,
      album: changes.album.trim(),
      artwork: changes.artworkUri ?? track.artwork,
    };
  }
  const lyrics = changes.lyrics.trim();
  const ttmlLyrics = /<(?:[\w.-]+:)?tt\b/i.test(lyrics) ? parseTtmlLyrics(lyrics) : [];
  if (ttmlLyrics.length) {
    const syncedLyrics = lrcFromLyricLines(ttmlLyrics);
    return {
      ...track,
      title: changes.title.trim() || track.title,
      artist: changes.artist.trim() || track.artist,
      album: changes.album.trim(),
      artwork: changes.artworkUri ?? track.artwork,
      syncedLyrics: syncedLyrics || undefined,
      plainLyrics: undefined,
      lyrics: ttmlLyrics,
      lyricsAvailable: true,
      hasSyncedLyrics: true,
      hasPlainLyrics: false,
      lyricsFormat: 'ttml',
      lyricsTtml: lyrics,
      lyricsSource: 'saved_ttml',
      lyricsAttribution: undefined,
    };
  }
  const parsed = parseLyrics(lyrics);
  const hasSyncedLyrics = parsed.some((line) => line.timeMs !== null && line.text.trim());
  const syncedLyrics = hasSyncedLyrics ? lyrics : undefined;
  const plainLyrics = lyrics && !hasSyncedLyrics ? lyrics : undefined;
  return {
    ...track,
    title: changes.title.trim() || track.title,
    artist: changes.artist.trim() || track.artist,
    album: changes.album.trim(),
    artwork: changes.artworkUri ?? track.artwork,
    syncedLyrics,
    plainLyrics,
    lyrics: parseLyrics(syncedLyrics, plainLyrics),
    lyricsAvailable: Boolean(lyrics),
    hasSyncedLyrics,
    hasPlainLyrics: Boolean(plainLyrics),
    lyricsFormat: hasSyncedLyrics ? 'line' : 'plain',
    lyricsTtml: undefined,
    lyricsSource: hasSyncedLyrics ? 'saved_lrc' : undefined,
    lyricsAttribution: undefined,
  };
};

const withoutLegacyApiLyrics = (track: Track): Track => track.lyricsSource === 'spicy_lyrics_api'
  ? {
      ...track,
      syncedLyrics: undefined,
      plainLyrics: undefined,
      lyrics: undefined,
      lyricsAvailable: false,
      hasSyncedLyrics: false,
      hasPlainLyrics: false,
      lyricsSource: undefined,
      lyricsAttribution: undefined,
      lyricsFormat: undefined,
      lyricsTtml: undefined,
      lyricsLookupProviders: undefined,
      lyricsLookupIssues: undefined,
    }
  : track;

const matchesQuery = (track: Track, query: string) => {
  const normalized = query.trim().toLocaleLowerCase();
  if (!normalized) return true;
  return [track.title, track.artist, track.album].some((value) => value.toLocaleLowerCase().includes(normalized));
};

const makePlaylistId = () => `playlist-${Date.now()}-${Math.random().toString(36).slice(2, 8)}`;

const hasRenderableLyrics = (track: Track) => Boolean(
  track.lyrics?.some((line) => line.text.trim())
  || track.syncedLyrics?.trim()
  || track.plainLyrics?.trim(),
);

const isEmbeddedLyricsSource = (source?: string) => source === 'embedded_lrc'
  || source === 'embedded_text'
  || source === 'embedded_musiqapp';

const withoutNonEmbeddedLyrics = (track: Track): Track => isEmbeddedLyricsSource(track.lyricsSource)
  ? track
  : {
      ...track,
      syncedLyrics: undefined,
      plainLyrics: undefined,
      lyrics: undefined,
      lyricsTtml: undefined,
      lyricsFormat: undefined,
      lyricsAvailable: false,
      hasSyncedLyrics: false,
      hasPlainLyrics: false,
      lyricsSource: undefined,
      lyricsAttribution: undefined,
      lyricsLookupProviders: undefined,
      lyricsLookupIssues: undefined,
      lyricsLookupDiagnostics: undefined,
    };

const hasTimedText = (text: string) => /\[\d{1,3}:\d{2}(?:[.:]\d{1,3})?\]/.test(text);

const durationSecondsForTrack = (track: Track) => {
  if (track.durationSeconds && Number.isFinite(track.durationSeconds) && track.durationSeconds > 0) {
    return track.durationSeconds;
  }
  const parts = track.duration.trim().split(':');
  if (parts.length < 2 || parts.some((part) => !/^\d+$/.test(part))) return undefined;
  const numbers = parts.map(Number);
  return numbers.length === 3
    ? numbers[0] * 3600 + numbers[1] * 60 + numbers[2]
    : numbers[0] * 60 + numbers[1];
};

const normalizeTrackText = (value: string) => value
  .normalize('NFD')
  .replace(/[\u0300-\u036f]/g, '')
  .toLocaleLowerCase()
  .replace(/&/g, ' and ')
  .replace(/[^\p{L}\p{N}]+/gu, ' ')
  .trim()
  .replace(/\s+/g, ' ');

const trackTextMatches = (actual: string, expected: string) => {
  const left = normalizeTrackText(actual);
  const right = normalizeTrackText(expected);
  return Boolean(left && right && (left === right || left.startsWith(`${right} `) || right.startsWith(`${left} `)));
};

const xmlDecode = (value: string) => value.replace(/&(#x[\da-f]+|#\d+|amp|lt|gt|quot|apos);/gi, (entity, name: string) => {
  const normalized = name.toLowerCase();
  if (normalized === 'amp') return '&';
  if (normalized === 'lt') return '<';
  if (normalized === 'gt') return '>';
  if (normalized === 'quot') return '"';
  if (normalized === 'apos') return "'";
  const codePoint = normalized.startsWith('#x')
    ? Number.parseInt(normalized.slice(2), 16)
    : Number.parseInt(normalized.slice(1), 10);
  return Number.isFinite(codePoint) ? String.fromCodePoint(codePoint) : entity;
});

const xmlText = (value: string) => xmlDecode(value
  .replace(/<br\b[^>]*\/?\s*>/gi, '\n')
  .replace(/<[^>]*>/g, '')
  .replace(/\s+/g, ' ')
  .trim());

const xmlAttributes = (value: string) => {
  const attributes: Record<string, string> = {};
  for (const match of value.matchAll(/([\w:.-]+)\s*=\s*(?:"([^"]*)"|'([^']*)')/g)) {
    attributes[match[1].split(':').at(-1) ?? match[1]] = xmlDecode(match[2] ?? match[3] ?? '');
  }
  return attributes;
};

const ttmlTimeMs = (value?: string) => {
  if (!value) return null;
  const trimmed = value.trim();
  const secondsUnit = trimmed.match(/^([\d.]+)s$/i);
  if (secondsUnit) return Math.round(Number(secondsUnit[1]) * 1000);
  const millisecondsUnit = trimmed.match(/^([\d.]+)ms$/i);
  if (millisecondsUnit) return Math.round(Number(millisecondsUnit[1]));
  const parts = trimmed.split(':');
  if (parts.length === 3 && parts.every((part) => /^\d+(?:\.\d+)?$/.test(part))) {
    return Math.round((Number(parts[0]) * 3600 + Number(parts[1]) * 60 + Number(parts[2])) * 1000);
  }
  if (parts.length === 2 && parts.every((part) => /^\d+(?:\.\d+)?$/.test(part))) {
    return Math.round((Number(parts[0]) * 60 + Number(parts[1])) * 1000);
  }
  return null;
};

const lrcTimestampFromMs = (timeMs: number) => {
  const centiseconds = Math.max(0, Math.floor(timeMs / 10));
  const minutes = Math.floor(centiseconds / 6000);
  const remainingSeconds = Math.floor((centiseconds % 6000) / 100);
  const fraction = String(centiseconds % 100).padStart(2, '0');
  return `[${String(minutes).padStart(2, '0')}:${String(remainingSeconds).padStart(2, '0')}.${fraction}]`;
};

const providerWords = (value: unknown): LyricWord[] => Array.isArray(value) ? value.flatMap((entry): LyricWord[] => {
  const word = asRecord(entry);
  if (!word || typeof word.text !== 'string' || !word.text.trim()) return [];
  const startValue = word.startTimeMs ?? word.start_ms ?? word.start;
  const endValue = word.endTimeMs ?? word.end_ms ?? word.end;
  return [{
    text: word.text,
    startTimeMs: typeof startValue === 'number' ? startValue : null,
    endTimeMs: typeof endValue === 'number' ? endValue : null,
  }];
}) : [];

const providerBackgroundVoices = (value: unknown): LyricVoice[] => Array.isArray(value)
  ? value.flatMap((entry): LyricVoice[] => {
      const voice = asRecord(entry);
      if (!voice) return [];
      const words = providerWords(voice.words);
      const text = typeof voice.text === 'string' && voice.text.trim()
        ? voice.text.trim()
        : words.map((word) => word.text).join('').trim();
      if (!text) return [];
      const startValue = voice.timeMs ?? voice.startTimeMs ?? voice.start_ms ?? voice.start;
      const endValue = voice.endTimeMs ?? voice.end_ms ?? voice.end;
      const start = typeof startValue === 'number' ? startValue : words.find((word) => word.startTimeMs !== null)?.startTimeMs ?? null;
      const end = typeof endValue === 'number' ? endValue : [...words].reverse().find((word) => word.endTimeMs !== null)?.endTimeMs;
      return [{ timeMs: start, ...(end !== undefined ? { endTimeMs: end } : {}), text, ...(words.length ? { words } : {}) }];
    })
  : [];

const lrcFromLyricLines = (lyrics: LyricLine[]) => lyrics
  .filter((line) => line.timeMs !== null && line.text.trim())
  .map((line) => `${lrcTimestampFromMs(line.timeMs!)}${line.text.trim()}`)
  .join('\n');

export const parseTtmlLyrics = (ttml: string): LyricLine[] => {
  const paragraphs = [...ttml.matchAll(/<(?:[\w.-]+:)?p\b([^>]*)>([\s\S]*?)<\/(?:[\w.-]+:)?p\s*>/gi)];
  const lines: LyricLine[] = [];
  for (const paragraph of paragraphs) {
    const paragraphAttributes = xmlAttributes(paragraph[1]);
    const rawContent = paragraph[2];
    type TtmlStream = {
      rawText: string;
      words: LyricWord[];
      currentWordText: string;
      currentSyllables: LyricSyllable[];
    };
    const makeStream = (): TtmlStream => ({ rawText: '', words: [], currentWordText: '', currentSyllables: [] });
    const main = makeStream();
    const backgrounds: { startTimeMs: number | null; endTimeMs: number | null; stream: TtmlStream }[] = [];
    const flushWord = (stream: TtmlStream) => {
      const trimmed = stream.currentWordText.trim();
      if (trimmed) {
        const starts = stream.currentSyllables.map((syllable) => syllable.startTimeMs).filter((time): time is number => time !== null);
        const ends = stream.currentSyllables.map((syllable) => syllable.endTimeMs).filter((time): time is number => time !== null);
        stream.words.push({
          text: trimmed,
          startTimeMs: starts.length ? Math.min(...starts) : null,
          endTimeMs: ends.length ? Math.max(...ends) : null,
          ...(stream.currentSyllables.length ? { syllables: stream.currentSyllables } : {}),
        });
      }
      stream.currentWordText = '';
      stream.currentSyllables = [];
    };
    const textOf = (stream: TtmlStream) => stream.rawText.replace(/\s+/g, ' ').trim();

    // TTML commonly nests timed spans (for example, syllables inside a word).
    // Tokenize the XML stream so nested span boundaries do not truncate timing. Apple-style
    // `ttm:role="x-bg"` spans are collected into separate subtitle lanes instead of being folded
    // into the lead lyric text.
    const activeTimings: { startTimeMs: number | null; endTimeMs: number | null; backgroundIndex: number | null }[] = [];
    const tokens = /<(\/)?(?:[\w.-]+:)?span\b([^>]*)>|<(?:[\w.-]+:)?br\b[^>]*\/?>|([^<]+)|<[^>]*>/gi;
    for (const token of rawContent.matchAll(tokens)) {
      const fullToken = token[0];
      if (/^<\//.test(fullToken) && /span\b/i.test(fullToken)) {
        activeTimings.pop();
        continue;
      }
      if (/^<(?:(?:[\w.-]+:)?span)\b/i.test(fullToken)) {
        const attributes = xmlAttributes(token[2] ?? '');
        const parent = activeTimings.at(-1);
        const timing = {
          startTimeMs: ttmlTimeMs(attributes.begin) ?? ttmlTimeMs(attributes.start) ?? parent?.startTimeMs ?? ttmlTimeMs(paragraphAttributes.begin),
          endTimeMs: ttmlTimeMs(attributes.end) ?? ttmlTimeMs(attributes.stop) ?? parent?.endTimeMs ?? ttmlTimeMs(paragraphAttributes.end),
        };
        let backgroundIndex = parent?.backgroundIndex ?? null;
        if (attributes.role === 'x-bg' && backgroundIndex === null) {
          backgroundIndex = backgrounds.length;
          backgrounds.push({
            startTimeMs: ttmlTimeMs(attributes.begin) ?? ttmlTimeMs(attributes.start),
            endTimeMs: ttmlTimeMs(attributes.end) ?? ttmlTimeMs(attributes.stop),
            stream: makeStream(),
          });
        }
        if (!/\/\s*>$/.test(fullToken)) activeTimings.push({ ...timing, backgroundIndex });
        continue;
      }
      if (/^<(?:(?:[\w.-]+:)?br)\b/i.test(fullToken)) {
        const backgroundIndex = activeTimings.at(-1)?.backgroundIndex;
        const stream = backgroundIndex === null || backgroundIndex === undefined ? main : backgrounds[backgroundIndex].stream;
        stream.rawText += ' ';
        flushWord(stream);
        continue;
      }
      if (token[3] === undefined) continue;
      const decoded = xmlDecode(token[3]).replace(/\u00a0/g, ' ');
      const activeTiming = activeTimings.at(-1);
      const backgroundIndex = activeTiming?.backgroundIndex;
      const stream = backgroundIndex === null || backgroundIndex === undefined ? main : backgrounds[backgroundIndex].stream;
      stream.rawText += decoded;
      for (const part of decoded.matchAll(/\s+|\S+/gu)) {
        if (/^\s+$/u.test(part[0])) {
          flushWord(stream);
          continue;
        }
        stream.currentWordText += part[0];
        if (activeTiming) stream.currentSyllables.push({
          text: part[0],
          startTimeMs: activeTiming.startTimeMs,
          endTimeMs: activeTiming.endTimeMs,
        });
      }
    }
    flushWord(main);
    for (const background of backgrounds) flushWord(background.stream);

    const text = textOf(main);
    const words = main.words;
    const parsedBackgrounds = backgrounds.flatMap(({ startTimeMs, endTimeMs, stream }) => {
      const backgroundText = textOf(stream);
      if (!backgroundText) return [];
      const firstWordStart = stream.words.find((word) => word.startTimeMs !== null)?.startTimeMs ?? null;
      const lastWordEnd = [...stream.words].reverse().find((word) => word.endTimeMs !== null)?.endTimeMs ?? null;
      const timeMs = startTimeMs ?? firstWordStart ?? ttmlTimeMs(paragraphAttributes.begin);
      return [{
        timeMs,
        text: backgroundText,
        ...(stream.words.some((word) => word.startTimeMs !== null || word.endTimeMs !== null)
          ? { words: stream.words }
          : {}),
        ...(endTimeMs !== null || lastWordEnd !== null ? { endTimeMs: endTimeMs ?? lastWordEnd } : {}),
      }];
    });
    if (!text && !parsedBackgrounds.length) continue;

    const lineStart = ttmlTimeMs(paragraphAttributes.begin) ?? words.find((word) => word.startTimeMs !== null)?.startTimeMs ?? parsedBackgrounds[0]?.timeMs ?? null;
    const lineEnd = ttmlTimeMs(paragraphAttributes.end) ?? [...words].reverse().find((word) => word.endTimeMs !== null)?.endTimeMs ?? null;
    lines.push({
      timeMs: lineStart,
      endTimeMs: lineEnd,
      text,
      ...(words.some((word) => word.startTimeMs !== null || word.endTimeMs !== null) ? { words } : {}),
      ...(parsedBackgrounds.length ? { background: parsedBackgrounds } : {}),
    });
  }
  return lines;
};

const escapeXmlText = (value: string) => value
  .replace(/&/g, '&amp;')
  .replace(/</g, '&lt;')
  .replace(/>/g, '&gt;');

const ttmlTimeFromMs = (timeMs: number) => {
  const safeTimeMs = Math.max(0, Math.round(timeMs));
  const hours = Math.floor(safeTimeMs / 3_600_000);
  const minutes = Math.floor((safeTimeMs % 3_600_000) / 60_000);
  const seconds = ((safeTimeMs % 60_000) / 1_000).toFixed(3).padStart(6, '0');
  return `${String(hours).padStart(2, '0')}:${String(minutes).padStart(2, '0')}:${seconds}`;
};

export const serializeTtmlLyrics = (lines: LyricLine[]) => {
  const body = lines.map((line) => {
    const begin = line.timeMs !== null ? ` begin="${ttmlTimeFromMs(line.timeMs)}"` : '';
    const end = typeof line.endTimeMs === 'number' ? ` end="${ttmlTimeFromMs(line.endTimeMs)}"` : '';
    const timedContent = (words: LyricWord[], text: string) => {
      if (!words.length) return escapeXmlText(text);
      let cursor = 0;
      let output = '';
      for (const word of words) {
        const spoken = word.text.trim();
        if (!spoken) continue;
        const position = text.indexOf(spoken, cursor);
        if (position < cursor) continue;
        const prefix = text.slice(cursor, position);
        const wordBegin = word.startTimeMs !== null ? ` begin="${ttmlTimeFromMs(word.startTimeMs)}"` : '';
        const wordEnd = word.endTimeMs !== null ? ` end="${ttmlTimeFromMs(word.endTimeMs)}"` : '';
        output += `${escapeXmlText(prefix)}<span${wordBegin}${wordEnd}>${escapeXmlText(spoken)}</span>`;
        cursor = position + spoken.length;
      }
      return output + escapeXmlText(text.slice(cursor));
    };
    const content = timedContent(line.words ?? [], line.text);
    const backgroundContent = (line.background ?? []).map((voice) => {
      const voiceBegin = voice.timeMs !== null ? ` begin="${ttmlTimeFromMs(voice.timeMs)}"` : '';
      const voiceEnd = typeof voice.endTimeMs === 'number' ? ` end="${ttmlTimeFromMs(voice.endTimeMs)}"` : '';
      return `<span ttm:role="x-bg"${voiceBegin}${voiceEnd}>${timedContent(voice.words ?? [], voice.text)}</span>`;
    }).join('');
    return `<p${begin}${end}>${content}${backgroundContent}</p>`;
  }).join('');
  return `<?xml version="1.0" encoding="UTF-8"?><tt xmlns="http://www.w3.org/ns/ttml" xmlns:ttm="http://www.w3.org/ns/ttml#metadata"><body><div>${body}</div></body></tt>`;
};

const parseQrcLyrics = (qrc: string, track?: Pick<Track, 'title' | 'artist'>): LyricLine[] => {
  const lyricElement = qrc.match(/<(?:[\w.-]+:)?Lyric_1\b([^>]*)\/?\s*>/i);
  const qrcBody = lyricElement ? xmlAttributes(lyricElement[1]).LyricContent ?? qrc : qrc;
  const parsed: LyricLine[] = [];
  for (const rawLine of qrcBody.split(/\r?\n/)) {
    const line = rawLine.trim();
    const header = line.match(/^\[(\d+),(\d+)\]/);
    if (!header) continue;
    const startMs = Number(header[1]);
    const durationMs = Number(header[2]);
    const rest = line.slice(header[0].length);
    const words: LyricWord[] = [];
    let textStart = 0;
    for (const token of rest.matchAll(/\((\d+),(\d+)\)/g)) {
      const tokenIndex = token.index ?? 0;
      const text = rest.slice(textStart, tokenIndex);
      const wordStart = Number(token[1]);
      const wordDuration = Number(token[2]);
      if (text.trim()) words.push({
        text,
        startTimeMs: wordStart,
        endTimeMs: wordDuration > 0 ? wordStart + wordDuration : null,
      });
      textStart = tokenIndex + token[0].length;
    }
    if (!words.length) continue;
    const text = words.map((word) => word.text).join('').trim();
    if (!text || /^(?:lyrics\s+by|composed\s+by|arranged\s+by|producer\s*[:：]|作词\s*[:：]|作曲\s*[:：]|编曲\s*[:：]|制作人\s*[:：])/i.test(text)) continue;
    if (parsed.length < 3 && track && (
      trackTextMatches(text.replace(/\s*[-–—]\s*.*$/, ''), track.title)
      || trackTextMatches(text, track.artist)
      || (normalizeTrackText(text).startsWith(normalizeTrackText(track.title))
        && normalizeTrackText(text).includes(normalizeTrackText(track.artist)))
    )) continue;
    parsed.push({
      timeMs: startMs,
      endTimeMs: durationMs > 0 ? startMs + durationMs : null,
      text,
      words,
    });
  }
  return parsed;
};

type ParsedLyricsPayload = {
  format: LyricsFormat;
  lyrics: LyricLine[];
  syncedLyrics?: string;
  plainLyrics?: string;
  ttml?: string;
};

const parseLyricsfile = (value?: string | null): ParsedLyricsPayload | null => {
  if (!value?.trim()) return null;
  try {
    const document = parseYaml(value) as {
      lines?: {
        text?: string;
        start_ms?: number;
        end_ms?: number;
        words?: { text?: string; start_ms?: number; end_ms?: number }[];
      }[];
      plain?: string;
    } | null;
    const lyricLines = Array.isArray(document?.lines)
      ? document.lines
          .map((line): LyricLine | null => {
            const words = Array.isArray(line.words) ? line.words.filter((word) => typeof word.text === 'string').map((word) => ({
                text: word.text!,
                startTimeMs: typeof word.start_ms === 'number' ? word.start_ms : null,
                endTimeMs: typeof word.end_ms === 'number' ? word.end_ms : null,
              })) : [];
            const text = typeof line.text === 'string' && line.text.trim()
              ? line.text.trim()
              : words.map((word) => word.text).join('').trim();
            if (!text) return null;
            const wordStarts = words.map((word) => word.startTimeMs).filter((time): time is number => time !== null);
            const wordEnds = words.map((word) => word.endTimeMs).filter((time): time is number => time !== null);
            return {
              timeMs: typeof line.start_ms === 'number' ? line.start_ms : wordStarts.length ? Math.min(...wordStarts) : null,
              endTimeMs: typeof line.end_ms === 'number' ? line.end_ms : wordEnds.length ? Math.max(...wordEnds) : null,
              text,
              ...(words.length ? { words } : {}),
            };
          })
          .filter((line): line is LyricLine => Boolean(line))
      : [];
    if (lyricLines.length) {
      const hasWordTiming = lyricLines.some((line) => line.words?.some((word) => word.startTimeMs !== null || word.endTimeMs !== null));
      const hasLineTiming = lyricLines.some((line) => line.timeMs !== null);
      const format: LyricsFormat = hasWordTiming ? 'word' : hasLineTiming ? 'line' : 'plain';
      const syncedLyrics = hasLineTiming ? lrcFromLyricLines(lyricLines) : undefined;
      return { format, lyrics: lyricLines, syncedLyrics, plainLyrics: syncedLyrics ? undefined : lyricLines.map((line) => line.text).join('\n') };
    }
    const plainLyrics = typeof document?.plain === 'string' ? document.plain.trim() : '';
    return plainLyrics ? { format: 'plain', lyrics: parseLyrics(undefined, plainLyrics), plainLyrics } : null;
  } catch {
    return null;
  }
};

const lyricsPayloadFromRecord = (record: Record<string, unknown>, provider: string, track?: Track): Track | null => {
  const lyricsValue = typeof record.lyrics === 'string' ? record.lyrics : '';
  const ttml = [record.ttml, record.ttmlContent, record.lyricsTtml, record.ttmlLyrics, record.content, lyricsValue]
    .find((value): value is string => typeof value === 'string' && value.trim().startsWith('<'));
  if (ttml && /<(?:[\w.-]+:)?tt\b|<(?:[\w.-]+:)?p\b/i.test(ttml)) {
    const lyrics = parseTtmlLyrics(ttml);
    const syncedLyrics = lrcFromLyricLines(lyrics);
    if (lyrics.length && syncedLyrics) return {
      id: '', title: '', artist: '', album: '', duration: '', artwork: '',
      lyrics, syncedLyrics, lyricsFormat: 'ttml', lyricsTtml: ttml,
      lyricsAvailable: true, hasSyncedLyrics: true, lyricsSource: provider,
      lyricsAttribution: providerAttribution(provider),
    };
  }

  const lyricsFileText = [record.lyricsfile, record.lyricsFile, record.lyrics_file]
    .find((value): value is string => typeof value === 'string');
  const lyricsFile = lyricsFileText ? parseLyricsfile(lyricsFileText) : null;
  if (lyricsFile) {
    const fallbackSyncedLyrics = lyricsFile.format === 'plain'
      ? [record.syncedLyrics, record.lrc].find((value): value is string => typeof value === 'string' && hasTimedText(value))?.trim()
      : undefined;
    if (fallbackSyncedLyrics) return {
      id: '', title: '', artist: '', album: '', duration: '', artwork: '',
      lyrics: parseLyrics(fallbackSyncedLyrics), syncedLyrics: fallbackSyncedLyrics,
      lyricsFormat: 'line', lyricsAvailable: true, hasSyncedLyrics: true,
      lyricsSource: provider, lyricsAttribution: providerAttribution(provider),
    };
    return {
      id: '', title: '', artist: '', album: '', duration: '', artwork: '',
      lyrics: lyricsFile.lyrics, syncedLyrics: lyricsFile.syncedLyrics, plainLyrics: lyricsFile.plainLyrics,
      lyricsFormat: lyricsFile.format,
      lyricsTtml: lyricsFile.format === 'word' ? serializeTtmlLyrics(lyricsFile.lyrics) : undefined,
      lyricsAvailable: true,
      hasSyncedLyrics: lyricsFile.format === 'word' || lyricsFile.format === 'line',
      hasPlainLyrics: lyricsFile.format === 'plain', lyricsSource: provider,
      lyricsAttribution: providerAttribution(provider),
    };
  }

  const qrc = [record.lyrics, record.content]
    .find((value): value is string => typeof value === 'string' && /<(?:[\w.-]+:)?QrcInfos\b|\[\d+,\d+\]/i.test(value));
  if (qrc) {
    const lyrics = parseQrcLyrics(qrc, track);
    const syncedLyrics = lrcFromLyricLines(lyrics);
    if (lyrics.length && syncedLyrics) return {
      id: '', title: '', artist: '', album: '', duration: '', artwork: '',
      lyrics, syncedLyrics, lyricsTtml: serializeTtmlLyrics(lyrics), lyricsFormat: 'word',
      lyricsAvailable: true, hasSyncedLyrics: true, lyricsSource: provider,
      lyricsAttribution: providerAttribution(provider),
    };
  }

  const lines = Array.isArray(record.lines) ? record.lines : null;
  if (lines?.length) {
    const parsedLines: LyricLine[] = lines.flatMap((value) => {
      if (!value || typeof value !== 'object') return [];
      const row = value as Record<string, unknown>;
      const startValue = row.start ?? row.start_ms ?? row.timeMs;
      const endValue = row.end ?? row.end_ms ?? row.endTimeMs;
      const start = typeof startValue === 'number' ? startValue : null;
      const end = typeof endValue === 'number' ? endValue : null;
      const words = Array.isArray(row.words) ? row.words.flatMap((word): LyricWord[] => {
        if (!word || typeof word !== 'object') return [];
        const part = word as Record<string, unknown>;
        if (typeof part.text !== 'string') return [];
        return [{
          text: part.text,
          startTimeMs: typeof (part.start ?? part.start_ms) === 'number' ? Number(part.start ?? part.start_ms) : null,
          endTimeMs: typeof (part.end ?? part.end_ms) === 'number' ? Number(part.end ?? part.end_ms) : null,
        }];
      }) : [];
      const text = typeof row.text === 'string' && row.text.trim()
        ? row.text.trim()
        : words.map((word) => word.text).join('').trim();
      const background = providerBackgroundVoices(row.background ?? row.secondary);
      if (!text && !background.length) return [];
      return [{
        timeMs: start,
        endTimeMs: end,
        text,
        ...(words.length ? { words } : {}),
        ...(background.length ? { background } : {}),
      }];
    });
    if (parsedLines.length) {
      const hasWordTiming = parsedLines.some((line) => line.words?.some((word) => word.startTimeMs !== null || word.endTimeMs !== null));
      const hasBackgroundVocals = parsedLines.some((line) => line.background?.length);
      const hasTiming = parsedLines.some((line) => line.timeMs !== null);
      const format: LyricsFormat = hasBackgroundVocals ? 'ttml' : hasWordTiming ? 'word' : hasTiming ? 'line' : 'plain';
      const syncedLyrics = hasTiming ? lrcFromLyricLines(parsedLines) : undefined;
      return {
        id: '', title: '', artist: '', album: '', duration: '', artwork: '',
        lyrics: parsedLines, syncedLyrics,
        plainLyrics: syncedLyrics ? undefined : parsedLines.map((line) => line.text).join('\n'),
        lyricsFormat: format, lyricsAvailable: true,
        lyricsTtml: format === 'word' || format === 'ttml' ? serializeTtmlLyrics(parsedLines) : undefined,
        hasSyncedLyrics: hasTiming, hasPlainLyrics: !hasTiming,
        lyricsSource: provider, lyricsAttribution: providerAttribution(provider),
      };
    }
  }

  const syncedLyrics = [record.syncedLyrics, record.lrc, record.lyrics]
    .find((value): value is string => typeof value === 'string' && hasTimedText(value))?.trim();
  if (syncedLyrics) return {
    id: '', title: '', artist: '', album: '', duration: '', artwork: '',
    syncedLyrics, lyrics: parseLyrics(syncedLyrics), lyricsFormat: 'line',
    lyricsAvailable: true, hasSyncedLyrics: true, lyricsSource: provider,
    lyricsAttribution: providerAttribution(provider),
  };

  const plainLyrics = [record.plainLyrics, record.plain, record.lyrics, record.text]
    .find((value): value is string => typeof value === 'string' && value.trim().length > 0)?.trim();
  if (!plainLyrics) return null;
  return {
    id: '', title: '', artist: '', album: '', duration: '', artwork: '',
    plainLyrics, lyrics: parseLyrics(undefined, plainLyrics), lyricsFormat: 'plain',
    lyricsAvailable: true, hasPlainLyrics: true, lyricsSource: provider,
    lyricsAttribution: providerAttribution(provider),
  };
};

const providerAttribution = (provider: string): LyricsAttribution => {
  const details: Record<string, { name: string; url: string }> = {
    'LRCLIB': { name: 'LRCLIB', url: 'https://lrclib.net/' },
    'Better Lyrics': { name: 'Better Lyrics', url: 'https://better-lyrics.boidu.dev/' },
    'lrc.red': { name: 'lrc.red', url: 'https://lrc.red/' },
    'LiriQo': { name: 'LiriQo', url: 'https://github.com/AlFarrizi-Studio/Liriqo' },
    'Unison': { name: 'Unison', url: 'https://unison.betterlyrics.org/' },
    'Kugou': { name: 'Kugou', url: 'https://www.kugou.com/' },
    'NetEase': { name: 'NetEase', url: 'https://music.163.com/' },
    'Spotify': { name: 'Spotify', url: 'https://open.spotify.com/' },
    'YouTube Music': { name: 'YouTube Music', url: 'https://music.youtube.com/' },
    'Subsonic': { name: 'Subsonic', url: 'https://www.subsonic.org/' },
    'Jellyfin': { name: 'Jellyfin', url: 'https://jellyfin.org/' },
    'Plex': { name: 'Plex', url: 'https://www.plex.tv/' },
      };
  const info = details[provider];
  return { provider: info?.name ?? provider, ...(info ? { providerUrl: info.url } : {}) };
};

const titleFromUrl = (url: string) => {
  try {
    const pathname = decodeURIComponent(new URL(url).pathname);
    const value = pathname.split('/').filter(Boolean).at(-1) ?? 'Imported audio';
    return value.replace(/\.(mp3|m4a|aac|wav|flac|ogg|opus)$/i, '').replace(/[-_]+/g, ' ').trim() || 'Imported audio';
  } catch {
    return 'Imported audio';
  }
};

const persistLyricsAsEmbedded = async (
  track: Track,
  resolvedTrack: Track,
  format: 'ttml' | 'line' | 'plain',
  text: string,
): Promise<Track> => {
  const payload = { version: 1 as const, format, text: text.trim(), source: resolvedTrack.lyricsAttribution?.provider, attribution: resolvedTrack.lyricsAttribution };
  const embeddedTrack: Track = {
    ...resolvedTrack,
    lyricsFormat: format,
    lyricsSource: 'embedded_musiqapp',
  };
  if (track.localUri && new File(track.localUri).extension.toLowerCase() === '.mp3') {
    try {
      await OfflineMusicService.embedLyricsInTrackAudio(embeddedTrack, payload);
    } catch {
      // Keep a private indexed copy even when an older MP3 cannot be rewritten.
    }
  }
  try {
    return await OfflineMusicService.saveEmbeddedLyrics(embeddedTrack, payload.text);
  } catch {
    // Keep the discovered lyrics available even when a legacy file cannot be migrated.
    return resolvedTrack;
  }
};

const readLyricsFile = async (track: Track): Promise<Track> => {
  const ttmlCandidates: File[] = [];
  const lrcCandidates: File[] = [];
  const addCandidate = (uri: string | undefined, expectedExtension?: string) => {
    if (!uri) return;
    try {
      const file = new File(uri);
      if (expectedExtension && file.extension.toLowerCase() !== expectedExtension) return;
      const list = file.extension.toLowerCase() === '.ttml' ? ttmlCandidates : lrcCandidates;
      if (!list.some((candidate) => candidate.uri === file.uri)) list.push(file);
    } catch {
      // Ignore malformed or stale sidecar references and keep checking.
    }
  };

  // Legacy sidecars are considered only after audio metadata has been checked.
  if (track.localUri) {
    try {
      const audioFile = new File(track.localUri);
      const baseName = audioFile.name.replace(/\.[^.]+$/, '');
      addCandidate(new File(audioFile.parentDirectory, `${baseName}.ttml`).uri, '.ttml');
      addCandidate(new File(audioFile.parentDirectory, `${baseName}.lrc`).uri, '.lrc');
    } catch {
      // Continue with the indexed lyric URI and embedded metadata.
    }
  }
  addCandidate(track.lyricsFileUri, '.ttml');
  addCandidate(track.lyricsFileUri, '.lrc');

  for (const lyricsFile of ttmlCandidates) {
    try {
      if (!lyricsFile.exists) continue;
      const ttml = (await lyricsFile.text()).trim();
      const lyrics = parseTtmlLyrics(ttml);
      const syncedLyrics = lrcFromLyricLines(lyrics);
      if (!lyrics.length || !syncedLyrics) continue;
      const resolvedTrack: Track = {
        ...track,
        syncedLyrics,
        plainLyrics: undefined,
        lyrics,
        lyricsFormat: 'ttml',
        lyricsTtml: ttml,
        lyricsAvailable: true,
        hasSyncedLyrics: true,
        hasPlainLyrics: false,
        lyricsSource: 'local_ttml',
      };
      return persistLyricsAsEmbedded(track, resolvedTrack, 'ttml', ttml);
    } catch {
      // An unavailable or malformed rich sidecar should not block LRC fallback.
    }
  }

  for (const lyricsFile of lrcCandidates) {
    try {
      if (!lyricsFile.exists) continue;
      const text = (await lyricsFile.text()).trim();
      if (!text) continue;
      const syncedLyrics = deduplicateSyncedLyrics(text);
      if (!syncedLyrics) continue;
      const resolvedTrack: Track = {
        ...track,
        syncedLyrics,
        plainLyrics: undefined,
        lyrics: parseLyrics(syncedLyrics),
        lyricsFormat: 'line',
        lyricsAvailable: true,
        hasSyncedLyrics: true,
        hasPlainLyrics: false,
        lyricsSource: 'local_lrc',
      };
      return persistLyricsAsEmbedded(track, resolvedTrack, 'line', syncedLyrics);
    } catch {
      // A sidecar can disappear between the exists check and read.
    }
  }

  // Then try the companion text file. Some files contain LRC timestamps even
  // when their extension is .txt, so preserve those timestamps when present.
  const plainCandidates: File[] = [];
  const addPlainCandidate = (uri: string | undefined) => {
    if (!uri) return;
    try {
      const file = new File(uri);
      if (file.extension.toLowerCase() === '.txt' && !plainCandidates.some((item) => item.uri === file.uri)) {
        plainCandidates.push(file);
      }
    } catch {
      // Ignore malformed references.
    }
  };
  if (track.localUri) {
    try {
      const audioFile = new File(track.localUri);
      const baseName = audioFile.name.replace(/\.[^.]+$/, '');
      addPlainCandidate(new File(audioFile.parentDirectory, `${baseName}.txt`).uri);
    } catch {
      // Keep trying indexed fallback data.
    }
  }
  addPlainCandidate(track.lyricsFileUri);
  for (const lyricsFile of plainCandidates) {
    try {
      if (!lyricsFile.exists) continue;
      const text = (await lyricsFile.text()).trim();
      if (!text) continue;
      if (hasTimedText(text)) {
        const syncedLyrics = deduplicateSyncedLyrics(text);
        const resolvedTrack: Track = {
          ...track,
          syncedLyrics,
          plainLyrics: undefined,
          lyrics: parseLyrics(syncedLyrics),
          lyricsFormat: 'line',
          lyricsAvailable: true,
          hasSyncedLyrics: true,
          hasPlainLyrics: false,
          lyricsSource: 'local_lrc',
        };
        return persistLyricsAsEmbedded(track, resolvedTrack, 'line', syncedLyrics);
      }
      const resolvedTrack: Track = {
        ...track,
        plainLyrics: text,
        lyrics: parseLyrics(undefined, text),
        lyricsFormat: 'plain',
        lyricsAvailable: true,
        hasPlainLyrics: true,
        lyricsSource: 'local_text',
      };
      return persistLyricsAsEmbedded(track, resolvedTrack, 'plain', text);
    } catch {
      // Keep the fallback non-fatal for offline playback.
    }
  }

  // Retain indexed lyrics as a compatibility fallback for older imports.
  if (track.lyricsTtml?.trim()) {
    const ttml = track.lyricsTtml.trim();
    const lyrics = parseTtmlLyrics(ttml);
    const syncedLyrics = lrcFromLyricLines(lyrics);
    if (lyrics.length && syncedLyrics) {
      return persistLyricsAsEmbedded(track, {
        ...track,
        syncedLyrics,
        plainLyrics: undefined,
        lyrics,
        lyricsFormat: 'ttml',
        lyricsAvailable: true,
        hasSyncedLyrics: true,
        hasPlainLyrics: false,
        lyricsSource: 'embedded_musiqapp',
      }, 'ttml', ttml);
    }
  }
  const indexedSyncedLyrics = track.syncedLyrics?.trim();
  const indexedPlainLyrics = track.plainLyrics?.trim();
  if (indexedSyncedLyrics || indexedPlainLyrics) {
    const syncedLyrics = indexedSyncedLyrics
      ? deduplicateSyncedLyrics(indexedSyncedLyrics)
      : undefined;
    const plainLyrics = indexedPlainLyrics || (syncedLyrics && !hasTimedText(syncedLyrics) ? syncedLyrics : undefined);
    const timedLyrics = syncedLyrics && hasTimedText(syncedLyrics) ? syncedLyrics : undefined;
    const resolvedTrack: Track = {
      ...track,
      syncedLyrics: timedLyrics,
      plainLyrics: timedLyrics ? undefined : plainLyrics,
      lyrics: parseLyrics(timedLyrics, plainLyrics),
      lyricsFormat: timedLyrics ? 'line' : 'plain',
      lyricsAvailable: Boolean(timedLyrics || plainLyrics),
      hasSyncedLyrics: Boolean(timedLyrics),
      hasPlainLyrics: Boolean(plainLyrics),
    };
    return persistLyricsAsEmbedded(
      track,
      resolvedTrack,
      timedLyrics ? 'line' : 'plain',
      timedLyrics || plainLyrics || '',
    );
  }
  if (track.lyrics?.some((line) => line.text.trim())) {
    const timedLyrics = lrcFromLyricLines(track.lyrics);
    const plainLyrics = track.lyrics.map((line) => line.text.trim()).filter(Boolean).join('\n');
    return persistLyricsAsEmbedded(
      track,
      {
        ...track,
        syncedLyrics: timedLyrics || undefined,
        plainLyrics: timedLyrics ? undefined : plainLyrics,
        lyricsFormat: timedLyrics ? 'line' : 'plain',
        lyricsAvailable: Boolean(timedLyrics || plainLyrics),
        hasSyncedLyrics: Boolean(timedLyrics),
        hasPlainLyrics: Boolean(!timedLyrics && plainLyrics),
      },
      timedLyrics ? 'line' : 'plain',
      timedLyrics || plainLyrics,
    );
  }

  return track;
};

const readEmbeddedLyrics = async (track: Track, localTrack: Track): Promise<Track> => {
  const isIndexedEmbeddedLyrics = localTrack.lyricsSource === 'embedded_lrc'
    || localTrack.lyricsSource === 'embedded_text'
    || localTrack.lyricsSource === 'embedded_musiqapp';
  if (isIndexedEmbeddedLyrics && (localTrack.lyricsFormat === 'ttml' || localTrack.lyricsFormat === 'word') && localTrack.lyricsTtml?.trim()) {
    const lyrics = parseTtmlLyrics(localTrack.lyricsTtml);
    return {
      ...localTrack,
      lyrics,
      syncedLyrics: undefined,
      plainLyrics: undefined,
      lyricsAvailable: true,
      hasSyncedLyrics: true,
      hasPlainLyrics: false,
    };
  }
  if (isIndexedEmbeddedLyrics && hasRenderableLyrics(localTrack)) {
    const indexedSynced = localTrack.syncedLyrics?.trim();
    const indexedPlain = localTrack.plainLyrics?.trim();
    if (localTrack.lyricsFormat === 'word' || localTrack.lyricsFormat === 'ttml') return localTrack;

    const useSynced = Boolean(indexedSynced) && (
      localTrack.lyricsFormat !== 'plain'
      && (
        localTrack.lyricsFormat === 'line'
        || localTrack.hasSyncedLyrics
        || hasTimedText(indexedSynced ?? '')
      )
    );
    const syncedLyrics = useSynced ? deduplicateSyncedLyrics(indexedSynced ?? '') : undefined;
    const plainLyrics = useSynced ? undefined : indexedPlain ?? indexedSynced;
    if (syncedLyrics || plainLyrics) return {
      ...localTrack,
      syncedLyrics,
      plainLyrics,
      lyrics: parseLyrics(syncedLyrics, plainLyrics),
      lyricsFormat: syncedLyrics ? 'line' : 'plain',
      lyricsAvailable: true,
      hasSyncedLyrics: Boolean(syncedLyrics),
      hasPlainLyrics: Boolean(plainLyrics),
    };
    return localTrack;
  }
  if (!track.localUri) return localTrack;
  try {
    const audioFile = new File(track.localUri);
    const cacheKey = `${track.id}:${audioFile.uri}:${audioFile.size ?? 0}:${audioFile.modificationTime ?? 0}`;
    let lookup = embeddedLyricsLookups.get(cacheKey);
    if (!lookup) {
      lookup = OfflineMusicService.inspectLocalAudioMetadata(track.localUri)
        .then((metadata) => {
          const format: 'ttml' | 'line' | 'plain' = metadata.lyricsFormat === 'ttml'
            ? 'ttml'
            : metadata.lyricsFormat === 'line' || metadata.hasSyncedLyrics
              ? 'line'
              : 'plain';
          const text = (format === 'ttml'
            ? metadata.lyricsTtml
            : format === 'line'
              ? metadata.syncedLyrics ?? metadata.lyricsText
              : metadata.plainLyrics ?? metadata.lyricsText)?.trim();
          return text ? {
            text,
            format,
            source: metadata.lyricsSource ?? (format === 'plain' ? 'embedded_text' : 'embedded_lrc'),
            attribution: metadata.lyricsAttribution,
          } : null;
        })
        .catch(() => null);
      embeddedLyricsLookups.set(cacheKey, lookup);
      if (embeddedLyricsLookups.size > 64) {
        const oldestKey = embeddedLyricsLookups.keys().next().value;
        if (oldestKey) embeddedLyricsLookups.delete(oldestKey);
      }
    }
    if (!lookup) return localTrack;
    const embedded = await lookup;
    if (!embedded) return localTrack;
    if (embedded.format === 'ttml') {
      const lyrics = parseTtmlLyrics(embedded.text);
      if (!lyrics.length) return localTrack;
      return {
        ...localTrack,
        syncedLyrics: undefined,
        plainLyrics: undefined,
        lyrics,
        lyricsTtml: embedded.text,
        lyricsFormat: 'ttml',
        lyricsAvailable: true,
        hasSyncedLyrics: true,
        hasPlainLyrics: false,
        lyricsSource: embedded.source,
        lyricsAttribution: embedded.attribution,
      };
    }
    const syncedLyrics = embedded.format === 'line' || hasTimedText(embedded.text)
      ? deduplicateSyncedLyrics(embedded.text)
      : undefined;
    const plainLyrics = syncedLyrics ? undefined : embedded.text;
    return {
      ...localTrack,
      syncedLyrics,
      plainLyrics,
      lyrics: parseLyrics(syncedLyrics, plainLyrics),
      lyricsAvailable: true,
      hasSyncedLyrics: Boolean(syncedLyrics),
      hasPlainLyrics: Boolean(plainLyrics),
      lyricsFormat: syncedLyrics ? 'line' : 'plain',
      lyricsSource: embedded.source,
      lyricsAttribution: embedded.attribution,
    };
  } catch {
    // Embedded metadata is a last local fallback; keep audio playback intact.
    return localTrack;
  }
};

const resolveLocalLyrics = async (track: Track) => {
  const embeddedTrack = await readEmbeddedLyrics(track, track);
  if (isEmbeddedLyricsSource(embeddedTrack.lyricsSource) && hasRenderableLyrics(embeddedTrack)) return embeddedTrack;
  return readLyricsFile(track);
};

const resolveEmbeddedLyricsOnly = (track: Track) => {
  const cleanTrack = withoutLegacyApiLyrics(track);
  return readEmbeddedLyrics(cleanTrack, withoutNonEmbeddedLyrics(cleanTrack));
};

const providerRequestTails = new Map<string, Promise<void>>();
const providerNextRequestAt = new Map<string, number>();

const fetchLyricsProvider = async (
  provider: string,
  url: string,
  minimumIntervalMs: number,
  headers: Record<string, string> = {},
  timeoutMs = 12_000,
) => {
  const previous = providerRequestTails.get(provider) ?? Promise.resolve();
  const operation = previous.then(async () => {
    const waitMs = Math.max(0, (providerNextRequestAt.get(provider) ?? 0) - Date.now());
    if (waitMs) await sleep(waitMs);
    providerNextRequestAt.set(provider, Date.now() + minimumIntervalMs);

    const controller = new AbortController();
    const timeout = setTimeout(() => controller.abort(), timeoutMs);
    try {
      const response = await fetch(url, { headers, signal: controller.signal });
      if (response.status === 429) {
        const retryAfter = Number(response.headers.get('retry-after'));
        const retryDelay = Number.isFinite(retryAfter) && retryAfter > 0 ? retryAfter * 1000 : minimumIntervalMs;
        providerNextRequestAt.set(provider, Math.max(providerNextRequestAt.get(provider) ?? 0, Date.now() + retryDelay));
      }
      return response;
    } finally {
      clearTimeout(timeout);
    }
  });
  providerRequestTails.set(provider, operation.then(() => undefined, () => undefined));
  return operation;
};

const fetchProviderJson = async (
  provider: string,
  url: string,
  minimumIntervalMs: number,
  headers: Record<string, string> = {},
  missStatuses: number[] = [404],
  timeoutMs = 12_000,
) => {
  const response = await fetchLyricsProvider(provider, url, minimumIntervalMs, {
    Accept: 'application/json',
    ...headers,
  }, timeoutMs);
  if (missStatuses.includes(response.status)) return null;
  if (!response.ok) throw new Error(`${provider} returned HTTP ${response.status}.`);
  return asRecord(await response.json());
};

const fetchProviderText = async (
  provider: string,
  url: string,
  minimumIntervalMs: number,
  headers: Record<string, string> = {},
) => {
  const response = await fetchLyricsProvider(provider, url, minimumIntervalMs, {
    Accept: 'application/xml, text/plain, */*',
    ...headers,
  });
  if (response.status === 404) return null;
  if (!response.ok) throw new Error(`${provider} returned HTTP ${response.status}.`);
  return response.text();
};

const candidateFromPayload = (track: Track, payload: unknown, provider: string): Track | null => {
  const record = asRecord(payload);
  if (!record) return null;
  const nested = asRecord(record.data) ?? asRecord(record.result);
  const sourceRecord = nested ?? record;
  const metadataText = (...keys: string[]) => keys
    .map((key) => sourceRecord[key])
    .find((value): value is string => typeof value === 'string' && value.trim().length > 0)?.trim();
  const resultTitle = metadataText('trackName', 'track_name', 'songTitle', 'song_title', 'title');
  const resultArtist = metadataText('artistName', 'artist_name', 'artist');
  // Some sources return nearby search hits alongside lyrics. Reject explicit
  // mismatches before rebinding metadata to the user's library track.
  if (resultTitle && !trackTextMatches(resultTitle, track.title)) return null;
  if (resultArtist && !trackTextMatches(resultArtist, track.artist)) return null;
  const lyrics = lyricsPayloadFromRecord(sourceRecord, provider, track);
  if (!lyrics) return null;
  return {
    ...track,
    syncedLyrics: lyrics.syncedLyrics,
    plainLyrics: lyrics.plainLyrics,
    lyrics: lyrics.lyrics,
    lyricsFormat: lyrics.lyricsFormat,
    lyricsTtml: lyrics.lyricsTtml,
    lyricsAvailable: lyrics.lyricsAvailable,
    hasSyncedLyrics: lyrics.hasSyncedLyrics,
    hasPlainLyrics: lyrics.hasPlainLyrics,
    lyricsSource: provider,
    lyricsAttribution: lyrics.lyricsAttribution,
  };
};

const candidateFromLrc = (track: Track, text: string, provider: string): Track | null => {
  const syncedLyrics = text.trim();
  if (!syncedLyrics || !hasTimedText(syncedLyrics)) return null;
  return {
    ...track,
    syncedLyrics,
    plainLyrics: undefined,
    lyrics: parseLyrics(syncedLyrics),
    lyricsFormat: 'line',
    lyricsAvailable: true,
    hasSyncedLyrics: true,
    hasPlainLyrics: false,
    lyricsSource: provider,
    lyricsAttribution: providerAttribution(provider),
  };
};

const withLookupProviders = (result: Track, providers: string[], issues: string[]): Track => ({
  ...result,
  lyricsLookupProviders: providers,
  lyricsLookupIssues: issues.length ? issues : undefined,
});

const qualityForLyrics = (track: Track) => {
  if (track.lyricsFormat === 'ttml') return 5;
  if (track.lyricsFormat === 'word' || track.lyrics?.some((line) => line.words?.some((word) => (
    word.startTimeMs !== null || word.endTimeMs !== null
    || word.syllables?.some((syllable) => syllable.startTimeMs !== null || syllable.endTimeMs !== null)
  )))) return 4;
  if (track.syncedLyrics?.trim() || track.lyricsFormat === 'line') return 3;
  if (track.plainLyrics?.trim() || track.lyricsFormat === 'plain' || track.lyrics?.some((line) => line.text.trim())) return 1;
  return 0;
};

const hasWordSyncedLyrics = (track: Track) => track.lyricsFormat === 'word'
  || Boolean(track.lyrics?.some((line) => line.words?.some((word) => (
    word.startTimeMs !== null || word.endTimeMs !== null
    || word.syllables?.some((syllable) => syllable.startTimeMs !== null || syllable.endTimeMs !== null)
  ))));

type LyricsCoverage = {
  score: number;
  isTimed: boolean;
  timedLineRatio: number;
  untimedLineCount: number;
  untimedLineRatio: number;
  timedWordRatio?: number;
  timelineSpanRatio?: number;
  timelineCoverageRatio?: number;
  firstLyricMs?: number;
  lastLyricMs?: number;
  openingGapRatio?: number;
  textRatio: number;
};

const clampRatio = (value: number) => Math.max(0, Math.min(1, value));

const lyricWordCount = (track: Track) => {
  const lines = track.lyrics?.length
    ? track.lyrics
    : parseLyrics(track.syncedLyrics, track.plainLyrics);
  return lines.reduce((total, line) => total + (line.text.trim().match(/\S+/g)?.length ?? 0)
    + (line.background?.reduce((backgroundTotal, voice) => backgroundTotal + (voice.text.trim().match(/\S+/g)?.length ?? 0), 0) ?? 0), 0);
};

const rawLrcLineCounts = (value: string) => {
  let total = 0;
  let untimed = 0;
  const metadata = /^\s*(?:\[(?:ar|al|ti|au|by|re|ve|length|offset|kana|la|id):[^\]]*\]\s*)+$/i;
  for (const rawLine of value.replace(/^\uFEFF/, '').split(/\r?\n/)) {
    const line = rawLine.trim();
    if (!line || metadata.test(line) || /^\[bg:/i.test(line)) continue;
    const timestamps = [...line.matchAll(/\[(\d{1,3}):(\d{2})(?:[.:](\d{1,3}))?\]/g)];
    const text = line.replace(/\[[^\]]*\]/g, '').trim();
    if (!text) continue;
    total += Math.max(1, timestamps.length);
    if (timestamps.length === 0) untimed += 1;
  }
  return { total, untimed };
};

const lyricsCoverageFor = (track: Track, referenceWordCount: number): LyricsCoverage => {
  const sourceLines = track.lyrics?.length
    ? track.lyrics
    : parseLyrics(track.syncedLyrics, track.plainLyrics);
  const lyricUnits = sourceLines
    .filter((line) => line.text.trim())
    .map((line) => ({ text: line.text, timeMs: line.timeMs, endTimeMs: line.endTimeMs, words: line.words ?? [] }));
  const durationSeconds = durationSecondsForTrack(track);
  const durationMs = durationSeconds ? durationSeconds * 1000 : undefined;
  const isValidTime = (time: number | null | undefined) => typeof time === 'number'
    && Number.isFinite(time)
    && time >= 0
    && (!durationMs || time <= durationMs + 15_000);
  const lyricTimingBounds: number[] = [];
  const lyricStartTimes: number[] = [];
  let timedLineCount = 0;
  let untimedLineCount = 0;
  let totalWordCount = 0;
  let timedWordCount = 0;
  const wordTimingWasProvided = lyricUnits.some((line) => line.words.some((word) => (
    isValidTime(word.startTimeMs)
    || isValidTime(word.endTimeMs)
    || word.syllables?.some((syllable) => isValidTime(syllable.startTimeMs) || isValidTime(syllable.endTimeMs))
  )));

  for (const line of lyricUnits) {
    const lineWordCount = Math.max(line.words.length, line.text.trim().match(/\S+/g)?.length ?? 0);
    totalWordCount += lineWordCount;

    const validWords = line.words.filter((word) => (
      isValidTime(word.startTimeMs)
      || isValidTime(word.endTimeMs)
      || word.syllables?.some((syllable) => isValidTime(syllable.startTimeMs) || isValidTime(syllable.endTimeMs))
    ));
    timedWordCount += validWords.length;

    const validLineTime = isValidTime(line.timeMs) ? line.timeMs : null;
    const validWordTimes = line.words.flatMap((word) => [
      word.startTimeMs,
      word.endTimeMs,
      ...(word.syllables ?? []).flatMap((syllable) => [syllable.startTimeMs, syllable.endTimeMs]),
    ])
      .filter((time): time is number => isValidTime(time));
    const firstValidWordTime = validWordTimes.length ? Math.min(...validWordTimes) : null;
    const effectiveLineTime = validLineTime ?? firstValidWordTime;
    if (effectiveLineTime !== null) {
      timedLineCount += 1;
      lyricStartTimes.push(effectiveLineTime);
      lyricTimingBounds.push(effectiveLineTime);
    } else untimedLineCount += 1;
    if (typeof line.endTimeMs === 'number' && isValidTime(line.endTimeMs)) {
      lyricTimingBounds.push(line.endTimeMs);
    }
    lyricTimingBounds.push(...validWordTimes);
  }

  // A TTML/word format label alone does not prove that the returned lyrics
  // actually contain usable timing. Require at least one timed foreground line
  // (line or word timing) while still allowing untimed rows to be reviewed.
  const isTimed = qualityForLyrics(track) >= 3 && timedLineCount > 0;
  const rawCounts = track.syncedLyrics ? rawLrcLineCounts(track.syncedLyrics) : { total: 0, untimed: 0 };
  const totalLineCount = Math.max(lyricUnits.length, rawCounts.total);
  untimedLineCount = Math.max(untimedLineCount, rawCounts.untimed);
  const timedLineRatio = totalLineCount ? timedLineCount / totalLineCount : 0;
  const untimedLineRatio = totalLineCount ? clampRatio(untimedLineCount / totalLineCount) : 0;
  const timedWordRatio = totalWordCount ? timedWordCount / totalWordCount : undefined;
  const timingRatio = wordTimingWasProvided && timedWordRatio !== undefined
    ? (timedLineRatio * 0.45) + (timedWordRatio * 0.55)
    : timedLineRatio;
  const timelineSpanRatio = durationMs && lyricTimingBounds.length > 1
    ? (Math.max(...lyricTimingBounds) - Math.min(...lyricTimingBounds)) / durationMs
    : durationMs && lyricTimingBounds.length === 1
      ? 0
      : undefined;
  const firstLyricMs = lyricStartTimes.length ? Math.min(...lyricStartTimes) : undefined;
  const lastLyricMs = lyricTimingBounds.length ? Math.max(...lyricTimingBounds) : undefined;
  const openingGapRatio = durationMs && firstLyricMs !== undefined
    ? clampRatio(firstLyricMs / durationMs)
    : undefined;
  // Measure lyric coverage from the first lyric onward so a legitimate long
  // instrumental intro does not make a complete lyric sheet look partial.
  const lyricWindowRatio = openingGapRatio === undefined ? 1 : Math.max(0, 1 - openingGapRatio);
  const expectedLyricWindowRatio = Math.max(0.3, lyricWindowRatio * 0.85);
  const normalizedTimelineCoverage = timelineSpanRatio === undefined
    ? undefined
    : clampRatio(timelineSpanRatio / expectedLyricWindowRatio);
  const textRatio = referenceWordCount > 0
    ? clampRatio(lyricWordCount(track) / referenceWordCount)
    : 1;
  const score = !isTimed
    ? 0
    : normalizedTimelineCoverage === undefined
      ? (timingRatio * 0.7) + (textRatio * 0.3)
      : (timingRatio * 0.45)
        + (normalizedTimelineCoverage * 0.25)
        + (textRatio * 0.3);

  return {
    score,
    isTimed,
    timedLineRatio,
    untimedLineCount,
    untimedLineRatio,
    ...(timedWordRatio !== undefined && wordTimingWasProvided ? { timedWordRatio } : {}),
    ...(timelineSpanRatio !== undefined ? { timelineSpanRatio } : {}),
    ...(normalizedTimelineCoverage !== undefined ? { timelineCoverageRatio: normalizedTimelineCoverage } : {}),
    ...(firstLyricMs !== undefined ? { firstLyricMs } : {}),
    ...(lastLyricMs !== undefined ? { lastLyricMs } : {}),
    ...(openingGapRatio !== undefined ? { openingGapRatio } : {}),
    textRatio,
  };
};

const lyricsCoverageWarning = (coverage: LyricsCoverage) => {
  if (!coverage.isTimed) return undefined;
  const warnings: string[] = [];
  if (coverage.untimedLineCount > 2) {
    warnings.push(`${coverage.untimedLineCount} lyric lines have no usable timing`);
  }
  if (coverage.timelineCoverageRatio !== undefined && coverage.timelineCoverageRatio < 0.35) {
    warnings.push(`timed lyrics cover about ${Math.round(coverage.timelineCoverageRatio * 100)}% of the expected lyric window`);
  }
  if (coverage.timedWordRatio !== undefined && coverage.timedWordRatio < 0.78) {
    warnings.push(`word timings cover only ${Math.round(coverage.timedWordRatio * 100)}% of lyric words`);
  }
  if (coverage.textRatio < 0.7) {
    warnings.push('this result contains much less lyric text than another result');
  }
  return warnings.length ? `Possible partial sync: ${warnings.join('; ')}.` : undefined;
};

const isAppleMusicTtml = (track: Track) => {
  const provider = `${track.lyricsAttribution?.provider ?? ''} ${track.lyricsSource ?? ''}`
    .toLocaleLowerCase()
    .replace(/[_-]+/g, ' ')
    .replace(/\s+/g, ' ')
    .trim();
  const hasTtml = track.lyricsFormat === 'ttml' || Boolean(track.lyricsTtml?.trim());
  return /apple\s*music/.test(provider) && hasTtml;
};

const providerPriorityForLyrics = (track: Track) => {
  const provider = `${track.lyricsAttribution?.provider ?? ''} ${track.lyricsSource ?? ''}`
    .toLocaleLowerCase()
    .replace(/[_-]+/g, ' ')
    .replace(/\s+/g, ' ')
    .trim();

  // Prefer named upstream providers over community catalogs within the same lyric format.
  if (/\b(apple\s*music|spotify|musixmatch|genius|deezer|youtube\s*music|qq\s*music|kugou|netease(?:\s*cloud\s*music)?)\b/.test(provider)) {
    return 1;
  }

  if (/\b(lrclib|liriqo|lrc\s*red|lrc\s*mux|better\s*lyrics|lyrically|unison)\b/.test(provider)) {
    return 0;
  }
  return -1;
};

const lyricsProviderOrderRank = (track: Track, order: LyricsProviderOrderId[]) => {
  const source = `${track.lyricsAttribution?.provider ?? ''} ${track.lyricsSource ?? ''}`
    .toLocaleLowerCase()
    .replace(/[_-]+/g, ' ')
    .replace(/\s+/g, ' ')
    .trim();
  if (/\b(embedded|sidecar|local)\b/.test(source)) return -1;

  const providerId: LyricsProviderOrderId | undefined =
    /\bnetease\b/.test(source) ? 'netease'
      : /\bsubsonic\b/.test(source) ? 'subsonic'
        : /\bjellyfin\b/.test(source) ? 'jellyfin'
          : /\bplex\b/.test(source) ? 'plex'
            : /\bunison\b/.test(source) ? 'unison'
              : /\b(lrc\s*red|apple\s*music)\b/.test(source) ? 'lrc-red'
                : /\bspotify\b/.test(source) ? 'spotify'
                  : /\byoutube\s*music\b/.test(source) ? 'youtube-music'
                    : /\blrclib\b/.test(source) ? 'lrclib'
                      : /\bkugou\b/.test(source) ? 'kugou'
                        : undefined;
  return providerId ? order.indexOf(providerId) : Number.MAX_SAFE_INTEGER;
};

const compareLyricsCandidates = (
  left: Track,
  right: Track,
  leftCoverage: LyricsCoverage,
  rightCoverage: LyricsCoverage,
  preferWordSynced: boolean,
  providerOrder: LyricsProviderOrderId[],
) => {
  if (leftCoverage.isTimed !== rightCoverage.isTimed) return Number(rightCoverage.isTimed) - Number(leftCoverage.isTimed);
  const untimedTier = (coverage: LyricsCoverage) => coverage.untimedLineCount === 0 ? 0 : coverage.untimedLineCount <= 2 ? 1 : 2;
  const untimedTierDifference = untimedTier(leftCoverage) - untimedTier(rightCoverage);
  if (untimedTierDifference) return untimedTierDifference;
  if (leftCoverage.untimedLineCount !== rightCoverage.untimedLineCount) {
    return leftCoverage.untimedLineCount - rightCoverage.untimedLineCount;
  }
  if (preferWordSynced) {
    const wordPriority = Number(hasWordSyncedLyrics(right)) - Number(hasWordSyncedLyrics(left));
    if (wordPriority) return wordPriority;
  }
  const coverageDifference = rightCoverage.score - leftCoverage.score;
  // A clearly more complete timeline should win over a provider's configured
  // preference. Small score differences still defer to the user's provider order.
  if (Math.abs(coverageDifference) >= 0.12) return coverageDifference;
  const leftProviderRank = lyricsProviderOrderRank(left, providerOrder);
  const rightProviderRank = lyricsProviderOrderRank(right, providerOrder);
  const providerOrderPriority = leftProviderRank === rightProviderRank
    || leftProviderRank === Number.MAX_SAFE_INTEGER && rightProviderRank === Number.MAX_SAFE_INTEGER
    ? 0
    : leftProviderRank - rightProviderRank;
  if (providerOrderPriority) return providerOrderPriority;
  const appleMusicTtmlPriority = Number(isAppleMusicTtml(right)) - Number(isAppleMusicTtml(left));
  if (appleMusicTtmlPriority) return appleMusicTtmlPriority;
  const formatPriority = qualityForLyrics(right) - qualityForLyrics(left);
  return formatPriority
    || coverageDifference
    || providerPriorityForLyrics(right) - providerPriorityForLyrics(left);
};

export const lyricsCandidateSignature = (track: Track) => {
  const lyricText = track.lyricsTtml
    ? xmlText(track.lyricsTtml)
    : track.syncedLyrics
      ? track.syncedLyrics.split(/\r?\n/)
        .filter((line) => !/^\s*(?:\[(?:ar|al|ti|au|by|re|ve|length|offset|kana|la|id):[^\]]*\]\s*)+$/i.test(line))
        .join('\n')
      : track.plainLyrics
        || track.lyrics?.map((line) => [line.text, ...(line.background ?? []).map((voice) => voice.text)]).flat().filter(Boolean).join('\n')
        || '';
  const normalizedText = normalizeTrackText(lyricText
    .replace(/\[\d{1,3}:\d{2}(?:[.:]\d{1,3})?\]/g, ' ')
    .replace(/^\[bg:\s*/gim, ' '));
  if (!normalizedText) return '';
  const timeKey = (time: number | null | undefined) => typeof time === 'number' && Number.isFinite(time)
    ? String(Math.round(time / 100))
    : '-';
  const timeline = (track.lyrics ?? []).map((line) => [
    normalizeTrackText(line.text),
    timeKey(line.timeMs),
    timeKey(line.endTimeMs),
    ...(line.words ?? []).map((word) => `${normalizeTrackText(word.text)}@${timeKey(word.startTimeMs)}-${timeKey(word.endTimeMs)}`),
    ...(line.background ?? []).map((voice) => `${normalizeTrackText(voice.text)}@${timeKey(voice.timeMs)}-${timeKey(voice.endTimeMs)}:${(voice.words ?? []).map((word) => `${normalizeTrackText(word.text)}@${timeKey(word.startTimeMs)}-${timeKey(word.endTimeMs)}`).join(',')}`),
  ].join('|')).join('\n');
  const normalized = `${normalizedText}\u0000${timeline}`;

  let hash = 0x811c9dc5;
  for (let index = 0; index < normalized.length; index += 1) {
    hash = Math.imul(hash ^ normalized.charCodeAt(index), 0x01000193);
  }
  return `${normalized.length}:${(hash >>> 0).toString(16)}`;
};

const liriQoCandidateFromRecord = (track: Track, record: Record<string, unknown>): Track | null => {
  const source = 'LiriQo';
  const upstream = [record.upstreamProvider, record.lyricsSource, record.provider]
    .find((value): value is string => typeof value === 'string' && value.trim().length > 0);
  const attribution: LyricsAttribution = {
    provider: upstream && upstream !== source ? `${source} · ${upstream}` : source,
    providerUrl: providerAttribution(source).providerUrl,
  };

  const normalized = candidateFromPayload(track, record, source);
  if (normalized && qualityForLyrics(normalized) >= 4) {
    return { ...normalized, lyricsAttribution: attribution };
  }

  const timed = Array.isArray(record.timed) ? record.timed : [];
  const wordsByLine = asRecord(record.words);
  const lyrics: LyricLine[] = timed.flatMap((value): LyricLine[] => {
    const row = asRecord(value);
    if (!row) return [];
    const lineId = row.id;
    const separateWords = lineId !== undefined && wordsByLine
      ? wordsByLine[String(lineId)]
      : undefined;
    const rawWords = Array.isArray(row.words) ? row.words : Array.isArray(separateWords) ? separateWords : [];
    const words: LyricWord[] = rawWords.flatMap((value): LyricWord[] => {
      const word = asRecord(value);
      if (!word || typeof word.text !== 'string' || !word.text.trim()) return [];
      const start = typeof word.start === 'number' ? word.start : typeof word.start_ms === 'number' ? word.start_ms : null;
      const end = typeof word.end === 'number' ? word.end : typeof word.end_ms === 'number' ? word.end_ms : null;
      return [{ text: word.text, startTimeMs: start, endTimeMs: end }];
    });
    const start = typeof row.start === 'number' ? row.start : typeof row.start_ms === 'number' ? row.start_ms : null;
    const end = typeof row.end === 'number' ? row.end : typeof row.end_ms === 'number' ? row.end_ms : null;
    const text = typeof row.text === 'string' && row.text.trim()
      ? row.text.trim()
      : words.map((word) => word.text).join('').trim();
    const background = providerBackgroundVoices(row.background ?? row.secondary);
    if (!text && !background.length) return [];
    const wordStart = words.map((word) => word.startTimeMs).filter((time): time is number => time !== null);
    const wordEnd = words.map((word) => word.endTimeMs).filter((time): time is number => time !== null);
    return [{
      timeMs: start ?? (wordStart.length ? Math.min(...wordStart) : null),
      endTimeMs: end ?? (wordEnd.length ? Math.max(...wordEnd) : null),
      text,
      ...(words.length ? { words } : {}),
      ...(background.length ? { background } : {}),
    }];
  });

  if (lyrics.length) {
    const hasWordTiming = lyrics.some((line) => line.words?.some((word) => word.startTimeMs !== null || word.endTimeMs !== null));
    const hasBackgroundVocals = lyrics.some((line) => line.background?.length);
    const hasLineTiming = lyrics.some((line) => line.timeMs !== null);
    const lyricsFormat: LyricsFormat = hasBackgroundVocals ? 'ttml' : hasWordTiming ? 'word' : hasLineTiming ? 'line' : 'plain';
    const syncedLyrics = hasLineTiming ? lrcFromLyricLines(lyrics) : undefined;
    const plainLyrics = syncedLyrics ? undefined : lyrics.map((line) => line.text).join('\n');
    return {
      ...track,
      lyrics,
      syncedLyrics,
      plainLyrics,
      lyricsFormat,
      lyricsTtml: lyricsFormat === 'word' || lyricsFormat === 'ttml' ? serializeTtmlLyrics(lyrics) : undefined,
      lyricsAvailable: true,
      hasSyncedLyrics: Boolean(syncedLyrics),
      hasPlainLyrics: Boolean(plainLyrics),
      lyricsSource: source,
      lyricsAttribution: attribution,
    };
  }

  if (normalized) return { ...normalized, lyricsAttribution: attribution };

  const plain = typeof record.plain === 'string' ? record.plain.trim() : '';
  return plain ? {
    ...track,
    plainLyrics: plain,
    lyrics: parseLyrics(undefined, plain),
    lyricsFormat: 'plain',
    lyricsAvailable: true,
    hasSyncedLyrics: false,
    hasPlainLyrics: true,
    lyricsSource: source,
    lyricsAttribution: attribution,
  } : null;
};

const searchLiriQoForTrack = async (track: Track, onIssue: (message: string) => void) => {
  if (!track.title.trim() || !track.artist.trim()) return [] as Track[];
  const params = new URLSearchParams({ title: track.title.trim(), artist: track.artist.trim(), full: '1' });
  if (track.album.trim()) params.set('album', track.album.trim());
  const duration = durationSecondsForTrack(track);
  if (duration && duration > 0 && duration <= 3600) params.set('duration', String(Math.round(duration)));

  const payload = await fetchProviderJson(
    'LiriQo',
    `https://api.liriqo-alfarrizi.my.id/v1/lyrics?${params.toString()}`,
    500,
    { 'User-Agent': 'Musiqapp/2.0.1 (+https://github.com/egokam/MusicLocal)' },
    [404],
    30_000,
  );
  if (!payload) return [] as Track[];
  if (typeof payload.error === 'string' && payload.error.trim()) {
    onIssue(`LiriQo: ${payload.error.trim()}`);
    return [] as Track[];
  }
  if (payload.partial === true) onIssue('LiriQo returned a partial provider result.');

  const records = [
    asRecord(payload.primary),
    ...(Array.isArray(payload.tracks) ? payload.tracks.map(asRecord) : []),
  ].filter((record): record is Record<string, unknown> => Boolean(record));
  const seen = new Set<string>();
  const candidates: Track[] = [];
  for (const record of records) {
    const candidate = liriQoCandidateFromRecord(track, record);
    if (!candidate) continue;
    const signature = `${candidate.lyricsAttribution?.provider ?? ''}|${candidate.lyricsFormat}|${candidate.lyricsTtml ?? candidate.syncedLyrics ?? candidate.plainLyrics ?? ''}`;
    if (seen.has(signature)) continue;
    seen.add(signature);
    candidates.push(candidate);
  }
  return candidates;
};

const searchLrclibForTrack = async (track: Track, onIssue: (message: string) => void) => {
  if (!track.title.trim() || !track.artist.trim()) return null;
  const params = new URLSearchParams({ track_name: track.title.trim(), artist_name: track.artist.trim() });
  if (track.album.trim()) params.set('album_name', track.album.trim());
  const duration = durationSecondsForTrack(track);
  if (duration && duration > 0 && duration <= 3600) params.set('duration', String(Math.round(duration)));
  const candidates: Track[] = [];
  const headers = { 'X-User-Agent': 'Musiqapp/2.0.1 (+https://github.com/egokam/MusicLocal)' };
  const addRecord = (record: Record<string, unknown> | null) => {
    if (!record) return;
    const candidate = candidateFromPayload(track, record, 'LRCLIB');
    if (candidate) candidates.push(candidate);
    else {
      const plainLyrics = typeof record.plainLyrics === 'string' ? record.plainLyrics.trim() : '';
      if (plainLyrics) candidates.push({
        ...track,
        plainLyrics,
        lyrics: parseLyrics(undefined, plainLyrics),
        lyricsFormat: 'plain',
        lyricsAvailable: true,
        hasSyncedLyrics: false,
        hasPlainLyrics: true,
        lyricsSource: 'LRCLIB',
        lyricsAttribution: providerAttribution('LRCLIB'),
      });
    }
  };

  try {
    const exactResponse = await fetchLyricsProvider('LRCLIB', `https://lrclib.net/api/get?${params.toString()}`, 500, headers);
    if (exactResponse.status !== 404) {
      if (!exactResponse.ok) throw new Error(`LRCLIB returned HTTP ${exactResponse.status}.`);
      addRecord(asRecord(await exactResponse.json()));
    }
  } catch (error) {
    // Still try the broader search endpoint if the exact lookup is unavailable.
    onIssue(error instanceof Error ? error.message : 'LRCLIB exact lookup could not be completed.');
  }

  // Search can reveal alternate releases that the exact endpoint did not
  // return, including richer Lyricsfile/word-timed results.
  const searchParams = new URLSearchParams({ q: `${track.title.trim()} ${track.artist.trim()}` });
  try {
    const searchResponse = await fetchLyricsProvider('LRCLIB', `https://lrclib.net/api/search?${searchParams.toString()}`, 500, headers);
    if (searchResponse.status === 404) return candidates;
    if (!searchResponse.ok) throw new Error(`LRCLIB search returned HTTP ${searchResponse.status}.`);
    const searchResults = await searchResponse.json();
    if (!Array.isArray(searchResults)) throw new Error('LRCLIB search returned an unexpected response.');
    const matchingResults = searchResults.map(asRecord).filter((record): record is Record<string, unknown> => {
      if (!record) return false;
      const title = typeof record.trackName === 'string' ? record.trackName : typeof record.track_name === 'string' ? record.track_name : '';
      const artist = typeof record.artistName === 'string' ? record.artistName : typeof record.artist_name === 'string' ? record.artist_name : '';
      const actualDuration = typeof record.duration === 'number' ? record.duration : undefined;
      return trackTextMatches(title, track.title)
        && trackTextMatches(artist, track.artist)
        && (!duration || !actualDuration || Math.abs(duration - actualDuration) <= 5);
    });
    matchingResults.sort((left, right) => {
      const distance = (record: Record<string, unknown>) => typeof record.duration === 'number' && duration
        ? Math.abs(record.duration - duration)
        : Number.MAX_SAFE_INTEGER;
      return distance(left) - distance(right);
    });
    matchingResults.forEach(addRecord);
  } catch (error) {
    onIssue(error instanceof Error ? error.message : 'LRCLIB search could not be completed.');
  }
  return candidates;
};

const betterLyricsParams = (track: Track) => {
  const params = new URLSearchParams();
  const duration = durationSecondsForTrack(track);
  params.set('s', track.title.trim());
  params.set('a', track.artist.trim());
  params.set('al', track.album.trim());
  params.set('d', String(Math.round(duration ?? 0)));
  return params;
};

const searchKugouForTrack = async (track: Track, onIssue: (message: string) => void) => {
  if (!track.title.trim() || !track.artist.trim()) return null;
  try {
    const record = await fetchProviderJson(
      'Kugou',
      `https://api.betterlyrics.org/kugou/getLyrics?${betterLyricsParams(track).toString()}`,
      700,
      { 'User-Agent': 'Musiqapp/2.0.1 (+https://github.com/egokam/MusicLocal)' },
    );
    return record ? candidateFromPayload(track, record, 'Kugou') : null;
  } catch (error) {
    onIssue(error instanceof Error ? error.message : 'Kugou lyrics could not be reached.');
    return null;
  }
};

const searchUnisonForTrack = async (track: Track, onIssue: (message: string) => void) => {
  if (!track.title.trim() || !track.artist.trim()) return null;
  const params = new URLSearchParams({ song: track.title.trim(), artist: track.artist.trim() });
  const duration = durationSecondsForTrack(track);
  if (duration) params.set('duration', String(Math.round(duration)));
  try {
    const payload = await fetchProviderJson('Unison', `https://unison.betterlyrics.org/lyrics?${params.toString()}`, 700);
    return payload ? candidateFromPayload(track, payload, 'Unison') : null;
  } catch (error) {
    onIssue(error instanceof Error ? error.message : 'Unison lyrics could not be reached.');
    return null;
  }
};

const searchSubsonicForTrack = async (
  track: Track,
  connection: { serverUrl?: string; username?: string; password?: string } | undefined,
  onIssue: (message: string) => void,
) => {
  const base = lyricsProviderServerUrl(connection?.serverUrl);
  if (!base || !connection?.username || !connection.password) {
    onIssue('Connect a secure Subsonic server in Providers to search this source.');
    return null;
  }
  const params = new URLSearchParams({ u: connection.username, p: connection.password, v: '1.16.1', c: 'Musiqapp', f: 'json', artist: track.artist, title: track.title });
  try {
    const response = await fetchProviderJson('Subsonic', `${base}/rest/getLyrics.view?${params.toString()}`, 700);
    const envelope = asRecord(response?.['subsonic-response']);
    const sheet = asRecord(envelope?.lyrics);
    const text = typeof sheet?.value === 'string' ? sheet.value : '';
    return text ? candidateFromPayload(track, { lyrics: text }, 'Subsonic') : null;
  } catch (error) {
    onIssue(error instanceof Error ? error.message : 'Subsonic lyrics could not be reached.');
    return null;
  }
};

const searchJellyfinForTrack = async (
  track: Track,
  connection: { serverUrl?: string; token?: string } | undefined,
  onIssue: (message: string) => void,
) => {
  const base = lyricsProviderServerUrl(connection?.serverUrl);
  if (!base || !connection?.token) {
    onIssue('Connect a Jellyfin server in Providers to search this source.');
    return null;
  }
  const params = new URLSearchParams({ SearchTerm: track.title, IncludeItemTypes: 'Audio', Recursive: 'true', Fields: 'Artists,RunTimeTicks', Limit: '50' });
  const headers = { 'X-Emby-Token': connection.token };
  try {
    const payload = await fetchProviderJson('Jellyfin', `${base}/Items?${params.toString()}`, 700, headers);
    const items = Array.isArray(payload?.Items) ? payload.Items.map(asRecord).filter((item): item is Record<string, unknown> => Boolean(item)) : [];
    const duration = durationSecondsForTrack(track);
    const matches = items.filter((item) => {
      const title = typeof item.Name === 'string' ? item.Name : '';
      const artists = Array.isArray(item.Artists) ? item.Artists.filter((artist): artist is string => typeof artist === 'string').join(', ') : typeof item.AlbumArtist === 'string' ? item.AlbumArtist : '';
      const runtime = typeof item.RunTimeTicks === 'number' ? item.RunTimeTicks / 10_000_000 : undefined;
      return trackTextMatches(title, track.title)
        && trackTextMatches(artists, track.artist)
        && (!duration || !runtime || Math.abs(duration - runtime) <= 5);
    });
    matches.sort((left, right) => {
      const distance = (item: Record<string, unknown>) => typeof item.RunTimeTicks === 'number' && duration
        ? Math.abs(item.RunTimeTicks / 10_000_000 - duration)
        : Number.MAX_SAFE_INTEGER;
      return distance(left) - distance(right);
    });
    const candidates: Track[] = [];
    const seenItemIds = new Set<string>();
    for (const match of matches) {
      if (typeof match.Id !== 'string' || seenItemIds.has(match.Id)) continue;
      seenItemIds.add(match.Id);
      const lyrics = await fetchProviderJson('Jellyfin', `${base}/Audio/${encodeURIComponent(match.Id)}/Lyrics`, 700, headers);
      const entries = Array.isArray(lyrics?.Lyrics) ? lyrics.Lyrics.map(asRecord).filter(Boolean) : [];
      const lines = entries.flatMap((entry) => {
        if (!entry || typeof entry.Text !== 'string' || !entry.Text.trim()) return [];
        const start = typeof entry.Start === 'number' ? entry.Start : typeof entry.StartTicks === 'number' ? entry.StartTicks / 10_000 : null;
        const end = typeof entry.End === 'number' ? entry.End : null;
        return [{ text: entry.Text, start, end }];
      });
      const candidate = lines.length ? candidateFromPayload(track, { lines }, 'Jellyfin') : null;
      if (candidate) candidates.push(candidate);
    }
    return candidates;
  } catch (error) {
    onIssue(error instanceof Error ? error.message : 'Jellyfin lyrics could not be reached.');
    return null;
  }
};

const searchPlexForTrack = async (
  track: Track,
  connection: { serverUrl?: string; token?: string } | undefined,
  onIssue: (message: string) => void,
) => {
  const base = lyricsProviderServerUrl(connection?.serverUrl);
  if (!base || !connection?.token) {
    onIssue('Connect a secure Plex server in Providers to search this source.');
    return null;
  }
  const params = new URLSearchParams({ query: track.title, type: '10' });
  const headers = { 'X-Plex-Token': connection.token, Accept: 'application/json' };
  try {
    const payload = await fetchProviderJson('Plex', `${base}/library/search?${params.toString()}`, 700, headers);
    const container = asRecord(payload?.MediaContainer);
    const metadata = Array.isArray(container?.Metadata) ? container.Metadata.map(asRecord).filter((item): item is Record<string, unknown> => Boolean(item)) : [];
    const duration = durationSecondsForTrack(track);
    const matches = metadata.filter((item) => {
      const itemDuration = typeof item.duration === 'number' ? item.duration / 1000 : undefined;
      return trackTextMatches(String(item.title ?? ''), track.title)
        && trackTextMatches(String(item.grandparentTitle ?? item.parentTitle ?? ''), track.artist)
        && (!duration || !itemDuration || Math.abs(duration - itemDuration) <= 5);
    });
    matches.sort((left, right) => {
      const distance = (item: Record<string, unknown>) => typeof item.duration === 'number' && duration
        ? Math.abs(item.duration / 1000 - duration)
        : Number.MAX_SAFE_INTEGER;
      return distance(left) - distance(right);
    });
    const candidates: Track[] = [];
    const seenRatingKeys = new Set<string>();
    for (const match of matches) {
      if (typeof match.ratingKey !== 'string' && typeof match.ratingKey !== 'number') continue;
      const ratingKey = String(match.ratingKey);
      if (seenRatingKeys.has(ratingKey)) continue;
      seenRatingKeys.add(ratingKey);
      const lyrics = await fetchProviderText('Plex', `${base}/library/metadata/${encodeURIComponent(ratingKey)}/lyrics`, 700, headers);
      if (!lyrics) continue;
      const candidate = candidateFromLrc(track, lyrics, 'Plex') ?? candidateFromPayload(track, { lyrics }, 'Plex');
      if (candidate) candidates.push(candidate);
    }
    return candidates;
  } catch (error) {
    onIssue(error instanceof Error ? error.message : 'Plex lyrics could not be reached.');
    return null;
  }
};

const searchSpotifyForTrack = async (
  track: Track,
  accessToken: string | undefined,
  onIssue: (message: string) => void,
) => {
  if (!accessToken) {
    onIssue('Add a Spotify access token in Providers to search this source.');
    return null;
  }
  try {
    const query = new URLSearchParams({ q: `track:${track.title} artist:${track.artist}`, type: 'track', limit: '50' });
    const search = await fetchProviderJson('Spotify', `https://api.spotify.com/v1/search?${query.toString()}`, 700, { Authorization: `Bearer ${accessToken}` });
    const trackPage = asRecord(search?.tracks);
    const items = Array.isArray(trackPage?.items) ? trackPage.items.map(asRecord).filter((item): item is Record<string, unknown> => Boolean(item)) : [];
    const duration = durationSecondsForTrack(track);
    const matches = items.filter((item) => {
      const title = typeof item.name === 'string' ? item.name : '';
      const artists = Array.isArray(item.artists) ? item.artists.map(asRecord).filter(Boolean).map((artist) => String(artist?.name ?? '')).join(', ') : '';
      const itemDuration = typeof item.duration_ms === 'number' ? item.duration_ms / 1000 : undefined;
      return trackTextMatches(title, track.title)
        && trackTextMatches(artists, track.artist)
        && (!duration || !itemDuration || Math.abs(duration - itemDuration) <= 5);
    });
    matches.sort((left, right) => {
      const distance = (item: Record<string, unknown>) => typeof item.duration_ms === 'number' && duration
        ? Math.abs(item.duration_ms / 1000 - duration)
        : Number.MAX_SAFE_INTEGER;
      return distance(left) - distance(right);
    });
    const candidates: Track[] = [];
    const seenTrackIds = new Set<string>();
    for (const match of matches) {
      if (typeof match.id !== 'string' || seenTrackIds.has(match.id)) continue;
      seenTrackIds.add(match.id);
      const payload = await fetchProviderJson('Spotify', `https://spclient.wg.spotify.com/color-lyrics/v2/track/${encodeURIComponent(match.id)}?format=json&market=from_token`, 700, {
        Authorization: `Bearer ${accessToken}`,
        'App-Platform': 'WebPlayer',
      });
      const lyrics = asRecord(payload?.lyrics);
      const lines = Array.isArray(lyrics?.lines) ? lyrics.lines.map(asRecord).filter((line): line is Record<string, unknown> => Boolean(line)) : [];
      const syncType = String(lyrics?.syncType ?? '').toUpperCase();
      if (syncType === 'UNSYNCED') {
        const text = lines.map((line) => typeof line.words === 'string' ? line.words.trim() : '').filter(Boolean).join('\n');
        const plain = text ? candidateFromPayload(track, { plain: text }, 'Spotify') : null;
        if (plain) candidates.push(plain);
        continue;
      }
      const parsedLines: LyricLine[] = lines.flatMap((line) => {
        const text = typeof line.words === 'string' ? line.words.trim() : '';
        const startMs = Number(line.startTimeMs);
        const endValue = Number(line.endTimeMs);
        if (!text || !Number.isFinite(startMs)) return [];
        const syllables = Array.isArray(line.syllables) ? line.syllables.map(asRecord).filter((item): item is Record<string, unknown> => Boolean(item)) : [];
        const words: LyricWord[] = syllables.flatMap((syllable) => {
          const word = typeof syllable.text === 'string' ? syllable.text : '';
          const start = Number(syllable.startTimeMs);
          const wordDuration = Number(syllable.durationMs);
          return word && Number.isFinite(start) ? [{ text: word, startTimeMs: start, endTimeMs: Number.isFinite(wordDuration) ? start + wordDuration : null }] : [];
        });
        const background = providerBackgroundVoices(line.background ?? line.secondary);
        return [{
          timeMs: startMs,
          endTimeMs: Number.isFinite(endValue) ? endValue : null,
          text,
          ...(words.length ? { words } : {}),
          ...(background.length ? { background } : {}),
        }];
      });
      if (!parsedLines.length) continue;
      const worded = parsedLines.some((line) => line.words?.length);
      const hasBackgroundVocals = parsedLines.some((line) => line.background?.length);
      candidates.push({
        ...track,
        lyrics: parsedLines,
        syncedLyrics: lrcFromLyricLines(parsedLines) || undefined,
        lyricsFormat: hasBackgroundVocals ? 'ttml' as const : worded ? 'word' as const : 'line' as const,
        lyricsTtml: worded || hasBackgroundVocals ? serializeTtmlLyrics(parsedLines) : undefined,
        lyricsAvailable: true,
        hasSyncedLyrics: true,
        lyricsSource: 'Spotify',
        lyricsAttribution: providerAttribution('Spotify'),
      });
    }
    return candidates;
  } catch (error) {
    onIssue(error instanceof Error ? error.message : 'Spotify lyrics could not be reached.');
    return null;
  }
};

const parseNetEaseYrc = (track: Track, value: string): Track | null => {
  const lyrics: LyricLine[] = value.split(/\r?\n/).flatMap((rawLine): LyricLine[] => {
    const header = rawLine.match(/^\[(\d+),(\d+)\]/);
    if (!header) return [];
    const startMs = Number(header[1]);
    const endMs = startMs + Number(header[2]);
    const body = rawLine.slice(header[0].length);
    const words: LyricWord[] = [];
    let cursor = 0;
    for (const token of body.matchAll(/\((\d+),(\d+),\d+\)/g)) {
      const tokenIndex = token.index ?? 0;
      const prefix = body.slice(cursor, tokenIndex);
      if (prefix) words.push({ text: prefix, startTimeMs: null, endTimeMs: null });
      const spokenStart = tokenIndex + token[0].length;
      const nextToken = body.indexOf('(', spokenStart);
      const text = body.slice(spokenStart, nextToken < 0 ? body.length : nextToken);
      if (text) words.push({ text, startTimeMs: Number(token[1]), endTimeMs: Number(token[1]) + Number(token[2]) });
      cursor = nextToken < 0 ? body.length : nextToken;
      if (nextToken < 0) break;
    }
    if (cursor < body.length) words.push({ text: body.slice(cursor), startTimeMs: null, endTimeMs: null });
    const text = words.map((word) => word.text).join('').trim();
    if (!text) return [];
    return [{ timeMs: startMs, endTimeMs: endMs, text, words: words.filter((word) => word.startTimeMs !== null) }];
  });
  if (!lyrics.length) return null;
  return {
    ...track,
    lyrics,
    syncedLyrics: lrcFromLyricLines(lyrics) || undefined,
    lyricsFormat: 'word',
    lyricsTtml: serializeTtmlLyrics(lyrics),
    lyricsAvailable: true,
    hasSyncedLyrics: true,
    lyricsSource: 'NetEase',
    lyricsAttribution: providerAttribution('NetEase'),
  };
};

const searchNetEaseForTrack = async (track: Track, onIssue: (message: string) => void) => {
  if (!track.title.trim() || !track.artist.trim()) return [] as Track[];
  const searchParams = new URLSearchParams({ s: `${track.title.trim()} ${track.artist.trim()}`, type: '1', limit: '50' });
  const headers = { 'User-Agent': 'Musiqapp/2.0.1 (+https://github.com/egokam/MusicLocal)', Referer: 'https://music.163.com' };
  try {
    const search = await fetchProviderJson('NetEase', `https://music.163.com/api/search/get?${searchParams.toString()}`, 700, headers);
    const result = asRecord(search?.result);
    const songs = Array.isArray(result?.songs) ? result.songs.map(asRecord).filter((song): song is Record<string, unknown> => Boolean(song)) : [];
    const duration = durationSecondsForTrack(track);
    const matches = songs.filter((song) => {
      const title = typeof song.name === 'string' ? song.name : '';
      const artists = Array.isArray(song.artists) ? song.artists.map(asRecord).filter(Boolean).map((artist) => typeof artist?.name === 'string' ? artist.name : '').join(', ') : '';
      const songDuration = typeof song.duration === 'number' ? song.duration / 1000 : undefined;
      return trackTextMatches(title, track.title)
        && trackTextMatches(artists, track.artist)
        && (!duration || !songDuration || Math.abs(duration - songDuration) <= 5);
    });
    const candidates: Track[] = [];
    const seenSongIds = new Set<string>();
    for (const song of matches) {
      if (typeof song.id !== 'number' && typeof song.id !== 'string') continue;
      const songId = String(song.id);
      if (seenSongIds.has(songId)) continue;
      seenSongIds.add(songId);
      const params = new URLSearchParams({ id: songId, cp: 'false', lv: '0', tv: '0', rv: '0', kv: '0', yv: '0', ytv: '0', yrv: '0' });
      const sheet = await fetchProviderJson('NetEase', `https://music.163.com/api/song/lyric/v1?${params.toString()}`, 700, headers);
      const lrc = asRecord(sheet?.lrc);
      const yrc = asRecord(sheet?.yrc);
      const yrcLyrics = typeof yrc?.lyric === 'string' ? parseNetEaseYrc(track, yrc.lyric) : null;
      const lrcLyrics = typeof lrc?.lyric === 'string' ? candidateFromLrc(track, lrc.lyric, 'NetEase') : null;
      if (yrcLyrics) candidates.push(yrcLyrics);
      if (lrcLyrics) candidates.push(lrcLyrics);
    }
    return candidates;
  } catch (error) {
    onIssue(error instanceof Error ? error.message : 'NetEase lyrics could not be reached.');
    return [] as Track[];
  }
};

const isrcJsonUrl = (value: unknown) => {
  if (typeof value !== 'string') return null;
  try {
    const url = new URL(value);
    return url.protocol === 'https:' && ['lrc.red', 'www.lrc.red'].includes(url.hostname.toLowerCase()) ? url.toString() : null;
  } catch {
    return null;
  }
};

const searchLrcRedForTrack = async (track: Track, onIssue: (message: string) => void) => {
  if (!track.title.trim() || !track.artist.trim()) return [] as Track[];
  const query = new URLSearchParams({ q: `${track.title.trim()} ${track.artist.trim()}` });
  const headers = {
    'User-Agent': 'Musiqapp/2.0.1 (+https://github.com/egokam/MusicLocal)',
    'X-Client-ID': 'Musiqapp/2.0.1 (https://github.com/egokam/MusicLocal/issues)',
  };
  const hits: Record<string, unknown>[] = [];
  let after: string | undefined;
  const cursors = new Set<string>();
  do {
    const params = new URLSearchParams(query);
    if (after) params.set('after', after);
    const page = await fetchProviderJson('lrc.red', `https://lrc.red/search.json?${params.toString()}`, 1_000, headers);
    if (!page || !Array.isArray(page.hits)) break;
    hits.push(...page.hits.map(asRecord).filter((value): value is Record<string, unknown> => Boolean(value)));
    after = typeof page.next === 'string' && page.next ? page.next : undefined;
    if (after && cursors.has(after)) break;
    if (after) cursors.add(after);
  } while (after);

  const duration = durationSecondsForTrack(track);
  const matches = hits
    .filter((hit) => {
      if (typeof hit.title !== 'string' || !trackTextMatches(hit.title, track.title)) return false;
      if (typeof hit.artist !== 'string' || !trackTextMatches(hit.artist, track.artist)) return false;
      const recordDuration = typeof hit.duration === 'number' ? hit.duration : undefined;
      return !duration || !recordDuration || Math.abs(duration - recordDuration) <= 5;
    })
    .sort((left, right) => {
      const distance = (hit: Record<string, unknown>) => duration && typeof hit.duration === 'number'
        ? Math.abs(duration - hit.duration)
        : Number.MAX_SAFE_INTEGER;
      return distance(left) - distance(right);
    });

  const candidates: Track[] = [];
  const seenIsrcs = new Set<string>();
  for (const hit of matches) {
    const isrc = typeof hit.isrc === 'string' ? hit.isrc.trim() : '';
    if (!isrc || seenIsrcs.has(isrc)) continue;
    seenIsrcs.add(isrc);
    let record: Record<string, unknown> | null;
    try {
      record = await fetchProviderJson('lrc.red', `https://lrc.red/s/${encodeURIComponent(isrc)}.json`, 1_000, headers);
    } catch (error) {
      onIssue(error instanceof Error ? error.message : 'lrc.red could not be reached.');
      continue;
    }
    if (!record) continue;
    const files = asRecord(record.files) ?? {};
    const ttmlUrl = isrcJsonUrl(files.ttml);
    if (ttmlUrl) {
      let ttml: string | null;
      try {
        ttml = await fetchProviderText('lrc.red', ttmlUrl, 1_000, headers);
      } catch (error) {
        onIssue(error instanceof Error ? error.message : 'lrc.red TTML could not be reached.');
        ttml = null;
      }
      const parsed = ttml ? parseTtmlLyrics(ttml) : [];
      const syncedLyrics = lrcFromLyricLines(parsed);
      if (ttml && parsed.length && syncedLyrics) {
        candidates.push({
          ...track,
          lyrics: parsed,
          syncedLyrics,
          lyricsFormat: 'ttml',
          lyricsTtml: ttml,
          lyricsAvailable: true,
          hasSyncedLyrics: true,
          lyricsSource: 'lrc.red',
          lyricsAttribution: providerAttribution('lrc.red'),
        });
      }
    }
    const lrcUrl = isrcJsonUrl(files.lrc);
    if (lrcUrl) {
      let lrc: string | null;
      try {
        lrc = await fetchProviderText('lrc.red', lrcUrl, 1_000, headers);
      } catch (error) {
        onIssue(error instanceof Error ? error.message : 'lrc.red LRC could not be reached.');
        lrc = null;
      }
      const candidate = lrc ? candidateFromLrc(track, lrc, 'lrc.red') : null;
      if (candidate) candidates.push(candidate);
    }
    const lyricsFileUrl = isrcJsonUrl(files.lyricsfile);
    if (lyricsFileUrl) {
      let lyricsFile: string | null;
      try {
        lyricsFile = await fetchProviderText('lrc.red', lyricsFileUrl, 1_000, headers);
      } catch (error) {
        onIssue(error instanceof Error ? error.message : 'lrc.red Lyricsfile could not be reached.');
        lyricsFile = null;
      }
      const candidate = lyricsFile
        ? candidateFromPayload(track, { lyricsfile: lyricsFile }, 'lrc.red')
        : null;
      if (candidate) candidates.push(candidate);
    }
  }
  return candidates;
};

const trackHasBackgroundVocals = (track: Track) => Boolean(
  track.lyrics?.some((line) => line.background?.some((voice) => voice.text.trim()))
  || /\brole\s*=\s*["']x-bg["']/i.test(track.lyricsTtml ?? '')
  || /\[bg:/i.test(track.syncedLyrics ?? ''),
);

function searchLyricsForChecker(
  track: Track,
  excludedCandidateSignatures?: string[],
  preferBackgroundVocals?: boolean,
  requireSyncedLyrics?: boolean,
  includeLocalFiles?: boolean,
  includeAllCandidates?: false,
): Promise<Track>;
function searchLyricsForChecker(
  track: Track,
  excludedCandidateSignatures: string[] | undefined,
  preferBackgroundVocals: boolean | undefined,
  requireSyncedLyrics: boolean | undefined,
  includeLocalFiles: boolean | undefined,
  includeAllCandidates: true,
): Promise<Track[]>;
async function searchLyricsForChecker(
  track: Track,
  excludedCandidateSignatures: string[] = [],
  preferBackgroundVocals = false,
  requireSyncedLyrics = false,
  includeLocalFiles = true,
  includeAllCandidates = false,
): Promise<Track | Track[]> {
  const candidates: Track[] = [];
  const searchedProviders: string[] = [];
  const issues: string[] = [];
  const providersWithoutCandidates: string[] = [];
  const preferences = await LyricsProviderSettingsService.get();
  const addIssue = (provider: string, message: string) => {
    issues.push(`${provider}: ${message}`);
  };

  const attempt = async (provider: string, search: () => Promise<Track | Track[] | null>) => {
    searchedProviders.push(provider);
    try {
      const result = await search();
      const found = Array.isArray(result) ? result : result ? [result] : [];
      candidates.push(...found);
      if (found.length === 0) providersWithoutCandidates.push(provider);
    } catch (error) {
      addIssue(provider, error instanceof Error ? error.message : 'The request failed.');
    }
  };

  // Query independent providers together, then compare every returned result.
  // This keeps TTML-first selection without making the user wait for the sum of
  // each provider's response time.
  const searches: Promise<void>[] = [];
  if (includeLocalFiles && preferences.enabled['local-files']) searches.push(attempt('Local files', async () => {
    const local = await resolveLocalLyrics(withoutLegacyApiLyrics(track));
    return hasRenderableLyrics(local) ? local : null;
  }));
  if (preferences.enabled['youtube-music']) searches.push(attempt('YouTube Music', async () => {
    const found = await searchLiriQoForTrack(track, (message) => addIssue('YouTube Music', message));
    return found.flatMap((candidate) => {
      const upstream = candidate.lyricsAttribution?.provider.match(/(?:·|\bvia\b)\s*(.+)$/i)?.[1]?.trim();
      const isYouTubeMusic = /youtube\s*music/i.test(upstream ?? '');
      if (isYouTubeMusic) {
        return [{ ...candidate, lyricsSource: 'YouTube Music', lyricsAttribution: providerAttribution('YouTube Music') }];
      }
      return [];
    });
  }));
  if (preferences.enabled['lrc-red']) searches.push(attempt('lrc.red', () => searchLrcRedForTrack(track, (message) => addIssue('lrc.red', message))));
  if (preferences.enabled.lrclib) searches.push(attempt('LRCLIB', () => searchLrclibForTrack(track, (message) => addIssue('LRCLIB', message))));
  if (preferences.enabled.unison) searches.push(attempt('Unison', () => searchUnisonForTrack(track, (message) => addIssue('Unison', message))));
  if (preferences.enabled.kugou) searches.push(attempt('Kugou', () => searchKugouForTrack(track, (message) => addIssue('Kugou', message))));
  if (preferences.enabled.netease) searches.push(attempt('NetEase', () => searchNetEaseForTrack(track, (message) => addIssue('NetEase', message))));
  if (preferences.enabled.subsonic && isLyricsProviderConfigured('subsonic', preferences.connections)) searches.push(attempt('Subsonic', () => searchSubsonicForTrack(track, preferences.connections.subsonic, (message) => addIssue('Subsonic', message))));
  if (preferences.enabled.jellyfin && isLyricsProviderConfigured('jellyfin', preferences.connections)) searches.push(attempt('Jellyfin', () => searchJellyfinForTrack(track, preferences.connections.jellyfin, (message) => addIssue('Jellyfin', message))));
  if (preferences.enabled.plex && isLyricsProviderConfigured('plex', preferences.connections)) searches.push(attempt('Plex', () => searchPlexForTrack(track, preferences.connections.plex, (message) => addIssue('Plex', message))));
  if (preferences.enabled.spotify && isLyricsProviderConfigured('spotify', preferences.connections)) searches.push(attempt('Spotify', () => searchSpotifyForTrack(track, preferences.connections.spotify?.token, (message) => addIssue('Spotify', message))));
  await Promise.all(searches);

  const excluded = new Set(excludedCandidateSignatures);
  const candidateRows = candidates.map((candidate) => {
    const signature = lyricsCandidateSignature(candidate);
    return {
      candidate,
      signature,
      missingText: !signature,
      excluded: Boolean(signature && excluded.has(signature)),
      missingSync: requireSyncedLyrics && !lyricsCoverageFor(candidate, 0).isTimed,
    };
  });
  const availableCandidates = candidateRows
    .filter((row) => !row.missingText && !row.excluded && !row.missingSync)
    .reduce((unique, row) => {
      if (!unique.has(row.signature)) unique.set(row.signature, row.candidate);
      return unique;
    }, new Map<string, Track>());
  // Keep the completeness baseline across the full provider response, even on
  // retries where earlier results are excluded from selection.
  const referenceWordCount = Math.max(0, ...candidateRows.map((row) => lyricWordCount(row.candidate)));
  const rankedCandidates = [...availableCandidates.values()].map((candidate) => ({
    candidate,
    coverage: lyricsCoverageFor(candidate, referenceWordCount),
  }));
  rankedCandidates.sort((left, right) => {
    if (preferBackgroundVocals) {
      const backgroundDifference = Number(trackHasBackgroundVocals(right.candidate))
        - Number(trackHasBackgroundVocals(left.candidate));
      if (backgroundDifference !== 0) return backgroundDifference;
    }
    const comparison = compareLyricsCandidates(
      left.candidate,
      right.candidate,
      left.coverage,
      right.coverage,
      preferences.preferWordSynced,
      preferences.order,
    );
    if (comparison) return comparison;
    const sourceComparison = (left.candidate.lyricsAttribution?.provider ?? left.candidate.lyricsSource ?? '')
      .localeCompare(right.candidate.lyricsAttribution?.provider ?? right.candidate.lyricsSource ?? '');
    return sourceComparison || lyricsCandidateSignature(left.candidate).localeCompare(lyricsCandidateSignature(right.candidate));
  });
  const bestCandidate = rankedCandidates[0];
  const candidateDiagnostics: LyricsLookupDiagnostic[] = [
    ...candidateRows.map((row) => {
      const rankedIndex = rankedCandidates.findIndex((entry) => lyricsCandidateSignature(entry.candidate) === row.signature);
      const selected = bestCandidate !== undefined && lyricsCandidateSignature(bestCandidate.candidate) === row.signature;
      const provider = row.candidate.lyricsAttribution?.provider || row.candidate.lyricsSource || 'Unknown source';
      const coverage = lyricsCoverageFor(row.candidate, referenceWordCount);
      const reason = row.excluded
        ? 'This lyric version was already shown in this review.'
        : row.missingText
          ? 'The provider result did not contain usable lyric text.'
          : row.missingSync
          ? 'This result has no usable line or word timing.'
          : selected
            ? coverage.untimedLineCount > 2
              ? `Selected as the best available timed result, with ${coverage.untimedLineCount} untimed lines.`
              : 'Selected after comparing lyric timing, completeness, format, and provider priority.'
            : coverage.untimedLineCount > 2
              ? `Suggested after complete versions: ${coverage.untimedLineCount} lines have no usable timing.`
              : `Ranked ${rankedIndex + 1} of ${rankedCandidates.length}; a stronger candidate scored higher.`;
      return {
        provider,
        status: 'candidate' as const,
        detail: reason,
        ...(row.candidate.lyricsFormat ? { format: row.candidate.lyricsFormat } : {}),
        ...(coverage.firstLyricMs !== undefined ? { firstLyricMs: coverage.firstLyricMs } : {}),
        ...(coverage.lastLyricMs !== undefined ? { lastLyricMs: coverage.lastLyricMs } : {}),
        timedLineRatio: coverage.timedLineRatio,
        untimedLineCount: coverage.untimedLineCount,
        untimedLineRatio: coverage.untimedLineRatio,
        ...(coverage.timedWordRatio !== undefined ? { timedWordRatio: coverage.timedWordRatio } : {}),
        ...(coverage.timelineSpanRatio !== undefined ? { timelineSpanRatio: coverage.timelineSpanRatio } : {}),
        ...(coverage.timelineCoverageRatio !== undefined ? { timelineCoverageRatio: coverage.timelineCoverageRatio } : {}),
        ...(coverage.openingGapRatio !== undefined ? { openingGapRatio: coverage.openingGapRatio } : {}),
        textRatio: coverage.textRatio,
        hasBackgroundVocals: trackHasBackgroundVocals(row.candidate),
        selected,
      };
    }),
    ...issues.map((issue) => {
      const separator = issue.indexOf(':');
      return {
        provider: separator > 0 ? issue.slice(0, separator) : 'Lyrics provider',
        status: 'error' as const,
        detail: separator > 0 ? issue.slice(separator + 1).trim() : issue,
      };
    }),
    ...providersWithoutCandidates
      .filter((provider) => !issues.some((issue) => issue.startsWith(`${provider}:`)))
      .map((provider) => ({
        provider,
        status: 'no-result' as const,
        detail: 'No valid lyric candidate was returned for this track.',
      })),
  ];
  const candidateTracks = rankedCandidates.map(({ candidate, coverage }) => withLookupProviders({
    ...candidate,
    lyricsQualityWarning: lyricsCoverageWarning(coverage),
    lyricsLookupDiagnostics: candidateDiagnostics,
  }, searchedProviders, [...new Set(issues)]));
  let result: Track;
  if (bestCandidate) {
    if (includeAllCandidates) return candidateTracks;
    result = candidateTracks[0];
  } else if (excluded.size > 0) {
    result = {
      ...withoutLegacyApiLyrics(track),
      syncedLyrics: undefined,
      plainLyrics: undefined,
      lyrics: undefined,
      lyricsTtml: undefined,
      lyricsFormat: undefined,
      lyricsAvailable: false,
      hasSyncedLyrics: false,
      hasPlainLyrics: false,
      lyricsSource: undefined,
      lyricsAttribution: undefined,
      lyricsLookupDiagnostics: candidateDiagnostics,
    };
  } else {
    result = {
      ...withoutLegacyApiLyrics(track),
      syncedLyrics: undefined,
      plainLyrics: undefined,
      lyrics: undefined,
      lyricsTtml: undefined,
      lyricsFormat: undefined,
      lyricsAvailable: false,
      hasSyncedLyrics: false,
      hasPlainLyrics: false,
      lyricsSource: undefined,
      lyricsAttribution: undefined,
      lyricsLookupDiagnostics: candidateDiagnostics,
    };
  }
  const completedResult = withLookupProviders(result, searchedProviders, [...new Set(issues)]);
  return includeAllCandidates ? [completedResult] : completedResult;
}

export { parseLyrics };

export const MusicCatalogService = {
  async searchTracks(query = '', _page = 1): Promise<Track[]> {
    return (await localTracks()).filter((track) => matchesQuery(track, query));
  },

  async searchAllTracks(): Promise<Track[]> { return localTracks(); },

  async getFavoriteTracks(): Promise<Track[]> {
    return (await localTracks()).filter((track) => track.isFavorite);
  },

  async setFavorite(track: Track, isFavorite: boolean): Promise<void> {
    await OfflineMusicService.updateTrack({ ...track, isFavorite });
  },

  async getPlaylists(): Promise<PlaylistSummary[]> { return PlaylistStorageService.getPlaylists(); },
  async getPlaylistTracks(playlistId: string): Promise<Track[]> { return PlaylistStorageService.getPlaylistTracks(playlistId); },

  async createPlaylist(name: string): Promise<PlaylistSummary> {
    return { id: makePlaylistId(), name: name.trim() || 'New playlist', trackCount: 0 };
  },

  async uploadPlaylistCover(_playlistId: string, uri: string, _mimeType: string): Promise<string> { return uri; },
  // App.tsx owns the local playlist mutation so it can update its React state;
  // these methods only preserve the old remote-success contract.
  async addTrackToPlaylist(playlistId: string, track: Track): Promise<boolean> {
    const tracks = await PlaylistStorageService.getPlaylistTracks(playlistId);
    return !tracks.some((item) => item.id === track.id);
  },
  async removeTrackFromPlaylist(playlistId: string, track: Track): Promise<boolean> {
    const tracks = await PlaylistStorageService.getPlaylistTracks(playlistId);
    return tracks.some((item) => item.id === track.id);
  },
  async deletePlaylist(playlistId: string): Promise<void> { await PlaylistStorageService.deletePlaylist(playlistId); },

  async updateTrack(track: Track, changes: TrackEditChanges): Promise<Track> {
    const updated = mergeTrackChanges(track, changes);
    const artworkSelection = changes.artworkUri
      ? { uri: changes.artworkUri, mimeType: changes.artworkMimeType }
      : undefined;
    if (changes.lyrics === undefined) {
      return OfflineMusicService.updateTrack(updated, artworkSelection);
    }

    // Save the other track fields first while retaining the current lyric record.
    // If rewriting an MP3 fails, the previous lyrics stay intact in the library.
    const metadataOnlyTrack: Track = {
      ...updated,
      syncedLyrics: track.syncedLyrics,
      plainLyrics: track.plainLyrics,
      lyrics: track.lyrics,
      lyricsTtml: track.lyricsTtml,
      lyricsFormat: track.lyricsFormat,
      lyricsAvailable: track.lyricsAvailable,
      hasSyncedLyrics: track.hasSyncedLyrics,
      hasPlainLyrics: track.hasPlainLyrics,
      lyricsSource: track.lyricsSource,
      lyricsAttribution: track.lyricsAttribution,
    };
    const savedTrack = await OfflineMusicService.updateTrack(metadataOnlyTrack, artworkSelection);
    const lyricsText = changes.lyrics.trim();
    if (!lyricsText) return OfflineMusicService.clearEmbeddedLyrics(savedTrack);

    const lyricsTrack: Track = {
      ...savedTrack,
      syncedLyrics: updated.syncedLyrics,
      plainLyrics: updated.plainLyrics,
      lyrics: updated.lyrics,
      lyricsTtml: updated.lyricsTtml,
      lyricsFormat: updated.lyricsFormat,
      lyricsAvailable: true,
      hasSyncedLyrics: updated.hasSyncedLyrics,
      hasPlainLyrics: updated.hasPlainLyrics,
      lyricsSource: 'embedded_musiqapp',
      lyricsAttribution: undefined,
    };
    const format: 'ttml' | 'line' | 'plain' = updated.lyricsFormat === 'ttml' && updated.lyricsTtml
      ? 'ttml'
      : updated.hasSyncedLyrics ? 'line' : 'plain';
    const storedLyrics = format === 'ttml' ? updated.lyricsTtml!.trim() : lyricsText;
    const payload = { version: 1 as const, format, text: storedLyrics };
    const localUri = savedTrack.localUri ?? '';
    if (/\.mp3(?:$|[?#])/i.test(localUri)) {
      const embedded = await OfflineMusicService.embedLyricsInTrackAudio(lyricsTrack, payload);
      if (!embedded) throw new Error('Could not embed lyrics into this MP3. The saved lyrics were left unchanged.');
    }
    return OfflineMusicService.saveEmbeddedLyrics(lyricsTrack, storedLyrics);
  },

  async deleteTrack(track: Track): Promise<void> {
    await OfflineMusicService.removeDownloadedTracks([track.id]);
  },

  async getLyrics(track: Track, syncedOnly = false, forceOnline = false): Promise<Track> {
    const cleanTrack = withoutLegacyApiLyrics(track);
    const local = await resolveLocalLyrics(cleanTrack);
    // Embedded MP3 lyrics are authoritative for automatic playback/download
    // resolution, including plain-text embeds when a caller prefers synced text.
    // Replacements remain an explicit LRC Checker action.
    if (isEmbeddedLyricsSource(local.lyricsSource) && hasRenderableLyrics(local)) return local;
    if (
      !forceOnline
      && hasRenderableLyrics(local)
      && (!syncedOnly || Boolean(local.hasSyncedLyrics || local.syncedLyrics?.trim()))
    ) return local;

    // Playback and LRC Checker share the same provider settings, matching,
    // parsing, and candidate ranking. Keep a usable local result as fallback
    // when online sources are disabled or unavailable.
    const resolved = await searchLyricsForChecker(cleanTrack, [], false, syncedOnly, !forceOnline);
    if (
      hasRenderableLyrics(resolved)
      && (!syncedOnly || Boolean(resolved.hasSyncedLyrics || resolved.syncedLyrics?.trim()))
    ) return resolved;
    return local;
  },

  async getEmbeddedLyrics(track: Track): Promise<Track> {
    return resolveEmbeddedLyricsOnly(track);
  },

  async searchLyricsForChecker(
    track: Track,
    excludedCandidateSignatures: string[] = [],
    preferBackgroundVocals = false,
    requireSyncedLyrics = false,
  ): Promise<Track> {
    return searchLyricsForChecker(track, excludedCandidateSignatures, preferBackgroundVocals, requireSyncedLyrics);
  },

  async searchLyricsCandidatesForChecker(
    track: Track,
    excludedCandidateSignatures: string[] = [],
    preferBackgroundVocals = false,
    requireSyncedLyrics = false,
    includeLocalFiles = true,
  ): Promise<Track[]> {
    return searchLyricsForChecker(
      track,
      excludedCandidateSignatures,
      preferBackgroundVocals,
      requireSyncedLyrics,
      includeLocalFiles,
      true,
    );
  },

  async saveSyncedLyrics(track: Track, syncedLyrics: string): Promise<void> {
    await OfflineMusicService.saveSyncedLyrics(track, syncedLyrics);
  },

  async resolveMediaLink(url: string): Promise<MediaLinkMetadata> {
    const trimmed = url.trim();
    let source: URL;
    try {
      source = new URL(trimmed);
    } catch {
      throw new Error('Paste a valid Spotify or SoundCloud track link.');
    }
    if (source.protocol !== 'https:') throw new Error('Track links must use HTTPS.');

    const host = source.hostname.toLowerCase();
    const isSpotify = host === 'open.spotify.com' || host === 'spotify.link';
    const isSoundCloud = host === 'soundcloud.com' || host.endsWith('.soundcloud.com');
    if (!isSpotify && !isSoundCloud) {
      throw new Error('Paste a Spotify or SoundCloud track link to identify the song.');
    }
    if (isSpotify && host !== 'spotify.link' && !/^\/track\//.test(source.pathname)) {
      throw new Error('Paste a Spotify track link, not a playlist or album link.');
    }

    const provider: MediaLinkMetadata['provider'] = isSoundCloud ? 'SoundCloud' : 'Spotify';
    const spotifyEmbedHost = host === 'spotify.link' ? 'https://spotify.link/oembed' : 'https://open.spotify.com/oembed';
    const endpoint = new URL(isSoundCloud ? 'https://soundcloud.com/oembed' : spotifyEmbedHost);
    endpoint.searchParams.set('url', source.toString());
    if (isSoundCloud) {
      endpoint.searchParams.set('format', 'json');
      endpoint.searchParams.set('show_artwork', 'true');
    }

    const response = await fetch(endpoint.toString());
    if (!response.ok) {
      throw new Error(`Could not read this ${provider} track link (HTTP ${response.status}).`);
    }
    const result = await response.json() as {
      title?: string;
      author_name?: string;
      thumbnail_url?: string;
    };
    const title = result.title?.trim() ?? '';
    const artist = result.author_name?.trim() ?? '';
    if (!title) throw new Error(`No track title was returned by ${provider}.`);
    return {
      provider,
      title,
      artist,
      artwork: result.thumbnail_url?.startsWith('https://') ? result.thumbnail_url : '',
    };
  },

  async importAudioUrl(
    url: string,
    title: string,
    artist: string,
    sourceUrl: string,
    onProgress: (progress: ImportProgress) => void,
    artworkUrl = '',
  ): Promise<Track> {
    return OfflineMusicService.importAudioUrl(url, title || titleFromUrl(url), artist, sourceUrl, onProgress, artworkUrl);
  },
};
