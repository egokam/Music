//! Whole-track download to a clear file on disk.
//!
//! This is the file-oriented counterpart of [`crate::stream`]. It uses the same
//! catalog/library resolver and FairPlay key source as playback, but deliberately
//! does not set `max_bytes`: an offline registry entry must never describe a
//! truncated fMP4 as a completed download.

use std::path::Path;
use std::sync::Arc;

use am_core::{AudioFormat, SourceQuality};

use crate::client::AppleClient;
use crate::error::Result;
use crate::fetch::{self, FetchReport};
use crate::key_source::KeySource;

/// Result of a whole-file download, including the extension appropriate for
/// the actual asset rather than assuming that every upload is fMP4.
#[derive(Debug, Clone, PartialEq)]
pub struct DownloadReport {
    pub report: FetchReport,
    pub file_extension: String,
    /// Quality to persist in the offline registry. Plain uploads have no
    /// manifest rendition, so their quality remains unknown (`None`).
    pub quality: Option<SourceQuality>,
}

/// Resolves, downloads and decrypts one Apple track into `out_path`.
///
/// The caller should pass a temporary path and rename it only after this
/// function succeeds. The returned report contains the fetch counters, the
/// extension for the final local file, and the quality to persist (`None` for
/// plain uploads, which have no manifest rendition).
pub async fn download_track(
    client: &AppleClient,
    keys: Arc<dyn KeySource>,
    song_id: &str,
    out_path: &Path,
    quality: Option<SourceQuality>,
    format: AudioFormat,
    on_progress: impl FnMut(u64, Option<u64>),
) -> Result<DownloadReport> {
    if let Some(parent) = out_path.parent() {
        tokio::fs::create_dir_all(parent).await?;
    }
    let resolved =
        crate::stream::resolve_playlist(client, keys, song_id, quality.as_ref(), format).await?;
    let file_extension = resolved
        .plain_file_url
        .as_deref()
        .map(plain_file_extension)
        .unwrap_or_else(|| "m4a".into());
    let registry_quality = resolved
        .plain_file_url
        .is_none()
        .then_some(resolved.prepared.quality);
    let http = client.http_client();
    let report = fetch::fetch_prepared(
        &http,
        resolved.keys.as_ref(),
        &resolved.adam_id,
        &resolved.prepared,
        None,
        out_path,
        on_progress,
    )
    .await?;
    Ok(DownloadReport {
        report,
        file_extension,
        quality: registry_quality,
    })
}

/// Uses the source extension for plain uploads; fMP4 assets use `m4a` above.
/// Unknown or unsafe extensions fall back to `bin` rather than producing a
/// misleading media filename.
fn plain_file_extension(url: &str) -> String {
    let extension = url::Url::parse(url).ok().and_then(|url| {
        url.path_segments()
            .and_then(|mut segments| segments.next_back().map(str::to_string))
            .and_then(|name| {
                name.rsplit_once('.')
                    .map(|(_, extension)| extension.to_ascii_lowercase())
            })
    });
    match extension {
        Some(extension)
            if !extension.is_empty()
                && extension.len() <= 16
                && extension.chars().all(|c| c.is_ascii_alphanumeric()) =>
        {
            extension
        }
        _ => "bin".into(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use am_auth::fps::ContentKey;
    use am_core::{ChannelLayout, Codec, SampleKind};
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    struct NoKeys;

    #[async_trait::async_trait]
    impl KeySource for NoKeys {
        async fn key(&self, _adam_id: &str, _uri: &str) -> Result<ContentKey> {
            Err(crate::AppleError::KeySource(
                "unexpected key request".into(),
            ))
        }

        fn describe(&self) -> String {
            "no keys".into()
        }
    }

    #[test]
    fn plain_upload_extensions_come_from_the_asset_url() {
        assert_eq!(
            plain_file_extension("https://example.test/upload.mp3"),
            "mp3"
        );
        assert_eq!(
            plain_file_extension("https://example.test/upload.M4A?x=1"),
            "m4a"
        );
        assert_eq!(plain_file_extension("https://example.test/upload"), "bin");
        assert_eq!(
            plain_file_extension("https://example.test/upload.a%2Fb"),
            "bin"
        );
    }

    #[tokio::test]
    async fn prepared_plain_file_is_written_and_counted() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("listener");
        let address = listener.local_addr().expect("address");
        let server = tokio::spawn(async move {
            let (mut socket, _) = listener.accept().await.expect("connection");
            let mut buffer = [0u8; 1024];
            let _ = socket.read(&mut buffer).await.expect("request");
            let body = b"clear file bytes";
            let header = format!(
                "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                body.len()
            );
            socket.write_all(header.as_bytes()).await.expect("header");
            socket.write_all(body).await.expect("body");
        });

        let quality =
            SourceQuality::new(Codec::Aac, SampleKind::S16, 44_100, ChannelLayout::Stereo);
        let url = format!("http://{address}/upload.mp3");
        let prepared = fetch::plain_file(&url, 1_000, quality).expect("plain playlist");
        let directory = tempfile::tempdir().expect("tempdir");
        let output = directory.path().join("track.mp3");
        let report = fetch::fetch_prepared(
            &reqwest::Client::new(),
            &NoKeys,
            "track",
            &prepared,
            None,
            &output,
            |_, _| {},
        )
        .await
        .expect("fetch");

        assert_eq!(
            tokio::fs::read(&output).await.expect("output"),
            b"clear file bytes"
        );
        assert_eq!(report.bytes, b"clear file bytes".len() as u64);
        assert_eq!(report.fragments, 1);
        assert_eq!(report.quality, quality);
        server.await.expect("server");
    }

    #[tokio::test]
    async fn download_track_uses_the_catalog_manifest_and_writes_the_file() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("listener");
        let address = listener.local_addr().expect("address");
        let master = "#EXTM3U\n#EXT-X-MEDIA:TYPE=AUDIO,GROUP-ID=\"audio-alac-stereo-48000-16\"\n#EXT-X-STREAM-INF:BANDWIDTH=128000,AUDIO=\"audio-alac-stereo-48000-16\"\nmedia.m3u8\n";
        let media = "#EXTM3U\n#EXTINF:1.0,\nsegment.m4a\n";
        let server = tokio::spawn(async move {
            let mut requests = Vec::new();
            for _ in 0..4 {
                let (mut socket, _) = listener.accept().await.expect("connection");
                let mut buffer = [0u8; 8192];
                let read = socket.read(&mut buffer).await.expect("request");
                let request = String::from_utf8_lossy(&buffer[..read]).into_owned();
                let path = request
                    .split_whitespace()
                    .nth(1)
                    .unwrap_or_default()
                    .to_string();
                let (status, content_type, body) = if path.starts_with("/v1/catalog/") {
                    let body = serde_json::json!({"data": [{
                        "id": "123",
                        "type": "songs",
                        "attributes": {"extendedAssetUrls": {
                            "enhancedHls": format!("http://{address}/master.m3u8")
                        }}
                    }]})
                    .to_string()
                    .into_bytes();
                    ("200 OK", "application/json", body)
                } else if path == "/master.m3u8" {
                    (
                        "200 OK",
                        "application/vnd.apple.mpegurl",
                        master.as_bytes().to_vec(),
                    )
                } else if path == "/media.m3u8" {
                    (
                        "200 OK",
                        "application/vnd.apple.mpegurl",
                        media.as_bytes().to_vec(),
                    )
                } else if path == "/segment.m4a" {
                    (
                        "200 OK",
                        "application/octet-stream",
                        b"clear-fragment".to_vec(),
                    )
                } else {
                    ("404 Not Found", "text/plain", b"not found".to_vec())
                };
                let header = format!(
                    "HTTP/1.1 {status}\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    body.len()
                );
                socket.write_all(header.as_bytes()).await.expect("header");
                socket.write_all(&body).await.expect("body");
                requests.push(request);
            }
            requests
        });

        let client = AppleClient::new(crate::ClientConfig {
            host: format!("http://{address}"),
            ..Default::default()
        })
        .expect("client");
        client.set_credentials(crate::auth::Credentials::new("developer"));
        let keys: Arc<dyn KeySource> = Arc::new(NoKeys);
        let directory = tempfile::tempdir().expect("tempdir");
        let output = directory.path().join("track.part");
        let downloaded = download_track(
            &client,
            keys,
            "123",
            &output,
            None,
            am_core::AudioFormat::Lossless,
            |_, _| {},
        )
        .await
        .expect("download");

        assert_eq!(downloaded.file_extension, "m4a");
        assert_eq!(downloaded.report.quality.codec, Codec::Alac);
        assert_eq!(downloaded.quality, Some(downloaded.report.quality));
        assert_eq!(
            tokio::fs::read(&output).await.expect("output"),
            b"clear-fragment"
        );
        let requests = server.await.expect("server");
        assert_eq!(requests.len(), 4);
        assert!(requests[0].starts_with("GET /v1/catalog/us/songs/123?"));
        assert!(requests[1].starts_with("GET /master.m3u8 "));
        assert!(requests[2].starts_with("GET /media.m3u8 "));
        assert!(requests[3].starts_with("GET /segment.m4a "));
    }
}
