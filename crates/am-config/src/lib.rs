//! Application configuration.
//!
//! One rule governs this crate: **every user-visible knob is a typed value with a
//! documented default**, never a `toml::Value` looked up by string. Unknown keys in
//! the file are reported, not silently ignored, so a typo cannot turn into a
//! mysteriously ignored setting.
//!
//! The file is optional. A missing or corrupt file yields defaults plus a warning;
//! the app is always startable.

use std::path::{Path, PathBuf};

use am_core::effect::{Effect, SavedEffect};
use am_core::{AudioFormat, CoreError, SampleKind};
use serde::{Deserialize, Serialize};
use thiserror::Error;

/// Output path selection.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum OutputMode {
    /// Let the OS mixer convert. Works everywhere, never bit-perfect.
    #[default]
    Shared,
    /// Claim the device in exclusive mode and match its format per track.
    Exclusive,
}

impl OutputMode {
    pub const fn is_exclusive(self) -> bool {
        matches!(self, OutputMode::Exclusive)
    }
}

/// Playback behaviour that is mutually exclusive with bit-perfect output.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum PlaybackMode {
    /// Untouched sample path: no DSP, no volume, no crossfade.
    #[default]
    PureLossless,
    /// Transitions between tracks are computed and applied by the automix engine.
    Automix,
}

impl PlaybackMode {
    pub const fn is_pure(self) -> bool {
        matches!(self, PlaybackMode::PureLossless)
    }
}

/// Audio section.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct AudioConfig {
    pub output_mode: OutputMode,
    pub mode: PlaybackMode,
    /// Digital gain, applied only when it is not exactly 1.0.
    pub volume: f32,
    /// Amount changed by one scroll wheel notch or volume keyboard shortcut.
    pub volume_step: f32,
    /// Preferred device by stable name. `None` follows the OS default.
    pub device: Option<String>,
    /// Frames the decoder keeps ahead of the output thread.
    pub buffer_frames: u32,
    /// Allow formats different from the device's native one (forces conversion).
    pub allow_conversion: bool,
    /// Tolerate sealing the device when another app holds it.
    pub exclusive_fallback: bool,
    /// Preferred ceiling for source selection, lowest acceptable tier.
    pub minimum_tier: Option<String>,
    /// Resume playback of the queue on start.
    pub resume_last_queue: bool,
    /// Go on with similar songs when the queue ends.
    pub autoplay: bool,
    /// How one song gives way to the next. Like its length, written only when
    /// it is not the default, for the versions that do not know it.
    #[serde(skip_serializing_if = "Transition::is_default")]
    pub transition: Transition,
    /// Seconds two songs overlap when fading.
    #[serde(skip_serializing_if = "is_usual_fade")]
    pub fade_secs: f32,
    /// How long the passages of AutoMix are.
    #[serde(skip_serializing_if = "MixLength::is_default")]
    pub mix_length: MixLength,
    #[serde(skip_serializing_if = "is_off")]
    pub equalizer_on: bool,
    /// Decibels for each of its bands, from the lowest.
    #[serde(skip_serializing_if = "is_flat")]
    pub equalizer: [f32; 10],
    /// Every song as loud as the others.
    #[serde(skip_serializing_if = "is_off")]
    pub even_volume: bool,
    /// Gain before the equalizer, in dB.
    #[serde(skip_serializing_if = "is_zero")]
    pub preamp: f32,
    /// Lower the music as much as the equalizer raises it.
    #[serde(skip_serializing_if = "is_off")]
    pub preamp_fit: bool,
    /// The filters below are used instead of the bands.
    #[serde(skip_serializing_if = "is_off")]
    pub equalizer_expert: bool,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub equalizer_points: Vec<am_core::equalizer::Point>,
    /// Faster, slower or in a room.
    #[serde(skip_serializing_if = "Effect::is_plain")]
    pub effect: Effect,
    /// The ones the user saved.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub effects: Vec<SavedEffect>,
}

fn is_zero(value: &f32) -> bool {
    *value == 0.0
}

fn is_off(on: &bool) -> bool {
    !on
}

fn is_flat(gains: &[f32; 10]) -> bool {
    *gains == [0.0; 10]
}

/// Passage from a song to the next one.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Transition {
    /// One ends, then the other starts.
    #[default]
    None,
    /// The first fades away while the second fades in.
    Fade,
    /// The two are mixed on the beat when they can be, as a DJ would.
    AutoMix,
}

impl Transition {
    fn is_default(&self) -> bool {
        *self == Self::default()
    }
}

/// About ten seconds, twenty or thirty: it depends on the tempo of the songs.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum MixLength {
    Short,
    #[default]
    Medium,
    Long,
}

impl MixLength {
    fn is_default(&self) -> bool {
        *self == Self::default()
    }
}

const FADE_SECS: f32 = 6.0;

fn is_usual_fade(seconds: &f32) -> bool {
    *seconds == FADE_SECS
}

impl Default for AudioConfig {
    fn default() -> Self {
        Self {
            output_mode: OutputMode::Shared,
            mode: PlaybackMode::PureLossless,
            volume: 1.0,
            volume_step: 0.05,
            device: None,
            buffer_frames: 2048,
            allow_conversion: true,
            exclusive_fallback: true,
            minimum_tier: None,
            resume_last_queue: true,
            autoplay: true,
            transition: Transition::None,
            fade_secs: FADE_SECS,
            mix_length: MixLength::Medium,
            equalizer_on: false,
            equalizer: [0.0; 10],
            even_volume: false,
            preamp: 0.0,
            preamp_fit: false,
            equalizer_expert: false,
            equalizer_points: Vec::new(),
            effect: Effect::default(),
            effects: Vec::new(),
        }
    }
}

impl AudioConfig {
    /// Shortest and longest overlap of two songs, in seconds.
    pub const FADES: (f32, f32) = (1.0, 12.0);

    /// Clamps the buffer to a sane range and reports whether it changed.
    pub fn normalized(mut self) -> (Self, bool) {
        let before = (self.buffer_frames, self.volume_step, self.fade_secs);
        self.fade_secs = self.fade_secs.clamp(Self::FADES.0, Self::FADES.1);
        self.buffer_frames = self.buffer_frames.clamp(64, 65_536);
        self.volume_step = self.volume_step.clamp(0.01, 0.5);
        let changed = before != (self.buffer_frames, self.volume_step, self.fade_secs);
        (self, changed)
    }
}

/// Apple Music section.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct AppleMusicConfig {
    pub storefront: Option<String>,
    /// Language for catalog metadata (`l=` parameter).
    pub language: String,
    /// Download concurrency for parallel byte ranges.
    pub download_concurrency: u8,
    /// Refresh the developer token this many seconds before expiry.
    pub token_refresh_skew: u64,
    /// Prefer the highest advertised tier instead of a user ceiling.
    pub prefer_high_res: bool,
    /// Format songs are asked for in. Written only when it is not the default,
    /// so that versions without this setting can still read the file.
    #[serde(skip_serializing_if = "AudioFormat::is_default")]
    pub format: AudioFormat,
    /// Slow-connection mode: keep the downloaded segments of the current stream
    /// (clear fMP4) in RAM, so seeking backwards does not download them again.
    /// Off by default because it can use a lot of memory on long Hi-Res tracks.
    pub cache_track_in_ram: bool,
}

impl Default for AppleMusicConfig {
    fn default() -> Self {
        Self {
            storefront: None,
            language: "en-US".to_string(),
            download_concurrency: 4,
            token_refresh_skew: 600,
            prefer_high_res: true,
            format: AudioFormat::default(),
            cache_track_in_ram: false,
        }
    }
}

/// Automix section.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct AutomixConfig {
    pub enabled: bool,
    pub profile: String,
    /// Length of the overlap in seconds.
    pub crossfade_secs: f32,
    /// Follow the next track's tempo instead of stretching.
    pub beat_match: bool,
    /// Maximum tempo change accepted, as a fraction (0.06 = 6%).
    pub max_tempo_delta: f32,
    /// Only mix tracks whose keys are compatible.
    pub harmonic_only: bool,
    /// Analyse in the background as soon as a track is queued.
    pub prefetch_analysis: bool,
}

impl Default for AutomixConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            profile: "intelligent".to_string(),
            crossfade_secs: 6.0,
            beat_match: true,
            max_tempo_delta: 0.06,
            harmonic_only: false,
            prefetch_analysis: true,
        }
    }
}

impl AutomixConfig {
    pub fn crossfade_ms(&self) -> u64 {
        (self.crossfade_secs.clamp(0.0, 30.0) * 1000.0) as u64
    }
}

/// Library section.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct LibraryConfig {
    pub folders: Vec<PathBuf>,
    pub watch: bool,
    pub extensions: Vec<String>,
    /// Skip files smaller than this.
    pub min_file_bytes: u64,
    /// Preferred bit depth for imported PCM files.
    pub import_sample_kind: SampleKind,
}

impl Default for LibraryConfig {
    fn default() -> Self {
        Self {
            folders: Vec::new(),
            watch: false,
            extensions: vec![
                "flac".into(),
                "alac".into(),
                "m4a".into(),
                "mp3".into(),
                "aac".into(),
                "wav".into(),
                "aiff".into(),
                "ogg".into(),
                "opus".into(),
            ],
            min_file_bytes: 4096,
            import_sample_kind: SampleKind::S16,
        }
    }
}

/// Look of the large player opened from the cover.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum PlayerStyle {
    /// A panel on the right with the cover, the titles and the controls.
    #[default]
    Classic,
    /// The whole window: moving backdrop, clock, queue and large lyrics.
    Immersive,
}

impl PlayerStyle {
    fn is_default(&self) -> bool {
        *self == Self::default()
    }
}

/// Interface section.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct UiConfig {
    pub dark: bool,
    /// Follow the light or dark setting of the system, with `dark` as the last
    /// one seen. Written only when on, so that versions without this setting
    /// can still read the file.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub follow_system_theme: bool,
    /// Size of everything in the window, on top of the scale of the system.
    pub scale: f32,
    pub show_diagnostics: bool,
    /// Live playback statistics under the player.
    pub debug: bool,
    /// Column widths in the track list, persisted between runs.
    pub row_height: f32,
    /// Order chosen for each playlist, by playlist id, as `key:direction`.
    pub playlist_sort: std::collections::BTreeMap<String, String>,
    /// Look of the large player. Written only when it is not the default, so
    /// that versions without this setting can still read the file.
    #[serde(skip_serializing_if = "PlayerStyle::is_default")]
    pub player_style: PlayerStyle,
    /// Tag of the language chosen for the interface, Italian until then.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub language: Option<String>,
    /// The user chose local mode from onboarding instead of connecting an
    /// account. Written only when true so older configurations stay compact.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub skip_sign_in: bool,
    /// Animate timed lyric lines word by word when per-word timing is absent.
    pub line_synced_karaoke: bool,
    /// Font family chosen for the text, San Francisco until then.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub font: Option<String>,
    /// Font family chosen for the emoji, Apple's until then, if there.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub emoji: Option<String>,
}

impl Default for UiConfig {
    fn default() -> Self {
        Self {
            dark: false,
            follow_system_theme: false,
            scale: 1.0,
            show_diagnostics: false,
            debug: false,
            row_height: 36.0,
            playlist_sort: Default::default(),
            player_style: PlayerStyle::default(),
            language: None,
            skip_sign_in: false,
            line_synced_karaoke: true,
            font: None,
            emoji: None,
        }
    }
}

/// Whole configuration document.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Config {
    pub audio: AudioConfig,
    pub apple_music: AppleMusicConfig,
    pub automix: AutomixConfig,
    pub library: LibraryConfig,
    pub ui: UiConfig,
    /// Paths that were unknown in the loaded file.
    #[serde(skip)]
    pub warnings: Vec<String>,
}

/// Paths derived from the platform config directory.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Paths {
    pub config_file: PathBuf,
    pub data_dir: PathBuf,
    pub cache_dir: PathBuf,
    pub log_dir: PathBuf,
    pub artwork_cache: PathBuf,
    pub token_cache: PathBuf,
}

impl Paths {
    /// Resolves the platform paths, or falls back to a `.` directory when the
    /// platform has no config dir (rare) .
    pub fn resolve() -> Result<Self, ConfigError> {
        let dirs = directories::ProjectDirs::from("dev", "apple-music-rust", "AppleMusicRust")
            .ok_or(ConfigError::NoHome)?;
        let config_file = dirs.config_dir().join("config.toml");
        let data_dir = dirs.data_dir().to_path_buf();
        let cache_dir = dirs.cache_dir().to_path_buf();
        Ok(Self {
            log_dir: data_dir.join("logs"),
            artwork_cache: cache_dir.join("artwork"),
            token_cache: data_dir.join("tokens"),
            config_file,
            data_dir,
            cache_dir,
        })
    }

    /// Directory for persistent Apple Music offline downloads.
    ///
    /// This is a method rather than a new public field so existing `Paths`
    /// literals in embedders and tests remain source-compatible.
    pub fn downloads_dir(&self) -> PathBuf {
        self.data_dir.join("downloads")
    }

    /// Creates every directory the app writes to.
    pub fn ensure(&self) -> std::io::Result<()> {
        let downloads = self.downloads_dir();
        for d in [
            &self.data_dir,
            &self.cache_dir,
            &self.log_dir,
            &self.artwork_cache,
            &self.token_cache,
            &downloads,
        ] {
            std::fs::create_dir_all(d)?;
        }
        Ok(())
    }
}

#[derive(Debug, Error)]
pub enum ConfigError {
    #[error("cannot determine a config directory for this user")]
    NoHome,
    #[error("cannot read {path}: {source}")]
    Read {
        path: PathBuf,
        source: std::io::Error,
    },
    #[error("cannot parse {path}: {source}")]
    Parse {
        path: PathBuf,
        source: Box<toml::de::Error>,
    },
    #[error("cannot serialise {path}: {source}")]
    Serialize {
        path: PathBuf,
        source: toml::ser::Error,
    },
    #[error("cannot write {path}: {source}")]
    Write {
        path: PathBuf,
        source: std::io::Error,
    },
}

impl Config {
    /// Loads the document, or returns defaults plus a warning when it is absent.
    pub fn load(path: &Path) -> (Self, Vec<String>) {
        match std::fs::read_to_string(path) {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => (
                Self::default(),
                vec![format!("{} does not exist yet", path.display())],
            ),
            Err(e) => (
                Self::default(),
                vec![format!("cannot read {}: {e}", path.display())],
            ),
            Ok(text) => match toml::from_str::<Config>(&drop_legacy_apple_keys(&text)) {
                Ok(mut cfg) => {
                    let (audio, clamped) = cfg.audio.clone().normalized();
                    if clamped {
                        cfg.warnings.push("buffer_frames clamped".into());
                    }
                    cfg.audio = audio;
                    (cfg, Vec::new())
                }
                Err(e) => (
                    Self::default(),
                    vec![format!("invalid {}: {e}", path.display())],
                ),
            },
        }
    }

    /// Loads and reports hard errors (unlike [`Config::load`]).
    pub fn load_strict(path: &Path) -> Result<Self, ConfigError> {
        let text = std::fs::read_to_string(path).map_err(|source| ConfigError::Read {
            path: path.to_path_buf(),
            source,
        })?;
        let mut cfg: Config = toml::from_str(&drop_legacy_apple_keys(&text)).map_err(|source| {
            ConfigError::Parse {
                path: path.to_path_buf(),
                source: Box::new(source),
            }
        })?;
        cfg.audio = cfg.audio.normalized().0;
        Ok(cfg)
    }

    /// Serialises with a header banner and writes atomically.
    pub fn save(&self, path: &Path) -> Result<(), ConfigError> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).map_err(|source| ConfigError::Write {
                path: parent.to_path_buf(),
                source,
            })?;
        }
        let body = toml::to_string_pretty(self).map_err(|e| ConfigError::Serialize {
            path: path.to_path_buf(),
            source: e,
        })?;
        let text =
            format!("# apple-music-rust configuration\n# edits are picked up on restart\n\n{body}");
        let tmp = path.with_extension("toml.tmp");
        std::fs::write(&tmp, text).map_err(|source| ConfigError::Write {
            path: tmp.clone(),
            source,
        })?;
        std::fs::rename(&tmp, path).map_err(|source| ConfigError::Write {
            path: path.to_path_buf(),
            source,
        })
    }
}

/// Removes the old `apple_music.engine`, `key_source` and `wrapper_url` keys so an
/// existing configuration keeps loading after the native FairPlay rewrite.
fn drop_legacy_apple_keys(text: &str) -> String {
    text.lines()
        .filter(|line| {
            let trimmed = line.trim_start();
            match trimmed.split_once('=') {
                Some((key, _)) => !matches!(key.trim(), "engine" | "key_source" | "wrapper_url"),
                None => true,
            }
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// Validates that an exclusive-mode request can be honoured.
pub fn exclusive_possible(mode: OutputMode, device_supports: bool) -> bool {
    match mode {
        OutputMode::Shared => true,
        OutputMode::Exclusive => device_supports,
    }
}

/// Converts a sample kind to the `cpal` sample type name used in [`SampleKind`].
pub fn sample_kind_label(kind: SampleKind) -> &'static str {
    match kind {
        SampleKind::U8 => "u8",
        SampleKind::S16 => "i16",
        SampleKind::S24 => "i24",
        SampleKind::S32 => "i32",
        SampleKind::F32 => "f32",
        SampleKind::F64 => "f64",
    }
}

/// Rejects a storefront that is not two ascii letters.
pub fn validate_storefront(value: &str) -> Result<(), CoreError> {
    if value.len() == 2 && value.chars().all(|c| c.is_ascii_alphabetic()) {
        Ok(())
    } else {
        Err(CoreError::BadStorefront(value.to_string()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_are_sane() {
        let cfg = Config::default();
        assert!(!cfg.audio.clone().normalized().1);
        assert!(cfg.automix.enabled);
        assert_eq!(cfg.audio.output_mode, OutputMode::Shared);
        assert!(!cfg.apple_music.cache_track_in_ram);
        assert_eq!(cfg.audio.volume_step, 0.05);
    }

    #[test]
    fn downloads_are_kept_under_the_data_directory() {
        let paths = Paths {
            config_file: PathBuf::from("config.toml"),
            data_dir: PathBuf::from("data"),
            cache_dir: PathBuf::from("cache"),
            log_dir: PathBuf::from("logs"),
            artwork_cache: PathBuf::from("artwork"),
            token_cache: PathBuf::from("tokens"),
        };
        assert_eq!(paths.downloads_dir(), PathBuf::from("data/downloads"));
    }

    #[test]
    fn buffer_is_clamped_and_reported() {
        let mut cfg = Config::default();
        cfg.audio.buffer_frames = 10;
        let (fixed, changed) = cfg.audio.normalized();
        assert!(changed);
        assert_eq!(fixed.buffer_frames, 64);
    }

    #[test]
    fn unknown_keys_are_rejected_by_deny_unknown() {
        let err = toml::from_str::<Config>("[audio]\nbogus = 1\n");
        assert!(err.is_err());
    }

    #[test]
    fn round_trips_through_toml() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("config.toml");
        let mut cfg = Config::default();
        cfg.audio.mode = PlaybackMode::Automix;
        cfg.save(&path).expect("save");
        let loaded = Config::load_strict(&path).expect("load");
        assert_eq!(loaded.audio.mode, PlaybackMode::Automix);
    }

    #[test]
    fn missing_file_yields_defaults_and_warning() {
        let dir = tempfile::tempdir().expect("tempdir");
        let (cfg, warnings) = Config::load(&dir.path().join("nope.toml"));
        assert_eq!(cfg, Config::default());
        assert_eq!(warnings.len(), 1);
    }

    #[test]
    fn legacy_apple_keys_are_ignored() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("config.toml");
        std::fs::write(
            &path,
            "[apple_music]\nengine = \"legacy\"\nkey_source = \"legacy\"\nwrapper_url = \"http://x\"\nlanguage = \"it\"\n",
        )
        .expect("write");
        let cfg = Config::load_strict(&path).expect("legacy config loads");
        assert_eq!(cfg.apple_music.language, "it");
    }

    #[test]
    fn playlist_order_survives_a_restart() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("config.toml");
        let mut cfg = Config::default();
        for id in ["local-playlist:3", "p.AbC123", "pl.u-xy"] {
            cfg.ui.playlist_sort.insert(id.into(), "title:desc".into());
        }
        cfg.save(&path).expect("save");
        let read = Config::load_strict(&path).expect("load");
        assert_eq!(read.ui.playlist_sort, cfg.ui.playlist_sort);
    }

    #[test]
    fn storefront_validation() {
        assert!(validate_storefront("it").is_ok());
        assert!(validate_storefront("ita").is_err());
    }

    #[test]
    fn what_is_new_is_written_only_when_chosen() {
        let mut config = Config::default();
        let text = toml::to_string(&config).unwrap();
        assert!(!text.contains("player_style"));
        assert_eq!(toml::from_str::<Config>(&text).unwrap(), config);
        assert!(!text.contains("format =") && !text.contains("mix_length"));
        config.apple_music.format = AudioFormat::Dolby;
        config.ui.player_style = PlayerStyle::Immersive;
        config.audio.mix_length = MixLength::Short;
        let text = toml::to_string(&config).unwrap();
        assert!(text.contains("player_style = \"immersive\""));
        assert!(text.contains("mix_length = \"short\""));
        assert_eq!(toml::from_str::<Config>(&text).unwrap(), config);
    }
}
