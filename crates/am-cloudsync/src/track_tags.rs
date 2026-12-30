//! The tags of a cloud library song, read from `/databases/1/items` and changed with the
//! DAAP `ChangeTracks` edit.
//!
//! Names, types and scales come from the descriptor table of AMPLibraryAgent and from
//! what the server returns for songs changed with the official clients. A missing tag is
//! the same as an empty value.

use crate::daap::{DmapNode, TrackMetadataEdit};

/// Equalizer presets in the order of the native table: the preset at position `n` is
/// saved in `aseq` as `#!#<100 + n>#!#`.
pub const EQUALIZER_PRESETS: [&str; 22] = [
    "Acoustic",
    "Bass Booster",
    "Bass Reducer",
    "Classical",
    "Dance",
    "Deep",
    "Electronic",
    "Flat",
    "Hip-Hop",
    "Jazz",
    "Latin",
    "Loudness",
    "Lounge",
    "Piano",
    "Pop",
    "R&B",
    "Rock",
    "Small Speakers",
    "Spoken Word",
    "Treble Booster",
    "Treble Reducer",
    "Vocal Booster",
];

/// `aseq` value of a preset; empty if the name isn't a native one.
pub fn equalizer_tag(preset: &str) -> String {
    EQUALIZER_PRESETS
        .iter()
        .position(|name| *name == preset)
        .map(|index| format!("#!#{}#!#", 100 + index))
        .unwrap_or_default()
}

/// Native preset of an `aseq` value; `None` for no preset or one made by the user.
pub fn equalizer_preset(tag: &str) -> Option<&'static str> {
    let number: usize = tag.strip_prefix("#!#")?.strip_suffix("#!#")?.parse().ok()?;
    EQUALIZER_PRESETS.get(number.checked_sub(100)?).copied()
}

/// Values of the editable tags of a song, as the server knows them.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TrackTags {
    /// Numeric cloud ID (`miid`), used in edits.
    pub cloud_id: u32,
    pub title: String,
    pub album: String,
    pub artist: String,
    pub album_artist: String,
    pub composer: String,
    pub grouping: String,
    pub genre: String,
    pub comment: String,
    pub year: u16,
    pub track_number: u16,
    pub track_count: u16,
    pub disc_number: u16,
    pub disc_count: u16,
    pub bpm: u16,
    /// 0-100, twenty points per star.
    pub rating: u8,
    pub compilation: bool,
    pub start_ms: u32,
    pub stop_ms: u32,
    /// Volume adjustment, from -100 to 100.
    pub volume_adjust: i8,
    /// Raw value of `aseq`: see [`equalizer_preset`].
    pub equalizer: String,
    pub skip_when_shuffling: bool,
    pub remember_position: bool,
    pub use_work_name: bool,
    pub show_composer: bool,
    pub sort_title: String,
    pub sort_album: String,
    pub sort_artist: String,
    pub sort_album_artist: String,
    pub sort_composer: String,
    /// Read only: plays on every device.
    pub play_count: u32,
    /// Read only: last play, in Unix seconds.
    pub last_played: Option<u32>,
    /// Read only: the matching song in the Apple Music catalogue.
    pub catalog_id: Option<u64>,
    /// Read only: digest of the custom lyrics; empty if there are none.
    pub lyrics_token: String,
    /// Read only: see [`Self::has_custom_artwork`].
    pub artwork_token: String,
    /// Custom lyrics. They aren't a tag: whoever downloaded them with
    /// [`crate::track_assets::read_lyrics`] fills this in.
    pub lyrics: String,
}

impl TrackTags {
    /// Reads an `mlit` element of `/databases/1/items`.
    pub fn from_item(item: &DmapNode) -> Option<Self> {
        let cloud_id = item.child("miid").and_then(DmapNode::u32)?;
        let text = |tag: &str| item.child(tag).map(DmapNode::text).unwrap_or_default();
        let number = |tag: &str| {
            item.child(tag)
                .filter(|node| node.payload.len() <= 4)
                .map(|node| {
                    node.payload
                        .iter()
                        .fold(0u32, |value, byte| (value << 8) | u32::from(*byte))
                })
                .unwrap_or(0)
        };
        let small = |tag: &str| u16::try_from(number(tag)).unwrap_or(u16::MAX);
        let flag = |tag: &str| number(tag) != 0;
        Some(Self {
            cloud_id,
            title: text("minm"),
            album: text("asal"),
            artist: text("asar"),
            album_artist: text("asaa"),
            composer: text("ascp"),
            grouping: text("agrp"),
            genre: text("asgn"),
            comment: text("ascm"),
            year: small("asyr"),
            track_number: small("astn"),
            track_count: small("astc"),
            disc_number: small("asdn"),
            disc_count: small("asdc"),
            bpm: small("asbt"),
            rating: u8::try_from(number("asur")).unwrap_or(u8::MAX),
            compilation: flag("asco"),
            start_ms: number("asst"),
            stop_ms: number("assp"),
            volume_adjust: item
                .child("asrv")
                .and_then(|node| node.payload.first())
                .map_or(0, |byte| i8::from_be_bytes([*byte])),
            equalizer: text("aseq"),
            skip_when_shuffling: flag("ases"),
            remember_position: flag("asbk"),
            use_work_name: flag("ajuw"),
            show_composer: flag("ajcA"),
            sort_title: text("assn"),
            sort_album: text("assu"),
            sort_artist: text("assa"),
            sort_album_artist: text("assl"),
            sort_composer: text("assc"),
            play_count: number("aspc"),
            last_played: Some(number("aspl")).filter(|time| *time != 0),
            catalog_id: item
                .child("ajra")
                .and_then(DmapNode::u64)
                .filter(|id| *id != 0),
            lyrics_token: text("aeCt"),
            artwork_token: text("aeCT"),
            lyrics: String::new(),
        })
    }

    /// True if the cover is an uploaded image: its token is the SHA-256 of the file,
    /// while Apple Music's is a path. It is also true if the cover was removed, because
    /// the server doesn't bring back the original one.
    pub fn has_custom_artwork(&self) -> bool {
        !self.artwork_token.contains('/')
    }

    /// Tags of the edit that the server doesn't report yet with the value sent. Empty
    /// when the change has fully arrived.
    pub fn missing_from(&self, edit: &TrackMetadataEdit) -> Vec<&'static str> {
        let mut missing = Vec::new();
        macro_rules! check {
            ($($field:ident => $name:literal),+ $(,)?) => {
                $(if edit.$field.as_ref().is_some_and(|sent| *sent != self.$field) {
                    missing.push($name);
                })+
            };
        }
        check!(
            title => "title",
            album => "album",
            artist => "artist",
            album_artist => "album artist",
            composer => "composer",
            grouping => "grouping",
            genre => "genre",
            comment => "comment",
            year => "year",
            track_count => "track count",
            disc_number => "disc number",
            disc_count => "disc count",
            bpm => "BPM",
            compilation => "compilation",
            start_ms => "start",
            stop_ms => "fine",
            volume_adjust => "volume",
            equalizer => "equalizer",
            skip_when_shuffling => "skip when shuffling",
            remember_position => "remember position",
            use_work_name => "work and movement",
            show_composer => "show composer",
            sort_title => "sort title",
            sort_album => "sort album",
            sort_artist => "sort artist",
            sort_album_artist => "sort album artist",
            sort_composer => "sort composer",
        );
        if edit
            .track_number
            .is_some_and(|sent| sent != u32::from(self.track_number))
        {
            missing.push("track number");
        }
        if edit
            .rating
            .is_some_and(|sent| sent != u16::from(self.rating))
        {
            missing.push("stars");
        }
        missing
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::daap::{build_change_tracks_edit_body, parse_dmap, ChangeTracksEdit};

    /// What is written must read back identical with the same tags.
    #[test]
    fn an_edit_reads_back_as_the_same_values() {
        let edit = TrackMetadataEdit {
            title: Some("Café".into()),
            comment: Some(String::new()),
            bpm: Some(128),
            rating: Some(80),
            track_number: Some(4),
            compilation: Some(true),
            start_ms: Some(1_500),
            stop_ms: Some(61_000),
            volume_adjust: Some(-40),
            equalizer: Some(equalizer_tag("Jazz")),
            skip_when_shuffling: Some(true),
            remember_position: Some(false),
            use_work_name: Some(true),
            show_composer: Some(true),
            sort_title: Some("Caffe".into()),
            ..TrackMetadataEdit::new(7)
        };
        let body = build_change_tracks_edit_body(&ChangeTracksEdit {
            revision: 1,
            session_id: 0,
            timestamp: None,
            aj_fa: None,
            aj_fl: None,
            tracks: vec![edit.clone()],
        })
        .expect("body");
        let roots = parse_dmap(&body).expect("DMAP");
        let item = &roots[0].child("mlcl").expect("mlcl").children[0];
        let tags = TrackTags::from_item(item).expect("tag");
        assert_eq!(tags.cloud_id, 7);
        assert_eq!(tags.volume_adjust, -40);
        assert_eq!(tags.start_ms, 1_500);
        assert_eq!(tags.equalizer, "#!#109#!#");
        assert!(tags.missing_from(&edit).is_empty());
    }

    #[test]
    fn values_the_server_did_not_take_are_named() {
        let edit = TrackMetadataEdit {
            bpm: Some(120),
            rating: Some(20),
            comment: Some("test".into()),
            ..TrackMetadataEdit::new(7)
        };
        let tags = TrackTags {
            cloud_id: 7,
            bpm: 120,
            ..Default::default()
        };
        assert_eq!(tags.missing_from(&edit), vec!["comment", "stars"]);
    }

    #[test]
    fn equalizer_presets_follow_the_native_numbers() {
        assert_eq!(equalizer_tag("Acoustic"), "#!#100#!#");
        assert_eq!(equalizer_tag("Vocal Booster"), "#!#121#!#");
        assert_eq!(equalizer_tag("My preset"), "");
        assert_eq!(equalizer_preset("#!#116#!#"), Some("Rock"));
        assert_eq!(equalizer_preset("#!#99#!#"), None);
        assert_eq!(equalizer_preset("My preset"), None);
        assert_eq!(equalizer_preset(""), None);
    }
}
