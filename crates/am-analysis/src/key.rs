//! Musical key, with the Camelot correspondence the automix uses.
//!
//! Keys are detected with a chroma vector folded from an FFT and correlated against
//! the Krumhansl–Kessler profiles. The Camelot code is what harmonic mixing actually
//! needs: two tracks mix when their codes are equal, +/-1 on the wheel, or equal
//! number on the opposite letter.

use serde::{Deserialize, Serialize};

/// The twelve pitch classes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum PitchClass {
    C,
    CSharp,
    D,
    DSharp,
    E,
    F,
    FSharp,
    G,
    GSharp,
    A,
    ASharp,
    B,
}

impl PitchClass {
    pub const ALL: [PitchClass; 12] = [
        PitchClass::C,
        PitchClass::CSharp,
        PitchClass::D,
        PitchClass::DSharp,
        PitchClass::E,
        PitchClass::F,
        PitchClass::FSharp,
        PitchClass::G,
        PitchClass::GSharp,
        PitchClass::A,
        PitchClass::ASharp,
        PitchClass::B,
    ];

    pub fn from_index(i: usize) -> Self {
        Self::ALL[i % 12]
    }

    pub fn index(self) -> usize {
        Self::ALL.iter().position(|p| *p == self).unwrap_or(0)
    }

    pub fn name(self) -> &'static str {
        match self {
            PitchClass::C => "C",
            PitchClass::CSharp => "C#",
            PitchClass::D => "D",
            PitchClass::DSharp => "D#",
            PitchClass::E => "E",
            PitchClass::F => "F",
            PitchClass::FSharp => "F#",
            PitchClass::G => "G",
            PitchClass::GSharp => "G#",
            PitchClass::A => "A",
            PitchClass::ASharp => "A#",
            PitchClass::B => "B",
        }
    }
}

/// Major or minor.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Mode {
    Major,
    Minor,
}

impl Mode {
    pub fn label(self) -> &'static str {
        match self {
            Mode::Major => "maj",
            Mode::Minor => "min",
        }
    }
}

/// A detected key.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct Key {
    pub pitch: PitchClass,
    pub mode: Mode,
    /// Detection confidence in `[0, 1]`, from the profile correlation.
    pub confidence: f32,
}

impl Key {
    pub fn new(pitch: PitchClass, mode: Mode, confidence: f32) -> Self {
        Self {
            pitch,
            mode,
            confidence: confidence.clamp(0.0, 1.0),
        }
    }

    pub fn name(&self) -> String {
        format!("{}{}", self.pitch.name(), self.mode.label())
    }

    /// Camelot code (`8A` = A minor, `8B` = C major), the DJ mixing notation.
    pub fn camelot(&self) -> String {
        // Indexed by pitch class: 1A = G# minor … 8A = A minor … 12A = C# minor.
        const MINOR: [u8; 12] = [5, 12, 7, 2, 9, 4, 11, 6, 1, 8, 3, 10];
        // Majors sit on their relative minor's number, one letter over.
        const MAJOR: [u8; 12] = [8, 3, 10, 5, 12, 7, 2, 9, 4, 11, 6, 1];
        let i = self.pitch.index();
        match self.mode {
            Mode::Minor => format!("{}A", MINOR[i]),
            Mode::Major => format!("{}B", MAJOR[i]),
        }
    }

    /// Harmonic distance: 0 equal, 1 compatible, 2 distant.
    pub fn distance(&self, other: &Key) -> u8 {
        let (a, b) = (self.camelot(), other.camelot());
        if a == b {
            return 0;
        }
        let number = |code: &str| code[..code.len() - 1].parse::<i32>().unwrap_or(0);
        let letter = |code: &str| code.chars().last().unwrap_or('A');
        let (na, nb) = (number(&a), number(&b));
        if letter(&a) == letter(&b)
            && ((na - nb).rem_euclid(12) == 1 || (nb - na).rem_euclid(12) == 1)
        {
            return 1;
        }
        if na == nb {
            return 1;
        }
        2
    }
}

/// Krumhansl–Kessler major profile.
pub const MAJOR_PROFILE: [f32; 12] = [
    6.35, 2.23, 3.48, 2.33, 4.38, 4.09, 2.52, 5.19, 2.39, 3.66, 2.29, 2.88,
];

/// Krumhansl–Kessler minor profile.
pub const MINOR_PROFILE: [f32; 12] = [
    6.33, 2.68, 3.52, 5.38, 2.60, 3.53, 2.54, 4.75, 3.98, 2.69, 3.34, 3.17,
];

/// Normalised Pearson correlation between a chroma vector and a profile rotated to
/// the given tonic.
pub fn profile_correlation(chroma: &[f32; 12], profile: &[f32; 12], tonic: usize) -> f32 {
    let n = chroma.len() as f32;
    let mean_c: f32 = chroma.iter().sum::<f32>() / n;
    let mean_p: f32 = profile.iter().sum::<f32>() / n;
    let mut num = 0.0;
    let mut den_c = 0.0;
    let mut den_p = 0.0;
    for i in 0..12 {
        let c = chroma[i] - mean_c;
        let p = profile[(i + 12 - tonic) % 12] - mean_p;
        num += c * p;
        den_c += c * c;
        den_p += p * p;
    }
    if den_c <= f32::EPSILON || den_p <= f32::EPSILON {
        return 0.0;
    }
    num / (den_c.sqrt() * den_p.sqrt())
}

/// Estimates the key from a 12-bin chroma vector.
pub fn estimate(chroma: &[f32; 12]) -> Key {
    let mut best = Key::new(PitchClass::C, Mode::Major, 0.0);
    for tonic in 0..12 {
        for (mode, profile) in [(Mode::Major, &MAJOR_PROFILE), (Mode::Minor, &MINOR_PROFILE)] {
            let score = profile_correlation(chroma, profile, tonic);
            if score > best.confidence {
                best = Key::new(PitchClass::from_index(tonic), mode, score);
            }
        }
    }
    best
}

/// Folds FFT magnitudes into a chroma vector.
///
/// `bin_hz` is the frequency width of one bin; magnitudes below 60 Hz and above
/// 2 kHz are ignored because bass fundamentals and cymbal wash blur pitch class.
pub fn chroma_from_spectrum(magnitudes: &[f32], bin_hz: f32) -> [f32; 12] {
    let mut chroma = [0f32; 12];
    for (bin, magnitude) in magnitudes.iter().enumerate().skip(1) {
        let hz = bin as f32 * bin_hz;
        if !(60.0..=2_000.0).contains(&hz) {
            continue;
        }
        let midi = 69.0 + 12.0 * (hz / 440.0).log2();
        let class = (midi.round() as i32).rem_euclid(12) as usize;
        chroma[class] += magnitude * magnitude;
    }
    let sum: f32 = chroma.iter().sum();
    if sum > 0.0 {
        for v in &mut chroma {
            *v /= sum;
        }
    }
    chroma
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn camelot_codes_are_known() {
        assert_eq!(Key::new(PitchClass::A, Mode::Minor, 1.0).camelot(), "8A");
        assert_eq!(Key::new(PitchClass::E, Mode::Minor, 1.0).camelot(), "9A");
        assert_eq!(Key::new(PitchClass::C, Mode::Major, 1.0).camelot(), "8B");
        assert_eq!(Key::new(PitchClass::G, Mode::Major, 1.0).camelot(), "9B");
    }

    #[test]
    fn identical_keys_are_distance_zero() {
        let a = Key::new(PitchClass::A, Mode::Minor, 1.0);
        assert_eq!(a.distance(&a), 0);
    }

    #[test]
    fn neighbouring_wheel_is_distance_one() {
        let a = Key::new(PitchClass::A, Mode::Minor, 1.0);
        let e = Key::new(PitchClass::E, Mode::Minor, 1.0);
        assert_eq!(a.distance(&e), 1);
        // Relative major of A minor is C major: same number, other letter.
        let c = Key::new(PitchClass::C, Mode::Major, 1.0);
        assert_eq!(a.distance(&c), 1);
    }

    #[test]
    fn tritone_is_distance_two() {
        let a = Key::new(PitchClass::A, Mode::Minor, 1.0);
        let ds = Key::new(PitchClass::DSharp, Mode::Minor, 1.0);
        assert_eq!(a.distance(&ds), 2);
        // Adjacent on the wheel is compatible, not distant.
        let d = Key::new(PitchClass::D, Mode::Minor, 1.0);
        assert_eq!(a.distance(&d), 1);
    }

    #[test]
    fn profile_correlation_is_maximal_on_the_tonic() {
        let mut chroma = [0f32; 12];
        // A strong C major triad.
        for class in [0usize, 4, 7] {
            chroma[class] = 1.0;
        }
        let on_c = profile_correlation(&chroma, &MAJOR_PROFILE, 0);
        let on_f = profile_correlation(&chroma, &MAJOR_PROFILE, 5);
        assert!(on_c > on_f, "{on_c} vs {on_f}");
    }

    #[test]
    fn estimate_finds_c_major_from_a_triad() {
        let mut chroma = [0f32; 12];
        for class in [0usize, 4, 7] {
            chroma[class] = 1.0;
        }
        let key = estimate(&chroma);
        assert_eq!(key.pitch, PitchClass::C);
        assert_eq!(key.mode, Mode::Major);
    }

    #[test]
    fn chroma_folds_a_440hz_tone_to_a() {
        let bin_hz: f32 = 48_000.0 / 4096.0;
        let mut mags = vec![0f32; 4096];
        let bin = (440.0 / bin_hz).round() as usize;
        mags[bin] = 10.0;
        let chroma = chroma_from_spectrum(&mags, bin_hz);
        let strongest = chroma
            .iter()
            .enumerate()
            .max_by(|a, b| a.1.partial_cmp(b.1).unwrap())
            .unwrap()
            .0;
        assert_eq!(PitchClass::from_index(strongest), PitchClass::A);
    }

    #[test]
    fn silence_has_no_confident_key() {
        let key = estimate(&[0.0; 12]);
        assert_eq!(key.confidence, 0.0);
    }
}
