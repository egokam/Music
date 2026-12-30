//! Animated album covers ("motion artwork").
//!
//! The documented Apple Music API does not describe them; the web player asks its
//! own host for `extend=editorialVideo` on an album, and so does this module.
//! Many albums have none.

use am_core::Artwork;
use reqwest::Method;
use serde_json::Value;

use crate::client::AppleClient;
use crate::error::Result;

/// Width of the cover video: the player draws it at about this size.
const WIDTH: u32 = 480;

/// Larger previews of a music video are not downloaded.
const MAX_PREVIEW: u64 = 40 * 1024 * 1024;

/// Square renditions first: the player draws the cover in a square.
const SQUARE_KEYS: [&str; 3] = [
    "motionDetailSquare",
    "motionSquareVideo1x1",
    "motionArtistSquare1x1",
];

/// The upright animations, three by four.
const TALL_KEYS: [&str; 2] = ["motionDetailTall", "motionTallVideo3x4"];

/// The upright pictures: one made by hand, or the cover that Apple extends
/// downwards, which nearly every album has.
const TALL_PICTURES: [&str; 2] = ["staticDetailTall", "superHeroTall"];

/// The upright version of a cover, to fill the height of a page.
#[derive(Debug, Clone, Default, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct TallCover {
    pub picture: Option<Artwork>,
    /// The picture is the square cover, extended downwards by Apple.
    pub extended: bool,
    /// The HLS master playlist of its animation.
    pub video: Option<String>,
}

impl TallCover {
    fn of(album: &Value) -> Self {
        let found = TALL_PICTURES.iter().find_map(|key| {
            let url = album
                .pointer(&format!("/editorialArtwork/{key}/url"))?
                .as_str()?;
            let picture = Artwork {
                url_template: url
                    .replace("{w}x{h}", "1200x1600")
                    .replace("{c}", "bb")
                    .replace("{f}", "jpg"),
                width: Some(1200),
                height: Some(1600),
            };
            Some((picture, *key == TALL_PICTURES[1]))
        });
        let extended = found.as_ref().is_some_and(|found| found.1);
        let picture = found.map(|found| found.0);
        let video = TALL_KEYS.iter().find_map(|key| {
            let video = album.pointer(&format!("/editorialVideo/{key}/video"))?;
            video.as_str().map(str::to_string)
        });
        Self {
            picture,
            extended,
            video,
        }
    }
}

impl AppleClient {
    /// The upright cover behind `key`, `albums/{id}` or `songs/{id}` of the
    /// catalog; a song has the one of its album.
    pub async fn tall_cover(&self, key: &str) -> Result<TallCover> {
        const EXTEND: &str = "editorialArtwork,editorialVideo";
        let storefront = self.config().storefront.0.clone();
        let song = key.starts_with("songs/");
        let query = if song {
            vec![
                ("include", "albums".to_string()),
                ("extend[albums]", EXTEND.to_string()),
            ]
        } else {
            vec![("extend", EXTEND.to_string())]
        };
        let path = format!("/v1/catalog/{storefront}/{key}");
        let body: Value = self
            .request(Method::GET, &path, &query, false, None)
            .await?;
        let album = if song {
            "/data/0/relationships/albums/data/0/attributes"
        } else {
            "/data/0/attributes"
        };
        Ok(body.pointer(album).map(TallCover::of).unwrap_or_default())
    }

    /// The animated cover of the song as one H.264 MP4 file, about 3 MB.
    pub async fn motion_video(&self, song_id: &str) -> Result<Option<Vec<u8>>> {
        let Some(master) = self.motion_artwork(song_id).await? else {
            return Ok(None);
        };
        self.motion_file(&master, WIDTH).await
    }

    /// The animated cover behind `key`: either the address of an HLS master
    /// playlist, or `albums/{id}`, `playlists/{id}`, `artists/{id}` and `songs/{id}` of the
    /// catalog; a song has the cover of its album. The file
    /// is at least `width` wide when Apple has one that large.
    pub async fn cover_motion(&self, key: &str, width: u32) -> Result<Option<Vec<u8>>> {
        if key.starts_with("https://") {
            return self.motion_file(key, width).await;
        }
        if let Some(song) = key.strip_prefix("songs/") {
            return match self.motion_artwork(song).await? {
                Some(master) => self.motion_file(&master, width).await,
                None => Ok(None),
            };
        }
        let storefront = self.config().storefront.0.clone();
        let collection: Value = self
            .request(
                Method::GET,
                &format!("/v1/catalog/{storefront}/{key}"),
                &[("extend", "editorialVideo".to_string())],
                false,
                None,
            )
            .await?;
        match square_video(&collection) {
            Some(master) => self.motion_file(&master, width).await,
            None => Ok(None),
        }
    }

    /// The half minute preview of the music video of the song, as one MP4 file.
    /// Many songs have no video, and some previews are too large to be kept.
    pub async fn video_preview(&self, song_id: &str) -> Result<Option<Vec<u8>>> {
        let storefront = self.config().storefront.0.clone();
        let song: Value = self
            .request(
                Method::GET,
                &format!("/v1/catalog/{storefront}/songs/{song_id}"),
                &[("include", "music-videos".to_string())],
                false,
                None,
            )
            .await?;
        let Some(url) = preview_of(&song) else {
            return Ok(None);
        };
        let response = self.public(&url).await?;
        if response
            .content_length()
            .is_some_and(|size| size > MAX_PREVIEW)
        {
            return Ok(None);
        }
        Ok(Some(response.bytes().await?.to_vec()))
    }

    async fn motion_file(&self, master: &str, width: u32) -> Result<Option<Vec<u8>>> {
        let playlist = self.public(master).await?.text().await?;
        let Some(variant) = pick_variant(&playlist, master, width) else {
            return Ok(None);
        };
        let playlist = self.public(&variant).await?.text().await?;
        let Some(file) = single_file(&playlist, &variant) else {
            return Ok(None);
        };
        Ok(Some(self.public(&file).await?.bytes().await?.to_vec()))
    }

    /// The video host takes no credentials.
    async fn public(&self, url: &str) -> Result<reqwest::Response> {
        Ok(self
            .http_client()
            .get(url)
            .send()
            .await?
            .error_for_status()?)
    }

    /// The HLS master playlist of the animated cover of the album that holds
    /// the catalog song `song_id`, if Apple has one.
    pub async fn motion_artwork(&self, song_id: &str) -> Result<Option<String>> {
        let storefront = self.config().storefront.0.clone();
        let song: Value = self
            .request(
                Method::GET,
                &format!("/v1/catalog/{storefront}/songs/{song_id}"),
                &[("include", "albums".to_string())],
                false,
                None,
            )
            .await?;
        let Some(album) = song
            .pointer("/data/0/relationships/albums/data/0/id")
            .and_then(Value::as_str)
        else {
            return Ok(None);
        };
        let album: Value = self
            .request(
                Method::GET,
                &format!("/v1/catalog/{storefront}/albums/{album}"),
                &[("extend", "editorialVideo".to_string())],
                false,
                None,
            )
            .await?;
        Ok(square_video(&album))
    }
}

fn absolute(base: &str, uri: &str) -> Option<String> {
    Some(reqwest::Url::parse(base).ok()?.join(uri).ok()?.to_string())
}

/// The smallest H.264 rendition at least `wanted` wide, or the widest one.
fn pick_variant(master: &str, base: &str, wanted: u32) -> Option<String> {
    let mut lines = master.lines();
    let mut variants = Vec::new();
    while let Some(line) = lines.next() {
        let Some(attributes) = line.strip_prefix("#EXT-X-STREAM-INF:") else {
            continue;
        };
        if !attributes.contains("avc1") {
            continue;
        }
        let value = |key: &str| {
            attributes
                .split(',')
                .find_map(|attribute| attribute.strip_prefix(key))
        };
        let width: u32 = value("RESOLUTION=")?.split('x').next()?.parse().ok()?;
        let bandwidth = value("BANDWIDTH=")
            .and_then(|value| value.parse().ok())
            .unwrap_or(u32::MAX);
        variants.push((width, bandwidth, lines.next()?));
    }
    variants.sort();
    let chosen = variants
        .iter()
        .find(|(width, ..)| *width >= wanted)
        .or_else(|| variants.last())?;
    absolute(base, chosen.2)
}

/// The file every segment of a media playlist is a byte range of.
fn single_file(playlist: &str, base: &str) -> Option<String> {
    let map = playlist
        .lines()
        .find_map(|line| line.strip_prefix("#EXT-X-MAP:URI=\""))?;
    let file = map.split('"').next()?;
    let same = playlist
        .lines()
        .filter(|line| !line.starts_with('#') && !line.trim().is_empty())
        .all(|line| line.trim() == file);
    if !same {
        return None;
    }
    absolute(base, file)
}

/// The preview file of the first music video of a song.
fn preview_of(song: &Value) -> Option<String> {
    song.pointer("/data/0/relationships/music-videos/data")?
        .as_array()?
        .iter()
        .filter_map(|video| video.pointer("/attributes/previews/0/url")?.as_str())
        .find(|url| url.starts_with("https://") && !url.contains(".m3u8"))
        .map(str::to_string)
}

fn square_video(collection: &Value) -> Option<String> {
    square_of(collection.pointer("/data/0/attributes/editorialVideo")?)
}

/// The square animation among those of an `editorialVideo` attribute.
pub(crate) fn square_of(videos: &Value) -> Option<String> {
    SQUARE_KEYS
        .iter()
        .find_map(|key| videos.get(key)?.get("video")?.as_str())
        .map(str::to_string)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn prefers_the_upright_picture_made_by_hand() {
        use serde_json::json;
        let extended = json!({ "url": "https://a/x.jpg/{w}x{h}SHT.AMTPPS01.jpg?l=it" });
        let made = json!({ "url": "https://a/y.png/{w}x{h}bb.jpg" });
        let url = |album: &Value| TallCover::of(album).picture.map(|art| art.sized(800));
        let mut album = json!({ "editorialArtwork": { "superHeroTall": extended } });
        assert_eq!(
            url(&album).as_deref(),
            Some("https://a/x.jpg/1200x1600SHT.AMTPPS01.jpg?l=it")
        );
        assert!(TallCover::of(&album).extended);
        album["editorialArtwork"]["staticDetailTall"] = made;
        assert!(!TallCover::of(&album).extended);
        assert_eq!(
            url(&album).as_deref(),
            Some("https://a/y.png/1200x1600bb.jpg")
        );
        album["editorialVideo"] = json!({ "motionDetailTall": { "video": "https://v/a.m3u8" } });
        assert_eq!(
            TallCover::of(&album).video.as_deref(),
            Some("https://v/a.m3u8")
        );
        assert_eq!(TallCover::of(&json!({})), TallCover::default());
    }

    #[test]
    fn reads_the_square_video_of_an_album() {
        let album = serde_json::json!({"data": [{"attributes": {"editorialVideo": {
            "motionDetailTall": {"video": "tall.m3u8"},
            "motionSquareVideo1x1": {"video": "square.m3u8"}
        }}}]});
        assert_eq!(square_video(&album).as_deref(), Some("square.m3u8"));
    }

    #[test]
    fn picks_the_small_h264_rendition() {
        let master = "#EXTM3U\n\
            #EXT-X-STREAM-INF:AVERAGE-BANDWIDTH=1,BANDWIDTH=900,CODECS=\"hvc1\",RESOLUTION=486x486\nhevc.m3u8\n\
            #EXT-X-STREAM-INF:BANDWIDTH=2800,CODECS=\"avc1.64001f\",RESOLUTION=768x768\nbig.m3u8\n\
            #EXT-X-STREAM-INF:BANDWIDTH=1200,CODECS=\"avc1.64001f\",RESOLUTION=486x486\nheavy.m3u8\n\
            #EXT-X-STREAM-INF:BANDWIDTH=890,CODECS=\"avc1.64001f\",RESOLUTION=486x486\nlight.m3u8\n";
        let picked = pick_variant(master, "https://host/a/master.m3u8", WIDTH);
        assert_eq!(picked.as_deref(), Some("https://host/a/light.m3u8"));
    }

    #[test]
    fn reads_the_file_behind_the_segments() {
        let playlist = "#EXT-X-MAP:URI=\"v.mp4\",BYTERANGE=\"8@0\"\n#EXTINF:1,\nv.mp4\n";
        let file = single_file(playlist, "https://host/a/b.m3u8");
        assert_eq!(file.as_deref(), Some("https://host/a/v.mp4"));
        assert_eq!(
            single_file("#EXT-X-MAP:URI=\"v.mp4\"\nother.mp4\n", "https://h/"),
            None
        );
    }

    #[test]
    fn reads_the_preview_of_a_music_video() {
        let song = serde_json::json!({"data": [{"relationships": {"music-videos": {"data": [
            {"attributes": {"previews": []}},
            {"attributes": {"previews": [{"url": "https://host/clip.m4v"}]}}
        ]}}}]});
        assert_eq!(preview_of(&song).as_deref(), Some("https://host/clip.m4v"));
        assert_eq!(preview_of(&serde_json::json!({"data": [{}]})), None);
    }

    /// Needs AM_SESSION; AM_TERM is a song to search and AM_CLIP a file to write.
    #[tokio::test]
    #[ignore = "needs a signed-in account and the network"]
    async fn downloads_a_live_preview() {
        let path = std::env::var("AM_SESSION").expect("AM_SESSION");
        let session = crate::SessionStore::new(path).load().expect("session");
        let client = AppleClient::new(crate::ClientConfig {
            storefront: am_core::Storefront::new(session.storefront.clone().expect("storefront")),
            ..Default::default()
        })
        .expect("client");
        client.set_credentials(session.credentials());
        client
            .ensure_token(std::time::Duration::from_secs(600))
            .await
            .expect("token");
        let term = std::env::var("AM_TERM").unwrap_or_else(|_| "blinding lights".into());
        let sections = client.search_page(&term).await.expect("search");
        let songs: Vec<_> = sections
            .iter()
            .flat_map(|section| &section.items)
            .filter(|item| item.track.is_some())
            .take(4)
            .collect();
        for song in songs {
            let clip = client.video_preview(&song.id).await.expect("request");
            println!("{} {:?} bytes", song.title, clip.as_ref().map(Vec::len));
            if let (Some(clip), Ok(path)) = (clip, std::env::var("AM_CLIP")) {
                std::fs::write(path, clip).expect("write");
                break;
            }
        }
    }

    #[test]
    fn an_album_without_video_has_none() {
        let album = serde_json::json!({"data": [{"attributes": {}}]});
        assert_eq!(square_video(&album), None);
    }

    /// The upright covers of a few songs, with the saved session.
    #[tokio::test]
    #[ignore = "needs a signed-in account and the network"]
    async fn reads_live_tall_covers() {
        let session = std::env::var("AM_SESSION").expect("AM_SESSION");
        let session = crate::SessionStore::new(session).load().expect("session");
        let client = AppleClient::new(crate::ClientConfig {
            storefront: am_core::Storefront::new(session.storefront.clone().expect("storefront")),
            ..Default::default()
        })
        .expect("client");
        client.set_credentials(session.credentials());
        client
            .ensure_token(std::time::Duration::from_secs(600))
            .await
            .expect("token");
        let mut films = 0;
        for term in [
            "espresso",
            "blinding lights",
            "apt rose bruno mars",
            "lunch billie eilish",
        ] {
            let page = client.search_page(term).await.expect("search");
            let song = page
                .iter()
                .flat_map(|section| &section.items)
                .find_map(|item| item.track.clone())
                .expect("song");
            let tall = client
                .tall_cover(&format!("songs/{}", song.id))
                .await
                .expect("answer");
            println!("{} - {}: {tall:?}", song.title, song.artist);
            let picture = tall.picture.expect("picture").sized(800);
            let bytes = client.public(&picture).await.expect("image").bytes().await;
            assert!(bytes.expect("bytes").len() > 10_000);
            if let Some(video) = tall.video {
                let file = client.cover_motion(&video, 720).await.expect("film");
                println!("  film: {} byte", file.map_or(0, |file| file.len()));
                films += 1;
            }
        }
        println!("{films} animate");
    }
}
