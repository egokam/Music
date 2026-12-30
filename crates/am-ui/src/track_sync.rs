//! The Properties window and the account: which values of [`TrackProps`] are
//! tags of the Apple library, how they are read from it, and what a save sends.
//!
//! Apple's server is the reference. A save sends only what the user changed, so
//! a value the window could not read is never overwritten with an empty one.

use crate::lang::{fill, tr};
use am_catalog::Catalog;
use am_cloudsync::daap::TrackMetadataEdit;
use am_cloudsync::track_assets::TrackAssets;
use am_cloudsync::track_tags::{equalizer_preset, equalizer_tag, TrackTags};
use std::path::Path;
use std::time::Duration;

use crate::track_menu::{parse_time, TrackProps};

/// Longest wait for the tags before the window opens with the local values.
const READ_TIMEOUT: Duration = Duration::from_secs(25);
/// Longest wait for an edit to be sent and read back.
const WRITE_TIMEOUT: Duration = Duration::from_secs(60);
const MAX_IMAGE_BYTES: usize = 10 * 1024 * 1024;

/// Label and native name of every equalizer preset. `TrackProps::equalizer` is
/// a position in this list, so new entries go at the end.
pub(crate) const EQUALIZERS: [(&str, &str); 23] = [
    ("None", ""),
    ("Acoustic", "Acoustic"),
    ("Bass booster", "Bass Booster"),
    ("Bass reducer", "Bass Reducer"),
    ("Classical", "Classical"),
    ("Dance", "Dance"),
    ("Electronic", "Electronic"),
    ("Hip-hop", "Hip-Hop"),
    ("Jazz", "Jazz"),
    ("Latin", "Latin"),
    ("Lounge", "Lounge"),
    ("Piano", "Piano"),
    ("Pop", "Pop"),
    ("R&B", "R&B"),
    ("Rock", "Rock"),
    ("Deep", "Deep"),
    ("Flat", "Flat"),
    ("Loudness", "Loudness"),
    ("Small speakers", "Small Speakers"),
    ("Spoken word", "Spoken Word"),
    ("Treble booster", "Treble Booster"),
    ("Treble reducer", "Treble Reducer"),
    ("Vocal booster", "Vocal Booster"),
];

/// Where the synced values of a track stand.
#[derive(Debug, Clone, PartialEq)]
pub enum CloudState {
    /// A file of this computer: nothing to sync.
    ThisComputer,
    /// An Apple Music song that is not in the account's library.
    NotInLibrary,
    /// The library could not be read.
    Unavailable(String),
    Ready(Box<TrackTags>),
}

/// Runs `$do!(field)` for every property that is a tag of the Apple library.
macro_rules! for_each_synced {
    ($do:ident) => {
        $do!(
            title,
            album,
            artist,
            album_artist,
            composer,
            grouping,
            genre,
            year,
            track_number,
            track_total,
            disc_number,
            disc_total,
            comment,
            lyrics,
            rating,
            bpm,
            compilation,
            use_work_movement,
            show_composer_everywhere,
            start_on,
            start,
            stop_on,
            stop,
            remember_position,
            skip_when_shuffling,
            volume_adjust,
            equalizer,
            sort_title,
            sort_album,
            sort_artist,
            sort_album_artist,
            sort_composer
        )
    };
}

fn number_text(value: u16) -> String {
    if value == 0 {
        String::new()
    } else {
        value.to_string()
    }
}

fn time_text(ms: u32) -> String {
    if ms == 0 {
        return String::new();
    }
    format!("{}:{:02}", ms / 60_000, ms / 1000 % 60)
}

fn number(label: &str, value: &str) -> Result<u16, String> {
    let value = value.trim();
    if value.is_empty() {
        return Ok(0);
    }
    value
        .parse()
        .map_err(|_| fill("{0}: enter a whole number between 0 and 65535", &[&label]))
}

fn time_ms(label: &str, on: bool, value: &str) -> Result<u32, String> {
    if !on || value.trim().is_empty() {
        return Ok(0);
    }
    parse_time(value)
        .ok()
        .and_then(|seconds| seconds.checked_mul(1000))
        .and_then(|ms| u32::try_from(ms).ok())
        .ok_or_else(|| fill("{0}: use the m:ss format (or seconds)", &[&label]))
}

impl TrackProps {
    /// The synced values as the window shows them; everything else is default.
    pub(crate) fn from_tags(tags: &TrackTags) -> Self {
        let preset = equalizer_preset(&tags.equalizer).unwrap_or("");
        Self {
            title: tags.title.clone(),
            album: tags.album.clone(),
            artist: tags.artist.clone(),
            album_artist: tags.album_artist.clone(),
            composer: tags.composer.clone(),
            grouping: tags.grouping.clone(),
            genre: tags.genre.clone(),
            comment: tags.comment.clone(),
            lyrics: tags.lyrics.clone(),
            year: number_text(tags.year),
            track_number: number_text(tags.track_number),
            track_total: number_text(tags.track_count),
            disc_number: number_text(tags.disc_number),
            disc_total: number_text(tags.disc_count),
            bpm: number_text(tags.bpm),
            rating: (tags.rating / 20).min(5),
            compilation: tags.compilation,
            use_work_movement: tags.use_work_name,
            show_composer_everywhere: tags.show_composer,
            start_on: tags.start_ms > 0,
            start: time_text(tags.start_ms),
            stop_on: tags.stop_ms > 0,
            stop: time_text(tags.stop_ms),
            remember_position: tags.remember_position,
            skip_when_shuffling: tags.skip_when_shuffling,
            volume_adjust: f32::from(tags.volume_adjust),
            equalizer: EQUALIZERS
                .iter()
                .position(|(_, native)| *native == preset)
                .unwrap_or(0),
            sort_title: tags.sort_title.clone(),
            sort_album: tags.sort_album.clone(),
            sort_artist: tags.sort_artist.clone(),
            sort_album_artist: tags.sort_album_artist.clone(),
            sort_composer: tags.sort_composer.clone(),
            ..Self::default()
        }
    }

    /// The values a list shows of a track whose tags are not known.
    pub(crate) fn of_track(track: &am_core::Track) -> Self {
        let number = |value: Option<u32>| value.map(|n| n.to_string()).unwrap_or_default();
        Self {
            title: track.title.clone(),
            artist: track.artist.clone(),
            album: track.album.clone(),
            genre: track.info.genre.clone().unwrap_or_default(),
            track_number: number(track.track_number),
            disc_number: number(track.disc_number),
            ..Self::default()
        }
    }

    /// What a document saved before the sync existed is compared with: the
    /// values that were filled in from the catalog are not edits, the ones only
    /// the user could have written are.
    fn unsynced_base(&self) -> Self {
        Self {
            title: self.title.clone(),
            album: self.album.clone(),
            artist: self.artist.clone(),
            genre: self.genre.clone(),
            track_number: self.track_number.clone(),
            disc_number: self.disc_number.clone(),
            ..Self::default()
        }
    }

    /// For a track whose tags could not be read: what the user changes from now
    /// on is recognised as an edit once the account answers.
    pub(crate) fn mark_unsynced(&mut self) {
        if self.cloud_base.is_none() {
            self.cloud_base = Some(Box::new(self.unsynced_base()));
        }
    }

    /// Takes the values of the account, keeping only the edits that never
    /// reached it (made offline, refused, or older than the sync).
    pub(crate) fn merge_tags(&mut self, tags: &TrackTags) {
        let server = Self::from_tags(tags);
        let empty = Self::default();
        // A document older than the sync does not say when its values were
        // written: they only fill what the account has empty.
        let old = self.cloud_base.is_none();
        let base = match self.cloud_base.take() {
            Some(base) => *base,
            None => self.unsynced_base(),
        };
        macro_rules! merge {
            ($($field:ident),+) => {
                $(if self.$field == base.$field || (old && server.$field != empty.$field) {
                    self.$field = server.$field.clone();
                })+
            };
        }
        for_each_synced!(merge);
        self.details_initialized = true;
        self.cloud_base = Some(Box::new(server));
    }

    /// The edit that brings the account from `tags` to these values. Fields
    /// the user left alone are not in it.
    pub(crate) fn cloud_edit(&self, tags: &TrackTags) -> Result<TrackMetadataEdit, String> {
        let shown = Self::from_tags(tags);
        let mut edit = TrackMetadataEdit::new(tags.cloud_id);
        macro_rules! copy {
            ($($field:ident => $tag:ident),+ $(,)?) => {
                $(if self.$field != shown.$field {
                    edit.$tag = Some(self.$field.clone());
                })+
            };
        }
        copy!(
            title => title,
            album => album,
            artist => artist,
            album_artist => album_artist,
            composer => composer,
            grouping => grouping,
            genre => genre,
            comment => comment,
            compilation => compilation,
            use_work_movement => use_work_name,
            show_composer_everywhere => show_composer,
            remember_position => remember_position,
            skip_when_shuffling => skip_when_shuffling,
            sort_title => sort_title,
            sort_album => sort_album,
            sort_artist => sort_artist,
            sort_album_artist => sort_album_artist,
            sort_composer => sort_composer,
        );
        macro_rules! numbers {
            ($($label:expr, $field:ident => $tag:ident),+ $(,)?) => {
                $(let value = number($label, &self.$field)?;
                if value != number($label, &shown.$field)? {
                    edit.$tag = Some(value.into());
                })+
            };
        }
        numbers!(
            tr("Year"), year => year,
            tr("Track number"), track_number => track_number,
            tr("Track count"), track_total => track_count,
            tr("Disc number"), disc_number => disc_number,
            tr("Disc count"), disc_total => disc_count,
            "BPM", bpm => bpm,
        );
        if self.rating != shown.rating {
            edit.rating = Some(u16::from(self.rating.min(5)) * 20);
        }
        let start = time_ms(tr("Start"), self.start_on, &self.start)?;
        if start != time_ms(tr("Start"), shown.start_on, &shown.start)? {
            edit.start_ms = Some(start);
        }
        let stop = time_ms(tr("End"), self.stop_on, &self.stop)?;
        if stop != time_ms(tr("End"), shown.stop_on, &shown.stop)? {
            edit.stop_ms = Some(stop);
        }
        let volume = self.volume_adjust.round().clamp(-100.0, 100.0) as i8;
        if volume != tags.volume_adjust {
            edit.volume_adjust = Some(volume);
        }
        if self.equalizer != shown.equalizer {
            let native = EQUALIZERS.get(self.equalizer).map_or("", |(_, name)| *name);
            edit.equalizer = Some(equalizer_tag(native));
        }

        // Apple repeats the name in the sort field. If only the name changed,
        // the song would still be listed under the old one.
        if edit.sort_title.is_none() && tags.sort_title == tags.title {
            edit.sort_title = edit.title.clone();
        }
        if edit.sort_album.is_none() && tags.sort_album == tags.album {
            edit.sort_album = edit.album.clone();
        }
        if edit.sort_artist.is_none() && tags.sort_artist == tags.artist {
            edit.sort_artist = edit.artist.clone();
        }
        Ok(edit)
    }
}

/// Reads the tags of a track from the account.
pub(crate) async fn read(catalog: &Catalog, data_dir: &Path, track_id: &str) -> CloudState {
    if am_catalog::is_local(track_id) {
        return CloudState::ThisComputer;
    }
    match tokio::time::timeout(READ_TIMEOUT, catalog.cloud_track_tags(data_dir, track_id)).await {
        Ok(Ok(Some(tags))) => CloudState::Ready(Box::new(tags)),
        Ok(Ok(None)) => CloudState::NotInLibrary,
        Ok(Err(error)) => CloudState::Unavailable(error.to_string()),
        Err(_) => CloudState::Unavailable(tr("the Apple server does not answer").into()),
    }
}

/// Keeps the values just read from the account, so that lyrics written on
/// another device are also the ones shown while the song plays here.
pub(crate) async fn adopt(
    catalog: &Catalog,
    track_id: &str,
    props: &mut TrackProps,
    cloud: &CloudState,
) {
    if let CloudState::Ready(tags) = cloud {
        props.merge_tags(tags);
        if let Err(error) = store(catalog, track_id, props).await {
            tracing::warn!(%error, "track properties not stored");
        }
    }
}

/// Reads the image to upload, refusing what Apple would not show.
fn read_image(path: &str) -> Result<Vec<u8>, String> {
    let path = path.trim();
    let path = path.strip_prefix("file:").unwrap_or(path).trim_matches('"');
    let bytes = std::fs::read(path).map_err(|e| fill("Can’t read the cover: {0}", &[&e]))?;
    let known = bytes.starts_with(&[0xff, 0xd8, 0xff]) || bytes.starts_with(b"\x89PNG\r\n");
    if !known {
        return Err(tr("Cover: choose a JPEG or PNG picture").into());
    }
    if bytes.len() > MAX_IMAGE_BYTES {
        return Err(tr("Cover: the picture is larger than 10 MB").into());
    }
    Ok(bytes)
}

/// What stops a save, checked before the window closes.
pub(crate) fn check(props: &TrackProps, cloud: &CloudState) -> Result<(), String> {
    props.validate()?;
    if let CloudState::Ready(tags) = cloud {
        let edit = props.cloud_edit(tags)?;
        if edit.title.is_some_and(|title| title.trim().is_empty()) {
            return Err(tr("Title: it cannot be empty").into());
        }
        if !props.artwork_path.trim().is_empty() {
            read_image(&props.artwork_path)?;
        }
    }
    Ok(())
}

/// A save that did not go through, and which parts the account has refused.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SaveError {
    pub reason: String,
    pub tags: bool,
    pub artwork: bool,
}

/// Nothing was saved at all.
impl From<String> for SaveError {
    fn from(reason: String) -> Self {
        Self {
            reason,
            tags: true,
            artwork: true,
        }
    }
}

async fn store(catalog: &Catalog, track_id: &str, props: &TrackProps) -> Result<(), String> {
    let json = serde_json::to_string(props).map_err(|e| e.to_string())?;
    catalog
        .db()
        .set_track_props(track_id, &json)
        .await
        .map_err(|e| e.to_string())
}

/// Writes the values of a file of this computer in the library, where the
/// lists read them. The audio file itself is not touched.
async fn save_file(
    catalog: &Catalog,
    data_dir: &Path,
    track_id: &str,
    props: &mut TrackProps,
) -> Result<(), String> {
    let row = am_catalog::local_row(track_id).ok_or(tr("song not found"))?;
    let audio = catalog.local_path(row).await.map_err(|e| e.to_string())?;
    let key = audio.display().to_string();
    let db = catalog.db();
    let info = db.custom_info(&key).await.map_err(|e| e.to_string())?;
    let current = info.and_then(|info| info.cover).unwrap_or_default();
    let chosen = props.artwork_path.trim();
    let chosen = chosen
        .strip_prefix("file:")
        .unwrap_or(chosen)
        .trim_matches('"');
    let number = |value: &str| value.trim().parse().ok();
    let form = am_local::CustomTrack {
        cover: (!chosen.is_empty() && chosen != current).then(|| chosen.into()),
        title: props.title.clone(),
        artist: props.artist.clone(),
        album: props.album.clone(),
        album_artist: props.album_artist.clone(),
        composer: props.composer.clone(),
        genre: props.genre.clone(),
        comment: props.comment.clone(),
        year: number(&props.year),
        track_number: number(&props.track_number),
        disc_number: number(&props.disc_number),
        audio,
    };
    am_local::save_custom(db, &data_dir.join("covers"), &form)
        .await
        .map_err(|e| e.to_string())?;
    // The library keeps its own copy of the cover.
    let info = db.custom_info(&key).await.map_err(|e| e.to_string())?;
    props.artwork_path = info.and_then(|info| info.cover).unwrap_or_default();
    Ok(())
}

/// Stores the document here, then sends the edits to the account. An edit the
/// account did not take stays pending for the next time the window is opened.
/// The answer is the text to show.
pub(crate) async fn save(
    catalog: &Catalog,
    data_dir: &Path,
    track_id: &str,
    mut props: TrackProps,
    cloud: &CloudState,
) -> Result<String, SaveError> {
    check(&props, cloud)?;
    let CloudState::Ready(tags) = cloud else {
        store(catalog, track_id, &props).await?;
        if *cloud == CloudState::ThisComputer {
            save_file(catalog, data_dir, track_id, &mut props).await?;
            store(catalog, track_id, &props).await?;
        }
        return Ok(match cloud {
            CloudState::Unavailable(_) => {
                tr("Properties saved only on this computer: Apple library not reachable")
            }
            _ => tr("Changes saved on this computer"),
        }
        .into());
    };
    let edit = props.cloud_edit(tags)?;
    // An error here only concerns the lyrics: the rest is still sent.
    let lyrics = if props.lyrics.trim() == tags.lyrics.trim() {
        Ok(None)
    } else {
        apple_has_lyrics(catalog, track_id, tags)
            .await
            .map(|apple| lyrics_to_send(&props.lyrics, &tags.lyrics, apple))
    };
    let new_artwork = !props.artwork_path.trim().is_empty() || props.artwork_reset;
    // Stored first: closing the app during the upload must not lose the form.
    props.cloud_base = Some(Box::new(TrackProps::from_tags(tags)));
    store(catalog, track_id, &props).await?;
    if edit.is_empty() && lyrics == Ok(None) && !new_artwork {
        return Ok(if props.lyrics.trim() == tags.lyrics.trim() {
            tr("Properties saved")
        } else {
            tr("Lyrics saved on this computer")
        }
        .into());
    }

    // The parts are independent: what one could not send stays pending without
    // stopping the others.
    let mut now = tags.as_ref().clone();
    let mut errors = Vec::new();
    let (mut tags_refused, mut artwork_refused) = (false, false);
    if !edit.is_empty() {
        let sent = tokio::time::timeout(
            WRITE_TIMEOUT,
            catalog.write_cloud_track_tags(data_dir, edit),
        )
        .await
        .map_err(|_| tr("the Apple server does not answer").to_string())
        .and_then(|result| result.map_err(|e| e.to_string()));
        match sent {
            Ok(saved) => {
                now = TrackTags {
                    lyrics: now.lyrics,
                    ..saved
                }
            }
            Err(error) => {
                tags_refused = true;
                errors.push(error);
            }
        }
    }
    match lyrics {
        Ok(None) => {}
        Ok(Some(text)) => match send_lyrics(catalog, data_dir, tags.cloud_id, &text).await {
            Ok(()) => now.lyrics = text,
            Err(error) => errors.push(fill("lyrics: {0}", &[&error])),
        },
        Err(error) => errors.push(fill("lyrics: {0}", &[&error])),
    }
    if new_artwork {
        match send_artwork(catalog, data_dir, tags, &props).await {
            Ok(()) => props.artwork_path.clear(),
            Err(error) => {
                artwork_refused = true;
                errors.push(fill("cover: {0}", &[&error]));
            }
        }
    }
    props.cloud_base = Some(Box::new(TrackProps::from_tags(&now)));
    store(catalog, track_id, &props).await?;
    if errors.is_empty() {
        return Ok(tr("Properties synced with your Apple library").into());
    }
    Err(SaveError {
        reason: fill(
            "Properties not fully synced: {0}. The changes are saved on this computer: \
             reopen the window and press Save to try again.",
            &[&errors.join("; ")],
        ),
        tags: tags_refused,
        artwork: artwork_refused,
    })
}

/// Whether Apple Music has its own lyrics for a song of the library.
async fn apple_has_lyrics(
    catalog: &Catalog,
    track_id: &str,
    tags: &TrackTags,
) -> Result<bool, String> {
    let id = tags
        .catalog_id
        .map_or_else(|| track_id.to_string(), |id| id.to_string());
    match tokio::time::timeout(READ_TIMEOUT, catalog.lyrics(&id)).await {
        Ok(Ok(lines)) => Ok(!lines.is_empty()),
        Ok(Err(error)) => Err(error.to_string()),
        Err(_) => Err(tr("the Apple server does not answer").into()),
    }
}

/// The lyrics the account must have, or `None` when it already has them.
///
/// The other devices show the user's lyrics still, even when they carry the
/// times: over Apple's they would take the animation away. So a correction of
/// Apple's stays on this computer, where [`TrackProps::merge_tags`] keeps it as
/// an edit the account does not have.
fn lyrics_to_send(own: &str, account: &str, apple_has: bool) -> Option<String> {
    let wanted = if apple_has { "" } else { own };
    (wanted.trim() != account.trim()).then(|| wanted.to_string())
}

async fn send_lyrics(
    catalog: &Catalog,
    data_dir: &Path,
    cloud_id: u32,
    text: &str,
) -> Result<(), String> {
    let sent = if text.trim().is_empty() {
        catalog.remove_cloud_track_lyrics(data_dir, cloud_id).await
    } else {
        let assets = TrackAssets {
            lyrics: Some(text.to_string()),
            ..Default::default()
        };
        catalog
            .upload_cloud_track_assets(data_dir, cloud_id, assets)
            .await
    };
    sent.map_err(|e| e.to_string())
}

/// Sends the chosen image, or the one of the catalog to undo an older one:
/// removing the artwork would leave the song without any.
async fn send_artwork(
    catalog: &Catalog,
    data_dir: &Path,
    tags: &TrackTags,
    props: &TrackProps,
) -> Result<(), String> {
    let image = if props.artwork_path.trim().is_empty() {
        let id = tags
            .catalog_id
            .ok_or(tr("the song is not in the Apple Music catalogue"))?;
        catalog
            .catalog_artwork(id)
            .await
            .map_err(|e| e.to_string())?
    } else {
        read_image(&props.artwork_path)?
    };
    let assets = TrackAssets {
        artwork: Some(image),
        ..Default::default()
    };
    catalog
        .upload_cloud_track_assets(data_dir, tags.cloud_id, assets)
        .await
        .map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tags() -> TrackTags {
        TrackTags {
            cloud_id: 9,
            title: "Persi".into(),
            album: "Album".into(),
            artist: "Artist".into(),
            album_artist: "Album artist".into(),
            composer: "Composer".into(),
            genre: "Hip-Hop/Rap".into(),
            year: 2023,
            track_number: 8,
            track_count: 22,
            disc_number: 1,
            disc_count: 1,
            sort_title: "Persi".into(),
            sort_album: "Album".into(),
            sort_artist: "Artist".into(),
            ..Default::default()
        }
    }

    #[test]
    fn saving_without_changes_sends_nothing() {
        // Values the form cannot show exactly must not turn into edits.
        let odd = TrackTags {
            rating: 90,
            start_ms: 61_500,
            equalizer: "My preset".into(),
            volume_adjust: -7,
            ..tags()
        };
        let mut props = TrackProps::default();
        props.merge_tags(&odd);
        assert!(props.cloud_edit(&odd).expect("edit").is_empty());
    }

    #[test]
    fn an_old_document_without_tags_never_clears_the_account() {
        // Before the sync, the empty composer, album artist and year of an
        // Apple song were saved as if they had been written by the user.
        let mut props: TrackProps = serde_json::from_str(
            r#"{"title":"Catalogue title","details_initialized":true,"bpm":"120","rating":4}"#,
        )
        .expect("old JSON");
        props.merge_tags(&tags());
        assert_eq!(props.title, "Persi");
        assert_eq!(props.composer, "Composer");
        assert_eq!(props.year, "2023");

        // What only the user could have written is sent at the first save.
        let edit = props.cloud_edit(&tags()).expect("edit");
        assert_eq!(edit.bpm, Some(120));
        assert_eq!(edit.rating, Some(80));
        assert_eq!(
            edit,
            TrackMetadataEdit {
                bpm: Some(120),
                rating: Some(80),
                ..TrackMetadataEdit::new(9)
            }
        );
    }

    #[test]
    fn an_old_document_does_not_replace_a_value_of_the_account() {
        let mut props: TrackProps =
            serde_json::from_str(r#"{"rating":4,"bpm":"99"}"#).expect("old JSON");
        let rated = TrackTags {
            rating: 100,
            ..tags()
        };
        props.merge_tags(&rated);
        assert_eq!(props.rating, 5);
        assert_eq!(props.bpm, "99");
    }

    #[test]
    fn a_wrong_value_is_reported_before_saving() {
        let cloud = CloudState::Ready(Box::new(tags()));
        let mut props = TrackProps::default();
        props.merge_tags(&tags());
        assert!(check(&props, &cloud).is_ok());
        props.title = " ".into();
        assert!(check(&props, &cloud).is_err());
        props.title = "Persi".into();
        props.bpm = "120.5".into();
        assert!(check(&props, &cloud).is_err());
    }

    #[test]
    fn only_changed_fields_are_sent_and_cleared_ones_are_empty() {
        let mut props = TrackProps::default();
        props.merge_tags(&tags());
        props.title = "New".into();
        props.composer.clear();
        props.year.clear();
        props.equalizer = 8;
        props.volume_adjust = 25.0;
        props.stop_on = true;
        props.stop = "1:30".into();
        let edit = props.cloud_edit(&tags()).expect("edit");
        assert_eq!(
            edit,
            TrackMetadataEdit {
                title: Some("New".into()),
                sort_title: Some("New".into()),
                composer: Some(String::new()),
                year: Some(0),
                equalizer: Some("#!#109#!#".into()),
                volume_adjust: Some(25),
                stop_ms: Some(90_000),
                ..TrackMetadataEdit::new(9)
            }
        );
    }

    #[test]
    fn a_change_from_another_device_wins_over_the_last_synced_value() {
        let mut props = TrackProps::default();
        props.merge_tags(&TrackTags { bpm: 120, ..tags() });
        assert_eq!(props.bpm, "120");
        // Cleared on the phone since then.
        props.merge_tags(&tags());
        assert_eq!(props.bpm, "");
        assert!(props.cloud_edit(&tags()).expect("edit").is_empty());
    }

    #[test]
    fn an_edit_that_did_not_reach_the_account_stays_pending() {
        let mut props = TrackProps::default();
        props.merge_tags(&tags());
        props.comment = "to send".into();
        let json = serde_json::to_string(&props).expect("JSON");
        let mut reopened: TrackProps = serde_json::from_str(&json).expect("saved JSON");
        let changed_elsewhere = TrackTags { bpm: 90, ..tags() };
        reopened.merge_tags(&changed_elsewhere);
        assert_eq!(reopened.bpm, "90");
        let edit = reopened.cloud_edit(&changed_elsewhere).expect("edit");
        assert_eq!(edit.comment.as_deref(), Some("to send"));
        assert_eq!(edit.bpm, None);
    }

    #[test]
    fn an_edit_made_without_the_account_is_sent_later() {
        let mut props = TrackProps {
            title: "Persi".into(),
            details_initialized: true,
            ..Default::default()
        };
        props.mark_unsynced();
        props.title = "New".into();
        props.merge_tags(&tags());
        let edit = props.cloud_edit(&tags()).expect("edit");
        assert_eq!(edit.title.as_deref(), Some("New"));
        assert_eq!(edit.composer, None);
    }

    #[test]
    fn a_correction_of_apples_lyrics_stays_on_this_computer() {
        // Only the songs without lyrics take the user's to the account.
        assert_eq!(lyrics_to_send("mio", "", false), Some("mio".into()));
        assert_eq!(lyrics_to_send("", "mio", false), Some(String::new()));
        assert_eq!(lyrics_to_send("corrected", "", true), None);
        // One sent in the past gives way to Apple's.
        assert_eq!(
            lyrics_to_send("new", "corrected", true),
            Some(String::new())
        );
        // Kept here, it is still there each time the account is read.
        let account = TrackTags::default();
        let mut props = TrackProps {
            lyrics: "corrected".into(),
            cloud_base: Some(Box::new(TrackProps::from_tags(&account))),
            ..Default::default()
        };
        for _ in 0..2 {
            props.merge_tags(&account);
            assert_eq!(props.lyrics, "corrected");
        }
    }

    #[test]
    fn lyrics_follow_the_same_rules_as_the_tags() {
        let written = TrackTags {
            lyrics: "from the phone".into(),
            ..tags()
        };
        let mut props = TrackProps::default();
        props.merge_tags(&written);
        assert_eq!(props.lyrics, "from the phone");
        // Removed on the phone since then.
        props.merge_tags(&tags());
        assert_eq!(props.lyrics, "");
        // Written here before the sync existed: still to be sent.
        let mut old: TrackProps =
            serde_json::from_str(r#"{"lyrics":"written here"}"#).expect("old JSON");
        old.merge_tags(&tags());
        assert_eq!(old.lyrics, "written here");
        assert!(old.cloud_edit(&tags()).expect("edit").is_empty());
    }

    #[test]
    fn only_images_are_accepted_as_artwork() {
        let directory = std::env::temp_dir();
        let path = directory.join(format!("am-cover-{}.txt", std::process::id()));
        std::fs::write(&path, b"not an image").expect("write");
        let refused = read_image(&path.to_string_lossy());
        std::fs::write(&path, [0xff, 0xd8, 0xff, 0xe0]).expect("write");
        let accepted = read_image(&format!("\"{}\"", path.display()));
        std::fs::remove_file(&path).expect("remove");
        assert!(refused.is_err());
        assert!(accepted.is_ok());
        assert!(read_image(&path.to_string_lossy()).is_err());
    }

    #[test]
    fn numbers_apple_cannot_store_are_refused() {
        let mut props = TrackProps::default();
        props.merge_tags(&tags());
        props.bpm = "120.5".into();
        assert!(props.cloud_edit(&tags()).is_err());
        props.bpm = "70000".into();
        assert!(props.cloud_edit(&tags()).is_err());
    }

    #[test]
    fn every_equalizer_preset_has_a_native_name() {
        for (label, native) in EQUALIZERS.iter().skip(1) {
            assert!(!equalizer_tag(native).is_empty(), "{label}");
        }
    }

    /// One second of silence in a WAV file.
    fn wav() -> Vec<u8> {
        let data = 8_000_u32 * 2;
        let mut bytes = b"RIFF".to_vec();
        bytes.extend((36 + data).to_le_bytes());
        bytes.extend(b"WAVEfmt ");
        bytes.extend(16_u32.to_le_bytes());
        bytes.extend(1_u16.to_le_bytes());
        bytes.extend(1_u16.to_le_bytes());
        bytes.extend(8_000_u32.to_le_bytes());
        bytes.extend(16_000_u32.to_le_bytes());
        bytes.extend(2_u16.to_le_bytes());
        bytes.extend(16_u16.to_le_bytes());
        bytes.extend(b"data");
        bytes.extend(data.to_le_bytes());
        bytes.resize(bytes.len() + data as usize, 0);
        bytes
    }

    #[tokio::test]
    async fn the_changes_of_a_file_are_in_the_library_after_a_restart() {
        let dir = std::env::temp_dir().join(format!("am-ui-file-{}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("folder");
        let audio = dir.join("song.wav");
        std::fs::write(&audio, wav()).expect("wav");
        let picture = dir.join("cover.png");
        image::RgbImage::new(4, 4).save(&picture).expect("cover");
        let services = crate::glass::preview_tests::services().await;
        let form = am_local::CustomTrack {
            audio: audio.clone(),
            title: "First".into(),
            ..Default::default()
        };
        let db = services.catalog.db();
        let row = am_local::save_custom(db, &dir, &form).await.expect("add");
        let id = format!("local:{row}");
        let props = TrackProps {
            title: "After".into(),
            artist: "Artist".into(),
            year: "1999".into(),
            artwork_path: picture.display().to_string(),
            ..Default::default()
        };
        let cloud = CloudState::ThisComputer;
        save(&services.catalog, &dir, &id, props, &cloud)
            .await
            .expect("save");

        // Read as the lists do, without anything kept by this session.
        let tracks = services.catalog.local_tracks().await.expect("tracks");
        assert_eq!(tracks.len(), 1);
        assert_eq!(
            (tracks[0].id.0.as_str(), tracks[0].title.as_str()),
            (id.as_str(), "After")
        );
        assert_eq!(tracks[0].artist, "Artist");
        let shown = tracks[0]
            .artwork
            .as_ref()
            .expect("cover")
            .url_template
            .clone();
        let copy = shown.strip_prefix("file:").expect("a file").to_string();
        assert_ne!(copy, picture.display().to_string());
        // Saving again without choosing another cover keeps that one.
        let json = db.track_props(&id).await.expect("read").expect("stored");
        let mut props: TrackProps = serde_json::from_str(&json).expect("json");
        assert_eq!(props.artwork_path, copy);
        props.title = "Again".into();
        save(&services.catalog, &dir, &id, props, &cloud)
            .await
            .expect("save");
        let tracks = services.catalog.local_tracks().await.expect("tracks");
        assert_eq!(tracks[0].title, "Again");
        assert_eq!(
            tracks[0].artwork.as_ref().expect("cover").url_template,
            shown
        );
        assert!(std::path::Path::new(&copy).is_file());
        services.engine.shutdown();
        let _ = std::fs::remove_dir_all(&dir);
    }
}
