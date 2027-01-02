from __future__ import annotations

import asyncio
import re
from collections.abc import Callable
from typing import Any

from fastapi import FastAPI, HTTPException, Path, Query
from fastapi.middleware.cors import CORSMiddleware

from .ytmusic_provider import CatalogUnavailableError, provider


app = FastAPI(title="YouTube Music Guest Catalog", version="1.0.0")
app.add_middleware(
    CORSMiddleware,
    allow_origins=["*"],
    allow_credentials=False,
    allow_methods=["GET"],
    allow_headers=["*"],
)

REQUEST_TIMEOUT_SECONDS = 20
VIDEO_ID_PATTERN = re.compile(r"^[A-Za-z0-9_-]{6,64}$")


async def run_catalog(operation: Callable[..., Any], *args: object) -> Any:
    try:
        return await asyncio.wait_for(
            asyncio.to_thread(operation, *args),
            timeout=REQUEST_TIMEOUT_SECONDS,
        )
    except TimeoutError as error:
        raise HTTPException(status_code=504, detail="YouTube Music catalog request timed out.") from error
    except CatalogUnavailableError as error:
        raise HTTPException(status_code=502, detail=str(error)) from error


@app.get("/api/health")
async def health() -> dict[str, str]:
    return {"status": "ok", "provider": "youtube-music", "authentication": "guest"}


@app.get("/api/search")
async def search(
    q: str = Query(min_length=1, max_length=200),
    filter: str = Query(pattern="^(songs|albums|artists|playlists|videos)$"),
    limit: int = Query(default=20, ge=1, le=50),
) -> dict[str, list[dict[str, Any]]]:
    return {"items": await run_catalog(provider.search, q.strip(), filter, limit)}


@app.get("/api/songs/{video_id}")
async def song(video_id: str = Path(min_length=6, max_length=64)) -> dict[str, Any]:
    if not VIDEO_ID_PATTERN.fullmatch(video_id):
        raise HTTPException(status_code=422, detail="Invalid YouTube Music video ID.")
    result = await run_catalog(provider.song, video_id)
    if result is None:
        raise HTTPException(status_code=404, detail="Song metadata was not found.")
    return result


@app.get("/api/albums/{browse_id}")
async def album(browse_id: str = Path(min_length=2, max_length=128)) -> dict[str, Any]:
    return await run_catalog(provider.album, browse_id)


@app.get("/api/artists/{browse_id}")
async def artist(browse_id: str = Path(min_length=2, max_length=128)) -> dict[str, Any]:
    return await run_catalog(provider.artist, browse_id)


@app.get("/api/playlists/{playlist_id}")
async def playlist(
    playlist_id: str = Path(min_length=2, max_length=160),
    limit: int = Query(default=100, ge=1, le=500),
) -> dict[str, Any]:
    return await run_catalog(provider.playlist, playlist_id, limit)


@app.get("/api/charts")
async def charts(country: str = Query(default="US", pattern="^[A-Z]{2}$")) -> dict[str, Any]:
    return {"sections": await run_catalog(provider.charts, country)}


@app.get("/api/recommendations")
async def recommendations() -> dict[str, Any]:
    return {"sections": await run_catalog(provider.recommendations)}
