//! Adding and removing the tracks of a playlist from the menu of a track.

use crate::lang::{fill, tr};
use am_core::Track;
use rust_glass::icon::Icon;

use crate::collections::{local_playlist_id, local_playlist_row};
use crate::{App, Message, Screen, Task};

#[derive(Debug, Clone)]
pub enum PlaylistEdit {
    /// Adds a track to a playlist of the Apple Music account.
    AddToAccount {
        playlist: String,
        track: Box<Track>,
        front: bool,
    },
    /// `playlist` is the id of the open page, local (`db:`) or of the account.
    Remove {
        playlist: String,
        track: Box<Track>,
    },
    /// Moves the track at `from` where the one at `to` is, as a drag of a
    /// row does. A local playlist keeps the order in the database; an
    /// account playlist sends the whole order to Apple's servers, the way
    /// their web player does.
    Reorder {
        playlist: String,
        from: usize,
        to: usize,
    },
    Added(Result<String, String>),
    Reordered {
        playlist: i64,
        result: Result<(), String>,
    },
    /// The order of one of the account's playlists was saved on the servers.
    ReorderedOnAccount {
        playlist: String,
        result: Result<(), String>,
    },
    Removed {
        playlist: String,
        track_id: String,
        result: Result<String, String>,
    },
    /// Deletes one of the account's own playlists on Apple's servers.
    DeletePlaylist {
        playlist: String,
    },
    /// Deletes one of the playlists created locally by the client (`db:` id),
    /// and with it the linked cloud playlist when there is one.
    DeleteLocalPlaylist {
        playlist: String,
    },
    Deleted {
        playlist: String,
        result: Result<(), String>,
    },
    /// Outcome of deleting a local playlist: the local result, the id of the
    /// linked cloud playlist if there was one, and its deletion result.
    DeletedLocal {
        playlist: String,
        cloud_id: Option<String>,
        result: Result<(), String>,
        cloud_result: Option<Result<(), String>>,
    },
    /// Pins (`pin` true) or unpins one of the account's playlists on Apple's
    /// servers, so that every other client shows it pinned as well.
    TogglePin {
        playlist: String,
        pin: bool,
    },
    PinChanged {
        playlist: String,
        pin: bool,
        result: Result<Vec<(String, Option<String>)>, String>,
    },
    /// Moves a pinned playlist in the pin order on Apple's servers, so the
    /// new position is shared with the other clients: `after` is `"top"` or
    /// the `positionUUID` of the pin to place it right after.
    MovePin {
        playlist: String,
        after: String,
    },
    PinMoved {
        playlist: String,
        after: String,
        result: Result<Vec<(String, Option<String>)>, String>,
    },
}

impl App {
    /// The open playlist, when the user can take `track` out of it.
    pub(crate) fn removable_from(&self, track: &Track) -> Option<&str> {
        let Screen::Playlist(id) = &self.screen else {
            return None;
        };
        let editable = local_playlist_row(id).is_some()
            || self
                .detail_playlist
                .as_ref()
                .is_some_and(|playlist| playlist.id.0 == *id && playlist.editable);
        let listed = self.detail_tracks.iter().any(|t| t.id == track.id);
        (editable && listed).then_some(id.as_str())
    }

    pub(crate) fn update_playlist_edit(&mut self, message: PlaylistEdit) -> Task<Message> {
        let finished = matches!(
            &message,
            PlaylistEdit::Added(_)
                | PlaylistEdit::Reordered { .. }
                | PlaylistEdit::ReorderedOnAccount { .. }
                | PlaylistEdit::Removed { .. }
                | PlaylistEdit::Deleted { .. }
                | PlaylistEdit::DeletedLocal { .. }
        );
        if finished {
            self.playlist_edit_pending = self.playlist_edit_pending.saturating_sub(1);
        }
        match message {
            PlaylistEdit::AddToAccount {
                playlist,
                track,
                front,
            } => {
                self.playlist_edit_generation += 1;
                self.playlist_edit_pending += 1;
                let catalog = self.services.catalog.clone_refs();
                return Task::perform(
                    async move {
                        if front {
                            catalog
                                .add_track_to_apple_playlist_front(&playlist, &track)
                                .await
                        } else {
                            catalog.add_track_to_apple_playlist(&playlist, &track).await
                        }
                        .map(|()| fill("Added to the playlist: {0}", &[&track.title]))
                        .map_err(|e| e.to_string())
                    },
                    |result| Message::PlaylistEdit(PlaylistEdit::Added(result)),
                );
            }
            PlaylistEdit::Remove { playlist, track } => {
                self.playlist_edit_generation += 1;
                self.playlist_edit_pending += 1;
                let catalog = self.services.catalog.clone_refs();
                let id = playlist.clone();
                let track_id = track.id.0.clone();
                return Task::perform(
                    async move {
                        match local_playlist_row(&id) {
                            Some(row) => catalog
                                .db()
                                .remove_playlist_entity(row, &track.id.0)
                                .await
                                .map_err(|e| e.to_string()),
                            None => catalog
                                .remove_from_apple_playlist(&id, &track.id.0)
                                .await
                                .map_err(|e| e.to_string()),
                        }
                        .map(|()| fill("Removed from the playlist: {0}", &[&track.title]))
                    },
                    move |result| {
                        Message::PlaylistEdit(PlaylistEdit::Removed {
                            playlist,
                            track_id,
                            result,
                        })
                    },
                );
            }
            PlaylistEdit::Reorder { playlist, from, to } => {
                let local = local_playlist_row(&playlist);
                let editable = local.is_some()
                    || self
                        .detail_playlist
                        .as_ref()
                        .is_some_and(|p| p.id.0 == playlist && p.editable);
                if !editable {
                    return Task::none();
                }
                self.playlist_edit_generation += 1;
                self.playlist_edit_pending += 1;
                // The page shows the new order at once; where it is kept
                // depends on the playlist.
                if matches!(&self.screen, Screen::Playlist(id) if *id == playlist)
                    && from < self.detail_tracks.len()
                    && to < self.detail_tracks.len()
                    && from != to
                {
                    let track = self.detail_tracks.remove(from);
                    self.detail_tracks.insert(to, track);
                }
                if let Some(row) = local {
                    let db = self.services.catalog.db().clone();
                    return Task::perform(
                        async move {
                            db.move_playlist_item(row, from, to)
                                .await
                                .map(|_| ())
                                .map_err(|e| e.to_string())
                        },
                        move |result| {
                            Message::PlaylistEdit(PlaylistEdit::Reordered {
                                playlist: row,
                                result,
                            })
                        },
                    );
                }
                // An account playlist: the order is saved on Apple's servers.
                let catalog = self.services.catalog.clone_refs();
                let id = playlist.clone();
                return Task::perform(
                    async move {
                        catalog
                            .reorder_apple_playlist(&id, from, to)
                            .await
                            .map_err(|e| e.to_string())
                    },
                    move |result| {
                        Message::PlaylistEdit(PlaylistEdit::ReorderedOnAccount { playlist, result })
                    },
                );
            }
            PlaylistEdit::ReorderedOnAccount { playlist, result } => match result {
                Ok(()) => {
                    let status = fill("Playlist order updated: {0}", &[&playlist]);
                    self.status = Some(status.clone());
                    self.notify(Icon::Check, status);
                }
                Err(error) => {
                    // Apple refused the move: the page goes back to the order
                    // the servers have.
                    self.error = Some(error);
                    return Task::done(Message::OpenPlaylist(playlist));
                }
            },
            PlaylistEdit::Added(Ok(status)) => {
                self.status = Some(status.clone());
                self.notify(Icon::Check, status);
            }
            PlaylistEdit::Reordered {
                playlist,
                result: Ok(()),
            } => {
                let status = tr("Playlist order updated").to_string();
                self.status = Some(status.clone());
                self.notify(Icon::Check, status);
                return Task::batch([
                    Task::done(Message::LoadCollections),
                    Task::done(Message::SyncLocalPlaylist {
                        playlist,
                        upload_id: None,
                    }),
                ]);
            }
            PlaylistEdit::Reordered {
                result: Err(error), ..
            } => self.error = Some(error),
            PlaylistEdit::Removed {
                playlist,
                track_id,
                result: Ok(status),
            } => {
                self.status = Some(status.clone());
                self.notify(Icon::Check, status);
                // Apple takes a while to show the change: update the page here.
                if matches!(&self.screen, Screen::Playlist(id) if *id == playlist) {
                    self.detail_tracks.retain(|t| t.id.0 != track_id);
                    self.detail_total = u32::try_from(self.detail_tracks.len()).ok();
                }
                if let Some(row) = local_playlist_row(&playlist) {
                    return Task::batch([
                        Task::done(Message::LoadCollections),
                        Task::done(Message::SyncLocalPlaylist {
                            playlist: row,
                            upload_id: None,
                        }),
                    ]);
                }
            }
            PlaylistEdit::Added(Err(error))
            | PlaylistEdit::Removed {
                result: Err(error), ..
            } => self.error = Some(error),
            PlaylistEdit::DeletePlaylist { playlist } => {
                self.playlist_edit_generation += 1;
                self.playlist_edit_pending += 1;
                let catalog = self.services.catalog.clone_refs();
                let db = self.services.catalog.db().clone();
                let id = playlist.clone();
                return Task::perform(
                    async move {
                        catalog
                            .delete_apple_playlist(&id)
                            .await
                            .map_err(|e| e.to_string())?;
                        // The local playlist linked to this cloud one goes too.
                        if let Some(row) = db
                            .playlist_row_by_apple_id(&id)
                            .await
                            .map_err(|e| e.to_string())?
                        {
                            db.delete_playlist(row).await.map_err(|e| e.to_string())?;
                        }
                        Ok(())
                    },
                    move |result| Message::PlaylistEdit(PlaylistEdit::Deleted { playlist, result }),
                );
            }
            PlaylistEdit::DeleteLocalPlaylist { playlist } => {
                self.playlist_edit_generation += 1;
                self.playlist_edit_pending += 1;
                let Some(row) = local_playlist_row(&playlist) else {
                    return Task::done(Message::PlaylistEdit(PlaylistEdit::DeletedLocal {
                        playlist,
                        cloud_id: None,
                        result: Err(tr("Playlist not found on this PC").to_string()),
                        cloud_result: None,
                    }));
                };
                let db = self.services.catalog.db().clone();
                let catalog = self.services.catalog.clone_refs();
                let name = playlist.clone();
                return Task::perform(
                    async move {
                        let cloud_id =
                            db.playlist_apple_id(row).await.map_err(|e| e.to_string())?;
                        db.delete_playlist(row).await.map_err(|e| e.to_string())?;
                        // The linked cloud playlist goes with the local one, so
                        // it disappears from the other devices as well.
                        let cloud_result = match &cloud_id {
                            Some(id) => Some(
                                catalog
                                    .delete_apple_playlist(id)
                                    .await
                                    .map_err(|e| e.to_string()),
                            ),
                            None => None,
                        };
                        Ok((cloud_id, cloud_result))
                    },
                    move |result| match result {
                        Ok((cloud_id, cloud_result)) => {
                            Message::PlaylistEdit(PlaylistEdit::DeletedLocal {
                                playlist: name,
                                cloud_id,
                                result: Ok(()),
                                cloud_result,
                            })
                        }
                        Err(error) => Message::PlaylistEdit(PlaylistEdit::DeletedLocal {
                            playlist: name,
                            cloud_id: None,
                            result: Err(error),
                            cloud_result: None,
                        }),
                    },
                );
            }
            PlaylistEdit::Deleted { playlist, result } => match result {
                Ok(()) => {
                    let status = fill("Playlist deleted: {0}", &[&playlist]);
                    self.status = Some(status.clone());
                    self.notify(Icon::Check, status);
                    // The cloud row leaves the sidebar, and with it the local playlist
                    // linked to it.
                    self.playlists.retain(|p| p.id.0 != playlist);
                    self.local_playlists
                        .retain(|p| p.apple_id.as_deref() != Some(playlist.as_str()));
                    // If its page was open, go back to the playlists.
                    if matches!(&self.screen, Screen::Playlist(id) if *id == playlist) {
                        return Task::done(Message::Navigate(Screen::Playlists));
                    }
                }
                Err(error) => self.error = Some(error),
            },
            PlaylistEdit::DeletedLocal {
                playlist,
                cloud_id,
                result,
                cloud_result,
            } => match result {
                Ok(()) => {
                    // The local row leaves the sidebar, and with it the cloud playlist
                    // linked to it.
                    self.local_playlists
                        .retain(|p| local_playlist_id(p.id) != playlist);
                    if let Some(id) = &cloud_id {
                        self.playlists.retain(|p| p.id.0 != *id);
                    }
                    match cloud_result {
                        Some(Err(error)) => {
                            self.error = Some(fill(
                                "Deleted on this PC, but not in the cloud: {0}",
                                &[&error],
                            ));
                        }
                        _ => {
                            let status = fill("Playlist deleted: {0}", &[&playlist]);
                            self.status = Some(status.clone());
                            self.notify(Icon::Check, status);
                        }
                    }
                    // If its page was open, go back to the playlists.
                    if matches!(&self.screen, Screen::Playlist(id) if *id == playlist) {
                        return Task::done(Message::Navigate(Screen::Playlists));
                    }
                }
                Err(error) => self.error = Some(error),
            },
            PlaylistEdit::TogglePin { playlist, pin } => {
                if !self.pin_pending.insert(playlist.clone()) {
                    return Task::none();
                }
                let catalog = self.services.catalog.clone_refs();
                let data_dir = self.services.paths.data_dir.clone();
                let id = playlist.clone();
                return Task::perform(
                    async move {
                        let native = if pin {
                            catalog.pin_apple_playlist_native(&data_dir, &id).await
                        } else {
                            catalog.unpin_apple_playlist_native(&data_dir, &id).await
                        };
                        match native {
                            Ok(pins) => Ok(pins),
                            Err(native_error) => {
                                // DAAP is preferred because the official clients
                                // use it, but REST must not leave the operation
                                // half-finished when that protocol is unavailable.
                                let rest = if pin {
                                    catalog.pin_apple_playlist(&id).await
                                } else {
                                    catalog.unpin_apple_playlist(&id).await
                                };
                                match rest {
                                    Ok(()) => catalog.apple_pins().await.map_err(|error| {
                                        format!("DAAP: {native_error}; REST: {error}")
                                    }),
                                    Err(rest_error) => {
                                        Err(format!("DAAP: {native_error}; REST: {rest_error}"))
                                    }
                                }
                            }
                        }
                    },
                    move |result| {
                        Message::PlaylistEdit(PlaylistEdit::PinChanged {
                            playlist,
                            pin,
                            result,
                        })
                    },
                );
            }
            PlaylistEdit::PinChanged {
                playlist,
                pin,
                result,
            } => {
                self.pin_pending.remove(&playlist);
                tracing::info!(playlist = %playlist, pin, ?result, "pin operation");
                match result {
                    Ok(pins) => {
                        // The server has already read the snapshot again: use the real
                        // order and UUIDs instead of an optimistic update.
                        self.pinned_playlists = pins;
                        let status = if pin {
                            fill("Playlist pinned: {0}", &[&playlist])
                        } else {
                            fill("Unpinned: {0}", &[&playlist])
                        };
                        self.status = Some(status.clone());
                        self.notify(Icon::Check, status);
                    }
                    Err(error) => self.error = Some(error),
                }
            }
            PlaylistEdit::MovePin { playlist, after } => {
                if !self.pin_pending.insert(playlist.clone()) {
                    return Task::none();
                }
                let catalog = self.services.catalog.clone_refs();
                let data_dir = self.services.paths.data_dir.clone();
                let id = playlist.clone();
                let place = after.clone();
                return Task::perform(
                    async move {
                        let native = catalog.move_apple_pin_native(&data_dir, &id, &place).await;
                        match native {
                            Ok(pins) => Ok(pins),
                            Err(native_error) => match catalog.move_apple_pin(&id, &place).await {
                                Ok(()) => catalog.apple_pins().await.map_err(|error| {
                                    format!("DAAP: {native_error}; REST: {error}")
                                }),
                                Err(rest_error) => {
                                    Err(format!("DAAP: {native_error}; REST: {rest_error}"))
                                }
                            },
                        }
                    },
                    move |result| {
                        Message::PlaylistEdit(PlaylistEdit::PinMoved {
                            playlist,
                            after,
                            result,
                        })
                    },
                );
            }
            PlaylistEdit::PinMoved {
                playlist,
                after,
                result,
            } => match result {
                Ok(pins) => {
                    self.pin_pending.remove(&playlist);
                    self.pinned_playlists = pins;
                    let status = fill("Order of the pins updated: {0} ({1})", &[&playlist, &after]);
                    self.status = Some(status.clone());
                    self.notify(Icon::Check, status);
                }
                Err(error) => {
                    self.pin_pending.remove(&playlist);
                    self.error = Some(error);
                }
            },
        }
        Task::none()
    }
}
