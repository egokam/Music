//! Friend Activity feed client using Spotify's live `/listening-activity/v1/feed`
//! endpoint with fallback to the legacy `/presence-view/v1/buddylist` endpoint.

use crate::catalog::{load_tracks, parse_profile_view};
use crate::client::ApiClient;
use crate::error::SpotifyError;
use crate::spclient::SpClient;
use serde_json::{json, Value};
use std::collections::{BTreeSet, HashMap};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

pub const LISTENING_ACTIVITY_URL: &str =
    "https://spclient.wg.spotify.com/listening-activity/v1/feed";
pub const BUDDYLIST_URL: &str = "https://spclient.wg.spotify.com/presence-view/v1/buddylist";
const LISTENING_ACTIVITY_LIMIT: u32 = 50;
const LISTENING_NOW_MS: u64 = 5 * 60 * 1000;
const PROFILE_TTL: Duration = Duration::from_secs(30 * 60);
const PLAYLIST_TTL: Duration = Duration::from_secs(30 * 60);
const TRACK_TTL: Duration = Duration::from_secs(60 * 60);
const NEGATIVE_TTL: Duration = Duration::from_secs(5 * 60);
const CACHE_MAX_ENTRIES: usize = 256;

/// Returns true for both global (`spotify:collection:*`) and user-scoped
/// (`spotify:user:<id>:collection`) Liked Songs context URIs.
pub fn is_collection_uri(uri: &str) -> bool {
    uri.starts_with("spotify:collection:")
        || (uri.starts_with("spotify:user:") && uri.ends_with(":collection"))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FriendContextKind {
    Playlist,
    Album,
    Artist,
    Other,
}

impl FriendContextKind {
    pub fn from_uri(uri: &str) -> Self {
        if uri.starts_with("spotify:playlist:") || is_collection_uri(uri) {
            Self::Playlist
        } else if uri.starts_with("spotify:album:") {
            Self::Album
        } else if uri.starts_with("spotify:artist:") {
            Self::Artist
        } else {
            Self::Other
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct FriendUser {
    pub uri: String,
    pub name: String,
    pub image_url: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct FriendTrack {
    pub uri: String,
    pub name: String,
    pub artist_name: String,
    pub artist_uri: String,
    pub album_name: String,
    pub album_uri: String,
    pub image_url: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FriendContext {
    pub uri: String,
    pub name: String,
    pub kind: FriendContextKind,
}

impl Default for FriendContext {
    fn default() -> Self {
        Self {
            uri: String::new(),
            name: String::new(),
            kind: FriendContextKind::Other,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FriendActivity {
    pub timestamp: u64,
    pub playing: bool,
    pub user: FriendUser,
    pub track: FriendTrack,
    pub context: FriendContext,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LiveActivity {
    pub user_uri: String,
    pub track_uri: String,
    pub context_uri: String,
    pub playing: bool,
    pub timestamp_ms: u64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct CachedFriendTrack {
    uri: String,
    title: String,
    artist_names: String,
    primary_artist_uri: String,
    artists: Vec<(String, String)>,
    album_name: String,
    album_uri: String,
    image_url: String,
}

impl CachedFriendTrack {
    fn from_track(track: &crate::catalog::Track) -> Self {
        Self {
            uri: track.uri.clone(),
            title: track.title.clone(),
            artist_names: track.artist_names.clone(),
            primary_artist_uri: track
                .artists
                .first()
                .map(|a| a.uri.clone())
                .unwrap_or_default(),
            artists: track
                .artists
                .iter()
                .map(|a| (a.uri.clone(), a.name.clone()))
                .collect(),
            album_name: track
                .album
                .as_ref()
                .map(|a| a.name.clone())
                .unwrap_or_default(),
            album_uri: track
                .album
                .as_ref()
                .map(|a| a.uri.clone())
                .unwrap_or_default(),
            image_url: track
                .art
                .sources
                .first()
                .map(|s| normalize_image_url(&s.url))
                .unwrap_or_default(),
        }
    }
}

fn is_unavailable_track(track: &crate::catalog::Track) -> bool {
    !track.playable && track.title == "Unavailable track" && track.artist_names == "Unavailable"
}

fn profile_cache() -> &'static Mutex<HashMap<String, (Instant, bool, (String, String))>> {
    static CACHE: OnceLock<Mutex<HashMap<String, (Instant, bool, (String, String))>>> =
        OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(HashMap::new()))
}

fn playlist_name_cache() -> &'static Mutex<HashMap<String, (Instant, Option<String>)>> {
    static CACHE: OnceLock<Mutex<HashMap<String, (Instant, Option<String>)>>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(HashMap::new()))
}

fn track_cache() -> &'static Mutex<HashMap<String, (Instant, Option<CachedFriendTrack>)>> {
    static CACHE: OnceLock<Mutex<HashMap<String, (Instant, Option<CachedFriendTrack>)>>> =
        OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(HashMap::new()))
}

fn cache_entry_fresh<V>(entry: &(Instant, Option<V>), positive_ttl: Duration) -> bool {
    let ttl = if entry.1.is_some() {
        positive_ttl
    } else {
        NEGATIVE_TTL
    };
    entry.0.elapsed() < ttl
}

fn prune_opt_cache<V>(
    map: &mut HashMap<String, (Instant, Option<V>)>,
    positive_ttl: Duration,
    max: usize,
    incoming: usize,
) {
    map.retain(|_, entry| cache_entry_fresh(entry, positive_ttl));
    if map.len() + incoming > max {
        map.clear();
    }
}

fn normalize_image_url(raw: &str) -> String {
    let trimmed = raw.trim();
    if let Some(id) = trimmed.strip_prefix("spotify:image:") {
        format!("https://i.scdn.co/image/{id}")
    } else if trimmed.starts_with("https://") {
        trimmed.to_owned()
    } else {
        String::new()
    }
}

fn normalize_live_context(uri: &str) -> String {
    let trimmed = uri.trim();
    if let Some(artist_id) =
        trimmed.strip_prefix("spotify:list:popular-release-segments-main-roles:artist_")
    {
        format!("spotify:artist:{artist_id}")
    } else {
        trimmed.to_owned()
    }
}

fn str_field(obj: &Value, key: &str) -> String {
    obj.get(key)
        .and_then(Value::as_str)
        .map(str::trim)
        .unwrap_or("")
        .to_owned()
}

fn user_id_from_uri(uri: &str) -> &str {
    uri.rsplit(':').next().unwrap_or(uri)
}

fn playlist_id_from_uri(uri: &str) -> Option<&str> {
    let rest = uri.strip_prefix("spotify:playlist:")?;
    let id = rest.split(':').next()?;
    (!id.is_empty()).then_some(id)
}

fn is_leap_year(year: i64) -> bool {
    (year % 4 == 0 && year % 100 != 0) || (year % 400 == 0)
}

fn days_from_civil(year: i64, month: u32, day: u32) -> i64 {
    let y = year - i64::from(month <= 2);
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = y - era * 400;
    let m = i64::from(month);
    let d = i64::from(day);
    let doy = (153 * (if m > 2 { m - 3 } else { m + 9 }) + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

/// Parses an ISO-8601 UTC timestamp (e.g. `2026-12-26T15:50:12.345Z`) into Unix milliseconds.
pub fn parse_iso8601_ms(raw: &str) -> Option<u64> {
    let s = raw.trim();
    let (date, rest) = s.split_once('T')?;
    let mut dp = date.split('-');
    let year: i64 = dp.next()?.parse().ok()?;
    let month: u32 = dp.next()?.parse().ok()?;
    let day: u32 = dp.next()?.parse().ok()?;
    if !(1..=12).contains(&month) || !(1..=31).contains(&day) {
        return None;
    }
    if month == 2 && day > if is_leap_year(year) { 29 } else { 28 } {
        return None;
    }

    let time_part = rest.strip_suffix('Z').or_else(|| rest.strip_suffix('z'))?;
    let (hms, frac_opt) = match time_part.split_once('.') {
        Some((t, f)) => (t, Some(f)),
        None => (time_part, None),
    };
    let mut tp = hms.split(':');
    let hour: u64 = tp.next()?.parse().ok()?;
    let min: u64 = tp.next()?.parse().ok()?;
    let sec: u64 = tp.next()?.parse().ok()?;
    if hour > 23 || min > 59 || sec > 59 {
        return None;
    }

    let millis: u64 = match frac_opt {
        Some(f) => {
            let digits: String = f
                .chars()
                .take_while(|c| c.is_ascii_digit())
                .take(3)
                .collect();
            if digits.is_empty() {
                0
            } else {
                let padded = format!("{digits:0<3}");
                padded.parse().ok()?
            }
        }
        None => 0,
    };

    let days = days_from_civil(year, month, day);
    if days < 0 {
        return None;
    }
    let total_sec = (days as u64)
        .checked_mul(86_400)?
        .checked_add(hour * 3_600 + min * 60 + sec)?;
    total_sec.checked_mul(1_000)?.checked_add(millis)
}

/// Parses Spotify's `/listening-activity/v1/feed` JSON payload into deduplicated live entries.
pub fn parse_listening_activity_json(value: &Value) -> Result<Vec<LiveActivity>, SpotifyError> {
    let entities = value
        .get("entities")
        .and_then(Value::as_array)
        .ok_or_else(|| SpotifyError::Status {
            status: 200,
            body: "listening activity answered without entities".to_owned(),
        })?;

    let mut latest: HashMap<String, LiveActivity> = HashMap::new();
    for item in entities {
        let Some(entity) = item.get("userEntity").or_else(|| item.get("followEntity")) else {
            continue;
        };
        let Some(user_uri) = entity
            .get("uri")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|uri| uri.starts_with("spotify:user:"))
        else {
            continue;
        };
        let Some(activity) = entity.get("activity") else {
            continue;
        };
        let Some(track_uri) = activity
            .get("entityUri")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|uri| uri.starts_with("spotify:track:"))
        else {
            continue;
        };
        let timestamp_ms = match activity.get("timestamp") {
            Some(Value::String(s)) => parse_iso8601_ms(s),
            Some(Value::Number(n)) => n.as_u64(),
            _ => None,
        };
        let Some(timestamp_ms) = timestamp_ms else {
            continue;
        };
        let context_uri = activity
            .get("contextUri")
            .and_then(Value::as_str)
            .map(normalize_live_context)
            .unwrap_or_default();
        let playing = activity
            .get("isPlaying")
            .and_then(Value::as_bool)
            .unwrap_or(false);

        let entry = LiveActivity {
            user_uri: user_uri.to_owned(),
            track_uri: track_uri.to_owned(),
            context_uri,
            playing,
            timestamp_ms,
        };
        if latest
            .get(user_uri)
            .is_none_or(|known| known.timestamp_ms < timestamp_ms)
        {
            latest.insert(user_uri.to_owned(), entry);
        }
    }

    let mut list: Vec<LiveActivity> = latest.into_values().collect();
    list.sort_by(|a, b| b.timestamp_ms.cmp(&a.timestamp_ms));
    Ok(list)
}

/// Parses Spotify's legacy `presence-view/v1/buddylist` JSON payload into sorted entries.
pub fn parse_buddylist_json(value: &Value) -> Vec<FriendActivity> {
    let Some(items) = value.get("friends").and_then(Value::as_array) else {
        return Vec::new();
    };
    let mut friends: Vec<FriendActivity> = items
        .iter()
        .filter_map(|item| {
            if !item.is_object() {
                return None;
            }
            let timestamp = item.get("timestamp").and_then(Value::as_u64).unwrap_or(0);
            let user_val = item.get("user").unwrap_or(&Value::Null);
            let track_val = item.get("track").unwrap_or(&Value::Null);
            let artist_val = track_val.get("artist").unwrap_or(&Value::Null);
            let album_val = track_val.get("album").unwrap_or(&Value::Null);
            let context_val = item
                .get("context")
                .or_else(|| track_val.get("context"))
                .unwrap_or(&Value::Null);

            let user_name = {
                let name = str_field(user_val, "name");
                if name.is_empty() {
                    "Unknown".to_owned()
                } else {
                    name
                }
            };
            let track_name = str_field(track_val, "name");
            let context_uri = str_field(context_val, "uri");
            let context_name = str_field(context_val, "name");

            Some(FriendActivity {
                timestamp,
                playing: false,
                user: FriendUser {
                    uri: str_field(user_val, "uri"),
                    name: user_name,
                    image_url: normalize_image_url(&str_field(user_val, "imageUrl")),
                },
                track: FriendTrack {
                    uri: str_field(track_val, "uri"),
                    name: track_name,
                    artist_name: str_field(artist_val, "name"),
                    artist_uri: str_field(artist_val, "uri"),
                    album_name: str_field(album_val, "name"),
                    album_uri: str_field(album_val, "uri"),
                    image_url: normalize_image_url(&str_field(track_val, "imageUrl")),
                },
                context: FriendContext {
                    kind: FriendContextKind::from_uri(&context_uri),
                    uri: context_uri,
                    name: context_name,
                },
            })
        })
        .collect();
    friends.sort_by(|a, b| b.timestamp.cmp(&a.timestamp));
    friends
}

async fn post_listening_activity(api: &ApiClient, sp: &SpClient) -> Result<Vec<u8>, SpotifyError> {
    let body = json!({ "unused": true, "resultLimit": LISTENING_ACTIVITY_LIMIT })
        .to_string()
        .into_bytes();
    let token = sp.client_token_cached().await?;
    let headers = [
        ("Accept", "application/json"),
        ("Content-Type", "application/json"),
        ("client-token", token.as_str()),
    ];
    match api
        .post_bytes_with_headers(LISTENING_ACTIVITY_URL, body.clone(), &headers)
        .await
    {
        Ok(bytes) => Ok(bytes),
        Err(SpotifyError::Status {
            status: 401 | 403, ..
        }) => {
            let fresh = sp.fetch_client_token().await?;
            let retry_headers = [
                ("Accept", "application/json"),
                ("Content-Type", "application/json"),
                ("client-token", fresh.as_str()),
            ];
            api.post_bytes_with_headers(LISTENING_ACTIVITY_URL, body, &retry_headers)
                .await
        }
        Err(err) => Err(err),
    }
}

async fn fetch_playlist_name(api: &ApiClient, sp: &SpClient, playlist_id: &str) -> Option<String> {
    let url = format!(
        "https://spclient.wg.spotify.com/playlist/v2/playlist/{playlist_id}/metadata?format=json"
    );
    let token = sp.client_token_cached().await.ok()?;
    let bytes = api
        .get_with_headers(
            &url,
            &[
                ("Accept", "application/json"),
                ("client-token", token.as_str()),
            ],
        )
        .await
        .ok()?;
    let json: Value = serde_json::from_slice(&bytes).ok()?;
    let name = json
        .get("attributes")
        .and_then(|a| a.get("name"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())?;
    Some(name.to_owned())
}

async fn load_live_friends(
    api: &ApiClient,
    sp: &SpClient,
) -> Result<Vec<FriendActivity>, SpotifyError> {
    let bytes = post_listening_activity(api, sp).await?;
    let json: Value = serde_json::from_slice(&bytes)?;
    let live = parse_listening_activity_json(&json)?;
    if live.is_empty() {
        return Ok(Vec::new());
    }

    let missing_track_uris: Vec<String> = {
        let guard = track_cache().lock().ok();
        live.iter()
            .map(|entry| entry.track_uri.clone())
            .collect::<BTreeSet<_>>()
            .into_iter()
            .filter(|uri| {
                guard.as_ref().is_none_or(|cache| {
                    cache
                        .get(uri)
                        .is_none_or(|entry| !cache_entry_fresh(entry, TRACK_TTL))
                })
            })
            .collect()
    };
    let missing_users: Vec<String> = {
        let guard = profile_cache().lock().ok();
        live.iter()
            .map(|e| e.user_uri.clone())
            .collect::<BTreeSet<_>>()
            .into_iter()
            .filter(|uri| {
                guard.as_ref().is_none_or(|cache| {
                    cache.get(uri).is_none_or(|(at, ok, _)| {
                        let ttl = if *ok { PROFILE_TTL } else { NEGATIVE_TTL };
                        at.elapsed() >= ttl
                    })
                })
            })
            .collect()
    };
    let missing_playlists: Vec<String> = {
        let guard = playlist_name_cache().lock().ok();
        live.iter()
            .filter_map(|e| playlist_id_from_uri(&e.context_uri).map(str::to_owned))
            .collect::<BTreeSet<_>>()
            .into_iter()
            .filter(|id| {
                guard.as_ref().is_none_or(|cache| {
                    cache
                        .get(id)
                        .is_none_or(|entry| !cache_entry_fresh(entry, PLAYLIST_TTL))
                })
            })
            .collect()
    };

    let tracks_fut = async {
        if missing_track_uris.is_empty() {
            Vec::new()
        } else {
            load_tracks(api, &missing_track_uris).await
        }
    };

    let profiles_fut = async {
        let mut results: Vec<(String, bool, String, String)> = Vec::new();
        for chunk in missing_users.chunks(12) {
            let mut set = tokio::task::JoinSet::new();
            for user_uri in chunk {
                let uri = user_uri.clone();
                let sp_c = sp.clone();
                set.spawn(async move {
                    let username = user_id_from_uri(&uri).to_owned();
                    let fetched = match sp_c.profile_view_proto(&username, 0, 0, 0).await {
                        Ok(bytes) => parse_profile_view(&bytes).ok(),
                        Err(_) => None,
                    };
                    if let Some(profile) = fetched {
                        let name = if profile.display_name.trim().is_empty() {
                            username
                        } else {
                            profile.display_name.trim().to_owned()
                        };
                        let image_url = profile
                            .image
                            .sources
                            .first()
                            .map(|s| normalize_image_url(&s.url))
                            .unwrap_or_default();
                        (uri, true, name, image_url)
                    } else {
                        (uri, false, username, String::new())
                    }
                });
            }
            while let Some(res) = set.join_next().await {
                if let Ok(item) = res {
                    results.push(item);
                }
            }
        }
        results
    };

    let playlists_fut = async {
        let mut results: Vec<(String, Option<String>)> = Vec::new();
        for chunk in missing_playlists.chunks(12) {
            let mut set = tokio::task::JoinSet::new();
            for pid in chunk {
                let pid_c = pid.clone();
                let api_c = api.clone();
                let sp_c = sp.clone();
                set.spawn(async move {
                    let name = fetch_playlist_name(&api_c, &sp_c, &pid_c).await;
                    (pid_c, name)
                });
            }
            while let Some(res) = set.join_next().await {
                if let Ok(item) = res {
                    results.push(item);
                }
            }
        }
        results
    };

    let (tracks_vec, fetched_profiles, fetched_playlists) =
        tokio::join!(tracks_fut, profiles_fut, playlists_fut);
    let now = Instant::now();
    let mut fetched_valid_tracks: HashMap<String, CachedFriendTrack> = HashMap::new();
    if !tracks_vec.is_empty() {
        if let Ok(mut guard) = track_cache().lock() {
            prune_opt_cache(&mut guard, TRACK_TTL, CACHE_MAX_ENTRIES, tracks_vec.len());
            for t in &tracks_vec {
                if is_unavailable_track(t) {
                    // Never overwrite a previously valid cached track with an unavailable stub.
                    if !guard
                        .get(&t.uri)
                        .is_some_and(|(_, existing)| existing.is_some())
                    {
                        guard.insert(t.uri.clone(), (now, None));
                    }
                } else {
                    let ct = CachedFriendTrack::from_track(t);
                    guard.insert(ct.uri.clone(), (now, Some(ct.clone())));
                    fetched_valid_tracks.insert(ct.uri.clone(), ct);
                }
            }
        }
    }

    if !fetched_profiles.is_empty() {
        if let Ok(mut guard) = profile_cache().lock() {
            guard.retain(|_, (at, ok, _)| {
                let ttl = if *ok { PROFILE_TTL } else { NEGATIVE_TTL };
                at.elapsed() < ttl
            });
            if guard.len() + fetched_profiles.len() > CACHE_MAX_ENTRIES {
                guard.clear();
            }
            for (uri, ok, name, image_url) in fetched_profiles {
                if !ok && guard.get(&uri).is_some_and(|(_, prev_ok, _)| *prev_ok) {
                    continue;
                }
                guard.insert(uri, (now, ok, (name, image_url)));
            }
        }
    }
    if !fetched_playlists.is_empty() {
        if let Ok(mut guard) = playlist_name_cache().lock() {
            prune_opt_cache(
                &mut guard,
                PLAYLIST_TTL,
                CACHE_MAX_ENTRIES,
                fetched_playlists.len(),
            );
            for (pid, name) in fetched_playlists {
                if name.is_none() && guard.get(&pid).is_some_and(|(_, prev)| prev.is_some()) {
                    continue;
                }
                guard.insert(pid, (now, name));
            }
        }
    }

    let tracks_needed: HashMap<String, CachedFriendTrack> = {
        let guard = track_cache().lock().ok();
        live.iter()
            .filter_map(|e| {
                let ct = guard
                    .as_ref()
                    .and_then(|c| c.get(&e.track_uri).and_then(|(_, t)| t.clone()))
                    .or_else(|| fetched_valid_tracks.remove(&e.track_uri))?;
                Some((e.track_uri.clone(), ct))
            })
            .collect()
    };
    let profiles_needed: HashMap<String, (String, String)> = {
        let guard = profile_cache().lock().ok();
        live.iter()
            .filter_map(|e| {
                let val = guard
                    .as_ref()
                    .and_then(|c| c.get(&e.user_uri).map(|(_, _, v)| v.clone()))?;
                Some((e.user_uri.clone(), val))
            })
            .collect()
    };
    let playlists_needed: HashMap<String, String> = {
        let guard = playlist_name_cache().lock().ok();
        live.iter()
            .filter_map(|e| {
                let pid = playlist_id_from_uri(&e.context_uri)?;
                let name = guard
                    .as_ref()
                    .and_then(|c| c.get(pid).and_then(|(_, n)| n.clone()))?;
                Some((pid.to_owned(), name))
            })
            .collect()
    };

    let mut out = Vec::with_capacity(live.len());
    for entry in live {
        let Some(track) = tracks_needed.get(&entry.track_uri) else {
            continue;
        };
        let (user_name, image_url) = profiles_needed
            .get(&entry.user_uri)
            .cloned()
            .unwrap_or_else(|| (user_id_from_uri(&entry.user_uri).to_owned(), String::new()));

        let artist_name = if !track.artist_names.trim().is_empty() {
            track.artist_names.clone()
        } else {
            track
                .artists
                .first()
                .map(|(_, n)| n.clone())
                .unwrap_or_default()
        };
        let artist_uri = track.primary_artist_uri.clone();
        let album_name = track.album_name.clone();
        let album_uri = track.album_uri.clone();
        let track_image = track.image_url.clone();

        let context_uri = if entry.context_uri.is_empty() {
            album_uri.clone()
        } else {
            entry.context_uri.clone()
        };
        let context_name = if is_collection_uri(&context_uri) {
            "Liked Songs".to_owned()
        } else if let Some(pid) = playlist_id_from_uri(&context_uri) {
            playlists_needed.get(pid).cloned().unwrap_or_default()
        } else if context_uri == entry.track_uri {
            track.title.clone()
        } else if !album_uri.is_empty() && context_uri == album_uri {
            album_name.clone()
        } else if let Some((_, name)) = track.artists.iter().find(|(uri, _)| uri == &context_uri) {
            name.clone()
        } else {
            String::new()
        };

        out.push(FriendActivity {
            timestamp: entry.timestamp_ms,
            playing: entry.playing,
            user: FriendUser {
                uri: entry.user_uri,
                name: user_name,
                image_url,
            },
            track: FriendTrack {
                uri: track.uri.clone(),
                name: track.title.clone(),
                artist_name,
                artist_uri,
                album_name,
                album_uri,
                image_url: track_image,
            },
            context: FriendContext {
                kind: FriendContextKind::from_uri(&context_uri),
                uri: context_uri,
                name: context_name,
            },
        });
    }
    Ok(out)
}

async fn load_buddylist_fallback(
    api: &ApiClient,
    sp: &SpClient,
) -> Result<Vec<FriendActivity>, SpotifyError> {
    let client_token = sp.client_token_cached().await?;
    let bytes = match api
        .get_with_headers(
            BUDDYLIST_URL,
            &[
                ("Accept", "application/json"),
                ("client-token", client_token.as_str()),
            ],
        )
        .await
    {
        Ok(b) => b,
        Err(SpotifyError::Status {
            status: 401 | 403, ..
        }) => {
            let fresh_token = sp.fetch_client_token().await?;
            api.get_with_headers(
                BUDDYLIST_URL,
                &[
                    ("Accept", "application/json"),
                    ("client-token", fresh_token.as_str()),
                ],
            )
            .await?
        }
        Err(err) => return Err(err),
    };
    if bytes.is_empty() {
        return Ok(Vec::new());
    }
    let json: Value = serde_json::from_slice(&bytes)?;
    let mut friends = parse_buddylist_json(&json);
    let now_ms = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0);
    for f in &mut friends {
        f.playing = is_listening_now(f.timestamp, now_ms);
    }
    Ok(friends)
}

/// Loads the authenticated listener's Friend Activity feed, preferring the live
/// `/listening-activity/v1/feed` endpoint and falling back to `/presence-view/v1/buddylist`.
pub async fn load_friend_activity(api: &ApiClient) -> Result<Vec<FriendActivity>, SpotifyError> {
    let sp = SpClient::new(api.clone());
    match load_live_friends(api, &sp).await {
        Ok(list) => Ok(list),
        Err(_) => load_buddylist_fallback(api, &sp).await,
    }
}

/// Returns true when the friend's last play timestamp is within the last 5 minutes.
pub fn is_listening_now(timestamp_ms: u64, now_ms: u64) -> bool {
    timestamp_ms > 0 && now_ms.saturating_sub(timestamp_ms) <= LISTENING_NOW_MS
}

/// Formats a compact relative age label matching Spotify's Friend Activity sidebar.
pub fn format_activity_age(timestamp_ms: u64, now_ms: u64) -> String {
    if timestamp_ms == 0 {
        return String::new();
    }
    let elapsed_min = now_ms.saturating_sub(timestamp_ms) / 60_000;
    if elapsed_min < 1 {
        "now".to_owned()
    } else if elapsed_min < 60 {
        format!("{elapsed_min} min")
    } else {
        let elapsed_hr = elapsed_min / 60;
        if elapsed_hr < 24 {
            format!("{elapsed_hr} hr")
        } else {
            format!("{} d", elapsed_hr / 24)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn parses_iso8601_utc_timestamps() {
        assert_eq!(parse_iso8601_ms("1970-01-01T00:00:00Z"), Some(0));
        assert_eq!(parse_iso8601_ms("1970-01-01T00:00:01.250Z"), Some(1250));
        assert!(parse_iso8601_ms("2026-12-26T15:50:12.345Z").unwrap() > 1_700_000_000_000);
        assert_eq!(parse_iso8601_ms("invalid"), None);
    }

    #[test]
    fn parses_listening_activity_feed_and_deduplicates() {
        let payload = json!({
            "entities": [
                {
                    "userEntity": {
                        "uri": "spotify:user:ramet",
                        "activity": {
                            "entityUri": "spotify:track:old",
                            "contextUri": "spotify:album:a1",
                            "isPlaying": false,
                            "timestamp": "2026-12-26T15:00:00Z"
                        }
                    }
                },
                {
                    "userEntity": {
                        "uri": "spotify:user:ramet",
                        "activity": {
                            "entityUri": "spotify:track:new",
                            "contextUri": "spotify:list:popular-release-segments-main-roles:artist_123",
                            "isPlaying": true,
                            "timestamp": "2026-12-26T15:10:00Z"
                        }
                    }
                },
                {
                    "followEntity": {
                        "uri": "spotify:user:patri",
                        "activity": {
                            "entityUri": "spotify:track:t2",
                            "contextUri": "spotify:playlist:p2",
                            "isPlaying": false,
                            "timestamp": "2026-12-26T15:05:00Z"
                        }
                    }
                }
            ]
        });
        let parsed = parse_listening_activity_json(&payload).expect("valid payload");
        assert_eq!(parsed.len(), 2);
        assert_eq!(parsed[0].user_uri, "spotify:user:ramet");
        assert_eq!(parsed[0].track_uri, "spotify:track:new");
        assert_eq!(parsed[0].context_uri, "spotify:artist:123");
        assert!(parsed[0].playing);
        assert_eq!(parsed[1].user_uri, "spotify:user:patri");
    }

    #[test]
    fn parses_and_sorts_buddylist_entries() {
        let payload = json!({
            "friends": [
                {
                    "timestamp": 1000,
                    "user": {
                        "uri": "spotify:user:alice",
                        "name": "Alice",
                        "imageUrl": "spotify:image:abc123"
                    },
                    "track": {
                        "uri": "spotify:track:t1",
                        "name": "Song One",
                        "artist": { "uri": "spotify:artist:a1", "name": "Artist One" },
                        "album": { "uri": "spotify:album:al1", "name": "Album One" }
                    },
                    "context": {
                        "uri": "spotify:playlist:p1",
                        "name": "My Playlist"
                    }
                },
                {
                    "timestamp": 2000,
                    "user": {
                        "uri": "spotify:user:bob",
                        "name": "Bob",
                        "imageUrl": "https://i.scdn.co/image/def456"
                    },
                    "track": {
                        "uri": "spotify:track:t2",
                        "name": "Song Two",
                        "artist": { "uri": "spotify:artist:a2", "name": "Artist Two" }
                    },
                    "context": {
                        "uri": "spotify:album:al2",
                        "name": "Album Two"
                    }
                }
            ]
        });
        let parsed = parse_buddylist_json(&payload);
        assert_eq!(parsed.len(), 2);
        assert_eq!(parsed[0].user.name, "Bob");
        assert_eq!(parsed[0].user.image_url, "https://i.scdn.co/image/def456");
        assert_eq!(parsed[0].context.kind, FriendContextKind::Album);
        assert_eq!(parsed[1].user.name, "Alice");
        assert_eq!(parsed[1].user.image_url, "https://i.scdn.co/image/abc123");
        assert_eq!(parsed[1].context.kind, FriendContextKind::Playlist);
    }

    #[test]
    fn parses_nested_track_context() {
        let payload = json!({
            "friends": [
                {
                    "timestamp": 3000,
                    "user": { "uri": "spotify:user:carla", "name": "Carla" },
                    "track": {
                        "uri": "spotify:track:t3",
                        "name": "Late Nights",
                        "artist": { "uri": "spotify:artist:a3", "name": "Hannah Williams" },
                        "context": {
                            "uri": "spotify:collection:tracks",
                            "name": "Liked Songs"
                        }
                    }
                }
            ]
        });
        let parsed = parse_buddylist_json(&payload);
        assert_eq!(parsed.len(), 1);
        assert_eq!(parsed[0].context.name, "Liked Songs");
        assert_eq!(parsed[0].context.kind, FriendContextKind::Playlist);
    }

    #[test]
    fn formats_listening_now_and_age() {
        let now = 10 * 86_400_000;
        assert!(is_listening_now(now - 2 * 60_000, now));
        assert!(!is_listening_now(now - 10 * 60_000, now));
        assert_eq!(format_activity_age(now - 20_000, now), "now");
        assert_eq!(format_activity_age(now - 45 * 60_000, now), "45 min");
        assert_eq!(format_activity_age(now - 3 * 3_600_000, now), "3 hr");
        assert_eq!(format_activity_age(now - 2 * 86_400_000, now), "2 d");
    }

    #[test]
    fn collection_uris_match_user_and_global_liked_songs() {
        assert!(is_collection_uri("spotify:collection:tracks"));
        assert!(is_collection_uri("spotify:user:alice:collection"));
        assert!(!is_collection_uri("spotify:playlist:abc123"));
        assert_eq!(
            FriendContextKind::from_uri("spotify:user:alice:collection"),
            FriendContextKind::Playlist
        );
    }

    #[test]
    fn unavailable_stub_is_detected_and_not_cached() {
        let stub = crate::catalog::Track {
            uri: "spotify:track:missing".to_owned(),
            title: "Unavailable track".to_owned(),
            artist_names: "Unavailable".to_owned(),
            playable: false,
            ..Default::default()
        };
        assert!(is_unavailable_track(&stub));
        let real = crate::catalog::Track {
            uri: "spotify:track:ok".to_owned(),
            title: "Song".to_owned(),
            artist_names: "Artist".to_owned(),
            playable: true,
            ..Default::default()
        };
        assert!(!is_unavailable_track(&real));
    }

    #[test]
    fn cached_friend_track_preserves_all_artists_and_primary_uri() {
        let track = crate::catalog::Track {
            uri: "spotify:track:multi".to_owned(),
            title: "Duet".to_owned(),
            artist_names: "Artist A, Artist B".to_owned(),
            artists: vec![
                crate::catalog::ArtistRef {
                    uri: "spotify:artist:a".to_owned(),
                    name: "Artist A".to_owned(),
                },
                crate::catalog::ArtistRef {
                    uri: "spotify:artist:b".to_owned(),
                    name: "Artist B".to_owned(),
                },
            ],
            playable: true,
            ..Default::default()
        };
        let cached = CachedFriendTrack::from_track(&track);
        assert_eq!(cached.artist_names, "Artist A, Artist B");
        assert_eq!(cached.primary_artist_uri, "spotify:artist:a");
        assert_eq!(cached.artists.len(), 2);
    }

    #[test]
    fn live_activity_false_is_playing_stays_false_even_when_recent() {
        let payload = json!({
            "entities": [
                {
                    "userEntity": {
                        "uri": "spotify:user:carla",
                        "activity": {
                            "entityUri": "spotify:track:t1",
                            "contextUri": "spotify:user:carla:collection",
                            "isPlaying": false,
                            "timestamp": "2026-12-27T12:00:00Z"
                        }
                    }
                }
            ]
        });
        let parsed = parse_listening_activity_json(&payload).expect("valid payload");
        assert_eq!(parsed.len(), 1);
        assert!(!parsed[0].playing);
        assert!(is_collection_uri(&parsed[0].context_uri));
    }

    #[test]
    fn negative_cache_ttl_and_freshness_behave_correctly() {
        let now = Instant::now();
        let positive: (Instant, Option<String>) = (now, Some("Playlist".to_owned()));
        let negative: (Instant, Option<String>) = (now, None);
        assert!(cache_entry_fresh(&positive, PLAYLIST_TTL));
        assert!(cache_entry_fresh(&negative, PLAYLIST_TTL));
        let expired_neg: (Instant, Option<String>) =
            (now - NEGATIVE_TTL - Duration::from_secs(1), None);
        assert!(!cache_entry_fresh(&expired_neg, PLAYLIST_TTL));
    }
}
