import { useSyncExternalStore } from 'react';

export type PlayerPlaybackStatus = {
  currentTime: number;
  duration: number;
  playing: boolean;
  playbackRate: number;
  didJustFinish: boolean;
};

let status: PlayerPlaybackStatus = {
  currentTime: 0,
  duration: 0,
  playing: false,
  playbackRate: 1,
  didJustFinish: false,
};
let seekRevision = 0;

const listeners = new Set<() => void>();

const subscribe = (listener: () => void) => {
  listeners.add(listener);
  return () => listeners.delete(listener);
};

const getSnapshot = () => status;

export const publishPlayerPlaybackStatus = (nextStatus: PlayerPlaybackStatus) => {
  status = nextStatus;
  listeners.forEach((listener) => listener());
};

export const publishPlayerPlaybackSeek = (currentTime: number) => {
  seekRevision += 1;
  status = {
    ...status,
    currentTime: Math.max(0, Number.isFinite(currentTime) ? currentTime : 0),
    didJustFinish: false,
  };
  listeners.forEach((listener) => listener());
};

export const readPlayerPlaybackSeekRevision = () => seekRevision;

export const usePlayerPlaybackStatus = () => useSyncExternalStore(subscribe, getSnapshot, getSnapshot);
