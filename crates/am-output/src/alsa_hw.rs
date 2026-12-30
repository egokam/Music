//! ALSA direct (`hw:`) output.
//!
//! `default` and `plughw` devices go through PipeWire, PulseAudio or a converter.
//! `hw:CARD=...,DEV=...` is the hardware itself: what is written is what the DAC
//! receives. The device is opened at the rate of the song or not at all, never at a
//! near one, and the layout is one with room for every bit (see [`Wire`]).

use std::process::{Command, Stdio};
use std::sync::atomic::Ordering;
use std::sync::Arc;
use std::time::{Duration, Instant};

use alsa::ctl::{Ctl, DeviceIter};
use alsa::pcm::{Access, Format, HwParams, PCM};
use alsa::{Direction, ValueOr};
use am_core::SampleKind;

use super::reserve::{self, Reserved};
use super::wire::{Feed, Status, Wire};
use super::{AudioSink, DeviceFormat, DeviceInfo, OpenMode, OpenRequest, OutputError, SinkCaps};
use super::{Packer, DIRECT_RATES};

/// How long the sound server has to close a card it said it leaves.
const PATIENCE: Duration = Duration::from_secs(1);

fn failed(error: impl ToString) -> OutputError {
    OutputError::Backend {
        backend: "alsa",
        message: error.to_string(),
    }
}

/// The layouts to try for a sample, the closest to it first.
fn layouts(kind: SampleKind) -> &'static [(Wire, Format)] {
    const ALL: [(Wire, Format); 4] = [
        (Wire::S16, Format::S16LE),
        (Wire::S24_PACKED, Format::S243LE),
        (Wire::S24_LOW, Format::S24LE),
        (Wire::S32, Format::S32LE),
    ];
    const FLOATS: [(Wire, Format); 4] = [
        (Wire::F32, Format::FloatLE),
        (Wire::S32, Format::S32LE),
        (Wire::S24_LOW, Format::S24LE),
        (Wire::S24_PACKED, Format::S243LE),
    ];
    match kind {
        SampleKind::U8 | SampleKind::S16 => &ALL,
        SampleKind::S24 => &ALL[1..],
        SampleKind::S32 => &ALL[3..],
        SampleKind::F32 | SampleKind::F64 => &FLOATS,
    }
}

/// Opens a device, waiting a little for who is leaving it.
fn open_pcm(device: &str) -> Result<PCM, OutputError> {
    let limit = Instant::now() + PATIENCE;
    loop {
        // Without blocking, or a busy card would be waited for forever.
        match PCM::new(device, Direction::Playback, true) {
            Ok(pcm) => return Ok(pcm),
            Err(e) if matches!(e.errno(), libc::EBUSY | libc::EAGAIN) => {
                if Instant::now() >= limit {
                    return Err(OutputError::DeviceBusy);
                }
                std::thread::sleep(Duration::from_millis(40));
            }
            Err(e) if matches!(e.errno(), libc::ENOENT | libc::ENODEV) => {
                return Err(OutputError::DeviceNotFound(device.to_string()));
            }
            Err(e) => return Err(failed(e)),
        }
    }
}

/// Settles on a layout; gives it back with the channels of the device.
fn settle(pcm: &PCM, format: DeviceFormat, frames: u32) -> Result<(Wire, u32), OutputError> {
    let rejected = |_| OutputError::FormatRejected(format);
    let hwp = HwParams::any(pcm).map_err(failed)?;
    // No plug-in may convert the rate on the way.
    hwp.set_rate_resample(false).map_err(rejected)?;
    hwp.set_access(Access::RWInterleaved).map_err(rejected)?;
    hwp.set_rate(format.sample_rate, ValueOr::Nearest)
        .map_err(rejected)?;
    let (wire, layout) = layouts(format.sample_kind)
        .iter()
        .find(|(_, layout)| hwp.test_format(*layout).is_ok())
        .copied()
        .ok_or(OutputError::FormatRejected(format))?;
    hwp.set_format(layout).map_err(rejected)?;
    // Many DACs have no fewer than two channels, some many more: the extra ones
    // stay silent.
    let least = u32::from(format.channels);
    let channels = [least, 2, 4, 6, 8]
        .into_iter()
        .find(|count| *count >= least && hwp.test_channels(*count).is_ok())
        .or_else(|| hwp.get_channels_min().ok().filter(|count| *count >= least))
        .ok_or(OutputError::FormatRejected(format))?;
    hwp.set_channels(channels).map_err(rejected)?;
    // A tenth of a second, whatever the rate.
    let buffer = i64::from(frames.max(format.sample_rate / 10));
    hwp.set_buffer_size_near(buffer).map_err(failed)?;
    let _ = hwp.set_period_size_near(buffer / 4, ValueOr::Nearest);
    pcm.hw_params(&hwp).map_err(failed)?;
    let rate = pcm.hw_params_current().and_then(|hwp| hwp.get_rate());
    if rate.map_err(failed)? != format.sample_rate {
        return Err(OutputError::FormatRejected(format));
    }
    Ok((wire, channels))
}

pub fn open(
    request: &OpenRequest,
    packer: Box<dyn Packer>,
) -> Result<Box<dyn AudioSink>, OutputError> {
    let device = request.device.clone().ok_or(OutputError::NoDevice)?;
    let reserved = card_number(&device).and_then(|card| reserve::take(card, &device));
    let pcm = open_pcm(&device)?;
    let (wire, channels) = settle(&pcm, request.format, request.buffer_frames)?;
    let period = pcm
        .hw_params_current()
        .and_then(|hwp| hwp.get_period_size());
    let period = period.map_err(failed)?.max(1) as usize;
    let buffer = pcm
        .hw_params_current()
        .and_then(|hwp| hwp.get_buffer_size());
    let buffer = buffer.map_err(failed)?;

    let source = DeviceFormat {
        sample_kind: request.samples,
        ..request.format
    };
    let count = channels as usize;
    let mut feed = Feed::new(packer, source, wire, count, request.volume.clone(), period);
    let status = feed.status.clone();
    let mut out = vec![0u8; period * wire.bytes * count];
    let handle = std::thread::Builder::new()
        .name("alsa-writer".into())
        .spawn(move || {
            super::priority::first();
            while !feed.status.stop.load(Ordering::Acquire) {
                feed.pour(&mut out);
                if let Err(error) = write(&pcm, &out, wire.bytes * count) {
                    tracing::error!(%error, "alsa write failed");
                    feed.status.fail(error);
                    return;
                }
            }
            // The end of a song is still in the buffer; the rest of one left halfway
            // is not wanted.
            if feed.status.short.load(Ordering::Relaxed) {
                finish(&pcm);
            }
            let _ = pcm.drop();
        })
        .map_err(failed)?;

    Ok(Box::new(AlsaSink {
        format: DeviceFormat::new(wire.kind(), request.format.sample_rate, channels as u8),
        exact: wire.holds(request.samples),
        buffer: buffer.max(0) as u32,
        status,
        handle: Some(handle),
        _reserved: reserved,
    }))
}

/// Writes all of `out`, starting again after a delay of the computer.
fn write(pcm: &PCM, mut out: &[u8], frame: usize) -> Result<(), alsa::Error> {
    let mut waited = 0;
    while !out.is_empty() {
        match pcm.io_bytes().writei(out) {
            Ok(frames) => {
                waited = 0;
                out = &out[(frames * frame).min(out.len())..];
            }
            Err(error) if error.errno() == libc::EAGAIN => {
                // The buffer is a tenth of a second: a device that takes nothing for
                // this long is not there anymore.
                if waited > 20 {
                    return Err(error);
                }
                waited += 1;
                if let Err(error) = pcm.wait(Some(100)) {
                    pcm.try_recover(error, true)?;
                }
            }
            Err(error) => pcm.try_recover(error, true)?,
        }
    }
    Ok(())
}

/// Lets what is in the buffer be heard.
fn finish(pcm: &PCM) {
    let limit = Instant::now() + Duration::from_millis(500);
    // It starts at once and says "again" until it has ended.
    while pcm
        .drain()
        .is_err_and(|error| error.errno() == libc::EAGAIN)
        && Instant::now() < limit
    {
        std::thread::sleep(Duration::from_millis(5));
    }
}

pub struct AlsaSink {
    format: DeviceFormat,
    exact: bool,
    buffer: u32,
    status: Arc<Status>,
    handle: Option<std::thread::JoinHandle<()>>,
    /// Given back after the thread closed the device: fields go after `drop`.
    _reserved: Option<Reserved>,
}

impl AudioSink for AlsaSink {
    fn format(&self) -> DeviceFormat {
        self.format
    }

    fn caps(&self) -> SinkCaps {
        SinkCaps {
            format_matches_source: self.exact,
            path_untouched: true,
            exclusive: true,
            open_mode: OpenMode::Exclusive,
        }
    }

    fn latency_ms(&self) -> f32 {
        self.buffer as f32 / self.format.sample_rate.max(1) as f32 * 1000.0
    }

    fn is_running(&self) -> bool {
        self.status.running.load(Ordering::Relaxed)
    }

    fn start(&mut self) -> Result<(), OutputError> {
        self.status.running.store(true, Ordering::Release);
        Ok(())
    }

    fn stop(&mut self) -> Result<(), OutputError> {
        self.status.running.store(false, Ordering::Release);
        Ok(())
    }

    fn frames_written(&self) -> u64 {
        self.status.written.load(Ordering::Relaxed)
    }

    fn underruns(&self) -> u64 {
        self.status.underruns.load(Ordering::Relaxed)
    }

    fn describe(&self) -> String {
        format!(
            "alsa/hw {} Hz/{} ch/{:?}",
            self.format.sample_rate, self.format.channels, self.format.sample_kind
        )
    }

    fn last_error(&self) -> Option<String> {
        self.status.error()
    }
}

impl Drop for AlsaSink {
    fn drop(&mut self) {
        self.status.stop.store(true, Ordering::Release);
        if let Some(h) = self.handle.take() {
            let _ = h.join();
        }
    }
}

fn card_number(device: &str) -> Option<i32> {
    let card = super::card_of(device)?;
    let cards = alsa::card::Iter::new().filter_map(Result::ok);
    let mut cards = cards.filter(|found| {
        let ctl = Ctl::from_card(found, true).ok();
        let info = ctl.and_then(|ctl| ctl.card_info().ok());
        info.is_some_and(|info| info.get_id().is_ok_and(|id| id == card))
    });
    cards.next().map(|card| card.get_index())
}

/// The card and the device behind the output chosen in the system, as numbers.
fn system_choice() -> Option<(i32, u32)> {
    let run = |program: &str, args: &[&str]| {
        let out = Command::new(program)
            .args(args)
            .env("LC_ALL", "C")
            .stdin(Stdio::null())
            .stderr(Stdio::null())
            .output()
            .ok()?;
        String::from_utf8(out.stdout).ok()
    };
    let inspected = run("wpctl", &["inspect", "@DEFAULT_AUDIO_SINK@"]);
    inspected.as_deref().and_then(numbers).or_else(|| {
        let name = run("pactl", &["get-default-sink"])?;
        let sinks = run("pactl", &["list", "sinks"])?;
        numbers(sink_named(&sinks, name.trim())?)
    })
}

/// What `pactl list sinks` tells about one of them.
fn sink_named<'a>(sinks: &'a str, name: &str) -> Option<&'a str> {
    let mut sinks = sinks.split("\n\n");
    sinks.find(|sink| {
        let mut lines = sink.lines().map(str::trim);
        lines.any(|line| line.strip_prefix("Name: ") == Some(name))
    })
}

fn numbers(properties: &str) -> Option<(i32, u32)> {
    let find = |key: &str| {
        properties.lines().find_map(|line| {
            let (name, value) = line.split_once('=')?;
            let name = name.trim().trim_start_matches('*').trim();
            (name == key).then(|| value.trim().trim_matches('"'))
        })
    };
    let card = find("alsa.card").or_else(|| find("api.alsa.pcm.card"))?;
    let device = find("alsa.device").or_else(|| find("api.alsa.pcm.device"));
    Some((
        card.parse().ok()?,
        device.and_then(|device| device.parse().ok()).unwrap_or(0),
    ))
}

/// Lists the outputs of every card.
pub fn enumerate() -> Result<Vec<DeviceInfo>, OutputError> {
    let mut out = Vec::new();
    let mut places = Vec::new();
    for card in alsa::card::Iter::new().filter_map(Result::ok) {
        let Ok(ctl) = Ctl::from_card(&card, true) else {
            continue;
        };
        let Ok(info) = ctl.card_info() else {
            continue;
        };
        let (Ok(id), Ok(name)) = (info.get_id(), info.get_name()) else {
            continue;
        };
        for device in DeviceIter::new(&ctl).filter_map(|device| u32::try_from(device).ok()) {
            let Ok(pcm) = ctl.pcm_info(device, 0, Direction::Playback) else {
                // It only records.
                continue;
            };
            let what = pcm.get_name().unwrap_or_default().trim();
            places.push((card.get_index(), device));
            out.push(DeviceInfo {
                key: format!("hw:CARD={id},DEV={device}"),
                name: if what.is_empty() || what == name {
                    name.to_string()
                } else {
                    format!("{name}, {what}")
                },
                is_default: false,
                formats: Vec::new(),
                max_channels: 8,
                exclusive_capable: true,
                open_modes: vec![OpenMode::Exclusive],
            });
        }
    }
    if !out.is_empty() {
        let chosen = system_choice();
        let chosen = chosen.and_then(|chosen| places.iter().position(|place| *place == chosen));
        // A screen is often the first card, and often has no speakers.
        let screen = |device: &DeviceInfo| device.name.contains("HDMI");
        let usual = out.iter().position(|device| !screen(device)).unwrap_or(0);
        out[chosen.unwrap_or(usual)].is_default = true;
    }
    Ok(out)
}

/// The formats a device takes. It opens the device, so nobody else may be using it.
pub fn probe_formats(device: &str) -> Vec<DeviceFormat> {
    let mut out = Vec::new();
    let Ok(pcm) = PCM::new(device, Direction::Playback, true) else {
        return out;
    };
    let Ok(hwp) = HwParams::any(&pcm) else {
        return out;
    };
    let _ = hwp.set_rate_resample(false);
    for (wire, layout) in layouts(SampleKind::S16) {
        if hwp.test_format(*layout).is_err() {
            continue;
        }
        for rate in DIRECT_RATES {
            let format = DeviceFormat::new(wire.kind(), rate, 2);
            if hwp.test_rate(rate).is_ok() && !out.contains(&format) {
                out.push(format);
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_layout_has_room_for_every_bit() {
        for kind in [
            SampleKind::U8,
            SampleKind::S16,
            SampleKind::S24,
            SampleKind::S32,
        ] {
            assert!(layouts(kind).iter().all(|(wire, _)| wire.holds(kind)));
        }
        assert!(layouts(SampleKind::F32)[0].0.holds(SampleKind::F32));
        for (wire, layout) in layouts(SampleKind::S16) {
            assert_eq!(layout.physical_width().ok(), Some(wire.bytes as i32 * 8));
            assert_eq!(layout.width().ok(), Some(wire.bits as i32));
        }
    }

    #[test]
    fn the_output_of_the_system_is_found() {
        let wpctl = "id 52, type PipeWire:Interface:Node\n    alsa.card = \"2\"\n  \
                     * alsa.device = \"1\"\n    api.alsa.pcm.card = \"2\"\n";
        assert_eq!(numbers(wpctl), Some((2, 1)));
        let pactl = "Sink #1\n\tName: hdmi\n\tProperties:\n\t\talsa.card = \"0\"\n\n\
                     Sink #2\n\tName: dac\n\tProperties:\n\t\talsa.card = \"3\"\n\t\t\
                     alsa.device = \"0\"\n";
        assert_eq!(sink_named(pactl, "dac").and_then(numbers), Some((3, 0)));
        assert_eq!(numbers("bluez"), None);
    }

    /// Writes to a file through the whole output, with the same calls of a card.
    #[test]
    fn the_bytes_written_are_those_of_the_song() {
        for (kind, file) in [(SampleKind::S16, "S16_LE"), (SampleKind::S24, "S24_3LE")] {
            let folder = tempfile::tempdir().expect("folder");
            let path = folder.path().join("out.raw");
            let mut seed = 1u32;
            let song: Vec<u8> = (0..60_000)
                .map(|_| {
                    seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                    (seed >> 24) as u8 | 1
                })
                .collect();
            let mut left = std::io::Cursor::new(song.clone());
            let packer = move |out: &mut [u8], _frames: usize| {
                use std::io::Read as _;
                left.read(out).unwrap_or(0) / (kind.bytes() * 2)
            };
            let format = DeviceFormat::new(kind, 96_000, 2);
            let mut request = OpenRequest::new(format, OpenMode::Exclusive, 2048);
            request.device = Some(format!("file:FILE={},FORMAT=raw", path.display()));
            let mut sink = open(&request, Box::new(packer)).expect("file device");
            assert!(sink.caps().bit_perfect());
            assert_eq!(sink.format(), format, "{file}");
            sink.start().expect("start");
            let limit = Instant::now() + Duration::from_secs(5);
            let frames = (song.len() / format.frame_bytes()) as u64;
            while sink.frames_written() < frames && Instant::now() < limit {
                std::thread::sleep(Duration::from_millis(5));
            }
            drop(sink);
            let written = std::fs::read(&path).expect("written");
            // Silence comes before the start and after the end.
            let begin = written.iter().position(|byte| *byte != 0).expect("sound");
            assert!(written[begin..].starts_with(&song), "{file}");
        }
    }
}
