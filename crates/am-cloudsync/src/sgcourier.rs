//! Uploads the user's own songs with the **SGCourier** protocol of the official Apple
//! Music client for Windows (AMPLibraryAgent 1.7.3).
//!
//! The sequence, as observed in the traffic of that client:
//!
//! 1. `shouldPreFingerprint` (empty plist, unsigned), best effort;
//! 2. `requestCloudLibraryUpdate` (UCGovernor) → upload URL and update-id;
//! 3. `POST url` (updateLibrary) with the full dictionary of the track;
//! 4. `checkCloudUpdateStatus`, polled until the server opens the SGCourier
//!    session (session-id and work URLs);
//! 5. `getLibraryUpdateResponse` → cloud-id of the song;
//! 6. a work loop driven by the server: `downloadRequests` → actions
//!    (`hash-track`, `prepare-fingerprint`, `upload-fingerprint`,
//!    `prepare-track`, `upload-track`) → report to `uploadResponses`; every
//!    answer can hold the next action.
//!
//! Assets (fingerprint and audio) are PUT to presigned AWS SigV4 URLs
//! (store-*.blobstore.apple.com) given by the server, with the `requiredHeaders` of the
//! action (Content-Type, Content-Length, Content-MD5, Date).
//!
//! The SAP signature (`X-Apple-ActionSignature`, a 510-byte envelope) goes with
//! requestCloudLibraryUpdate, updateLibrary, checkCloudUpdateStatus,
//! SGCourier/downloadRequests and SGCourier/uploadResponses. The envelope is `[02 |
//! nonce16 | prev16 | blob_len u32 | blob | tail]`: `am_auth::sap::sign` makes the first
//! 501 bytes, and the tail is the constant `0104040201000dab5e` of the Windows client.
//! With a signature, `signature-generation-capable` is true. The signed body is the gzip
//! sent on the wire; `AM_SAP_SIG_BODY=plain` signs the plist before compression.

use crate::error::CloudSyncError;
use crate::upload::{machine_name, TrackUpload};
use am_auth::adi::{self, State};
use am_auth::sap::{self, Platform};
use base64::Engine as _;
use flate2::write::GzEncoder;
use flate2::Compression;
use plist::Value;
use sha2::{Digest, Sha256};
use std::io::{Read, Write};
use std::path::Path;
use std::time::Duration;

/// Constant tail of the X-Apple-ActionSignature envelope of the Windows client, after
/// the 501 bytes of SAP.
const SAP_ACTION_TAIL: [u8; 9] = [0x01, 0x04, 0x04, 0x02, 0x01, 0x00, 0x0d, 0xab, 0x5e];

/// Debug log: prints only when AM_DEBUG is set.
macro_rules! dbg {
    ($($arg:tt)*) => {
        if std::env::var("AM_DEBUG").is_ok() {
            println!($($arg)*);
        }
    };
}

/// Host of the genius services (UCGovernor and SGCourier).
pub const GENIUS_BASE: &str = "https://genius-3.itunes.apple.com";

/// The exact User-Agent of the official client's agent.
pub const AGENT_USER_AGENT: &str =
    "AMPLibraryAgent/1.7.3 (Windows 10.0.26200 x64; x64) Chromium/159.0.4402.55 build/57 (dt:2)";

/// Audio codec declared for mp3 files (0x6D703327).
const AUDIO_CODEC_MP3: i64 = 1_836_082_535;

/// A key of a plist dictionary (`Value` has no `.get`).
pub(crate) fn vget<'a>(value: &'a Value, key: &str) -> Option<&'a Value> {
    value.as_dictionary().and_then(|d| d.get(key))
}

/// Copy of a text key.
pub(crate) fn vstr(value: &Value, key: &str) -> Option<String> {
    vget(value, key)
        .and_then(Value::as_string)
        .map(str::to_string)
}

/// Copy of an integer key.
pub(crate) fn vint(value: &Value, key: &str) -> Option<i64> {
    // In the actions of `updateAssets` numbers come as strings.
    let value = vget(value, key)?;
    value
        .as_signed_integer()
        .or_else(|| value.as_string()?.parse().ok())
}

/// Stage of the work, for the interface (spinner, percentages, outcome).
#[derive(Debug, Clone)]

pub enum UploadStage {
    /// Connecting to the services.
    Connecting,

    /// The library is sent and the server is working on it.
    LibrarySent,

    /// Waiting for the session to open (polling).
    Waiting { attempt: u32 },

    /// Running an action (hash, fingerprint, asset upload…).
    Working { action: String },

    /// Moving assets to the blobstore.
    Uploading { sent: u64, total: u64 },

    /// Done: the song has its cloud-id.
    Done { cloud_id: Option<String> },
}

/// Signed-in context for the genius requests.
pub(crate) struct SgContext {
    pub(crate) http: reqwest::Client,

    /// CUID of the cloud library.
    pub(crate) cuid: String,

    /// Troveid of the subscription, if known.
    pub(crate) troveid: Option<String>,

    /// What every body has in common, with the exact keys of the client.
    base: plist::Dictionary,

    /// Common headers; cookies are up to the HTTP jar of the session.
    pub(crate) dsid: String,

    token: String,

    storefront: String,

    guid: String,

    adi_state: State,

    tz_offset: i32,

    /// Live SAP session for X-Apple-ActionSignature, if its setup worked.
    sap: Option<sap::Session>,
}

impl SgContext {
    /// Headers of a genius request, named and ordered as the client does.
    pub(crate) fn headers(&self, cuid_override: bool) -> Vec<(String, String)> {
        let now = std::time::SystemTime::now();

        let mut headers = vec![
            ("User-Agent".into(), AGENT_USER_AGENT.to_string()),
            ("Accept-Language".into(), "en-us".into()),
            ("X-Apple-Store-Front".into(), self.storefront.clone()),
            ("X-Apple-Tz".into(), self.tz_offset.to_string()),
            ("X-Token".into(), self.token.clone()),
            (
                "X-Apple-Cuid".into(),
                if cuid_override {
                    self.cuid.clone()
                } else {
                    self.guid.clone()
                },
            ),
            (
                "X-Apple-I-MD".into(),
                adi::otp_header(&self.adi_state, now_seconds()).unwrap_or_default(),
            ),
            (
                "X-Apple-I-MD-M".into(),
                adi::machine_header(&self.adi_state),
            ),
            ("X-Apple-I-MD-RINFO".into(), "84215040".into()),
            ("Cache-Control".into(), "no-cache".into()),
            ("Connection".into(), "Keep-Alive".into()),
            ("Content-Type".into(), "application/x-apple-plist".into()),
        ];

        if let Ok(date) = http_date(now) {
            headers.push(("Date".into(), date));
        }

        headers
    }

    /// Copy of the base body: every request has its own dictionary.
    fn body_base(&self) -> Value {
        Value::Dictionary(self.base.clone())
    }
}

/// Opens the context: Store session, CUID/TID from cloud-info, base body.
pub(crate) async fn open_context(data_dir: &Path) -> Result<SgContext, CloudSyncError> {
    let session_store = am_applemusic::SessionStore::new(data_dir.join("session.json"));

    let loaded = session_store.load().ok_or_else(|| {
        CloudSyncError::Bag("session.json is missing: connect the account".into())
    })?;

    drop(loaded);

    let mut store = crate::session::refresh_saved_session(data_dir)
        .await?
        .ok_or_else(|| CloudSyncError::SignIn("no saved sign-in".into()))?;

    // Debug: cookie and token taken from files, for A/B tests.
    if let Ok(path) = std::env::var("AM_COOKIE_FILE") {
        if let Ok(text) = std::fs::read_to_string(&path) {
            store.cookie = Some(text.trim().to_string());

            eprintln!("[sgcourier] cookies taken from {path}");
        }
    }

    if let Ok(path) = std::env::var("AM_TOKEN_FILE") {
        if let Ok(text) = std::fs::read_to_string(&path) {
            store.password_token = text.trim().to_string();

            eprintln!("[sgcourier] token taken from {path}");
        }
    }

    let read_state = |name: &str| -> Result<State, CloudSyncError> {
        let text = std::fs::read_to_string(data_dir.join(name))
            .map_err(|e| CloudSyncError::Bag(format!("{name} can't be read: {e}")))?;

        State::from_json(&text).map_err(|e| CloudSyncError::Bag(format!("{name} is invalid: {e}")))
    };

    let device = read_state("auth_device.json")?;

    let (http, cookie_jar) = crate::http_client_with_jar()?;

    // Fills the jar with the cookies of the saved session. The answers of Genius update
    // it (dcloc with Domain=.itunes.apple.com, for example) and reqwest sends them with
    // the next requests, as the native client does.
    if let Some(cookie) = store.cookie.as_deref() {
        let url =
            reqwest::Url::parse("https://genius-3.itunes.apple.com/").expect("valid Apple URL");
        for pair in cookie
            .split(';')
            .map(str::trim)
            .filter(|pair| pair.contains('='))
        {
            cookie_jar.add_cookie_str(&format!("{pair}; Path=/; Domain=.itunes.apple.com"), &url);
        }
    }

    // CUID and TROVEID come from the cloud-info of enable, which can be repeated: the
    // server answers with the library already subscribed.
    let info = crate::upload::cloud_info_for(data_dir).await?;

    // Tests: CUID of the real library, from an environment variable.
    let cuid = std::env::var("AM_CUID").unwrap_or(info.cuid.clone());

    let troveid = info.troveid.clone();

    // SAP session that signs the requests (X-Apple-ActionSignature). The setup is
    // repeated at every start and is sent signed in (Store cookies, X-Token, CUID,
    // anisette). If it fails, go on without a signature, as the client does in its
    // degraded mode.
    let sap_headers: Vec<(String, String)> = vec![
        ("User-Agent".into(), AGENT_USER_AGENT.to_string()),
        ("Accept-Language".into(), "en-us".into()),
        ("X-Apple-Store-Front".into(), store.storefront.clone()),
        ("X-Apple-Tz".into(), local_tz_offset_seconds().to_string()),
        ("X-Token".into(), store.password_token.clone()),
        ("X-Apple-Cuid".into(), cuid.clone()),
        (
            "X-Apple-I-MD".into(),
            adi::otp_header(&device, now_seconds()).unwrap_or_default(),
        ),
        ("X-Apple-I-MD-M".into(), adi::machine_header(&device)),
        ("X-Apple-I-MD-RINFO".into(), "84215040".into()),
        ("Cookie".into(), store.cookie.clone().unwrap_or_default()),
    ];

    let sap_session = match sap::open_platform(
        &http,
        "https://s.mzstatic.com/sap/setupCert.plist",
        "https://fpinit.itunes.apple.com/v1/signSapSetup",
        Platform::Windows,
        &sap_headers,
    )
    .await
    {
        Ok(session) => Some(session),

        Err(e) => {
            eprintln!("[sgcourier] SAP setup failed ({e}); sending unsigned");

            None
        }
    };

    let mut base = plist::Dictionary::new();

    base.insert("auto-update".into(), Value::Boolean(true));

    base.insert("cloud-incremental-update".into(), Value::Boolean(true));

    base.insert("cloud-manual-update".into(), Value::Boolean(false));

    base.insert("cuid".into(), Value::String(cuid.clone()));

    base.insert("incremental".into(), Value::Boolean(false));

    base.insert(
        "itunes-match-protocol-version".into(),
        Value::Integer(16.into()),
    );

    base.insert("itunes-platform".into(), Value::String("Windows".into()));

    base.insert(
        "itunes-version".into(),
        Value::String(crate::genius::PROTOCOL_VERSION.into()),
    );

    base.insert("library-name".into(), Value::String(library_name()));

    base.insert("machine-name".into(), Value::String(machine_name()));

    base.insert("min-compatible-version".into(), Value::Integer(1.into()));

    base.insert(
        "min-itunes-match-compatible-version".into(),
        Value::Integer(4.into()),
    );

    base.insert("protocol-version".into(), Value::Integer(1.into()));

    // true with a signature, as in the real client; false without.
    base.insert(
        "signature-generation-capable".into(),
        Value::Boolean(sap_session.is_some()),
    );

    base.insert("sims-are-optional".into(), Value::Boolean(true));

    if let Some(tid) = &troveid {
        base.insert("troveid".into(), Value::String(tid.clone()));
    }

    Ok(SgContext {
        http,

        cuid,

        troveid,

        base,

        dsid: store.dsid.clone(),

        token: store.password_token.clone(),

        storefront: store.storefront.clone(),

        guid: store.guid.clone(),

        adi_state: device,

        tz_offset: local_tz_offset_seconds(),

        sap: sap_session,
    })
}

/// Gzip plist POST → plist answer.
pub(crate) async fn post_gzip(
    context: &SgContext,
    url: &str,
    body: &Value,
    sign: bool,
) -> Result<Value, CloudSyncError> {
    post_gzip_with_headers(context, url, body, sign, &[], false).await
}

async fn post_gzip_with_headers(
    context: &SgContext,
    url: &str,
    body: &Value,
    sign: bool,
    extra_headers: &[(String, String)],
    allow_empty: bool,
) -> Result<Value, CloudSyncError> {
    // AM_BODY_FILE: sends the content of a file as the body, for A/B tests.
    let xml = match std::env::var("AM_BODY_FILE") {
        Ok(path) => std::fs::read(&path)
            .map_err(|e| CloudSyncError::Bag(format!("AM_BODY_FILE {path}: {e}")))?,

        Err(_) => crate::genius::to_xml(body)?,
    };

    let gzipped = gzip(&xml)?;

    let mut headers = context.headers(true);
    headers.extend(extra_headers.iter().cloned());

    if sign {
        if let Some(session) = &context.sap {
            // The body is signed as it is sent (gzip by default); AM_SAP_SIG_BODY=plain
            // signs the bare plist.
            let signed: &[u8] = match std::env::var("AM_SAP_SIG_BODY").as_deref() {
                Ok("plain") => &xml,

                _ => &gzipped,
            };

            let mut envelope = session.sign(signed)?;

            envelope.extend_from_slice(&SAP_ACTION_TAIL);

            headers.push((
                "X-Apple-ActionSignature".into(),
                base64::engine::general_purpose::STANDARD.encode(&envelope),
            ));
        }
    }

    let mut request = context.http.post(url).body(gzipped);

    request = request.header("Content-Encoding", "gzip");

    let mut dump_headers = String::new();

    for (name, value) in headers.drain(..) {
        dump_headers.push_str(&format!("{name}: {value}\r\n"));

        request = request.header(name, value);
    }

    if let Ok(dump_path) = std::env::var("AM_DUMP_REQ") {
        let mut content = format!("POST {url}\r\n\r\n{dump_headers}\r\n").into_bytes();

        content.extend_from_slice(b"\r\n=== BODY XML ===\r\n");

        content.extend_from_slice(&xml);

        let _ = std::fs::write(&dump_path, content);
    }
    if let Ok(dir) = std::env::var("AM_DUMP_DIR") {
        use std::sync::atomic::{AtomicUsize, Ordering};
        static COUNT: AtomicUsize = AtomicUsize::new(0);
        let n = COUNT.fetch_add(1, Ordering::SeqCst);
        let mut content = format!("POST {url}\r\n\r\n{dump_headers}\r\n").into_bytes();
        content.extend_from_slice(b"\r\n=== BODY XML ===\r\n");
        content.extend_from_slice(&xml);
        let _ = std::fs::write(format!("{dir}/{n:04}.txt"), content);
    }

    let response = request
        .send()
        .await
        .map_err(|e| CloudSyncError::transport(&e))?;

    let status = response.status();

    let bytes = response
        .bytes()
        .await
        .map_err(|e| CloudSyncError::transport(&e))?;

    if let Ok(dir) = std::env::var("AM_DUMP_DIR") {
        use std::sync::atomic::{AtomicUsize, Ordering};
        static RCOUNT: AtomicUsize = AtomicUsize::new(0);
        let n = RCOUNT.fetch_add(1, Ordering::SeqCst);
        let _ = std::fs::write(format!("{dir}/resp_{n:04}.bin"), &bytes);
    }

    if !status.is_success() {
        return Err(CloudSyncError::Unexpected {
            status: status.as_u16(),

            body: String::from_utf8_lossy(&bytes).chars().take(400).collect(),
        });
    }

    // The answer can be gzip or plain.
    let text = if bytes.starts_with(&[0x1f, 0x8b]) {
        let mut decoder = flate2::read::GzDecoder::new(&bytes[..]);

        let mut out = Vec::new();

        decoder
            .read_to_end(&mut out)
            .map_err(|e| CloudSyncError::Plist(format!("unpacking the answer: {e}")))?;

        out
    } else {
        bytes.to_vec()
    };

    if allow_empty && text.is_empty() {
        return Ok(Value::Dictionary(plist::Dictionary::new()));
    }
    Value::from_reader(std::io::Cursor::new(text))
        .map_err(|e| CloudSyncError::Plist(format!("the answer can't be parsed: {e}")))
}

/// The value of a parameter in the query string of a URL.
fn query_param(url: &str, key: &str) -> Option<String> {
    let query = url.split('?').nth(1)?;
    for pair in query.split('&') {
        let mut it = pair.splitn(2, '=');
        let k = it.next().unwrap_or_default();
        if k == key {
            return Some(it.next().unwrap_or_default().to_string());
        }
    }
    None
}

/// 1+2: shouldPreFingerprint, which returns the updateLibrary URL of the session.
async fn should_pre_fingerprint(context: &SgContext) -> Option<String> {
    let url = format!(
        "{GENIUS_BASE}/SGCourier/shouldPreFingerprint/?dsid={}",
        context.dsid
    );

    let body = Value::Dictionary(plist::Dictionary::new());

    // PLAIN body (no gzip), unsigned.
    if let Ok(xml) = crate::genius::to_xml(&body) {
        let mut request = context.http.post(&url).body(xml);

        for (name, value) in context.headers(true) {
            request = request.header(name, value);
        }

        match request.send().await {
            Ok(response) => {
                let status = response.status();

                let bytes = response.bytes().await.unwrap_or_default();

                // The answer can be gzip: unpack it before parsing.
                let text_bytes = if bytes.starts_with(&[0x1f, 0x8b]) {
                    use std::io::Read as _;
                    let mut decoder = flate2::read::GzDecoder::new(&bytes[..]);
                    let mut out = Vec::new();
                    if decoder.read_to_end(&mut out).is_err() {
                        return None;
                    }
                    out
                } else {
                    bytes.to_vec()
                };

                let text = String::from_utf8_lossy(&text_bytes);

                tracing::info!(%status, body = %text, "shouldPreFingerprint");

                dbg!("[shouldPreFingerprint] http {status}: {text}");

                // The next calls use the `url` (of updateLibrary) and the `cuid` that
                // shouldPreFingerprint returned.
                let parsed = plist::Value::from_reader_xml(text.as_bytes()).ok()?;
                let upload_url = vstr(&parsed, "url").map(|s| s.to_string());
                if let Some(cuid) = vstr(&parsed, "cuid") {
                    dbg!("[shouldPreFingerprint] cuid={cuid}");
                }
                upload_url
            }

            Err(error) => {
                dbg!("[shouldPreFingerprint] error: {error}");
                None
            }
        }
    } else {
        None
    }
}

/// 3: requestCloudLibraryUpdate → (upload URL, short update-id).
async fn request_cloud_library_update(
    context: &SgContext,

    num_tracks: i64,
) -> Result<(String, String), CloudSyncError> {
    let mut body = context.body_base();

    let dict = body.as_dictionary_mut().expect("base is a dictionary");

    dict.insert("num-tracks".into(), Value::Integer(num_tracks.into()));

    let url = format!("{GENIUS_BASE}/WebObjects/UCGovernor.woa/wa/requestCloudLibraryUpdate");

    let response = post_gzip(context, &url, &body, true).await?;

    dbg!(
        "[rclu] answer: {}",
        preview(&response).chars().take(1200).collect::<String>()
    );

    let status = vint(&response, "status").unwrap_or(-1);

    if status != 0 {
        return Err(CloudSyncError::Bag(format!(
            "requestCloudLibraryUpdate status {status}: {}",
            preview(&response)
        )));
    }

    let url = vstr(&response, "url")
        .ok_or_else(|| CloudSyncError::Bag("requestCloudLibraryUpdate without url".into()))?;

    let update_id = vstr(&response, "update-id").unwrap_or_default();

    Ok((url, update_id))
}

/// 4: updateLibrary with the full dictionary of the song.
async fn send_library_update(
    context: &SgContext,

    upload_url: &str,

    track: &TrackUpload,
) -> Result<Value, CloudSyncError> {
    let mut body = context.body_base();

    let dict = body.as_dictionary_mut().expect("base is a dictionary");

    dict.insert(
        "persistent-library-id".into(),
        Value::String(persistent_library_id(&context.cuid)),
    );

    dict.insert("itre".into(), Value::Integer(0.into()));

    dict.insert(
        "tracks".into(),
        Value::Array(vec![track_dictionary(track)?]),
    );

    if let Ok(dump_path) = std::env::var("AM_DUMP_REQ") {
        if let Ok(xml) = crate::genius::to_xml(&body) {
            let _ = std::fs::write(format!("{dump_path}.library"), xml);
        }
    }

    let response = post_gzip(context, upload_url, &body, true).await?;

    let status = vint(&response, "status").unwrap_or(-1);

    if status != 0 {
        return Err(CloudSyncError::Bag(format!(
            "updateLibrary status {status}: {}",
            preview(&response)
        )));
    }

    // Respect the retry-in-ms of updateLibrary (5000, for example) before
    // checkCloudUpdateStatus: without the wait the server answers 4010.
    if let Some(retry) = vint(&response, "retry-in-ms") {
        dbg!("[updateLibrary] retry-in-ms={retry}; waiting as the real client does");

        tokio::time::sleep(Duration::from_millis(retry.clamp(1_000, 60_000) as u64)).await;
    }

    Ok(response)
}

/// 5: polls checkCloudUpdateStatus → SGCourier session.
async fn wait_for_session(
    context: &SgContext,

    update_id: &str,

    progress: &(dyn Fn(UploadStage) + Send + Sync),
) -> Result<Value, CloudSyncError> {
    let url = format!("{GENIUS_BASE}/WebObjects/UCGovernor.woa/wa/checkCloudUpdateStatus");

    let deadline = std::time::Instant::now() + Duration::from_secs(15 * 60);

    for attempt in 1..=120u32 {
        progress(UploadStage::Waiting { attempt });

        let mut body = context.body_base();

        body.as_dictionary_mut()
            .expect("base is a dictionary")
            .insert("update-id".into(), Value::String(update_id.to_string()));

        let response = post_gzip(context, &url, &body, true).await?;

        let status = vint(&response, "status").unwrap_or(-1);

        println!(
            "[poll] attempt {attempt} status={status} retry={:?} body={}",
            vint(&response, "retry-in-ms"),
            preview(&response).chars().take(300).collect::<String>()
        );

        let has_session = vget(&response, "session-id").is_some()
            && vget(&response, "download-requests-url").is_some();

        if has_session {
            return Ok(response);
        }

        // 0 = working, 4010/4030 = temporary, until the server opens the session: try
        // again after its retry-in-ms instead of failing at the first error.
        if status == 0 || status == 4010 || status == 4030 {
            if std::time::Instant::now() > deadline {
                return Err(CloudSyncError::Bag(
                    "the server did not open the upload session in time".into(),
                ));
            }

            // Respect the server's retry-in-ms (it can be 60 s while it works on the
            // song): the high clamp avoids hammering it.
            let retry = vint(&response, "retry-in-ms")
                .unwrap_or(5_000)
                .clamp(1_000, 90_000) as u64;

            tokio::time::sleep(Duration::from_millis(retry)).await;

            continue;
        }

        return Err(CloudSyncError::Bag(format!(
            "checkCloudUpdateStatus status {status}: {}",
            preview(&response)
        )));
    }

    Err(CloudSyncError::Bag(
        "the server did not open the upload session in time".into(),
    ))
}

/// 6: getLibraryUpdateResponse → cloud-id of the song, for the interface.
async fn fetch_cloud_ids_checked(
    context: &SgContext,
    additional_fields_url: &str,
) -> Result<Vec<(String, i64)>, CloudSyncError> {
    let body = context.body_base();
    let response = post_gzip(context, additional_fields_url, &body, false).await?;
    let status = vint(&response, "status").unwrap_or(-1);
    if status != 0 {
        return Err(CloudSyncError::Bag(format!(
            "getLibraryUpdateResponse status {status}: {}",
            preview(&response)
        )));
    }

    let ids = vget(&response, "tracks")
        .and_then(Value::as_array)
        .map(|tracks| {
            tracks
                .iter()
                .filter_map(|track| {
                    let pid = vstr(track, "persistent-id")?;
                    let cid = vint(track, "cloud-id")?;
                    Some((pid, cid))
                })
                .collect()
        })
        .unwrap_or_default();
    Ok(ids)
}

/// Best-effort read for the initial information; the final check uses
/// `fetch_cloud_ids_checked`, which doesn't hide the server's errors.
async fn fetch_cloud_ids(context: &SgContext, additional_fields_url: &str) -> Vec<(String, i64)> {
    fetch_cloud_ids_checked(context, additional_fields_url)
        .await
        .unwrap_or_default()
}

/// Offset of the audio after an ID3v2 tag, if there is one. The SHA256 of hash-track
/// covers the audio frames without the ID3 metadata; the MD5 and the PUT cover the whole
/// file.
fn id3v2_payload_offset(bytes: &[u8]) -> Option<usize> {
    if bytes.len() < 10 || &bytes[..3] != b"ID3" {
        return None;
    }
    let size = ((bytes[6] & 0x7f) as usize) << 21
        | ((bytes[7] & 0x7f) as usize) << 14
        | ((bytes[8] & 0x7f) as usize) << 7
        | (bytes[9] & 0x7f) as usize;
    let offset = 10usize.checked_add(size)?;
    (offset <= bytes.len()).then_some(offset)
}

pub(crate) struct WorkAsset {
    pub(crate) bytes: Vec<u8>,
    pub(crate) sha256: String,
    pub(crate) md5: String,
}

impl WorkAsset {
    fn build(bytes: Vec<u8>, hash_offset: usize) -> Self {
        let mut sha = Sha256::new();
        sha.update(&bytes[hash_offset..]);
        let sha256 = format!("{:X}", sha.finalize());
        let md5 = format!("{:X}", md5::compute(&bytes));
        Self { bytes, sha256, md5 }
    }

    pub(crate) fn new(bytes: Vec<u8>) -> Self {
        Self::build(bytes, 0)
    }

    fn new_audio(bytes: Vec<u8>) -> Self {
        let hash_offset = id3v2_payload_offset(&bytes).unwrap_or(0);
        Self::build(bytes, hash_offset)
    }

    fn hash_report(&self, hash_type: &str) -> plist::Dictionary {
        let mut asset = plist::Dictionary::new();
        asset.insert("hash-type".into(), Value::String(hash_type.into()));
        let hash = if hash_type == "md5" {
            &self.md5
        } else {
            &self.sha256
        };
        asset.insert("hash-value".into(), Value::String(hash.clone()));
        asset.insert("status".into(), Value::Integer(0.into()));
        asset
    }

    fn prepare_report(&self, upload_type: Option<&str>) -> plist::Dictionary {
        let mut asset = self.hash_report("md5");
        asset.insert(
            "file-size".into(),
            Value::Integer((self.bytes.len() as i64).into()),
        );
        if let Some(upload_type) = upload_type {
            asset.insert("upload-type".into(), Value::String(upload_type.into()));
        }
        asset
    }
}

pub(crate) fn response_asset(code: i64) -> plist::Dictionary {
    let mut asset = plist::Dictionary::new();
    asset.insert("response-code".into(), Value::Integer(code.into()));
    asset
}

fn asset_upload_info(action: &Value, asset: &str) -> Option<Value> {
    vget(action, "assets")
        .and_then(Value::as_dictionary)
        .and_then(|assets| assets.get(asset))
        .and_then(|asset| vget(asset, "upload-info"))
        .cloned()
}

pub(crate) fn has_asset_upload_info(action: &Value, asset: &str) -> bool {
    asset_upload_info(action, asset).is_some()
}

/// The assets asked for are those in `action.assets`. If the server uses the generic
/// form without `assets`, send audio and artwork.
fn asset_requested(action: &Value, asset: &str) -> bool {
    match vget(action, "assets").and_then(Value::as_dictionary) {
        Some(assets) => assets.contains_key(asset),
        None => true,
    }
}

pub(crate) fn all_work_completed(response: &Value) -> bool {
    vget(response, "all-work-completed")
        .and_then(Value::as_boolean)
        .unwrap_or(false)
}

async fn request_download(
    context: &SgContext,
    url: &str,
    session_id: i64,
    match_state: i64,
    sequence_id: Option<i64>,
    work_in_progress: bool,
) -> Result<Value, CloudSyncError> {
    let mut body = context.body_base();
    {
        let d = body.as_dictionary_mut().expect("base is a dictionary");
        d.insert("match-state".into(), Value::Integer(match_state.into()));
        d.insert("session-id".into(), Value::Integer(session_id.into()));
        if let Some(sequence_id) = sequence_id {
            d.insert("sequence-id".into(), Value::Integer(sequence_id.into()));
        }
        d.insert("work-in-progress".into(), Value::Boolean(work_in_progress));
    }
    post_gzip(context, url, &body, true).await
}

/// The server keeps the sequence-id of the session: don't increase it here.
fn response_sequence_id(response: &Value, current: Option<i64>) -> Option<i64> {
    vint(response, "sequence-id").or(current)
}

/// The flag follows the stage: once a fingerprint or audio is prepared there is an asset
/// to upload; after a hash or an upload it is idle again.
fn next_work_in_progress(action: &str, current: bool) -> bool {
    match action {
        "prepare-fingerprint" | "prepare-track" => true,
        "hash-track" | "upload-fingerprint" | "upload-track" | "complete" => false,
        _ => current,
    }
}

/// 7: SGCourier work loop, until the server has no more actions.
async fn run_work_loop(
    context: &SgContext,

    session: &Value,

    track: &TrackUpload,

    progress: &(dyn Fn(UploadStage) + Send + Sync),
) -> Result<Option<i64>, CloudSyncError> {
    let session_id = vint(session, "session-id").unwrap_or(0);

    let download_url = vstr(session, "download-requests-url")
        .ok_or_else(|| CloudSyncError::Bag("session without download-requests-url".into()))?;

    let upload_responses_url = vstr(session, "upload-responses-url")
        .ok_or_else(|| CloudSyncError::Bag("session without upload-responses-url".into()))?;

    // Audio and artwork are read once; their hashes go into every report.
    let audio = WorkAsset::new_audio(
        std::fs::read(&track.path)
            .map_err(|e| CloudSyncError::Bag(format!("the file can't be read: {e}")))?,
    );
    let artwork = track
        .artwork
        .clone()
        .filter(|bytes| !bytes.is_empty())
        .map(WorkAsset::new);

    // Queue of actions to run: (cloud-id, action).
    let mut pending: Vec<(i64, Value)> = Vec::new();

    let mut match_state: i64 = 12;
    let mut sequence_id: Option<i64> = None;

    let mut work_in_progress = false;

    // The fingerprint must live in the state of the future, not in a thread-local: a
    // Tokio task can change worker at every await.
    let mut fingerprint_blob: Option<Vec<u8>> = None;

    let mut cloud_id_seen: Option<i64> = None;

    let mut completed = false;

    // After every uploadResponses comes a downloadRequests, before the next report. If
    // the action is already queued, its PUT runs before this poll; if a poll is needed
    // to get it, that poll already is the one before the report.
    let mut poll_before_report = true;

    for round in 0..60u32 {
        if completed && pending.is_empty() {
            break;
        }

        // 1. With no pending actions, ask the server for work.
        if pending.is_empty() {
            let response = request_download(
                context,
                &download_url,
                session_id,
                match_state,
                sequence_id,
                work_in_progress,
            )
            .await?;
            sequence_id = response_sequence_id(&response, sequence_id);

            // The poll that finds the action can also be the one before the report: no
            // need for a second request.
            poll_before_report = false;
            if all_work_completed(&response) {
                completed = true;
            }
            pending.extend(extract_actions(&response));

            let back_off = vint(&response, "back-off-delay-in-ms")
                .unwrap_or(500)
                .clamp(200, 5_000) as u64;

            if pending.is_empty() {
                if completed {
                    break;
                }

                // The server is working: keep asking at intervals, without leaving the
                // session after a few rounds.
                if round > 40 {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(back_off.max(1_000))).await;
                continue;
            }

            tokio::time::sleep(Duration::from_millis(back_off)).await;
        }

        // 2. Run the pending actions (one report per group of cloud-ids).
        let mut reports: Vec<Value> = Vec::new();
        let mut reported_actions: Vec<String> = Vec::new();

        for (action_cloud_id, action) in pending.drain(..) {
            let name = vstr(&action, "action").unwrap_or_default();

            progress(UploadStage::Working {
                action: name.clone(),
            });

            if let Some(cid) = Some(action_cloud_id) {
                cloud_id_seen.get_or_insert(cid);
            }

            // `complete` comes from the server together with the final tokens and has no
            // uploadResponses report: go on with downloadRequests until
            // all-work-completed.
            if name == "complete" {
                continue;
            }

            let report = match name.as_str() {
                "hash-track" => {
                    let mut r = echo_action(&action);
                    r.insert("action".into(), Value::String("hash-track".into()));
                    let mut assets = plist::Dictionary::new();
                    if asset_requested(&action, "audio") {
                        assets.insert(
                            "audio".into(),
                            Value::Dictionary(audio.hash_report("sha256")),
                        );
                    }
                    if asset_requested(&action, "artwork") {
                        if let Some(artwork) = &artwork {
                            assets.insert(
                                "artwork".into(),
                                Value::Dictionary(artwork.hash_report("sha256")),
                            );
                        }
                    }
                    r.insert("assets".into(), Value::Dictionary(assets));
                    r
                }

                "prepare-fingerprint" => {
                    // Blob signature: from a file (AM_FP_FILE) in tests with a real
                    // fingerprint, synthetic otherwise.
                    let blob = match std::env::var("AM_FP_FILE")
                        .ok()
                        .and_then(|p| std::fs::read(p).ok())
                    {
                        Some(b) if !b.is_empty() => {
                            tracing::info!(len = b.len(), "fingerprint taken from AM_FP_FILE");
                            b
                        }
                        _ => synthetic_fingerprint(track.duration_ms),
                    };

                    let mut r = echo_action(&action);

                    r.insert("action".into(), Value::String("prepare-fingerprint".into()));

                    r.insert(
                        "file-size".into(),
                        Value::Integer((blob.len() as i64).into()),
                    );

                    r.insert(
                        "fingerprint-type".into(),
                        Value::String(
                            vstr(&action, "fingerprint-type").unwrap_or_else(|| "signature".into()),
                        ),
                    );

                    r.insert("hash-type".into(), Value::String("md5".into()));

                    r.insert(
                        "hash-value".into(),
                        Value::String(format!("{:X}", md5::compute(&blob)).to_uppercase()),
                    );

                    r.insert("status".into(), Value::Integer(0.into()));
                    r.insert("upload-type".into(), Value::String("clean".into()));

                    fingerprint_blob = Some(blob);

                    r
                }

                "upload-fingerprint" => {
                    let blob = fingerprint_blob.take().ok_or_else(|| {
                        CloudSyncError::Bag(
                            "upload-fingerprint without prepare-fingerprint: no fingerprint".into(),
                        )
                    })?;

                    let code = execute_presigned(context, &action, &blob, progress).await?;

                    // Poll after the PUT and before the report: it gives the server time
                    // to process the asset in the blobstore.
                    tokio::time::sleep(std::time::Duration::from_secs(8)).await;

                    let mut r = echo_action(&action);

                    r.insert("action".into(), Value::String("upload-fingerprint".into()));

                    // The server wants fingerprint-type in the report ("signature");
                    // without it, it answers "complete".
                    let fpt =
                        vstr(&action, "fingerprint-type").unwrap_or_else(|| "signature".into());
                    r.insert("fingerprint-type".into(), Value::String(fpt));

                    r.insert("response-code".into(), Value::Integer(code.into()));

                    r
                }

                "prepare-track" => {
                    let mut r = echo_action(&action);
                    r.insert("action".into(), Value::String("prepare-track".into()));
                    let mut assets = plist::Dictionary::new();
                    if asset_requested(&action, "audio") {
                        assets.insert(
                            "audio".into(),
                            Value::Dictionary(audio.prepare_report(Some("clean"))),
                        );
                    }
                    if asset_requested(&action, "artwork") {
                        if let Some(artwork) = &artwork {
                            assets.insert(
                                "artwork".into(),
                                Value::Dictionary(artwork.prepare_report(None)),
                            );
                        }
                    }
                    r.insert("assets".into(), Value::Dictionary(assets));
                    r
                }

                "upload-track" => {
                    let mut assets = plist::Dictionary::new();
                    let audio_has_asset = has_asset_upload_info(&action, "audio");
                    let audio_has_generic = vget(&action, "upload-info").is_some();
                    if audio_has_asset || audio_has_generic {
                        let code = if audio_has_asset {
                            execute_presigned_asset(
                                context,
                                &action,
                                "audio",
                                &audio.bytes,
                                progress,
                            )
                            .await?
                        } else {
                            execute_presigned(context, &action, &audio.bytes, progress).await?
                        };
                        assets.insert("audio".into(), Value::Dictionary(response_asset(code)));
                    }
                    if let Some(artwork) = &artwork {
                        if has_asset_upload_info(&action, "artwork") {
                            let code = execute_presigned_asset(
                                context,
                                &action,
                                "artwork",
                                &artwork.bytes,
                                progress,
                            )
                            .await?;
                            assets
                                .insert("artwork".into(), Value::Dictionary(response_asset(code)));
                        }
                    }
                    let mut r = echo_action(&action);
                    r.insert("action".into(), Value::String("upload-track".into()));
                    r.insert("assets".into(), Value::Dictionary(assets));
                    tokio::time::sleep(std::time::Duration::from_secs(8)).await;
                    r
                }

                other => {
                    tracing::info!(action = %other, "unhandled SGCourier action: reporting without data");

                    let mut r = echo_action(&action);

                    r.insert("action".into(), Value::String(other.to_string()));

                    r.insert("response-code".into(), Value::Integer(0.into()));

                    r
                }
            };

            match_state = match name.as_str() {
                // match-state stays 13 for hash-track, prepare-fingerprint AND
                // upload-fingerprint; it becomes 5 only after prepare-track.
                // upload-fingerprint does NOT change the state.
                "hash-track" | "prepare-fingerprint" | "upload-fingerprint" => 13,

                "prepare-track" | "upload-track" => 5,

                _ => match_state,
            };

            reported_actions.push(name.clone());

            // Group the reports by cloud-id.
            let existing = reports
                .iter_mut()
                .find(|r| vint(r, "cloud-id") == Some(action_cloud_id));

            if let Some(entry) = existing {
                if let Some(actions) = entry
                    .as_dictionary_mut()
                    .and_then(|d| d.get_mut("actions"))
                    .and_then(Value::as_array_mut)
                {
                    actions.push(Value::Dictionary(report));
                }
            } else {
                let mut item = plist::Dictionary::new();

                item.insert("cloud-id".into(), Value::Integer(action_cloud_id.into()));

                item.insert(
                    "actions".into(),
                    Value::Array(vec![Value::Dictionary(report)]),
                );

                reports.push(Value::Dictionary(item));
            }
        }

        // If the previous report needs the poll, do it after running the actions (audio
        // and artwork PUTs included) and before sending this report. The actions it
        // returns stay queued for the next round.
        if poll_before_report {
            let poll_response = request_download(
                context,
                &download_url,
                session_id,
                match_state,
                sequence_id,
                work_in_progress,
            )
            .await?;
            sequence_id = response_sequence_id(&poll_response, sequence_id);
            if all_work_completed(&poll_response) {
                completed = true;
            }
            pending.extend(extract_actions(&poll_response));
        }

        // `complete` actions have no report: go straight to a new downloadRequests.
        if reports.is_empty() {
            // If the poll has already found an action, it also counts as the poll before
            // its report; otherwise a new one is needed.
            poll_before_report = pending.is_empty();
            continue;
        }

        // 3. Send the reports; the answer can hold NEW actions.
        let mut body = context.body_base();

        {
            let d = body.as_dictionary_mut().expect("base is a dictionary");

            d.insert("match-state".into(), Value::Integer(match_state.into()));

            d.insert("session-id".into(), Value::Integer(session_id.into()));

            d.insert("work-in-progress".into(), Value::Boolean(false));

            d.insert("payload".into(), Value::Array(reports));
        }

        let response = post_gzip(context, &upload_responses_url, &body, true).await?;
        sequence_id = response_sequence_id(&response, sequence_id);
        if let Some(action) = reported_actions.last() {
            work_in_progress = next_work_in_progress(action, work_in_progress);
        }
        if all_work_completed(&response) {
            completed = true;
        }
        if let Ok(dump_path) = std::env::var("AM_DUMP_REQ") {
            if let Ok(xml) = crate::genius::to_xml(&body) {
                let _ = std::fs::write(format!("{dump_path}.upresponses"), xml);
            }
        }

        // No poll in between when the answer already holds prepare-track: go straight to
        // the report that prepares the song.
        let next = extract_actions(&response);
        let prepare_track_next = next
            .iter()
            .any(|(_, action)| vstr(action, "action").as_deref() == Some("prepare-track"));
        poll_before_report = !prepare_track_next;
        pending.extend(next);
    }

    if !completed {
        return Err(CloudSyncError::Bag(
            "the server did not confirm all-work-completed: upload not finished".into(),
        ));
    }

    Ok(cloud_id_seen)
}

/// A presigned operation read from the server's descriptor.
#[derive(Debug, Clone)]
struct PresignedOperation {
    method: reqwest::Method,
    endpoint: String,
    headers: Vec<(String, String)>,
    body: Vec<u8>,
}

fn set_presigned_header(headers: &mut Vec<(String, String)>, key: String, value: String) {
    if let Some((_, current)) = headers
        .iter_mut()
        .find(|(current, _)| current.eq_ignore_ascii_case(&key))
    {
        *current = value;
    } else {
        headers.push((key, value));
    }
}

/// Reads the body of a `content` operation: native descriptors use `byterange` for a
/// slice of the payload or `verbatim` for inline data.
fn presigned_body(operation: &Value, payload: &[u8]) -> Result<Vec<u8>, CloudSyncError> {
    let Some(content) = vget(operation, "content") else {
        // Some old actions have no content: keep the whole payload.
        return Ok(payload.to_vec());
    };
    let kind =
        vstr(content, "type").ok_or_else(|| CloudSyncError::Bag("content without type".into()))?;
    match kind.as_str() {
        "verbatim" => vget(content, "content")
            .and_then(Value::as_data)
            .map(|bytes| bytes.to_vec())
            .ok_or_else(|| {
                CloudSyncError::Bag("verbatim content without valid inline data".into())
            }),
        // The native parser treats every type other than `verbatim` as a byterange, and
        // `byterange` is the usual form.
        _ => {
            let offset = vint(content, "offset")
                .ok_or_else(|| CloudSyncError::Bag("byterange without offset".into()))?;
            let length = vint(content, "length")
                .ok_or_else(|| CloudSyncError::Bag("byterange without length".into()))?;
            if offset < 0 || length <= 0 {
                return Err(CloudSyncError::Bag(
                    "byterange with invalid offset or length".into(),
                ));
            }
            let start = offset as usize;
            let length = length as usize;
            let end = start
                .checked_add(length)
                .ok_or_else(|| CloudSyncError::Bag("byterange whose length overflows".into()))?;
            payload
                .get(start..end)
                .map(|bytes| bytes.to_vec())
                .ok_or_else(|| CloudSyncError::Bag("byterange past the end of the payload".into()))
        }
    }
}

fn presigned_content_is_verbatim(operation: &Value) -> bool {
    vget(operation, "content")
        .and_then(|content| vstr(content, "type"))
        .as_deref()
        == Some("verbatim")
}

fn presigned_header_value(
    header: &Value,
    body_len: usize,
    payload_md5: &str,
    now: std::time::SystemTime,
) -> Result<(String, String), CloudSyncError> {
    let key =
        vstr(header, "key").ok_or_else(|| CloudSyncError::Bag("header without key".into()))?;
    let supplied = vstr(header, "value");
    let generated = vget(header, "clientGenerated")
        .is_some_and(|value| value.as_boolean() == Some(true) || value.as_string() == Some("true"));
    let lower = key.to_ascii_lowercase();
    let value = match supplied {
        Some(value) => value,
        None if lower == "content-type" => "application/octet-stream".into(),
        None if lower == "content-length" => body_len.to_string(),
        None if lower == "content-md5" => payload_md5.to_string(),
        None if lower == "date" && generated => http_date(now)?,
        None if lower == "user-agent" => AGENT_USER_AGENT.to_string(),
        None => {
            return Err(CloudSyncError::Bag(format!(
                "header {key} without value or clientGenerated"
            )))
        }
    };
    // Content-Length must always describe the body really sent, even if the descriptor
    // holds an earlier value.
    let value = if lower == "content-length" {
        body_len.to_string()
    } else {
        value
    };
    Ok((key, value))
}

fn build_presigned_operation(
    operation: &Value,
    payload: &[u8],
    now: std::time::SystemTime,
) -> Result<PresignedOperation, CloudSyncError> {
    let method = vstr(operation, "method")
        .ok_or_else(|| CloudSyncError::Bag("operation without method".into()))?;
    let method = reqwest::Method::from_bytes(method.as_bytes())
        .map_err(|error| CloudSyncError::Bag(format!("invalid HTTP method: {error}")))?;
    let endpoint = vstr(operation, "endpoint")
        .ok_or_else(|| CloudSyncError::Bag("operation without endpoint".into()))?
        .replace("&amp;", "&");
    let body = presigned_body(operation, payload)?;
    let payload_md5 = base64_md5(&body);
    let mut headers = vec![
        ("User-Agent".to_string(), AGENT_USER_AGENT.to_string()),
        ("Accept-Encoding".to_string(), "gzip".to_string()),
        ("Cache-Control".to_string(), "no-cache".to_string()),
    ];
    for field in ["requiredHeaders", "optionalHeaders"] {
        if let Some(entries) = vget(operation, field).and_then(Value::as_array) {
            for header in entries {
                let (key, value) = presigned_header_value(header, body.len(), &payload_md5, now)?;
                set_presigned_header(&mut headers, key, value);
            }
        }
    }
    // In the native path byteranges get their Content-Length from the body; for
    // `verbatim` no header is made up.
    if vget(operation, "content").is_some() && !presigned_content_is_verbatim(operation) {
        set_presigned_header(
            &mut headers,
            "Content-Length".to_string(),
            body.len().to_string(),
        );
    }
    Ok(PresignedOperation {
        method,
        endpoint,
        headers,
        body,
    })
}

/// Runs the presigned PUT described by the action (upload-fingerprint or upload-track)
/// and returns the HTTP code.
async fn execute_presigned(
    context: &SgContext,
    action: &Value,
    payload: &[u8],
    progress: &(dyn Fn(UploadStage) + Send + Sync),
) -> Result<i64, CloudSyncError> {
    let upload_info = vget(action, "upload-info")
        .cloned()
        .or_else(|| {
            vget(action, "assets").and_then(|assets| {
                assets
                    .as_dictionary()
                    .and_then(|dict| dict.values().find_map(|v| vget(v, "upload-info").cloned()))
            })
        })
        .ok_or_else(|| CloudSyncError::Bag("upload action without upload-info".into()))?;

    let operations = vget(&upload_info, "operations")
        .and_then(Value::as_array)
        .ok_or_else(|| CloudSyncError::Bag("upload-info without operations".into()))?;
    let operation = operations
        .first()
        .ok_or_else(|| CloudSyncError::Bag("empty operations".into()))?;
    let operation = build_presigned_operation(operation, payload, std::time::SystemTime::now())?;

    let mut request = context
        .http
        .request(operation.method, &operation.endpoint)
        .body(operation.body.clone());
    for (name, value) in operation.headers {
        request = request.header(name, value);
    }

    progress(UploadStage::Uploading {
        sent: 0,
        total: operation.body.len() as u64,
    });

    let response = request
        .send()
        .await
        .map_err(|e| CloudSyncError::transport(&e))?;
    let status = response.status().as_u16();

    if !(200..300).contains(&status) {
        let body = response.text().await.unwrap_or_default();
        tracing::warn!(
            status,
            payload_len = operation.body.len(),
            "presigned PUT refused"
        );
        return Err(CloudSyncError::Unexpected {
            status,
            body: body.chars().take(300).collect(),
        });
    }

    Ok(status as i64)
}

pub(crate) async fn execute_presigned_asset(
    context: &SgContext,
    action: &Value,
    asset: &str,
    payload: &[u8],
    progress: &(dyn Fn(UploadStage) + Send + Sync),
) -> Result<i64, CloudSyncError> {
    let upload_info = asset_upload_info(action, asset)
        .ok_or_else(|| CloudSyncError::Bag(format!("asset {asset} without upload-info")))?;
    let mut wrapper = plist::Dictionary::new();
    wrapper.insert("upload-info".into(), upload_info);
    execute_presigned(context, &Value::Dictionary(wrapper), payload, progress).await
}

/// The actions in an answer (downloadRequests or uploadResponses): [(cloud-id, action)].
pub(crate) fn extract_actions(response: &Value) -> Vec<(i64, Value)> {
    let mut out = Vec::new();

    let Some(payload) = vget(response, "payload").and_then(Value::as_array) else {
        return out;
    };

    for item in payload {
        let cloud_id = vint(item, "cloud-id").unwrap_or(0);

        if let Some(actions) = vget(item, "actions").and_then(Value::as_array) {
            for action in actions {
                out.push((cloud_id, action.clone()));
            }
        }
    }

    out
}

/// Copies `response-data` (and other metadata) from the server's action into the report.
fn echo_action(action: &Value) -> plist::Dictionary {
    let mut report = plist::Dictionary::new();

    for key in [
        "response-data",
        "cloud-id",
        "duration",
        "timestamp",
        "resets",
    ] {
        if let Some(value) = vget(action, key) {
            report.insert(key.to_string(), value.clone());
        }
    }

    report
}

/// Synthetic fingerprint: a real header (magic 0xCAFE2580, version, payload-len) and an
/// empty payload as long as the song needs (a 12-byte entry every 64 ms).
fn synthetic_fingerprint(duration_ms: u64) -> Vec<u8> {
    let entries = (duration_ms / 64).max(1) as usize;

    let payload_len = entries * 12;

    let mut blob = Vec::with_capacity(48 + payload_len);

    // Header: the first 12 bytes (magic and version), then the key fields: payload-len
    // (little-endian u32 at offset 8) and the 0x43006010 flag.
    blob.extend_from_slice(&[
        0x80, 0x25, 0xfe, 0xca, 0x32, 0x3d, 0xbc, 0x12, 0xbc, 0x34, 0x00, 0x00,
    ]);

    blob.extend_from_slice(&(payload_len as u32).to_le_bytes());

    blob.extend_from_slice(&[0x10, 0x60, 0x00, 0x43]);

    blob.extend_from_slice(&[0u8; 16]); // reserved fields

    blob.extend_from_slice(&[0u8; 12]); // up to 48 bytes in all

    blob.resize(48 + payload_len, 0);

    blob
}

/// Base64 Content-MD5 of the payload.
fn base64_md5(data: &[u8]) -> String {
    use base64::Engine as _;

    let digest = md5::compute(data);

    base64::engine::general_purpose::STANDARD.encode(digest.0)
}

/// Compresses the body with gzip.
fn gzip(data: &[u8]) -> Result<Vec<u8>, CloudSyncError> {
    let mut encoder = GzEncoder::new(Vec::new(), Compression::default());

    encoder
        .write_all(data)
        .map_err(|e| CloudSyncError::Plist(format!("gzip: {e}")))?;

    encoder
        .finish()
        .map_err(|e| CloudSyncError::Plist(format!("gzip: {e}")))
}

/// HTTP date (RFC 1123) for the Date headers.
fn http_date(time: std::time::SystemTime) -> Result<String, CloudSyncError> {
    let seconds = time
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0);

    let dt = chrono::DateTime::from_timestamp(seconds, 0)
        .ok_or_else(|| CloudSyncError::Bag("invalid timestamp".into()))?;

    Ok(dt.format("%a, %d %b %Y %H:%M:%S GMT").to_string())
}

/// Data plist da SystemTime.
fn plist_date(time: std::time::SystemTime) -> Value {
    // The plist format has no fractions of a second: with non-zero nanoseconds the plist
    // crate prints them and the server can't parse the body. Cut to whole seconds.
    let secs = time
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);

    let time = std::time::UNIX_EPOCH + std::time::Duration::from_secs(secs);

    Value::Date(plist::Date::from(time))
}

/// persistent-library-id: 16 uppercase hex digits, always the same for a CUID.
fn persistent_library_id(cuid: &str) -> String {
    // The real client uses the `db-persistent-id` of the local iTunes library (iTunes
    // Library.plist), as 16 uppercase hex digits. It is read if present;
    // AM_LIBRARY_PERSISTENT_ID overrides it; the fallback is a hash of the CUID.
    if let Ok(v) = std::env::var("AM_LIBRARY_PERSISTENT_ID") {
        if !v.is_empty() {
            return v;
        }
    }

    if let Some(home) = std::env::var_os("USERPROFILE").or_else(|| std::env::var_os("HOME")) {
        let home = std::path::PathBuf::from(home);

        let candidates = [
            home.join("Music/iTunes/iTunes Library.plist"),
            home.join("Music/Apple Music/iTunes Library.plist"),
        ];

        for path in candidates {
            if let Ok(data) = std::fs::read(&path) {
                if let Ok(Value::Dictionary(dict)) =
                    plist::Value::from_reader(std::io::Cursor::new(data))
                {
                    if let Some(id) = dict
                        .get("db-persistent-id")
                        .and_then(Value::as_unsigned_integer)
                    {
                        return format!("{id:016X}");
                    }
                }
            }
        }
    }

    let mut hasher = Sha256::new();

    hasher.update(cuid.as_bytes());

    hasher.update(b"persistent-library");

    let out = hasher.finalize();

    out[..8].iter().map(|b| format!("{b:02X}")).collect()
}

/// persistent-id of the song: 16 uppercase hex digits, always the same.
pub fn track_persistent_id(local_id: &str) -> String {
    let mut hasher = Sha256::new();

    hasher.update(local_id.as_bytes());

    let out = hasher.finalize();

    out[..8].iter().map(|b| format!("{b:02X}")).collect()
}

/// album-id: a u64 that is always the same for an album name.
fn album_id(album: &str) -> u64 {
    let mut hasher = Sha256::new();

    hasher.update(album.as_bytes());

    let out = hasher.finalize();

    u64::from_be_bytes(out[..8].try_into().unwrap_or([0; 8]))
}

/// Dictionary of the track for updateLibrary, with the exact fields of the official
/// client.
fn track_dictionary(track: &TrackUpload) -> Result<Value, CloudSyncError> {
    let file = std::fs::metadata(&track.path)
        .map_err(|e| CloudSyncError::Bag(format!("the file can't be accessed: {e}")))?;

    let bytes = file.len() as i64;

    let modified = file
        .modified()
        .unwrap_or_else(|_| std::time::SystemTime::now());

    let path = Path::new(&track.path);
    let tags = am_meta::read_tags(path).ok();

    let filename = path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("track.mp3")
        .to_string();

    let format = path
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("mp3")
        .to_ascii_lowercase();

    let duration_ms = track.duration_ms.max(1) as i64;

    // Whole bitrate (the client says 128 for 1152313 bytes in 72 s).
    let bit_rate = ((bytes * 8) / duration_ms).clamp(8, 1_000) as i64;

    // Gapless: the client's standard constants for mp3, and estimated samples.
    // AM_GAPLESS_* override them to test the real values read from the file.
    let sample_rate = 44_100.0;

    let env_i64 = |name: &str, default: i64| -> i64 {
        std::env::var(name)
            .ok()
            .and_then(|v| v.parse().ok())
            .unwrap_or(default)
    };

    let gapless_duration = env_i64(
        "AM_GAPLESS_DURATION",
        ((duration_ms as f64) * sample_rate / 1000.0) as i64,
    );

    let gapless_delay = env_i64("AM_GAPLESS_DELAY", 528);

    let gapless_drain = env_i64("AM_GAPLESS_DRAIN", 924);

    let gapless_resynch = env_i64("AM_GAPLESS_RESYNCH", gapless_duration);

    let mut spec = plist::Dictionary::new();

    spec.insert("item-checked".into(), Value::Boolean(true));

    spec.insert("bit-rate".into(), Value::Integer(bit_rate.into()));

    spec.insert("cddb-fingerprint-not-avail".into(), Value::Boolean(true));

    spec.insert(
        "added-date".into(),
        plist_date(std::time::SystemTime::now()),
    );

    spec.insert(
        "gapless-duration".into(),
        Value::Integer(gapless_duration.into()),
    );

    spec.insert("filename".into(), Value::String(filename));

    let track_pid = std::env::var("AM_TRACK_PERSISTENT_ID")
        .ok()
        .filter(|v| !v.is_empty())
        .unwrap_or_else(|| track_persistent_id(&track.persistent_id));

    spec.insert("persistent-id".into(), Value::String(track_pid));

    spec.insert("duration".into(), Value::Integer(duration_ms.into()));

    spec.insert(
        "use-work-name-as-display-name".into(),
        Value::Boolean(false),
    );

    spec.insert("is-ams-video".into(), Value::Boolean(false));

    spec.insert("is-playlist-only".into(), Value::Boolean(false));

    spec.insert(
        "gapless-encoding-delay".into(),
        Value::Integer(gapless_delay.into()),
    );

    spec.insert("part-of-gapless-album".into(), Value::Boolean(false));

    // The `gappless-encoding-drain` typo is in the real client: keep it.
    spec.insert(
        "gappless-encoding-drain".into(),
        Value::Integer(gapless_drain.into()),
    );

    spec.insert("sample-rate".into(), Value::Real(sample_rate));

    spec.insert("item-name".into(), Value::String(track.title.clone()));

    spec.insert("compilation".into(), Value::Boolean(false));

    // Don't send lacks-cover-art: the artwork follows the work loop of the assets.
    spec.insert(
        "gapless-frame-resynch".into(),
        Value::Integer(gapless_resynch.into()),
    );

    if let Some(parent) = path
        .parent()
        .and_then(|p| p.file_name())
        .and_then(|n| n.to_str())
    {
        spec.insert("parent-dir".into(), Value::String(parent.to_string()));

        if let Some(grand) = path
            .parent()
            .and_then(|p| p.parent())
            .and_then(|p| p.file_name())
            .and_then(|n| n.to_str())
        {
            spec.insert("grandparent-dir".into(), Value::String(grand.to_string()));
        }
    }

    spec.insert("format".into(), Value::String(format.clone()));

    spec.insert(
        "gapless-heuristic".into(),
        Value::Integer(33_554_435i64.into()),
    );

    spec.insert("kind".into(), Value::String("song".into()));

    spec.insert("size".into(), Value::Integer(bytes.into()));

    spec.insert("audio-codec-sub-type".into(), Value::Integer(3.into()));

    let album_id_val = std::env::var("AM_ALBUM_ID")
        .ok()
        .and_then(|v| v.parse::<i64>().ok())
        .unwrap_or_else(|| album_id(&track.album) as i64);

    spec.insert("album-id".into(), Value::Integer(album_id_val.into()));

    spec.insert("show-composer-as-artist".into(), Value::Boolean(false));

    spec.insert(
        "gapless-encoding-drain".into(),
        Value::Integer(gapless_drain.into()),
    );

    spec.insert("album-rating-status".into(), Value::Integer(32.into()));

    spec.insert("modified-date".into(), plist_date(modified));

    spec.insert("bookmarkable".into(), Value::Boolean(false));

    spec.insert("audio-codec".into(), Value::Integer(AUDIO_CODEC_MP3.into()));

    spec.insert("valid-fields".into(), Value::Integer(255.into()));

    let artist = if track.artist.trim().is_empty() {
        tags.as_ref()
            .and_then(|tags| tags.artist.clone())
            .unwrap_or_else(|| track.artist.clone())
    } else {
        track.artist.clone()
    };
    if !artist.is_empty() {
        spec.insert("artist-name".into(), Value::String(artist));
    }

    if let Some(genre) = tags
        .as_ref()
        .and_then(|tags| tags.genre.clone())
        .filter(|genre| !genre.is_empty())
    {
        spec.insert("genre-name".into(), Value::String(genre));
    }
    if let Some(year) = tags.as_ref().and_then(|tags| tags.year) {
        spec.insert("year".into(), Value::Integer((year as i64).into()));
    }

    Ok(Value::Dictionary(spec))
}

/// Library name: "<lowercase user name>’s Library", with U+2019.
fn library_name() -> String {
    if let Some(home) = std::env::var_os("USERPROFILE").or_else(|| std::env::var_os("HOME")) {
        if let Some(name) = std::path::PathBuf::from(home)
            .file_name()
            .and_then(|n| n.to_str())
        {
            return format!("{}’s Library", name.to_lowercase());
        }
    }

    "chris’s Library".into()
}

fn now_seconds() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

fn local_tz_offset_seconds() -> i32 {
    chrono::Local::now().offset().local_minus_utc()
}

pub(crate) fn preview(value: &Value) -> String {
    let mut xml = Vec::new();

    if value.to_writer_xml(&mut xml).is_ok() {
        String::from_utf8_lossy(&xml).chars().take(1500).collect()
    } else {
        format!("{value:?}")
    }
}

/// FULL upload of a song with the SGCourier protocol.
pub async fn upload_track(
    data_dir: &Path,

    track: &TrackUpload,

    progress: &(dyn Fn(UploadStage) + Send + Sync),
) -> Result<crate::upload::UploadOutcome, CloudSyncError> {
    progress(UploadStage::Connecting);

    let context = open_context(data_dir).await?;

    dbg!(
        "[ctx] cuid={} troveid={:?} dsid={}",
        context.cuid,
        context.troveid,
        context.dsid
    );

    let spf_url = should_pre_fingerprint(&context).await;

    // 3: opens the cloud session (num-tracks = 1).
    // AM_RESUME_UPLOAD_URL and AM_RESUME_UPDATE_ID resume an update already open,
    // to complete it and free the CUID without opening another.
    let (upload_url, update_id) = match (
        std::env::var("AM_RESUME_UPLOAD_URL"),
        std::env::var("AM_RESUME_UPDATE_ID"),
    ) {
        (Ok(u), Ok(id)) => {
            dbg!("[resume] update open {id}");

            (u, id)
        }

        _ => {
            // The real client uses the updateLibrary URL returned by
            // shouldPreFingerprint (with the cuid and update-id of the session prepared
            // for the fingerprint); otherwise it opens a new update with
            // requestCloudLibraryUpdate.
            if let Some(u) = spf_url {
                let id = query_param(&u, "update-id").unwrap_or_default();

                dbg!("[shouldPreFingerprint] using url={u} update-id={id}");

                (u, id)
            } else {
                request_cloud_library_update(&context, 1).await?
            }
        }
    };

    dbg!("[update] url={upload_url} update-id={update_id}");

    tracing::info!(%upload_url, %update_id, "cloud session open");

    // 4: the library with the track.
    send_library_update(&context, &upload_url, track).await?;

    progress(UploadStage::LibrarySent);

    // 5: waits for the SGCourier session.
    let session = wait_for_session(&context, &update_id, progress).await?;

    // 6: cloud-id (best effort, for the interface).
    let additional = vstr(&session, "additional-fields-url");
    let mut known_cloud_id = None;

    if let Some(url) = &additional {
        let ids = fetch_cloud_ids(&context, url).await;

        if let Some((pid, cid)) = ids.first() {
            if pid == &track_persistent_id(&track.persistent_id) {
                known_cloud_id = Some(*cid);
            }

            tracing::info!(cloud_id = cid, "cloud-id assigned");
        }
    }

    // 7: work loop (hash, fingerprint, asset uploads).
    let cloud_id = run_work_loop(&context, &session, track, progress).await?;

    // Use the cloud-id already read when opening, and stop at all-work-completed: no
    // second getLibraryUpdateResponse.
    let final_cloud: Option<String> = cloud_id
        .map(|c| c.to_string())
        .or_else(|| known_cloud_id.map(|c| c.to_string()));

    progress(UploadStage::Done {
        cloud_id: final_cloud.clone(),
    });

    Ok(crate::upload::UploadOutcome {
        cuid: context.cuid.clone(),

        troveid: context.troveid.clone(),

        status: 0,

        message: match &final_cloud {
            Some(id) => format!("upload finished (cloud-id {id})"),

            None => "upload finished".into(),
        },

        cloud_id: final_cloud,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    #[test]
    fn work_asset_reports_contain_native_hashes_and_sizes() {
        let asset = WorkAsset::new(b"audio".to_vec());
        let sha = Value::Dictionary(asset.hash_report("sha256"));
        assert_eq!(vstr(&sha, "hash-type"), Some("sha256".to_string()));
        assert_eq!(vstr(&sha, "hash-value"), Some(asset.sha256.clone()));
        assert_eq!(vint(&sha, "status"), Some(0));
        assert_eq!(asset.sha256.len(), 64);
        assert_eq!(asset.md5.len(), 32);

        let prepared = Value::Dictionary(asset.prepare_report(Some("clean")));
        assert_eq!(vstr(&prepared, "hash-type"), Some("md5".to_string()));
        assert_eq!(vstr(&prepared, "hash-value"), Some(asset.md5.clone()));
        assert_eq!(vint(&prepared, "file-size"), Some(5));
        assert_eq!(vstr(&prepared, "upload-type"), Some("clean".to_string()));
        let response = Value::Dictionary(response_asset(200));
        assert_eq!(vint(&response, "response-code"), Some(200));
    }

    #[test]
    fn audio_hash_skips_id3v2_but_upload_md5_covers_the_whole_file() {
        let payload = b"audio-frame-data";
        let mut bytes = b"ID3\x04\x00\x00\x00\x00\x00\x03".to_vec();
        bytes.extend_from_slice(b"tag");
        bytes.extend_from_slice(payload);

        let asset = WorkAsset::new_audio(bytes.clone());
        let mut sha = Sha256::new();
        sha.update(payload);
        assert_eq!(asset.sha256, format!("{:X}", sha.finalize()));
        assert_eq!(asset.md5, format!("{:X}", md5::compute(&bytes)));
        assert_eq!(asset.bytes, bytes);
    }

    #[test]
    fn asset_upload_info_is_selected_by_name() {
        let mut audio = plist::Dictionary::new();
        audio.insert("upload-info".into(), Value::String("audio-info".into()));
        let mut artwork = plist::Dictionary::new();
        artwork.insert("upload-info".into(), Value::String("artwork-info".into()));
        let mut assets = plist::Dictionary::new();
        assets.insert("audio".into(), Value::Dictionary(audio));
        assets.insert("artwork".into(), Value::Dictionary(artwork));
        let mut action = plist::Dictionary::new();
        action.insert("assets".into(), Value::Dictionary(assets));
        let action = Value::Dictionary(action);

        assert_eq!(
            asset_upload_info(&action, "audio"),
            Some(Value::String("audio-info".into()))
        );
        assert_eq!(
            asset_upload_info(&action, "artwork"),
            Some(Value::String("artwork-info".into()))
        );
        assert!(!has_asset_upload_info(&action, "missing"));
    }

    #[test]
    fn native_asset_selection_and_completion_are_respected() {
        let mut artwork = plist::Dictionary::new();
        artwork.insert("hash-type".into(), Value::String("md5".into()));
        let mut assets = plist::Dictionary::new();
        assets.insert("artwork".into(), Value::Dictionary(artwork));
        let mut action = plist::Dictionary::new();
        action.insert("assets".into(), Value::Dictionary(assets));
        let action = Value::Dictionary(action);

        assert!(!asset_requested(&action, "audio"));
        assert!(asset_requested(&action, "artwork"));

        let mut response = plist::Dictionary::new();
        response.insert("all-work-completed".into(), Value::Boolean(true));
        assert!(all_work_completed(&Value::Dictionary(response)));
    }

    #[test]
    fn download_state_follows_server_sequence_and_native_phase() {
        let mut response = plist::Dictionary::new();
        response.insert("sequence-id".into(), Value::Integer(1.into()));
        let response = Value::Dictionary(response);
        assert_eq!(response_sequence_id(&response, None), Some(1));
        assert_eq!(
            response_sequence_id(&Value::Dictionary(plist::Dictionary::new()), Some(1)),
            Some(1)
        );

        assert!(!next_work_in_progress("hash-track", true));
        assert!(next_work_in_progress("prepare-fingerprint", false));
        assert!(next_work_in_progress("prepare-track", false));
        assert!(!next_work_in_progress("upload-fingerprint", true));
        assert!(!next_work_in_progress("upload-track", true));
    }

    fn presigned_test_operation(content: Value) -> Value {
        let mut md5 = plist::Dictionary::new();
        md5.insert("key".into(), Value::String("Content-MD5".into()));
        md5.insert("value".into(), Value::String("server-md5".into()));
        let mut length = plist::Dictionary::new();
        length.insert("key".into(), Value::String("Content-Length".into()));
        length.insert("value".into(), Value::String("999".into()));
        let mut user_agent = plist::Dictionary::new();
        user_agent.insert("key".into(), Value::String("User-Agent".into()));
        user_agent.insert("clientGenerated".into(), Value::Boolean(true));
        let mut operation = plist::Dictionary::new();
        operation.insert("method".into(), Value::String("POST".into()));
        operation.insert(
            "endpoint".into(),
            Value::String("https://example.invalid/upload?a=1&amp;b=2".into()),
        );
        operation.insert("content".into(), content);
        operation.insert(
            "requiredHeaders".into(),
            Value::Array(vec![Value::Dictionary(md5), Value::Dictionary(length)]),
        );
        operation.insert(
            "optionalHeaders".into(),
            Value::Array(vec![Value::Dictionary(user_agent)]),
        );
        Value::Dictionary(operation)
    }

    #[test]
    fn presigned_byterange_and_optional_headers_match_descriptor() {
        let mut content = plist::Dictionary::new();
        content.insert("type".into(), Value::String("byterange".into()));
        content.insert("offset".into(), Value::Integer(1.into()));
        content.insert("length".into(), Value::Integer(3.into()));
        let operation = presigned_test_operation(Value::Dictionary(content));
        let built = build_presigned_operation(
            &operation,
            &[0, 1, 2, 3, 4, 5],
            std::time::SystemTime::UNIX_EPOCH,
        )
        .expect("operation");
        assert_eq!(built.method, reqwest::Method::POST);
        assert_eq!(built.endpoint, "https://example.invalid/upload?a=1&b=2");
        assert_eq!(built.body, vec![1, 2, 3]);
        let header = |name: &str| {
            built
                .headers
                .iter()
                .find(|(key, _)| key.eq_ignore_ascii_case(name))
                .map(|(_, value)| value.as_str())
        };
        assert_eq!(header("Content-MD5"), Some("server-md5"));
        assert_eq!(header("Content-Length"), Some("3"));
        assert_eq!(header("User-Agent"), Some(AGENT_USER_AGENT));
    }

    #[test]
    fn presigned_non_verbatim_type_uses_byterange_path() {
        let mut content = plist::Dictionary::new();
        content.insert("type".into(), Value::String("future-range-form".into()));
        content.insert("offset".into(), Value::Integer(1.into()));
        content.insert("length".into(), Value::Integer(2.into()));
        let operation = presigned_test_operation(Value::Dictionary(content));
        let built =
            build_presigned_operation(&operation, &[0, 1, 2, 3], std::time::SystemTime::UNIX_EPOCH)
                .expect("unknown content type follows native byterange path");
        assert_eq!(built.body, vec![1, 2]);
        assert!(built
            .headers
            .iter()
            .any(|(key, value)| key.eq_ignore_ascii_case("Content-Length") && value == "2"));
    }

    #[test]
    fn presigned_verbatim_uses_inline_data() {
        let mut content = plist::Dictionary::new();
        content.insert("type".into(), Value::String("verbatim".into()));
        content.insert("content".into(), Value::Data(vec![9, 8, 7]));
        let mut operation = presigned_test_operation(Value::Dictionary(content));
        operation
            .as_dictionary_mut()
            .expect("operation dictionary")
            .insert("requiredHeaders".into(), Value::Array(Vec::new()));
        let built =
            build_presigned_operation(&operation, &[1, 2, 3], std::time::SystemTime::UNIX_EPOCH)
                .expect("operation");
        assert_eq!(built.body, vec![9, 8, 7]);
        assert!(!built
            .headers
            .iter()
            .any(|(key, _)| key.eq_ignore_ascii_case("Content-Length")));
    }

    #[test]
    fn presigned_accepts_numbers_and_flags_sent_as_strings() {
        let mut content = plist::Dictionary::new();
        content.insert("type".into(), Value::String("byterange".into()));
        content.insert("offset".into(), Value::String("1".into()));
        content.insert("length".into(), Value::String("2".into()));
        let mut operation = plist::Dictionary::new();
        operation.insert("content".into(), Value::Dictionary(content));
        let body = presigned_body(&Value::Dictionary(operation), b"abcd").expect("body");
        assert_eq!(body, b"bc");

        let mut header = plist::Dictionary::new();
        header.insert("key".into(), Value::String("Date".into()));
        header.insert("clientGenerated".into(), Value::String("true".into()));
        let now = std::time::SystemTime::now();
        assert!(presigned_header_value(&Value::Dictionary(header), 0, "", now).is_ok());
    }

    #[test]
    fn presigned_rejects_out_of_bounds_byterange() {
        let mut content = plist::Dictionary::new();
        content.insert("type".into(), Value::String("byterange".into()));
        content.insert("offset".into(), Value::Integer(4.into()));
        content.insert("length".into(), Value::Integer(3.into()));
        let operation = presigned_test_operation(Value::Dictionary(content));
        assert!(build_presigned_operation(
            &operation,
            &[0, 1, 2, 3, 4],
            std::time::SystemTime::UNIX_EPOCH,
        )
        .is_err());
    }

    #[test]
    fn track_dictionary_keeps_artist_and_does_not_claim_missing_cover() {
        let path =
            PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../am-audio/tests/assets/upload.mp3");
        let track = TrackUpload {
            persistent_id: "local:1".into(),
            title: "Title".into(),
            artist: "Artist".into(),
            album: "Album".into(),
            duration_ms: 1_000,
            path,
            artwork: Some(vec![1, 2, 3]),
        };
        let value = track_dictionary(&track).expect("track dictionary");
        let dictionary = value.as_dictionary().expect("dictionary");
        assert_eq!(
            dictionary.get("artist-name").and_then(Value::as_string),
            Some("Artist")
        );
        assert!(!dictionary.contains_key("lacks-cover-art"));
    }
}
