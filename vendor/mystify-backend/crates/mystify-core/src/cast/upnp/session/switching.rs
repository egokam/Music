//! Regression tests for changing songs without tearing down the DLNA session.
use super::*;
use crate::cast::upnp::soap::parse_xml;
use std::fs;
use std::time::Duration;
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::TcpListener;

async fn silent_clip(session: &mut UpnpSession, dir: &Path, name: &str, ms: u64) -> TrackMeta {
    let path = dir.join(format!("{name}.wav"));
    let silent = vec![0.; (ms * 44100 / 1000 * 2) as usize];
    fs::write(&path, encode_wav_16bit(44100, 2, &silent)).unwrap();
    let track = Track {
        uri: format!("mystify:test:{name}"),
        title: format!("Mystify silent test {name}"),
        artist_names: "Mystify".into(),
        duration_ms: ms,
        ..Default::default()
    };
    let cache = AudioCache::new(dir, 1024 * 1024);
    session
        .prepare_track(&ApiClient::new(""), &cache, &track, Some(&path))
        .await
        .unwrap()
}

/// Return each response only after the expected SOAP command arrives. A second
/// SetAVTransportURI before STOPPED is the sequence the real TV rejected with 705.
async fn serve(listener: TcpListener, script: Vec<(&'static str, &'static str)>) -> Vec<String> {
    let mut uris = Vec::new();
    for (expected, result) in script {
        let mut stream = BufReader::new(listener.accept().await.unwrap().0);
        let mut length = 0;
        let mut line = String::new();
        loop {
            line.clear();
            assert!(stream.read_line(&mut line).await.unwrap() > 0);
            if line == "\r\n" {
                break;
            }
            if let Some(size) = line.to_ascii_lowercase().strip_prefix("content-length:") {
                length = size.trim().parse().unwrap();
            }
        }
        let mut buf = vec![0; length];
        stream.read_exact(&mut buf).await.unwrap();
        let body = parse_xml(std::str::from_utf8(&buf).unwrap()).unwrap();
        let action = &body.children[0].children[0].children[0];
        assert_eq!(action.name, expected);
        if let Some(uri) = action.direct_text("CurrentURI") {
            uris.push(uri.to_owned());
        }
        let (status, xml) = match result {
            "701" => (
                "500 Fault",
                "<Fault><errorCode>701</errorCode></Fault>".to_string(),
            ),
            "" => ("200 OK", "<OK/>".to_string()),
            time if expected == "GetPositionInfo" => (
                "200 OK",
                format!("<Position><RelTime>{time}</RelTime><TrackDuration>0:03:00</TrackDuration></Position>"),
            ),
            state => (
                "200 OK",
                format!("<CurrentTransportState>{state}</CurrentTransportState>"),
            ),
        };
        let reply = format!(
            "HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{xml}",
            xml.len()
        );
        stream.get_mut().write_all(reply.as_bytes()).await.unwrap();
    }
    uris
}

async fn change_tracks(model: &str, handoff: &[(&'static str, &'static str)]) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let controller = UpnpController::test_renderer(model, listener.local_addr().unwrap());
    let mut session = UpnpSession::with_controller(controller).unwrap();
    let load = [("SetAVTransportURI", ""), ("Play", "")];
    let script = [load.as_slice(), handoff, &load].concat();
    let receiver = tokio::spawn(serve(listener, script));
    let dir = tempfile::tempdir().unwrap();
    let a = silent_clip(&mut session, dir.path(), "A", 130).await;
    session.play_prepared(&a).await.unwrap();
    let b = silent_clip(&mut session, dir.path(), "B", 260).await;
    assert_eq!(session.current_uri.as_ref(), Some(&a.id));
    let client = http_client();
    assert_eq!(
        client.head(&a.media_url).send().await.unwrap().status(),
        200
    );
    session.play_prepared(&b).await.unwrap();
    assert_eq!(session.current_uri.as_ref(), Some(&b.id));
    assert_ne!(a.media_url, b.media_url);
    assert_eq!(client.get(&a.media_url).send().await.unwrap().status(), 404);
    let response = client.get(&b.media_url).send().await.unwrap();
    assert_eq!(response.status(), 200);
    assert!(!response.bytes().await.unwrap().is_empty());
    let uris = tokio::time::timeout(Duration::from_secs(2), receiver)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(uris, [a.media_url, b.media_url]);
}

#[tokio::test]
async fn samsung_stops_and_waits_for_idle_without_revoking_the_next_mp3() {
    change_tracks(
        "UA46D6600",
        &[
            ("Stop", ""),
            ("GetTransportInfo", "TRANSITIONING"),
            ("GetTransportInfo", "STOPPED"),
        ],
    )
    .await;
}

#[tokio::test]
async fn already_finished_samsung_track_can_advance_after_a_rejected_stop() {
    change_tracks(
        "UA46D6600",
        &[("Stop", "701"), ("GetTransportInfo", "NO_MEDIA_PRESENT")],
    )
    .await;
}

#[tokio::test]
async fn generic_renderers_keep_their_direct_switch() {
    change_tracks("Speaker", &[]).await;
}

#[tokio::test]
async fn samsung_replay_becomes_a_single_stop_before_the_next_song() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let controller = UpnpController::test_renderer("UA46D6600", listener.local_addr().unwrap());
    let mut session = UpnpSession::with_controller(controller).unwrap();
    let receiver = tokio::spawn(serve(
        listener,
        vec![
            ("SetAVTransportURI", ""),
            ("Play", ""),
            ("GetTransportInfo", "PLAYING"),
            ("GetPositionInfo", "0:02:59"),
            ("GetTransportInfo", "TRANSITIONING"),
            ("GetPositionInfo", "0:00:00"),
            ("GetTransportInfo", "PLAYING"),
            ("GetPositionInfo", "0:00:00"),
            ("Stop", ""),
            ("GetTransportInfo", "STOPPED"),
            ("GetTransportInfo", "NO_MEDIA_PRESENT"),
            ("SetAVTransportURI", ""),
            ("Play", ""),
            ("GetTransportInfo", "PLAYING"),
            ("GetPositionInfo", "0:00:01"),
            ("GetTransportInfo", "STOPPED"),
        ],
    ));
    let dir = tempfile::tempdir().unwrap();
    let a = silent_clip(&mut session, dir.path(), "A", 130).await;
    session.play_prepared(&a).await.unwrap();
    for expected in ["PLAYING", "TRANSITIONING", "STOPPED", "NO_MEDIA_PRESENT"] {
        assert_eq!(session.poll_playback().await.unwrap().state, expected);
    }
    let b = silent_clip(&mut session, dir.path(), "B", 260).await;
    session.play_prepared(&b).await.unwrap();
    assert_eq!(session.poll_playback().await.unwrap().state, "PLAYING");
    assert_eq!(session.poll_playback().await.unwrap().state, "STOPPED");
    assert_eq!(receiver.await.unwrap(), [a.media_url, b.media_url]);
}
