//! What a link of Apple Music leads to.

use reqwest::Url;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AppleLink {
    /// An album, with the song of it the link points at.
    Album {
        id: String,
        song: Option<String>,
    },
    Song(String),
    Playlist(String),
    Artist {
        id: String,
        name: String,
    },
    Station(String),
    Video(Video),
    /// A page made by Apple's editors.
    Room(Room),
}

/// A video as Apple's player asks for it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Video {
    pub id: String,
    /// An interview or a clip published by an artist, not a music video.
    pub post: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Room {
    /// A category of the search page.
    Curator(String),
    Collection(String),
    Grouping(String),
}

impl AppleLink {
    /// Understands the addresses of music.apple.com, of the old iTunes and of
    /// the schemes other programs use for them (`music://…`, `itmss://…`).
    pub fn parse(link: &str) -> Option<Self> {
        let (scheme, rest) = link.trim().split_once(':')?;
        let known = ["https", "http", "music", "musics", "itms", "itmss"];
        if !known.contains(&scheme.to_ascii_lowercase().as_str()) {
            return None;
        }
        let url = Url::parse(&format!("https:{rest}")).ok()?;
        let host = url.host_str()?;
        let hosts = [
            "music.apple.com",
            "geo.music.apple.com",
            "embed.music.apple.com",
            "beta.music.apple.com",
            "itunes.apple.com",
            "geo.itunes.apple.com",
        ];
        if !hosts.contains(&host) {
            return None;
        }
        let query = |name: &str| {
            let found = url.query_pairs().find(|(key, _)| key == name);
            found.and_then(|(_, value)| identifier(&value))
        };
        let mut parts: Vec<&str> = url
            .path_segments()?
            .filter(|part| !part.is_empty())
            .collect();
        // The country, when there is one.
        if parts.first().is_some_and(|part| part.len() == 2) {
            parts.remove(0);
        }
        if parts.last() == Some(&"viewGrouping") {
            return query("id").map(|id| Self::Room(Room::Grouping(id)));
        }
        let kind = *parts.first()?;
        if kind == "collection" {
            return query("fcId").map(|id| Self::Room(Room::Collection(id)));
        }
        let last = parts.get(1..)?.last()?;
        let id = identifier(last)?;
        let digits = |id: &str| id.bytes().all(|byte| byte.is_ascii_digit());
        // The old addresses have `id` before the number.
        let number = || {
            let id = id.strip_prefix("id").unwrap_or(&id);
            digits(id).then(|| id.to_string())
        };
        Some(match kind {
            "album" => Self::Album {
                id: number()?,
                song: query("i").filter(|id| digits(id)),
            },
            "song" => Self::Song(number()?),
            "playlist" if id.starts_with("pl.") => Self::Playlist(id),
            "station" if id.starts_with("ra.") => Self::Station(id),
            "artist" => Self::Artist {
                id: number()?,
                name: String::new(),
            },
            "music-video" => Self::Video(Video {
                id: number()?,
                post: false,
            }),
            "post" => Self::Video(Video {
                id: number()?,
                post: true,
            }),
            "curator" => Self::Room(Room::Curator(number()?)),
            "room" => Self::Room(Room::Collection(number()?)),
            _ => return None,
        })
    }
}

/// These end up in the address of a request: nothing but plain identifiers.
fn identifier(text: &str) -> Option<String> {
    let plain = |byte: u8| byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'-' | b'_');
    let fits = !text.is_empty() && text.len() <= 80 && !text.contains("..");
    (fits && text.bytes().all(plain)).then(|| text.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn album(id: &str, song: Option<&str>) -> Option<AppleLink> {
        Some(AppleLink::Album {
            id: id.into(),
            song: song.map(Into::into),
        })
    }

    #[test]
    fn links_lead_to_what_they_name() {
        let parse = AppleLink::parse;
        assert_eq!(
            parse("https://music.apple.com/it/album/my-dog/6842889028?i=6842889035&l=en"),
            album("6842889028", Some("6842889035"))
        );
        assert_eq!(parse("https://music.apple.com/album/99"), album("99", None));
        assert_eq!(
            parse("musics://music.apple.com/us/album/x/12"),
            album("12", None)
        );
        assert_eq!(
            parse("itmss://itunes.apple.com/us/album/x/id12?app=music"),
            album("12", None)
        );
        assert_eq!(
            parse("https://music.apple.com/it/song/magnolia/144"),
            Some(AppleLink::Song("144".into()))
        );
        assert_eq!(
            parse("https://music.apple.com/it/playlist/top/pl.f34430d0"),
            Some(AppleLink::Playlist("pl.f34430d0".into()))
        );
        assert_eq!(
            parse("https://music.apple.com/it/station/j-cole/ra.684"),
            Some(AppleLink::Station("ra.684".into()))
        );
        let video = |id: &str, post| {
            Some(AppleLink::Video(Video {
                id: id.into(),
                post,
            }))
        };
        assert_eq!(
            parse("https://music.apple.com/it/music-video/magnolia/144"),
            video("144", false)
        );
        assert_eq!(
            parse("https://music.apple.com/it/post/68"),
            video("68", true)
        );
        assert_eq!(
            parse("https://itunes.apple.com/it/collection/decenni/id178644?fcId=645&mt=1"),
            Some(AppleLink::Room(Room::Collection("645".into())))
        );
        assert_eq!(
            parse("https://music.apple.com/WebObjects/MZStore.woa/wa/viewGrouping?cc=it&id=18"),
            Some(AppleLink::Room(Room::Grouping("18".into())))
        );
    }

    #[test]
    fn other_addresses_are_left_alone() {
        for link in [
            "https://apple.com.example.org/it/album/x/12",
            "https://music.apple.com.example.org/it/album/x/12",
            "https://account.apple.com/",
            "https://music.apple.com/it/browse",
            "https://music.apple.com/it/album/x/..%2F..%2Fme",
            "https://music.apple.com/it/playlist/x/12",
            "file:///C:/Windows/album/12",
            "album/12",
            "",
        ] {
            assert_eq!(AppleLink::parse(link), None, "{link}");
        }
    }
}
