//! What can be done with a whole album or playlist, from the menu of its page.

use crate::lang::{fill, tr};
use am_core::Track;
use rust_glass::icon::Icon;

use crate::collections::remember;
use crate::{App, Message, Task};

/// Prefix of the ids under which an album is downloaded, beside the playlists.
pub(crate) const ALBUM_DOWNLOAD: &str = "album:";

#[derive(Debug, Clone)]
pub enum CollectionMessage {
    /// Adds a catalog album (`albums`) or playlist (`playlists`) to the
    /// library of the account.
    AddToLibrary {
        kind: &'static str,
        id: String,
    },
    AddedToLibrary {
        id: String,
        result: Result<(), String>,
    },
    /// Puts the songs right after the current one, in their order.
    QueueNext(Vec<Track>),
    AddToLocal {
        playlist: i64,
        tracks: Vec<Track>,
    },
    AddToAccount {
        playlist: String,
        tracks: Vec<Track>,
    },
}

fn songs(count: usize) -> String {
    if count == 1 {
        tr("1 song").into()
    } else {
        fill("{0} songs", &[&count])
    }
}

impl App {
    /// Whether the album or playlist was added to the library in this session.
    pub(crate) fn added_to_library(&self, id: &str) -> bool {
        self.library_added.contains(id)
    }

    pub(crate) fn update_collection_menu(&mut self, message: CollectionMessage) -> Task<Message> {
        match message {
            CollectionMessage::AddToLibrary { kind, id } => {
                // Shown as added at once; a refusal takes it back.
                if !self.library_added.insert(id.clone()) {
                    return Task::none();
                }
                let catalog = self.services.catalog.clone_refs();
                let sent = id.clone();
                return Task::perform(
                    async move {
                        catalog
                            .add_to_apple_library(kind, &sent)
                            .await
                            .map_err(|e| e.to_string())
                    },
                    move |result| {
                        Message::Collection(CollectionMessage::AddedToLibrary { id, result })
                    },
                );
            }
            CollectionMessage::AddedToLibrary { id, result } => match result {
                Ok(()) => {
                    self.notify(Icon::Check, tr("Added to the library"));
                    return Task::done(Message::SyncAccount);
                }
                Err(error) => {
                    self.library_added.remove(&id);
                    self.error = Some(fill("Not added to the library: {0}", &[&error]));
                }
            },
            CollectionMessage::QueueNext(tracks) => {
                let count = tracks.len();
                // Each one goes right after the current song: last one first.
                for track in tracks.into_iter().rev() {
                    self.enqueue_first(track);
                }
                self.notify(
                    Icon::Check,
                    fill("Next in the queue: {0}", &[&songs(count)]),
                );
            }
            CollectionMessage::AddToLocal { playlist, tracks } => {
                let db = self.db();
                self.notify(
                    Icon::Check,
                    fill(
                        "Added to the playlist: {0}|several",
                        &[&songs(tracks.len())],
                    ),
                );
                return Task::perform(
                    async move {
                        for track in &tracks {
                            remember(&db, track).await?;
                            db.append_playlist_item(playlist, "track", &track.id.0)
                                .await
                                .map_err(|e| e.to_string())?;
                        }
                        crate::collections::load(db).await
                    },
                    move |collections| Message::LocalPlaylistChanged {
                        playlist,
                        collections,
                        upload_id: None,
                    },
                );
            }
            CollectionMessage::AddToAccount { playlist, tracks } => {
                self.playlist_edit_generation += 1;
                self.playlist_edit_pending += 1;
                let catalog = self.services.catalog.clone_refs();
                return Task::perform(
                    async move {
                        let ids: Vec<String> = tracks.into_iter().map(|t| t.id.0).collect();
                        catalog
                            .add_all_to_apple_playlist(&playlist, &ids)
                            .await
                            .map(|()| {
                                fill("Added to the playlist: {0}|several", &[&songs(ids.len())])
                            })
                            .map_err(|e| e.to_string())
                    },
                    |result| {
                        Message::PlaylistEdit(crate::playlist_edit::PlaylistEdit::Added(result))
                    },
                );
            }
        }
        Task::none()
    }
}
