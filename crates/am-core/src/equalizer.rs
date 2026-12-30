//! The filters of an equalizer, and the text files other programs write them
//! in: Equalizer APO, AutoEq, Peace, Room EQ Wizard.

use serde::{Deserialize, Serialize};

/// Most filters at once.
pub const MOST_POINTS: usize = 24;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum PointKind {
    #[default]
    Peak,
    LowShelf,
    HighShelf,
    /// Lets through what is below its frequency.
    LowPass,
    HighPass,
    Notch,
}

impl PointKind {
    pub const ALL: [Self; 6] = [
        Self::Peak,
        Self::LowShelf,
        Self::HighShelf,
        Self::LowPass,
        Self::HighPass,
        Self::Notch,
    ];

    /// Whether it raises or lowers by an amount of its own.
    pub fn has_gain(self) -> bool {
        matches!(self, Self::Peak | Self::LowShelf | Self::HighShelf)
    }
}

/// One filter.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Point {
    pub on: bool,
    pub kind: PointKind,
    /// In Hz.
    pub frequency: f32,
    /// In dB.
    pub gain: f32,
    /// How narrow it is.
    pub q: f32,
}

impl Default for Point {
    fn default() -> Self {
        Self {
            on: true,
            kind: PointKind::Peak,
            frequency: 1_000.0,
            gain: 0.0,
            q: 1.0,
        }
    }
}

impl Point {
    pub const FREQUENCIES: (f32, f32) = (20.0, 20_000.0);
    pub const GAIN: f32 = 24.0;
    pub const QS: (f32, f32) = (0.1, 20.0);

    /// Within what can be heard and computed.
    pub fn sane(self) -> Self {
        let within = |value: f32, (least, most): (f32, f32), usual: f32| {
            if value.is_finite() {
                value.clamp(least, most)
            } else {
                usual
            }
        };
        Self {
            frequency: within(self.frequency, Self::FREQUENCIES, 1_000.0),
            gain: within(self.gain, (-Self::GAIN, Self::GAIN), 0.0),
            q: within(self.q, Self::QS, 1.0),
            ..self
        }
    }
}

/// What a text says.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Profile {
    /// In dB.
    pub preamp: f32,
    pub points: Vec<Point>,
    /// Lines with something this equalizer does not do.
    pub skipped: usize,
}

impl Profile {
    /// Reads the lines `Preamp: -6 dB` and
    /// `Filter 1: ON PK Fc 105 Hz Gain 5.5 dB Q 0.71`.
    pub fn read(text: &str) -> Option<Self> {
        let mut profile = Self::default();
        let mut known = false;
        for line in text.lines() {
            let line = line.trim_start_matches('\u{feff}').trim();
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            let Some((name, rest)) = line.split_once(':') else {
                continue;
            };
            let name = name.trim().to_ascii_lowercase();
            if name == "preamp" {
                match rest.split_whitespace().next().and_then(number) {
                    Some(gain) => {
                        profile.preamp += gain;
                        known = true;
                    }
                    None => profile.skipped += 1,
                }
            } else if name.starts_with("filter") {
                let words: Vec<&str> = rest.split_whitespace().collect();
                if words.contains(&"None") {
                    continue;
                }
                match point(&words) {
                    Some(point) if profile.points.len() < MOST_POINTS => {
                        profile.points.push(point);
                        known = true;
                    }
                    _ => profile.skipped += 1,
                }
            } else {
                profile.skipped += 1;
            }
        }
        known.then_some(profile)
    }

    pub fn write(&self) -> String {
        let mut text = format!("Preamp: {:.1} dB\n", self.preamp);
        for (index, point) in self.points.iter().enumerate() {
            let state = if point.on { "ON" } else { "OFF" };
            let kind = match point.kind {
                PointKind::Peak => "PK",
                PointKind::LowShelf => "LSC",
                PointKind::HighShelf => "HSC",
                PointKind::LowPass => "LPQ",
                PointKind::HighPass => "HPQ",
                PointKind::Notch => "NO",
            };
            let gain = if point.kind.has_gain() {
                format!(" Gain {:.1} dB", point.gain)
            } else {
                String::new()
            };
            text += &format!(
                "Filter {}: {state} {kind} Fc {} Hz{gain} Q {:.3}\n",
                index + 1,
                point.frequency.round(),
                point.q,
            );
        }
        text
    }
}

/// With a comma or a point; the thousands of some programs have neither.
fn number(word: &str) -> Option<f32> {
    let value: f32 = word.replace(',', ".").parse().ok()?;
    value.is_finite().then_some(value)
}

fn point(words: &[&str]) -> Option<Point> {
    let on = match *words.first()? {
        word if word.eq_ignore_ascii_case("on") => true,
        word if word.eq_ignore_ascii_case("off") => false,
        _ => return None,
    };
    let name = words.get(1)?.to_ascii_uppercase();
    let kind = match name.as_str() {
        "PK" | "PEQ" | "MODAL" => PointKind::Peak,
        "LS" | "LSC" | "LSQ" => PointKind::LowShelf,
        "HS" | "HSC" | "HSQ" => PointKind::HighShelf,
        "LP" | "LPQ" => PointKind::LowPass,
        "HP" | "HPQ" => PointKind::HighPass,
        "NO" => PointKind::Notch,
        _ => return None,
    };
    let after = |name: &str| {
        let at = words.iter().position(|w| w.eq_ignore_ascii_case(name))?;
        words.get(at + 1).copied().and_then(number)
    };
    // As wide as so many octaves: BW Oct 1.0.
    let octaves = || {
        let at = words.iter().position(|w| w.eq_ignore_ascii_case("Oct"))?;
        let width = number(words.get(at + 1)?)?;
        (width > 0.0).then(|| 1.0 / (2.0 * (std::f32::consts::LN_2 / 2.0 * width).sinh()))
    };
    let usual = match kind {
        PointKind::Notch => 30.0,
        PointKind::Peak => 1.0,
        _ => std::f32::consts::FRAC_1_SQRT_2,
    };
    let point = Point {
        on,
        kind,
        frequency: after("Fc")?,
        gain: if kind.has_gain() { after("Gain")? } else { 0.0 },
        q: after("Q").or_else(octaves).unwrap_or(usual),
    };
    Some(point.sane())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_file_of_a_headphone_is_read_and_written() {
        let text = "\u{feff}# Headphone\r\nPreamp: -6,2 dB\r\n\
            Filter 1: ON LSC Fc 105 Hz Gain 5.5 dB Q 0.70\r\n\
            Filter 2: OFF PK Fc 2134 Hz Gain -3.1 dB Q 1.41\r\n\
            Filter 3: ON None\r\n\
            Filter 4: ON PK Fc 100 Hz Gain 1 dB BW Oct 1.0\r\n\
            Filter  5: ON HPQ Fc 5 Hz Q 0.7\r\n\
            Filter 6: ON IIR Order 2\r\n\
            Channel: L\r\n";
        let profile = Profile::read(text).expect("profile");
        assert_eq!((profile.preamp, profile.skipped), (-6.2, 2));
        assert_eq!(profile.points.len(), 4);
        assert_eq!(profile.points[0].kind, PointKind::LowShelf);
        assert!(!profile.points[1].on);
        assert_eq!(profile.points[1].gain, -3.1);
        assert!((profile.points[2].q - 1.414).abs() < 0.01);
        assert_eq!(profile.points[3].frequency, 20.0);

        let again = Profile::read(&profile.write()).expect("profile");
        assert_eq!(again.points[1], profile.points[1]);
        assert_eq!(again.points.len(), 4);
    }

    #[test]
    fn other_texts_are_not_an_equalizer() {
        for text in [
            "",
            "ciao",
            "Title: song\nArtist: x",
            "Filter 1: ON PK Fc x Hz",
        ] {
            assert_eq!(Profile::read(text), None, "{text}");
        }
        let far = Profile::read("Filter: ON PK Fc 1e9 Hz Gain 900 dB Q 0").expect("profile");
        let point = far.points[0];
        assert_eq!(
            (point.frequency, point.gain, point.q),
            (20_000.0, 24.0, 0.1)
        );
    }
}
