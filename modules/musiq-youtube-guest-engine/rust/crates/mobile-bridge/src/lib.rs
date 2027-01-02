use std::cell::RefCell;
use std::ffi::{CStr, CString, c_char};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use anyhow::{Context as _, Result};
use async_trait::async_trait;
use music::{
    Album, GenreItem, GenreSection, HomeFeed, MediaKind, MusicApi, PlaybackEvent, Player,
    Playlist, SavedArtist, Track, TrackId,
};
use serde::Serialize;
use serde_json::{Value, json};
use sonora_yt_guest_engine::{GuestEngine, TokenSource, default_playback_config, start_token_bridge};
use tokio::runtime::{Builder, Runtime};
use tokio::sync::{mpsc as tokio_mpsc, oneshot};

thread_local! {
    static LAST_ERROR: RefCell<String> = const { RefCell::new(String::new()) };
}

struct PendingToken {
    binding: String,
    reply: oneshot::Sender<Option<String>>,
}

struct BrowserTokenSource {
    request_tx: tokio_mpsc::UnboundedSender<PendingToken>,
}

#[async_trait]
impl TokenSource for BrowserTokenSource {
    async fn mint(&self, binding: &str) -> Option<String> {
        let (reply, answer) = oneshot::channel();
        self.request_tx
            .send(PendingToken { binding: binding.to_owned(), reply })
            .ok()?;
        answer.await.ok().flatten()
    }
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct PlaybackSnapshot {
    current_time_seconds: f64,
    duration_seconds: f64,
    playing: bool,
    error: Option<String>,
    finish_sequence: u64,
}

impl Default for PlaybackSnapshot {
    fn default() -> Self {
        Self {
            current_time_seconds: 0.0,
            duration_seconds: 0.0,
            playing: false,
            error: None,
            finish_sequence: 0,
        }
    }
}

struct EngineBridge {
    runtime: Runtime,
    engine: GuestEngine,
    player: Mutex<Option<Box<dyn Player>>>,
    snapshot: Arc<Mutex<PlaybackSnapshot>>,
    pending_tokens: Mutex<std::collections::HashMap<String, std::collections::VecDeque<oneshot::Sender<Option<String>>>>>,
    token_requests: Mutex<tokio_mpsc::UnboundedReceiver<PendingToken>>,
}

impl EngineBridge {
    fn start_player(&self) -> Result<()> {
        let mut current = self.player.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        if current.is_some() {
            return Ok(());
        }

        let (player, mut events) = self.engine.start_playback(default_playback_config());
        let snapshot = Arc::clone(&self.snapshot);
        self.runtime.spawn(async move {
            while let Some(event) = events.next().await {
                apply_playback_event(&snapshot, event);
            }
        });
        *current = Some(player);
        Ok(())
    }

    fn player(&self) -> Result<std::sync::MutexGuard<'_, Option<Box<dyn Player>>>> {
        self.start_player()?;
        Ok(self.player.lock().unwrap_or_else(std::sync::PoisonError::into_inner))
    }

    fn take_token_request(&self) -> Option<String> {
        let request = self.token_requests
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .try_recv()
            .ok()?;
        let binding = request.binding;
        self.pending_tokens
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .entry(binding.clone())
            .or_default()
            .push_back(request.reply);
        Some(binding)
    }

    fn provide_token(&self, binding: &str, token: Option<String>) -> Result<()> {
        let reply = self
            .pending_tokens
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get_mut(binding)
            .and_then(std::collections::VecDeque::pop_front)
            .with_context(|| format!("no pending YouTube token request for {binding}"))?;
        self.pending_tokens
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .retain(|_, queue| !queue.is_empty());
        let _ = reply.send(token);
        Ok(())
    }
}

fn map_track(track: Track, api: &dyn MusicApi) -> Value {
    let id = track.id.as_ref().map(ToString::to_string).unwrap_or_default();
    let artists = track.artist_refs.iter().map(|artist| {
        json!({
            "name": artist.name,
            "id": artist.id.as_ref().map(ToString::to_string),
        })
    }).collect::<Vec<_>>();
    let share_url = api.share_url(music::MediaKind::Track, &id);
    let duration_seconds = track.duration.as_secs_f64();
    let duration = if duration_seconds <= 0.0 {
        "—".to_owned()
    } else {
        let seconds = duration_seconds.floor() as u64;
        format!("{}:{:02}", seconds / 60, seconds % 60)
    };

    json!({
        "id": format!("youtube-music:track:{id}"),
        "kind": "song",
        "provider": "youtube-music",
        "providerId": id,
        "videoId": id,
        "title": track.name,
        "artist": track.artists.to_string(),
        "artists": artists,
        "album": track.album.to_string(),
        "albumId": track.album_id.as_ref().map(ToString::to_string),
        "duration": duration,
        "durationSeconds": duration_seconds,
        "artwork": track.cover.as_deref(),
        "isExplicit": track.explicit,
        "availability": track.playable,
        "shareUrl": share_url,
        "downloadAllowed": false,
    })
}

fn map_album(album: &Album, api: &dyn MusicApi) -> Value {
    let id = album.id.as_str();
    json!({
        "id": format!("youtube-music:album:{id}"),
        "kind": "album",
        "title": album.name,
        "subtitle": album.artists,
        "artwork": album.cover,
        "trackCount": (album.track_count > 0).then_some(album.track_count),
        "browseId": id,
        "shareUrl": api.share_url(MediaKind::Album, id),
    })
}

fn map_artist(artist: &SavedArtist, api: &dyn MusicApi) -> Value {
    let id = artist.id.as_str();
    json!({
        "id": format!("youtube-music:artist:{id}"),
        "kind": "artist",
        "title": artist.name,
        "subtitle": artist.name,
        "artwork": artist.cover,
        "browseId": id,
        "shareUrl": api.share_url(MediaKind::Artist, id),
    })
}

fn map_playlist(playlist: &Playlist, api: &dyn MusicApi) -> Value {
    let id = playlist.id.as_str();
    json!({
        "id": format!("youtube-music:playlist:{id}"),
        "kind": "playlist",
        "title": playlist.name,
        "subtitle": playlist.owner,
        "artwork": playlist.cover,
        "trackCount": (playlist.track_count > 0).then_some(playlist.track_count),
        "owner": playlist.owner,
        "playlistId": id,
        "shareUrl": api.share_url(MediaKind::Playlist, id),
    })
}

fn map_genre_item(item: &GenreItem, api: &dyn MusicApi) -> Option<Value> {
    match item {
        GenreItem::Track(track) => Some(map_track(track.clone(), api)),
        GenreItem::Album(album) => Some(map_album(album, api)),
        GenreItem::Artist(artist) => Some(map_artist(artist, api)),
        GenreItem::Playlist(playlist) => Some(map_playlist(playlist, api)),
        GenreItem::Genre(_) => None,
    }
}

fn map_section(section: &GenreSection, api: &dyn MusicApi) -> Value {
    let items = section.items.iter().filter_map(|item| map_genre_item(item, api)).collect::<Vec<_>>();
    json!({"title": section.title, "items": items})
}

fn map_home(home: HomeFeed, api: &dyn MusicApi) -> Value {
    let mut sections = Vec::new();
    let listen_again = home.listen_again.iter().filter_map(|item| map_genre_item(item, api)).collect::<Vec<_>>();
    if !listen_again.is_empty() {
        sections.push(json!({"title": "Listen again", "items": listen_again}));
    }
    if let Some(quick_picks) = home.quick_picks {
        let items = quick_picks.into_iter().map(|track| map_track(track, api)).collect::<Vec<_>>();
        if !items.is_empty() {
            sections.push(json!({"title": "Quick picks", "items": items}));
        }
    }
    sections.extend(home.sections.iter().map(|section| map_section(section, api)));
    json!({"sections": sections})
}

fn catalog_request(engine: &EngineBridge, request: Value) -> Result<Value> {
    let operation = request.get("operation").and_then(Value::as_str)
        .context("catalog request is missing an operation")?;
    let api = engine.engine.api();
    match operation {
        "search" => {
            let query = request.get("query").and_then(Value::as_str).unwrap_or_default().trim();
            anyhow::ensure!(!query.is_empty(), "search query is empty");
            let (tracks, albums, artists, playlists) = engine.runtime.block_on(async {
                tokio::join!(
                    api.search(query),
                    api.search_albums(query),
                    api.search_artists(query),
                    api.search_playlists(query),
                )
            });
            let mut issues = Vec::new();
            let tracks = match tracks {
                Ok(items) => items.into_iter().map(|item| map_track(item, api.as_ref())).collect::<Vec<_>>(),
                Err(error) => { issues.push(format!("YouTube Music songs search failed: {error:#}")); Vec::new() }
            };
            let albums = match albums {
                Ok(items) => items.iter().map(|item| map_album(item, api.as_ref())).collect::<Vec<_>>(),
                Err(error) => { issues.push(format!("YouTube Music albums search failed: {error:#}")); Vec::new() }
            };
            let artists = match artists {
                Ok(items) => items.iter().map(|item| map_artist(item, api.as_ref())).collect::<Vec<_>>(),
                Err(error) => { issues.push(format!("YouTube Music artists search failed: {error:#}")); Vec::new() }
            };
            let playlists = match playlists {
                Ok(items) => items.iter().map(|item| map_playlist(item, api.as_ref())).collect::<Vec<_>>(),
                Err(error) => { issues.push(format!("YouTube Music playlists search failed: {error:#}")); Vec::new() }
            };
            anyhow::ensure!(issues.len() < 4, "{}", issues.join("; "));
            Ok(json!({"tracks": tracks, "albums": albums, "artists": artists, "playlists": playlists, "issues": issues}))
        }
        "song" => {
            let id = request.get("id").and_then(Value::as_str).context("song request is missing an id")?;
            let track = engine.runtime.block_on(api.track(id))?;
            Ok(map_track(track, api.as_ref()))
        }
        "albumTracks" => {
            let id = request.get("id").and_then(Value::as_str).context("album request is missing an id")?;
            let tracks = engine.runtime.block_on(api.album_tracks(id))?;
            Ok(Value::Array(tracks.into_iter().map(|track| map_track(track, api.as_ref())).collect()))
        }
        "artistTracks" => {
            let id = request.get("id").and_then(Value::as_str).context("artist request is missing an id")?;
            let tracks = engine.runtime.block_on(api.artist_tracks(id))?;
            Ok(Value::Array(tracks.into_iter().map(|track| map_track(track, api.as_ref())).collect()))
        }
        "playlist" => {
            let id = request.get("id").and_then(Value::as_str).context("playlist request is missing an id")?;
            let limit = request.get("limit").and_then(Value::as_u64).unwrap_or(100).min(500) as usize;
            let mut playlist = engine.runtime.block_on(api.playlist(id))?;
            playlist.tracks.truncate(limit);
            Ok(json!({
                "playlist": map_playlist(&playlist.playlist, api.as_ref()),
                "tracks": playlist.tracks.into_iter().map(|track| map_track(track, api.as_ref())).collect::<Vec<_>>(),
            }))
        }
        "home" | "recommendations" => {
            let home = engine.runtime.block_on(api.home())?;
            Ok(map_home(home, api.as_ref()))
        }
        "charts" => {
            let country = request.get("country").and_then(Value::as_str).unwrap_or("US");
            anyhow::ensure!(
                country.len() == 2 && country.bytes().all(|byte| byte.is_ascii_uppercase()),
                "country must be an uppercase two-letter code"
            );
            let sections = engine.runtime.block_on(api.charts(country))?;
            Ok(json!({
                "sections": sections.iter().map(|section| map_section(section, api.as_ref())).collect::<Vec<_>>(),
            }))
        }
        other => anyhow::bail!("unknown catalog operation: {other}"),
    }
}

fn create_engine(data_dir: &str, cache_dir: &str) -> Result<Box<EngineBridge>> {
    let data = PathBuf::from(data_dir);
    anyhow::ensure!(data.is_absolute(), "app data directory must be absolute");
    let cache = PathBuf::from(cache_dir);
    anyhow::ensure!(cache.is_absolute(), "app cache directory must be absolute");
    std::fs::create_dir_all(&data)?;
    std::fs::create_dir_all(&cache)?;
    music::credentials::set_private_data_root(data.clone())?;

    let runtime = Builder::new_multi_thread()
        .enable_all()
        .thread_name("musiq-yt-engine")
        .build()?;
    let engine = runtime.block_on(GuestEngine::with_storage(data, cache))?;
    let (request_tx, request_rx) = tokio_mpsc::unbounded_channel();
    let token_source: Arc<dyn TokenSource> = Arc::new(BrowserTokenSource {
        request_tx,
    });
    runtime.block_on(async move {
        drop(start_token_bridge(Arc::clone(&token_source)));
    });

    Ok(Box::new(EngineBridge {
        runtime,
        engine,
        player: Mutex::new(None),
        snapshot: Arc::new(Mutex::new(PlaybackSnapshot::default())),
        pending_tokens: Mutex::new(std::collections::HashMap::new()),
        token_requests: Mutex::new(request_rx),
    }))
}

fn engine_ref(handle: u64) -> Result<&'static EngineBridge> {
    anyhow::ensure!(handle != 0, "YouTube Music engine is not initialized");
    // Handles are returned only by `musiq_yt_guest_engine_create` and remain valid until destroy.
    Ok(unsafe { &*(handle as *const EngineBridge) })
}

fn c_string(value: String) -> *mut c_char {
    CString::new(value).unwrap_or_else(|_| CString::new("null").expect("static JSON is valid")).into_raw()
}

fn result_json<T: Serialize>(result: Result<T>) -> *mut c_char {
    match result {
        Ok(value) => c_string(json!({"ok": true, "value": value}).to_string()),
        Err(error) => c_string(json!({"ok": false, "error": format!("{error:#}")}).to_string()),
    }
}

unsafe fn read_c_string(value: *const c_char) -> Result<String> {
    anyhow::ensure!(!value.is_null(), "received a null string");
    Ok(unsafe { CStr::from_ptr(value) }.to_string_lossy().into_owned())
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn musiq_yt_guest_engine_create(
    data_dir: *const c_char,
    cache_dir: *const c_char,
) -> u64 {
    let result = (|| {
        let data = unsafe { read_c_string(data_dir)? };
        let cache = unsafe { read_c_string(cache_dir)? };
        create_engine(&data, &cache)
    })();
    match result {
        Ok(engine) => {
            LAST_ERROR.with(|error| error.borrow_mut().clear());
            Box::into_raw(engine) as u64
        }
        Err(error) => {
            LAST_ERROR.with(|last| *last.borrow_mut() = format!("{error:#}"));
            0
        }
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn musiq_yt_guest_engine_last_error() -> *mut c_char {
    LAST_ERROR.with(|error| c_string(error.borrow().clone()))
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn musiq_yt_guest_engine_destroy(handle: u64) {
    if handle != 0 {
        drop(unsafe { Box::from_raw(handle as *mut EngineBridge) });
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn musiq_yt_guest_engine_search(handle: u64, query: *const c_char) -> *mut c_char {
    result_json((|| {
        let engine = engine_ref(handle)?;
        let query = unsafe { read_c_string(query)? };
        let tracks = engine.runtime.block_on(engine.engine.search(&query))?;
        let api = engine.engine.api();
        Ok(tracks.into_iter().map(|track| map_track(track, api.as_ref())).collect::<Vec<_>>())
    })())
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn musiq_yt_guest_engine_catalog(handle: u64, request: *const c_char) -> *mut c_char {
    result_json((|| {
        let engine = engine_ref(handle)?;
        let request = unsafe { read_c_string(request)? };
        let request = serde_json::from_str(&request).context("catalog request is not valid JSON")?;
        catalog_request(engine, request)
    })())
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn musiq_yt_guest_engine_load(
    handle: u64,
    track_id: *const c_char,
    at_millis: u64,
) -> *mut c_char {
    result_json((|| {
        let engine = engine_ref(handle)?;
        let track_id = unsafe { read_c_string(track_id)? };
        let player = engine.player()?;
        player.as_ref().context("playback engine did not start")?
            .load(&TrackId::from(track_id), Duration::from_millis(at_millis), false)?;
        Ok(json!({"accepted": true}))
    })())
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn musiq_yt_guest_engine_play(handle: u64) -> *mut c_char {
    result_json((|| {
        let engine = engine_ref(handle)?;
        engine.player()?.as_ref().context("playback engine did not start")?.play();
        Ok(json!({"accepted": true}))
    })())
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn musiq_yt_guest_engine_pause(handle: u64) -> *mut c_char {
    result_json((|| {
        let engine = engine_ref(handle)?;
        engine.player()?.as_ref().context("playback engine did not start")?.pause();
        Ok(json!({"accepted": true}))
    })())
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn musiq_yt_guest_engine_seek(handle: u64, at_millis: u64) -> *mut c_char {
    result_json((|| {
        let engine = engine_ref(handle)?;
        engine.player()?.as_ref().context("playback engine did not start")?
            .seek(Duration::from_millis(at_millis));
        Ok(json!({"accepted": true}))
    })())
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn musiq_yt_guest_engine_set_gain(handle: u64, gain: f32) -> *mut c_char {
    result_json((|| {
        let engine = engine_ref(handle)?;
        engine.player()?.as_ref().context("playback engine did not start")?.set_gain(gain.clamp(0.0, 1.0));
        Ok(json!({"accepted": true}))
    })())
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn musiq_yt_guest_engine_status(handle: u64) -> *mut c_char {
    result_json((|| {
        let engine = engine_ref(handle)?;
        let snapshot = engine.snapshot.lock().unwrap_or_else(std::sync::PoisonError::into_inner).clone();
        Ok(snapshot)
    })())
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn musiq_yt_guest_engine_next_token_request(handle: u64) -> *mut c_char {
    result_json((|| {
        let engine = engine_ref(handle)?;
        Ok(engine.take_token_request())
    })())
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn musiq_yt_guest_engine_provide_token(
    handle: u64,
    binding: *const c_char,
    token: *const c_char,
) -> *mut c_char {
    result_json((|| {
        let engine = engine_ref(handle)?;
        let binding = unsafe { read_c_string(binding)? };
        let token = if token.is_null() { None } else { Some(unsafe { read_c_string(token)? }) };
        engine.provide_token(&binding, token)?;
        Ok(json!({"accepted": true}))
    })())
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn musiq_yt_guest_engine_free_string(value: *mut c_char) {
    if !value.is_null() {
        drop(unsafe { CString::from_raw(value) });
    }
}

fn apply_playback_event(snapshot: &Arc<Mutex<PlaybackSnapshot>>, event: PlaybackEvent) {
    let mut state = snapshot.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    match event {
        PlaybackEvent::Loading { at, .. } => {
            state.current_time_seconds = at.as_secs_f64();
            state.playing = false;
            state.error = None;
        }
        PlaybackEvent::Playing { at, .. } => {
            state.current_time_seconds = at.as_secs_f64();
            state.playing = true;
            state.error = None;
        }
        PlaybackEvent::Paused { at, .. } => {
            state.current_time_seconds = at.as_secs_f64();
            state.playing = false;
        }
        PlaybackEvent::Position { at, .. } | PlaybackEvent::Seeked { at, .. } => {
            state.current_time_seconds = at.as_secs_f64();
        }
        PlaybackEvent::Length { duration, .. } => state.duration_seconds = duration.as_secs_f64(),
        PlaybackEvent::Ended { .. } => {
            state.playing = false;
            state.current_time_seconds = state.duration_seconds;
            state.finish_sequence = state.finish_sequence.wrapping_add(1);
        }
        PlaybackEvent::Unavailable { timed_out, .. } => {
            state.playing = false;
            state.error = Some(if timed_out {
                "YouTube Music did not answer in time.".to_owned()
            } else {
                "This YouTube Music track is unavailable.".to_owned()
            });
        }
        PlaybackEvent::Throttled { .. } => {
            state.playing = false;
            state.error = Some("YouTube Music temporarily refused this playback request.".to_owned());
        }
        PlaybackEvent::OutputChanged { .. } => {
            state.playing = false;
            state.error = Some("The device audio output changed.".to_owned());
        }
        PlaybackEvent::Blocked => {
            state.playing = false;
            state.error = Some("YouTube Music refused this network connection.".to_owned());
        }
        PlaybackEvent::Refused | PlaybackEvent::Gated => {
            state.playing = false;
            state.error = Some("YouTube Music refused this track.".to_owned());
        }
        PlaybackEvent::Unsubscribed { .. } => {
            state.playing = false;
            state.error = Some("YouTube Music did not allow playback for this account.".to_owned());
        }
        PlaybackEvent::Downloaded { .. }
        | PlaybackEvent::Titled { .. }
        | PlaybackEvent::SteppedBack { .. }
        | PlaybackEvent::Commanded(_)
        | PlaybackEvent::Signal { .. } => {}
    }
}

#[cfg(target_os = "android")]
mod android_jni {
    use super::*;
    use jni::objects::{JObject, JString};
    use jni::sys::{jdouble, jlong, jstring};
    use jni::JNIEnv;

    fn from_java(env: &mut JNIEnv<'_>, value: &JString<'_>) -> Result<String> {
        Ok(env.get_string(value)?.into())
    }

    fn to_java(env: &mut JNIEnv<'_>, value: String) -> jstring {
        env.new_string(value).map_or(ptr::null_mut(), |value| value.into_raw())
    }

    fn take_c_string(value: *mut c_char) -> String {
        if value.is_null() {
            return "{\"ok\":false,\"error\":\"native engine returned no response\"}".to_owned();
        }
        let result = unsafe { CStr::from_ptr(value) }.to_string_lossy().into_owned();
        unsafe { musiq_yt_guest_engine_free_string(value) };
        result
    }

    fn throw_error(env: &mut JNIEnv<'_>, error: impl ToString) {
        let _ = env.throw_new("java/lang/IllegalStateException", error.to_string());
    }

    #[unsafe(no_mangle)]
    pub extern "system" fn Java_expo_modules_musiqyoutube_MusiqYouTubeGuestEngineModule_nativeCreate(
        mut env: JNIEnv<'_>,
        _this: JObject<'_>,
        data_dir: JString<'_>,
        cache_dir: JString<'_>,
    ) -> jlong {
        let result = (|| {
            let data = from_java(&mut env, &data_dir)?;
            let cache = from_java(&mut env, &cache_dir)?;
            create_engine(&data, &cache)
        })();
        match result {
            Ok(engine) => Box::into_raw(engine) as jlong,
            Err(error) => {
                throw_error(&mut env, format!("{error:#}"));
                0
            }
        }
    }

    #[unsafe(no_mangle)]
    pub extern "system" fn Java_expo_modules_musiqyoutube_MusiqYouTubeGuestEngineModule_nativeSearch(
        mut env: JNIEnv<'_>, _this: JObject<'_>, handle: jlong, query: JString<'_>,
    ) -> jstring {
        let response = from_java(&mut env, &query).map_or_else(
            |error| json!({"ok": false, "error": error.to_string()}).to_string(),
            |query| take_c_string(unsafe { musiq_yt_guest_engine_search(handle as u64, CString::new(query).unwrap_or_default().as_ptr()) }),
        );
        to_java(&mut env, response)
    }

    #[unsafe(no_mangle)]
    pub extern "system" fn Java_expo_modules_musiqyoutube_MusiqYouTubeGuestEngineModule_nativeCatalog(
        mut env: JNIEnv<'_>, _this: JObject<'_>, handle: jlong, request: JString<'_>,
    ) -> jstring {
        let response = from_java(&mut env, &request).map_or_else(
            |error| json!({"ok": false, "error": error.to_string()}).to_string(),
            |request| {
                let request = CString::new(request).unwrap_or_default();
                take_c_string(unsafe { musiq_yt_guest_engine_catalog(handle as u64, request.as_ptr()) })
            },
        );
        to_java(&mut env, response)
    }

    #[unsafe(no_mangle)]
    pub extern "system" fn Java_expo_modules_musiqyoutube_MusiqYouTubeGuestEngineModule_nativeLoad(
        mut env: JNIEnv<'_>, _this: JObject<'_>, handle: jlong, track_id: JString<'_>, at_millis: jlong,
    ) -> jstring {
        let response = from_java(&mut env, &track_id).map_or_else(
            |error| json!({"ok": false, "error": error.to_string()}).to_string(),
            |track_id| {
                let id = CString::new(track_id).unwrap_or_default();
                take_c_string(unsafe { musiq_yt_guest_engine_load(handle as u64, id.as_ptr(), at_millis.max(0) as u64) })
            },
        );
        to_java(&mut env, response)
    }

    macro_rules! jni_simple {
        ($name:ident, $ffi:ident) => {
            #[unsafe(no_mangle)]
            pub extern "system" fn $name(mut env: JNIEnv<'_>, _this: JObject<'_>, handle: jlong) -> jstring {
                to_java(&mut env, take_c_string(unsafe { $ffi(handle as u64) }))
            }
        };
    }

    jni_simple!(Java_expo_modules_musiqyoutube_MusiqYouTubeGuestEngineModule_nativePlay, musiq_yt_guest_engine_play);
    jni_simple!(Java_expo_modules_musiqyoutube_MusiqYouTubeGuestEngineModule_nativePause, musiq_yt_guest_engine_pause);
    jni_simple!(Java_expo_modules_musiqyoutube_MusiqYouTubeGuestEngineModule_nativeStatus, musiq_yt_guest_engine_status);
    jni_simple!(Java_expo_modules_musiqyoutube_MusiqYouTubeGuestEngineModule_nativeNextTokenRequest, musiq_yt_guest_engine_next_token_request);

    #[unsafe(no_mangle)]
    pub extern "system" fn Java_expo_modules_musiqyoutube_MusiqYouTubeGuestEngineModule_nativeSeek(
        mut env: JNIEnv<'_>, _this: JObject<'_>, handle: jlong, at_millis: jlong,
    ) -> jstring {
        to_java(&mut env, take_c_string(unsafe { musiq_yt_guest_engine_seek(handle as u64, at_millis.max(0) as u64) }))
    }

    #[unsafe(no_mangle)]
    pub extern "system" fn Java_expo_modules_musiqyoutube_MusiqYouTubeGuestEngineModule_nativeSetGain(
        mut env: JNIEnv<'_>, _this: JObject<'_>, handle: jlong, gain: jdouble,
    ) -> jstring {
        to_java(&mut env, take_c_string(unsafe { musiq_yt_guest_engine_set_gain(handle as u64, gain as f32) }))
    }

    #[unsafe(no_mangle)]
    pub extern "system" fn Java_expo_modules_musiqyoutube_MusiqYouTubeGuestEngineModule_nativeProvideToken(
        mut env: JNIEnv<'_>, _this: JObject<'_>, handle: jlong, binding: JString<'_>, token: JString<'_>,
    ) -> jstring {
        let response = (|| {
            let binding = from_java(&mut env, &binding)?;
            let binding = CString::new(binding)?;
            let token = if token.as_raw().is_null() {
                None
            } else {
                Some(CString::new(from_java(&mut env, &token)?)?)
            };
            let token_pointer = token.as_ref().map_or(ptr::null(), |value| value.as_ptr());
            Ok::<_, anyhow::Error>(take_c_string(unsafe {
                musiq_yt_guest_engine_provide_token(handle as u64, binding.as_ptr(), token_pointer)
            }))
        })().unwrap_or_else(|error| json!({"ok": false, "error": error.to_string()}).to_string());
        to_java(&mut env, response)
    }

    #[unsafe(no_mangle)]
    pub extern "system" fn Java_expo_modules_musiqyoutube_MusiqYouTubeGuestEngineModule_nativeDestroy(
        _env: JNIEnv<'_>, _this: JObject<'_>, handle: jlong,
    ) {
        unsafe { musiq_yt_guest_engine_destroy(handle as u64) };
    }
}
