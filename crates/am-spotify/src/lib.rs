//! Spotify backend boundary around the pinned Mystify implementation.
//!
//! UI and catalog code should depend on this crate instead of importing
//! Mystify protocol types directly. Sign-in uses the explicit device
//! authorization flow. Playback follows Mystify's same-account saved-session
//! preference for PlayPlay licensing, with the approved device session as the
//! fallback when Spotify Desktop session material is unavailable.

use std::sync::{Arc, Mutex};
use std::time::Duration;

use am_audio::source::{FileTrackSource, TrackSource};
pub use mystify_core::SpotifyError;
use mystify_core::{ApiClient, AuthSession, Pathfinder, SpClient};

pub use mystify_core::catalog;
pub use mystify_core::login::{DeviceCode, DevicePoll, StoredSession};

#[derive(Clone, Debug, Default)]
pub struct AccountSummary {
    pub display_name: String,
    pub username: String,
    pub product: Option<String>,
    pub country: Option<String>,
    pub avatar: catalog::ImageSet,
}

/// Scopes requested by Mystify's current device-login flow.
pub const DEFAULT_SCOPES: &str = mystify_core::login::DEFAULT_SCOPES;

/// Begins Mystify's Spotify device authorization flow.
pub async fn start_sign_in() -> Result<DeviceCode, SpotifyError> {
    mystify_core::login::start_device_login(DEFAULT_SCOPES).await
}

/// Polls an outstanding device authorization request.
pub async fn poll_sign_in(device_code: &str) -> Result<DevicePoll, SpotifyError> {
    mystify_core::login::poll_device_token(device_code).await
}

/// Adds the account name when Spotify can provide it, then stores the approved
/// session using Mystify's platform-specific storage behavior.
pub async fn approve_session(mut session: StoredSession) -> Result<StoredSession, SpotifyError> {
    if session.username.as_deref().is_none_or(str::is_empty) {
        session.username = mystify_core::login::fetch_current_username(&session.access_token).await;
    }
    persist_session(&session)?;
    Ok(session)
}

/// Loads the saved explicit device-flow session, if there is one.
pub fn load_saved_session() -> Option<StoredSession> {
    mystify_core::login::load_stored_session()
}

/// Persists an approved device session using Mystify's platform-specific
/// storage behavior.
pub fn persist_session(session: &StoredSession) -> Result<(), SpotifyError> {
    mystify_core::login::save_stored_session(session)
}

/// Removes the persisted Mystify device-flow session.
pub fn sign_out() -> Result<(), SpotifyError> {
    mystify_core::login::logout()
}

/// Creates authenticated catalog and playback clients for one persisted
/// device-flow session. Refreshes and token rotation stay inside Mystify's
/// session implementation; it never reads Spotify Desktop's `dbrts` file.
#[derive(Clone)]
pub struct Backend {
    session: AuthSession,
}

impl Backend {
    pub fn from_session(session: StoredSession) -> Self {
        // Mystify prefers Spotify's own same-account desktop auth material for
        // PlayPlay licensing when it is available, and retains the approved
        // device-flow session as its automatic fallback. This is the same
        // selection policy used by Mystify's saved-session constructor.
        let username = session
            .username
            .as_deref()
            .filter(|username| !username.is_empty());
        let auth = AuthSession::saved()
            .filter(|saved| {
                saved
                    .username()
                    .as_deref()
                    .zip(username)
                    .is_some_and(|(saved, approved)| saved.eq_ignore_ascii_case(approved))
            })
            .unwrap_or_else(|| AuthSession::from_stored_session(session));
        Self { session: auth }
    }

    pub fn api(&self) -> ApiClient {
        ApiClient::from_session(&self.session)
    }

    pub fn pathfinder(&self) -> Pathfinder {
        Pathfinder::new(self.api())
    }

    pub fn playback(&self) -> SpClient {
        SpClient::new(self.api())
    }

    /// Loads the signed-in profile and the small account summary shown in Settings.
    pub async fn account_summary(&self) -> Result<AccountSummary, SpotifyError> {
        let api = self.api();
        let (profile, account) = tokio::join!(
            mystify_core::actions::load_profile(&api),
            mystify_core::actions::account_summary(&api),
        );
        let profile = profile?;
        let (product, country) = account.unwrap_or_default();
        Ok(AccountSummary {
            display_name: profile.display_name,
            username: profile.username,
            product: (!product.is_empty()).then_some(product),
            country: (!country.is_empty()).then_some(country),
            avatar: profile.avatar,
        })
    }

    /// Loads lyrics with Mystify's provider selection and alignment engine:
    /// Spotify's timed lyrics first, then its community-provider candidates.
    pub async fn lyrics(
        &self,
        track_uri: &str,
    ) -> Result<mystify_core::lyrics::Lyrics, SpotifyError> {
        mystify_core::lyrics::load_lyrics(&self.api(), track_uri).await
    }

    /// Resolves Mystify's Spotify stream into the app's existing decoder
    /// source while its audio bytes continue arriving in the background.
    pub async fn open_track_source(
        &self,
        track_uri: &str,
        duration: Option<Duration>,
    ) -> Result<Box<dyn TrackSource>, SpotifyError> {
        let playback = self.playback();
        let uri = track_uri.to_string();
        let (ready_tx, ready_rx) = tokio::sync::oneshot::channel();
        let ready_tx = Arc::new(Mutex::new(Some(ready_tx)));
        let callback_tx = ready_tx.clone();
        let task_tx = ready_tx;

        tokio::spawn(async move {
            let result = playback
                .stream_audio(&uri, None, move |_format, audio| {
                    if let Some(tx) = callback_tx.lock().unwrap_or_else(|e| e.into_inner()).take() {
                        let _ = tx.send(Ok(audio));
                    }
                })
                .await;
            if let Err(error) = result {
                if let Some(tx) = task_tx.lock().unwrap_or_else(|e| e.into_inner()).take() {
                    let _ = tx.send(Err(error));
                }
            }
        });

        let audio = ready_rx.await.map_err(|error| SpotifyError::Status {
            status: 0,
            body: format!("Spotify stream task stopped: {error}"),
        })??;
        let reader = mystify_audio::GrowingReader::new(&audio);
        let source =
            FileTrackSource::from_media_source(Box::new(reader), track_uri, None, duration)
                .map_err(|error| SpotifyError::Status {
                    status: 0,
                    body: format!("Spotify audio could not be decoded: {error}"),
                })?;
        Ok(Box::new(source))
    }
}
