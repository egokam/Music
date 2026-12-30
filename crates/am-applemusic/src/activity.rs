//! MusicKit play-activity events, used by “Recently Played”.
//!
//! The request shape in this module follows the web player's MusicKit
//! serializer. It deliberately contains no credential-valued descriptor
//! fields: authentication is carried by the HTTP headers instead.

use am_core::Track;
use serde_json::{json, Map, Value};
use std::time::{SystemTime, UNIX_EPOCH};

/// Production MusicKit activity endpoint.
pub const ACTIVITY_URL: &str = "https://universal-activity-service.itunes.apple.com/play";

/// The two playback events needed by the recent-played history.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PlayEvent {
    Start,
    End,
}

impl PlayEvent {
    fn code(self) -> u8 {
        match self {
            Self::Start => 1,
            Self::End => 0,
        }
    }
}

/// The container in which a track was started.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ActivityContainer {
    Album(String),
    Radio { id: String, hash: Option<String> },
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis()
        .min(u64::MAX as u128) as u64
}

/// The web player generates a fresh 16-hex-character identifier for every
/// activity descriptor (`HTe()` in its serializer).
fn persistent_id() -> String {
    let id = uuid::Uuid::new_v4().simple().to_string();
    id[..16].to_string()
}

/// MusicKit treats these prefixed identifiers as cloud/library identifiers.
/// The character class in the original regular expression also contains `|`;
/// keeping it here avoids accidentally changing the wire contract.
fn is_prefixed_id(id: &str) -> bool {
    let Some((prefix, rest)) = id.split_once('.') else {
        return false;
    };
    prefix.len() == 1
        && matches!(prefix.as_bytes()[0], b'a' | b'i' | b'l' | b'p' | b'|')
        && !rest.is_empty()
        && rest
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-')
}

fn radio_numeric_id(id: &str) -> Option<u64> {
    let digits = id.strip_prefix("st.").or_else(|| id.strip_prefix("ra."))?;
    (!digits.is_empty() && digits.bytes().all(|byte| byte.is_ascii_digit()))
        .then(|| digits.parse().ok())
        .flatten()
}

fn container_fields(container: Option<&ActivityContainer>) -> (u8, Map<String, Value>) {
    let Some(container) = container else {
        return (0, Map::new());
    };
    match container {
        ActivityContainer::Album(id) => {
            let key = if is_prefixed_id(id) {
                "cloud-album-id"
            } else {
                "album-adam-id"
            };
            let mut ids = Map::new();
            ids.insert(key.to_string(), Value::String(id.clone()));
            (3, ids)
        }
        ActivityContainer::Radio { id, hash } => {
            let mut ids = Map::new();
            ids.insert("station-id".to_string(), Value::String(id.clone()));
            if let Some(number) = radio_numeric_id(id) {
                ids.insert("station-personalized-id".to_string(), json!(number));
            }
            if let Some(hash) = hash.as_deref().filter(|hash| !hash.is_empty()) {
                ids.insert("station-hash".to_string(), Value::String(hash.to_string()));
            }
            (1, ids)
        }
    }
}

fn track_ids(track: &Track, container: Option<&ActivityContainer>) -> Map<String, Value> {
    let id = track.id.as_str();
    let mut ids = Map::new();
    if is_prefixed_id(id) {
        ids.insert("cloud-id".to_string(), Value::String(id.to_string()));
    } else if matches!(container, Some(ActivityContainer::Radio { .. })) {
        if let Some(number) = radio_numeric_id(id).or_else(|| id.parse().ok()) {
            ids.insert("radio-adam-id".to_string(), json!(number));
        }
    } else if radio_numeric_id(id).is_none() {
        // Ordinary catalog songs use their catalog id as the subscription
        // Adam id. `cloud-id` is only added when MusicKit has a separate one;
        // the domain Track does not, so it is intentionally omitted here.
        ids.insert(
            "subscription-adam-id".to_string(),
            Value::String(id.to_string()),
        );
    }
    ids
}

#[allow(clippy::too_many_arguments)]
fn build_event(
    track: &Track,
    event: PlayEvent,
    container: Option<ActivityContainer>,
    position_ms: u64,
    initial_position_ms: u64,
    started_at_ms: u64,
    now_ms: u64,
    end_reason_type: u8,
) -> Option<Value> {
    // Local files have no catalog identity and must never be reported as
    // Apple Music catalog plays.
    if track.id.as_str().starts_with("local:") {
        return None;
    }

    let (container_type, container_ids) = container_fields(container.as_ref());
    let ids = track_ids(track, container.as_ref());
    let mut descriptor = Map::new();
    descriptor.insert("event-type".to_string(), json!(event.code()));
    descriptor.insert("type".to_string(), json!(1)); // ITUNES_STORE_CONTENT
    descriptor.insert("media-type".to_string(), json!(0)); // AUDIO
    descriptor.insert("container-type".to_string(), json!(container_type));
    if !container_ids.is_empty() {
        descriptor.insert("container-ids".to_string(), Value::Object(container_ids));
    }
    if !ids.is_empty() {
        descriptor.insert("ids".to_string(), Value::Object(ids));
    }
    if let Some(duration) = track.duration_ms {
        descriptor.insert(
            "media-duration-in-milliseconds".to_string(),
            json!(duration),
        );
    }
    let start_position_ms = if event == PlayEvent::Start {
        position_ms
    } else {
        initial_position_ms
    };
    descriptor.insert(
        "start-position-in-milliseconds".to_string(),
        json!(start_position_ms),
    );
    if event == PlayEvent::End {
        descriptor.insert(
            "end-position-in-milliseconds".to_string(),
            json!(position_ms),
        );
        descriptor.insert("end-reason-type".to_string(), json!(end_reason_type));
    }
    descriptor.insert(
        "milliseconds-since-play".to_string(),
        json!(now_ms.saturating_sub(started_at_ms)),
    );
    descriptor.insert("private-enabled".to_string(), json!(false));
    descriptor.insert("offline".to_string(), json!(false));
    descriptor.insert("sb-enabled".to_string(), json!(true));
    descriptor.insert("internal-build".to_string(), json!(false));
    // The Apple Music web app identifies itself as WEB_APP (16). Without this
    // source the activity endpoint returns 200 but does not materialize recent.
    descriptor.insert("source-type".to_string(), json!(16));
    descriptor.insert("persistent-id".to_string(), json!(persistent_id()));

    Some(json!({
        "client_id": "JSCLIENT",
        "event_type": "JSPLAY",
        "data": [Value::Object(descriptor)],
    }))
}

/// Builds an initial-play event without inventing a container. Callers that
/// started playback from an album or station must use [`track_started_in`].
pub fn track_started(track: &Track) -> Option<Value> {
    let now = now_ms();
    build_event(track, PlayEvent::Start, None, 0, 0, now, now, 7)
}

/// Builds an initial-play event with an explicit container (for example a
/// radio station rather than the track's album).
pub fn track_started_in(track: &Track, container: ActivityContainer) -> Option<Value> {
    let now = now_ms();
    build_event(track, PlayEvent::Start, Some(container), 0, 0, now, now, 7)
}

/// Builds a natural-end event starting from the beginning of the track.
/// `started_at_ms` is the initial-play timestamp in the same Unix-millisecond
/// clock used by [`track_started`].
pub fn track_ended(track: &Track, position_ms: u64, started_at_ms: u64) -> Option<Value> {
    track_ended_from(track, 0, position_ms, started_at_ms)
}

/// Builds a natural-end event with an explicit initial playback position.
pub fn track_ended_from(
    track: &Track,
    initial_position_ms: u64,
    position_ms: u64,
    started_at_ms: u64,
) -> Option<Value> {
    track_ended_from_with_reason(track, initial_position_ms, position_ms, started_at_ms, 7)
}

/// Builds an end event with an explicit end-reason code from the MusicKit enum.
pub fn track_ended_from_with_reason(
    track: &Track,
    initial_position_ms: u64,
    position_ms: u64,
    started_at_ms: u64,
    end_reason_type: u8,
) -> Option<Value> {
    build_event(
        track,
        PlayEvent::End,
        None,
        position_ms,
        initial_position_ms,
        started_at_ms,
        now_ms(),
        end_reason_type,
    )
}

/// Builds an end event with an explicit container, matching
/// [`track_started_in`], starting from the beginning of the track.
pub fn track_ended_in(
    track: &Track,
    container: ActivityContainer,
    position_ms: u64,
    started_at_ms: u64,
) -> Option<Value> {
    track_ended_in_from(track, container, 0, position_ms, started_at_ms)
}

/// Builds a natural-end event with an explicit container and initial position.
pub fn track_ended_in_from(
    track: &Track,
    container: ActivityContainer,
    initial_position_ms: u64,
    position_ms: u64,
    started_at_ms: u64,
) -> Option<Value> {
    track_ended_in_from_with_reason(
        track,
        container,
        initial_position_ms,
        position_ms,
        started_at_ms,
        7,
    )
}

/// Builds an end event with an explicit container and end-reason code.
pub fn track_ended_in_from_with_reason(
    track: &Track,
    container: ActivityContainer,
    initial_position_ms: u64,
    position_ms: u64,
    started_at_ms: u64,
    end_reason_type: u8,
) -> Option<Value> {
    build_event(
        track,
        PlayEvent::End,
        Some(container),
        position_ms,
        initial_position_ms,
        started_at_ms,
        now_ms(),
        end_reason_type,
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use am_core::Id;

    fn track(id: &str, album_id: Option<&str>) -> Track {
        Track {
            id: Id::new(id),
            title: "Song".into(),
            artist: "Artist".into(),
            album: "Album".into(),
            album_id: album_id.map(Id::new),
            artist_id: None,
            artwork: None,
            duration_ms: Some(151_000),
            disc_number: None,
            track_number: None,
            qualities: Vec::new(),
            has_lyrics: false,
            is_favourite: false,
            info: Default::default(),
        }
    }

    #[test]
    fn catalog_song_start_has_musickit_envelope_without_invented_container() {
        let body = track_started(&track("1794692537", Some("1794692228"))).expect("body");
        assert_eq!(body["client_id"], "JSCLIENT");
        assert_eq!(body["event_type"], "JSPLAY");
        let event = &body["data"][0];
        assert_eq!(event["event-type"], 1);
        assert_eq!(event["type"], 1);
        assert_eq!(event["media-type"], 0);
        assert_eq!(event["container-type"], 0);
        assert!(event.get("container-ids").is_none());
        assert_eq!(event["ids"]["subscription-adam-id"], "1794692537");
        assert_eq!(event["media-duration-in-milliseconds"], 151_000);
        assert_eq!(event["start-position-in-milliseconds"], 0);
        assert_eq!(event["milliseconds-since-play"], 0);
        assert_eq!(event["source-type"], 16);
        let persistent_id = event["persistent-id"].as_str().expect("persistent id");
        assert_eq!(persistent_id.len(), 16);
        assert!(persistent_id.bytes().all(|byte| byte.is_ascii_hexdigit()));
        assert!(event.get("timestamp").is_none());
        assert!(event.get("developer-token").is_none());
        assert!(event.get("user-token").is_none());
    }

    #[test]
    fn explicit_album_context_uses_album_adam_id() {
        let body = track_started_in(
            &track("1794692537", Some("1794692228")),
            ActivityContainer::Album("1794692228".into()),
        )
        .expect("body");
        let event = &body["data"][0];
        assert_eq!(event["container-type"], 3);
        assert_eq!(event["container-ids"]["album-adam-id"], "1794692228");
    }

    #[test]
    fn prefixed_ids_use_cloud_keys() {
        let body = track_started_in(
            &track("i.abc-123", Some("p.album-1")),
            ActivityContainer::Album("p.album-1".into()),
        )
        .expect("body");
        let event = &body["data"][0];
        assert_eq!(event["ids"]["cloud-id"], "i.abc-123");
        assert!(event["ids"].get("subscription-adam-id").is_none());
        assert_eq!(event["container-ids"]["cloud-album-id"], "p.album-1");
        assert!(event["container-ids"].get("album-adam-id").is_none());
    }

    #[test]
    fn local_files_are_not_reported() {
        assert!(track_started(&track("local:7", None)).is_none());
    }

    #[test]
    fn radio_container_keeps_station_identity() {
        let body = track_started_in(
            &track("1794692537", None),
            ActivityContainer::Radio {
                id: "ra.42".into(),
                hash: Some("hash".into()),
            },
        )
        .expect("body");
        let event = &body["data"][0];
        assert_eq!(event["container-type"], 1);
        assert_eq!(event["container-ids"]["station-id"], "ra.42");
        assert_eq!(event["container-ids"]["station-personalized-id"], 42);
        assert_eq!(event["container-ids"]["station-hash"], "hash");
        assert_eq!(event["ids"]["radio-adam-id"], 1794692537);
        assert!(event["ids"].get("subscription-adam-id").is_none());
    }

    #[test]
    fn end_event_contains_positions_and_natural_end_reason() {
        let body = track_ended(&track("123", None), 151_000, 1_000).expect("body");
        let event = &body["data"][0];
        assert_eq!(event["event-type"], 0);
        assert_eq!(event["start-position-in-milliseconds"], 0);
        assert_eq!(event["end-position-in-milliseconds"], 151_000);
        assert_eq!(event["end-reason-type"], 7);
        assert!(event["milliseconds-since-play"].as_u64().is_some());
    }

    #[test]
    fn end_event_preserves_a_nonzero_initial_position() {
        let body = track_ended_from(&track("123", None), 71_000, 151_000, 1_000).expect("body");
        let event = &body["data"][0];
        assert_eq!(event["start-position-in-milliseconds"], 71_000);
        assert_eq!(event["end-position-in-milliseconds"], 151_000);
    }
}
