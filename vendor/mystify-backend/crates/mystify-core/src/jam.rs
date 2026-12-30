//! Native Spotify Jam (`social-connect/v2` + `v3` fallbacks) protocol client,
//! tolerant dual-case models, Dealer push decoder, and safe `spotify.link` /
//! `open.spotify.com/socialsession` link resolver.

use crate::catalog::{ImageSet, ImageSource};
use crate::client::ApiClient;
use crate::error::SpotifyError;
use crate::spclient::SpClient;
use crate::util::percent_encode;
use reqwest::Method;
use ring::rand::{SecureRandom, SystemRandom};
use serde::de::{self, Deserializer, Visitor};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::time::Duration;

const SPCLIENT_BASE: &str = "https://spclient.wg.spotify.com";
const REQUEST_TIMEOUT: Duration = Duration::from_secs(15);
const SHORTLINK_TIMEOUT: Duration = Duration::from_secs(10);
const SHORTLINK_MAX_REDIRECTS: usize = 5;
const SHORTLINK_MAX_BODY_BYTES: usize = 512 * 1024;
const ALLOWED_SHORTLINK_HOSTS: &[&str] = &["spotify.link", "spotify.app.link", "open.spotify.com"];

/// Spotify context URI prefix for native Jam queues.
pub const JAM_CONTEXT_PREFIX: &str = "spotify:list:jam-list:";

/// Maximum participants Spotify allows in a single Jam.
pub const JAM_MAX_MEMBERS: usize = 32;

fn deserialize_null_default<'de, D, T>(deserializer: D) -> Result<T, D::Error>
where
    T: Default + Deserialize<'de>,
    D: Deserializer<'de>,
{
    Ok(Option::<T>::deserialize(deserializer)?.unwrap_or_default())
}

fn deserialize_opt_i64<'de, D>(deserializer: D) -> Result<Option<i64>, D::Error>
where
    D: Deserializer<'de>,
{
    struct OptI64Visitor;
    impl<'de> Visitor<'de> for OptI64Visitor {
        type Value = Option<i64>;
        fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            f.write_str("an optional integer or numeric string")
        }
        fn visit_none<E: de::Error>(self) -> Result<Self::Value, E> {
            Ok(None)
        }
        fn visit_unit<E: de::Error>(self) -> Result<Self::Value, E> {
            Ok(None)
        }
        fn visit_i64<E: de::Error>(self, value: i64) -> Result<Self::Value, E> {
            Ok(Some(value))
        }
        fn visit_u64<E: de::Error>(self, value: u64) -> Result<Self::Value, E> {
            i64::try_from(value)
                .map(Some)
                .map_err(|_| E::custom("timestamp out of i64 range"))
        }
        fn visit_str<E: de::Error>(self, value: &str) -> Result<Self::Value, E> {
            let trimmed = value.trim();
            if trimmed.is_empty() {
                return Ok(None);
            }
            trimmed
                .parse::<i64>()
                .map(Some)
                .map_err(|_| E::custom(format!("invalid integer string: {trimmed}")))
        }
        fn visit_some<D: Deserializer<'de>>(self, d: D) -> Result<Self::Value, D::Error> {
            d.deserialize_any(self)
        }
    }
    deserializer.deserialize_option(OptI64Visitor)
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum JamSessionType {
    #[default]
    Unknown,
    InPerson,
    Remote,
    RemoteV2,
}

impl JamSessionType {
    pub fn is_in_person(self) -> bool {
        matches!(self, Self::InPerson)
    }
    pub fn is_remote(self) -> bool {
        matches!(self, Self::Remote | Self::RemoteV2)
    }
}

impl<'de> Deserialize<'de> for JamSessionType {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct SessionTypeVisitor;
        impl<'de> Visitor<'de> for SessionTypeVisitor {
            type Value = JamSessionType;
            fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                f.write_str("a social-connect session type string or integer")
            }
            fn visit_unit<E: de::Error>(self) -> Result<Self::Value, E> {
                Ok(JamSessionType::Unknown)
            }
            fn visit_none<E: de::Error>(self) -> Result<Self::Value, E> {
                Ok(JamSessionType::Unknown)
            }
            fn visit_i64<E: de::Error>(self, v: i64) -> Result<Self::Value, E> {
                Ok(match v {
                    3 => JamSessionType::InPerson,
                    4 => JamSessionType::Remote,
                    5 => JamSessionType::RemoteV2,
                    _ => JamSessionType::Unknown,
                })
            }
            fn visit_u64<E: de::Error>(self, v: u64) -> Result<Self::Value, E> {
                self.visit_i64(v as i64)
            }
            fn visit_str<E: de::Error>(self, value: &str) -> Result<Self::Value, E> {
                let norm: String = value
                    .trim()
                    .chars()
                    .filter(|c| c.is_ascii_alphanumeric())
                    .map(|c| c.to_ascii_uppercase())
                    .collect();
                Ok(match norm.as_str() {
                    "INPERSON" | "3" => JamSessionType::InPerson,
                    "REMOTE" | "4" => JamSessionType::Remote,
                    "REMOTEV2" | "5" => JamSessionType::RemoteV2,
                    _ => JamSessionType::Unknown,
                })
            }
        }
        deserializer.deserialize_any(SessionTypeVisitor)
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum JamUpdateReason {
    UnknownUpdateType,
    NewSession,
    UserJoined,
    UserLeft,
    SessionDeleted,
    YouLeft,
    YouWereKicked,
    YouJoined,
    ParticipantPromotedToHost,
    DiscoverabilityChanged,
    UserKicked,
    QueueOnlyModeChanged,
    #[default]
    #[serde(other)]
    Unknown,
}

impl JamUpdateReason {
    pub fn is_session_ended(self) -> bool {
        matches!(
            self,
            Self::SessionDeleted | Self::YouLeft | Self::YouWereKicked
        )
    }
}

/// How a participant joins a Spotify Jam.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum JamJoinMode {
    /// Listen on this device + control playback/queue (Spotify Premium).
    #[default]
    ListenAndControl,
    /// Listen on the host's speaker + control playback/queue (Free & Premium).
    ControlOnly,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct JamHostDeviceInfo {
    #[serde(default, alias = "deviceId", alias = "id")]
    pub device_id: Option<String>,
    #[serde(default, alias = "deviceName", alias = "name")]
    pub device_name: Option<String>,
    #[serde(default, alias = "deviceType", alias = "type")]
    pub device_type: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct JamMember {
    #[serde(default, deserialize_with = "deserialize_opt_i64")]
    pub timestamp: Option<i64>,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub id: String,
    #[serde(
        default,
        alias = "userName",
        deserialize_with = "deserialize_null_default"
    )]
    pub username: String,
    #[serde(
        default,
        alias = "displayName",
        alias = "name",
        deserialize_with = "deserialize_null_default"
    )]
    pub display_name: String,
    #[serde(default, alias = "imageUrl")]
    pub image_url: Option<String>,
    #[serde(default, alias = "largeImageUrl")]
    pub large_image_url: Option<String>,
    #[serde(
        default,
        alias = "isCurrentUser",
        deserialize_with = "deserialize_null_default"
    )]
    pub is_current_user: bool,
    #[serde(
        default,
        alias = "isListening",
        deserialize_with = "deserialize_null_default"
    )]
    pub is_listening: bool,
    #[serde(
        default,
        alias = "isControlling",
        deserialize_with = "deserialize_null_default"
    )]
    pub is_controlling: bool,
    #[serde(
        default,
        alias = "isOwner",
        alias = "isSessionOwner",
        alias = "is_session_owner",
        deserialize_with = "deserialize_null_default"
    )]
    pub is_owner: bool,
}

impl JamMember {
    pub fn effective_display_name(&self) -> &str {
        if !self.display_name.trim().is_empty() {
            self.display_name.trim()
        } else if !self.username.trim().is_empty() {
            self.username.trim()
        } else {
            self.id.trim()
        }
    }

    pub fn best_image_url(&self) -> Option<&str> {
        self.image_url
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .or_else(|| {
                self.large_image_url
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
            })
    }

    pub fn avatar(&self) -> ImageSet {
        match self.best_image_url() {
            Some(url) => ImageSet {
                sources: vec![ImageSource {
                    url: url.to_string(),
                    width: Some(128),
                    height: Some(128),
                }],
            },
            None => ImageSet::default(),
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct JamSession {
    #[serde(default, deserialize_with = "deserialize_opt_i64")]
    pub timestamp: Option<i64>,
    #[serde(
        default,
        alias = "sessionId",
        deserialize_with = "deserialize_null_default"
    )]
    pub session_id: String,
    #[serde(default, alias = "joinSessionToken")]
    pub join_session_token: Option<String>,
    #[serde(default, alias = "joinSessionUri")]
    pub join_session_uri: Option<String>,
    #[serde(default, alias = "joinSessionUrl")]
    pub join_session_url: Option<String>,
    #[serde(
        default,
        alias = "sessionOwnerId",
        deserialize_with = "deserialize_null_default"
    )]
    pub session_owner_id: String,
    #[serde(
        default,
        alias = "sessionMembers",
        alias = "members",
        deserialize_with = "deserialize_null_default"
    )]
    pub session_members: Vec<JamMember>,
    #[serde(
        default,
        alias = "isSessionOwner",
        deserialize_with = "deserialize_null_default"
    )]
    pub is_session_owner: bool,
    #[serde(default, alias = "isActive", alias = "active")]
    pub is_active: Option<bool>,
    #[serde(
        default,
        alias = "isDiscoverable",
        deserialize_with = "deserialize_null_default"
    )]
    pub is_discoverable: bool,
    #[serde(
        default,
        alias = "isListening",
        deserialize_with = "deserialize_null_default"
    )]
    pub is_listening: bool,
    #[serde(
        default,
        alias = "isControlling",
        deserialize_with = "deserialize_null_default"
    )]
    pub is_controlling: bool,
    #[serde(
        default,
        alias = "queueOnlyMode",
        deserialize_with = "deserialize_null_default"
    )]
    pub queue_only_mode: bool,
    #[serde(
        default,
        alias = "initialSessionType",
        alias = "session_type",
        alias = "sessionType",
        deserialize_with = "deserialize_null_default"
    )]
    pub initial_session_type: JamSessionType,
    #[serde(default, alias = "hostActiveDeviceId")]
    pub host_active_device_id: Option<String>,
    #[serde(default, alias = "hostDeviceInfo")]
    pub host_device_info: Option<JamHostDeviceInfo>,
    #[serde(default, alias = "volumeControlEnabled")]
    pub volume_control_enabled: Option<bool>,
}

impl JamSession {
    pub fn normalize(&mut self) {
        let owner_id = self.session_owner_id.trim();
        if !owner_id.is_empty() {
            for member in &mut self.session_members {
                if member.id.trim() == owner_id || member.username.trim() == owner_id {
                    member.is_owner = true;
                }
            }
        }
    }

    pub fn join_token(&self) -> Option<String> {
        if let Some(raw) = self.join_session_token.as_deref() {
            if let Some(token) = sanitize_join_token(raw) {
                return Some(token);
            }
        }
        if let Some(uri) = self.join_session_uri.as_deref() {
            if let Some(token) = extract_token_from_internal_or_web_str(uri) {
                return Some(token);
            }
        }
        if let Some(url) = self.join_session_url.as_deref() {
            if let Some(token) = extract_token_from_internal_or_web_str(url) {
                return Some(token);
            }
        }
        None
    }

    pub fn share_url(&self) -> Option<String> {
        self.join_token()
            .map(|token| format!("https://open.spotify.com/socialsession/{token}"))
    }

    pub fn is_member_owner(&self, member: &JamMember) -> bool {
        if member.is_owner {
            return true;
        }
        let owner_id = self.session_owner_id.trim();
        !owner_id.is_empty() && (member.id.trim() == owner_id || member.username.trim() == owner_id)
    }

    pub fn host_member(&self) -> Option<&JamMember> {
        self.session_members
            .iter()
            .find(|m| self.is_member_owner(m))
    }

    /// Filters Spotify's inactive solo `IN_PERSON` background session that stays attached
    /// to Connect speakers even when no real Jam is running.
    pub fn is_inactive_background(&self, started_locally: bool) -> bool {
        if self.session_id.trim().is_empty() {
            return true;
        }
        if self.is_active == Some(false) {
            return true;
        }
        !started_locally
            && self.is_session_owner
            && self.session_members.len() <= 1
            && self.initial_session_type == JamSessionType::InPerson
            && !self.is_discoverable
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct JamUpdate {
    #[serde(default)]
    pub session: Option<JamSession>,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    pub reason: JamUpdateReason,
    #[serde(
        default,
        alias = "updatedMembers",
        alias = "updated_session_members",
        alias = "updatedSessionMembers",
        deserialize_with = "deserialize_null_default"
    )]
    pub updated_members: Vec<JamMember>,
    #[serde(default, deserialize_with = "deserialize_opt_i64")]
    pub timestamp: Option<i64>,
}

impl JamUpdate {
    pub fn normalize(&mut self) {
        if let Some(s) = self.session.as_mut() {
            s.normalize();
        }
    }
}

#[derive(Clone, Debug)]
pub struct JamJoinOutcome {
    pub session: JamSession,
    pub mode: JamJoinMode,
    pub fell_back_to_control: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum JamError {
    PremiumRequired,
    NotFound,
    Message(String),
}

impl std::fmt::Display for JamError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::PremiumRequired => f.write_str("Spotify Premium is required to host a Jam"),
            Self::NotFound => f.write_str("Jam session not found or has ended"),
            Self::Message(m) => f.write_str(m),
        }
    }
}

// ============================================================================
// Dealer push decoding
// ============================================================================

/// Returns true for Spotify Dealer URIs belonging to `social-connect/v2`
/// (with or without an `hm://` prefix).
pub fn is_jam_dealer_uri(uri: &str) -> bool {
    let trimmed = uri.trim();
    let stripped = trimmed.strip_prefix("hm://").unwrap_or(trimmed);
    stripped.starts_with("social-connect/v2")
}

/// Parses a Dealer `social-connect/v2/session_update` payload into a [`JamUpdate`].
pub fn parse_dealer_session_update(uri: &str, payload: &[u8]) -> Option<JamUpdate> {
    let trimmed = uri.trim();
    if !is_jam_dealer_uri(trimmed) || !trimmed.ends_with("/session_update") {
        return None;
    }
    if payload.is_empty() {
        return Some(JamUpdate::default());
    }
    let mut update: JamUpdate = serde_json::from_slice(payload).ok()?;
    update.normalize();
    Some(update)
}

// ============================================================================
// Safe Spotify Jam link parser & short-link resolver
// ============================================================================

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum JamLink {
    Token(String),
    ShortLink(String),
}

/// Parses a Spotify Jam link, URI, or bare join token.
///
/// Accepts:
/// - `https://open.spotify.com/[intl-xx/]socialsession/<token>`
/// - `https://open.spotify.com/[intl-xx/]jam/<token>`
/// - `spotify:socialsession:<token>` / `spotify:jam:<token>`
/// - `https://spotify.link/...` / `https://spotify.app.link/...`
/// - A bare sanitized join token (when `allow_bare_token` is true)
pub fn parse_jam_link(input: &str, allow_bare_token: bool) -> Option<JamLink> {
    let trimmed = input
        .trim()
        .trim_matches(|c| matches!(c, '<' | '>' | '"' | '\''));
    if trimmed.is_empty() {
        return None;
    }
    if let Some(token) = parse_spotify_uri_token(trimmed) {
        return Some(JamLink::Token(token));
    }
    let candidate = if trimmed.contains("://") {
        trimmed.to_string()
    } else if starts_with_spotify_host(trimmed) {
        format!("https://{trimmed}")
    } else if allow_bare_token
        && !trimmed.contains('/')
        && !trimmed.contains(':')
        && trimmed.len() >= 6
    {
        return sanitize_join_token(trimmed).map(JamLink::Token);
    } else {
        return None;
    };

    let url = reqwest::Url::parse(&candidate).ok()?;
    if !matches!(url.scheme(), "https" | "http") {
        return None;
    }
    if !url.username().is_empty() || url.password().is_some() {
        return None;
    }
    let host = url.host_str()?.to_ascii_lowercase();
    match host.as_str() {
        "open.spotify.com" => extract_token_from_open_spotify_url(&url).map(JamLink::Token),
        "spotify.link" | "spotify.app.link" => {
            let has_path = url
                .path_segments()
                .is_some_and(|mut segs| segs.any(|s| !s.is_empty()));
            if !has_path {
                return None;
            }
            let mut normalized = url;
            let _ = normalized.set_scheme("https");
            Some(JamLink::ShortLink(normalized.to_string()))
        }
        _ => None,
    }
}

/// Resolves any recognized Spotify Jam link (including `spotify.link` / `spotify.app.link`
/// short links) into a clean `join_session_token`.
pub async fn resolve_jam_token(input: &str) -> Result<String, JamError> {
    let parsed = parse_jam_link(input, true)
        .ok_or_else(|| JamError::Message("Enter a valid Spotify Jam link or code.".into()))?;
    match parsed {
        JamLink::Token(token) => Ok(token),
        JamLink::ShortLink(short_url) => resolve_short_link(&short_url).await,
    }
}

async fn resolve_short_link(initial_url: &str) -> Result<String, JamError> {
    let mut current = reqwest::Url::parse(initial_url)
        .map_err(|_| JamError::Message("Invalid Spotify link.".into()))?;
    validate_allowed_shortlink_url(&current)?;

    let client = crate::proxy::client_builder()
        .redirect(reqwest::redirect::Policy::none())
        .timeout(SHORTLINK_TIMEOUT)
        .user_agent("Mozilla/5.0 (Windows NT 10.0; Win64; x64) Mystify")
        .build()
        .map_err(|e| JamError::Message(e.to_string()))?;

    for hop in 0..=SHORTLINK_MAX_REDIRECTS {
        validate_allowed_shortlink_url(&current)?;
        let resp = client
            .get(current.clone())
            .send()
            .await
            .map_err(|_| JamError::Message("Could not open Spotify Jam link.".into()))?;
        let status = resp.status();
        if status.is_redirection() {
            let Some(location) = resp
                .headers()
                .get(reqwest::header::LOCATION)
                .and_then(|v| v.to_str().ok())
                .map(str::trim)
                .filter(|s| !s.is_empty())
            else {
                return Err(JamError::Message(
                    "Spotify short link redirect had no target.".into(),
                ));
            };
            if let Some(token) = parse_spotify_uri_token(location) {
                return Ok(token);
            }
            if let Some(JamLink::Token(token)) = parse_jam_link(location, false) {
                return Ok(token);
            }
            if hop >= SHORTLINK_MAX_REDIRECTS {
                return Err(JamError::Message(
                    "Spotify short link redirected too many times.".into(),
                ));
            }
            let next = current
                .join(location)
                .map_err(|_| JamError::Message("Invalid redirect in Spotify short link.".into()))?;
            validate_allowed_shortlink_url(&next)?;
            if next
                .host_str()
                .is_some_and(|h| h.eq_ignore_ascii_case("open.spotify.com"))
            {
                if let Some(token) = extract_token_from_open_spotify_url(&next) {
                    return Ok(token);
                }
            }
            current = next;
            continue;
        }
        if current
            .host_str()
            .is_some_and(|h| h.eq_ignore_ascii_case("open.spotify.com"))
        {
            if let Some(token) = extract_token_from_open_spotify_url(&current) {
                return Ok(token);
            }
        }
        if !status.is_success() {
            return Err(JamError::NotFound);
        }
        let mut resp = resp;
        let mut body = Vec::new();
        while let Some(chunk) = resp
            .chunk()
            .await
            .map_err(|_| JamError::Message("Failed reading Spotify short link.".into()))?
        {
            let rem = SHORTLINK_MAX_BODY_BYTES.saturating_sub(body.len());
            if rem == 0 {
                break;
            }
            body.extend_from_slice(&chunk[..chunk.len().min(rem)]);
        }
        let text = String::from_utf8_lossy(&body);
        if let Some(token) = extract_token_from_html_body(&text) {
            return Ok(token);
        }
        return Err(JamError::Message(
            "This Spotify link does not point to a Jam.".into(),
        ));
    }
    Err(JamError::Message(
        "Spotify short link redirected too many times.".into(),
    ))
}

fn validate_allowed_shortlink_url(url: &reqwest::Url) -> Result<(), JamError> {
    if url.scheme() != "https" {
        return Err(JamError::Message("Spotify link must use HTTPS.".into()));
    }
    if !url.username().is_empty() || url.password().is_some() {
        return Err(JamError::Message("Invalid Spotify link.".into()));
    }
    let host = url
        .host_str()
        .map(str::to_ascii_lowercase)
        .unwrap_or_default();
    if !ALLOWED_SHORTLINK_HOSTS.contains(&host.as_str()) {
        return Err(JamError::Message("Unsupported Jam link host.".into()));
    }
    Ok(())
}

fn starts_with_spotify_host(input: &str) -> bool {
    let lower = input.to_ascii_lowercase();
    lower.starts_with("open.spotify.com/")
        || lower.starts_with("spotify.link/")
        || lower.starts_with("spotify.app.link/")
}

fn parse_spotify_uri_token(input: &str) -> Option<String> {
    let trimmed = input.trim();
    for prefix in [
        "spotify:socialsession:",
        "spotify://socialsession/",
        "spotify:jam:",
        "spotify://jam/",
    ] {
        if trimmed.len() > prefix.len() && trimmed[..prefix.len()].eq_ignore_ascii_case(prefix) {
            let rest = &trimmed[prefix.len()..];
            let token = rest.split(['?', '#', '/']).next().unwrap_or_default();
            return sanitize_join_token(token);
        }
    }
    None
}

fn extract_token_from_open_spotify_url(url: &reqwest::Url) -> Option<String> {
    let segments: Vec<&str> = url.path_segments()?.filter(|s| !s.is_empty()).collect();
    let rest = match segments.first() {
        Some(first) if is_intl_segment(first) => &segments[1..],
        _ => &segments[..],
    };
    if rest.len() == 2
        && (rest[0].eq_ignore_ascii_case("socialsession") || rest[0].eq_ignore_ascii_case("jam"))
    {
        return sanitize_join_token(rest[1]);
    }
    None
}

fn is_intl_segment(segment: &str) -> bool {
    let lower = segment.to_ascii_lowercase();
    lower.starts_with("intl-")
        && lower.len() > 5
        && lower[5..]
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-')
}

fn extract_token_from_internal_or_web_str(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    if let Some(token) = parse_spotify_uri_token(trimmed) {
        return Some(token);
    }
    if let Some(JamLink::Token(token)) = parse_jam_link(trimmed, false) {
        return Some(token);
    }
    let lower = trimmed.to_ascii_lowercase();
    if lower.starts_with("hm://") {
        if let Some(idx) = lower.find("/join/") {
            let after = &trimmed[idx + "/join/".len()..];
            let token = after.split(['?', '#', '/']).next().unwrap_or_default();
            return sanitize_join_token(token);
        }
    }
    None
}

pub(crate) fn extract_token_from_html_body(body: &str) -> Option<String> {
    let lower = body.to_ascii_lowercase();
    for marker in [
        "socialsession/",
        "socialsession:",
        "socialsession%2f",
        "socialsession%3a",
    ] {
        let mut search_from = 0;
        while let Some(rel) = lower[search_from..].find(marker) {
            let start = search_from + rel + marker.len();
            if let Some(token) = take_token_prefix(&body[start..]) {
                return Some(token);
            }
            search_from = start;
        }
    }
    for marker in [
        "open.spotify.com/",
        "open.spotify.com%2f",
        "spotify://jam/",
        "spotify:jam:",
    ] {
        let mut search_from = 0;
        while let Some(rel) = lower[search_from..].find(marker) {
            let start = search_from + rel;
            if marker.starts_with("spotify") {
                if let Some(token) = take_token_prefix(&body[start + marker.len()..]) {
                    return Some(token);
                }
            } else {
                let candidate = &body[start..];
                let end = candidate
                    .find(|c: char| {
                        c.is_whitespace() || matches!(c, '"' | '\'' | '<' | '>' | ')' | ']' | '}')
                    })
                    .unwrap_or(candidate.len());
                let raw_url = candidate[..end]
                    .replace("%2F", "/")
                    .replace("%2f", "/")
                    .replace("%3F", "?")
                    .replace("%3f", "?");
                if let Some(JamLink::Token(token)) = parse_jam_link(&raw_url, false) {
                    return Some(token);
                }
            }
            search_from = start + marker.len();
        }
    }
    None
}

fn take_token_prefix(rest: &str) -> Option<String> {
    let end = rest
        .find(|c: char| !(c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '~')))
        .unwrap_or(rest.len());
    sanitize_join_token(&rest[..end])
}

fn sanitize_join_token(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.len() > 256 || trimmed == "." || trimmed == ".." {
        return None;
    }
    if trimmed
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '~' | '.'))
    {
        Some(trimmed.to_string())
    } else {
        None
    }
}

fn generate_uuid_v4() -> String {
    let mut bytes = [0u8; 16];
    let rng = SystemRandom::new();
    let _ = rng.fill(&mut bytes);
    bytes[6] = (bytes[6] & 0x0f) | 0x40;
    bytes[8] = (bytes[8] & 0x3f) | 0x80;
    format!(
        "{:02x}{:02x}{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}{:02x}{:02x}{:02x}{:02x}",
        bytes[0], bytes[1], bytes[2], bytes[3],
        bytes[4], bytes[5], bytes[6], bytes[7],
        bytes[8], bytes[9], bytes[10], bytes[11],
        bytes[12], bytes[13], bytes[14], bytes[15]
    )
}

fn optional_local_device_query(local_device_id: Option<&str>) -> String {
    match local_device_id.map(str::trim).filter(|s| !s.is_empty()) {
        Some(id) => format!("?local_device_id={}", percent_encode(id)),
        None => String::new(),
    }
}

fn parse_session_response(body: &[u8]) -> Result<JamSession, JamError> {
    let raw: Value = serde_json::from_slice(body)
        .map_err(|_| JamError::Message("Unexpected response from Spotify Jam.".into()))?;
    let candidate = raw
        .get("session")
        .filter(|inner| inner.is_object())
        .cloned()
        .unwrap_or(raw);
    let mut session: JamSession = serde_json::from_value(candidate)
        .map_err(|_| JamError::Message("Could not decode Jam session.".into()))?;
    session.normalize();
    Ok(session)
}

fn body_indicates_premium_only(status: u16, body: &[u8]) -> bool {
    if status != 403 {
        return false;
    }
    let text = String::from_utf8_lossy(body).to_ascii_lowercase();
    text.contains("free_user_not_allowed")
        || text.contains("premium")
        || text.contains("not allowed to join")
        || text.contains("\"code\":7")
        || text.contains("\"code\": 7")
        || text.is_empty()
}

fn should_fallback_version(status: u16) -> bool {
    matches!(status, 400 | 404 | 405 | 410 | 415 | 500..=599)
}

// ============================================================================
// Authenticated spclient Jam API client
// ============================================================================

#[derive(Clone)]
pub struct JamClient {
    api: ApiClient,
    sp: SpClient,
}

impl JamClient {
    pub fn new(api: ApiClient) -> Self {
        let sp = SpClient::new(api.clone());
        Self { api, sp }
    }

    async fn send(
        &self,
        method: Method,
        path: &str,
        connection_id: Option<&str>,
        json_body: Option<Vec<u8>>,
    ) -> Result<(u16, Vec<u8>), JamError> {
        let url = format!("{SPCLIENT_BASE}{path}");
        let mut headers: Vec<(&str, String)> = Vec::new();
        if let Ok(ct) = self.sp.client_token_cached().await {
            if !ct.is_empty() {
                headers.push(("client-token", ct));
            }
        }
        if let Some(conn) = connection_id.map(str::trim).filter(|s| !s.is_empty()) {
            headers.push(("spotify-connection-id", conn.to_string()));
            headers.push(("x-spotify-connection-id", conn.to_string()));
        }
        let header_refs: Vec<(&str, &str)> =
            headers.iter().map(|(k, v)| (*k, v.as_str())).collect();

        let res = tokio::time::timeout(
            REQUEST_TIMEOUT,
            self.api.request_raw(method, &url, &header_refs, json_body),
        )
        .await
        .map_err(|_| JamError::Message("Spotify Jam request timed out.".into()))?
        .map_err(|e| match e {
            SpotifyError::MissingToken => JamError::Message("Sign in to use Spotify Jam.".into()),
            _ => JamError::Message("Could not reach Spotify Jam.".into()),
        })?;
        Ok(res)
    }

    /// Fetches the active Jam session if any (`404`/`204` -> `Ok(None)`).
    pub async fn current_session(
        &self,
        local_device_id: Option<&str>,
        connection_id: Option<&str>,
    ) -> Result<Option<JamSession>, JamError> {
        let path = format!(
            "/social-connect/v2/sessions/current{}",
            optional_local_device_query(local_device_id)
        );
        let (status, body) = self.send(Method::GET, &path, connection_id, None).await?;
        if status == 404 || status == 204 || (status < 300 && body.is_empty()) {
            return Ok(None);
        }
        if !(200..300).contains(&status) {
            return Err(JamError::Message(format!(
                "Could not check Jam (HTTP {status})."
            )));
        }
        Ok(Some(parse_session_response(&body)?))
    }

    /// Previews metadata for a Jam by join token. Falls back to `current_session` on 404
    /// when a host previews their own invite link.
    pub async fn session_info(
        &self,
        join_token: &str,
        connection_id: Option<&str>,
    ) -> Result<JamSession, JamError> {
        let token = sanitize_join_token(join_token)
            .ok_or_else(|| JamError::Message("Invalid Jam invite token.".into()))?;
        let path = format!(
            "/social-connect/v2/sessions/info/{}",
            percent_encode(&token)
        );
        let (status, body) = self.send(Method::GET, &path, connection_id, None).await?;
        if (200..300).contains(&status) {
            return parse_session_response(&body);
        }
        if status == 404 {
            if let Ok(Some(cur)) = self.current_session(None, connection_id).await {
                if cur.join_token().as_deref() == Some(token.as_str()) {
                    return Ok(cur);
                }
            }
            return Err(JamError::NotFound);
        }
        Err(JamError::Message(format!(
            "Could not load Jam info (HTTP {status})."
        )))
    }

    /// Starts (or activates) a hosted Spotify Jam (requires Spotify Premium).
    pub async fn start_session(
        &self,
        local_device_id: &str,
        connection_id: Option<&str>,
    ) -> Result<JamSession, JamError> {
        let dev = local_device_id.trim();
        if dev.is_empty() {
            return Err(JamError::Message(
                "Connect is still starting. Try again in a moment.".into(),
            ));
        }
        let path = format!(
            "/social-connect/v2/sessions/current_or_new?activate=true&local_device_id={}&type=REMOTE",
            percent_encode(dev)
        );
        let (status, body) = self.send(Method::GET, &path, connection_id, None).await?;
        if (200..300).contains(&status) {
            return parse_session_response(&body);
        }
        if body_indicates_premium_only(status, &body) {
            return Err(JamError::PremiumRequired);
        }
        Err(JamError::Message(format!(
            "Could not start Jam (HTTP {status})."
        )))
    }

    /// Joins an existing Spotify Jam. If `ListenAndControl` fails with 403 on a Free account,
    /// automatically retries with `ControlOnly` ("Host's speaker") and flags `fell_back_to_control`.
    pub async fn join_session(
        &self,
        join_token: &str,
        local_device_id: &str,
        mode: JamJoinMode,
        connection_id: Option<&str>,
    ) -> Result<JamJoinOutcome, JamError> {
        match self
            .join_session_once(join_token, local_device_id, mode, connection_id)
            .await
        {
            Ok(session) => Ok(JamJoinOutcome {
                session,
                mode,
                fell_back_to_control: false,
            }),
            Err(JamError::PremiumRequired) if mode == JamJoinMode::ListenAndControl => {
                let session = self
                    .join_session_once(
                        join_token,
                        local_device_id,
                        JamJoinMode::ControlOnly,
                        connection_id,
                    )
                    .await?;
                Ok(JamJoinOutcome {
                    session,
                    mode: JamJoinMode::ControlOnly,
                    fell_back_to_control: true,
                })
            }
            Err(e) => Err(e),
        }
    }

    async fn join_session_once(
        &self,
        join_token: &str,
        local_device_id: &str,
        mode: JamJoinMode,
        connection_id: Option<&str>,
    ) -> Result<JamSession, JamError> {
        let token = sanitize_join_token(join_token)
            .ok_or_else(|| JamError::Message("Invalid Jam invite token.".into()))?;
        let dev = local_device_id.trim();
        if dev.is_empty() {
            return Err(JamError::Message(
                "Connect is still starting. Try again in a moment.".into(),
            ));
        }
        let listen = mode == JamJoinMode::ListenAndControl;
        let v3_payload = json!({
            "join_token": token,
            "join_type": "deeplinking",
            "playback_control": if listen { "LISTEN_AND_CONTROL" } else { "CONTROL" },
            "local_device_id": dev,
            "join_attempt_id": generate_uuid_v4(),
            "permission_mode": "FULL",
        });
        let v3_bytes =
            serde_json::to_vec(&v3_payload).map_err(|e| JamError::Message(e.to_string()))?;

        let (mut status, mut body) = self
            .send(
                Method::POST,
                "/social-connect/v3/sessions/join",
                connection_id,
                Some(v3_bytes),
            )
            .await?;

        if !(200..300).contains(&status) && should_fallback_version(status) {
            let pc = if listen {
                "listen_and_control"
            } else {
                "control"
            };
            let v2_path = format!(
                "/social-connect/v2/sessions/join/{}?playback_control={pc}&join_type=deeplinking&local_device_id={}",
                percent_encode(&token),
                percent_encode(dev)
            );
            (status, body) = self
                .send(Method::POST, &v2_path, connection_id, None)
                .await?;
        }

        if (200..300).contains(&status) {
            if status == 204 || body.is_empty() {
                return self
                    .current_session(Some(dev), connection_id)
                    .await?
                    .ok_or(JamError::NotFound);
            }
            return parse_session_response(&body);
        }
        if status == 404 || status == 410 {
            return Err(JamError::NotFound);
        }
        if body_indicates_premium_only(status, &body) {
            return Err(JamError::PremiumRequired);
        }
        Err(JamError::Message(format!(
            "Could not join Jam (HTTP {status})."
        )))
    }

    /// Generates a short `https://spotify.link/...` shareable invite URL, falling back to
    /// `https://open.spotify.com/socialsession/<token>` if `url-dispenser` fails.
    pub async fn generate_invite_link(&self, session: &JamSession) -> Option<String> {
        let token = session.join_token()?;
        let fallback = format!("https://open.spotify.com/socialsession/{token}");
        let payload = json!({
            "spotify_uri": format!("spotify:socialsession:{token}"),
            "custom_data": [
                { "key": "$desktop_url", "value": fallback },
                { "key": "link_preview_template", "value": "social_listening_preview" }
            ],
            "utm_parameters": {
                "utm_source": "copy-link",
                "utm_medium": "desktop"
            }
        });
        let Ok(body) = serde_json::to_vec(&payload) else {
            return Some(fallback);
        };
        if let Ok((status, resp)) = self
            .send(
                Method::POST,
                "/url-dispenser/v1/generate-url",
                None,
                Some(body),
            )
            .await
        {
            if (200..300).contains(&status) {
                if let Ok(v) = serde_json::from_slice::<Value>(&resp) {
                    if let Some(url) = v
                        .get("shareable_url")
                        .or_else(|| v.get("shareableUrl"))
                        .and_then(Value::as_str)
                        .map(str::trim)
                        .filter(|u| u.starts_with("https://"))
                    {
                        return Some(url.to_string());
                    }
                }
            }
        }
        Some(fallback)
    }

    /// Leaves a Jam as a participant (`404` counts as already left).
    pub async fn leave_session(
        &self,
        session_id: &str,
        local_device_id: Option<&str>,
        connection_id: Option<&str>,
    ) -> Result<(), JamError> {
        let sid = session_id.trim();
        if sid.is_empty() {
            return Ok(());
        }
        let enc_id = percent_encode(sid);
        let q = optional_local_device_query(local_device_id);

        let (status, _) = self
            .send(
                Method::POST,
                &format!("/social-connect/v3/sessions/{enc_id}/leave{q}"),
                connection_id,
                None,
            )
            .await?;
        if (200..300).contains(&status) {
            return Ok(());
        }
        if should_fallback_version(status) {
            let (s2, _) = self
                .send(
                    Method::POST,
                    &format!("/social-connect/v2/sessions/{enc_id}/leave{q}"),
                    connection_id,
                    None,
                )
                .await?;
            if (200..300).contains(&s2) || s2 == 404 {
                return Ok(());
            }
            if let Some(dev) = local_device_id.map(str::trim).filter(|s| !s.is_empty()) {
                let (s3, _) = self
                    .send(
                        Method::POST,
                        &format!(
                            "/social-connect/v2/sessions/leave?local_device_id={}",
                            percent_encode(dev)
                        ),
                        connection_id,
                        None,
                    )
                    .await?;
                if (200..300).contains(&s3) || s3 == 404 {
                    return Ok(());
                }
            }
            return Err(JamError::Message(format!(
                "Could not leave Jam (HTTP {s2})."
            )));
        }
        Err(JamError::Message(format!(
            "Could not leave Jam (HTTP {status})."
        )))
    }

    /// Ends a hosted Jam (`404` counts as already ended).
    pub async fn end_session(
        &self,
        session_id: &str,
        local_device_id: Option<&str>,
        connection_id: Option<&str>,
    ) -> Result<(), JamError> {
        let sid = session_id.trim();
        if sid.is_empty() {
            return Ok(());
        }
        let enc_id = percent_encode(sid);
        let q = optional_local_device_query(local_device_id);

        let (status, _) = self
            .send(
                Method::DELETE,
                &format!("/social-connect/v3/sessions/{enc_id}{q}"),
                connection_id,
                None,
            )
            .await?;
        if (200..300).contains(&status) {
            return Ok(());
        }
        if should_fallback_version(status) {
            let (s2, _) = self
                .send(
                    Method::DELETE,
                    &format!("/social-connect/v2/sessions/{enc_id}{q}"),
                    connection_id,
                    None,
                )
                .await?;
            if (200..300).contains(&s2) || s2 == 404 {
                return Ok(());
            }
            return Err(JamError::Message(format!("Could not end Jam (HTTP {s2}).")));
        }
        Err(JamError::Message(format!(
            "Could not end Jam (HTTP {status})."
        )))
    }

    /// Removes a guest from a hosted Jam.
    pub async fn kick_member(
        &self,
        session_id: &str,
        member_id: &str,
        local_device_id: Option<&str>,
        connection_id: Option<&str>,
    ) -> Result<(), JamError> {
        let enc_id = percent_encode(session_id.trim());
        let enc_m = percent_encode(member_id.trim());
        let q = optional_local_device_query(local_device_id);

        let (status, _) = self
            .send(
                Method::POST,
                &format!("/social-connect/v3/sessions/{enc_id}/member/{enc_m}/kick{q}"),
                connection_id,
                None,
            )
            .await?;
        if (200..300).contains(&status) {
            return Ok(());
        }
        if should_fallback_version(status) {
            let (s2, _) = self
                .send(
                    Method::POST,
                    &format!("/social-connect/v2/sessions/{enc_id}/member/{enc_m}/kick{q}"),
                    connection_id,
                    None,
                )
                .await?;
            if (200..300).contains(&s2) {
                return Ok(());
            }
            return Err(JamError::Message(format!(
                "Could not remove member (HTTP {s2})."
            )));
        }
        Err(JamError::Message(format!(
            "Could not remove member (HTTP {status})."
        )))
    }

    /// Toggles guest playback permissions on a hosted Jam.
    /// `queue_only = true` -> guests can only queue songs; `false` -> guests can control playback.
    pub async fn set_queue_only_mode(
        &self,
        queue_only: bool,
        connection_id: Option<&str>,
    ) -> Result<(), JamError> {
        let mode = if queue_only { "enabled" } else { "disabled" };
        let path = format!("/social-connect/v2/sessions/current/queue_only_mode/{mode}");
        let (status, _) = self.send(Method::PUT, &path, connection_id, None).await?;
        if (200..300).contains(&status) {
            Ok(())
        } else {
            Err(JamError::Message(format!(
                "Could not update guest controls (HTTP {status})."
            )))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_all_spotify_jam_links_and_rejects_bad_ones() {
        assert_eq!(
            parse_jam_link("https://open.spotify.com/socialsession/abc123_XYZ", false),
            Some(JamLink::Token("abc123_XYZ".into()))
        );
        assert_eq!(
            parse_jam_link("https://open.spotify.com/intl-de/jam/tok-99", false),
            Some(JamLink::Token("tok-99".into()))
        );
        assert_eq!(
            parse_jam_link("spotify:socialsession:myToken42", false),
            Some(JamLink::Token("myToken42".into()))
        );
        assert_eq!(
            parse_jam_link("spotify.link/abc123", false),
            Some(JamLink::ShortLink("https://spotify.link/abc123".into()))
        );
        assert_eq!(
            parse_jam_link("tok_direct_123", true),
            Some(JamLink::Token("tok_direct_123".into()))
        );
        assert_eq!(
            parse_jam_link("https://evil.example.com/socialsession/abc", false),
            None
        );
        assert_eq!(
            parse_jam_link("https://open.spotify.com/track/123", false),
            None
        );
    }

    #[test]
    fn extracts_token_from_branch_html_body() {
        let html = r#"<html><script>window.location="spotify://socialsession/tok_Html99?si=1"</script></html>"#;
        assert_eq!(
            extract_token_from_html_body(html).as_deref(),
            Some("tok_Html99")
        );
    }

    #[test]
    fn decodes_dual_case_session_and_derives_owner_and_share_url() {
        let raw = json!({
            "timestamp": "1735000000000",
            "sessionId": "sess-1",
            "joinSessionUrl": "hm://social-connect/v2/sessions/join/tok_xyz",
            "sessionOwnerId": "u1",
            "isSessionOwner": true,
            "isActive": true,
            "queueOnlyMode": false,
            "initialSessionType": "REMOTE",
            "sessionMembers": [
                { "id": "u1", "userName": "alice", "displayName": "Alice", "isCurrentUser": true },
                { "id": "u2", "userName": "bob", "displayName": "Bob" }
            ]
        });
        let mut s: JamSession = serde_json::from_value(raw).unwrap();
        s.normalize();
        assert_eq!(s.session_id, "sess-1");
        assert_eq!(s.join_token().as_deref(), Some("tok_xyz"));
        assert_eq!(
            s.share_url().as_deref(),
            Some("https://open.spotify.com/socialsession/tok_xyz")
        );
        assert!(s.session_members[0].is_owner);
        assert!(!s.session_members[1].is_owner);
        assert!(!s.is_inactive_background(false));
    }

    #[test]
    fn filters_inactive_solo_in_person_session() {
        let s = JamSession {
            session_id: "bg-1".into(),
            session_owner_id: "u1".into(),
            is_session_owner: true,
            initial_session_type: JamSessionType::InPerson,
            is_discoverable: false,
            session_members: vec![JamMember {
                id: "u1".into(),
                ..Default::default()
            }],
            ..Default::default()
        };
        assert!(s.is_inactive_background(false));
        assert!(!s.is_inactive_background(true));
    }

    #[test]
    fn decodes_dealer_session_update_with_and_without_hm_prefix() {
        let payload = br#"{"reason":"USER_JOINED","session":{"session_id":"s1","session_owner_id":"u1","session_members":[{"id":"u1","display_name":"Host"}]}}"#;
        assert!(is_jam_dealer_uri("social-connect/v2/session_update"));
        assert!(is_jam_dealer_uri("hm://social-connect/v2/session_update"));
        let u1 = parse_dealer_session_update("social-connect/v2/session_update", payload).unwrap();
        assert_eq!(u1.reason, JamUpdateReason::UserJoined);
        assert_eq!(u1.session.as_ref().unwrap().session_id, "s1");
        assert!(u1.session.as_ref().unwrap().session_members[0].is_owner);
        let u2 =
            parse_dealer_session_update("hm://social-connect/v2/session_update", payload).unwrap();
        assert_eq!(u2.reason, JamUpdateReason::UserJoined);
    }
}
