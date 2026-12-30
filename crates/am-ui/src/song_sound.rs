//! How the songs are heard: the equalizer and the even volume chosen by the
//! user, what each song asks for in its Properties (here, on an iPhone or on a
//! Mac: they are tags of the account's library), and the timer that stops the
//! music.

use std::collections::HashMap;
use std::time::{Duration, Instant};

use am_audio::tone::{preset, Curve, Gains};
use am_audio::{Ruled, Rules, Tone, TrackSource, Transport};
use am_cloudsync::track_tags::{equalizer_preset, TrackTags};
use am_core::effect::{Effect, SavedEffect, MOST_EFFECTS};
use am_core::equalizer::{Point, Profile};
use am_core::Track;

use crate::lang::{fill, tr};
use crate::track_menu::{parse_time, TrackProps};
use crate::track_sync::EQUALIZERS;
use crate::{App, Message, Task};

/// Where the points reached are kept.
const REACHED: &str = "song-positions";
/// Where the effects of single songs are kept.
const EFFECTS: &str = "song-effects";
/// Seconds between two times they are written.
const KEEP: Duration = Duration::from_secs(10);
/// Closer than this to an end of the song, it begins again.
const EDGE_MS: u64 = 5_000;
/// How long the music takes to fade out when the timer ends.
const FADE: Duration = Duration::from_secs(8);

#[derive(Debug, Clone)]
pub enum SoundMsg {
    ToggleEqualizer,
    Equalizer(Gains),
    /// The filters chosen one by one instead of the bands.
    Expert(bool),
    Points(Vec<Point>),
    Preamp(f32),
    ToggleFit,
    Import,
    Paste,
    /// The text of a profile, unless none was chosen.
    Profile(Option<String>),
    ToggleEven,
    Effect(Effect),
    /// The effect belongs to the current song alone, or to all.
    EffectOfSong(bool),
    SaveEffect(SavedEffect),
    ForgetEffect(usize),
    /// The effects songs were given, by [`name_of`] them.
    Effects(HashMap<String, Effect>),
    Sleep(Option<Sleep>),
    /// What songs ask for, each with its names.
    Rules(Vec<(String, SongRules)>),
    Reached(HashMap<String, u64>),
    /// The points reached are on the disk.
    Kept,
}

/// When the music stops by itself.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Sleep {
    After(u32),
    EndOfSong,
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum Timer {
    At(Instant),
    EndOfSong,
    /// The time is over, and the sound is fading out.
    Fading,
}

/// What a song asks for in its Properties.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct SongRules {
    volume: i8,
    equalizer: Option<Gains>,
    start_ms: u64,
    stop_ms: u64,
    remember: bool,
    skip: bool,
}

impl SongRules {
    fn from_tags(tags: &TrackTags) -> Self {
        Self {
            volume: tags.volume_adjust,
            equalizer: equalizer_preset(&tags.equalizer).and_then(preset),
            start_ms: tags.start_ms.into(),
            stop_ms: tags.stop_ms.into(),
            remember: tags.remember_position,
            skip: tags.skip_when_shuffling,
        }
    }

    pub(crate) fn from_props(props: &TrackProps) -> Self {
        let time = |on: bool, text: &str| {
            let seconds = on.then(|| parse_time(text).ok()).flatten();
            seconds.unwrap_or(0).saturating_mul(1000)
        };
        let named = EQUALIZERS.get(props.equalizer);
        Self {
            volume: props.volume_adjust.clamp(-100.0, 100.0) as i8,
            equalizer: named.and_then(|entry| preset(entry.1)),
            start_ms: time(props.start_on, &props.start),
            stop_ms: time(props.stop_on, &props.stop),
            remember: props.remember_position,
            skip: props.skip_when_shuffling,
        }
    }

    fn to_engine(self) -> Rules {
        let point = |ms: u64| (ms > 0).then(|| Duration::from_millis(ms));
        Rules {
            volume: self.volume,
            equalizer: self.equalizer,
            start: point(self.start_ms),
            stop: point(self.stop_ms),
        }
    }
}

/// The same for a song in the library, in the catalogue and in any album.
fn name_of(track: &Track) -> String {
    format!("{}\n{}", track.title, track.artist).to_lowercase()
}

/// The state behind all this.
#[derive(Default)]
pub(crate) struct SongSound {
    /// Only the songs that ask for something, under every name they have.
    rules: HashMap<String, SongRules>,
    /// Where the songs that remember it were left.
    reached: HashMap<String, u64>,
    /// When they were last written, and whether they changed since.
    kept: Option<Instant>,
    changed: bool,
    timer: Option<Timer>,
    /// The songs that have an effect of their own.
    effects: HashMap<String, Effect>,
    /// The library has to be read again.
    pub(crate) stale: bool,
}

impl App {
    fn tone(&self) -> Tone {
        let audio = &self.services.config.lock().audio;
        Tone {
            equalizer: audio.equalizer_on.then(|| {
                if audio.equalizer_expert {
                    Curve::Points(audio.equalizer_points.clone().into())
                } else {
                    Curve::Bands(audio.equalizer)
                }
            }),
            preamp: audio.preamp,
            fit: audio.preamp_fit,
            level: audio.even_volume,
        }
    }

    /// What is done to a song while it plays.
    pub(crate) fn effect_for(&self, track: Option<&Track>) -> Effect {
        let own = track.and_then(|track| self.sound.effects.get(&name_of(track)));
        let all = || self.services.config.lock().audio.effect;
        let effect = own.copied().unwrap_or_else(all).sane();
        // What is on air now cannot be heard faster than it is said.
        if self.on_radio() {
            Effect::new(1.0, effect.reverb)
        } else {
            effect
        }
    }

    pub(crate) fn effect(&self) -> Effect {
        self.effect_for(self.now.as_ref())
    }

    pub(crate) fn effect_is_of_song(&self) -> bool {
        let now = self.now.as_ref();
        now.is_some_and(|now| self.sound.effects.contains_key(&name_of(now)))
    }

    /// The song or its effect changed.
    pub(crate) fn follow_effect(&self) {
        self.services.engine.set_effect(self.effect());
    }

    fn change_effect(&mut self, effect: Effect) -> Task<Message> {
        let name = self.now.as_ref().map(name_of);
        let own = name.and_then(|name| self.sound.effects.get_mut(&name));
        let Some(own) = own else {
            self.services.config.lock().audio.effect = effect;
            self.follow_effect();
            return Task::none();
        };
        *own = effect;
        self.follow_effect();
        self.keep_effects()
    }

    fn keep_effects(&self) -> Task<Message> {
        let Ok(effects) = serde_json::to_string(&self.sound.effects) else {
            return Task::none();
        };
        let db = self.db();
        let write = async move {
            if let Err(error) = db.set_kv(EFFECTS, &effects).await {
                tracing::warn!(%error, "effects not saved");
            }
        };
        Task::perform(write, |()| Message::Sound(SoundMsg::Kept))
    }

    pub(crate) fn rules_of(&self, id: &str) -> SongRules {
        self.sound.rules.get(id).copied().unwrap_or_default()
    }

    /// What the engine has to do with a song that is about to begin.
    pub(crate) fn engine_rules(&self, id: &str) -> Rules {
        let song = self.rules_of(id);
        let mut rules = song.to_engine();
        if let Some(ms) = self.sound.reached.get(id).filter(|_| song.remember) {
            rules.start = Some(Duration::from_millis(*ms));
        }
        rules
    }

    pub(crate) fn ruled(&self, id: &str, source: Box<dyn TrackSource>) -> Box<dyn TrackSource> {
        Ruled::over(source, self.engine_rules(id))
    }

    /// Whether the passage between two songs has to respect a point of theirs.
    pub(crate) fn has_points(&self, now: &str, next: &str) -> bool {
        self.rules_of(now).stop_ms > 0 || self.engine_rules(next).start.is_some()
    }

    pub(crate) fn left_out_of_shuffle(&self, track: &Track) -> bool {
        self.rules_of(&track.id.0).skip
    }

    /// Takes the new values of a song and gives back the ones it had.
    pub(crate) fn set_song_rules(&mut self, id: &str, rules: SongRules) -> SongRules {
        let before = self.rules_of(id);
        if rules == SongRules::default() {
            self.sound.rules.remove(id);
        } else {
            self.sound.rules.insert(id.to_owned(), rules);
        }
        let playing = self.now.as_ref().is_some_and(|now| now.id.0 == id);
        if playing && rules != before {
            self.services.engine.set_rules(rules.to_engine());
        }
        before
    }

    /// What was saved on this computer.
    pub(crate) fn load_song_sound(&self) -> Task<Message> {
        self.services.engine.set_tone(self.tone());
        self.follow_effect();
        let (db, points, effects) = (self.db(), self.db(), self.db());
        let rules = async move {
            let saved = db.all_track_props().await.unwrap_or_default();
            let read = |(id, json): (String, String)| {
                let props: TrackProps = serde_json::from_str(&json).ok()?;
                Some((id, SongRules::from_props(&props)))
            };
            saved.into_iter().filter_map(read).collect()
        };
        let reached = async move {
            let saved = points.get_kv(REACHED).await.ok().flatten();
            let read = saved.and_then(|json| serde_json::from_str(&json).ok());
            read.unwrap_or_default()
        };
        let effects = async move {
            let saved = effects.get_kv(EFFECTS).await.ok().flatten();
            let read = saved.and_then(|json| serde_json::from_str(&json).ok());
            read.unwrap_or_default()
        };
        Task::batch([
            Task::perform(effects, |effects| {
                Message::Sound(SoundMsg::Effects(effects))
            }),
            Task::perform(rules, |rules| Message::Sound(SoundMsg::Rules(rules))),
            Task::perform(reached, |points| Message::Sound(SoundMsg::Reached(points))),
        ])
    }

    /// What was set on any device, read from the account when it changes.
    pub(crate) fn follow_library_rules(&mut self) -> Option<Task<Message>> {
        if !self.sound.stale || self.services.apple.read().is_none() {
            return None;
        }
        self.sound.stale = false;
        let data_dir = self.services.paths.data_dir.clone();
        let read = async move {
            let songs = am_catalog::library_tags(&data_dir).await;
            let songs = songs.map_err(|error| tracing::warn!(%error, "song options not read"));
            let named = songs
                .unwrap_or_default()
                .into_iter()
                .flat_map(|(ids, tags)| {
                    let rules = SongRules::from_tags(&tags);
                    ids.into_iter().map(move |id| (id, rules))
                });
            named.collect()
        };
        Some(Task::perform(read, |rules| {
            Message::Sound(SoundMsg::Rules(rules))
        }))
    }

    pub(crate) fn update_sound(&mut self, message: SoundMsg) -> Task<Message> {
        match message {
            SoundMsg::ToggleEqualizer => {
                let audio = &mut self.services.config.lock().audio;
                audio.equalizer_on = !audio.equalizer_on;
            }
            SoundMsg::Equalizer(gains) => {
                let audio = &mut self.services.config.lock().audio;
                audio.equalizer = gains;
                audio.equalizer_on = true;
            }
            SoundMsg::Expert(on) => {
                let audio = &mut self.services.config.lock().audio;
                audio.equalizer_expert = on;
                // It begins from the sound of the bands.
                if on && audio.equalizer_points.is_empty() {
                    audio.equalizer_points = Curve::Bands(audio.equalizer).as_points();
                }
            }
            SoundMsg::Points(points) => {
                self.services.config.lock().audio.equalizer_points = points;
            }
            SoundMsg::Preamp(gain) => self.services.config.lock().audio.preamp = gain,
            SoundMsg::ToggleFit => {
                let audio = &mut self.services.config.lock().audio;
                audio.preamp_fit = !audio.preamp_fit;
            }
            SoundMsg::Import => {
                let read = async {
                    let title = tr("Choose the equalizer profile");
                    let path = crate::local_editor::open(title, &["txt", "cfg"]).await?;
                    // A profile is a few lines.
                    let small = std::fs::metadata(&path).is_ok_and(|file| file.len() < 1 << 20);
                    let bytes = small.then(|| std::fs::read(&path).ok()).flatten();
                    Some(bytes.map_or(String::new(), |bytes| {
                        String::from_utf8_lossy(&bytes).into_owned()
                    }))
                };
                return Task::perform(read, |text| Message::Sound(SoundMsg::Profile(text)));
            }
            SoundMsg::Paste => {
                let read = async {
                    let read = || arboard::Clipboard::new().and_then(|mut board| board.get_text());
                    let text = tokio::task::spawn_blocking(read).await;
                    Some(text.ok().and_then(Result::ok).unwrap_or_default())
                };
                return Task::perform(read, |text| Message::Sound(SoundMsg::Profile(text)));
            }
            SoundMsg::Profile(None) => return Task::none(),
            SoundMsg::Profile(Some(text)) => {
                let Some(profile) = Profile::read(&text) else {
                    let text = tr("This is not an Equalizer APO or AutoEq profile");
                    self.notify(rust_glass::icon::Icon::Warning, text);
                    return Task::none();
                };
                let count = profile.points.len();
                let text = match profile.skipped {
                    0 => fill("Profile loaded: {0} filters", &[&count]),
                    skipped => fill(
                        "Profile loaded: {0} filters. Lines not recognized: {1}",
                        &[&count, &skipped],
                    ),
                };
                self.notify(rust_glass::icon::Icon::Check, text);
                let audio = &mut self.services.config.lock().audio;
                audio.preamp = profile.preamp.clamp(-Point::GAIN, Point::GAIN);
                audio.equalizer_points = profile.points;
                (audio.equalizer_on, audio.equalizer_expert) = (true, true);
            }
            SoundMsg::ToggleEven => {
                let audio = &mut self.services.config.lock().audio;
                audio.even_volume = !audio.even_volume;
            }
            SoundMsg::Effect(effect) => return self.change_effect(effect.sane()),
            SoundMsg::EffectOfSong(only) => {
                let Some(name) = self.now.as_ref().map(name_of) else {
                    return Task::none();
                };
                // It passes from all the songs to this one, or back.
                let effect = self.effect();
                let all = if only {
                    self.sound.effects.insert(name, effect);
                    Effect::default()
                } else {
                    self.sound.effects.remove(&name);
                    effect
                };
                self.services.config.lock().audio.effect = all;
                return self.keep_effects();
            }
            SoundMsg::SaveEffect(SavedEffect { name, effect }) => {
                let name = match name.trim() {
                    "" => format!("{:.2}× · {:.0}%", effect.speed, effect.reverb * 100.0),
                    name => name.chars().take(40).collect(),
                };
                let effects = &mut self.services.config.lock().audio.effects;
                if effects.len() < MOST_EFFECTS {
                    effects.push(SavedEffect { name, effect });
                }
                return Task::none();
            }
            SoundMsg::ForgetEffect(index) => {
                let effects = &mut self.services.config.lock().audio.effects;
                if index < effects.len() {
                    effects.remove(index);
                }
                return Task::none();
            }
            SoundMsg::Effects(saved) => {
                for (name, effect) in saved {
                    self.sound.effects.entry(name).or_insert(effect);
                }
                self.follow_effect();
                return Task::none();
            }
            SoundMsg::Sleep(sleep) => {
                self.sound.timer = sleep.map(|sleep| match sleep {
                    Sleep::After(minutes) => {
                        Timer::At(Instant::now() + Duration::from_secs(u64::from(minutes) * 60))
                    }
                    Sleep::EndOfSong => Timer::EndOfSong,
                });
                let text = match sleep {
                    Some(Sleep::After(minutes)) => fill("Music stops in {0} minutes", &[&minutes]),
                    Some(Sleep::EndOfSong) => tr("Music stops at the end of this song").into(),
                    None => tr("Timer off").into(),
                };
                self.notify(rust_glass::icon::Icon::Clock, text);
                return Task::none();
            }
            SoundMsg::Rules(songs) => {
                for (id, rules) in songs {
                    self.set_song_rules(&id, rules);
                }
                return Task::none();
            }
            SoundMsg::Reached(points) => {
                self.sound.reached = points;
                return Task::none();
            }
            SoundMsg::Kept => return Task::none(),
        }
        self.services.engine.set_tone(self.tone());
        Task::none()
    }

    /// Notes how far the current song is, for the ones that remember it.
    pub(crate) fn follow_position(&mut self) {
        let Some(id) = self.now.as_ref().map(|now| now.id.0.clone()) else {
            return;
        };
        if !self.rules_of(&id).remember {
            return;
        }
        self.sound.changed = true;
        let end = self.duration_ms.unwrap_or(u64::MAX);
        let at = self.position_ms;
        if at >= EDGE_MS && at + EDGE_MS < end {
            self.sound.reached.insert(id, at);
        } else {
            self.sound.reached.remove(&id);
        }
    }

    /// Writes the points reached, now and then.
    pub(crate) fn keep_reached(&mut self) -> Option<Task<Message>> {
        let recent = |kept: Instant| kept.elapsed() < KEEP;
        if !self.sound.changed || self.sound.kept.is_some_and(recent) {
            return None;
        }
        (self.sound.kept, self.sound.changed) = (Some(Instant::now()), false);
        let points = serde_json::to_string(&self.sound.reached).ok()?;
        let db = self.db();
        Some(Task::perform(
            async move {
                if let Err(error) = db.set_kv(REACHED, &points).await {
                    tracing::warn!(%error, "positions not saved");
                }
            },
            |()| Message::Sound(SoundMsg::Kept),
        ))
    }

    /// Fades the music out when the time chosen is over.
    pub(crate) fn follow_timer(&mut self) -> Option<Task<Message>> {
        if !matches!(self.sound.timer, Some(Timer::At(end)) if Instant::now() >= end) {
            return None;
        }
        self.sound.timer = None;
        if self.video.open.is_some() {
            return Some(self.update_video(crate::video::VideoMsg::Close));
        }
        if self.transport == Transport::Playing {
            self.sound.timer = Some(Timer::Fading);
            self.services.engine.rest(FADE);
        }
        None
    }

    /// Somebody wants to go on listening while the sound fades out.
    pub(crate) fn stay_awake(&mut self) {
        if self.sound.timer == Some(Timer::Fading) {
            self.sound.timer = None;
        }
    }

    /// Whether nothing comes after the current song.
    pub(crate) fn stops_after_song(&self) -> bool {
        matches!(self.sound.timer, Some(Timer::EndOfSong | Timer::Fading))
    }

    /// The song ended: whether it was the last one the timer allows.
    pub(crate) fn ends_with_song(&mut self) -> bool {
        let ends = self.stops_after_song();
        if ends {
            self.sound.timer = None;
        }
        ends
    }

    pub fn sleeps(&self) -> bool {
        self.sound.timer.is_some()
    }

    /// Minutes before the music stops, or `None` for the end of the song.
    pub fn sleeps_in(&self) -> Option<u64> {
        let Some(Timer::At(end)) = self.sound.timer else {
            return None;
        };
        let left = end.saturating_duration_since(Instant::now());
        Some(left.as_secs().div_ceil(60))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tags() -> TrackTags {
        TrackTags {
            volume_adjust: -40,
            equalizer: "#!#116#!#".into(),
            start_ms: 12_000,
            stop_ms: 90_000,
            remember_position: true,
            skip_when_shuffling: true,
            ..TrackTags::default()
        }
    }

    fn song(id: &str) -> Track {
        serde_json::from_value(serde_json::json!({
            "id": id, "title": id, "artist": "", "album": "", "duration_ms": 200_000,
            "qualities": [], "has_lyrics": false, "is_favourite": false,
        }))
        .expect("track")
    }

    async fn app() -> App {
        let (mut app, _) = App::new(crate::glass::preview_tests::services().await);
        app.queue = vec![song("a"), song("b")];
        app.now = Some(song("a"));
        app.duration_ms = Some(200_000);
        app.transport = Transport::Playing;
        app
    }

    #[tokio::test]
    async fn the_profile_of_a_headphone_becomes_the_equalizer() {
        let mut app = app().await;
        let mut bands = [0.0; 10];
        bands[0] = 6.0;
        let _ = app.update_sound(SoundMsg::Equalizer(bands));
        let _ = app.update_sound(SoundMsg::Expert(true));
        // The filters begin from the sound of the bands.
        let points = app.config().audio.equalizer_points;
        assert_eq!((points.len(), points[0].frequency), (10, 32.0));
        let before = app.tone();
        let _ = app.update_sound(SoundMsg::Profile(Some("ciao".into())));
        assert_eq!(app.tone(), before);
        let text = "Preamp: -6 dB\nFilter 1: ON PK Fc 105 Hz Gain 5 dB Q 0.7";
        let _ = app.update_sound(SoundMsg::Profile(Some(text.into())));
        let tone = app.tone();
        assert_eq!(tone.preamp, -6.0);
        let Some(Curve::Points(points)) = tone.equalizer else {
            panic!("no filters");
        };
        assert_eq!((points.len(), points[0].gain), (1, 5.0));
        app.services.engine.shutdown();
    }

    #[tokio::test]
    async fn an_effect_is_for_all_songs_or_for_one_and_can_be_saved() {
        let mut app = app().await;
        let slowed = Effect::new(0.8, 0.5);
        let _ = app.update_sound(SoundMsg::Effect(slowed));
        assert_eq!(app.effect(), slowed);
        assert_eq!(app.effect_for(Some(&song("b"))), slowed);

        // It passes to this song alone, which keeps it when it comes back.
        let _ = app.update_sound(SoundMsg::EffectOfSong(true));
        assert!(app.effect_is_of_song() && app.effect() == slowed);
        app.now = Some(song("b"));
        assert!(!app.effect_is_of_song() && app.effect().is_plain());
        let fast = Effect::new(1.25, 0.0);
        let _ = app.update_sound(SoundMsg::Effect(fast));
        // The same song, from another album.
        app.now = Some(Track {
            id: am_core::Id::new("other"),
            ..song("a")
        });
        assert_eq!(app.effect(), slowed);
        let _ = app.update_sound(SoundMsg::EffectOfSong(false));
        assert_eq!(app.effect_for(Some(&song("b"))), slowed);

        let mine = SavedEffect {
            name: "  Night ".into(),
            effect: slowed,
        };
        let _ = app.update_sound(SoundMsg::SaveEffect(mine));
        // It is there also after closing the app.
        let written = serde_json::to_string(&app.config().audio).expect("json");
        let read: am_config::AudioConfig = serde_json::from_str(&written).expect("config");
        assert_eq!(
            (read.effects[0].name.as_str(), read.effect),
            ("Night", slowed)
        );
        let _ = app.update_sound(SoundMsg::ForgetEffect(0));
        assert!(app.config().audio.effects.is_empty());
        app.services.engine.shutdown();
    }

    #[tokio::test]
    async fn a_missing_account_is_not_an_error_over_the_sign_in() {
        let mut app = app().await;
        let missing = am_catalog::CatalogError::NotConnected.to_string();
        app.error = Some(format!("Home: {missing}"));
        app.notify(rust_glass::icon::Icon::Warning, missing);
        app.hush_missing_account();
        assert!(app.error.is_none() && app.notification_count() == 0);
        // What the sign-in itself has to say stays.
        app.error = Some("password".into());
        app.hush_missing_account();
        assert!(app.error.is_some());
        app.services.engine.shutdown();
    }

    #[test]
    fn the_account_and_the_window_say_the_same() {
        let rules = SongRules::from_tags(&tags());
        assert_eq!(
            rules,
            SongRules::from_props(&TrackProps::from_tags(&tags()))
        );
        assert_eq!(rules.equalizer, preset("Rock"));
        assert_eq!(rules.to_engine().stop, Some(Duration::from_secs(90)));
    }

    #[tokio::test]
    async fn a_song_goes_on_from_where_it_was_left() {
        let mut app = app().await;
        app.position_ms = 60_000;
        app.follow_position();
        assert_eq!(app.engine_rules("a").start, None);
        app.set_song_rules("a", SongRules::from_tags(&tags()));
        app.follow_position();
        assert_eq!(app.engine_rules("a").start, Some(Duration::from_secs(60)));
        // Heard to its end, it begins from its own first point again.
        app.position_ms = 199_000;
        app.follow_position();
        assert_eq!(app.engine_rules("a").start, Some(Duration::from_secs(12)));
        assert!(app.keep_reached().is_some() && app.keep_reached().is_none());
        app.services.engine.shutdown();
    }

    #[tokio::test]
    async fn songs_left_out_of_shuffle_are_not_in_it() {
        let mut app = app().await;
        app.set_song_rules("b", SongRules::from_tags(&tags()));
        app.toggle_shuffle();
        assert_eq!(app.queue.len(), 1);
        app.toggle_shuffle();
        assert_eq!(app.queue.len(), 2);
        app.services.engine.shutdown();
    }

    #[tokio::test]
    async fn the_music_stops_at_the_end_of_the_song() {
        let mut app = app().await;
        let _ = app.update_sound(SoundMsg::Sleep(Some(Sleep::EndOfSong)));
        assert!(app.sleeps() && app.sleeps_in().is_none());
        let _ = app.dispatch(Message::Engine(am_audio::Event::TrackEnded));
        // Play begins the next one.
        assert_eq!(app.transport, Transport::Ended);
        assert_eq!(app.now.as_ref().map(|now| now.id.0.as_str()), Some("b"));
        assert!(!app.sleeps());

        app.transport = Transport::Playing;
        let _ = app.update_sound(SoundMsg::Sleep(Some(Sleep::After(0))));
        let _ = app.follow_timer();
        assert_eq!(app.sound.timer, Some(Timer::Fading));
        let _ = app.dispatch(Message::Seek(1_000.0));
        assert!(!app.sleeps());
        app.services.engine.shutdown();
    }
}
