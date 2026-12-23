import * as BackgroundTask from 'expo-background-task';
import { Directory, File, Paths } from 'expo-file-system';
import * as Network from 'expo-network';
import * as TaskManager from 'expo-task-manager';
import { Platform } from 'react-native';
import type { LrcCheckState } from '../components/library/LrcCheckerRow';
import type { Track } from '../types';
import { lyricsCandidateSignature, MusicCatalogService } from './MusicCatalogService';

const BACKGROUND_TASK_NAME = 'musiqapp-lrc-scan';
const BACKGROUND_BATCH_SIZE = 24;
const BACKGROUND_VOCAL_BATCH_SIZE = 5;
const BACKGROUND_MINIMUM_INTERVAL_MINUTES = 15;
const storageDirectory = new Directory(Paths.document, 'musiqapp-lyrics');
const storageFile = new File(storageDirectory, 'lrc-checker.json');

export type LrcCheckerRecord = {
  state: LrcCheckState;
  result?: Track;
  betterBackgroundResult?: Track | null;
  backgroundVocalsChecking?: boolean;
  pendingReview?: boolean;
  error?: string;
  candidateResults?: Track[];
  candidateIndex?: number;
  excludedCandidateSignatures?: string[];
  previousResults?: Track[];
  nextResults?: Track[];
};

const MAX_PREVIOUS_RESULTS = 50;

export type LrcCheckerSnapshot = {
  records: Record<string, LrcCheckerRecord>;
  hasSavedScan: boolean;
  isScanning: boolean;
  isLoadingCatalog: boolean;
  isStopping: boolean;
  progress: { completed: number; total: number };
  scanError: string | null;
};

type PersistedLrcCheckerState = LrcCheckerSnapshot & {
  version: 1;
  scanTracks: Track[];
  completedTrackIds: string[];
  backgroundVocalTrackIds: string[];
  backgroundVocalCompletedTrackIds: string[];
  backgroundVocalScanActive: boolean;
};

type ScanCallbacks = {
  loadAllTracks: () => Promise<Track[]>;
  checkTrack: (track: Track, forceOnline?: boolean, excludedCandidateSignatures?: string[], requireSyncedLyrics?: boolean) => Promise<Track[]>;
};

const EMPTY_SNAPSHOT: LrcCheckerSnapshot = {
  records: {},
  hasSavedScan: false,
  isScanning: false,
  isLoadingCatalog: false,
  isStopping: false,
  progress: { completed: 0, total: 0 },
  scanError: null,
};

const isTimedLrc = (value: string | undefined) => Boolean(
  value?.match(/^\s*\[\d{1,3}:\d{2}(?:[.:]\d{1,3})?\]\s*\S/m),
);

const trackHasBackgroundVocals = (track: Track | undefined) => Boolean(
  track?.lyrics?.some((line) => line.background?.some((voice) => voice.text.trim()))
  || /\brole\s*=\s*["']x-bg["']/i.test(track?.lyricsTtml ?? '')
  || /\[bg:/i.test(track?.syncedLyrics ?? ''),
);

const knownCandidateSignatures = (record: LrcCheckerRecord | undefined, ...tracks: (Track | undefined)[]) => {
  const signatures = new Set(record?.excludedCandidateSignatures ?? []);
  for (const candidate of [record?.result, record?.betterBackgroundResult, ...(record?.candidateResults ?? []), ...(record?.previousResults ?? []), ...(record?.nextResults ?? []), ...tracks]) {
    if (!candidate) continue;
    const signature = lyricsCandidateSignature(candidate);
    if (signature) signatures.add(signature);
  }
  return [...signatures];
};

const isWifiAvailable = async () => {
  try {
    const state = await Network.getNetworkStateAsync();
    return state.type === Network.NetworkStateType.WIFI
      && state.isConnected === true
      && state.isInternetReachable !== false;
  } catch {
    return false;
  }
};

const minimalTrack = (track: Track): Track => ({
  id: track.id,
  title: track.title,
  artist: track.artist,
  album: track.album,
  duration: track.duration,
  durationSeconds: track.durationSeconds,
  artwork: track.artwork,
  provider: track.provider,
  providerId: track.providerId,
  lyricsAvailable: track.lyricsAvailable,
  hasSyncedLyrics: track.hasSyncedLyrics,
  hasPlainLyrics: track.hasPlainLyrics,
  lyricsSource: track.lyricsSource,
  lyricsAttribution: track.lyricsAttribution,
  lyricsFormat: track.lyricsFormat,
  lyricsTtml: track.lyricsTtml,
  lyricsLookupProviders: track.lyricsLookupProviders,
  lyricsLookupIssues: track.lyricsLookupIssues,
  lyricsLookupDiagnostics: track.lyricsLookupDiagnostics,
  lyricsQualityWarning: track.lyricsQualityWarning,
  syncedLyrics: track.syncedLyrics,
  plainLyrics: track.plainLyrics,
  lyrics: track.lyrics,
  localUri: track.localUri,
  lyricsFileUri: track.lyricsFileUri,
});

const isCompleteRecord = (record: LrcCheckerRecord | undefined) => Boolean(
  record && record.state !== 'unchecked' && record.state !== 'checking' && record.state !== 'error',
);

const normalizeTrackIdentityPart = (value: string | undefined) => (value ?? '')
  .normalize('NFKD')
  .replace(/[\u0300-\u036f]/g, '')
  .toLocaleLowerCase()
  .replace(/[^\p{L}\p{N}]+/gu, ' ')
  .trim()
  .replace(/\s+/g, ' ');

const trackIdentity = (track: Track) => {
  const title = normalizeTrackIdentityPart(track.title);
  const artist = normalizeTrackIdentityPart(track.artist);
  return title && artist ? `${title}\u0000${artist}` : '';
};

const trackDurationSeconds = (track: Track) => {
  if (track.durationSeconds && Number.isFinite(track.durationSeconds) && track.durationSeconds > 0) {
    return track.durationSeconds;
  }
  const parts = track.duration.split(':');
  if (parts.length !== 2 || parts.some((part) => !/^\d+$/.test(part))) return undefined;
  return Number(parts[0]) * 60 + Number(parts[1]);
};

const durationDifference = (left: Track, right: Track) => {
  const leftDuration = trackDurationSeconds(left);
  const rightDuration = trackDurationSeconds(right);
  return leftDuration === undefined || rightDuration === undefined
    ? undefined
    : Math.abs(leftDuration - rightDuration);
};

const rebindResultToTrack = (result: Track | undefined, track: Track) => result ? {
  ...track,
  ...result,
  id: track.id,
  title: track.title,
  artist: track.artist,
  album: track.album,
  duration: track.duration,
  durationSeconds: track.durationSeconds,
  artwork: track.artwork,
  provider: track.provider,
  providerId: track.providerId,
  localUri: track.localUri,
} : undefined;

const copySnapshot = (state: PersistedLrcCheckerState): LrcCheckerSnapshot => ({
  records: { ...state.records },
  hasSavedScan: state.hasSavedScan,
  isScanning: state.isScanning,
  isLoadingCatalog: state.isLoadingCatalog,
  isStopping: state.isStopping,
  progress: { ...state.progress },
  scanError: state.scanError,
});

const makeDefaultPersistedState = (): PersistedLrcCheckerState => ({
  version: 1,
  ...EMPTY_SNAPSHOT,
  records: {},
  scanTracks: [],
  completedTrackIds: [],
  backgroundVocalTrackIds: [],
  backgroundVocalCompletedTrackIds: [],
  backgroundVocalScanActive: false,
});

let persistedState = makeDefaultPersistedState();
let hydrated = false;
let hydrationPromise: Promise<void> | undefined;
let writeQueue: Promise<void> = Promise.resolve();
let foregroundRun: Promise<void> | undefined;
let backgroundVocalRun: Promise<void> | undefined;
let stopRequested = false;
let listeners = new Set<(snapshot: LrcCheckerSnapshot) => void>();

const notify = () => {
  const snapshot = copySnapshot(persistedState);
  listeners.forEach((listener) => listener(snapshot));
};

const ensureStorageDirectory = () => {
  if (!storageDirectory.exists) storageDirectory.create({ idempotent: true, intermediates: true });
};

const hydrate = async () => {
  if (hydrated) return;
  if (!hydrationPromise) {
    hydrationPromise = (async () => {
      ensureStorageDirectory();
      if (storageFile.exists) {
        try {
          const value = JSON.parse(await storageFile.text()) as Partial<PersistedLrcCheckerState>;
          const savedRecords = value.records && typeof value.records === 'object' ? value.records : {};
          const legacyProviderTrackIds = new Set(Object.entries(savedRecords)
            .filter(([, record]) => record?.result?.lyricsSource === 'spicy_lyrics_api')
            .map(([trackId]) => trackId));
          const records = Object.fromEntries(Object.entries(savedRecords).map(([trackId, record]) => {
            const previousResults = Array.isArray(record?.previousResults)
              ? record.previousResults
                  .filter((track): track is Track => Boolean(track && typeof track.id === 'string'))
                  .filter((track) => track.lyricsSource !== 'spicy_lyrics_api')
                  .map(minimalTrack)
              : undefined;
            const nextResults = Array.isArray(record?.nextResults)
              ? record.nextResults
                  .filter((track): track is Track => Boolean(track && typeof track.id === 'string'))
                  .filter((track) => track.lyricsSource !== 'spicy_lyrics_api')
                  .map(minimalTrack)
              : undefined;
            const candidateResults = Array.isArray(record?.candidateResults)
              ? record.candidateResults
                  .filter((track): track is Track => Boolean(track && typeof track.id === 'string'))
                  .filter((track) => track.lyricsSource !== 'spicy_lyrics_api')
                  .map(minimalTrack)
              : undefined;
            if (legacyProviderTrackIds.has(trackId)) {
              return [trackId, {
                ...record,
                state: 'missing',
                result: undefined,
                pendingReview: false,
                error: undefined,
                excludedCandidateSignatures: [],
                backgroundVocalsChecking: false,
                previousResults,
                nextResults,
                candidateResults,
                candidateIndex: 0,
              }];
            }
            return [trackId, record?.state === 'checking'
              ? {
                  ...record,
                  state: 'error',
                  backgroundVocalsChecking: false,
                  pendingReview: record?.pendingReview === true,
                  error: 'Lookup interrupted; it will be retried.',
                  previousResults,
                  nextResults,
                  candidateResults,
                  candidateIndex: 0,
                }
              : {
                  ...record,
                  backgroundVocalsChecking: false,
                  pendingReview: record?.pendingReview === true || record?.state === 'candidate',
                  excludedCandidateSignatures: Array.isArray(record?.excludedCandidateSignatures)
                    ? record.excludedCandidateSignatures.filter((signature): signature is string => typeof signature === 'string')
                    : undefined,
                  previousResults,
                  nextResults,
                  candidateResults,
                  candidateIndex: Number.isInteger(record?.candidateIndex)
                    ? Math.max(0, Math.min(Number(record?.candidateIndex), Math.max(0, (candidateResults?.length ?? 1) - 1)))
                    : 0,
                }];
          })) as Record<string, LrcCheckerRecord>;
          const scanTracks = Array.isArray(value.scanTracks)
            ? value.scanTracks.filter((track): track is Track => Boolean(track && typeof track.id === 'string')).map(minimalTrack)
            : [];
          const completedTrackIds = Array.isArray(value.completedTrackIds)
            ? value.completedTrackIds.filter((trackId): trackId is string => typeof trackId === 'string' && !legacyProviderTrackIds.has(trackId))
            : scanTracks.filter((track) => isCompleteRecord(records[track.id])).map((track) => track.id);
          const backgroundVocalTrackIds = Array.isArray(value.backgroundVocalTrackIds)
            ? [...new Set(value.backgroundVocalTrackIds.filter((trackId): trackId is string => typeof trackId === 'string'))]
            : [];
          const backgroundVocalCompletedTrackIds = Array.isArray(value.backgroundVocalCompletedTrackIds)
            ? [...new Set(value.backgroundVocalCompletedTrackIds.filter((trackId): trackId is string => typeof trackId === 'string'))]
            : [];
          persistedState = {
            version: 1,
            records,
            hasSavedScan: scanTracks.length > 0,
            isScanning: false,
            isLoadingCatalog: false,
            isStopping: false,
            progress: {
              completed: scanTracks.filter((track) => completedTrackIds.includes(track.id)).length,
              total: scanTracks.length,
            },
            scanError: typeof value.scanError === 'string' ? value.scanError : null,
            scanTracks,
            completedTrackIds,
            backgroundVocalTrackIds,
            backgroundVocalCompletedTrackIds,
            backgroundVocalScanActive: value.backgroundVocalScanActive === true
              && backgroundVocalTrackIds.some((trackId) => !backgroundVocalCompletedTrackIds.includes(trackId)),
          };
          if (legacyProviderTrackIds.size > 0) await persist().catch(() => undefined);
        } catch {
          persistedState = makeDefaultPersistedState();
        }
      }
      hydrated = true;
      notify();
    })();
  }
  await hydrationPromise;
};

const persist = async () => {
  ensureStorageDirectory();
  if (!storageFile.exists) storageFile.create({ intermediates: true });
  await storageFile.write(JSON.stringify(persistedState));
};

const updateState = async (mutate: (state: PersistedLrcCheckerState) => void) => {
  await hydrate();
  const operation = writeQueue.then(async () => {
    mutate(persistedState);
    await persist();
    notify();
  });
  writeQueue = operation.catch(() => undefined);
  await operation;
};

const setRecord = async (trackId: string, record: LrcCheckerRecord) => {
  await updateState((state) => {
    const previous = state.records[trackId];
    state.records[trackId] = {
      ...record,
      pendingReview: record.pendingReview ?? (
        record.state === 'candidate'
          ? true
          : record.state === 'checking' || record.state === 'error'
            ? previous?.pendingReview
            : record.result ? false : previous?.pendingReview
      ),
      excludedCandidateSignatures: record.excludedCandidateSignatures ?? previous?.excludedCandidateSignatures,
      result: record.result ? minimalTrack(record.result) : undefined,
      betterBackgroundResult: record.betterBackgroundResult === null
        ? undefined
        : record.betterBackgroundResult
          ? minimalTrack(record.betterBackgroundResult)
          : previous?.betterBackgroundResult,
      backgroundVocalsChecking: record.backgroundVocalsChecking ?? previous?.backgroundVocalsChecking,
      candidateResults: (record.candidateResults ?? previous?.candidateResults)?.map(minimalTrack),
      candidateIndex: record.candidateIndex ?? previous?.candidateIndex ?? 0,
      previousResults: (record.previousResults ?? previous?.previousResults)?.slice(-MAX_PREVIOUS_RESULTS).map(minimalTrack),
      nextResults: (record.nextResults ?? previous?.nextResults)?.slice(-MAX_PREVIOUS_RESULTS).map(minimalTrack),
    };
    state.progress.completed = state.scanTracks.filter((track) => state.completedTrackIds.includes(track.id)).length;
    state.progress.total = state.scanTracks.length;
  });
};

const markScanTrackCompleted = async (trackId: string) => {
  await updateState((state) => {
    if (!state.completedTrackIds.includes(trackId)) state.completedTrackIds.push(trackId);
    state.progress.completed = state.scanTracks.filter((track) => state.completedTrackIds.includes(track.id)).length;
    state.progress.total = state.scanTracks.length;
  });
};

const setSessionTracks = async (tracks: Track[]) => {
  const uniqueTracks = [...new Map(tracks.map((track) => [track.id, minimalTrack(track)])).values()];
  await updateState((state) => {
    state.scanTracks = uniqueTracks;
    state.completedTrackIds = [];
    state.hasSavedScan = uniqueTracks.length > 0;
    for (const track of uniqueTracks) {
      const previous = state.records[track.id];
      state.records[track.id] = {
        state: 'unchecked',
        result: previous?.result,
        pendingReview: previous?.pendingReview ?? previous?.state === 'candidate',
        excludedCandidateSignatures: previous?.excludedCandidateSignatures,
        previousResults: previous?.previousResults,
      };
    }
    state.progress.total = uniqueTracks.length;
    state.progress.completed = 0;
    state.isScanning = true;
    state.isLoadingCatalog = false;
    state.isStopping = false;
    state.scanError = null;
  });
};

const reconcileSavedScanTracks = async (tracks: Track[], allowActiveScan = false) => {
  await hydrate();
  if (
    !persistedState.hasSavedScan
    || (!allowActiveScan && (persistedState.isScanning || persistedState.isLoadingCatalog))
    || tracks.length === 0
  ) return;

  const uniqueTracks = [...new Map(tracks.map((track) => [track.id, minimalTrack(track)])).values()];
  const currentIds = new Set(uniqueTracks.map((track) => track.id));
  const existingIds = new Set(persistedState.scanTracks.map((track) => track.id));
  const sameLibrary = currentIds.size === existingIds.size && [...currentIds].every((trackId) => existingIds.has(trackId));
  if (sameLibrary) return;

  const unmatchedOldTracks = persistedState.scanTracks.filter((track) => !currentIds.has(track.id));
  const oldTracksUsed = new Set<string>();
  const identityMatches = new Map<string, string>();

  for (const currentTrack of uniqueTracks) {
    if (existingIds.has(currentTrack.id)) continue;
    const identity = trackIdentity(currentTrack);
    if (!identity) continue;
    const candidates = unmatchedOldTracks.filter((oldTrack) => (
      !oldTracksUsed.has(oldTrack.id)
      && trackIdentity(oldTrack) === identity
    ));
    if (candidates.length === 0) continue;

    const ranked = candidates
      .map((candidate) => ({ track: candidate, difference: durationDifference(currentTrack, candidate) }))
      .filter(({ difference }) => difference === undefined || difference <= 8)
      .sort((left, right) => (left.difference ?? Number.POSITIVE_INFINITY) - (right.difference ?? Number.POSITIVE_INFINITY));
    const best = ranked[0];
    if (!best) continue;
    const hasClearBest = ranked.length === 1
      || (best.difference !== undefined
        && ranked[1].difference !== undefined
        && ranked[1].difference - best.difference >= 2);
    if (!hasClearBest) continue;

    identityMatches.set(currentTrack.id, best.track.id);
    oldTracksUsed.add(best.track.id);
  }

  await updateState((state) => {
    const previousCompletedIds = new Set(state.completedTrackIds);
    const nextCompletedIds = new Set<string>();
    for (const track of uniqueTracks) {
      const oldTrackId = identityMatches.get(track.id);
      const previousId = oldTrackId ?? track.id;
      const previousRecord = state.records[previousId];
      const currentRecord = state.records[track.id];

      if (oldTrackId && previousRecord && (!currentRecord || (!currentRecord.result && previousRecord.result))) {
        state.records[track.id] = {
          ...previousRecord,
          result: rebindResultToTrack(previousRecord.result, track),
        };
      } else if (!currentRecord) {
        state.records[track.id] = { state: 'unchecked' };
      }

      if (previousCompletedIds.has(previousId)) nextCompletedIds.add(track.id);
    }

    state.scanTracks = uniqueTracks;
    state.completedTrackIds = [...nextCompletedIds];
    state.progress.completed = state.completedTrackIds.length;
    state.progress.total = uniqueTracks.length;
    state.hasSavedScan = uniqueTracks.length > 0;
  });
};

const setScanStatus = async (patch: Partial<Pick<LrcCheckerSnapshot, 'isScanning' | 'isLoadingCatalog' | 'isStopping' | 'scanError'>>) => {
  await updateState((state) => {
    Object.assign(state, patch);
  });
};

const registerBackgroundTask = async () => {
  try {
    if (!(await TaskManager.isTaskRegisteredAsync(BACKGROUND_TASK_NAME))) {
      await BackgroundTask.registerTaskAsync(BACKGROUND_TASK_NAME, {
        minimumInterval: BACKGROUND_MINIMUM_INTERVAL_MINUTES,
      });
    }
  } catch {
    // Foreground scanning still works when the OS or preview client disallows background work.
  }
};

const unregisterBackgroundTask = async () => {
  try {
    if (await TaskManager.isTaskRegisteredAsync(BACKGROUND_TASK_NAME)) {
      await BackgroundTask.unregisterTaskAsync(BACKGROUND_TASK_NAME);
    }
  } catch {
    // Ignore clients that do not expose the native task scheduler.
  }
};

const maybeUnregisterBackgroundTask = async () => {
  if (!persistedState.isScanning && !persistedState.backgroundVocalScanActive) {
    await unregisterBackgroundTask();
  }
};

const recordFromResult = (lookupResults: Track | Track[]): LrcCheckerRecord => {
  const returnedResults = Array.isArray(lookupResults) ? lookupResults : [lookupResults];
  const candidateResults = returnedResults.filter((result) => (
    isTimedLrc(result.syncedLyrics)
    || result.lyrics?.some((line) => line.timeMs !== null && line.text.trim())
    || Boolean(result.plainLyrics?.trim() || result.lyrics?.some((line) => line.text.trim()))
  ));
  const result = candidateResults[0] ?? returnedResults[0];
  if (!result) return { state: 'missing' };
  const hasTimedLyrics = isTimedLrc(result.syncedLyrics)
    || result.lyrics?.some((line) => line.timeMs !== null && line.text.trim());
  const hasPlainLyrics = Boolean(result.plainLyrics?.trim() || result.lyrics?.some((line) => line.text.trim()));
  const isLocal = ['local_ttml', 'local_lrc', 'local_text', 'embedded_lrc', 'embedded_text', 'embedded_musiqapp', 'saved_lrc']
    .includes(result.lyricsSource ?? '');
  const hasRemoteCandidates = candidateResults.some((candidate) => ![
    'local_ttml', 'local_lrc', 'local_text', 'embedded_lrc', 'embedded_text', 'embedded_musiqapp', 'saved_lrc',
  ].includes(candidate.lyricsSource ?? ''));
  const isCandidate = hasTimedLyrics || hasPlainLyrics;
  const issues = result.lyricsLookupIssues ?? [];

  if (issues.length && isCandidate && !isLocal) {
    return { state: 'candidate', result, candidateResults, candidateIndex: 0, error: issues.join(' ') };
  }
  if (issues.length && !isCandidate) {
    return {
      state: 'error',
      error: issues.join(' '),
    };
  }

  if (isLocal && hasRemoteCandidates) return { state: 'candidate', result, candidateResults, candidateIndex: 0, ...(issues.length ? { error: issues.join(' ') } : {}) };
  if (isLocal) return { state: hasTimedLyrics ? 'synced' : hasPlainLyrics ? 'plain' : 'missing', result, candidateResults, candidateIndex: 0 };
  if (isCandidate) return { state: 'candidate', result, candidateResults, candidateIndex: 0, ...(issues.length ? { error: issues.join(' ') } : {}) };
  if (issues.length) return { state: 'error', error: issues.join(' ') };
  return { state: 'missing' };
};

const stateFromLibraryTrack = (track: Track): LrcCheckState => {
  if (isTimedLrc(track.syncedLyrics) || track.lyrics?.some((line) => line.timeMs !== null && line.text.trim())) return 'synced';
  if (track.plainLyrics?.trim() || track.lyrics?.some((line) => line.text.trim())) return 'plain';
  return track.hasSyncedLyrics ? 'synced' : track.hasPlainLyrics ? 'plain' : 'unchecked';
};

const markBackgroundVocalTrackCompleted = async (trackId: string) => {
  await updateState((state) => {
    if (!state.backgroundVocalCompletedTrackIds.includes(trackId)) {
      state.backgroundVocalCompletedTrackIds.push(trackId);
    }
  });
};

const hasPendingBackgroundVocalTracks = () => persistedState.backgroundVocalTrackIds
  .some((trackId) => !persistedState.backgroundVocalCompletedTrackIds.includes(trackId));

const scanForBetterBackgroundVocals = async (track: Track, forceSearch = false) => {
  const previous = persistedState.records[track.id];
  const excludedCandidateSignatures = knownCandidateSignatures(previous, track);
  if (trackHasBackgroundVocals(track) && !forceSearch) {
    await markBackgroundVocalTrackCompleted(track.id);
    return true;
  }

  await setRecord(track.id, {
    ...previous,
    state: previous?.state ?? stateFromLibraryTrack(track),
    result: previous?.result,
    betterBackgroundResult: previous?.betterBackgroundResult,
    excludedCandidateSignatures,
    backgroundVocalsChecking: true,
  });

  try {
    const candidates = await MusicCatalogService.searchLyricsCandidatesForChecker(track, excludedCandidateSignatures, true, true);
    const candidate = candidates.find(trackHasBackgroundVocals) ?? candidates[0];
    if (!candidate) {
      await setRecord(track.id, {
        ...persistedState.records[track.id],
        backgroundVocalsChecking: false,
      });
      return false;
    }
    const candidateSignature = lyricsCandidateSignature(candidate);
    const isBetterCandidate = trackHasBackgroundVocals(candidate)
      && Boolean(candidateSignature)
      && !excludedCandidateSignatures.includes(candidateSignature);

    if (isBetterCandidate) {
      await setRecord(track.id, {
        ...persistedState.records[track.id],
        state: persistedState.records[track.id]?.state ?? stateFromLibraryTrack(track),
        betterBackgroundResult: rebindResultToTrack(candidate, track),
        excludedCandidateSignatures: [...excludedCandidateSignatures, candidateSignature],
        backgroundVocalsChecking: false,
      });
      return true;
    }

    await setRecord(track.id, {
      ...persistedState.records[track.id],
      state: persistedState.records[track.id]?.state ?? stateFromLibraryTrack(track),
      backgroundVocalsChecking: false,
    });

    return true;
  } catch {
    await setRecord(track.id, {
      ...persistedState.records[track.id],
      state: persistedState.records[track.id]?.state ?? stateFromLibraryTrack(track),
      backgroundVocalsChecking: false,
    });
    return false;
  }
};

const runQueuedBackgroundVocalScan = async (
  sourceTracks?: Track[],
  maximumTracks = Number.POSITIVE_INFINITY,
  isExpired: () => boolean = () => false,
) => {
  if (backgroundVocalRun) return backgroundVocalRun;

  const run = (async () => {
    let trackMap = new Map((sourceTracks ?? []).map((track) => [track.id, track]));
    let libraryLoaded = false;
    let processed = 0;

    while (hasPendingBackgroundVocalTracks() && !persistedState.isScanning && processed < maximumTracks && !isExpired()) {
      if (!(await isWifiAvailable())) return;

      const trackId = persistedState.backgroundVocalTrackIds.find((id) => (
        !persistedState.backgroundVocalCompletedTrackIds.includes(id)
      ));
      if (!trackId) break;

      let track = trackMap.get(trackId);
      if (!track && !libraryLoaded) {
        libraryLoaded = true;
        const allTracks = await MusicCatalogService.searchAllTracks();
        trackMap = new Map(allTracks.map((item) => [item.id, item]));
        track = trackMap.get(trackId);
      }

      if (!track) {
        await markBackgroundVocalTrackCompleted(trackId);
        processed += 1;
        continue;
      }

      const completed = await scanForBetterBackgroundVocals(track);
      if (!completed) return;
      await markBackgroundVocalTrackCompleted(trackId);
      processed += 1;
      if (processed < maximumTracks && hasPendingBackgroundVocalTracks()) {
        await new Promise((resolve) => setTimeout(resolve, 450));
      }
    }

    if (!hasPendingBackgroundVocalTracks() && persistedState.backgroundVocalScanActive) {
      await updateState((state) => {
        state.backgroundVocalScanActive = false;
      });
      await maybeUnregisterBackgroundTask();
    }
  })();

  backgroundVocalRun = run;
  try {
    await run;
  } finally {
    if (backgroundVocalRun === run) backgroundVocalRun = undefined;
  }
};

const retainPendingReview = (previous: LrcCheckerRecord | undefined, next: LrcCheckerRecord): LrcCheckerRecord => {
  if (!previous?.pendingReview || !previous.result) return next;
  if (!next.result) return { ...previous, state: 'candidate' };

  const previousSignature = lyricsCandidateSignature(previous.result);
  const nextSignature = lyricsCandidateSignature(next.result);
  if (!previousSignature || previousSignature === nextSignature) {
    const mergedCandidates = new Map<string, Track>();
    for (const candidate of [...(next.candidateResults ?? []), ...(previous.candidateResults ?? []), previous.result]) {
      const signature = lyricsCandidateSignature(candidate);
      if (signature && !mergedCandidates.has(signature)) mergedCandidates.set(signature, candidate);
    }
    return {
      ...next,
      candidateResults: [...mergedCandidates.values()],
      candidateIndex: 0,
      previousResults: next.previousResults ?? previous.previousResults,
    };
  }

  const previousBatch = [...(previous.candidateResults ?? []), previous.result]
    .filter((candidate) => lyricsCandidateSignature(candidate) !== nextSignature);
  const uniquePreviousBatch = [...new Map(previousBatch.map((candidate) => [lyricsCandidateSignature(candidate), candidate])).values()];
  return {
    ...next,
    previousResults: [...(previous.previousResults ?? []), ...uniquePreviousBatch].slice(-MAX_PREVIOUS_RESULTS),
  };
};

const isSessionFinished = () => persistedState.scanTracks.every((track) => persistedState.completedTrackIds.includes(track.id));

const finishSession = async () => {
  await setScanStatus({ isScanning: false, isLoadingCatalog: false, isStopping: false });
  await maybeUnregisterBackgroundTask();
  if (persistedState.backgroundVocalScanActive) {
    setTimeout(() => {
      void runQueuedBackgroundVocalScan().catch(() => undefined);
    }, 0);
  }
};

const runForegroundScan = async (callbacks: ScanCallbacks, resumeExisting = false) => {
  if (foregroundRun) return foregroundRun;
  foregroundRun = (async () => {
    stopRequested = false;
    try {
      let tracks = persistedState.scanTracks;
      await setScanStatus({ isScanning: true, isLoadingCatalog: true, isStopping: false, scanError: null });
      if (resumeExisting) {
        const currentTracks = await callbacks.loadAllTracks();
        await reconcileSavedScanTracks(currentTracks, true);
        tracks = persistedState.scanTracks;
        await updateState((state) => {
          state.progress.total = state.scanTracks.length;
          state.progress.completed = state.scanTracks.filter((track) => state.completedTrackIds.includes(track.id)).length;
        });
        await setScanStatus({ isLoadingCatalog: false });
      } else {
        tracks = await callbacks.loadAllTracks();
        await setSessionTracks(tracks);
      }
      await registerBackgroundTask();

      for (const track of tracks) {
        if (stopRequested) break;
        const previous = persistedState.records[track.id];
        if (resumeExisting && persistedState.completedTrackIds.includes(track.id)) continue;
        await setRecord(track.id, {
          state: 'checking',
          result: previous?.result,
          candidateResults: previous?.candidateResults,
          candidateIndex: previous?.candidateIndex,
          pendingReview: previous?.pendingReview,
          excludedCandidateSignatures: previous?.excludedCandidateSignatures,
          previousResults: previous?.previousResults,
        });
        try {
          const result = await callbacks.checkTrack(track, true, previous?.excludedCandidateSignatures);
          const nextRecord = retainPendingReview(previous, recordFromResult(result));
          await setRecord(track.id, nextRecord);
          if (isCompleteRecord(nextRecord)) await markScanTrackCompleted(track.id);
        } catch (error) {
          await setRecord(track.id, {
            state: 'error',
            result: previous?.result,
            candidateResults: previous?.candidateResults,
            candidateIndex: previous?.candidateIndex,
            pendingReview: previous?.pendingReview,
            excludedCandidateSignatures: previous?.excludedCandidateSignatures,
            previousResults: previous?.previousResults,
            error: error instanceof Error ? error.message : 'The lyrics service request failed. Try again later.',
          });
        }
        if (!stopRequested) await new Promise((resolve) => setTimeout(resolve, 350));
      }

      await finishSession();
    } catch (error) {
      await setScanStatus({ isLoadingCatalog: false, scanError: error instanceof Error ? error.message : 'Could not load the whole music library.' });
      await finishSession();
    } finally {
      foregroundRun = undefined;
    }
  })();
  return foregroundRun;
};

const runBackgroundBatch = async () => {
  await hydrate();
  if ((!persistedState.isScanning && !persistedState.backgroundVocalScanActive) || foregroundRun) return;

  if (persistedState.isScanning && persistedState.scanTracks.length === 0) {
    await setSessionTracks(await MusicCatalogService.searchAllTracks());
  }

  let expired = false;
  const expirationSubscription = Platform.OS === 'ios'
    ? BackgroundTask.addExpirationListener(() => { expired = true; })
    : undefined;

  try {
    if (persistedState.isScanning) {
      let processed = 0;
      for (const track of persistedState.scanTracks) {
        if (expired || processed >= BACKGROUND_BATCH_SIZE) break;
        const previous = persistedState.records[track.id];
        if (persistedState.completedTrackIds.includes(track.id)) continue;
        await setRecord(track.id, {
          state: 'checking',
          result: previous?.result,
          candidateResults: previous?.candidateResults,
          candidateIndex: previous?.candidateIndex,
          pendingReview: previous?.pendingReview,
          excludedCandidateSignatures: previous?.excludedCandidateSignatures,
          previousResults: previous?.previousResults,
        });
        try {
          const result = await MusicCatalogService.searchLyricsCandidatesForChecker(track, previous?.excludedCandidateSignatures);
          const nextRecord = retainPendingReview(previous, recordFromResult(result));
          await setRecord(track.id, nextRecord);
          if (isCompleteRecord(nextRecord)) await markScanTrackCompleted(track.id);
        } catch (error) {
          await setRecord(track.id, {
            state: 'error',
            result: previous?.result,
            candidateResults: previous?.candidateResults,
            candidateIndex: previous?.candidateIndex,
            excludedCandidateSignatures: previous?.excludedCandidateSignatures,
            previousResults: previous?.previousResults,
            error: error instanceof Error ? error.message : 'The lyrics service request failed. Try again later.',
          });
        }
        processed += 1;
      }

      if (isSessionFinished()) await finishSession();
    }

    if (!expired && persistedState.backgroundVocalScanActive) {
      await runQueuedBackgroundVocalScan(undefined, BACKGROUND_VOCAL_BATCH_SIZE, () => expired);
    }
  } finally {
    expirationSubscription?.remove();
  }
};

if (Platform.OS !== 'web') {
  TaskManager.defineTask(BACKGROUND_TASK_NAME, async () => {
    try {
      await runBackgroundBatch();
      return BackgroundTask.BackgroundTaskResult.Success;
    } catch {
      return BackgroundTask.BackgroundTaskResult.Failed;
    }
  });
}

export const LrcCheckerService = {
  hydrate,

  getSnapshot(): LrcCheckerSnapshot {
    return copySnapshot(persistedState);
  },

  subscribe(listener: (snapshot: LrcCheckerSnapshot) => void) {
    listeners.add(listener);
    listener(copySnapshot(persistedState));
    return () => listeners.delete(listener);
  },

  async scanWifiForBetterBackgroundVocals(tracks: Track[]) {
    await hydrate();
    if (!tracks.length || !(await isWifiAvailable())) return;

    const uniqueTracks = [...new Map(tracks.map((track) => [track.id, track])).values()];
    await updateState((state) => {
      const ids = new Set(state.backgroundVocalTrackIds);
      for (const track of uniqueTracks) {
        ids.add(track.id);
        if (trackHasBackgroundVocals(track) || state.records[track.id]?.betterBackgroundResult) {
          if (!state.backgroundVocalCompletedTrackIds.includes(track.id)) {
            state.backgroundVocalCompletedTrackIds.push(track.id);
          }
        }
      }
      state.backgroundVocalTrackIds = [...ids];
      state.backgroundVocalScanActive = hasPendingBackgroundVocalTracks();
    });

    if (!persistedState.backgroundVocalScanActive) {
      await maybeUnregisterBackgroundTask();
      return;
    }

    await registerBackgroundTask();
    void runQueuedBackgroundVocalScan(uniqueTracks).catch(() => undefined);
  },

  async refreshBetterBackgroundVocals(track: Track) {
    await hydrate();
    const previous = persistedState.records[track.id];
    await setRecord(track.id, {
      ...previous,
      state: previous?.state ?? stateFromLibraryTrack(track),
      result: previous?.result,
      candidateResults: previous?.candidateResults,
      candidateIndex: previous?.candidateIndex,
      betterBackgroundResult: previous?.betterBackgroundResult,
      backgroundVocalsChecking: true,
    });
    const completed = await scanForBetterBackgroundVocals(track, true);
    if (completed && persistedState.backgroundVocalTrackIds.includes(track.id)) {
      await markBackgroundVocalTrackCompleted(track.id);
      if (!hasPendingBackgroundVocalTracks() && persistedState.backgroundVocalScanActive) {
        await updateState((state) => {
          state.backgroundVocalScanActive = false;
        });
        await maybeUnregisterBackgroundTask();
      }
    }
    return persistedState.records[track.id];
  },

  async startScan(loadAllTracks: () => Promise<Track[]>, checkTrack: (track: Track, forceOnline?: boolean, excludedCandidateSignatures?: string[]) => Promise<Track[]>) {
    await hydrate();
    if (foregroundRun) return foregroundRun;
    return runForegroundScan({ loadAllTracks, checkTrack });
  },

  async resumeScan(
    loadAllTracks: () => Promise<Track[]>,
    checkTrack: (track: Track, forceOnline?: boolean, excludedCandidateSignatures?: string[]) => Promise<Track[]>,
  ) {
    await hydrate();
    if (foregroundRun) return foregroundRun;
    if (persistedState.scanTracks.length === 0) return;
    return runForegroundScan({
      loadAllTracks,
      checkTrack,
    }, true);
  },

  async reconcileSavedScanTracks(tracks: Track[]) {
    return reconcileSavedScanTracks(tracks);
  },

  async checkTrack(track: Track, check: (track: Track, forceOnline?: boolean) => Promise<Track[]>) {
    await hydrate();
    const previous = persistedState.records[track.id];
    await setRecord(track.id, {
      state: 'checking',
      result: previous?.result,
      candidateResults: previous?.candidateResults,
      candidateIndex: previous?.candidateIndex,
      excludedCandidateSignatures: previous?.excludedCandidateSignatures,
      previousResults: previous?.previousResults,
      nextResults: previous?.nextResults,
    });
    try {
      const results = await check(track, true);
      const record = recordFromResult(results);
      await setRecord(track.id, record);
      return { ...record, result: record.result ?? results[0] ?? track };
    } catch (error) {
      const record: LrcCheckerRecord = {
        state: 'error',
        result: previous?.result,
        candidateResults: previous?.candidateResults,
        candidateIndex: previous?.candidateIndex,
        excludedCandidateSignatures: previous?.excludedCandidateSignatures,
        previousResults: previous?.previousResults,
        nextResults: previous?.nextResults,
        error: error instanceof Error ? error.message : 'The lyrics service request failed. Try again later.',
      };
      await setRecord(track.id, record);
      throw error;
    }
  },

  async retryTrack(
    track: Track,
    check: (track: Track, forceOnline?: boolean, excludedCandidateSignatures?: string[], requireSyncedLyrics?: boolean) => Promise<Track[]>,
    currentResultOverride?: Track,
  ): Promise<LrcCheckerRecord> {
    await hydrate();
    const previous = persistedState.records[track.id];
    const currentResult = currentResultOverride ?? previous?.betterBackgroundResult ?? previous?.result;
    const excluded = new Set(knownCandidateSignatures(previous, track, currentResult));
    const previousSignature = currentResult ? lyricsCandidateSignature(currentResult) : '';
    const excludedCandidateSignatures = [...excluded];

    await setRecord(track.id, {
      state: 'checking',
      result: currentResult,
      candidateResults: previous?.candidateResults,
      candidateIndex: previous?.candidateIndex,
      betterBackgroundResult: null,
      excludedCandidateSignatures,
      previousResults: previous?.previousResults,
      nextResults: previous?.nextResults,
    });
    try {
      const results = await check(track, true, excludedCandidateSignatures, true);
      const record = recordFromResult(results);
      const result = record.result;
      const resultSignature = result ? lyricsCandidateSignature(result) : '';
      const isDistinctResult = Boolean(resultSignature && resultSignature !== previousSignature);
      for (const candidate of record.candidateResults ?? []) {
        const signature = lyricsCandidateSignature(candidate);
        if (signature) excluded.add(signature);
      }
      const allSeenCandidateSignatures = [...excluded];
      const previousResults = isDistinctResult && currentResult
        ? [
            ...(previous?.previousResults ?? []),
            ...(previous?.candidateResults ?? []).filter((candidate) => lyricsCandidateSignature(candidate) !== previousSignature),
            currentResult,
          ].slice(-MAX_PREVIOUS_RESULTS)
        : previous?.previousResults;
      const nextResults = isDistinctResult ? [] : previous?.nextResults;
      const retryRecord: LrcCheckerRecord = isDistinctResult
        ? {
            ...record,
            result,
            betterBackgroundResult: null,
            excludedCandidateSignatures: allSeenCandidateSignatures,
            previousResults,
            nextResults,
          }
          : currentResult
          ? {
              ...recordFromResult(currentResult),
              result: currentResult,
              betterBackgroundResult: null,
              error: record.error || 'No more results were found from the enabled providers.',
              excludedCandidateSignatures: allSeenCandidateSignatures,
              previousResults: previous?.previousResults,
              nextResults: previous?.nextResults,
            }
          : { ...record, excludedCandidateSignatures: allSeenCandidateSignatures, previousResults, nextResults };
      await setRecord(track.id, retryRecord);
      return retryRecord;
    } catch (error) {
      const message = error instanceof Error ? error.message : 'The lyrics service request failed. Try again later.';
      const retryRecord: LrcCheckerRecord = currentResult
        ? {
            ...recordFromResult(currentResult),
            result: currentResult,
            betterBackgroundResult: null,
            error: message,
            excludedCandidateSignatures,
            previousResults: previous?.previousResults,
            nextResults: previous?.nextResults,
          }
        : { state: 'error', error: message, excludedCandidateSignatures, previousResults: previous?.previousResults, nextResults: previous?.nextResults };
      await setRecord(track.id, retryRecord);
      throw error;
    }
  },

  async undoRetry(trackId: string): Promise<LrcCheckerRecord | null> {
    await hydrate();
    const current = persistedState.records[trackId];
    const history = current?.previousResults ?? [];
    const previousResult = history[history.length - 1];
    if (!current || !previousResult) return null;

    const restored: LrcCheckerRecord = {
      ...recordFromResult(previousResult),
      result: previousResult,
      betterBackgroundResult: null,
      // Keep tried results excluded so retrying after going back cannot cycle
      // forward to a version that was already previewed.
      excludedCandidateSignatures: current.excludedCandidateSignatures,
      previousResults: history.slice(0, -1),
      nextResults: [
        ...(current.nextResults ?? []),
        ...(current.candidateResults ?? []).filter((candidate) => lyricsCandidateSignature(candidate) !== lyricsCandidateSignature(current.result ?? previousResult)),
        current.result ?? current.betterBackgroundResult ?? previousResult,
      ].slice(-MAX_PREVIOUS_RESULTS),
    };
    await setRecord(trackId, restored);
    return restored;
  },

  async redoRetry(trackId: string): Promise<LrcCheckerRecord | null> {
    await hydrate();
    const current = persistedState.records[trackId];
    const history = current?.nextResults ?? [];
    const nextResult = history[history.length - 1];
    if (!current || !nextResult) return null;

    const restored: LrcCheckerRecord = {
      ...recordFromResult(nextResult),
      result: nextResult,
      betterBackgroundResult: null,
      excludedCandidateSignatures: current.excludedCandidateSignatures,
      previousResults: [...(current.previousResults ?? []), current.result ?? nextResult].slice(-MAX_PREVIOUS_RESULTS),
      nextResults: history.slice(0, -1),
    };
    await setRecord(trackId, restored);
    return restored;
  },

  async selectCandidateResult(trackId: string, index: number): Promise<LrcCheckerRecord | null> {
    await hydrate();
    const current = persistedState.records[trackId];
    const candidate = current?.candidateResults?.[index];
    if (!current || !candidate) return null;
    const candidateRecord = recordFromResult(candidate);
    const selected: LrcCheckerRecord = {
      ...current,
      state: candidateRecord.state,
      result: candidate,
      candidateIndex: index,
      error: candidate.lyricsLookupIssues?.length ? candidate.lyricsLookupIssues.join(' ') : undefined,
    };
    await setRecord(trackId, selected);
    return selected;
  },

  async updateRecord(trackId: string, record: LrcCheckerRecord) {
    await hydrate();
    const previous = persistedState.records[trackId];
    await setRecord(trackId, {
      ...record,
      excludedCandidateSignatures: record.excludedCandidateSignatures ?? previous?.excludedCandidateSignatures,
      previousResults: record.previousResults ?? previous?.previousResults,
      nextResults: record.nextResults ?? previous?.nextResults,
    });
  },

  async stopScan() {
    stopRequested = true;
    await setScanStatus({ isStopping: true });
    if (!foregroundRun) await finishSession();
  },

};
