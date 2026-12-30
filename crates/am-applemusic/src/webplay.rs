//! Playback of library songs the catalog cannot serve.
//!
//! A song in the user's library may be an upload, or point at a catalog id that the
//! storefront no longer answers for (404). The official client plays those through
//! `webPlayback`, keyed by the *library* id (`i.*`); this module does the same.

use std::collections::HashMap;
use std::sync::{LazyLock, Mutex, PoisonError};

use am_auth::fps::ContentKey;
use base64::engine::general_purpose::STANDARD;
use base64::Engine;
use reqwest::Client;
use serde_json::{json, Value};

use crate::auth::Credentials;
use crate::client::AppleClient;
use crate::error::{AppleError, Result};
use crate::key_source::KeySource;

const WEB_PLAYBACK_URL: &str = "https://play.itunes.apple.com/WebObjects/MZPlay.woa/wa/webPlayback";

/// AES-CBC FairPlay AAC, the only protected flavor the native key path can open.
const FAIRPLAY_AAC: &str = "30:cbcp256";

/// Catalog id -> library id, learnt from every library track that goes by.
static LIBRARY_IDS: LazyLock<Mutex<HashMap<String, String>>> = LazyLock::new(Default::default);

pub(crate) fn remember(catalog_id: &str, library_id: &str) {
    LIBRARY_IDS
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .insert(catalog_id.to_string(), library_id.to_string());
}

fn known(catalog_id: &str) -> Option<String> {
    LIBRARY_IDS
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .get(catalog_id)
        .cloned()
}

/// The library id behind `catalog_id`, reading the library if it was not seen yet
/// (a track replayed from history after a restart).
pub(crate) async fn library_id(client: &AppleClient, catalog_id: &str) -> Option<String> {
    if let Some(id) = known(catalog_id) {
        return Some(id);
    }
    let mut offset = 0;
    while let Ok(page) = client.library_songs(100, offset).await {
        for song in &page.data {
            song.playback_id();
        }
        offset += page.data.len() as u32;
        if page.data.len() < 100 {
            break;
        }
    }
    if let Some(id) = known(catalog_id) {
        return Some(id);
    }
    for playlist in client.library_playlists(100).await.ok()? {
        if let Ok(full) = client.library_playlist(&playlist.id).await {
            for song in &full.relationships.tracks.data {
                song.playback_id();
            }
        }
        if let Some(id) = known(catalog_id) {
            return Some(id);
        }
    }
    None
}

/// Keys for web-playback streams. Their `skd` uris are refused by the store key
/// service: they go to the web license server, with the web certificate.
pub(crate) struct WebKeys {
    http: Client,
    credentials: Credentials,
    license_url: String,
    cert_url: String,
    /// What the license server wants to know besides the challenge.
    extra: Value,
}

impl WebKeys {
    pub(crate) fn new(
        client: &AppleClient,
        license_url: String,
        cert_url: String,
        extra: Value,
    ) -> Self {
        Self {
            http: client.http_client(),
            credentials: client.credentials(),
            license_url,
            cert_url,
            extra,
        }
    }
}

#[async_trait::async_trait]
impl KeySource for WebKeys {
    async fn key(&self, _adam_id: &str, uri: &str) -> Result<ContentKey> {
        let cert = self
            .http
            .get(&self.cert_url)
            .send()
            .await?
            .error_for_status()?
            .bytes()
            .await?;
        let fairplay = |error: am_fps::FpsError| AppleError::FairPlay(error.to_string());
        let materials =
            am_fps::generator::build_spc(&cert, uri, &Default::default(), &mut am_fps::rng::OsRng)
                .map_err(fairplay)?;
        let mut request = self.extra.clone();
        request["challenge"] = STANDARD.encode(&materials.spc).into();
        request["key-system"] = "com.apple.fps".into();
        request["uri"] = uri.into();
        let reply = post(&self.http, &self.credentials, &self.license_url, &request).await?;
        let license = reply["license"].as_str().ok_or_else(|| {
            AppleError::KeySource(format!(
                "license refused: status={} errorCode={}",
                reply["status"], reply["errorCode"]
            ))
        })?;
        let ckc = STANDARD
            .decode(license.trim())
            .map_err(|error| AppleError::FairPlay(format!("CKC base64: {error}")))?;
        let message = am_fps::ckc::parse_ckc(&ckc).map_err(fairplay)?;
        let key = am_fps::ckc::unwrap_ckc(
            &message,
            &materials.r1,
            &materials.anti_replay_seed,
            &materials.sk,
        )
        .map_err(fairplay)?;
        Ok(ContentKey {
            key: key.key,
            iv: key.iv,
        })
    }

    fn describe(&self) -> String {
        "FairPlay web".to_string()
    }
}

/// A signed-in POST the way the web player sends it.
async fn post(http: &Client, credentials: &Credentials, url: &str, body: &Value) -> Result<Value> {
    let user = credentials
        .user_token
        .as_deref()
        .ok_or(AppleError::NoUserToken)?;
    let response = http
        .post(url)
        .bearer_auth(&credentials.developer_token)
        .header("media-user-token", user)
        .header("origin", crate::auth::WEB_ORIGIN)
        .json(body)
        .send()
        .await?;
    let status = response.status();
    if !status.is_success() {
        return Err(AppleError::Rejected {
            status: status.as_u16(),
            body: response.text().await.unwrap_or_default(),
        });
    }
    Ok(response.json().await?)
}

/// What `webPlayback` offers for one library song.
pub(crate) enum LibraryAsset {
    /// FairPlay protected AAC, described by a media playlist.
    Protected {
        song_id: String,
        playlist_url: String,
        keys: WebKeys,
    },
    /// An upload served as the plain file the user sent.
    File { url: String, duration_ms: u64 },
}

pub(crate) async fn library_asset(client: &AppleClient, library_id: &str) -> Result<LibraryAsset> {
    let request = json!({"universalLibraryId": library_id, "isLibrary": true});
    let body = post(
        &client.http_client(),
        &client.credentials(),
        WEB_PLAYBACK_URL,
        &request,
    )
    .await?;
    parse(client, &body, library_id)
}

fn parse(client: &AppleClient, body: &Value, library_id: &str) -> Result<LibraryAsset> {
    let song = &body["songList"][0];
    let assets = song["assets"].as_array().map(Vec::as_slice).unwrap_or(&[]);
    let unavailable = || {
        let reason = body["customerMessage"].as_str().unwrap_or(library_id);
        AppleError::NoRendition(reason.to_string())
    };
    if let Some(url) = assets
        .iter()
        .find(|asset| asset["flavor"] == FAIRPLAY_AAC)
        .and_then(|asset| asset["URL"].as_str())
    {
        let song_id = match &song["songId"] {
            Value::String(id) => id.clone(),
            other => other.to_string(),
        };
        let field = |name: &str| {
            song[name]
                .as_str()
                .map(str::to_string)
                .ok_or_else(unavailable)
        };
        return Ok(LibraryAsset::Protected {
            playlist_url: url.to_string(),
            keys: WebKeys::new(
                client,
                field("hls-key-server-url")?,
                field("hls-key-cert-url")?,
                json!({ "adamId": &song_id, "isLibrary": true, "user-initiated": true }),
            ),
            song_id,
        });
    }
    let file = assets
        .iter()
        .find(|asset| asset["flavor"].is_null())
        .ok_or_else(unavailable)?;
    Ok(LibraryAsset::File {
        url: file["URL"].as_str().ok_or_else(unavailable)?.to_string(),
        duration_ms: file["metadata"]["duration"].as_u64().unwrap_or(0),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse_one(body: &Value) -> Result<LibraryAsset> {
        let client = AppleClient::new(Default::default()).expect("client");
        parse(&client, body, "i.one")
    }

    #[test]
    fn picks_the_fairplay_aac_flavor() {
        let body = json!({"songList": [{"songId": "101",
        "hls-key-server-url": "https://a/license", "hls-key-cert-url": "https://a/cert",
        "assets": [
            {"flavor": "28:ctrp256", "URL": "https://a/ctr.m3u8"},
            {"flavor": "30:cbcp256", "URL": "https://a/cbc.m3u8"},
        ]}]});
        let asset = parse_one(&body).expect("asset");
        assert!(matches!(
            asset,
            LibraryAsset::Protected { song_id, playlist_url, .. }
                if song_id == "101" && playlist_url == "https://a/cbc.m3u8"
        ));
    }

    #[test]
    fn an_upload_is_a_plain_file() {
        let body = json!({"songList": [{"songId": -1, "assets": [{"URL": "https://a/u.mp3"}]}]});
        let asset = parse_one(&body).expect("asset");
        assert!(matches!(asset, LibraryAsset::File { url, .. } if url == "https://a/u.mp3"));
    }

    #[test]
    fn a_removed_song_reports_apples_message() {
        let body = json!({"failureType": "3077", "customerMessage": "unavailable"});
        let error = parse_one(&body).err().expect("error");
        assert!(error.to_string().contains("unavailable"));
    }
}
