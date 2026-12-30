//! Apple's own radio: the page of the web player, the live channels and the
//! recorded shows.
//!
//! These are not made of songs, unlike the stations built around one: each is a
//! single stream. A show ends, a live channel goes on for as long as its
//! playlist grows.

use std::sync::Arc;

use am_auth::fps::ContentKey;
use am_core::{Artwork, ChannelLayout, Codec, SampleKind, SourceQuality};
use reqwest::Method;
use serde_json::{json, Value};
use url::Url;

use crate::broadcast::{self, Live};
use crate::browse::{self, BrowseBlock};
use crate::client::AppleClient;
use crate::error::{AppleError, Result};
use crate::fetch::{self, PreparedPlaylist};
use crate::home::{text, HomeItem, ItemKind};
use crate::key_source::KeySource;
use crate::manifest::{attribute, MediaPlaylist};
use crate::stream::ResolvedPlaylist;
use crate::webplay::WebKeys;

/// What the streams declare; the decoder measures the real one.
const RADIO_AAC: SourceQuality = SourceQuality {
    codec: Codec::Aac,
    sample_kind: SampleKind::S16,
    sample_rate: 44_100,
    channels: ChannelLayout::Stereo,
    bitrate: Some(256_000),
    dolby: false,
};
/// Segments between the one played first and the newest one.
const BEHIND: u64 = 3;

/// Whether `id` is a stream of the radio, to be played as if it were a song.
/// Stations made of songs have the same kind of id, but it never is a song's.
pub fn is_radio(id: &str) -> bool {
    id.starts_with("ra.")
}

/// The card of a live channel or of a show.
pub(crate) fn card(resource: &Value) -> Option<HomeItem> {
    let play = resource.pointer("/attributes/playParams")?;
    if play["format"] != "stream" {
        return None;
    }
    let live = resource.pointer("/attributes/isLive") == Some(&Value::Bool(true));
    let square = [
        "/attributes/editorialArtwork/backgroundStatic1x1/url",
        "/attributes/artwork/url",
    ];
    let square = square.iter().find_map(|path| text(resource, path));
    Some(HomeItem {
        kind: ItemKind::Radio { live },
        id: text(resource, "/id")?.to_string(),
        title: text(resource, "/attributes/name")?.to_string(),
        subtitle: text(resource, "/attributes/editorialNotes/tagline")
            .or_else(|| text(resource, "/attributes/editorialNotes/short"))
            .unwrap_or(if live { "Live" } else { "Radio show" })
            .to_string(),
        artwork: square.map(|url| Artwork {
            url_template: cropped(url),
            width: None,
            height: None,
        }),
        motion: None,
    })
}

/// Asks for a crop of the picture instead of a fitted or stretched one.
fn cropped(url: &str) -> String {
    let url = url.replace("{f}", "jpg");
    for fit in ["{h}{c}.", "{h}bb.", "{h}sr."] {
        if url.contains(fit) {
            return url.replace(fit, "{h}cc.");
        }
    }
    url
}

impl AppleClient {
    /// The Radio page, as the web player shows it to a subscriber.
    pub async fn radio(&self) -> Result<Vec<BrowseBlock>> {
        let body = self.grouping_json("radio").await?;
        // The other tabs are the same page for who has no subscription.
        Ok(browse::tab_blocks(&body, Some(1)))
    }
}

/// Where the stream `id` is and who has its keys, if it needs any.
pub(crate) async fn resolve(client: &AppleClient, id: &str) -> Result<ResolvedPlaylist> {
    let storefront = &client.config().storefront.0;
    let path = format!("/v1/catalog/{storefront}/stations/{id}");
    let station: Value = client.request(Method::GET, &path, &[], true, None).await?;
    let play = station
        .pointer("/data/0/attributes/playParams")
        .and_then(Value::as_object)
        .ok_or_else(|| AppleError::NoRendition(id.to_string()))?;
    // Other broadcasters are only found with everything Apple says of them.
    let mut query: Vec<(&str, String)> = play
        .iter()
        .map(|(name, value)| {
            let value = value
                .as_str()
                .map_or_else(|| value.to_string(), str::to_string);
            (name.as_str(), value)
        })
        .collect();
    query.push(("keyFormat", "web".to_string()));
    let body: Value = client
        .request(Method::GET, "/v1/play/assets", &query, true, None)
        .await?;
    let asset = &body["results"]["assets"][0];
    let field = |name: &str| {
        asset[name]
            .as_str()
            .map(str::to_string)
            .ok_or_else(|| AppleError::NoRendition(id.to_string()))
    };
    let http = client.http_client();
    let master = Url::parse(&field("url")?)?;
    if play.get("hasDrm") != Some(&Value::Bool(true)) {
        return Ok(ResolvedPlaylist {
            live: Some(broadcast::find(&http, master.clone()).await?),
            prepared: PreparedPlaylist {
                quality: RADIO_AAC,
                media: MediaPlaylist::default(),
                media_base: master,
                init: Vec::new(),
                tencs: Default::default(),
                duration: Default::default(),
            },
            adam_id: id.to_string(),
            keys: Arc::new(NoKeys),
            plain_file_url: None,
        });
    }
    let best = best_variant(&fetch::get_text(&http, master.as_str()).await?)
        .ok_or_else(|| AppleError::NoRendition(id.to_string()))?;
    let playlist = master.join(&best)?;
    let prepared = fetch::prepare_media(&http, playlist.as_str(), RADIO_AAC).await?;
    let live = !prepared.media.ended;
    let extra = if live {
        json!({ "event": "beats1" })
    } else {
        json!({ "adamId": id, "isLibrary": false, "user-initiated": true })
    };
    let keys = WebKeys::new(
        client,
        field("keyServerUrl")?,
        field("fairPlayKeyCertificateUrl")?,
        extra,
    );
    Ok(ResolvedPlaylist {
        prepared,
        adam_id: id.to_string(),
        keys: Arc::new(keys),
        plain_file_url: None,
        live: live.then_some(Live::Fragments(playlist)),
    })
}

/// The variant with the highest bandwidth.
pub(crate) fn best_variant(master: &str) -> Option<String> {
    let mut best: Option<(u32, &str)> = None;
    let mut lines = master.lines().map(str::trim);
    while let Some(line) = lines.next() {
        let Some(list) = line.strip_prefix("#EXT-X-STREAM-INF:") else {
            continue;
        };
        // `AVERAGE-BANDWIDTH` ends with the same letters.
        let list = format!(",{list}");
        let bandwidth = attribute(&list, ",BANDWIDTH").and_then(|value| value.parse().ok());
        let uri = lines.find(|line| !line.is_empty() && !line.starts_with('#'))?;
        let bandwidth = bandwidth.unwrap_or(0);
        // The first of two equal ones: the other is its backup.
        if best.is_none_or(|(known, _)| bandwidth > known) {
            best = Some((bandwidth, uri));
        }
    }
    best.map(|(_, uri)| uri.to_string())
}

/// The key source of what is sent in the clear.
struct NoKeys;

#[async_trait::async_trait]
impl KeySource for NoKeys {
    async fn key(&self, _adam_id: &str, uri: &str) -> Result<ContentKey> {
        Err(AppleError::KeySource(format!("no key for {uri}")))
    }

    fn describe(&self) -> String {
        "none".to_string()
    }
}

/// Position in `media` of the segment to play after the one numbered `last`,
/// or close to the newest one at first. `None` when it is not there yet.
pub(crate) fn next_live(media: &MediaPlaylist, last: Option<u64>) -> Option<usize> {
    let count = media.segments.len() as u64;
    // Numbers far below the last one: the channel started counting again.
    let last = last.filter(|last| *last < media.sequence + count + BEHIND);
    let wanted = match last {
        // After a long pause the next one is gone: the oldest left follows.
        Some(last) => (last + 1).max(media.sequence) - media.sequence,
        None => count.saturating_sub(BEHIND),
    };
    (wanted < count).then_some(wanted as usize)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::manifest::parse_media;

    #[test]
    fn the_best_variant_is_the_first_of_the_highest() {
        let master = "#EXTM3U\n\
             #EXT-X-STREAM-INF:AVERAGE-BANDWIDTH=900000,BANDWIDTH=70400\nlow.m3u8\n\
             #EXT-X-STREAM-INF:BANDWIDTH=281600,CODECS=\"mp4a.40.2\"\nhigh.m3u8\n\
             #EXT-X-STREAM-INF:BANDWIDTH=281600\nbackup.m3u8\n";
        assert_eq!(best_variant(master).as_deref(), Some("high.m3u8"));
        assert_eq!(best_variant("#EXTM3U\n"), None);
    }

    #[test]
    fn a_live_playlist_is_followed_by_number() {
        let list = |first: u64| {
            let mut text = format!("#EXTM3U\n#EXT-X-MEDIA-SEQUENCE:{first}\n");
            for n in first..first + 10 {
                text.push_str(&format!("#EXTINF:16,\nsegment{n}.mp4\n"));
            }
            parse_media(&text)
        };
        let media = list(100);
        assert!(!media.ended);
        assert_eq!(next_live(&media, None), Some(7));
        assert_eq!(next_live(&media, Some(107)), Some(8));
        assert_eq!(next_live(&media, Some(109)), None);
        assert_eq!(next_live(&list(200), Some(109)), Some(0));
        assert_eq!(next_live(&list(0), Some(5_000)), Some(7));
        assert!(parse_media("#EXTM3U\n#EXTINF:1,\na\n#EXT-X-ENDLIST\n").ended);
    }

    #[test]
    fn streams_are_cards_to_play() {
        let station = |format: &str, drm: bool| {
            json!({"id": "ra.1", "type": "stations", "attributes": {
                "name": "One", "isLive": true,
                "artwork": {"url": "https://a/{w}x{h}sr.jpg"},
                "playParams": {"format": format, "hasDrm": drm}
            }})
        };
        let item = card(&station("stream", true)).expect("card");
        assert_eq!(item.kind, ItemKind::Radio { live: true });
        assert_eq!(item.artwork.unwrap().sized(9), "https://a/9x9cc.jpg");
        assert!(card(&station("stream", false)).is_some());
        assert!(card(&station("tracks", false)).is_none());
    }
}
