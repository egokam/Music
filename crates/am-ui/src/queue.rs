//! Play order: shuffle, repeat and moving through the queue.

use crate::lang::tr;
use am_core::Track;
use rand::seq::SliceRandom;
use rand::Rng;

use crate::{App, Message, Repeat, Task};

impl Repeat {
    pub(crate) fn label(self) -> &'static str {
        match self {
            Self::Off => tr("Don’t Repeat"),
            Self::All => tr("Repeat All"),
            Self::One => tr("Repeat Song"),
        }
    }
}

/// How much station history remains available through Previous without
/// growing an open-ended station queue forever.
const STATION_HISTORY: usize = 32;

/// `tracks` in random order, beginning with the one at `start`.
/// Those `skipped` tells of are left out.
fn shuffled_from(
    mut tracks: Vec<Track>,
    start: usize,
    skipped: impl Fn(&Track) -> bool,
) -> Vec<Track> {
    if start < tracks.len() {
        tracks.swap(0, start);
        tracks[1..].shuffle(&mut rand::thread_rng());
        let mut first = true;
        tracks.retain(|track| std::mem::take(&mut first) || !skipped(track));
    }
    tracks
}

/// The index after `index`, wrapping when the whole queue repeats.
fn following(index: usize, len: usize, repeat: Repeat) -> Option<usize> {
    if index + 1 < len {
        Some(index + 1)
    } else if repeat == Repeat::All && len > 0 {
        Some(0)
    } else {
        None
    }
}

impl App {
    /// Replaces the queue and starts the track at `start`.
    pub(crate) fn play_tracks(&mut self, tracks: Vec<Track>, start: usize) -> Task<Message> {
        if tracks.is_empty() {
            return Task::none();
        }
        let start = start.min(tracks.len() - 1);
        self.skipped = 0;
        // A normal playlist or album replaces the station continuation.
        self.station = None;
        self.queue_source = None;
        if self.shuffle {
            self.unshuffled = Some(tracks.clone());
            self.queue = shuffled_from(tracks, start, |track| self.left_out_of_shuffle(track));
            self.queue_index = 0;
        } else {
            self.unshuffled = None;
            self.queue = tracks;
            self.queue_index = start;
        }
        let track = self.queue[self.queue_index].clone();
        self.play(track)
    }

    /// Turns shuffle on and plays `tracks`, beginning anywhere.
    pub(crate) fn play_shuffled(&mut self, tracks: Vec<Track>) -> Task<Message> {
        if tracks.is_empty() {
            return Task::none();
        }
        self.shuffle = true;
        let wanted: Vec<usize> = (0..tracks.len())
            .filter(|index| !self.left_out_of_shuffle(&tracks[*index]))
            .collect();
        let wanted = wanted.choose(&mut rand::thread_rng());
        let start = wanted.copied().unwrap_or(0);
        self.play_tracks(tracks, start)
    }

    pub(crate) fn enqueue(&mut self, tracks: Vec<Track>) {
        if let Some(original) = self.unshuffled.as_mut() {
            original.extend(tracks.iter().cloned());
        }
        // What the user adds plays before what goes on by itself.
        let at = self.queue_index + 1 + self.chosen_upcoming();
        let at = at.min(self.queue.len());
        self.queue.splice(at..at, tracks);
    }

    /// The songs after the current one.
    pub(crate) fn upcoming(&self) -> &[Track] {
        self.queue.get(self.queue_index + 1..).unwrap_or_default()
    }

    /// Whether Apple chose this song of the queue, rather than the user.
    fn is_similar(&self, id: &str) -> bool {
        self.station
            .as_ref()
            .is_some_and(|station| station.similar.iter().any(|similar| similar == id))
    }

    /// How many of the upcoming songs come before the similar ones.
    pub(crate) fn chosen_upcoming(&self) -> usize {
        let upcoming = self.upcoming();
        upcoming
            .iter()
            .position(|track| self.is_similar(&track.id.0))
            .unwrap_or(upcoming.len())
    }

    /// Moves an upcoming song. It joins the part of the queue it lands in.
    pub(crate) fn move_upcoming(&mut self, from: usize, to: usize) {
        let first = self.queue_index + 1;
        let count = self.upcoming().len();
        if from >= count || from == to {
            return;
        }
        let chosen = self.chosen_upcoming();
        let to = to.min(count - 1);
        let track = self.queue.remove(first + from);
        let id = track.id.0.clone();
        self.queue.insert(first + to, track);
        // Without the moved song, the chosen ones end here.
        let end = if from < chosen { chosen - 1 } else { chosen };
        let similar = to > end || (to == end && from >= chosen);
        if let Some(station) = self.station.as_mut() {
            let known = station.similar.iter().position(|other| *other == id);
            match known {
                Some(at) if !similar => {
                    station.similar.remove(at);
                }
                None if similar && chosen < count => station.similar.push(id),
                _ => {}
            }
        }
    }

    pub(crate) fn autoplay(&self) -> bool {
        self.services.config.lock().audio.autoplay
    }

    /// Whether similar songs follow this queue: always with autoplay, and
    /// without it after a searched song.
    pub(crate) fn goes_on(&self) -> bool {
        self.autoplay()
            || self.station.as_ref().is_some_and(|station| {
                station.source == crate::ContinuationSource::Similar || station.seed.is_some()
            })
    }

    /// Takes the similar songs out of the queue, and asks for no more.
    pub(crate) fn drop_similar(&mut self) {
        let Some(station) = self.station.as_ref() else {
            return;
        };
        let asked = station.source == crate::ContinuationSource::Similar;
        if !asked && station.similar.is_empty() && station.seed.is_none() {
            return;
        }
        let similar = station.similar.clone();
        let first = (self.queue_index + 1).min(self.queue.len());
        let gone = |track: &Track| similar.contains(&track.id.0);
        let upcoming = self.queue.split_off(first);
        self.queue
            .extend(upcoming.into_iter().filter(|track| !gone(track)));
        if let Some(original) = self.unshuffled.as_mut() {
            let queue = &self.queue;
            original.retain(|track| !gone(track) || queue.iter().any(|kept| kept.id == track.id));
        }
        self.station = None;
    }

    /// Inserts immediately after the current track, so it is the next one to
    /// play. The original order is updated too when shuffle is on.
    pub(crate) fn enqueue_first(&mut self, track: Track) {
        let current = self
            .queue
            .get(self.queue_index)
            .map(|track| track.id.0.clone());
        let at = if self.queue.is_empty() {
            0
        } else {
            (self.queue_index + 1).min(self.queue.len())
        };
        self.queue.insert(at, track.clone());
        if let Some(original) = self.unshuffled.as_mut() {
            let original_at = current
                .as_ref()
                .and_then(|id| original.iter().position(|track| track.id.0 == *id))
                .map_or(original.len(), |index| index + 1);
            original.insert(original_at, track);
        }
    }

    /// Inserts at a random upcoming position rather than always at the end.
    pub(crate) fn enqueue_random(&mut self, track: Track) {
        let current = self
            .queue
            .get(self.queue_index)
            .map(|track| track.id.0.clone());
        let at = if self.queue.is_empty() {
            0
        } else {
            let first = self.queue_index + 1;
            let last = (first + self.chosen_upcoming()).min(self.queue.len());
            if first >= last {
                last
            } else {
                rand::thread_rng().gen_range(first..=last)
            }
        };
        self.queue.insert(at, track.clone());
        if let Some(original) = self.unshuffled.as_mut() {
            let first = current
                .as_ref()
                .and_then(|id| original.iter().position(|track| track.id.0 == *id))
                .map_or(0, |index| index + 1);
            let original_at = if first >= original.len() {
                original.len()
            } else {
                rand::thread_rng().gen_range(first..=original.len())
            };
            original.insert(original_at, track);
        }
    }

    /// Removes one upcoming occurrence without changing the current track.
    pub(crate) fn remove_upcoming(&mut self, id: &str) -> bool {
        let Some(index) = self
            .queue
            .iter()
            .enumerate()
            .skip(self.queue_index + 1)
            .find(|(_, track)| track.id.0 == id)
            .map(|(index, _)| index)
        else {
            return false;
        };
        self.queue.remove(index);
        if let Some(original) = self.unshuffled.as_mut() {
            if let Some(index) = original.iter().position(|track| track.id.0 == id) {
                original.remove(index);
            }
        }
        true
    }

    /// Empties the queue after the current song, which goes on playing. What
    /// would have continued it goes too; with autoplay, similar songs are
    /// looked for again when the song ends.
    pub(crate) fn clear_upcoming(&mut self) -> bool {
        if self.upcoming().is_empty() {
            return false;
        }
        self.queue.truncate(self.queue_index + 1);
        if let Some(original) = self.unshuffled.as_mut() {
            let queue = &self.queue;
            original.retain(|track| queue.iter().any(|kept| kept.id == track.id));
        }
        self.station = None;
        self.queue_source = None;
        true
    }

    /// Shuffles what is still to come, or puts the queue back in order.
    pub(crate) fn toggle_shuffle(&mut self) {
        self.shuffle = !self.shuffle;
        if self.shuffle {
            if !self.queue.is_empty() {
                self.unshuffled = Some(self.queue.clone());
                let upcoming = (self.queue_index + 1).min(self.queue.len());
                let mut rest = self.queue.split_off(upcoming);
                rest.shuffle(&mut rand::thread_rng());
                rest.retain(|track| !self.left_out_of_shuffle(track));
                self.queue.extend(rest);
            }
        } else if let Some(original) = self.unshuffled.take() {
            let current = self.queue.get(self.queue_index).map(|track| &track.id);
            self.queue_index = original
                .iter()
                .position(|track| Some(&track.id) == current)
                .unwrap_or(0);
            self.queue = original;
        }
    }

    /// Drops only station history that is already behind the current track.
    /// Upcoming tracks, including tracks added by the user, are untouched.
    pub(crate) fn prune_station_history(&mut self) {
        if self.station.is_none() {
            return;
        }
        let remove = self.queue_index.saturating_sub(STATION_HISTORY);
        if remove == 0 || remove >= self.queue.len() {
            return;
        }
        let removed: Vec<Track> = self.queue.drain(..remove).collect();
        if let Some(original) = self.unshuffled.as_mut() {
            // Shuffle keeps a second copy in its original order. Remove one
            // matching occurrence for each historical row, including duplicates.
            for track in removed {
                if let Some(at) = original
                    .iter()
                    .position(|candidate| candidate.id == track.id)
                {
                    original.remove(at);
                }
            }
        }
        self.queue_index -= remove;
    }

    /// Place in the queue of the next track, if there is one.
    pub(crate) fn following_index(&self) -> Option<usize> {
        following(self.queue_index, self.queue.len(), self.repeat)
    }

    /// Moves to the next track, if the queue has one.
    pub(crate) fn advance(&mut self) -> Option<Track> {
        self.queue_index = self.following_index()?;
        self.queue.get(self.queue_index).cloned()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn track(index: usize) -> Track {
        Track {
            id: am_core::Id::new(index.to_string()),
            title: index.to_string(),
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

    #[test]
    fn shuffle_starts_at_the_chosen_track_and_keeps_every_track() {
        let tracks: Vec<_> = (0..20).map(track).collect();
        let shuffled = shuffled_from(tracks.clone(), 7, |_| false);
        assert_eq!(shuffled[0], tracks[7]);
        assert_ne!(shuffled, tracks);
        let mut ids: Vec<usize> = shuffled
            .iter()
            .map(|t| t.title.parse().expect("number"))
            .collect();
        ids.sort_unstable();
        assert_eq!(ids, (0..20).collect::<Vec<_>>());
    }

    #[tokio::test]
    async fn clearing_keeps_the_current_song_and_what_was_played() {
        let (mut app, _) = App::new(crate::glass::preview_tests::services().await);
        app.queue = (0..6).map(track).collect();
        app.queue_index = 2;
        app.toggle_shuffle();
        app.queue_source = Some("Playlist".into());
        assert!(app.clear_upcoming());
        let titles = |app: &App| -> Vec<String> {
            app.queue.iter().map(|track| track.title.clone()).collect()
        };
        assert_eq!(titles(&app), ["0", "1", "2"]);
        assert!(app.station.is_none() && app.queue_source.is_none());
        assert!(!app.clear_upcoming());
        // The removed songs do not come back with the original order.
        app.toggle_shuffle();
        assert_eq!((titles(&app).len(), app.queue_index), (3, 2));
        app.services.engine.shutdown();
    }

    #[test]
    fn only_repeat_all_wraps_around() {
        assert_eq!(following(0, 3, Repeat::Off), Some(1));
        assert_eq!(following(2, 3, Repeat::Off), None);
        assert_eq!(following(2, 3, Repeat::All), Some(0));
        assert_eq!(following(0, 0, Repeat::All), None);
    }
}
