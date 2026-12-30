//! Apple Music web API client.
//!
//! Two hosts are in play and the distinction matters:
//!
//! | Host | Endpoints |
//! |---|---|
//! | `amp-api.music.apple.com` | everything the **web player** uses, including `extend=extendedAssetUrls` and `l=` |
//! | `api.music.apple.com` | the documented public host; same resources, fewer web-only extras |
//!
//! `amp-api` is the default because lossless discovery needs its extensions. Every
//! request carries the browser `Origin`/`User-Agent` pair Apple expects; without them
//! the host answers `403`.
//!
//! The client never retries blindly: 429 and 5xx are retried with backoff, 401 forces
//! a token refresh once, and 404 is returned as-is because it usually means "not
//! licensed in this storefront".

use std::collections::HashSet;
use std::sync::Arc;
use std::time::Duration;

use am_core::Storefront;
use parking_lot::RwLock;
use reqwest::header::{
    HeaderMap, HeaderValue, ACCEPT, AUTHORIZATION, CONTENT_TYPE, COOKIE, ORIGIN, USER_AGENT,
};
use reqwest::{Client, Method, Response, StatusCode};
use serde::de::DeserializeOwned;

use crate::auth::{self, Credentials};
use crate::error::{AppleError, Result};
use crate::model::{
    AlbumResource, ArtistResource, LyricsBody, LyricsResponse, PlaylistResource, SearchResponse,
    SongResource,
};

/// Web-flavoured API host.
pub const AMP_HOST: &str = "https://amp-api.music.apple.com";
/// Documented public host.
pub const PUBLIC_HOST: &str = "https://api.music.apple.com";
/// Everything requests sends this.
pub const BROWSER_AGENT: &str = "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/124.0.0.0 Safari/537.36";

/// Client configuration.
#[derive(Debug, Clone)]
pub struct ClientConfig {
    pub host: String,
    pub storefront: Storefront,
    /// `l=` for localized metadata.
    pub language: String,
    pub max_retries: u32,
    pub base_backoff: Duration,
    pub timeout: Duration,
}

impl Default for ClientConfig {
    fn default() -> Self {
        Self {
            host: AMP_HOST.to_string(),
            storefront: Storefront::default(),
            language: "en-US".to_string(),
            max_retries: 3,
            base_backoff: Duration::from_millis(400),
            timeout: Duration::from_secs(30),
        }
    }
}

pub struct AppleClient {
    http: Client,
    creds: Arc<RwLock<Credentials>>,
    config: ClientConfig,
    language: RwLock<String>,
}

impl std::fmt::Debug for AppleClient {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AppleClient")
            .field("host", &self.config.host)
            .field("storefront", &self.config.storefront)
            .finish()
    }
}

impl AppleClient {
    pub fn new(mut config: ClientConfig) -> Result<Self> {
        if config.max_retries == 0 {
            config.max_retries = 1;
        }
        let http = Client::builder()
            .timeout(config.timeout)
            .connect_timeout(Duration::from_secs(10))
            .user_agent(BROWSER_AGENT)
            .build()?;
        Ok(Self {
            http,
            creds: Arc::new(RwLock::new(Credentials::new(""))),
            language: RwLock::new(config.language.clone()),
            config,
        })
    }

    /// Tag of the language asked to the catalogue.
    pub fn language(&self) -> String {
        self.language.read().clone()
    }

    /// Later answers come in this language, where the storefront has it.
    pub fn set_language(&self, tag: &str) {
        *self.language.write() = tag.into();
    }

    pub fn config(&self) -> &ClientConfig {
        &self.config
    }

    /// Replaces the credentials (after sign-in or token load).
    pub fn set_credentials(&self, creds: Credentials) {
        *self.creds.write() = creds;
    }

    pub fn credentials(&self) -> Credentials {
        self.creds.read().clone()
    }

    /// Shares the underlying HTTP client (connection pool reuse).
    pub fn http_client(&self) -> Client {
        self.http.clone()
    }

    /// Signs in: scrapes the developer token from the public web bundle.
    ///
    /// This is exactly the flow the web player performs on our behalf, no more.
    pub async fn sign_in(&self) -> Result<()> {
        let html: String = self
            .http
            .get(auth::WEB_ORIGIN)
            .header(USER_AGENT, BROWSER_AGENT)
            .send()
            .await?
            .error_for_status()?
            .text()
            .await?;

        let path = auth::find_bundle_path(&html).ok_or(AppleError::TokenNotFound)?;
        let bundle = auth::bundle_url(&path)?;
        let js: String = self
            .http
            .get(&bundle)
            .header(USER_AGENT, BROWSER_AGENT)
            .send()
            .await?
            .error_for_status()?
            .text()
            .await?;

        let token = auth::find_jwt(&js).ok_or(AppleError::TokenNotFound)?;
        auth::validate_token(&token)?;
        let mut creds = self.creds.write();
        creds.developer_token = token;
        creds.expires_at = auth::jwt_expiry(&creds.developer_token);
        Ok(())
    }

    /// Refreshes the developer token when it is close to expiry.
    pub async fn ensure_token(&self, skew: Duration) -> Result<()> {
        let needs =
            self.creds.read().needs_refresh(skew) || self.creds.read().developer_token.is_empty();
        if needs {
            self.sign_in().await?;
        }
        Ok(())
    }

    /// Attaches the Music-User-Token cookie.
    pub fn set_user_token(&self, user_token: impl Into<String>) {
        self.creds.write().user_token = Some(user_token.into());
    }

    /// Imports the user token out of a raw `Cookie:` header or a Netscape file.
    pub fn import_cookies(&self, text: &str) -> Result<()> {
        let token = auth::user_token_from_netscape(text)
            .or_else(|| auth::user_token_from_cookie(text))
            .ok_or(AppleError::NoUserToken)?;
        self.set_user_token(token);
        Ok(())
    }

    fn headers(&self, needs_account: bool) -> Result<HeaderMap> {
        let creds = self.creds.read();
        let mut headers = HeaderMap::new();
        headers.insert(ACCEPT, HeaderValue::from_static("application/json"));
        headers.insert(ORIGIN, HeaderValue::from_static(auth::WEB_ORIGIN));
        headers.insert(USER_AGENT, HeaderValue::from_static(BROWSER_AGENT));

        let bearer = format!("Bearer {}", creds.developer_token);
        headers.insert(
            AUTHORIZATION,
            HeaderValue::from_str(&bearer).map_err(|e| AppleError::KeySource(e.to_string()))?,
        );

        if needs_account {
            let user = creds.user_token.as_deref().ok_or(AppleError::NoUserToken)?;
            let cookie = format!(
                "media-user-token={user}; itcouid={storefront}",
                storefront = self.config.storefront
            );
            headers.insert(
                COOKIE,
                HeaderValue::from_str(&cookie).map_err(|e| AppleError::KeySource(e.to_string()))?,
            );
        }
        Ok(headers)
    }

    /// URL builder for both API paths and the absolute continuation links
    /// returned by Apple. Continuation links must not be prefixed with the
    /// configured host a second time.
    pub fn url(&self, path: &str) -> String {
        if path.starts_with("https://") || path.starts_with("http://") {
            return path.to_string();
        }
        if let Some(protocol_relative) = path.strip_prefix("//") {
            return format!("https://{protocol_relative}");
        }
        let host = self.config.host.trim_end_matches('/');
        let path = path.trim_start_matches('/');
        format!("{host}/{path}")
    }

    /// Sends `method` to `path` and decodes the json body into `T`.
    pub async fn request<T: DeserializeOwned>(
        &self,
        method: Method,
        path: &str,
        query: &[(&str, String)],
        needs_account: bool,
        body: Option<serde_json::Value>,
    ) -> Result<T> {
        let url = self.url(path);
        let mut attempt = 0u32;
        loop {
            attempt += 1;
            let headers = self.headers(needs_account)?;
            let mut req = self.http.request(method.clone(), &url).headers(headers);
            if !query.is_empty() {
                req = req.query(query);
            }
            if let Some(body) = &body {
                req = req.json(body);
            }
            let resp = match req.send().await {
                Ok(resp) => resp,
                // Reading again does no harm; a change may have got there.
                Err(error) if method == Method::GET && attempt <= self.config.max_retries => {
                    tracing::warn!(%error, "asking Apple again");
                    tokio::time::sleep(self.config.base_backoff * 2u32.pow(attempt - 1)).await;
                    continue;
                }
                Err(error) => return Err(error.into()),
            };
            let status = resp.status();
            if status.is_success() {
                return decode(resp).await;
            }
            if status == StatusCode::UNAUTHORIZED && attempt == 1 {
                // The token may simply be stale.
                self.sign_in().await?;
                continue;
            }
            let retriable = status == StatusCode::TOO_MANY_REQUESTS || status.is_server_error();
            if retriable && attempt <= self.config.max_retries {
                let backoff = self.config.base_backoff * 2u32.pow(attempt - 1);
                tracing::warn!(%status, ?backoff, "retrying Apple request");
                tokio::time::sleep(backoff).await;
                continue;
            }
            let body = resp.text().await.unwrap_or_default();
            return Err(AppleError::Rejected {
                status: status.as_u16(),
                body,
            });
        }
    }

    // -- catalog ---------------------------------------------------------

    /// Fetches a text resource (manifest) with the browser headers.
    pub async fn get_text(&self, url: &str) -> Result<String> {
        let response = self
            .http
            .get(url)
            .headers(self.headers(false)?)
            .send()
            .await?;
        if !response.status().is_success() {
            let status = response.status().as_u16();
            let body = response.text().await.unwrap_or_default();
            return Err(AppleError::Rejected { status, body });
        }
        Ok(response.text().await?)
    }

    /// Full-text search across the configured storefront.
    /// Raw search body, for diagnosing parse errors.
    pub async fn search_json(&self, term: &str, kinds: &str, limit: u32) -> Result<String> {
        let sf = self.config.storefront.0.clone();
        let url = self.url(&format!("/v1/catalog/{sf}/search"));
        let headers = self.headers(false)?;
        let resp = self
            .http
            .request(Method::GET, &url)
            .headers(headers)
            .query(&[
                ("term", term),
                ("types", kinds),
                ("limit", &limit.to_string()),
                ("l", self.language().as_str()),
            ])
            .send()
            .await?;
        Ok(resp.text().await?)
    }

    /// Storefront and language of the catalog requests.
    pub(crate) fn locale(&self) -> (String, String) {
        (self.config.storefront.0.clone(), self.language())
    }

    /// Parses a search body.
    pub fn parse_search(&self, body: &str) -> Result<crate::model::SearchResponseBody> {
        Ok(serde_json::from_str::<SearchResponse>(body)?.body())
    }

    pub async fn search(
        &self,
        term: &str,
        kinds: &str,
        limit: u32,
    ) -> Result<crate::model::SearchResponseBody> {
        let sf = self.config.storefront.0.clone();
        let response: SearchResponse = self
            .request(
                Method::GET,
                &format!("/v1/catalog/{sf}/search"),
                &[
                    ("term", term.to_string()),
                    ("types", kinds.to_string()),
                    ("limit", limit.to_string()),
                    ("l", self.language()),
                ],
                false,
                None,
            )
            .await?;
        Ok(response.body())
    }

    pub async fn song(&self, id: &str) -> Result<SongResource> {
        let sf = self.config.storefront.0.clone();
        let mut list: crate::model::ResourceList<SongResource> = self
            .request(
                Method::GET,
                &format!("/v1/catalog/{sf}/songs/{id}"),
                &[
                    ("extend", "extendedAssetUrls".to_string()),
                    ("l", self.language()),
                ],
                false,
                None,
            )
            .await?;
        list.data
            .pop()
            .ok_or_else(|| AppleError::NoRendition(id.to_string()))
    }

    /// The artists and the album of a catalog song, by id.
    ///
    /// A song that is only in the library of the account has no catalog page:
    /// just the album is given, since the pages of artists are of the catalog.
    pub async fn song_links(&self, id: &str) -> Result<SongLinks> {
        if id.starts_with("i.") {
            let body: serde_json::Value = self
                .request(
                    Method::GET,
                    &format!("/v1/me/library/songs/{id}"),
                    &[("include", "albums".to_string())],
                    true,
                    None,
                )
                .await?;
            return Ok(SongLinks {
                album: SongLinks::parse(&body).album,
                ..SongLinks::default()
            });
        }
        let sf = self.config.storefront.0.clone();
        let body: serde_json::Value = self
            .request(
                Method::GET,
                &format!("/v1/catalog/{sf}/songs/{id}"),
                &[
                    ("include", "artists,albums".to_string()),
                    ("l", self.language()),
                ],
                false,
                None,
            )
            .await?;
        Ok(SongLinks::parse(&body))
    }

    /// The most played songs of a catalog artist.
    pub async fn artist_top_songs(&self, id: &str) -> Result<Vec<SongResource>> {
        let sf = self.config.storefront.0.clone();
        let list: crate::model::ResourceList<SongResource> = self
            .request(
                Method::GET,
                &format!("/v1/catalog/{sf}/artists/{id}/view/top-songs"),
                &[("l", self.language())],
                false,
                None,
            )
            .await?;
        Ok(list.data)
    }

    pub async fn album(&self, id: &str) -> Result<AlbumResource> {
        if id.starts_with("l.") {
            return self.library_album(id).await;
        }
        self.catalog_album(id).await
    }

    /// An album of the account's library. The one of the catalog it comes from
    /// says more about it; an upload has none and is read as it is.
    async fn library_album(&self, id: &str) -> Result<AlbumResource> {
        let path = format!("/v1/me/library/albums/{id}");
        let catalog: Result<crate::model::ResourceList<AlbumResource>> = self
            .request(Method::GET, &format!("{path}/catalog"), &[], true, None)
            .await;
        if let Some(album) = catalog.ok().and_then(|mut list| list.data.pop()) {
            if let Ok(album) = self.catalog_album(&album.id).await {
                return Ok(album);
            }
        }
        let query = [("include", "tracks".to_string()), ("l", self.language())];
        let mut list: crate::model::ResourceList<AlbumResource> =
            self.request(Method::GET, &path, &query, true, None).await?;
        let mut resource = list
            .data
            .pop()
            .ok_or_else(|| AppleError::NoRendition(id.to_string()))?;
        resource.relationships.tracks = self
            .fetch_track_pages(resource.track_list().clone(), true)
            .await?;
        Ok(resource)
    }

    async fn catalog_album(&self, id: &str) -> Result<AlbumResource> {
        let sf = self.config.storefront.0.clone();
        let mut list: crate::model::ResourceList<AlbumResource> = self
            .request(
                Method::GET,
                &format!("/v1/catalog/{sf}/albums/{id}"),
                &[
                    ("include", "tracks".to_string()),
                    ("limit[tracks]", "100".to_string()),
                    ("extend", "editorialNotes".to_string()),
                    ("l", self.language()),
                ],
                false,
                None,
            )
            .await?;
        let resource = list
            .data
            .pop()
            .ok_or_else(|| AppleError::NoRendition(id.to_string()))?;
        self.with_all_album_tracks(resource).await
    }

    pub async fn artist(&self, id: &str) -> Result<ArtistResource> {
        let sf = self.config.storefront.0.clone();
        let mut list: crate::model::ResourceList<ArtistResource> = self
            .request(
                Method::GET,
                &format!("/v1/catalog/{sf}/artists/{id}"),
                &[("l", self.language())],
                false,
                None,
            )
            .await?;
        list.data
            .pop()
            .ok_or_else(|| AppleError::NoRendition(id.to_string()))
    }

    /// Every playlist of the signed-in account, `limit` (at most 100) per request.
    /// `extend=trackCount` returns each size without downloading any track.
    pub async fn library_playlists(&self, limit: u32) -> Result<Vec<PlaylistResource>> {
        let query = [
            ("limit", limit.to_string()),
            ("extend", "trackCount".to_string()),
        ];
        let mut path = "/v1/me/library/playlists".to_string();
        let mut playlists = Vec::new();
        let mut seen = HashSet::new();
        while seen.insert(path.clone()) {
            let list: crate::model::ResourceList<PlaylistResource> =
                self.request(Method::GET, &path, &query, true, None).await?;
            playlists.extend(list.data);
            let Some(next) = list.next else { break };
            path = next;
        }
        Ok(playlists)
    }

    pub async fn playlist(&self, id: &str) -> Result<PlaylistResource> {
        let resource = self.playlist_first_page(id).await?;
        self.with_all_playlist_tracks(resource, is_library_playlist_id(id))
            .await
    }

    /// First page of a catalog or personal playlist. The UI uses this to show tracks
    /// immediately instead of waiting for every page of a large playlist.
    pub async fn playlist_first_page(&self, id: &str) -> Result<PlaylistResource> {
        if is_library_playlist_id(id) {
            return self.library_playlist_first_page(id).await;
        }
        let sf = self.config.storefront.0.clone();
        let mut list: crate::model::ResourceList<PlaylistResource> = self
            .request(
                Method::GET,
                &format!("/v1/catalog/{sf}/playlists/{id}"),
                &[
                    ("include", "tracks".to_string()),
                    ("limit[tracks]", "100".to_string()),
                    ("extend", "trackCount".to_string()),
                    ("l", self.language()),
                ],
                false,
                None,
            )
            .await?;
        let resource = list
            .data
            .pop()
            .ok_or_else(|| AppleError::NoRendition(id.to_string()))?;
        Ok(resource)
    }

    /// One of the signed-in account's own playlists, including every track page.
    pub async fn library_playlist(&self, id: &str) -> Result<PlaylistResource> {
        let resource = self.library_playlist_first_page(id).await?;
        self.with_all_playlist_tracks(resource, true).await
    }

    async fn library_playlist_first_page(&self, id: &str) -> Result<PlaylistResource> {
        let mut list: crate::model::ResourceList<PlaylistResource> = self
            .request(
                Method::GET,
                &format!("/v1/me/library/playlists/{id}"),
                &[
                    ("include", "tracks".to_string()),
                    // The catalog twin carries format and explicit flag.
                    ("include[library-songs]", "catalog".to_string()),
                    ("limit[tracks]", "100".to_string()),
                    ("extend", "trackCount".to_string()),
                    ("l", self.language()),
                ],
                true,
                None,
            )
            .await?;
        let resource = list
            .data
            .pop()
            .ok_or_else(|| AppleError::NoRendition(id.to_string()))?;
        Ok(resource)
    }

    /// One relative `next` page returned by a playlist relationship.
    pub async fn playlist_track_page(
        &self,
        next: &str,
        needs_account: bool,
    ) -> Result<crate::model::ResourceList<SongResource>> {
        // Apple's `next` link drops the include of the first page.
        let mut query = Vec::new();
        if needs_account && !next.contains("include") {
            query.push(("include", "catalog".to_string()));
        }
        // Apple sometimes answers 404 "No related resources" for a page that
        // exists, so ask again before losing the rest of the playlist.
        let mut attempt = 0u32;
        loop {
            let page = self
                .request(Method::GET, next, &query, needs_account, None)
                .await;
            match page {
                Err(AppleError::Rejected { status: 404, .. })
                    if attempt < self.config.max_retries =>
                {
                    tokio::time::sleep(self.config.base_backoff * 2u32.pow(attempt)).await;
                    attempt += 1;
                }
                other => return other,
            }
        }
    }

    /// The next block of a playlist: up to [`PARALLEL_PAGES`] pages fetched at
    /// once and joined in order, when `total` says where the playlist ends.
    pub async fn playlist_track_block(
        &self,
        next: &str,
        total: Option<u32>,
        needs_account: bool,
    ) -> Result<crate::model::ResourceList<SongResource>> {
        let paths = block_paths(next, total);
        let pages = futures_util::future::join_all(
            paths
                .iter()
                .map(|path| self.playlist_track_page(path, needs_account)),
        )
        .await;
        let mut block = crate::model::ResourceList::default();
        for page in pages {
            let page = page?;
            block.data.extend(page.data);
            block.next = page.next;
            // `trackCount` can exceed what Apple serves: the pages asked past
            // the last one answer 404 and must not discard the block.
            if block.next.is_none() {
                break;
            }
        }
        Ok(block)
    }

    async fn with_all_album_tracks(&self, mut resource: AlbumResource) -> Result<AlbumResource> {
        let tracks = self
            .fetch_track_pages(resource.track_list().clone(), false)
            .await?;
        resource.relationships.tracks = tracks;
        Ok(resource)
    }

    async fn with_all_playlist_tracks(
        &self,
        mut resource: PlaylistResource,
        needs_account: bool,
    ) -> Result<PlaylistResource> {
        let tracks = self
            .fetch_track_pages(resource.track_list().clone(), needs_account)
            .await?;
        resource.relationships.tracks = tracks;
        Ok(resource)
    }

    /// Follows Apple's relative `next` links without dropping tracks after the first
    /// hundred. A repeated link is ignored rather than spinning forever on a bad proxy.
    async fn fetch_track_pages(
        &self,
        first: crate::model::ResourceList<SongResource>,
        needs_account: bool,
    ) -> Result<crate::model::ResourceList<SongResource>> {
        let mut result = crate::model::ResourceList {
            data: first.data,
            next: None,
            href: first.href,
        };
        let mut next = first.next;
        let mut seen = HashSet::new();
        while let Some(path) = next {
            if !seen.insert(path.clone()) {
                tracing::warn!(%path, "Apple playlist pagination loop ignored");
                break;
            }
            let page = self.playlist_track_page(&path, needs_account).await?;
            result.data.extend(page.data);
            next = page.next;
        }
        Ok(result)
    }

    /// Personalized recommendations (needs the account cookie).
    pub async fn recommendations(&self) -> Result<serde_json::Value> {
        self.request(Method::GET, "/v1/me/recommendations", &[], true, None)
            .await
    }

    /// Recently played items.
    pub async fn recently_played(&self, limit: u32) -> Result<serde_json::Value> {
        self.request(
            Method::GET,
            "/v1/me/recent/played",
            &[("limit", limit.to_string())],
            true,
            None,
        )
        .await
    }

    /// Publishes a MusicKit play-activity descriptor.
    ///
    /// This is a telemetry write, not the unverified `/v1/me/recent/played`
    /// read endpoint. The descriptor is built by [`crate::activity`], while
    /// authentication stays in the explicit MusicKit headers. A 401 refreshes
    /// the developer token once; telemetry is never retried blindly on 5xx.
    pub async fn send_play_activity(&self, body: serde_json::Value) -> Result<()> {
        self.send_play_activity_to(crate::activity::ACTIVITY_URL, body)
            .await
    }

    async fn send_play_activity_to(&self, url: &str, body: serde_json::Value) -> Result<()> {
        let mut attempt = 0u32;
        loop {
            attempt += 1;
            let creds = self.creds.read().clone();
            let user = creds.user_token.as_deref().ok_or(AppleError::NoUserToken)?;
            let bearer = format!("Bearer {}", creds.developer_token);
            let mut headers = HeaderMap::new();
            headers.insert(ACCEPT, HeaderValue::from_static("application/json"));
            headers.insert(CONTENT_TYPE, HeaderValue::from_static("application/json"));
            headers.insert(ORIGIN, HeaderValue::from_static(auth::WEB_ORIGIN));
            headers.insert(USER_AGENT, HeaderValue::from_static(BROWSER_AGENT));
            headers.insert(
                AUTHORIZATION,
                HeaderValue::from_str(&bearer).map_err(|e| AppleError::KeySource(e.to_string()))?,
            );
            headers.insert(
                "media-user-token",
                HeaderValue::from_str(user).map_err(|e| AppleError::KeySource(e.to_string()))?,
            );

            let response = self
                .http
                .post(url)
                .headers(headers)
                .json(&body)
                .send()
                .await?;
            let status = response.status();
            if status.is_success() {
                return Ok(());
            }
            if status == StatusCode::UNAUTHORIZED && attempt == 1 {
                self.sign_in().await?;
                continue;
            }
            // Telemetry responses can contain account-related diagnostics;
            // keep them out of logs and errors. The status is sufficient for
            // the best-effort recent-played writer.
            return Err(AppleError::Rejected {
                status: status.as_u16(),
                body: String::new(),
            });
        }
    }

    // -- account ---------------------------------------------------------

    /// Library songs, page by page.
    pub async fn library_songs(
        &self,
        limit: u32,
        offset: u32,
    ) -> Result<crate::model::ResourceList<SongResource>> {
        self.request(
            Method::GET,
            "/v1/me/library/songs",
            &[("limit", limit.to_string()), ("offset", offset.to_string())],
            true,
            None,
        )
        .await
    }

    /// Finds the library song (`i.*`) of a catalogue ID.
    ///
    /// Uses the mapping learnt from the library answers already read; if needed, reads
    /// the pages of the library. Returns `None` when the song isn't there.
    pub async fn library_id_for_catalog(&self, catalog_id: &str) -> Option<String> {
        crate::webplay::library_id(self, catalog_id).await
    }

    pub async fn add_library_song(&self, id: &str) -> Result<serde_json::Value> {
        self.request(
            Method::POST,
            "/v1/me/library",
            &[("ids[songs]", id.to_string())],
            true,
            None,
        )
        .await
    }

    /// Adds a whole catalog resource to the account's library: `kind` is
    /// `albums` or `playlists`.
    pub async fn add_library_collection(&self, kind: &str, id: &str) -> Result<()> {
        let _: serde_json::Value = self
            .request(
                Method::POST,
                "/v1/me/library",
                &[(&format!("ids[{kind}]"), id.to_string())],
                true,
                None,
            )
            .await?;
        Ok(())
    }

    /// Removes a song from the library of the account. It is what the official web
    /// player does: for the user's own songs the ID is the resource one, `i.…`.
    pub async fn delete_library_song(&self, id: &str) -> Result<()> {
        let _: serde_json::Value = self
            .request(
                Method::DELETE,
                &format!("/v1/me/library/songs/{id}"),
                &[],
                true,
                None,
            )
            .await?;
        Ok(())
    }

    /// Favourite / unfavourite a song. A favourite is a song rated
    /// [`LOVE`](crate::track_actions::LOVE).
    pub async fn set_favourite(&self, song_id: &str, favourite: bool) -> Result<()> {
        if favourite {
            return self.rate_song(song_id, crate::track_actions::LOVE).await;
        }
        let kind = if song_id.starts_with("i.") {
            "library-songs"
        } else {
            "songs"
        };
        let path = format!("/v1/me/ratings/{kind}/{song_id}");
        let removed = self
            .request::<serde_json::Value>(Method::DELETE, &path, &[], true, None)
            .await;
        match removed {
            // It had no rating: already what was asked for.
            Err(AppleError::Rejected { status: 404, .. }) => {}
            other => {
                other?;
            }
        }
        Ok(())
    }

    /// Ratings for a batch of song ids. Apple does not expose a separate
    /// favourites listing: a positive rating is the favourite state.
    pub async fn song_ratings(&self, ids: &[String]) -> Result<serde_json::Value> {
        let (catalog, library): (Vec<String>, Vec<String>) =
            ids.iter().cloned().partition(|id| !id.starts_with("i."));
        let mut data = Vec::new();
        if !catalog.is_empty() {
            let response: serde_json::Value = self
                .request(
                    Method::GET,
                    "/v1/me/ratings/songs",
                    &[("ids", catalog.join(","))],
                    true,
                    None,
                )
                .await?;
            data.extend(response["data"].as_array().into_iter().flatten().cloned());
        }
        if !library.is_empty() {
            let response: serde_json::Value = self
                .request(
                    Method::GET,
                    "/v1/me/ratings/library-songs",
                    &[("ids", library.join(","))],
                    true,
                    None,
                )
                .await?;
            data.extend(response["data"].as_array().into_iter().flatten().cloned());
        }
        Ok(serde_json::json!({ "data": data }))
    }

    /// Id of the account's "Favourite Songs" playlist, `None` when there is
    /// none. Apple names it in the account's language, so it is recognised by
    /// its `favorited` tag, which is sent only when asked for on every page.
    pub async fn favourite_songs_playlist(&self) -> Result<Option<String>> {
        let query = [
            ("limit", "100".to_string()),
            ("extend[library-playlists]", "tags".to_string()),
        ];
        let mut path = "/v1/me/library/playlists".to_string();
        let mut seen = HashSet::new();
        while seen.insert(path.clone()) {
            let list: crate::model::ResourceList<PlaylistResource> =
                self.request(Method::GET, &path, &query, true, None).await?;
            let tagged = list.data.into_iter().find(|playlist| {
                playlist
                    .attributes
                    .tags
                    .iter()
                    .any(|tag| tag == "favorited")
            });
            if let Some(playlist) = tagged {
                return Ok(Some(playlist.id));
            }
            let Some(next) = list.next else { break };
            path = next;
        }
        Ok(None)
    }

    // -- lyrics ----------------------------------------------------------

    /// Timed lyrics: word-by-word TTML when Apple has it, line-by-line otherwise.
    pub async fn lyrics(&self, song_id: &str) -> Result<LyricsBody> {
        match self.lyrics_from("syllable-lyrics", song_id).await {
            Ok(body) if body.ttml.is_some() => Ok(body),
            _ => absent_as_empty(self.lyrics_from("lyrics", song_id).await),
        }
    }

    /// The line-by-line variant only, for when the word-by-word document cannot
    /// be read.
    pub async fn line_lyrics(&self, song_id: &str) -> Result<LyricsBody> {
        absent_as_empty(self.lyrics_from("lyrics", song_id).await)
    }

    async fn lyrics_from(&self, kind: &str, song_id: &str) -> Result<LyricsBody> {
        let sf = self.config.storefront.0.clone();
        // Lyrics are part of the subscription: without the account token Apple
        // refuses the request.
        let response: LyricsResponse = self
            .request(
                Method::GET,
                &format!("/v1/catalog/{sf}/songs/{song_id}/{kind}"),
                // TTML is the default; the endpoint rejects an `ext` parameter.
                &[("l", self.language())],
                true,
                None,
            )
            .await?;
        Ok(response.into_body())
    }
}

/// Apple answers 404 ("No related resources") for a song without lyrics. That
/// is an ordinary answer, not a failure.
fn absent_as_empty(result: Result<LyricsBody>) -> Result<LyricsBody> {
    match result {
        Err(AppleError::Rejected { status: 404, .. }) => Ok(LyricsBody::default()),
        other => other,
    }
}

/// Playlist pages requested at once.
const PARALLEL_PAGES: usize = 6;

/// `next` and the pages after it that `total` says exist. Apple pages playlists
/// by a plain `offset` in steps of 100.
fn block_paths(next: &str, total: Option<u32>) -> Vec<String> {
    let single = || vec![next.to_string()];
    let (Some(total), Some((head, tail))) = (total, next.split_once("offset=")) else {
        return single();
    };
    let end = tail.find('&').unwrap_or(tail.len());
    let Ok(offset) = tail[..end].parse::<u32>() else {
        return single();
    };
    let rest = &tail[end..];
    let mut paths = single();
    paths.extend(
        (1u32..)
            .map(|page| offset.saturating_add(page * 100))
            .take_while(|at| *at < total)
            .take(PARALLEL_PAGES - 1)
            .map(|at| format!("{head}offset={at}{rest}")),
    );
    paths
}

fn is_library_playlist_id(id: &str) -> bool {
    id.starts_with("p.")
}

async fn decode<T: DeserializeOwned>(response: Response) -> Result<T> {
    let bytes = response.bytes().await?;
    // Changes to the library are answered with no body at all.
    let body: &[u8] = if bytes.is_empty() { b"null" } else { &bytes };
    Ok(serde_json::from_slice(body)?)
}

/// Catalog ids behind the names a song shows.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SongLinks {
    /// Id and name of each artist, in the order Apple lists them.
    pub artists: Vec<(String, String)>,
    /// Url template (`{w}x{h}`) of each artist's picture, same order as
    /// `artists`; `None` where Apple lists none.
    pub artist_pictures: Vec<Option<String>>,
    pub album: Option<String>,
    /// Apple Music web page of the song, the link to share.
    pub url: Option<String>,
}

impl SongLinks {
    fn parse(body: &serde_json::Value) -> Self {
        let related = &body["data"][0]["relationships"];
        let list = |key: &str| related[key]["data"].as_array().into_iter().flatten();
        Self {
            artist_pictures: list("artists")
                .filter(|artist| artist["attributes"]["name"].is_string())
                .map(|artist| {
                    artist["attributes"]["artwork"]["url"]
                        .as_str()
                        .map(str::to_string)
                })
                .collect(),
            url: body["data"][0]["attributes"]["url"]
                .as_str()
                .map(str::to_string),
            artists: list("artists")
                .filter_map(|artist| {
                    Some((
                        artist["id"].as_str()?.to_string(),
                        artist["attributes"]["name"].as_str()?.to_string(),
                    ))
                })
                .collect(),
            album: list("albums")
                .find_map(|album| album["id"].as_str())
                .map(str::to_string),
        }
    }
}

#[cfg(test)]
mod song_links_tests {
    use super::SongLinks;

    #[test]
    fn reads_artists_and_album_and_tolerates_their_absence() {
        let body = serde_json::json!({"data": [{"relationships": {
            "artists": {"data": [
                {"id": "1", "attributes": {"name": "One"}},
                {"id": "2", "attributes": {"name": "Due"}}
            ]},
            "albums": {"data": [{"id": "9"}]}
        }}]});
        let links = SongLinks::parse(&body);
        assert_eq!(links.artists.len(), 2);
        assert_eq!(links.artists[1], ("2".into(), "Due".into()));
        assert_eq!(links.album.as_deref(), Some("9"));
        assert_eq!(
            SongLinks::parse(&serde_json::json!({})),
            SongLinks::default()
        );
    }
}

/// Builds the `Cookie` value Apple expects for a storefront.
pub fn account_cookie(user_token: &str, storefront: &Storefront) -> String {
    format!("media-user-token={user_token}; itcouid={storefront}")
}

#[cfg(test)]
mod tests {
    #[test]
    fn a_song_without_lyrics_is_not_an_error() {
        let rejected = |status| {
            super::absent_as_empty(Err(super::AppleError::Rejected {
                status,
                body: String::new(),
            }))
        };
        assert!(rejected(404).is_ok_and(|body| body.ttml.is_none() && body.lines.is_empty()));
        assert!(rejected(403).is_err());
    }

    use super::*;

    #[test]
    fn url_concatenates_host_and_path() {
        let client = AppleClient::new(ClientConfig::default()).expect("client");
        assert_eq!(
            client.url("/v1/catalog/us/songs/1"),
            "https://amp-api.music.apple.com/v1/catalog/us/songs/1"
        );
        assert_eq!(
            client.url("v1/catalog/us/songs/1"),
            "https://amp-api.music.apple.com/v1/catalog/us/songs/1"
        );
        assert_eq!(
            client.url("https://amp-api.music.apple.com/v1/me/stations/next-tracks/ra.1?offset=10"),
            "https://amp-api.music.apple.com/v1/me/stations/next-tracks/ra.1?offset=10"
        );
        assert_eq!(
            client.url("//amp-api.music.apple.com/v1/me/stations/next-tracks/ra.1?offset=10"),
            "https://amp-api.music.apple.com/v1/me/stations/next-tracks/ra.1?offset=10"
        );
    }

    #[test]
    fn account_cookies_include_storefront() {
        assert_eq!(
            account_cookie("abc", &Storefront::new("it")),
            "media-user-token=abc; itcouid=it"
        );
    }

    #[test]
    fn playlist_blocks_stop_at_the_last_page() {
        assert_eq!(
            super::block_paths("/t?offset=100", Some(315)),
            ["/t?offset=100", "/t?offset=200", "/t?offset=300"]
        );
        assert_eq!(
            super::block_paths("/t?offset=100&l=it", Some(2000)).len(),
            6
        );
        assert_eq!(
            super::block_paths("/t?offset=100&l=it", Some(2000))[5],
            "/t?offset=600&l=it"
        );
        assert_eq!(super::block_paths("/t?offset=100", None), ["/t?offset=100"]);
    }

    #[test]
    fn personal_playlist_ids_are_not_catalog_ids() {
        assert!(is_library_playlist_id("p.8Wx6L7ZUM0b8WRr"));
        assert!(!is_library_playlist_id("pl.u-example"));
    }

    #[test]
    fn missing_user_token_is_reported() {
        let client = AppleClient::new(ClientConfig::default()).expect("client");
        assert!(client.headers(true).is_err());
    }

    #[tokio::test]
    async fn personal_playlist_uses_library_api_and_follows_track_pages() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("test server");
        let address = listener.local_addr().expect("server address");
        let bodies = vec![
            serde_json::json!({
                "data": [{
                    "id": "p.1",
                    "attributes": {"name": "Personal"},
                    "relationships": {"tracks": {
                        "data": [{
                            "id": "i.one",
                            "type": "library-songs",
                            "attributes": {
                                "name": "One",
                                "playParams": {"catalogId": "101", "isLibrary": true}
                            }
                        }],
                        "next": "/v1/me/library/playlists/p.1/tracks?offset=1"
                    }}
                }]
            })
            .to_string(),
            serde_json::json!({
                "data": [{"id": "102", "attributes": {"name": "Two"}}]
            })
            .to_string(),
        ];
        let server = tokio::spawn(async move {
            let mut requests = Vec::new();
            for body in bodies {
                let (mut socket, _) = listener.accept().await.expect("connection");
                let mut buffer = [0u8; 4096];
                let read = socket.read(&mut buffer).await.expect("request");
                let request = String::from_utf8_lossy(&buffer[..read]);
                requests.push(request.lines().next().unwrap_or_default().to_string());
                let response = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    body.len(),
                    body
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
            timeout: Duration::from_secs(2),
            ..ClientConfig::default()
        })
        .expect("client");
        client.set_credentials(Credentials::new("developer"));
        client.set_user_token("user");
        let playlist = client.playlist("p.1").await.expect("playlist");
        let tracks = playlist.track_list();
        assert_eq!(tracks.data.len(), 2);
        assert_eq!(tracks.data[0].to_track().id.as_str(), "101");
        assert_eq!(tracks.data[1].to_track().id.as_str(), "102");
        assert!(tracks.next.is_none());

        let requests = server.await.expect("server task");
        assert!(requests[0].starts_with("GET /v1/me/library/playlists/p.1?"));
        assert!(requests[1]
            .starts_with("GET /v1/me/library/playlists/p.1/tracks?offset=1&include=catalog "));
    }

    #[tokio::test]
    async fn a_spurious_404_on_a_playlist_page_is_retried() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("test server");
        let address = listener.local_addr().expect("server address");
        tokio::spawn(async move {
            for (status, body) in [("404 Not Found", "{}"), ("200 OK", r#"{"data":[]}"#)] {
                let (mut socket, _) = listener.accept().await.expect("connection");
                let mut buffer = [0u8; 4096];
                let _ = socket.read(&mut buffer).await.expect("request");
                let response = format!(
                    "HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                socket
                    .write_all(response.as_bytes())
                    .await
                    .expect("response");
            }
        });

        let client = AppleClient::new(ClientConfig {
            host: format!("http://{address}"),
            timeout: Duration::from_secs(2),
            ..ClientConfig::default()
        })
        .expect("client");
        client.set_credentials(Credentials::new("developer"));
        client.set_user_token("user");
        client
            .playlist_track_page("/t?offset=100", true)
            .await
            .expect("page after retry");
    }

    #[tokio::test]
    async fn play_activity_uses_musickit_headers_and_json_envelope() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("test server");
        let address = listener.local_addr().expect("server address");
        let server = tokio::spawn(async move {
            let (mut socket, _) = listener.accept().await.expect("connection");
            let mut buffer = [0u8; 8192];
            let read = socket.read(&mut buffer).await.expect("request");
            let request = String::from_utf8_lossy(&buffer[..read]).into_owned();
            socket
                .write_all(
                    b"HTTP/1.1 204 No Content
Content-Length: 0
Connection: close

",
                )
                .await
                .expect("response");
            request
        });
        let client = AppleClient::new(ClientConfig {
            host: format!("http://{address}"),
            timeout: Duration::from_secs(2),
            ..ClientConfig::default()
        })
        .expect("client");
        client.set_credentials(Credentials::new("developer"));
        client.set_user_token("user");
        let body = serde_json::json!({
            "client_id": "JSCLIENT",
            "event_type": "JSPLAY",
            "data": [{"event-type": 1, "ids": {"subscription-adam-id": "123"}}]
        });
        client
            .send_play_activity_to(&format!("http://{address}/play"), body)
            .await
            .expect("activity");
        let request = server.await.expect("server task");
        assert!(request.starts_with("POST /play "));
        assert!(request
            .to_ascii_lowercase()
            .contains("authorization: bearer developer"));
        assert!(request
            .to_ascii_lowercase()
            .contains("media-user-token: user"));
        assert!(request
            .to_ascii_lowercase()
            .contains("content-type: application/json"));
        assert!(request.contains("\"event-type\":1"));
    }

    #[tokio::test]
    async fn delete_library_song_uses_the_web_player_endpoint() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("test server");
        let address = listener.local_addr().expect("server address");
        let server = tokio::spawn(async move {
            let (mut socket, _) = listener.accept().await.expect("connection");
            let mut buffer = [0u8; 4096];
            let read = socket.read(&mut buffer).await.expect("request");
            let request = String::from_utf8_lossy(&buffer[..read]).into_owned();
            socket
                .write_all(
                    b"HTTP/1.1 204 No Content\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                )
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
        client
            .delete_library_song("i.custom")
            .await
            .expect("delete");

        let request = server.await.expect("server task");
        assert!(request.starts_with("DELETE /v1/me/library/songs/i.custom "));
    }

    /// Sets or removes a favourite against a server that answers `status`, and
    /// returns the request it got.
    async fn favourite_request(id: &str, favourite: bool, status: &str) -> (String, Result<()>) {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("test server");
        let address = listener.local_addr().expect("server address");
        let answer = format!("HTTP/1.1 {status}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n");
        let server = tokio::spawn(async move {
            let (mut socket, _) = listener.accept().await.expect("connection");
            let mut request = String::new();
            let mut buffer = [0u8; 4096];
            // The body may come after the headers.
            loop {
                let read = socket.read(&mut buffer).await.expect("request");
                request.push_str(&String::from_utf8_lossy(&buffer[..read]));
                let whole = request.starts_with("DELETE") || request.ends_with('}');
                if read == 0 || whole {
                    break;
                }
            }
            socket.write_all(answer.as_bytes()).await.expect("response");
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
        let result = client.set_favourite(id, favourite).await;
        (server.await.expect("server task"), result)
    }

    #[tokio::test]
    async fn a_favourite_is_sent_with_its_rating() {
        for (id, kind) in [("42", "songs"), ("i.own", "library-songs")] {
            let (request, result) = favourite_request(id, true, "200 OK").await;
            result.expect("favourite");
            assert!(request.starts_with(&format!("PUT /v1/me/ratings/{kind}/{id} ")));
            let body = request.split("\r\n\r\n").nth(1).expect("body");
            let body: serde_json::Value = serde_json::from_str(body).expect("json");
            assert_eq!(body["type"], "rating");
            assert_eq!(body["attributes"]["value"], 1);
        }
    }

    #[tokio::test]
    async fn a_song_that_was_no_favourite_can_be_removed() {
        for status in ["204 No Content", "404 Not Found"] {
            let (request, result) = favourite_request("42", false, status).await;
            result.expect(status);
            assert!(request.starts_with("DELETE /v1/me/ratings/songs/42 "));
        }
        let (_, refused) = favourite_request("42", false, "403 Forbidden").await;
        assert!(refused.is_err());
    }
}
