//! A host-facing wrapper over Sonora's YouTube guest provider and playback engine.
//!
//! Catalog requests return Sonora music models. Playback uses the provider's existing
//! `PlaybackFactory` contract, so an app can consume the same player and events that Sonora does.
//! Hosts that need proof-of-origin tokens can supply a browser-backed `TokenSource`.

use std::sync::Arc;
use std::time::Duration;

use anyhow::Result;
use async_trait::async_trait;
use music::{
    MusicApi, MusicProvider, PlaybackConfig, PlaybackEvents, Player, ProviderSession, SignIn,
    Tuning,
};
use sound::audio::Meter;
use sound::equalizer::{Curve, EqualizerWriter};
use sound::spectrum::Analyzer;
use tokio::task::JoinHandle;
use youtube::YouTubeProvider;

/// Anonymous YouTube Music session with a small API suitable for a host app.
pub struct GuestEngine {
    // Retain the provider for its account lifecycle and the session's remote worker.
    provider: YouTubeProvider,
    session: ProviderSession,
}

impl GuestEngine {
    /// Starts a guest session using the same provider/session flow as Sonora.
    ///
    /// Data and cache are stored in an application-specific directory named
    /// `sonora-yt-guest-engine` under the platform's normal per-user folders.
    pub async fn new() -> Result<Self> {
        let data = dirs::data_local_dir()
            .ok_or_else(|| anyhow::anyhow!("cannot find a private data directory"))?
            .join("sonora-yt-guest-engine");
        let cache = dirs::cache_dir()
            .unwrap_or_else(std::env::temp_dir)
            .join("sonora-yt-guest-engine");
        Self::with_storage(data, cache).await
    }

    /// Starts a guest session using host-selected data and cache directories.
    ///
    /// The YouTube account directory must be under `dirs::data_local_dir()` because the shared
    /// credentials writer restricts persistent credentials to that private platform directory.
    pub async fn with_storage(
        data_dir: impl Into<std::path::PathBuf>,
        cache_dir: impl Into<std::path::PathBuf>,
    ) -> Result<Self> {
        let data_dir = data_dir.into();
        let cache_dir = cache_dir.into();
        let provider = YouTubeProvider::with_storage(
            data_dir.join("accounts/youtube"),
            cache_dir.join("youtube"),
        );
        let (_sender, receiver) = tokio::sync::mpsc::unbounded_channel();
        let session = provider
            .sign_in(SignIn::Anonymous, Arc::new(|_| {}), receiver)
            .await?;
        Ok(Self { provider, session })
    }

    /// Searches the public YouTube Music catalog and returns Sonora's normalized track entries.
    pub async fn search(&self, query: &str) -> Result<Vec<music::Track>> {
        self.session.api.search(query).await
    }

    /// The provider API for album, artist, playlist, radio, and feature requests.
    pub fn api(&self) -> Arc<dyn MusicApi> {
        self.session.api.clone()
    }

    /// Starts a playback instance and returns its controls and event stream.
    pub fn start_playback(
        &self,
        config: PlaybackConfig,
    ) -> (Box<dyn Player>, Box<dyn PlaybackEvents>) {
        self.session.playback.start(config)
    }

    /// The full provider session, for hosts that already use Sonora's shared contracts.
    pub fn session(&self) -> &ProviderSession {
        &self.session
    }

    /// Signs out the stored guest marker and cookie cache.
    pub fn sign_out(&self) {
        self.provider.sign_out();
    }
}

/// Host implementation for YouTube proof-of-origin token minting.
///
/// `mint` should use a real browser engine or another authorized token source. The bundle keeps
/// the hand-off provider-neutral; the host owns any platform browser/event-loop integration.
#[async_trait]
pub trait TokenSource: Send + Sync + 'static {
    async fn mint(&self, binding: &str) -> Option<String>;
}

/// Runs a host token source against the shared request/cache bridge used by the YouTube provider.
/// Keep the returned task alive for as long as playback can make requests.
pub fn start_token_bridge(source: Arc<dyn TokenSource>) -> JoinHandle<()> {
    tokio::spawn(async move {
        loop {
            music::potoken::asked().await;
            let Some(binding) = music::potoken::wanted() else {
                continue;
            };
            match source.mint(&binding).await {
                Some(token) => {
                    music::potoken::give(&binding, token);
                    music::potoken::set_warm(true);
                }
                None => {
                    music::potoken::failed();
                    music::potoken::set_warm(false);
                }
            }
        }
    })
}

/// Minimal default configuration for a host that wants the engine to use the system output.
/// Pass a configured vault through a custom `PlaybackConfig` if the host needs local caching.
pub fn default_playback_config() -> PlaybackConfig {
    let equalizer = EqualizerWriter::new(false, Curve::bands(&[])).reader();
    PlaybackConfig {
        tuning: Tuning::default(),
        position_interval: Duration::from_millis(250),
        gain: 1.0,
        equalizer,
        meter: Meter::default(),
        analyzer: Analyzer::default(),
        vault: None,
    }
}
