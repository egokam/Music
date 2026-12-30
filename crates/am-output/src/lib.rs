//! Audio output: device enumeration and the two output strategies.
//!
//! ## Why this module does not depend on `cpal` for everything
//!
//! `cpal` is a good portability layer, but it has no WASAPI exclusive mode and no
//! ALSA `hw:`-style direct access. Bit-perfect output needs both: a shared-mode
//! stream is *always* routed through the OS mixer. So the split is:
//!
//! | Need | Implementation |
//! |---|---|
//! | Simple, works everywhere | `cpal` shared stream |
//! | Windows bit-perfect | WASAPI event-driven exclusive stream (`windows` crate) |
//! | Linux bit-perfect | raw `hw:` PCM via the `alsa` crate, no dmix |
//! | macOS bit-perfect | Core Audio device in hog mode, at the rate of the song |
//!
//! All expose the same [`AudioSink`] trait so the engine does not branch on
//! platform. Selecting a path that cannot deliver bit-perfect output is a
//! capability we *report*, never something we hide (see [`SinkCaps`]).

#[cfg(target_os = "macos")]
pub mod coreaudio;
pub mod fmt;
pub mod priority;
#[cfg(target_os = "linux")]
mod reserve;
pub mod shared;
pub mod wire;

use std::fmt as stdfmt;
use std::sync::Arc;

use thiserror::Error;
use tracing::warn;

pub use fmt::DeviceFormat;

/// The rates a device is asked about.
pub const DIRECT_RATES: [u32; 8] = [
    44_100, 48_000, 88_200, 96_000, 176_400, 192_000, 352_800, 384_000,
];

/// How the stream is opened on the device.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OpenMode {
    /// OS mixer, no format control.
    Shared,
    /// Own the device, set its format, nothing between us and the DAC.
    Exclusive,
}

/// A device as reported by enumeration.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeviceInfo {
    /// Backend-specific stable key (`cpal` id string, ALSA card name, WASAPI id).
    pub key: String,
    pub name: String,
    pub is_default: bool,
    /// Formats the device declares. Empty when the backend cannot enumerate.
    pub formats: Vec<DeviceFormat>,
    pub max_channels: u8,
    /// Whether the backend can open this device exclusively.
    pub exclusive_capable: bool,
    pub open_modes: Vec<OpenMode>,
}

impl DeviceInfo {
    /// Best native format (highest rate and depth) when the list is meaningful.
    pub fn best_format(&self) -> Option<DeviceFormat> {
        self.formats
            .iter()
            .max_by_key(|f| (f.sample_rate, f.sample_kind.bytes()))
            .copied()
    }

    pub fn supports(&self, format: &DeviceFormat) -> bool {
        self.formats.iter().any(|f| f == format)
    }

    pub fn can_open(&self, mode: OpenMode) -> bool {
        match mode {
            OpenMode::Shared => true,
            OpenMode::Exclusive => self.exclusive_capable,
        }
    }
}

/// What the sink guarantees about the path.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SinkCaps {
    /// The device accepted the source format unchanged.
    pub format_matches_source: bool,
    /// Nothing (mixer, resampler, volume) sits in the path.
    pub path_untouched: bool,
    /// Exclusive access to the device.
    pub exclusive: bool,
    pub open_mode: OpenMode,
}

impl SinkCaps {
    /// A shared stream always mixes; a converted exclusive stream is exclusive
    /// but still not bit-perfect end to end.
    pub fn bit_perfect(&self) -> bool {
        self.exclusive && self.format_matches_source && self.path_untouched
    }
}

/// Fills `out` with at most `frames` interleaved frames of the **source** format.
///
/// Returning fewer frames than requested must be treated as a genuine underrun by
/// the caller, not silently padded.
pub trait Packer: Send {
    fn fill(&mut self, out: &mut [u8], frames: usize) -> usize;
}

impl<F> Packer for F
where
    F: FnMut(&mut [u8], usize) -> usize + Send,
{
    fn fill(&mut self, out: &mut [u8], frames: usize) -> usize {
        (self)(out, frames)
    }
}

/// A running output stream.
pub trait AudioSink: Send {
    fn format(&self) -> DeviceFormat;
    fn caps(&self) -> SinkCaps;
    /// Output latency reported by the backend, in milliseconds.
    fn latency_ms(&self) -> f32;
    fn is_running(&self) -> bool;
    fn start(&mut self) -> Result<(), OutputError>;
    fn stop(&mut self) -> Result<(), OutputError>;
    /// Frames written since the stream opened; used by the diagnostics panel.
    fn frames_written(&self) -> u64;
    /// Frames that were requested but not delivered by the engine.
    fn underruns(&self) -> u64;
    fn describe(&self) -> String;

    /// Last backend error seen by the stream thread, if any.
    fn last_error(&self) -> Option<String> {
        None
    }
}

#[derive(Debug, Clone)]
pub struct OpenRequest {
    pub mode: OpenMode,
    /// `None` selects the OS default device.
    pub device: Option<String>,
    /// Format of the data the engine will push. The sink converts to its own
    /// device format when the two differ.
    pub format: DeviceFormat,
    pub buffer_frames: u32,
    /// Device-declared format to fall back to when exclusivity refuses the source format.
    pub fallback: Option<DeviceFormat>,
    /// Live gain, applied on the very frames handed to the device.
    pub volume: Arc<std::sync::atomic::AtomicU32>,
    /// What the packer writes, whatever the format of the song is.
    pub samples: am_core::SampleKind,
}

impl OpenRequest {
    pub fn new(format: DeviceFormat, mode: OpenMode, buffer_frames: u32) -> Self {
        Self {
            mode,
            device: None,
            format,
            buffer_frames,
            fallback: None,
            volume: Arc::new(std::sync::atomic::AtomicU32::new(1.0f32.to_bits())),
            samples: format.sample_kind,
        }
    }
}

#[derive(Debug, Error)]
pub enum OutputError {
    #[error("no audio output device is available")]
    NoDevice,
    #[error("device `{0}` not found")]
    DeviceNotFound(String),
    #[error("device `{0}` cannot be opened in {1:?} mode")]
    ModeUnsupported(String, OpenMode),
    #[error("device rejected format {} Hz/{} ch/{:?}", .0.sample_rate, .0.channels, .0.sample_kind)]
    FormatRejected(DeviceFormat),
    #[error("device is busy (exclusive access held elsewhere)")]
    DeviceBusy,
    #[error("the system does not let programs take this device for themselves")]
    ExclusiveForbidden,
    #[error("backend unavailable on this platform: {0}")]
    Unavailable(&'static str),
    #[error("no exclusive backend compiled for this target")]
    NoExclusiveBackend,
    #[error("{backend}: {message}")]
    Backend {
        backend: &'static str,
        message: String,
    },
    #[error("stream thread ended")]
    StreamEnded,
}

/// Opens the sink that matches `request`.
///
/// `packer` is called from the audio callback; it must never block for longer
/// than roughly one buffer.
pub fn open(
    request: &OpenRequest,
    packer: Box<dyn Packer>,
) -> Result<Box<dyn AudioSink>, OutputError> {
    match request.mode {
        OpenMode::Shared => shared::open(request, packer),
        OpenMode::Exclusive => exclusive::open(request, packer),
    }
}

/// Initialises COM as single-threaded on the calling thread.
///
/// `winit` needs the thread that owns the window to be STA; our audio threads want MTA.
/// Calling this before the UI starts keeps both happy, and every later per-thread
/// initialisation notices the mode is already set and leaves it alone.
pub fn init_com_sta() {
    #[cfg(windows)]
    wasapi::init_com_sta();
}

/// Finds in `devices` the one that was chosen, even if it was in the list of the other
/// mode: the keys differ, the name is the same or, on Linux, the card is.
pub fn chosen<'a>(devices: &'a [DeviceInfo], wanted: &str) -> Option<&'a DeviceInfo> {
    let exact = devices.iter().find(|d| d.key == wanted);
    let named = || devices.iter().find(|d| d.name == wanted);
    let same_card = || {
        let card = card_of(wanted)?;
        devices.iter().find(|d| card_of(&d.key) == Some(card))
    };
    exact.or_else(named).or_else(same_card)
}

/// The sound card in the name of an ALSA device.
fn card_of(name: &str) -> Option<&str> {
    let (_, parts) = name.split_once(':')?;
    let mut parts = parts.split(',');
    parts.find_map(|part| part.strip_prefix("CARD="))
}

/// Enumerates output devices using the best backend available on this platform.
pub fn enumerate() -> Result<Vec<DeviceInfo>, OutputError> {
    exclusive::enumerate_or(shared::enumerate)
}

/// Enumerates the devices of one mode only.
///
/// Keys are backend specific: shared keys are `cpal` device names, exclusive keys are
/// WASAPI endpoint ids, ALSA `hw:` names or Core Audio UIDs. Mixing them would make a selected device unresolvable, so callers
/// must ask for the list matching the mode they will open.
pub fn enumerate_for(mode: OpenMode) -> Result<Vec<DeviceInfo>, OutputError> {
    match mode {
        OpenMode::Shared => shared::enumerate(),
        OpenMode::Exclusive => exclusive::enumerate_or(shared::enumerate),
    }
}

pub mod exclusive {
    //! Platform dispatch for exclusive access.
    //!
    //! Windows uses WASAPI event-driven exclusive streams, Linux opens an ALSA `hw:`
    //! PCM directly and macOS takes the device in hog mode. Anything else reports
    //! [`OutputError::NoExclusiveBackend`], so a request is refused instead of silently
    //! opening a shared stream.

    use super::{AudioSink, OpenRequest, OutputError, Packer};

    #[cfg(windows)]
    pub use crate::wasapi::{enumerate, open};

    #[cfg(target_os = "linux")]
    pub use crate::alsa_hw::{enumerate, open};

    #[cfg(target_os = "macos")]
    pub use crate::coreaudio::{enumerate, open};

    #[cfg(not(any(windows, target_os = "linux", target_os = "macos")))]
    pub fn open(
        _request: &OpenRequest,
        _packer: Box<dyn Packer>,
    ) -> Result<Box<dyn AudioSink>, OutputError> {
        Err(OutputError::NoExclusiveBackend)
    }

    /// Falls back to `fallback` when this platform has no exclusive backend.
    pub fn enumerate_or(
        _fallback: impl FnOnce() -> Result<Vec<super::DeviceInfo>, OutputError>,
    ) -> Result<Vec<super::DeviceInfo>, OutputError> {
        #[cfg(any(windows, target_os = "linux", target_os = "macos"))]
        {
            enumerate()
        }
        #[cfg(not(any(windows, target_os = "linux", target_os = "macos")))]
        {
            _fallback()
        }
    }

    #[allow(dead_code)]
    fn _assert_packer_object_safe(_: Box<dyn Packer>) {}

    #[allow(dead_code)]
    fn _assert_sink_object_safe(_: &dyn AudioSink) {}

    #[allow(dead_code)]
    fn _assert_request(_: &OpenRequest) -> Result<Box<dyn AudioSink>, OutputError> {
        Err(OutputError::NoExclusiveBackend)
    }
}

#[cfg(target_os = "linux")]
pub mod alsa_hw;
#[cfg(windows)]
pub mod wasapi;

/// Human-readable name of a mode.
pub fn describe_mode(mode: OpenMode) -> &'static str {
    match mode {
        OpenMode::Shared => "shared",
        OpenMode::Exclusive => "exclusive",
    }
}

impl stdfmt::Display for OpenMode {
    fn fmt(&self, f: &mut stdfmt::Formatter<'_>) -> stdfmt::Result {
        f.write_str(describe_mode(*self))
    }
}

/// Downgrades an exclusive request to shared, logging why.
pub fn degrade_to_shared(request: &OpenRequest) -> OpenRequest {
    let mut out = request.clone();
    if out.mode == OpenMode::Exclusive {
        warn!("exclusive mode unavailable, falling back to shared");
        out.mode = OpenMode::Shared;
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn caps_require_all_three_conditions() {
        let base = SinkCaps {
            format_matches_source: true,
            path_untouched: true,
            exclusive: true,
            open_mode: OpenMode::Exclusive,
        };
        assert!(base.bit_perfect());
        assert!(!SinkCaps {
            exclusive: false,
            ..base
        }
        .bit_perfect());
        assert!(!SinkCaps {
            path_untouched: false,
            ..base
        }
        .bit_perfect());
        assert!(!SinkCaps {
            format_matches_source: false,
            ..base
        }
        .bit_perfect());
    }

    #[test]
    fn shared_is_never_bit_perfect() {
        let caps = SinkCaps {
            format_matches_source: true,
            path_untouched: true,
            exclusive: false,
            open_mode: OpenMode::Shared,
        };
        assert!(!caps.bit_perfect());
    }

    #[test]
    fn device_capability_helpers() {
        let d = DeviceInfo {
            key: "k".into(),
            name: "n".into(),
            is_default: false,
            formats: vec![DeviceFormat::new(am_core::SampleKind::S24, 192_000, 2)],
            max_channels: 2,
            exclusive_capable: true,
            open_modes: vec![OpenMode::Shared, OpenMode::Exclusive],
        };
        assert!(d.can_open(OpenMode::Exclusive));
        assert!(d.supports(&DeviceFormat::new(am_core::SampleKind::S24, 192_000, 2)));
        assert_eq!(d.best_format().map(|f| f.sample_rate), Some(192_000));
    }

    #[test]
    fn a_device_is_found_with_the_key_of_the_other_mode() {
        let device = |key: &str, name: &str| DeviceInfo {
            key: key.into(),
            name: name.into(),
            is_default: false,
            formats: Vec::new(),
            max_channels: 2,
            exclusive_capable: true,
            open_modes: Vec::new(),
        };
        let list = [
            device("hw:CARD=PCH,DEV=0", "HDA Intel"),
            device("hw:CARD=DAC,DEV=0", "USB DAC"),
            device("{0.0.0}.{1}", "Speakers"),
        ];
        let key = |wanted| chosen(&list, wanted).map(|device| device.key.as_str());
        assert_eq!(key("front:CARD=DAC,DEV=0"), Some("hw:CARD=DAC,DEV=0"));
        assert_eq!(key("Speakers"), Some("{0.0.0}.{1}"));
        assert_eq!(key("hw:CARD=PCH,DEV=0"), Some("hw:CARD=PCH,DEV=0"));
        assert_eq!(key("pipewire"), None);
    }

    #[test]
    fn degrade_clears_exclusive() {
        let req = OpenRequest::new(
            DeviceFormat::new(am_core::SampleKind::S16, 44_100, 2),
            OpenMode::Exclusive,
            512,
        );
        assert_eq!(degrade_to_shared(&req).mode, OpenMode::Shared);
    }
}
