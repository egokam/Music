//! The passage from a song to the next one: which song follows, and having it
//! ready in time to begin over the end of the current one.

use crate::lang::tr;
use std::sync::Arc;
use std::time::{Duration, Instant};

use am_audio::source::FileTrackSource;
use am_audio::{Mix, MixLength, MixRequest, Ruled, Rules, Score, Shape, TrackSource, Transport};
use am_config::Transition;
use am_core::Track;

use parking_lot::Mutex;

use crate::{App, Message, Repeat, SourceSlot, Task};

/// How long before the fade the next song is asked for. A slow connection
/// needs some seconds to give its beginning.
const LEAD_MS: u64 = 20_000;
/// How long a song is played before AutoMix listens to it and to the next one:
/// who is looking for something else does not need it.
const CALM_MS: u64 = 8_000;
/// With less than this left there is no time to wait.
const HURRY_MS: u64 = 100_000;
/// How long before it begins a mix is made.
const MIX_LEAD_MS: u64 = 45_000;
/// Whole concerts are not listened to in advance.
const LONGEST_MS: u64 = 15 * 60_000;
/// Room left between a mix that has just been made and its beginning.
const MARGIN_MS: u64 = 1_500;
/// With more than this left, there is time for another mix when one fails.
const AGAIN_MS: u64 = 20_000;
/// The fade used when a mix could not be made.
const PLAIN: Duration = Duration::from_secs(4);
/// How long the words of a song are waited for.
const WORDS: Duration = Duration::from_secs(5);

#[derive(Debug, Clone, Copy, PartialEq)]
enum Passage {
    Fade(Duration),
    AutoMix(MixLength),
}

impl Passage {
    fn mixes(self) -> bool {
        matches!(self, Passage::AutoMix(_))
    }
}

/// The song that comes after the current one.
pub(crate) struct Upcoming {
    id: String,
    passage: Passage,
    stage: Stage,
    /// Where the mix begins, once it is chosen, in seconds.
    leaves: Option<f64>,
    /// A mix failed, and another one is on its way.
    again: bool,
}

/// What has been done for it so far.
enum Stage {
    /// AutoMix is listening to the two songs.
    Listening,
    /// The mix is chosen, and is made shortly before it begins.
    Chosen(Box<Chosen>),
    /// There is no mix for these songs: a short fade takes its place.
    Plain,
    /// The song is being opened, or mixed.
    Preparing,
    /// The engine has it.
    Ready,
}

struct Chosen {
    mix: Mix,
    score: Score,
    shapes: [Arc<Shape>; 2],
}

/// What AutoMix knows of a song.
#[derive(Clone)]
struct Known {
    shape: Arc<Shape>,
    /// When each line is sung, for the songs that tell it.
    words: Option<Arc<Vec<(f64, f64)>>>,
}

/// The songs AutoMix has listened to, the last ones at the end.
#[derive(Default)]
pub(crate) struct Heard(Vec<(String, Known)>);

impl Heard {
    /// A few hours of music, some megabytes.
    const MOST: usize = 40;

    fn get(&self, id: &str) -> Option<Known> {
        let known = self.0.iter().find(|song| song.0 == id);
        known.map(|song| song.1.clone())
    }

    fn keep(&mut self, id: &str, known: Known) {
        self.0.retain(|song| song.0 != id);
        if self.0.len() == Self::MOST {
            self.0.remove(0);
        }
        self.0.push((id.to_owned(), known));
    }
}

/// What is needed to open a song without playing it.
#[derive(Clone)]
struct Opener {
    catalog: am_catalog::Catalog,
    apple: Option<Arc<am_applemusic::AppleClient>>,
    keys: Arc<dyn am_applemusic::KeySource>,
    ram_cache: Option<Arc<am_applemusic::RamCachePolicy>>,
    format: am_core::AudioFormat,
}

impl Opener {
    /// Listens to a whole song, in the smallest copy there is of it.
    async fn study(&self, id: &str, downloaded: bool) -> Result<Known, String> {
        let small = Self {
            format: am_core::AudioFormat::Normal,
            ram_cache: None,
            ..self.clone()
        };
        let (source, words) = tokio::join!(small.open(id, downloaded), self.words(id));
        let source = source?;
        let shape = tokio::task::spawn_blocking(move || am_audio::study(source)).await;
        let shape = shape.map_err(|e| e.to_string())?;
        Ok(Known {
            shape: Arc::new(shape.map_err(|e| e.to_string())?),
            words: words.map(Arc::new),
        })
    }

    /// Opens a song to be heard as `rules` say.
    async fn open_with(
        &self,
        id: &str,
        downloaded: bool,
        rules: Rules,
    ) -> Result<Box<dyn TrackSource>, String> {
        Ok(Ruled::over(self.open(id, downloaded).await?, rules))
    }

    async fn open(&self, id: &str, downloaded: bool) -> Result<Box<dyn TrackSource>, String> {
        let path = if let Some(row) = am_catalog::local_row(id) {
            let path = self.catalog.local_path(row).await;
            Some(path.map_err(|e| e.to_string())?)
        } else if downloaded {
            let path = self.catalog.offline_path(id).await;
            path.map_err(|e| e.to_string())?
        } else {
            None
        };
        if let Some(path) = path {
            let opened = tokio::task::spawn_blocking(move || FileTrackSource::open(path)).await;
            let opened = opened.map_err(|e| e.to_string())?;
            return Ok(Box::new(opened.map_err(|e| e.to_string())?));
        }
        let apple = self.apple.as_ref();
        let apple = apple.ok_or(tr("Apple Music is not connected"))?;
        let opened = am_applemusic::AppleTrackSource::open(
            apple,
            id,
            self.keys.clone(),
            None,
            self.format,
            None,
            self.ram_cache.clone(),
        );
        Ok(Box::new(opened.await.map_err(|e| e.to_string())?))
    }

    /// When each line of a song is sung.
    async fn words(&self, id: &str) -> Option<Vec<(f64, f64)>> {
        if am_catalog::is_local(id) {
            return None;
        }
        let lines = tokio::time::timeout(WORDS, self.catalog.lyrics(id)).await;
        let sung = am_applemusic::lyrics::sung(&lines.ok()?.ok()?);
        (!sung.is_empty()).then_some(sung)
    }
}

/// Music that a mix would spoil: only the silence around it is taken away.
fn untouched(track: &Track) -> bool {
    let genre = track
        .info
        .genre
        .as_deref()
        .unwrap_or_default()
        .to_lowercase();
    [
        "classic",
        "klassik",
        "opera",
        "clásic",
        "класси",
        "クラシック",
        "古典",
        "클래식",
    ]
    .iter()
    .any(|name| genre.contains(name))
        && !genre.contains("rock")
}

/// Whether `next` comes right after `track` in their album.
fn album_goes_on(track: &Track, next: &Track) -> bool {
    let same_album = match (&track.album_id, &next.album_id) {
        (Some(a), Some(b)) => a == b,
        _ => !track.album.is_empty() && track.album == next.album && track.artist == next.artist,
    };
    let after = match (track.track_number, next.track_number) {
        (Some(a), Some(b)) => b == a + 1 && track.disc_number == next.disc_number,
        _ => false,
    };
    same_album && after
}

impl App {
    fn passage(&self) -> Option<Passage> {
        let audio = &self.services.config.lock().audio;
        // Two songs heard together are neither of them bit by bit.
        if audio.output_mode.is_exclusive() {
            return None;
        }
        match audio.transition {
            Transition::None => None,
            Transition::Fade => Some(Passage::Fade(Duration::from_secs_f32(
                audio.fade_secs.clamp(1.0, 12.0),
            ))),
            Transition::AutoMix => Some(Passage::AutoMix(match audio.mix_length {
                am_config::MixLength::Short => MixLength::Short,
                am_config::MixLength::Medium => MixLength::Medium,
                am_config::MixLength::Long => MixLength::Long,
            })),
        }
    }

    /// Two songs are being mixed right now.
    pub fn is_mixing(&self) -> bool {
        self.mixing.is_some()
    }

    /// The beats per minute of the mix at this moment, which go from those of
    /// a song to those of the other.
    pub fn mix_bpm(&self) -> Option<u32> {
        let (since, mix) = (self.mixing?, self.mix.as_ref()?);
        let bpm = mix.bpm(since.as_secs_f64());
        bpm.map(|bpm| bpm.round() as u32)
    }

    /// Where the mix with the next song will begin, in milliseconds.
    pub fn mix_begins(&self) -> Option<u64> {
        let leaves = self.upcoming_song.as_ref()?.leaves?;
        Some((leaves * 1000.0) as u64)
    }

    /// The song to pass to, when the current one is of the kind that ends.
    fn passes_to(&self) -> Option<&Track> {
        let now = self.now.as_ref()?;
        if self.repeat == Repeat::One || self.on_radio() || self.stops_after_song() {
            return None;
        }
        let next = self.queue.get(self.following_index()?)?;
        let mixes = self.passage().is_some_and(Passage::mixes);
        if mixes && album_goes_on(now, next) {
            return None;
        }
        (!am_applemusic::radio::is_radio(next.id.as_str())).then_some(next)
    }

    /// Keeps the engine ready for the song that follows, whatever happens to
    /// the queue. Called while the current one plays.
    pub(crate) fn prepare_transition(&mut self) -> Task<Message> {
        let wanted = self.passage().and_then(|passage| {
            let next = self.passes_to()?;
            Some((next.clone(), passage))
        });
        let same = match (&self.upcoming_song, &wanted) {
            (Some(known), Some((next, passage))) => {
                known.id == next.id.0 && known.passage == *passage
            }
            (None, _) => true,
            (Some(_), None) => false,
        };
        if !same {
            self.forget_transition();
        }
        let (Some((next, passage)), Some(duration)) = (wanted, self.duration_ms()) else {
            return Task::none();
        };
        if self.transport != Transport::Playing {
            return Task::none();
        }
        let position = self.position_ms;
        // A mix knows nothing of the points chosen by the user.
        let now = self.now.as_ref().map_or("", |now| now.id.as_str());
        let points = self.has_points(now, &next.id.0);
        let left = duration.saturating_sub(position);
        let nears = |fade: Duration| left <= fade.as_millis() as u64 + LEAD_MS;
        let Some(song) = self.upcoming_song.as_mut() else {
            let stage = match passage {
                Passage::Fade(fade) if !nears(fade) => return Task::none(),
                Passage::AutoMix(_) if position < CALM_MS && left > HURRY_MS => {
                    return Task::none();
                }
                Passage::Fade(_) => Stage::Preparing,
                Passage::AutoMix(_) => {
                    let long = |ms: Option<u64>| ms.is_some_and(|ms| ms > LONGEST_MS);
                    if points || long(Some(duration)) || long(next.duration_ms) {
                        Stage::Plain
                    } else {
                        Stage::Listening
                    }
                }
            };
            let task = match (&stage, passage) {
                (Stage::Listening, Passage::AutoMix(length)) => {
                    self.choose_mix(&next, left, length)
                }
                (Stage::Preparing, _) => self.open_song(&next),
                _ => Task::none(),
            };
            self.upcoming_song = Some(Upcoming {
                id: next.id.0,
                passage,
                stage,
                leaves: None,
                again: false,
            });
            return task;
        };
        let begins = song.leaves.map(|leaves| (leaves * 1000.0) as u64);
        let soon = begins.is_some_and(|begins| begins <= position + MIX_LEAD_MS);
        match std::mem::replace(&mut song.stage, Stage::Preparing) {
            Stage::Chosen(chosen) if soon => self.make_mix(&next, *chosen),
            Stage::Plain if nears(PLAIN) => self.open_song(&next),
            stage => {
                song.stage = stage;
                Task::none()
            }
        }
    }

    /// The song prepared so far is not the next one any more.
    pub(crate) fn forget_transition(&mut self) {
        let song = self.upcoming_song.take();
        if song.is_some_and(|song| matches!(song.stage, Stage::Ready)) {
            self.services.engine.drop_next();
        }
    }

    /// Elsewhere in the song, a mix that should have begun by now has to be
    /// chosen again. One that is still to come is as good as before.
    pub(crate) fn moved_in_song(&mut self) {
        let position = self.position_ms + MARGIN_MS;
        let late = |song: &Upcoming| match song.stage {
            Stage::Plain => true,
            _ => song
                .leaves
                .is_some_and(|leaves| leaves * 1000.0 < position as f64),
        };
        let song = self.upcoming_song.as_ref();
        let song = song.filter(|song| song.passage.mixes());
        if song.is_some_and(|song| self.is_mixing() || late(song)) {
            self.forget_transition();
        }
    }

    fn opener(&self) -> Opener {
        Opener {
            catalog: self.services.catalog.clone_refs(),
            apple: self.services.apple.read().clone(),
            keys: self.services.key_source.clone(),
            ram_cache: Some(self.services.ram_cache.clone()),
            format: self.config().apple_music.format,
        }
    }

    /// Opens `track` without playing it.
    fn open_song(&self, track: &Track) -> Task<Message> {
        let id = track.id.0.clone();
        let opener = self.opener();
        let downloaded = self.is_downloaded(&id);
        let slot = SourceSlot::new();
        let source = slot.clone();
        let song = id.clone();
        let rules = self.engine_rules(&id);
        Task::perform(
            async move {
                source.put(opener.open_with(&song, downloaded, rules).await?);
                Ok(())
            },
            move |result| Message::NextSongOpened {
                id,
                result,
                source: slot,
            },
        )
    }

    /// Listens to the current song and to `next`, if that was not done yet,
    /// and chooses how to pass from the one to the other.
    fn choose_mix(&self, next: &Track, left: u64, length: MixLength) -> Task<Message> {
        let Some(now) = self.now.as_ref() else {
            return Task::none();
        };
        let (current, id) = (now.id.0.clone(), next.id.0.clone());
        let known = [self.heard.get(&current), self.heard.get(&id)];
        let downloaded = [self.is_downloaded(&current), self.is_downloaded(&id)];
        let opener = self.opener();
        let untouched = untouched(now) || untouched(next);
        let last = self.mix.as_ref().map(|mix| mix.style);
        // Time to make it, less when the end is already near.
        let earliest = self.position_ms + (left / 4).clamp(MARGIN_MS, 12_000);
        let (asked, choice) = (Instant::now(), ChoiceSlot::default());
        let (slot, from, to) = (choice.clone(), current.clone(), id.clone());
        Task::perform(
            async move {
                let [old, new] = known;
                let study = async |id: &str, downloaded: bool, known: Option<Known>| match known {
                    Some(known) => Ok(known),
                    None => opener.study(id, downloaded).await,
                };
                let songs = tokio::join!(
                    study(&from, downloaded[0], old),
                    study(&to, downloaded[1], new),
                );
                let failed = [&songs.0, &songs.1].map(|song| song.as_ref().err().cloned());
                let songs = [songs.0.ok(), songs.1.ok()];
                slot.0.lock().songs = songs.clone();
                let [Some(old), Some(new)] = songs else {
                    return Err(failed.into_iter().flatten().collect::<Vec<_>>().join("; "));
                };
                let mix = tokio::task::spawn_blocking(move || {
                    // The song went on in the meantime.
                    let earliest = earliest as f64 / 1000.0 + asked.elapsed().as_secs_f64();
                    am_audio::plan(&MixRequest {
                        current: &old.shape,
                        next: &new.shape,
                        current_words: old.words.as_ref().map(|words| words.as_slice()),
                        next_words: new.words.as_ref().map(|words| words.as_slice()),
                        earliest,
                        untouched,
                        length,
                        last,
                    })
                });
                slot.0.lock().mix = mix.await.map_err(|e| e.to_string())?;
                Ok(())
            },
            move |result| Message::MixChosen {
                from: current,
                id,
                result,
                choice,
            },
        )
    }

    /// The song the mix from `from` to `id` was asked for, if it still is.
    fn mixed_with(&mut self, from: &str, id: &str) -> Option<&mut Upcoming> {
        self.now.as_ref().filter(|now| now.id.0 == from)?;
        let song = self.upcoming_song.as_mut()?;
        (song.id == id && song.passage.mixes()).then_some(song)
    }

    pub(crate) fn mix_chosen(
        &mut self,
        from: &str,
        id: &str,
        result: Result<(), String>,
        choice: &ChoiceSlot,
    ) -> Task<Message> {
        let Choice { songs, mix } = std::mem::take(&mut *choice.0.lock());
        for (id, known) in [from, id].into_iter().zip(&songs) {
            if let Some(known) = known {
                self.heard.keep(id, known.clone());
            }
        }
        let position = self.position_ms;
        let song = self.mixed_with(from, id);
        let Some(song) = song.filter(|song| matches!(song.stage, Stage::Listening)) else {
            return Task::none();
        };
        let ([Some(old), Some(new)], Some((mix, score))) = (songs, mix) else {
            return self.no_mix(&result);
        };
        if mix.leaves * 1000.0 < (position + MARGIN_MS) as f64 {
            // Somebody moved in the song: it is chosen again from there.
            self.forget_transition();
            return Task::none();
        }
        song.leaves = Some(mix.leaves);
        song.stage = Stage::Chosen(Box::new(Chosen {
            mix,
            score,
            shapes: [old.shape, new.shape],
        }));
        Task::none()
    }

    /// The mix failed, or came too late. Another one is chosen from here on;
    /// the second time, or near the end, a short fade takes its place.
    fn no_mix(&mut self, result: &Result<(), String>) -> Task<Message> {
        let next = self.passes_to().cloned();
        let left = self.duration_ms().unwrap_or_default();
        let left = left.saturating_sub(self.position_ms);
        let Some(song) = self.upcoming_song.as_mut() else {
            return Task::none();
        };
        song.leaves = None;
        if let (Some(next), Passage::AutoMix(length)) = (next, song.passage) {
            if !song.again && left > AGAIN_MS {
                tracing::info!(?result, "no mix yet, another one is chosen");
                song.again = true;
                song.stage = Stage::Listening;
                return self.choose_mix(&next, left, length);
            }
        }
        tracing::warn!(?result, "no mix for this song, a fade takes its place");
        song.stage = Stage::Plain;
        Task::none()
    }

    /// Mixes the end of the current song with the beginning of `next`.
    fn make_mix(&self, next: &Track, chosen: Chosen) -> Task<Message> {
        let Some(now) = self.now.as_ref() else {
            return Task::none();
        };
        let (current, id) = (now.id.0.clone(), next.id.0.clone());
        let opener = self.opener();
        let downloaded = (self.is_downloaded(&current), self.is_downloaded(&id));
        let made = MixSlot::default();
        let rules = self.engine_rules(&id);
        let (slot, from, to) = (made.clone(), current.clone(), id.clone());
        Task::perform(
            async move {
                let (old, new) = tokio::join!(
                    opener.open(&from, downloaded.0),
                    opener.open_with(&to, downloaded.1, rules),
                );
                let Chosen { mix, score, shapes } = chosen;
                let request = am_audio::BlendRequest {
                    current: old?,
                    next: new?,
                    shapes,
                    mix,
                    score,
                };
                let blend = tokio::task::spawn_blocking(move || am_audio::blend(request)).await;
                let blend = blend.map_err(|e| e.to_string())?;
                *slot.0.lock() = blend.map_err(|e| e.to_string())?;
                Ok(())
            },
            move |result| Message::MixMade {
                from: current,
                id,
                result,
                mix: made,
            },
        )
    }

    pub(crate) fn mix_made(
        &mut self,
        from: &str,
        id: String,
        result: Result<(), String>,
        mix: &MixSlot,
    ) -> Task<Message> {
        let position = self.position_ms;
        let song = self.mixed_with(from, &id);
        let Some(song) = song.filter(|song| matches!(song.stage, Stage::Preparing)) else {
            return Task::none();
        };
        let in_time =
            |blend: &am_audio::Blend| blend.mix.leaves * 1000.0 > (position + MARGIN_MS / 3) as f64;
        let Some(blend) = mix.0.lock().take().filter(in_time) else {
            return self.no_mix(&result);
        };
        song.stage = Stage::Ready;
        self.mix = Some(blend.mix);
        self.services.engine.queue_blend(id, blend);
        Task::none()
    }

    pub(crate) fn next_song_opened(
        &mut self,
        id: String,
        result: Result<(), String>,
        source: SourceSlot,
    ) {
        let Some(song) = self.upcoming_song.as_mut().filter(|song| song.id == id) else {
            return;
        };
        match (result, source.take()) {
            (Ok(()), Some(source)) => {
                song.stage = Stage::Ready;
                let fade = match song.passage {
                    Passage::Fade(fade) => fade,
                    Passage::AutoMix(_) => PLAIN,
                };
                self.services.engine.queue_next(id, source, fade);
            }
            // The end of the current song tries again, and says what is wrong.
            (result, _) => tracing::warn!(?result, "next song not ready for the fade"),
        }
    }

    /// The engine began the prepared song: the player moves on to it.
    pub(crate) fn next_song_started(&mut self, id: &str) -> Task<Message> {
        if self.upcoming_song.take().is_none_or(|song| song.id != id) {
            return Task::none();
        }
        let end = self.finish_activity(7);
        self.skipped = 0;
        let Some(track) = self.advance() else {
            return end;
        };
        self.prune_station_history();
        let shown = self.show_song(&track);
        self.follow_effect();
        self.transport = Transport::Playing;
        self.status = None;
        let played = self.record_play(&track);
        let similar = self.expect_similar(&track);
        Task::batch([end, shown, played, similar])
    }
}

#[cfg(test)]
impl App {
    /// As if AutoMix were to begin a mix `leaves` seconds into the song.
    pub(crate) fn expect_mix(&mut self, leaves: f64) {
        self.upcoming_song = Some(Upcoming {
            id: String::new(),
            passage: Passage::AutoMix(MixLength::default()),
            stage: Stage::Ready,
            leaves: Some(leaves),
            again: false,
        });
    }
}

/// Carries a mix through a message, to the only one that takes it.
#[derive(Clone, Default)]
pub struct MixSlot(Arc<Mutex<Option<am_audio::Blend>>>);

/// The same for what AutoMix found out about two songs, and the mix it chose.
#[derive(Clone, Default)]
pub struct ChoiceSlot(Arc<Mutex<Choice>>);

#[derive(Default)]
struct Choice {
    songs: [Option<Known>; 2],
    mix: Option<(Mix, Score)>,
}

impl std::fmt::Debug for MixSlot {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("MixSlot")
    }
}

impl std::fmt::Debug for ChoiceSlot {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("ChoiceSlot")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn song(id: &str) -> Track {
        Track {
            id: am_core::Id::new(id.to_owned()),
            title: id.into(),
            artist: String::new(),
            album: String::new(),
            album_id: None,
            artist_id: None,
            artwork: None,
            duration_ms: Some(200_000),
            disc_number: None,
            track_number: None,
            qualities: Vec::new(),
            has_lyrics: false,
            is_favourite: false,
            info: Default::default(),
        }
    }

    /// The song `b` follows `a`, which is near its end, and their mix is on
    /// its way.
    async fn mixing() -> App {
        let (mut app, _) = App::new(crate::glass::preview_tests::services().await);
        app.services.config.lock().audio.transition = Transition::AutoMix;
        app.queue = vec![song("a"), song("b")];
        app.now = Some(song("a"));
        app.duration_ms = Some(200_000);
        app.position_ms = 150_000;
        app.transport = Transport::Playing;
        app.upcoming_song = Some(Upcoming {
            id: "b".into(),
            passage: Passage::AutoMix(MixLength::Medium),
            stage: Stage::Preparing,
            leaves: Some(160.0),
            again: false,
        });
        app
    }

    fn stage(app: &App) -> &Stage {
        &app.upcoming_song.as_ref().expect("the next song").stage
    }

    #[tokio::test]
    async fn a_mix_that_fails_is_chosen_again_once() {
        let mut app = mixing().await;
        let _ = app.mix_made("a", "b".into(), Ok(()), &MixSlot::default());
        assert!(matches!(stage(&app), Stage::Listening));
        assert_eq!(app.mix_begins(), None);
        let offline = Err("offline".to_owned());
        let _ = app.mix_chosen("a", "b", offline.clone(), &ChoiceSlot::default());
        assert!(matches!(stage(&app), Stage::Plain));
        app.services.engine.shutdown();
        // Near the end there is no time for another one.
        let mut app = mixing().await;
        app.position_ms = 185_000;
        let _ = app.mix_made("a", "b".into(), offline, &MixSlot::default());
        assert!(matches!(stage(&app), Stage::Plain));
        app.services.engine.shutdown();
    }

    #[tokio::test]
    async fn another_length_asks_for_another_mix() {
        let mut app = mixing().await;
        let _ = app.prepare_transition();
        assert!(matches!(stage(&app), Stage::Preparing));
        let _ = app.update_settings(Message::SetMixLength(am_config::MixLength::Long));
        let _ = app.prepare_transition();
        assert!(matches!(stage(&app), Stage::Listening));
        let passage = app.upcoming_song.as_ref().map(|song| song.passage);
        assert_eq!(passage, Some(Passage::AutoMix(MixLength::Long)));
        app.services.engine.shutdown();
    }
}
