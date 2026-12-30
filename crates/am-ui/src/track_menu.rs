//! What the menu of a track does beyond playing it: the pins of the account,
//! "Suggest less like this", and the data behind the Properties window.

use crate::lang::{fill, tr};
use am_core::Track;
use rust_glass::icon::Icon;
use serde::{Deserialize, Serialize};

use crate::track_sync::{self, CloudState};
use crate::{App, Message, Task};

/// The values the Properties window keeps for a track. For a song of the
/// account's library most of them are tags of the Apple library, read and
/// written by `track_sync`, with the lyrics and the artwork; the media kind
/// stays on this computer, like everything about a local file.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct TrackProps {
    pub use_work_movement: bool,
    pub compilation: bool,
    pub show_composer_everywhere: bool,
    pub grouping: String,
    /// Local details overrides. Empty fields mean that no value was entered.
    /// `details_initialized` distinguishes an old JSON document from a
    /// deliberate empty value, so loading an old document never erases an edit.
    pub title: String,
    pub album: String,
    pub artist: String,
    pub album_artist: String,
    pub composer: String,
    pub genre: String,
    #[serde(
        default,
        with = "optional_u32_string",
        skip_serializing_if = "String::is_empty"
    )]
    pub year: String,
    #[serde(
        default,
        with = "optional_u32_string",
        skip_serializing_if = "String::is_empty"
    )]
    pub track_number: String,
    #[serde(
        default,
        with = "optional_u32_string",
        skip_serializing_if = "String::is_empty"
    )]
    pub track_total: String,
    #[serde(
        default,
        with = "optional_u32_string",
        skip_serializing_if = "String::is_empty"
    )]
    pub disc_number: String,
    #[serde(
        default,
        with = "optional_u32_string",
        skip_serializing_if = "String::is_empty"
    )]
    pub disc_total: String,
    pub comment: String,
    /// Path of a local image. For a song of the account's library it is the
    /// image still to upload; for a file it stays. Empty keeps the artwork.
    pub artwork_path: String,
    /// Asks the next save to put back the artwork of Apple Music.
    #[serde(skip)]
    pub artwork_reset: bool,
    /// Internal migration marker; not a user-visible property.
    #[serde(default)]
    pub details_initialized: bool,
    /// 0 to 5 stars.
    pub rating: u8,
    pub bpm: String,
    pub media_kind: usize,
    pub start_on: bool,
    pub start: String,
    pub stop_on: bool,
    pub stop: String,
    pub remember_position: bool,
    pub skip_when_shuffling: bool,
    /// -100 to 100, like the volume adjust of iTunes.
    pub volume_adjust: f32,
    pub equalizer: usize,
    pub sort_title: String,
    pub sort_album: String,
    pub sort_artist: String,
    pub sort_album_artist: String,
    pub sort_composer: String,
    /// Lyrics written by hand: they replace the ones of Apple.
    pub lyrics: String,
    /// The values of the Apple library these ones started from. A difference
    /// is an edit the account has not received yet.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cloud_base: Option<Box<TrackProps>>,
}

impl TrackProps {
    /// Initializes the detail fields when reading a JSON document written
    /// before Details were editable. Once initialized, empty values are kept:
    /// clearing a field is a real local override, not a request to reload the
    /// original tag on every opening of the window.
    pub(crate) fn ensure_details(&mut self, track: &Track, local: Option<&LocalFacts>) {
        if self.details_initialized {
            return;
        }

        let album_artist = local.and_then(|facts| facts.album_artist.clone());
        let composer = local.and_then(|facts| facts.composer.clone());
        let genre = local
            .and_then(|facts| facts.genre.clone())
            .or_else(|| track.info.genre.clone());
        let year = local
            .and_then(|facts| facts.year)
            .map(|year| year.to_string());
        let comment = local.and_then(|facts| facts.comment.clone());
        let artwork_path = local.and_then(|facts| facts.cover.clone()).or_else(|| {
            track.artwork.as_ref().and_then(|artwork| {
                artwork
                    .url_template
                    .strip_prefix("file:")
                    .map(str::to_string)
            })
        });

        fill_if_empty(&mut self.title, Some(track.title.clone()));
        fill_if_empty(&mut self.album, Some(track.album.clone()));
        fill_if_empty(&mut self.artist, Some(track.artist.clone()));
        fill_if_empty(&mut self.album_artist, album_artist);
        fill_if_empty(&mut self.composer, composer);
        fill_if_empty(&mut self.genre, genre);
        fill_if_empty(&mut self.year, year);
        fill_if_empty(
            &mut self.track_number,
            track.track_number.map(|number| number.to_string()),
        );
        fill_if_empty(
            &mut self.disc_number,
            track.disc_number.map(|number| number.to_string()),
        );
        fill_if_empty(&mut self.comment, comment);
        fill_if_empty(&mut self.artwork_path, artwork_path);
        self.details_initialized = true;
    }

    /// Validates Details and the optional playback range before writing JSON.
    /// Empty numbers are allowed and mean "not set".
    pub(crate) fn validate(&self) -> Result<(), String> {
        for (label, value) in [
            (tr("Year"), self.year.as_str()),
            (tr("Track number"), self.track_number.as_str()),
            (tr("Track count"), self.track_total.as_str()),
            (tr("Disc number"), self.disc_number.as_str()),
            (tr("Disc count"), self.disc_total.as_str()),
        ] {
            let value = value.trim();
            if !value.is_empty() {
                value
                    .parse::<u32>()
                    .map_err(|_| fill("{0}: numbers only, or leave the field empty", &[&label]))?;
            }
        }
        self.validate_options()
    }

    /// Validates only the optional playback range.
    pub(crate) fn validate_options(&self) -> Result<(), String> {
        let start = if self.start_on && !self.start.trim().is_empty() {
            Some(
                parse_time(&self.start)
                    .map_err(|_| tr("Start: use the m:ss format (or seconds)"))?,
            )
        } else {
            None
        };
        let stop = if self.stop_on && !self.stop.trim().is_empty() {
            Some(parse_time(&self.stop).map_err(|_| tr("End: use the m:ss format (or seconds)"))?)
        } else {
            None
        };
        if let (Some(start), Some(stop)) = (start, stop) {
            if stop <= start {
                return Err(tr("The end must come after the start").to_string());
            }
        }
        Ok(())
    }
}

pub(crate) fn parse_time(value: &str) -> Result<u64, ()> {
    let value = value.trim();
    if value.is_empty() {
        return Err(());
    }
    let mut parts = value.split(':');
    let first = parts.next().ok_or(())?;
    let second = parts.next();
    if parts.next().is_some() {
        return Err(());
    }
    let (minutes, seconds) = match second {
        Some(seconds) => (
            first.parse::<u64>().map_err(|_| ())?,
            seconds.parse::<u64>().map_err(|_| ())?,
        ),
        None => (0, first.parse::<u64>().map_err(|_| ())?),
    };
    if second.is_some() && seconds >= 60 {
        return Err(());
    }
    minutes
        .checked_mul(60)
        .and_then(|total| total.checked_add(seconds))
        .ok_or(())
}

/// Keeps the form's numeric values as strings while storing JSON numbers.
/// Both representations are accepted when reading, which also makes hand-written
/// and older JSON documents safe to load.
mod optional_u32_string {
    use serde::{Deserialize, Deserializer, Serializer};

    pub fn serialize<S>(value: &str, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: Serializer,
    {
        let value = value.trim();
        if value.is_empty() {
            return serializer.serialize_none();
        }
        let number = value.parse::<u32>().map_err(serde::ser::Error::custom)?;
        serializer.serialize_some(&number)
    }

    pub fn deserialize<'de, D>(deserializer: D) -> Result<String, D::Error>
    where
        D: Deserializer<'de>,
    {
        #[derive(Deserialize)]
        #[serde(untagged)]
        enum Value {
            Number(u32),
            Text(String),
        }

        Ok(match Option::<Value>::deserialize(deserializer)? {
            Some(Value::Number(number)) => number.to_string(),
            Some(Value::Text(text)) => text,
            None => String::new(),
        })
    }
}

fn fill_if_empty(target: &mut String, value: Option<String>) {
    if target.is_empty() {
        *target = value.unwrap_or_default();
    }
}

/// Everything the Properties window shows about one track.
#[derive(Debug, Clone, PartialEq)]
pub struct PropertiesData {
    pub track: Track,
    pub props: TrackProps,
    pub plays: i64,
    pub last_play: Option<String>,
    /// Facts of a file of this computer; `None` for a song of Apple Music.
    pub local: Option<LocalFacts>,
    /// The tags on the account, when the track is in its library.
    pub cloud: CloudState,
}

#[derive(Debug, Clone, PartialEq)]
pub struct LocalFacts {
    pub path: String,
    pub size_bytes: u64,
    pub file_exists: bool,
    pub album_artist: Option<String>,
    pub genre: Option<String>,
    pub year: Option<u32>,
    pub composer: Option<String>,
    pub comment: Option<String>,
    /// Cover stored through the existing local custom-info API.
    pub cover: Option<String>,
}

#[derive(Debug, Clone)]
pub enum TrackMenuMessage {
    /// Pins (`pin` true) or unpins a library song on the account.
    Pin {
        id: String,
        pin: bool,
    },
    Pinned {
        id: String,
        pin: bool,
        result: Result<(), String>,
    },
    PinsLoaded(Vec<String>),
    SuggestLess(Box<Track>),
    SuggestedLess {
        title: String,
        result: Result<(), String>,
    },
    /// Adds the track at a random place of an account playlist.
    AddRandomToAccount {
        playlist: String,
        track: Box<Track>,
    },
    AddedRandom(Result<String, String>),
    Properties(Box<Track>),
    PropertiesLoaded(Box<PropertiesData>),
    /// The lyrics Apple Music has for the song with this id.
    AppleLyrics(String, String),
    /// Asks for a new cover for the song with this id.
    ChoosePicture(String),
    PastePicture(String),
    DropPicture(String, std::path::PathBuf),
    PictureReady(String, Option<Result<String, String>>),
    SaveProperties {
        track: Box<Track>,
        props: Box<TrackProps>,
        cloud: CloudState,
    },
    PropertiesSaved {
        result: Result<String, track_sync::SaveError>,
        /// Puts the lists back if the account refuses the values.
        undo: Box<crate::track_edits::Undo>,
        /// What the song asked for before.
        rules: Box<(String, crate::song_sound::SongRules)>,
        /// Set only when the saved track is the one currently playing.
        reload_lyrics: Option<String>,
    },
}

impl App {
    /// Whether the account has `id` pinned.
    pub(crate) fn song_pinned(&self, id: &str) -> bool {
        self.pinned_songs.contains(id)
    }

    /// Reads the song pins of the account, after the playlists were loaded.
    pub(crate) fn load_song_pins(&self) -> Task<Message> {
        let catalog = self.services.catalog.clone_refs();
        Task::perform(
            async move { catalog.pinned_library_songs().await.ok() },
            |pins| match pins {
                Some(pins) => Message::TrackMenu(TrackMenuMessage::PinsLoaded(pins)),
                None => Message::DismissStatus,
            },
        )
    }

    pub(crate) fn update_track_menu(&mut self, message: TrackMenuMessage) -> Task<Message> {
        match message {
            TrackMenuMessage::Pin { id, pin } => {
                self.song_pin_pending.insert(id.clone());
                // The change shows at once; Apple's refusal puts it back.
                if pin {
                    self.pinned_songs.insert(id.clone());
                } else {
                    self.pinned_songs.remove(&id);
                }
                let catalog = self.services.catalog.clone_refs();
                let sent = id.clone();
                return Task::perform(
                    async move {
                        catalog
                            .pin_library_song(&sent, pin)
                            .await
                            .map_err(|e| e.to_string())
                    },
                    move |result| Message::TrackMenu(TrackMenuMessage::Pinned { id, pin, result }),
                );
            }
            TrackMenuMessage::Pinned { id, pin, result } => match result {
                Ok(()) => {
                    self.song_pin_pending.remove(&id);
                    let text = if pin {
                        tr("Song pinned")
                    } else {
                        tr("Unpinned")
                    };
                    self.notify(Icon::Pin, text);
                }
                Err(error) => {
                    self.song_pin_pending.remove(&id);
                    if pin {
                        self.pinned_songs.remove(&id);
                    } else {
                        self.pinned_songs.insert(id);
                    }
                    self.error = Some(fill("Song not pinned: {0}", &[&error]));
                }
            },
            TrackMenuMessage::PinsLoaded(pins) => {
                if self.song_pin_pending.is_empty() {
                    self.pinned_songs = pins.into_iter().collect();
                }
            }
            TrackMenuMessage::SuggestLess(track) => {
                let catalog = self.services.catalog.clone_refs();
                let id = track.id.0.clone();
                let title = track.title.clone();
                return Task::perform(
                    async move { catalog.suggest_less(&id).await.map_err(|e| e.to_string()) },
                    move |result| {
                        Message::TrackMenu(TrackMenuMessage::SuggestedLess { title, result })
                    },
                );
            }
            TrackMenuMessage::SuggestedLess { title, result } => match result {
                Ok(()) => self.notify(
                    Icon::Check,
                    fill("We’ll suggest fewer songs like “{0}”", &[&title]),
                ),
                Err(error) => self.error = Some(fill("Suggest Less failed: {0}", &[&error])),
            },
            TrackMenuMessage::AddRandomToAccount { playlist, track } => {
                self.playlist_edit_generation += 1;
                self.playlist_edit_pending += 1;
                let catalog = self.services.catalog.clone_refs();
                let slot = random_slot();
                return Task::perform(
                    async move {
                        catalog
                            .add_track_to_apple_playlist_random(&playlist, &track, slot)
                            .await
                            .map(|()| fill("Added to the playlist: {0}", &[&track.title]))
                            .map_err(|e| e.to_string())
                    },
                    |result| Message::TrackMenu(TrackMenuMessage::AddedRandom(result)),
                );
            }
            TrackMenuMessage::AddedRandom(result) => {
                self.playlist_edit_pending = self.playlist_edit_pending.saturating_sub(1);
                match result {
                    Ok(status) => {
                        self.status = Some(status.clone());
                        self.notify(Icon::Check, status);
                    }
                    Err(error) => self.error = Some(error),
                }
            }
            TrackMenuMessage::Properties(track) => {
                let db = self.services.catalog.db().clone();
                let row = am_catalog::local_row(&track.id.0);
                let catalog = self.services.catalog.clone_refs();
                let data_dir = self.services.paths.data_dir.clone();
                let lyrics = self.ask_apple_lyrics(track.id.0.clone());
                let data = Task::perform(
                    async move {
                        let id = track.id.0.clone();
                        let mut props: TrackProps = db
                            .track_props(&id)
                            .await
                            .ok()
                            .flatten()
                            .and_then(|json| serde_json::from_str(&json).ok())
                            .unwrap_or_default();
                        let (plays, last_play) = db.play_stats(&id).await.unwrap_or((0, None));
                        let local = match row {
                            Some(row) => local_facts(&catalog, row).await,
                            None => None,
                        };
                        let cloud = track_sync::read(&catalog, &data_dir, &id).await;
                        track_sync::adopt(&catalog, &id, &mut props, &cloud).await;
                        Box::new(PropertiesData {
                            track: *track,
                            props,
                            plays,
                            last_play,
                            local,
                            cloud,
                        })
                    },
                    |data| Message::TrackMenu(TrackMenuMessage::PropertiesLoaded(data)),
                );
                return Task::batch([data, lyrics]);
            }
            TrackMenuMessage::AppleLyrics(id, text) => {
                self.properties_lyrics = Some((id, text));
            }
            TrackMenuMessage::PropertiesLoaded(data) => {
                let mut data = *data;
                if let CloudState::Ready(tags) = &data.cloud {
                    data.props.merge_tags(tags);
                } else {
                    data.props.ensure_details(&data.track, data.local.as_ref());
                    if data.cloud != CloudState::ThisComputer {
                        data.props.mark_unsynced();
                    }
                }
                self.properties_loaded = Some(data);
            }
            TrackMenuMessage::ChoosePicture(id) => {
                return Task::perform(self.choose_picture(), |picture| {
                    Message::TrackMenu(TrackMenuMessage::PictureReady(id, picture))
                });
            }
            TrackMenuMessage::PastePicture(id) => {
                return Task::perform(self.pasted_picture(), |picture| {
                    Message::TrackMenu(TrackMenuMessage::PictureReady(id, picture))
                });
            }
            TrackMenuMessage::DropPicture(id, path) => {
                let covers = self.covers_dir();
                return Task::perform(crate::pictures::prepare(covers, path), |picture| {
                    Message::TrackMenu(TrackMenuMessage::PictureReady(id, Some(picture)))
                });
            }
            TrackMenuMessage::PictureReady(id, picture) => {
                self.properties_picture = picture.map(|picture| (id, picture));
            }
            TrackMenuMessage::SaveProperties {
                track,
                props,
                cloud,
            } => {
                let undo = Box::new(self.show_track_edit(&track, &props, &cloud));
                let track_id = track.id.0.clone();
                let rules = crate::song_sound::SongRules::from_props(&props);
                let rules = Box::new((track_id.clone(), self.set_song_rules(&track_id, rules)));
                let artwork = if props.artwork_path.trim().is_empty() {
                    Task::none()
                } else {
                    let shown = self.now.iter().chain(&self.detail_tracks);
                    let pictures = shown.filter_map(|track| track.artwork.clone());
                    let pictures = pictures
                        .filter(|picture| picture.url_template.starts_with("file:"))
                        .collect();
                    self.prefetch_artworks(pictures)
                };
                let catalog = self.services.catalog.clone_refs();
                let data_dir = self.services.paths.data_dir.clone();
                let reload_lyrics = self
                    .now
                    .as_ref()
                    .is_some_and(|now| now.id.0 == track_id)
                    .then(|| track_id.clone());
                let completed_reload = reload_lyrics.clone();
                // LoadLyrics is deliberately not in this task: it is emitted by
                // PropertiesSaved only after the document has been stored.
                let save = Task::perform(
                    async move {
                        track_sync::save(&catalog, &data_dir, &track_id, *props, &cloud).await
                    },
                    move |result| {
                        Message::TrackMenu(TrackMenuMessage::PropertiesSaved {
                            result,
                            undo,
                            rules,
                            reload_lyrics: completed_reload,
                        })
                    },
                );
                return Task::batch([artwork, save]);
            }
            TrackMenuMessage::PropertiesSaved {
                result,
                undo,
                rules,
                reload_lyrics,
            } => {
                let reload_lyrics = reload_lyrics_after_save(&result, reload_lyrics);
                let mut refresh = Task::none();
                match result {
                    Ok(text) => {
                        self.notify(Icon::Check, text);
                        // The albums and artists of the files are made of
                        // the values just written.
                        if undo.is_local() {
                            refresh = Task::done(Message::RefreshLibrary);
                        }
                    }
                    Err(error) => {
                        if error.tags {
                            self.set_song_rules(&rules.0, rules.1);
                        }
                        if error.tags || error.artwork {
                            self.undo_track_edit(*undo, error.tags, error.artwork);
                        }
                        self.error = Some(error.reason);
                    }
                }
                // This task is created by the completion handler, after the
                // database write (and only for a successful write).
                return match reload_lyrics {
                    Some(id) => Task::batch([refresh, Task::done(Message::LoadLyrics(id))]),
                    None => refresh,
                };
            }
        }
        Task::none()
    }
}

impl App {
    /// Asks for the lyrics of Apple Music to be changed in the window. Without
    /// any the answer is empty.
    fn ask_apple_lyrics(&mut self, id: String) -> Task<Message> {
        self.properties_lyrics = None;
        let catalog = self.services.catalog.clone_refs();
        let asked = id.clone();
        Task::perform(
            async move {
                if am_catalog::is_local(&asked) {
                    return String::new();
                }
                match catalog.lyrics(&asked).await {
                    Ok(lines) => lyrics_text(&lines),
                    Err(error) => {
                        tracing::debug!(%error, "no lyrics for the Properties window");
                        String::new()
                    }
                }
            },
            move |text| Message::TrackMenu(TrackMenuMessage::AppleLyrics(id, text)),
        )
    }
}

/// Lyrics as they are written in the Properties window.
pub(crate) fn lyrics_text(lines: &[am_applemusic::lyrics::LyricLine]) -> String {
    let lines = lines.iter().map(|line| line.text.trim());
    lines
        .filter(|line| !line.is_empty())
        .collect::<Vec<_>>()
        .join("\n")
}

/// Lyrics of the user that have the lines of Apple's, with some words changed,
/// keep their times. `None` when the lines are not the same.
pub(crate) fn timed_lyrics(
    text: &str,
    apple: &[am_applemusic::lyrics::LyricLine],
) -> Option<Vec<am_applemusic::lyrics::LyricLine>> {
    let filled = |text: &str| !text.trim().is_empty();
    let mine: Vec<&str> = text.lines().filter(|line| filled(line)).collect();
    let apple: Vec<_> = apple.iter().filter(|line| filled(&line.text)).collect();
    if apple.is_empty() || mine.len() != apple.len() {
        return None;
    }
    let lines = mine.into_iter().zip(apple).map(|(mine, line)| {
        if mine.trim() == line.text.trim() {
            return line.clone();
        }
        am_applemusic::lyrics::LyricLine {
            begin: line.begin,
            end: line.end,
            text: mine.trim().to_string(),
            opposite: line.opposite,
            ..Default::default()
        }
    });
    Some(lines.collect())
}

/// The completion handler is the only place that can request the lyrics reload.
/// A failed save must leave the currently displayed lyrics untouched.
fn reload_lyrics_after_save<E>(
    result: &Result<String, E>,
    reload: Option<String>,
) -> Option<String> {
    if result.is_ok() {
        reload
    } else {
        None
    }
}

async fn local_facts(catalog: &am_catalog::Catalog, row: i64) -> Option<LocalFacts> {
    let db = catalog.db();
    let track = db
        .list_local_tracks()
        .await
        .ok()?
        .into_iter()
        .find(|t| t.id == row)?;
    let custom = db.custom_info(&track.path).await.ok().flatten();
    let file_exists = std::path::Path::new(&track.path).is_file();
    let cover = custom.as_ref().and_then(|info| info.cover.clone());
    Some(LocalFacts {
        size_bytes: track.size_bytes,
        file_exists,
        album_artist: track.album_artist,
        genre: track.genre,
        year: track.year,
        composer: custom.as_ref().and_then(|c| c.composer.clone()),
        comment: custom.and_then(|c| c.comment),
        cover,
        path: track.path,
    })
}

/// A number that changes from one call to the next, to pick a random place.
fn random_slot() -> usize {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.subsec_nanos() as usize);
    nanos ^ (nanos >> 7)
}

/// Lyrics typed by hand have no timing: the lines are spread over the song, so
/// the page still follows the music roughly.
pub(crate) fn plain_lyrics(text: &str, duration_ms: u64) -> Vec<am_applemusic::lyrics::LyricLine> {
    let lines: Vec<&str> = text.lines().collect();
    let step = if duration_ms > 0 && !lines.is_empty() {
        duration_ms as f64 / 1000.0 / lines.len() as f64
    } else {
        4.0
    };
    lines
        .into_iter()
        .enumerate()
        .map(|(index, line)| am_applemusic::lyrics::LyricLine {
            begin: index as f64 * step,
            end: Some((index + 1) as f64 * step),
            text: line.to_string(),
            ..Default::default()
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use am_core::{Id, TrackInfo};

    fn track() -> Track {
        Track {
            id: Id::new("local:7"),
            title: "Original title".into(),
            artist: "Original artist".into(),
            album: "Original album".into(),
            album_id: None,
            artist_id: None,
            artwork: Some(am_core::Artwork {
                url_template: "file:/covers/original.png".into(),
                width: None,
                height: None,
            }),
            duration_ms: Some(180_000),
            disc_number: Some(2),
            track_number: Some(3),
            qualities: Vec::new(),
            has_lyrics: false,
            is_favourite: false,
            info: TrackInfo {
                genre: Some("Catalog genre".into()),
                ..Default::default()
            },
        }
    }

    fn local() -> LocalFacts {
        LocalFacts {
            path: "C:/Music/song.flac".into(),
            size_bytes: 1024,
            file_exists: true,
            album_artist: Some("Local album artist".into()),
            genre: Some("Local genre".into()),
            year: Some(2024),
            composer: Some("Local composer".into()),
            comment: Some("Local comment".into()),
            cover: Some("C:/covers/custom.png".into()),
        }
    }

    #[test]
    fn old_json_is_preserved_and_details_are_initialized_once() {
        let old = r#"{"grouping":"Work","rating":4,"lyrics":"first line","start_on":true,"start":"1:00"}"#;
        let mut props: TrackProps = serde_json::from_str(old).expect("old JSON");
        assert_eq!(props.grouping, "Work");
        assert_eq!(props.rating, 4);
        assert_eq!(props.lyrics, "first line");
        assert!(!props.details_initialized);

        props.ensure_details(&track(), Some(&local()));
        assert_eq!(props.title, "Original title");
        assert_eq!(props.album, "Original album");
        assert_eq!(props.artist, "Original artist");
        assert_eq!(props.album_artist, "Local album artist");
        assert_eq!(props.composer, "Local composer");
        assert_eq!(props.genre, "Local genre");
        assert_eq!(props.year, "2024");
        assert_eq!(props.track_number, "3");
        assert_eq!(props.disc_number, "2");
        assert_eq!(props.comment, "Local comment");
        assert_eq!(props.artwork_path, "C:/covers/custom.png");
        assert!(props.details_initialized);

        let json = serde_json::to_string(&props).expect("serialize");
        let restored: TrackProps = serde_json::from_str(&json).expect("new JSON");
        assert_eq!(restored, props);
        assert_eq!(restored.lyrics, "first line");
        let value: serde_json::Value = serde_json::from_str(&json).expect("JSON value");
        assert_eq!(value["year"].as_u64(), Some(2024));
        assert_eq!(value["track_number"].as_u64(), Some(3));
        assert_eq!(value["disc_number"].as_u64(), Some(2));
    }

    #[test]
    fn numeric_json_and_numeric_strings_are_both_accepted() {
        let props: TrackProps =
            serde_json::from_str(r#"{"year":2024,"track_number":"3","disc_total":2}"#)
                .expect("numeric JSON");
        assert_eq!(props.year, "2024");
        assert_eq!(props.track_number, "3");
        assert_eq!(props.disc_total, "2");
    }

    #[test]
    fn deliberately_empty_details_survive_reload() {
        let mut props = TrackProps::default();
        props.ensure_details(&track(), Some(&local()));
        props.title.clear();
        props.year.clear();
        props.track_number.clear();
        props.comment.clear();
        props.artwork_path.clear();

        let json = serde_json::to_string(&props).expect("serialize");
        let mut restored: TrackProps = serde_json::from_str(&json).expect("deserialize");
        restored.ensure_details(&track(), Some(&local()));
        assert!(restored.title.is_empty());
        assert!(restored.year.is_empty());
        assert!(restored.track_number.is_empty());
        assert!(restored.comment.is_empty());
        assert!(restored.artwork_path.is_empty());
        assert!(restored.details_initialized);
    }

    #[test]
    fn apple_artwork_url_is_not_mistaken_for_a_local_path() {
        let mut props = TrackProps::default();
        let mut apple = track();
        apple.artwork = Some(am_core::Artwork {
            url_template: "https://example.invalid/{w}x{h}.jpg".into(),
            width: None,
            height: None,
        });
        props.ensure_details(&apple, None);
        assert!(props.artwork_path.is_empty());
        assert_eq!(props.genre, "Catalog genre");
    }

    #[test]
    fn invalid_numbers_and_ranges_are_rejected() {
        let empty_range = TrackProps {
            start_on: true,
            ..Default::default()
        };
        assert!(empty_range.validate_options().is_ok());

        let props = TrackProps {
            year: "not-a-year".into(),
            ..Default::default()
        };
        assert!(props.validate().is_err());

        let props = TrackProps {
            start_on: true,
            start: "1:00".into(),
            stop_on: true,
            stop: "0:59".into(),
            ..Default::default()
        };
        assert!(props.validate_options().is_err());

        let props = TrackProps {
            start_on: true,
            start: "1:60".into(),
            ..Default::default()
        };
        assert!(props.validate_options().is_err());

        let props = TrackProps {
            start_on: true,
            start: "1:00".into(),
            stop_on: true,
            stop: "1:01".into(),
            ..Default::default()
        };
        assert!(props.validate_options().is_ok());
    }

    #[test]
    fn lyrics_reload_is_requested_only_after_a_successful_save() {
        let saved: Result<String, String> = Ok("saved".into());
        assert_eq!(
            reload_lyrics_after_save(&saved, Some("local:7".into())),
            Some("local:7".into())
        );
        assert_eq!(reload_lyrics_after_save(&saved, None), None);

        let failed: Result<String, String> = Err("disk error".into());
        assert_eq!(
            reload_lyrics_after_save(&failed, Some("local:7".into())),
            None
        );
    }

    #[test]
    fn a_corrected_word_keeps_the_times_of_apple() {
        let line = |begin: f64, text: &str| am_applemusic::lyrics::LyricLine {
            begin,
            end: Some(begin + 2.0),
            text: text.into(),
            word_timed: true,
            ..Default::default()
        };
        let apple = [line(1.5, "First line "), line(7.0, "Second lnie")];
        assert_eq!(lyrics_text(&apple), "First line\nSecond lnie");
        let mine = timed_lyrics("First line\n\nSecond line\n", &apple).expect("same lines");
        assert_eq!(mine[0], apple[0]);
        assert_eq!((mine[1].begin, mine[1].text.as_str()), (7.0, "Second line"));
        assert!(!mine[1].word_timed);
        assert!(timed_lyrics("Only one", &apple).is_none());
        assert!(timed_lyrics("", &[]).is_none());
    }

    #[test]
    fn plain_lyrics_distribute_lines_over_the_duration() {
        let lines = plain_lyrics("first\nsecond", 2_000);
        assert_eq!(lines.len(), 2);
        assert_eq!(lines[0].begin, 0.0);
        assert_eq!(lines[1].begin, 1.0);
        assert_eq!(lines[1].end, Some(2.0));
    }
}
