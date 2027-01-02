# Architecture map

The facade is designed to let an external Rust host use the guest backend while keeping Sonora's provider contracts intact.

```text
host input: search string -------------------------> GuestEngine::search
                                                       |
                                                       v
                                                   MusicApi
                                                       |
                                                       v
                                           normalized Track entries
                                                       | choose Track.id
                                                       v
host playback commands -> Player::load / seek / pause
                                                       |
                                                       v
                                                 engine::Fetch
                                                       |
                                                       v
                                        YouTube ranged audio source
                                                       |
                                                       v
                                 sound stream -> decoder -> output device
                                                       |
                                                       v
                                     PlaybackEvents back to the host
```

## Ownership by layer

- **Facade:** `crates/guest-engine` creates an anonymous session, exposes catalog access, and starts player/event pairs.
- **Provider:** `crates/youtube` maps YouTube Music catalog and feature requests to Sonora's normalized data types. Its `playback` adapter implements `engine::Fetch`.
- **Shared contracts:** `crates/music` defines provider, catalog, token, player, and playback-event interfaces.
- **Playback control:** `crates/engine` owns loading, preload, seek coordination, and engine events.
- **Audio:** `crates/sound` owns progressive/ranged reads, decoding, resampling, and native output.
- **Token host:** `GuestEngine::start_token_bridge` connects `music::potoken` to a host `TokenSource`. A host can use `integrations/potoken.js` inside its own real browser/WebView implementation.

## Main host calls

1. Construct `GuestEngine` on a Tokio runtime.
2. Call `search(query)` or `api()` for catalog/feature requests.
3. Take a playable entry's `Track.id`.
4. Call `start_playback(config)`, then `Player::load(&id, position, seamless)`.
5. Consume `PlaybackEvents::next()` and route events to the host UI.
6. If the host supports proof-of-origin token minting, start one token bridge task and keep it alive during playback.

The `search_and_play` example follows this flow. The host owns presentation, queue policy, and any native browser event loop.

## Data boundary

- **Entries in:** the facade accepts a search string; `api()` exposes the richer Sonora `MusicApi` methods. Returned values are `music::Track`, `Album`, `Artist`, `Playlist`, and related normalized models.
- **Playback in:** the host takes a returned provider `TrackId` and passes it to `Player::load`, `load_paused_at`, or `preload`, with a position and optional seamless/segue flag. Other inputs are transport commands such as pause, play, seek, and gain.
- **Outputs:** catalog calls return normalized models. Playback emits `PlaybackEvent` values (load state, position, duration, completion, errors, and device changes) and decoded samples go to the native system output device.
- **Optional proof token:** a `TokenSource` receives a string binding and returns `Some(token)` or `None`. It is host-provided because opening and polling a native browser window depends on that host's UI thread.
