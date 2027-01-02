from __future__ import annotations

from collections.abc import Mapping, Sequence
from typing import Any
from urllib.parse import quote


def _record(value: object) -> Mapping[str, Any] | None:
    return value if isinstance(value, Mapping) else None


def _text(value: object) -> str:
    if isinstance(value, str):
        return value.strip()
    if isinstance(value, (int, float)) and not isinstance(value, bool):
        return str(value)
    return ""


def _first_text(*values: object) -> str:
    return next((text for value in values if (text := _text(value))), "")


def _thumbnail(value: object) -> str:
    if isinstance(value, str):
        return value
    if isinstance(value, Sequence) and not isinstance(value, (str, bytes)):
        urls = [
            _text(record.get("url"))
            for item in value
            if (record := _record(item)) is not None
        ]
        return next((url for url in reversed(urls) if url), "")
    record = _record(value)
    return _text(record.get("url")) if record else ""


def _artists(item: Mapping[str, Any]) -> list[dict[str, str]]:
    raw_artists = item.get("artists")
    if isinstance(raw_artists, Sequence) and not isinstance(raw_artists, (str, bytes)):
        artists: list[dict[str, str]] = []
        for value in raw_artists:
            record = _record(value)
            if record is None:
                continue
            name = _first_text(record.get("name"), record.get("title"))
            if not name:
                continue
            artist_id = _first_text(record.get("id"), record.get("browseId"))
            artists.append({"name": name, **({"id": artist_id} if artist_id else {})})
        if artists:
            return artists

    author = item.get("author")
    if isinstance(author, str) and author.strip():
        return [{"name": author.strip()}]
    if isinstance(author, Sequence) and not isinstance(author, (str, bytes)):
        artists = []
        for value in author:
            record = _record(value)
            if record is None:
                continue
            name = _first_text(record.get("name"), record.get("title"))
            if name:
                artist_id = _first_text(record.get("id"), record.get("browseId"))
                artists.append({"name": name, **({"id": artist_id} if artist_id else {})})
        if artists:
            return artists
    return []


def _duration_seconds(item: Mapping[str, Any]) -> int | None:
    raw_seconds = item.get("duration_seconds", item.get("durationSeconds"))
    if isinstance(raw_seconds, (int, float)) and not isinstance(raw_seconds, bool):
        return max(0, int(raw_seconds))
    duration = _text(item.get("duration"))
    if not duration:
        return None
    pieces = duration.split(":")
    try:
        seconds = 0
        for piece in pieces:
            seconds = seconds * 60 + int(piece)
        return max(0, seconds) if len(pieces) in (2, 3) else None
    except ValueError:
        return None


def _kind(item: Mapping[str, Any]) -> str:
    result_type = _first_text(item.get("resultType"), item.get("type")).lower()
    if result_type in {"song", "video"} or item.get("videoId"):
        return "video" if result_type == "video" else "song"
    if result_type in {"album", "artist", "playlist"}:
        return result_type
    if item.get("playlistId"):
        return "playlist"
    if item.get("browseId"):
        return "artist" if item.get("artist") else "album"
    return "unknown"


def normalize_track(value: object) -> dict[str, Any] | None:
    item = _record(value)
    if item is None:
        return None
    details = _record(item.get("videoDetails"))
    if details is not None:
        item = details
    video_id = _first_text(item.get("videoId"), item.get("id"))
    title = _first_text(item.get("title"), item.get("name"))
    if not video_id or not title:
        return None

    artists = _artists(item)
    artist_names = [artist["name"] for artist in artists]
    raw_album = item.get("album")
    album_record = _record(raw_album)
    album_name = _first_text(
        album_record.get("name") if album_record else raw_album,
        item.get("albumName"),
    )
    album_id = _first_text(album_record.get("id"), album_record.get("browseId")) if album_record else ""
    duration_seconds = _duration_seconds(item)
    explicit = item.get("isExplicit", item.get("explicit"))
    available = item.get("isAvailable")
    if not isinstance(available, bool):
        available = None

    result: dict[str, Any] = {
        "id": f"youtube-music:track:{video_id}",
        "kind": "video" if _kind(item) == "video" else "song",
        "title": title,
        "artists": artists,
        "artist": ", ".join(artist_names) or _first_text(item.get("author"), "Unknown artist"),
        "album": {"name": album_name, **({"id": album_id} if album_id else {})} if album_name else None,
        "durationSeconds": duration_seconds,
        "duration": _text(item.get("duration")) or (f"{duration_seconds // 60}:{duration_seconds % 60:02d}" if duration_seconds is not None else ""),
        "artwork": _thumbnail(item.get("thumbnails") or item.get("thumbnail")),
        "isExplicit": explicit if isinstance(explicit, bool) else None,
        "videoId": video_id,
        "provider": "youtube-music",
        "availability": available,
        "shareUrl": f"https://music.youtube.com/watch?v={quote(video_id, safe='')}",
    }
    if album_id:
        result["albumId"] = album_id
    return result


def normalize_collection(value: object) -> dict[str, Any] | None:
    item = _record(value)
    if item is None:
        return None
    kind = _kind(item)
    if kind in {"song", "video"}:
        return normalize_track(item)
    if kind not in {"album", "artist", "playlist"}:
        return None

    playlist_id = _first_text(item.get("playlistId"))
    browse_id = _first_text(item.get("browseId"), item.get("channelId"))
    identifier = playlist_id if kind == "playlist" else browse_id
    if not identifier:
        identifier = _first_text(item.get("id"))
    title = _first_text(item.get("title"), item.get("name"))
    if not identifier or not title:
        return None

    artists = _artists(item)
    artist_names = [artist["name"] for artist in artists]
    owner = _first_text(item.get("author"), item.get("owner"))
    if isinstance(item.get("author"), Sequence) and not isinstance(item.get("author"), (str, bytes)):
        owner = ", ".join(artist_names)
    track_count = item.get("trackCount", item.get("count"))
    if isinstance(track_count, str):
        digits = "".join(character for character in track_count if character.isdigit())
        track_count = int(digits) if digits else None
    if not isinstance(track_count, int) or isinstance(track_count, bool):
        track_count = None

    return {
        "id": f"youtube-music:{kind}:{identifier}",
        "kind": kind,
        "title": title,
        "subtitle": ", ".join(artist_names) or owner,
        "artists": artists,
        "artwork": _thumbnail(item.get("thumbnails") or item.get("thumbnail")),
        "trackCount": track_count,
        "owner": owner,
        "playlistId": playlist_id or None,
        "browseId": browse_id or None,
        "provider": "youtube-music",
        "shareUrl": f"https://music.youtube.com/playlist?list={quote(playlist_id, safe='')}" if playlist_id else None,
    }


def normalize_items(values: object) -> list[dict[str, Any]]:
    if not isinstance(values, Sequence) or isinstance(values, (str, bytes)):
        return []
    items: list[dict[str, Any]] = []
    seen: set[str] = set()
    for value in values:
        item = normalize_collection(value)
        if item is None or item["id"] in seen:
            continue
        seen.add(item["id"])
        items.append(item)
    return items


def normalize_track_list(values: object) -> list[dict[str, Any]]:
    if not isinstance(values, Sequence) or isinstance(values, (str, bytes)):
        return []
    tracks: list[dict[str, Any]] = []
    seen: set[str] = set()
    for value in values:
        track = normalize_track(value)
        if track is None or track["id"] in seen:
            continue
        seen.add(track["id"])
        tracks.append(track)
    return tracks


def normalize_sections(value: object, default_title: str) -> list[dict[str, Any]]:
    sections: list[dict[str, Any]] = []
    candidates = value if isinstance(value, Sequence) and not isinstance(value, (str, bytes)) else [value]

    for index, candidate in enumerate(candidates):
        record = _record(candidate)
        if record is None:
            continue
        title = _first_text(record.get("title"), record.get("name"), default_title if index == 0 else "")
        contents = record.get("contents", record.get("items"))
        if isinstance(contents, Sequence) and not isinstance(contents, (str, bytes)):
            items = normalize_items(contents)
            if items:
                sections.append({"title": title or default_title, "items": items})
                continue

        nested_sections = record.get("sections")
        if isinstance(nested_sections, Sequence) and not isinstance(nested_sections, (str, bytes)):
            sections.extend(normalize_sections(nested_sections, title or default_title))
            continue

        for key, nested in record.items():
            if key in {"countries", "country", "title", "name", "header", "sections"}:
                continue
            nested_record = _record(nested)
            if nested_record is not None:
                nested = nested_record.get("items", nested_record.get("contents", []))
            items = normalize_items(nested)
            if items:
                section_title = _first_text(nested_record.get("title") if nested_record else "", key.replace("_", " ").title())
                sections.append({"title": section_title, "items": items})

        direct_items = normalize_items([candidate])
        if direct_items:
            sections.append({"title": title or default_title, "items": direct_items})

    return sections
