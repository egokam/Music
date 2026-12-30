//! The sections of the web player's Home and the charts.

use am_core::{Artwork, Track};
use reqwest::Method;
use serde_json::{json, Value};

use crate::model::{ResourceList, SongResource};
use crate::{AppleClient, Result};

/// One page of a radio station. Apple's `next` link is kept so the UI can
/// ask for more tracks only when the current queue is about to finish.
#[derive(Debug, Clone)]
pub struct StationPage {
    pub tracks: Vec<Track>,
    pub next: Option<String>,
}

/// The station and optional initial tracks returned by MusicKit's
/// `createAutoplayStation` endpoint.
#[derive(Debug, Clone, PartialEq)]
pub struct CreatedStation {
    pub id: String,
    pub name: Option<String>,
    pub tracks: Vec<Track>,
}

/// A station resource from Apple's catalog. Unlike an autoplay station, this
/// is the deterministic `ra.<seed>` object shown in Home/Radio.
#[derive(Debug, Clone, PartialEq)]
pub struct StationDetails {
    pub id: String,
    pub name: String,
    pub artwork: Option<Artwork>,
    pub hash: Option<String>,
    pub kind: Option<String>,
}

impl StationPage {
    fn from_list(list: ResourceList<SongResource>) -> Self {
        Self {
            tracks: list.data.iter().map(SongResource::to_track).collect(),
            next: list.next,
        }
    }

    fn from_body(body: Value) -> Result<Self> {
        // Some web responses put the continuation on the station's tracks
        // relationship instead of on the outer resource list. Apple also uses
        // `{ "href": ... }` objects where ResourceList expects a string.
        let next = nested_next(&body);
        let mut normalized = body;
        normalize_links(&mut normalized);
        let list: ResourceList<SongResource> = serde_json::from_value(normalized)?;
        let mut page = Self::from_list(list);
        page.next = next.or(page.next).filter(|next| !next.is_empty());
        Ok(page)
    }
}

/// MusicKit accepts a resource, an array, or a `data` envelope for `station`.
/// Keep that tolerance here instead of assuming one web-player response shape.
fn first_resource(value: &Value) -> Option<&Value> {
    if value.get("id").is_some() {
        return Some(value);
    }
    let items = if let Some(items) = value.as_array() {
        items
    } else {
        value.get("data")?.as_array()?
    };
    items.iter().find(|item| item.get("id").is_some())
}

fn created_station_from_body(body: Value) -> Result<CreatedStation> {
    if body["errors"]
        .as_array()
        .is_some_and(|errors| !errors.is_empty())
    {
        return Err(crate::AppleError::Station(body["errors"].to_string()));
    }
    let station_value = body.pointer("/results/station").ok_or_else(|| {
        crate::AppleError::Station("Apple did not return the station".to_string())
    })?;
    let station = first_resource(station_value).ok_or_else(|| {
        crate::AppleError::Station("station answer without resources".to_string())
    })?;
    let id = station
        .get("id")
        .and_then(Value::as_str)
        .filter(|id| !id.is_empty())
        .ok_or_else(|| crate::AppleError::Station("the returned station has no ID".to_string()))?
        .to_string();
    let name = station
        .pointer("/attributes/name")
        .and_then(Value::as_str)
        .filter(|name| !name.is_empty())
        .map(str::to_string);
    let track_values: &[Value] = match body.pointer("/results/tracks") {
        Some(Value::Array(tracks)) => tracks,
        Some(value) => value
            .get("data")
            .and_then(Value::as_array)
            .map(Vec::as_slice)
            .unwrap_or(&[]),
        None => &[],
    };
    let tracks = track_values
        .iter()
        .filter_map(|value| serde_json::from_value::<SongResource>(value.clone()).ok())
        .map(|song| song.to_track())
        .collect();
    Ok(CreatedStation { id, name, tracks })
}

fn station_details_from_value(value: &Value) -> Option<StationDetails> {
    let resource = first_resource(value)?;
    let id = resource
        .get("id")?
        .as_str()
        .filter(|id| !id.is_empty())?
        .to_string();
    let name = resource
        .pointer("/attributes/name")
        .and_then(Value::as_str)
        .filter(|name| !name.is_empty())
        .unwrap_or(&id)
        .to_string();
    Some(StationDetails {
        id,
        name,
        artwork: artwork(resource),
        hash: resource
            .pointer("/attributes/playParams/stationHash")
            .and_then(Value::as_str)
            .filter(|hash| !hash.is_empty())
            .map(str::to_string),
        kind: resource
            .pointer("/attributes/kind")
            .and_then(Value::as_str)
            .map(str::to_string),
    })
}

fn station_details_from_body(body: Value) -> Result<StationDetails> {
    if body["errors"]
        .as_array()
        .is_some_and(|errors| !errors.is_empty())
    {
        return Err(crate::AppleError::Station(body["errors"].to_string()));
    }
    let value = body
        .pointer("/data")
        .or_else(|| body.pointer("/results/station"))
        .unwrap_or(&body);
    station_details_from_value(value)
        .ok_or_else(|| crate::AppleError::Station("Apple did not return the station".to_string()))
}

fn continuation_link(value: &Value) -> Option<String> {
    value
        .as_str()
        .or_else(|| value.get("href").and_then(Value::as_str))
        .or_else(|| value.get("url").and_then(Value::as_str))
        .filter(|link| !link.is_empty())
        .map(str::to_string)
}

/// ResourceList uses strings for `next` and `href`, while the web player can
/// return link objects. Normalize only those two fields, including nested
/// relationships, before deserializing the station resources.
fn normalize_links(value: &mut Value) {
    match value {
        Value::Object(map) => {
            for (key, child) in map.iter_mut() {
                if matches!(key.as_str(), "next" | "href") && !child.is_string() && !child.is_null()
                {
                    *child = continuation_link(child)
                        .map(Value::String)
                        .unwrap_or(Value::Null);
                }
                normalize_links(child);
            }
        }
        Value::Array(items) => {
            for child in items {
                normalize_links(child);
            }
        }
        _ => {}
    }
}

/// Finds the continuation in the envelopes used by the station endpoint.
fn nested_next(value: &Value) -> Option<String> {
    match value {
        Value::Object(map) => {
            if let Some(next) = map.get("next").and_then(continuation_link) {
                return Some(next);
            }
            ["links", "meta", "relationships", "tracks", "data"]
                .iter()
                .find_map(|key| map.get(*key).and_then(nested_next))
        }
        Value::Array(items) => items.iter().find_map(nested_next),
        _ => None,
    }
}

/// One shelf of Home.
#[derive(Debug, Clone, Default)]
pub struct HomeSection {
    pub title: String,
    /// The web player draws these with larger cards.
    pub hero: bool,
    /// "Recently Played", which changes with every play.
    pub recent: bool,
    pub items: Vec<HomeItem>,
    /// Songs of a chart; empty for the other shelves.
    pub tracks: Vec<Track>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ItemKind {
    Playlist,
    Album,
    Station,
    /// A channel or a show of Apple's radio, played as a single stream.
    Radio {
        live: bool,
    },
    /// A page only Apple's site can show: the id is its address.
    Link,
}

#[derive(Debug, Clone)]
pub struct HomeItem {
    pub kind: ItemKind,
    pub id: String,
    pub title: String,
    pub subtitle: String,
    pub artwork: Option<Artwork>,
    /// HLS master playlist of the animated cover, when there is one.
    pub motion: Option<String>,
}

/// What the web player asks for when it opens Home.
const HOME_QUERY: [(&str, &str); 8] = [
    ("name", "listen-now"),
    ("platform", "web"),
    ("with", "friendsMix,library,social"),
    ("include[personal-recommendation]", "primary-content"),
    ("include[albums]", "artists"),
    ("extend", "editorialArtwork,editorialNotes,editorialVideo"),
    ("art[url]", "f"),
    (
        "types",
        "activities,albums,apple-curators,artists,curators,editorial-items,library-albums,\
         library-playlists,music-movies,music-videos,playlists,stations,tv-episodes,tv-shows,\
         uploaded-videos,social-profiles",
    ),
];

fn recently_played_href(home: &Value) -> Option<String> {
    home["data"]
        .as_array()?
        .iter()
        .find(|item| item["attributes"]["kind"].as_str() == Some("recently-played"))
        .and_then(|item| item["href"].as_str())
        .map(str::to_string)
}

fn recent_refresh_query(timezone: String) -> Vec<(&'static str, String)> {
    vec![
        ("action", "refresh".into()),
        // These two defaults are set by the web query-string builder and are
        // required by the refresh endpoint.
        ("platform", "web".into()),
        ("format[resources]", "map".into()),
        ("include[albums]", "artists".into()),
        ("include[library-playlists]", "catalog".into()),
        ("fields[artists]", "name".into()),
        ("omit[resource]", "autos".into()),
        ("extend", "plainEditorialNotes".into()),
        (
            "types",
            "activities,albums,apple-curators,artists,curators,editorial-items,library-albums,library-playlists,music-movies,music-videos,playlists,social-profiles,social-upsells,songs,stations,tv-episodes,tv-shows,uploaded-audios,uploaded-videos".into(),
        ),
        ("with", "library".into()),
        ("sparse", "library-albums,library-playlists".into()),
        ("timezone", timezone),
    ]
}

impl AppleClient {
    /// Home as the web player receives it: needs the account cookie.
    pub async fn home_json(&self) -> Result<serde_json::Value> {
        let mut query: Vec<(&str, String)> = HOME_QUERY
            .iter()
            .map(|(key, value)| (*key, value.to_string()))
            .collect();
        query.push(("l", self.language()));
        // Apple refuses the request without the listener's offset, e.g. `+01:00`.
        query.push(("timezone", chrono::Local::now().format("%:z").to_string()));
        self.request(Method::GET, "/v1/me/recommendations", &query, true, None)
            .await
    }

    /// Refreshes the dynamic Recently Played shelf after a play activity.
    ///
    /// The web player does not use a fixed recommendation URL: it reads the
    /// shelf's `href` and performs a POST with the same query parameters as
    /// `RefreshRecentlyPlayedIntent`. Returns `false` when the shelf is absent.
    pub async fn refresh_recently_played(&self) -> Result<bool> {
        let home = self.home_json().await?;
        let Some(href) = recently_played_href(&home) else {
            return Ok(false);
        };
        let query = recent_refresh_query(chrono::Local::now().format("%:z").to_string());
        self.request::<Value>(Method::POST, &href, &query, true, None)
            .await?;
        Ok(true)
    }

    /// Top playlists, songs, albums and city charts of the storefront.
    pub async fn charts_json(&self) -> Result<serde_json::Value> {
        let path = format!("/v1/catalog/{}/charts", self.config().storefront.0);
        let query = [
            ("types", "playlists,albums,songs".to_string()),
            ("with", "cityCharts,dailyGlobalTopCharts".to_string()),
            ("chart", "most-played".to_string()),
            ("limit", "20".to_string()),
            ("l", self.language()),
        ];
        self.request(Method::GET, &path, &query, false, None).await
    }
}

/// MusicKit's `hi(id)` predicate used by `createAutoplayStation` to choose
/// between `songs` and `library-songs`.
fn is_library_resource_id(id: &str) -> bool {
    let Some((prefix, rest)) = id.split_once('.') else {
        return false;
    };
    matches!(prefix, "a" | "i" | "l" | "p" | "|")
        && !rest.is_empty()
        && rest
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-')
}

impl AppleClient {
    /// Home followed by the charts. The charts need no account, so they are
    /// shown even when the personal shelves cannot be read.
    pub async fn home(&self) -> Result<Vec<HomeSection>> {
        let (personal, charts) = tokio::join!(self.home_json(), self.charts_json());
        let mut sections = match &personal {
            Ok(body) => personal_sections(body),
            Err(error) => {
                tracing::warn!(%error, "home shelves unavailable");
                Vec::new()
            }
        };
        match charts {
            Ok(body) => sections.extend(chart_sections(&body)),
            Err(error) if sections.is_empty() => return Err(error),
            Err(error) => tracing::warn!(%error, "charts unavailable"),
        }
        match personal {
            Err(error) if sections.is_empty() => Err(error),
            _ => Ok(sections),
        }
    }

    /// Reads the deterministic catalog station used by the original
    /// **Create Station** action (`ra.<seed>`). This is different from the
    /// ephemeral autoplay station created by `createAutoplayStation`.
    pub async fn station_details(&self, id: &str) -> Result<StationDetails> {
        let storefront = self.config().storefront.0.clone();
        let path = format!("/v1/catalog/{storefront}/stations/{id}");
        let body: Value = self
            .request(Method::GET, &path, &[("l", self.language())], false, None)
            .await?;
        station_details_from_body(body)
    }

    /// Creates the same open-ended station as MusicKit's
    /// `createAutoplayStation`. Catalog songs are seeds directly: the song does
    /// not need to be added to the account library first. Library song ids keep
    /// their `library-songs` resource type, exactly as in the web player.
    pub async fn create_autoplay_station(&self, seed_ids: &[String]) -> Result<CreatedStation> {
        if seed_ids.is_empty() {
            return Err(crate::AppleError::Station(
                "no song to make the station from".to_string(),
            ));
        }
        let data: Vec<Value> = seed_ids
            .iter()
            .map(|id| {
                json!({
                    "id": id,
                    "type": if is_library_resource_id(id) { "library-songs" } else { "songs" },
                })
            })
            .collect();
        let body: Value = self
            .request(
                Method::POST,
                "/v1/me/stations/continuous",
                &[],
                true,
                Some(json!({ "data": data })),
            )
            .await?;
        created_station_from_body(body)
    }

    /// The next songs of a radio station.
    ///
    /// MusicKit repeats this POST instead of following the response's `next`
    /// link: every call asks the service for the following batch. The tracks
    /// station controller asks for one song per continuation, while the first
    /// page asks for ten.
    pub async fn station_page(&self, id: &str, next: Option<&str>) -> Result<StationPage> {
        let path = format!("/v1/me/stations/next-tracks/{id}");
        let limit = if next.is_some() { "1" } else { "10" };
        let query = [("limit", limit.to_string()), ("l", self.language())];
        let body: Value = self
            .request(Method::POST, &path, &query, true, None)
            .await?;
        let mut page = StationPage::from_body(body)?;
        // A non-empty batch is another continuation opportunity. In
        // particular, do not turn an identical `next` URL into the end of the
        // station: the service generates the following batch on the next POST.
        page.next = (!page.tracks.is_empty()).then(|| path.clone());
        Ok(page)
    }

    /// The first page of a station, retained for callers that only need tracks.
    pub async fn station_tracks(&self, id: &str) -> Result<Vec<Track>> {
        Ok(self.station_page(id, None).await?.tracks)
    }
}

pub(crate) fn text<'a>(value: &'a Value, pointer: &str) -> Option<&'a str> {
    value
        .pointer(pointer)
        .and_then(Value::as_str)
        .filter(|text| !text.is_empty())
}

pub(crate) fn list<'a>(value: &'a Value, pointer: &str) -> &'a [Value] {
    value
        .pointer(pointer)
        .and_then(Value::as_array)
        .map_or(&[], Vec::as_slice)
}

/// Apple's templates also leave the crop and the format to the caller.
fn artwork(resource: &Value) -> Option<Artwork> {
    let url = text(resource, "/attributes/artwork/url")?;
    Some(Artwork {
        url_template: url.replace("{c}", "cc").replace("{f}", "jpg"),
        width: None,
        height: None,
    })
}

/// A card for what the app can open or play. Editorial pages, concerts and the
/// radios of others have nowhere to lead, so they are left out.
pub(crate) fn item(resource: &Value) -> Option<HomeItem> {
    if text(resource, "/type") == Some("stations") {
        if let Some(radio) = crate::radio::card(resource) {
            return Some(radio);
        }
    }
    let kind = match text(resource, "/type")? {
        "playlists" | "library-playlists" => ItemKind::Playlist,
        "albums" | "library-albums" => ItemKind::Album,
        "stations"
            if resource.pointer("/attributes/isLive") != Some(&Value::Bool(true))
                && text(resource, "/attributes/playParams/format") != Some("stream") =>
        {
            ItemKind::Station
        }
        _ => return None,
    };
    let subtitle = match kind {
        ItemKind::Album => text(resource, "/attributes/artistName"),
        ItemKind::Playlist => text(resource, "/attributes/curatorName"),
        ItemKind::Station => text(resource, "/meta/reason/stringForDisplay"),
        ItemKind::Radio { .. } | ItemKind::Link => None,
    };
    Some(HomeItem {
        subtitle: subtitle
            .unwrap_or(match kind {
                ItemKind::Album => "Album",
                ItemKind::Playlist => "Playlist",
                ItemKind::Station => "Station",
                ItemKind::Radio { .. } | ItemKind::Link => "Apple Music",
            })
            .to_string(),
        kind,
        id: text(resource, "/id")?.to_string(),
        title: text(resource, "/attributes/name")?.to_string(),
        artwork: artwork(resource),
        motion: resource
            .pointer("/attributes/editorialVideo")
            .and_then(crate::motion::square_of),
    })
}

fn personal_sections(body: &Value) -> Vec<HomeSection> {
    list(body, "/data")
        .iter()
        .filter_map(|shelf| {
            let items: Vec<HomeItem> = list(shelf, "/relationships/contents/data")
                .iter()
                .filter_map(item)
                .collect();
            (!items.is_empty()).then(|| HomeSection {
                title: text(shelf, "/attributes/title/stringForDisplay")
                    .unwrap_or("For You")
                    .to_string(),
                hero: text(shelf, "/attributes/display/kind") == Some("MusicNotesHeroShelf"),
                recent: text(shelf, "/attributes/kind") == Some("recently-played"),
                items,
                tracks: Vec::new(),
            })
        })
        .collect()
}

fn chart_sections(body: &Value) -> Vec<HomeSection> {
    let mut sections = Vec::new();
    for key in [
        "dailyGlobalTopCharts",
        "playlists",
        "cityCharts",
        "songs",
        "albums",
    ] {
        for chart in list(body, &format!("/results/{key}")) {
            let data = list(chart, "/data");
            let (items, tracks) = if key == "songs" {
                let tracks = data
                    .iter()
                    .filter_map(|song| serde_json::from_value::<SongResource>(song.clone()).ok())
                    .map(|song| song.to_track())
                    .collect();
                (Vec::new(), tracks)
            } else {
                (data.iter().filter_map(item).collect(), Vec::new())
            };
            let section = HomeSection {
                title: text(chart, "/name").unwrap_or("Charts").to_string(),
                hero: false,
                recent: false,
                items,
                tracks,
            };
            if !section.items.is_empty() || !section.tracks.is_empty() {
                sections.push(section);
            }
        }
    }
    sections
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn shelves_keep_what_the_app_can_open_in_apple_order() {
        let body = json!({"data": [
            {
                "attributes": {
                    "title": {"stringForDisplay": "Playlists for You"},
                    "display": {"kind": "MusicNotesHeroShelf"}
                },
                "relationships": {"contents": {"data": [
                    {"id": "pl.1", "type": "playlists", "attributes": {
                        "name": "Mix", "curatorName": "Apple Music",
                        "artwork": {"url": "https://a/{w}x{h}{c}.{f}"}
                    }},
                    {"id": "9", "type": "editorial-items", "attributes": {"name": "Guide"}},
                    {"id": "ra.live", "type": "stations",
                     "attributes": {"name": "Radio 1", "isLive": true}}
                ]}}
            },
            {
                "attributes": {"title": {"stringForDisplay": "Concerti"}},
                "relationships": {"contents": {"data": [
                    {"id": "9", "type": "editorial-items", "attributes": {}}
                ]}}
            }
        ]});

        let sections = personal_sections(&body);

        assert_eq!(sections.len(), 1);
        assert!(sections[0].hero);
        assert_eq!(sections[0].items.len(), 1);
        assert_eq!(sections[0].items[0].kind, ItemKind::Playlist);
        assert_eq!(
            sections[0].items[0]
                .artwork
                .as_ref()
                .map(|art| art.sized(256)),
            Some("https://a/256x256cc.jpg".to_string())
        );
    }

    #[test]
    fn the_recent_shelf_keeps_albums_of_the_library() {
        let body = json!({"data": [{
            "attributes": {
                "kind": "recently-played",
                "title": {"stringForDisplay": "Recently Played"}
            },
            "relationships": {"contents": {"data": [
                {"id": "l.abc", "type": "library-albums", "attributes": {
                    "name": "Gym Class - Single", "artistName": "Lil Peep"
                }},
                {"id": "1", "type": "albums", "attributes": {"name": "Other"}}
            ]}}
        }]});

        let sections = personal_sections(&body);

        assert!(sections[0].recent);
        assert_eq!(sections[0].items.len(), 2);
        assert_eq!(sections[0].items[0].kind, ItemKind::Album);
        assert_eq!(sections[0].items[0].subtitle, "Lil Peep");
    }

    #[test]
    fn station_page_keeps_the_continuation_link() {
        let list: ResourceList<SongResource> = serde_json::from_value(json!({
            "data": [],
            "next": "/v1/me/stations/next-tracks/ra.1?offset=10"
        }))
        .expect("station page");
        let page = StationPage::from_list(list);
        assert!(page.tracks.is_empty());
        assert_eq!(
            page.next.as_deref(),
            Some("/v1/me/stations/next-tracks/ra.1?offset=10")
        );
    }

    #[test]
    fn station_page_reads_a_relationship_continuation() {
        let body = json!({"data": [{
            "id": "1",
            "type": "songs",
            "relationships": {"tracks": {
                "next": "/v1/me/stations/next-tracks/ra.1?cursor=next"
            }}
        }]});
        let page = StationPage::from_body(body).expect("station page");
        assert_eq!(page.tracks.len(), 1);
        assert_eq!(
            page.next.as_deref(),
            Some("/v1/me/stations/next-tracks/ra.1?cursor=next")
        );
    }

    #[test]
    fn charts_keep_songs_as_tracks() {
        let body = json!({"results": {
            "songs": [{"name": "Top Songs", "data": [
                {"id": "1", "type": "songs", "attributes": {"name": "One"}}
            ]}],
            "playlists": [{"name": "Top playlist", "data": [
                {"id": "pl.2", "type": "playlists", "attributes": {"name": "Virale"}}
            ]}]
        }});

        let sections = chart_sections(&body);

        assert_eq!(sections[0].title, "Top playlist");
        assert_eq!(sections[0].items[0].title, "Virale");
        assert_eq!(sections[1].tracks[0].title, "One");
    }
}

#[cfg(test)]
mod station_http_tests {
    use super::*;
    use crate::{auth::Credentials, ClientConfig};
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    #[tokio::test]
    async fn station_continuation_repeats_post_instead_of_following_next() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("test server");
        let address = listener.local_addr().expect("server address");
        let server = tokio::spawn(async move {
            let mut requests = Vec::new();
            for id in 1..=3 {
                let (mut socket, _) = listener.accept().await.expect("connection");
                let mut buffer = [0u8; 4096];
                let read = socket.read(&mut buffer).await.expect("request");
                requests.push(String::from_utf8_lossy(&buffer[..read]).into_owned());
                let body = format!(
                    r#"{{"data":[{{"id":"{id}","type":"songs","attributes":{{"name":"Song {id}"}}}}],"next":{{"href":"/v1/me/stations/next-tracks/ra.1?offset=10"}}}}"#
                );
                let response = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    body.len(), body
                );
                socket
                    .write_all(response.as_bytes())
                    .await
                    .expect("response");
            }
            requests
        });

        let client = AppleClient::new(ClientConfig {
            host: format!("http://{address}"),
            timeout: std::time::Duration::from_secs(2),
            ..ClientConfig::default()
        })
        .expect("client");
        client.set_credentials(Credentials::new("developer"));
        client.set_user_token("user");

        let mut page = client.station_page("ra.1", None).await.expect("first page");
        assert_eq!(page.tracks[0].id.as_str(), "1");
        for expected in 2..=3 {
            let next = page.next.clone();
            page = client
                .station_page("ra.1", next.as_deref())
                .await
                .expect("continuation page");
            assert_eq!(page.tracks[0].id.as_str(), expected.to_string());
            assert!(page.next.is_some());
        }

        let requests = server.await.expect("server task");
        assert_eq!(requests.len(), 3);
        for (index, request) in requests.into_iter().enumerate() {
            assert!(request.starts_with("POST /v1/me/stations/next-tracks/ra.1?"));
            let expected_limit = if index == 0 { "limit=10" } else { "limit=1" };
            assert!(request.contains(expected_limit), "request: {request}");
            assert!(!request.contains("offset="), "request: {request}");
        }
    }

    async fn read_request(socket: &mut tokio::net::TcpStream) -> String {
        let mut bytes = Vec::new();
        let mut buffer = [0u8; 4096];
        let mut expected = None;
        loop {
            let read = socket.read(&mut buffer).await.expect("request");
            if read == 0 {
                break;
            }
            bytes.extend_from_slice(&buffer[..read]);
            if expected.is_none() {
                if let Some(header_end) = bytes.windows(4).position(|window| window == b"\r\n\r\n")
                {
                    let headers = String::from_utf8_lossy(&bytes[..header_end]);
                    let content_length = headers
                        .lines()
                        .filter_map(|line| line.split_once(':'))
                        .find(|(name, _)| name.eq_ignore_ascii_case("content-length"))
                        .and_then(|(_, value)| value.trim().parse::<usize>().ok())
                        .unwrap_or(0);
                    expected = Some(header_end + 4 + content_length);
                }
            }
            if expected.is_some_and(|length| bytes.len() >= length) {
                break;
            }
        }
        String::from_utf8_lossy(&bytes).into_owned()
    }

    #[tokio::test]
    async fn create_autoplay_station_uses_the_web_player_payload() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("test server");
        let address = listener.local_addr().expect("server address");
        let server = tokio::spawn(async move {
            let (mut socket, _) = listener.accept().await.expect("connection");
            let request = read_request(&mut socket).await;
            let body = json!({
                "results": {
                    "station": {
                        "id": "ra.created",
                        "type": "stations",
                        "attributes": {"name": "Test Station"}
                    },
                    "tracks": [{
                        "id": "99",
                        "type": "songs",
                        "attributes": {
                            "name": "Next song",
                            "artistName": "Artist",
                            "durationInMillis": 1000
                        }
                    }]
                }
            })
            .to_string();
            let response = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                body.len(), body
            );
            socket
                .write_all(response.as_bytes())
                .await
                .expect("response");
            request
        });

        let client = AppleClient::new(ClientConfig {
            host: format!("http://{address}"),
            timeout: std::time::Duration::from_secs(2),
            ..ClientConfig::default()
        })
        .expect("client");
        client.set_credentials(Credentials::new("developer"));
        client.set_user_token("user");
        let created = client
            .create_autoplay_station(&["6835545002".to_string(), "i.123".to_string()])
            .await
            .expect("created station");
        assert_eq!(created.id, "ra.created");
        assert_eq!(created.name.as_deref(), Some("Test Station"));
        assert_eq!(created.tracks[0].id.as_str(), "99");

        let request = server.await.expect("server task");
        let (headers, body) = request.split_once("\r\n\r\n").expect("HTTP body");
        assert!(headers.starts_with("POST /v1/me/stations/continuous HTTP/1.1"));
        let payload: Value = serde_json::from_str(body).expect("JSON payload");
        assert_eq!(
            payload,
            json!({"data": [
                {"id": "6835545002", "type": "songs"},
                {"id": "i.123", "type": "library-songs"}
            ]})
        );
    }

    #[tokio::test]
    async fn station_details_reads_the_deterministic_catalog_resource() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("test server");
        let address = listener.local_addr().expect("server address");
        let server = tokio::spawn(async move {
            let (mut socket, _) = listener.accept().await.expect("connection");
            let request = read_request(&mut socket).await;
            let body = json!({"data": [{
                "id": "ra.6835545002",
                "type": "stations",
                "attributes": {
                    "name": "Purosangue Station",
                    "kind": "songSeeded",
                    "artwork": {"url": "https://a/{w}x{h}{c}.{f}"},
                    "playParams": {"stationHash": "station-hash"}
                }
            }]})
            .to_string();
            let response = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                body.len(), body
            );
            socket
                .write_all(response.as_bytes())
                .await
                .expect("response");
            request
        });
        let client = AppleClient::new(ClientConfig {
            host: format!("http://{address}"),
            storefront: am_core::Storefront::new("it"),
            timeout: std::time::Duration::from_secs(2),
            ..ClientConfig::default()
        })
        .expect("client");
        client.set_credentials(Credentials::new("developer"));
        let details = client
            .station_details("ra.6835545002")
            .await
            .expect("station details");
        assert_eq!(details.id, "ra.6835545002");
        assert_eq!(details.name, "Purosangue Station");
        assert_eq!(details.hash.as_deref(), Some("station-hash"));
        assert_eq!(details.kind.as_deref(), Some("songSeeded"));
        assert_eq!(
            details.artwork.as_ref().map(|art| art.sized(256)),
            Some("https://a/256x256cc.jpg".to_string())
        );
        let request = server.await.expect("server task");
        assert!(request.starts_with("GET /v1/catalog/it/stations/ra.6835545002?"));
        assert!(request.contains("l=en-US"));
    }

    #[test]
    fn library_seed_predicate_matches_musickit() {
        assert!(is_library_resource_id("i.123"));
        assert!(is_library_resource_id("p.song-1"));
        assert!(!is_library_resource_id("6835545002"));
        assert!(!is_library_resource_id("i."));
        assert!(!is_library_resource_id("i.123.extra"));
    }

    #[test]
    fn created_station_parser_accepts_envelopes_and_errors() {
        let created = created_station_from_body(json!({
            "results": {"station": {"data": [{
                "id": "ra.1", "attributes": {"name": "Station"}
            }]}}
        }))
        .expect("station envelope");
        assert_eq!(created.id, "ra.1");
        assert!(created.tracks.is_empty());

        let error = created_station_from_body(json!({
            "errors": [{"code": "NOT_FOUND", "title": "missing"}]
        }))
        .expect_err("Apple errors must not be mistaken for a station");
        assert!(error.to_string().contains("NOT_FOUND"));
    }
}

#[cfg(test)]
mod recent_refresh_tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn finds_the_dynamic_recently_played_href() {
        let home = json!({"data": [
            {"attributes": {"kind": "music-recommendations"}, "href": "/other"},
            {"attributes": {"kind": "recently-played"}, "href": "/v1/me/recommendations/example"}
        ]});
        assert_eq!(
            recently_played_href(&home).as_deref(),
            Some("/v1/me/recommendations/example")
        );
    }

    #[test]
    fn refresh_query_includes_web_builder_defaults() {
        let query = recent_refresh_query("+01:00".into());
        assert!(query.contains(&("action", "refresh".into())));
        assert!(query.contains(&("platform", "web".into())));
        assert!(query.contains(&("format[resources]", "map".into())));
        assert!(query.contains(&("timezone", "+01:00".into())));
    }
}

#[cfg(test)]
mod live {
    use crate::{AppleClient, ClientConfig, SessionStore};

    /// What Apple plays after a searched song, by both of its ways.
    #[tokio::test]
    #[ignore = "needs a signed-in account and the network"]
    async fn similar_songs() {
        let session = std::env::var("AM_SESSION").expect("AM_SESSION");
        let session = SessionStore::new(session).load().expect("session");
        let client = AppleClient::new(ClientConfig {
            storefront: am_core::Storefront::new(session.storefront.clone().expect("storefront")),
            language: "it".to_string(),
            ..Default::default()
        })
        .expect("client");
        client.set_credentials(session.credentials());
        client
            .ensure_token(std::time::Duration::from_secs(600))
            .await
            .expect("token");
        let names = |tracks: &[am_core::Track]| {
            let name = |t: &am_core::Track| format!("{} - {}", t.title, t.artist);
            tracks.iter().map(name).collect::<Vec<_>>()
        };
        for term in ["lost forever travis scott", "blinding lights"] {
            let page = client.search_page(term).await.expect("search");
            let song = page
                .iter()
                .flat_map(|section| &section.items)
                .find_map(|item| item.track.clone())
                .expect("song");
            println!("SEED {} {} - {}", song.id, song.title, song.artist);
            match client
                .create_autoplay_station(std::slice::from_ref(&song.id.0))
                .await
            {
                Ok(station) => {
                    println!("autoplay {} {:?}", station.id, names(&station.tracks));
                    for next in [None, Some("x")] {
                        match client.station_page(&station.id, next).await {
                            Ok(page) => println!("  page {next:?} {:?}", names(&page.tracks)),
                            Err(error) => println!("  page {next:?} {error}"),
                        }
                    }
                }
                Err(error) => println!("autoplay: {error}"),
            }
            match client.station_page(&format!("ra.{}", song.id), None).await {
                Ok(page) => println!("ra: {:?}", names(&page.tracks)),
                Err(error) => println!("ra: {error}"),
            }
        }
    }

    /// Writes the live answers to `AM_DUMP_DIR`, using the saved session.
    #[tokio::test]
    #[ignore = "needs a signed-in account and the network"]
    async fn dump_home() {
        let session = std::env::var("AM_SESSION").expect("AM_SESSION");
        let out = std::path::PathBuf::from(std::env::var("AM_DUMP_DIR").expect("AM_DUMP_DIR"));
        let session = SessionStore::new(session).load().expect("session");
        let client = AppleClient::new(ClientConfig {
            storefront: am_core::Storefront::new(session.storefront.clone().expect("storefront")),
            language: "it".to_string(),
            ..Default::default()
        })
        .expect("client");
        client.set_credentials(session.credentials());
        client
            .ensure_token(std::time::Duration::from_secs(600))
            .await
            .expect("token");
        match client.home().await {
            Ok(sections) => {
                for section in &sections {
                    println!(
                        "{}: {} cards, {} songs",
                        section.title,
                        section.items.len(),
                        section.tracks.len()
                    );
                }
                let station = sections
                    .iter()
                    .flat_map(|section| &section.items)
                    .find(|item| item.kind == super::ItemKind::Station);
                if let Some(station) = station {
                    match client.station_tracks(&station.id).await {
                        Ok(tracks) => println!("station: {} songs", tracks.len()),
                        Err(error) => println!("station: {error}"),
                    }
                }
            }
            Err(error) => println!("home: {error}"),
        }
        for (name, body) in [
            ("home.json", client.home_json().await),
            ("charts.json", client.charts_json().await),
        ] {
            match body {
                Ok(body) => std::fs::write(out.join(name), body.to_string()).expect("write"),
                Err(error) => println!("{name}: {error}"),
            }
        }
    }
}
