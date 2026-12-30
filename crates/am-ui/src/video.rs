//! Watching the videos of songs and albums. The window plays them (see
//! `glass/video.rs`); here is what it plays and what happens to the music.

use std::collections::{HashMap, HashSet};

use am_applemusic::home::HomeItem;
use am_applemusic::link::{AppleLink, Video};
use am_core::Track;

use crate::lang::tr;
use crate::{App, Message, Task};

/// Songs whose video, or lack of one, is remembered.
const KEPT: usize = 2000;

#[derive(Debug, Clone)]
pub enum VideoMsg {
    Open(Video),
    /// Finds out whether a song has a video, for its menu.
    LookUp(Box<Track>),
    Found {
        song: String,
        result: Result<Option<HomeItem>, String>,
    },
    OfAlbum {
        album: String,
        videos: Vec<HomeItem>,
    },
    /// What the player says of the video it has opened.
    Named {
        title: String,
        artist: String,
    },
    Close,
    /// This computer has nothing to show them with.
    Unavailable,
}

#[derive(Debug, Default)]
pub struct VideoState {
    /// The one on screen.
    pub(crate) open: Option<Video>,
    pub(crate) title: String,
    pub(crate) artist: String,
    /// Asked for with the space bar, the keys of the keyboard or the taskbar.
    pub(crate) toggles: u32,
    /// The video of each song asked about, `None` for one without.
    known: HashMap<String, Option<Video>>,
    looking_for: HashSet<String>,
    /// The one offered by the menu opened last, which the player gets ready.
    pub(crate) expected: Option<Video>,
    /// How many times a menu asked for that.
    pub(crate) hopes: u32,
    /// The videos of the album on screen.
    pub(crate) album: Option<(String, Vec<HomeItem>)>,
}

pub(crate) fn of_item(item: &HomeItem) -> Option<Video> {
    match AppleLink::parse(&item.id)? {
        AppleLink::Video(video) => Some(video),
        _ => None,
    }
}

impl App {
    /// The video in front of everything else.
    pub fn open_video_id(&self) -> Option<&str> {
        self.video.open.as_ref().map(|video| video.id.as_str())
    }

    /// The video of a song, once it is known to have one.
    pub(crate) fn song_video(&self, song: &str) -> Option<&Video> {
        self.video.known.get(song)?.as_ref()
    }

    pub(crate) fn update_video(&mut self, message: VideoMsg) -> Task<Message> {
        match message {
            VideoMsg::Open(video) => {
                self.cancel_restore();
                self.services.engine.pause();
                self.video.title.clear();
                self.video.artist.clear();
                self.video.open = Some(video);
            }
            VideoMsg::LookUp(track) => {
                let song = track.id.0.clone();
                self.video.expected = self.song_video(&song).cloned();
                self.video.hopes = self.video.hopes.wrapping_add(1);
                if self.services.apple.read().is_none()
                    || self.video.known.contains_key(&song)
                    || !self.video.looking_for.insert(song.clone())
                {
                    return Task::none();
                }
                let catalog = self.services.catalog.clone_refs();
                return Task::perform(
                    async move { catalog.song_video(&track).await.map_err(|e| e.to_string()) },
                    move |result| Message::Video(VideoMsg::Found { song, result }),
                );
            }
            VideoMsg::Found { song, result } => {
                self.video.looking_for.remove(&song);
                match result {
                    Ok(found) => {
                        if self.video.known.len() >= KEPT {
                            self.video.known.clear();
                        }
                        let video = found.as_ref().and_then(of_item);
                        if video.is_some() {
                            self.video.expected = video.clone();
                        }
                        self.video.known.insert(song, video);
                    }
                    // Asked again the next time the menu opens.
                    Err(error) => tracing::warn!(%error, "video of the song unavailable"),
                }
            }
            VideoMsg::OfAlbum { album, videos } => self.video.album = Some((album, videos)),
            VideoMsg::Named { title, artist } => {
                self.video.title = title;
                self.video.artist = artist;
            }
            VideoMsg::Unavailable => {
                let closed = self.update_video(VideoMsg::Close);
                self.error =
                    Some(tr("Videos need Microsoft WebView2, which is missing on this PC.").into());
                return closed;
            }
            VideoMsg::Close => {
                self.video.open = None;
                self.video.expected = None;
            }
        }
        Task::none()
    }

    pub(crate) fn load_album_videos(&self, id: &str) -> Task<Message> {
        // Only the catalog knows them.
        if id.is_empty() || !id.bytes().all(|byte| byte.is_ascii_digit()) {
            return Task::none();
        }
        let catalog = self.services.catalog.clone_refs();
        let (asked, album) = (id.to_string(), id.to_string());
        Task::perform(
            async move { catalog.album_videos(&asked).await },
            move |result| {
                let videos = result.unwrap_or_else(|error| {
                    tracing::warn!(%error, "videos of the album unavailable");
                    Vec::new()
                });
                Message::Video(VideoMsg::OfAlbum { album, videos })
            },
        )
    }

    pub(crate) fn album_videos(&self, id: &str) -> &[HomeItem] {
        match &self.video.album {
            Some((album, videos)) if album == id => videos,
            _ => &[],
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn only_a_song_with_a_video_offers_it() {
        let services = crate::glass::preview_tests::services().await;
        let (mut app, _) = App::new(services.clone());
        let found = |song: &str, result| VideoMsg::Found {
            song: song.into(),
            result,
        };
        let item = HomeItem {
            id: "https://music.apple.com/it/music-video/x/1445892385".into(),
            kind: am_applemusic::home::ItemKind::Link,
            title: String::new(),
            subtitle: String::new(),
            artwork: None,
            motion: None,
        };
        assert!(app.song_video("1").is_none(), "nothing is known yet");
        let _ = app.update_video(found("1", Ok(Some(item))));
        let _ = app.update_video(found("2", Ok(None)));
        let _ = app.update_video(found("3", Err("offline".into())));
        assert_eq!(
            app.song_video("1").map(|v| v.id.as_str()),
            Some("1445892385")
        );
        assert!(app.song_video("2").is_none());
        assert!(app.song_video("3").is_none());
        // No answer is not an answer: it is asked again.
        assert!(!app.video.known.contains_key("3"));
        services.engine.shutdown();
    }
}
