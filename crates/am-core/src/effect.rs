//! Songs played faster or slower, as on a turntable, and the room around them:
//! what is known as "sped up", "slowed" and "reverb".

use serde::{Deserialize, Serialize};

/// What is done to every song, or to one of them.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Effect {
    /// 1 is the song as it is. The pitch follows it.
    pub speed: f32,
    /// From none, 0, to a cathedral, 1.
    pub reverb: f32,
}

impl Default for Effect {
    fn default() -> Self {
        Self::new(1.0, 0.0)
    }
}

impl Effect {
    pub const SPEEDS: (f32, f32) = (0.5, 1.5);

    pub const fn new(speed: f32, reverb: f32) -> Self {
        Self { speed, reverb }
    }

    /// Within what can be heard, whatever was read from a file.
    pub fn sane(self) -> Self {
        let within = |value: f32, (least, most): (f32, f32), usual: f32| {
            if value.is_finite() {
                value.clamp(least, most)
            } else {
                usual
            }
        };
        Self {
            speed: within(self.speed, Self::SPEEDS, 1.0),
            reverb: within(self.reverb, (0.0, 1.0), 0.0),
        }
    }

    pub fn is_plain(&self) -> bool {
        *self == Self::default()
    }
}

/// One of the user's own.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SavedEffect {
    pub name: String,
    #[serde(flatten)]
    pub effect: Effect,
}

/// How many of them are kept.
pub const MOST_EFFECTS: usize = 12;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_wrong_value_becomes_one_that_can_be_heard() {
        assert!(Effect::default().is_plain());
        assert_eq!(Effect::new(9.0, -1.0).sane(), Effect::new(1.5, 0.0));
        assert_eq!(
            Effect::new(f32::NAN, f32::INFINITY).sane(),
            Effect::default()
        );
        assert_eq!(Effect::new(0.86, 0.5).sane(), Effect::new(0.86, 0.5));
    }
}
