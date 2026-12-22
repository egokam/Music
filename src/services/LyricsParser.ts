import type { LyricLine, LyricVoice, LyricWord } from '../types';

const timestampMs = (value: string) => {
  const normalized = value.trim().replace(',', '.');
  const parts = normalized.split(':');
  if (parts.length < 2 || parts.length > 3 || parts.some((part) => !/^\d+(?:\.\d+)?$/.test(part))) return null;
  if (parts.length === 3 && !parts[2].includes('.')) {
    const minutes = Number(parts[0]);
    const seconds = Number(parts[1]);
    const fraction = Number(`0.${parts[2]}`);
    return Math.round((minutes * 60 + seconds + fraction) * 1000);
  }
  const seconds = Number(parts.at(-1));
  const minutes = Number(parts.at(-2));
  const hours = parts.length === 3 ? Number(parts[0]) : 0;
  return Math.round((hours * 3600 + minutes * 60 + seconds) * 1000);
};

/** Apple Music LRC exports store timed backing vocals in a standalone `[bg: …]` row. */
const parseBackgroundRow = (value: string): LyricVoice | null => {
  const body = value.trim().match(/^\[bg:\s*([\s\S]*)\]$/i)?.[1];
  if (!body) return null;
  const markers = [...body.matchAll(/<(\d{1,3}:\d{1,2}(?::\d{1,3})?(?:[.,]\d{1,3})?)>/g)];
  if (!markers.length) return null;

  const words: LyricWord[] = [];
  for (let index = 0; index < markers.length; index += 1) {
    const marker = markers[index];
    const startTimeMs = timestampMs(marker[1]);
    if (startTimeMs === null) continue;
    const contentStart = (marker.index ?? 0) + marker[0].length;
    const contentEnd = markers[index + 1]?.index ?? body.length;
    const text = body.slice(contentStart, contentEnd).replace(/\s+/g, ' ').trim();
    if (!text) continue;
    const nextTime = markers[index + 1] ? timestampMs(markers[index + 1][1]) : null;
    words.push({ text, startTimeMs, endTimeMs: nextTime !== null && nextTime > startTimeMs ? nextTime : null });
  }

  const text = body.replace(/<\d{1,3}:\d{1,2}(?::\d{1,3})?(?:[.,]\d{1,3})?>/g, '').replace(/\s+/g, ' ').trim();
  if (!text || !words.length) return null;
  return { timeMs: words[0].startTimeMs, text, words };
};

/** Keep a fetched LRC replacement clean when a lyrics source repeats timed rows. */
export const deduplicateSyncedLyrics = (value: string) => {
  const seen = new Set<string>();
  const output: string[] = [];
  const timestampPattern = /\[(\d{1,3}):(\d{2})(?:[.:](\d{1,3}))?\]/g;
  const sourceLines = value.replace(/^\uFEFF/, '').split(/\r?\n/);
  const containsTimedLyrics = sourceLines.some((line) => /\[\d{1,3}:\d{2}(?:[.:]\d{1,3})?\]/.test(line));

  for (const rawLine of sourceLines) {
    const line = rawLine.trim();
    if (!line) continue;
    if (/^\[bg:/i.test(line)) {
      output.push(line);
      continue;
    }
    const text = line.replace(timestampPattern, '').trim();
    const timestamps = [...line.matchAll(timestampPattern)];
    if (timestamps.length === 0) {
      // Some tag readers expose both the plain USLT lyrics and timed SYLT
      // lyrics. Once a file contains timed rows, keep only the timed source.
      if (!containsTimedLyrics) output.push(line);
      continue;
    }
    if (!text) continue;

    for (const timestamp of timestamps) {
      const fraction = timestamp[3] ?? '0';
      const millis = fraction.length === 1 ? Number(fraction) * 100 : fraction.length === 2 ? Number(fraction) * 10 : Number(fraction);
      const timeMs = (Number(timestamp[1]) * 60 + Number(timestamp[2])) * 1000 + millis;
      const key = `${timeMs}:${text.replace(/\s+/g, ' ').toLocaleLowerCase()}`;
      if (seen.has(key)) continue;
      seen.add(key);
      output.push(`${timestamp[0]} ${text}`);
    }
  }

  return output.join('\n');
};

/** Parse LRC timestamps and plain-text lyrics without contacting a server. */
export const parseLyrics = (syncedLyrics?: string | null, plainLyrics?: string | null): LyricLine[] => {
  if (syncedLyrics?.trim()) {
    const parsed: LyricLine[] = [];
    const sourceLines = syncedLyrics.split(/\r?\n/);
    const containsTimedLyrics = sourceLines.some((line) => /\[\d{1,3}:\d{2}(?:[.:]\d{1,3})?\]/.test(line));
    for (const rawLine of sourceLines) {
      const background = parseBackgroundRow(rawLine);
      if (background) {
        const parent = parsed.at(-1);
        if (parent?.text.trim()) parent.background = [...(parent.background ?? []), background];
        continue;
      }
      const timestamps = [...rawLine.matchAll(/\[(\d{1,3}):(\d{2})(?:[.:](\d{1,3}))?\]/g)];
      const text = rawLine.replace(/\[[^\]]+\]/g, '').trim();
      if (containsTimedLyrics && timestamps.length === 0) continue;
      if (!text) {
        if (parsed.length > 0) parsed.push({ timeMs: null, text: '' });
        continue;
      }
      for (const timestamp of timestamps) {
        const fraction = timestamp[3] ?? '0';
        const millis = fraction.length === 1
          ? Number(fraction) * 100
          : fraction.length === 2
            ? Number(fraction) * 10
            : Number(fraction);
        parsed.push({
          timeMs: (Number(timestamp[1]) * 60 + Number(timestamp[2])) * 1000 + millis,
          text,
        });
      }
      if (timestamps.length === 0) parsed.push({ timeMs: null, text });
    }
    return parsed.sort((first, second) => (first.timeMs ?? Infinity) - (second.timeMs ?? Infinity));
  }
  return plainLyrics?.split(/\r?\n/).map((text) => ({ timeMs: null, text })) ?? [];
};

export const hasTimedLyrics = (syncedLyrics?: string | null, lyrics?: LyricLine[]) => Boolean(
  syncedLyrics?.match(/^\s*\[\d{1,3}:\d{2}(?:[.:]\d{1,3})?\]\s*\S/m)
  || lyrics?.some((line) => line.timeMs !== null && line.text.trim()),
);
