use std::collections::HashMap;
use std::ffi::{c_char, c_int, c_ulonglong, CStr};
use std::fs::{self, File};
use std::io::{BufRead, BufReader, Read, Seek, SeekFrom, Write};
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex, OnceLock};
use std::time::Duration;

use am_audio::source::FileTrackSource;
use am_audio::{Engine, EngineConfig, Event as AudioEvent, Transport};
use mystify_audio::{GrowingAudio, GrowingReader};
use mystify_core::login::StoredSession;
use mystify_core::{ApiClient, AuthSession, Pathfinder, SpClient};
use symphonia::core::audio::SampleBuffer;
use symphonia::core::codecs::{DecoderOptions, CODEC_TYPE_NULL};
use symphonia::core::errors::Error as SymphoniaError;
use symphonia::core::formats::FormatOptions;
use symphonia::core::io::{MediaSourceStream, MediaSourceStreamOptions};
use symphonia::core::meta::MetadataOptions;
use symphonia::core::probe::Hint;

static STREAM_SEQUENCE: AtomicU64 = AtomicU64::new(1);
static START_TRACK_LOCK: Mutex<()> = Mutex::new(());
static MOBILE_PLAYER: OnceLock<Mutex<Option<MobilePlaybackSession>>> = OnceLock::new();

struct MobilePlaybackSession {
    engine: Arc<Engine>,
    audio: Arc<GrowingAudio>,
    stream_task: tokio::task::JoinHandle<()>,
    event_task: std::thread::JoinHandle<()>,
    state: Arc<Mutex<MobilePlayerState>>,
}

#[derive(Clone)]
struct MobilePlayerState {
    current_time: f64,
    duration_ms: u64,
    playing: bool,
    did_just_finish: bool,
    error: Option<String>,
}

fn mobile_player() -> &'static Mutex<Option<MobilePlaybackSession>> {
    MOBILE_PLAYER.get_or_init(|| Mutex::new(None))
}

fn mobile_player_status(session: &MobilePlaybackSession) -> serde_json::Value {
    let state = session
        .state
        .lock()
        .unwrap_or_else(|error| error.into_inner())
        .clone();
    serde_json::json!({
        "currentTime": state.current_time,
        "duration": state.duration_ms as f64 / 1000.0,
        "playing": state.playing,
        "didJustFinish": state.did_just_finish,
        "error": state.error,
    })
}

fn shutdown_mobile_session(session: MobilePlaybackSession, reason: &str) {
    session.audio.fail(reason.to_owned());
    session.stream_task.abort();
    session.engine.shutdown();
    let _ = session.event_task.join();
}

struct WavProgress {
    path: PathBuf,
    available: u64,
    total: Option<u64>,
    ready_at: u64,
    complete: bool,
    error: Option<String>,
}

struct ProgressiveWav {
    progress: Mutex<WavProgress>,
    changed: Condvar,
}

impl ProgressiveWav {
    fn new(path: PathBuf) -> Arc<Self> {
        Arc::new(Self {
            progress: Mutex::new(WavProgress {
                path,
                available: 0,
                total: None,
                ready_at: u64::MAX,
                complete: false,
                error: None,
            }),
            changed: Condvar::new(),
        })
    }

    fn configure(&self, total: u64, ready_at: u64) {
        let mut progress = self
            .progress
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        progress.total = Some(total);
        progress.ready_at = ready_at.min(total);
        self.changed.notify_all();
    }

    fn wrote(&self, count: usize) {
        let mut progress = self
            .progress
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        progress.available = progress.available.saturating_add(count as u64);
        self.changed.notify_all();
    }

    fn finish(&self, final_path: PathBuf) {
        let mut progress = self
            .progress
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        progress.path = final_path;
        progress.complete = true;
        self.changed.notify_all();
    }

    fn fail(&self, message: impl Into<String>) {
        let mut progress = self
            .progress
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        if !progress.complete {
            progress.error = Some(message.into());
        }
        self.changed.notify_all();
    }

    fn wait_until_playable(&self) -> Result<(), String> {
        let progress = self
            .progress
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        let progress = self
            .changed
            .wait_while(progress, |progress| {
                progress.available < progress.ready_at
                    && !progress.complete
                    && progress.error.is_none()
            })
            .unwrap_or_else(|error| error.into_inner());
        if let Some(error) = &progress.error {
            return Err(error.clone());
        }
        if progress.total.is_none() || progress.available == 0 {
            return Err("Mystify did not produce playable audio data.".into());
        }
        Ok(())
    }
}

struct ProgressiveWavServer {
    port: u16,
    streams: Arc<Mutex<HashMap<String, Arc<ProgressiveWav>>>>,
    track_streams: Mutex<HashMap<String, (String, Arc<ProgressiveWav>)>>,
}

static PROGRESSIVE_WAV_SERVER: OnceLock<Result<ProgressiveWavServer, String>> = OnceLock::new();

fn progressive_wav_server() -> Result<&'static ProgressiveWavServer, String> {
    PROGRESSIVE_WAV_SERVER
        .get_or_init(|| {
            let listener = TcpListener::bind(("127.0.0.1", 0)).map_err(|error| {
                format!("Could not start the local Spotify audio source: {error}")
            })?;
            let port = listener
                .local_addr()
                .map_err(|error| format!("Could not read the local audio source port: {error}"))?
                .port();
            let streams = Arc::new(Mutex::new(HashMap::new()));
            let server_streams = streams.clone();
            std::thread::Builder::new()
                .name("musiq-progressive-audio-http".into())
                .spawn(move || {
                    for connection in listener.incoming() {
                        if let Ok(connection) = connection {
                            let streams = server_streams.clone();
                            let _ = std::thread::Builder::new()
                                .name("musiq-progressive-audio-client".into())
                                .spawn(move || serve_progressive_request(connection, streams));
                        }
                    }
                })
                .map_err(|error| {
                    format!("Could not start the local audio source thread: {error}")
                })?;
            Ok(ProgressiveWavServer {
                port,
                streams,
                track_streams: Mutex::new(HashMap::new()),
            })
        })
        .as_ref()
        .map_err(Clone::clone)
}

struct MobileBackendSession {
    refresh_token: String,
    session: AuthSession,
}

static MYSTIFY_RUNTIME: OnceLock<Result<tokio::runtime::Runtime, String>> = OnceLock::new();
static MYSTIFY_SESSION: OnceLock<Mutex<Option<MobileBackendSession>>> = OnceLock::new();

fn mystify_runtime() -> Result<&'static tokio::runtime::Runtime, String> {
    MYSTIFY_RUNTIME
        .get_or_init(|| {
            tokio::runtime::Builder::new_multi_thread()
                .worker_threads(2)
                .enable_all()
                .build()
                .map_err(|error| format!("Could not start the Mystify backend runtime: {error}"))
        })
        .as_ref()
        .map_err(Clone::clone)
}

fn mystify_session(
    access_token: &str,
    refresh_token: &str,
    expires_at_ms: u64,
) -> Result<AuthSession, String> {
    if access_token.is_empty() || refresh_token.is_empty() {
        return Err("Connect Spotify again before using its backend.".into());
    }
    let sessions = MYSTIFY_SESSION.get_or_init(|| Mutex::new(None));
    let mut current = sessions
        .lock()
        .map_err(|_| "Mystify's mobile session state is unavailable.".to_owned())?;
    if current
        .as_ref()
        .is_none_or(|saved| saved.refresh_token != refresh_token)
    {
        let stored = StoredSession {
            access_token: access_token.to_owned(),
            refresh_token: refresh_token.to_owned(),
            expires_at_ms,
            scope: None,
            username: None,
        };
        *current = Some(MobileBackendSession {
            refresh_token: refresh_token.to_owned(),
            session: AuthSession::from_stored_session(stored),
        });
    }
    current
        .as_ref()
        .map(|saved| saved.session.clone())
        .ok_or_else(|| "Mystify's mobile session could not be created.".to_owned())
}

fn clear_mystify_session() {
    if let Some(sessions) = MYSTIFY_SESSION.get() {
        if let Ok(mut current) = sessions.lock() {
            *current = None;
        }
    }
}

fn start_progressive_track(
    track_uri: &str,
    access_token: &str,
    refresh_token: &str,
    expires_at_ms: u64,
    duration_seconds: f64,
    cache_dir: &Path,
) -> Result<String, String> {
    if !track_uri.starts_with("spotify:track:") {
        return Err("Expected a Spotify track URI.".into());
    }
    if access_token.is_empty() || refresh_token.is_empty() {
        return Err("Connect Spotify again before playing this track.".into());
    }
    if !duration_seconds.is_finite() || duration_seconds <= 0.0 {
        return Err("Spotify did not provide a valid track duration for playback.".into());
    }

    let track_id = track_uri
        .strip_prefix("spotify:track:")
        .ok_or_else(|| "Expected a Spotify track URI.".to_string())?;
    let output_path = cache_dir.join(format!("spotify-{track_id}.wav"));
    if output_path.is_file() {
        return Ok(String::new());
    }
    let session = mystify_session(access_token, refresh_token, expires_at_ms)?;
    let runtime = mystify_runtime()?;
    fs::create_dir_all(cache_dir)
        .map_err(|error| format!("Could not create audio cache: {error}"))?;

    let server = progressive_wav_server()?;
    let start_guard = START_TRACK_LOCK
        .lock()
        .unwrap_or_else(|error| error.into_inner());
    let existing = server
        .track_streams
        .lock()
        .map_err(|_| "The local Spotify audio source is unavailable.".to_owned())?
        .get(track_id)
        .cloned();
    if let Some((existing_key, existing_state)) = existing {
        drop(start_guard);
        if let Err(error) = existing_state.wait_until_playable() {
            if let Ok(mut track_streams) = server.track_streams.lock() {
                if track_streams
                    .get(track_id)
                    .is_some_and(|(key, _)| key == &existing_key)
                {
                    track_streams.remove(track_id);
                }
            }
            return Err(error);
        }
        return Ok(format!(
            "http://127.0.0.1:{}/{}.wav",
            server.port, existing_key
        ));
    }
    let sequence = STREAM_SEQUENCE.fetch_add(1, Ordering::Relaxed);
    let key = format!("{track_id}-{}-{sequence}", std::process::id());
    let partial_path = cache_dir.join(format!("spotify-{track_id}-{sequence}.wav.partial"));
    let _ = fs::remove_file(&partial_path);
    let state = ProgressiveWav::new(partial_path.clone());
    server
        .streams
        .lock()
        .map_err(|_| "The local Spotify audio source is unavailable.".to_owned())?
        .insert(key.clone(), state.clone());
    server
        .track_streams
        .lock()
        .map_err(|_| "The local Spotify audio source is unavailable.".to_owned())?
        .insert(track_id.to_owned(), (key.clone(), state.clone()));
    drop(start_guard);

    let track_uri_owned = track_uri.to_owned();
    let decode_state = state.clone();
    let download_state = state.clone();
    runtime.spawn(async move {
        let client = SpClient::new(ApiClient::from_session(&session));
        let result = client
            .stream_audio(&track_uri_owned, None, move |_format, audio| {
                let state = decode_state.clone();
                let state_on_spawn_error = state.clone();
                let final_path = output_path.clone();
                let worker = std::thread::Builder::new()
                    .name("musiq-progressive-wav-decoder".into())
                    .spawn(move || {
                        if let Err(error) = decode_progressive_wav(
                            audio,
                            &state,
                            duration_seconds,
                            &partial_path,
                            &final_path,
                        ) {
                            state.fail(error);
                        }
                    });
                if let Err(error) = worker {
                    state_on_spawn_error
                        .fail(format!("Could not start Spotify audio decoding: {error}"));
                }
            })
            .await;
        if let Err(error) = result {
            download_state.fail(error.to_string());
        }
    });
    state.wait_until_playable()?;
    Ok(format!("http://127.0.0.1:{}/{}.wav", server.port, key))
}

/// Feeds Mystify's growing decrypted audio into the same source and player engine
/// used by the desktop app: GrowingReader -> FileTrackSource -> am_audio::Engine.
fn start_direct_mobile_track(
    track_uri: &str,
    access_token: &str,
    refresh_token: &str,
    expires_at_ms: u64,
    duration_seconds: f64,
) -> Result<String, String> {
    if !track_uri.starts_with("spotify:track:") {
        return Err("Expected a Spotify track URI.".into());
    }
    if access_token.is_empty() || refresh_token.is_empty() {
        return Err("Connect Spotify again before playing this track.".into());
    }
    if !duration_seconds.is_finite() || duration_seconds <= 0.0 {
        return Err("Spotify did not provide a valid track duration for playback.".into());
    }
    track_uri
        .strip_prefix("spotify:track:")
        .filter(|id| !id.is_empty() && id.bytes().all(|byte| byte.is_ascii_alphanumeric()))
        .ok_or_else(|| "Spotify track URI contained an invalid track ID.".to_string())?;

    let _start_guard = START_TRACK_LOCK
        .lock()
        .unwrap_or_else(|error| error.into_inner());
    let previous = mobile_player()
        .lock()
        .map_err(|_| "Mystify's mobile player state is unavailable.".to_owned())?
        .take();
    if let Some(previous) = previous {
        shutdown_mobile_session(previous, "Spotify track was replaced.");
    }

    let session = mystify_session(access_token, refresh_token, expires_at_ms)?;
    let runtime = mystify_runtime()?;
    let (audio_sender, audio_receiver) = std::sync::mpsc::sync_channel(1);
    let callback_audio = Arc::new(Mutex::new(None::<Arc<GrowingAudio>>));
    let task_audio = callback_audio.clone();
    let error_sender = audio_sender.clone();
    let track_uri_owned = track_uri.to_owned();
    let stream_task = runtime.spawn(async move {
        let client = SpClient::new(ApiClient::from_session(&session));
        let result = client
            .stream_audio(&track_uri_owned, None, move |_format, audio| {
                if let Ok(mut stored) = callback_audio.lock() {
                    *stored = Some(audio.clone());
                }
                let _ = audio_sender.send(Ok(audio));
            })
            .await;
        if let Err(error) = result {
            let message = error.to_string();
            let audio = task_audio.lock().ok().and_then(|stored| stored.clone());
            if let Some(audio) = audio {
                audio.fail(message);
            } else {
                let _ = error_sender.send(Err(message));
            }
        }
    });

    let audio = match audio_receiver.recv_timeout(Duration::from_secs(60)) {
        Ok(Ok(audio)) => audio,
        Ok(Err(error)) => {
            stream_task.abort();
            return Err(error);
        }
        Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {
            stream_task.abort();
            return Err("Mystify did not start the Spotify audio stream in time.".into());
        }
        Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => {
            stream_task.abort();
            return Err("Mystify could not open the Spotify audio stream.".into());
        }
    };

    let duration_ms = (duration_seconds * 1000.0).round() as u64;
    let source = FileTrackSource::from_media_source(
        Box::new(GrowingReader::new(&audio)),
        track_uri,
        None,
        Some(Duration::from_millis(duration_ms)),
    )
    .map_err(|error| {
        audio.fail(error.to_string());
        stream_task.abort();
        error.to_string()
    })?;
    let (engine, events) = Engine::spawn(EngineConfig::default()).map_err(|error| {
        audio.fail(error.to_string());
        stream_task.abort();
        error.to_string()
    })?;
    let state = Arc::new(Mutex::new(MobilePlayerState {
        current_time: 0.0,
        duration_ms,
        playing: true,
        did_just_finish: false,
        error: None,
    }));
    let event_state = state.clone();
    let event_task = match std::thread::Builder::new()
        .name("musiq-mobile-audio-events".into())
        .spawn(move || {
            while let Ok(event) = events.recv() {
                let mut current = event_state
                    .lock()
                    .unwrap_or_else(|error| error.into_inner());
                match event {
                    AudioEvent::TransportChanged(transport) => {
                        current.playing = transport == Transport::Playing;
                        if transport == Transport::Ended {
                            current.did_just_finish = true;
                        }
                    }
                    AudioEvent::Position {
                        position_ms,
                        duration_ms,
                    } => {
                        current.current_time = position_ms as f64 / 1000.0;
                        if let Some(duration) = duration_ms {
                            current.duration_ms = duration;
                        }
                    }
                    AudioEvent::TrackEnded => {
                        current.playing = false;
                        current.did_just_finish = true;
                    }
                    AudioEvent::TrackFailed(message)
                    | AudioEvent::OutputFailed(message)
                    | AudioEvent::Error(message) => {
                        current.playing = false;
                        current.error = Some(message);
                    }
                    _ => {}
                }
            }
        }) {
        Ok(task) => task,
        Err(error) => {
            engine.shutdown();
            audio.fail(error.to_string());
            stream_task.abort();
            return Err(error.to_string());
        }
    };
    engine.load(Box::new(source), true);

    let status = {
        let mut active = mobile_player()
            .lock()
            .map_err(|_| "Mystify's mobile player state is unavailable.".to_owned())?;
        *active = Some(MobilePlaybackSession {
            engine,
            audio,
            stream_task,
            event_task,
            state,
        });
        let Some(session) = active.as_ref() else {
            return Err("Mystify could not activate the mobile player.".into());
        };
        mobile_player_status(session)
    };
    serde_json::to_string(&status).map_err(|error| error.to_string())
}

fn run_mobile_player_action(action: &str, value: &str) -> Result<String, String> {
    if action == "stop" {
        let session = mobile_player()
            .lock()
            .map_err(|_| "Mystify's mobile player state is unavailable.".to_owned())?
            .take();
        if let Some(session) = session {
            shutdown_mobile_session(session, "Spotify playback stopped.");
        }
        return Ok(
            r#"{"currentTime":0,"duration":0,"playing":false,"didJustFinish":false,"error":null}"#
                .into(),
        );
    }

    let mut active = mobile_player()
        .lock()
        .map_err(|_| "Mystify's mobile player state is unavailable.".to_owned())?;
    let session = active
        .as_mut()
        .ok_or_else(|| "There is no Spotify track loaded in Mystify's mobile player.".to_owned())?;
    match action {
        "status" => {}
        "play" => {
            session.engine.play();
            session
                .state
                .lock()
                .unwrap_or_else(|error| error.into_inner())
                .playing = true;
        }
        "pause" => {
            session.engine.pause();
            session
                .state
                .lock()
                .unwrap_or_else(|error| error.into_inner())
                .playing = false;
        }
        "toggle" => {
            let mut state = session
                .state
                .lock()
                .unwrap_or_else(|error| error.into_inner());
            state.playing = !state.playing;
            if state.playing {
                session.engine.play();
            } else {
                session.engine.pause();
            }
        }
        "seek" => {
            let seconds = value
                .parse::<f64>()
                .map_err(|_| "Spotify seek position was invalid.".to_owned())?;
            if !seconds.is_finite() || seconds < 0.0 {
                return Err("Spotify seek position was invalid.".into());
            }
            let max_ms = session
                .state
                .lock()
                .unwrap_or_else(|error| error.into_inner())
                .duration_ms;
            let target_ms = ((seconds * 1000.0).round() as u64).min(max_ms);
            session.engine.seek(Duration::from_millis(target_ms));
            let mut state = session
                .state
                .lock()
                .unwrap_or_else(|error| error.into_inner());
            state.current_time = target_ms as f64 / 1000.0;
            state.did_just_finish = false;
        }
        "volume" => {
            let volume = value
                .parse::<f32>()
                .map_err(|_| "Spotify player volume was invalid.".to_owned())?;
            if !volume.is_finite() {
                return Err("Spotify player volume was invalid.".into());
            }
            session.engine.set_volume(volume.clamp(0.0, 1.0));
        }
        _ => return Err(format!("Unsupported Mystify player action: {action}")),
    }
    let status = mobile_player_status(session);
    serde_json::to_string(&status).map_err(|error| error.to_string())
}

fn serve_progressive_request(
    connection: TcpStream,
    streams: Arc<Mutex<HashMap<String, Arc<ProgressiveWav>>>>,
) {
    let _ = connection.set_read_timeout(Some(Duration::from_secs(10)));
    let mut reader = match connection.try_clone() {
        Ok(clone) => BufReader::new(clone),
        Err(_) => return,
    };
    let mut request_line = String::new();
    if reader.read_line(&mut request_line).is_err() || request_line.len() > 8 * 1024 {
        return;
    }
    let mut range_header = None;
    loop {
        let mut line = String::new();
        match reader.read_line(&mut line) {
            Ok(0) | Err(_) => return,
            Ok(_) if line == "\r\n" || line == "\n" => break,
            Ok(_) if line.len() > 16 * 1024 => return,
            Ok(_) => {
                if let Some((name, value)) = line.split_once(':') {
                    if name.eq_ignore_ascii_case("range") {
                        range_header = Some(value.trim().to_owned());
                    }
                }
            }
        }
    }

    let mut parts = request_line.split_whitespace();
    let method = parts.next().unwrap_or_default();
    let path = parts.next().unwrap_or_default();
    let Some(key) = path
        .strip_prefix('/')
        .and_then(|path| path.strip_suffix(".wav"))
    else {
        let _ = connection.try_clone().and_then(|mut socket| {
            socket.write_all(
                b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
            )
        });
        return;
    };
    let state = streams
        .lock()
        .ok()
        .and_then(|streams| streams.get(key).cloned());
    let Some(state) = state else {
        let _ = connection.try_clone().and_then(|mut socket| {
            socket.write_all(
                b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
            )
        });
        return;
    };
    let total = match wait_for_wav_length(&state) {
        Ok(total) => total,
        Err(_) => {
            let _ = connection.try_clone().and_then(|mut socket| {
                socket.write_all(b"HTTP/1.1 503 Service Unavailable\r\nContent-Length: 0\r\nConnection: close\r\n\r\n")
            });
            return;
        }
    };
    let (start, end, partial) = match parse_byte_range(range_header.as_deref(), total) {
        Ok(range) => range,
        Err(()) => {
            let response = format!(
                "HTTP/1.1 416 Range Not Satisfiable\r\nContent-Range: bytes */{total}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
            );
            let _ = connection
                .try_clone()
                .and_then(|mut socket| socket.write_all(response.as_bytes()));
            return;
        }
    };
    let body_len = end.saturating_sub(start).saturating_add(1);
    let status = if partial {
        "206 Partial Content"
    } else {
        "200 OK"
    };
    let range = if partial {
        format!("Content-Range: bytes {start}-{end}/{total}\r\n")
    } else {
        String::new()
    };
    let response = format!(
        "HTTP/1.1 {status}\r\nContent-Type: audio/wav\r\nAccept-Ranges: bytes\r\nContent-Length: {body_len}\r\n{range}Connection: close\r\n\r\n"
    );
    let mut socket = connection;
    if socket.write_all(response.as_bytes()).is_err() || method.eq_ignore_ascii_case("HEAD") {
        return;
    }
    if !method.eq_ignore_ascii_case("GET") {
        return;
    }
    let _ = serve_wav_range(&mut socket, &state, start, end);
}

fn parse_byte_range(range: Option<&str>, total: u64) -> Result<(u64, u64, bool), ()> {
    if total == 0 {
        return Err(());
    }
    let Some(range) = range else {
        return Ok((0, total - 1, false));
    };
    let value = range.strip_prefix("bytes=").ok_or(())?;
    let (start, end) = value.split_once('-').ok_or(())?;
    if start.is_empty() {
        let suffix = end.parse::<u64>().map_err(|_| ())?.min(total);
        if suffix == 0 {
            return Err(());
        }
        return Ok((total - suffix, total - 1, true));
    }
    let start = start.parse::<u64>().map_err(|_| ())?;
    if start >= total {
        return Err(());
    }
    let end = if end.is_empty() {
        total - 1
    } else {
        end.parse::<u64>().map_err(|_| ())?.min(total - 1)
    };
    if end < start {
        return Err(());
    }
    Ok((start, end, true))
}

fn wait_for_wav_length(state: &ProgressiveWav) -> Result<u64, String> {
    let progress = state
        .progress
        .lock()
        .unwrap_or_else(|error| error.into_inner());
    let progress = state
        .changed
        .wait_while(progress, |progress| {
            progress.total.is_none() && progress.error.is_none()
        })
        .unwrap_or_else(|error| error.into_inner());
    if let Some(error) = &progress.error {
        return Err(error.clone());
    }
    progress
        .total
        .ok_or_else(|| "Spotify WAV stream length is unavailable.".to_owned())
}

fn serve_wav_range(
    socket: &mut TcpStream,
    state: &ProgressiveWav,
    start: u64,
    end: u64,
) -> Result<(), String> {
    let mut position = start;
    let mut buffer = vec![0u8; 64 * 1024];
    while position <= end {
        let (path, available, complete, error) = {
            let progress = state
                .progress
                .lock()
                .unwrap_or_else(|error| error.into_inner());
            let progress = state
                .changed
                .wait_while(progress, |progress| {
                    progress.available <= position && !progress.complete && progress.error.is_none()
                })
                .unwrap_or_else(|error| error.into_inner());
            (
                progress.path.clone(),
                progress.available,
                progress.complete,
                progress.error.clone(),
            )
        };
        if available <= position {
            return Err(error.unwrap_or_else(|| {
                if complete {
                    "Spotify audio ended before the requested range was ready.".into()
                } else {
                    "Spotify audio is not ready.".into()
                }
            }));
        }
        let count = (available - position)
            .min((end - position).saturating_add(1))
            .min(buffer.len() as u64) as usize;
        let mut file = match File::open(&path) {
            Ok(file) => file,
            Err(first_error) => {
                let progress = state
                    .progress
                    .lock()
                    .unwrap_or_else(|error| error.into_inner());
                let (progress, _) = state
                    .changed
                    .wait_timeout_while(progress, Duration::from_secs(1), |progress| {
                        progress.path == path && !progress.complete && progress.error.is_none()
                    })
                    .unwrap_or_else(|error| error.into_inner());
                File::open(&progress.path)
                    .map_err(|_| format!("Could not open growing Spotify audio: {first_error}"))?
            }
        };
        file.seek(SeekFrom::Start(position))
            .map_err(|error| format!("Could not seek in Spotify audio: {error}"))?;
        file.read_exact(&mut buffer[..count])
            .map_err(|error| format!("Could not read growing Spotify audio: {error}"))?;
        socket
            .write_all(&buffer[..count])
            .map_err(|error| format!("Spotify audio player disconnected: {error}"))?;
        position = position.saturating_add(count as u64);
    }
    Ok(())
}

fn decode_progressive_wav(
    audio: Arc<mystify_audio::GrowingAudio>,
    state: &ProgressiveWav,
    duration_seconds: f64,
    partial_path: &Path,
    final_path: &Path,
) -> Result<(), String> {
    let stream = MediaSourceStream::new(
        Box::new(GrowingReader::new(&audio)),
        MediaSourceStreamOptions::default(),
    );
    let mut hint = Hint::new();
    hint.with_extension("ogg");
    let mut probed = symphonia::default::get_probe()
        .format(
            &hint,
            stream,
            &FormatOptions::default(),
            &MetadataOptions::default(),
        )
        .map_err(|error| format!("Spotify Ogg stream could not be opened: {error}"))?;
    let format = &mut probed.format;
    let track = format
        .tracks()
        .iter()
        .find(|track| track.codec_params.codec != CODEC_TYPE_NULL)
        .ok_or_else(|| "Spotify stream did not contain a supported audio track.".to_string())?;
    let track_id = track.id;
    let codec_params = track.codec_params.clone();
    let sample_rate = codec_params.sample_rate.unwrap_or(44_100);
    let channels = codec_params
        .channels
        .ok_or_else(|| "Spotify stream did not include an audio channel layout.".to_string())?
        .count();
    let channels = u16::try_from(channels).map_err(|_| "Unsupported Spotify channel count.")?;
    let expected_frames = (duration_seconds * f64::from(sample_rate)).round() as u64;
    let data_bytes = expected_frames
        .checked_mul(u64::from(channels))
        .and_then(|samples| samples.checked_mul(2))
        .ok_or_else(|| "Spotify track duration is too large to stream as WAV.".to_owned())?;
    let riff_bytes = data_bytes
        .checked_add(36)
        .filter(|size| *size <= u64::from(u32::MAX))
        .ok_or_else(|| "Spotify track duration is too large to stream as WAV.".to_owned())?;
    let total_bytes = data_bytes + 44;
    let expected_samples = expected_frames
        .checked_mul(u64::from(channels))
        .ok_or_else(|| "Spotify track sample count is too large.".to_owned())?;

    let mut output = File::create(partial_path)
        .map_err(|error| format!("Could not create progressive Spotify WAV: {error}"))?;
    let mut header = Vec::with_capacity(44);
    header.extend_from_slice(b"RIFF");
    header.extend_from_slice(&(riff_bytes as u32).to_le_bytes());
    header.extend_from_slice(b"WAVEfmt ");
    header.extend_from_slice(&16u32.to_le_bytes());
    header.extend_from_slice(&1u16.to_le_bytes());
    header.extend_from_slice(&channels.to_le_bytes());
    header.extend_from_slice(&sample_rate.to_le_bytes());
    let block_align = channels.saturating_mul(2);
    let byte_rate = sample_rate.saturating_mul(u32::from(block_align));
    header.extend_from_slice(&byte_rate.to_le_bytes());
    header.extend_from_slice(&block_align.to_le_bytes());
    header.extend_from_slice(&16u16.to_le_bytes());
    header.extend_from_slice(b"data");
    header.extend_from_slice(&(data_bytes as u32).to_le_bytes());
    output
        .write_all(&header)
        .map_err(|error| format!("Could not write progressive Spotify WAV header: {error}"))?;
    let ready_at = (44u64 + u64::from(sample_rate) * u64::from(channels) * 2).min(total_bytes);
    state.configure(total_bytes, ready_at);
    state.wrote(header.len());

    let mut decoder = symphonia::default::get_codecs()
        .make(&codec_params, &DecoderOptions::default())
        .map_err(|error| format!("Spotify audio decoder could not be created: {error}"))?;
    let mut written_samples = 0u64;
    loop {
        let packet = match format.next_packet() {
            Ok(packet) => packet,
            Err(SymphoniaError::IoError(error))
                if error.kind() == std::io::ErrorKind::UnexpectedEof =>
            {
                break
            }
            Err(SymphoniaError::ResetRequired) => {
                decoder.reset();
                continue;
            }
            Err(error) => {
                return Err(format!(
                    "Spotify audio stream failed while decoding: {error}"
                ))
            }
        };
        if packet.track_id() != track_id {
            continue;
        }
        let decoded = decoder
            .decode(&packet)
            .map_err(|error| format!("Spotify audio packet could not be decoded: {error}"))?;
        let mut samples = SampleBuffer::<i16>::new(decoded.capacity() as u64, *decoded.spec());
        samples.copy_interleaved_ref(decoded);
        let available_samples = expected_samples.saturating_sub(written_samples) as usize;
        let count = available_samples.min(samples.samples().len());
        for sample_chunk in samples.samples()[..count].chunks(8 * 1024) {
            let mut pcm = Vec::with_capacity(sample_chunk.len() * 2);
            for sample in sample_chunk {
                pcm.extend_from_slice(&sample.to_le_bytes());
            }
            output
                .write_all(&pcm)
                .map_err(|error| format!("Could not write decoded Spotify audio: {error}"))?;
            state.wrote(pcm.len());
        }
        written_samples += count as u64;
    }

    let missing_samples = expected_samples.saturating_sub(written_samples);
    let max_padding = u64::from(sample_rate) * u64::from(channels) * 2;
    if missing_samples > max_padding {
        return Err(
            "Mystify's Spotify stream ended before the expected track audio was decoded.".into(),
        );
    }
    if missing_samples > 0 {
        let silence = vec![0u8; 16 * 1024];
        let mut bytes_left = missing_samples * 2;
        while bytes_left > 0 {
            let count = bytes_left.min(silence.len() as u64) as usize;
            output
                .write_all(&silence[..count])
                .map_err(|error| format!("Could not finish decoded Spotify audio: {error}"))?;
            state.wrote(count);
            bytes_left -= count as u64;
        }
    }
    output
        .sync_all()
        .map_err(|error| format!("Could not flush decoded Spotify audio: {error}"))?;
    fs::rename(partial_path, final_path)
        .map_err(|error| format!("Could not finalize the Spotify audio cache file: {error}"))?;
    state.finish(final_path.to_path_buf());
    Ok(())
}

fn load_playlist_tracks_json(
    playlist_uri: &str,
    access_token: &str,
    refresh_token: &str,
    expires_at_ms: u64,
) -> Result<String, String> {
    if !playlist_uri.starts_with("spotify:playlist:") {
        return Err("Expected a Spotify playlist URI.".into());
    }
    if access_token.is_empty() || refresh_token.is_empty() {
        return Err("Connect Spotify again before loading this playlist.".into());
    }
    let playlist_uri = playlist_uri.to_owned();
    let session = mystify_session(access_token, refresh_token, expires_at_ms)?;
    mystify_runtime()?.block_on(async move {
        let api = ApiClient::from_session(&session);
        let sp = SpClient::new(api.clone());
        let page = mystify_core::catalog::load_playlist(&sp, &api, &playlist_uri)
            .await
            .map_err(|error| error.to_string())?;
        let tracks: Vec<_> = page
            .tracks
            .into_iter()
            .filter(|track| track.playable && track.uri.starts_with("spotify:track:"))
            .map(|track| {
                serde_json::json!({
                    "uri": track.uri,
                    "title": track.title,
                    "artist": track.artist_names,
                    "album": track.album.map(|album| album.name).unwrap_or_default(),
                    "durationMs": track.duration_ms,
                    "artwork": track.art.pick(300).unwrap_or_default(),
                })
            })
            .collect();
        serde_json::to_string(&tracks).map_err(|error| error.to_string())
    })
}

fn run_mystify_catalog_query(
    operation: &str,
    variables_json: &str,
    access_token: &str,
    refresh_token: &str,
    expires_at_ms: u64,
) -> Result<String, String> {
    if access_token.is_empty() || refresh_token.is_empty() {
        return Err("Connect Spotify again before loading its catalog.".into());
    }
    let variables: serde_json::Value = serde_json::from_str(variables_json)
        .map_err(|error| format!("Spotify query variables were invalid: {error}"))?;
    let operation = operation.to_owned();
    let session = mystify_session(access_token, refresh_token, expires_at_ms)?;
    mystify_runtime()?.block_on(async move {
        let api = ApiClient::from_session(&session);
        let pathfinder = Pathfinder::new(api.clone());
        let payload = match operation.as_str() {
            "searchDesktop" => {
                let search_term = variables
                    .get("searchTerm")
                    .and_then(serde_json::Value::as_str)
                    .ok_or_else(|| "Mystify search query is missing its term.".to_string())?;
                pathfinder
                    .search_desktop(search_term)
                    .await
                    .map_err(|error| error.to_string())?
            }
            "libraryV3" => {
                let library = mystify_core::catalog::load_library_v3(&pathfinder, None)
                    .await
                    .map_err(|error| error.to_string())?;
                let playlists: Vec<_> = library
                    .items
                    .into_iter()
                    .filter(|item| item.kind == mystify_core::catalog::LibraryKind::Playlist)
                    .map(|item| {
                        serde_json::json!({
                            "uri": item.uri,
                            "name": item.name,
                            "owner": item.subtitle,
                            "artwork": item.art.pick(300).unwrap_or_default(),
                            "trackCount": item.count.unwrap_or(0),
                        })
                    })
                    .collect();
                serde_json::json!({ "items": playlists })
            }
            "getAlbum" => {
                let uri = variables
                    .get("uri")
                    .and_then(serde_json::Value::as_str)
                    .ok_or_else(|| "Mystify album query is missing its URI.".to_string())?;
                let album = mystify_core::catalog::load_album(&pathfinder, uri)
                    .await
                    .map_err(|error| error.to_string())?;
                let album_title = album.title;
                let album_artwork = album.art.pick(300).unwrap_or_default();
                let tracks = album
                    .tracks
                    .into_iter()
                    .map(|track| {
                        let artwork = track.art.pick(300).unwrap_or_else(|| album_artwork.clone());
                        serde_json::json!({
                            "track": {
                                "uri": track.uri,
                                "name": track.title,
                                "artists": {
                                    "items": track.artists.into_iter().map(|artist| {
                                        serde_json::json!({ "profile": { "name": artist.name } })
                                    }).collect::<Vec<_>>()
                                },
                                "duration": { "totalMilliseconds": track.duration_ms },
                                "albumOfTrack": {
                                    "name": album_title,
                                    "coverArt": { "sources": [{ "url": artwork }] }
                                }
                            }
                        })
                    })
                    .collect::<Vec<_>>();
                let total_count = tracks.len();
                serde_json::json!({
                    "data": {
                        "albumUnion": {
                            "tracksV2": { "items": tracks, "totalCount": total_count }
                        }
                    }
                })
            }
            "home" | "queryArtistOverview" => pathfinder
                .web(&operation, variables)
                .await
                .map_err(|error| error.to_string())?,
            "lyrics" => {
                let uri = variables
                    .get("uri")
                    .and_then(serde_json::Value::as_str)
                    .ok_or_else(|| "Mystify lyrics query is missing its track URI.".to_string())?;
                serde_json::to_value(
                    mystify_core::lyrics::load_lyrics(&api, uri)
                        .await
                        .map_err(|error| error.to_string())?,
                )
                .map_err(|error| error.to_string())?
            }
            "getTrack" => {
                let uri = variables
                    .get("uri")
                    .and_then(serde_json::Value::as_str)
                    .ok_or_else(|| "Spotify getTrack query is missing its URI.".to_string())?;
                pathfinder
                    .get_track(uri)
                    .await
                    .map_err(|error| error.to_string())?
            }
            _ => return Err(format!("Unsupported Mystify catalog query: {operation}")),
        };
        serde_json::to_string(&payload).map_err(|error| error.to_string())
    })
}

fn run_mystify_auth_action(action: &str, value: &str) -> Result<String, String> {
    if action == "reset" {
        clear_mystify_session();
        return Ok(r#"{"ok":true}"#.to_owned());
    }
    let action = action.to_owned();
    let value = value.to_owned();
    mystify_runtime()?.block_on(async move {
        use mystify_core::login::DevicePoll;
        match action.as_str() {
            "start" => {
                let device =
                    mystify_core::login::start_device_login(mystify_core::login::DEFAULT_SCOPES)
                        .await
                        .map_err(|error| error.to_string())?;
                serde_json::to_string(&serde_json::json!({
                    "device_code": device.device_code,
                    "user_code": device.user_code,
                    "verification_uri": device.verification_uri,
                    "verification_uri_complete": device.verification_uri_complete,
                    "expires_in": device.expires_in,
                    "interval": device.interval,
                }))
                .map_err(|error| error.to_string())
            }
            "poll" => {
                let poll = match mystify_core::login::poll_device_token(&value).await {
                    Ok(poll) => poll,
                    Err(error) if mystify_core::login::poll_retryable(&error) => {
                        DevicePoll::Pending
                    }
                    Err(error) => return Err(error.to_string()),
                };
                match poll {
                    DevicePoll::Pending => Ok(r#"{"state":"pending"}"#.to_owned()),
                    DevicePoll::SlowDown => Ok(r#"{"state":"slow_down"}"#.to_owned()),
                    DevicePoll::Expired => Ok(r#"{"state":"expired"}"#.to_owned()),
                    DevicePoll::Denied => Ok(r#"{"state":"denied"}"#.to_owned()),
                    DevicePoll::Approved(session) => serde_json::to_string(&serde_json::json!({
                        "state": "approved",
                        "access_token": session.access_token,
                        "refresh_token": session.refresh_token,
                        "expires_at_ms": session.expires_at_ms,
                        "scope": session.scope,
                    }))
                    .map_err(|error| error.to_string()),
                }
            }
            "refresh" => {
                let refreshed = mystify_core::auth::refresh_plain(&value)
                    .await
                    .map_err(|error| error.to_string())?;
                clear_mystify_session();
                let expires_at_ms = std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .unwrap_or_default()
                    .as_millis()
                    .saturating_add(u128::from(refreshed.expires_in) * 1_000)
                    as u64;
                serde_json::to_string(&serde_json::json!({
                    "access_token": refreshed.access_token,
                    "refresh_token": refreshed.new_refresh_token.unwrap_or(value),
                    "expires_at_ms": expires_at_ms,
                    "expires_in": refreshed.expires_in,
                }))
                .map_err(|error| error.to_string())
            }
            _ => Err(format!("Unsupported Mystify auth action: {action}")),
        }
    })
}

unsafe fn string_argument<'a>(value: *const c_char, name: &str) -> Result<&'a str, String> {
    if value.is_null() {
        return Err(format!("Missing {name}."));
    }
    CStr::from_ptr(value)
        .to_str()
        .map_err(|_| format!("{name} was not valid UTF-8."))
}

unsafe fn prepare_from_c(
    track_uri: *const c_char,
    access_token: *const c_char,
    refresh_token: *const c_char,
    expires_at_ms: u64,
    duration_seconds: f64,
    cache_dir: *const c_char,
) -> Result<String, String> {
    let track_uri = string_argument(track_uri, "Spotify track URI")?;
    let access_token = string_argument(access_token, "Spotify access token")?;
    let refresh_token = string_argument(refresh_token, "Spotify refresh token")?;
    let cache_dir = string_argument(cache_dir, "audio cache directory")?;
    let track_id = track_uri
        .strip_prefix("spotify:track:")
        .ok_or_else(|| "Expected a Spotify track URI.".to_string())?;
    if track_id.is_empty() || !track_id.bytes().all(|byte| byte.is_ascii_alphanumeric()) {
        return Err("Spotify track URI contained an invalid track ID.".into());
    }
    start_progressive_track(
        track_uri,
        access_token,
        refresh_token,
        expires_at_ms,
        duration_seconds,
        Path::new(cache_dir),
    )
}

unsafe fn write_mobile_result(
    result: Result<String, String>,
    output: *mut c_char,
    output_capacity: usize,
    error_out: *mut c_char,
    error_capacity: usize,
) -> c_int {
    match result {
        Ok(value) if !output.is_null() && output_capacity > value.len() => {
            std::ptr::copy_nonoverlapping(value.as_ptr(), output.cast::<u8>(), value.len());
            *output.add(value.len()) = 0;
            0
        }
        Ok(_) => {
            let message = "Mystify player response exceeded the native buffer.";
            if !error_out.is_null() && error_capacity > 0 {
                let count = message.len().min(error_capacity - 1);
                std::ptr::copy_nonoverlapping(message.as_ptr(), error_out.cast::<u8>(), count);
                *error_out.add(count) = 0;
            }
            -1
        }
        Err(message) => {
            if !error_out.is_null() && error_capacity > 0 {
                let bytes = message.as_bytes();
                let count = bytes.len().min(error_capacity - 1);
                std::ptr::copy_nonoverlapping(bytes.as_ptr(), error_out.cast::<u8>(), count);
                *error_out.add(count) = 0;
            }
            -1
        }
    }
}

#[no_mangle]
pub unsafe extern "C" fn musiq_spotify_start_track(
    track_uri: *const c_char,
    access_token: *const c_char,
    refresh_token: *const c_char,
    expires_at_ms: c_ulonglong,
    duration_seconds: f64,
    output: *mut c_char,
    output_capacity: usize,
    error_out: *mut c_char,
    error_capacity: usize,
) -> c_int {
    let result = (|| -> Result<String, String> {
        let track_uri = string_argument(track_uri, "Spotify track URI")?;
        let access_token = string_argument(access_token, "Spotify access token")?;
        let refresh_token = string_argument(refresh_token, "Spotify refresh token")?;
        start_direct_mobile_track(
            track_uri,
            access_token,
            refresh_token,
            expires_at_ms,
            duration_seconds,
        )
    })();
    write_mobile_result(result, output, output_capacity, error_out, error_capacity)
}

#[no_mangle]
pub unsafe extern "C" fn musiq_spotify_player_action(
    action: *const c_char,
    value: *const c_char,
    output: *mut c_char,
    output_capacity: usize,
    error_out: *mut c_char,
    error_capacity: usize,
) -> c_int {
    let result = (|| -> Result<String, String> {
        let action = string_argument(action, "Mystify player action")?;
        let value = string_argument(value, "Mystify player value")?;
        run_mobile_player_action(action, value)
    })();
    write_mobile_result(result, output, output_capacity, error_out, error_capacity)
}

/// Starts Mystify's license -> CDN -> PlayPlay stream and returns once the native player has
/// enough decoded PCM to start. The local range server follows the WAV file as it grows.
#[no_mangle]
pub unsafe extern "C" fn musiq_spotify_prepare_track(
    track_uri: *const c_char,
    access_token: *const c_char,
    refresh_token: *const c_char,
    expires_at_ms: c_ulonglong,
    duration_seconds: f64,
    cache_dir: *const c_char,
    output: *mut c_char,
    output_capacity: usize,
    error_out: *mut c_char,
    error_capacity: usize,
) -> c_int {
    match prepare_from_c(
        track_uri,
        access_token,
        refresh_token,
        expires_at_ms,
        duration_seconds,
        cache_dir,
    ) {
        Ok(uri) if !output.is_null() && output_capacity > uri.len() => {
            std::ptr::copy_nonoverlapping(uri.as_ptr(), output.cast::<u8>(), uri.len());
            *output.add(uri.len()) = 0;
            0
        }
        Ok(_) => {
            let message = "Progressive Spotify source exceeded the native buffer.";
            if !error_out.is_null() && error_capacity > 0 {
                let count = message.len().min(error_capacity - 1);
                std::ptr::copy_nonoverlapping(message.as_ptr(), error_out.cast::<u8>(), count);
                *error_out.add(count) = 0;
            }
            -1
        }
        Err(error) => {
            if !error_out.is_null() && error_capacity > 0 {
                let bytes = error.as_bytes();
                let count = bytes.len().min(error_capacity - 1);
                std::ptr::copy_nonoverlapping(bytes.as_ptr(), error_out.cast::<u8>(), count);
                *error_out.add(count) = 0;
            }
            -1
        }
    }
}

#[no_mangle]
pub unsafe extern "C" fn musiq_spotify_load_playlist_tracks(
    playlist_uri: *const c_char,
    access_token: *const c_char,
    refresh_token: *const c_char,
    expires_at_ms: c_ulonglong,
    output: *mut c_char,
    output_capacity: usize,
    error_out: *mut c_char,
    error_capacity: usize,
) -> c_int {
    let result = (|| -> Result<String, String> {
        let playlist_uri = string_argument(playlist_uri, "Spotify playlist URI")?;
        let access_token = string_argument(access_token, "Spotify access token")?;
        let refresh_token = string_argument(refresh_token, "Spotify refresh token")?;
        load_playlist_tracks_json(playlist_uri, access_token, refresh_token, expires_at_ms)
    })();
    match result {
        Ok(json) if !output.is_null() && output_capacity > json.len() => {
            std::ptr::copy_nonoverlapping(json.as_ptr(), output.cast::<u8>(), json.len());
            *output.add(json.len()) = 0;
            0
        }
        Ok(_) => {
            let message = "Spotify playlist response exceeded the native buffer.";
            if !error_out.is_null() && error_capacity > 0 {
                let count = message.len().min(error_capacity - 1);
                std::ptr::copy_nonoverlapping(message.as_ptr(), error_out.cast::<u8>(), count);
                *error_out.add(count) = 0;
            }
            -1
        }
        Err(error) => {
            if !error_out.is_null() && error_capacity > 0 {
                let bytes = error.as_bytes();
                let count = bytes.len().min(error_capacity - 1);
                std::ptr::copy_nonoverlapping(bytes.as_ptr(), error_out.cast::<u8>(), count);
                *error_out.add(count) = 0;
            }
            -1
        }
    }
}

#[no_mangle]
pub unsafe extern "C" fn musiq_spotify_query_catalog(
    operation: *const c_char,
    variables_json: *const c_char,
    access_token: *const c_char,
    refresh_token: *const c_char,
    expires_at_ms: c_ulonglong,
    output: *mut c_char,
    output_capacity: usize,
    error_out: *mut c_char,
    error_capacity: usize,
) -> c_int {
    let result = (|| -> Result<String, String> {
        let operation = string_argument(operation, "Mystify query name")?;
        let variables_json = string_argument(variables_json, "Mystify query variables")?;
        let access_token = string_argument(access_token, "Spotify access token")?;
        let refresh_token = string_argument(refresh_token, "Spotify refresh token")?;
        run_mystify_catalog_query(
            operation,
            variables_json,
            access_token,
            refresh_token,
            expires_at_ms,
        )
    })();
    match result {
        Ok(json) if !output.is_null() && output_capacity > json.len() => {
            std::ptr::copy_nonoverlapping(json.as_ptr(), output.cast::<u8>(), json.len());
            *output.add(json.len()) = 0;
            0
        }
        Ok(_) => {
            let message = "Spotify catalog response exceeded the native buffer.";
            if !error_out.is_null() && error_capacity > 0 {
                let count = message.len().min(error_capacity - 1);
                std::ptr::copy_nonoverlapping(message.as_ptr(), error_out.cast::<u8>(), count);
                *error_out.add(count) = 0;
            }
            -1
        }
        Err(error) => {
            if !error_out.is_null() && error_capacity > 0 {
                let bytes = error.as_bytes();
                let count = bytes.len().min(error_capacity - 1);
                std::ptr::copy_nonoverlapping(bytes.as_ptr(), error_out.cast::<u8>(), count);
                *error_out.add(count) = 0;
            }
            -1
        }
    }
}

#[no_mangle]
pub unsafe extern "C" fn musiq_spotify_auth_action(
    action: *const c_char,
    value: *const c_char,
    output: *mut c_char,
    output_capacity: usize,
    error_out: *mut c_char,
    error_capacity: usize,
) -> c_int {
    let result = (|| -> Result<String, String> {
        let action = string_argument(action, "Mystify auth action")?;
        let value = string_argument(value, "Mystify auth value")?;
        run_mystify_auth_action(action, value)
    })();
    match result {
        Ok(json) if !output.is_null() && output_capacity > json.len() => {
            std::ptr::copy_nonoverlapping(json.as_ptr(), output.cast::<u8>(), json.len());
            *output.add(json.len()) = 0;
            0
        }
        Ok(_) => {
            let message = "Spotify auth response exceeded the native buffer.";
            if !error_out.is_null() && error_capacity > 0 {
                let count = message.len().min(error_capacity - 1);
                std::ptr::copy_nonoverlapping(message.as_ptr(), error_out.cast::<u8>(), count);
                *error_out.add(count) = 0;
            }
            -1
        }
        Err(error) => {
            if !error_out.is_null() && error_capacity > 0 {
                let bytes = error.as_bytes();
                let count = bytes.len().min(error_capacity - 1);
                std::ptr::copy_nonoverlapping(bytes.as_ptr(), error_out.cast::<u8>(), count);
                *error_out.add(count) = 0;
            }
            -1
        }
    }
}

#[cfg(target_os = "android")]
#[no_mangle]
pub extern "system" fn Java_expo_modules_musiqspotify_SpotifyNativeBridge_prepareTrack<'local>(
    mut env: jni::JNIEnv<'local>,
    _class: jni::objects::JClass<'local>,
    track_uri: jni::objects::JString<'local>,
    access_token: jni::objects::JString<'local>,
    refresh_token: jni::objects::JString<'local>,
    expires_at_ms: jni::sys::jlong,
    duration_seconds: jni::sys::jdouble,
    cache_dir: jni::objects::JString<'local>,
) -> jni::sys::jstring {
    let result = (|| -> Result<String, String> {
        let track_uri: String = env
            .get_string(&track_uri)
            .map_err(|error| error.to_string())?
            .into();
        let access_token: String = env
            .get_string(&access_token)
            .map_err(|error| error.to_string())?
            .into();
        let refresh_token: String = env
            .get_string(&refresh_token)
            .map_err(|error| error.to_string())?
            .into();
        let cache_dir: String = env
            .get_string(&cache_dir)
            .map_err(|error| error.to_string())?
            .into();
        let track_uri_c = std::ffi::CString::new(track_uri).map_err(|error| error.to_string())?;
        let access_token_c =
            std::ffi::CString::new(access_token).map_err(|error| error.to_string())?;
        let refresh_token_c =
            std::ffi::CString::new(refresh_token).map_err(|error| error.to_string())?;
        let cache_dir_c = std::ffi::CString::new(cache_dir).map_err(|error| error.to_string())?;
        let mut source = [0_i8; 4096];
        let mut error = [0_i8; 2048];
        let status = unsafe {
            musiq_spotify_prepare_track(
                track_uri_c.as_ptr(),
                access_token_c.as_ptr(),
                refresh_token_c.as_ptr(),
                expires_at_ms as u64,
                duration_seconds,
                cache_dir_c.as_ptr(),
                source.as_mut_ptr(),
                source.len(),
                error.as_mut_ptr(),
                error.len(),
            )
        };
        if status != 0 {
            return Err(unsafe { CStr::from_ptr(error.as_ptr()) }
                .to_string_lossy()
                .into_owned());
        }
        let native_source = unsafe { CStr::from_ptr(source.as_ptr()) }
            .to_string_lossy()
            .into_owned();
        if !native_source.is_empty() {
            return Ok(native_source);
        }
        let track_id = track_uri_c
            .to_str()
            .ok()
            .and_then(|uri| uri.strip_prefix("spotify:track:"))
            .ok_or_else(|| "Invalid Spotify track URI.".to_string())?;
        Ok(
            Path::new(cache_dir_c.to_str().map_err(|error| error.to_string())?)
                .join(format!("spotify-{track_id}.wav"))
                .to_string_lossy()
                .into_owned(),
        )
    })();

    match result {
        Ok(path) => env
            .new_string(path)
            .map(|value| value.into_raw())
            .unwrap_or(std::ptr::null_mut()),
        Err(message) => {
            let _ = env.throw_new("java/lang/RuntimeException", message);
            std::ptr::null_mut()
        }
    }
}

#[cfg(target_os = "android")]
#[no_mangle]
pub extern "system" fn Java_expo_modules_musiqspotify_SpotifyNativeBridge_startTrack<'local>(
    mut env: jni::JNIEnv<'local>,
    _class: jni::objects::JClass<'local>,
    track_uri: jni::objects::JString<'local>,
    access_token: jni::objects::JString<'local>,
    refresh_token: jni::objects::JString<'local>,
    expires_at_ms: jni::sys::jlong,
    duration_seconds: jni::sys::jdouble,
) -> jni::sys::jstring {
    let result = (|| -> Result<String, String> {
        let track_uri: String = env
            .get_string(&track_uri)
            .map_err(|error| error.to_string())?
            .into();
        let access_token: String = env
            .get_string(&access_token)
            .map_err(|error| error.to_string())?
            .into();
        let refresh_token: String = env
            .get_string(&refresh_token)
            .map_err(|error| error.to_string())?
            .into();
        start_direct_mobile_track(
            &track_uri,
            &access_token,
            &refresh_token,
            expires_at_ms as u64,
            duration_seconds,
        )
    })();
    match result {
        Ok(json) => env
            .new_string(json)
            .map(|value| value.into_raw())
            .unwrap_or(std::ptr::null_mut()),
        Err(message) => {
            let _ = env.throw_new("java/lang/RuntimeException", message);
            std::ptr::null_mut()
        }
    }
}

#[cfg(target_os = "android")]
#[no_mangle]
pub extern "system" fn Java_expo_modules_musiqspotify_SpotifyNativeBridge_playerAction<'local>(
    mut env: jni::JNIEnv<'local>,
    _class: jni::objects::JClass<'local>,
    action: jni::objects::JString<'local>,
    value: jni::objects::JString<'local>,
) -> jni::sys::jstring {
    let result = (|| -> Result<String, String> {
        let action: String = env
            .get_string(&action)
            .map_err(|error| error.to_string())?
            .into();
        let value: String = env
            .get_string(&value)
            .map_err(|error| error.to_string())?
            .into();
        run_mobile_player_action(&action, &value)
    })();
    match result {
        Ok(json) => env
            .new_string(json)
            .map(|value| value.into_raw())
            .unwrap_or(std::ptr::null_mut()),
        Err(message) => {
            let _ = env.throw_new("java/lang/RuntimeException", message);
            std::ptr::null_mut()
        }
    }
}

#[cfg(target_os = "android")]
#[no_mangle]
pub extern "system" fn Java_expo_modules_musiqspotify_SpotifyNativeBridge_loadPlaylistTracks<
    'local,
>(
    mut env: jni::JNIEnv<'local>,
    _class: jni::objects::JClass<'local>,
    playlist_uri: jni::objects::JString<'local>,
    access_token: jni::objects::JString<'local>,
    refresh_token: jni::objects::JString<'local>,
    expires_at_ms: jni::sys::jlong,
) -> jni::sys::jstring {
    let result = (|| -> Result<String, String> {
        let playlist_uri: String = env
            .get_string(&playlist_uri)
            .map_err(|error| error.to_string())?
            .into();
        let access_token: String = env
            .get_string(&access_token)
            .map_err(|error| error.to_string())?
            .into();
        let refresh_token: String = env
            .get_string(&refresh_token)
            .map_err(|error| error.to_string())?
            .into();
        load_playlist_tracks_json(
            &playlist_uri,
            &access_token,
            &refresh_token,
            expires_at_ms as u64,
        )
    })();
    match result {
        Ok(json) => env
            .new_string(json)
            .map(|value| value.into_raw())
            .unwrap_or(std::ptr::null_mut()),
        Err(message) => {
            let _ = env.throw_new("java/lang/RuntimeException", message);
            std::ptr::null_mut()
        }
    }
}

#[cfg(target_os = "android")]
#[no_mangle]
pub extern "system" fn Java_expo_modules_musiqspotify_SpotifyNativeBridge_queryCatalog<'local>(
    mut env: jni::JNIEnv<'local>,
    _class: jni::objects::JClass<'local>,
    operation: jni::objects::JString<'local>,
    variables_json: jni::objects::JString<'local>,
    access_token: jni::objects::JString<'local>,
    refresh_token: jni::objects::JString<'local>,
    expires_at_ms: jni::sys::jlong,
) -> jni::sys::jstring {
    let result = (|| -> Result<String, String> {
        let operation: String = env
            .get_string(&operation)
            .map_err(|error| error.to_string())?
            .into();
        let variables_json: String = env
            .get_string(&variables_json)
            .map_err(|error| error.to_string())?
            .into();
        let access_token: String = env
            .get_string(&access_token)
            .map_err(|error| error.to_string())?
            .into();
        let refresh_token: String = env
            .get_string(&refresh_token)
            .map_err(|error| error.to_string())?
            .into();
        run_mystify_catalog_query(
            &operation,
            &variables_json,
            &access_token,
            &refresh_token,
            expires_at_ms as u64,
        )
    })();
    match result {
        Ok(json) => env
            .new_string(json)
            .map(|value| value.into_raw())
            .unwrap_or(std::ptr::null_mut()),
        Err(message) => {
            let _ = env.throw_new("java/lang/RuntimeException", message);
            std::ptr::null_mut()
        }
    }
}

#[cfg(target_os = "android")]
#[no_mangle]
pub extern "system" fn Java_expo_modules_musiqspotify_SpotifyNativeBridge_authAction<'local>(
    mut env: jni::JNIEnv<'local>,
    _class: jni::objects::JClass<'local>,
    action: jni::objects::JString<'local>,
    value: jni::objects::JString<'local>,
) -> jni::sys::jstring {
    let result = (|| -> Result<String, String> {
        let action: String = env
            .get_string(&action)
            .map_err(|error| error.to_string())?
            .into();
        let value: String = env
            .get_string(&value)
            .map_err(|error| error.to_string())?
            .into();
        run_mystify_auth_action(&action, &value)
    })();
    match result {
        Ok(json) => env
            .new_string(json)
            .map(|result| result.into_raw())
            .unwrap_or(std::ptr::null_mut()),
        Err(message) => {
            let _ = env.throw_new("java/lang/RuntimeException", message);
            std::ptr::null_mut()
        }
    }
}
