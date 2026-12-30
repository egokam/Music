//! Data models and JSON parsers for Spotify GraphQL / spclient responses.

use crate::proto::{first_bytes, first_varint, parse_fields, Field};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::{HashMap, HashSet};

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct ImageSource {
    pub url: String,
    #[serde(default)]
    pub width: Option<u32>,
    #[serde(default)]
    pub height: Option<u32>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct ImageSet {
    pub sources: Vec<ImageSource>,
}

impl ImageSet {
    /// Picks the smallest source that is at least `target` wide, otherwise the largest.
    pub fn pick_ref(&self, target: u32) -> Option<&str> {
        if self.sources.is_empty() {
            return None;
        }
        let w = |s: &ImageSource| s.width.or(s.height).unwrap_or(0);
        let mut best: Option<&ImageSource> = None;
        for s in &self.sources {
            if w(s) >= target && best.map_or(true, |b| w(s) < w(b)) {
                best = Some(s);
            }
        }
        best.or_else(|| self.sources.iter().max_by_key(|s| w(s)))
            .map(|s| s.url.as_str())
    }

    /// Picks the smallest source that is at least `target` wide, otherwise the largest.
    pub fn pick(&self, target: u32) -> Option<String> {
        self.pick_ref(target).map(str::to_owned)
    }

    /// The largest file Spotify has of this picture, which responses do not list. Only for
    /// addresses whose sizes are known. The file can still be missing.
    pub fn best_url(&self) -> Option<String> {
        let url = self.pick(u32::MAX)?;
        let (host, id) = url.strip_prefix("https://")?.split_once("/image/")?;
        let known = [
            "i.scdn.co",
            "image-cdn-ak.spotifycdn.com",
            "image-cdn-fa.spotifycdn.com",
        ]
        .contains(&host);
        if !known || id.len() != 40 || !id.bytes().all(|b| b.is_ascii_hexdigit()) {
            return None;
        }
        // 16 digits for kind and size, then 24 that name the picture.
        let size = match &id[..12] {
            "ab67616d0000" => "82c1", // album, up to 2000
            "ab6761610000" => "e5eb", // artist, 640
            "ab67706c0000" => "bebb", // playlist of a listener, 640
            "ab67706f0000" => "0004", // playlist by Spotify, 1280
            _ => return None,
        };
        Some(format!(
            "https://{host}/image/{}{size}{}",
            &id[..12],
            &id[16..]
        ))
    }
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct ArtistRef {
    pub uri: String,
    pub name: String,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct AlbumRef {
    pub uri: String,
    pub name: String,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct AddedBy {
    pub uri: String,
    pub name: String,
    #[serde(default)]
    pub art: ImageSet,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct Track {
    pub uri: String,
    pub title: String,
    pub artists: Vec<ArtistRef>,
    pub artist_names: String,
    pub album: Option<AlbumRef>,
    pub duration_ms: u64,
    pub art: ImageSet,
    pub color: Option<u32>,
    pub playable: bool,
    pub explicit: bool,
    pub track_number: u32,
    pub disc_number: u32,
    pub playcount: Option<u64>,
    /// ISO timestamp when the track was added to the containing playlist or
    /// collection (empty when the loader has no such metadata).
    #[serde(default)]
    pub added_at: String,
    /// User who added this track to a collaborative playlist, when available.
    #[serde(default)]
    pub added_by: Option<AddedBy>,
    #[serde(skip)]
    pub narration: Option<crate::dj::Clip>,
}

impl Track {
    pub fn is_playable(&self) -> bool {
        self.playable
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum EntityKind {
    Album,
    Playlist,
    Artist,
    Track,
    Other,
}

impl Default for EntityKind {
    fn default() -> Self {
        Self::Other
    }
}

#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
pub struct Card {
    pub uri: String,
    pub kind: EntityKind,
    pub title: String,
    pub subtitle: String,
    pub art: ImageSet,
    pub color: Option<u32>,
    pub round: bool,
    pub track: Option<Track>,
}

#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
pub struct HomeChip {
    pub id: String,
    pub label: String,
}

#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
pub struct HomeSection {
    /// Stays the same in every language. Empty in pages saved before it was read.
    #[serde(default)]
    pub uri: String,
    pub title: String,
    pub subtitle: String,
    pub cards: Vec<Card>,
}

#[derive(Clone, Debug, Default, serde::Serialize, serde::Deserialize)]
pub struct HomeData {
    pub greeting: String,
    pub chips: Vec<HomeChip>,
    pub sections: Vec<HomeSection>,
}

#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
pub struct BrowseCard {
    pub uri: String,
    pub title: String,
    pub color: u32,
    pub art: ImageSet,
}

#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
pub enum TopResult {
    Card(Card),
    Track(Track),
}

/// A kind of search result that loads page by page.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
pub enum SearchGroup {
    Tracks,
    Albums,
    Artists,
    Playlists,
    Profiles,
    Podcasts,
    Audiobooks,
    Episodes,
    Authors,
}

impl SearchGroup {
    pub const ALL: [Self; 9] = [
        Self::Tracks,
        Self::Albums,
        Self::Artists,
        Self::Playlists,
        Self::Profiles,
        Self::Podcasts,
        Self::Audiobooks,
        Self::Episodes,
        Self::Authors,
    ];
    /// Results asked for per page.
    pub const PAGE: u64 = 50;
    /// Spotify serves no results past this offset.
    const END: u64 = 1000;

    fn operation(self) -> &'static str {
        match self {
            Self::Tracks => "searchTracks",
            Self::Albums => "searchAlbums",
            Self::Artists => "searchArtists",
            Self::Playlists => "searchPlaylists",
            Self::Profiles => "searchUsers",
            Self::Podcasts => "searchPodcasts",
            Self::Audiobooks => "searchAudiobooks",
            Self::Episodes => "searchFullEpisodes",
            Self::Authors => "searchAuthors",
        }
    }
    /// Name of the group in the `searchV2` object of a response.
    fn field(self) -> &'static str {
        match self {
            Self::Tracks => "tracksV2",
            Self::Albums => "albumsV2",
            Self::Artists => "artists",
            Self::Playlists => "playlists",
            Self::Profiles => "users",
            Self::Podcasts => "podcasts",
            Self::Audiobooks => "audiobooks",
            Self::Episodes => "episodes",
            Self::Authors => "authors",
        }
    }
}

#[derive(Clone, Debug, Default, serde::Serialize, serde::Deserialize)]
pub struct SearchData {
    pub query: String,
    pub top: Option<TopResult>,
    pub tracks: Vec<Track>,
    pub albums: Vec<Card>,
    pub artists: Vec<Card>,
    pub playlists: Vec<Card>,
    pub profiles: Vec<Card>,
    pub podcasts: Vec<Card>,
    pub audiobooks: Vec<Card>,
    pub episodes: Vec<Card>,
    pub authors: Vec<Card>,
    /// Offset of the next page of each group that has more results.
    pub next: HashMap<SearchGroup, u64>,
}

impl SearchData {
    fn cards_mut(&mut self, group: SearchGroup) -> Option<&mut Vec<Card>> {
        Some(match group {
            SearchGroup::Tracks => return None,
            SearchGroup::Albums => &mut self.albums,
            SearchGroup::Artists => &mut self.artists,
            SearchGroup::Playlists => &mut self.playlists,
            SearchGroup::Profiles => &mut self.profiles,
            SearchGroup::Podcasts => &mut self.podcasts,
            SearchGroup::Audiobooks => &mut self.audiobooks,
            SearchGroup::Episodes => &mut self.episodes,
            SearchGroup::Authors => &mut self.authors,
        })
    }

    /// Appends a page of `group`, without the results that are already here:
    /// the ranking can shift between two requests.
    pub fn extend(&mut self, group: SearchGroup, mut page: SearchData) {
        match page.next.get(&group) {
            Some(&offset) => self.next.insert(group, offset),
            None => self.next.remove(&group),
        };
        if group == SearchGroup::Tracks {
            let mut seen: HashSet<String> = self.tracks.iter().map(|t| t.uri.clone()).collect();
            page.tracks.retain(|t| seen.insert(t.uri.clone()));
            self.tracks.append(&mut page.tracks);
        } else if let (Some(cards), Some(more)) = (self.cards_mut(group), page.cards_mut(group)) {
            let mut seen: HashSet<String> = cards.iter().map(|c| c.uri.clone()).collect();
            more.retain(|c| seen.insert(c.uri.clone()));
            cards.append(more);
        }
    }
}

#[derive(Clone, Debug, Default)]
pub struct PlaylistSummary {
    pub uri: String,
    pub title: String,
    pub description: String,
    pub owner: String,
    pub art: ImageSet,
    pub length: u64,
}

#[derive(Clone, Debug, Default, serde::Serialize, serde::Deserialize)]
pub struct PlaylistPage {
    pub uri: String,
    pub title: String,
    pub description: String,
    /// Name to show. Links to the profile use `owner_id`.
    pub owner: String,
    pub owner_id: String,
    /// Spotify's playlist kind, independent of its localized display name.
    #[serde(default)]
    pub format: String,
    pub art: ImageSet,
    pub color: Option<u32>,
    pub tracks: Vec<Track>,
    /// Playlist item row ids (GraphQL `uid`), aligned with `tracks`. Used by
    /// remove/move playlist item mutations. May be empty for fallback loads.
    pub uids: Vec<String>,
    pub total_tracks: u64,
    pub total_ms: u64,
    #[serde(default)]
    pub followers: u64,
    #[serde(default)]
    pub collaborative: bool,
    /// Display names of collaborators on a collaborative playlist, when available.
    #[serde(default)]
    pub collaborators: Vec<String>,
    /// Personalized playlist controls offered by Spotify, with localized labels.
    #[serde(default)]
    pub signals: Vec<crate::playlist_signals::PlaylistSignal>,
}

impl PlaylistPage {
    pub fn is_discover_weekly(&self) -> bool {
        self.format == "discover-weekly"
    }
}

#[derive(Clone, Debug, Default, serde::Serialize, serde::Deserialize)]
pub struct AlbumPage {
    pub uri: String,
    pub title: String,
    pub artists: Vec<ArtistRef>,
    pub artist_names: String,
    pub art: ImageSet,
    pub color: Option<u32>,
    pub tracks: Vec<Track>,
    pub total_ms: u64,
    pub year: String,
    #[serde(default)]
    pub release_date: String,
    pub album_type: String,
    pub label: String,
    pub copyright: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct ArtistLink {
    pub name: String,
    pub url: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct ArtistCity {
    pub city: String,
    pub country: String,
    pub listeners: u64,
}

#[derive(Clone, Debug, Default, serde::Serialize, serde::Deserialize)]
pub struct ArtistPage {
    pub uri: String,
    pub name: String,
    pub bio: String,
    /// Original biography markup with clickable `<a href="spotify:...">` links.
    pub bio_html: String,
    pub bio_type: String,
    pub monthly_listeners: u64,
    pub followers: u64,
    pub art: ImageSet,
    pub header_art: ImageSet,
    pub color: Option<u32>,
    pub top_tracks: Vec<Track>,
    pub albums: Vec<Card>,
    pub singles: Vec<Card>,
    #[serde(default)]
    pub compilations: Vec<Card>,
    #[serde(default)]
    pub appears_on: Vec<Card>,
    pub verified: bool,
    pub is_registered: bool,
    pub external_links: Vec<ArtistLink>,
    pub top_cities: Vec<ArtistCity>,
    pub gallery: Vec<ImageSet>,
    pub release_count: u64,
    pub early_year: Option<u32>,
    pub editorial_playlists: Vec<String>,
}

#[derive(Clone, Debug, Default)]
pub struct CreditPerson {
    pub name: String,
    pub role: String,
    pub uri: Option<String>,
}

#[derive(Clone, Debug, Default)]
pub struct CreditGroup {
    pub name: String,
    pub people: Vec<CreditPerson>,
}

#[derive(Clone, Debug, Default)]
pub struct TrackCredits {
    pub groups: Vec<CreditGroup>,
    pub sources: Vec<String>,
}

#[derive(Clone, Debug, Default, serde::Serialize, serde::Deserialize)]
pub struct UserProfileView {
    pub uri: String,
    pub username: String,
    pub display_name: String,
    pub image: ImageSet,
    pub color: Option<u32>,
    pub followers: u64,
    pub following: u64,
    pub is_following: bool,
    pub is_verified: bool,
    pub is_current_user: bool,
    pub allow_follows: bool,
    pub show_follows: bool,
    pub pronouns: String,
    pub location: String,
    pub bio: String,
    pub public_playlists: Vec<Card>,
    pub total_public_playlists: u64,
    pub followers_list: Vec<Card>,
    pub following_list: Vec<Card>,
    pub recent_artists: Vec<Card>,
    /// Top artists of the last month; fetched for the listener's own profile.
    pub top_artists: Vec<Card>,
    pub edit_profile_disabled: bool,
    pub edit_name_disabled: bool,
    pub edit_image_disabled: bool,
}

#[derive(Clone, Debug)]
pub enum Load<T> {
    Idle,
    Loading,
    Ready(T),
    Error(String),
}

impl<T> Load<T> {
    pub fn ready(&self) -> Option<&T> {
        match self {
            Load::Ready(v) => Some(v),
            _ => None,
        }
    }
    pub fn error(&self) -> Option<&str> {
        match self {
            Load::Error(e) => Some(e),
            _ => None,
        }
    }
}

impl<T> Default for Load<T> {
    fn default() -> Self {
        Load::Idle
    }
}

// ---------------------------------------------------------------------------
// parsing helpers

pub fn parse_hex_color(s: &str) -> Option<u32> {
    let s = s.trim().trim_start_matches('#');
    if let Some(hex) = s.get(..6) {
        u32::from_str_radix(hex, 16).ok()
    } else if s.len() == 3 && s.is_ascii() {
        let mut out = String::with_capacity(6);
        for ch in s.chars() {
            out.push(ch);
            out.push(ch);
        }
        u32::from_str_radix(&out, 16).ok()
    } else {
        None
    }
}

/// Finds a representative color under `extractedColors` / `extractedColorSet`.
pub fn deep_color(v: &Value) -> Option<u32> {
    fn walk(v: &Value, extracted: bool) -> Option<u32> {
        match v {
            Value::Object(map) => {
                let extracted = extracted
                    || map.contains_key("extractedColors")
                    || map.contains_key("extractedColorSet");
                if map.contains_key("colorRaw") || map.contains_key("colorDark") {
                    for k in ["colorRaw", "colorDark", "colorLight"] {
                        if let Some(hex) = map
                            .get(k)
                            .and_then(|c| c.get("hex"))
                            .and_then(|h| h.as_str())
                            .and_then(parse_hex_color)
                        {
                            return Some(hex);
                        }
                    }
                }
                if extracted {
                    if let Some(hex) = map
                        .get("hex")
                        .and_then(|h| h.as_str())
                        .and_then(parse_hex_color)
                    {
                        return Some(hex);
                    }
                    for k in ["backgroundBase", "backgroundTintedBase"] {
                        if let Some(base) = map.get(k) {
                            let r = base.get("red").and_then(|x| x.as_u64());
                            let g = base.get("green").and_then(|x| x.as_u64());
                            let b = base.get("blue").and_then(|x| x.as_u64());
                            if let (Some(r), Some(g), Some(b)) = (r, g, b) {
                                return Some(
                                    ((r as u32 & 0xff) << 16)
                                        | ((g as u32 & 0xff) << 8)
                                        | (b as u32 & 0xff),
                                );
                            }
                        }
                    }
                }
                for (k, val) in map {
                    if matches!(k.as_str(), "colorRaw" | "colorDark" | "colorLight") {
                        if let Some(hex) = val
                            .get("hex")
                            .and_then(|h| h.as_str())
                            .and_then(parse_hex_color)
                        {
                            return Some(hex);
                        }
                    }
                }
                for val in map.values() {
                    if let Some(c) = walk(val, extracted) {
                        return Some(c);
                    }
                }
                None
            }
            Value::Array(arr) => arr.iter().find_map(|x| walk(x, extracted)),
            _ => None,
        }
    }
    walk(v, false)
}

pub fn image_set_from_sources(v: &Value) -> ImageSet {
    let arr = if v.is_array() {
        v.as_array()
    } else {
        v.get("sources").and_then(|s| s.as_array())
    };
    let mut sources = Vec::new();
    if let Some(arr) = arr {
        for item in arr {
            if let Some(url) = item.get("url").and_then(|u| u.as_str()) {
                if url.is_empty() {
                    continue;
                }
                let width = item
                    .get("width")
                    .or_else(|| item.get("maxWidth"))
                    .and_then(|x| x.as_u64())
                    .map(|x| x as u32);
                let height = item
                    .get("height")
                    .or_else(|| item.get("maxHeight"))
                    .and_then(|x| x.as_u64())
                    .map(|x| x as u32);
                sources.push(ImageSource {
                    url: url.to_string(),
                    width,
                    height,
                });
            }
        }
    }
    ImageSet { sources }
}

pub fn image_set_from_images(v: &Value) -> ImageSet {
    let first = v
        .get("items")
        .and_then(|i| i.as_array())
        .and_then(|a| a.first());
    if let Some(first) = first {
        image_set_from_sources(first)
    } else {
        ImageSet::default()
    }
}

pub fn image_set_from_picture_size(v: &Value) -> ImageSet {
    let mut sources = Vec::new();
    if let Some(arr) = v.as_array() {
        for item in arr {
            if let Some(url) = item.get("url").and_then(|u| u.as_str()) {
                let target = item
                    .get("targetName")
                    .and_then(|t| t.as_str())
                    .unwrap_or("");
                let width = match target {
                    "small" => Some(160),
                    "default" => Some(300),
                    "large" | "xlarge" => Some(640),
                    _ => None,
                };
                sources.push(ImageSource {
                    url: url.to_string(),
                    width,
                    height: width,
                });
            }
        }
    }
    ImageSet { sources }
}

fn parse_artists_from_array(arr: &[Value]) -> Vec<ArtistRef> {
    let mut out = Vec::new();
    for item in arr {
        let name = item
            .pointer("/profile/name")
            .or_else(|| item.get("name"))
            .and_then(|n| n.as_str())
            .unwrap_or("")
            .to_string();
        let uri = item
            .get("uri")
            .and_then(|u| u.as_str())
            .unwrap_or("")
            .to_string();
        if !name.is_empty() {
            out.push(ArtistRef { uri, name });
        }
    }
    out
}

pub fn parse_artists(v: &Value) -> Vec<ArtistRef> {
    if let Some(arr) = v.pointer("/artists/items").and_then(|i| i.as_array()) {
        let out = parse_artists_from_array(arr);
        if !out.is_empty() {
            return out;
        }
    }
    let mut out = Vec::new();
    for key in ["firstArtist", "otherArtists"] {
        if let Some(arr) = v
            .pointer(&format!("/{key}/items"))
            .and_then(|i| i.as_array())
        {
            out.extend(parse_artists_from_array(arr));
        }
    }
    out
}

fn is_video_track(v: &Value) -> bool {
    matches!(
        v.get("trackMediaType")
            .or_else(|| v.get("mediaType"))
            .and_then(Value::as_str),
        Some("VIDEO")
    )
}

/// Parses Spotify GraphQL `playability` (`{ playable, reason }`) from a track or wrapper object.
fn parse_playability(v: &Value) -> Option<bool> {
    let p = v.get("playability")?;
    if let Some(playable) = p.get("playable").and_then(Value::as_bool) {
        if !playable {
            return Some(false);
        }
    }
    if let Some(reason) = p.get("reason").and_then(Value::as_str) {
        if !reason.is_empty() && !reason.eq_ignore_ascii_case("PLAYABLE") {
            return Some(false);
        }
    }
    p.get("playable").and_then(Value::as_bool).or(Some(true))
}

pub fn parse_track(v: &Value, fallback_uri: &str) -> Track {
    let t = v;
    let title = t
        .get("name")
        .and_then(|n| n.as_str())
        .unwrap_or("Unknown track")
        .to_string();
    let artists = parse_artists(t);
    let artist_names = if artists.is_empty() {
        "Unknown artist".to_string()
    } else {
        artists
            .iter()
            .map(|a| a.name.as_str())
            .collect::<Vec<_>>()
            .join(", ")
    };
    let album_val = t.get("albumOfTrack");
    let album = album_val.and_then(|a| {
        let name = a.get("name").and_then(|n| n.as_str());
        let uri = a.get("uri").and_then(|u| u.as_str());
        match (name, uri) {
            (Some(name), Some(uri)) => Some(AlbumRef {
                uri: uri.to_string(),
                name: name.to_string(),
            }),
            _ => None,
        }
    });
    let art = album_val
        .map(|a| image_set_from_sources(a.get("coverArt").unwrap_or(&Value::Null)))
        .filter(|a| !a.sources.is_empty())
        .or_else(|| {
            t.get("coverArt")
                .map(|c| image_set_from_sources(c))
                .filter(|a| !a.sources.is_empty())
        })
        .unwrap_or_default();
    let color = album_val.and_then(deep_color).or_else(|| deep_color(t));
    let duration_ms = t
        .pointer("/duration/totalMilliseconds")
        .or_else(|| t.pointer("/trackDuration/totalMilliseconds"))
        .and_then(|n| n.as_u64())
        .unwrap_or(0);
    let playable = parse_playability(t).unwrap_or(true);
    let explicit = t
        .pointer("/contentRating/label")
        .and_then(|l| l.as_str())
        .map(|l| l.eq_ignore_ascii_case("EXPLICIT"))
        .unwrap_or(false);
    let track_number = t.get("trackNumber").and_then(|n| n.as_u64()).unwrap_or(0) as u32;
    let disc_number = t.get("discNumber").and_then(|n| n.as_u64()).unwrap_or(0) as u32;
    let playcount = t.get("playcount").and_then(|p| {
        p.as_str()
            .and_then(|s| s.parse::<u64>().ok())
            .or_else(|| p.as_u64())
    });
    let uri = t
        .get("uri")
        .or_else(|| t.get("_uri"))
        .and_then(|u| u.as_str())
        .unwrap_or(fallback_uri)
        .to_string();
    Track {
        uri,
        title,
        artists,
        artist_names,
        album,
        duration_ms,
        art,
        color,
        playable,
        explicit,
        track_number,
        disc_number,
        playcount,
        added_at: String::new(),
        added_by: None,
        narration: None,
    }
}

/// Parses a Spotify GraphQL `date` object (`{ isoString, precision, year, month, day }`)
/// into `"YYYY-MM-DD"`, `"YYYY-MM"`, or `"YYYY"`, respecting `precision` so placeholder
/// `"01"` month/day values are not exposed as exact dates.
pub fn parse_release_date(date: &Value) -> String {
    let precision = date
        .get("precision")
        .and_then(Value::as_str)
        .map(str::to_ascii_uppercase);
    let iso_parts = date
        .get("isoString")
        .and_then(Value::as_str)
        .and_then(|s| s.split('T').next())
        .map(|s| {
            let mut it = s.split('-');
            let y = it.next().and_then(|p| p.parse::<u64>().ok());
            let m = it.next().and_then(|p| p.parse::<u64>().ok());
            let d = it.next().and_then(|p| p.parse::<u64>().ok());
            (y, m, d)
        })
        .unwrap_or((None, None, None));
    let Some(year) = date
        .get("year")
        .and_then(Value::as_u64)
        .filter(|&y| y > 0)
        .or_else(|| iso_parts.0.filter(|&y| y > 0))
    else {
        return String::new();
    };
    let month = date
        .get("month")
        .and_then(Value::as_u64)
        .filter(|m| (1..=12).contains(m))
        .or_else(|| iso_parts.1.filter(|m| (1..=12).contains(m)));
    let day = date
        .get("day")
        .and_then(Value::as_u64)
        .filter(|d| (1..=31).contains(d))
        .or_else(|| iso_parts.2.filter(|d| (1..=31).contains(d)));
    match precision.as_deref() {
        Some("YEAR") => format!("{year:04}"),
        Some("MONTH") => match month {
            Some(m) => format!("{year:04}-{m:02}"),
            None => format!("{year:04}"),
        },
        _ => match (month, day) {
            (Some(m), Some(d)) => format!("{year:04}-{m:02}-{d:02}"),
            (Some(m), None) => format!("{year:04}-{m:02}"),
            _ => format!("{year:04}"),
        },
    }
}

pub fn parse_album_release_card(rel: &Value, artist: Option<&ArtistRef>) -> Option<Card> {
    let uri = rel.get("uri").and_then(|u| u.as_str())?.to_string();
    let title = rel
        .get("name")
        .and_then(|n| n.as_str())
        .unwrap_or("Album")
        .to_string();
    let date = parse_release_date(rel.get("date").unwrap_or(&Value::Null));
    let kind = rel.get("type").and_then(|t| t.as_str()).unwrap_or("ALBUM");
    let subtitle = match (date.is_empty(), artist) {
        (false, Some(a)) => format!("{date} · {}", a.name),
        (false, None) => format!("{date} · {}", title_case_kind(kind)),
        (true, Some(a)) => a.name.clone(),
        (true, None) => title_case_kind(kind),
    };
    let art = image_set_from_sources(rel.get("coverArt").unwrap_or(&Value::Null));
    let color = deep_color(rel.get("coverArt").unwrap_or(&Value::Null));
    Some(Card {
        uri,
        kind: EntityKind::Album,
        title,
        subtitle,
        art,
        color,
        round: false,
        track: None,
    })
}

fn title_case_kind(kind: &str) -> String {
    match kind {
        "SINGLE" => "Single".into(),
        "EP" => "EP".into(),
        "COMPILATION" => "Compilation".into(),
        _ => "Album".into(),
    }
}

/// Parses an entity wrapper such as `AlbumResponseWrapper` / `Playlist` etc.
pub fn parse_card(wrapper: &Value) -> Option<Card> {
    let w = wrapper.get("item").unwrap_or(wrapper);
    let data = w.get("data").filter(|d| d.get("__typename").is_some());
    let entity = data.unwrap_or(w);
    let typename = entity
        .get("__typename")
        .and_then(|t| t.as_str())
        .unwrap_or("");
    match typename {
        "Podcast" | "Audiobook" | "Episode" | "Chapter" | "Show" => {
            let uri = entity.get("uri").or_else(|| w.get("uri"))?.as_str()?;
            let art = entity.get("coverArt").unwrap_or(&Value::Null);
            let mut images = image_set_from_sources(art);
            if images.sources.is_empty() {
                images = image_set_any(entity.get("visualIdentity").unwrap_or(&Value::Null));
            }
            let subtitle = entity
                .pointer("/publisher/name")
                .and_then(Value::as_str)
                .or_else(|| entity.pointer("/authorsV2/0/name").and_then(Value::as_str))
                .or_else(|| {
                    entity
                        .pointer("/podcastV2/data/name")
                        .and_then(Value::as_str)
                })
                .or_else(|| {
                    entity
                        .pointer("/audiobookV2/data/name")
                        .and_then(Value::as_str)
                })
                .unwrap_or(typename);
            let title = entity
                .get("name")
                .and_then(Value::as_str)
                .or_else(|| {
                    entity
                        .pointer("/podcastV2/data/name")
                        .and_then(Value::as_str)
                })
                .or_else(|| {
                    entity
                        .pointer("/audiobookV2/data/name")
                        .and_then(Value::as_str)
                })?;
            Some(Card {
                uri: uri.into(),
                kind: EntityKind::Other,
                title: title.into(),
                subtitle: subtitle.into(),
                art: images,
                color: deep_color(art).or_else(|| deep_color(entity)),
                round: false,
                track: None,
            })
        }
        "User" => {
            let uri = entity.get("uri").and_then(Value::as_str)?;
            if uri.is_empty() {
                return None;
            }
            let username = entity.get("username").and_then(Value::as_str).unwrap_or("");
            let title = entity
                .get("displayName")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
                .or_else(|| entity.get("name").and_then(Value::as_str))
                .filter(|s| !s.is_empty())
                .unwrap_or(username);
            if title.is_empty() {
                return None;
            }
            let avatar = entity.get("avatar").unwrap_or(&Value::Null);
            let mut art = image_set_from_sources(avatar);
            if art.sources.is_empty() {
                art = image_set_any(entity.get("visualIdentity").unwrap_or(&Value::Null));
            }
            let subtitle = if username.is_empty() {
                "Profile".into()
            } else {
                format!("Profile · {username}")
            };
            Some(Card {
                uri: uri.into(),
                kind: EntityKind::Other,
                title: title.into(),
                subtitle,
                art,
                color: deep_color(avatar),
                round: true,
                track: None,
            })
        }
        "AuthorV2" | "Author" => {
            let uri = entity.get("uri").and_then(Value::as_str)?;
            if uri.is_empty() {
                return None;
            }
            let title = entity
                .get("name")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())?;
            let visual = entity.get("visualIdentity").unwrap_or(&Value::Null);
            Some(Card {
                uri: uri.into(),
                kind: EntityKind::Other,
                title: title.into(),
                subtitle: "Author".into(),
                art: image_set_any(visual),
                color: deep_color(visual).or_else(|| deep_color(entity)),
                round: true,
                track: None,
            })
        }
        "Genre" => {
            let uri = entity.get("uri").and_then(Value::as_str)?;
            if uri.is_empty() {
                return None;
            }
            let image = entity.get("image").unwrap_or(&Value::Null);
            Some(Card {
                uri: uri.into(),
                kind: EntityKind::Other,
                title: entity.get("name").and_then(Value::as_str)?.into(),
                subtitle: "Genre".into(),
                art: image_set_from_sources(image),
                color: deep_color(image),
                round: false,
                track: None,
            })
        }
        "Album" => {
            let uri = entity
                .get("uri")
                .and_then(|u| u.as_str())
                .or_else(|| w.get("uri").and_then(|u| u.as_str()))
                .unwrap_or("")
                .to_string();
            if uri.is_empty() {
                return None;
            }
            let title = entity
                .get("name")
                .and_then(|n| n.as_str())
                .unwrap_or("Album")
                .to_string();
            let artists = parse_artists(entity);
            let date = entity
                .get("date")
                .map(parse_release_date)
                .unwrap_or_default();
            let base = if artists.is_empty() {
                "Album".to_string()
            } else {
                artists
                    .iter()
                    .map(|a| a.name.as_str())
                    .collect::<Vec<_>>()
                    .join(", ")
            };
            let subtitle = if date.is_empty() {
                base
            } else {
                format!("{date} · {base}")
            };
            let art = image_set_from_sources(entity.get("coverArt").unwrap_or(&Value::Null));
            let color = deep_color(entity.get("coverArt").unwrap_or(&Value::Null))
                .or_else(|| deep_color(entity));
            Some(Card {
                uri,
                kind: EntityKind::Album,
                title,
                subtitle,
                art,
                color,
                round: false,
                track: None,
            })
        }
        "Playlist" => {
            let uri = entity
                .get("uri")
                .and_then(|u| u.as_str())
                .or_else(|| w.get("uri").and_then(|u| u.as_str()))
                .unwrap_or("")
                .to_string();
            let attrs = entity.get("attributes").and_then(|a| a.as_array());
            let attr = |key: &str| -> Option<String> {
                attrs.and_then(|arr| {
                    arr.iter()
                        .find(|a| a.get("key").and_then(|k| k.as_str()) == Some(key))
                        .and_then(|a| a.get("value").and_then(|v| v.as_str()))
                        .map(|s| s.to_string())
                })
            };
            let title = entity
                .get("name")
                .and_then(|n| n.as_str())
                .map(|s| s.to_string())
                .or_else(|| attr("name"))
                .unwrap_or_else(|| "Playlist".to_string());
            let owner = entity
                .pointer("/ownerV2/data/name")
                .and_then(|n| n.as_str())
                .map(|s| s.to_string())
                .unwrap_or_else(|| "Spotify".to_string());
            let mut art = entity
                .get("images")
                .map(image_set_from_images)
                .unwrap_or_default();
            if art.sources.is_empty() {
                if let Some(url) = attr("image_url") {
                    art.sources.push(ImageSource {
                        url,
                        width: Some(640),
                        height: Some(640),
                    });
                }
            }
            let color = entity
                .get("images")
                .and_then(|i| i.pointer("/items/0"))
                .and_then(deep_color)
                .or_else(|| attr("primary_color").as_deref().and_then(parse_hex_color));
            Some(Card {
                uri,
                kind: EntityKind::Playlist,
                title,
                subtitle: owner,
                art,
                color,
                round: false,
                track: None,
            })
        }
        "Artist" => {
            let uri = entity
                .get("uri")
                .and_then(|u| u.as_str())
                .unwrap_or("")
                .to_string();
            if uri.is_empty() {
                return None;
            }
            let title = entity
                .pointer("/profile/name")
                .and_then(|n| n.as_str())
                .unwrap_or("Artist")
                .to_string();
            let mut art = entity
                .get("visuals")
                .map(|v| image_set_from_sources(v.get("avatarImage").unwrap_or(&Value::Null)))
                .unwrap_or_default();
            if art.sources.is_empty() {
                art = image_set_from_sources(
                    entity
                        .pointer("/visualIdentity/squareCoverImage")
                        .unwrap_or(&Value::Null),
                );
            }
            if art.sources.is_empty() {
                art = image_set_from_sources(
                    entity
                        .pointer("/visualIdentity/wideFullBleedImage")
                        .unwrap_or(&Value::Null),
                );
            }
            let color = deep_color(entity);
            Some(Card {
                uri,
                kind: EntityKind::Artist,
                title,
                subtitle: "Artist".into(),
                art,
                color,
                round: true,
                track: None,
            })
        }
        "UnknownType" => {
            let uri = w.get("uri").and_then(|u| u.as_str()).unwrap_or("");
            if uri == "spotify:user:@:collection" || uri == COLLECTION_TRACKS_URI {
                Some(Card {
                    uri: COLLECTION_TRACKS_URI.into(),
                    kind: EntityKind::Playlist,
                    title: "Liked Songs".into(),
                    subtitle: "Collection".into(),
                    art: liked_songs_art(),
                    color: Some(0x7c5cff),
                    round: false,
                    track: None,
                })
            } else {
                None
            }
        }
        "Track" => {
            let uri = w
                .get("uri")
                .and_then(|u| u.as_str())
                .or_else(|| entity.get("uri").and_then(|u| u.as_str()))
                .unwrap_or("")
                .to_string();
            let track = parse_track(entity, &uri);
            Some(Card {
                uri: track.uri.clone(),
                kind: EntityKind::Track,
                title: track.title.clone(),
                subtitle: track.artist_names.clone(),
                art: track.art.clone(),
                color: track.color,
                round: false,
                track: Some(track),
            })
        }
        _ => None,
    }
}

fn parse_recent_entity(wrapper: &Value) -> Option<Card> {
    let outer = wrapper.get("entity").unwrap_or(wrapper);
    let data = outer.get("data")?;
    if data.get("__typename").and_then(Value::as_str) != Some("Entity") {
        return parse_card(outer);
    }
    let raw_uri = data
        .get("uri")
        .or_else(|| outer.get("_uri"))
        .or_else(|| outer.get("uri"))
        .and_then(Value::as_str)?;
    let uri = if raw_uri == "spotify:user:@:collection" || raw_uri == COLLECTION_TRACKS_URI {
        COLLECTION_TRACKS_URI
    } else {
        raw_uri
    };
    let title = data
        .pointer("/identityTrait/name")
        .and_then(Value::as_str)?;
    let kind_name = data
        .pointer("/entityTypeTrait/type")
        .and_then(Value::as_str)
        .unwrap_or("");
    let typed = data
        .pointer("/typedEntity/__typename")
        .and_then(Value::as_str)
        .unwrap_or("");
    let contributors = data
        .pointer("/identityTrait/contributors/items")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(|x| x.get("name").and_then(Value::as_str))
                .collect::<Vec<_>>()
                .join(", ")
        })
        .unwrap_or_default();
    let visual = data.get("visualIdentityTrait").unwrap_or(&Value::Null);
    let mut art = image_set_any(visual);
    if art.sources.is_empty() {
        art = image_set_any(data.get("visuals").unwrap_or(&Value::Null));
    }
    let color = deep_color(visual).or_else(|| deep_color(data));
    let labelled = |label: &str| {
        if contributors.is_empty() {
            label.to_string()
        } else {
            format!("{label} · {contributors}")
        }
    };
    let (kind, round, subtitle) = if uri == COLLECTION_TRACKS_URI {
        (EntityKind::Playlist, false, "Collection".to_string())
    } else {
        match (kind_name, typed) {
            (_, "ArtistResponseWrapper") | ("ENTITY_TYPE_ARTIST", _) => {
                (EntityKind::Artist, true, "Artist".into())
            }
            (_, "AlbumResponseWrapper") | ("ENTITY_TYPE_ALBUM", _) => {
                (EntityKind::Album, false, labelled("Album"))
            }
            (_, "PlaylistResponseWrapper") | ("ENTITY_TYPE_PLAYLIST", _) => {
                (EntityKind::Playlist, false, labelled("Playlist"))
            }
            (_, "TrackResponseWrapper") | ("ENTITY_TYPE_TRACK", _) => {
                (EntityKind::Track, false, labelled("Track"))
            }
            (_, "PodcastOrAudiobookResponseWrapper")
            | ("ENTITY_TYPE_PODCAST", _)
            | ("ENTITY_TYPE_AUDIOBOOK", _) => (EntityKind::Other, false, labelled("Episode")),
            (_, "EpisodeOrChapterResponseWrapper") | ("ENTITY_TYPE_EPISODE", _) => {
                (EntityKind::Other, false, labelled("Episode"))
            }
            _ => (EntityKind::Other, false, String::new()),
        }
    };
    Some(Card {
        uri: uri.into(),
        kind,
        title: title.into(),
        subtitle,
        art,
        color,
        round,
        track: None,
    })
}

pub fn parse_home(v: &Value) -> HomeData {
    let root = v.pointer("/data/home").unwrap_or(&Value::Null);
    let greeting = root
        .pointer("/greeting/transformedLabel")
        .or_else(|| root.pointer("/greeting/translatedBaseText"))
        .and_then(|g| g.as_str())
        .unwrap_or("Good evening")
        .to_string();
    let mut chips = Vec::new();
    if let Some(arr) = root.get("homeChips").and_then(|c| c.as_array()) {
        for chip in arr {
            let id = chip
                .get("id")
                .and_then(|i| i.as_str())
                .unwrap_or("")
                .to_string();
            let label = chip
                .pointer("/label/transformedLabel")
                .or_else(|| chip.pointer("/label/translatedBaseText"))
                .and_then(|l| l.as_str())
                .unwrap_or("")
                .to_string();
            if !label.is_empty() {
                chips.push(HomeChip { id, label });
            }
        }
    }
    let mut sections = Vec::new();
    if let Some(arr) = root
        .pointer("/sectionContainer/sections/items")
        .and_then(|s| s.as_array())
    {
        for section in arr {
            let data = section.get("data").unwrap_or(&Value::Null);
            let mut title = data
                .pointer("/title/transformedLabel")
                .or_else(|| data.pointer("/title/translatedBaseText"))
                .and_then(|t| t.as_str())
                .unwrap_or("")
                .to_string();
            if title.is_empty() {
                title = "Listen now".to_string();
            }
            let subtitle = data
                .pointer("/subtitle/transformedLabel")
                .and_then(|s| s.as_str())
                .unwrap_or("")
                .to_string();
            let mut cards = Vec::new();
            if let Some(items) = section
                .pointer("/sectionItems/items")
                .and_then(|i| i.as_array())
            {
                for item in items {
                    if let Some(content) = item.get("content") {
                        if content.get("__typename").and_then(Value::as_str)
                            == Some("ListResponseWrapper")
                        {
                            if let Some(list) = content
                                .pointer("/data/items/items")
                                .and_then(Value::as_array)
                            {
                                for entry in list {
                                    if let Some(card) = parse_recent_entity(entry) {
                                        cards.push(card);
                                    }
                                }
                            }
                        } else if let Some(card) = parse_card(content) {
                            cards.push(card);
                        }
                    }
                }
            }
            if !cards.is_empty() {
                sections.push(HomeSection {
                    uri: section
                        .get("uri")
                        .and_then(Value::as_str)
                        .unwrap_or_default()
                        .into(),
                    title,
                    subtitle,
                    cards,
                });
            }
        }
    }
    HomeData {
        greeting,
        chips,
        sections,
    }
}

/// Finds the first image `sources` set anywhere inside a nested value.
pub fn image_set_any(v: &Value) -> ImageSet {
    if let Some(found) = v.get("sources").filter(|s| s.is_array()) {
        let set = image_set_from_sources(found);
        if !set.sources.is_empty() {
            return set;
        }
    }
    match v {
        Value::Object(map) => {
            for val in map.values() {
                let found = image_set_any(val);
                if !found.sources.is_empty() {
                    return found;
                }
            }
            ImageSet::default()
        }
        Value::Array(arr) => {
            for val in arr {
                let found = image_set_any(val);
                if !found.sources.is_empty() {
                    return found;
                }
            }
            ImageSet::default()
        }
        _ => ImageSet::default(),
    }
}

pub fn parse_search(v: &Value, query: &str) -> SearchData {
    let sv = v.pointer("/data/searchV2").unwrap_or(&Value::Null);
    let mut out = SearchData {
        query: query.to_string(),
        ..Default::default()
    };
    for group in SearchGroup::ALL {
        let Some(g) = sv.get(group.field()) else {
            continue;
        };
        let next = if let Some(paging) = g.get("pagingInfo") {
            paging.get("nextOffset").and_then(Value::as_u64)
        } else {
            // The combined search has no paging. It also ranks a little
            // differently, so read the group from its start to miss nothing.
            let loaded = g.get("items").and_then(Value::as_array).map_or(0, Vec::len) as u64;
            let total = g.get("totalCount").and_then(Value::as_u64).unwrap_or(0);
            (loaded > 0 && total > loaded).then_some(0)
        };
        if let Some(next) = next {
            out.next.insert(group, next);
        }
    }
    if let Some(items) = sv
        .pointer("/topResultsV2/itemsV2")
        .and_then(|i| i.as_array())
    {
        for it in items {
            let item = it.get("item").unwrap_or(it);
            let entity = item.get("data").filter(|d| d.get("__typename").is_some());
            let typ = entity
                .and_then(|d| d.get("__typename"))
                .and_then(|t| t.as_str())
                .unwrap_or("");
            if typ == "Track" {
                let entity = entity.unwrap_or(item);
                if is_video_track(entity) {
                    continue;
                }
                let uri = item.get("uri").and_then(|u| u.as_str()).unwrap_or("");
                out.top = Some(TopResult::Track(parse_track(entity, uri)));
                break;
            }
            if let Some(card) = parse_card(item) {
                out.top = Some(TopResult::Card(card));
                break;
            }
        }
    }
    if let Some(items) = sv.pointer("/tracksV2/items").and_then(|i| i.as_array()) {
        for it in items {
            let item = it.get("item").unwrap_or(it);
            let entity = item.get("data").filter(|d| d.get("__typename").is_some());
            if let Some(entity) = entity {
                if entity.get("__typename").and_then(|t| t.as_str()) == Some("Track")
                    && !is_video_track(entity)
                {
                    let uri = item.get("uri").and_then(|u| u.as_str()).unwrap_or("");
                    out.tracks.push(parse_track(entity, uri));
                }
            }
        }
    }
    for (ptr, target) in [
        ("/albumsV2/items", 1usize),
        ("/artists/items", 2),
        ("/playlists/items", 3),
        ("/users/items", 4),
        ("/podcasts/items", 5),
        ("/audiobooks/items", 6),
        ("/episodes/items", 7),
        ("/authors/items", 8),
    ] {
        if let Some(items) = sv.pointer(ptr).and_then(|i| i.as_array()) {
            for it in items {
                if let Some(card) = parse_card(it) {
                    match target {
                        1 => out.albums.push(card),
                        2 => out.artists.push(card),
                        3 => out.playlists.push(card),
                        4 => out.profiles.push(card),
                        5 => out.podcasts.push(card),
                        6 => out.audiobooks.push(card),
                        7 => out.episodes.push(card),
                        8 => out.authors.push(card),
                        _ => {}
                    }
                }
            }
        }
    }
    out
}

pub fn decode_entities(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut rest = input;
    while let Some(pos) = rest.find('&') {
        out.push_str(&rest[..pos]);
        rest = &rest[pos..];
        let Some(end) = rest.find(';') else {
            out.push_str(rest);
            return out;
        };
        let entity = &rest[1..end];
        let decoded = match entity {
            "amp" => Some('&'),
            "quot" => Some('"'),
            "apos" | "#x27" | "#X27" | "#39" => Some('\''),
            "lt" => Some('<'),
            "gt" => Some('>'),
            "nbsp" => Some(' '),
            _ if entity.starts_with("#x") || entity.starts_with("#X") => {
                u32::from_str_radix(&entity[2..], 16)
                    .ok()
                    .and_then(char::from_u32)
            }
            _ if entity.starts_with('#') => {
                entity[1..].parse::<u32>().ok().and_then(char::from_u32)
            }
            _ => None,
        };
        if let Some(c) = decoded {
            out.push(c);
            rest = &rest[end + 1..];
        } else {
            out.push('&');
            rest = &rest[1..];
        }
    }
    out.push_str(rest);
    out
}

pub fn strip_html(input: &str) -> String {
    let mut out = String::new();
    let mut in_tag = false;
    for ch in input.chars() {
        match ch {
            '<' => in_tag = true,
            '>' => in_tag = false,
            _ if !in_tag => out.push(ch),
            _ => {}
        }
    }
    decode_entities(&out.replace("&nbsp;", " "))
        .trim()
        .to_string()
}

pub fn parse_playlist_summary(v: &Value, uri: &str) -> PlaylistSummary {
    let attrs = v.get("attributes").unwrap_or(&Value::Null);
    let title = attrs
        .get("name")
        .and_then(|n| n.as_str())
        .unwrap_or("Playlist")
        .to_string();
    let description = attrs
        .get("description")
        .and_then(|d| d.as_str())
        .map(strip_html)
        .unwrap_or_default();
    let owner_raw = v
        .get("ownerUsername")
        .and_then(|o| o.as_str())
        .unwrap_or("");
    let owner = if owner_raw.eq_ignore_ascii_case("spotify") {
        "Spotify".to_string()
    } else {
        owner_raw.to_string()
    };
    let mut art = image_set_from_picture_size(attrs.get("pictureSize").unwrap_or(&Value::Null));
    if art.sources.is_empty() && matches!(uri, LIKED_SONGS_URI | COLLECTION_TRACKS_URI) {
        art = liked_songs_art();
    }
    let length = v.get("length").and_then(|l| l.as_u64()).unwrap_or(0);
    PlaylistSummary {
        uri: uri.to_string(),
        title,
        description,
        owner,
        art,
        length,
    }
}

pub fn parse_playlist_page(v: &Value, uri: &str) -> PlaylistPage {
    let summary = parse_playlist_summary(v, uri);
    let total_tracks = summary.length;
    let followers = v
        .get("followers")
        .and_then(|f| {
            f.as_u64()
                .or_else(|| f.get("total").and_then(|t| t.as_u64()))
        })
        .unwrap_or(0);
    let collaborative = v
        .get("collaborative")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    PlaylistPage {
        uri: uri.to_string(),
        title: summary.title,
        description: summary.description,
        owner_id: summary.owner.clone(),
        owner: summary.owner,
        format: v
            .pointer("/attributes/format")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string(),
        art: summary.art,
        color: None,
        tracks: Vec::new(),
        uids: Vec::new(),
        total_tracks,
        total_ms: 0,
        followers,
        collaborative,
        collaborators: Vec::new(),
        signals: crate::playlist_signals::parse_playlist_signals(v),
    }
}

pub fn parse_album(v: &Value, uri: &str) -> AlbumPage {
    let au = v.pointer("/data/albumUnion").unwrap_or(&Value::Null);
    let title = au
        .get("name")
        .and_then(|n| n.as_str())
        .unwrap_or("Album")
        .to_string();
    let artists = au
        .pointer("/artists/items")
        .and_then(|a| a.as_array())
        .map(|a| parse_artists_from_array(a))
        .unwrap_or_default();
    let artist_names = if artists.is_empty() {
        "Unknown artist".into()
    } else {
        artists
            .iter()
            .map(|a| a.name.as_str())
            .collect::<Vec<_>>()
            .join(", ")
    };
    let art = image_set_from_sources(au.get("coverArt").unwrap_or(&Value::Null));
    let color = deep_color(au.get("coverArt").unwrap_or(&Value::Null)).or_else(|| deep_color(au));
    let mut tracks = Vec::new();
    if let Some(items) = au.pointer("/tracksV2/items").and_then(|i| i.as_array()) {
        for it in items {
            let track_val = it.get("track").unwrap_or(it);
            let mut track = parse_track(track_val, "");
            if track.art.sources.is_empty() {
                track.art = art.clone();
            }
            if track.color.is_none() {
                track.color = color;
            }
            if track.album.is_none() && !uri.is_empty() && track.uri != uri {
                track.album = Some(AlbumRef {
                    uri: uri.to_string(),
                    name: title.clone(),
                });
            }
            if track.artists.is_empty() && !artists.is_empty() {
                track.artists = artists.clone();
                track.artist_names = artist_names.clone();
            }
            tracks.push(track);
        }
    }
    let total_ms = tracks.iter().map(|t| t.duration_ms).sum();
    let release_date = au
        .get("date")
        .map(parse_release_date)
        .filter(|d| !d.is_empty())
        .or_else(|| {
            au.pointer("/releases/items/0/date")
                .map(parse_release_date)
                .filter(|d| !d.is_empty())
        })
        .unwrap_or_default();
    let year = release_date
        .get(..4)
        .filter(|y| y.bytes().all(|b| b.is_ascii_digit()))
        .unwrap_or_default()
        .to_string();
    let album_type = title_case_kind(
        au.get("type")
            .or_else(|| au.pointer("/releases/items/0/type"))
            .and_then(|t| t.as_str())
            .unwrap_or("ALBUM"),
    );
    let label = au
        .get("label")
        .or_else(|| au.pointer("/releases/items/0/label"))
        .and_then(|l| l.as_str())
        .unwrap_or("")
        .to_string();
    let copyright = au
        .pointer("/copyright/items")
        .and_then(|i| i.as_array())
        .map(|arr| {
            arr.iter()
                .filter_map(|x| x.get("text").and_then(|t| t.as_str()))
                .collect::<Vec<_>>()
                .join(" · ")
        })
        .unwrap_or_default();
    AlbumPage {
        uri: uri.to_string(),
        title,
        artists,
        artist_names,
        art,
        color,
        tracks,
        total_ms,
        year,
        release_date,
        album_type,
        label,
        copyright,
    }
}

pub fn parse_artist(v: &Value, uri: &str) -> ArtistPage {
    let a = v.pointer("/data/artistUnion").unwrap_or(&Value::Null);
    let name = a
        .pointer("/profile/name")
        .and_then(|n| n.as_str())
        .unwrap_or("Artist")
        .to_string();
    let bio_html = a
        .pointer("/profile/biography/text")
        .and_then(|t| t.as_str())
        .unwrap_or_default()
        .to_string();
    let bio = strip_html(&bio_html);
    let bio_type = a
        .pointer("/profile/biography/type")
        .and_then(|t| t.as_str())
        .unwrap_or_default()
        .to_string();
    let monthly_listeners = a
        .pointer("/stats/monthlyListeners")
        .and_then(|m| m.as_u64())
        .unwrap_or(0);
    let followers = a
        .pointer("/stats/followers")
        .and_then(|f| f.as_u64())
        .unwrap_or(0);
    let art = image_set_from_sources(a.pointer("/visuals/avatarImage").unwrap_or(&Value::Null));
    let header_art = a
        .get("headerImage")
        .and_then(|h| h.get("data"))
        .map(|d| image_set_from_sources(d))
        .unwrap_or_default();
    let verification = a.pointer("/onPlatformReputationTrait/verification");
    let verified = verification
        .and_then(|v| v.get("isVerified"))
        .and_then(Value::as_bool)
        .or_else(|| a.pointer("/profile/verified").and_then(Value::as_bool))
        .unwrap_or(false);
    let is_registered = verification
        .and_then(|v| v.get("isRegistered"))
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let external_links = a
        .pointer("/profile/externalLinks/items")
        .and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .filter_map(|it| {
                    let name = it.get("name").and_then(Value::as_str)?;
                    let url = it.get("url").and_then(Value::as_str)?;
                    Some(ArtistLink {
                        name: name.to_string(),
                        url: url.to_string(),
                    })
                })
                .collect()
        })
        .unwrap_or_default();
    let top_cities = a
        .pointer("/stats/topCities/items")
        .and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .filter_map(|it| {
                    let city = it.get("city").and_then(Value::as_str)?;
                    let country = it.get("country").and_then(Value::as_str).unwrap_or("");
                    let listeners = it
                        .get("numberOfListeners")
                        .and_then(Value::as_u64)
                        .unwrap_or(0);
                    Some(ArtistCity {
                        city: city.to_string(),
                        country: country.to_string(),
                        listeners,
                    })
                })
                .collect()
        })
        .unwrap_or_default();
    let gallery = a
        .pointer("/visuals/gallery/items")
        .and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .map(|it| image_set_from_sources(it))
                .filter(|set| !set.sources.is_empty())
                .collect()
        })
        .unwrap_or_default();
    let release_count = ["albums", "singles", "compilations"]
        .iter()
        .filter_map(|k| {
            a.pointer(&format!("/discography/{k}/totalCount"))
                .and_then(Value::as_u64)
        })
        .sum::<u64>();
    let early_year = min_year(a.pointer("/discography").unwrap_or(&Value::Null));
    let editorial_playlists = a
        .pointer("/relatedContent/featuringV2/items")
        .and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .filter_map(|it| {
                    let data = it.get("data")?;
                    if data.get("__typename").and_then(Value::as_str) != Some("Playlist") {
                        return None;
                    }
                    let name = data.get("name").and_then(Value::as_str)?;
                    Some(name.to_string())
                })
                .collect()
        })
        .unwrap_or_default();
    let color = deep_color(a);
    let mut top_tracks = Vec::new();
    if let Some(items) = a
        .pointer("/discography/topTracks/items")
        .and_then(|i| i.as_array())
    {
        for it in items {
            let track_val = it.get("track").unwrap_or(it);
            let mut track = parse_track(track_val, "");
            if track.artists.is_empty() {
                track.artists.push(ArtistRef {
                    uri: uri.to_string(),
                    name: name.clone(),
                });
                track.artist_names = name.clone();
            }
            top_tracks.push(track);
        }
    }
    let mut albums: Vec<Card> = Vec::new();
    let mut singles: Vec<Card> = Vec::new();
    let mut compilations: Vec<Card> = Vec::new();
    let mut appears_on: Vec<Card> = Vec::new();
    let mut seen: std::collections::HashSet<String> = std::collections::HashSet::new();
    let mut seen_appears: std::collections::HashSet<String> = std::collections::HashSet::new();
    let artist_ref = ArtistRef {
        uri: uri.to_string(),
        name: name.clone(),
    };
    let mut push_release = |rel: &Value, bucket: Option<&str>| {
        if let Some(card) = parse_album_release_card(rel, Some(&artist_ref)) {
            if seen.insert(card.uri.clone()) {
                let kind = bucket
                    .unwrap_or_else(|| rel.get("type").and_then(Value::as_str).unwrap_or("ALBUM"));
                match kind {
                    "SINGLE" | "EP" => singles.push(card),
                    "COMPILATION" => compilations.push(card),
                    _ => albums.push(card),
                }
            }
        }
    };
    for (ptr, forced_bucket) in [
        ("/discography/albums/items", Some("ALBUM")),
        ("/discography/singles/items", Some("SINGLE")),
        ("/discography/compilations/items", Some("COMPILATION")),
        ("/discography/popularReleasesAlbums/items", None),
    ] {
        if let Some(items) = a.pointer(ptr).and_then(|i| i.as_array()) {
            for it in items {
                if let Some(rels) = it.pointer("/releases/items").and_then(|r| r.as_array()) {
                    for rel in rels {
                        push_release(rel, forced_bucket);
                    }
                } else {
                    push_release(it, forced_bucket);
                }
            }
        }
    }
    for ptr in [
        "/relatedContent/appearsOn/items",
        "/discography/appearsOn/items",
    ] {
        if let Some(items) = a.pointer(ptr).and_then(|i| i.as_array()) {
            for it in items {
                if let Some(rels) = it.pointer("/releases/items").and_then(|r| r.as_array()) {
                    for rel in rels {
                        if let Some(card) = parse_appears_on_card(rel) {
                            if !seen.contains(&card.uri) && seen_appears.insert(card.uri.clone()) {
                                appears_on.push(card);
                            }
                        }
                    }
                } else if let Some(card) = parse_appears_on_card(it) {
                    if !seen.contains(&card.uri) && seen_appears.insert(card.uri.clone()) {
                        appears_on.push(card);
                    }
                }
            }
        }
    }
    ArtistPage {
        uri: uri.to_string(),
        name,
        bio,
        bio_html,
        bio_type,
        monthly_listeners,
        followers,
        art,
        header_art,
        color,
        top_tracks,
        albums,
        singles,
        compilations,
        appears_on,
        verified,
        is_registered,
        external_links,
        top_cities,
        gallery,
        release_count,
        early_year,
        editorial_playlists,
    }
}

fn parse_appears_on_card(rel: &Value) -> Option<Card> {
    let artists = parse_artists(rel);
    let lead = artists.first();
    parse_album_release_card(rel, lead)
}

fn extract_release_cards(
    v: &Value,
    ptrs: &[&str],
    artist: Option<&ArtistRef>,
    appears_on: bool,
) -> Vec<(Card, String)> {
    let mut out = Vec::new();
    let a = v.pointer("/data/artistUnion").unwrap_or(v);
    for ptr in ptrs {
        if let Some(items) = a.pointer(ptr).and_then(Value::as_array) {
            for it in items {
                let push_one = |rel: &Value, out: &mut Vec<(Card, String)>| {
                    let card = if appears_on {
                        parse_appears_on_card(rel)
                    } else {
                        parse_album_release_card(rel, artist)
                    };
                    if let Some(card) = card {
                        let kind = rel
                            .get("type")
                            .and_then(Value::as_str)
                            .unwrap_or("ALBUM")
                            .to_string();
                        out.push((card, kind));
                    }
                };
                if let Some(rels) = it.pointer("/releases/items").and_then(Value::as_array) {
                    for rel in rels {
                        push_one(rel, &mut out);
                    }
                } else {
                    push_one(it, &mut out);
                }
            }
            if !out.is_empty() {
                break;
            }
        }
    }
    out
}

pub fn parse_track_credits(v: &Value) -> TrackCredits {
    let trait_val = v
        .pointer("/data/trackUnion/creditsTrait")
        .unwrap_or(&Value::Null);
    let mut groups: Vec<CreditGroup> = Vec::new();
    if let Some(items) = trait_val
        .pointer("/contributors/items")
        .and_then(Value::as_array)
    {
        for item in items {
            let name = item.get("name").and_then(Value::as_str).unwrap_or("");
            if name.is_empty() {
                continue;
            }
            let role = item
                .get("role")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string();
            let group = item
                .pointer("/roleGroup/name")
                .and_then(Value::as_str)
                .unwrap_or("Credits");
            let person = CreditPerson {
                name: name.to_string(),
                role,
                uri: item
                    .get("uri")
                    .and_then(Value::as_str)
                    .filter(|u| !u.is_empty())
                    .map(String::from),
            };
            if let Some(existing) = groups.iter_mut().find(|g| g.name == group) {
                existing.people.push(person);
            } else {
                groups.push(CreditGroup {
                    name: group.to_string(),
                    people: vec![person],
                });
            }
        }
    }
    let sources = trait_val
        .pointer("/sources/items")
        .and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .filter_map(|item| item.get("name").and_then(Value::as_str))
                .filter(|name| !name.is_empty())
                .map(String::from)
                .collect()
        })
        .unwrap_or_default();
    TrackCredits { groups, sources }
}

pub async fn load_track_credits(
    pf: &Pathfinder,
    track_uri: &str,
) -> Result<TrackCredits, SpotifyError> {
    let def = mystify_proto::graphql::find("queryTrackCreditsGroupedModal").ok_or_else(|| {
        SpotifyError::Status {
            status: 0,
            body: "missing queryTrackCreditsGroupedModal definition".into(),
        }
    })?;
    let v = pf
        .query(
            def.name,
            def.hash,
            serde_json::json!({ "trackUri": track_uri }),
        )
        .await?;
    crate::pathfinder::ensure_no_errors(&v)?;
    Ok(parse_track_credits(&v))
}

pub fn format_ms(ms: u64) -> String {
    let total = ms / 1000;
    let h = total / 3600;
    let m = (total % 3600) / 60;
    let s = total % 60;
    if h > 0 {
        format!("{h}:{m:02}:{s:02}")
    } else {
        format!("{m}:{s:02}")
    }
}

pub fn format_duration_long(ms: u64) -> String {
    let total_min = ms / 60000;
    let h = total_min / 60;
    let m = total_min % 60;
    if h > 0 {
        format!("{h} hr {m} min")
    } else {
        format!("{m} min")
    }
}

pub fn format_count(n: u64) -> String {
    fn comma(n: u64) -> String {
        let s = n.to_string();
        let mut out = String::new();
        for (i, ch) in s.chars().enumerate() {
            if i > 0 && (s.len() - i) % 3 == 0 {
                out.push(',');
            }
            out.push(ch);
        }
        out
    }
    comma(n)
}

pub fn ellipsize(text: &str, max_chars: usize) -> String {
    if text.chars().count() <= max_chars {
        text.to_string()
    } else {
        let mut s: String = text.chars().take(max_chars.saturating_sub(1)).collect();
        s.push('…');
        s
    }
}

// ---------------------------------------------------------------------------
// Async catalog loaders

use crate::{ApiClient, Pathfinder, SpClient, SpotifyError};

/// Fetches a single track through persisted GraphQL (`getTrack`).
pub async fn load_track(pf: &Pathfinder, uri: &str) -> Result<Track, SpotifyError> {
    let v = pf.get_track(uri).await?;
    let t = v.pointer("/data/trackUnion").unwrap_or(&v);
    Ok(parse_track(t, uri))
}

/// Used when the system does not say which time zone it is in.
pub const DEFAULT_TIME_ZONE: &str = "UTC";

/// Loads Home for the system's time zone, which decides the greeting and the
/// shelves for the time of day.
pub async fn load_home(pf: &Pathfinder, facet: &str) -> Result<HomeData, SpotifyError> {
    let zone = crate::time_zone::local();
    load_home_tz(pf, facet, zone.as_deref().unwrap_or(DEFAULT_TIME_ZONE)).await
}

pub async fn load_home_tz(
    pf: &Pathfinder,
    facet: &str,
    time_zone: &str,
) -> Result<HomeData, SpotifyError> {
    let v = pf.home(facet, time_zone).await?;
    Ok(parse_home(&v))
}

pub async fn load_search(pf: &Pathfinder, query: &str) -> Result<SearchData, SpotifyError> {
    Ok(load_search_with_shows(pf, query).await?.0)
}

/// Loads one page of a result group. `next` of the returned data has the offset
/// of the page after it, or nothing at the end.
pub async fn load_search_page(
    pf: &Pathfinder,
    query: &str,
    group: SearchGroup,
    offset: u64,
) -> Result<SearchData, SpotifyError> {
    let limit = SearchGroup::PAGE.min(SearchGroup::END.saturating_sub(offset));
    if limit == 0 {
        return Ok(SearchData::default());
    }
    let v = pf
        .search_group(group.operation(), query, offset, limit)
        .await?;
    let mut data = parse_search(&v, query);
    data.next
        .retain(|g, next| *g == group && *next > offset && *next < SearchGroup::END);
    Ok(data)
}

/// Keep the music-only SearchData API stable while sharing one desktop request.
pub async fn load_search_with_shows(
    pf: &Pathfinder,
    query: &str,
) -> Result<(SearchData, Vec<Card>), SpotifyError> {
    let v = pf.search_desktop(query).await?;
    let data = parse_search(&v, query);
    let mut spoken = data.podcasts.clone();
    spoken.extend(data.audiobooks.clone());
    spoken.extend(data.episodes.clone());
    Ok((data, spoken))
}

pub async fn load_album(pf: &Pathfinder, uri: &str) -> Result<AlbumPage, SpotifyError> {
    load_album_pages(uri, |offset| pf.get_album_page(uri, offset)).await
}

/// Collects all pages of an album. The first one must load; if a later one
/// fails, the error is returned rather than an album that looks complete.
async fn load_album_pages<F>(
    uri: &str,
    fetch: impl Fn(usize) -> F,
) -> Result<AlbumPage, SpotifyError>
where
    F: std::future::Future<Output = Result<Value, SpotifyError>>,
{
    let items = |v: &Value| {
        v.pointer("/data/albumUnion/tracksV2/items")
            .and_then(Value::as_array)
            .map_or(0, Vec::len)
    };
    // More tracks than any release has; only guards against a broken reply.
    const MAX_TRACKS: usize = 5000;
    // A reply can carry an error for one field next to a usable list.
    let fetch = |offset| {
        let reply = fetch(offset);
        async move {
            let reply = reply.await?;
            if items(&reply) == 0 {
                crate::pathfinder::ensure_no_errors(&reply)?;
            }
            Ok::<_, SpotifyError>(reply)
        }
    };
    let first = fetch(0).await?;
    let mut album = parse_album(&first, uri);
    let total = first
        .pointer("/data/albumUnion/tracksV2/totalCount")
        .and_then(Value::as_u64)
        .map(|n| n as usize);
    let page = crate::pathfinder::ALBUM_PAGE;
    let mut last = items(&first);
    let mut seen = last;
    // Without a total, a full page means there may be another one.
    while last > 0 && seen < MAX_TRACKS && total.map_or(last >= page, |total| seen < total) {
        let reply = fetch(seen).await?;
        last = items(&reply);
        seen += last;
        let mut next = parse_album(&reply, uri);
        album.total_ms += next.total_ms;
        album.tracks.append(&mut next.tracks);
    }
    Ok(album)
}

const DISCOGRAPHY_PAGE: u64 = 50;
const DISCOGRAPHY_MAX: u64 = 400;

pub async fn load_artist(pf: &Pathfinder, uri: &str) -> Result<ArtistPage, SpotifyError> {
    let v = pf.artist_overview(uri).await?;
    let mut artist = parse_artist(&v, uri);
    let a = v.pointer("/data/artistUnion").unwrap_or(&Value::Null);
    let total_albums = a
        .pointer("/discography/albums/totalCount")
        .and_then(Value::as_u64)
        .unwrap_or(0)
        .min(DISCOGRAPHY_MAX);
    let total_singles = a
        .pointer("/discography/singles/totalCount")
        .and_then(Value::as_u64)
        .unwrap_or(0)
        .min(DISCOGRAPHY_MAX);
    let total_compilations = a
        .pointer("/discography/compilations/totalCount")
        .and_then(Value::as_u64)
        .unwrap_or(0)
        .min(DISCOGRAPHY_MAX);
    let total_appears = a
        .pointer("/relatedContent/appearsOn/totalCount")
        .and_then(Value::as_u64)
        .unwrap_or(0)
        .min(DISCOGRAPHY_MAX);

    let artist_ref = ArtistRef {
        uri: artist.uri.clone(),
        name: artist.name.clone(),
    };

    let fetch_albums = async {
        let mut out = Vec::new();
        let mut offset = artist.albums.len() as u64;
        while offset < total_albums {
            let Ok(page) = pf
                .artist_discography_albums(uri, offset, DISCOGRAPHY_PAGE)
                .await
            else {
                break;
            };
            let batch = extract_release_cards(
                &page,
                &["/discography/albums/items", "/discography/all/items"],
                Some(&artist_ref),
                false,
            );
            if batch.is_empty() {
                break;
            }
            offset += batch.len() as u64;
            out.extend(batch.into_iter().map(|(c, _)| c));
        }
        out
    };
    let fetch_singles = async {
        let mut out = Vec::new();
        let mut offset = artist.singles.len() as u64;
        while offset < total_singles {
            let Ok(page) = pf
                .artist_discography_singles(uri, offset, DISCOGRAPHY_PAGE)
                .await
            else {
                break;
            };
            let batch = extract_release_cards(
                &page,
                &["/discography/singles/items", "/discography/all/items"],
                Some(&artist_ref),
                false,
            );
            if batch.is_empty() {
                break;
            }
            offset += batch.len() as u64;
            out.extend(batch.into_iter().map(|(c, _)| c));
        }
        out
    };
    let fetch_compilations = async {
        let mut out = Vec::new();
        let mut offset = artist.compilations.len() as u64;
        while offset < total_compilations {
            let Ok(page) = pf
                .artist_discography_compilations(uri, offset, DISCOGRAPHY_PAGE)
                .await
            else {
                break;
            };
            let batch = extract_release_cards(
                &page,
                &["/discography/compilations/items", "/discography/all/items"],
                Some(&artist_ref),
                false,
            );
            if batch.is_empty() {
                break;
            }
            offset += batch.len() as u64;
            out.extend(batch.into_iter().map(|(c, _)| c));
        }
        out
    };
    let fetch_appears = async {
        let mut out = Vec::new();
        let target = if total_appears > 0 {
            total_appears
        } else if artist.appears_on.is_empty() {
            DISCOGRAPHY_PAGE
        } else {
            0
        };
        let mut offset = artist.appears_on.len() as u64;
        while offset < target {
            let Ok(page) = pf.artist_appears_on(uri, offset, DISCOGRAPHY_PAGE).await else {
                break;
            };
            let batch = extract_release_cards(
                &page,
                &[
                    "/relatedContent/appearsOn/items",
                    "/discography/appearsOn/items",
                ],
                None,
                true,
            );
            if batch.is_empty() {
                break;
            }
            offset += batch.len() as u64;
            out.extend(batch.into_iter().map(|(c, _)| c));
            if total_appears == 0 {
                break;
            }
        }
        out
    };

    let (more_albums, more_singles, more_compilations, more_appears) = tokio::join!(
        fetch_albums,
        fetch_singles,
        fetch_compilations,
        fetch_appears
    );

    let mut seen: std::collections::HashSet<String> = artist
        .albums
        .iter()
        .chain(&artist.singles)
        .chain(&artist.compilations)
        .map(|c| c.uri.clone())
        .collect();
    for card in more_albums {
        if seen.insert(card.uri.clone()) {
            artist.albums.push(card);
        }
    }
    for card in more_singles {
        if seen.insert(card.uri.clone()) {
            artist.singles.push(card);
        }
    }
    for card in more_compilations {
        if seen.insert(card.uri.clone()) {
            artist.compilations.push(card);
        }
    }

    // Fallback: if Spotify's per-category discography queries returned fewer releases than
    // `release_count`, paginate the verified `queryArtistDiscographyAll` endpoint and bucket by type.
    let expected_total = (total_albums + total_singles + total_compilations).min(DISCOGRAPHY_MAX);
    if (seen.len() as u64) < expected_total {
        let mut offset = 0u64;
        while offset < expected_total {
            let Ok(page) = pf
                .artist_discography_all(uri, offset, DISCOGRAPHY_PAGE)
                .await
            else {
                break;
            };
            let batch =
                extract_release_cards(&page, &["/discography/all/items"], Some(&artist_ref), false);
            if batch.is_empty() {
                break;
            }
            let got = batch.len() as u64;
            for (card, kind) in batch {
                if seen.insert(card.uri.clone()) {
                    match kind.as_str() {
                        "SINGLE" | "EP" => artist.singles.push(card),
                        "COMPILATION" => artist.compilations.push(card),
                        _ => artist.albums.push(card),
                    }
                }
            }
            offset += got;
            if got < DISCOGRAPHY_PAGE {
                break;
            }
        }
    }

    let mut seen_appears: std::collections::HashSet<String> =
        artist.appears_on.iter().map(|c| c.uri.clone()).collect();
    for card in more_appears {
        if !seen.contains(&card.uri) && seen_appears.insert(card.uri.clone()) {
            artist.appears_on.push(card);
        }
    }

    Ok(artist)
}

/// The earliest `year` anywhere inside `v`.
fn min_year(v: &Value) -> Option<u32> {
    let mut best: Option<u32> = None;
    match v {
        Value::Object(map) => {
            if let Some(y) = map.get("year").and_then(Value::as_u64) {
                let y = y as u32;
                best = Some(best.map_or(y, |b| b.min(y)));
            }
            for val in map.values() {
                if let Some(y) = min_year(val) {
                    best = Some(best.map_or(y, |b| b.min(y)));
                }
            }
        }
        Value::Array(items) => {
            for val in items {
                if let Some(y) = min_year(val) {
                    best = Some(best.map_or(y, |b| b.min(y)));
                }
            }
        }
        _ => {}
    }
    best
}

/// Finds the earliest release year by reading the tail page of the artist's
/// discography. Returns `None` when the query is unavailable.
pub async fn load_artist_first_year(pf: &Pathfinder, uri: &str, total: u64) -> Option<u32> {
    let offset = total.saturating_sub(10);
    let v = pf.artist_discography_all(uri, offset, 10).await.ok()?;
    min_year(v.pointer("/data/artistUnion/discography/all").unwrap_or(&v))
}

async fn fetch_tracks_concurrent(api: &ApiClient, uris: &[String]) -> Vec<Track> {
    if uris.is_empty() {
        return Vec::new();
    }
    let sem = std::sync::Arc::new(tokio::sync::Semaphore::new(24));
    let mut set = tokio::task::JoinSet::new();
    for (i, u) in uris.iter().enumerate() {
        let sem = sem.clone();
        let api2 = api.clone();
        let uri2 = u.clone();
        set.spawn(async move {
            let _permit = sem.acquire_owned().await.ok()?;
            let pf = Pathfinder::new(api2);
            let res = match pf.get_track(&uri2).await {
                Ok(v) => {
                    let t = v.pointer("/data/trackUnion").unwrap_or(&v);
                    Some(parse_track(t, &uri2))
                }
                Err(_) => None,
            };
            Some((i, res))
        });
    }
    let mut tracks: Vec<Option<Track>> = vec![None; uris.len()];
    while let Some(res) = set.join_next().await {
        if let Ok(Some((i, track))) = res {
            if i < tracks.len() {
                tracks[i] = track;
            }
        }
    }
    tracks
        .into_iter()
        .enumerate()
        .map(|(i, t)| {
            t.unwrap_or_else(|| Track {
                uri: uris.get(i).cloned().unwrap_or_default(),
                title: "Unavailable track".into(),
                artist_names: "Unavailable".into(),
                playable: false,
                ..Default::default()
            })
        })
        .collect()
}

/// Canonical Spotify artwork for the Liked Songs collection, used by both
/// Home cards and the collection page so the icon never changes on open.
pub fn liked_songs_art() -> ImageSet {
    ImageSet {
        sources: vec![
            ImageSource {
                url: "https://misc.scdn.co/liked-songs/liked-songs-300.png".into(),
                width: Some(300),
                height: Some(300),
            },
            ImageSource {
                url: "https://misc.scdn.co/liked-songs/liked-songs-640.png".into(),
                width: Some(640),
                height: Some(640),
            },
        ],
    }
}

/// Canonical URI of the signed-in user's Liked Songs collection.
pub const COLLECTION_TRACKS_URI: &str = "spotify:collection:tracks";

/// Virtual playlist id Spotify serves for the signed-in user's Liked Songs
/// (`GET /playlist/v2/playlist/37i9dQZF1F5p3rmiWPIYgZ?format=json`). It works
/// with the regular desktop bearer token on free accounts and returns the
/// collection's full track list in `contents.items`.
pub const LIKED_SONGS_PLAYLIST_ID: &str = "37i9dQZF1F5p3rmiWPIYgZ";

/// Virtual playlist URI used by Spotify as the playback context for Liked Songs.
pub const LIKED_SONGS_URI: &str = "spotify:playlist:37i9dQZF1F5p3rmiWPIYgZ";

/// Virtual playlist id for the signed-in user's "Your Episodes" list.
pub const YOUR_EPISODES_PLAYLIST_ID: &str = "37i9dQZF1FgnTBfUlzkeKt";

/// Maps canonical collection/playlist URIs to the id accepted by spclient.
fn playlist_id_from_uri(uri: &str) -> &str {
    match uri {
        COLLECTION_TRACKS_URI | "spotify:collection" => LIKED_SONGS_PLAYLIST_ID,
        _ => uri.strip_prefix("spotify:playlist:").unwrap_or(uri),
    }
}

fn gql_playlist_uri(uri: &str) -> &str {
    match uri {
        COLLECTION_TRACKS_URI | "spotify:collection" => LIKED_SONGS_URI,
        _ => uri,
    }
}

/// Name and username of a playlist owner. Newer accounts have a generated
/// username, so it is shown only when there is no name.
fn owner_names(owner: Option<&Value>) -> (String, String) {
    let field = |key| {
        owner
            .and_then(|o| o.get(key))
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
    };
    let id = field("username").unwrap_or("");
    let name = if id.eq_ignore_ascii_case("spotify") {
        "Spotify"
    } else {
        // "You" marks the viewer's own playlists.
        field("name").filter(|n| *n != "You").unwrap_or(id)
    };
    (name.to_string(), id.to_string())
}

fn normalize_playlist_owner(page: &mut PlaylistPage, viewer: Option<&str>) {
    if page.owner.is_empty() {
        page.owner = "Unknown".to_string();
    } else if viewer
        .map(|v| v.eq_ignore_ascii_case(&page.owner_id))
        .unwrap_or(false)
    {
        page.owner = "You".to_string();
    }
}

fn graphql_playlist_meta(pl: &Value, uri: &str) -> PlaylistPage {
    let title = pl
        .get("name")
        .and_then(|n| n.as_str())
        .unwrap_or("Playlist")
        .to_string();
    let description = pl
        .get("description")
        .and_then(|d| d.as_str())
        .map(strip_html)
        .unwrap_or_default();
    let (owner, owner_id) = owner_names(pl.pointer("/ownerV2/data"));
    let art = pl
        .get("images")
        .map(image_set_from_images)
        .unwrap_or_default();
    let total_tracks = pl
        .pointer("/content/totalCount")
        .and_then(|x| x.as_u64())
        .or_else(|| pl.get("length").and_then(|x| x.as_u64()))
        .unwrap_or(0);
    let followers = pl
        .get("followers")
        .and_then(|f| {
            f.as_u64()
                .or_else(|| f.get("total").and_then(|t| t.as_u64()))
        })
        .unwrap_or(0);
    let collaborative = pl
        .get("collaborative")
        .and_then(Value::as_bool)
        .unwrap_or(false)
        || pl
            .pointer("/members/totalCount")
            .and_then(Value::as_u64)
            .is_some_and(|n| n > 1);
    let mut collaborators: Vec<String> = Vec::new();
    if let Some(items) = pl.pointer("/members/items").and_then(Value::as_array) {
        for m in items {
            let name = m
                .pointer("/user/data/name")
                .or_else(|| m.pointer("/user/data/username"))
                .or_else(|| m.pointer("/data/name"))
                .or_else(|| m.get("name"))
                .and_then(Value::as_str)
                .map(str::trim)
                .unwrap_or("");
            if !name.is_empty() && !collaborators.iter().any(|c| c.eq_ignore_ascii_case(name)) {
                collaborators.push(name.to_string());
            }
        }
    }
    PlaylistPage {
        uri: uri.to_string(),
        title,
        description,
        owner,
        owner_id,
        format: pl
            .get("format")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string(),
        art,
        color: None,
        tracks: Vec::new(),
        uids: Vec::new(),
        total_tracks,
        total_ms: 0,
        followers,
        collaborative,
        collaborators,
        signals: crate::playlist_signals::parse_playlist_signals(pl),
    }
}

/// Extracts the ISO timestamp from a GraphQL playlist/library item's `addedAt`.
fn parse_added_at(item: &Value) -> String {
    item.pointer("/addedAt/isoString")
        .and_then(|s| s.as_str())
        .unwrap_or("")
        .to_string()
}

/// Extracts the user who added a playlist track (`addedBy.data`), including display name and avatar.
fn parse_added_by(item: &Value) -> Option<AddedBy> {
    let data = item
        .pointer("/addedBy/data")
        .or_else(|| item.get("addedBy"))?;
    let uri = data
        .get("uri")
        .and_then(Value::as_str)
        .or_else(|| item.pointer("/addedBy/_uri").and_then(Value::as_str))
        .unwrap_or("")
        .trim()
        .to_string();
    let username = data
        .get("username")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let name = data
        .get("name")
        .and_then(Value::as_str)
        .or_else(|| data.pointer("/profile/name").and_then(Value::as_str))
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .or(username)
        .unwrap_or("")
        .to_string();
    let art = data
        .get("avatar")
        .or_else(|| data.get("avatarImage"))
        .or_else(|| data.pointer("/profile/avatar"))
        .map(image_set_from_sources)
        .unwrap_or_default();
    if name.is_empty() && uri.is_empty() && art.sources.is_empty() {
        return None;
    }
    Some(AddedBy { uri, name, art })
}

fn decode_local_uri_part(s: &str) -> String {
    let bytes = s.replace('+', " ");
    let raw = bytes.as_bytes();
    let mut out = Vec::with_capacity(raw.len());
    let mut i = 0;
    while i < raw.len() {
        if raw[i] == b'%' && i + 2 < raw.len() {
            if let (Some(h), Some(l)) = (
                (raw[i + 1] as char).to_digit(16),
                (raw[i + 2] as char).to_digit(16),
            ) {
                out.push(((h << 4) | l) as u8);
                i += 3;
                continue;
            }
        }
        out.push(raw[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn parse_imported_local_episode(it: &Value, data: &Value) -> Option<Track> {
    let local_uri = it
        .get("attributes")
        .and_then(|a| a.as_array())
        .and_then(|arr| {
            arr.iter().find_map(|attr| {
                (attr.get("key").and_then(|k| k.as_str()) == Some("local_file_uri"))
                    .then(|| attr.get("value").and_then(|v| v.as_str()))
                    .flatten()
            })
        });
    let show_name = data
        .pointer("/podcastV2/data/name")
        .and_then(|s| s.as_str())
        .unwrap_or("");
    if local_uri.is_none() && !show_name.eq_ignore_ascii_case("Local Files") {
        return None;
    }
    let uri = data.get("uri").and_then(|u| u.as_str())?;
    let title = data
        .get("name")
        .and_then(|n| n.as_str())
        .unwrap_or("")
        .to_string();
    let duration_ms = data
        .pointer("/episodeDuration/totalMilliseconds")
        .and_then(|d| d.as_u64())
        .unwrap_or(0);
    let art = data
        .get("coverArt")
        .map(image_set_from_sources)
        .unwrap_or_default();

    let (local_artist, local_album) = local_uri
        .and_then(|u| u.strip_prefix("spotify:local:"))
        .map(|rest| {
            let mut parts = rest.split(':');
            let artist = parts.next().map(decode_local_uri_part).unwrap_or_default();
            let album = parts.next().map(decode_local_uri_part).unwrap_or_default();
            (artist, album)
        })
        .unwrap_or_default();

    let publisher = data
        .pointer("/podcastV2/data/publisher/name")
        .and_then(|s| s.as_str())
        .unwrap_or("")
        .to_string();
    let artist_name = if !local_artist.is_empty() {
        local_artist
    } else {
        publisher
    };
    let artist_names = if artist_name.is_empty() {
        String::new()
    } else {
        artist_name.clone()
    };
    let artists = if artist_name.is_empty() {
        Vec::new()
    } else {
        vec![ArtistRef {
            uri: String::new(),
            name: artist_name,
        }]
    };
    let album = Some(AlbumRef {
        uri: String::new(),
        name: if local_album.is_empty() {
            "Local Files".to_string()
        } else {
            local_album
        },
    });
    let playable = data
        .pointer("/playability/playable")
        .and_then(|b| b.as_bool())
        .unwrap_or(true);
    Some(Track {
        uri: uri.to_string(),
        title,
        artists,
        artist_names,
        album,
        duration_ms,
        art,
        color: None,
        playable,
        explicit: false,
        track_number: 0,
        disc_number: 0,
        playcount: None,
        added_at: parse_added_at(it),
        added_by: parse_added_by(it),
        narration: None,
    })
}

fn build_local_playlist_track(
    uri: &str,
    gql_name: Option<&str>,
    gql_artist: Option<&str>,
    gql_album: Option<&str>,
    gql_duration_ms: Option<u64>,
    added_at: String,
) -> Track {
    let matched = crate::local_files::file_for_uri(uri);
    let parsed = crate::local_files::parse_local_uri(uri);
    let pick_str = |a: Option<&str>, b: Option<&str>, c: Option<&str>, fallback: &str| -> String {
        for cand in [a, b, c].into_iter().flatten() {
            let trimmed = cand.trim();
            if !trimmed.is_empty() {
                return trimmed.to_string();
            }
        }
        fallback.to_string()
    };
    let title = pick_str(
        matched.as_ref().map(|f| f.title.as_str()),
        gql_name,
        parsed.as_ref().map(|p| p.title.as_str()),
        "Local file",
    );
    let artist_name = pick_str(
        matched.as_ref().map(|f| f.artist.as_str()),
        gql_artist,
        parsed.as_ref().map(|p| p.artist.as_str()),
        "",
    );
    let album_name = pick_str(
        matched.as_ref().map(|f| f.album.as_str()),
        gql_album,
        parsed.as_ref().map(|p| p.album.as_str()),
        "Local Files",
    );
    let duration_ms = matched
        .as_ref()
        .map(|f| f.duration_ms)
        .filter(|&d| d > 0)
        .or_else(|| gql_duration_ms.filter(|&d| d > 0))
        .or_else(|| parsed.as_ref().map(|p| p.duration_ms).filter(|&d| d > 0))
        .unwrap_or(0);
    let playable = matched.is_some();
    let art = if playable {
        ImageSet {
            sources: vec![ImageSource {
                url: format!("{}{uri}", crate::local_files::LOCAL_ART_PREFIX),
                width: Some(512),
                height: Some(512),
            }],
        }
    } else {
        ImageSet::default()
    };
    let artists = if artist_name.is_empty() {
        Vec::new()
    } else {
        vec![ArtistRef {
            uri: String::new(),
            name: artist_name.clone(),
        }]
    };
    let artist_names = if artist_name.is_empty() {
        "Unknown artist".to_string()
    } else {
        artist_name
    };
    Track {
        uri: uri.to_string(),
        title,
        artists,
        artist_names,
        album: Some(AlbumRef {
            uri: String::new(),
            name: album_name,
        }),
        duration_ms,
        art,
        color: None,
        playable,
        explicit: false,
        track_number: matched.as_ref().map_or(0, |f| f.track_number),
        disc_number: matched.as_ref().map_or(0, |f| f.disc_number),
        playcount: None,
        added_at,
        added_by: None,
        narration: None,
    }
}

struct UnresolvedLocalSlot {
    page_index: usize,
    raw_index: usize,
    added_at: String,
}

fn parse_graphql_playlist_page_at(
    pl: &Value,
    page: &mut PlaylistPage,
    base_offset: usize,
    unresolved: &mut Vec<UnresolvedLocalSlot>,
) -> usize {
    let items = pl
        .pointer("/content/items")
        .and_then(|i| i.as_array())
        .map(|a| a.as_slice())
        .unwrap_or(&[]);
    for (idx, it) in items.iter().enumerate() {
        let item_v2 = it.get("itemV2");
        let data = item_v2.and_then(|v| v.get("data"));
        let wrapper_type = item_v2
            .and_then(|v| v.get("__typename"))
            .and_then(|t| t.as_str())
            .unwrap_or("");
        let typename = data
            .and_then(|d| d.get("__typename"))
            .and_then(|t| t.as_str())
            .unwrap_or("");
        let raw_uri = data
            .and_then(|d| d.get("uri"))
            .and_then(|u| u.as_str())
            .or_else(|| item_v2.and_then(|v| v.get("_uri")).and_then(|u| u.as_str()));
        let is_local = typename == "LocalTrack"
            || wrapper_type == "LocalTrackResponseWrapper"
            || raw_uri.is_some_and(crate::local_files::is_local_uri);
        let mut track = if is_local {
            if let Some(uri) = raw_uri.filter(|u| crate::local_files::is_local_uri(u)) {
                let gql_name = data.and_then(|d| d.get("name")).and_then(|v| v.as_str());
                let gql_artist = data
                    .and_then(|d| d.get("artistName"))
                    .and_then(|v| v.as_str());
                let gql_album = data
                    .and_then(|d| d.get("albumName"))
                    .and_then(|v| v.as_str());
                let gql_duration_ms = data
                    .and_then(|d| {
                        d.pointer("/localTrackDuration/totalMilliseconds")
                            .or_else(|| d.pointer("/duration/totalMilliseconds"))
                    })
                    .and_then(|v| v.as_u64());
                build_local_playlist_track(
                    uri,
                    gql_name,
                    gql_artist,
                    gql_album,
                    gql_duration_ms,
                    parse_added_at(it),
                )
            } else {
                unresolved.push(UnresolvedLocalSlot {
                    page_index: page.tracks.len(),
                    raw_index: base_offset + idx,
                    added_at: parse_added_at(it),
                });
                Track::default()
            }
        } else if let Some(data) = data {
            if typename == "Track" {
                let fallback = data
                    .get("uri")
                    .and_then(|u| u.as_str())
                    .or(raw_uri)
                    .unwrap_or("");
                let mut t = parse_track(data, fallback);
                if parse_playability(it) == Some(false)
                    || item_v2.and_then(parse_playability) == Some(false)
                {
                    t.playable = false;
                }
                t.added_at = parse_added_at(it);
                t
            } else if typename == "Episode" {
                let Some(t) = parse_imported_local_episode(it, data) else {
                    continue;
                };
                t
            } else {
                continue;
            }
        } else {
            continue;
        };
        if track.added_by.is_none() {
            track.added_by = parse_added_by(it);
        }
        page.uids.push(
            it.get("uid")
                .and_then(|u| u.as_str())
                .unwrap_or("")
                .to_string(),
        );
        page.tracks.push(std::mem::take(&mut track));
    }
    items.len()
}

/// Appends tracks/uids from one `fetchPlaylist` page. Returns the raw item count
/// (including non-track episodes) used to advance the offset.
pub fn parse_graphql_playlist_page(pl: &Value, page: &mut PlaylistPage) -> usize {
    parse_graphql_playlist_page_at(pl, page, 0, &mut Vec::new())
}

/// Loads the pages after the first one, a few at a time, and returns them in order. `step` is the
/// length of the first page.
async fn later_pages(
    pf: &Pathfinder,
    operation: &'static str,
    step: u64,
    total: u64,
    variables: impl Fn(u64) -> Value,
) -> Result<Vec<Value>, SpotifyError> {
    let sem = std::sync::Arc::new(tokio::sync::Semaphore::new(4));
    let mut set = tokio::task::JoinSet::new();
    for offset in (step..total).step_by(step as usize) {
        let pf = pf.clone();
        let sem = sem.clone();
        let variables = variables(offset);
        set.spawn(async move {
            let _permit = sem
                .acquire_owned()
                .await
                .map_err(|_| SpotifyError::Io(std::io::Error::other("pagination cancelled")))?;
            Ok::<_, SpotifyError>((offset, pf.web(operation, variables).await?))
        });
    }
    let mut pages = Vec::with_capacity(set.len());
    while let Some(res) = set.join_next().await {
        pages.push(res.map_err(|e| SpotifyError::Io(std::io::Error::other(e.to_string())))??);
    }
    pages.sort_by_key(|(offset, _)| *offset);
    Ok(pages.into_iter().map(|(_, v)| v).collect())
}

async fn fetch_graphql_playlist_page(
    pf: &Pathfinder,
    sp: &SpClient,
    api: &ApiClient,
    uri: &str,
) -> Result<(PlaylistPage, Vec<UnresolvedLocalSlot>), SpotifyError> {
    let gql_uri = gql_playlist_uri(uri).to_string();
    let limit = 500u64;
    let variables = |offset: u64| {
        serde_json::json!({
            "uri": gql_uri,
            "offset": offset,
            "limit": limit,
            "enableWatchFeedEntrypoint": false,
            "includeEpisodeContentRatingsV2": false
        })
    };
    let first = pf.web("fetchPlaylist", variables(0)).await?;
    let pl0 = first
        .pointer("/data/playlistV2")
        .filter(|p| p.get("__typename").and_then(|t| t.as_str()) == Some("Playlist"))
        .ok_or_else(|| SpotifyError::Status {
            status: 200,
            body: "fetchPlaylist returned no playable playlist".into(),
        })?;
    let mut page = graphql_playlist_meta(pl0, uri);
    // fetchPlaylist does not always include availableSignals. Only Discover
    // Weekly needs this extra read. The complete playlist-v2 snapshot below
    // supplies both controls and track order, so they cannot describe different
    // revisions. Optional metadata failure must not prevent opening the songs.
    let session_snapshot = if pl0.get("format").and_then(Value::as_str) == Some("discover-weekly") {
        sp.playlist_v2_json(playlist_id_from_uri(uri))
            .await
            .ok()
            .filter(complete_playlist_snapshot)
    } else {
        None
    };
    let total = pl0
        .pointer("/content/totalCount")
        .and_then(|x| x.as_u64())
        .unwrap_or(0)
        .min(100_000);
    page.tracks.reserve(total as usize);
    page.uids.reserve(total as usize);
    let mut unresolved = Vec::new();
    let raw_count = parse_graphql_playlist_page_at(pl0, &mut page, 0, &mut unresolved);
    let mut offset = raw_count as u64;
    if raw_count > 0 && offset < total {
        for v in later_pages(pf, "fetchPlaylist", offset, total, variables).await? {
            let Some(pl) = v
                .pointer("/data/playlistV2")
                .filter(|p| p.get("__typename").and_then(|t| t.as_str()) == Some("Playlist"))
            else {
                continue;
            };
            let n = parse_graphql_playlist_page_at(pl, &mut page, offset as usize, &mut unresolved);
            offset += n as u64;
            if n == 0 {
                break;
            }
        }
    }
    let total = page.total_tracks.max(offset);
    page.total_tracks = total.max(page.tracks.len() as u64);
    page.total_ms = page.tracks.iter().map(|t| t.duration_ms).sum();
    if page.art.sources.is_empty() {
        if let Some(first) = page.tracks.iter().find(|t| !t.art.sources.is_empty()) {
            page.art = first.art.clone();
        }
    }
    if let Some(snapshot) = session_snapshot {
        if let Ok(updated) = load_playlist_v2_snapshot(api, uri, &snapshot, None, Some(&page)).await
        {
            page = updated;
            unresolved.clear();
        }
    }
    Ok((page, unresolved))
}

fn parse_graphql_library_tracks_page(page: &Value, tracks: &mut Vec<Track>) -> usize {
    let items = page
        .get("items")
        .and_then(|i| i.as_array())
        .map(|a| a.as_slice())
        .unwrap_or(&[]);
    for it in items {
        let Some(data) = it.pointer("/track/data") else {
            continue;
        };
        if data.get("__typename").and_then(|t| t.as_str()) != Some("Track") {
            continue;
        }
        let fallback = it
            .pointer("/track/_uri")
            .and_then(|u| u.as_str())
            .unwrap_or("");
        let mut track = parse_track(data, fallback);
        if parse_playability(it) == Some(false)
            || it.get("track").and_then(parse_playability) == Some(false)
        {
            track.playable = false;
        }
        track.added_at = parse_added_at(it);
        tracks.push(track);
    }
    items.len()
}

async fn fetch_graphql_library_tracks(pf: &Pathfinder) -> Result<Vec<Track>, SpotifyError> {
    let limit = 500u64;
    let variables = |offset: u64| serde_json::json!({ "offset": offset, "limit": limit });
    let first = pf.web("fetchLibraryTracks", variables(0)).await?;
    let page0 = first
        .pointer("/data/me/library/tracks")
        .ok_or_else(|| SpotifyError::Status {
            status: 200,
            body: "fetchLibraryTracks returned no tracks page".into(),
        })?;
    let total = page0
        .get("totalCount")
        .and_then(|x| x.as_u64())
        .unwrap_or(0)
        .min(100_000);
    let mut tracks = Vec::with_capacity(total as usize);
    let raw_count = parse_graphql_library_tracks_page(page0, &mut tracks);
    let offset = raw_count as u64;
    if raw_count > 0 && offset < total {
        for v in later_pages(pf, "fetchLibraryTracks", offset, total, variables).await? {
            let Some(page) = v.pointer("/data/me/library/tracks") else {
                continue;
            };
            let n = parse_graphql_library_tracks_page(page, &mut tracks);
            if n == 0 {
                break;
            }
        }
    }
    Ok(tracks)
}

/// Loads playlist metadata + items in one paginated web-player GraphQL query
/// (`fetchPlaylist`), falling back to the spclient playlist + per-track
/// `getTrack` path if GraphQL is unavailable.
pub async fn load_playlist(
    sp: &SpClient,
    api: &ApiClient,
    uri: &str,
) -> Result<PlaylistPage, SpotifyError> {
    load_playlist_for(sp, api, uri, None).await
}

/// Formats Unix epoch milliseconds as UTC ISO-8601 (`YYYY-MM-DDTHH:MM:SSZ`).
fn iso_from_ms(ms: u64) -> String {
    let secs = ms / 1000;
    let days = (secs / 86_400) as i64;
    let rem = secs % 86_400;
    let h = rem / 3600;
    let m = (rem % 3600) / 60;
    let s = rem % 60;
    // Howard Hinnant's civil-from-days algorithm.
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe as i64 + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let mo = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = y + i64::from(mo <= 2);
    format!("{y:04}-{mo:02}-{d:02}T{h:02}:{m:02}:{s:02}Z")
}

/// Extracts `(uri, added_at_iso)` for `spotify:episode:` items in a `playlist_v2` response.
fn extract_liked_episode_entries(v: &Value) -> Vec<(String, String)> {
    v.pointer("/contents/items")
        .and_then(|i| i.as_array())
        .map(|items| {
            items
                .iter()
                .filter_map(|it| {
                    let uri = it.get("uri").and_then(|u| u.as_str())?;
                    if !uri.starts_with("spotify:episode:") {
                        return None;
                    }
                    let ts_ms = it.pointer("/attributes/timestamp").and_then(|t| {
                        t.as_u64()
                            .or_else(|| t.as_str().and_then(|s| s.parse::<u64>().ok()))
                    });
                    let added_at = ts_ms.map(iso_from_ms).unwrap_or_default();
                    Some((uri.to_string(), added_at))
                })
                .collect()
        })
        .unwrap_or_default()
}

fn extract_liked_local_entries(v: &Value) -> Vec<(String, String)> {
    v.pointer("/contents/items")
        .and_then(|i| i.as_array())
        .map(|items| {
            items
                .iter()
                .filter_map(|it| {
                    let uri = it.get("uri").and_then(|u| u.as_str())?;
                    if !crate::local_files::is_local_uri(uri) {
                        return None;
                    }
                    let ts_ms = it.pointer("/attributes/timestamp").and_then(|t| {
                        t.as_u64()
                            .or_else(|| t.as_str().and_then(|s| s.parse::<u64>().ok()))
                    });
                    let added_at = ts_ms.map(iso_from_ms).unwrap_or_default();
                    Some((uri.to_string(), added_at))
                })
                .collect()
        })
        .unwrap_or_default()
}

fn episode_to_liked_track(ep: &crate::podcast::Episode, added_at: String) -> Track {
    let mut track = ep.as_track();
    if ep.show_name.eq_ignore_ascii_case("Local Files") {
        if !ep.publisher.is_empty() {
            track.artists = vec![ArtistRef {
                uri: String::new(),
                name: ep.publisher.clone(),
            }];
            track.artist_names = ep.publisher.clone();
        }
        track.album = Some(AlbumRef {
            uri: String::new(),
            name: "Local Files".into(),
        });
    }
    track.added_at = added_at;
    track
}

fn decode_playlist_v2_uid(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    if trimmed.len() >= 16 && trimmed.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Some(trimmed.to_ascii_lowercase());
    }
    let normalized = trimmed
        .trim_end_matches('=')
        .replace('-', "+")
        .replace('_', "/");
    let bytes = base64::Engine::decode(
        &base64::engine::general_purpose::STANDARD_NO_PAD,
        normalized.as_bytes(),
    )
    .ok()?;
    if bytes.is_empty() {
        return None;
    }
    Some(bytes.iter().map(|b| format!("{b:02x}")).collect())
}

fn extract_playlist_v2_uids(
    v: &Value,
) -> std::collections::HashMap<String, std::collections::VecDeque<String>> {
    let mut map: std::collections::HashMap<String, std::collections::VecDeque<String>> =
        std::collections::HashMap::new();
    if let Some(items) = v.pointer("/contents/items").and_then(|i| i.as_array()) {
        for it in items {
            let Some(uri) = it.get("uri").and_then(|u| u.as_str()) else {
                continue;
            };
            let raw_uid = it
                .pointer("/attributes/itemId")
                .or_else(|| it.pointer("/attributes/item_id"))
                .or_else(|| it.get("uid"))
                .and_then(|u| u.as_str());
            if let Some(uid) = raw_uid.and_then(decode_playlist_v2_uid) {
                map.entry(uri.to_string()).or_default().push_back(uid);
            }
        }
    }
    map
}

/// Loads the signed-in user's Liked Songs (server-side collection) with full
/// track metadata. The returned page keeps [`COLLECTION_TRACKS_URI`] as `uri`.
pub async fn load_liked_songs_for(
    sp: &SpClient,
    api: &ApiClient,
    viewer: Option<&str>,
) -> Result<PlaylistPage, SpotifyError> {
    let pf = Pathfinder::new(api.clone());
    let meta_fut = async {
        let v = sp.playlist_v2_json(LIKED_SONGS_PLAYLIST_ID).await?;
        Ok::<
            (
                PlaylistPage,
                Vec<(String, String)>,
                Vec<(String, String)>,
                std::collections::HashMap<String, std::collections::VecDeque<String>>,
            ),
            SpotifyError,
        >((
            parse_playlist_page(&v, COLLECTION_TRACKS_URI),
            extract_liked_episode_entries(&v),
            extract_liked_local_entries(&v),
            extract_playlist_v2_uids(&v),
        ))
    };
    let (tracks_res, meta_res) = tokio::join!(fetch_graphql_library_tracks(&pf), meta_fut);
    if let (Ok(tracks), Ok((mut page, ep_entries, local_entries, mut uid_map))) =
        (tracks_res, meta_res)
    {
        page.tracks = tracks;
        page.uids.clear();
        for (uri, added_at) in local_entries {
            if !page.tracks.iter().any(|t| {
                t.uri == uri
                    || (crate::local_files::is_local_uri(&t.uri)
                        && crate::local_files::same_track_uri(&uri, t))
            }) {
                let track = build_local_playlist_track(&uri, None, None, None, None, added_at);
                let pos = page
                    .tracks
                    .partition_point(|t| t.added_at >= track.added_at);
                page.tracks.insert(pos, track);
            }
        }
        if !ep_entries.is_empty() {
            let sem = std::sync::Arc::new(tokio::sync::Semaphore::new(4));
            let mut set = tokio::task::JoinSet::new();
            for (uri, added_at) in ep_entries {
                let pf = pf.clone();
                let sem = sem.clone();
                set.spawn(async move {
                    let _permit = sem.acquire_owned().await.ok()?;
                    let ep = crate::podcast::load_episode(&pf, &uri).await.ok()?;
                    Some((ep, added_at))
                });
            }
            while let Some(res) = set.join_next().await {
                if let Ok(Some((ep, added_at))) = res {
                    if !page.tracks.iter().any(|t| t.uri == ep.uri) {
                        let track = episode_to_liked_track(&ep, added_at);
                        let pos = page
                            .tracks
                            .partition_point(|t| t.added_at >= track.added_at);
                        page.tracks.insert(pos, track);
                    }
                }
            }
        }
        page.uids = page
            .tracks
            .iter()
            .map(|t| {
                uid_map
                    .get_mut(&t.uri)
                    .and_then(|q| q.pop_front())
                    .unwrap_or_default()
            })
            .collect();
        page.total_ms = page.tracks.iter().map(|t| t.duration_ms).sum();
        page.total_tracks = page.total_tracks.max(page.tracks.len() as u64);
        if page.art.sources.is_empty() {
            page.art = liked_songs_art();
        }
        normalize_playlist_owner(&mut page, viewer);
        return Ok(page);
    }
    load_playlist_for(sp, api, COLLECTION_TRACKS_URI, viewer).await
}

/// Like [`load_playlist`], but maps the owner field to `"You"` when it matches
/// the viewer's username (and to `"Unknown"` when the metadata has no owner).
pub async fn load_playlist_for(
    sp: &SpClient,
    api: &ApiClient,
    uri: &str,
    viewer: Option<&str>,
) -> Result<PlaylistPage, SpotifyError> {
    let pf = Pathfinder::new(api.clone());
    if let Ok((mut page, unresolved)) = fetch_graphql_playlist_page(&pf, sp, api, uri).await {
        if !unresolved.is_empty() {
            let id = playlist_id_from_uri(uri);
            let mut drop_indices = Vec::new();
            let v2_items = sp.playlist_v2_json(id).await.ok().and_then(|v| {
                v.pointer("/contents/items")
                    .and_then(|i| i.as_array())
                    .cloned()
            });
            let mut used_v2 = std::collections::HashSet::new();
            for slot in unresolved {
                let found = v2_items.as_ref().and_then(|items| {
                    let local_at = |idx: usize| -> Option<(&str, String)> {
                        let it = items.get(idx)?;
                        let u = it
                            .get("uri")
                            .and_then(|u| u.as_str())
                            .filter(|u| crate::local_files::is_local_uri(u))?;
                        let added = it
                            .pointer("/attributes/timestamp")
                            .and_then(|t| {
                                t.as_str()
                                    .and_then(|s| s.parse::<u64>().ok())
                                    .or_else(|| t.as_u64())
                            })
                            .map(iso_from_ms)
                            .unwrap_or_default();
                        Some((u, added))
                    };
                    if let Some((u, added)) = local_at(slot.raw_index) {
                        if used_v2.insert(slot.raw_index) {
                            return Some((u.to_string(), added));
                        }
                    }
                    // Scan nearby positions if the playlist changed between the two requests.
                    let start = slot.raw_index.saturating_sub(8);
                    let end = (slot.raw_index + 9).min(items.len());
                    for idx in start..end {
                        if !used_v2.contains(&idx) {
                            if let Some((u, added)) = local_at(idx) {
                                used_v2.insert(idx);
                                return Some((u.to_string(), added));
                            }
                        }
                    }
                    None
                });
                if let Some((local_uri, ts_added)) = found {
                    let added_at = if slot.added_at.is_empty() {
                        ts_added
                    } else {
                        slot.added_at
                    };
                    if let Some(target) = page.tracks.get_mut(slot.page_index) {
                        *target = build_local_playlist_track(
                            &local_uri, None, None, None, None, added_at,
                        );
                    }
                } else {
                    drop_indices.push(slot.page_index);
                }
            }
            drop_indices.sort_unstable();
            drop_indices.dedup();
            for idx in drop_indices.into_iter().rev() {
                if idx < page.tracks.len() {
                    page.tracks.remove(idx);
                }
                if idx < page.uids.len() {
                    page.uids.remove(idx);
                }
            }
            page.total_ms = page.tracks.iter().map(|t| t.duration_ms).sum();
            page.total_tracks = page.total_tracks.max(page.tracks.len() as u64);
            if page.art.sources.is_empty() {
                if let Some(first) = page.tracks.iter().find(|t| !t.art.sources.is_empty()) {
                    page.art = first.art.clone();
                }
            }
        }
        normalize_playlist_owner(&mut page, viewer);
        return Ok(page);
    }
    let id = playlist_id_from_uri(uri);
    let v = sp.playlist_v2_json(id).await?;
    load_playlist_v2_snapshot(api, uri, &v, viewer, None).await
}

fn complete_playlist_snapshot(v: &Value) -> bool {
    let Some(items) = v.pointer("/contents/items").and_then(Value::as_array) else {
        return false;
    };
    v.pointer("/contents/truncated").and_then(Value::as_bool) != Some(true)
        && v.pointer("/contents/pos")
            .and_then(Value::as_u64)
            .unwrap_or(0)
            == 0
        && v.get("length").and_then(Value::as_u64) == Some(items.len() as u64)
}

/// Reuses any GraphQL metadata, but always takes row identities, selection and
/// order from the same playlist-v2 response. New songs need only metadata reads.
async fn load_playlist_v2_snapshot(
    api: &ApiClient,
    uri: &str,
    v: &Value,
    viewer: Option<&str>,
    seed: Option<&PlaylistPage>,
) -> Result<PlaylistPage, SpotifyError> {
    let mut page = parse_playlist_page(v, uri);
    if let Some(seed) = seed {
        if page.art.sources.is_empty() {
            page.art = seed.art.clone();
        }
        page.color = seed.color;
        page.followers = seed.followers;
    }
    normalize_playlist_owner(&mut page, viewer);
    let entries: Vec<(String, String, String)> = v
        .pointer("/contents/items")
        .and_then(|i| i.as_array())
        .map(|items| {
            items
                .iter()
                .filter_map(|item| {
                    let u = item.get("uri").and_then(|u| u.as_str())?;
                    if !(u.starts_with("spotify:track:") || crate::local_files::is_local_uri(u)) {
                        return None;
                    }
                    let added = item
                        .pointer("/attributes/timestamp")
                        .and_then(|t| {
                            t.as_str()
                                .and_then(|s| s.parse::<u64>().ok())
                                .or_else(|| t.as_u64())
                        })
                        .map(iso_from_ms)
                        .unwrap_or_default();
                    let uid = item
                        .pointer("/attributes/itemId")
                        .or_else(|| item.pointer("/attributes/item_id"))
                        .or_else(|| item.get("uid"))
                        .and_then(|x| x.as_str())
                        .and_then(decode_playlist_v2_uid)
                        .unwrap_or_default();
                    Some((u.to_string(), added, uid))
                })
                .collect()
        })
        .unwrap_or_default();
    let track_uris: Vec<String> = entries
        .iter()
        .filter(|(u, _, _)| u.starts_with("spotify:track:"))
        .map(|(u, _, _)| u.clone())
        .collect();
    let mut fetched_map: std::collections::HashMap<String, Track> = seed
        .into_iter()
        .flat_map(|page| &page.tracks)
        .map(|t| (t.uri.clone(), t.clone()))
        .collect();
    let missing: Vec<String> = track_uris
        .iter()
        .filter(|u| !fetched_map.contains_key(*u))
        .cloned()
        .collect();
    let fetched = fetch_tracks_concurrent(api, &missing)
        .await
        .into_iter()
        .map(|t| (t.uri.clone(), t));
    fetched_map.extend(fetched);
    if seed.is_some() && track_uris.iter().any(|u| !fetched_map.contains_key(u)) {
        return Err(SpotifyError::Status {
            status: 0,
            body: "incomplete personalized playlist metadata".into(),
        });
    }
    let mut tracks = Vec::with_capacity(entries.len());
    let mut uids = Vec::with_capacity(entries.len());
    for (u, added_at, uid) in entries {
        let track = if crate::local_files::is_local_uri(&u) {
            Some(build_local_playlist_track(
                &u, None, None, None, None, added_at,
            ))
        } else {
            fetched_map.get(&u).cloned().map(|mut t| {
                if seed.is_some() || t.added_at.is_empty() {
                    t.added_at = added_at;
                }
                t
            })
        };
        if let Some(t) = track {
            tracks.push(t);
            uids.push(uid);
        }
    }
    page.tracks = tracks;
    page.uids = uids;
    page.total_ms = page.tracks.iter().map(|t| t.duration_ms).sum();
    page.total_tracks = page.total_tracks.max(page.tracks.len() as u64);
    if page.art.sources.is_empty() {
        if let Some(first) = page.tracks.iter().find(|t| !t.art.sources.is_empty()) {
            page.art = first.art.clone();
        }
    }
    Ok(page)
}

/// Account library overview for a signed-in user: the server-side Liked Songs
/// summary plus all playlists from the account's rootlist.
#[derive(Clone, Debug, Default)]
pub struct AccountLibrary {
    pub liked_songs: PlaylistSummary,
    pub playlists: Vec<PlaylistSummary>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum LibraryKind {
    #[default]
    Other,
    LikedSongs,
    YourEpisodes,
    Playlist,
    Artist,
    Album,
    Show,
    Audiobook,
    Episode,
    Folder,
}

#[derive(Clone, Debug, Default, serde::Serialize, serde::Deserialize)]
pub struct LibraryItem {
    pub uri: String,
    pub kind: LibraryKind,
    pub name: String,
    pub subtitle: String,
    pub art: ImageSet,
    pub color: Option<u32>,
    pub pinned: bool,
    pub count: Option<u64>,
    /// When it was saved and last played, in ISO 8601. Empty when Spotify does not tell.
    pub added_at: String,
    pub played_at: String,
    /// True when this item is a collaborative playlist that the user can edit.
    #[serde(default)]
    pub collaborative: bool,
}

#[derive(Clone, Debug, Default, serde::Serialize, serde::Deserialize)]
pub struct LibraryV3 {
    pub items: Vec<LibraryItem>,
    pub total_count: u64,
}

fn library_owner(v: Option<&Value>, viewer: Option<&str>) -> String {
    let (name, id) = owner_names(v);
    if viewer.is_some_and(|viewer| !id.is_empty() && viewer.eq_ignore_ascii_case(&id)) {
        "You".into()
    } else {
        name
    }
}

/// Parses one page of the web-player `libraryV3` query: Liked Songs, Your
/// Episodes, playlists, artists, albums, shows and folders.
pub fn parse_library_v3_page(v: &Value, viewer: Option<&str>) -> LibraryV3 {
    let lib = v.pointer("/data/me/libraryV3").unwrap_or(&Value::Null);
    let total_count = lib.get("totalCount").and_then(|x| x.as_u64()).unwrap_or(0);
    let mut items = Vec::new();
    let raw_items = lib
        .get("items")
        .and_then(|x| x.as_array())
        .map(|a| a.as_slice())
        .unwrap_or(&[]);
    for it in raw_items {
        let wrapper = it.get("item").unwrap_or(&Value::Null);
        let data = wrapper.get("data").unwrap_or(&Value::Null);
        let typename = data
            .get("__typename")
            .and_then(|t| t.as_str())
            .unwrap_or("");
        if typename == "NotFound" || typename.is_empty() {
            continue;
        }
        let uri = wrapper
            .get("_uri")
            .and_then(|x| x.as_str())
            .or_else(|| data.get("uri").and_then(|x| x.as_str()))
            .unwrap_or("")
            .to_string();
        if uri.is_empty() {
            continue;
        }
        let pinned = it.get("pinned").and_then(|x| x.as_bool()).unwrap_or(false);
        let stamp = |at: &str| {
            it.pointer(at)
                .and_then(|x| x.as_str())
                .unwrap_or("")
                .to_string()
        };
        let mut entry = LibraryItem {
            uri: uri.clone(),
            pinned,
            added_at: stamp("/addedAt/isoString"),
            played_at: stamp("/playedAt/isoString"),
            ..Default::default()
        };
        match typename {
            "PseudoPlaylist" => {
                entry.name = data
                    .get("name")
                    .and_then(|x| x.as_str())
                    .unwrap_or("")
                    .to_string();
                entry.count = data.get("count").and_then(|x| x.as_u64());
                if let Some(image) = data.get("image") {
                    entry.art = image_set_from_sources(image);
                    entry.color = deep_color(image);
                }
                entry.kind = if uri.contains("episode") {
                    LibraryKind::YourEpisodes
                } else {
                    LibraryKind::LikedSongs
                };
            }
            "Playlist" => {
                entry.kind = LibraryKind::Playlist;
                entry.name = data
                    .get("name")
                    .and_then(|x| x.as_str())
                    .unwrap_or("")
                    .to_string();
                entry.subtitle =
                    library_owner(data.get("ownerV2").and_then(|o| o.get("data")), viewer);
                entry.collaborative = data
                    .get("collaborative")
                    .and_then(Value::as_bool)
                    .unwrap_or(false)
                    || data
                        .pointer("/members/totalCount")
                        .and_then(Value::as_u64)
                        .is_some_and(|n| n > 1)
                    || data
                        .get("attributes")
                        .and_then(Value::as_array)
                        .is_some_and(|arr| {
                            arr.iter().any(|a| {
                                a.get("key").and_then(Value::as_str) == Some("collaborative")
                                    && a.get("value").and_then(Value::as_str) == Some("true")
                            })
                        });
                if let Some(images) = data.get("images") {
                    entry.art = image_set_from_images(images);
                    entry.color = deep_color(images);
                }
            }
            "Artist" => {
                entry.kind = LibraryKind::Artist;
                entry.name = data
                    .pointer("/profile/name")
                    .and_then(|x| x.as_str())
                    .unwrap_or("")
                    .to_string();
                entry.subtitle = "Artist".into();
                if let Some(vis) = data.get("visuals") {
                    entry.art =
                        image_set_from_sources(vis.get("avatarImage").unwrap_or(&Value::Null));
                    entry.color = deep_color(vis);
                }
            }
            "Album" => {
                entry.kind = LibraryKind::Album;
                entry.name = data
                    .get("name")
                    .and_then(|x| x.as_str())
                    .unwrap_or("")
                    .to_string();
                let artists = data
                    .get("artists")
                    .and_then(|a| a.get("items"))
                    .and_then(|i| i.as_array())
                    .map(|a| parse_artists_from_array(a))
                    .unwrap_or_default();
                entry.subtitle = artists
                    .iter()
                    .map(|a| a.name.as_str())
                    .collect::<Vec<_>>()
                    .join(", ");
                if let Some(cover) = data.get("coverArt") {
                    entry.art = image_set_from_sources(cover);
                    entry.color = deep_color(cover);
                }
            }
            "Folder" => {
                entry.kind = LibraryKind::Folder;
                entry.name = data
                    .get("name")
                    .and_then(|x| x.as_str())
                    .unwrap_or("")
                    .to_string();
                entry.count = data.get("playlistCount").and_then(|x| x.as_u64());
            }
            other => {
                entry.kind = match other {
                    "Show" | "Podcast" => LibraryKind::Show,
                    "Audiobook" => LibraryKind::Audiobook,
                    "Episode" => LibraryKind::Episode,
                    _ => LibraryKind::Other,
                };
                entry.name = data
                    .get("name")
                    .or_else(|| data.pointer("/profile/name"))
                    .and_then(|x| x.as_str())
                    .unwrap_or("")
                    .to_string();
                entry.subtitle = data
                    .pointer("/publisher/name")
                    .or_else(|| data.pointer("/authorsV2/0/name"))
                    .and_then(|x| x.as_str())
                    .unwrap_or("")
                    .to_string();
                let art_val = data
                    .get("coverArt")
                    .or_else(|| data.pointer("/visuals/avatarImage"))
                    .or_else(|| data.get("image"))
                    .unwrap_or(&Value::Null);
                entry.art = if !art_val.is_null() {
                    image_set_from_sources(art_val)
                } else if let Some(images) = data.get("images") {
                    image_set_from_images(images)
                } else {
                    ImageSet::default()
                };
                entry.color = deep_color(art_val).or_else(|| deep_color(data));
            }
        }
        items.push(entry);
    }
    LibraryV3 { items, total_count }
}

/// Loads the complete account library through web-player GraphQL `libraryV3`
/// (paginated). Returns Liked Songs / Your Episodes / playlists / artists /
/// albums / shows / folders in the account's own ordering.
pub async fn load_library_v3(
    pf: &Pathfinder,
    viewer: Option<&str>,
) -> Result<LibraryV3, SpotifyError> {
    load_library_folder(pf, viewer, None).await
}

/// Read a folder with the same paging and owner normalization as the root.
pub async fn load_library_folder(
    pf: &Pathfinder,
    viewer: Option<&str>,
    folder: Option<&str>,
) -> Result<LibraryV3, SpotifyError> {
    let limit = 100u64;
    let variables = |offset: u64| {
        serde_json::json!({
            "filters": null,
            "order": null,
            "textFilter": null,
            "features": ["LIKED_SONGS", "YOUR_EPISODES_V2", "PRERELEASES", "PRERELEASES_V2", "EVENTS"],
            "limit": limit,
            "offset": offset,
            "flatten": false,
            "expandedFolders": null,
            "folderUri": folder,
            "includeFoldersWhenFlattening": true
        })
    };
    let first = pf.web("libraryV3", variables(0)).await?;
    let lib0 = first.pointer("/data/me/libraryV3").unwrap_or(&Value::Null);
    let raw_items = lib0
        .get("items")
        .and_then(|x| x.as_array())
        .map(|a| a.len())
        .unwrap_or(0);
    let mut out = parse_library_v3_page(&first, viewer);
    let total = out.total_count.min(100_000);
    let offset = raw_items as u64;
    if raw_items > 0 && offset < total {
        out.items.reserve((total - offset) as usize);
        for v in later_pages(pf, "libraryV3", offset, total, variables).await? {
            let page = parse_library_v3_page(&v, viewer);
            out.total_count = page.total_count.max(out.total_count);
            let empty = page.items.is_empty();
            out.items.extend(page.items);
            if empty {
                break;
            }
        }
    }
    Ok(out)
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct RecentItem {
    pub uri: String,
    pub kind: EntityKind,
    pub title: String,
    pub subtitle: String,
    pub art: ImageSet,
    pub color: Option<u32>,
    pub added_at: String,
    #[serde(default)]
    pub artists: Vec<ArtistRef>,
    #[serde(default)]
    pub duration_ms: u64,
}

#[derive(Clone, Debug, Default, serde::Serialize, serde::Deserialize)]
pub struct RecentsPage {
    pub items: Vec<RecentItem>,
    pub total_count: u64,
    pub next_offset: Option<u64>,
}

/// Loads recently played entities through the web-player `recents` query
/// (`spotify:list:recents:page`).
pub async fn load_recents(
    pf: &Pathfinder,
    offset: u64,
    limit: u64,
) -> Result<RecentsPage, SpotifyError> {
    let v = pf
        .web(
            "recents",
            serde_json::json!({
                "uris": ["spotify:list:recents:page"],
                "offset": offset,
                "limit": limit.max(1)
            }),
        )
        .await?;
    let lst = v
        .pointer("/data/lists/0")
        .ok_or_else(|| SpotifyError::Status {
            status: 200,
            body: "recents returned no list".into(),
        })?;
    let raw = lst
        .pointer("/items/items")
        .and_then(|x| x.as_array())
        .map(|a| a.as_slice())
        .unwrap_or(&[]);
    let mut items = Vec::new();
    for it in raw {
        let Some(ent) = it.get("entity") else {
            continue;
        };
        let data = ent.get("data").unwrap_or(&Value::Null);
        let uri = ent
            .get("_uri")
            .and_then(|u| u.as_str())
            .or_else(|| data.get("uri").and_then(|u| u.as_str()))
            .unwrap_or("")
            .to_string();
        if uri.is_empty() {
            continue;
        }
        let etype = data
            .pointer("/entityTypeTrait/type")
            .and_then(|x| x.as_str())
            .unwrap_or("");
        let kind = match etype {
            "ENTITY_TYPE_TRACK" => EntityKind::Track,
            "ENTITY_TYPE_ALBUM" => EntityKind::Album,
            "ENTITY_TYPE_ARTIST" => EntityKind::Artist,
            "ENTITY_TYPE_PLAYLIST" => EntityKind::Playlist,
            _ => EntityKind::Other,
        };
        let ident = data.get("identityTrait").unwrap_or(&Value::Null);
        let title = ident
            .get("name")
            .and_then(|x| x.as_str())
            .unwrap_or("")
            .to_string();
        let artists: Vec<ArtistRef> = ident
            .pointer("/contributors/items")
            .and_then(|x| x.as_array())
            .map(|arr| {
                arr.iter()
                    .filter_map(|c| {
                        let name = c.get("name").and_then(|n| n.as_str())?.trim();
                        if name.is_empty() {
                            return None;
                        }
                        let auri = c
                            .get("uri")
                            .or_else(|| c.get("_uri"))
                            .and_then(|u| u.as_str())
                            .unwrap_or("")
                            .to_string();
                        Some(ArtistRef {
                            uri: auri,
                            name: name.to_string(),
                        })
                    })
                    .collect()
            })
            .unwrap_or_default();
        let subtitle = artists
            .iter()
            .map(|a| a.name.as_str())
            .collect::<Vec<_>>()
            .join(", ");
        let duration_ms = data
            .pointer("/durationTrait/duration/milliseconds")
            .or_else(|| data.pointer("/playTrait/duration/milliseconds"))
            .or_else(|| data.pointer("/duration/totalMilliseconds"))
            .and_then(Value::as_u64)
            .unwrap_or(0);
        let square = data
            .pointer("/visualIdentityTrait/squareCoverImage/image/data")
            .unwrap_or(&Value::Null);
        let art = image_set_from_sources(square);
        let color = deep_color(data);
        let added_at = it
            .get("addedAt")
            .and_then(|d| {
                let day = d.get("day")?.as_u64()?;
                let month = d.get("month")?.as_u64()?;
                let year = d.get("year")?.as_u64()?;
                Some(format!("{year:04}-{month:02}-{day:02}"))
            })
            .unwrap_or_default();
        items.push(RecentItem {
            uri,
            kind,
            title,
            subtitle,
            art,
            color,
            added_at,
            artists,
            duration_ms,
        });
    }
    let total_count = lst
        .pointer("/items/totalCount")
        .and_then(|x| x.as_u64())
        .unwrap_or(0);
    let next_offset = lst
        .pointer("/items/pagingInfo/nextOffset")
        .and_then(|x| x.as_u64());
    Ok(RecentsPage {
        items,
        total_count,
        next_offset,
    })
}

fn proto_string(fields: &[Field<'_>], num: u32) -> String {
    first_bytes(fields, num)
        .map(|b| String::from_utf8_lossy(b).to_string())
        .unwrap_or_default()
}

/// Turns Spotify's image URIs (`spotify:image:<id>`, `spotify:mosaic:<ids>`) into CDN URLs.
pub fn image_url(url: &str) -> String {
    if let Some(id) = url.strip_prefix("spotify:image:") {
        return format!("https://i.scdn.co/image/{id}");
    }
    if let Some(parts) = url.strip_prefix("spotify:mosaic:") {
        let joined: String = parts.split(':').collect();
        return format!("https://mosaic.scdn.co/300/{joined}");
    }
    url.to_string()
}

fn card_from_url(uri: String, title: String, subtitle: String, url: &str, round: bool) -> Card {
    let art = if url.is_empty() {
        ImageSet::default()
    } else {
        ImageSet {
            sources: vec![ImageSource {
                url: image_url(url),
                width: Some(640),
                height: Some(640),
            }],
        }
    };
    let artist = uri.starts_with("spotify:artist:");
    Card {
        uri,
        kind: if artist {
            EntityKind::Artist
        } else {
            EntityKind::Other
        },
        title,
        subtitle,
        art,
        color: None,
        round,
        track: None,
    }
}

fn parse_profile_person(bytes: &[u8]) -> Option<Card> {
    let fields = parse_fields(bytes).ok()?;
    let uri = proto_string(&fields, 1);
    if uri.is_empty() {
        return None;
    }
    let name = proto_string(&fields, 2);
    let url = proto_string(&fields, 3);
    let artist = uri.starts_with("spotify:artist:");
    Some(card_from_url(
        uri,
        if name.is_empty() {
            "Unknown".into()
        } else {
            name
        },
        if artist {
            "Artist".into()
        } else {
            "Profile".into()
        },
        &url,
        true,
    ))
}

fn parse_profile_playlist(bytes: &[u8]) -> Option<Card> {
    let fields = parse_fields(bytes).ok()?;
    let uri = proto_string(&fields, 1);
    if uri.is_empty() {
        return None;
    }
    let name = proto_string(&fields, 2);
    let url = proto_string(&fields, 3);
    let owner = proto_string(&fields, 5);
    let mut card = card_from_url(
        uri,
        if name.is_empty() {
            "Playlist".into()
        } else {
            name
        },
        if owner.is_empty() {
            "Playlist".into()
        } else {
            owner
        },
        &url,
        false,
    );
    card.kind = EntityKind::Playlist;
    Some(card)
}

pub fn parse_profile_people(bytes: &[u8]) -> Vec<Card> {
    let Ok(fields) = parse_fields(bytes) else {
        return Vec::new();
    };
    fields
        .iter()
        .filter(|f| f.num == 1 && f.wire == 2)
        .filter_map(|f| parse_profile_person(f.bytes))
        .collect()
}

/// Parses `/user-profile-view/v3/profile/{username}` protobuf.
pub fn parse_profile_view(bytes: &[u8]) -> Result<UserProfileView, SpotifyError> {
    let fields = parse_fields(bytes)?;
    let uri = proto_string(&fields, 1);
    let mut view = UserProfileView {
        username: uri.strip_prefix("spotify:user:").unwrap_or("").to_string(),
        uri,
        display_name: proto_string(&fields, 2),
        image: {
            let url = proto_string(&fields, 3);
            if url.is_empty() {
                ImageSet::default()
            } else {
                ImageSet {
                    sources: vec![ImageSource {
                        url: image_url(&url),
                        width: Some(640),
                        height: Some(640),
                    }],
                }
            }
        },
        color: first_varint(&fields, 16)
            .filter(|c| *c != 0)
            .map(|c| (c & 0xFF_FFFF) as u32),
        followers: first_varint(&fields, 4).unwrap_or(0),
        following: first_varint(&fields, 5).unwrap_or(0),
        is_following: first_varint(&fields, 6).unwrap_or(0) != 0,
        is_current_user: first_varint(&fields, 10).unwrap_or(0) != 0,
        is_verified: first_varint(&fields, 11).unwrap_or(0) != 0,
        allow_follows: first_varint(&fields, 23).unwrap_or(0) != 0,
        show_follows: first_varint(&fields, 24).unwrap_or(0) != 0,
        pronouns: proto_string(&fields, 25),
        location: proto_string(&fields, 26),
        bio: proto_string(&fields, 27),
        edit_profile_disabled: first_varint(&fields, 12).unwrap_or(0) != 0,
        edit_name_disabled: first_varint(&fields, 29).unwrap_or(0) != 0,
        edit_image_disabled: first_varint(&fields, 30).unwrap_or(0) != 0,
        ..Default::default()
    };
    for f in &fields {
        if f.wire != 2 {
            continue;
        }
        match f.num {
            7 => {
                if let Some(c) = parse_profile_person(f.bytes) {
                    view.recent_artists.push(c);
                }
            }
            8 => {
                if let Some(c) = parse_profile_playlist(f.bytes) {
                    view.public_playlists.push(c);
                }
            }
            _ => {}
        }
    }
    view.total_public_playlists = first_varint(&fields, 9)
        .unwrap_or(view.public_playlists.len() as u64)
        .max(view.public_playlists.len() as u64);
    Ok(view)
}

/// Parses the top artists of `userTopContent` (affinity, short term).
pub fn parse_top_artists(v: &Value) -> Vec<Card> {
    let Some(items) = v
        .pointer("/data/me/profile/topArtists/items")
        .and_then(Value::as_array)
    else {
        return Vec::new();
    };
    items
        .iter()
        .filter_map(|item| {
            let a = item.get("data").unwrap_or(item);
            if a.get("__typename").and_then(Value::as_str) != Some("Artist") {
                return None;
            }
            let uri = a.get("uri").and_then(Value::as_str)?.to_string();
            let title = a
                .pointer("/profile/name")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string();
            let mut art = a
                .pointer("/visuals/avatarImage")
                .map(image_set_from_sources)
                .unwrap_or_default();
            for source in &mut art.sources {
                source.url = image_url(&source.url);
            }
            Some(Card {
                uri,
                kind: EntityKind::Artist,
                title: if title.is_empty() {
                    "Unknown artist".into()
                } else {
                    title
                },
                subtitle: "Artist".into(),
                art,
                color: None,
                round: true,
                track: None,
            })
        })
        .collect()
}

/// Loads the listener's most played artists of the last month for the profile page.
pub async fn load_user_top_artists(pf: &Pathfinder, limit: u64) -> Result<Vec<Card>, SpotifyError> {
    let v = pf
        .web(
            "userTopContent",
            serde_json::json!({
                "includeTopArtists": true,
                "topArtistsInput": {
                    "offset": 0,
                    "limit": limit,
                    "sortBy": "AFFINITY",
                    "timeRange": "SHORT_TERM"
                },
                "includeTopTracks": false,
                "topTracksInput": {
                    "offset": 0,
                    "limit": 0,
                    "sortBy": "AFFINITY",
                    "timeRange": "SHORT_TERM"
                }
            }),
        )
        .await?;
    Ok(parse_top_artists(&v))
}

/// Loads a public Spotify profile (header, public playlists, followers and
/// following shelves) via spclient `/user-profile-view/v3`.
pub async fn load_user_profile(
    sp: &crate::SpClient,
    user_uri_or_name: &str,
) -> Result<UserProfileView, SpotifyError> {
    let username = user_uri_or_name
        .strip_prefix("spotify:user:")
        .unwrap_or(user_uri_or_name);
    let (view, followers, following) = tokio::join!(
        sp.profile_view_proto(username, 12, 12, 0),
        sp.profile_followers_proto(username),
        sp.profile_following_proto(username)
    );
    let mut view = parse_profile_view(&view?)?;
    if view.username.is_empty() {
        view.username = username.to_string();
    }
    if view.uri.is_empty() {
        view.uri = format!("spotify:user:{username}");
    }
    view.followers_list = followers
        .map(|b| parse_profile_people(&b))
        .unwrap_or_default();
    view.following_list = following
        .map(|b| parse_profile_people(&b))
        .unwrap_or_default();
    Ok(view)
}

pub fn parse_recent_search_item(wrapper: &Value) -> Option<RecentItem> {
    let w = wrapper.get("item").unwrap_or(wrapper);
    let mut entity = w
        .get("data")
        .filter(|d| d.get("__typename").is_some())
        .unwrap_or(w);
    for _ in 0..2 {
        let name = entity
            .get("__typename")
            .and_then(Value::as_str)
            .unwrap_or("");
        if name.ends_with("ResponseWrapper") {
            if let Some(inner) = entity.get("data").filter(|d| d.get("__typename").is_some()) {
                entity = inner;
                continue;
            }
        }
        break;
    }
    let typename = entity
        .get("__typename")
        .and_then(Value::as_str)
        .unwrap_or("");
    if typename == "NotFound" {
        return None;
    }
    let card = parse_card(entity)?;
    if card.uri.is_empty() {
        return None;
    }
    let detail = match typename {
        "Playlist" | "Album" | "Track" => card.subtitle.clone(),
        "User" => entity
            .get("username")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string(),
        "Podcast" | "Show" => entity
            .pointer("/publisher/name")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string(),
        "Audiobook" => entity
            .pointer("/authorsV2/0/name")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string(),
        "Episode" | "Chapter" => entity
            .pointer("/podcastV2/data/name")
            .or_else(|| entity.pointer("/audiobookV2/data/name"))
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string(),
        _ => String::new(),
    };
    let label = match typename {
        "Playlist" => "Playlist",
        "Track" => "Track",
        "Album" => "Album",
        "Artist" => "Artist",
        "User" => "Profile",
        "Podcast" | "Show" => "Podcast",
        "Audiobook" => "Audiobook",
        "Episode" | "Chapter" => "Episode",
        "Author" | "AuthorV2" => "Author",
        "Genre" => "Genre",
        _ => "Item",
    };
    let subtitle = if detail.is_empty() {
        label.to_string()
    } else {
        format!("{label} · {detail}")
    };
    Some(RecentItem {
        uri: card.uri,
        kind: card.kind,
        title: card.title,
        subtitle,
        art: card.art,
        color: card.color,
        added_at: String::new(),
        artists: card
            .track
            .as_ref()
            .map(|t| t.artists.clone())
            .unwrap_or_default(),
        duration_ms: card.track.as_ref().map(|t| t.duration_ms).unwrap_or(0),
    })
}

/// Loads Spotify's search history (recently clicked/searched entities) through
/// the web-player `recentSearches` query.
pub async fn load_recent_searches(pf: &Pathfinder) -> Result<Vec<RecentItem>, SpotifyError> {
    let v = pf
        .web(
            "recentSearches",
            serde_json::json!({
                "limit": 50,
                "includeAuthors": true,
                "includeEpisodeContentRatingsV2": false
            }),
        )
        .await?;
    let raw = v
        .pointer("/data/recentSearches/recentSearchesItems/items")
        .and_then(Value::as_array)
        .map(|a| a.as_slice())
        .unwrap_or(&[]);
    Ok(raw.iter().filter_map(parse_recent_search_item).collect())
}

/// Removes entities from Spotify's search history. Passing no URIs is a no-op.
pub async fn remove_recent_searches(pf: &Pathfinder, uris: &[String]) -> Result<(), SpotifyError> {
    if uris.is_empty() {
        return Ok(());
    }
    let v = pf
        .web("removeRecentSearches", serde_json::json!({ "uris": uris }))
        .await?;
    if let Some(err) = v
        .pointer("/data/removeFromRecentSearches")
        .filter(|x| x.get("__typename").and_then(Value::as_str) == Some("GenericError"))
    {
        return Err(SpotifyError::Status {
            status: 200,
            body: err
                .get("message")
                .and_then(Value::as_str)
                .unwrap_or("removeRecentSearches failed")
                .into(),
        });
    }
    Ok(())
}

/// Saves an entity to Spotify's search history (used for results opened from
/// Mystify search).
pub async fn save_recent_searches(pf: &Pathfinder, uris: &[String]) -> Result<(), SpotifyError> {
    if uris.is_empty() {
        return Ok(());
    }
    let v = pf
        .web("saveRecentSearches", serde_json::json!({ "uris": uris }))
        .await?;
    if let Some(err) = v
        .pointer("/data/saveToRecentSearches")
        .filter(|x| x.get("__typename").and_then(Value::as_str) == Some("GenericError"))
    {
        return Err(SpotifyError::Status {
            status: 200,
            body: err
                .get("message")
                .and_then(Value::as_str)
                .unwrap_or("saveRecentSearches failed")
                .into(),
        });
    }
    Ok(())
}

/// Resolves arbitrary track URIs concurrently (used for Liked Songs etc.).
pub async fn load_tracks(api: &ApiClient, uris: &[String]) -> Vec<Track> {
    fetch_tracks_concurrent(api, uris).await
}

/// Fetches only an artist's avatar images without paging their discography.
pub async fn load_artist_art(pf: &Pathfinder, uri: &str) -> Option<ImageSet> {
    let v = pf.artist_overview(uri).await.ok()?;
    let avatar = v.pointer("/data/artistUnion/visuals/avatarImage")?;
    let art = image_set_from_sources(avatar);
    (!art.sources.is_empty()).then_some(art)
}

/// Fetches only a playlist's cover artwork using a single-item metadata query.
pub async fn load_playlist_art(pf: &Pathfinder, uri: &str) -> Option<ImageSet> {
    let v = pf
        .web(
            "fetchPlaylist",
            serde_json::json!({
                "uri": gql_playlist_uri(uri),
                "offset": 0,
                "limit": 1,
                "enableWatchFeedEntrypoint": false,
                "includeEpisodeContentRatingsV2": false
            }),
        )
        .await
        .ok()?;
    let pl0 = v
        .pointer("/data/playlistV2")
        .filter(|p| p.get("__typename").and_then(|t| t.as_str()) == Some("Playlist"))?;
    let art = graphql_playlist_meta(pl0, uri).art;
    (!art.sources.is_empty()).then_some(art)
}

/// Resolves the autoplay continuation for `context_uri` after
/// `recent_track_uri`. Playlist-shaped autoplay contexts are resolved in one
/// `fetchPlaylist` query; stations fall back to per-track `getTrack` batches.
pub async fn load_autoplay(
    sp: &SpClient,
    api: &ApiClient,
    context_uri: &str,
    recent_track_uri: &str,
) -> Result<Vec<Track>, SpotifyError> {
    let ctx = sp.autoplay_context(context_uri, recent_track_uri).await?;
    let base = ctx.uri.split('?').next().unwrap_or("");
    let mut resolved: std::collections::HashMap<String, Track> = std::collections::HashMap::new();
    if base.starts_with("spotify:playlist:") {
        let pf = Pathfinder::new(api.clone());
        if let Ok((page, _)) = fetch_graphql_playlist_page(&pf, sp, api, base).await {
            for t in page.tracks {
                resolved.entry(t.uri.clone()).or_insert(t);
            }
        }
    }
    let missing: Vec<String> = ctx
        .tracks
        .iter()
        .filter(|u| !resolved.contains_key(*u))
        .cloned()
        .collect();
    if !missing.is_empty() {
        for t in load_tracks(api, &missing).await {
            resolved.insert(t.uri.clone(), t);
        }
    }
    let mut out = Vec::with_capacity(ctx.tracks.len());
    for uri in &ctx.tracks {
        if let Some(t) = resolved.remove(uri) {
            if t.playable {
                out.push(t);
            }
        }
    }
    if out.is_empty() {
        return Err(SpotifyError::Status {
            status: 200,
            body: "autoplay context had no playable tracks".into(),
        });
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn playlist_metadata_keeps_spotify_session_controls_in_both_formats() {
        let signal = "session_control_display$genre$indie";
        let attrs = json!([
            {"key": "session_control_display.displayName.indie", "value": "Go deeper into indie"},
            {"key": "session_control.selected_signals", "value": signal}
        ]);
        let graphql = json!({
            "name": "Localized playlist name",
            "attributes": attrs,
            "availableSignals": [{"name": signal}]
        });
        let spclient = json!({
            "attributes": {"name": "Localized playlist name", "formatAttributes": attrs},
            "contents": {"availableSignals": [{"identifier": signal}]}
        });
        let graphql = graphql_playlist_meta(&graphql, "spotify:playlist:example");
        let spclient = parse_playlist_page(&spclient, "spotify:playlist:example");
        assert_eq!(graphql.signals, spclient.signals);
        assert_eq!(graphql.signals[0].identifier, signal);
        assert!(graphql.signals[0].selected);
    }

    #[test]
    fn cached_playlist_pages_without_session_controls_still_load() {
        let page = PlaylistPage::default();
        let mut value = serde_json::to_value(page).unwrap();
        value.as_object_mut().unwrap().remove("signals");
        let page: PlaylistPage = serde_json::from_value(value).unwrap();
        assert!(page.signals.is_empty());
    }

    #[test]
    fn session_snapshot_requires_all_rows_from_the_beginning() {
        assert!(complete_playlist_snapshot(
            &json!({"length": 0, "contents": {"items": []}})
        ));
        assert!(complete_playlist_snapshot(
            &json!({"length": 1, "contents": {"items": [{}], "pos": 0, "truncated": false}})
        ));
        for contents in [
            json!({"items": []}),
            json!({"items": [{}], "pos": 1}),
            json!({"items": [{}], "truncated": true}),
            Value::Null,
        ] {
            assert!(!complete_playlist_snapshot(
                &json!({"length": 1, "contents": contents})
            ));
        }
    }

    #[tokio::test]
    async fn session_snapshot_keeps_controls_row_order_and_uids_together() {
        let signal = "session_control_display$genre$indie";
        let track = |id: &str| Track {
            uri: format!("spotify:track:{id}"),
            title: id.into(),
            duration_ms: 1000,
            ..Default::default()
        };
        let seed = PlaylistPage {
            tracks: vec![track("old"), track("first"), track("second")],
            ..Default::default()
        };
        let snapshot = json!({
            "length": 2, "ownerUsername": "spotify",
            "attributes": {"name": "Discover Weekly", "formatAttributes": [
                {"key": "session_control_display.displayName.indie", "value": "Go deeper into indie"},
                {"key": "session_control.selected_signals", "value": signal}
            ]},
            "contents": {"availableSignals": [{"identifier": signal}], "items": [
                {"uri": "spotify:track:second", "attributes": {"itemId": "0000000000000002"}},
                {"uri": "spotify:track:first", "attributes": {"itemId": "0000000000000001"}}
            ]}
        });
        // Every row already has metadata, so no authenticated service is needed.
        let page = load_playlist_v2_snapshot(
            &ApiClient::new(""),
            "spotify:playlist:example",
            &snapshot,
            None,
            Some(&seed),
        )
        .await
        .unwrap();
        assert_eq!(
            page.tracks
                .iter()
                .map(|t| t.title.as_str())
                .collect::<Vec<_>>(),
            ["second", "first"]
        );
        assert_eq!(page.uids, ["0000000000000002", "0000000000000001"]);
        assert_eq!(page.total_tracks, 2);
        assert_eq!(page.total_ms, 2000);
        assert!(page.signals[0].selected);
        assert_eq!(page.signals[0].identifier, signal);
    }

    #[test]
    fn best_url_only_rewrites_known_addresses() {
        let best = |url: &str| {
            ImageSet {
                sources: vec![ImageSource {
                    url: url.into(),
                    width: None,
                    height: None,
                }],
            }
            .best_url()
        };
        let hash = "2c5b24ecfa39523a75c993c4";
        for (listed, wanted) in [
            (
                "i.scdn.co/image/ab67616d0000b273",
                "i.scdn.co/image/ab67616d000082c1",
            ),
            (
                "i.scdn.co/image/ab6761610000f178",
                "i.scdn.co/image/ab6761610000e5eb",
            ),
            (
                "image-cdn-ak.spotifycdn.com/image/ab67706c0000da84",
                "image-cdn-ak.spotifycdn.com/image/ab67706c0000bebb",
            ),
            (
                "image-cdn-fa.spotifycdn.com/image/ab67706f00000002",
                "image-cdn-fa.spotifycdn.com/image/ab67706f00000004",
            ),
        ] {
            assert_eq!(
                best(&format!("https://{listed}{hash}")),
                Some(format!("https://{wanted}{hash}"))
            );
        }
        for url in [
            format!("https://example.com/image/ab67616d0000b273{hash}"),
            format!("http://i.scdn.co/image/ab67616d0000b273{hash}"),
            format!("https://i.scdn.co/image/ab6765630000ba8a{hash}"),
            format!("https://i.scdn.co/image/ab67616d0000b273{hash}00"),
            format!("https://mosaic.scdn.co/640/ab67616d0000b273{hash}"),
            "https://i.scdn.co/image/ääääääääääääääääääää".into(),
            hash.into(),
        ] {
            assert_eq!(best(&url), None, "{url}");
        }
        assert_eq!(ImageSet::default().best_url(), None);
    }

    #[test]
    fn parses_home_sections_and_cards() {
        let v = json!({
            "data": { "home": {
                "greeting": {"transformedLabel": "Good evening"},
                "homeChips": [{"id": "music-chip", "label": {"transformedLabel": "Music"}}],
                "sectionContainer": {"sections": {"items": [
                    {"data": {"__typename": "HomeGenericSectionData", "title": {"transformedLabel": "New releases"}},
                     "sectionItems": {"items": [
                        {"content": {"__typename": "AlbumResponseWrapper", "data": {
                            "__typename": "Album", "uri": "spotify:album:a1", "name": "A",
                            "artists": {"items": [{"uri": "spotify:artist:ar1", "profile": {"name": "Artist"}}]},
                            "coverArt": {"extractedColors": {"colorRaw": {"hex": "#112233"}}, "sources": [{"url": "https://img/a", "width": 300}]}
                        }}},
                        {"content": {"__typename": "PlaylistResponseWrapper", "data": {
                            "__typename": "Playlist", "uri": "spotify:playlist:p1", "name": "P", "description": "d",
                            "images": {"items": [{"extractedColors": {"colorDark": {"hex": "#445566"}}, "sources": [{"url": "https://img/p", "width": 300}]}]},
                            "ownerV2": {"data": {"__typename": "User", "name": "Spotify"}}
                        }}},
                        {"content": {"__typename": "UnknownType", "uri": "spotify:user:@:collection", "data": null}}
                     ]}}
                ]}}
            }}
        });
        let home = parse_home(&v);
        assert_eq!(home.greeting, "Good evening");
        assert_eq!(home.chips.len(), 1);
        assert_eq!(home.sections.len(), 1);
        let cards = &home.sections[0].cards;
        assert_eq!(cards.len(), 3);
        assert_eq!(cards[0].kind, EntityKind::Album);
        assert_eq!(cards[0].subtitle, "Artist");
        assert_eq!(cards[0].color, Some(0x112233));
        assert_eq!(cards[1].kind, EntityKind::Playlist);
        assert_eq!(cards[1].subtitle, "Spotify");
        assert_eq!(cards[1].art.pick(300).as_deref(), Some("https://img/p"));
        assert_eq!(cards[2].uri, COLLECTION_TRACKS_URI);
        assert_eq!(cards[2].title, "Liked Songs");
        assert_eq!(
            cards[2].art.pick(300).as_deref(),
            Some("https://misc.scdn.co/liked-songs/liked-songs-300.png")
        );
    }

    #[test]
    fn parses_home_recents_list() {
        let v = json!({
            "data": {"home": {
                "sectionContainer": {"sections": {"items": [
                    {
                        "data": {"__typename": "HomeRecentlyPlayedSectionData", "title": {"transformedLabel": "Recents"}},
                        "sectionItems": {"items": [
                            {"content": {
                                "__typename": "ListResponseWrapper",
                                "data": {
                                    "__typename": "List",
                                    "items": {"items": [
                                        {"entity": {
                                            "__typename": "EntityResponseWrapper",
                                            "_uri": "spotify:artist:a1",
                                            "data": {
                                                "__typename": "Entity",
                                                "entityTypeTrait": {"type": "ENTITY_TYPE_ARTIST"},
                                                "identityTrait": {"name": "Artist One"},
                                                "typedEntity": {"__typename": "ArtistResponseWrapper"},
                                                "uri": "spotify:artist:a1",
                                                "visualIdentityTrait": {"sources": [{"url": "https://img/artist", "width": 300}]}
                                            }
                                        }},
                                        {"entity": {
                                            "__typename": "EntityResponseWrapper",
                                            "_uri": "spotify:collection:tracks",
                                            "data": {
                                                "__typename": "Entity",
                                                "entityTypeTrait": {"type": "ENTITY_TYPE_PLAYLIST"},
                                                "identityTrait": {"name": "Liked Songs"},
                                                "typedEntity": {"__typename": "UnknownType"},
                                                "uri": "spotify:collection:tracks"
                                            }
                                        }}
                                    ]}
                                }
                            }}
                        ]}
                    }
                ]}}
            }}
        });
        let home = parse_home(&v);
        let cards = &home.sections[0].cards;
        assert_eq!(cards.len(), 2);
        assert_eq!(cards[0].kind, EntityKind::Artist);
        assert!(cards[0].round);
        assert_eq!(cards[0].subtitle, "Artist");
        assert_eq!(
            cards[0].art.pick(300).as_deref(),
            Some("https://img/artist")
        );
        assert_eq!(cards[1].uri, COLLECTION_TRACKS_URI);
        assert_eq!(cards[1].title, "Liked Songs");
    }

    #[test]
    fn parses_get_track_first_and_other_artists() {
        let v = json!({"data": {"trackUnion": {
            "uri": "spotify:track:t1", "name": "Song", "duration": {"totalMilliseconds": 1234},
            "firstArtist": {"items": [{"uri": "spotify:artist:a1", "profile": {"name": "One"}}]},
            "otherArtists": {"items": [{"uri": "spotify:artist:a2", "profile": {"name": "Two"}}]},
            "albumOfTrack": {"uri": "spotify:album:al", "name": "Album",
                "coverArt": {"extractedColors": {"colorRaw": {"hex": "#abcdef"}}, "sources": [{"url": "https://img/x", "width": 640}]}},
            "playability": {"playable": true}, "contentRating": {"label": "EXPLICIT"}
        }}});
        let t = parse_track(v.pointer("/data/trackUnion").unwrap(), "");
        assert_eq!(t.uri, "spotify:track:t1");
        assert_eq!(t.artist_names, "One, Two");
        assert_eq!(t.album.as_ref().unwrap().name, "Album");
        assert_eq!(t.duration_ms, 1234);
        assert_eq!(t.color, Some(0xabcdef));
        assert!(t.playable && t.explicit);
    }

    #[test]
    fn parses_search_groups_and_top_result() {
        let v = json!({"data": {"searchV2": {
            "topResultsV2": {"itemsV2": [
                {"item": {"__typename": "ArtistResponseWrapper", "data": {"__typename": "Artist",
                    "uri": "spotify:artist:a1", "profile": {"name": "Radiohead"},
                    "visuals": {"avatarImage": {"sources": [{"url": "https://img/av", "width": 300}]}}}}}
            ]},
            "tracksV2": {"items": [
                {"item": {"__typename": "TrackResponseWrapper", "data": {"__typename": "Track",
                    "uri": "spotify:track:t1", "name": "Creep", "duration": {"totalMilliseconds": 238640},
                    "artists": {"items": [{"profile": {"name": "Radiohead"}}]}}}}
            ]},
            "albumsV2": {"items": [{"__typename": "AlbumResponseWrapper", "data": {"__typename": "Album",
                "uri": "spotify:album:al", "name": "Pablo Honey", "artists": {"items": []},
                "coverArt": {"sources": [{"url": "https://img/al", "width": 300}]}}}]},
            "artists": {"items": []},
            "playlists": {"items": []}
        }}});
        let s = parse_search(&v, "radiohead");
        assert!(matches!(s.top, Some(TopResult::Card(_))));
        assert_eq!(s.tracks.len(), 1);
        assert_eq!(s.tracks[0].title, "Creep");
        assert_eq!(s.albums.len(), 1);
        assert_eq!(s.albums[0].title, "Pablo Honey");
    }

    #[test]
    fn parses_album_and_fills_track_art() {
        let v = json!({"data": {"albumUnion": {
            "__typename": "Album", "uri": "spotify:album:al", "name": "Album", "type": "ALBUM",
            "date": {"isoString": "1997-05-21T00:00:00Z", "precision": "DAY"},
            "artists": {"items": [{"uri": "spotify:artist:a1", "profile": {"name": "Radiohead"}}]},
            "coverArt": {"extractedColors": {"colorRaw": {"hex": "#607B8B"}}, "sources": [{"url": "https://img/cover", "width": 640}]},
            "tracksV2": {"items": [
                {"track": {"uri": "spotify:track:t1", "name": "Airbag", "duration": {"totalMilliseconds": 1000},
                    "artists": {"items": [{"profile": {"name": "Radiohead"}}]}}},
                {"track": {"uri": "spotify:track:t2", "name": "Paranoid Android", "duration": {"totalMilliseconds": 2000},
                    "artists": {"items": []}}}
            ]}
        }}});
        let a = parse_album(&v, "spotify:album:al");
        assert_eq!(a.title, "Album");
        assert_eq!(a.year, "1997");
        assert_eq!(a.release_date, "1997-05-21");
        assert_eq!(a.total_ms, 3000);
        assert_eq!(a.tracks.len(), 2);
        assert_eq!(
            a.tracks[0].art.pick(300).as_deref(),
            Some("https://img/cover")
        );
        assert_eq!(a.tracks[0].album.as_ref().unwrap().uri, "spotify:album:al");
        assert_eq!(a.tracks[1].artist_names, "Radiohead");
    }

    #[test]
    fn parses_release_dates_across_precisions_and_shapes() {
        assert_eq!(
            parse_release_date(&json!({"isoString": "2024-11-08T00:00:00Z", "precision": "DAY"})),
            "2024-11-08"
        );
        assert_eq!(
            parse_release_date(&json!({"isoString": "2024-11-01T00:00:00Z", "precision": "MONTH"})),
            "2024-11"
        );
        assert_eq!(
            parse_release_date(&json!({"isoString": "2024-01-01T00:00:00Z", "precision": "YEAR"})),
            "2024"
        );
        assert_eq!(
            parse_release_date(&json!({"year": 2023, "month": 7, "day": 4})),
            "2023-07-04"
        );
        assert_eq!(parse_release_date(&json!({"year": 2021})), "2021");
        assert_eq!(
            parse_release_date(&json!({"year": 2021, "month": 0, "day": 0})),
            "2021"
        );
        assert_eq!(parse_release_date(&json!({"year": 0})), "");

        let rel = json!({
            "uri": "spotify:album:s1",
            "name": "Track",
            "type": "SINGLE",
            "date": {"isoString": "2024-11-08T00:00:00Z", "precision": "DAY"},
        });
        assert_eq!(
            parse_album_release_card(&rel, None).unwrap().subtitle,
            "2024-11-08 · Single"
        );
        let artist = ArtistRef {
            uri: "spotify:artist:a".into(),
            name: "Artist".into(),
        };
        assert_eq!(
            parse_album_release_card(&rel, Some(&artist))
                .unwrap()
                .subtitle,
            "2024-11-08 · Artist"
        );
    }

    #[test]
    fn parses_artist_discography() {
        let rel = json!({"uri": "spotify:album:x", "name": "X", "type": "ALBUM",
            "date": {"year": 2021}, "coverArt": {"sources": [{"url": "https://img/x", "width": 300}]}});
        let v = json!({"data": {"artistUnion": {
            "uri": "spotify:artist:a1", "profile": {"name": "Artist", "biography": {"text": "<b>bio</b>"}},
            "stats": {"monthlyListeners": 42, "followers": 7},
            "visuals": {"avatarImage": {"sources": [{"url": "https://img/av", "width": 640}]}},
            "discography": {
                "topTracks": {"items": [{"track": {"uri": "spotify:track:t", "name": "T", "duration": {"totalMilliseconds": 5}, "playcount": "27489481"}}]},
                "albums": {"items": [{"releases": {"items": [rel]}}]},
                "singles": {"items": []}, "compilations": {"items": []},
                "popularReleasesAlbums": {"items": []}
            }
        }}});
        let a = parse_artist(&v, "spotify:artist:a1");
        assert_eq!(a.name, "Artist");
        assert_eq!(a.bio, "bio");
        assert_eq!(a.monthly_listeners, 42);
        assert_eq!(a.top_tracks.len(), 1);
        assert_eq!(a.top_tracks[0].artist_names, "Artist");
        assert_eq!(a.top_tracks[0].playcount, Some(27_489_481));
        assert_eq!(a.albums.len(), 1);
        assert_eq!(a.albums[0].title, "X");
    }

    #[test]
    fn parses_artist_compilations_and_features_separately() {
        let album = json!({"uri": "spotify:album:a", "name": "Studio LP", "type": "ALBUM", "date": {"year": 2023}});
        let single = json!({"uri": "spotify:album:s", "name": "Hit Single", "type": "SINGLE", "date": {"year": 2024}});
        let comp = json!({"uri": "spotify:album:c", "name": "Greatest Hits", "type": "COMPILATION", "date": {"year": 2025}});
        let feat = json!({
            "uri": "spotify:album:f",
            "name": "Collab Album",
            "type": "ALBUM",
            "date": {"year": 2024},
            "artists": {"items": [{"uri": "spotify:artist:other", "profile": {"name": "Other Artist"}}]}
        });
        let v = json!({"data": {"artistUnion": {
            "uri": "spotify:artist:a1",
            "profile": {"name": "Main Artist"},
            "discography": {
                "albums": {"totalCount": 1, "items": [{"releases": {"items": [album]}}]},
                "singles": {"totalCount": 1, "items": [{"releases": {"items": [single]}}]},
                "compilations": {"totalCount": 1, "items": [{"releases": {"items": [comp]}}]},
                "popularReleasesAlbums": {"items": []}
            },
            "relatedContent": {
                "appearsOn": {"totalCount": 1, "items": [{"releases": {"items": [feat]}}]}
            }
        }}});
        let a = parse_artist(&v, "spotify:artist:a1");
        assert_eq!(a.albums.len(), 1);
        assert_eq!(a.singles.len(), 1);
        assert_eq!(a.compilations.len(), 1);
        assert_eq!(a.compilations[0].title, "Greatest Hits");
        assert_eq!(a.appears_on.len(), 1);
        assert_eq!(a.appears_on[0].title, "Collab Album");
        assert_eq!(a.appears_on[0].subtitle, "2024 · Other Artist");
    }

    #[test]
    fn parses_artist_about_fields_and_decodes_entities() {
        let v = json!({"data": {"artistUnion": {
            "uri": "spotify:artist:a1",
            "profile": {
                "name": "Slowboy",
                "biography": {"text": "He said &#34;Phunk&#34; &amp; <a href=\"spotify:artist:a2\">friend</a>.", "type": "AUTOBIOGRAPHY"},
                "externalLinks": {"items": [{"name": "INSTAGRAM", "url": "https://instagram.com/x"}]}
            },
            "stats": {"monthlyListeners": 100, "followers": 20,
                "topCities": {"items": [{"city": "Berlin", "country": "DE", "numberOfListeners": 5}]}},
            "visuals": {"gallery": {"items": [{"sources": [{"url": "https://img/g1", "width": 640}]}]}},
            "onPlatformReputationTrait": {"verification": {"isRegistered": true, "isVerified": true}},
            "relatedContent": {"featuringV2": {"items": [{"data": {"__typename": "Playlist", "name": "This Is Slowboy"}}]}},
            "discography": {
                "albums": {"totalCount": 1, "items": []},
                "singles": {"totalCount": 166, "items": []},
                "compilations": {"totalCount": 0, "items": []},
                "popularReleasesAlbums": {"items": [{"date": {"year": 2022}}]}
            }
        }}});
        let a = parse_artist(&v, "spotify:artist:a1");
        assert!(a.verified && a.is_registered);
        assert_eq!(a.bio, "He said \"Phunk\" & friend.");
        assert_eq!(
            a.bio_html,
            "He said &#34;Phunk&#34; &amp; <a href=\"spotify:artist:a2\">friend</a>."
        );
        assert_eq!(a.bio_type, "AUTOBIOGRAPHY");
        assert_eq!(a.external_links[0].name, "INSTAGRAM");
        assert_eq!(a.top_cities[0].city, "Berlin");
        assert_eq!(a.top_cities[0].listeners, 5);
        assert_eq!(a.gallery.len(), 1);
        assert_eq!(a.release_count, 167);
        assert_eq!(a.early_year, Some(2022));
        assert_eq!(a.editorial_playlists, vec!["This Is Slowboy"]);
    }

    #[test]
    fn decodes_numeric_and_named_html_entities() {
        assert_eq!(
            decode_entities("&#34;Baile Bass&#34; &amp; &#39;x&#39; &#x27;y&#x27;"),
            "\"Baile Bass\" & 'x' 'y'"
        );
        assert_eq!(strip_html("<b>A</b> &amp; B &#34;C&#34;"), "A & B \"C\"");
    }

    #[test]
    fn a_playlist_owner_is_named_like_a_person() {
        let owner = |v: Value| library_owner(Some(&v), Some("me"));
        let login = "31abcdefghijklmnopqrstuvw0xy";
        assert_eq!(owner(json!({"username": login, "name": "Anna"})), "Anna");
        // Without a name the username is all there is.
        assert_eq!(owner(json!({"username": login, "name": " "})), login);
        assert_eq!(owner(json!({"username": login})), login);
        assert_eq!(owner(json!({"username": "ME", "name": "Mira"})), "You");
        assert_eq!(owner(json!({"username": login, "name": "You"})), login);
        // Somebody else may be called like the login of the viewer.
        assert_eq!(owner(json!({"username": login, "name": "me"})), "me");
        assert_eq!(
            owner(json!({"username": "spotify", "name": "Spotify"})),
            "Spotify"
        );
        assert_eq!(owner(json!({"name": "Spotify"})), "Spotify");
        assert_eq!(library_owner(None, Some("")), "");
    }

    #[test]
    fn parses_playlist_summary_with_picture_size() {
        let v = json!({
            "attributes": {"name": "Top", "description": "desc", "pictureSize": [
                {"targetName": "small", "url": "https://img/s"},
                {"targetName": "default", "url": "https://img/d"},
                {"targetName": "large", "url": "https://img/l"}
            ]},
            "length": 50, "ownerUsername": "spotify"
        });
        let s = parse_playlist_summary(&v, "spotify:playlist:p");
        assert_eq!(s.title, "Top");
        assert_eq!(s.owner, "Spotify");
        assert_eq!(s.length, 50);
        assert_eq!(s.art.pick(300).as_deref(), Some("https://img/d"));
        assert_eq!(s.art.pick(640).as_deref(), Some("https://img/l"));
    }

    #[test]
    fn playlist_v2_identifies_discover_weekly_by_format() {
        let mut v = json!({
            "attributes": {
                "name": "Découvertes de la semaine",
                "format": "discover-weekly"
            },
            "ownerUsername": "spotify"
        });
        let page = parse_playlist_page(&v, "spotify:playlist:weekly");
        assert_eq!(page.format, "discover-weekly");
        assert!(page.is_discover_weekly());

        v["attributes"]["name"] = json!("Discover Weekly");
        v["attributes"]["format"] = json!("daily-mix");
        assert!(!parse_playlist_page(&v, "spotify:playlist:other").is_discover_weekly());
        v["attributes"].as_object_mut().unwrap().remove("format");
        let page = parse_playlist_page(&v, "spotify:playlist:other");
        assert!(page.format.is_empty());
        assert!(!page.is_discover_weekly());
    }

    #[test]
    fn graphql_identifies_discover_weekly_by_format() {
        let mut v = json!({
            "name": "Dein Mix der Woche",
            "format": "discover-weekly",
            "ownerV2": {"data": {"username": "spotify", "name": "Spotify"}}
        });
        let page = graphql_playlist_meta(&v, "spotify:playlist:weekly");
        assert_eq!(page.format, "discover-weekly");
        assert!(page.is_discover_weekly());

        v["name"] = json!("Discover Weekly");
        v["format"] = json!("daily-mix");
        assert!(!graphql_playlist_meta(&v, "spotify:playlist:other").is_discover_weekly());
        v.as_object_mut().unwrap().remove("format");
        let page = graphql_playlist_meta(&v, "spotify:playlist:other");
        assert!(page.format.is_empty());
        assert!(!page.is_discover_weekly());
    }

    #[test]
    fn cached_playlist_without_format_still_loads() {
        let page = PlaylistPage {
            title: "Discover Weekly".into(),
            ..Default::default()
        };
        let mut cached = serde_json::to_value(page).unwrap();
        cached.as_object_mut().unwrap().remove("format");
        let restored: PlaylistPage = serde_json::from_value(cached).unwrap();
        assert!(restored.format.is_empty());
        assert!(!restored.is_discover_weekly());
    }

    #[test]
    fn like_playlist_uri_mapping_and_liked_songs_shape() {
        assert_eq!(
            playlist_id_from_uri(COLLECTION_TRACKS_URI),
            LIKED_SONGS_PLAYLIST_ID
        );
        assert_eq!(
            playlist_id_from_uri(LIKED_SONGS_URI),
            LIKED_SONGS_PLAYLIST_ID
        );
        assert_eq!(playlist_id_from_uri("spotify:playlist:abc"), "abc");
        assert_eq!(playlist_id_from_uri("abc"), "abc");
        let v = json!({
            "length": 103,
            "ownerUsername": "viewer",
            "attributes": {
                "name": "Liked Songs",
                "format": "liked-songs",
                "pictureSize": [
                    {"targetName": "default", "url": "https://misc.scdn.co/liked-songs/liked-songs-300.png"},
                    {"targetName": "xlarge", "url": "https://misc.scdn.co/liked-songs/liked-songs-640.png"}
                ]
            },
            "contents": {"pos": 0, "truncated": false, "items": [{"uri": "spotify:track:t1"}]}
        });
        let s = parse_playlist_summary(&v, LIKED_SONGS_URI);
        assert_eq!(s.title, "Liked Songs");
        assert_eq!(s.owner, "viewer");
        assert_eq!(s.length, 103);
        assert_eq!(s.art.sources.len(), 2);
        assert_eq!(
            s.art.pick(640).as_deref(),
            Some("https://misc.scdn.co/liked-songs/liked-songs-640.png")
        );
    }

    #[test]
    fn decodes_playlist_v2_item_ids_to_connect_hex_uids() {
        assert_eq!(
            decode_playlist_v2_uid("hAzGW47ZsV6iMg==").as_deref(),
            Some("840cc65b8ed9b15ea232")
        );
        assert_eq!(
            decode_playlist_v2_uid("840CC65B8ED9B15EA232").as_deref(),
            Some("840cc65b8ed9b15ea232")
        );
        assert_eq!(decode_playlist_v2_uid(""), None);
    }

    #[test]
    fn extract_playlist_v2_uids_handles_base64_hex_and_duplicates() {
        let v = json!({
            "contents": {
                "items": [
                    { "uri": "spotify:track:a", "attributes": { "itemId": "hAzGW47ZsV6iMg==" } },
                    { "uri": "spotify:track:a", "attributes": { "item_id": "1122334455667788" } },
                    { "uri": "spotify:track:b", "uid": "AABBCCDDEEFF0011" },
                    { "uri": "spotify:track:c", "attributes": { "itemId": "" } },
                    { "uri": "spotify:track:d" }
                ]
            }
        });
        let mut map = extract_playlist_v2_uids(&v);
        let a = map.get_mut("spotify:track:a").unwrap();
        assert_eq!(a.pop_front().as_deref(), Some("840cc65b8ed9b15ea232"));
        assert_eq!(a.pop_front().as_deref(), Some("1122334455667788"));
        assert!(a.is_empty());
        assert_eq!(
            map.get_mut("spotify:track:b")
                .unwrap()
                .pop_front()
                .as_deref(),
            Some("aabbccddeeff0011")
        );
        assert!(!map.contains_key("spotify:track:c"));
        assert!(!map.contains_key("spotify:track:d"));
    }

    #[test]
    fn parses_graphql_playlist_page_with_uids_and_track_duration() {
        let v = json!({"data": {"playlistV2": {
            "__typename": "Playlist",
            "name": "Mix",
            "description": "<b>desc</b>",
            "ownerV2": {"data": {"username": "viewer", "name": "Viewer"}},
            "images": {"items": [{"sources": [
                {"url": "https://img/640", "width": 640, "height": 640}
            ]}]},
            "content": {
                "totalCount": 3,
                "items": [
                    {"uid": "uid-a", "addedAt": {"isoString": "2026-01-02T03:04:05Z"},
                     "itemV2": {"__typename": "TrackResponseWrapper", "data": {
                        "__typename": "Track", "uri": "spotify:track:a", "name": "A",
                        "trackDuration": {"totalMilliseconds": 1000},
                        "artists": {"items": [{"profile": {"name": "Art"}, "uri": "spotify:artist:1"}]},
                        "albumOfTrack": {"uri": "spotify:album:al", "name": "Album",
                            "coverArt": {"sources": [{"url": "https://img/a", "width": 300}]}},
                        "playability": {"playable": true}, "contentRating": {"label": "EXPLICIT"},
                        "trackNumber": 1, "discNumber": 1
                    }}},
                    {"uid": "uid-ep", "itemV2": {"__typename": "EpisodeResponseWrapper", "data": {
                        "__typename": "Episode", "uri": "spotify:episode:e", "name": "Ep"
                    }}},
                    {"uid": "uid-b", "itemV2": {"__typename": "TrackResponseWrapper", "data": {
                        "__typename": "Track", "uri": "spotify:track:b", "name": "B",
                        "trackDuration": {"totalMilliseconds": 2000},
                        "artists": {"items": []},
                        "albumOfTrack": {"uri": "spotify:album:al", "name": "Album"},
                        "playability": {"playable": false}
                    }}}
                ]
            }
        }}});
        let pl = v.pointer("/data/playlistV2").unwrap();
        let mut page = graphql_playlist_meta(pl, "spotify:playlist:p");
        assert_eq!(page.title, "Mix");
        assert_eq!(page.description, "desc");
        assert_eq!(
            (page.owner.as_str(), page.owner_id.as_str()),
            ("Viewer", "viewer")
        );
        let mut own = page.clone();
        normalize_playlist_owner(&mut own, Some("VIEWER"));
        assert_eq!(own.owner, "You");
        normalize_playlist_owner(&mut page, Some("somebody"));
        assert_eq!(page.owner, "Viewer");
        assert_eq!(page.total_tracks, 3);
        assert_eq!(page.art.sources.len(), 1);
        let raw = parse_graphql_playlist_page(pl, &mut page);
        assert_eq!(raw, 3);
        // Episode entries are skipped; track uids stay aligned with tracks.
        assert_eq!(page.tracks.len(), 2);
        assert_eq!(page.uids, vec!["uid-a", "uid-b"]);
        assert_eq!(page.tracks[0].uri, "spotify:track:a");
        assert_eq!(page.tracks[0].duration_ms, 1000);
        assert_eq!(page.tracks[0].added_at, "2026-01-02T03:04:05Z");
        assert!(page.tracks[0].explicit);
        assert_eq!(page.tracks[1].duration_ms, 2000);
        assert!(page.tracks[1].added_at.is_empty());
        assert!(!page.tracks[1].playable);
    }

    #[test]
    fn parses_library_tracks_playability_flags_and_reasons() {
        let v = json!({
            "items": [
                {
                    "addedAt": {"isoString": "2026-01-01T00:00:00Z"},
                    "track": {
                        "_uri": "spotify:track:ok",
                        "data": {
                            "__typename": "Track",
                            "uri": "spotify:track:ok",
                            "name": "Available",
                            "playability": {"playable": true, "reason": "PLAYABLE"}
                        }
                    }
                },
                {
                    "track": {
                        "_uri": "spotify:track:gone",
                        "data": {
                            "__typename": "Track",
                            "uri": "spotify:track:gone",
                            "name": "Removed",
                            "playability": {"playable": false, "reason": "UNPLAYABLE"}
                        }
                    }
                },
                {
                    "track": {
                        "_uri": "spotify:track:reason_only",
                        "data": {
                            "__typename": "Track",
                            "uri": "spotify:track:reason_only",
                            "name": "Region locked",
                            "playability": {"reason": "MARKET_RESTRICTED"}
                        }
                    }
                }
            ]
        });
        let mut tracks = Vec::new();
        assert_eq!(parse_graphql_library_tracks_page(&v, &mut tracks), 3);
        assert!(tracks[0].playable);
        assert!(!tracks[1].playable);
        assert!(!tracks[2].playable);
    }

    #[test]
    fn parses_library_v3_items() {
        let v = json!({"data": {"me": {"libraryV3": {
            "totalCount": 8,
            "items": [
                {"pinned": true, "addedAt": null, "item": {"__typename": "LibraryPseudoPlaylistResponseWrapper",
                    "_uri": "spotify:collection:tracks", "data": {
                        "__typename": "PseudoPlaylist", "name": "Liked Songs", "count": 103,
                        "uri": "spotify:collection:tracks",
                        "image": {"sources": [{"url": "https://liked/300", "width": 300}]}}}},
                {"pinned": false, "addedAt": {"isoString": "2026-03-01T10:00:00Z"},
                    "playedAt": {"isoString": "2026-12-22T19:00:00Z"},
                    "item": {"__typename": "PlaylistResponseWrapper",
                    "_uri": "spotify:playlist:p1", "data": {
                        "__typename": "Playlist", "name": "My list",
                        "ownerV2": {"data": {"username": "viewer"}},
                        "images": {"items": [{"sources": [{"url": "https://p/300", "width": 300}]}]}}}},
                {"pinned": false, "item": {"__typename": "PlaylistResponseWrapper",
                    "_uri": "spotify:playlist:bad", "data": {"__typename": "NotFound"}}},
                {"pinned": false, "item": {"__typename": "ArtistResponseWrapper",
                    "_uri": "spotify:artist:ar", "data": {
                        "__typename": "Artist", "profile": {"name": "Artist"},
                        "uri": "spotify:artist:ar",
                        "visuals": {"avatarImage": {"sources": [{"url": "https://ar/160", "width": 160}]}}}}},
                {"pinned": false, "item": {"__typename": "AlbumResponseWrapper",
                    "_uri": "spotify:album:al", "data": {
                        "__typename": "Album", "name": "Record",
                        "artists": {"items": [{"profile": {"name": "A1"}, "uri": "spotify:artist:1"}]},
                        "coverArt": {"sources": [{"url": "https://al/300", "width": 300}]}}}},
                {"pinned": false, "item": {"__typename": "LibraryFolderResponseWrapper",
                    "_uri": "spotify:user:viewer:folder:abc123", "data": {
                        "__typename": "Folder", "name": "Folder", "playlistCount": 2}}},
                {"pinned": false, "item": {"__typename": "PodcastResponseWrapper",
                    "_uri": "spotify:show:s1", "data": {
                        "__typename": "Podcast", "name": "Show", "publisher": {"name": "Pub"}}}},
                {"pinned": false, "item": {"__typename": "AudiobookResponseWrapper",
                    "_uri": "spotify:show:b1", "data": {
                        "__typename": "Audiobook", "name": "Book", "authorsV2": [{"name": "Author"}]}}}
            ]
        }}}});
        let lib = parse_library_v3_page(&v, Some("viewer"));
        assert_eq!(lib.total_count, 8);
        assert_eq!(lib.items.len(), 7);
        assert_eq!(
            (
                lib.items[0].added_at.as_str(),
                lib.items[0].played_at.as_str()
            ),
            ("", "")
        );
        assert_eq!(lib.items[1].added_at, "2026-03-01T10:00:00Z");
        assert_eq!(lib.items[1].played_at, "2026-12-22T19:00:00Z");
        assert_eq!(
            (lib.items[5].kind, lib.items[5].subtitle.as_str()),
            (LibraryKind::Show, "Pub")
        );
        assert_eq!(
            (lib.items[6].kind, lib.items[6].subtitle.as_str()),
            (LibraryKind::Audiobook, "Author")
        );
        assert_eq!(lib.items[0].kind, LibraryKind::LikedSongs);
        assert_eq!(lib.items[0].count, Some(103));
        assert!(lib.items[0].pinned);
        assert_eq!(lib.items[1].kind, LibraryKind::Playlist);
        assert_eq!(lib.items[1].subtitle, "You");
        assert_eq!(lib.items[2].kind, LibraryKind::Artist);
        assert_eq!(lib.items[2].name, "Artist");
        assert_eq!(lib.items[3].kind, LibraryKind::Album);
        assert_eq!(lib.items[3].subtitle, "A1");
        assert_eq!(lib.items[4].kind, LibraryKind::Folder);
        assert_eq!(lib.items[4].count, Some(2));
    }

    #[test]
    fn search_pages_append_without_duplicates() {
        let playlist = |id: &str| json!({"data": {"__typename": "Playlist", "uri": format!("spotify:playlist:{id}"), "name": id}});
        let first = json!({"data": {"searchV2": {
            "playlists": {"totalCount": 5, "items": [playlist("a"), playlist("b")]},
            "users": {"totalCount": 0, "items": []}
        }}});
        let mut s = parse_search(&first, "q");
        assert_eq!(s.playlists.len(), 2);
        assert_eq!(s.next.get(&SearchGroup::Playlists), Some(&0));
        assert_eq!(s.next.get(&SearchGroup::Profiles), None);

        let page = |ids: &[&str], next: Value| {
            let items: Vec<Value> = ids.iter().map(|id| playlist(id)).collect();
            parse_search(
                &json!({"data": {"searchV2": {"playlists": {
                    "totalCount": 5, "items": items, "pagingInfo": {"nextOffset": next}
                }}}}),
                "q",
            )
        };
        s.extend(SearchGroup::Playlists, page(&["b", "a", "c"], json!(3)));
        assert_eq!(s.next.get(&SearchGroup::Playlists), Some(&3));
        s.extend(SearchGroup::Playlists, page(&["c", "d"], Value::Null));
        let titles: Vec<&str> = s.playlists.iter().map(|c| c.title.as_str()).collect();
        assert_eq!(titles, ["a", "b", "c", "d"]);
        assert!(s.next.is_empty());
    }

    #[test]
    fn skips_video_tracks_in_search() {
        let v = json!({"data": {"searchV2": {
            "topResultsV2": {"itemsV2": [{"item": {"data": {
                "__typename": "Track", "uri": "spotify:track:v", "name": "Clip",
                "trackMediaType": "VIDEO"
            }}}]},
            "tracksV2": {"items": [
                {"item": {"data": {
                    "__typename": "Track", "uri": "spotify:track:v", "name": "Clip",
                    "trackMediaType": "VIDEO"
                }}},
                {"item": {"data": {
                    "__typename": "Track", "uri": "spotify:track:a", "name": "Song",
                    "trackMediaType": "AUDIO"
                }}}
            ]}
        }}});
        let s = parse_search(&v, "q");
        assert!(s.top.is_none());
        assert_eq!(s.tracks.len(), 1);
        assert_eq!(s.tracks[0].uri, "spotify:track:a");
    }

    #[test]
    fn parses_search_filters_and_recent_searches() {
        let v = json!({"data": {"searchV2": {
            "tracksV2": {"items": [{"item": {"data": {
                "__typename": "Track", "uri": "spotify:track:t1", "name": "Song",
                "artists": {"items": [{"uri": "spotify:artist:a1", "profile": {"name": "Artist"}}]},
                "albumOfTrack": {"uri": "spotify:album:al1", "name": "Album"},
                "duration": {"totalMilliseconds": 1000}
            }}}]},
            "users": {"items": [{"__typename": "UserResponseWrapper", "data": {
                "__typename": "User", "uri": "spotify:user:bob", "displayName": "Bob",
                "username": "bob", "avatar": {"sources": [{"url": "https://img/u", "width": 64}]}
            }}]},
            "podcasts": {"items": [{"__typename": "PodcastResponseWrapper", "data": {
                "__typename": "Podcast", "uri": "spotify:show:s1", "name": "Show",
                "publisher": {"name": "Pub"},
                "coverArt": {"sources": [{"url": "https://img/s", "width": 300}]}
            }}]},
            "audiobooks": {"items": [{"data": {
                "__typename": "Audiobook", "uri": "spotify:show:b1", "name": "Book",
                "authorsV2": [{"name": "Author"}]
            }}]},
            "episodes": {"items": [{"data": {
                "__typename": "Episode", "uri": "spotify:episode:e1", "name": "Ep",
                "podcastV2": {"data": {"name": "Show"}}
            }}]},
            "authors": {"items": [{"__typename": "AuthorResponseWrapper", "data": {
                "__typename": "AuthorV2", "uri": "spotify:author:au1", "name": "Writer",
                "visualIdentity": {"squareCoverImage": {"image": {"data": {
                    "sources": [{"url": "https://img/au", "width": 64}]
                }}}}
            }}]}
        }}});
        let s = parse_search(&v, "q");
        assert_eq!(s.tracks.len(), 1);
        assert_eq!(s.profiles.len(), 1);
        assert!(s.profiles[0].round);
        assert_eq!(s.profiles[0].subtitle, "Profile · bob");
        assert_eq!(s.podcasts.len(), 1);
        assert_eq!(s.podcasts[0].subtitle, "Pub");
        assert_eq!(s.audiobooks.len(), 1);
        assert_eq!(s.audiobooks[0].subtitle, "Author");
        assert_eq!(s.episodes.len(), 1);
        assert_eq!(s.episodes[0].subtitle, "Show");
        assert_eq!(s.authors.len(), 1);
        assert_eq!(s.authors[0].art.sources[0].url, "https://img/au");

        let recent = parse_recent_search_item(&json!({
            "__typename": "Track", "data": {
                "__typename": "Track", "uri": "spotify:track:t1", "name": "Song",
                "artists": {"items": [{"uri": "spotify:artist:a1", "profile": {"name": "Artist"}}]},
                "albumOfTrack": {"uri": "spotify:album:al1", "name": "Album",
                    "coverArt": {"sources": [{"url": "https://img/t", "width": 300}]}},
                "duration": {"totalMilliseconds": 1000}
            }
        }))
        .unwrap();
        assert_eq!(recent.kind, EntityKind::Track);
        assert_eq!(recent.subtitle, "Track · Artist");
        assert_eq!(recent.art.sources[0].url, "https://img/t");
        assert!(parse_recent_search_item(&json!({"data": {"__typename": "NotFound"}})).is_none());
    }

    #[test]
    fn parses_profile_view_and_people() {
        use crate::proto::{field_bytes, field_string, field_varint};
        let mut playlist = Vec::new();
        field_string(&mut playlist, 1, "spotify:playlist:p1");
        field_string(&mut playlist, 2, "Mix");
        field_string(&mut playlist, 3, "spotify:mosaic:aa:bb:cc:dd");
        field_string(&mut playlist, 5, "Owner");
        let mut main = Vec::new();
        field_string(&mut main, 1, "spotify:user:bob");
        field_string(&mut main, 2, "Bob");
        field_string(&mut main, 3, "https://img/u");
        field_varint(&mut main, 4, 12);
        field_varint(&mut main, 5, 7);
        field_varint(&mut main, 6, 1);
        field_bytes(&mut main, 8, &playlist);
        field_varint(&mut main, 9, 3);
        field_varint(&mut main, 11, 1);
        field_varint(&mut main, 23, 1);
        field_string(&mut main, 25, "he/him");
        field_string(&mut main, 26, "PL");
        field_string(&mut main, 27, "bio");
        let view = parse_profile_view(&main).unwrap();
        assert_eq!(view.username, "bob");
        assert_eq!(view.display_name, "Bob");
        assert_eq!(view.followers, 12);
        assert_eq!(view.following, 7);
        assert!(view.is_following);
        assert!(view.is_verified);
        assert_eq!(view.public_playlists.len(), 1);
        assert_eq!(
            view.public_playlists[0].art.sources[0].url,
            "https://mosaic.scdn.co/300/aabbccdd"
        );
        assert_eq!(view.public_playlists[0].subtitle, "Owner");
        assert_eq!(view.total_public_playlists, 3);
        assert_eq!(view.pronouns, "he/him");
        assert_eq!(view.bio, "bio");
        assert_eq!(view.image.sources[0].url, "https://img/u");

        let mut person = Vec::new();
        field_string(&mut person, 1, "spotify:artist:a1");
        field_string(&mut person, 2, "Artist");
        field_string(&mut person, 3, "https://img/a");
        let mut people = Vec::new();
        field_bytes(&mut people, 1, &person);
        let cards = parse_profile_people(&people);
        assert_eq!(cards.len(), 1);
        assert_eq!(cards[0].kind, EntityKind::Artist);
        assert!(cards[0].round);
        assert_eq!(
            image_url("spotify:image:abc"),
            "https://i.scdn.co/image/abc"
        );
        assert_eq!(
            image_url("spotify:mosaic:aa:bb:cc"),
            "https://mosaic.scdn.co/300/aabbcc"
        );
        assert_eq!(image_url("https://img/x"), "https://img/x");
    }

    #[test]
    fn parses_top_artists_from_profile_query() {
        let v = serde_json::json!({
            "data": {"me": {"profile": {"topArtists": {"items": [
                {"data": {
                    "__typename": "Artist",
                    "uri": "spotify:artist:a1",
                    "profile": {"name": "One"},
                    "visuals": {"avatarImage": {"sources": [
                        {"url": "spotify:image:abc", "width": 300, "height": 300}
                    ]}}
                }},
                {"data": {"__typename": "Track"}}
            ]}}}}
        });
        let cards = parse_top_artists(&v);
        assert_eq!(cards.len(), 1);
        assert_eq!(cards[0].uri, "spotify:artist:a1");
        assert_eq!(cards[0].title, "One");
        assert_eq!(cards[0].kind, EntityKind::Artist);
        assert!(cards[0].round);
        assert_eq!(cards[0].art.sources[0].url, "https://i.scdn.co/image/abc");
    }

    #[test]
    fn converts_iso_from_ms_and_liked_local_episodes() {
        assert_eq!(iso_from_ms(0), "1970-01-01T00:00:00Z");
        assert_eq!(iso_from_ms(1_700_000_000_000), "2023-11-14T22:13:20Z");
        let v = serde_json::json!({
            "contents": {
                "items": [
                    { "uri": "spotify:track:abc", "attributes": { "timestamp": "1700000000000" } },
                    { "uri": "spotify:episode:ep1", "attributes": { "timestamp": "1700000000000" } }
                ]
            }
        });
        let entries = extract_liked_episode_entries(&v);
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].0, "spotify:episode:ep1");
        assert_eq!(entries[0].1, "2023-11-14T22:13:20Z");
        let ep = crate::podcast::Episode {
            uri: "spotify:episode:ep1".into(),
            name: "Imported Song".into(),
            show_name: "Local Files".into(),
            publisher: "h0id_".into(),
            duration_ms: 123_000,
            playable: true,
            ..Default::default()
        };
        let track = episode_to_liked_track(&ep, entries[0].1.clone());
        assert_eq!(track.artist_names, "h0id_");
        assert_eq!(
            track.album.as_ref().map(|a| a.name.as_str()),
            Some("Local Files")
        );
        assert_eq!(track.added_at, "2023-11-14T22:13:20Z");
    }

    #[test]
    fn parses_local_tracks_in_graphql_playlist_page() {
        let pl = serde_json::json!({
            "content": {
                "items": [
                    {
                        "uid": "u1",
                        "addedAt": { "isoString": "2026-01-01T00:00:00Z" },
                        "itemV2": {
                            "__typename": "TrackResponseWrapper",
                            "data": {
                                "__typename": "Track",
                                "uri": "spotify:track:t1",
                                "name": "Cloud Song",
                                "trackDuration": { "totalMilliseconds": 180000 },
                                "artists": { "items": [{ "uri": "spotify:artist:a1", "profile": { "name": "Artist" } }] },
                                "albumOfTrack": { "uri": "spotify:album:al1", "name": "Album", "coverArt": { "sources": [] } }
                            }
                        }
                    },
                    {
                        "uid": "u2",
                        "addedAt": { "isoString": "2026-01-02T00:00:00Z" },
                        "itemV2": {
                            "__typename": "LocalTrackResponseWrapper",
                            "data": {
                                "__typename": "LocalTrack",
                                "uri": "spotify:local:Daft+Punk:RAM:Instant+Crush:337",
                                "name": "Instant Crush",
                                "artistName": "Daft Punk",
                                "albumName": "RAM",
                                "localTrackDuration": { "totalMilliseconds": 337000 }
                            }
                        }
                    },
                    {
                        "uid": "u3",
                        "addedAt": { "isoString": "2026-01-03T00:00:00Z" },
                        "itemV2": {
                            "__typename": "LocalTrackResponseWrapper",
                            "_uri": "spotify:local:Boards+of+Canada:Geogaddi:Roygbiv:150",
                            "data": {
                                "__typename": "LocalTrack"
                            }
                        }
                    }
                ]
            }
        });
        let mut page = PlaylistPage {
            uri: "spotify:playlist:p1".into(),
            ..Default::default()
        };
        let count = parse_graphql_playlist_page(&pl, &mut page);
        assert_eq!(count, 3);
        assert_eq!(page.uids, vec!["u1", "u2", "u3"]);
        assert_eq!(page.tracks.len(), 3);
        assert_eq!(page.tracks[0].uri, "spotify:track:t1");
        assert_eq!(
            page.tracks[1].uri,
            "spotify:local:Daft+Punk:RAM:Instant+Crush:337"
        );
        assert_eq!(page.tracks[1].title, "Instant Crush");
        assert_eq!(page.tracks[1].artist_names, "Daft Punk");
        assert_eq!(
            page.tracks[1].album.as_ref().map(|a| a.name.as_str()),
            Some("RAM")
        );
        assert_eq!(page.tracks[1].duration_ms, 337_000);
        assert_eq!(page.tracks[1].added_at, "2026-01-02T00:00:00Z");
        assert_eq!(
            page.tracks[2].uri,
            "spotify:local:Boards+of+Canada:Geogaddi:Roygbiv:150"
        );
        assert_eq!(page.tracks[2].title, "Roygbiv");
        assert_eq!(page.tracks[2].artist_names, "Boards of Canada");
        assert_eq!(
            page.tracks[2].album.as_ref().map(|a| a.name.as_str()),
            Some("Geogaddi")
        );
        assert_eq!(page.tracks[2].duration_ms, 150_000);
        assert_eq!(page.tracks[2].added_at, "2026-01-03T00:00:00Z");
    }

    #[test]
    fn parse_hex_color_handles_multibyte_utf8_without_panicking() {
        assert_eq!(parse_hex_color("#12345”"), None);
        assert_eq!(parse_hex_color("#”1234"), None);
        assert_eq!(parse_hex_color("#€"), None);
        assert_eq!(parse_hex_color("#ff00aa”"), Some(0xff00aa));
        assert_eq!(parse_hex_color("#abc"), Some(0xaabbcc));
        assert_eq!(parse_hex_color("#1a2b3c"), Some(0x1a2b3c));
    }
}
