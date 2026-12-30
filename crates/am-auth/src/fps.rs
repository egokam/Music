//! Native FairPlay Streaming key acquisition.
//!
//! The flow is the one the Android client uses: build an SPC v2 message, POST it
//! to the store's `/music/fps` endpoint with the store session and a SAP signature,
//! then unwrap the returned CKC with the session key material from the SPC.

use base64::Engine as _;
use serde_json::json;

use crate::sap;
use crate::store::StoreSession;
use crate::{adi, AuthError};

const FPS_URL: &str = "https://play.itunes.apple.com/WebObjects/MZPlay.woa/music/fps";
const FPS_CERT_URL: &str = "https://s.mzstatic.com/skdtool_2021_certbundle.bin";
const SAP_CERT_URL: &str = "https://s.mzstatic.com/sap/setupCert.plist";
const SAP_SETUP_URL: &str = "https://fpinit.itunes.apple.com/v1/signSapSetup";
const DEFAULT_AGENT: &str = "Music/6.0 Android/14 model/Pixel 8 Pro build/UQ1A.240205.004 (dt:66)";

/// Fetches the FairPlay certificate bundle (validated by `am-fps`).
pub async fn fetch_certificate(http: &reqwest::Client) -> Result<Vec<u8>, AuthError> {
    let response = http.get(FPS_CERT_URL).send().await?;
    let status = response.status().as_u16();
    if status != 200 {
        return Err(AuthError::Unexpected(status, "FPS certificate".to_string()));
    }
    let bytes = response.bytes().await?;
    if bytes.is_empty() {
        return Err(AuthError::Unexpected(
            200,
            "empty FPS certificate".to_string(),
        ));
    }
    Ok(bytes.to_vec())
}

/// Plaintext content key and IV extracted from the CKC.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ContentKey {
    pub key: [u8; 16],
    pub iv: [u8; 16],
}

impl ContentKey {
    pub fn redacted(&self) -> String {
        let key: String = self
            .key
            .iter()
            .take(4)
            .map(|b| format!("{b:02x}"))
            .collect();
        format!("key={key}… iv={}…", self.iv[0])
    }
}

fn now_seconds() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

/// Acquires and unwraps the content key for `key_uri`.
pub async fn fetch_content_key(
    http: &reqwest::Client,
    store_state: &adi::State,
    windows_device: Option<&adi::State>,
    session: &StoreSession,
    cert_der: &[u8],
    adam_id: &str,
    key_uri: &str,
) -> Result<ContentKey, AuthError> {
    let now = now_seconds();
    let windows = session.windows;
    let windows_state = if windows {
        Some(windows_device.ok_or_else(|| {
            AuthError::Unexpected(200, "FPS: the Windows ADI state is missing".into())
        })?)
    } else {
        None
    };
    let agent = if windows {
        crate::token::WINDOWS_AGENT.to_string()
    } else {
        store_state
            .user_agent
            .clone()
            .filter(|value| !value.is_empty())
            .unwrap_or_else(|| DEFAULT_AGENT.to_string())
    };

    // The FPS request is signed by a store-scoped SAP session. The SAP setup itself
    // carries the store client's user agent/language headers.
    let sap_session = if windows {
        // The Windows playback request does not carry a SAP action signature.
        None
    } else {
        let sap_headers = vec![
            ("User-Agent".to_string(), agent.clone()),
            ("Accept-Language".to_string(), "en-US".to_string()),
        ];
        Some(
            sap::open_platform(
                http,
                SAP_CERT_URL,
                SAP_SETUP_URL,
                sap::Platform::Android,
                &sap_headers,
            )
            .await?,
        )
    };

    let mut rng = am_fps::rng::OsRng;
    let materials = am_fps::generator::build_spc(cert_der, key_uri, &Default::default(), &mut rng)
        .map_err(fps_error)?;
    let spc = base64::engine::general_purpose::STANDARD.encode(&materials.spc);
    // The FPS body carries the device's store GUID (the store profile one), the
    // same identifier the reference client sends for this endpoint.
    let fps_guid = store_state
        .guid
        .as_deref()
        .filter(|value| !value.is_empty())
        .unwrap_or(&session.guid);
    let payload = json!({
        "guid": fps_guid,
        "offline": "true",
        "adamId": adam_id,
        "spc": spc,
        "keyUri": key_uri,
    });
    let body = serde_json::to_vec(&payload)
        .map_err(|error| AuthError::Unexpected(200, format!("FPS payload: {error}")))?;
    let signature = match &sap_session {
        Some(session) => Some(session.sign(&body)?),
        None => None,
    };

    let mut request = http
        .post(FPS_URL)
        .header("Content-Type", "application/json")
        .header("Accept-Language", "en-US")
        .header("X-Apple-Store-Front", &session.storefront)
        .header("X-Dsid", &session.dsid)
        .header("X-Token", &session.password_token)
        .header("User-Agent", agent)
        .header("X-Apple-AMD", adi::otp_header(store_state, now)?)
        .header("X-Apple-AMD-M", adi::machine_header(store_state));
    if let Some(state) = windows_state {
        request = request
            .header("X-Apple-I-MD", adi::otp_header(state, now)?)
            .header("X-Apple-I-MD-M", adi::machine_header(state))
            .header("X-Apple-Tz", "28800")
            .header("Cache-Control", "no-cache");
        if let Some(rinfo) = state
            .routing_info
            .as_deref()
            .filter(|value| !value.is_empty())
        {
            request = request.header("X-Apple-I-MD-RINFO", rinfo);
        }
    }
    if let Some(signature) = signature {
        request = request.header(
            "X-Apple-ActionSignature",
            base64::engine::general_purpose::STANDARD.encode(&signature),
        );
    }
    if let Some(cookie) = session.cookie.as_deref().filter(|value| !value.is_empty()) {
        request = request.header("Cookie", cookie);
    }
    let response = request.body(body).send().await?;
    let status = response.status().as_u16();
    let text = response.text().await?;
    if status != 200 {
        return Err(AuthError::Unexpected(
            status,
            format!("FPS: {}", text.chars().take(200).collect::<String>()),
        ));
    }
    let reply: serde_json::Value = serde_json::from_str(&text)
        .map_err(|error| AuthError::Unexpected(200, format!("FPS JSON: {error}")))?;
    let rejection = reply
        .get("status")
        .and_then(|value| value.as_i64())
        .unwrap_or(0);
    if rejection != 0 {
        return Err(AuthError::Unexpected(
            200,
            format!(
                "FPS refused the SPC: status={rejection} errorCode={}",
                reply
                    .get("errorCode")
                    .map(|value| value.to_string())
                    .unwrap_or_else(|| "-".into())
            ),
        ));
    }
    let ckc = reply
        .get("ckc")
        .and_then(|value| value.as_str())
        .ok_or_else(|| AuthError::Unexpected(200, "FPS without CKC".into()))?;
    let blob = base64::engine::general_purpose::STANDARD
        .decode(ckc.trim())
        .map_err(|error| AuthError::Unexpected(200, format!("CKC base64: {error}")))?;
    let message = am_fps::ckc::parse_ckc(&blob).map_err(fps_error)?;
    let key = am_fps::ckc::unwrap_ckc(
        &message,
        &materials.r1,
        &materials.anti_replay_seed,
        &materials.sk,
    )
    .map_err(fps_error)?;
    Ok(ContentKey {
        key: key.key,
        iv: key.iv,
    })
}

fn fps_error(error: am_fps::FpsError) -> AuthError {
    AuthError::Unexpected(200, format!("FairPlay: {error}"))
}
