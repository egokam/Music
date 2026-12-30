//! Search and ordering of the tracks of a playlist.

use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};
use std::sync::Arc;

use am_core::Track;

/// What a playlist is ordered by. `Added` is the order of the playlist itself,
/// where a new track goes to the end.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub enum SortKey {
    #[default]
    Added,
    Title,
    Artist,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub struct PlaylistSort {
    pub key: SortKey,
    pub descending: bool,
}

impl PlaylistSort {
    /// Position of the key in the selector.
    pub fn index(self) -> usize {
        match self.key {
            SortKey::Added => 0,
            SortKey::Title => 1,
            SortKey::Artist => 2,
        }
    }

    pub fn key_at(index: usize) -> SortKey {
        match index {
            1 => SortKey::Title,
            2 => SortKey::Artist,
            _ => SortKey::Added,
        }
    }

    /// The form written to `config.toml`.
    pub fn encode(self) -> String {
        let key = match self.key {
            SortKey::Added => "added",
            SortKey::Title => "title",
            SortKey::Artist => "artist",
        };
        let direction = if self.descending { "desc" } else { "asc" };
        format!("{key}:{direction}")
    }

    /// Anything unknown reads as the default.
    pub fn decode(value: &str) -> Self {
        let (key, direction) = value.split_once(':').unwrap_or((value, "asc"));
        Self {
            key: match key {
                "title" => SortKey::Title,
                "artist" => SortKey::Artist,
                _ => SortKey::Added,
            },
            descending: direction == "desc",
        }
    }
}

impl crate::App {
    /// The order last chosen for this playlist.
    pub(crate) fn playlist_sort(&self, id: &str) -> PlaylistSort {
        let config = self.services.config.lock();
        let saved = config.ui.playlist_sort.get(id);
        saved.map_or_else(PlaylistSort::default, |value| PlaylistSort::decode(value))
    }

    /// Kept in `config.toml`, which the next tick writes.
    pub(crate) fn set_playlist_sort(&mut self, id: String, sort: PlaylistSort) {
        let mut config = self.services.config.lock();
        config.ui.playlist_sort.insert(id, sort.encode());
    }
}

/// What the open playlist page shows, rebuilt only when its inputs change.
#[derive(Default)]
pub(crate) struct PlaylistView {
    id: String,
    pub query: String,
    key: Option<(u64, PlaylistSort, String)>,
    ordered: Arc<Vec<Track>>,
    shown: Arc<Vec<Track>>,
    /// While the rows are drawn: the whole playlist, which a click plays.
    pub queue: Option<Arc<Vec<Track>>>,
}

impl PlaylistView {
    /// The whole playlist in order, and the rows matching the search.
    pub fn arrange(
        &mut self,
        id: &str,
        tracks: &[Track],
        sort: PlaylistSort,
    ) -> (Arc<Vec<Track>>, Arc<Vec<Track>>) {
        if self.id != id {
            self.id = id.to_owned();
            self.query.clear();
            self.key = None;
        }
        let mut hasher = DefaultHasher::new();
        for track in tracks {
            // Everything a row shows, or an edited song would keep its old text.
            track.id.as_str().hash(&mut hasher);
            (&track.title, &track.artist, &track.album).hash(&mut hasher);
            (track.disc_number, track.track_number, track.duration_ms).hash(&mut hasher);
            (track.is_favourite, track.info.explicit, &track.info.genre).hash(&mut hasher);
            let artwork = track.artwork.as_ref();
            artwork.map(|art| &art.url_template).hash(&mut hasher);
        }
        let key = (hasher.finish(), sort, self.query.clone());
        if self.key.as_ref() != Some(&key) {
            self.ordered = Arc::new(sorted(tracks, sort));
            self.shown = if self.query.trim().is_empty() {
                self.ordered.clone()
            } else {
                Arc::new(matching(&self.ordered, &self.query))
            };
            self.key = Some(key);
        }
        (self.ordered.clone(), self.shown.clone())
    }

    /// The queue for a click on the row of `track`, shown at `index`.
    pub fn queue_from(&self, track: &Track, index: usize) -> Option<(Vec<Track>, usize)> {
        let queue = self.queue.as_ref()?;
        let same = |other: &Track| other.id == track.id;
        let start = if queue.get(index).is_some_and(same) {
            index
        } else {
            queue.iter().position(same)?
        };
        Some((queue.to_vec(), start))
    }
}

/// Lower case without the accents of Latin letters, so that "E" finds "È".
fn fold(value: &str) -> String {
    value
        .chars()
        .flat_map(char::to_lowercase)
        .map(|c| match c {
            'à' | 'á' | 'â' | 'ã' | 'ä' | 'å' => 'a',
            'è' | 'é' | 'ê' | 'ë' => 'e',
            'ì' | 'í' | 'î' | 'ï' => 'i',
            'ò' | 'ó' | 'ô' | 'õ' | 'ö' => 'o',
            'ù' | 'ú' | 'û' | 'ü' => 'u',
            'ç' => 'c',
            'ñ' => 'n',
            other => other,
        })
        .collect()
}

/// The tracks in the chosen order.
pub fn sorted(tracks: &[Track], sort: PlaylistSort) -> Vec<Track> {
    let mut out = tracks.to_vec();
    match sort.key {
        SortKey::Added => {}
        SortKey::Title => out.sort_by_cached_key(|t| (fold(&t.title), fold(&t.artist))),
        // Within an artist the albums stay together, in their own track order.
        SortKey::Artist => out.sort_by_cached_key(|t| {
            (
                fold(&t.artist),
                fold(&t.album),
                t.disc_number,
                t.track_number,
                fold(&t.title),
            )
        }),
    }
    if sort.descending {
        out.reverse();
    }
    out
}

/// Tracks whose title, artist or album contain every word of `query`.
pub fn matching(tracks: &[Track], query: &str) -> Vec<Track> {
    let words: Vec<String> = query.split_whitespace().map(fold).collect();
    tracks
        .iter()
        .filter(|t| {
            let text = fold(&format!("{}\n{}\n{}", t.title, t.artist, t.album));
            words.iter().all(|word| text.contains(word))
        })
        .cloned()
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn track(title: &str, artist: &str) -> Track {
        Track {
            id: am_core::Id::new(title),
            title: title.into(),
            artist: artist.into(),
            album: "Disc".into(),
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

    fn titles(tracks: &[Track]) -> Vec<&str> {
        tracks.iter().map(|t| t.title.as_str()).collect()
    }

    fn list() -> Vec<Track> {
        vec![
            track("Zebra", "anna"),
            track("Èra", "Carlo"),
            track("alba", "Bruno"),
        ]
    }

    #[test]
    fn orders_by_each_key_in_both_directions() {
        let by = |key, descending| sorted(&list(), PlaylistSort { key, descending });
        assert_eq!(titles(&by(SortKey::Added, false)), ["Zebra", "Èra", "alba"]);
        assert_eq!(titles(&by(SortKey::Added, true)), ["alba", "Èra", "Zebra"]);
        assert_eq!(titles(&by(SortKey::Title, false)), ["alba", "Èra", "Zebra"]);
        assert_eq!(titles(&by(SortKey::Title, true)), ["Zebra", "Èra", "alba"]);
        assert_eq!(
            titles(&by(SortKey::Artist, false)),
            ["Zebra", "alba", "Èra"]
        );
    }

    #[test]
    fn an_edited_song_is_shown_again() {
        let mut view = PlaylistView::default();
        let mut tracks = list();
        let sort = PlaylistSort::default();
        view.arrange("p.1", &tracks, sort);
        tracks[0].title = "New".into();
        let (_, shown) = view.arrange("p.1", &tracks, sort);
        assert_eq!(shown[0].title, "New");
    }

    #[test]
    fn search_ignores_case_and_accents() {
        assert_eq!(titles(&matching(&list(), "ERA")), ["Èra"]);
        assert_eq!(titles(&matching(&list(), "disc bru")), ["alba"]);
        assert!(matching(&list(), "nothing").is_empty());
        assert_eq!(matching(&list(), "  ").len(), 3);
    }

    #[test]
    fn the_saved_form_reads_back() {
        for key in [SortKey::Added, SortKey::Title, SortKey::Artist] {
            for descending in [false, true] {
                let sort = PlaylistSort { key, descending };
                assert_eq!(PlaylistSort::decode(&sort.encode()), sort);
            }
        }
        assert_eq!(PlaylistSort::decode("unknown"), PlaylistSort::default());
    }
}
