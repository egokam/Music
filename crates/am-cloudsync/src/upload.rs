//! Connection to the cloud library of the account, and the song to upload to it. The
//! upload itself is in `sgcourier.rs`:
//!
//! 1. Windows Store session (`store_windows` in session.json, cookies included);
//! 2. versioned bag → URLs of the services;
//! 3. `cloudLibrary/enable` (AddComputer) → `cloud-info` dictionary with the CUID (and
//!    the TID if already subscribed) assigned by the server.

use crate::account::{self, CloudAccountInfo};
use crate::anisette::{self, Family};
use crate::bag::LibraryBag;
use crate::error::CloudSyncError;
use crate::genius;
use crate::sap;
use am_auth::adi::State;
use plist::Value;
use std::path::Path;

/// A song of this computer to upload to the cloud.
#[derive(Debug, Clone)]
pub struct TrackUpload {
    pub persistent_id: String,
    pub title: String,
    pub artist: String,
    pub album: String,
    pub duration_ms: u64,
    pub path: std::path::PathBuf,
    /// Embedded or custom image to upload as the artwork asset.
    pub artwork: Option<Vec<u8>>,
}

/// Outcome of the upload conversation.
#[derive(Debug, Clone)]
pub struct UploadOutcome {
    /// CUID of the cloud library (from enable or the answer).
    pub cuid: String,
    /// Trove ID of the match subscription, if there is one.
    pub troveid: Option<String>,
    /// `status` of the last answer of the server.
    pub status: i64,
    /// State in words, for the interface.
    pub message: String,
    /// Cloud-id the server gave the song (SGCourier), if known.
    pub cloud_id: Option<String>,
}

/// Connection to the cloud services: Windows session, anisette, bag, SAP.
pub struct CloudConnection {
    pub(crate) http: reqwest::Client,
    pub(crate) identity: anisette::UcIdentity,
    pub(crate) bag: LibraryBag,
    pub(crate) sap: Option<sap::SapContext>,
}

/// Opens the connection: `store_windows` session (with cookies), ADI states, versioned
/// bag and SAP session.
pub(crate) async fn connect(data_dir: &Path) -> Result<(CloudConnection, State), CloudSyncError> {
    let session_store = am_applemusic::SessionStore::new(data_dir.join("session.json"));
    let loaded = session_store.load().ok_or_else(|| {
        CloudSyncError::Bag("session.json is missing: connect the account".into())
    })?;
    drop(loaded);
    // Without a Windows session (or without cookies) it is renewed with the saved
    // credentials, as the user would by signing in again.
    let store = crate::session::refresh_saved_session(data_dir)
        .await?
        .ok_or_else(|| CloudSyncError::SignIn("no saved sign-in".into()))?;
    let read_state = |name: &str| -> Result<State, CloudSyncError> {
        let text = std::fs::read_to_string(data_dir.join(name))
            .map_err(|e| CloudSyncError::Bag(format!("{name} can't be read: {e}")))?;
        State::from_json(&text).map_err(|e| CloudSyncError::Bag(format!("{name} is invalid: {e}")))
    };
    // Anisette: the windows/auth provisioning rules the Store requests, as in the real
    // client.
    let device = read_state("auth_device.json")?;
    let store_device = read_state("store_device.json")?;
    let http = crate::http_client()?;
    let timezone = tz_name();
    let mut identity = anisette::UcIdentity::new(store.clone(), device.clone(), timezone);
    identity = identity.with_windows_adi(device);
    identity.tz_offset_seconds = local_tz_offset_seconds();
    let bag = LibraryBag::fetch(&http).await?;
    let headers = anisette::uc_headers_family(&identity, now_seconds(), Family::Amd)?;
    let sap = match sap::SapContext::open(&http, &bag, &headers).await {
        Ok(context) => Some(context),
        Err(e) => {
            tracing::warn!("SAP session not opened ({e})");
            None
        }
    };
    Ok((
        CloudConnection {
            http,
            identity,
            bag,
            sap,
        },
        store_device,
    ))
}

/// Signs the body and adds the signature headers (X-Apple-*-Action/Data).
fn signed_headers(
    connection: &CloudConnection,
    body: &[u8],
    action: &str,
    amd: bool,
) -> Vec<(String, String)> {
    if let Some(sap) = &connection.sap {
        match sap.signature_headers_for(body, action, amd) {
            Ok(extra) => return extra,
            Err(e) => tracing::warn!("SAP signature failed ({e}); going on without it"),
        }
    }
    Vec::new()
}

/// Turns on the cloud library and gets the CUID/TID, following the dialog if there is
/// one.
pub(crate) async fn ensure_enabled(
    connection: &CloudConnection,
    machine_guid: &str,
) -> Result<CloudAccountInfo, CloudSyncError> {
    let enable_url = connection
        .bag
        .url("cloud-add-computer")
        .ok_or_else(|| CloudSyncError::Bag("bag without cloud-add-computer".into()))?;
    let headers = anisette::uc_headers_family(&connection.identity, now_seconds(), Family::Amd)?;
    let body = account::store_request_body();
    let body_bytes = genius::to_xml(&body)?;
    let mut signed = headers.clone();
    signed.extend(signed_headers(connection, &body_bytes, "SP", true));
    let mut response =
        account::enable_cloud_library(&connection.http, enable_url, machine_guid, &signed).await?;
    // Authorization dialog: the client presses "OK" by running its Goto.
    for _ in 0..3 {
        let Some(goto_url) = account::dialog_goto_url(&response) else {
            break;
        };
        let body = account::store_request_body();
        let body_bytes = genius::to_xml(&body)?;
        let mut goto_headers = headers.clone();
        goto_headers.extend(signed_headers(connection, &body_bytes, "SP", true));
        response = account::perform_dialog_goto(&connection.http, &goto_url, &goto_headers).await?;
    }
    CloudAccountInfo::from_response(&response)
        .inspect(|info| {
            tracing::info!(
                cuid_len = info.cuid.len(),
                troveid_present = info.troveid.is_some(),
                "cloud-info received from enable"
            );
        })
        .ok_or_else(|| {
            let preview = plist_preview(&response);
            CloudSyncError::Rejected(preview)
        })
}

/// Opens the connection and turns on the library. An expired session is renewed and
/// tried again once.
pub(crate) async fn connect_enabled(
    data_dir: &Path,
) -> Result<(CloudConnection, CloudAccountInfo), CloudSyncError> {
    let (connection, _store_device) = connect(data_dir).await?;
    let machine_guid = connection.identity.store.guid.clone();
    match ensure_enabled(&connection, &machine_guid).await {
        Ok(info) => Ok((connection, info)),
        Err(
            error @ (CloudSyncError::Rejected(_)
            | CloudSyncError::Unexpected {
                status: 401 | 403, ..
            }),
        ) => {
            tracing::info!(%error, "Windows Store session expired: renewing it");
            crate::session::replace_rejected_session(data_dir, &connection.identity.store).await?;
            let (connection, _store_device) = connect(data_dir).await?;
            let machine_guid = connection.identity.store.guid.clone();
            let info = ensure_enabled(&connection, &machine_guid).await?;
            Ok((connection, info))
        }
        Err(error) => Err(error),
    }
}

/// CUID/TID of the cloud library for the SGCourier flow: opens the connection and runs
/// enable, which can be repeated, to get the cloud-info.
pub async fn cloud_info_for(data_dir: &Path) -> Result<CloudAccountInfo, CloudSyncError> {
    connect_enabled(data_dir).await.map(|(_, info)| info)
}

/// Uploads a song of the user: the whole conversation.
///
/// requestCloudLibraryUpdate → updateLibrary → checkCloudUpdateStatus → loop of actions
/// (hash-track, fingerprint, upload of presigned assets).
pub async fn upload_track(
    data_dir: &Path,
    track: &TrackUpload,
) -> Result<UploadOutcome, CloudSyncError> {
    let noop = |_stage: crate::sgcourier::UploadStage| {};
    crate::sgcourier::upload_track(data_dir, track, &noop).await
}

/// Text preview of a plist answer, for error messages.
pub fn plist_preview(value: &Value) -> String {
    let mut xml = Vec::new();
    let ok = value.to_writer_xml(&mut xml).is_ok();
    let text = if ok {
        String::from_utf8_lossy(&xml).into_owned()
    } else {
        format!("{value:?}")
    };
    text.chars().take(300).collect()
}

pub(crate) fn now_seconds() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

fn local_tz_offset_seconds() -> i32 {
    chrono::Local::now().offset().local_minus_utc()
}

fn tz_name() -> String {
    chrono::Local::now().format("%Z").to_string()
}

pub fn machine_name() -> String {
    std::env::var("COMPUTERNAME")
        .or_else(|_| std::env::var("HOSTNAME"))
        .unwrap_or_else(|_| "RustMusic".into())
}
