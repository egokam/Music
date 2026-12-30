//! Persisted session.
//!
//! A session is the developer token plus the account cookie, stored together so a
//! restart does not ask for the cookie again. The file lives in the app data directory
//! and is written with owner-only permissions where the platform supports it.
//!
//! Secrets are never logged: [`Session::redacted`] is what diagnostics print.

use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use serde::{Deserialize, Serialize};

use crate::auth::{self, Credentials};
use crate::error::{AppleError, Result};

/// Persisted credentials and account facts.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Session {
    /// Bearer token for every request.
    pub developer_token: String,
    /// Unix seconds at which the developer token expires.
    pub expires_at: Option<u64>,
    /// `media-user-token` cookie.
    pub user_token: String,
    /// Storefront of the account, when known.
    pub storefront: Option<String>,
    /// Store session used for native FairPlay key requests.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub store: Option<am_auth::store::StoreSession>,
    /// Store session of the **Windows** channel, renewed from the PET: only the
    /// MZFinance requests of `buy.itunes.apple.com` (cloud library and uploads) need it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub store_windows: Option<am_auth::store::StoreSession>,
}

impl Session {
    /// Builds a session from a cookie value and a token.
    pub fn new(user_token: impl Into<String>, developer_token: impl Into<String>) -> Self {
        let developer_token = developer_token.into();
        let expires_at = auth::jwt_expiry(&developer_token)
            .and_then(|at| at.duration_since(SystemTime::UNIX_EPOCH).ok())
            .map(|d| d.as_secs());
        Self {
            developer_token,
            expires_at,
            user_token: user_token.into(),
            storefront: None,
            store: None,
            store_windows: None,
        }
    }

    pub fn expiry(&self) -> Option<SystemTime> {
        self.expires_at
            .map(|secs| SystemTime::UNIX_EPOCH + Duration::from_secs(secs))
    }

    pub fn needs_refresh(&self, skew: Duration) -> bool {
        match self.expiry() {
            None => true,
            Some(at) => SystemTime::now() + skew >= at,
        }
    }

    /// Credentials for the API client.
    pub fn credentials(&self) -> Credentials {
        let mut creds = Credentials::new(self.developer_token.clone());
        creds.user_token = Some(self.user_token.clone());
        creds.storefront = self.storefront.clone();
        creds.expires_at = self.expiry();
        creds
    }

    /// Copy safe to print.
    pub fn redacted(&self) -> String {
        format!(
            "user_token={}… dev_token={}… storefront={}",
            first(&self.user_token, 8),
            first(&self.developer_token, 8),
            self.storefront.as_deref().unwrap_or("-")
        )
    }
}

fn first(value: &str, count: usize) -> String {
    value.chars().take(count).collect()
}

/// Session file on disk.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SessionStore {
    path: PathBuf,
}

impl SessionStore {
    pub fn new(path: impl Into<PathBuf>) -> Self {
        Self { path: path.into() }
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn load(&self) -> Option<Session> {
        let text = std::fs::read_to_string(&self.path).ok()?;
        serde_json::from_str(&text).ok()
    }

    pub fn save(&self, session: &Session) -> Result<()> {
        if let Some(parent) = self.path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let text = serde_json::to_string_pretty(session).map_err(AppleError::from)?;
        let tmp = self.path.with_extension("json.tmp");
        std::fs::write(&tmp, text)?;
        restrict(&tmp);
        std::fs::rename(&tmp, &self.path)?;
        Ok(())
    }

    pub fn clear(&self) -> Result<()> {
        match std::fs::remove_file(&self.path) {
            Ok(()) => Ok(()),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(e) => Err(e.into()),
        }
    }
}

/// Best-effort owner-only permissions.
#[cfg(unix)]
fn restrict(path: &Path) {
    use std::os::unix::fs::PermissionsExt;
    let _ = std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600));
}

#[cfg(not(unix))]
fn restrict(_path: &Path) {
    // NTFS inherits the user profile ACL, which is already owner-scoped.
}

#[cfg(test)]
mod tests {
    use super::*;

    fn session() -> Session {
        Session::new("media-token-value", "a.b.c")
    }

    #[test]
    fn round_trips_through_the_store() {
        let dir = tempfile::tempdir().expect("tempdir");
        let store = SessionStore::new(dir.path().join("session.json"));
        store.save(&session()).expect("save");
        let loaded = store.load().expect("load");
        assert_eq!(loaded.user_token, "media-token-value");
        store.clear().expect("clear");
        assert!(store.load().is_none());
    }

    #[test]
    fn clearing_a_missing_file_is_fine() {
        let dir = tempfile::tempdir().expect("tempdir");
        let store = SessionStore::new(dir.path().join("nope.json"));
        store.clear().expect("clear");
    }

    #[test]
    fn redaction_hides_most_of_the_secret() {
        let text = session().redacted();
        assert!(text.contains("media-to…"), "{text}");
        assert!(!text.contains("media-token-value"));
    }

    #[test]
    fn missing_expiry_needs_refresh() {
        let mut s = session();
        s.expires_at = None;
        assert!(s.needs_refresh(Duration::from_secs(1)));
    }
}
