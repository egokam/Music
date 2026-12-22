import { useEffect, useRef, useState, useSyncExternalStore } from 'react';

export type PlayerPlaybackStatus = {
  trackId?: string | null;
  currentTime: number;
  duration: number;
  playing: boolean;
  didJustFinish: boolean;
  playbackRate?: number;
};

type StoredPlayerPlaybackStatus = PlayerPlaybackStatus & { revision: number };

export const PLAYER_STATUS_UPDATE_INTERVAL_MS = 250;

let status: StoredPlayerPlaybackStatus = {
  currentTime: 0,
  duration: 0,
  playing: false,
  didJustFinish: false,
  playbackRate: 1,
  revision: 0,
};

const listeners = new Set<() => void>();
const trackListeners = new Set<() => void>();

const subscribe = (listener: () => void) => {
  listeners.add(listener);
  return () => listeners.delete(listener);
};

const getSnapshot = () => status;
const subscribeToTrackId = (listener: () => void) => {
  trackListeners.add(listener);
  return () => trackListeners.delete(listener);
};
const getTrackIdSnapshot = () => status.trackId ?? null;

export const publishPlayerPlaybackStatus = (nextStatus: PlayerPlaybackStatus) => {
  const previousTrackId = status.trackId ?? null;
  status = { ...nextStatus, revision: status.revision + 1 };
  listeners.forEach((listener) => listener());
  if (previousTrackId !== (status.trackId ?? null)) {
    trackListeners.forEach((listener) => listener());
  }
};

export const usePlayerPlaybackStatus = () => useSyncExternalStore(subscribe, getSnapshot, getSnapshot);
export const usePlayerPlaybackTrackId = () => useSyncExternalStore(
  subscribeToTrackId,
  getTrackIdSnapshot,
  getTrackIdSnapshot,
);

/** Interpolates between native 250 ms status reports for smooth lyric timing. */
export const useInterpolatedPlayerPlaybackStatus = () => {
  const status = usePlayerPlaybackStatus();
  const [clockFrame, setClockFrame] = useState({
    currentTime: status.currentTime,
    reportRevision: status.revision,
    reportRate: status.playbackRate ?? 1,
    reportPlaying: false,
  });
  const anchor = useRef({
    currentTime: status.currentTime,
    playbackRate: status.playbackRate ?? 1,
    revision: status.revision,
    timestamp: 0,
  });

  useEffect(() => {
    anchor.current = {
      currentTime: status.currentTime,
      playbackRate: status.playbackRate ?? 1,
      revision: status.revision,
      timestamp: performance.now(),
    };
  }, [status.currentTime, status.playbackRate, status.playing, status.revision]);

  useEffect(() => {
    if (!status.playing) return undefined;

    let frame = 0;
    const tick = () => {
      const elapsed = Math.max(0, (performance.now() - anchor.current.timestamp) / 1_000);
      const projectedTime = anchor.current.currentTime + elapsed * anchor.current.playbackRate;
      const nextTime = status.duration > 0
        ? Math.min(projectedTime, status.duration)
        : projectedTime;
      setClockFrame((previous) => (
        previous.reportPlaying
        && previous.reportRevision === anchor.current.revision
        && previous.reportRate === anchor.current.playbackRate
        && Math.abs(previous.currentTime - nextTime) < 0.005
          ? previous
          : {
            currentTime: nextTime,
            reportRevision: anchor.current.revision,
            reportRate: anchor.current.playbackRate,
            reportPlaying: true,
          }
      ));
      frame = requestAnimationFrame(tick);
    };

    frame = requestAnimationFrame(tick);
    return () => cancelAnimationFrame(frame);
  }, [status.duration, status.playing]);

  return {
    ...status,
    currentTime: status.playing
      && clockFrame.reportPlaying
      && clockFrame.reportRevision === status.revision
      && clockFrame.reportRate === (status.playbackRate ?? 1)
      ? clockFrame.currentTime
      : status.currentTime,
  };
};
