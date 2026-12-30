//! Which playlist or album the downloaded songs came with, so the page shows
//! what was downloaded and not one long list.

use crate::lang::tr;
use std::collections::HashSet;

use am_core::{Artwork, Track};
use am_db::{Db, DownloadStatus};
use serde::{Deserialize, Serialize};

use crate::collection_menu::ALBUM_DOWNLOAD;
use crate::{App, Message, Task};

const KEY: &str = "download_groups";
/// Set once the downloads older than the groups were looked up.
const MATCHED: &str = "download_groups_matched";

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DownloadGroup {
    /// The playlist, or the album after [`ALBUM_DOWNLOAD`].
    pub id: String,
    pub title: String,
    pub artwork: Option<Artwork>,
    /// All its songs in order, downloaded or not.
    pub songs: Vec<String>,
}

impl DownloadGroup {
    pub(crate) fn new(id: &str, title: String, artwork: Option<Artwork>, tracks: &[Track]) -> Self {
        Self {
            id: id.to_string(),
            title,
            artwork: artwork.or_else(|| tracks.iter().find_map(|track| track.artwork.clone())),
            songs: tracks.iter().map(|track| track.id.0.clone()).collect(),
        }
    }

    pub(crate) fn is_album(&self) -> bool {
        self.id.starts_with(ALBUM_DOWNLOAD)
    }

    /// Whether so many of its songs are among `downloaded` that it must have
    /// been downloaded whole. Some may have joined it since.
    fn came_whole(&self, downloaded: &HashSet<String>) -> bool {
        let here = self.songs.iter().filter(|id| downloaded.contains(*id));
        let here = here.count();
        here >= 2 && here * 5 >= self.songs.len() * 4
    }
}

/// The groups saved by an earlier run, and whether old downloads still have to
/// be looked up.
pub(crate) async fn load(db: Db) -> Result<(Vec<DownloadGroup>, bool), String> {
    let saved = db.get_kv(KEY).await.map_err(|e| e.to_string())?;
    let groups = match saved {
        Some(text) => serde_json::from_str(&text).map_err(|e| e.to_string())?,
        None => Vec::new(),
    };
    let matched = db.get_kv(MATCHED).await.map_err(|e| e.to_string())?;
    Ok((groups, matched.is_some()))
}

impl App {
    /// The downloaded groups with the songs of each that are here, in order.
    pub(crate) fn downloaded_groups(&self) -> Vec<(&DownloadGroup, Vec<Track>)> {
        let mut all: Vec<_> = self
            .download_groups
            .iter()
            .map(|group| (group, self.downloaded_songs(&group.songs)))
            .collect();
        all.retain(|(_, songs)| !songs.is_empty());
        all
    }

    pub(crate) fn downloaded_group(&self, id: &str) -> Option<(&DownloadGroup, Vec<Track>)> {
        let group = self.download_groups.iter().find(|group| group.id == id)?;
        Some((group, self.downloaded_songs(&group.songs)))
    }

    /// The songs downloaded one by one, by title.
    pub(crate) fn downloaded_alone(&self) -> Vec<Track> {
        let grouped: HashSet<&String> = self
            .download_groups
            .iter()
            .flat_map(|group| &group.songs)
            .collect();
        let alone: Vec<String> = self
            .download_records
            .iter()
            .map(|record| record.apple_id.clone())
            .filter(|id| !grouped.contains(id))
            .collect();
        let mut songs = self.downloaded_songs(&alone);
        songs.sort_by_cached_key(|track| track.title.to_lowercase());
        songs
    }

    fn downloaded_songs(&self, ids: &[String]) -> Vec<Track> {
        ids.iter()
            .filter(|id| self.is_downloaded(id))
            .map(|id| match self.download_metadata.get(id) {
                Some(track) => track.clone(),
                None => unnamed(id),
            })
            .collect()
    }

    /// Bytes on the disk of `tracks`.
    pub(crate) fn downloaded_size(&self, tracks: &[Track]) -> u64 {
        let ids: HashSet<&str> = tracks.iter().map(|track| track.id.as_str()).collect();
        self.download_records
            .iter()
            .filter(|record| ids.contains(record.apple_id.as_str()))
            .map(|record| record.size_bytes)
            .sum()
    }

    /// Remembers `group`, first, in place of an earlier one of the same list.
    pub(crate) fn keep_group(&mut self, group: DownloadGroup) -> Task<Message> {
        self.download_groups.retain(|known| known.id != group.id);
        self.download_groups.insert(0, group);
        self.save_groups()
    }

    pub(crate) fn forget_group(&mut self, id: &str) -> Task<Message> {
        self.download_groups.retain(|known| known.id != id);
        self.save_groups()
    }

    fn save_groups(&self) -> Task<Message> {
        let db = self.services.catalog.db().clone();
        let groups = self.download_groups.clone();
        Task::perform(
            async move {
                let saved = match serde_json::to_string(&groups) {
                    Ok(text) => db.set_kv(KEY, &text).await.map_err(|e| e.to_string()),
                    Err(error) => Err(error.to_string()),
                };
                if let Err(error) = saved {
                    tracing::warn!(%error, "download groups not saved");
                }
            },
            |()| Message::Tick,
        )
    }

    /// The songs to delete with the group: not those another group still has.
    pub(crate) fn songs_only_in(&self, id: &str) -> Vec<String> {
        let others: HashSet<&String> = self
            .download_groups
            .iter()
            .filter(|group| group.id != id)
            .flat_map(|group| &group.songs)
            .collect();
        let group = self.download_groups.iter().find(|group| group.id == id);
        let songs = group
            .map(|group| group.songs.as_slice())
            .unwrap_or_default();
        songs
            .iter()
            .filter(|song| !others.contains(song) && self.is_downloaded(song))
            .cloned()
            .collect()
    }

    /// Looks once for the playlists whose songs were downloaded before the
    /// groups were remembered.
    pub(crate) fn match_old_downloads(&mut self) -> Task<Message> {
        if self.downloads_matched || self.playlists.is_empty() || !self.services.catalog.has_apple()
        {
            return Task::none();
        }
        let known: HashSet<&String> = self
            .download_groups
            .iter()
            .flat_map(|group| &group.songs)
            .collect();
        let loose: HashSet<String> = self
            .download_records
            .iter()
            .filter(|record| record.status == DownloadStatus::Completed)
            .map(|record| record.apple_id.clone())
            .filter(|id| !known.contains(id))
            .collect();
        self.downloads_matched = true;
        if loose.len() < 2 {
            return Task::none();
        }
        let ids: Vec<String> = self
            .playlists
            .iter()
            .map(|list| list.id.0.clone())
            .collect();
        let catalog = self.services.catalog.clone_refs();
        Task::perform(
            async move {
                let mut found = Vec::new();
                let mut complete = true;
                for id in ids {
                    match catalog.apple_playlist(&id).await {
                        Ok((list, tracks)) => {
                            let group = DownloadGroup::new(&id, list.name, list.artwork, &tracks);
                            if group.came_whole(&loose) {
                                found.push(group);
                            }
                        }
                        Err(error) => {
                            tracing::warn!(%error, "playlist not compared with the downloads");
                            complete = false;
                        }
                    }
                }
                if complete {
                    if let Err(error) = catalog.db().set_kv(MATCHED, "1").await {
                        tracing::warn!(%error, "download groups not marked");
                    }
                }
                found
            },
            Message::OldDownloadsMatched,
        )
    }

    pub(crate) fn old_downloads_matched(&mut self, found: Vec<DownloadGroup>) -> Task<Message> {
        let before = self.download_groups.len();
        for group in found {
            if !self
                .download_groups
                .iter()
                .any(|known| known.id == group.id)
            {
                self.download_groups.push(group);
            }
        }
        if self.download_groups.len() == before {
            return Task::none();
        }
        self.save_groups()
    }
}

/// A downloaded song whose title is not known here any more.
fn unnamed(id: &str) -> Track {
    Track {
        id: am_core::Id::new(id),
        title: tr("Untitled song").to_string(),
        artist: String::new(),
        album: String::new(),
        album_id: None,
        artist_id: None,
        artwork: None,
        duration_ms: None,
        disc_number: None,
        track_number: None,
        qualities: Vec::new(),
        has_lyrics: false,
        is_favourite: false,
        info: Default::default(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn group(songs: &[&str]) -> DownloadGroup {
        DownloadGroup {
            id: "p.1".into(),
            title: "One".into(),
            artwork: None,
            songs: songs.iter().map(|id| id.to_string()).collect(),
        }
    }

    #[test]
    fn an_old_download_is_a_playlist_only_when_nearly_all_of_it_is_here() {
        let here: HashSet<String> = ["1", "2", "3", "4"].map(String::from).into();
        assert!(group(&["1", "2", "3", "4", "9"]).came_whole(&here));
        assert!(!group(&["1", "2", "3", "8", "9"]).came_whole(&here));
        assert!(!group(&["1"]).came_whole(&here));
        assert!(!group(&[]).came_whole(&here));
    }

    #[tokio::test]
    async fn groups_are_read_back() {
        let db = Db::open_memory().await.expect("db");
        assert_eq!(load(db.clone()).await, Ok((Vec::new(), false)));
        let saved = vec![group(&["1", "2"])];
        db.set_kv(KEY, &serde_json::to_string(&saved).unwrap())
            .await
            .expect("kv");
        assert_eq!(load(db).await, Ok((saved, false)));
    }
}
