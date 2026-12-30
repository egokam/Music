//! Wire models of the Apple Music web API.
//!
//! Only the fields the client actually uses are declared; `serde` ignores the rest.
//! The structural point is that the *quality of a rendition* is read from the
//! manifest, never inferred from the track: `attributes.extended_asset_urls` only
//! gives us the entry point.

use am_core::{
    Album, AlbumAbout, Artwork, AudioBadge, Id, QualityTier, SourceQuality, Track, TrackInfo,
};
use serde::{Deserialize, Serialize};

/// Attribute block of a song resource.
#[derive(Debug, Clone, Default, Deserialize, Serialize)]
#[serde(default)]
pub struct SongAttributes {
    pub name: String,
    #[serde(rename = "artistName")]
    pub artist_name: String,
    #[serde(rename = "albumName")]
    pub album_name: String,
    #[serde(rename = "durationInMillis")]
    pub duration_in_millis: Option<u64>,
    #[serde(rename = "trackNumber")]
    pub track_number: Option<u32>,
    #[serde(rename = "discNumber")]
    pub disc_number: Option<u32>,
    #[serde(rename = "genreNames")]
    pub genre_names: Vec<String>,
    #[serde(rename = "releaseDate")]
    pub release_date: Option<String>,
    #[serde(rename = "hasLyrics")]
    pub has_lyrics: Option<bool>,
    pub isrc: Option<String>,
    pub artwork: Option<ArtworkUrl>,
    #[serde(rename = "extendedAssetUrls")]
    pub extended_asset_urls: Option<ExtendedAssetUrls>,
    #[serde(rename = "playParams")]
    pub play_params: Option<PlayParams>,
    pub url: Option<String>,
    /// `explicit` or `clean`; absent otherwise.
    #[serde(rename = "contentRating")]
    pub content_rating: Option<String>,
    #[serde(rename = "audioTraits")]
    pub audio_traits: Vec<String>,
}

/// The catalog twin of a library song, when asked with `include=catalog`.
#[derive(Debug, Clone, Default, Deserialize, Serialize)]
#[serde(default)]
pub struct SongRelationships {
    pub catalog: ResourceList<SongResource>,
    /// Album relationships returned by catalog and library song responses.
    /// Apple uses both spellings in different API versions.
    #[serde(default)]
    pub albums: ResourceList<AlbumResource>,
    #[serde(default)]
    pub album: ResourceList<AlbumResource>,
}

#[derive(Debug, Clone, Default, Deserialize, Serialize)]
#[serde(default)]
pub struct ExtendedAssetUrls {
    /// Enhanced HLS master playlist. This is the lossless one.
    #[serde(rename = "enhancedHls")]
    pub enhanced_hls: Option<String>,
    /// Preview (AAC) asset.
    pub plus: Option<String>,
}

#[derive(Debug, Clone, Default, Deserialize, Serialize)]
#[serde(default)]
pub struct PlayParams {
    pub id: Option<String>,
    pub kind: Option<String>,
    #[serde(rename = "catalogId")]
    pub catalog_id: Option<String>,
    #[serde(rename = "globalId")]
    pub global_id: Option<String>,
    #[serde(rename = "isLibrary")]
    pub is_library: Option<bool>,
}

/// Artwork descriptor: `url` contains `{w}`/`{h}` placeholders.
#[derive(Debug, Clone, Default, Deserialize, Serialize)]
#[serde(default)]
pub struct ArtworkUrl {
    pub url: String,
    pub width: Option<u32>,
    pub height: Option<u32>,
    #[serde(rename = "bgColor")]
    pub bg_color: Option<String>,
}

impl ArtworkUrl {
    /// The best size Apple serves by default.
    pub fn to_artwork(&self) -> Artwork {
        Artwork {
            // The editorial pages leave the shape and the format open too.
            url_template: self.url.replace("{c}", "bb").replace("{f}", "jpg"),
            width: self.width,
            height: self.height,
        }
    }
}

#[derive(Debug, Clone, Default, Deserialize, Serialize)]
pub struct SongResource {
    pub id: String,
    #[serde(rename = "type")]
    pub kind: Option<String>,
    #[serde(default)]
    pub attributes: SongAttributes,
    #[serde(default)]
    pub relationships: SongRelationships,
}

/// Album resource (only what browsing needs).
#[derive(Debug, Clone, Default, Deserialize, Serialize)]
pub struct AlbumResource {
    pub id: String,
    #[serde(default)]
    pub attributes: AlbumAttributes,
    #[serde(default)]
    pub relationships: ResourceRelationships,
}

#[derive(Debug, Clone, Default, Deserialize, Serialize)]
#[serde(default)]
pub struct AlbumAttributes {
    pub name: String,
    #[serde(rename = "artistName")]
    pub artist_name: String,
    #[serde(rename = "trackCount")]
    pub track_count: Option<u32>,
    #[serde(rename = "releaseDate")]
    pub release_date: Option<String>,
    pub artwork: Option<ArtworkUrl>,
    #[serde(default)]
    pub tracks: ResourceList<SongResource>,
    #[serde(rename = "genreNames")]
    pub genre_names: Vec<String>,
    #[serde(rename = "audioTraits")]
    pub audio_traits: Vec<String>,
    #[serde(rename = "editorialNotes")]
    pub editorial_notes: Option<Description>,
    pub copyright: Option<String>,
    pub url: Option<String>,
}

#[derive(Debug, Clone, Default, Deserialize, Serialize)]
pub struct ArtistResource {
    pub id: String,
    #[serde(default)]
    pub attributes: ArtistAttributes,
}

#[derive(Debug, Clone, Default, Deserialize, Serialize)]
#[serde(default)]
pub struct ArtistAttributes {
    pub name: String,
    pub artwork: Option<ArtworkUrl>,
    #[serde(rename = "genreNames")]
    pub genre_names: Vec<String>,
}

#[derive(Debug, Clone, Default, Deserialize, Serialize)]
pub struct PlaylistResource {
    pub id: String,
    #[serde(default)]
    pub attributes: PlaylistAttributes,
    #[serde(default)]
    pub relationships: ResourceRelationships,
}

#[derive(Debug, Clone, Default, Deserialize, Serialize)]
#[serde(default)]
pub struct PlaylistAttributes {
    pub name: String,
    pub description: Option<Description>,
    pub artwork: Option<ArtworkUrl>,
    #[serde(rename = "trackCount")]
    pub track_count: Option<u32>,
    #[serde(default)]
    pub tracks: ResourceList<SongResource>,
    #[serde(rename = "curatorName")]
    pub curator_name: Option<String>,
    #[serde(rename = "lastModifiedDate")]
    pub last_modified_date: Option<String>,
    #[serde(rename = "dateAdded")]
    pub date_added: Option<String>,
    pub copyright: Option<String>,
    /// Apple's own marks, such as `favorited` on the Favourite Songs playlist.
    pub tags: Vec<String>,
    /// Whether the account may change the tracks of this playlist.
    #[serde(rename = "canEdit")]
    pub can_edit: bool,
}

/// Apple sends editorial copy either as plain text or as `{short, standard}`.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
#[serde(untagged)]
pub enum Description {
    Plain(String),
    Structured {
        short: Option<String>,
        standard: Option<String>,
    },
}

impl Description {
    /// The longest text available.
    pub fn text(&self) -> &str {
        match self {
            Description::Plain(text) => text,
            Description::Structured { standard, short } => {
                standard.as_deref().or(short.as_deref()).unwrap_or_default()
            }
        }
    }
}

/// `{ "data": [...] }` envelope used for every listing endpoint.
#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct ResourceList<T> {
    #[serde(default)]
    pub data: Vec<T>,
    pub next: Option<String>,
    pub href: Option<String>,
}

impl<T> Default for ResourceList<T> {
    fn default() -> Self {
        Self {
            data: Vec::new(),
            next: None,
            href: None,
        }
    }
}

/// Relationships included by Apple's album and playlist detail endpoints.
///
/// Apple puts tracks here, not under `attributes`. The latter is still retained in
/// the resource models because some amp-api responses have historically used it.
#[derive(Debug, Clone, Default, Deserialize, Serialize)]
#[serde(default)]
pub struct ResourceRelationships {
    pub tracks: ResourceList<SongResource>,
}

/// Search response: Apple nests per result type.
#[derive(Debug, Clone, Default, Deserialize, Serialize)]
#[serde(default)]
pub struct SearchResponse {
    /// Apple nests the per-type lists under `results`.
    pub results: SearchResponseBody,
}

impl SearchResponse {
    /// The per-type lists.
    pub fn body(self) -> SearchResponseBody {
        self.results
    }
}

#[derive(Debug, Clone, Default, Deserialize, Serialize)]
#[serde(default)]
pub struct SearchResponseBody {
    pub songs: Option<ResourceList<SongResource>>,
    pub albums: Option<ResourceList<AlbumResource>>,
    pub artists: Option<ResourceList<ArtistResource>>,
    pub playlists: Option<ResourceList<PlaylistResource>>,
}

/// One lyric line.
#[derive(Debug, Clone, Default, Deserialize, Serialize)]
#[serde(default)]
pub struct LyricLine {
    pub begin: Option<f64>,
    pub end: Option<f64>,
    pub text: String,
}

/// Lyrics payload, when the account is entitled to them.
#[derive(Debug, Clone, Default, Deserialize, Serialize)]
#[serde(default)]
pub struct LyricsBody {
    pub ttml: Option<String>,
    pub lines: Vec<LyricLine>,
    pub language: Option<String>,
    #[serde(rename = "hasTimeSyncedLyrics")]
    pub has_time_synced_lyrics: Option<bool>,
}

/// The lyrics endpoint wraps the payload like every other catalog resource:
/// `{"data":[{"attributes":{"ttml":"..."}}]}`.
#[derive(Debug, Default, Deserialize)]
#[serde(default)]
pub struct LyricsResponse {
    pub data: Vec<LyricsResource>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
pub struct LyricsResource {
    pub attributes: LyricsBody,
}

impl LyricsResponse {
    /// The first payload, or an empty one when the song has no lyrics.
    pub fn into_body(self) -> LyricsBody {
        self.data
            .into_iter()
            .next()
            .map(|resource| resource.attributes)
            .unwrap_or_default()
    }
}

impl SongResource {
    /// Catalog id used by the stream resolver.
    ///
    /// Library songs have an `i.*` identifier which the catalog endpoint does not
    /// understand. Apple includes the corresponding catalog id in `playParams`.
    pub fn playback_id(&self) -> &str {
        let is_library = self.id.starts_with("i.")
            || self.kind.as_deref() == Some("library-songs")
            || self
                .attributes
                .play_params
                .as_ref()
                .and_then(|params| params.is_library)
                .unwrap_or(false);
        if is_library {
            if let Some(catalog_id) = self
                .attributes
                .play_params
                .as_ref()
                .and_then(|params| params.catalog_id.as_deref())
            {
                // The catalog may not answer for it: keep the way back (see `webplay`).
                crate::webplay::remember(catalog_id, &self.id);
                return catalog_id;
            }
        }
        &self.id
    }

    /// Converts to the domain type. `qualities` is left empty: it is measured on
    /// the manifest, not here.
    pub fn to_track(&self) -> Track {
        let a = &self.attributes;
        let album_id = self
            .relationships
            .albums
            .data
            .first()
            .or_else(|| self.relationships.album.data.first())
            .map(|album| Id::new(album.id.clone()));
        Track {
            id: Id::new(self.playback_id()),
            title: a.name.clone(),
            artist: a.artist_name.clone(),
            album: a.album_name.clone(),
            album_id,
            artist_id: None,
            artwork: a.artwork.as_ref().map(ArtworkUrl::to_artwork),
            duration_ms: a.duration_in_millis,
            disc_number: a.disc_number,
            track_number: a.track_number,
            qualities: Vec::new(),
            has_lyrics: a.has_lyrics.unwrap_or(false),
            is_favourite: false,
            info: self.info(),
        }
    }

    /// Explicit flag, genre and format; a library song borrows from its
    /// catalog twin what it does not carry itself.
    fn info(&self) -> TrackInfo {
        let own = &self.attributes;
        let twin = self
            .relationships
            .catalog
            .data
            .first()
            .map(|song| &song.attributes);
        let explicit = |a: &SongAttributes| a.content_rating.as_deref() == Some("explicit");
        let traits = if own.audio_traits.is_empty() {
            twin.map_or(&own.audio_traits, |a| &a.audio_traits)
        } else {
            &own.audio_traits
        };
        let has = |name: &str| traits.iter().any(|t| t == name);
        TrackInfo {
            explicit: explicit(own) || twin.is_some_and(explicit),
            genre: own
                .genre_names
                .first()
                .or_else(|| twin.and_then(|a| a.genre_names.first()))
                .cloned(),
            audio: if has("hi-res-lossless") {
                Some(AudioBadge::HiResLossless)
            } else if has("lossless") {
                Some(AudioBadge::Lossless)
            } else if has("atmos") {
                Some(AudioBadge::DolbyAtmos)
            } else {
                None
            },
        }
    }
}

impl AlbumResource {
    /// Included tracks, accepting both Apple's standard shape and the legacy one.
    pub fn track_list(&self) -> &ResourceList<SongResource> {
        if self.relationships.tracks.data.is_empty() && !self.attributes.tracks.data.is_empty() {
            &self.attributes.tracks
        } else {
            &self.relationships.tracks
        }
    }

    pub fn to_album(&self) -> Album {
        let a = &self.attributes;
        Album {
            id: Id::new(self.id.clone()),
            title: a.name.clone(),
            artist: a.artist_name.clone(),
            artwork: a.artwork.as_ref().map(ArtworkUrl::to_artwork),
            track_count: a.track_count,
            release_date: a.release_date.clone(),
            best_quality: None,
            about: AlbumAbout {
                genre: a.genre_names.first().cloned(),
                formats: self.formats(),
                description: a
                    .editorial_notes
                    .as_ref()
                    .map(|notes| notes.text().to_string())
                    .filter(|text| !text.is_empty()),
                copyright: a.copyright.clone(),
                url: a.url.clone(),
            },
        }
    }

    /// The formats of the album, or those of its songs when it names none.
    fn formats(&self) -> Vec<AudioBadge> {
        let own = &self.attributes.audio_traits;
        let songs = &self.track_list().data;
        let has = |name: &str| {
            if own.is_empty() {
                songs
                    .iter()
                    .any(|song| song.attributes.audio_traits.iter().any(|t| t == name))
            } else {
                own.iter().any(|t| t == name)
            }
        };
        let mut formats = Vec::new();
        if has("atmos") {
            formats.push(AudioBadge::DolbyAtmos);
        }
        if has("hi-res-lossless") {
            formats.push(AudioBadge::HiResLossless);
        } else if has("lossless") {
            formats.push(AudioBadge::Lossless);
        }
        formats
    }
}

impl PlaylistResource {
    /// Included tracks, accepting both Apple's standard shape and the legacy one.
    pub fn track_list(&self) -> &ResourceList<SongResource> {
        if self.relationships.tracks.data.is_empty() && !self.attributes.tracks.data.is_empty() {
            &self.attributes.tracks
        } else {
            &self.relationships.tracks
        }
    }
}

/// Quality tier of a track, derived from its measured qualities rather than declared.
pub fn tier_of(qualities: &[SourceQuality]) -> QualityTier {
    QualityTier::from_source(qualities.first())
}

#[cfg(test)]
mod tests {
    use super::*;

    const SONG: &str = r#"{
      "id": "1440857781",
      "type": "songs",
      "attributes": {
        "name": "Example",
        "artistName": "Artist",
        "albumName": "Album",
        "durationInMillis": 213000,
        "trackNumber": 3,
        "discNumber": 1,
        "genreNames": ["Pop"],
        "hasLyrics": true,
        "artwork": {"url": "https://is1.mzstatic.com/{w}x{h}bb.jpg", "width": 3000, "height": 3000},
        "extendedAssetUrls": {"enhancedHls": "https://example/master.m3u8", "plus": "https://example/preview.m4a"}
      }
    }"#;

    #[test]
    fn an_album_tells_its_formats_and_notes() {
        let json = r#"{"id": "1", "attributes": {"name": "Mix", "genreNames": ["Dance", "Music"],
            "audioTraits": ["atmos", "lossless", "lossy-stereo", "spatial"],
            "editorialNotes": {"name": "Mix", "standard": "Long", "short": "Short"}}}"#;
        let album: AlbumResource = serde_json::from_str(json).expect("album");
        let about = album.to_album().about;
        assert_eq!(
            about.formats,
            [AudioBadge::DolbyAtmos, AudioBadge::Lossless]
        );
        assert_eq!(about.genre.as_deref(), Some("Dance"));
        assert_eq!(about.description.as_deref(), Some("Long"));
    }

    #[test]
    fn formats_come_from_the_songs_when_the_album_names_none() {
        let json = r#"{"id": "1", "relationships": {"tracks": {"data": [
            {"id": "2", "attributes": {"audioTraits": ["lossless", "hi-res-lossless"]}}]}}}"#;
        let album: AlbumResource = serde_json::from_str(json).expect("album");
        assert_eq!(album.to_album().about.formats, [AudioBadge::HiResLossless]);
        assert!(AlbumResource::default().to_album().about.formats.is_empty());
    }

    #[test]
    fn lyrics_are_read_from_inside_the_resource() {
        let json = r#"{"data":[{"id":"1","type":"lyrics","attributes":{"ttml":"<tt/>"}}]}"#;
        let response: LyricsResponse = serde_json::from_str(json).expect("lyrics");
        assert_eq!(response.into_body().ttml.as_deref(), Some("<tt/>"));
        assert!(LyricsResponse::default().into_body().ttml.is_none());
    }

    #[test]
    fn song_deserialises_and_converts() {
        let res: SongResource = serde_json::from_str(SONG).expect("song");
        let track = res.to_track();
        assert_eq!(track.title, "Example");
        assert_eq!(track.artist, "Artist");
        assert_eq!(track.duration_ms, Some(213_000));
        assert!(track.has_lyrics);
        assert_eq!(
            track.artwork.expect("art").sized(600),
            "https://is1.mzstatic.com/600x600bb.jpg"
        );
        assert!(res
            .attributes
            .extended_asset_urls
            .expect("urls")
            .enhanced_hls
            .is_some());
    }

    #[test]
    fn song_album_relationship_is_preserved_for_recent_played() {
        let res: SongResource = serde_json::from_str(
            r#"{
              "id": "123",
              "attributes": {"name": "Song"},
              "relationships": {
                "albums": {"data": [{"id": "456", "type": "albums"}]}
              }
            }"#,
        )
        .expect("song with album");
        assert_eq!(res.to_track().album_id.map(|id| id.0), Some("456".into()));
    }

    #[test]
    fn missing_fields_are_tolerated() {
        let res: SongResource = serde_json::from_str(r#"{"id":"1"}"#).expect("song");
        let track = res.to_track();
        assert_eq!(track.title, "");
        assert!(!track.has_lyrics);
    }

    #[test]
    fn search_response_parses_partial_types() {
        let json = r#"{"results":{"songs":{"data":[{"id":"1","attributes":{"name":"a"}}],"next":"/v1/next"}}}"#;
        let resp: SearchResponse = serde_json::from_str(json).expect("search");
        let body = resp.body();
        assert_eq!(body.songs.expect("songs").data.len(), 1);
        assert!(body.albums.is_none());
    }

    #[test]
    fn empty_search_envelope_is_tolerated() {
        let resp: SearchResponse = serde_json::from_str(r#"{"results":{}}"#).expect("search");
        let body = resp.body();
        assert!(body.songs.is_none());
    }

    #[test]
    fn playlist_tracks_come_from_relationships() {
        let json = r#"{
          "id": "p.example",
          "attributes": {"name": "Personal"},
          "relationships": {
            "tracks": {
              "data": [{
                "id": "i.library",
                "type": "library-songs",
                "attributes": {
                  "name": "Library song",
                  "artistName": "Artist",
                  "playParams": {
                    "id": "i.library",
                    "catalogId": "123456",
                    "isLibrary": true
                  }
                }
              }],
              "next": "/v1/me/library/playlists/p.example/tracks?offset=1"
            }
          }
        }"#;
        let resource: PlaylistResource = serde_json::from_str(json).expect("playlist");
        assert_eq!(resource.track_list().data.len(), 1);
        assert!(resource.track_list().next.is_some());
        assert_eq!(
            resource.track_list().data[0].to_track().id.as_str(),
            "123456"
        );
    }

    #[test]
    fn album_tracks_accept_the_legacy_attribute_shape() {
        let resource: AlbumResource = serde_json::from_str(
            r#"{
              "id": "album",
              "attributes": {
                "name": "Album",
                "tracks": {"data": [{"id": "song", "attributes": {"name": "Song"}}]}
              }
            }"#,
        )
        .expect("album");
        assert_eq!(resource.track_list().data.len(), 1);
        assert_eq!(resource.track_list().data[0].to_track().id.as_str(), "song");
    }
}
