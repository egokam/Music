# Portable YouTube guest engine

This archive packages a local YouTube guest backend and the Rust crates it needs, plus a host-facing facade. It is a source workspace, not a prebuilt binary. It can be extracted and built outside the Sonora checkout.

## Layout

- `crates/guest-engine`: host API (`GuestEngine`, `TokenSource`, and `start_token_bridge`).
- `crates/youtube`: YouTube Music provider, catalog, guest session, Cast, and stream adapter.
- `crates/engine`: shared playback command/event engine.
- `crates/sound`: progressive stream, decoder, resampling, and native audio output.
- `crates/music`: provider contracts, normalized entries, token bridge, credentials, and vault.
- `crates/lyrics`, `crates/widevine`: required shared libraries. Widevine's CDM feature remains off.
- `integrations/potoken.js`: Sonora's browser-page script, for hosts that choose to build a WebView-backed `TokenSource`.

## Build and run

Use Rust 1.100 or newer with Cargo. On Linux, install the native development libraries required by ALSA/PulseAudio and an audio backend. macOS and Windows use their platform audio backends. The archive includes the Rust source for the engine; Cargo downloads its third-party Rust dependencies.

```sh
cargo check -p sonora-yt-guest-engine
cargo run -p sonora-yt-guest-engine --example search_and_play -- "artist song"
```

The example creates a guest session, searches, prints normalized track entries, then starts a player and prints playback events. A host can instead use `GuestEngine::api()` and `start_playback()` directly.

## Inputs and outputs

| Call | Input | Output |
| --- | --- | --- |
| `GuestEngine::new()` | Tokio runtime | Guest backend session or an error |
| `search(query)` | UTF-8 search text | `Vec<music::Track>`; each entry has title/name, artists, album, duration, playability, and an optional provider `TrackId` |
| `api()` | None | `Arc<dyn MusicApi>` for other catalog methods such as album, artist, playlist, and radio reads |
| `start_playback(config)` | `PlaybackConfig` | `(Player, PlaybackEvents)` pair |
| `Player::load(track_id, at, seamless)` | Search result's `Track.id`, start position, and join flag | Fire-and-forget command; details arrive as playback events |
| `PlaybackEvents::next()` | None | Loading/playing/paused/position/length/download/end/error/output events |
| `TokenSource::mint(binding)` | YouTube token binding | Optional proof-of-origin token string |

The player sends decoded audio to the machine's system audio device. Metadata and playback status are separate outputs: track entries come from `MusicApi`, while sound is delivered by the native audio backend. The host decides how to render entries, maintain a queue, and display events.

## Token host integration

The guest provider uses Sonora's shared proof-of-origin request/cache bridge. `start_token_bridge()` forwards token requests to a host implementation of `TokenSource`. The host owns browser creation and UI-thread/event-loop rules; this keeps the core crate free of GPUI and makes it usable by different applications. The included `integrations/potoken.js` is the page script used by Sonora's existing WebView flow.

Without a token source, YouTube may reject stream requests that require a minted proof-of-origin token. A host that needs reliable playback should implement `TokenSource` with a browser-backed minting path and keep its bridge task alive. This is the host-specific integration point.

## Data and platform notes

`GuestEngine::new()` stores its guest marker and provider cache under the separate `sonora-yt-guest-engine` per-user data/cache directories, then starts YouTube Cast discovery. Use `GuestEngine::with_storage(data_dir, cache_dir)` for explicit locations; the data directory must be under the platform's private data directory. Audio output is native to the current system; the source is portable across the supported Linux, macOS, and Windows targets, while each target still needs its ordinary native build/runtime prerequisites.

The archive is licensed GPL-3.0-or-later. It contains local Sonora crate source and pins external dependencies in its workspace manifest; it does not contain the Sonora UI or GPUI state layer.
