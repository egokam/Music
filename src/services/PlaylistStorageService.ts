import { Directory, File, Paths } from 'expo-file-system';
import type { PlaylistSummary, Track } from '../types';

type PlaylistState = {
  playlists: PlaylistSummary[];
  tracksByPlaylistId: Record<string, Track[]>;
};

const directory = new Directory(Paths.document, 'musiqapp-playlists');
const stateFile = new File(directory, 'playlists.json');
const pendingStateFile = new File(directory, 'playlists.json.pending');
const backupStateFile = new File(directory, 'playlists.json.backup');
let writeQueue: Promise<unknown> = Promise.resolve();

const emptyState = (): PlaylistState => ({ playlists: [], tracksByPlaylistId: {} });

const ensureDirectory = () => {
  if (!directory.exists) directory.create({ idempotent: true, intermediates: true });
};

const parseState = async (file: File): Promise<PlaylistState | null> => {
  if (!file.exists) return null;
  try {
    const state = JSON.parse(await file.text()) as Partial<PlaylistState>;
    if (!Array.isArray(state.playlists)) return null;
    const tracksByPlaylistId = state.tracksByPlaylistId && typeof state.tracksByPlaylistId === 'object'
      ? Object.fromEntries(Object.entries(state.tracksByPlaylistId).filter((entry): entry is [string, Track[]] => Array.isArray(entry[1])))
      : {};
    return {
      playlists: state.playlists,
      tracksByPlaylistId,
    };
  } catch {
    return null;
  }
};

const copyAndVerifyStateFile = async (source: File, destination: File) => {
  const expectedSize = source.size ?? 0;
  if (!source.exists || expectedSize <= 0 || source.uri === destination.uri) {
    throw new Error('Could not safely copy the saved playlists.');
  }
  await source.copy(destination, { overwrite: true });
  if (!destination.exists || (destination.size ?? 0) !== expectedSize || !(await parseState(destination))) {
    throw new Error('Could not verify the saved playlists.');
  }
};

const removePendingStateFile = () => {
  try {
    if (pendingStateFile.exists) pendingStateFile.delete();
  } catch {
    // A leftover pending snapshot can be cleaned up during the next read.
  }
};

const readState = async (): Promise<PlaylistState> => {
  ensureDirectory();
  const pending = await parseState(pendingStateFile);
  if (pending) {
    try {
      await copyAndVerifyStateFile(pendingStateFile, stateFile);
      removePendingStateFile();
    } catch {
      if (await parseState(backupStateFile)) {
        try {
          await copyAndVerifyStateFile(backupStateFile, stateFile);
        } catch {
          // The pending snapshot remains readable even if recovery cannot be written.
        }
      }
    }
    return pending;
  }
  const current = await parseState(stateFile);
  if (current) return current;
  const backup = await parseState(backupStateFile);
  if (backup) {
    try {
      await backupStateFile.copy(stateFile, { overwrite: true });
    } catch {
      // The verified backup remains usable if restoring the primary file fails.
    }
    return backup;
  }
  return emptyState();
};

const writeState = async (state: PlaylistState) => {
  ensureDirectory();
  const safeState = {
    ...state,
    tracksByPlaylistId: Object.fromEntries(Object.entries(state.tracksByPlaylistId).map(([playlistId, tracks]) => [
      playlistId,
      tracks.map((track) => track.lyricsSource === 'spicy_lyrics_api'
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
          }
        : track),
    ])),
  };
  pendingStateFile.create({ intermediates: true, overwrite: true });
  await pendingStateFile.write(JSON.stringify(safeState));
  if (!(await parseState(pendingStateFile))) throw new Error('Could not verify the saved playlists.');
  if (await parseState(stateFile)) {
    await stateFile.copy(backupStateFile, { overwrite: true });
  }
  try {
    await copyAndVerifyStateFile(pendingStateFile, stateFile);
    removePendingStateFile();
  } catch (error) {
    if (await parseState(backupStateFile)) {
      try {
        await copyAndVerifyStateFile(backupStateFile, stateFile);
      } catch {
        // Preserve the pending snapshot and the original write error for recovery.
      }
    }
    throw error;
  }
};

const updateState = async <T,>(mutate: (state: PlaylistState) => T | Promise<T>): Promise<T> => {
  const operation = writeQueue.then(async () => {
    const state = await readState();
    const result = await mutate(state);
    await writeState(state);
    return result;
  });
  writeQueue = operation.catch(() => undefined);
  return operation;
};

const imageExtension = (mimeType: string) => {
  if (mimeType.toLowerCase() === 'image/png') return 'png';
  if (mimeType.toLowerCase() === 'image/webp') return 'webp';
  return 'jpg';
};

const coverFile = (playlistId: string, extension: string) =>
  new File(directory, `cover-${playlistId}.${extension}`);

export const PlaylistStorageService = {
  async getPlaylists(): Promise<PlaylistSummary[]> {
    await writeQueue;
    return (await readState()).playlists;
  },

  /** Refresh cached metadata without deleting entries during temporary library gaps. */
  async reconcileWithLocalTracks(localTracks: Track[]): Promise<PlaylistSummary[]> {
    return updateState((state) => {
      const localById = new Map(localTracks.map((track) => [track.id, track]));

      state.playlists = state.playlists.map((playlist) => {
        const seen = new Set<string>();
        const localPlaylistTracks = (state.tracksByPlaylistId[playlist.id] ?? []).flatMap((storedTrack) => {
          if (seen.has(storedTrack.id)) return [];
          const localTrack = localById.get(storedTrack.id);
          seen.add(storedTrack.id);
          return [localTrack
            ? { ...storedTrack, ...localTrack, localUri: localTrack.localUri ?? storedTrack.localUri }
            : storedTrack];
        });

        state.tracksByPlaylistId[playlist.id] = localPlaylistTracks;
        return {
          ...playlist,
          trackCount: localPlaylistTracks.length,
          // A local playlist may keep a local file URI, but never a VPS cover URL.
          coverUrl: playlist.coverUrl?.startsWith('http') ? undefined : playlist.coverUrl,
          coverCachedUrl: playlist.coverCachedUrl?.startsWith('http') ? undefined : playlist.coverCachedUrl,
        };
      });

      return state.playlists;
    });
  },

  async mergeRemotePlaylists(remotePlaylists: PlaylistSummary[], headers: Record<string, string>): Promise<PlaylistSummary[]> {
    return updateState(async (state) => {
      const cachedById = new Map(state.playlists.map((playlist) => [playlist.id, playlist]));
      const merged: PlaylistSummary[] = [];

      for (const remote of remotePlaylists) {
        const cached = cachedById.get(remote.id);
        const hasMatchingLocalCover = Boolean(
          cached?.coverUri && cached.coverCachedUrl && cached.coverCachedUrl === remote.coverUrl,
        );
        const hasDesignedCover = Boolean(cached?.coverDesign);
        let coverUri = hasDesignedCover ? undefined : hasMatchingLocalCover ? cached?.coverUri : undefined;

        if (remote.coverUrl && !hasMatchingLocalCover && !hasDesignedCover) {
          try {
            const extension = remote.coverUrl.split('?')[0]?.split('.').pop()?.toLowerCase();
            const safeExtension = extension && ['jpg', 'jpeg', 'png', 'webp'].includes(extension) ? extension : 'jpg';
            const destination = coverFile(remote.id, safeExtension);
            if (destination.exists) destination.delete();
            await File.downloadFileAsync(remote.coverUrl, destination, { headers, idempotent: true });
            coverUri = destination.uri;
          } catch {
            coverUri = undefined;
          }
        }

        merged.push({
          ...remote,
          isPinned: cached?.isPinned ?? false,
          description: cached?.description ?? remote.description,
          showOnProfileAndSearch: cached?.showOnProfileAndSearch ?? remote.showOnProfileAndSearch ?? true,
          coverDesign: cached?.coverDesign ?? remote.coverDesign,
          coverUrl: hasDesignedCover ? null : remote.coverUrl,
          coverUri,
          coverCachedUrl: hasDesignedCover ? undefined : remote.coverUrl ?? undefined,
        });
      }

      state.playlists = merged;
      return merged;
    });
  },

  async savePlaylist(playlist: PlaylistSummary): Promise<void> {
    await updateState((state) => {
      const index = state.playlists.findIndex((item) => item.id === playlist.id);
      if (index < 0) state.playlists.unshift(playlist);
      else state.playlists[index] = { ...state.playlists[index], ...playlist };
    });
  },

  async setPlaylistPinned(playlistId: string, isPinned: boolean): Promise<PlaylistSummary[]> {
    return updateState((state) => {
      const playlist = state.playlists.find((item) => item.id === playlistId);
      if (!playlist) throw new Error('This playlist is no longer available.');
      if (isPinned && !playlist.isPinned && state.playlists.filter((item) => item.isPinned).length >= 3) {
        throw new Error('You can pin up to three playlists. Unpin one first.');
      }
      playlist.isPinned = isPinned;
      return state.playlists;
    });
  },

  async cacheCover(playlistId: string, sourceUri: string, mimeType: string): Promise<string> {
    ensureDirectory();
    // Keep each edit at a new URI so image libraries invalidate their cached
    // pixels when a playlist cover is replaced.
    const version = `${Date.now().toString(36)}-${Math.random().toString(36).slice(2, 8)}`;
    const destination = new File(directory, `cover-${playlistId}-${version}.${imageExtension(mimeType)}`);
    await new File(sourceUri).copy(destination);
    return destination.uri;
  },

  async removeCachedCover(uri: string): Promise<void> {
    try {
      const cover = new File(uri);
      if (cover.exists) cover.delete();
    } catch {
      // A failed create should not be masked by an unavailable temporary cover.
    }
  },

  async getPlaylistTracks(playlistId: string): Promise<Track[]> {
    await writeQueue;
    const state = await readState();
    return state.tracksByPlaylistId[playlistId] ?? [];
  },

  async savePlaylistTracks(playlistId: string, tracks: Track[]): Promise<void> {
    await updateState((state) => {
      state.tracksByPlaylistId[playlistId] = tracks;
      const playlist = state.playlists.find((item) => item.id === playlistId);
      if (playlist) playlist.trackCount = tracks.length;
    });
  },

  async addTrack(playlistId: string, track: Track): Promise<boolean> {
    return updateState((state) => {
      const tracks = state.tracksByPlaylistId[playlistId] ?? [];
      if (tracks.some((item) => item.id === track.id)) return false;
      state.tracksByPlaylistId[playlistId] = [...tracks, track];
      const playlist = state.playlists.find((item) => item.id === playlistId);
      if (playlist) playlist.trackCount += 1;
      return true;
    });
  },

  async removeTrack(playlistId: string, trackId: string): Promise<boolean> {
    return updateState((state) => {
      const tracks = state.tracksByPlaylistId[playlistId] ?? [];
      const filtered = tracks.filter((track) => track.id !== trackId);
      const removed = filtered.length < tracks.length;
      if (!removed) return false;
      state.tracksByPlaylistId[playlistId] = filtered;
      const playlist = state.playlists.find((item) => item.id === playlistId);
      if (playlist) playlist.trackCount = Math.max(0, playlist.trackCount - 1);
      return true;
    });
  },

  async updateTrack(track: Track): Promise<void> {
    await updateState((state) => {
      for (const [playlistId, tracks] of Object.entries(state.tracksByPlaylistId)) {
        if (tracks.some((item) => item.id === track.id)) {
          state.tracksByPlaylistId[playlistId] = tracks.map((item) => item.id === track.id ? { ...item, ...track } : item);
        }
      }
    });
  },

  async deleteTrack(trackId: string): Promise<void> {
    await updateState((state) => {
      for (const [playlistId, tracks] of Object.entries(state.tracksByPlaylistId)) {
        const filtered = tracks.filter((track) => track.id !== trackId);
        const removed = filtered.length < tracks.length;
        state.tracksByPlaylistId[playlistId] = filtered;
        const playlist = state.playlists.find((item) => item.id === playlistId);
        if (playlist && removed) playlist.trackCount = Math.max(0, playlist.trackCount - 1);
      }
    });
  },

  async deletePlaylist(playlistId: string): Promise<void> {
    await updateState((state) => {
      const playlist = state.playlists.find((item) => item.id === playlistId);
      if (playlist?.coverUri) {
        try {
          const localCover = new File(playlist.coverUri);
          if (localCover.exists) localCover.delete();
        } catch {
          // The cached playlist can still be removed if its old cover is unavailable.
        }
      }
      state.playlists = state.playlists.filter((item) => item.id !== playlistId);
      delete state.tracksByPlaylistId[playlistId];
    });
  },
};
