//! Plays a short tone on one device and reports the negotiated format and real rate.
//!
//! `cargo run -p am-audio --example devcheck -- "<device key>" [exclusive]`

use std::time::{Duration, Instant};

use am_audio::{Engine, EngineConfig, Event};
use am_output::OpenMode;

fn write_wav(path: &std::path::Path) {
    let rate: u32 = std::env::var("AM_RATE")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(48_000);
    let float = std::env::var_os("AM_F32").is_some();
    let spec = hound::WavSpec {
        channels: 2,
        sample_rate: rate,
        bits_per_sample: if float { 32 } else { 16 },
        sample_format: if float {
            hound::SampleFormat::Float
        } else {
            hound::SampleFormat::Int
        },
    };
    let mut writer = hound::WavWriter::create(path, spec).expect("wav");
    for i in 0..rate * 12u32 {
        let v = (i as f32 * 0.02).sin() * 0.3;
        if float {
            writer.write_sample(v).expect("l");
            writer.write_sample(v).expect("r");
        } else {
            let s = (v * 30_000.0) as i16;
            writer.write_sample(s).expect("l");
            writer.write_sample(s).expect("r");
        }
    }
    writer.finalize().expect("finalize");
}

fn main() -> anyhow::Result<()> {
    let device = std::env::args().nth(1).filter(|a| !a.is_empty());
    let exclusive = std::env::args().nth(2).is_some_and(|a| a == "exclusive");
    let dir = tempfile::tempdir()?;
    let wav = match device.as_deref().and_then(|_| std::env::args().nth(3)) {
        Some(path) => std::path::PathBuf::from(path),
        None => {
            let wav = dir.path().join("tone.wav");
            write_wav(&wav);
            wav
        }
    };

    let (engine, events) = Engine::spawn(EngineConfig {
        mode: if exclusive {
            OpenMode::Exclusive
        } else {
            OpenMode::Shared
        },
        device,
        buffer_frames: 2048,
        volume: 1.0,
        allow_fallback: true,
        debug: false,
    })?;
    engine.load_file(&wav, true);

    let start = Instant::now();
    let mut first = None;
    let mut last = 0u64;
    while start.elapsed() < Duration::from_secs(4) {
        std::thread::sleep(Duration::from_millis(100));
        while let Ok(event) = events.try_recv() {
            match event {
                Event::Prepared { path, .. } => {
                    println!(
                        "sink: {:?} bit_perfect={}",
                        path.sink_format,
                        path.is_bit_perfect()
                    );
                }
                Event::Position { position_ms, .. } => last = position_ms,
                Event::Warning(w) => println!("warning: {w}"),
                Event::Error(e) => println!("error: {e}"),
                _ => {}
            }
        }
        if first.is_none() && last > 0 {
            first = Some(Instant::now());
        }
    }
    let wall = first.map(|f| f.elapsed().as_millis() as u64).unwrap_or(0);
    println!(
        "advanced {} ms in {} ms of clock time → {:.2}x",
        last,
        wall,
        last as f64 / wall.max(1) as f64
    );
    engine.shutdown();
    Ok(())
}
