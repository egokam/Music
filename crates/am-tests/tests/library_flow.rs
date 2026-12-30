//! Vertical slice: a real file goes through scan -> database -> catalog -> engine.
//!
//! This is the local-library counterpart of the Apple path, and it exercises the same
//! engine contract the streaming path uses. If this breaks, playback breaks everywhere.

use std::time::Duration;

use am_audio::{Engine, EngineConfig, Event};
use am_catalog::Catalog;
use am_db::Db;
use am_local::ScanConfig;

fn write_wav(path: &std::path::Path, frames: u32) {
    let spec = hound::WavSpec {
        channels: 2,
        sample_rate: 44_100,
        bits_per_sample: 16,
        sample_format: hound::SampleFormat::Int,
    };
    let mut writer = hound::WavWriter::create(path, spec).expect("wav");
    for i in 0..frames {
        let value = ((i as f32 * 0.01).sin() * 20_000.0) as i16;
        writer.write_sample(value).expect("left");
        writer.write_sample(-value).expect("right");
    }
    writer.finalize().expect("finalize");
}

#[tokio::test]
async fn import_search_and_play() {
    let dir = tempfile::tempdir().expect("tempdir");
    let file = dir.path().join("Integration Track.wav");
    write_wav(&file, 44_100);

    let db = Db::open_memory().await.expect("db");
    let report = am_local::scan_folder(&db, dir.path(), &ScanConfig::default())
        .await
        .expect("scan");
    assert_eq!(report.imported, 1, "the file should be imported");

    let rows = db.list_local_tracks().await.expect("rows");
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].sample_rate, 44_100);
    assert_eq!(rows[0].channels, 2);

    let catalog = Catalog::new(db.clone(), None);
    let results = catalog.search("integration", 10).await.expect("search");
    assert_eq!(results.tracks.len(), 1);
    let track = results.tracks.first().expect("track clone").clone();
    assert!(track.qualities[0].is_lossless());

    let (engine, events) = Engine::spawn(EngineConfig::default()).expect("engine");
    engine.load_file(&file, true);

    let deadline = std::time::Instant::now() + Duration::from_secs(10);
    let mut progressed = false;
    while std::time::Instant::now() < deadline {
        match events.recv_timeout(Duration::from_millis(200)) {
            Ok(Event::Position { position_ms, .. }) if position_ms > 0 => {
                progressed = true;
                break;
            }
            Ok(Event::Error(_) | Event::TrackFailed(_) | Event::OutputFailed(_)) => break,
            _ => {}
        }
    }
    engine.shutdown();
    assert!(progressed, "playback did not advance");

    let played = db.recent_ids("local", 5).await.expect("history");
    assert!(
        played.is_empty(),
        "history is written by the UI layer, not the engine"
    );
}

#[tokio::test]
async fn pruning_removes_vanished_files() {
    let dir = tempfile::tempdir().expect("tempdir");
    let file = dir.path().join("gone.wav");
    write_wav(&file, 4_410);

    let db = Db::open_memory().await.expect("db");
    am_local::scan_folder(&db, dir.path(), &ScanConfig::default())
        .await
        .expect("scan");
    assert_eq!(db.local_track_count().await.expect("count"), 1);

    std::fs::remove_file(&file).expect("remove");
    let removed = am_local::prune_missing(&db).await.expect("prune");
    assert_eq!(removed, 1);
    assert_eq!(db.local_track_count().await.expect("count"), 0);
}

#[tokio::test]
async fn unsupported_files_are_skipped_not_fatal() {
    let dir = tempfile::tempdir().expect("tempdir");
    std::fs::write(dir.path().join("notes.txt"), b"text").expect("write");
    std::fs::write(dir.path().join("broken.flac"), b"not really a flac").expect("write");

    let db = Db::open_memory().await.expect("db");
    let report = am_local::scan_folder(&db, dir.path(), &ScanConfig::default())
        .await
        .expect("scan");
    assert_eq!(report.imported, 0);
}
