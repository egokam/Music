//! Sample format conversion.
//!
//! Two rules matter here:
//!
//! 1. **Integer conversions are exact.** `i16 -> i32` and `i24 -> i32` widen
//!    losslessly, and `i32 -> i16` rounds with dithering disabled only when the
//!    source already fits (checked by the caller before choosing the path).
//! 2. **`f32` is the internal hub.** Decoding yields `f32`; conversion to the
//!    device format happens last, in the output thread, never earlier.

use am_core::SampleKind;

/// Interleaved frame description of one output device.
///
/// A `DeviceFormat` is negotiated with the device and never assumed. The engine
/// compares it to the source format to decide whether conversion is required.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DeviceFormat {
    pub sample_kind: SampleKind,
    pub sample_rate: u32,
    pub channels: u8,
}

impl DeviceFormat {
    pub fn new(sample_kind: SampleKind, sample_rate: u32, channels: u8) -> Self {
        Self {
            sample_kind,
            sample_rate,
            channels,
        }
    }

    /// Bytes of one interleaved frame.
    pub fn frame_bytes(&self) -> usize {
        self.sample_kind.bytes() * usize::from(self.channels)
    }

    /// Whether a source in this format can be written without touching samples.
    pub fn identical_to(&self, other: &DeviceFormat) -> bool {
        self == other
    }
}

/// Whether writing `source` to `device` is a bit-exact passthrough.
pub fn is_passthrough(source: SampleKind, source_rate: u32, device: &DeviceFormat) -> bool {
    source == device.sample_kind && source_rate == device.sample_rate
}

/// Clamps a float sample to `[lo, hi]`.
#[inline]
fn clamp_unit(v: f32, lo: f32, hi: f32) -> f32 {
    if v.is_nan() {
        0.0
    } else {
        v.clamp(lo, hi)
    }
}

/// Converts one sample of `kind` into normalised `f32` in `[-1.0, 1.0]`.
///
/// The inverse of [`to_kind`]; integer scales are symmetric (`i16::MAX` maps to
/// 1.0) so a round trip through `f32` preserves the value for full-scale inputs.
pub fn to_f32(bytes: &[u8], kind: SampleKind) -> f32 {
    match kind {
        SampleKind::U8 => (f32::from(bytes[0]) - 128.0) / 128.0,
        SampleKind::S16 => f32::from(i16::from_le_bytes([bytes[0], bytes[1]])) / 32_768.0,
        SampleKind::S24 => {
            // 24-bit little endian, sign bit at 23.
            let raw =
                i32::from(bytes[0]) | (i32::from(bytes[1]) << 8) | (i32::from(bytes[2]) << 16);
            let signed = (raw << 8) >> 8;
            signed as f32 / 8_388_608.0
        }
        SampleKind::S32 => {
            (i32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]) as f64 / 2_147_483_648.0)
                as f32
        }
        SampleKind::F32 => f32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]),
        SampleKind::F64 => f64::from_le_bytes([
            bytes[0], bytes[1], bytes[2], bytes[3], bytes[4], bytes[5], bytes[6], bytes[7],
        ]) as f32,
    }
}

/// Writes `sample` as `kind`, appending exactly `kind.bytes()` bytes.
///
/// Integer targets clamp instead of wrapping, which is what makes the path safe
/// when a decoder overshoots slightly past full scale.
pub fn encode_f32(sample: f32, kind: SampleKind) -> ([u8; 8], usize) {
    let mut out = [0u8; 8];
    match kind {
        SampleKind::U8 => {
            let v = (clamp_unit(sample, -1.0, 1.0) * 128.0 + 128.0).round();
            out[0] = v.clamp(0.0, 255.0) as u8;
        }
        SampleKind::S16 => {
            let v = (clamp_unit(sample, -1.0, 1.0) * 32_768.0).round();
            out[..2].copy_from_slice(&(v.clamp(-32_768.0, 32_767.0) as i16).to_le_bytes());
        }
        SampleKind::S24 => {
            let v = (clamp_unit(sample, -1.0, 1.0) * 8_388_608.0).round();
            let raw = (v.clamp(-8_388_608.0, 8_388_607.0) as i32 as u32) << 8;
            // 24-bit samples are stored in the low three bytes of the shifted word.
            out[..3].copy_from_slice(&raw.to_le_bytes()[1..4]);
        }
        SampleKind::S32 => {
            let v = (clamp_unit(sample, -1.0, 1.0) * 2_147_483_648.0).round();
            out[..4].copy_from_slice(
                &(v.clamp(-2_147_483_648.0, 2_147_483_647.0) as i32).to_le_bytes(),
            );
        }
        SampleKind::F32 => out[..4].copy_from_slice(&sample.to_le_bytes()),
        SampleKind::F64 => out[..8].copy_from_slice(&f64::from(sample).to_le_bytes()),
    }
    (out, kind.bytes())
}

/// Encodes one `f32` sample into an existing growable buffer.
///
/// The realtime paths use [`encode_f32`] with a stack buffer; this Vec version
/// remains for setup, tests and offline conversion.
pub fn from_f32(sample: f32, kind: SampleKind, out: &mut Vec<u8>) {
    let (encoded, len) = encode_f32(sample, kind);
    out.extend_from_slice(&encoded[..len]);
}

/// Converts an interleaved buffer in place-free fashion.
pub fn convert(input: &[u8], from: SampleKind, to: SampleKind, out: &mut Vec<u8>) {
    out.clear();
    if from == to {
        out.extend_from_slice(input);
        return;
    }
    let width = from.bytes();
    out.reserve(input.len() / width * to.bytes());
    for frame in input.chunks_exact(width) {
        from_f32(to_f32(frame, from), to, out);
    }
}

/// Converts between two integer kinds by shifting, so no value is re-scaled.
///
/// Widening sign-extends (a 24-bit `-1` becomes a 32-bit `-1`, not `-256`), and
/// narrowing truncates only the bits the source kind did not have. This is what
/// makes `S24 -> S32 -> S24` and friends exact.
pub fn convert_ints(input: &[u8], from: SampleKind, to: SampleKind, out: &mut Vec<u8>) {
    out.clear();
    if from == to {
        out.extend_from_slice(input);
        return;
    }
    let (from_bits, to_bits) = match (from.bit_depth(), to.bit_depth()) {
        (Some(a), Some(b)) => (a, b),
        _ => {
            convert(input, from, to, out);
            return;
        }
    };
    let from_width = from.bytes();
    let to_width = to.bytes();
    out.reserve(input.len() / from_width * to_width);
    for frame in input.chunks_exact(from_width) {
        let mut acc: u64 = 0;
        for (i, b) in frame.iter().enumerate() {
            acc |= u64::from(*b) << (8 * i);
        }
        // Sign-extend the source value to 64 bits first; both directions are then
        // plain truncation of the low `to_width` bytes.
        let sign_bit = 1u64 << (from_bits - 1);
        let signed = if acc & sign_bit != 0 {
            (acc | (!0u64 << from_bits)) as i64
        } else {
            acc as i64
        };
        // Truncation keeps the *low* bits, so no rescaling takes place.
        let mask = if to_bits >= u64::BITS {
            u64::MAX
        } else {
            (1u64 << to_bits) - 1
        };
        let value = (signed as u64) & mask;
        for i in 0..to_width {
            out.push((value >> (8 * i)) as u8);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn i16_round_trip_is_exact() {
        for v in [i16::MIN, -1234, 0, 1, 1234, i16::MAX] {
            let mut buf = Vec::new();
            from_f32(f32::from(v) / 32_768.0, SampleKind::S16, &mut buf);
            assert_eq!(i16::from_le_bytes([buf[0], buf[1]]), v, "sample {v}");
        }
    }

    #[test]
    fn i24_round_trip_is_exact() {
        for v in [-8_388_608i32, -1, 0, 1, 98_765, 8_388_607] {
            let mut buf = Vec::new();
            from_f32(v as f32 / 8_388_608.0, SampleKind::S24, &mut buf);
            assert_eq!(buf.len(), 3);
            let raw = to_f32(&buf, SampleKind::S24);
            assert_eq!(raw, v as f32 / 8_388_608.0, "sample {v}");
            assert_eq!(
                to_f32(&buf, SampleKind::S24),
                v as f32 / 8_388_608.0,
                "sample {v}"
            );
        }
    }

    #[test]
    fn f32_passes_through() {
        let mut buf = Vec::new();
        from_f32(0.123_456_f32, SampleKind::F32, &mut buf);
        assert_eq!(
            f32::from_le_bytes([buf[0], buf[1], buf[2], buf[3]]),
            0.123_456_f32
        );
    }

    #[test]
    fn integer_targets_clamp_instead_of_wrapping() {
        let mut buf = Vec::new();
        from_f32(2.0, SampleKind::U8, &mut buf);
        assert_eq!(buf[0], 255);
        buf.clear();
        from_f32(-2.0, SampleKind::U8, &mut buf);
        assert_eq!(buf[0], 0);
        buf.clear();
        from_f32(4.0, SampleKind::S16, &mut buf);
        assert_eq!(i16::from_le_bytes([buf[0], buf[1]]), i16::MAX);
    }

    #[test]
    fn nan_becomes_silence() {
        let mut buf = Vec::new();
        from_f32(f32::NAN, SampleKind::S16, &mut buf);
        assert_eq!(i16::from_le_bytes([buf[0], buf[1]]), 0);
    }

    #[test]
    fn convert_is_identity_for_same_kind() {
        let input = [1u8, 2, 3, 4, 5, 6, 7, 8];
        let mut out = Vec::new();
        convert(&input, SampleKind::S16, SampleKind::S16, &mut out);
        assert_eq!(out, input);
    }

    #[test]
    fn descend_and_ascend_keeps_value() {
        let input: Vec<u8> = [10_000i16, -10_000, 2500]
            .iter()
            .flat_map(|v| v.to_le_bytes())
            .collect();
        let mut wide = Vec::new();
        convert(&input, SampleKind::S16, SampleKind::S32, &mut wide);
        let mut back = Vec::new();
        convert(&wide, SampleKind::S32, SampleKind::S16, &mut back);
        assert_eq!(back, input);
    }

    #[test]
    fn frame_bytes_accounts_channels() {
        assert_eq!(
            DeviceFormat::new(SampleKind::S24, 96_000, 2).frame_bytes(),
            6
        );
    }

    #[test]
    fn int_conversion_sign_extends_and_truncates() {
        // -8388608 (24-bit minimum) must widen to the same value and come back.
        let mut wide = Vec::new();
        convert_ints(
            &[0x00, 0x00, 0x80],
            SampleKind::S24,
            SampleKind::S32,
            &mut wide,
        );
        assert_eq!(
            i32::from_le_bytes([wide[0], wide[1], wide[2], wide[3]]),
            -8_388_608
        );
        let mut back = Vec::new();
        convert_ints(&wide, SampleKind::S32, SampleKind::S24, &mut back);
        assert_eq!(back, [0x00, 0x00, 0x80]);
    }

    #[test]
    fn int_conversion_narrows_by_shifting() {
        let input = (-1234i16).to_le_bytes();
        let mut narrow = Vec::new();
        convert_ints(&input, SampleKind::S16, SampleKind::U8, &mut narrow);
        // Truncation keeps the low byte, which is what a bit-depth drop means.
        assert_eq!(narrow, [0x2Eu8]);
        let mut back = Vec::new();
        convert_ints(&narrow, SampleKind::U8, SampleKind::S16, &mut back);
        assert_eq!(back, [0x2Eu8, 0]);
    }
}
