# Spotify Client Migration Work Plan

**Status:** A Mystify-backed development slice is wired: Spotify device-code sign-in and cancellation, saved-session restore/sign-out, Spotify Home and Search conversion, the saved-playlist list/detail path, Spotify stream playback, and Mystify’s lyrics engine for Spotify and local files. Spotify mode omits the unsupported New/Browse page and links Radio to Spotify. The Mystify auth adapter prefers a same-account Spotify Desktop session for PlayPlay licensing when present, then falls back to the approved device session. Spotify library collections and the broader Apple cleanup remain future work. The private Spotify lyrics route and community sources are not approved for distribution; this remains a local development build.

**Planning date:** 2026-12-30

**Product target:** Keep the current native Rust app’s layout, typography, glass treatment, navigation, artwork-driven colors, and local-library experience. Replace Apple Music account/catalog behavior with a Spotify account and Spotify-backed data. Keep local audio available, including a top-right “Skip for now” path from onboarding. Do not make the app local-only.

**Design references:** The user-provided screenshots are in [`UI/`](UI/): `Home.png`, `New.png`, `Radio.png`, `Search.png`, and `Player.png`. They are reference assets and should not be overwritten by implementation screenshots.

## 1. What the workspace does today

The app is an 18-crate Rust workspace. Its UI is in `am-ui`, the executable and service wiring are in `am-app`, shared models are in `am-core`, SQLite persistence is in `am-db`, and the audio device/decoder stack is in `am-audio` plus `am-output`.

The main architecture boundary is not currently provider-neutral in practice:

- `am-catalog` is described as a facade for Apple Music and local files, but most of its remote methods are explicitly Apple operations.
- `am-ui` directly depends on `am-applemusic`, `am-auth`, and `am-cloudsync`; a large part of `am-ui/src/lib.rs` owns Apple sessions, account sync, Apple catalog requests, and playback decisions.
- `am-app/src/main.rs` loads Apple session files, constructs `AppleClient`, prepares FairPlay key services, and exposes Apple-specific CLI commands.
- `am-audio` is reusable for local files. Its `TrackSource` abstraction accepts decoded sources, but the Apple streaming source is implemented in `am-applemusic`, not in the engine.
- Local files already have an import/edit/library path and a playback branch. `play_inner` recognizes `local:<id>`, resolves its file path, and loads it through the local decoder.
- Local track lyrics can be authored in the app, and Mystify-compatible local sidecars and embedded tags are read through the safe local-file path. Apple catalog tracks use `Catalog::lyrics`; Spotify tracks use Mystify’s Spotify lyrics loader.
- The UI uses the vendored `rust-glass` framework. The screen composition, fonts, sizes, colors, and animation behavior can remain in place while page data and provider actions change.

## 2. External feasibility gates

These are product and platform gates, not implementation details to defer until release.

### 2.1 Spotify authorization and app approval

The user selected a Mystify-style backend. Mystify’s current source implements Spotify device authorization with a hard-coded desktop client ID, and can also read and refresh the Spotify desktop client’s local `dbrts` session. That is different from a registered app using Authorization Code with PKCE. The current adapter starts with device authorization and, for playback, uses Mystify’s `AuthSession::saved()` same-account fallback when Spotify Desktop session material exists; it falls back to the approved device session otherwise. This local fallback is optional and is not a supported public integration. See Mystify’s [login code](https://github.com/Angelydapeely56/Mystify/blob/main/crates/mystify-core/src/login.rs) and [session code](https://github.com/Angelydapeely56/Mystify/blob/main/crates/mystify-core/src/auth.rs).

Do not block the local backend spike on a Spotify Client ID: the Mystify source does not use a user-supplied Dashboard Client ID for its device flow. For any later supported Web API/PKCE alternative, obtain a Client ID and register the callback; never ship a Client Secret.

### 2.2 A native replacement-style client needs written permission

Spotify’s current Developer Policy says an app must not mimic or replace Spotify’s core experience without prior written permission. It also requires the app to be visually distinguishable from Spotify. The app’s current Apple Music-like layout is a useful visual distinction, but Apple logos and Apple Music naming must be removed; the product must not imply it is an official Spotify app. The policy also prohibits altering Spotify content, mixing or segueing Spotify audio with other audio, and integrating Spotify with another service’s content, including lyrics. See the [Spotify Developer Policy](https://developer.spotify.com/policy).

Spotify’s December 8, 2026 announcement says the revised terms take effect for existing developers on **January 7, 2027**, while new developers must comply from sign-up. Since this project has not registered a Spotify app yet, treat the revised policy as applicable when the user registers. See Spotify’s [policy update notice](https://developer.spotify.com/blog/2026-12-08-updates-to-spotify-for-developers).

The requested native player, custom player effects, AutoMix, and third-party lyrics need written permission before they are represented as shippable Spotify features. Keep the existing UI affordances for local playback where they remain valid. For Spotify playback, do not apply effects, crossfades, AutoMix, or local/Spotify mixed queues unless Spotify gives written approval for that behavior.

### 2.3 Mystify-style backend is the selected direction

Mystify’s documented implementation uses OAuth/device-session code, `spclient`, persisted Pathfinder GraphQL operations, PlayPlay stream handling, and its own Rust playback/audio pipeline. The user wants this backend model for the app. This means the implementation is not the Spotify Web API + Soloist design described earlier: catalog, playlist, playback, and player state must be adapted from Mystify’s backend layers, while the existing `rust-glass` UI and local-file path remain in this app.

Before copying source, preserve Mystify’s MIT notices and audit each crate’s bundled data and third-party licenses. The repo’s PlayPlay resource notice identifies separate non-commercial share-alike material; do not copy that material into a distributable build without confirming the license permits the intended use. Keep Mystify code behind an `am-spotify` boundary instead of coupling UI code directly to its private protocol types.

This is a technically distinct and less stable route: the internal endpoints and desktop session format can change without notice. Soloist is not the selected backend. A local development spike can establish whether the code can be adapted; no public Spotify approval or permission is inferred from Mystify’s public availability.

### 2.4 Spotify endpoint availability depends on the access tier

The December 2026 tier split affects documented Web API integrations: current **Personal** docs do not list New Releases or Recommendations, while **Business** docs do. Personal access is for non-commercial personal projects, requires the app owner to have Premium, and permits the owner plus five added users. Business access is for a registered business and requires verification and integration approval. These endpoint lists do not describe Mystify’s private `spclient`/Pathfinder routes and do not approve those routes. See Spotify’s [access tiers](https://developer.spotify.com/personal/documentation/web-api/concepts/access-tiers), [Personal API reference](https://developer.spotify.com/personal/documentation/web-api/reference), and [Business API reference](https://developer.spotify.com/business/documentation/web-api/reference).

These Personal/Business endpoint restrictions apply if a supported Web API adapter is used. For the selected Mystify-style backend, verify actual Home/New/Radio behavior in the source and isolate it behind provider capability flags; do not mistake private endpoint availability for Spotify approval.

### 2.5 Mystify is the selected backend reference, not an integration permission

[Mystify](https://github.com/Angelydapeely56/Mystify) is unusually close to this workspace: its architecture guide describes a native Rust `wgpu` app using vendored `rust-glass`, local files, Spotify pages, a player, lyrics, and artwork-driven themes. Its feature list is useful as a product comparison for folder scanning, account-free local playback, queue behavior, dynamic cover colors, and layout customization.

The user’s choice is to adopt this backend model, so the implementation will audit and adapt the relevant crates rather than use Mystify only as a UI reference. Its `MIT` source license permits code reuse with the required notices, but bundled resources/dependencies have separate licenses. This choice does not establish Spotify’s approval for private endpoints or a replacement-style client. Do not copy Mystify branding or assets.

The repository declares MIT for its own code, but it also lists separate third-party resources and licenses. Any future request to reuse code/assets would need a file-by-file license and provenance review; the current plan is to implement against this app’s existing code and official Spotify interfaces.

### 2.6 Mystify lyrics engine: implementation and data flow

The active implementation is adapted from `vendor/mystify-backend/crates/mystify-core/src/lyrics.rs`. It is a hybrid loader, not a single lyrics API:

1. For Spotify tracks, it requests Spotify’s timed `spclient` `color-lyrics/v2` response through Mystify’s authenticated client.
2. In parallel, it queries LyricsPlus, BiniLyrics (`lrc.red`), and LRCLIB. Mystify limits the community wait to about four seconds and ranks results as unsynced, line-synced, word-synced, or word-synced with backing vocals.
3. If Spotify lyrics exist, a community candidate replaces them only if it is more precise and passes Mystify’s text and timing alignment checks against Spotify’s response. If Spotify fails, only candidates with verified track metadata are accepted.
4. For local files, the app makes no network request. It reads a bounded sibling `.ttml`, `.xml`, `.lrc`, or `.txt` sidecar, then tries embedded `USLT`/lyrics tags. Hand-authored lyrics in the app still take precedence.
5. The adapter maps line and word timing, backing vocals, translations, right-to-left layout, and provider name into the existing lyrics page. When a source has line timing but no word cues, the renderer spreads the line interval across its words. The renderer uses one paced, monotone sweep across each visual row, with Sonora-style letter rise, glow, and swell timing; it repaints at an 8 ms cadence while audio position is interpolated between engine reports. Provider text is shown at the bottom of the lyrics view.

The Mystify source is MIT-licensed, with its notice retained in the vendored backend. That source license does not authorize use of Spotify’s undocumented `spclient` lyrics endpoint or the separate community services. Spotify’s Developer Policy prohibits combining Spotify content with another service’s content, including lyrics, and says new developers must comply from sign-up. Keep this integration in the private development build only until Spotify gives written approval for this exact use. The user has not connected a Spotify account yet, so end-to-end lyrics requests have not been verified against an authenticated account.

The Sonora reference uses a shared, shape-preserving sweep through lyric timing anchors. Its source is GPL-3.0, so this app reimplements the rendering behavior instead of copying Sonora source. For local tracks, Mystify’s own path reads only embedded lyrics and adjacent sidecars; it does not perform a remote lyrics search. Parsed local lyrics are cached in SQLite and invalidated when the folder is rescanned, so the user-provided lyric content remains available offline. Embedded cover art is extracted during import/library refresh into the app’s local cover cache, separately from user-edited metadata.

## 3. Screen-by-screen target mapping

| Page/reference | Current implementation | Planned provider/data change | Fallback and limits |
|---|---|---|---|
| **Home** — `UI/Home.png` | `glass/home.rs`, `home.rs`, home state/load tasks in `lib.rs`; Apple home sections are returned from `am-catalog`/`am-applemusic`. | Keep the same shelf/card layout and page spacing. Build shelves from Spotify user top items, recently played, saved items, playlists, and any personalized/featured data that Spotify currently exposes to this app. Keep artwork-driven window color behavior using the current track/card art. | Do not promise Apple-style “Top Picks for You” if Spotify does not expose an equivalent under this app’s access tier. Use clearly named supported sections or omit unavailable shelves; never fabricate recommendation results.
| **New** — `UI/New.png` | The sidebar maps `New` to `Screen::Browse`; `glass/home.rs` draws Apple Browse blocks. | Preserve the page style and map it to Mystify’s available Spotify release/feed data behind the backend adapter. | If the backend cannot provide a section, remove it or show a clear unavailable state. Web API tier endpoint lists apply only if a separate Web API provider is used.
| **Radio** — `UI/Radio.png` | `Screen::Radio`; `glass/home.rs` draws Apple Radio blocks; `am-applemusic` has radio/station logic; local Stations also exist. | Keep local station definitions and map remote radio/feed behavior to Mystify’s available Spotify data. | If there is no matching backend source, keep local stations and clearly mark remote radio unavailable.
| **Search** — `UI/Search.png` | `search.rs`, `glass/search.rs`, search state and messages in `lib.rs`; Apple Search result models in `am-applemusic`. | Keep the exact grid, filter controls, best-result card, shelves, and typography. Replace requests and DTO conversion with Spotify search results (track, album, artist, playlist, and other types only where supported). | Respect current result limits and paginate; preserve empty/error/loading states. Spotify search must not be used to expose unapproved recommendation or lyric behavior.
| **Recently Added** | `collections.rs`, `glass/collections.rs`, `am-catalog::apple_library_songs` and Apple library snapshots. | Use saved Spotify tracks/albums and their `added_at` timestamps; sort into the same existing rows/cards. | Spotify’s recently saved data is a library view, not a complete mirror of Apple’s library semantics. Keep local imports separate and do not imply Spotify can add local files to its cloud library.
| **Favourites** | Apple favorite ratings/playlists plus locally stored favorite flags. | Map Spotify saved/liked items to the existing visual list. Keep local-file favorites distinct in local-only scope. | Spotify does not expose Apple’s exact rating/star model. Replace star/rating actions with supported saved-library actions; leave any local rating behavior local.
| **History** | Local `am-db` history plus Apple account recent/history refresh. | Display Spotify recently played where the API permits and preserve local app history for local tracks. | Spotify’s recently-played endpoint is not a full lifetime history export. Document the scope/cursor limits and don’t claim complete Spotify history.
| **Albums / Artists / Songs** | `collections.rs`, catalog provider methods, Apple library/API resources. | Use Spotify saved albums, followed artists, and saved tracks; keep page layout, sort controls, artwork, and detail navigation. | Use only current allowed user-library endpoints and requested scopes. Keep local albums/artists/songs available in the local library rather than merging IDs silently.
| **Downloaded** | `downloads.rs`, `glass/downloads.rs`, `am-catalog/src/downloads.rs`, and the `apple_downloads` SQLite registry. | Reuse the current page design but show locally imported files. Do not implement Spotify audio downloads. | Keep old Apple download rows isolated as legacy data; don’t relabel them as local imports. Spotify Web API does not provide raw audio files for this purpose.
| **Add Song** | `local_editor.rs`, `glass/local_editor.rs`, `am-local`, `am-meta`; current editor imports a file, and Apple upload paths live in `track_sync.rs`. | Add multi-select and recursive folder import with progress, duplicate/path handling, tag/artwork extraction, partial errors, and cancel. Keep local playback through the existing file source. | Remove Apple cloud upload/share actions. Imported songs remain local and do not appear in Spotify playlists.
| **My Playlists** | `collections.rs`, `glass/playlists.rs`, `playlist_view.rs`, `playlist_edit.rs`, `playlist_cover.rs`, catalog Apple playlist API and `playlist_apple_id` linkage. | Show the current user’s Spotify playlists in the same list/detail layout. Map supported create/add/remove/reorder operations to current Spotify playlist item APIs. | Preserve existing local playlists as local playlists, with clear separation from Spotify playlists. Do not silently upload/sync the local playlist database to Spotify.
| **Player / Queue / Lyrics** — `UI/Player.png` | `glass/player.rs`, `queue.rs`, `glass/queue.rs`, `big_player.rs`, `immersive.rs`, `lyrics.rs`, `transition.rs`, `am-audio`, Apple lyrics and Apple stream source. | Keep the visual player frame, cover color matching, artwork animation, controls, queue presentation, and local effects. Adapt Mystify’s Spotify stream/player state behind `am-spotify`; keep local tracks on the existing source path. Use Mystify’s hybrid timed-lyrics loader for Spotify and its sidecar/tag parser for local files. | Report only quality the backend establishes. Spotify lyrics use undocumented Spotify and community-service routes and require written permission before distribution.
| **Account / Settings / remaining pages** | `glass/account.rs`, `glass/settings.rs`, `settings.rs`, `glass/video.rs`, links, media sessions, update, language, themes. | Replace account details with Spotify profile/connection state where supported. Keep window, appearance, fonts, local audio output, equalizer/effects for local tracks, local library settings, OS media controls, and other provider-neutral behavior. | Remove or relabel Apple-only song format, storefront, FairPlay, Apple video, Apple playlist sync, upload, and Apple account features when no Spotify equivalent exists. Do not invent a Spotify equivalent for unsupported APIs.

## 4. File and crate inventory: expected edit/removal surface

### 4.1 New Spotify provider and app composition

- Add a dedicated `crates/am-spotify/` adapter around the selected Mystify backend modules for explicit device login, session refresh, catalog/search/playlist models, lyrics, and playback streaming. Keep protocol types and Spotify HTTP details out of UI rendering code. Keep the same-account desktop-session fallback isolated in this adapter and retain the explicit device session as the sign-in path.
- Update the root `Cargo.toml` workspace members and shared dependencies. Use the existing `reqwest`, `tokio`, `serde`, `serde_json`, `sha2`, `base64`, and random-source dependencies where appropriate; only add dependencies that are actually needed.
- Update `crates/am-app/Cargo.toml` and `crates/am-app/src/main.rs`: remove Apple client/key-source/session startup and Apple login/search/lyrics/probe commands; initialize Spotify auth/provider services and a local-only audio engine. Keep device enumeration/local-file CLI if it remains useful.
- Update `crates/am-ui/Cargo.toml` to depend on the new provider facade and remove direct Apple/auth/cloudsync dependencies after their UI call sites are migrated.

### 4.2 Provider-neutral models, facade, and database

- Update `crates/am-core/src/lib.rs`: remove Apple-specific `AudioSource::AppleMusic`, Apple codec/quality descriptions, Apple URL semantics, and Apple-only identifiers. Retain generic track/album/artist/playlist/artwork/lyrics concepts. Add provider-qualified identifiers or an explicit provider enum so Spotify IDs, local IDs, and any retained legacy IDs cannot collide.
- Refactor `crates/am-catalog/src/lib.rs` and `crates/am-catalog/src/downloads.rs`. Replace Apple-named methods with domain-facing methods backed by Spotify or local data; keep separate Spotify and local operations. Remove Apple playlist writes/pins/radio/cloud-library workflows that have no approved equivalent.
- Update `crates/am-db/src/lib.rs` and add a **new forward migration** under `migrations/`; do not rewrite applied migrations. Deal explicitly with `playlists.apple_id`, `apple_downloads`, Apple manifest cache, provider string values in favourites/history/playlist items, and track property keys. Preserve local library paths, user-created local playlists, play history, favorites, settings, and user-authored local metadata where possible.
- Maintain clear remote/local ownership. Spotify objects should be fetched from Spotify rather than copied into an unbounded local mirror. Persist only app state needed for UI/offline operation and comply with Spotify’s data retention/deletion rules.

### 4.3 Authentication, welcome, and account wiring

- Replace the Apple login state/handlers in `crates/am-ui/src/glass/welcome.rs`, `crates/am-ui/src/glass/welcome/tests.rs`, `crates/am-ui/src/glass/welcome/texts.rs`, `crates/am-ui/src/glass.rs`, and `crates/am-ui/src/lib.rs` with Mystify-style explicit device authorization and sign-in result state.
- Add the top-right **Skip for now** action from the earlier request. It should dismiss the account gate into the local library, persist that local-mode choice, and leave a visible “Connect Spotify” action in Account/Settings. Spotify login remains the primary onboarding path; the app is not forced into local-only mode.
- Replace Apple session files with Spotify session storage using the selected explicit device flow, refresh/re-auth states, disconnect, cancellation, cleanup, and error messages that do not leak tokens. Do not reuse Apple SRP/ADI/FairPlay device credentials. Keep Spotify Desktop session fallback within the Mystify adapter and only for a matching account.
- Update `crates/am-config/src/lib.rs` and `docs/config.example.toml`: replace `[apple_music]` with only the Spotify preferences needed by the selected backend, and preserve unrelated audio, theme, locale, scale, library, and UI configuration.

### 4.4 UI data and actions

Provider-facing UI modules to update while preserving their layout code:

- Navigation and shell: `crates/am-ui/src/glass/shell.rs`, `glass.rs`, `lib.rs`.
- Home/New/Radio/Search: `home.rs`, `glass/home.rs`, `search.rs`, `glass/search.rs`, plus page state/messages in `lib.rs`.
- Collections and details: `collections.rs`, `glass/collections.rs`, `artist.rs`, `glass/artist.rs`, `glass/album.rs`, `playlist_view.rs`, `glass/playlists.rs`.
- Playlist actions/cover/drag: `playlist_edit.rs`, `playlist_cover.rs`, `collection_menu.rs`, `glass/collection_menu.rs`, `track_drag.rs`, and relevant playlist handlers in `lib.rs`.
- Download/import/local: `downloads.rs`, `download_groups.rs`, `glass/downloads.rs`, `local_editor.rs`, `glass/local_editor.rs`, `track_sync.rs` (remove Apple upload), and `am-local`/`am-meta` only where folder import needs new capabilities.
- Playback/queue/effects/lyrics: `glass/player.rs`, `glass/big_player.rs`, `glass/queue.rs`, `glass/immersive.rs`, `glass/lyrics.rs`, `glass/effects.rs`, `glass/equalizer.rs`, `glass/sound.rs`, `song_sound.rs`, `song_tone.rs`, `transition.rs`, `track_menu.rs`, and playback messages in `lib.rs`.
- Account/settings: `settings.rs`, `glass/account.rs`, `glass/settings.rs`, and `glass/readme.rs` / `glass/readme/live.rs` where they teach provider-specific behavior.
- Links/integration: `links.rs`, `link_handler.rs`, `media_session.rs`, `media_session/mpris.rs`, `taskbar.rs`, and `platform` callback registration. Replace Apple Music link parsing with Spotify URI/URL handling only where registered/allowed; retain normal external URL opening.
- Fonts/artwork/branding: `glass/logo.rs`, `glass/icons.rs`, `app_icon.rs`, `apple_fonts.rs`, `fonts.rs`, `glyphs.rs`, and UI assets. Keep the current typography/layout where its licensing and availability are valid. Remove Apple wordmarks and Apple-specific downloaded-font behavior. Use a neutral app identity and Spotify-required attribution/visual distinction; do not use Spotify’s proprietary typeface or suggest endorsement.
- Update provider-specific English strings in `crates/am-ui/src/translations.txt` and preserve the existing translation-completeness mechanism. Don’t blindly replace every occurrence of “Apple” where it refers to a user’s old local metadata or a legal notice.

### 4.5 Apple-specific crates and non-UI surfaces

- `crates/am-applemusic/` contains Apple catalog/auth/streaming/lyrics/manifest/download/video modules. Once all call sites are migrated, remove this crate from workspace/build and remove its obsolete modules. Move genuinely generic functionality (for example lyric timing/model pieces) to a provider-neutral crate/module before deletion.
- `crates/am-auth/` contains Apple ID SRP, ADI provisioning, GSA/fast-auth, Apple device state, and FairPlay session code. Remove it when Apple login is gone.
- `crates/am-fps/` implements FairPlay Streaming and is not a Spotify transport. Remove it with Apple streaming.
- `crates/am-cloudsync/` implements Apple account/library uploads and DAAP/Genius/SAP flows. Remove it unless a specific generic local function is identified and moved first.
- Audit `crates/am-output/`, `crates/am-audio/`, `crates/am-analysis/`, and `crates/am-automix/`. Keep their generic local-file/device functions. Update Apple-specific module comments and assumptions. Keep AutoMix/effects for local tracks only unless the Spotify approval gate explicitly permits them for Spotify playback.
- Update `crates/am-tests/`, `crates/am-catalog` tests, `am-ui` provider/account tests, `testdata/` Apple-auth vectors, and third-party license references to match the surviving provider set. Do not delete fixtures until no remaining crate consumes them.

### 4.6 Documentation, names, packages, and release behavior

- Update `README.md`, `docs/DEVELOPMENT.md`, `docs/config.example.toml`, `LICENSE-THIRD-PARTY.md`, `Cargo.toml` repository/bin metadata, `crates/am-app/build.rs`, app icons, and packaging scripts (`scripts/install-linux.sh`, `scripts/package-linux.sh`, `scripts/package-macos.sh`, and Windows resources) after a neutral product name is chosen.
- Replace Apple subscription, lossless, FairPlay, Apple login, Apple download, and Apple security claims with verified Spotify/local behavior. Remove README screenshots that claim Spotify capabilities not available through supported APIs; replace with new screenshots only after the pages work.
- Preserve `UI/*.png` as references. New captured screenshots should go elsewhere and should be compared at the same window size and theme.
- Update links, file associations, application IDs, version/about strings, installer descriptions, and CLI help. The product name must not begin with “Spot” or imply Spotify endorsement under current policy.
- Keep updater behavior only if its repository/release metadata still points to the correct product and the current release method remains safe.

### 4.7 Additional exact audit hits and migration cautions

The following files also contain active Apple-specific behavior or migration-sensitive references and should be included in the implementation checklist. This list came from a repository-wide case-insensitive scan of `apple`, `am-applemusic`, `am-auth`, `fairplay`, and `cloudsync` on 2026-12-30; provider directories are handled as whole crates above.

- `crates/am-app/src/crash.rs`: crash dialog/title still identifies the app as Apple Music Rust; replace with the chosen neutral product name.
- `crates/am-output/src/reserve.rs`: OS audio-session/application display name; update with the product identity, keeping audio-device behavior intact.
- `assets/fonts/README.md`: explains the external San Francisco and Apple emoji downloads and redistribution limits. Decide whether to preserve platform font fallback or replace the app’s default with a redistributable font. Do not copy Apple fonts into the repo or package them without rights.
- `migrations/0001_init.sql`, `migrations/0002_analysis.sql`, `migrations/20261219000000_playlist_apple_id.sql`, `migrations/20261221160000_track_props.sql`, and `migrations/20261222000000_apple_downloads.sql`: contain legacy Apple model/cache/download comments, tables, or link fields. Treat every applied migration as immutable. Add forward migrations for any schema change; leave historical migration names/content intact and make the new app ignore or retire provider-specific records safely.
- `LICENSE`, `LICENSE-MIT`, and `LICENSE-THIRD-PARTY.md`: review attribution and project copyright after removing Apple protocol crates. Preserve required upstream notices and license texts; removing a dependency does not erase obligations for code already copied or redistributed.
- `crates/am-ui/src/session.rs`, `crates/am-ui/src/pictures.rs`, `crates/am-ui/src/taskbar.rs`, `crates/am-ui/src/update.rs`, and `crates/am-ui/src/glass/video.js`: these have Apple-related identifiers/behavior in addition to the main provider pages. Inspect each use: keep generic session, artwork, taskbar, updater, and webview code; replace Apple-specific names, link handoff, or video/player assumptions.
- `crates/am-audio/src/lib.rs`, `crates/am-audio/src/source.rs`, `crates/am-audio/src/tone.rs`, and `crates/am-output/src/reserve.rs`: retain the generic local decoder, audio source abstraction, DSP, and device routing. Remove Apple source assumptions only after the provider playback path is decided.
- `vendor/rust-glass/**`: Apple references describe the independently vendored cross-platform UI framework, its Liquid Glass inspiration, platform behavior, or emoji fallback. Keep this vendor unchanged unless a concrete app integration change requires it. Do not count generic framework documentation as active Apple Music integration or perform a broad string replacement inside the vendor.

Additional non-Apple-specific files that still need edits because they are in the app’s integration surface include `crates/am-ui/src/media_session/mpris.rs`, `crates/am-ui/src/update.rs`, `crates/am-ui/src/pictures.rs`, `crates/am-ui/src/taskbar.rs`, `crates/am-app/build.rs`, `crates/am-ui/build.rs`, `crates/am-platform/**`, `scripts/loopback-vm.sh` (only if product naming or dev invocation changes), and the root `Cargo.lock` after dependency removal. Review them for app IDs, player metadata, callback registration, updater URLs, generated build metadata, packaging, and test harness assumptions.

The full current Apple provider implementation sits under `crates/am-applemusic/src/` (`account`, `activity`, `artist`, `auth`, `avatar`, `broadcast`, `browse`, `client`, `download`, `error`, `fetch`, `fmp4`, `home`, `key_source`, `link`, `lyrics`, `manifest`, `model`, `motion`, `pins`, `playlist_edit`, `radio`, `search`, `session`, `stream`, `track`, `track_actions`, `video`, and `webplay`). The adjacent `crates/am-auth/src/` modules (`adi`, `adi_provisioning`, `fastauth`, `fps`, `gsa`, `http`, `identity`, `provision`, `sap`, `session`, `srp`, `store`, and `token`), `crates/am-fps/src/`, and `crates/am-cloudsync/src/` protocol modules are Apple-specific. Remove them only after their remaining imports, tests, CLI paths, fixtures, and legal notices are handled.

The product-wide string/configuration audit also includes `README.md`, `docs/DEVELOPMENT.md`, `docs/config.example.toml`, `crates/am-ui/src/translations.txt`, `crates/am-app/build.rs`, `crates/am-output/src/reserve.rs`, `scripts/install-linux.sh`, `scripts/package-linux.sh`, and `scripts/package-macos.sh`. A string match alone is not a deletion instruction: Apple trademark/legal statements, migration history, vendor framework documentation, and imported user data must be classified before editing.

## 5. Sequenced implementation phases

### Phase 0 — Permission and capability spike (blocking)

1. Audit the Mystify MIT source notices and the licenses for bundled PlayPlay resources and other non-code assets. Identify which backend crates can be adapted without pulling in Mystify UI, branding, or unrelated assets.
2. Map Mystify auth, catalog, search, playlist, player, lyrics, and local-file responsibilities to the existing `am-*` crates. Keep the new adapter isolated behind provider-neutral models.
3. Build a local development proof for sign-in, metadata loading, and playback using the user-selected Mystify-style backend. Record private endpoint/auth assumptions and expected breakage points, including the optional same-account Spotify Desktop auth fallback.
4. Decide whether this remains a private local development build or is intended for distribution. For public distribution, obtain Spotify’s written approval for the custom client/backend and resolve the policy questions around external lyrics, effects, and audio mixing before release.

**Exit condition:** A local proof demonstrates the chosen data and playback paths behind `am-spotify`, and all reused files have a clear license. Public distribution remains blocked until the relevant Spotify approvals and third-party license permissions are confirmed.

### Phase 1 — Establish provider boundaries and preserve local data

1. Add `am-spotify`; define normalized provider IDs, DTO-to-`am-core` conversion, typed errors, pagination, `429`/retry handling, token refresh, and market/user context.
2. Keep `am-catalog` as the boundary between Spotify account data and local-file data; remove Apple-specific method names and direct UI HTTP/API calls.
3. Add forward SQLite migrations for provider-qualified playlist links/IDs and local-import/download presentation. Preserve existing local files, local playlists, user-edited local properties, theme/config, and app-local listening history. Quarantine or leave legacy Apple tables unused rather than mislabeling Apple downloads as local files.
4. Update `am-core` quality/source models so Spotify remote tracks are not marked as lossless or represented as a local `TrackSource` when no decoded source exists.

**Acceptance:** Existing local library and settings open without account access; no Spotify/Apple IDs collide; prior Apple download records do not appear as local imports.

### Phase 2 — Mystify-style Spotify sign-in with local skip

1. Replace Apple email/password/2FA screens with the selected backend’s explicit Spotify device authorization flow, token refresh, cancellation, and sign-out. Do not ask users to enter their Spotify password in this app.
2. Keep the existing welcome layout, background, transitions, font treatment, and page rhythm; make the primary action “Continue with Spotify”.
3. Add the requested top-right “Skip for now” action to reach local library screens. Persist the selection; allow later Spotify connection from Account.
4. Request only the scopes needed by the backend’s actual features; add account connection/loading/error/retry state.
5. Store tokens appropriately for the target OSes. Clear Spotify user data and credentials on disconnect, and comply with the platform’s deletion window.

**Acceptance:** Fresh install shows Spotify as the primary login, callback errors are understandable, no Apple password field or SRP/ADI action remains reachable, skip mode can play/import local tracks, and reconnect works.

### Phase 3 — Provider-backed Home, New, Radio, and Search

1. Keep the existing view functions and card/layout components. Replace only provider DTOs, loaders, messages, and provider actions.
2. Home shelves use only supported account/catalog sources and accurately label their meaning. Add loading/empty/retry state for each shelf.
3. Map New to a Mystify backend feed/release operation if one is present; otherwise remove the page or show a clear unavailable state.
4. Map Radio only to a remote operation the selected backend actually provides. Keep local stations separate.
5. Search maps Mystify backend results into existing result groups and follows that backend’s paging behavior.

**Acceptance:** The page layouts match the supplied references in geometry and typography; every visible card opens/plays a supported item; missing backend capabilities result in a deliberate omission or empty state.

### Phase 4 — Library, playlists, and account pages

1. Map Recently Added to Spotify saved timestamps; Favourites to Spotify saved/liked resources; History to Spotify recent playback plus app-local history; Albums/Artists/Songs to current user library endpoints.
2. Rewire My Playlists to Spotify current-user playlist APIs, using current `/items` routes and scopes. Preserve separate local playlists and local playlist creation where possible.
3. Separate provider ID, local ID, saved/followed state, and local edit state in the model and cache. Avoid making remote Spotify metadata a permanent local mirror.
4. Keep existing list rows, artwork, sort controls, playlist detail pages, drag behavior only where the API allows reorder, account stats, and settings layout.
5. Remove Apple playlist pin/upload/favorite semantics where no Spotify equivalent exists; label supported Spotify actions accurately.

**Acceptance:** Saved/followed/listed state matches the Spotify account after refresh; playlist add/remove/reorder operations handle API errors and paging; local playlists remain accessible and never silently sync.

### Phase 5 — Local file/library workflow and Downloaded page

1. Reuse `am-local`, `am-meta`, local SQLite rows, and `FileTrackSource`.
2. Extend Add Song to select one file, multiple files, or a folder. Recursively scan supported formats, extract tags/artwork, deduplicate by path/file identity, and show partial failures/progress/cancel.
3. Make Downloaded list local imported files using the existing visual page; remove Spotify/Apple audio-download actions and Apple download grouping.
4. Keep local playback, quality inspection of actual local files, local tags/artwork/lyrics, equalizer, DSP, and supported local transitions.
5. Remove Apple upload-to-cloud actions and ensure the UI does not imply local imports are added to Spotify.

**Acceptance:** One file and a folder can be imported, rescanned safely, displayed in Downloaded/Local Songs, and played without Spotify auth. Existing local paths stay intact.

### Phase 6 — Spotify playback and player integration

1. Adapt Mystify’s Spotify streaming/control layer behind `am-spotify` and `am-core`; keep local file playback on the current `am-audio` path.
2. Port/adapt the protocol, session, and stream modules only after the file-by-file license audit. Use explicit device login as the sign-in flow and keep Mystify’s same-account desktop-session preference isolated in the adapter for PlayPlay licensing.
3. Map Mystify playback state and commands to the existing player UI, queue, taskbar, MPRIS, Windows media controls, and seek/position updates. Preserve clear source identity between Spotify and local tracks.
4. Keep artwork-color matching and player visuals. Verify which DSP/effects/quality claims can be applied accurately to the backend’s Spotify audio path; do not label a format or quality the backend did not establish.
5. Keep local/Spotify queues and audio processing separated where required by the applicable Spotify policy. Resolve any public-release restrictions before enabling features that combine Spotify audio with other audio.

**Acceptance:** The displayed transport state follows the actual Mystify-style Spotify/local transport, commands and playback errors are visible, local-file playback still works without sign-in, and no backend/license assumptions are hidden in UI code.

### Phase 7 — Mystify lyrics integration

1. Keep provider calls in `am-spotify`/`am-catalog`; keep the UI on the renderer’s normalized `LyricLine` model.
2. For Spotify tracks, use Mystify’s timed-lyrics request plus its bounded parallel community fallback, candidate precision scoring, metadata checks, and text/timing alignment.
3. For local files, use the safe sidecar/tag reader without network access or folder scanning. Keep hand-authored app lyrics as the first choice.
4. Preserve word timing, backing vocals, translations, RTL display, and provider label. Add a progressive word sweep for line-synced sources that lack word cues. Keep Spotify provider responses in memory and out of editable track properties; cache only lyrics parsed from the user’s local files for offline use.
5. Treat Spotify lyrics as development-only until written approval covers the private endpoint and combining Spotify content with community lyrics.

**Acceptance:** Spotify and local lyrics use the corresponding Mystify code paths; word-synced lyrics follow provider cues, line-synced lyrics sweep progressively across the line, no Spicy API key or app-specific Spicy request remains, and missing or rejected sources produce the existing empty/error state.

### Phase 8 — Remove Apple runtime and refresh all copy/packaging

1. Once Spotify and local paths are complete, remove Apple crates, FairPlay/device provisioning code, Apple cloud sync, and unused dependencies from workspace manifests and lockfile.
2. Keep generic functionality that has independent use: local decoders, output devices, artwork analysis/color matching, UI framework, local playlists, local metadata, and platform media controls.
3. Update all Apple-specific user-visible text, command help, configuration, UI README panels, link registrations, font behavior, app icon/name, installers, package IDs, and online docs.
4. Preserve translations, testing conventions, and third-party license accuracy. Keep the user’s `UI/*.png` references unchanged.

**Acceptance:** A source search finds no reachable Apple login, Apple catalog, FairPlay, Apple cloud-sync, Apple download, or Apple link flows. Any retained Apple strings are deliberate historical/legal/user-data text, not active UI behavior.

### Phase 9 — Manual validation and release readiness

1. Build and launch the app in dev mode with Spotify credentials configured; test signed-in and skipped/local startup.
2. Compare Home/Search/Player/Radio/New screenshots to `UI/*.png` at the same window size, in light and dark modes, while checking that fonts, widths, spacing, cards, player geometry, and artwork-color behavior stayed intact.
3. Manually exercise Spotify auth expiration, cancel/deny, missing scope, no active device, Premium restriction, `401`, `403`, `429`, pagination, empty pages, deleted/market-unavailable items, and account disconnect.
4. Manually exercise local single-file/folder imports, duplicate paths, invalid files, large folders, file moves/deletes, local playback, local lyrics, local queue, and account-free mode.
5. Check Windows/Linux/macOS launch, external callback routing, OS media controls, updater/package names, and the relevant policy/attribution copy.
6. Run builds and targeted verification when implementation is underway; no verification was performed as part of creating this plan.

## 6. Immediate implementation inputs

Before Phase 1, the project needs:

1. For a local Mystify-style development spike, no separate Spotify Dashboard Client ID is currently identified as necessary by Mystify’s code. Sign in through the backend’s device flow; do not provide account passwords or Spotify Desktop session files.
2. Decide whether the target is private local development or public distribution. Public distribution needs Spotify permission for the proposed integration and replacement-style experience.
3. No Spicy Lyrics key is needed. For live Spotify lyric verification, connect a Spotify account through the app’s device sign-in; do not paste account secrets into chat or commit them.
4. A neutral product name for manifests/installers if the current `apple-music-rust` executable and package identity are to be changed.

The user’s current direction is a local Mystify-style backend proof. Current code can exercise device sign-in, Home/Search, and the initial stream-to-engine path once the device flow succeeds. Do not describe it as Spotify-approved or release-ready until the policy and license gates above are resolved.
