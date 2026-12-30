//! Server-provided session controls for personalized playlists, including Discover Weekly.
//!
//! Spotify supplies the identifiers and localized labels; selecting a control regenerates
//! the playlist on Spotify. These are not filters over the songs already loaded locally.

use crate::{ApiClient, SpotifyError};
use base64::{engine::general_purpose::STANDARD, Engine};
use mystify_proto::endpoints::{PATH_PLAYLIST_V2, SPCLIENT_BASE};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::{HashMap, HashSet};

const DISPLAY_PREFIX: &str = "session_control_display";
const SELECTED_SIGNALS: &str = "session_control.selected_signals";
pub const RESET_SIGNAL: &str = "session-control-reset";

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PlaylistSignal {
    pub identifier: String,
    pub label: String,
    pub selected: bool,
}

/// Reads either a GraphQL playlist or a spclient playlist-v2 response. Labels alone
/// never create controls: the corresponding signal must also be offered by Spotify.
pub fn parse_playlist_signals(playlist: &Value) -> Vec<PlaylistSignal> {
    let attributes = playlist
        .pointer("/attributes/formatAttributes")
        .or_else(|| playlist.get("attributes"))
        .and_then(Value::as_array);
    let attributes: HashMap<&str, &str> = attributes
        .into_iter()
        .flatten()
        .filter_map(|a| Some((a.get("key")?.as_str()?, a.get("value")?.as_str()?)))
        .collect();
    let selected: HashSet<&str> = attributes
        .get(SELECTED_SIGNALS)
        .into_iter()
        .flat_map(|s| s.split(','))
        .map(str::trim)
        .collect();
    let signals = playlist
        .pointer("/contents/availableSignals")
        .or_else(|| playlist.get("availableSignals"))
        .and_then(Value::as_array);
    let mut seen = HashSet::new();
    signals
        .into_iter()
        .flatten()
        .filter_map(|signal| {
            let identifier = signal
                .as_str()
                .or_else(|| signal.get("identifier").and_then(Value::as_str))
                .or_else(|| signal.get("name").and_then(Value::as_str))?;
            if !identifier.starts_with(DISPLAY_PREFIX) || !seen.insert(identifier) {
                return None;
            }
            let id = identifier.rsplit('$').next()?;
            let label = attributes
                .get(format!("{DISPLAY_PREFIX}.displayName.{id}").as_str())?
                .trim();
            if label.is_empty() {
                return None;
            }
            Some(PlaylistSignal {
                identifier: identifier.to_owned(),
                label: label.to_owned(),
                selected: selected.contains(identifier),
            })
        })
        .collect()
}

fn signal_request(uri: &str, identifier: &str) -> Result<(String, Value), SpotifyError> {
    let id = uri
        .strip_prefix("spotify:playlist:")
        .filter(|id| id.len() == 22 && id.bytes().all(|b| b.is_ascii_alphanumeric()))
        .ok_or_else(|| SpotifyError::Status {
            status: 0,
            body: "invalid playlist URI".into(),
        })?;
    if identifier != RESET_SIGNAL && !identifier.starts_with(DISPLAY_PREFIX) {
        return Err(SpotifyError::Status {
            status: 0,
            body: "invalid playlist session control".into(),
        });
    }
    // The web player sends a playlist signal using the enhance lens. The data
    // is a protobuf LensSignalData with field 1 (lensIdentifier) = "enhance".
    let mut data = Vec::new();
    crate::proto::field_string(&mut data, 1, "enhance");
    Ok((
        format!("{SPCLIENT_BASE}{PATH_PLAYLIST_V2}{id}/signals?spotify-apply-lenses=enhance"),
        json!({ "emittedSignals": [{ "identifier": identifier, "data": STANDARD.encode(data) }] }),
    ))
}

/// Emits one of Spotify's offered session controls, or [`RESET_SIGNAL`] to clear
/// the selection. Reload the playlist after success to confirm its new contents.
pub async fn emit_playlist_signal(
    api: &ApiClient,
    uri: &str,
    identifier: &str,
) -> Result<(), SpotifyError> {
    let (url, body) = signal_request(uri, identifier)?;
    post_signal(api, &url, &body).await
}

async fn post_signal(api: &ApiClient, url: &str, body: &Value) -> Result<(), SpotifyError> {
    // The response can contain a playlist diff, but the caller refreshes the
    // complete playlist instead. An empty successful response is valid too.
    api.post_bytes_with_headers(
        url,
        serde_json::to_vec(body)?,
        &[
            ("Content-Type", "application/json"),
            ("Accept", "application/json"),
            ("App-Platform", "Win32"),
            (
                "Spotify-App-Version",
                crate::client::SPOTIFY_DESKTOP_VERSION,
            ),
        ],
    )
    .await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    const URI: &str = "spotify:playlist:37i9dQZEVXcJZyENOWUFo7";
    const INDIE: &str = "session_control_display$genre$indie";
    const RB: &str = "session_control_display$genre$rnb";

    #[test]
    fn reads_localized_graphql_controls_and_selection() {
        let playlist = json!({
            "attributes": [
                { "key": "session_control_display.displayName.indie", "value": "Go deeper into indie" },
                { "key": "session_control_display.displayName.rnb", "value": "Más r&b" },
                { "key": SELECTED_SIGNALS, "value": format!(" {INDIE}, {RB} ") }
            ],
            "availableSignals": [{ "name": INDIE }, { "name": RB }]
        });
        let signals = parse_playlist_signals(&playlist);
        assert_eq!(signals.len(), 2);
        assert_eq!(
            signals[0],
            PlaylistSignal {
                identifier: INDIE.into(),
                label: "Go deeper into indie".into(),
                selected: true
            }
        );
        assert_eq!(signals[1].label, "Más r&b");
        assert!(signals[1].selected);
    }

    #[test]
    fn reads_spclient_controls_in_server_order_without_inventing_choices() {
        let playlist = json!({
            "attributes": { "format": "discover-weekly", "formatAttributes": [
                { "key": "session_control_display.displayName.indie", "value": "Go deeper into indie" },
                { "key": "session_control_display.displayName.rnb", "value": "Lean into r&b" },
                { "key": "session_control_display.displayName.empty", "value": "  " },
                { "key": SELECTED_SIGNALS, "value": INDIE }
            ] },
            "contents": { "availableSignals": [
                { "identifier": RB }, { "identifier": INDIE }, { "identifier": INDIE },
                { "identifier": "session-control-reset" }, { "identifier": "skip" },
                { "identifier": "session_control_display$missing" },
                { "identifier": "session_control_display$empty" }, {}, null
            ] }
        });
        let signals = parse_playlist_signals(&playlist);
        assert_eq!(
            signals
                .iter()
                .map(|s| s.identifier.as_str())
                .collect::<Vec<_>>(),
            [RB, INDIE]
        );
        assert!(!signals[0].selected);
        assert!(signals[1].selected);
        assert!(
            parse_playlist_signals(&json!({ "attributes": playlist["attributes"] })).is_empty()
        );
        assert!(parse_playlist_signals(&json!({ "name": "Discover Weekly" })).is_empty());
    }

    #[test]
    fn malformed_or_missing_metadata_has_no_controls() {
        for playlist in [
            Value::Null,
            json!({}),
            json!({ "attributes": null, "availableSignals": [] }),
            json!({ "attributes": {}, "availableSignals": [INDIE] }),
        ] {
            assert!(parse_playlist_signals(&playlist).is_empty());
        }
    }

    #[test]
    fn emits_the_offered_identifier_and_enhance_lens_for_select_and_reset() {
        for identifier in [INDIE, RESET_SIGNAL] {
            let (url, body) = signal_request(URI, identifier).unwrap();
            assert_eq!(url, "https://spclient.wg.spotify.com/playlist/v2/playlist/37i9dQZEVXcJZyENOWUFo7/signals?spotify-apply-lenses=enhance");
            assert_eq!(
                body,
                json!({ "emittedSignals": [{ "identifier": identifier, "data": "CgdlbmhhbmNl" }] })
            );
        }
        for uri in [
            "spotify:track:37i9dQZEVXcJZyENOWUFo7",
            "spotify:playlist:../other",
            "",
        ] {
            assert!(signal_request(uri, INDIE).is_err());
        }
        for identifier in ["", "skip", "reset"] {
            assert!(signal_request(URI, identifier).is_err());
        }
    }

    fn server(status: &str) -> (String, std::thread::JoinHandle<String>) {
        use std::io::{BufRead, BufReader, Read, Write};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/signals", listener.local_addr().unwrap());
        let status = status.to_owned();
        let handle = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            stream
                .set_read_timeout(Some(std::time::Duration::from_secs(5)))
                .unwrap();
            let mut reader = BufReader::new(&stream);
            let mut request = String::new();
            let mut content_length = 0;
            loop {
                let mut line = String::new();
                assert!(reader.read_line(&mut line).unwrap() > 0);
                request.push_str(&line);
                if line == "\r\n" {
                    break;
                }
                if let Some(value) = line.to_ascii_lowercase().strip_prefix("content-length:") {
                    content_length = value.trim().parse().unwrap();
                }
            }
            let mut body = vec![0; content_length];
            reader.read_exact(&mut body).unwrap();
            request.push_str(std::str::from_utf8(&body).unwrap());
            write!(
                stream,
                "HTTP/1.1 {status}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
            )
            .unwrap();
            request
        });
        (url, handle)
    }

    #[tokio::test]
    async fn posts_authenticated_json_and_accepts_empty_success() {
        let (_, body) = signal_request(URI, INDIE).unwrap();
        for status in ["200 OK", "204 No Content"] {
            let (url, handle) = server(status);
            post_signal(&ApiClient::new("fixture-token"), &url, &body)
                .await
                .unwrap();
            let request = handle.join().unwrap();
            let (headers, sent) = request.split_once("\r\n\r\n").unwrap();
            assert!(headers.starts_with("POST /signals HTTP/1.1"));
            assert!(headers
                .to_ascii_lowercase()
                .contains("authorization: bearer fixture-token"));
            assert!(headers
                .to_ascii_lowercase()
                .contains("content-type: application/json"));
            assert_eq!(serde_json::from_str::<Value>(sent).unwrap(), body);
        }
    }

    #[tokio::test]
    async fn rejected_controls_remain_errors() {
        let (url, handle) = server("403 Forbidden");
        let (_, body) = signal_request(URI, INDIE).unwrap();
        let error = post_signal(&ApiClient::new("fixture-token"), &url, &body)
            .await
            .unwrap_err();
        handle.join().unwrap();
        assert!(matches!(error, SpotifyError::Status { status: 403, .. }));
    }
}
