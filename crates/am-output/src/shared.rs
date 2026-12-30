//! `cpal`-backed shared-mode stream.
//!
//! Shared mode is the portable default: it cooperates with the OS mixer, which
//! also means the OS may resample and re-quantise. That is why the engine treats a
//! shared sink as "not bit-perfect" regardless of matching formats.

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;

use am_core::SampleKind;
use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{FromSample, SizedSample};

use super::{
    AudioSink, DeviceFormat, DeviceInfo, OpenMode, OpenRequest, OutputError, Packer, SinkCaps,
};

/// `cpal` cannot express 24-bit samples, so they are carried in the next size up
/// with the value left-shifted to the most significant bits.
pub fn container_kind(kind: SampleKind) -> SampleKind {
    match kind {
        SampleKind::S24 => SampleKind::S32,
        other => other,
    }
}

fn err_cb(err: cpal::StreamError) {
    tracing::error!(%err, "cpal stream error");
}

/// Writes `src` (in `kind`) into `dst` (a different sample type).
pub fn write_converted<T>(src: &[u8], kind: SampleKind, dst: &mut [T], gain: f32)
where
    T: SizedSample + FromSample<f32>,
{
    let width = kind.bytes();
    for (slot, chunk) in dst.iter_mut().zip(src.chunks_exact(width)) {
        *slot = T::from_sample(super::fmt::to_f32(chunk, kind) * gain);
    }
}

/// How much sound is kept ready. On Linux the number of frames would be a very short
/// time at the highest rates, and the sound would break as soon as the processor is
/// busy: there the library's own tenth of a second is used, whatever the rate.
fn buffer_size(frames: u32) -> cpal::BufferSize {
    if cfg!(target_os = "linux") {
        cpal::BufferSize::Default
    } else {
        cpal::BufferSize::Fixed(frames)
    }
}

/// The rates of music between `lowest` and `highest`, and `highest` itself: a mixer
/// that takes any rate tells only the two ends.
fn rates(lowest: u32, highest: u32) -> Vec<u32> {
    const MUSIC: [u32; 6] = [44_100, 48_000, 88_200, 96_000, 176_400, 192_000];
    let mut rates: Vec<u32> = MUSIC
        .into_iter()
        .filter(|rate| (lowest..highest).contains(rate))
        .collect();
    rates.push(highest);
    rates
}

/// Builds a typed stream whose sample type is chosen by `T`.
#[allow(clippy::too_many_arguments)]
fn build_stream<T>(
    device: &cpal::Device,
    config: &cpal::StreamConfig,
    source_kind: SampleKind,
    frames: Arc<AtomicU64>,
    underruns: Arc<AtomicU64>,
    running: Arc<AtomicBool>,
    volume: Arc<std::sync::atomic::AtomicU32>,
    mut packer: Box<dyn Packer>,
) -> Result<cpal::Stream, OutputError>
where
    T: SizedSample + FromSample<f32>,
{
    let f_cb = frames.clone();
    let u_cb = underruns.clone();
    let r_cb = running.clone();
    let v_cb = volume.clone();
    let sample_bytes = source_kind.bytes();
    let channels = usize::from(config.channels);
    let frame_bytes = sample_bytes * channels;
    // Reused across callbacks: allocating in the audio callback can cause dropouts.
    let mut scratch = Vec::<u8>::new();
    let mut raised = false;

    let stream = device
        .build_output_stream::<T, _, _>(
            config,
            move |data: &mut [T], _info| {
                if !raised {
                    raised = true;
                    super::priority::first();
                }
                // Many Linux devices ignore the pause, and nobody says so: the
                // callback goes on, and must neither play nor use up the song.
                if !r_cb.load(Ordering::Relaxed) {
                    data.fill(T::from_sample(0.0f32));
                    return;
                }
                // The packer always speaks the source format; convert to the
                // device sample type only on this final hop.
                // `data` is interleaved samples, so the frame count needs dividing.
                let frames = data.len() / channels.max(1);
                let bytes = frames * frame_bytes;
                if scratch.len() < bytes {
                    scratch.resize(bytes, 0);
                }
                let got = packer.fill(&mut scratch[..bytes], frames);
                if got < frames {
                    u_cb.fetch_add((frames - got) as u64, Ordering::Relaxed);
                }
                let gain = f32::from_bits(v_cb.load(Ordering::Relaxed));
                write_converted(&scratch[..got * frame_bytes], source_kind, data, gain);
                // Silence the frames the packer could not supply.
                for slot in data.iter_mut().skip(got * channels) {
                    *slot = T::from_sample(0.0f32);
                }
                f_cb.fetch_add(got as u64, Ordering::Relaxed);
            },
            err_cb,
            None,
        )
        .map_err(|e| OutputError::Backend {
            backend: "cpal",
            message: e.to_string(),
        })?;
    Ok(stream)
}

/// The host of `cpal`, with COM kept running on Windows.
///
/// `cpal` keeps one device enumerator for the whole program, but initialises COM only
/// for the thread that asks. When the last such thread ends, COM unloads and the next
/// call reaches an object that is gone: an access violation.
fn host() -> cpal::Host {
    #[cfg(windows)]
    crate::wasapi::keep_com_running();
    cpal::default_host()
}

/// Opens a shared stream.
///
/// The requested format is used verbatim when the device supports it; otherwise the
/// device default is used and reported back through [`AudioSink::format`].
pub fn open(
    request: &OpenRequest,
    packer: Box<dyn Packer>,
) -> Result<Box<dyn AudioSink>, OutputError> {
    let host = host();
    let device = match &request.device {
        None => host.default_output_device().ok_or(OutputError::NoDevice)?,
        Some(key) => {
            let wanted = key.clone();
            host.output_devices()
                .map_err(|e| OutputError::Backend {
                    backend: "cpal",
                    message: e.to_string(),
                })?
                .find(|d| device_key(d).is_ok_and(|k| k == wanted))
                .ok_or(OutputError::DeviceNotFound(key.clone()))?
        }
    };

    let source_kind = request.samples;
    let chosen_kind = container_kind(request.format.sample_kind);

    let wanted = cpal::StreamConfig {
        channels: u16::from(request.format.channels),
        sample_rate: cpal::SampleRate(request.format.sample_rate),
        buffer_size: buffer_size(request.buffer_frames),
    };
    let honoured = device
        .supported_output_configs()
        .map(|mut cfgs| {
            cfgs.any(|range| {
                u32::from(range.channels()) == u32::from(request.format.channels)
                    && range.min_sample_rate().0 <= request.format.sample_rate
                    && range.max_sample_rate().0 >= request.format.sample_rate
                    && format_kind(range.sample_format()) == chosen_kind
            })
        })
        .unwrap_or(false);

    let (config, device_format) = if honoured {
        (wanted, request.format)
    } else {
        let default = device
            .default_output_config()
            .map_err(|e| OutputError::Backend {
                backend: "cpal",
                message: e.to_string(),
            })?;
        let cfg = default.config();
        (
            cpal::StreamConfig {
                buffer_size: buffer_size(request.buffer_frames),
                ..cfg
            },
            DeviceFormat::new(
                format_kind(default.sample_format()),
                default.sample_rate().0,
                default.channels() as u8,
            ),
        )
    };

    let frames = Arc::new(AtomicU64::new(0));
    let underruns = Arc::new(AtomicU64::new(0));
    let running = Arc::new(AtomicBool::new(true));

    let stream = match device_format.sample_kind {
        SampleKind::U8 => build_stream::<u8>(
            &device,
            &config,
            source_kind,
            frames.clone(),
            underruns.clone(),
            running.clone(),
            request.volume.clone(),
            packer,
        )?,
        SampleKind::S16 => build_stream::<i16>(
            &device,
            &config,
            source_kind,
            frames.clone(),
            underruns.clone(),
            running.clone(),
            request.volume.clone(),
            packer,
        )?,
        SampleKind::S24 | SampleKind::S32 => build_stream::<i32>(
            &device,
            &config,
            source_kind,
            frames.clone(),
            underruns.clone(),
            running.clone(),
            request.volume.clone(),
            packer,
        )?,
        SampleKind::F32 => build_stream::<f32>(
            &device,
            &config,
            source_kind,
            frames.clone(),
            underruns.clone(),
            running.clone(),
            request.volume.clone(),
            packer,
        )?,
        SampleKind::F64 => build_stream::<f64>(
            &device,
            &config,
            source_kind,
            frames.clone(),
            underruns.clone(),
            running.clone(),
            request.volume.clone(),
            packer,
        )?,
    };
    stream.play().map_err(|e| OutputError::Backend {
        backend: "cpal",
        message: e.to_string(),
    })?;

    Ok(Box::new(CpalSink {
        device_format,
        buffer_frames: match buffer_size(request.buffer_frames) {
            cpal::BufferSize::Fixed(frames) => frames,
            cpal::BufferSize::Default => device_format.sample_rate / 10,
        },
        stream,
        frames,
        underruns,
        running,
    }))
}

/// A stable key for a device, so settings survive restarts.
pub fn device_key(device: &cpal::Device) -> Result<String, OutputError> {
    device.name().map_err(|e| OutputError::Backend {
        backend: "cpal",
        message: e.to_string(),
    })
}

fn format_kind(f: cpal::SampleFormat) -> SampleKind {
    match f {
        cpal::SampleFormat::U8 => SampleKind::U8,
        cpal::SampleFormat::I16 => SampleKind::S16,
        cpal::SampleFormat::I32 => SampleKind::S32,
        cpal::SampleFormat::F32 => SampleKind::F32,
        cpal::SampleFormat::F64 => SampleKind::F64,
        cpal::SampleFormat::I8 => SampleKind::U8,
        cpal::SampleFormat::U16 => SampleKind::S16,
        cpal::SampleFormat::U32 => SampleKind::S32,
        _ => SampleKind::S16,
    }
}

/// Lists shared-mode devices.
pub fn enumerate() -> Result<Vec<DeviceInfo>, OutputError> {
    let host = host();
    let default_key = host
        .default_output_device()
        .and_then(|d| device_key(&d).ok());
    let devices = host.output_devices().map_err(|e| OutputError::Backend {
        backend: "cpal",
        message: e.to_string(),
    })?;

    let mut out = Vec::new();
    for device in devices {
        let Ok(key) = device_key(&device) else {
            continue;
        };
        let formats = device
            .supported_output_configs()
            .map(|cfgs| {
                cfgs.flat_map(|range| {
                    let kind = format_kind(range.sample_format());
                    let channels = range.channels() as u8;
                    rates(range.min_sample_rate().0, range.max_sample_rate().0)
                        .into_iter()
                        .map(move |rate| DeviceFormat::new(kind, rate, channels))
                })
                .collect::<Vec<_>>()
            })
            .unwrap_or_default();
        let max_channels = device
            .supported_output_configs()
            .map(|cfg| cfg.map(|c| c.channels()).max().unwrap_or(2))
            .unwrap_or(2) as u8;
        out.push(DeviceInfo {
            is_default: default_key.as_deref() == Some(key.as_str()),
            name: key.clone(),
            formats,
            max_channels,
            exclusive_capable: false,
            open_modes: vec![OpenMode::Shared],
            key,
        });
    }
    Ok(out)
}

pub struct CpalSink {
    pub(crate) device_format: DeviceFormat,
    pub(crate) buffer_frames: u32,
    pub(crate) stream: cpal::Stream,
    pub(crate) frames: Arc<AtomicU64>,
    pub(crate) underruns: Arc<AtomicU64>,
    pub(crate) running: Arc<AtomicBool>,
}

// SAFETY: `cpal::Stream` is a handle to a thread plus raw pointers; it is created,
// used and dropped on the engine thread.
unsafe impl Send for CpalSink {}

impl AudioSink for CpalSink {
    fn format(&self) -> DeviceFormat {
        self.device_format
    }

    fn caps(&self) -> SinkCaps {
        SinkCaps {
            format_matches_source: false,
            path_untouched: false,
            exclusive: false,
            open_mode: OpenMode::Shared,
        }
    }

    fn latency_ms(&self) -> f32 {
        if self.device_format.sample_rate == 0 {
            return f32::NAN;
        }
        self.buffer_frames as f32 / self.device_format.sample_rate as f32 * 1000.0
    }

    fn is_running(&self) -> bool {
        self.running.load(Ordering::Relaxed)
    }

    fn start(&mut self) -> Result<(), OutputError> {
        self.running.store(true, Ordering::Relaxed);
        self.stream.play().map_err(|e| OutputError::Backend {
            backend: "cpal",
            message: e.to_string(),
        })
    }

    fn stop(&mut self) -> Result<(), OutputError> {
        self.running.store(false, Ordering::Relaxed);
        self.stream.pause().map_err(|e| OutputError::Backend {
            backend: "cpal",
            message: e.to_string(),
        })
    }

    fn frames_written(&self) -> u64 {
        self.frames.load(Ordering::Relaxed)
    }

    fn underruns(&self) -> u64 {
        self.underruns.load(Ordering::Relaxed)
    }

    fn describe(&self) -> String {
        format!(
            "cpal/shared {} Hz/{} ch/{}",
            self.device_format.sample_rate,
            self.device_format.channels,
            self.device_format.sample_kind.as_str()
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[ignore = "requires an audio device"]
    fn a_paused_stream_takes_nothing_more() {
        let taken = Arc::new(AtomicU64::new(0));
        let count = taken.clone();
        let silence = move |out: &mut [u8], frames: usize| {
            out.fill(0);
            count.fetch_add(frames as u64, Ordering::Relaxed);
            frames
        };
        let format = DeviceFormat::new(SampleKind::S16, 48_000, 2);
        let request = OpenRequest::new(format, OpenMode::Shared, 1024);
        let mut sink = open(&request, Box::new(silence)).expect("audio device");
        let wait = || std::thread::sleep(std::time::Duration::from_millis(400));
        wait();
        sink.stop().expect("stop");
        wait();
        let before = taken.load(Ordering::Relaxed);
        wait();
        assert!(before > 0 && taken.load(Ordering::Relaxed) == before);
        sink.start().expect("start");
        wait();
        assert!(taken.load(Ordering::Relaxed) > before);
    }

    /// Every core has several threads that never rest, as in a heavy game.
    #[test]
    #[ignore = "requires an audio device and keeps the processor busy"]
    fn the_sound_is_on_time_on_a_busy_computer() {
        use std::time::{Duration, Instant};

        let latest = Arc::new(AtomicU64::new(0));
        let (worst, mut before) = (latest.clone(), None::<Instant>);
        let silence = move |out: &mut [u8], frames: usize| {
            out.fill(0);
            if let Some(before) = before.replace(Instant::now()) {
                worst.fetch_max(before.elapsed().as_millis() as u64, Ordering::Relaxed);
            }
            frames
        };
        let format = DeviceFormat::new(SampleKind::S16, 48_000, 2);
        let request = OpenRequest::new(format, OpenMode::Shared, 2048);
        let mut sink = open(&request, Box::new(silence)).expect("audio device");
        std::thread::sleep(Duration::from_secs(1));
        latest.store(0, Ordering::Relaxed);
        let busy = Arc::new(AtomicBool::new(true));
        let cores = std::thread::available_parallelism().map_or(4, usize::from);
        let load: Vec<_> = (0..cores * 4)
            .map(|_| {
                let busy = busy.clone();
                std::thread::spawn(move || {
                    while busy.load(Ordering::Relaxed) {
                        std::hint::spin_loop();
                    }
                })
            })
            .collect();
        std::thread::sleep(Duration::from_secs(5));
        busy.store(false, Ordering::Relaxed);
        for thread in load {
            thread.join().expect("load");
        }
        sink.stop().expect("stop");
        let latest = latest.load(Ordering::Relaxed);
        println!("asked for sound every {latest} ms at worst");
        assert!((1..90).contains(&latest), "{latest} ms");
    }

    #[test]
    fn conversion_applies_the_gain() {
        let source = [0x00u8, 0x40, 0x00, 0xc0];
        let mut out = [0f32; 2];
        write_converted(&source, SampleKind::S16, &mut out, 0.5);
        assert!((out[0] - 0.25).abs() < 1e-4, "{}", out[0]);
        assert!((out[1] + 0.25).abs() < 1e-4, "{}", out[1]);
    }

    #[test]
    fn a_mixer_that_takes_any_rate_takes_those_of_music() {
        assert!(rates(1, 384_000).contains(&44_100));
        assert_eq!(rates(1, 384_000).last(), Some(&384_000));
        assert_eq!(rates(48_000, 48_000), [48_000]);
        assert_eq!(rates(44_100, 96_000), [44_100, 48_000, 88_200, 96_000]);
    }

    #[test]
    fn s24_is_carried_as_s32() {
        assert_eq!(container_kind(SampleKind::S24), SampleKind::S32);
        assert_eq!(container_kind(SampleKind::S16), SampleKind::S16);
    }
}
