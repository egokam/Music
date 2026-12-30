//! Cloud import of local audio files to Spotify ("Import to Your Library" /
//! `library-user-customization` API).

use crate::client::ApiClient;
use crate::error::SpotifyError;
use crate::spclient::SpClient;
use base64::Engine as _;
use serde_json::{json, Value};
use std::io::{Read, Seek, SeekFrom};
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

const SPCLIENT_BASE: &str = "https://spclient.wg.spotify.com";
const QUOTA_PATH: &str = "/library-user-customization/api/v1/quota";
const IMAGES_PATH: &str = "/library-user-customization/api/v1/images";
const EPISODES_PATH: &str = "/library-user-customization/api/v1/episodes";
const MAX_META_CHARS: usize = 200;
const EPISODE_MEDIA_AUDIO: u64 = 1;
/// Standard 5 MiB multipart upload chunk size.
pub const MULTIPART_CHUNK_BYTES: u64 = 5 * 1024 * 1024;
/// Global Spotify playlist ID for cloud "Local Files".
pub const CLOUD_LOCAL_FILES_PLAYLIST_ID: &str = "37i9dQZEVXhds8kU6ckEgw";
pub const CLOUD_LOCAL_FILES_PLAYLIST_URI: &str = "spotify:playlist:37i9dQZEVXhds8kU6ckEgw";

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ImportQuota {
    pub quota_file_count: u64,
    pub remaining_file_count: u64,
    pub quota_duration_ms: u64,
    pub remaining_duration_ms: u64,
}

#[derive(Clone, Debug, Default)]
pub struct ImportMetadata {
    pub title: String,
    pub artist: String,
    pub album: String,
    pub duration_ms: u64,
    pub is_explicit: bool,
    pub description: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MultipartUploadUrl {
    pub url: String,
    pub part_number: u32,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CreateEpisodeResult {
    pub episode_uri: String,
    pub show_uri: String,
    pub upload_urls: Vec<MultipartUploadUrl>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum EpisodeReadiness {
    Ready,
    Published,
    Processing,
    Failed(String),
    NotFound,
}

#[derive(Clone, Debug)]
pub struct ImportOutcome {
    pub episode_uri: String,
    pub show_uri: String,
    pub title: String,
    pub ready: bool,
}

pub fn mime_for_audio(path: &Path) -> &'static str {
    match path
        .extension()
        .and_then(|e| e.to_str())
        .map(|s| s.to_ascii_lowercase())
        .as_deref()
    {
        Some("mp3") => "audio/mpeg",
        Some("m4a" | "aac" | "mp4") => "audio/mp4",
        Some("flac") => "audio/flac",
        Some("ogg" | "oga") => "audio/ogg",
        Some("wav") => "audio/wav",
        _ => "application/octet-stream",
    }
}

pub fn mime_for_image(bytes: &[u8]) -> Option<&'static str> {
    if bytes.len() >= 3 && bytes[0] == 0xFF && bytes[1] == 0xD8 && bytes[2] == 0xFF {
        Some("image/jpeg")
    } else if bytes.len() >= 8 && bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
        Some("image/png")
    } else if bytes.len() >= 12 && bytes.starts_with(b"RIFF") && &bytes[8..12] == b"WEBP" {
        Some("image/webp")
    } else {
        None
    }
}

fn invalid(msg: impl Into<String>) -> SpotifyError {
    SpotifyError::Io(std::io::Error::other(msg.into()))
}

fn truncate_chars(s: &str, max_chars: usize) -> &str {
    match s.char_indices().nth(max_chars) {
        Some((idx, _)) => &s[..idx],
        None => s,
    }
}

fn parse_u64_field(v: &Value, keys: &[&str]) -> u64 {
    for key in keys {
        if let Some(val) = v.get(*key) {
            if let Some(n) = val.as_u64() {
                return n;
            }
            if let Some(n) = val.as_str().and_then(|s| s.parse::<u64>().ok()) {
                return n;
            }
        }
    }
    0
}

fn parse_quota_json(v: &Value) -> ImportQuota {
    ImportQuota {
        quota_file_count: parse_u64_field(v, &["quota_file_count", "quotaFileCount"]),
        remaining_file_count: parse_u64_field(v, &["remaining_file_count", "remainingFileCount"]),
        quota_duration_ms: parse_u64_field(v, &["quota_duration_ms", "quotaDurationMs"]),
        remaining_duration_ms: parse_u64_field(
            v,
            &["remaining_duration_ms", "remainingDurationMs"],
        ),
    }
}

fn write_varint(out: &mut Vec<u8>, mut val: u64) {
    loop {
        let byte = (val & 0x7F) as u8;
        val >>= 7;
        if val == 0 {
            out.push(byte);
            break;
        }
        out.push(byte | 0x80);
    }
}

fn write_tag(out: &mut Vec<u8>, field: u32, wire_type: u32) {
    write_varint(out, ((field as u64) << 3) | (wire_type as u64));
}

fn write_string(out: &mut Vec<u8>, field: u32, s: &str) {
    if s.is_empty() {
        return;
    }
    write_tag(out, field, 2);
    write_varint(out, s.len() as u64);
    out.extend_from_slice(s.as_bytes());
}

fn write_varint_field(out: &mut Vec<u8>, field: u32, val: u64) {
    write_tag(out, field, 0);
    write_varint(out, val);
}

/// Encodes `com.spotify.savetospotify.v1.HttpCreateEpisodeRequest` wire bytes.
pub fn encode_create_episode_request(
    meta: &ImportMetadata,
    image_token: Option<&str>,
    num_parts: u32,
) -> Vec<u8> {
    let mut out = Vec::with_capacity(128);
    let title = if meta.title.trim().is_empty() {
        "Untitled"
    } else {
        meta.title.trim()
    };
    write_string(&mut out, 1, title);
    if let Some(desc) = meta
        .description
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        write_string(&mut out, 2, desc);
    }
    write_varint_field(&mut out, 6, EPISODE_MEDIA_AUDIO);
    write_varint_field(&mut out, 7, num_parts.max(1) as u64);
    if let Some(token) = image_token.map(str::trim).filter(|s| !s.is_empty()) {
        write_string(&mut out, 9, token);
    }
    if meta.duration_ms > 0 {
        write_varint_field(&mut out, 11, meta.duration_ms);
    }
    let artist = truncate_chars(meta.artist.trim(), MAX_META_CHARS);
    if !artist.is_empty() {
        write_string(&mut out, 12, artist);
    }
    let album = truncate_chars(meta.album.trim(), MAX_META_CHARS);
    if !album.is_empty() {
        write_string(&mut out, 13, album);
    }
    if meta.is_explicit {
        write_varint_field(&mut out, 14, 1);
    }
    out
}

fn read_varint(buf: &[u8], pos: &mut usize) -> Option<u64> {
    let mut val = 0u64;
    let mut shift = 0u32;
    while *pos < buf.len() && shift < 64 {
        let b = buf[*pos];
        *pos += 1;
        val |= ((b & 0x7F) as u64) << shift;
        if b & 0x80 == 0 {
            return Some(val);
        }
        shift += 7;
    }
    None
}

fn skip_field(buf: &[u8], pos: &mut usize, wire_type: u64) -> Option<()> {
    match wire_type {
        0 => {
            read_varint(buf, pos)?;
            Some(())
        }
        1 => {
            *pos = pos.checked_add(8)?;
            (*pos <= buf.len()).then_some(())
        }
        2 => {
            let len = read_varint(buf, pos)? as usize;
            *pos = pos.checked_add(len)?;
            (*pos <= buf.len()).then_some(())
        }
        5 => {
            *pos = pos.checked_add(4)?;
            (*pos <= buf.len()).then_some(())
        }
        _ => None,
    }
}

fn read_bytes<'a>(buf: &'a [u8], pos: &mut usize) -> Option<&'a [u8]> {
    let len = read_varint(buf, pos)? as usize;
    let end = pos.checked_add(len)?;
    if end > buf.len() {
        return None;
    }
    let slice = &buf[*pos..end];
    *pos = end;
    Some(slice)
}

fn decode_image_upload_response(buf: &[u8]) -> Result<String, SpotifyError> {
    let mut pos = 0;
    while pos < buf.len() {
        let Some(tag) = read_varint(buf, &mut pos) else {
            break;
        };
        let (field, wt) = (tag >> 3, tag & 7);
        if field == 1 && wt == 2 {
            if let Some(bytes) = read_bytes(buf, &mut pos) {
                let s = String::from_utf8_lossy(bytes).into_owned();
                if !s.is_empty() {
                    return Ok(s);
                }
            }
        } else if skip_field(buf, &mut pos, wt).is_none() {
            break;
        }
    }
    Err(invalid("missing image token in protobuf response"))
}

fn decode_multipart_url(buf: &[u8]) -> Option<MultipartUploadUrl> {
    let mut pos = 0;
    let mut url = String::new();
    let mut part_number = 1u32;
    while pos < buf.len() {
        let tag = read_varint(buf, &mut pos)?;
        let (field, wt) = (tag >> 3, tag & 7);
        match (field, wt) {
            (1, 2) => {
                url = String::from_utf8_lossy(read_bytes(buf, &mut pos)?).into_owned();
            }
            (2, 0) => {
                part_number = read_varint(buf, &mut pos)? as u32;
            }
            _ => skip_field(buf, &mut pos, wt)?,
        }
    }
    (!url.is_empty()).then_some(MultipartUploadUrl { url, part_number })
}

fn decode_create_episode_response(buf: &[u8]) -> Result<CreateEpisodeResult, SpotifyError> {
    let mut pos = 0;
    let mut episode_uri = String::new();
    let mut show_uri = String::new();
    let mut upload_urls = Vec::new();
    while pos < buf.len() {
        let Some(tag) = read_varint(buf, &mut pos) else {
            break;
        };
        let (field, wt) = (tag >> 3, tag & 7);
        match (field, wt) {
            (1, 2) => {
                if let Some(b) = read_bytes(buf, &mut pos) {
                    episode_uri = String::from_utf8_lossy(b).into_owned();
                }
            }
            (2, 2) => {
                if let Some(b) = read_bytes(buf, &mut pos) {
                    show_uri = String::from_utf8_lossy(b).into_owned();
                }
            }
            (3, 2) => {
                if let Some(b) = read_bytes(buf, &mut pos) {
                    if let Some(u) = decode_multipart_url(b) {
                        upload_urls.push(u);
                    }
                }
            }
            _ => {
                if skip_field(buf, &mut pos, wt).is_none() {
                    break;
                }
            }
        }
    }
    if episode_uri.is_empty() || upload_urls.is_empty() {
        return Err(invalid(format!(
            "unexpected create-episode protobuf response (len={})",
            buf.len()
        )));
    }
    Ok(CreateEpisodeResult {
        episode_uri,
        show_uri,
        upload_urls,
    })
}

fn decode_readiness_response(buf: &[u8]) -> EpisodeReadiness {
    let mut pos = 0;
    let mut state = 0u64;
    let mut reason = 0u64;
    while pos < buf.len() {
        let Some(tag) = read_varint(buf, &mut pos) else {
            break;
        };
        let (field, wt) = (tag >> 3, tag & 7);
        match (field, wt) {
            (2, 0) => {
                if let Some(v) = read_varint(buf, &mut pos) {
                    state = v;
                }
            }
            (3, 0) => {
                if let Some(v) = read_varint(buf, &mut pos) {
                    reason = v;
                }
            }
            _ => {
                if skip_field(buf, &mut pos, wt).is_none() {
                    break;
                }
            }
        }
    }
    // 0 = READINESS_UNSPECIFIED, 1 = READY, 2 = NOT_READY, 3 = FAILED, 4 = PUBLISHED.
    match state {
        1 => EpisodeReadiness::Ready,
        4 => EpisodeReadiness::Published,
        3 => EpisodeReadiness::Failed(format!("code {reason}")),
        _ => EpisodeReadiness::Processing,
    }
}

pub async fn fetch_quota(api: &ApiClient) -> Result<ImportQuota, SpotifyError> {
    let url = format!("{SPCLIENT_BASE}{QUOTA_PATH}");
    let bytes = api.get_bytes(&url, "application/json").await?;
    let json: Value = serde_json::from_slice(&bytes)?;
    Ok(parse_quota_json(&json))
}

pub async fn upload_image(
    api: &ApiClient,
    bytes: Vec<u8>,
    mime: &str,
) -> Result<String, SpotifyError> {
    let url = format!("{SPCLIENT_BASE}{IMAGES_PATH}");
    let resp = api
        .post_bytes_with_headers(
            &url,
            bytes,
            &[("Content-Type", mime), ("Accept", "application/x-protobuf")],
        )
        .await?;
    decode_image_upload_response(&resp)
}

pub async fn create_episode(
    api: &ApiClient,
    meta: &ImportMetadata,
    image_token: Option<&str>,
    num_parts: u32,
) -> Result<CreateEpisodeResult, SpotifyError> {
    let url = format!("{SPCLIENT_BASE}{EPISODES_PATH}");
    let body = encode_create_episode_request(meta, image_token, num_parts);
    let resp = api
        .post_bytes_with_headers(
            &url,
            body,
            &[
                ("Content-Type", "application/x-protobuf"),
                ("Accept", "application/x-protobuf"),
            ],
        )
        .await?;
    decode_create_episode_response(&resp)
}

pub fn chunk_count_for_size(file_len: u64) -> u32 {
    if file_len == 0 {
        return 1;
    }
    ((file_len + MULTIPART_CHUNK_BYTES - 1) / MULTIPART_CHUNK_BYTES).clamp(1, u32::MAX as u64)
        as u32
}

fn encode_local_uri_part(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for b in s.as_bytes() {
        match *b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(*b as char);
            }
            b' ' => out.push('+'),
            other => {
                use std::fmt::Write as _;
                let _ = write!(&mut out, "%{other:02X}");
            }
        }
    }
    out
}

/// Builds a Spotify `spotify:local:<artist>:<album>:<title>:<duration_sec>` URI
/// matching `decode_local_uri_part` in `catalog.rs`.
pub fn format_local_file_uri(meta: &ImportMetadata) -> String {
    let artist = encode_local_uri_part(meta.artist.trim());
    let album = encode_local_uri_part(meta.album.trim());
    let title = encode_local_uri_part(meta.title.trim());
    let secs = meta.duration_ms / 1000;
    format!("spotify:local:{artist}:{album}:{title}:{secs}")
}

/// Encodes the protobuf payload for Spotify Desktop's
/// `add-temp-library-user-customization-item` playlist signal:
/// field 1 = `episode_uri`, field 2 = `library_user_customization_item_uri` (`spotify:local:...`).
pub fn encode_temp_item_signal_payload(episode_uri: &str, local_file_uri: &str) -> Vec<u8> {
    let mut out = Vec::with_capacity(episode_uri.len() + local_file_uri.len() + 8);
    write_string(&mut out, 1, episode_uri);
    write_string(&mut out, 2, local_file_uri);
    out
}

/// Encodes the protobuf payload for `delete-library-user-customization-item`:
/// field 1 = `episode_uri`.
pub fn encode_delete_item_signal_payload(episode_uri: &str) -> Vec<u8> {
    let mut out = Vec::with_capacity(episode_uri.len() + 4);
    write_string(&mut out, 1, episode_uri);
    out
}

fn find_signal_action(v: &Value, identifier: &str) -> Option<Value> {
    for container in [v, &v["attributes"], &v["contents"]] {
        if let Some(arr) = container.get("availableSignals").and_then(|s| s.as_array()) {
            if let Some(found) = arr
                .iter()
                .find(|a| a.get("identifier").and_then(|i| i.as_str()) == Some(identifier))
            {
                return Some(found.clone());
            }
        }
    }
    None
}

/// Emits a playlist signal on Spotify's cloud `Local Files` playlist
/// (`POST /playlist/v2/playlist/37i9dQZEVXhds8kU6ckEgw/signals?format=json&product=0`).
pub async fn emit_cloud_local_signal(
    api: &ApiClient,
    identifier: &str,
    proto_payload: &[u8],
) -> Result<(), SpotifyError> {
    let token = SpClient::new(api.clone()).client_token_cached().await?;
    let base_url = format!(
        "{SPCLIENT_BASE}/playlist/v2/playlist/{CLOUD_LOCAL_FILES_PLAYLIST_ID}?format=json&product=0"
    );
    let headers = [
        ("client-token", token.as_str()),
        ("spotify-list-player-enabled", "true"),
        (
            "x-accept-list-items",
            "audio-track, audio-episode, video-episode, audiobook",
        ),
        ("Accept", "application/json"),
        ("Content-Type", "application/json"),
    ];
    let list_bytes = api.get_with_headers(&base_url, &headers).await?;
    let list_json: Value = serde_json::from_slice(&list_bytes)?;
    let revision = list_json.get("revision").cloned().unwrap_or(Value::Null);

    let mut action = find_signal_action(&list_json, identifier)
        .unwrap_or_else(|| json!({ "identifier": identifier }));
    let encoded_payload = base64::engine::general_purpose::STANDARD.encode(proto_payload);
    action["clientPayload"] = Value::String(encoded_payload);

    let signal_url = format!(
        "{SPCLIENT_BASE}/playlist/v2/playlist/{CLOUD_LOCAL_FILES_PLAYLIST_ID}/signals?format=json&product=0"
    );
    let body = json!({
        "baseRevision": revision,
        "emittedSignals": [action],
    });
    api.post_bytes_with_headers(&signal_url, body.to_string().into_bytes(), &headers)
        .await?;
    Ok(())
}

pub async fn upload_audio_parts(
    api: &ApiClient,
    urls: &[MultipartUploadUrl],
    path: &Path,
) -> Result<(), SpotifyError> {
    if urls.is_empty() {
        return Err(invalid("no upload URLs returned"));
    }
    let file_len = std::fs::metadata(path)?.len();
    if file_len == 0 {
        return Err(invalid("audio file is empty"));
    }
    let mut sorted = urls.to_vec();
    sorted.sort_by_key(|u| u.part_number);
    let single_part = sorted.len() == 1;
    let sem = Arc::new(tokio::sync::Semaphore::new(4));
    let mut set = tokio::task::JoinSet::new();
    for item in sorted {
        let idx = if single_part {
            0u64
        } else {
            item.part_number.saturating_sub(1) as u64
        };
        let offset = idx.saturating_mul(MULTIPART_CHUNK_BYTES);
        let len = if single_part {
            file_len as usize
        } else {
            file_len.saturating_sub(offset).min(MULTIPART_CHUNK_BYTES) as usize
        };
        if len == 0 {
            continue;
        }
        let api = api.clone();
        let path_owned = path.to_path_buf();
        let sem = sem.clone();
        set.spawn(async move {
            let _permit = sem
                .acquire_owned()
                .await
                .map_err(|_| invalid("upload semaphore closed"))?;
            let chunk = tokio::task::spawn_blocking(move || -> Result<Vec<u8>, std::io::Error> {
                let mut file = std::fs::File::open(&path_owned)?;
                file.seek(SeekFrom::Start(offset))?;
                let mut buf = vec![0u8; len];
                file.read_exact(&mut buf)?;
                Ok(buf)
            })
            .await
            .map_err(|e| SpotifyError::Io(std::io::Error::other(e.to_string())))??;
            api.put_public_bytes(&item.url, chunk, "application/octet-stream")
                .await
        });
    }
    while let Some(res) = set.join_next().await {
        match res {
            Ok(Ok(())) => {}
            Ok(Err(e)) => return Err(e),
            Err(e) => return Err(invalid(format!("upload task failed: {e}"))),
        }
    }
    Ok(())
}

pub async fn check_readiness(
    api: &ApiClient,
    episode_uri_or_id: &str,
) -> Result<EpisodeReadiness, SpotifyError> {
    let id = episode_uri_or_id
        .rsplit(':')
        .next()
        .unwrap_or(episode_uri_or_id);
    let url = format!("{SPCLIENT_BASE}{EPISODES_PATH}/{id}/readiness");
    match api.get_bytes(&url, "application/x-protobuf").await {
        Ok(bytes) => Ok(decode_readiness_response(&bytes)),
        Err(SpotifyError::Status { status: 404, .. }) => Ok(EpisodeReadiness::NotFound),
        Err(e) => Err(e),
    }
}

/// Imports a local audio file into Spotify's cloud "Local Files" library
/// following Spotify Desktop's exact flow:
/// 1. Check quota and optionally upload cover art (`/images`)
/// 2. Create episode with 5 MiB multipart `chunkCount` (`/episodes`)
/// 3. Emit `add-temp-library-user-customization-item` playlist signal with
///    `local_file_uri` (`spotify:local:artist:album:title:duration`) so artist,
///    album and immediate playlist presence are registered right away
/// 4. Upload 5 MiB audio parts concurrently to the signed URLs
/// 5. Poll readiness (`1 = READY`, `4 = PUBLISHED`) and notify on publish/ready
pub async fn import_local_file<F, P>(
    api: &ApiClient,
    path: &Path,
    meta: &ImportMetadata,
    cover: Option<Vec<u8>>,
    mut on_stage: F,
    mut on_published: P,
) -> Result<ImportOutcome, SpotifyError>
where
    F: FnMut(&'static str),
    P: FnMut(),
{
    on_stage("Checking quota…");
    let quota = fetch_quota(api).await?;
    if quota.remaining_file_count == 0
        || (meta.duration_ms > 0 && quota.remaining_duration_ms < meta.duration_ms)
    {
        return Err(invalid("Spotify import quota exceeded"));
    }

    let file_len = std::fs::metadata(path)?.len();
    if file_len == 0 {
        return Err(invalid("audio file is empty"));
    }
    let num_parts = chunk_count_for_size(file_len);

    let image_token = match cover.and_then(|bytes| mime_for_image(&bytes).map(|m| (bytes, m))) {
        Some((bytes, mime)) => {
            on_stage("Uploading cover…");
            upload_image(api, bytes, mime).await.ok()
        }
        None => None,
    };

    on_stage("Preparing upload…");
    let created = create_episode(api, meta, image_token.as_deref(), num_parts).await?;

    // Register local_file_uri (artist, album, title, duration) on Local Files
    // immediately via Spotify Desktop's playlist signal before uploading chunks.
    let local_file_uri = format_local_file_uri(meta);
    let signal_payload = encode_temp_item_signal_payload(&created.episode_uri, &local_file_uri);
    if emit_cloud_local_signal(
        api,
        "add-temp-library-user-customization-item",
        &signal_payload,
    )
    .await
    .is_ok()
    {
        on_published();
    }

    on_stage("Uploading audio…");
    upload_audio_parts(api, &created.upload_urls, path).await?;

    on_stage("Processing on Spotify…");
    let mut ready = false;
    let mut notified_published = false;
    // Poll up to ~90s (1s intervals for the first 15s, then 3s intervals).
    for attempt in 0..40u32 {
        let wait_ms = if attempt < 15 { 1000 } else { 3000 };
        tokio::time::sleep(Duration::from_millis(wait_ms)).await;
        match check_readiness(api, &created.episode_uri).await {
            Ok(EpisodeReadiness::Ready) => {
                ready = true;
                break;
            }
            Ok(EpisodeReadiness::Published) => {
                if !notified_published {
                    notified_published = true;
                    on_published();
                }
            }
            Ok(EpisodeReadiness::Failed(reason)) => {
                return Err(invalid(format!("Import failed: {reason}")));
            }
            _ => {}
        }
    }

    Ok(ImportOutcome {
        episode_uri: created.episode_uri,
        show_uri: created.show_uri,
        title: meta.title.clone(),
        ready,
    })
}

/// Permanently deletes an imported cloud audio file from Spotify via
/// `DELETE /save-to-spotify/api/v1/episodes/{episode_id}` and emits the
/// `delete-library-user-customization-item` playlist signal.
pub async fn delete_imported_episode(
    api: &ApiClient,
    episode_uri: &str,
) -> Result<(), SpotifyError> {
    let episode_id = episode_uri
        .strip_prefix("spotify:episode:")
        .unwrap_or(episode_uri);
    if episode_id.is_empty() {
        return Err(invalid("empty episode id"));
    }
    let full_uri = if episode_uri.starts_with("spotify:episode:") {
        episode_uri.to_string()
    } else {
        format!("spotify:episode:{episode_id}")
    };
    let url = format!("{SPCLIENT_BASE}/save-to-spotify/api/v1/episodes/{episode_id}");
    let (status, body) = api
        .request_raw(reqwest::Method::DELETE, &url, &[], None)
        .await?;
    if (200..300).contains(&status) || status == 404 {
        let payload = encode_delete_item_signal_payload(&full_uri);
        let _ =
            emit_cloud_local_signal(api, "delete-library-user-customization-item", &payload).await;
        Ok(())
    } else {
        let msg = String::from_utf8_lossy(&body).trim().to_string();
        Err(invalid(format!("HTTP {status}: {msg}")))
    }
}

/// Probes audio tags and duration for an arbitrary local audio file path,
/// falling back to `Artist - Title` or the file stem when tags are missing.
pub fn probe_import_metadata(path: &Path) -> ImportMetadata {
    let info = mystify_audio::probe_info(path).unwrap_or_default();
    let stem = path
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("Untitled")
        .trim()
        .to_string();
    let (fallback_artist, fallback_title) = stem
        .split_once(" - ")
        .map(|(a, t)| (a.trim().to_string(), t.trim().to_string()))
        .filter(|(a, t)| !a.is_empty() && !t.is_empty())
        .unwrap_or_else(|| (String::new(), stem));
    ImportMetadata {
        title: if info.title.trim().is_empty() {
            fallback_title
        } else {
            info.title
        },
        artist: if info.artist.trim().is_empty() {
            fallback_artist
        } else {
            info.artist
        },
        album: info.album,
        duration_ms: info.duration_ms,
        is_explicit: false,
        description: None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn encodes_create_episode_request_protobuf_fields() {
        let meta = ImportMetadata {
            title: "Demo Track".into(),
            artist: "Artist Name".into(),
            album: "Album Name".into(),
            duration_ms: 123_000,
            is_explicit: true,
            description: Some("My notes".into()),
        };
        let bytes = encode_create_episode_request(&meta, Some("img_tok_1"), 1);
        // Field 1 (tag 0x0a), field 2 (tag 0x12), field 6=1 (0x30 0x01 = EpisodeAudio),
        // field 7=1 (0x38 0x01), field 9 (0x4a), field 11 (0x58),
        // field 12 (0x62), field 13 (0x6a), field 14=1 (0x70 0x01).
        assert!(bytes.starts_with(&[0x0a, 10]));
        assert!(bytes.windows(2).any(|w| w == [0x30, 0x01]));
        assert!(bytes.windows(2).any(|w| w == [0x38, 0x01]));
        assert!(bytes.windows(2).any(|w| w == [0x70, 0x01]));
        assert!(bytes.windows(9).any(|w| w == b"img_tok_1"));
    }

    #[test]
    fn decodes_protobuf_responses() {
        let mut img = Vec::new();
        write_string(&mut img, 1, "img_tok_42");
        assert_eq!(decode_image_upload_response(&img).unwrap(), "img_tok_42");

        let mut part = Vec::new();
        write_string(&mut part, 1, "https://storage.googleapis.com/signed");
        write_varint_field(&mut part, 2, 1);
        let mut ep = Vec::new();
        write_string(&mut ep, 1, "spotify:episode:abc123");
        write_string(&mut ep, 2, "spotify:show:xyz789");
        write_tag(&mut ep, 3, 2);
        write_varint(&mut ep, part.len() as u64);
        ep.extend_from_slice(&part);
        let decoded = decode_create_episode_response(&ep).unwrap();
        assert_eq!(decoded.episode_uri, "spotify:episode:abc123");
        assert_eq!(decoded.show_uri, "spotify:show:xyz789");
        assert_eq!(decoded.upload_urls.len(), 1);
        assert_eq!(decoded.upload_urls[0].part_number, 1);

        let mut ready = Vec::new();
        write_varint_field(&mut ready, 2, 1);
        assert_eq!(decode_readiness_response(&ready), EpisodeReadiness::Ready);
        let mut published = Vec::new();
        write_varint_field(&mut published, 2, 4);
        assert_eq!(
            decode_readiness_response(&published),
            EpisodeReadiness::Published
        );
        let mut processing = Vec::new();
        write_varint_field(&mut processing, 2, 2);
        assert_eq!(
            decode_readiness_response(&processing),
            EpisodeReadiness::Processing
        );
        let mut failed = Vec::new();
        write_varint_field(&mut failed, 2, 3);
        write_varint_field(&mut failed, 3, 2);
        assert_eq!(
            decode_readiness_response(&failed),
            EpisodeReadiness::Failed("code 2".into())
        );
    }

    #[test]
    fn parses_quota_json() {
        let q = parse_quota_json(&serde_json::json!({
            "quota_file_count": 10000,
            "remaining_file_count": 9948,
            "quota_duration_ms": "360000000",
            "remaining_duration_ms": "346016006"
        }));
        assert_eq!(q.quota_file_count, 10_000);
        assert_eq!(q.remaining_file_count, 9_948);
        assert_eq!(q.quota_duration_ms, 360_000_000);
        assert_eq!(q.remaining_duration_ms, 346_016_006);
    }

    #[test]
    fn detects_audio_and_image_mime_and_truncates_utf8() {
        assert_eq!(mime_for_audio(Path::new("song.MP3")), "audio/mpeg");
        assert_eq!(mime_for_audio(Path::new("song.flac")), "audio/flac");
        assert_eq!(mime_for_audio(Path::new("song.m4a")), "audio/mp4");
        assert_eq!(
            mime_for_image(&[0xFF, 0xD8, 0xFF, 0xE0]),
            Some("image/jpeg")
        );
        assert_eq!(mime_for_image(b"\x89PNG\r\n\x1a\n1234"), Some("image/png"));
        assert_eq!(mime_for_image(b"not-an-image"), None);

        let long = "á".repeat(250);
        assert_eq!(truncate_chars(&long, MAX_META_CHARS).chars().count(), 200);
    }

    #[test]
    fn formats_local_file_uri_and_signal_payload_and_chunk_count() {
        let meta = ImportMetadata {
            title: "Houkai Jokyoku".into(),
            artist: "MALICE MIZER".into(),
            album: "Singles & Rarities".into(),
            duration_ms: 295_400,
            is_explicit: false,
            description: None,
        };
        assert_eq!(
            format_local_file_uri(&meta),
            "spotify:local:MALICE+MIZER:Singles+%26+Rarities:Houkai+Jokyoku:295"
        );
        let sig = encode_temp_item_signal_payload(
            "spotify:episode:abc",
            "spotify:local:MALICE+MIZER:Singles+%26+Rarities:Houkai+Jokyoku:295",
        );
        assert!(sig.starts_with(&[0x0a, 19]));
        assert!(sig.windows(19).any(|w| w == b"spotify:episode:abc"));
        assert!(sig.windows(14).any(|w| w == b"spotify:local:"));

        assert_eq!(chunk_count_for_size(0), 1);
        assert_eq!(chunk_count_for_size(1_000_000), 1);
        assert_eq!(chunk_count_for_size(5 * 1024 * 1024), 1);
        assert_eq!(chunk_count_for_size(5 * 1024 * 1024 + 1), 2);
        assert_eq!(chunk_count_for_size(12 * 1024 * 1024), 3);
    }
}
