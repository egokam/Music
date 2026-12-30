//! How samples lie on the way to a device that is ours alone.
//!
//! A device takes few layouts, and a song of 16 bits often travels in 24 or 32. As
//! long as the layout has room for every bit, the value the converter receives is
//! the one in the file: the bits added below are zeros. Whole numbers are moved, not
//! computed, so nothing is ever rounded on this road.

use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use am_core::SampleKind;

use super::{DeviceFormat, Packer};

/// The layout of one sample.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Wire {
    pub bytes: usize,
    /// Bits that reach the converter.
    pub bits: u32,
    /// They are the highest ones of a larger container, instead of the lowest.
    pub high: bool,
    pub float: bool,
}

impl Wire {
    const fn whole(bytes: usize, bits: u32, high: bool) -> Self {
        Self {
            bytes,
            bits,
            high,
            float: false,
        }
    }

    pub const S16: Self = Self::whole(2, 16, false);
    /// 24 bits in three bytes.
    pub const S24_PACKED: Self = Self::whole(3, 24, false);
    /// 24 bits in the lowest part of four bytes.
    pub const S24_LOW: Self = Self::whole(4, 24, false);
    /// 24 bits in the highest part of four bytes.
    pub const S24_HIGH: Self = Self::whole(4, 24, true);
    pub const S32: Self = Self::whole(4, 32, false);
    /// Exact up to 24 bits.
    pub const F32: Self = Self {
        bytes: 4,
        bits: 24,
        high: false,
        float: true,
    };

    /// Whether every sample of `kind` arrives as it is.
    pub fn holds(&self, kind: SampleKind) -> bool {
        match kind.bit_depth() {
            Some(bits) => bits <= self.bits,
            None => self.float && kind == SampleKind::F32,
        }
    }

    /// The kind the device is said to receive.
    pub fn kind(&self) -> SampleKind {
        match self.bits {
            _ if self.float => SampleKind::F32,
            16 => SampleKind::S16,
            24 => SampleKind::S24,
            _ => SampleKind::S32,
        }
    }

    /// Writes one sample. At full volume a sample that fits is not touched.
    pub fn put(&self, from: &[u8], kind: SampleKind, volume: f32, to: &mut [u8]) {
        if volume >= 1.0 && self.holds(kind) {
            if kind == SampleKind::F32 {
                to.copy_from_slice(from);
                return;
            }
            // The bits of the sample at the top of 32, zeros below.
            let top = match kind {
                SampleKind::U8 => (i32::from(from[0]) - 128) << 24,
                SampleKind::S16 => i32::from_le_bytes([0, 0, from[0], from[1]]),
                SampleKind::S24 => i32::from_le_bytes([0, from[0], from[1], from[2]]),
                _ => i32::from_le_bytes([from[0], from[1], from[2], from[3]]),
            };
            if self.float {
                // Exact: a float holds 24 bits, and this only moves the point.
                let value = top as f32 / 2_147_483_648.0;
                to.copy_from_slice(&value.to_le_bytes());
            } else {
                self.put_whole(top >> (32 - self.bits), to);
            }
            return;
        }
        let value = match kind {
            SampleKind::S32 => {
                f64::from(i32::from_le_bytes([from[0], from[1], from[2], from[3]]))
                    / 2_147_483_648.0
            }
            _ => f64::from(super::fmt::to_f32(from, kind)),
        } * f64::from(volume.clamp(0.0, 1.0));
        let value = if value.is_nan() {
            0.0
        } else {
            value.clamp(-1.0, 1.0)
        };
        if self.float {
            to.copy_from_slice(&(value as f32).to_le_bytes());
        } else {
            let whole = f64::from(1u32 << (self.bits - 1));
            let value = (value * whole).round().clamp(-whole, whole - 1.0);
            self.put_whole(value as i32, to);
        }
    }

    fn put_whole(&self, value: i32, to: &mut [u8]) {
        let place = if self.high {
            value << (self.bytes as u32 * 8 - self.bits)
        } else {
            value
        };
        to.copy_from_slice(&place.to_le_bytes()[..self.bytes]);
    }
}

/// What the thread of the device and its owner tell each other.
#[derive(Debug, Default)]
pub struct Status {
    pub stop: AtomicBool,
    pub running: AtomicBool,
    /// The song had less than what was asked the last time: it may be over.
    pub short: AtomicBool,
    pub written: AtomicU64,
    pub underruns: AtomicU64,
    error: Mutex<Option<String>>,
}

impl Status {
    pub fn fail(&self, error: impl ToString) {
        *self.error.lock().unwrap_or_else(|p| p.into_inner()) = Some(error.to_string());
    }

    pub fn error(&self) -> Option<String> {
        self.error.lock().unwrap_or_else(|p| p.into_inner()).clone()
    }
}

/// Brings the samples of the engine to the buffer of the device.
pub struct Feed {
    packer: Box<dyn Packer>,
    /// The samples of the song.
    source: DeviceFormat,
    wire: Wire,
    /// Channels of the device: the ones the song doesn't have stay silent, and a
    /// song of one goes to the first two.
    channels: usize,
    volume: Arc<AtomicU32>,
    pub status: Arc<Status>,
    sound: Vec<u8>,
}

impl Feed {
    pub fn new(
        packer: Box<dyn Packer>,
        source: DeviceFormat,
        wire: Wire,
        channels: usize,
        volume: Arc<AtomicU32>,
        most: usize,
    ) -> Self {
        Self {
            packer,
            source,
            wire,
            channels,
            volume,
            status: Arc::default(),
            sound: vec![0; most * source.frame_bytes()],
        }
    }

    /// Fills all of `out` with whole frames. What the song doesn't have is silence, so
    /// the device never stops.
    pub fn pour(&mut self, out: &mut [u8]) {
        let frame = self.wire.bytes * self.channels;
        let frames = out.len() / frame.max(1);
        out.fill(0);
        if !self.status.running.load(Ordering::Acquire) {
            return;
        }
        let from = self.source.frame_bytes();
        if self.sound.len() < frames * from {
            self.sound.resize(frames * from, 0);
        }
        let got = self.packer.fill(&mut self.sound[..frames * from], frames);
        let volume = f32::from_bits(self.volume.load(Ordering::Relaxed));
        let own = usize::from(self.source.channels);
        let kind = self.source.sample_kind;
        let used = if own == 1 { 2 } else { own }.min(self.channels);
        let pairs = self
            .sound
            .chunks_exact(from)
            .zip(out.chunks_exact_mut(frame));
        for (sound, out) in pairs.take(got) {
            for (channel, out) in out.chunks_exact_mut(self.wire.bytes).take(used).enumerate() {
                let at = channel.min(own - 1) * kind.bytes();
                let sample = &sound[at..at + kind.bytes()];
                self.wire.put(sample, kind, volume, out);
            }
        }
        self.status.short.store(got < frames, Ordering::Relaxed);
        self.status.written.fetch_add(got as u64, Ordering::Relaxed);
        let missing = (frames - got.min(frames)) as u64;
        self.status.underruns.fetch_add(missing, Ordering::Relaxed);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const WIRES: [Wire; 6] = [
        Wire::S16,
        Wire::S24_PACKED,
        Wire::S24_LOW,
        Wire::S24_HIGH,
        Wire::S32,
        Wire::F32,
    ];

    /// The sample as the converter reads it, at the top of 32 bits.
    fn read(wire: Wire, bytes: &[u8]) -> i32 {
        let mut whole = [0; 4];
        whole[..bytes.len()].copy_from_slice(bytes);
        if wire.float {
            // As Core Audio does for a device of 24 bits.
            return ((f64::from(f32::from_le_bytes(whole)) * 8_388_608.0) as i32) << 8;
        }
        let value = i32::from_le_bytes(whole);
        if wire.high {
            value
        } else {
            value << (32 - wire.bits)
        }
    }

    #[test]
    fn every_value_arrives_as_it_is() {
        for wire in WIRES {
            for value in i16::MIN..=i16::MAX {
                let mut out = vec![0; wire.bytes];
                wire.put(&value.to_le_bytes(), SampleKind::S16, 1.0, &mut out);
                assert_eq!(read(wire, &out), i32::from(value) << 16, "{wire:?}");
            }
        }
        for wire in WIRES.into_iter().filter(|wire| wire.bits >= 24) {
            for value in (-8_388_608i32..=8_388_607)
                .step_by(7)
                .chain([-1, 8_388_607])
            {
                let mut out = vec![0; wire.bytes];
                wire.put(&value.to_le_bytes()[..3], SampleKind::S24, 1.0, &mut out);
                assert_eq!(read(wire, &out), value << 8, "{wire:?}");
            }
        }
        for value in [i32::MIN, i32::MIN + 1, -1, 1, 1_234_567_891, i32::MAX] {
            let mut out = [0; 4];
            Wire::S32.put(&value.to_le_bytes(), SampleKind::S32, 1.0, &mut out);
            assert_eq!(i32::from_le_bytes(out), value);
        }
    }

    #[test]
    fn only_a_layout_with_room_is_exact() {
        assert!(!Wire::S16.holds(SampleKind::S24));
        assert!(Wire::S32.holds(SampleKind::S24));
        assert!(!Wire::F32.holds(SampleKind::S32));
        assert!(!Wire::S32.holds(SampleKind::F32));
        assert!(Wire::F32.holds(SampleKind::F32));
    }

    #[test]
    fn the_volume_only_lowers() {
        for wire in WIRES {
            let mut out = vec![0; wire.bytes];
            wire.put(&16_000i16.to_le_bytes(), SampleKind::S16, 0.5, &mut out);
            assert_eq!(read(wire, &out), 8_000 << 16, "{wire:?}");
            wire.put(&i16::MIN.to_le_bytes(), SampleKind::S16, 4.0, &mut out);
            assert_eq!(read(wire, &out), i32::MIN, "{wire:?}");
        }
    }

    #[test]
    fn one_channel_goes_to_the_first_two_and_the_others_are_silent() {
        let song = |out: &mut [u8], _frames: usize| {
            out[..2].copy_from_slice(&7i16.to_le_bytes());
            1
        };
        let source = DeviceFormat::new(SampleKind::S16, 44_100, 1);
        let full = Arc::new(AtomicU32::new(1.0f32.to_bits()));
        let mut feed = Feed::new(Box::new(song), source, Wire::S16, 4, full, 2);
        let mut out = [9u8; 16];
        feed.pour(&mut out);
        assert_eq!(out, [0; 16], "nothing before the start");
        feed.status.running.store(true, Ordering::Release);
        feed.pour(&mut out);
        assert_eq!(out, [7, 0, 7, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0]);
        assert!(feed.status.short.load(Ordering::Relaxed));
        assert_eq!(feed.status.underruns.load(Ordering::Relaxed), 1);
    }
}
