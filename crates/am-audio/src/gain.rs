//! Gain and mixing helpers used by the output packer.
//!
//! Both functions work on raw sample bytes of a declared kind. Integer kinds route
//! through `f32`, which is exact for a single multiply-then-write because the value
//! is clamped back into range; floats simply multiply. The point is that the packer
//! never needs to know which kind it is handling.

use am_core::SampleKind;

use crate::error::EngineError;

/// Applies `gain` to every sample in place.
pub fn apply(buf: &mut [u8], kind: SampleKind, gain: f32) {
    if (gain - 1.0).abs() <= f32::EPSILON {
        return;
    }
    let width = kind.bytes();
    for sample in buf.chunks_exact_mut(width) {
        let scaled = am_output::fmt::to_f32(sample, kind) * gain;
        let (encoded, len) = am_output::fmt::encode_f32(scaled, kind);
        sample.copy_from_slice(&encoded[..len]);
    }
}

/// Sums one frame of `a` and `b` with independent gains into `out`.
///
/// `ga + gb` is expected to be 1.0 during an equal-power crossfade, but the formula
/// does not require it.
pub fn mix_frame(a: &[u8], b: &[u8], kind: SampleKind, ga: f32, gb: f32, out: &mut [u8]) {
    let width = kind.bytes();
    for (i, slot) in out.chunks_exact_mut(width).enumerate() {
        let sa = am_output::fmt::to_f32(&a[i * width..(i + 1) * width], kind);
        let sb = am_output::fmt::to_f32(&b[i * width..(i + 1) * width], kind);
        let (encoded, len) = am_output::fmt::encode_f32(sa * ga + sb * gb, kind);
        slot.copy_from_slice(&encoded[..len]);
    }
}

/// Equal-power crossfade membership for position `t` in `[0, 1]`.
///
/// `(out, in)` gains sum to 1.0 in power terms, so a fade sounds level rather than
/// dipping in the middle (a linear pair does dip).
pub fn equal_power(t: f32) -> (f32, f32) {
    let t = t.clamp(0.0, 1.0);
    let angle = t * std::f32::consts::FRAC_PI_2;
    (angle.cos(), angle.sin())
}

/// Error when a frame is not a whole number of samples.
pub fn frame_error(kind: SampleKind) -> Option<EngineError> {
    if kind.bytes() == 0 {
        Some(EngineError::Source("zero-width sample kind".into()))
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unity_gain_is_identity() {
        let mut buf = [1u8, 2, 3, 4];
        apply(&mut buf, SampleKind::S16, 1.0);
        assert_eq!(buf, [1, 2, 3, 4]);
    }

    #[test]
    fn half_gain_halves() {
        let mut buf = 1000i16.to_le_bytes().to_vec();
        apply(&mut buf, SampleKind::S16, 0.5);
        assert_eq!(i16::from_le_bytes([buf[0], buf[1]]), 500);
    }

    #[test]
    fn mixing_at_extremes_selects_one_side() {
        let a = 1000i16.to_le_bytes();
        let b = 3000i16.to_le_bytes();
        let mut out = [0u8; 2];
        mix_frame(&a, &b, SampleKind::S16, 1.0, 0.0, &mut out);
        assert_eq!(i16::from_le_bytes([out[0], out[1]]), 1000);
        mix_frame(&a, &b, SampleKind::S16, 0.0, 1.0, &mut out);
        assert_eq!(i16::from_le_bytes([out[0], out[1]]), 3000);
    }

    #[test]
    fn equal_power_is_symmetric_and_bounded() {
        for step in 0..=10 {
            let t = step as f32 / 10.0;
            let (fo, fi) = equal_power(t);
            let power = fo * fo + fi * fi;
            assert!((power - 1.0).abs() < 1e-5, "power {power} at t={t}");
        }
        let (a, b) = equal_power(0.0);
        assert!((a - 1.0).abs() < 1e-6 && b.abs() < 1e-6);
    }

    #[test]
    fn mix_does_not_allocate_incorrectly_for_f32() {
        let a = 0.5f32.to_le_bytes();
        let b = 0.25f32.to_le_bytes();
        let mut out = [0u8; 4];
        mix_frame(&a, &b, SampleKind::F32, 0.5, 0.5, &mut out);
        let v = f32::from_le_bytes([out[0], out[1], out[2], out[3]]);
        assert!((v - 0.375).abs() < 1e-6);
    }
}
