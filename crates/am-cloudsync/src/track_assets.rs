//! Custom lyrics and cover of a song already in the cloud library.
//!
//! To Apple these are files, not tags. The official client uploads them with an
//! SGCourier conversation of their own (`CloudAssetUploadConversation`):
//!
//! 1. `updateAssets` declares `cloud-ids` and, for every file, hashes and size;
//!    the answer has the work URLs;
//! 2. `downloadRequests` returns the `upload-track` actions, with a presigned
//!    `upload-info` for every file;
//! 3. after the PUTs, `uploadResponses` reports how they went;
//! 4. `downloadRequests` is asked again until `all-work-completed`.
//!
//! The server then stores the SHA-256 of the file in the song (`aeCt` for the lyrics,
//! `aeCT` for the cover).
//!
//! Removal is a DAAP edit instead: see [`crate::daap::DaapClient::remove_track_asset`].
//! Without custom lyrics, those of Apple Music come back; without a custom cover the
//! song has NO cover, so the catalogue image must be uploaded again to restore it.

use crate::daap::{CloudAssetInfo, CloudAssetRequestType, DaapClient};
use crate::error::CloudSyncError;
use crate::sgcourier::{
    all_work_completed, execute_presigned_asset, extract_actions, has_asset_upload_info,
    open_context, post_gzip, preview, response_asset, vget, vint, vstr, SgContext, WorkAsset,
};
use plist::{Dictionary, Value};
use std::path::Path;
use std::time::Duration;

/// Longest time for the whole conversation.
const DEADLINE: Duration = Duration::from_secs(120);

/// File to upload for a song; `None` keeps the current one.
#[derive(Debug, Clone, Default)]
pub struct TrackAssets {
    /// Plain text, one line per verse.
    pub lyrics: Option<String>,
    /// JPEG or PNG image.
    pub artwork: Option<Vec<u8>>,
}

/// Whose files they are: only the name of the action to report changes (`upload-track` /
/// `upload-playlist`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Owner {
    Track,
    Playlist,
}

impl Owner {
    fn action(self) -> &'static str {
        match self {
            Self::Track => "upload-track",
            Self::Playlist => "upload-playlist",
        }
    }
}

/// Fields common to every request of the conversation.
fn request(context: &SgContext) -> Dictionary {
    let mut body = Dictionary::new();
    body.insert("cuid".into(), Value::String(context.cuid.clone()));
    if let Some(troveid) = &context.troveid {
        body.insert("troveid".into(), Value::String(troveid.clone()));
    }
    if let Ok(dsid) = context.dsid.parse::<u64>() {
        body.insert("dsid".into(), Value::Integer(dsid.into()));
    }
    body.insert("protocol-version".into(), Value::Integer(1.into()));
    body.insert("min-compatible-version".into(), Value::Integer(1.into()));
    body.insert(
        "itunes-version".into(),
        Value::String(crate::genius::PROTOCOL_VERSION.into()),
    );
    body.insert("itunes-platform".into(), Value::String("Windows".into()));
    body
}

/// Bag of the services asked for with the account: `cloud-assets-update` isn't in the
/// anonymous one.
async fn update_url(context: &SgContext) -> Result<String, CloudSyncError> {
    let mut request = context.http.get(crate::bag::VERSIONED_BAG_URL);
    for (name, value) in context.headers(true) {
        request = request.header(name, value);
    }
    let response = request
        .header("X-Dsid", &context.dsid)
        .send()
        .await
        .map_err(|error| CloudSyncError::transport(&error))?;
    let bytes = response
        .bytes()
        .await
        .map_err(|error| CloudSyncError::transport(&error))?;
    if let Ok(directory) = std::env::var("AM_DUMP_DIR") {
        let _ = std::fs::write(format!("{directory}/bag.xml"), &bytes);
    }
    crate::bag::LibraryBag::from_plist_bytes(&bytes)?
        .url("cloud-assets-update")
        .map(str::to_string)
        .ok_or_else(|| CloudSyncError::Bag("bag without cloud-assets-update".into()))
}

/// Description of a file: `{hash-values: {md5, sha256}, file-size}`.
fn describe(asset: &WorkAsset) -> Value {
    let mut hashes = Dictionary::new();
    hashes.insert("md5".into(), Value::String(asset.md5.clone()));
    hashes.insert("sha256".into(), Value::String(asset.sha256.clone()));
    let mut description = Dictionary::new();
    description.insert("hash-values".into(), Value::Dictionary(hashes));
    description.insert(
        "file-size".into(),
        Value::Integer((asset.bytes.len() as u64).into()),
    );
    Value::Dictionary(description)
}

fn update_payload(cloud_id: u32, files: &[(&str, WorkAsset)]) -> Value {
    let mut payload = Dictionary::new();
    payload.insert(
        "cloud-ids".into(),
        Value::Array(vec![Value::Integer(cloud_id.into())]),
    );
    for (name, asset) in files {
        payload.insert((*name).into(), describe(asset));
    }
    Value::Dictionary(payload)
}

/// How the PUTs of an action went, in the format of `uploadResponses`.
fn report(owner: Owner, cloud_id: i64, action: &Value, codes: &[(&str, i64)]) -> Value {
    let mut assets = Dictionary::new();
    for (name, code) in codes {
        assets.insert((*name).into(), Value::Dictionary(response_asset(*code)));
    }
    let mut done = Dictionary::new();
    done.insert("action".into(), Value::String(owner.action().into()));
    done.insert("assets".into(), Value::Dictionary(assets));
    if let Some(data) = vget(action, "response-data") {
        done.insert("response-data".into(), data.clone());
    }
    let mut item = Dictionary::new();
    item.insert(
        "actions".into(),
        Value::Array(vec![Value::Dictionary(done)]),
    );
    item.insert("cloud-id".into(), Value::Integer(cloud_id.into()));
    Value::Dictionary(item)
}

fn check(step: &str, response: &Value) -> Result<(), CloudSyncError> {
    let status = vint(response, "status").unwrap_or(0);
    let failed = extract_actions(response)
        .iter()
        .any(|(_, action)| vget(action, "error").is_some());
    if status != 0 || failed || vget(response, "error").is_some() {
        return Err(CloudSyncError::Bag(format!(
            "{step} refused: {}",
            preview(response)
        )));
    }
    Ok(())
}

/// Wait that the server asks for before the next request.
fn back_off(response: &Value) -> Duration {
    let ms = vint(response, "retry-in-ms")
        .or_else(|| vint(response, "back-off-delay-in-ms"))
        .unwrap_or(1_000)
        .clamp(500, 15_000);
    Duration::from_millis(ms as u64)
}

/// Digest by which the server knows an uploaded file.
pub fn token(bytes: &[u8]) -> String {
    WorkAsset::new(bytes.to_vec()).sha256.to_ascii_lowercase()
}

/// Downloads a file from a presigned or public address, without the cookies or headers
/// of the account.
pub async fn fetch(url: &str) -> Result<Vec<u8>, CloudSyncError> {
    let response = reqwest::Client::new()
        .get(url)
        .send()
        .await
        .map_err(|error| CloudSyncError::transport(&error))?;
    let status = response.status();
    if !status.is_success() {
        return Err(CloudSyncError::Unexpected {
            status: status.as_u16(),
            body: "file not downloaded".into(),
        });
    }
    let bytes = response
        .bytes()
        .await
        .map_err(|error| CloudSyncError::transport(&error))?;
    Ok(bytes.to_vec())
}

/// Downloads the custom lyrics of a song; empty if there are none.
pub async fn read_lyrics(client: &DaapClient, cloud_id: u32) -> Result<String, CloudSyncError> {
    let info = client
        .cloud_asset_info(
            1,
            CloudAssetRequestType::TrackLyrics,
            &[CloudAssetInfo::SagaId(cloud_id)],
        )
        .await?;
    let url = info
        .entries
        .iter()
        .flat_map(|entry| &entry.dictionary)
        .find(|(key, _)| key == "text-url")
        .map(|(_, url)| url);
    let Some(url) = url else {
        return Ok(String::new());
    };
    let bytes = fetch(url).await?;
    Ok(String::from_utf8_lossy(&bytes)
        .replace("\r\n", "\n")
        .replace('\r', "\n"))
}

/// Uploads the lyrics and cover of a library song (`miid`).
///
/// CHANGES THE ACCOUNT: the files show on every device.
pub async fn upload(
    data_dir: &Path,
    cloud_id: u32,
    assets: TrackAssets,
) -> Result<(), CloudSyncError> {
    let mut files: Vec<(&str, WorkAsset)> = Vec::new();
    if let Some(artwork) = assets.artwork.filter(|bytes| !bytes.is_empty()) {
        files.push(("artwork", WorkAsset::new(artwork)));
    }
    if let Some(lyrics) = assets.lyrics.filter(|text| !text.is_empty()) {
        files.push(("lyrics", WorkAsset::new(lyrics.into_bytes())));
    }
    if files.is_empty() {
        return Ok(());
    }
    send(data_dir, Owner::Track, cloud_id, &files).await
}

/// Uploads the cover of a library playlist (`miid`).
///
/// CHANGES THE ACCOUNT: the cover shows on every device.
pub async fn upload_playlist_artwork(
    data_dir: &Path,
    cloud_id: u32,
    image: Vec<u8>,
) -> Result<(), CloudSyncError> {
    let files = [("artwork", WorkAsset::new(image))];
    send(data_dir, Owner::Playlist, cloud_id, &files).await
}

async fn send(
    data_dir: &Path,
    owner: Owner,
    cloud_id: u32,
    files: &[(&str, WorkAsset)],
) -> Result<(), CloudSyncError> {
    let context = open_context(data_dir).await?;
    match tokio::time::timeout(DEADLINE, converse(&context, owner, cloud_id, files)).await {
        Ok(result) => result,
        Err(_) => Err(CloudSyncError::Bag(
            "Apple's server did not finish the upload in time".into(),
        )),
    }
}

async fn converse(
    context: &SgContext,
    owner: Owner,
    cloud_id: u32,
    files: &[(&str, WorkAsset)],
) -> Result<(), CloudSyncError> {
    let mut body = request(context);
    body.insert("payload".into(), update_payload(cloud_id, files));
    let url = update_url(context).await?;
    let opened = post_gzip(context, &url, &Value::Dictionary(body), true).await?;
    tracing::debug!("updateAssets: {}", preview(&opened));
    check("updateAssets", &opened)?;
    if all_work_completed(&opened) {
        // The same files are already on the server.
        return Ok(());
    }
    let missing = |key: &str| CloudSyncError::Bag(format!("updateAssets without {key}"));
    let download_url =
        vstr(&opened, "download-requests-url").ok_or_else(|| missing("download-requests-url"))?;
    let responses_url =
        vstr(&opened, "upload-responses-url").ok_or_else(|| missing("upload-responses-url"))?;
    tokio::time::sleep(back_off(&opened)).await;

    // The caller limits how long it all takes.
    loop {
        let body = Value::Dictionary(request(context));
        let work = post_gzip(context, &download_url, &body, true).await?;
        tracing::debug!("downloadRequests: {}", preview(&work));
        check("downloadRequests", &work)?;
        if all_work_completed(&work) {
            return Ok(());
        }
        let mut reports = Vec::new();
        for (id, action) in extract_actions(&work) {
            // The official client accepts both names for any file.
            let known = [Owner::Track, Owner::Playlist].map(Owner::action);
            if !vstr(&action, "action").is_some_and(|name| known.contains(&name.as_str())) {
                continue;
            }
            let mut codes = Vec::new();
            for (name, asset) in files {
                if has_asset_upload_info(&action, name) {
                    let code =
                        execute_presigned_asset(context, &action, name, &asset.bytes, &|_| {})
                            .await?;
                    codes.push((*name, code));
                }
            }
            if !codes.is_empty() {
                reports.push(report(owner, id, &action, &codes));
            }
        }
        if reports.is_empty() {
            tokio::time::sleep(back_off(&work)).await;
            continue;
        }
        let mut body = request(context);
        body.insert("payload".into(), Value::Array(reports));
        let answer = post_gzip(context, &responses_url, &Value::Dictionary(body), true).await?;
        tracing::debug!("uploadResponses: {}", preview(&answer));
        check("uploadResponses", &answer)?;
        if all_work_completed(&answer) {
            return Ok(());
        }
        tokio::time::sleep(back_off(&answer)).await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_update_describes_only_the_files_to_send() {
        let files = [("lyrics", WorkAsset::new(b"abc".to_vec()))];
        let payload = update_payload(42, &files);
        let ids = vget(&payload, "cloud-ids").and_then(Value::as_array);
        assert_eq!(
            ids.and_then(|ids| ids[0].as_signed_integer()),
            Some(42),
            "cloud-ids"
        );
        assert!(vget(&payload, "artwork").is_none());
        let lyrics = vget(&payload, "lyrics").expect("lyrics");
        assert_eq!(vint(lyrics, "file-size"), Some(3));
        let hashes = vget(lyrics, "hash-values").expect("hash-values");
        assert_eq!(
            vstr(hashes, "md5").as_deref(),
            Some("900150983CD24FB0D6963F7D28E17F72")
        );
    }

    #[test]
    fn the_report_echoes_the_data_of_the_server() {
        let mut action = Dictionary::new();
        action.insert("response-data".into(), Value::String("opaque".into()));
        let action = Value::Dictionary(action);
        let playlist = report(Owner::Playlist, 7, &action, &[("artwork", 200)]);
        let actions = vget(&playlist, "actions")
            .and_then(Value::as_array)
            .unwrap();
        assert_eq!(
            vstr(&actions[0], "action").as_deref(),
            Some("upload-playlist")
        );
        let item = report(Owner::Track, 42, &action, &[("artwork", 200)]);
        assert_eq!(vint(&item, "cloud-id"), Some(42));
        let actions = vget(&item, "actions").and_then(Value::as_array).unwrap();
        assert_eq!(vstr(&actions[0], "action").as_deref(), Some("upload-track"));
        assert_eq!(
            vstr(&actions[0], "response-data").as_deref(),
            Some("opaque")
        );
        let artwork = vget(vget(&actions[0], "assets").unwrap(), "artwork").unwrap();
        assert_eq!(vint(artwork, "response-code"), Some(200));
    }
}
