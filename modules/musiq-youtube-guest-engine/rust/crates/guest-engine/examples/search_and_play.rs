use std::time::Duration;

use anyhow::{Context, Result};
use music::{PlaybackEvent, TrackId};
use sonora_yt_guest_engine::{GuestEngine, default_playback_config};

#[tokio::main]
async fn main() -> Result<()> {
    let query = std::env::args().skip(1).collect::<Vec<_>>().join(" ");
    anyhow::ensure!(
        !query.trim().is_empty(),
        "usage: cargo run --example search_and_play -- <query>"
    );

    let backend = GuestEngine::new().await?;
    let tracks = backend.search(&query).await?;
    for (index, track) in tracks.iter().enumerate() {
        println!(
            "{index}: {} — {} [{}]",
            track.name,
            track.artists,
            track
                .id
                .as_ref()
                .map(ToString::to_string)
                .unwrap_or_default()
        );
    }
    let track = tracks
        .into_iter()
        .next()
        .context("no playable search results")?;
    let id: &TrackId = track
        .id
        .as_ref()
        .context("first result has no provider id")?;

    let (player, mut events) = backend.start_playback(default_playback_config());
    player.load(id, Duration::ZERO, false)?;
    while let Some(event) = events.next().await {
        let ended = matches!(
            event,
            PlaybackEvent::Ended { .. } | PlaybackEvent::Unavailable { .. }
        );
        println!("{event:?}");
        if ended {
            break;
        }
    }
    Ok(())
}
