import { createContext, useContext, type Dispatch, type SetStateAction } from 'react';
import type { SharedValue } from 'react-native-reanimated';
import type { PlaylistCoverDesignId, PlaylistCoverSelection, PlaylistSummary, Track } from '../types';
import type { ImportProgress, TrackEditChanges } from '../services/MusicCatalogService';

type PlaybackActions = {
  tracks: Track[];
  activeTrack: Track | null;
  recentlyAddedTracks: Track[];
  downloadedTracks: Track[];
  hasActiveTrack: boolean;
  favoriteTracks: Track[];
  playlists: PlaylistSummary[];
  lineSyncedWordWaveEnabled: boolean;
  setLineSyncedWordWaveEnabled: (enabled: boolean) => void;
  lyricCascadeEnabled: boolean;
  setLyricCascadeEnabled: (enabled: boolean) => void;
  lyricCascadeStrength: number;
  setLyricCascadeStrength: (strength: number) => void;
  activeLineMagnificationEnabled: boolean;
  setActiveLineMagnificationEnabled: (enabled: boolean) => void;
  activeLineMagnificationStrength: number;
  setActiveLineMagnificationStrength: (strength: number) => void;
  lyricsFontSize: number;
  setLyricsFontSize: (size: number) => void;
  lyricsFontFamily: string;
  setLyricsFontFamily: (family: string) => void;
  apiConnected: boolean;
  apiInitializing: boolean;
  isLoadingTracks: boolean;
  loadError: string | null;
  downloadedTrackIds: string[];
  downloadingTrackIds: string[];
  searchTracks: (query?: string) => Promise<void>;
  loadAllTracks: () => Promise<Track[]>;
  loadFavoriteTracks: () => Promise<Track[]>;
  loadPlaylists: () => Promise<PlaylistSummary[]>;
  loadPlaylistTracks: (playlistId: string) => Promise<Track[]>;
  checkTrackLyrics: (track: Track, forceOnline?: boolean, excludedCandidateSignatures?: string[], requireSyncedLyrics?: boolean) => Promise<Track[]>;
  saveTrackLyrics: (track: Track, syncedLyrics: string) => Promise<Track>;
  saveCheckedTrackLyrics: (track: Track, syncedLyrics: string) => Promise<Track>;
  saveSynchronizedTrack: (
    track: Track,
    preparedMp3Uri: string,
    syncedLyrics: string,
    mode: 'overwrite' | 'new',
  ) => Promise<Track>;
  connectToLibrary: (token: string) => Promise<void>;
  disconnectFromLibrary: () => Promise<void>;
  downloadTrack: (track: Track) => Promise<Track>;
  deleteDownloadedTracks: (trackIds: string[]) => Promise<number>;
  importAudioToLibrary: (
    url: string,
    title: string,
    artist: string,
    sourceUrl: string,
    onProgress: (progress: ImportProgress) => void,
    artworkUrl?: string,
  ) => Promise<Track>;
  importLocalFile: () => Promise<Track | null>;
  importLocalAudioFile: (
    uri: string,
    title: string,
    artist: string,
    sourceUrl?: string,
    artworkUrl?: string,
  ) => Promise<Track>;
  importMusicFolder: () => Promise<{
    importedCount: number;
    skippedCount: number;
    artworkCount: number;
    embeddedLyricsCount: number;
  } | null>;
  updateTrack: (track: Track, changes: TrackEditChanges) => Promise<Track>;
  deleteTrack: (track: Track) => Promise<void>;
  toggleFavorite: (track: Track) => Promise<Track>;
  createPlaylist: (name: string, cover?: PlaylistCoverSelection, showOnProfileAndSearch?: boolean) => Promise<PlaylistSummary>;
  updatePlaylist: (playlistId: string, name: string, cover?: PlaylistCoverSelection, details?: { description?: string; showOnProfileAndSearch?: boolean; coverDesign?: PlaylistCoverDesignId | null }) => Promise<PlaylistSummary>;
  setPlaylistPinned: (playlistId: string, isPinned: boolean) => Promise<void>;
  addTrackToPlaylist: (playlistId: string, track: Track) => Promise<void>;
  removeTrackFromPlaylist: (playlistId: string, track: Track) => Promise<void>;
  reorderPlaylistTracks: (playlistId: string, tracks: Track[]) => Promise<void>;
  deletePlaylist: (playlistId: string) => Promise<void>;
  playNext: (track: Track) => void;
  playNextTracks: (tracks: Track[]) => void;
  playTrack: (track: Track, queue?: Track[]) => void;
  togglePlayback: () => void;
  playAllSongs: (queue?: Track[]) => void;
  shuffleSongs: (queue?: Track[]) => void;
};

export const PlaybackContext = createContext<PlaybackActions | null>(null);
export const RadioPlaybackStatusContext = createContext(false);

export type LibrarySelectionBarState = {
  selectionType: 'songs' | 'favorites' | 'downloads';
  selectedCount: number;
  allSelected: boolean;
  canSelectAll: boolean;
  deleting: boolean;
  actionLabel?: string;
  onToggleSelectAll: () => void;
  onCancel: () => void;
  onDelete: () => void;
};

export const LibrarySelectionBarContext = createContext<{
  bar: LibrarySelectionBarState | null;
  setBar: Dispatch<SetStateAction<LibrarySelectionBarState | null>>;
  transitionProgress: SharedValue<number>;
} | null>(null);

export const usePlaybackActions = () => {
  const actions = useContext(PlaybackContext);
  if (!actions) throw new Error('Playback actions are unavailable outside PlaybackContext.');
  return actions;
};

export const useRadioPlaybackStatus = () => useContext(RadioPlaybackStatusContext);
