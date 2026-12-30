//! The picture of a playlist: chosen here and, for a playlist of the account,
//! sent to Apple so that every device shows it.

use std::path::PathBuf;

use am_core::Artwork;
use rust_glass::icon::Icon;

use crate::collections::{local_playlist_id, local_playlist_row};
use crate::lang::{fill, tr};
use crate::track_edits::chosen_artwork;
use crate::{pictures, App, Message, Screen, Task};

/// A picture ready to be used, or why it is not; `None` when none was chosen.
type Picture = Option<Result<String, String>>;

#[derive(Debug, Clone)]
pub enum CoverMessage {
    /// Asks for the picture of the playlist being written.
    Browse,
    /// Takes the picture that was copied.
    Paste,
    /// An image dropped on the page that creates a playlist.
    Dropped(PathBuf),
    Ready(Picture),
    /// The playlist being written goes back to the covers of its songs.
    Remove,
    /// Asks for a new picture of an existing playlist.
    Change(String),
    /// Gives an existing playlist the picture that was copied.
    PasteTo(String),
    Picked(String, Picture),
    /// Whether Apple has the picture of this playlist, by name, and what to
    /// show again if not.
    Sent {
        playlist: String,
        name: String,
        before: Option<Artwork>,
        result: Result<(), String>,
    },
}

/// Where the picture of a local playlist is written down.
fn key(row: i64) -> String {
    format!("playlist_cover:{row}")
}

/// Keeps `picture` for a local playlist; an empty one means none.
pub(crate) async fn store(db: &am_db::Db, row: i64, picture: &str) -> Result<(), String> {
    db.set_kv(&key(row), picture)
        .await
        .map_err(|e| e.to_string())
}

/// The picture chosen for a local playlist, while its file is there.
pub(crate) async fn stored(db: &am_db::Db, row: i64) -> Option<Artwork> {
    let picture = db.get_kv(&key(row)).await.ok().flatten()?;
    let there = !picture.is_empty() && std::path::Path::new(&picture).is_file();
    there.then(|| chosen_artwork(&picture)).flatten()
}

impl App {
    pub(crate) fn update_playlist_cover(&mut self, message: CoverMessage) -> Task<Message> {
        let ready = |picture| Message::PlaylistCover(CoverMessage::Ready(picture));
        match message {
            CoverMessage::Browse => return Task::perform(self.choose_playlist_picture(), ready),
            CoverMessage::Paste => return Task::perform(self.pasted_picture(), ready),
            CoverMessage::PasteTo(playlist) => {
                return Task::perform(self.pasted_picture(), move |picture| {
                    Message::PlaylistCover(CoverMessage::Picked(playlist, picture))
                });
            }
            CoverMessage::Dropped(path) => {
                let kept = pictures::keep_copy(self.covers_dir(), path);
                return Task::perform(kept, move |picture| ready(Some(picture)));
            }
            CoverMessage::Ready(None) | CoverMessage::Picked(_, None) => {}
            CoverMessage::Ready(Some(Ok(picture))) => {
                self.new_playlist.cover = picture;
                self.error = None;
            }
            CoverMessage::Ready(Some(Err(error))) | CoverMessage::Picked(_, Some(Err(error))) => {
                self.error = Some(error);
            }
            CoverMessage::Remove => self.new_playlist.cover.clear(),
            CoverMessage::Change(playlist) => {
                return Task::perform(self.choose_playlist_picture(), move |picture| {
                    Message::PlaylistCover(CoverMessage::Picked(playlist.clone(), picture))
                });
            }
            CoverMessage::Picked(playlist, Some(Ok(picture))) => {
                self.error = None;
                return self.change_playlist_cover(playlist, picture);
            }
            CoverMessage::Sent {
                name,
                result: Ok(()),
                ..
            } => self.notify(
                Icon::Check,
                fill("Cover of “{0}” on all your devices", &[&name]),
            ),
            CoverMessage::Sent {
                playlist,
                name,
                before,
                result: Err(error),
            } => {
                tracing::warn!(%playlist, %error, "playlist cover not uploaded");
                // The copy kept here still has the picture; the account does not.
                if before.is_some() {
                    self.show_playlist_cover(&playlist, before);
                }
                self.error = Some(fill(
                    "The cover of “{0}” did not reach Apple Music: {1}",
                    &[&name, &error],
                ));
                return Task::done(Message::LoadPlaylists);
            }
        }
        Task::none()
    }

    fn choose_playlist_picture(
        &self,
    ) -> impl std::future::Future<Output = Picture> + Send + 'static {
        let covers = self.covers_dir();
        async move {
            let path = crate::local_editor::open(tr("Choose the cover"), &pictures::IMAGES).await?;
            Some(pictures::keep_copy(covers, path).await)
        }
    }

    /// Shows `artwork` on the account's playlist `id`, wherever it is listed.
    fn show_playlist_cover(&mut self, id: &str, artwork: Option<Artwork>) {
        for playlist in self.playlists.iter_mut().filter(|p| p.id.0 == id) {
            playlist.artwork = artwork.clone();
        }
        if matches!(&self.screen, Screen::Playlist(open) if open == id) {
            if let Some(playlist) = &mut self.detail_playlist {
                playlist.artwork = artwork.clone();
            }
            self.detail_artwork = artwork;
        }
    }

    fn change_playlist_cover(&mut self, id: String, picture: String) -> Task<Message> {
        let artwork = chosen_artwork(&picture);
        let Some(row) = local_playlist_row(&id) else {
            let known = self.playlists.iter().find(|p| p.id.0 == id);
            let name = known.map_or_else(|| self.detail_title.clone(), |p| p.name.clone());
            let before = known.and_then(|p| p.artwork.clone());
            self.show_playlist_cover(&id, artwork);
            return self.send_playlist_cover(id, name, picture, before);
        };
        if let Some(artwork) = artwork.clone() {
            self.local_covers.insert(row, artwork);
        }
        self.show_playlist_cover(&local_playlist_id(row), artwork);
        let known = self.local_playlists.iter().find(|p| p.id == row);
        let send = known
            .and_then(|p| Some((p.apple_id.clone()?, p.name.clone())))
            .map(|(apple, name)| self.send_playlist_cover(apple, name, picture.clone(), None));
        let db = self.services.catalog.db().clone();
        let save = Task::perform(
            async move {
                store(&db, row, &picture).await?;
                crate::collections::load(db).await
            },
            Message::CollectionsLoaded,
        );
        Task::batch([save, send.unwrap_or_else(Task::none)])
    }

    /// Sends `picture` to Apple for the account's playlist `id`.
    pub(crate) fn send_playlist_cover(
        &self,
        id: String,
        name: String,
        picture: String,
        before: Option<Artwork>,
    ) -> Task<Message> {
        let catalog = self.services.catalog.clone_refs();
        let data_dir = self.services.paths.data_dir.clone();
        let playlist = id.clone();
        Task::perform(
            async move {
                let image = tokio::fs::read(&picture)
                    .await
                    .map_err(|e| fill("Can’t read the cover: {0}", &[&e]))?;
                catalog
                    .upload_playlist_cover(&data_dir, &playlist, image)
                    .await
                    .map_err(|e| e.to_string())
            },
            move |result| {
                Message::PlaylistCover(CoverMessage::Sent {
                    playlist: id,
                    name,
                    before,
                    result,
                })
            },
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn a_chosen_picture_comes_before_the_songs() {
        let db = am_db::Db::open_memory().await.expect("db");
        let row = db.create_playlist("Mix", None).await.expect("playlist");
        assert!(stored(&db, row).await.is_none());

        let dir = tempfile::tempdir().expect("dir");
        let picture = dir.path().join("cover.png");
        std::fs::write(&picture, b"x").expect("write");
        let picture = picture.display().to_string();
        store(&db, row, &picture).await.expect("store");
        let loaded = crate::collections::load(db.clone()).await.expect("load");
        assert_eq!(
            loaded.covers[&row].url_template,
            format!("file:{picture}"),
            "the playlist shows its own picture"
        );

        // A file that went away leaves the covers of the songs.
        std::fs::remove_file(&picture).expect("remove");
        assert!(stored(&db, row).await.is_none());
        store(&db, row, "").await.expect("clear");
        assert!(stored(&db, row).await.is_none());
    }
}
