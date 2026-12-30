# Development guide

How apple-music-rust is built, configured and organised. For what the app does, see the
[README](../README.md).

> **Status: alpha.** The automatic tests don't replace a check with a real account and a real
> audio device. The network and playback parts depend on Apple services that have no stable
> documentation and can change without notice.

- [Build and run](#build-and-run)
- [Command line](#command-line)
- [Configuration](#configuration)
- [Architecture](#architecture)
- [Playback](#playback)
- [Apple Music services](#apple-music-services)
- [Local library and sync](#local-library-and-sync)
- [Tests](#tests)
- [Keeping secrets out](#keeping-secrets-out)
- [Licences](#licences)

## Build and run

You need Rust 1.90 or newer, plus the MSVC toolchain on Windows or these packages on
Debian and Ubuntu (other distributions have equivalents):

```bash
sudo apt-get install -y build-essential libasound2-dev pkg-config libxkbcommon-dev \
  libwayland-dev libxrandr-dev libx11-dev libxi-dev libxcursor-dev \
  libvulkan-dev mesa-vulkan-drivers
```

```bash
cargo build --release -p am-app        # target/release/apple-music-rust
bash scripts/package-linux.sh deb target/release/apple-music-rust linux-x64   # or tar, rpm: in dist/
./scripts/install-linux.sh             # builds and installs for this Linux user
```

SQLite is bundled. `rust-glass` is a local copy in `vendor/`, chosen by `[patch.crates-io]` in
`Cargo.toml`. Fonts placed in `assets/fonts/` are compiled into the program. Without San
Francisco there or on the system, `crates/am-ui/src/apple_fonts.rs` takes it from Apple.

`am_config::Paths::resolve()` decides where everything lives:

| File or folder | Content |
|---|---|
| `config.toml` | settings |
| `session.json` and the device files | credentials and device state, kept on this computer only |
| `ui-state.json` | window, page, queue, position, shuffle and repeat |
| `tokens/`, `artwork/`, `logs/` | caches and logs |
| SQLite database | library, history, favourites and song analysis |

## Updates

At start, and every six hours, `crates/am-ui/src/update.rs` asks GitHub for the latest release of
the repository named in `Cargo.toml`. A newer version is offered with *Install Now* or *Remind Me
Later* (a day; a later version asks again at once). The button in the settings asks on demand.

- On Windows the program downloads `apple-music-rust-windows-<arch>.exe` beside itself, checks it
  against the SHA-256 digest GitHub gives, takes the place of the running file and restarts. On
  Linux and macOS the page of the release is opened.
- Only the program file changes: settings, database, session, logs and downloads are left alone.
- The releases must be public, because the app carries no token.
- To publish one, raise `version` in `Cargo.toml` and push a tag `v<version>`.
- A development build can use another HTTPS endpoint by setting `AM_UPDATE_URL` before launch.
  It must return the GitHub latest-release JSON shape (`tag_name`, `html_url`, and `assets` with
  `name`, `browser_download_url`, `size`, and a `sha256:` `digest`). Windows installs only the
  architecture-specific executable names listed in `crates/am-ui/src/update.rs` and verifies the
  digest. If the variable is unset, the repository in `Cargo.toml` remains the source.

For example, in a terminal:

```sh
AM_UPDATE_URL=https://updates.example.org/repos/my-app/releases/latest cargo run -p am-app
```

## Command line

| Option | What it does |
|---|---|
| `--open <link>` | opens an Apple Music link, in the window already open if there is one |
| `--login` | saves a session from a cookie; enough for the catalogue, not for playback |
| `--cookie <value>` | the value of the `media-user-token` cookie |
| `--cookie-file <file>` | a `cookies.txt` file in Netscape format |
| `--login-password` | signs in with email and password, with two-factor codes |
| `--email <email>` | the email for `--login-password` |
| `--whoami`, `--logout` | checks or deletes the saved session |
| `--devices` | lists the audio outputs and the formats they declare |
| `--scan <text>` | shows the real quality of the first results |
| `--search <text>` | searches the catalogue |
| `--lyrics <id>` | checks that Apple has the lyrics of a song |
| `--probe <id>` | tries the lossless path on a song |
| `--play <id>`, `--play-file <path>` | plays a song or a local file for a few seconds |
| `--exclusive` | with `--play`, forces exclusive access |
| `--seconds <n>` | how long the last three last: 2 for `--probe`, 8 for `--play` |
| `--storefront <XX>` | forces the storefront, such as `it` |
| `--version`, `--help` | version and help |

## Configuration

The file is optional: without it, or if it isn't valid, the defaults are used and a warning is
logged. Unknown keys are rejected, so a typo doesn't go unnoticed. The schema is in
`crates/am-config/src/lib.rs`, and [config.example.toml](config.example.toml) has every key.

**`[audio]`**

| Key | Default | Meaning |
|---|---|---|
| `output_mode` | `shared` | `shared` for the system mixer, `exclusive` for bit-perfect output |
| `mode` | `pure-lossless` | `pure-lossless` or `automix` |
| `volume` | `1.0` | digital gain; 1.0 leaves the samples alone |
| `volume_step` | `0.05` | step of the mouse wheel and shortcuts, from 0.01 to 0.5 |
| `device` | none | stable name of the output device |
| `buffer_frames` | `2048` | frames decoded ahead, from 64 to 65536 |
| `allow_conversion` | `true` | converts when song and device differ |
| `exclusive_fallback` | `true` | falls back to shared if exclusive access fails |
| `minimum_tier` | none | lowest quality to accept |
| `resume_last_queue` | `true` | brings the queue back at start-up |
| `transition` | `none` | between songs: `none`, `fade` or `auto-mix` |
| `fade_secs` | `6.0` | length of the fade, from 1 to 12 |
| `mix_length` | `medium` | length of AutoMix: `short` (about 10 s), `medium` (20) or `long` (30) |

**`[apple_music]`**

| Key | Default | Meaning |
|---|---|---|
| `storefront` | none | detected from the account, or set here |
| `language` | `en-US` | language of titles and descriptions |
| `format` | `hi-res` | `normal`, `lossless`, `hi-res` or `dolby` |
| `download_concurrency` | `4` | downloads at the same time |
| `token_refresh_skew` | `600` | seconds before expiry at which the token is renewed |
| `prefer_high_res` | `true` | prefers the Hi-Res version |
| `cache_track_in_ram` | `false` | keeps the current song in RAM, for slow connections |

**`[automix]`**

| Key | Default | Meaning |
|---|---|---|
| `enabled` | `true` | allows transitions |
| `profile` | `intelligent` | how they are chosen |
| `crossfade_secs` | `6.0` | overlap, from 0 to 30 |
| `beat_match` | `true` | follows the tempo of the next song |
| `max_tempo_delta` | `0.06` | largest tempo change, as a fraction |
| `harmonic_only` | `false` | only mixes compatible keys |
| `prefetch_analysis` | `true` | analyses songs as they enter the queue |

**`[library]`**

| Key | Default | Meaning |
|---|---|---|
| `folders` | `[]` | folders to scan |
| `watch` | `false` | watches them for changes |
| `extensions` | the common audio ones | files to import |
| `min_file_bytes` | `4096` | ignores smaller files |
| `import_sample_kind` | `s16` | PCM format declared for imports |

**`[ui]`**

| Key | Default | Meaning |
|---|---|---|
| `dark` | `false` | dark theme |
| `scale` | `1.0` | interface scale |
| `show_diagnostics`, `debug` | `false` | extra audio information |
| `row_height` | `36.0` | height of the rows |
| `playlist_sort` | `{}` | order of each playlist, as `id = "title:desc"` |

Some keys are read but not used everywhere yet: `audio.mode`, `audio.allow_conversion`,
`audio.minimum_tier`, `download_concurrency`, `token_refresh_skew`, `prefer_high_res`, most of
`automix`, `library.folders`, `library.watch`, `library.import_sample_kind`, `ui.scale`,
`ui.row_height` and `ui.show_diagnostics`. Check before relying on them.

`AM_LOG` sets the log filter. The other `AM_…` variables are overrides for diagnostics,
described where the code reads them; dumps and session files made with them are private.

## Architecture

Dependencies only point down: no crate knows about the ones above it.

```text
am-app
 └── am-ui
      └── am-catalog ──> am-applemusic ──> am-auth ──> am-fps
           ├── am-cloudsync
           ├── am-local ──> am-meta
           └── am-db
      └── am-audio ──> am-output
           └── am-automix ──> am-analysis
am-core and am-config are used everywhere
```

| Crate | What it does |
|---|---|
| `am-core` | domain model: identifiers, codecs, sample rates, quality |
| `am-config` | typed settings and paths |
| `am-db` | SQLite: library, history, favourites, caches |
| `am-auth`, `am-fps` | sign-in, device identity, session and playback keys |
| `am-applemusic` | catalogue client, HLS manifests, streaming, lyrics, artwork |
| `am-cloudsync` | library sync and uploads |
| `am-output` | devices: WASAPI, ALSA and CPAL |
| `am-audio` | decoders, ring buffer, transport, equalizer, effects |
| `am-analysis` | tempo, beats, key, energy, loudness, structure |
| `am-automix` | chooses how two songs join, and renders it |
| `am-catalog` | one face for Apple's catalogue and the local library |
| `am-local`, `am-meta` | local files, tags and covers |
| `am-platform` | what differs between systems |
| `am-ui` | the interface, on `rust-glass` |
| `am-app` | the program: arguments, runtime, wiring |
| `am-tests` | tests across crates |

- `am-audio` doesn't know `am-applemusic`: every song is a `TrackSource`.
- `am-automix` prepares audio, and never touches the device.
- Libraries use `thiserror`; only the program uses `anyhow`.
- The engine has a control loop, a decoder thread per deck and the output callback. No network
  and no blocking work in the callback.
- The account snapshot runs at most every five seconds, one at a time. Generation counters drop
  late answers, and a failed read never clears what is already on screen.
- Session and state files are written to a temporary file, then renamed.
- The interface is written in English and translated by `crates/am-ui/src/translations.txt`.
  A test checks that every text is there.

## Playback

```text
play(track)
  ├─ local  → Engine::load_file
  └─ Apple  → AppleTrackSource::open → manifest → rendition → segments, one at a time
Engine::load(source)
  ├─ diagnostics::plan
  ├─ output: WASAPI, ALSA or CPAL
  ├─ decoder thread → lock-free ring buffer
  └─ equalizer, effects, volume, transitions, conversion
```

| System | Shared | Exclusive |
|---|---|---|
| Windows | CPAL → WASAPI | WASAPI, event-driven |
| Linux | CPAL → PipeWire or PulseAudio | ALSA `hw:`, asking the sound server for the card |
| macOS | CPAL → Core Audio | Core Audio in hog mode, physical format at the rate of the song |

In exclusive mode, the *Bit-perfect* switch of the settings, `DirectPacker` hands the decoded
samples to the device without passing from the mixer: equalizer, effects, even volume and
transitions don't apply. The device is given back when the music pauses.

- Shared output is never bit-perfect: the system mixer is in the path.
- `PathReport::is_bit_perfect` needs the rate of the song, a layout with room for all its bits,
  the volume at its maximum and exclusive access. A song of 16 bits in a container of 24 or 32
  is intact: the added bits are zeros. It comes from what the device accepted; the proof from
  end to end is `crates/am-output/tests/loopback.rs`, which records a virtual cable in the CI (on Linux: `scripts/loopback-vm.sh`).
- On macOS samples travel as floats, exact up to 24 bits: a song of 32 is reported as changed.
- Codec, rate, depth and channels come from the manifest or the file. An unknown rendition is
  treated as AAC.
- Dolby Atmos plays as the two-channel mix made for headphones. Surround files are folded down
  on stereo outputs.
- With AutoMix, `Engine::queue_blend` puts the prepared passage in place of the end of the song.
  If it isn't ready in time, a short fade takes over.
- `cache_track_in_ram` has no size limit and can take a lot of memory with Hi-Res songs.

## Apple Music services

None of this is a public, stable interface. The modules named here are the reference.

**Catalogue** (`am-applemusic`). REST on `amp-api.music.apple.com`: search, songs, albums,
artists, playlists, stations, charts, editorial pages, lyrics, and the user's library, pins,
ratings and history under `/v1/me`. Lists are paged through `next`. `songs` and
`library-songs` are different types: a song uploaded by the user only has a library ID.
A `401` renews the token once, `429` and `5xx` back off, `404` isn't retried.

**Sign-in** (`am-auth`). Email and password go only to Apple, through SRP and with two-factor
codes. The session is stored on this computer, readable by its owner only on Unix and with the
permissions of the user's folder on Windows. It is renewed only when Apple's server refuses
it, because the tokens that renew it work once.

**Streaming** (`am-applemusic`, `am-fps`). HLS with fragmented MP4, read by byte range. Library
songs that aren't in the catalogue go through `webPlayback`.

**Playlists** (`playlist_edit.rs`). Create, add, remove, reorder and delete under
`/v1/me/library/playlists`. Reordering writes the whole order again.

**Library sync** (`am-cloudsync/src/daap.rs`). The app needs it: without a first successful
connection it shows the sign-in page, or one to try again. After that, a network failure
doesn't close anything. Things worth knowing:

- `ulid` is the REST ID, `miid` the numeric cloud ID used by edits, `mper` the 64-bit persistent
  ID, `minm` the name.
- Every added or moved pin needs a **new** location UUID: with an old one the server answers
  "done" and does nothing.
- The snapshot is read again after every edit.
- The server ignores offset and limit on stations, so their songs are paged locally.

**Uploads** (`sgcourier.rs`). The user's own files go to their iCloud library in steps that the
server drives: request, hash, fingerprint, upload, report. An upload is finished only after
`all-work-completed`, not when an HTTP call succeeds. The fingerprint is synthetic, and this
path is still experimental.

**Stations** (`stations.rs`). *Create Station* uses the station of the song, `ra.<song id>`, like
Apple's web player. Genius stations made in the past are still read and played.

**Artwork and lyrics.** Artwork addresses have `{w}`, `{h}`, `{c}` and `{f}` to fill in. Lyrics are
TTML, word by word when Apple has the timing.

## Local library and sync

- Scanning reads tags with `am-meta`, updates the database and doesn't follow symlink loops.
- A local song and its uploaded copy are matched by title, artist and length, within about
  three seconds.
- A partial answer from the cloud never deletes local rows.
- Anything that deletes asks for confirmation.

## Tests

```bash
cargo fmt --all --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
```

CI runs them on Windows and Linux, then makes a release build.

- `am-audio/tests/transport.rs`: transport, seeking, gapless playback, exact samples.
- `am-audio/tests/realtime_alloc.rs`: no allocations on the real-time path.
- `am-tests/tests/`: scanning, catalogue, engine and interface state together.

**README clips.** `cargo test -p am-ui --lib record_readme -- --ignored` records `docs/media`; it
needs a GPU and ffmpeg. With `AM_SESSION` set to the path of a `session.json` the pages are the ones
of that account, read only; without it, songs are invented. `AM_CLIPS=02,14` records only some.

## Keeping secrets out

Never commit or paste into an issue: passwords, cookies, tokens, `session.json`, device files,
account identifiers, network dumps or personal paths. Test vectors in `testdata/` hold no
account data. Before every commit, check that none of these slipped in.

## Licences

The project's own code is **MIT OR Apache-2.0**. `am-fps` adapts parts of kotone (MIT) and `am-auth`
derives from hiro (AGPL-3.0-only), whose terms apply to a build that includes it.
[LICENSE-THIRD-PARTY.md](../LICENSE-THIRD-PARTY.md) has the details: read it before distributing
anything. This project is not affiliated with Apple.
