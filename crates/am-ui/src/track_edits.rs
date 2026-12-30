//! Changes made in the Properties window, shown at once.
//!
//! Apple takes a while to answer with the new values, and a list asked for
//! before the save still carries the old ones. What the user wrote is put on
//! every track on screen, and again on the lists that arrive later as long as
//! they hold a value it has replaced.

use am_core::{Artwork, Track};

use crate::track_menu::TrackProps;
use crate::track_sync::CloudState;
use crate::App;

/// A value written by the user, and the ones it has taken the place of.
#[derive(Debug, Clone)]
struct Change<T> {
    replaced: Vec<T>,
    value: T,
}

impl<T: Clone + PartialEq> Change<T> {
    /// Adds a newer value to the history of a field.
    fn record(slot: &mut Option<Self>, before: [T; 2], value: T) {
        let mut replaced = slot.take().map_or_else(Vec::new, |old| {
            let mut replaced = old.replaced;
            replaced.push(old.value);
            replaced
        });
        replaced.extend(before);
        replaced.retain(|old| *old != value);
        *slot = Some(Self { replaced, value });
    }

    fn apply(slot: &Option<Self>, field: &mut T) {
        if let Some(change) = slot {
            if change.replaced.contains(field) {
                *field = change.value.clone();
            }
        }
    }
}

/// The changes of one song.
#[derive(Debug, Clone)]
pub(crate) struct TrackEdit {
    /// As it was: the same song can have another id in another list.
    song: Track,
    title: Option<Change<String>>,
    artist: Option<Change<String>>,
    album: Option<Change<String>>,
    genre: Option<Change<Option<String>>>,
    track_number: Option<Change<Option<u32>>>,
    disc_number: Option<Change<Option<u32>>>,
    /// Apple signs its addresses anew each time, so an older picture cannot be
    /// told from a newer one: the chosen one always wins.
    artwork: Option<Artwork>,
}

impl TrackEdit {
    fn new(song: Track) -> Self {
        Self {
            song,
            title: None,
            artist: None,
            album: None,
            genre: None,
            track_number: None,
            disc_number: None,
            artwork: None,
        }
    }

    /// Notes what `props` changes of `track`. `cloud` tells what the account
    /// had; its texts may differ a little from the ones of a list.
    fn record(&mut self, track: &Track, props: &TrackProps, cloud: &CloudState) {
        let base = match cloud {
            CloudState::Ready(tags) => TrackProps::from_tags(tags),
            _ => TrackProps::of_track(track),
        };
        macro_rules! texts {
            ($($field:ident),+) => {
                $(if props.$field != base.$field {
                    let before = [track.$field.clone(), base.$field.clone()];
                    Change::record(&mut self.$field, before, props.$field.clone());
                })+
            };
        }
        texts!(title, artist, album);
        let text = |value: &str| Some(value.to_string()).filter(|value| !value.is_empty());
        if props.genre != base.genre {
            let before = [track.info.genre.clone(), text(&base.genre)];
            Change::record(&mut self.genre, before, text(&props.genre));
        }
        let number = |value: &str| value.trim().parse::<u32>().ok().filter(|n| *n > 0);
        macro_rules! numbers {
            ($($field:ident),+) => {
                $(if number(&props.$field) != number(&base.$field) {
                    let before = [track.$field, number(&base.$field)];
                    Change::record(&mut self.$field, before, number(&props.$field));
                })+
            };
        }
        numbers!(track_number, disc_number);
        if let Some(artwork) = chosen_artwork(&props.artwork_path) {
            if Some(&artwork) != track.artwork.as_ref() {
                self.artwork = Some(artwork);
            }
        } else if props.artwork_reset {
            self.artwork = None;
        }
    }

    fn is_for(&self, track: &Track) -> bool {
        App::same_song(&self.song, track)
    }

    fn apply(&self, track: &mut Track) {
        Change::apply(&self.title, &mut track.title);
        Change::apply(&self.artist, &mut track.artist);
        Change::apply(&self.album, &mut track.album);
        Change::apply(&self.genre, &mut track.info.genre);
        Change::apply(&self.track_number, &mut track.track_number);
        Change::apply(&self.disc_number, &mut track.disc_number);
        if let Some(artwork) = &self.artwork {
            track.artwork = Some(artwork.clone());
        }
    }
}

/// The picture of a file chosen in the window, as the artwork loader reads it.
pub(crate) fn chosen_artwork(path: &str) -> Option<Artwork> {
    let path = path.trim();
    let path = path.strip_prefix("file:").unwrap_or(path).trim_matches('"');
    (!path.is_empty()).then(|| Artwork {
        url_template: format!("file:{path}"),
        width: None,
        height: None,
    })
}

/// What a refused save has to put back.
#[derive(Debug, Clone)]
pub struct Undo {
    track: Track,
    edit: Option<TrackEdit>,
}

impl Undo {
    /// Whether the song is a file of this computer.
    pub(crate) fn is_local(&self) -> bool {
        am_catalog::is_local(&self.track.id.0)
    }
}

impl App {
    /// Puts the changes made in this session on a list just received.
    pub(crate) fn freshen(&self, tracks: &mut [Track]) {
        for edit in &self.track_edits {
            for track in tracks.iter_mut().filter(|track| edit.is_for(track)) {
                edit.apply(track);
            }
        }
    }

    /// Shows a save before the account has answered.
    pub(crate) fn show_track_edit(
        &mut self,
        track: &Track,
        props: &TrackProps,
        cloud: &CloudState,
    ) -> Undo {
        let known = self.track_edits.iter().position(|edit| edit.is_for(track));
        let edit = known.map(|index| self.track_edits.remove(index));
        let undo = Undo {
            track: track.clone(),
            edit: edit.clone(),
        };
        let mut edit = edit.unwrap_or_else(|| TrackEdit::new(track.clone()));
        edit.record(track, props, cloud);
        self.change_shown_tracks(|shown| {
            if edit.is_for(shown) || shown.id == track.id {
                edit.apply(shown);
            }
        });
        self.track_edits.push(edit);
        undo
    }

    /// Takes back the parts of a save the account has refused.
    pub(crate) fn undo_track_edit(&mut self, undo: Undo, tags: bool, artwork: bool) {
        let Undo { track, edit: old } = undo;
        let Some(index) = self.track_edits.iter().position(|edit| edit.is_for(&track)) else {
            return;
        };
        let new = self.track_edits.remove(index);
        let mut kept = old.clone().unwrap_or_else(|| TrackEdit::new(track.clone()));
        if !tags {
            kept = TrackEdit {
                artwork: kept.artwork,
                ..new.clone()
            };
        }
        if !artwork {
            kept.artwork = new.artwork.clone();
        }
        self.change_shown_tracks(|shown| {
            if !new.is_for(shown) && shown.id != track.id {
                return;
            }
            // Only what still shows the refused value goes back.
            macro_rules! back {
                ($($field:ident => $place:expr, $old:expr);+ $(;)?) => {
                    $(if new.$field.as_ref().is_some_and(|change| change.value == $place) {
                        $place = $old.clone();
                    })+
                };
            }
            if tags {
                back!(
                    title => shown.title, track.title;
                    artist => shown.artist, track.artist;
                    album => shown.album, track.album;
                    genre => shown.info.genre, track.info.genre;
                    track_number => shown.track_number, track.track_number;
                    disc_number => shown.disc_number, track.disc_number;
                );
            }
            if artwork && new.artwork.is_some() && shown.artwork == new.artwork {
                shown.artwork = track.artwork.clone();
            }
        });
        self.track_edits.push(kept);
    }

    /// Whether the artist of a song was rewritten: the names of the catalog
    /// must not be shown in its place.
    pub(crate) fn artist_rewritten(&self, track: &Track) -> bool {
        self.track_edits.iter().any(|edit| {
            edit.artist
                .as_ref()
                .is_some_and(|change| change.value == track.artist)
                && (edit.song.id == track.id || edit.song.duration_ms == track.duration_ms)
        })
    }

    /// Every track the app holds: the player, the queue and the lists.
    fn change_shown_tracks(&mut self, change: impl Fn(&mut Track)) {
        let results = self
            .results
            .iter_mut()
            .flat_map(|results| results.tracks.iter_mut().chain(&mut results.local));
        let lists = self
            .queue
            .iter_mut()
            .chain(self.unshuffled.iter_mut().flatten())
            .chain(&mut self.detail_tracks)
            .chain(&mut self.library.local_tracks)
            .chain(&mut self.library.account_tracks)
            .chain(&mut self.recently_added)
            .chain(&mut self.local_favourites)
            .chain(self.account_favourites.iter_mut().flatten())
            .chain(&mut self.played);
        self.now
            .iter_mut()
            .chain(lists)
            .chain(results)
            .for_each(change);
        self.rebuild_library_tracks();
        self.rebuild_favourites();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use am_cloudsync::track_tags::TrackTags;

    fn song(id: &str, title: &str) -> Track {
        Track {
            id: am_core::Id::new(id),
            title: title.into(),
            artist: "Artist".into(),
            album: "Album".into(),
            album_id: None,
            artist_id: None,
            artwork: None,
            duration_ms: Some(200_000),
            disc_number: None,
            track_number: Some(3),
            qualities: Vec::new(),
            has_lyrics: false,
            is_favourite: false,
            info: Default::default(),
        }
    }

    fn cloud() -> CloudState {
        CloudState::Ready(Box::new(TrackTags {
            cloud_id: 9,
            title: "Old".into(),
            artist: "Artist".into(),
            album: "Album".into(),
            track_number: 3,
            ..Default::default()
        }))
    }

    fn written(title: &str) -> TrackProps {
        let CloudState::Ready(tags) = cloud() else {
            unreachable!()
        };
        TrackProps {
            title: title.into(),
            ..TrackProps::from_tags(&tags)
        }
    }

    async fn app() -> App {
        let (mut app, _) = App::new(crate::glass::preview_tests::services().await);
        app.now = Some(song("i.1", "Old"));
        app.queue = vec![song("i.1", "Old"), song("i.2", "Other")];
        // The same song under the id of the catalog.
        app.detail_tracks = vec![song("77", "Old")];
        app.library.account_tracks = vec![song("i.1", "Old")];
        app
    }

    #[tokio::test]
    async fn a_save_shows_everywhere_at_once_and_old_answers_do_not_undo_it() {
        let mut app = app().await;
        let track = song("i.1", "Old");
        app.show_track_edit(&track, &written("New"), &cloud());
        assert_eq!(app.now.as_ref().unwrap().title, "New");
        assert_eq!(app.queue[0].title, "New");
        assert_eq!(app.queue[1].title, "Other");
        assert_eq!(app.detail_tracks[0].title, "New");
        assert_eq!(app.library.tracks[0].title, "New");

        // Apple still answers with the old title, then with a third one that
        // was written on another device.
        let mut late = vec![song("i.1", "Old"), song("i.1", "From the phone")];
        app.freshen(&mut late);
        assert_eq!(late[0].title, "New");
        assert_eq!(late[1].title, "From the phone");

        // Written back as it was: the title in between is the stale one now.
        let track = app.now.clone().unwrap();
        app.show_track_edit(&track, &written("Vecchio "), &cloud());
        let mut late = vec![song("i.1", "New")];
        app.freshen(&mut late);
        assert_eq!(late[0].title, "Vecchio ");
        app.services.engine.shutdown();
    }

    #[tokio::test]
    async fn a_refused_save_goes_back() {
        let mut app = app().await;
        let track = song("i.1", "Old");
        let mut props = written("New");
        props.artist = "Others".into();
        props.artwork_path = "C:/cover.png".into();
        let undo = app.show_track_edit(&track, &props, &cloud());
        let now = app.now.clone().unwrap();
        assert!(app.artist_rewritten(&now));
        assert_eq!(now.artwork.unwrap().url_template, "file:C:/cover.png");

        // The picture was refused, the texts were not.
        app.undo_track_edit(undo.clone(), false, true);
        let now = app.now.clone().unwrap();
        assert_eq!((now.title.as_str(), now.artwork), ("New", None));
        app.undo_track_edit(undo, true, true);
        assert_eq!(app.now.as_ref().unwrap().title, "Old");
        assert_eq!(app.queue[0].artist, "Artist");
        assert!(!app.artist_rewritten(app.now.as_ref().unwrap()));
        let mut late = vec![track.clone()];
        app.freshen(&mut late);
        assert_eq!(late[0], track);
        app.services.engine.shutdown();
    }
}
