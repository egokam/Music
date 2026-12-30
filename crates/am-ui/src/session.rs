//! Persistent interface state, kept separate from Apple's credentials.
//!
//! The file is deliberately small and contains no tokens or cookies. It is
//! written atomically so a closing app cannot leave a half-written JSON file.

use std::path::{Path, PathBuf};

use am_audio::Transport;
use am_core::Track;
use serde::{Deserialize, Serialize};

use crate::{Repeat, Screen, StationPlayback};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SessionTransport {
    Idle,
    Playing,
    Paused,
    Ended,
}

impl From<Transport> for SessionTransport {
    fn from(transport: Transport) -> Self {
        match transport {
            Transport::Idle => Self::Idle,
            Transport::Playing => Self::Playing,
            Transport::Paused => Self::Paused,
            Transport::Ended => Self::Ended,
        }
    }
}

impl From<SessionTransport> for Transport {
    fn from(transport: SessionTransport) -> Self {
        match transport {
            SessionTransport::Idle => Self::Idle,
            SessionTransport::Playing => Self::Playing,
            SessionTransport::Paused => Self::Paused,
            SessionTransport::Ended => Self::Ended,
        }
    }
}

/// What the interface restores on the next start.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct SessionState {
    /// Logical client size, in the same units used by rust-glass `Options`.
    pub window_size: Option<(f32, f32)>,
    /// Last visible page, restored together with the player.
    pub screen: Screen,
    pub queue: Vec<Track>,
    pub queue_index: usize,
    pub current_track: Option<Track>,
    pub position_ms: u64,
    pub shuffle: bool,
    pub unshuffled: Option<Vec<Track>>,
    pub repeat: Repeat,
    pub transport: SessionTransport,
    /// Station continuation is restored with the queue, without credentials.
    pub(crate) station: Option<StationPlayback>,
    /// Album or playlist the queue was started from.
    pub queue_source: Option<String>,
    /// The songs added from this computer are not sent to the account.
    pub add_only_here: bool,
}

impl Default for SessionState {
    fn default() -> Self {
        Self {
            window_size: None,
            screen: Screen::Home,
            queue: Vec::new(),
            queue_index: 0,
            current_track: None,
            position_ms: 0,
            shuffle: false,
            unshuffled: None,
            repeat: Repeat::Off,
            transport: SessionTransport::Idle,
            station: None,
            queue_source: None,
            add_only_here: false,
        }
    }
}

impl SessionState {
    /// Repairs values that could come from an edited or older state file.
    pub fn normalized(mut self) -> Self {
        self.window_size = self.window_size.filter(|(width, height)| {
            width.is_finite()
                && height.is_finite()
                // Sizes below the UI minimum are usually a transient native
                // size, not a preference worth restoring.
                && (390.0..=16_384.0).contains(width)
                && (480.0..=16_384.0).contains(height)
        });
        self.queue_index = if self.queue.is_empty() {
            0
        } else {
            self.queue_index.min(self.queue.len() - 1)
        };
        self
    }
}

pub fn state_path(data_dir: &Path) -> PathBuf {
    data_dir.join("ui-state.json")
}

/// Loads the last interface state. A missing or damaged file never prevents
/// the application from starting.
pub fn load(data_dir: &Path) -> SessionState {
    let path = state_path(data_dir);
    match std::fs::read_to_string(&path) {
        Ok(text) => match serde_json::from_str::<SessionState>(&text) {
            Ok(state) => state.normalized(),
            Err(error) => {
                tracing::warn!(path = %path.display(), %error, "the UI state can't be read; using the defaults");
                SessionState::default()
            }
        },
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => SessionState::default(),
        Err(error) => {
            tracing::warn!(path = %path.display(), %error, "UI state unavailable; using the defaults");
            SessionState::default()
        }
    }
}

/// Saves the state without exposing it to a partially written file.
pub fn save(data_dir: &Path, state: &SessionState) -> Result<(), String> {
    let path = state_path(data_dir);
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|error| error.to_string())?;
    }
    let state = state.clone().normalized();
    let body = serde_json::to_vec_pretty(&state).map_err(|error| error.to_string())?;
    let temporary = path.with_extension("json.tmp");
    std::fs::write(&temporary, body).map_err(|error| error.to_string())?;
    std::fs::rename(&temporary, &path).map_err(|error| error.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn state_round_trips_and_repairs_the_queue_index() {
        let state = SessionState {
            window_size: Some((1200.0, 800.0)),
            screen: Screen::Playlist("p.1".into()),
            queue_index: 99,
            position_ms: 42_000,
            transport: SessionTransport::Paused,
            ..Default::default()
        };
        let encoded = serde_json::to_string(&state).expect("serialize");
        let decoded: SessionState = serde_json::from_str(&encoded).expect("deserialize");
        let decoded = decoded.normalized();
        assert_eq!(decoded.window_size, state.window_size);
        assert_eq!(decoded.screen, state.screen);
        assert_eq!(decoded.queue_index, 0);
        assert_eq!(decoded.position_ms, 42_000);
        assert_eq!(decoded.transport, SessionTransport::Paused);
    }

    #[test]
    fn invalid_window_dimensions_are_discarded() {
        let state = SessionState {
            window_size: Some((f32::NAN, 800.0)),
            ..Default::default()
        }
        .normalized();
        assert_eq!(state.window_size, None);
    }

    #[test]
    fn transient_tiny_window_dimensions_are_discarded() {
        let state = SessionState {
            window_size: Some((158.0, 26.0)),
            ..Default::default()
        }
        .normalized();
        assert_eq!(state.window_size, None);
    }

    #[test]
    fn old_state_defaults_the_screen_and_ignores_physical_size() {
        let decoded: SessionState = serde_json::from_str(
            r#"{"window_size":[800.0,600.0],"window_physical_size":[1600,1200]}"#,
        )
        .expect("old state");
        assert_eq!(decoded.window_size, Some((800.0, 600.0)));
        assert_eq!(decoded.screen, Screen::Home);
    }

    #[test]
    fn transport_conversion_preserves_paused_state() {
        assert_eq!(Transport::from(SessionTransport::Paused), Transport::Paused);
        assert_eq!(
            SessionTransport::from(Transport::Playing),
            SessionTransport::Playing
        );
    }
}
