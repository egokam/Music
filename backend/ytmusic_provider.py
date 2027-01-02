from __future__ import annotations

from threading import RLock
from time import monotonic
from typing import Any, Callable

from ytmusicapi import YTMusic

from .normalization import normalize_items, normalize_sections, normalize_track, normalize_track_list


class CatalogUnavailableError(RuntimeError):
    """Raised when the unauthenticated YouTube Music catalog cannot answer."""


class YouTubeMusicProvider:
    def __init__(self) -> None:
        # Guest mode is intentional: no auth, cookies, or OAuth credentials.
        self._client = YTMusic()
        self._lock = RLock()
        self._cache: dict[str, tuple[float, Any]] = {}
        self._cache_ttl_seconds = 120

    def _cached(self, key: str, operation: Callable[[], Any]) -> Any:
        with self._lock:
            cached = self._cache.get(key)
            if cached and cached[0] > monotonic():
                return cached[1]
            try:
                value = operation()
            except Exception as error:
                raise CatalogUnavailableError("YouTube Music catalog request failed.") from error
            self._cache[key] = (monotonic() + self._cache_ttl_seconds, value)
            return value

    def search(self, query: str, filter_name: str, limit: int) -> list[dict[str, Any]]:
        key = f"search:{filter_name}:{query.casefold()}:{limit}"
        values = self._cached(
            key,
            lambda: self._client.search(query, filter=filter_name, limit=limit),
        )
        return normalize_items(values)

    def song(self, video_id: str) -> dict[str, Any] | None:
        value = self._cached(f"song:{video_id}", lambda: self._client.get_song(video_id))
        return normalize_track(value)

    def album(self, browse_id: str) -> dict[str, Any]:
        value = self._cached(f"album:{browse_id}", lambda: self._client.get_album(browse_id))
        if not isinstance(value, dict):
            return {"album": None, "tracks": []}
        albums = normalize_items([{
            "resultType": "album",
            "browseId": value.get("browseId", browse_id),
            "title": value.get("title"),
            "artists": value.get("artists"),
            "thumbnails": value.get("thumbnails"),
            "trackCount": value.get("trackCount"),
        }])
        return {
            "album": albums[0] if albums else None,
            "tracks": normalize_track_list(value.get("tracks")),
        }

    def artist(self, browse_id: str) -> dict[str, Any]:
        value = self._cached(f"artist:{browse_id}", lambda: self._client.get_artist(browse_id))
        if not isinstance(value, dict):
            return {"artist": None, "tracks": [], "albums": []}
        songs = value.get("songs")
        songs_record = songs if isinstance(songs, dict) else {}
        albums = value.get("albums")
        albums_record = albums if isinstance(albums, dict) else {}
        artists = normalize_items([{
            "resultType": "artist",
            "browseId": value.get("channelId", browse_id),
            "title": value.get("name"),
            "thumbnails": value.get("thumbnails"),
            "author": value.get("name"),
        }])
        return {
            "artist": artists[0] if artists else None,
            "tracks": normalize_track_list(songs_record.get("results")),
            "albums": normalize_items(albums_record.get("results")),
        }

    def playlist(self, playlist_id: str, limit: int) -> dict[str, Any]:
        value = self._cached(
            f"playlist:{playlist_id}:{limit}",
            lambda: self._client.get_playlist(playlist_id, limit=limit),
        )
        if not isinstance(value, dict):
            return {"playlist": None, "tracks": []}
        playlist = normalize_items([{
            "resultType": "playlist",
            "playlistId": value.get("id", playlist_id),
            "title": value.get("title"),
            "author": value.get("author"),
            "thumbnails": value.get("thumbnails"),
            "trackCount": value.get("trackCount"),
        }])
        return {"playlist": playlist[0] if playlist else None, "tracks": normalize_track_list(value.get("tracks"))}

    def charts(self, country: str) -> list[dict[str, Any]]:
        value = self._cached(f"charts:{country}", lambda: self._client.get_charts(country=country))
        return normalize_sections(value, "YouTube Music charts")

    def recommendations(self) -> list[dict[str, Any]]:
        get_home = getattr(self._client, "get_home", None)
        if not callable(get_home):
            raise CatalogUnavailableError("This ytmusicapi version does not expose guest recommendations.")
        value = self._cached("recommendations", lambda: get_home(limit=4))
        return normalize_sections(value, "YouTube Music picks")


provider = YouTubeMusicProvider()
