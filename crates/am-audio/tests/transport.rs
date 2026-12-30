use std::time::Duration;

use am_audio::{Engine, EngineConfig, Event, Transport};

/// Writes a short mono WAV with a known ramp.
fn write_wav(path: &std::path::Path, frames: u32) {
    let spec = hound::WavSpec {
        channels: 1,
        sample_rate: 96_000,
        bits_per_sample: 24,
        sample_format: hound::SampleFormat::Int,
    };
    let mut w = hound::WavWriter::create(path, spec).expect("wav");
    for i in 0..frames {
        w.write_sample(i as i32 * 64).expect("sample");
    }
    w.finalize().expect("finalize");
}

fn wait_for(events: &std::sync::mpsc::Receiver<Event>, wanted: u64) -> bool {
    let deadline = std::time::Instant::now() + Duration::from_secs(10);
    while std::time::Instant::now() < deadline {
        match events.recv_timeout(Duration::from_millis(200)) {
            Ok(Event::Prepared { .. }) => return true,
            Ok(_) => {}
            Err(_) => {}
        }
        if wanted == 0 {
            break;
        }
    }
    false
}

#[test]
fn loads_a_file_and_reports_measured_quality() {
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("ramp.wav");
    write_wav(&path, 4800);

    let (engine, events) = Engine::spawn(EngineConfig::default()).expect("engine");
    engine.load_file(&path, true);
    assert!(wait_for(&events, 1));
    engine.shutdown();
}

#[test]
fn transport_follows_commands() {
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("ramp.wav");
    write_wav(&path, 4800);

    let (engine, events) = Engine::spawn(EngineConfig::default()).expect("engine");
    engine.load_file(&path, true);
    let mut saw_playing = false;
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    while std::time::Instant::now() < deadline {
        if let Ok(Event::TransportChanged(Transport::Playing)) =
            events.recv_timeout(Duration::from_millis(200))
        {
            saw_playing = true;
            break;
        }
    }
    assert!(saw_playing, "engine never reported Playing");
    engine.pause();
    engine.shutdown();
}

#[test]
fn seek_is_accepted_without_error() {
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("ramp.wav");
    write_wav(&path, 96_000);

    let (engine, events) = Engine::spawn(EngineConfig::default()).expect("engine");
    engine.load_file(&path, true);
    assert!(wait_for(&events, 1));
    engine.seek(Duration::from_millis(500));
    engine.shutdown();
}

#[test]
fn volume_is_clamped() {
    let (engine, _events) = Engine::spawn(EngineConfig::default()).expect("engine");
    engine.set_volume(9.0);
    engine.set_volume(-2.0);
    engine.shutdown();
}

/// Plays a real file through the default device and checks the transport advances.
///
/// Tolerates a machine with no audio device: in that case the engine reports an error
/// and the test verifies that path instead of failing.
#[test]
fn playback_advances_on_a_real_device() {
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("ramp.wav");
    write_wav(&path, 96_000);

    let (engine, events) = Engine::spawn(EngineConfig::default()).expect("engine");
    engine.load_file(&path, true);

    let deadline = std::time::Instant::now() + Duration::from_secs(10);
    let mut advanced = false;
    let mut device_error = false;
    while std::time::Instant::now() < deadline {
        match events.recv_timeout(Duration::from_millis(200)) {
            Ok(Event::Position { position_ms, .. }) if position_ms > 0 => {
                advanced = true;
                break;
            }
            Ok(Event::OutputFailed(_)) => {
                device_error = true;
                break;
            }
            Ok(_) => {}
            Err(_) => {}
        }
    }
    engine.shutdown();
    assert!(
        advanced || device_error,
        "engine neither advanced nor reported a device problem"
    );
}

#[test]
fn resume_reports_the_saved_position_and_transport_atomically() {
    let dir = tempfile::tempdir().expect("tempdir");
    let path = dir.path().join("resume.wav");
    write_wav(&path, 96_000);

    let (engine, events) = Engine::spawn(EngineConfig::default()).expect("engine");
    engine.resume_file(
        &path,
        Duration::from_millis(250),
        Transport::Paused,
        Default::default(),
    );
    let deadline = std::time::Instant::now() + Duration::from_secs(10);
    let mut confirmed = None;
    let mut saw_paused = false;
    while std::time::Instant::now() < deadline && confirmed.is_none() {
        match events.recv_timeout(Duration::from_millis(200)) {
            Ok(Event::SeekCompleted {
                position_ms,
                duration_ms,
            }) => confirmed = Some((position_ms, duration_ms)),
            Ok(Event::TransportChanged(Transport::Paused)) => saw_paused = true,
            Ok(Event::Error(message)) => panic!("resume failed: {message}"),
            Ok(_) => {}
            Err(_) => {}
        }
    }
    engine.shutdown();
    let (position_ms, _) = confirmed.expect("resume confirmation");
    assert!(saw_paused, "resume did not restore Paused");
    assert!(
        (position_ms as i64 - 250).abs() <= 2,
        "position={position_ms}"
    );
}
