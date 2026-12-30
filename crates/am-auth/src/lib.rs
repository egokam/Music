//! Apple ID sign-in, kept apart from the catalog client.
//!
//! Apple's web sign-in is SRP-6a over `idmsa.apple.com`: the password never leaves the
//! machine. This crate performs the proof, handles the two-factor step and exchanges the
//! resulting session for an Apple Music `media-user-token`.
//!
//! Nothing here is Apple-official; the parameters and endpoints are the ones the web
//! player uses.

pub mod adi;
mod adi_provisioning;
mod adi_provisioning_adjust;
mod adi_provisioning_tables;
pub mod adi_tables;
pub mod adi_windows_tables;
mod fastauth;
pub mod fps;
mod gsa;
pub mod http;
pub mod identity;
pub mod provision;
pub mod sap;
mod sap_tables;
pub mod session;
pub mod srp;
pub mod store;
pub mod token;

use serde::Deserialize;
use thiserror::Error;

pub use gsa::PhoneNumber;
pub use token::StoreToken;

/// Sign-in failures worth telling apart.
#[derive(Debug, Error)]
pub enum AuthError {
    #[error("wrong email or password")]
    BadCredentials,
    #[error("the two-factor code is needed")]
    TwoFactorRequired,
    #[error("the two-factor code is wrong or has expired")]
    BadTwoFactorCode,
    #[error("Apple can't complete the sign-in right now (ec={0}). Wait a minute and try again.")]
    Busy(i64),
    #[error("the account is locked or must be verified: {0}")]
    AccountLocked(String),
    #[error("the request failed: {0}")]
    Transport(String),
    #[error("unexpected answer {0}: {1}")]
    Unexpected(u16, String),
}

impl From<reqwest::Error> for AuthError {
    fn from(error: reqwest::Error) -> Self {
        AuthError::Transport(am_core::error_chain(&error))
    }
}

/// A sign-in that has passed the password step and is waiting for a code.
#[derive(Debug, Clone)]
pub struct PendingTwoFactor {
    /// Identity token authorising the verification step.
    pub identity_token: String,
    /// Endpoint that accepts the six digit code.
    pub validate_url: String,
    /// True when Apple already pushed the code to the trusted devices.
    pub code_sent: bool,
    /// The number the code was texted to, when it went by SMS.
    pub sms: Option<PhoneNumber>,
}

/// Completed sign-in.
#[derive(Debug, Clone)]
pub struct SignedIn {
    pub media_user_token: String,
    pub storefront: Option<String>,
    pub display_name: Option<String>,
    /// Store session for the FairPlay key endpoint. Present when the store login
    /// through the fast endpoint succeeded.
    pub store: Option<crate::store::StoreSession>,
    /// Store session of the Windows channel (MZFinance, cookies included): made with the
    /// fresh PET of the sign-in, it serves enable/cloud-info and uploads.
    pub store_windows: Option<crate::store::StoreSession>,
    /// Non-fatal note when a fallback sign-in path was used.
    pub store_warning: Option<String>,
}

/// Maps a store channel storefront header to the two-letter catalog storefront.
///
/// Apple returns values such as `143450-2,31` (Italy) from the account/store
/// channel while the catalog API expects `it`. This keeps a fresh install from
/// depending on the storefront already present in the local configuration.
pub fn catalog_storefront(storefront: Option<&str>) -> Option<String> {
    const REGIONS: &[(&str, &str)] = &[
        ("143441", "us"),
        ("143442", "fr"),
        ("143443", "de"),
        ("143444", "gb"),
        ("143445", "at"),
        ("143446", "be"),
        ("143447", "fi"),
        ("143448", "gr"),
        ("143449", "ie"),
        ("143450", "it"),
        ("143451", "lu"),
        ("143452", "nl"),
        ("143453", "pt"),
        ("143454", "es"),
        ("143455", "ca"),
        ("143456", "se"),
        ("143457", "no"),
        ("143458", "dk"),
        ("143459", "ch"),
        ("143460", "au"),
        ("143461", "nz"),
        ("143462", "jp"),
        ("143463", "hk"),
        ("143464", "sg"),
        ("143465", "cn"),
        ("143466", "kr"),
        ("143467", "in"),
        ("143468", "mx"),
        ("143469", "ru"),
        ("143470", "tw"),
        ("143471", "vn"),
        ("143472", "za"),
        ("143473", "my"),
        ("143474", "ph"),
        ("143475", "th"),
        ("143476", "id"),
        ("143478", "pl"),
        ("143479", "sa"),
        ("143480", "tr"),
        ("143481", "ae"),
        ("143482", "hu"),
        ("143483", "cl"),
        ("143489", "cz"),
        ("143491", "il"),
        ("143492", "ua"),
        ("143501", "co"),
        ("143503", "br"),
        ("143505", "ar"),
        ("143507", "pe"),
        ("143515", "mo"),
        ("143516", "eg"),
        ("143561", "ng"),
    ];
    let raw = storefront?.trim();
    if raw.len() == 2 && raw.chars().all(|c| c.is_ascii_alphabetic()) {
        return Some(raw.to_ascii_lowercase());
    }
    let id: String = raw.chars().take_while(|c| c.is_ascii_digit()).collect();
    REGIONS
        .iter()
        .find(|(region, _)| *region == id)
        .map(|(_, country)| (*country).to_string())
}

/// Client for one Apple ID sign-in attempt.
pub struct SignIn {
    email: String,
    password: String,
    http: reqwest::Client,
    #[allow(dead_code)]
    state: Option<srp::Client>,
    device: Option<crate::adi::State>,
    store_device: Option<crate::adi::State>,
    assertion: Option<String>,
    store_session: Option<crate::store::StoreSession>,
}

#[allow(dead_code)]
#[derive(Debug, Deserialize)]
struct InitResponse {
    iteration: u32,
    salt: String,
    b: String,
    #[serde(default)]
    c: Option<String>,
    #[serde(default)]
    protocol: Option<String>,
}

impl SignIn {
    /// Previously saved store session used as a fallback if the store refuses a
    /// fresh password token.
    pub fn with_store_session(mut self, session: crate::store::StoreSession) -> Self {
        self.store_session = Some(session);
        self
    }

    /// Device state of the store channel, needed for its `AMD` headers.
    pub fn with_store_device(mut self, store: crate::adi::State) -> Self {
        self.store_device = Some(store);
        self
    }

    /// Developer token used as the assertion for the music token exchange.
    pub fn with_assertion(mut self, assertion: impl Into<String>) -> Self {
        self.assertion = Some(assertion.into());
        self
    }

    pub fn with_device(mut self, device: crate::adi::State) -> Self {
        self.device = Some(device);
        self
    }

    pub fn new(email: impl Into<String>, password: impl Into<String>) -> Result<Self, AuthError> {
        let (http, _jar) = http::client_with_jar()?;
        Ok(Self {
            email: email.into(),
            password: password.into(),
            http,
            state: None,
            device: None,
            store_device: None,
            assertion: None,
            store_session: None,
        })
    }

    /// Password step through GrandSlam SRP. An account without trusted devices
    /// gets its code by SMS, asked for here.
    pub async fn begin(&self) -> Result<Outcome, AuthError> {
        match self.password_step().await? {
            (Outcome::TwoFactor(pending), true) => {
                Ok(Outcome::TwoFactor(self.send_sms(pending).await?))
            }
            (outcome, _) => Ok(outcome),
        }
    }

    /// Texts the code to the trusted phone number, for who did not get it on a
    /// device or has none.
    pub async fn send_sms(&self, pending: PendingTwoFactor) -> Result<PendingTwoFactor, AuthError> {
        let device = self
            .device
            .clone()
            .ok_or_else(|| AuthError::Unexpected(0, "the device state is missing".into()))?;
        let phone =
            gsa::send_sms(&self.http, &device, now_seconds(), &pending.identity_token).await?;
        tracing::info!("two-factor code sent by SMS");
        Ok(PendingTwoFactor {
            sms: Some(phone),
            ..pending
        })
    }

    /// The outcome of the password, and whether the code can only go by SMS.
    async fn password_step(&self) -> Result<(Outcome, bool), AuthError> {
        let device = self
            .device
            .clone()
            .ok_or_else(|| AuthError::Unexpected(0, "the device state is missing".into()))?;
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0);
        let complete = gsa::sign_in(&self.http, &self.email, &self.password, &device, now).await?;
        let answer = complete.answer;
        let session = complete.session;
        let au = answer.au();
        let au = au.as_deref();
        if session.status_code == Some(409)
            || answer.hsc() == Some(409)
            || matches!(au, Some(gsa::AU_SMS | gsa::AU_DEVICE))
        {
            tracing::info!(email = %self.email, ?au, "two-factor verification needed");
            let adsid = session
                .adsid
                .clone()
                .ok_or_else(|| AuthError::Unexpected(200, "session without adsid".into()))?;
            let idms = session
                .gs_idms_token
                .clone()
                .ok_or_else(|| AuthError::Unexpected(200, "session without token".into()))?;
            use base64::Engine as _;
            let identity_token =
                base64::engine::general_purpose::STANDARD.encode(format!("{adsid}:{idms}"));
            let validate_url = gsa::bag_url(&self.http, &device, now, "validateCode").await?;
            let sms_only = au == Some(gsa::AU_SMS);
            let pending = PendingTwoFactor {
                identity_token,
                validate_url,
                code_sent: !sms_only,
                sms: None,
            };
            return Ok((Outcome::TwoFactor(pending), sms_only));
        }
        let dsid = session
            .dsid
            .clone()
            .ok_or_else(|| AuthError::Unexpected(200, "session without dsid".into()))?;
        let pet = session
            .pet
            .clone()
            .ok_or_else(|| AuthError::Unexpected(200, "session without PET".into()))?;
        let guid = self
            .device
            .as_ref()
            .and_then(|device| device.guid.clone())
            .filter(|value| !value.is_empty())
            .or_else(|| {
                self.store_device
                    .as_ref()
                    .and_then(|store| store.guid.clone())
                    .filter(|value| !value.is_empty())
            })
            .unwrap_or_else(|| uuid::Uuid::new_v4().to_string().to_uppercase());
        let signed = self.finish(pet, dsid, guid, answer.string("fn")).await?;
        Ok((Outcome::Done(signed), false))
    }

    /// SAP setup, then the retried sign-in carrying the signature.
    #[allow(dead_code)]
    async fn register_device(
        &self,
        body: &[u8],
        session_id: Option<String>,
        scnt: Option<String>,
    ) -> Result<fastauth::Answer, AuthError> {
        const CERT: &str = "https://s.mzstatic.com/sap/setupCert.plist";
        const SETUP: &str = "https://fpinit.itunes.apple.com/v1/signSapSetup/legacy";
        let session = sap::open(&self.http, CERT, SETUP).await?;
        let signature = session.sign(body)?;
        use base64::Engine as _;
        let encoded = base64::engine::general_purpose::STANDARD.encode(&signature);
        let mut request = self
            .http
            .post(fastauth::URL)
            .headers(fastauth::headers()?)
            .header("X-Apple-ActionSignature", encoded)
            .header("X-Apple-Client-Application", "com.apple.AMPLibraryAgent")
            .body(body.to_vec());
        if let Some(value) = session_id {
            request = request.header("X-Apple-ID-Session-Id", value);
        }
        if let Some(value) = scnt {
            request = request.header("scnt", value);
        }
        let response = request.send().await?;
        let status = response.status().as_u16();
        let bytes = response.bytes().await?;
        if status != 200 {
            return Err(interpret(status, &String::from_utf8_lossy(&bytes)));
        }
        fastauth::Answer::parse(&bytes)
    }

    /// Exchanges the account id for the store token.
    async fn finish(
        &self,
        pet: String,
        dsid: String,
        guid: String,
        display_name: Option<String>,
    ) -> Result<SignedIn, AuthError> {
        let device = self
            .device
            .clone()
            .ok_or_else(|| AuthError::Unexpected(0, "the device state is missing".into()))?;
        let assertion = self.assertion.clone().unwrap_or_default();
        let store_state = self.store_device.as_ref().unwrap_or(&device);
        let now = now_seconds();
        // The store login uses its own cookie jar: cookies from the GrandSlam
        // sign-in must not accompany the store session.
        let store_jar = std::sync::Arc::new(reqwest::cookie::Jar::default());
        let store_http = http::builder().cookie_provider(store_jar.clone()).build()?;
        let store_guid = store_state
            .guid
            .clone()
            .filter(|value| !value.is_empty())
            .unwrap_or_else(|| guid.clone());
        // 1) The Windows client makes its Store session with the fresh PET of the
        // sign-in: enable/cloud-info and uploads need it (MZFinance cookies). It goes
        // first because the PET may work only once, and the fallback Android channel
        // must not take it. A failure doesn't stop the login: cloudsync will try again
        // later.
        let store_windows = match token::windows_store_login(
            &store_http,
            &store_jar,
            &self.email,
            &store_guid,
            &pet,
            &dsid,
            &device,
            store_state,
            now,
        )
        .await
        {
            Ok(mut windows) => {
                if windows.pet.is_none() {
                    windows.pet = Some(pet.clone());
                }
                if windows.apple_id.is_none() {
                    windows.apple_id = Some(self.email.clone());
                }
                tracing::info!(
                    cookie = !windows.cookie.as_deref().unwrap_or("").is_empty(),
                    "Windows Store session made at sign-in"
                );
                Some(windows)
            }
            Err(error) => {
                tracing::warn!(%error, "Windows Store session not made at sign-in");
                None
            }
        };
        // 2) Session for playback and the media token: the Android channel with the PET
        // (if it can be used again), otherwise the fast Windows channel, otherwise the
        // saved session.
        let (token, store, store_warning) = match token::pet_android_exchange_with_jar(
            &store_http,
            &store_jar,
            &self.email,
            &store_guid,
            &pet,
            &dsid,
            &assertion,
            &device,
            store_state,
            now,
        )
        .await
        {
            Ok(login) => (login.token, Some(login.store), None),
            Err(pet_error) => {
                let pet_note = pet_error.to_string();
                match token::fast_exchange_with_jar(
                    &store_http,
                    &store_jar,
                    &self.email,
                    &guid,
                    &pet,
                    &dsid,
                    &assertion,
                    &device,
                    store_state,
                    now,
                )
                .await
                {
                    Ok(login) => (login.token, Some(login.store), None),
                    Err(fast_error) => {
                        let fast_note = fast_error.to_string();
                        match self.store_session.clone() {
                            Some(session) => {
                                let token = token::media_from_store_credentials(
                                    &store_http,
                                    &store_jar,
                                    &session,
                                    &assertion,
                                    &device,
                                    store_state,
                                    now,
                                )
                                .await
                                .map_err(|fallback_error| {
                                    AuthError::Unexpected(
                                        200,
                                        format!(
                                            "Store sign-in failed: pet={pet_note}; fast={fast_note}; saved session={fallback_error}"
                                        ),
                                    )
                                })?;
                                (
                                    token,
                                    Some(session),
                                    Some(format!(
                                        "Store sign-in failed, using the saved session: pet={pet_note}; fast={fast_note}"
                                    )),
                                )
                            }
                            None => {
                                return Err(AuthError::Unexpected(
                                    200,
                                    format!("login Store: pet={pet_note}; veloce={fast_note}"),
                                ))
                            }
                        }
                    }
                }
            }
        };
        // The PET and the Apple ID travel with the Store session: they make fresh
        // sessions (Windows Store login) without signing in with the password again.
        let mut store = store;
        let store_windows =
            store_windows.or_else(|| store.clone().filter(|session| session.windows));
        if let Some(session) = store.as_mut() {
            if session.pet.is_none() {
                session.pet = Some(pet.clone());
            }
            if session.apple_id.is_none() {
                session.apple_id = Some(self.email.clone());
            }
        }
        Ok(SignedIn {
            media_user_token: token.token,
            storefront: token.storefront,
            display_name,
            store,
            store_windows,
            store_warning,
        })
    }

    /// Submits the six digit code and finishes the sign-in.
    pub async fn verify(
        &self,
        pending: PendingTwoFactor,
        code: &str,
    ) -> Result<SignedIn, AuthError> {
        let device = self
            .device
            .clone()
            .ok_or_else(|| AuthError::Unexpected(0, "the device state is missing".into()))?;
        let now = now_seconds();
        match &pending.sms {
            Some(phone) => {
                gsa::submit_sms_code(
                    &self.http,
                    &device,
                    now,
                    &pending.identity_token,
                    phone,
                    code,
                )
                .await?
            }
            None => {
                gsa::submit_code(
                    &self.http,
                    &device,
                    now,
                    &pending.validate_url,
                    &pending.identity_token,
                    code,
                )
                .await?
            }
        }
        tracing::info!("two-factor code accepted, signing in again");
        // Apple throttles bursts, so let the verification settle before replaying.
        tokio::time::sleep(std::time::Duration::from_secs(3)).await;
        // After the code is accepted the exchange starts over.
        match self.password_step().await?.0 {
            Outcome::Done(signed) => Ok(signed),
            Outcome::TwoFactor(_) => Err(AuthError::BadTwoFactorCode),
            Outcome::NeedsSetup(step) => Err(AuthError::AccountLocked(step)),
        }
    }
}

/// Result of the password step.
#[allow(clippy::large_enum_variant)] // lives only during the sign-in
#[derive(Debug, Clone)]
pub enum Outcome {
    TwoFactor(PendingTwoFactor),
    /// Apple wants the device-setup handshake before it will finish.
    NeedsSetup(String),
    Done(SignedIn),
}

#[allow(dead_code)]
fn decode(value: &str) -> Result<Vec<u8>, AuthError> {
    use base64::Engine as _;
    base64::engine::general_purpose::STANDARD
        .decode(value)
        .map_err(|e| AuthError::Unexpected(200, format!("base64: {e}")))
}

#[allow(dead_code)]
fn header(headers: &reqwest::header::HeaderMap, name: &str) -> Option<String> {
    headers
        .get(name)
        .and_then(|v| v.to_str().ok())
        .map(|s| s.to_string())
}

#[allow(dead_code)]
fn two_factor_options(body: &str) -> Vec<String> {
    let value: serde_json::Value = serde_json::from_str(body).unwrap_or_default();
    value
        .pointer("/authType")
        .and_then(|v| v.as_str())
        .map(|_| vec!["trusteddevice".to_string()])
        .unwrap_or_else(|| vec!["trusteddevice".to_string()])
}

fn summary(body: &str) -> String {
    let value: serde_json::Value = serde_json::from_str(body).unwrap_or_default();
    value
        .pointer("/serviceErrors/0/message")
        .and_then(|v| v.as_str())
        .unwrap_or("verification needed")
        .to_string()
}

fn interpret(status: u16, body: &str) -> AuthError {
    if body.contains("invalid") || status == 401 {
        AuthError::BadCredentials
    } else {
        AuthError::Unexpected(status, summary(body))
    }
}

/// Current time in seconds since the epoch.
fn now_seconds() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|duration| duration.as_secs())
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn storefront_headers_map_to_catalog_codes() {
        assert_eq!(
            catalog_storefront(Some("143450-2,31")).as_deref(),
            Some("it")
        );
        assert_eq!(
            catalog_storefront(Some("143441-1,29")).as_deref(),
            Some("us")
        );
        assert_eq!(catalog_storefront(Some("it")).as_deref(), Some("it"));
        assert_eq!(catalog_storefront(Some("999999-1,31")), None);
        assert_eq!(catalog_storefront(None), None);
    }
}
