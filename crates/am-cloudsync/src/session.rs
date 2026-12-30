//! Renewal of the Windows Store session (`windows_store_login`).
//!
//! The MZFinance channel of `buy.itunes.apple.com`, and so DAAP, only accepts Store
//! sessions of the Windows channel **with their cookies**. The fast endpoint of
//! `auth.itunes.apple.com` makes one from a single-use credential: the PET of the
//! GrandSlam sign-in or the `passwordToken` of the last Windows session. Every
//! credential is used up, so sessions are renewed only when needed, one at a time, and a
//! refused credential is never sent again.

use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};
use std::path::{Path, PathBuf};

use crate::error::CloudSyncError;
use am_auth::adi::State;
use am_auth::store::StoreSession;
use am_auth::AuthError;

/// How the last renewal went. The lock also keeps two renewals from using up the same
/// credential.
static LAST: tokio::sync::Mutex<Last> = tokio::sync::Mutex::const_new(Last { busy: None });

struct Last {
    /// When Apple answered that it was overloaded.
    busy: Option<std::time::Instant>,
}

/// How long an overloaded server is left alone: several parts of the app ask for the
/// same session together, and every request makes things worse.
const REST: std::time::Duration = std::time::Duration::from_secs(2);

/// true if the session has the cookies that the MZFinance channel wants.
pub fn is_usable(session: &StoreSession) -> bool {
    session
        .cookie
        .as_deref()
        .is_some_and(|cookie| !cookie.is_empty())
}

/// The credentials to try, the most promising first, without repeats.
fn credentials(windows: Option<&StoreSession>, store: Option<&StoreSession>) -> Vec<String> {
    let mut found: Vec<String> = Vec::new();
    let candidates = [
        // The Windows token is as good as a password and makes a whole new session: this
        // way the cycle sustains itself.
        windows.map(|session| session.password_token.as_str()),
        windows.and_then(|session| session.pet.as_deref()),
        store.and_then(|session| session.pet.as_deref()),
    ];
    for candidate in candidates.into_iter().flatten() {
        if !candidate.is_empty() && !found.iter().any(|known| known == candidate) {
            found.push(candidate.to_string());
        }
    }
    found
}

/// The credentials Apple has refused, as digests in a file: they are no good after
/// a restart either, and asking again only takes the time to be refused again.
pub struct Refused {
    file: PathBuf,
    digests: Vec<u64>,
}

impl Refused {
    /// How many are remembered: an account has three at most.
    const KEPT: usize = 12;

    pub fn load(data_dir: &Path) -> Self {
        let file = data_dir.join("refused_credentials.json");
        let digests = std::fs::read(&file)
            .ok()
            .and_then(|text| serde_json::from_slice(&text).ok())
            .unwrap_or_default();
        Self { file, digests }
    }

    fn digest(credential: &str) -> u64 {
        let mut hasher = DefaultHasher::new();
        credential.hash(&mut hasher);
        hasher.finish()
    }

    fn contains(&self, credential: &str) -> bool {
        self.digests.contains(&Self::digest(credential))
    }

    fn add(&mut self, credential: &str) {
        self.digests.push(Self::digest(credential));
        let excess = self.digests.len().saturating_sub(Self::KEPT);
        self.digests.drain(..excess);
        let saved = serde_json::to_vec(&self.digests)
            .map_err(std::io::Error::from)
            .and_then(|text| std::fs::write(&self.file, text));
        if let Err(error) = saved {
            tracing::warn!(%error, "the refused credentials can't be saved");
        }
    }
}

/// Makes a Windows Store session from one of the saved credentials.
///
/// `device` is the ADI state of the windows/auth channel (`auth_device.json`),
/// `store_device` the one of the store (`store_device.json`); the login uses the GUID of
/// the windows device, as the real client does. Those in `refused` are left out, and
/// the ones Apple refuses now are added.
pub async fn refresh_store_session(
    windows: Option<&StoreSession>,
    store: Option<&StoreSession>,
    device: &State,
    store_device: &State,
    refused: &mut Refused,
) -> Result<StoreSession, CloudSyncError> {
    let current = windows
        .or(store)
        .ok_or_else(|| CloudSyncError::SignIn("no saved sign-in".into()))?;
    let apple_id = windows
        .and_then(|session| session.apple_id.as_deref())
        .or_else(|| store.and_then(|session| session.apple_id.as_deref()))
        .ok_or_else(|| CloudSyncError::SignIn("Apple ID not saved".into()))?;
    let pet = windows
        .and_then(|session| session.pet.clone())
        .or_else(|| store.and_then(|session| session.pet.clone()));
    let guid = device
        .guid
        .clone()
        .filter(|value| !value.is_empty())
        .unwrap_or_else(|| current.guid.clone());
    let mut refusal = "no saved credentials".to_string();
    for (index, credential) in credentials(windows, store).iter().enumerate() {
        if refused.contains(credential) {
            refusal = "Apple has already refused the saved credentials".into();
            continue;
        }
        // The jar must be the one of the client: the cookies of the answer end up there,
        // and the session is useless without them.
        let (http, jar) = crate::http_client_with_jar()?;
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|duration| duration.as_secs())
            .unwrap_or(0);
        let minted = am_auth::token::windows_store_login(
            &http,
            &jar,
            apple_id,
            &guid,
            credential,
            &current.dsid,
            device,
            store_device,
            now,
        )
        .await;
        match minted {
            Ok(mut session) => {
                tracing::info!(
                    cookie = is_usable(&session),
                    "Windows Store session renewed"
                );
                // The login stores the credential just used up as the PET.
                session.pet = pet;
                return Ok(session);
            }
            Err(AuthError::Unexpected(200, reason))
                if reason.starts_with("fast Store sign-in without passwordToken") =>
            {
                tracing::info!(attempt = index + 1, %reason, "Store credential refused");
                refused.add(credential);
                refusal = reason;
            }
            // Trouble with the network or the server: the credential may still be good.
            Err(error) => return Err(error.into()),
        }
    }
    Err(CloudSyncError::SignIn(refusal))
}

/// true if the session can be renewed (PET and Apple ID present).
pub fn can_refresh(session: &StoreSession) -> bool {
    session.pet.is_some() && session.apple_id.is_some()
}

/// The Windows Store session saved in `session.json`, renewed only when it lacks its
/// cookies. `None` when nobody is signed in.
pub async fn refresh_saved_session(
    data_dir: &Path,
) -> Result<Option<StoreSession>, CloudSyncError> {
    renew(data_dir, None).await
}

/// Renews the session that the server has just refused. If it was replaced in the
/// meantime, returns the new one.
pub async fn replace_rejected_session(
    data_dir: &Path,
    rejected: &StoreSession,
) -> Result<Option<StoreSession>, CloudSyncError> {
    renew(data_dir, Some(rejected)).await
}

async fn renew(
    data_dir: &Path,
    rejected: Option<&StoreSession>,
) -> Result<Option<StoreSession>, CloudSyncError> {
    let mut last = LAST.lock().await;
    let session_store = am_applemusic::SessionStore::new(data_dir.join("session.json"));
    let Some(loaded) = session_store.load() else {
        return Ok(None);
    };
    let (windows, store) = (loaded.store_windows.as_ref(), loaded.store.as_ref());
    if windows.is_none() && store.is_none() {
        return Ok(None);
    }
    if let Some(saved) = windows.filter(|saved| is_usable(saved)) {
        if rejected.is_none_or(|old| old.password_token != saved.password_token) {
            return Ok(Some(saved.clone()));
        }
    }
    let mut refused = Refused::load(data_dir);
    if credentials(windows, store)
        .iter()
        .all(|credential| refused.contains(credential))
    {
        return Err(CloudSyncError::SignIn(
            "Apple has already refused the saved credentials".into(),
        ));
    }
    if last.busy.is_some_and(|at| at.elapsed() < REST) {
        return Err(CloudSyncError::Unexpected {
            status: 503,
            body: "Apple's servers are overloaded".into(),
        });
    }
    // Stati ADI: windows/auth (auth_device.json) e store (store_device.json).
    let read_state = |name: &str| -> Result<State, CloudSyncError> {
        let text = std::fs::read_to_string(data_dir.join(name))
            .map_err(|e| CloudSyncError::Bag(format!("{name} can't be read: {e}")))?;
        State::from_json(&text).map_err(|e| CloudSyncError::Bag(format!("{name} is invalid: {e}")))
    };
    let device = read_state("auth_device.json")?;
    let store_device = read_state("store_device.json")?;
    let fresh =
        match refresh_store_session(windows, store, &device, &store_device, &mut refused).await {
            Ok(fresh) => fresh,
            Err(error) => {
                if error.is_busy() {
                    last.busy = Some(std::time::Instant::now());
                }
                return Err(error);
            }
        };
    // Read the file again before saving, not to overwrite fields written in the meantime
    // (tokens updated by the interface, for example). Save even without cookies: the old
    // credential is used up, the new one isn't.
    let Some(mut latest) = session_store.load() else {
        return Ok(None);
    };
    latest.store_windows = Some(fresh.clone());
    session_store
        .save(&latest)
        .map_err(|e| CloudSyncError::Bag(format!("session.json can't be written: {e}")))?;
    if !is_usable(&fresh) {
        return Err(CloudSyncError::Bag(
            "Apple accepted the sign-in but sent no cookies".into(),
        ));
    }
    Ok(Some(fresh))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_overloaded_server_is_told_from_a_refusal() {
        let answer = |status| CloudSyncError::from(AuthError::Unexpected(status, String::new()));
        assert!(answer(503).is_busy() && answer(429).is_busy());
        assert!(!answer(200).is_busy() && !answer(403).is_busy());
        assert!(!CloudSyncError::SignIn(String::new()).is_busy());
    }

    #[test]
    fn can_refresh_requires_pet_and_email() {
        let bare = StoreSession::new("g", "1", "t", "143450-2,31");
        assert!(!can_refresh(&bare));
        let with_both = bare
            .clone()
            .with_pet("pet-token")
            .with_apple_id("user@example.com");
        assert!(can_refresh(&with_both));
    }

    #[test]
    fn the_windows_token_comes_first_and_nothing_is_tried_twice() {
        let store = StoreSession::new("g", "1", "android", "143450-2,31").with_pet("pet");
        let windows = StoreSession::new("g", "1", "windows", "143450-2,31").with_pet("pet");
        assert_eq!(
            credentials(Some(&windows), Some(&store)),
            ["windows", "pet"]
        );
        assert_eq!(credentials(None, Some(&store)), ["pet"]);
        assert!(credentials(None, None).is_empty());
    }

    #[tokio::test]
    async fn refused_credentials_are_remembered_after_a_restart() {
        let dir = std::env::temp_dir().join(format!("am-refused-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let windows = StoreSession::new("g", "1", "windows", "143450-2,31").with_pet("pet");
        let mut saved = am_applemusic::Session::new("user", "dev");
        saved.store_windows = Some(windows);
        am_applemusic::SessionStore::new(dir.join("session.json"))
            .save(&saved)
            .unwrap();
        let mut refused = Refused::load(&dir);
        refused.add("windows");
        // One is left: it goes on, and stops for lack of the device states.
        let error = refresh_saved_session(&dir).await.unwrap_err();
        assert!(!error.needs_sign_in(), "{error}");
        refused.add("pet");
        // Nothing is left to try: the answer comes without asking Apple.
        let error = refresh_saved_session(&dir).await.unwrap_err();
        assert!(error.needs_sign_in(), "{error}");
        let text = std::fs::read_to_string(dir.join("refused_credentials.json")).unwrap();
        assert!(!text.contains("pet") && !Refused::load(&dir).contains("new"));
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[tokio::test]
    async fn a_session_with_cookies_is_kept_as_it_is() {
        let dir = std::env::temp_dir().join(format!("am-session-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let windows = StoreSession::new("g", "1", "windows", "143450-2,31")
            .with_cookie("mz_at_ssl-1=abc")
            .with_pet("pet");
        let mut saved = am_applemusic::Session::new("user", "dev");
        saved.store_windows = Some(windows.clone());
        let file = am_applemusic::SessionStore::new(dir.join("session.json"));
        file.save(&saved).unwrap();
        // Without the device states a renewal would fail: it isn't tried.
        let kept = refresh_saved_session(&dir).await.unwrap();
        assert_eq!(kept, Some(windows.clone()));
        // Another session was refused: the saved one already replaces it.
        let old = StoreSession::new("g", "1", "old", "143450-2,31");
        let kept = replace_rejected_session(&dir, &old).await.unwrap();
        assert_eq!(kept, Some(windows.clone()));
        assert!(replace_rejected_session(&dir, &windows).await.is_err());
        std::fs::remove_dir_all(dir).unwrap();
    }
}
