//! Content-key acquisition for FairPlay Streaming.
//!
//! A key source turns `(adamId, skd://…)` into the AES content key and IV returned by
//! Apple's FPS endpoint. There is one implementation: [`FpsKeySource`], which builds
//! the SPC, signs the store request with SAP and unwraps the CKC.

use std::path::PathBuf;

use reqwest::Client;

use crate::error::{AppleError, Result};
use crate::session::SessionStore;

pub use am_auth::fps::ContentKey;

/// Provides FairPlay content keys.
#[async_trait::async_trait]
pub trait KeySource: Send + Sync {
    async fn key(&self, adam_id: &str, uri: &str) -> Result<ContentKey>;
    /// Short description for the diagnostics panel.
    fn describe(&self) -> String;
}

/// Native FairPlay Streaming key source.
///
/// The store session lives in `session.json`; reading it on each request means a new
/// sign-in takes effect without rebuilding the services. The certificate bundle is
/// cached next to the session.
pub struct FpsKeySource {
    http: Client,
    session: SessionStore,
    cert_path: PathBuf,
    cert: tokio::sync::OnceCell<Vec<u8>>,
}

impl FpsKeySource {
    pub fn new(http: Client, session: SessionStore, cert_path: PathBuf) -> Self {
        Self {
            http,
            session,
            cert_path,
            cert: tokio::sync::OnceCell::new(),
        }
    }

    async fn certificate(&self) -> Result<Vec<u8>> {
        let cached = self
            .cert
            .get_or_try_init(|| async {
                if let Ok(bytes) = std::fs::read(&self.cert_path) {
                    if !bytes.is_empty() {
                        return Ok::<Vec<u8>, AppleError>(bytes);
                    }
                }
                let bytes = am_auth::fps::fetch_certificate(&self.http)
                    .await
                    .map_err(|error| AppleError::KeySource(error.to_string()))?;
                if let Some(parent) = self.cert_path.parent() {
                    let _ = std::fs::create_dir_all(parent);
                }
                let _ = std::fs::write(&self.cert_path, &bytes);
                Ok(bytes)
            })
            .await?;
        Ok(cached.clone())
    }
}

#[async_trait::async_trait]
impl KeySource for FpsKeySource {
    async fn key(&self, adam_id: &str, uri: &str) -> Result<ContentKey> {
        let session = self
            .session
            .load()
            .ok_or_else(|| AppleError::KeySource("no saved session: sign in".into()))?;
        let store = session.store.as_ref().ok_or_else(|| {
            AppleError::KeySource("no Store session: sign in with email and password".into())
        })?;
        let data_dir =
            self.session.path().parent().ok_or_else(|| {
                AppleError::KeySource("unknown data folder of the session".into())
            })?;
        let store_text =
            std::fs::read_to_string(data_dir.join("store_device.json")).map_err(|_| {
                AppleError::KeySource("the Store device state is missing: sign in".into())
            })?;
        let store_device = am_auth::adi::State::from_json(&store_text)
            .map_err(|error| AppleError::KeySource(format!("invalid Store state: {error}")))?;
        let windows_device = std::fs::read_to_string(data_dir.join("auth_device.json"))
            .ok()
            .and_then(|text| am_auth::adi::State::from_json(&text).ok());
        let cert = self.certificate().await?;
        am_auth::fps::fetch_content_key(
            &self.http,
            &store_device,
            windows_device.as_ref(),
            store,
            &cert,
            adam_id,
            uri,
        )
        .await
        .map_err(|error| AppleError::KeySource(error.to_string()))
    }

    fn describe(&self) -> String {
        "native FairPlay (SPC/CKC)".to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn key_source_describes_itself() {
        let source = FpsKeySource::new(
            Client::new(),
            SessionStore::new(PathBuf::from("missing.json")),
            PathBuf::from("cert.der"),
        );
        assert!(source.describe().contains("FairPlay"));
    }
}
