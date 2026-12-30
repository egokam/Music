//! Audio engine.
//!
//! Layering, from the bottom up:
//!
//! | Module | Role |
//! |---|---|
//! | [`ring`] | lock-free byte ring between decoder and output callback |
//! | [`source`] | decoders (today: files; Apple Music lives in `am-applemusic`) |
//! | [`gain`] | volume and crossfade arithmetic |
//! | [`tone`] | equalizer, even loudness and the rules of a song |
//! | [`levels`] | how loud each band is, for the interface |
//! | [`blend`] | the mix of two songs, made before it is heard |
//! | [`diagnostics`] | why a path is or is not bit-perfect |
//! | [`engine`] | decks, transport, control loop |
//!
//! The engine depends on `am-output` for the sink but not on any provider: a
//! decoded source is anything that implements [`source::TrackSource`].

pub mod blend;
pub mod diagnostics;
mod effect;
pub mod engine;
pub mod error;
pub mod gain;
pub mod levels;
mod limiter;
mod matched;
pub mod resample;
pub mod ring;
pub mod source;
pub mod tone;

pub use am_analysis::Shape;
pub use am_automix::{
    plan, Length as MixLength, Mix, Request as MixRequest, Score, Style as MixStyle,
};
pub use am_core::effect::Effect;
pub use blend::{blend, study, Blend, BlendRequest};
pub use diagnostics::{Limitation, PathReport};
pub use engine::{Engine, EngineConfig, Event, Transport};
pub use error::{EngineError, Result};
pub use source::TrackSource;
pub use tone::{Loudness, Ruled, Rules, Tone};

/// Parses a `mm:ss` or `h:mm:ss` timestamp into a duration.
pub fn parse_timestamp(text: &str) -> Option<std::time::Duration> {
    let mut total = 0u64;
    let mut parts = 0usize;
    for part in text.trim().split(':') {
        let value: u64 = part.trim().parse().ok()?;
        total = total.checked_mul(60)?.checked_add(value)?;
        parts += 1;
        if parts > 3 {
            return None;
        }
    }
    (parts > 0).then(|| std::time::Duration::from_secs(total))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[test]
    fn timestamps_parse_and_reject_garbage() {
        assert_eq!(parse_timestamp("90"), Some(Duration::from_secs(90)));
        assert_eq!(parse_timestamp("1:30"), Some(Duration::from_secs(90)));
        assert_eq!(parse_timestamp("1:02:03"), Some(Duration::from_secs(3723)));
        assert_eq!(parse_timestamp("abc"), None);
        assert_eq!(parse_timestamp("1:2:3:4"), None);
    }
}
