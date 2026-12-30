//! Core Audio output with the device for ourselves.
//!
//! Core Audio always mixes in floats, but a device in hog mode has a single program to
//! mix. What is left between it and the converter are the rate and the depth of the
//! device, so the *physical* format is set to the rate of the song with at least as
//! many bits. A float holds 24 bits exactly, so a song up to 24 bits arrives as it is;
//! one of 32 is said not to.
//!
//! The device is given back as it was: its format is put back and hog mode is left.

use std::ffi::{c_char, c_void};
use std::sync::atomic::Ordering;
use std::sync::Arc;
use std::time::{Duration, Instant};

use am_core::SampleKind;

use super::wire::{Feed, Status, Wire};
use super::{
    AudioSink, DeviceFormat, DeviceInfo, OpenMode, OpenRequest, OutputError, Packer, SinkCaps,
    DIRECT_RATES,
};

type ObjectId = u32;
type OsStatus = i32;
type ProcId = *mut c_void;
type CfString = *const c_void;

#[repr(C)]
#[derive(Clone, Copy)]
struct Address {
    selector: u32,
    scope: u32,
    element: u32,
}

/// `AudioStreamBasicDescription`.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq)]
struct Description {
    rate: f64,
    format: u32,
    flags: u32,
    packet_bytes: u32,
    packet_frames: u32,
    frame_bytes: u32,
    channels: u32,
    bits: u32,
    reserved: u32,
}

/// `AudioStreamRangedDescription`.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq)]
struct Ranged {
    format: Description,
    least: f64,
    most: f64,
}

/// `AudioValueRange`.
#[repr(C)]
#[derive(Clone, Copy, Default)]
struct Range {
    least: f64,
    most: f64,
}

#[repr(C)]
struct Buffer {
    channels: u32,
    bytes: u32,
    data: *mut c_void,
}

/// `AudioBufferList`: `count` buffers begin at `first`.
#[repr(C)]
struct BufferList {
    count: u32,
    first: [Buffer; 1],
}

type IoProc = unsafe extern "C" fn(
    ObjectId,
    *const c_void,
    *const BufferList,
    *const c_void,
    *mut BufferList,
    *const c_void,
    *mut c_void,
) -> OsStatus;

#[link(name = "CoreAudio", kind = "framework")]
extern "C" {
    fn AudioObjectGetPropertyDataSize(
        object: ObjectId,
        address: *const Address,
        qualifier_size: u32,
        qualifier: *const c_void,
        size: *mut u32,
    ) -> OsStatus;
    fn AudioObjectGetPropertyData(
        object: ObjectId,
        address: *const Address,
        qualifier_size: u32,
        qualifier: *const c_void,
        size: *mut u32,
        data: *mut c_void,
    ) -> OsStatus;
    fn AudioObjectSetPropertyData(
        object: ObjectId,
        address: *const Address,
        qualifier_size: u32,
        qualifier: *const c_void,
        size: u32,
        data: *const c_void,
    ) -> OsStatus;
    fn AudioDeviceCreateIOProcID(
        device: ObjectId,
        proc: IoProc,
        client: *mut c_void,
        id: *mut ProcId,
    ) -> OsStatus;
    fn AudioDeviceDestroyIOProcID(device: ObjectId, id: ProcId) -> OsStatus;
    fn AudioDeviceStart(device: ObjectId, id: ProcId) -> OsStatus;
    fn AudioDeviceStop(device: ObjectId, id: ProcId) -> OsStatus;
}

#[link(name = "CoreFoundation", kind = "framework")]
extern "C" {
    fn CFStringGetCString(string: CfString, buffer: *mut c_char, size: isize, encoding: u32) -> u8;
    fn CFRelease(object: *const c_void);
}

const UTF8: u32 = 0x0800_0100;
const SYSTEM: ObjectId = 1;

/// The four letters by which Core Audio calls everything.
const fn code(name: &[u8; 4]) -> u32 {
    u32::from_be_bytes(*name)
}

const GLOBAL: u32 = code(b"glob");
const OUTPUT: u32 = code(b"outp");

const DEVICES: u32 = code(b"dev#");
const DEFAULT_OUTPUT: u32 = code(b"dOut");
const UID: u32 = code(b"uid ");
const NAME: u32 = code(b"lnam");
const STREAMS: u32 = code(b"stm#");
const HOG: u32 = code(b"oink");
const ALIVE: u32 = code(b"livn");
const RATE: u32 = code(b"nsrt");
const RATES: u32 = code(b"nsr#");
const BUFFER_FRAMES: u32 = code(b"fsiz");
const PHYSICAL: u32 = code(b"pft ");
const PHYSICALS: u32 = code(b"pfta");
const VIRTUAL: u32 = code(b"sfmt");

const LINEAR: u32 = code(b"lpcm");
const FLOAT: u32 = 1;
const SIGNED: u32 = 1 << 2;
const NOT_INTERLEAVED: u32 = 1 << 5;
const NOT_MIXABLE: u32 = 1 << 6;

/// How long a device may take to change its format.
const PATIENCE: Duration = Duration::from_secs(3);

fn at(selector: u32, scope: u32) -> Address {
    Address {
        selector,
        scope,
        element: 0,
    }
}

fn failed(what: &str, status: OsStatus) -> OutputError {
    let letters = status.to_be_bytes();
    let status = if letters.iter().all(u8::is_ascii_graphic) {
        String::from_utf8_lossy(&letters).into_owned()
    } else {
        status.to_string()
    };
    OutputError::Backend {
        backend: "coreaudio",
        message: format!("{what}: {status}"),
    }
}

fn checked(what: &str, status: OsStatus) -> Result<(), OutputError> {
    if status == 0 {
        Ok(())
    } else {
        Err(failed(what, status))
    }
}

/// Types of C that any bytes are a value of.
trait Plain: Copy + Default {}
impl Plain for u32 {}
impl Plain for i32 {}
impl Plain for f64 {}
impl Plain for Description {}
impl Plain for Ranged {}
impl Plain for Range {}

fn get<T: Plain>(object: ObjectId, address: Address) -> Result<T, OutputError> {
    let mut value = T::default();
    let mut size = std::mem::size_of::<T>() as u32;
    // SAFETY: there is room for `size` bytes, and any bytes are a `T`.
    let status = unsafe {
        AudioObjectGetPropertyData(
            object,
            &address,
            0,
            std::ptr::null(),
            &mut size,
            (&raw mut value).cast(),
        )
    };
    checked("read", status).map(|()| value)
}

fn list<T: Plain>(object: ObjectId, address: Address) -> Result<Vec<T>, OutputError> {
    let mut size = 0;
    // SAFETY: only the size is written.
    let status =
        unsafe { AudioObjectGetPropertyDataSize(object, &address, 0, std::ptr::null(), &mut size) };
    checked("size", status)?;
    let each = std::mem::size_of::<T>();
    let mut values = vec![T::default(); size as usize / each];
    size = (values.len() * each) as u32;
    // SAFETY: there is room for `size` bytes, and any bytes are a `T`.
    let status = unsafe {
        AudioObjectGetPropertyData(
            object,
            &address,
            0,
            std::ptr::null(),
            &mut size,
            values.as_mut_ptr().cast(),
        )
    };
    checked("list", status)?;
    values.truncate(size as usize / each);
    Ok(values)
}

fn set<T: Plain>(object: ObjectId, address: Address, value: T) -> Result<(), OutputError> {
    let size = std::mem::size_of::<T>() as u32;
    // SAFETY: `value` outlives the call and is `size` bytes long.
    let status = unsafe {
        AudioObjectSetPropertyData(
            object,
            &address,
            0,
            std::ptr::null(),
            size,
            (&raw const value).cast(),
        )
    };
    checked("write", status)
}

fn text(object: ObjectId, selector: u32) -> Option<String> {
    let mut string: CfString = std::ptr::null();
    let mut size = std::mem::size_of::<CfString>() as u32;
    let mut letters = [0u8; 512];
    // SAFETY: the property is a string that is ours to release; the buffer is as long
    // as it is said to be, and ends with a zero when the call succeeds.
    unsafe {
        let status = AudioObjectGetPropertyData(
            object,
            &at(selector, GLOBAL),
            0,
            std::ptr::null(),
            &mut size,
            (&raw mut string).cast(),
        );
        if status != 0 || string.is_null() {
            return None;
        }
        let room = letters.len() as isize;
        let done = CFStringGetCString(string, letters.as_mut_ptr().cast(), room, UTF8);
        CFRelease(string);
        if done == 0 {
            return None;
        }
    }
    let end = letters.iter().position(|letter| *letter == 0)?;
    String::from_utf8(letters[..end].to_vec()).ok()
}

/// The devices with at least an output.
fn outputs() -> Result<Vec<ObjectId>, OutputError> {
    let devices = list::<u32>(SYSTEM, at(DEVICES, GLOBAL))?;
    let sounds = |device: &ObjectId| {
        list::<u32>(*device, at(STREAMS, OUTPUT)).is_ok_and(|streams| !streams.is_empty())
    };
    Ok(devices.into_iter().filter(sounds).collect())
}

fn find(wanted: Option<&str>) -> Result<ObjectId, OutputError> {
    match wanted {
        None => match get::<u32>(SYSTEM, at(DEFAULT_OUTPUT, GLOBAL))? {
            0 => Err(OutputError::NoDevice),
            device => Ok(device),
        },
        Some(key) => outputs()?
            .into_iter()
            .find(|device| text(*device, UID).as_deref() == Some(key))
            .ok_or_else(|| OutputError::DeviceNotFound(key.to_string())),
    }
}

/// Lists the outputs with the rates they do.
pub fn enumerate() -> Result<Vec<DeviceInfo>, OutputError> {
    let usual = get::<u32>(SYSTEM, at(DEFAULT_OUTPUT, GLOBAL)).unwrap_or(0);
    let mut out = Vec::new();
    for device in outputs()? {
        let Some(key) = text(device, UID) else {
            continue;
        };
        let ranges = list::<Range>(device, at(RATES, GLOBAL)).unwrap_or_default();
        let does = |rate: &u32| {
            let rate = f64::from(*rate);
            let mut ranges = ranges.iter();
            ranges.any(|range| range.least <= rate && rate <= range.most)
        };
        let formats = DIRECT_RATES
            .into_iter()
            .filter(does)
            .map(|rate| DeviceFormat::new(SampleKind::S24, rate, 2));
        out.push(DeviceInfo {
            name: text(device, NAME).unwrap_or_else(|| key.clone()),
            key,
            is_default: device == usual,
            formats: formats.collect(),
            max_channels: 8,
            exclusive_capable: true,
            open_modes: vec![OpenMode::Exclusive],
        });
    }
    Ok(out)
}

/// The physical format for a song, among the ones of a stream: its rate, room for all
/// its bits, and no more channels than needed. More bits than the song has are only
/// zeros, and leave more to the volume.
fn best(all: &[Ranged], song: DeviceFormat, channels: u32) -> Option<Description> {
    let rate = f64::from(song.sample_rate);
    let bits = song.sample_kind.bit_depth().unwrap_or(24).min(24);
    let depth = |format: &Description| {
        if format.flags & FLOAT != 0 {
            format.bits.min(24)
        } else {
            format.bits
        }
    };
    all.iter()
        .filter(|one| {
            let known = one.format.flags & (FLOAT | SIGNED) != 0;
            one.format.format == LINEAR
                && known
                && one.format.flags & NOT_MIXABLE == 0
                && one.least <= rate
                && rate <= one.most
                && depth(&one.format) >= bits
                && one.format.channels >= channels
        })
        .max_by_key(|one| {
            let spare = one.format.channels - channels;
            (std::cmp::Reverse(spare), one.format.bits)
        })
        .map(|one| Description { rate, ..one.format })
}

/// Waits for a stream to have a format: it changes later, on a thread of the system.
fn settled(stream: ObjectId, wanted: Description) -> bool {
    let limit = Instant::now() + PATIENCE;
    loop {
        match get::<Description>(stream, at(PHYSICAL, GLOBAL)) {
            Ok(now) if now.rate == wanted.rate && now.bits == wanted.bits => return true,
            Ok(_) if Instant::now() < limit => std::thread::sleep(Duration::from_millis(10)),
            _ => return false,
        }
    }
}

/// A device in hog mode; it is left when this is dropped, with its format as it was.
struct Hogged {
    device: ObjectId,
    before: Vec<(ObjectId, Description)>,
}

impl Hogged {
    fn take(device: ObjectId) -> Result<Self, OutputError> {
        let own = std::process::id() as i32;
        let place = at(HOG, GLOBAL);
        match get::<i32>(device, place)? {
            -1 => {}
            owner if owner == own => {}
            _ => return Err(OutputError::DeviceBusy),
        }
        if get::<i32>(device, place)? != own {
            set(device, place, own)?;
            if get::<i32>(device, place)? != own {
                return Err(OutputError::DeviceBusy);
            }
        }
        Ok(Self {
            device,
            before: Vec::new(),
        })
    }

    /// Brings the streams to the format of the song. A device may be made of a stream
    /// of many channels or of many with one each.
    fn follow(&mut self, song: DeviceFormat) -> Result<(), OutputError> {
        let rejected = || OutputError::FormatRejected(song);
        let streams = list::<u32>(self.device, at(STREAMS, OUTPUT))?;
        let each = if streams.len() >= usize::from(song.channels) && streams.len() > 1 {
            1
        } else {
            u32::from(song.channels)
        };
        for stream in streams {
            let all = list::<Ranged>(stream, at(PHYSICALS, GLOBAL))?;
            let wanted = best(&all, song, each).ok_or_else(rejected)?;
            let now = get::<Description>(stream, at(PHYSICAL, GLOBAL))?;
            if now == wanted {
                continue;
            }
            self.before.push((stream, now));
            set(stream, at(PHYSICAL, GLOBAL), wanted)?;
            if !settled(stream, wanted) {
                return Err(rejected());
            }
        }
        let limit = Instant::now() + PATIENCE;
        while get::<f64>(self.device, at(RATE, GLOBAL))? != f64::from(song.sample_rate) {
            if Instant::now() >= limit {
                return Err(rejected());
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        Ok(())
    }
}

impl Drop for Hogged {
    fn drop(&mut self) {
        for (stream, format) in self.before.drain(..) {
            // Waited for, or it would happen under the next song.
            match set(stream, at(PHYSICAL, GLOBAL), format) {
                Ok(()) if settled(stream, format) => {}
                Ok(()) => tracing::info!("the format of the device is not back yet"),
                Err(error) => {
                    tracing::info!(%error, "the format of the device was not put back");
                }
            }
        }
        // Setting the property again, by its owner, leaves it.
        let own = std::process::id() as i32;
        if get::<i32>(self.device, at(HOG, GLOBAL)).is_ok_and(|owner| owner == own) {
            let _ = set(self.device, at(HOG, GLOBAL), -1i32);
        }
    }
}

/// What the callback works with. It is touched by the callback alone while it runs.
struct Player {
    feed: Feed,
    channels: usize,
    sound: Vec<u8>,
}

impl Player {
    /// Fills the buffers of the device, one for each of its streams.
    ///
    /// # Safety
    /// `out` is a list of valid buffers of floats.
    unsafe fn play(&mut self, out: *mut BufferList) {
        let count = unsafe { (*out).count } as usize;
        // SAFETY: the list holds `count` buffers one after the other.
        let first = unsafe { &raw mut (*out).first }.cast::<Buffer>();
        let buffers = unsafe { std::slice::from_raw_parts_mut(first, count) };
        let frames = buffers.first().map_or(0, |buffer| {
            buffer.bytes as usize / (buffer.channels.max(1) as usize * 4)
        });
        let width = self.channels * 4;
        if self.sound.len() < frames * width {
            self.sound.resize(frames * width, 0);
        }
        let sound = &mut self.sound[..frames * width];
        self.feed.pour(sound);
        let mut before = 0;
        for buffer in buffers {
            if buffer.data.is_null() {
                continue;
            }
            let own = buffer.channels.max(1) as usize;
            // SAFETY: the buffer is as long as it says.
            let to = unsafe {
                std::slice::from_raw_parts_mut(buffer.data.cast::<u8>(), buffer.bytes as usize)
            };
            to.fill(0);
            for (to, from) in to.chunks_exact_mut(own * 4).zip(sound.chunks_exact(width)) {
                let from = from.get(before * 4..).unwrap_or_default();
                let length = from.len().min(to.len());
                to[..length].copy_from_slice(&from[..length]);
            }
            before += own;
        }
    }
}

unsafe extern "C" fn callback(
    _device: ObjectId,
    _now: *const c_void,
    _input: *const BufferList,
    _input_time: *const c_void,
    output: *mut BufferList,
    _output_time: *const c_void,
    client: *mut c_void,
) -> OsStatus {
    if !output.is_null() && !client.is_null() {
        // SAFETY: `client` is the player given at creation, which lives until the
        // callback is destroyed.
        unsafe { (*client.cast::<Player>()).play(output) };
    }
    0
}

/// Opens the default or named device for this program alone.
pub fn open(
    request: &OpenRequest,
    packer: Box<dyn Packer>,
) -> Result<Box<dyn AudioSink>, OutputError> {
    let device = find(request.device.as_deref())?;
    let mut hogged = Hogged::take(device)?;
    hogged.follow(request.format)?;

    // What the callback is given: floats, unless a driver is very peculiar.
    let mut channels = 0;
    for stream in list::<u32>(device, at(STREAMS, OUTPUT))? {
        let format = get::<Description>(stream, at(VIRTUAL, GLOBAL))?;
        let floats = format.format == LINEAR && format.flags & FLOAT != 0 && format.bits == 32;
        if !floats || (format.flags & NOT_INTERLEAVED != 0 && format.channels > 1) {
            return Err(OutputError::FormatRejected(request.format));
        }
        channels += format.channels;
    }
    let source = DeviceFormat {
        sample_kind: request.samples,
        ..request.format
    };
    if channels < u32::from(source.channels) {
        return Err(OutputError::FormatRejected(request.format));
    }

    let least = request.buffer_frames.max(request.format.sample_rate / 50);
    let range = get::<Range>(device, at(code(b"fsz#"), GLOBAL)).unwrap_or(Range {
        least: 64.0,
        most: 4096.0,
    });
    let frames = f64::from(least).clamp(range.least, range.most.max(range.least));
    let _ = set(device, at(BUFFER_FRAMES, GLOBAL), frames as u32);
    let frames = get::<u32>(device, at(BUFFER_FRAMES, GLOBAL)).unwrap_or(least);

    let count = channels as usize;
    let volume = request.volume.clone();
    let most = frames as usize * 2;
    let feed = Feed::new(packer, source, Wire::F32, count, volume, most);
    let status = feed.status.clone();
    let player = Box::into_raw(Box::new(Player {
        feed,
        channels: count,
        sound: vec![0; most * count * 4],
    }));
    let mut id: ProcId = std::ptr::null_mut();
    // SAFETY: the player lives until `Running` is dropped, after the callback is gone.
    let made = unsafe { AudioDeviceCreateIOProcID(device, callback, player.cast(), &mut id) };
    let running = Running { device, id, player };
    checked("callback", made)?;
    // SAFETY: the callback was just made for this device.
    checked("start", unsafe { AudioDeviceStart(device, id) })?;

    // The bits of the converter, not those of the float that carries them.
    let physical = list::<u32>(device, at(STREAMS, OUTPUT))?
        .first()
        .and_then(|stream| get::<Description>(*stream, at(PHYSICAL, GLOBAL)).ok());
    let kind = match physical {
        Some(format) if format.flags & FLOAT != 0 => SampleKind::F32,
        Some(format) if format.bits <= 16 => SampleKind::S16,
        Some(format) if format.bits <= 24 => SampleKind::S24,
        _ => SampleKind::S32,
    };
    Ok(Box::new(CoreAudioSink {
        format: DeviceFormat::new(kind, request.format.sample_rate, channels as u8),
        exact: Wire::F32.holds(request.samples),
        frames,
        status,
        running,
        _hogged: hogged,
    }))
}

/// The callback, stopped and freed when this is dropped.
struct Running {
    device: ObjectId,
    id: ProcId,
    player: *mut Player,
}

impl Drop for Running {
    fn drop(&mut self) {
        // SAFETY: once the callback is destroyed nobody else has the player, which was
        // made from a box.
        unsafe {
            if !self.id.is_null() {
                AudioDeviceStop(self.device, self.id);
                AudioDeviceDestroyIOProcID(self.device, self.id);
            }
            drop(Box::from_raw(self.player));
        }
    }
}

pub struct CoreAudioSink {
    format: DeviceFormat,
    exact: bool,
    frames: u32,
    status: Arc<Status>,
    /// Goes before the device is given back: fields are dropped in order.
    running: Running,
    _hogged: Hogged,
}

// SAFETY: the pointers are only used to stop the callback, which Core Audio allows from
// any thread.
unsafe impl Send for CoreAudioSink {}

impl AudioSink for CoreAudioSink {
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
        self.frames as f32 / self.format.sample_rate.max(1) as f32 * 1000.0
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
            "coreaudio/hog {} Hz/{} ch/{:?}",
            self.format.sample_rate, self.format.channels, self.format.sample_kind
        )
    }

    fn last_error(&self) -> Option<String> {
        // A device that was unplugged just stops calling.
        let alive = get::<u32>(self.running.device, at(ALIVE, GLOBAL)).unwrap_or(0);
        (alive == 0).then(|| "the device was disconnected".to_string())
    }
}

impl Drop for CoreAudioSink {
    fn drop(&mut self) {
        if self.status.short.load(Ordering::Relaxed) {
            // The end of a song may still be on its way.
            let rest = f64::from(self.frames) * 2.0 / f64::from(self.format.sample_rate.max(1));
            std::thread::sleep(Duration::from_secs_f64(rest));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn offer(flags: u32, bits: u32, channels: u32, least: f64, most: f64) -> Ranged {
        Ranged {
            format: Description {
                rate: most,
                format: LINEAR,
                flags,
                channels,
                bits,
                ..Description::default()
            },
            least,
            most,
        }
    }

    #[test]
    fn the_format_has_the_rate_and_the_bits_of_the_song() {
        let all = [
            offer(SIGNED, 16, 2, 44_100.0, 44_100.0),
            offer(SIGNED, 24, 2, 44_100.0, 44_100.0),
            offer(SIGNED, 24, 8, 44_100.0, 44_100.0),
            offer(SIGNED, 16, 2, 96_000.0, 96_000.0),
            offer(SIGNED | NOT_MIXABLE, 24, 2, 96_000.0, 96_000.0),
            offer(FLOAT, 32, 2, 8_000.0, 48_000.0),
        ];
        let song = |kind, rate| DeviceFormat::new(kind, rate, 2);
        let found = best(&all[..3], song(SampleKind::S16, 44_100), 2).expect("format");
        assert_eq!((found.bits, found.channels), (24, 2));
        assert!(best(&all, song(SampleKind::S24, 96_000), 2).is_none());
        assert!(best(&all, song(SampleKind::S16, 96_000), 2).is_some());
        // A range takes the exact rate of the song.
        let found = best(&all, song(SampleKind::S24, 48_000), 2).expect("format");
        assert_eq!((found.rate, found.bits), (48_000.0, 32));
        assert!(best(&all, song(SampleKind::S24, 192_000), 2).is_none());
    }
}
