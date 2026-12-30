//! Playback through the real UI update loop.
//!
//! The complaints these cover are UI-path bugs: wrong speed and a missing channel. The
//! engine tests cannot see them because they never go through `Message` handling.

use std::sync::Arc;
use std::time::{Duration, Instant};

use am_audio::{Engine, EngineConfig, Event, Transport};
use am_catalog::Catalog;
use am_config::{Config, Paths};
use am_core::{SourceQuality, Track};
use am_db::Db;
use am_platform::PlatformInfo;
use am_ui::{App, Message, Services, Task};

struct NoKeySource;

#[async_trait::async_trait]
impl am_applemusic::KeySource for NoKeySource {
    async fn key(
        &self,
        _adam_id: &str,
        _uri: &str,
    ) -> am_applemusic::error::Result<am_applemusic::key_source::ContentKey> {
        Err(am_applemusic::AppleError::KeySource(
            "test key source".into(),
        ))
    }

    fn describe(&self) -> String {
        "test key source".into()
    }
}

fn write_stereo_wav(path: &std::path::Path, frames: u32) {
    let spec = hound::WavSpec {
        channels: 2,
        sample_rate: 48_000,
        bits_per_sample: 16,
        sample_format: hound::SampleFormat::Int,
    };
    let mut writer = hound::WavWriter::create(path, spec).expect("wav");
    for _ in 0..frames {
        writer.write_sample(12_000i16).expect("left");
        writer.write_sample(-12_000i16).expect("right");
    }
    writer.finalize().expect("finalize");
}

async fn services(dir: &std::path::Path) -> Arc<Services> {
    let db = Db::open_memory().await.expect("db");
    let (engine, events) = Engine::spawn(EngineConfig::default()).expect("engine");
    let apple = Arc::new(parking_lot::RwLock::new(None));
    Arc::new(Services {
        catalog: Catalog::with_shared(db, apple.clone()),
        engine,
        events: parking_lot::Mutex::new(events),
        config: parking_lot::Mutex::new(Config::default()),
        paths: Paths {
            config_file: dir.join("config.toml"),
            data_dir: dir.join("data"),
            cache_dir: dir.join("cache"),
            log_dir: dir.join("logs"),
            artwork_cache: dir.join("artwork"),
            token_cache: dir.join("tokens"),
        },
        artwork_http: reqwest::Client::new(),
        platform: PlatformInfo::current(),
        key_source: Arc::new(NoKeySource),
        ram_cache: Arc::new(am_applemusic::RamCachePolicy::new(false)),
        apple,
        session: am_applemusic::SessionStore::new(dir.join("session.json")),
        storefront: parking_lot::Mutex::new(am_core::Storefront::default()),
    })
}

fn local_track() -> Track {
    Track {
        id: am_core::Id::new("local:1"),
        title: "t".into(),
        artist: "a".into(),
        album: "b".into(),
        album_id: None,
        artist_id: None,
        artwork: None,
        duration_ms: Some(60_000),
        disc_number: None,
        track_number: None,
        qualities: vec![SourceQuality::new(
            am_core::Codec::Pcm,
            am_core::SampleKind::S16,
            48_000,
            am_core::ChannelLayout::Stereo,
        )],
        has_lyrics: false,
        is_favourite: false,
        info: Default::default(),
    }
}

/// Playing through `Message::PlayTrack` must advance at roughly real time.
#[tokio::test]
async fn ui_playback_runs_at_real_time() {
    let dir = tempfile::tempdir().expect("tempdir");
    let wav = dir.path().join("tone.wav");
    write_stereo_wav(&wav, 48_000 * 8);
    let services = services(dir.path()).await;
    let handle = services.clone();

    let (mut app, _task) = App::new(services);
    // The local path is resolved through the catalog, which needs the row.
    handle
        .catalog
        .db()
        .upsert_local_track(&am_db::LocalTrack {
            id: 1,
            path: wav.display().to_string(),
            title: "t".into(),
            artist: "a".into(),
            album: "b".into(),
            album_artist: None,
            track_number: None,
            disc_number: None,
            year: None,
            genre: None,
            duration_ms: Some(60_000),
            codec: am_core::Codec::Pcm,
            sample_kind: am_core::SampleKind::S16,
            sample_rate: 48_000,
            channels: 2,
            bitrate: None,
            size_bytes: 100,
        })
        .await
        .expect("insert");

    // The catalog lookup runs inside an async task; feed its result directly so the test
    // can stay synchronous and still exercise the UI's load handling.
    let _ = app.dispatch(Message::LocalPathReady {
        track: Box::new(local_track()),
        path: wav.clone(),
    });
    // Let the catalog lookup and the sink settle.
    // Opening the device takes about six seconds after the other tests: this only
    // bounds the wait, the speed is what is checked below.
    let deadline = Instant::now() + Duration::from_secs(20);
    while app.position() == 0 && Instant::now() < deadline {
        // Position comes from engine events, which the UI drains on its tick.
        let _ = app.dispatch(Message::Tick);
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    let start = app.position();
    let wall = Instant::now();
    let until = Instant::now() + Duration::from_secs(3);
    while Instant::now() < until {
        let _ = app.dispatch(Message::Tick);
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    let advanced = app.position().saturating_sub(start);
    let elapsed = wall.elapsed().as_millis() as u64;

    assert!(start > 0, "playback never started");
    // Real time is 1.0; allow the buffer look-ahead and scheduling jitter.
    assert!(
        advanced > elapsed * 7 / 10,
        "advanced {advanced} ms in {elapsed} ms: too slow"
    );
    assert!(
        advanced < elapsed * 2,
        "advanced {advanced} ms in {elapsed} ms: too fast"
    );
}

/// Logging out must delete the stored session, otherwise the next start resumes it.
#[tokio::test]
async fn logout_removes_the_session_file() {
    let dir = tempfile::tempdir().expect("tempdir");
    let services = services(dir.path()).await;
    let store = services.session.clone();
    let mut session = am_applemusic::Session::new("media-token", "dev-token");
    session.storefront = Some("it".into());
    store.save(&session).expect("save");
    assert!(store.load().is_some());

    let (mut app, _task) = App::new(services);
    let _ = app.dispatch(Message::DisconnectAccount);

    assert!(store.load().is_none(), "the session stayed on disk");
}

/// When the session can't be deleted the app must say so, not claim to be signed out.
#[tokio::test]
async fn a_failed_logout_is_reported() {
    let dir = tempfile::tempdir().expect("tempdir");
    let services = services(dir.path()).await;
    // A folder in place of the file: deleting it as a file fails on every system.
    std::fs::create_dir_all(services.session.path()).expect("folder");

    let (mut app, _task) = App::new(services);
    let _ = app.dispatch(Message::DisconnectAccount);

    assert!(app.error_message().is_some(), "the failure was hidden");
}

#[tokio::test]
async fn slow_network_toggle_updates_the_live_cache_policy() {
    let dir = tempfile::tempdir().expect("tempdir");
    let services = services(dir.path()).await;
    assert!(!services.config.lock().apple_music.cache_track_in_ram);
    assert!(!services.ram_cache.enabled());

    let (mut app, _task) = App::new(services.clone());
    let _ = app.dispatch(Message::ToggleSlowNetwork);
    assert!(services.config.lock().apple_music.cache_track_in_ram);
    assert!(services.ram_cache.enabled());

    let _ = app.dispatch(Message::ToggleSlowNetwork);
    assert!(!services.config.lock().apple_music.cache_track_in_ram);
    assert!(!services.ram_cache.enabled());
}

/// Control messages must stay cheap while audio plays, otherwise the UI lags behind.
#[tokio::test]
async fn control_messages_stay_responsive() {
    let dir = tempfile::tempdir().expect("tempdir");
    let wav = dir.path().join("tone.wav");
    write_stereo_wav(&wav, 48_000 * 30);
    let services = services(dir.path()).await;
    let (mut app, _task) = App::new(services);

    let _ = app.dispatch(Message::LocalPathReady {
        track: Box::new(local_track()),
        path: wav.clone(),
    });
    for _ in 0..20 {
        let _ = app.dispatch(Message::Tick);
        tokio::time::sleep(Duration::from_millis(50)).await;
    }

    let start = Instant::now();
    for step in 0..20 {
        let _ = app.dispatch(Message::SetVolume(1.0 - step as f32 * 0.03));
        let _ = app.dispatch(Message::Seek(30_000.0 + step as f32 * 100.0));
        let _ = app.dispatch(Message::Tick);
    }
    let average = start.elapsed() / 60;
    println!("average dispatch {average:?}");
    assert!(
        average < Duration::from_millis(20),
        "slow dispatch: {average:?}"
    );
}

/// Services whose engine events are written by the test, plus two tracks in the catalog.
async fn scripted_services(
    dir: &std::path::Path,
) -> (Arc<Services>, std::sync::mpsc::Sender<Event>) {
    let (sender, receiver) = std::sync::mpsc::channel();
    let mut services = Arc::try_unwrap(services(dir).await)
        .ok()
        .expect("unshared services");
    services.events = parking_lot::Mutex::new(receiver);
    for id in [1, 2] {
        let wav = dir.join(format!("{id}.wav"));
        write_stereo_wav(&wav, 480);
        services
            .catalog
            .db()
            .upsert_local_track(&am_db::LocalTrack {
                id,
                path: wav.display().to_string(),
                title: "t".into(),
                artist: "a".into(),
                album: "b".into(),
                album_artist: None,
                track_number: None,
                disc_number: None,
                year: None,
                genre: None,
                duration_ms: Some(10),
                codec: am_core::Codec::Pcm,
                sample_kind: am_core::SampleKind::S16,
                sample_rate: 48_000,
                channels: 2,
                bitrate: None,
                size_bytes: 100,
            })
            .await
            .expect("insert");
    }
    (Arc::new(services), sender)
}

fn queued(id: u32) -> Track {
    Track {
        id: am_core::Id::new(format!("local:{id}")),
        title: format!("Song {id}"),
        ..local_track()
    }
}

fn play_tracks(app: &mut App, ids: &[u32]) {
    let _ = app.dispatch(Message::PlayTracks {
        tracks: ids.iter().copied().map(queued).collect(),
        start: 0,
    });
}

async fn messages(task: Task<Message>) -> Vec<Message> {
    let (sender, mut receiver) = tokio::sync::mpsc::unbounded_channel();
    task.spawn(sender);
    let mut out = Vec::new();
    while let Some(message) = receiver.recv().await {
        out.push(message);
    }
    out
}

fn loads(messages: &[Message], wanted: &str) -> bool {
    messages.iter().any(|message| {
        matches!(message, Message::LocalPathReady { track, .. } if track.id.as_str() == wanted)
    })
}

#[tokio::test]
async fn track_end_starts_the_next_queued_track() {
    let dir = tempfile::tempdir().expect("tempdir");
    let (services, _events) = scripted_services(dir.path()).await;
    let (mut app, _task) = App::new(services);
    play_tracks(&mut app, &[1, 2]);

    let task = app.dispatch(Message::Engine(Event::TrackEnded));

    assert_eq!(app.queue_index(), 1);
    assert!(loads(&messages(task).await, "local:2"));
}

#[tokio::test]
async fn play_after_the_last_track_reloads_it_and_recovers_controls() {
    let dir = tempfile::tempdir().expect("tempdir");
    let (services, _events) = scripted_services(dir.path()).await;
    let (mut app, _task) = App::new(services);
    play_tracks(&mut app, &[1]);
    assert_eq!(app.transport_state(), Transport::Playing);

    let task = app.dispatch(Message::Engine(Event::TrackEnded));
    assert_eq!(app.transport_state(), Transport::Ended);
    assert!(messages(task).await.is_empty());

    let task = app.dispatch(Message::TogglePlay);
    assert_eq!(app.transport_state(), Transport::Playing);
    assert!(loads(&messages(task).await, "local:1"));
}

#[tokio::test]
async fn tick_keeps_the_tasks_started_by_engine_events() {
    let dir = tempfile::tempdir().expect("tempdir");
    let (services, events) = scripted_services(dir.path()).await;
    let (mut app, _task) = App::new(services);
    play_tracks(&mut app, &[1, 2]);
    events.send(Event::TrackEnded).expect("event");

    let task = app.dispatch(Message::Tick);

    assert!(loads(&messages(task).await, "local:2"));
}

#[tokio::test]
async fn repeat_one_restarts_and_the_end_of_the_queue_stops() {
    let dir = tempfile::tempdir().expect("tempdir");
    let (services, _events) = scripted_services(dir.path()).await;
    let (mut app, _task) = App::new(services);
    play_tracks(&mut app, &[1]);
    let _ = app.dispatch(Message::CycleRepeat);
    let _ = app.dispatch(Message::CycleRepeat);

    let task = app.dispatch(Message::Engine(Event::TrackEnded));
    assert_eq!(app.queue_index(), 0);
    assert!(loads(&messages(task).await, "local:1"));

    let _ = app.dispatch(Message::CycleRepeat);
    let task = app.dispatch(Message::Engine(Event::TrackEnded));
    assert_eq!(app.transport_state(), Transport::Ended);
    assert!(messages(task).await.is_empty());
}

#[tokio::test]
async fn a_failed_track_is_skipped() {
    let dir = tempfile::tempdir().expect("tempdir");
    let (services, _events) = scripted_services(dir.path()).await;
    let (mut app, _task) = App::new(services);
    play_tracks(&mut app, &[1, 2]);

    let task = app.dispatch(Message::Engine(Event::TrackFailed("bad frame".into())));

    assert_eq!(app.queue_index(), 1);
    assert!(app.error_message().expect("error").contains("bad frame"));
    assert!(loads(&messages(task).await, "local:2"));
}

#[tokio::test]
async fn a_track_that_cannot_be_resolved_is_skipped_once() {
    let dir = tempfile::tempdir().expect("tempdir");
    let (services, _events) = scripted_services(dir.path()).await;
    let (mut app, _task) = App::new(services);
    play_tracks(&mut app, &[1, 2, 1]);
    let failed = || Message::TrackFailed {
        track: Box::new(queued(1)),
        error: "no rendition".into(),
    };

    let _ = app.dispatch(failed());
    assert_eq!(app.queue_index(), 1);

    // A late answer for a track that is no longer current changes nothing.
    let _ = app.dispatch(failed());
    assert_eq!(app.queue_index(), 1);
}

#[tokio::test]
async fn repeated_failures_stop_playback() {
    let dir = tempfile::tempdir().expect("tempdir");
    let (services, _events) = scripted_services(dir.path()).await;
    let (mut app, _task) = App::new(services);
    play_tracks(&mut app, &[1, 2, 1, 2, 1, 2]);

    for _ in 0..3 {
        let _ = app.dispatch(Message::Engine(Event::TrackFailed("bad frame".into())));
    }
    assert_eq!(app.queue_index(), 3);
    let task = app.dispatch(Message::Engine(Event::TrackFailed("bad frame".into())));

    assert_eq!(app.queue_index(), 3);
    assert_eq!(app.transport_state(), Transport::Idle);
    assert!(app.error_message().expect("error").contains("stopped"));
    assert!(messages(task).await.is_empty());
}

#[tokio::test]
async fn an_output_failure_stops_without_skipping() {
    let dir = tempfile::tempdir().expect("tempdir");
    let (services, _events) = scripted_services(dir.path()).await;
    let (mut app, _task) = App::new(services);
    play_tracks(&mut app, &[1, 2]);

    let task = app.dispatch(Message::Engine(Event::OutputFailed("device gone".into())));

    assert_eq!(app.queue_index(), 0);
    assert_eq!(app.transport_state(), Transport::Idle);
    assert!(app.error_message().expect("error").contains("device gone"));
    assert!(messages(task).await.is_empty());
}

#[tokio::test]
async fn saved_playback_ignores_early_engine_events_until_seek_completes() {
    let dir = tempfile::tempdir().expect("tempdir");
    let (services, _events) = scripted_services(dir.path()).await;
    let track = queued(1);
    let data = dir.path().join("data");
    std::fs::create_dir_all(&data).expect("data dir");
    let state = serde_json::json!({
        "window_size": [1100.0, 700.0],
        "screen": "songs",
        "queue": [track],
        "queue_index": 0,
        "current_track": track,
        "position_ms": 5_000,
        "shuffle": false,
        "unshuffled": null,
        "repeat": "off",
        "transport": "paused"
    });
    std::fs::write(
        data.join("ui-state.json"),
        serde_json::to_vec_pretty(&state).expect("state json"),
    )
    .expect("state file");

    let (mut app, _task) = App::new(services);
    assert_eq!(app.position(), 5_000);
    assert_eq!(app.transport_state(), Transport::Paused);

    let _ = app.dispatch(Message::LocalPathReady {
        track: Box::new(track),
        path: dir.path().join("1.wav"),
    });
    // These are the events a normal load can emit before the saved seek.
    let _ = app.dispatch(Message::Engine(Event::TransportChanged(Transport::Playing)));
    let _ = app.dispatch(Message::Engine(Event::Position {
        position_ms: 0,
        duration_ms: Some(60_000),
    }));
    assert_eq!(app.position(), 5_000);
    assert_eq!(app.transport_state(), Transport::Paused);

    let _ = app.dispatch(Message::Engine(Event::SeekCompleted {
        position_ms: 5_000,
        duration_ms: Some(60_000),
    }));
    assert_eq!(app.position(), 5_000);
    assert_eq!(app.transport_state(), Transport::Paused);

    // A late end event from the restored, paused track must not skip it.
    let _ = app.dispatch(Message::Engine(Event::TrackEnded));
    assert_eq!(app.queue_index(), 0);
    assert_eq!(app.transport_state(), Transport::Paused);

    // Once the confirmation arrives, normal live position updates resume.
    let _ = app.dispatch(Message::Engine(Event::Position {
        position_ms: 5_100,
        duration_ms: Some(60_000),
    }));
    assert_eq!(app.position(), 5_100);

    // Window and navigation state use the same persistent session file.
    let _ = app.dispatch(Message::WindowResized(1_234.0, 777.0));
    let _ = app.dispatch(Message::Navigate(am_ui::Screen::Settings));
    let _ = app.dispatch(Message::Tick);
    let saved: serde_json::Value =
        serde_json::from_slice(&std::fs::read(data.join("ui-state.json")).expect("saved state"))
            .expect("saved json");
    assert_eq!(saved["window_size"], serde_json::json!([1_234.0, 777.0]));
    assert_eq!(saved["screen"], "settings");
}

#[tokio::test]
async fn playing_session_is_restored_paused_at_the_same_position() {
    let dir = tempfile::tempdir().expect("tempdir");
    let (services, _events) = scripted_services(dir.path()).await;
    let track = queued(1);
    let data = dir.path().join("data");
    std::fs::create_dir_all(&data).expect("data dir");
    let state = serde_json::json!({
        "queue": [track],
        "current_track": track,
        "position_ms": 5_000,
        "transport": "playing"
    });
    std::fs::write(
        data.join("ui-state.json"),
        serde_json::to_vec_pretty(&state).expect("state json"),
    )
    .expect("state file");

    let (mut app, _task) = App::new(services);
    assert_eq!(app.position(), 5_000);
    assert_eq!(app.transport_state(), Transport::Paused);

    let _ = app.dispatch(Message::LocalPathReady {
        track: Box::new(track),
        path: dir.path().join("1.wav"),
    });
    let _ = app.dispatch(Message::Engine(Event::TransportChanged(Transport::Playing)));
    assert_eq!(app.position(), 5_000);
    assert_eq!(app.transport_state(), Transport::Paused);

    let _ = app.dispatch(Message::Engine(Event::SeekCompleted {
        position_ms: 5_000,
        duration_ms: Some(60_000),
    }));
    assert_eq!(app.position(), 5_000);
    assert_eq!(app.transport_state(), Transport::Paused);
}

fn open_playlist_for_test(
    app: &mut App,
    id: &str,
    title: &str,
    from_home: bool,
    tracks: Vec<Track>,
    next: Option<String>,
) {
    let open = if from_home {
        Message::OpenHomePlaylist(id.to_string())
    } else {
        Message::OpenPlaylist(id.to_string())
    };
    let _ = app.dispatch(open);
    let playlist = am_core::Playlist {
        id: am_core::Id::new(id),
        name: title.to_string(),
        description: None,
        artwork: None,
        track_count: Some(tracks.len() as u32),
        curator: None,
        modified: None,
        copyright: None,
        editable: false,
    };
    let _ = app.dispatch(Message::PlaylistLoaded {
        id: id.to_string(),
        result: Ok((playlist, tracks, next)),
    });
}

#[tokio::test]
async fn station_continues_beyond_the_first_ten_tracks() {
    let dir = tempfile::tempdir().expect("tempdir");
    let (services, _events) = scripted_services(dir.path()).await;
    let (mut app, _task) = App::new(services);
    let _ = app.dispatch(Message::PlayStation("ra.1".into()));
    let first_page: Vec<Track> = (1..=10).map(queued).collect();
    let repeated = "/v1/me/stations/next-tracks/ra.1?offset=10".to_string();
    let _ = app.dispatch(Message::StationLoaded {
        id: "ra.1".into(),
        generation: 1,
        result: Ok(am_applemusic::home::StationPage {
            tracks: first_page,
            next: Some(repeated.clone()),
        }),
    });

    // Move through the initial ten rows without spawning any HTTP task.
    for _ in 0..9 {
        let _ = app.dispatch(Message::Engine(Event::TrackEnded));
    }
    assert_eq!(app.queue_index(), 9);
    let _ = app.dispatch(Message::Engine(Event::TrackEnded));

    for id in 11..=45 {
        let _ = app.dispatch(Message::StationLoaded {
            id: "ra.1".into(),
            generation: 1,
            result: Ok(am_applemusic::home::StationPage {
                tracks: vec![queued(id)],
                next: Some(repeated.clone()),
            }),
        });
        assert_eq!(
            app.now_playing().expect("continued track").id.as_str(),
            format!("local:{id}")
        );
        assert_ne!(app.transport_state(), Transport::Ended);
        if id < 45 {
            let _ = app.dispatch(Message::Engine(Event::TrackEnded));
        }
    }
    assert!(
        app.queue_index() <= 32,
        "station history grew without bound"
    );
}

/// The app after a click on the second of three results.
async fn app_with_a_searched_song(dir: &std::path::Path) -> App {
    let (services, _events) = scripted_services(dir).await;
    let client = am_applemusic::AppleClient::new(Default::default()).expect("client");
    *services.apple.write() = Some(Arc::new(client));
    let (mut app, _task) = App::new(services);
    let _ = app.dispatch(Message::PlayFound {
        tracks: (1..=3).map(queued).collect(),
        start: 1,
    });
    app
}

fn similar(tracks: Vec<Track>) -> Message {
    Message::StationLoaded {
        id: "similar:local:2".into(),
        generation: 1,
        result: Ok(am_applemusic::home::StationPage {
            tracks,
            next: Some("ra.cp-2".into()),
        }),
    }
}

fn playing(app: &App) -> &str {
    app.now_playing().expect("track").id.as_str()
}

#[tokio::test]
async fn similar_songs_follow_a_searched_one() {
    let dir = tempfile::tempdir().expect("tempdir");
    let mut app = app_with_a_searched_song(dir.path()).await;
    assert_eq!(playing(&app), "local:2");

    // They arrive while the song plays, and do not interrupt it.
    let _ = app.dispatch(similar(vec![queued(11), queued(12)]));
    assert_eq!(playing(&app), "local:2");
    let _ = app.dispatch(Message::Engine(Event::TrackEnded));
    assert_eq!(playing(&app), "local:11", "not another result");
    let _ = app.dispatch(Message::Engine(Event::TrackEnded));
    assert_eq!(playing(&app), "local:12");

    // Then their station goes on.
    let _ = app.dispatch(Message::Engine(Event::TrackEnded));
    let _ = app.dispatch(Message::StationLoaded {
        id: "ra.cp-2".into(),
        generation: 1,
        result: Ok(am_applemusic::home::StationPage {
            tracks: vec![queued(13)],
            next: None,
        }),
    });
    assert_eq!(playing(&app), "local:13");
}

#[tokio::test]
async fn a_searched_song_never_leads_to_the_other_results() {
    let dir = tempfile::tempdir().expect("tempdir");
    let mut app = app_with_a_searched_song(dir.path()).await;
    // Autoplay is off when the next song is searched.
    let _ = app.dispatch(Message::ToggleAutoplay);
    let _ = app.dispatch(Message::PlayFound {
        tracks: (1..=3).map(queued).collect(),
        start: 1,
    });
    assert_eq!(queue_ids(&app), ["2"]);
    let _ = app.dispatch(Message::StationLoaded {
        id: "similar:local:2".into(),
        generation: app.continuation(),
        result: Ok(am_applemusic::home::StationPage {
            tracks: vec![queued(11), queued(12)],
            next: Some("ra.cp-2".into()),
        }),
    });
    assert_eq!(queue_ids(&app), ["2", "11", "12"]);
    // Its button is lit, and takes them away at the first press.
    let _ = app.dispatch(Message::ToggleAutoplay);
    assert_eq!(queue_ids(&app), ["2"]);
}

#[tokio::test]
async fn similar_songs_that_come_late_start_by_themselves() {
    let dir = tempfile::tempdir().expect("tempdir");
    let mut app = app_with_a_searched_song(dir.path()).await;
    let _ = app.dispatch(Message::Engine(Event::TrackEnded));
    let _ = app.dispatch(similar(vec![queued(11)]));
    assert_eq!(playing(&app), "local:11");
}

#[tokio::test]
async fn similar_songs_of_an_older_choice_are_dropped() {
    let dir = tempfile::tempdir().expect("tempdir");
    let mut app = app_with_a_searched_song(dir.path()).await;
    let _ = app.dispatch(Message::PlayTracks {
        tracks: vec![queued(5), queued(6)],
        start: 0,
    });
    let _ = app.dispatch(similar(vec![queued(11)]));
    let _ = app.dispatch(Message::Engine(Event::TrackEnded));
    assert_eq!(playing(&app), "local:6");
}

fn queue_ids(app: &App) -> Vec<String> {
    app.queued()
        .iter()
        .map(|t| t.id.0.replace("local:", ""))
        .collect()
}

#[tokio::test]
async fn an_ended_queue_goes_on_only_with_autoplay() {
    let dir = tempfile::tempdir().expect("tempdir");
    let mut app = app_with_a_searched_song(dir.path()).await;
    // Off: the similar songs leave the queue, which then simply ends.
    let _ = app.dispatch(similar(vec![queued(11)]));
    let _ = app.dispatch(Message::ToggleAutoplay);
    assert_eq!(queue_ids(&app), ["2"]);
    let _ = app.dispatch(Message::Engine(Event::TrackEnded));
    assert_eq!(app.transport_state(), Transport::Ended);

    // On: the end of any list asks for songs like its last one.
    let _ = app.dispatch(Message::ToggleAutoplay);
    play_tracks(&mut app, &[5]);
    let _ = app.dispatch(Message::Engine(Event::TrackEnded));
    let _ = app.dispatch(Message::StationLoaded {
        id: "similar:local:5".into(),
        generation: app.continuation(),
        result: Ok(am_applemusic::home::StationPage {
            tracks: vec![queued(12)],
            next: Some("ra.cp-5".into()),
        }),
    });
    assert_eq!(playing(&app), "local:12");
}

#[tokio::test]
async fn added_songs_play_before_the_similar_ones_and_can_be_moved() {
    let dir = tempfile::tempdir().expect("tempdir");
    let mut app = app_with_a_searched_song(dir.path()).await;
    let _ = app.dispatch(similar(vec![queued(11), queued(12)]));
    let _ = app.dispatch(Message::QueueAdd(vec![queued(7), queued(8)]));
    assert_eq!(queue_ids(&app), ["2", "7", "8", "11", "12"]);
    // The first upcoming song goes last, among the similar ones.
    let _ = app.dispatch(Message::MoveQueued { from: 0, to: 3 });
    assert_eq!(queue_ids(&app), ["2", "8", "11", "12", "7"]);
    // A similar song put first is the user's choice from then on.
    let _ = app.dispatch(Message::MoveQueued { from: 2, to: 0 });
    assert_eq!(queue_ids(&app), ["2", "12", "8", "11", "7"]);
    let _ = app.dispatch(Message::ToggleAutoplay);
    assert_eq!(queue_ids(&app), ["2", "12", "8"]);
}

#[tokio::test]
async fn station_continuation_survives_replaying_its_queue() {
    let dir = tempfile::tempdir().expect("tempdir");
    let (services, _events) = scripted_services(dir.path()).await;
    let (mut app, _task) = App::new(services);
    let _ = app.dispatch(Message::PlayStation("ra.1".into()));
    let first_page: Vec<Track> = (1..=10).map(queued).collect();
    let _ = app.dispatch(Message::StationLoaded {
        id: "ra.1".into(),
        generation: 1,
        result: Ok(am_applemusic::home::StationPage {
            tracks: first_page.clone(),
            next: Some("/v1/me/stations/next-tracks/ra.1".into()),
        }),
    });

    // A row click in the queue sends the complete current queue back through
    // PlayTracks. That must not turn the station into an ordinary playlist.
    let _ = app.dispatch(Message::PlayTracks {
        tracks: first_page,
        start: 9,
    });
    let _ = app.dispatch(Message::Engine(Event::TrackEnded));
    let _ = app.dispatch(Message::StationLoaded {
        id: "ra.1".into(),
        generation: 1,
        result: Ok(am_applemusic::home::StationPage {
            tracks: vec![queued(11)],
            next: Some("/v1/me/stations/next-tracks/ra.1".into()),
        }),
    });

    assert_eq!(
        app.now_playing().expect("continued track").id.as_str(),
        "local:11"
    );
}

#[tokio::test]
async fn station_continuation_survives_playing_a_track_from_its_queue() {
    let dir = tempfile::tempdir().expect("tempdir");
    let (services, _events) = scripted_services(dir.path()).await;
    let (mut app, _task) = App::new(services);
    let _ = app.dispatch(Message::PlayStation("ra.1".into()));
    let first_page: Vec<Track> = (1..=10).map(queued).collect();
    let _ = app.dispatch(Message::StationLoaded {
        id: "ra.1".into(),
        generation: 1,
        result: Ok(am_applemusic::home::StationPage {
            tracks: first_page,
            next: Some("/v1/me/stations/next-tracks/ra.1".into()),
        }),
    });

    let _ = app.dispatch(Message::Navigate(am_ui::Screen::Queue));
    let _ = app.dispatch(Message::PlayTrack(Box::new(queued(10))));
    let _ = app.dispatch(Message::Engine(Event::TrackEnded));
    let _ = app.dispatch(Message::StationLoaded {
        id: "ra.1".into(),
        generation: 1,
        result: Ok(am_applemusic::home::StationPage {
            tracks: vec![queued(11)],
            next: Some("/v1/me/stations/next-tracks/ra.1".into()),
        }),
    });

    assert_eq!(
        app.now_playing().expect("continued track").id.as_str(),
        "local:11"
    );
}

#[tokio::test]
async fn home_generated_playlist_continues_after_its_first_page() {
    let dir = tempfile::tempdir().expect("tempdir");
    let (services, _events) = scripted_services(dir.path()).await;
    let (mut app, _task) = App::new(services);
    open_playlist_for_test(
        &mut app,
        "pl.station",
        "Station of Marco",
        true,
        vec![queued(1)],
        Some("/v1/catalog/us/playlists/pl.station/tracks?offset=1".into()),
    );
    let _ = app.dispatch(Message::PlayTracks {
        tracks: vec![queued(1)],
        start: 0,
    });
    let _ = app.dispatch(Message::Engine(Event::TrackEnded));
    let _ = app.dispatch(Message::StationLoaded {
        id: "pl.station".into(),
        generation: 1,
        result: Ok(am_applemusic::home::StationPage {
            tracks: vec![queued(2)],
            next: Some("/v1/catalog/us/playlists/pl.station/tracks?offset=2".into()),
        }),
    });

    assert_eq!(app.queue_index(), 1);
    assert_eq!(
        app.now_playing().expect("continued track").id.as_str(),
        "local:2"
    );
    assert_ne!(app.transport_state(), Transport::Ended);
}

#[tokio::test]
async fn ordinary_playlist_keeps_its_previous_end_of_queue_behaviour() {
    let dir = tempfile::tempdir().expect("tempdir");
    let (services, _events) = scripted_services(dir.path()).await;
    let (mut app, _task) = App::new(services);
    open_playlist_for_test(
        &mut app,
        "pl.normal",
        "Ordinary playlist",
        false,
        vec![queued(1)],
        Some("/v1/catalog/us/playlists/pl.normal/tracks?offset=1".into()),
    );
    let _ = app.dispatch(Message::PlayTracks {
        tracks: vec![queued(1)],
        start: 0,
    });
    let task = app.dispatch(Message::Engine(Event::TrackEnded));
    assert_eq!(app.transport_state(), Transport::Ended);
    assert!(messages(task).await.is_empty());
}

#[tokio::test]
async fn home_generated_playlist_without_next_uses_offset_endpoint() {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("test server");
    let address = listener.local_addr().expect("server address");
    let server = tokio::spawn(async move {
        let (mut socket, _) = listener.accept().await.expect("connection");
        let mut buffer = [0u8; 4096];
        let read = socket.read(&mut buffer).await.expect("request");
        let request = String::from_utf8_lossy(&buffer[..read]).into_owned();
        let body = r#"{"data":[{"id":"local:2","type":"songs","attributes":{"name":"Second","artistName":"Artist"}}]}"#;
        let response = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
            body.len(), body
        );
        socket
            .write_all(response.as_bytes())
            .await
            .expect("response");
        request
    });

    let dir = tempfile::tempdir().expect("tempdir");
    let (services, _events) = scripted_services(dir.path()).await;
    let client = Arc::new(
        am_applemusic::AppleClient::new(am_applemusic::ClientConfig {
            host: format!("http://{address}"),
            timeout: Duration::from_secs(2),
            ..am_applemusic::ClientConfig::default()
        })
        .expect("client"),
    );
    client.set_credentials(am_applemusic::auth::Credentials::new("developer"));
    client.set_user_token("user");
    *services.apple.write() = Some(client);
    let (mut app, _task) = App::new(services);
    open_playlist_for_test(
        &mut app,
        "p.station",
        "Station of Marco",
        true,
        vec![queued(1)],
        None,
    );
    let _ = app.dispatch(Message::PlayTracks {
        tracks: vec![queued(1)],
        start: 0,
    });

    let task = app.dispatch(Message::Engine(Event::TrackEnded));
    let outbound = messages(task).await;
    let continuation = outbound
        .into_iter()
        .find(|message| matches!(message, Message::StationLoaded { .. }))
        .expect("playlist continuation request");
    let _ = app.dispatch(continuation);

    assert_eq!(app.queue_index(), 1);
    assert_eq!(
        app.now_playing().expect("next track").id.as_str(),
        "local:2"
    );
    let request = server.await.expect("server task");
    assert!(
        request.starts_with("GET /v1/me/library/playlists/p.station/tracks?offset=1"),
        "unexpected request: {request}"
    );
    assert!(request.contains("include=catalog"), "request: {request}");
}

#[tokio::test]
async fn natural_station_end_requests_and_plays_another_track() {
    use std::sync::atomic::{AtomicUsize, Ordering};
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    let dir = tempfile::tempdir().expect("tempdir");
    let services = services(dir.path()).await;
    for id in 1..=12 {
        let wav = dir.path().join(format!("{id}.wav"));
        write_stereo_wav(&wav, 2_400);
        services
            .catalog
            .db()
            .upsert_local_track(&am_db::LocalTrack {
                id,
                path: wav.display().to_string(),
                title: format!("track {id}"),
                artist: "artist".into(),
                album: "album".into(),
                album_artist: None,
                track_number: None,
                disc_number: None,
                year: None,
                genre: None,
                duration_ms: Some(50),
                codec: am_core::Codec::Pcm,
                sample_kind: am_core::SampleKind::S16,
                sample_rate: 48_000,
                channels: 2,
                bitrate: None,
                size_bytes: 100,
            })
            .await
            .expect("insert local track");
    }

    // Serve the same two responses as Apple's stateful station endpoint. The
    // first POST returns ten rows; each following POST returns one new row.
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("test server");
    let address = listener.local_addr().expect("server address");
    let requests = Arc::new(AtomicUsize::new(0));
    let server_requests = requests.clone();
    let server = tokio::spawn(async move {
        loop {
            let (mut socket, _) = listener.accept().await.expect("connection");
            let mut bytes = Vec::new();
            let mut chunk = [0u8; 4096];
            loop {
                let read = socket.read(&mut chunk).await.expect("request");
                if read == 0 {
                    break;
                }
                bytes.extend_from_slice(&chunk[..read]);
                if let Some(header) = bytes.windows(4).position(|part| part == b"\r\n\r\n") {
                    let headers = String::from_utf8_lossy(&bytes[..header]);
                    let content_length = headers
                        .lines()
                        .find_map(|line| {
                            let (name, value) = line.split_once(':')?;
                            name.eq_ignore_ascii_case("content-length")
                                .then(|| value.trim().parse::<usize>().ok())
                                .flatten()
                        })
                        .unwrap_or(0);
                    if bytes.len() >= header + 4 + content_length {
                        break;
                    }
                }
            }
            let request = String::from_utf8_lossy(&bytes);
            let initial = request.contains("limit=10");
            server_requests.fetch_add(1, Ordering::SeqCst);
            let data = if initial {
                (1..=10)
                    .map(|id| {
                        format!(
                            r#"{{"id":"local:{id}","type":"songs","attributes":{{"name":"track {id}","artistName":"artist","durationInMillis":50}}}}"#
                        )
                    })
                    .collect::<Vec<_>>()
                    .join(",")
            } else {
                let id = 11;
                format!(
                    r#"{{"id":"local:{id}","type":"songs","attributes":{{"name":"track {id}","artistName":"artist","durationInMillis":50}}}}"#
                )
            };
            let body = format!(r#"{{"data":[{data}]}}"#);
            let response = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                body.len(), body
            );
            socket
                .write_all(response.as_bytes())
                .await
                .expect("response");
        }
    });
    let client = Arc::new(
        am_applemusic::AppleClient::new(am_applemusic::ClientConfig {
            host: format!("http://{address}"),
            timeout: Duration::from_secs(2),
            ..am_applemusic::ClientConfig::default()
        })
        .expect("client"),
    );
    client.set_credentials(am_applemusic::auth::Credentials::new("developer"));
    client.set_user_token("user");
    *services.apple.write() = Some(client);

    let (mut app, _task) = App::new(services);
    app.trust_library();
    let task = app.dispatch(Message::PlayStation("ra.1".into()));
    let (sender, mut receiver) = tokio::sync::mpsc::unbounded_channel();
    task.spawn(sender.clone());

    let deadline = Instant::now() + Duration::from_secs(25);
    let mut continued = false;
    while Instant::now() < deadline && !continued {
        match tokio::time::timeout(Duration::from_millis(25), receiver.recv()).await {
            Ok(Some(Message::StationLoaded {
                result: Err(error), ..
            })) => println!("station request failed: {error}"),
            Ok(Some(message)) => {
                let next = app.dispatch(message);
                next.spawn(sender.clone());
            }
            Ok(None) => break,
            Err(_) => {}
        }
        let tick = app.dispatch(Message::Tick);
        tick.spawn(sender.clone());
        continued = requests.load(Ordering::SeqCst) >= 2
            && app
                .now_playing()
                .is_some_and(|track| track.id.as_str() == "local:11");
    }
    server.abort();

    assert!(
        requests.load(Ordering::SeqCst) >= 2,
        "the natural end did not request a continuation"
    );
    assert!(
        continued,
        "the continuation track did not start: {:?}",
        app.error_message()
    );
}

#[tokio::test]
async fn motion_slot_cancellation_wakes_the_waiting_download() {
    let slot = am_ui::MotionSlot::default();
    let waiter = {
        let slot = slot.clone();
        tokio::spawn(async move { slot.cancelled().await })
    };
    tokio::task::yield_now().await;
    slot.cancel();
    tokio::time::timeout(Duration::from_secs(1), waiter)
        .await
        .expect("cancellation did not wake the waiter")
        .expect("waiter task");
    assert!(slot.is_cancelled());
}

#[tokio::test]
async fn station_continuation_survives_session_restore() {
    let dir = tempfile::tempdir().expect("tempdir");
    let (initial_services, _events) = scripted_services(dir.path()).await;
    let (mut app, _task) = App::new(initial_services);
    let _ = app.dispatch(Message::PlayStation("ra.1".into()));
    let first_page: Vec<Track> = (1..=10).map(queued).collect();
    let _ = app.dispatch(Message::StationLoaded {
        id: "ra.1".into(),
        generation: 1,
        result: Ok(am_applemusic::home::StationPage {
            tracks: first_page,
            next: Some("/v1/me/stations/next-tracks/ra.1".into()),
        }),
    });
    for _ in 0..9 {
        let _ = app.dispatch(Message::Next);
    }
    assert_eq!(app.queue_index(), 9);

    // Use the production periodic save path, then start a fresh App on the
    // same data directory just as the desktop does after a restart.
    let _ = app.dispatch(Message::Tick);
    let saved =
        std::fs::read_to_string(dir.path().join("data/ui-state.json")).expect("saved UI state");
    assert!(saved.contains("\"station\""), "station was not persisted");
    drop(app);

    let restored_services = services(dir.path()).await;
    let (mut restored, _task) = App::new(restored_services);
    assert_eq!(restored.queue_index(), 9);
    let task = restored.dispatch(Message::Next);
    let continued = messages(task).await;
    assert!(
        continued.iter().any(|message| matches!(
            message,
            Message::StationLoaded { id, .. } if id == "ra.1"
        )),
        "restored station did not request another page: {:?}",
        continued
    );
}

/// With the fade, the second song starts while the first one is still ending,
/// and the player moves on to it without being told by the end of the first.
#[tokio::test]
async fn the_next_song_fades_in_before_the_end() {
    let dir = tempfile::tempdir().expect("tempdir");
    let (scripted, _events) = scripted_services(dir.path()).await;
    let mut services = Arc::try_unwrap(scripted).ok().expect("unshared services");
    let (engine, events) = Engine::spawn(EngineConfig::default()).expect("engine");
    services.engine = engine;
    services.events = parking_lot::Mutex::new(events);
    {
        let mut config = services.config.lock();
        config.audio.transition = am_config::Transition::Fade;
        config.audio.fade_secs = 2.0;
    }
    for id in [1, 2] {
        write_stereo_wav(&dir.path().join(format!("{id}.wav")), 48_000 * 5);
    }
    let (mut app, _task) = App::new(Arc::new(services));
    let (sender, mut receiver) = tokio::sync::mpsc::unbounded_channel();
    let tracks = [1, 2].map(queued).to_vec();
    app.dispatch(Message::PlayTracks { tracks, start: 0 })
        .spawn(sender.clone());

    let (mut before, mut ended_early) = (0, false);
    let deadline = Instant::now() + Duration::from_secs(40);
    while app.queue_index() == 0 && Instant::now() < deadline {
        before = before.max(app.position());
        while let Ok(message) = receiver.try_recv() {
            ended_early |= matches!(message, Message::Engine(Event::TrackEnded));
            app.dispatch(message).spawn(sender.clone());
        }
        app.dispatch(Message::Tick).spawn(sender.clone());
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert_eq!(playing(&app), "local:2");
    assert!(!ended_early);
    assert!((2_700..3_600).contains(&before), "it began at {before} ms");
    assert!(app.position() < 500, "{} ms", app.position());

    // The second song goes on alone, past the end of the first one.
    let until = Instant::now() + Duration::from_secs(3);
    while Instant::now() < until {
        while let Ok(message) = receiver.try_recv() {
            app.dispatch(message).spawn(sender.clone());
        }
        app.dispatch(Message::Tick).spawn(sender.clone());
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert_eq!(app.queue_index(), 1);
    assert_eq!(app.transport_state(), Transport::Playing);
    assert!(
        (2_300..3_600).contains(&app.position()),
        "{} ms",
        app.position()
    );
}

/// A song in four at `bpm`: a kick on each beat, a snare on 2 and 4, a chord
/// that changes at every bar.
fn write_song(path: &std::path::Path, bpm: f64, seconds: f64) {
    let spec = hound::WavSpec {
        channels: 2,
        sample_rate: 44_100,
        bits_per_sample: 16,
        sample_format: hound::SampleFormat::Int,
    };
    let mut writer = hound::WavWriter::create(path, spec).expect("wav");
    let (beat, mut noise) = (60.0 / bpm, 1u32);
    for index in 0..(seconds * 44_100.0) as usize {
        let time = index as f64 / 44_100.0;
        let (count, into) = ((time / beat) as usize, time % beat);
        noise = noise.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        let hiss = f64::from(noise) / f64::from(u32::MAX) * 2.0 - 1.0;
        let wave = |hz: f64, time: f64| (std::f64::consts::TAU * hz * time).sin();
        let size = if count % 4 == 0 { 0.5 } else { 0.35 };
        let kick = wave(60.0, into) * size * (-into * 18.0).exp();
        let snare = if count % 2 == 1 {
            hiss * 0.2 * (-into * 25.0).exp()
        } else {
            0.0
        };
        let root = [220.0, 174.6, 261.6, 196.0][count / 4 % 4];
        let chord = (wave(root, time) + wave(root * 1.5, time)) * 0.05;
        let sample = ((kick + snare + chord) * 32_000.0) as i16;
        writer.write_sample(sample).expect("sample");
        writer.write_sample(sample).expect("sample");
    }
    writer.finalize().expect("finalize");
}

/// AutoMix finds the beat of two songs, mixes them on the bars, and the player
/// moves on to the second one in the middle of the mix.
#[tokio::test(flavor = "multi_thread")]
async fn automix_brings_the_next_song_on_the_beat() {
    let dir = tempfile::tempdir().expect("tempdir");
    let (scripted, _events) = scripted_services(dir.path()).await;
    let mut services = Arc::try_unwrap(scripted).ok().expect("unshared services");
    let (engine, events) = Engine::spawn(EngineConfig::default()).expect("engine");
    services.engine = engine;
    services.events = parking_lot::Mutex::new(events);
    services.config.lock().audio.transition = am_config::Transition::AutoMix;
    for (id, bpm) in [(1, 120.0), (2, 126.0)] {
        write_song(&dir.path().join(format!("{id}.wav")), bpm, 60.0);
    }
    let (mut app, _task) = App::new(Arc::new(services));
    let (sender, mut receiver) = tokio::sync::mpsc::unbounded_channel();
    let tracks = [1, 2].map(queued).to_vec();
    app.dispatch(Message::PlayTracks { tracks, start: 0 })
        .spawn(sender.clone());

    let (mut last, mut began, mut moved, mut ended) = (0, None, false, false);
    let deadline = Instant::now() + Duration::from_secs(60);
    while (app.queue_index() == 0 || app.is_mixing()) && Instant::now() < deadline {
        if app.queue_index() == 0 {
            last = app.position();
        }
        if app.is_mixing() && began.is_none() {
            began = Some(app.position());
        }
        while let Ok(message) = receiver.try_recv() {
            ended |= matches!(message, Message::Engine(Event::TrackEnded));
            app.dispatch(message).spawn(sender.clone());
        }
        app.dispatch(Message::Tick).spawn(sender.clone());
        // Near the end, as someone who moves in the song: the mix is made again.
        if !moved && app.position() > 500 {
            moved = true;
            app.dispatch(Message::Seek(34_000.0)).spawn(sender.clone());
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert_eq!(playing(&app), "local:2");
    assert!(!ended, "the first song was not left at its end");
    // Bars of 2 s: the mix begins with one of them and the songs change hands
    // half way.
    let began = began.expect("a mix");
    let off = (began + 1_000) % 2_000;
    assert!(off.abs_diff(1_000) < 250, "it began at {began} ms");
    assert!(last > began + 2_500, "{began} to {last}");
    assert!(app.position() > 4_000, "{}", app.position());
    assert_eq!(app.transport_state(), Transport::Playing);
}

/// A link of Apple Music opens in the app, whoever it comes from, and a video
/// silences the music until it is closed.
#[tokio::test(flavor = "multi_thread")]
async fn links_open_here_and_a_video_silences_the_music() {
    let dir = tempfile::tempdir().expect("tempdir");
    let (scripted, _events) = scripted_services(dir.path()).await;
    let mut services = Arc::try_unwrap(scripted).ok().expect("unshared services");
    let (engine, events) = Engine::spawn(EngineConfig::default()).expect("engine");
    services.engine = engine;
    services.events = parking_lot::Mutex::new(events);
    write_song(&dir.path().join("1.wav"), 120.0, 20.0);
    let (mut app, _task) = App::new(Arc::new(services));
    let (sender, mut receiver) = tokio::sync::mpsc::unbounded_channel();
    let send = |app: &mut App, message: Message| app.dispatch(message).spawn(sender.clone());
    let tracks = vec![queued(1)];
    send(&mut app, Message::PlayTracks { tracks, start: 0 });
    let mut until = async |app: &mut App, done: &dyn Fn(&App) -> bool| {
        let deadline = Instant::now() + Duration::from_secs(20);
        while !done(app) && Instant::now() < deadline {
            while let Ok(message) = receiver.try_recv() {
                app.dispatch(message).spawn(sender.clone());
            }
            app.dispatch(Message::Tick).spawn(sender.clone());
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        assert!(done(app));
    };
    until(&mut app, &|app| app.transport_state() == Transport::Playing).await;

    let video = "https://music.apple.com/it/music-video/magnolia/1444848350";
    app.dispatch(Message::OpenLink(video.into()));
    assert_eq!(app.open_video_id(), Some("1444848350"));
    until(&mut app, &|app| app.transport_state() == Transport::Paused).await;
    // The space bar is for the video now.
    app.dispatch(Message::TogglePlay);
    tokio::time::sleep(Duration::from_millis(200)).await;
    until(&mut app, &|app| app.transport_state() == Transport::Paused).await;
    app.dispatch(Message::KeysPressed(vec!["escape".into()]));
    assert_eq!(app.open_video_id(), None);

    let album = "musics://music.apple.com/it/album/magnolia/1440887343?i=1440887515";
    let task = app.dispatch(Message::OutsideLink(album.into()));
    task.spawn(sender.clone());
    until(&mut app, &|app| app.album_on_screen() == Some("1440887343")).await;
}
