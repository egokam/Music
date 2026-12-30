//! The player as MPRIS shows it on the session bus, for the media keys, the lock
//! screen, the bar of the desktop and `playerctl`.

use std::collections::HashMap;
use std::sync::mpsc::{Receiver, Sender};
use std::sync::Arc;
use std::time::Instant;

use parking_lot::Mutex;
use rust_glass::winit::window::Window;
use zbus::blocking::{connection, Connection};
use zbus::fdo::{RequestNameFlags, RequestNameReply};
use zbus::object_server::SignalEmitter;
use zbus::zvariant::{ObjectPath, Value};

use super::Shown;
use crate::Message;

const NAME: &str = "org.mpris.MediaPlayer2.apple_music_rust";
const PATH: &str = "/org/mpris/MediaPlayer2";

type Send_ = Arc<dyn Fn(Message) + Send + Sync>;

#[derive(Default)]
struct State {
    shown: Option<Shown>,
    /// Counts the songs shown, to tell one from the next.
    track: u64,
    volume: f32,
}

impl State {
    fn status(&self) -> &'static str {
        match &self.shown {
            Some(shown) if shown.playing => "Playing",
            Some(_) => "Paused",
            None => "Stopped",
        }
    }

    fn track_id(&self) -> ObjectPath<'static> {
        ObjectPath::try_from(format!("/org/apple_music_rust/track/{}", self.track))
            .expect("a path of letters and digits")
    }
}

/// What the bus has to be told about.
#[derive(Debug, Default, PartialEq)]
struct Change {
    status: bool,
    metadata: bool,
    rate: bool,
    volume: bool,
    /// Whether there is a song to command.
    can: bool,
    /// Where the song jumped to, in microseconds.
    seeked: Option<i64>,
}

struct Session {
    state: Arc<Mutex<State>>,
    at: Instant,
    news: Sender<Change>,
}

impl Session {
    /// Keeps what the app is doing, and tells the bus what time alone does not explain.
    fn update(&mut self, shown: Option<Shown>, volume: f32) {
        let passed = self.at.elapsed().as_millis() as u64;
        self.at = Instant::now();
        let mut state = self.state.lock();
        let before = state.shown.as_ref();
        let song = |shown: &Shown| {
            (
                shown.title.clone(),
                shown.artist.clone(),
                shown.album.clone(),
            )
        };
        let other_song = before.map(song) != shown.as_ref().map(song);
        let mut change = Change {
            status: before.map(|shown| shown.playing) != shown.as_ref().map(|shown| shown.playing),
            metadata: other_song
                || before.map(|shown| (&shown.cover, shown.duration))
                    != shown.as_ref().map(|shown| (&shown.cover, shown.duration)),
            rate: before.map(|shown| shown.speed) != shown.as_ref().map(|shown| shown.speed),
            volume: state.volume != volume,
            can: before.is_some() != shown.is_some(),
            seeked: None,
        };
        if let (Some(before), Some(now), false) = (before, &shown, other_song) {
            // Only the time, whatever else changed with it.
            let there = Shown {
                position: now.position,
                ..before.clone()
            };
            if !there.follows(before, passed) {
                change.seeked = Some(micros(now.position));
            }
        }
        if other_song {
            state.track += 1;
        }
        state.shown = shown;
        state.volume = volume;
        if change != Change::default() {
            let _ = self.news.send(change);
        }
    }
}

fn micros(ms: u64) -> i64 {
    i64::try_from(ms).unwrap_or(0).saturating_mul(1_000)
}

/// The cover as an address others can read.
fn art_url(cover: &str) -> String {
    let Some(path) = cover.strip_prefix("file:") else {
        return cover.to_string();
    };
    reqwest::Url::from_file_path(path).map_or_else(|()| cover.to_string(), String::from)
}

struct Root;

#[zbus::interface(name = "org.mpris.MediaPlayer2")]
impl Root {
    /// A window can't bring itself to the front on every desktop.
    fn raise(&self) {}

    fn quit(&self) {}

    #[zbus(property)]
    fn can_quit(&self) -> bool {
        false
    }

    #[zbus(property)]
    fn can_raise(&self) -> bool {
        false
    }

    #[zbus(property)]
    fn has_track_list(&self) -> bool {
        false
    }

    #[zbus(property)]
    fn identity(&self) -> &str {
        "Apple Music Rust"
    }

    /// The name of the file that `scripts/install-linux.sh` writes, for the icon.
    #[zbus(property)]
    fn desktop_entry(&self) -> &str {
        "apple-music-rust"
    }

    #[zbus(property)]
    fn supported_uri_schemes(&self) -> Vec<String> {
        Vec::new()
    }

    #[zbus(property)]
    fn supported_mime_types(&self) -> Vec<String> {
        Vec::new()
    }
}

struct Player {
    state: Arc<Mutex<State>>,
    send: Send_,
}

impl Player {
    fn playing(&self) -> bool {
        self.state
            .lock()
            .shown
            .as_ref()
            .is_some_and(|shown| shown.playing)
    }

    fn there_is_a_song(&self) -> bool {
        self.state.lock().shown.is_some()
    }

    /// Moves to `ms` in the song, in the terms of the app.
    fn seek_to(&self, ms: i64) {
        (self.send)(Message::Seek(ms as f32));
    }
}

#[zbus::interface(name = "org.mpris.MediaPlayer2.Player")]
impl Player {
    fn next(&self) {
        (self.send)(Message::Next);
    }

    fn previous(&self) {
        (self.send)(Message::Previous);
    }

    fn pause(&self) {
        (self.send)(Message::Pause);
    }

    fn play_pause(&self) {
        (self.send)(Message::TogglePlay);
    }

    fn play(&self) {
        if !self.playing() {
            (self.send)(Message::TogglePlay);
        }
    }

    fn stop(&self) {
        (self.send)(Message::Pause);
        self.seek_to(0);
    }

    /// `offset` is in microseconds, back when negative.
    fn seek(&self, offset: i64) {
        let (position, duration) = match &self.state.lock().shown {
            Some(shown) => (shown.position, shown.duration),
            None => return,
        };
        let to = micros(position).saturating_add(offset).max(0);
        if duration > 0 && to > micros(duration) {
            (self.send)(Message::Next);
        } else {
            self.seek_to(to / 1_000);
        }
    }

    fn set_position(&self, track_id: ObjectPath<'_>, position: i64) {
        let duration = {
            let state = self.state.lock();
            match &state.shown {
                // A late request for another song changes nothing.
                Some(shown) if track_id == state.track_id() => shown.duration,
                _ => return,
            }
        };
        if (0..=micros(duration)).contains(&position) {
            self.seek_to(position / 1_000);
        }
    }

    fn open_uri(&self, _uri: &str) {}

    #[zbus(signal)]
    async fn seeked(emitter: &SignalEmitter<'_>, position: i64) -> zbus::Result<()>;

    #[zbus(property)]
    fn playback_status(&self) -> &str {
        self.state.lock().status()
    }

    #[zbus(property)]
    fn rate(&self) -> f64 {
        let state = self.state.lock();
        state
            .shown
            .as_ref()
            .map_or(1.0, |shown| f64::from(shown.speed))
    }

    /// The speed belongs to the effect of the song, chosen in the app.
    #[zbus(property)]
    fn set_rate(&self, _rate: f64) {}

    #[zbus(property)]
    fn minimum_rate(&self) -> f64 {
        self.rate().min(1.0)
    }

    #[zbus(property)]
    fn maximum_rate(&self) -> f64 {
        self.rate().max(1.0)
    }

    #[zbus(property)]
    fn metadata(&self) -> HashMap<&str, Value<'_>> {
        let state = self.state.lock();
        let Some(shown) = &state.shown else {
            return HashMap::new();
        };
        let mut data = HashMap::from([
            ("mpris:trackid", Value::from(state.track_id())),
            ("xesam:title", Value::from(shown.title.clone())),
            ("xesam:artist", Value::from(vec![shown.artist.clone()])),
            ("xesam:album", Value::from(shown.album.clone())),
        ]);
        if shown.duration > 0 {
            data.insert("mpris:length", Value::from(micros(shown.duration)));
        }
        if let Some(cover) = &shown.cover {
            data.insert("mpris:artUrl", Value::from(art_url(cover)));
        }
        data
    }

    #[zbus(property)]
    fn volume(&self) -> f64 {
        f64::from(self.state.lock().volume)
    }

    #[zbus(property)]
    fn set_volume(&self, volume: f64) {
        let volume = volume.clamp(0.0, 1.0) as f32;
        // Told back at once, before the app has heard.
        self.state.lock().volume = volume;
        (self.send)(Message::SetVolume(volume));
    }

    /// Asked for when wanted: the standard has no signal for the time that passes.
    #[zbus(property(emits_changed_signal = "false"))]
    fn position(&self) -> i64 {
        let state = self.state.lock();
        state
            .shown
            .as_ref()
            .map_or(0, |shown| micros(shown.position))
    }

    #[zbus(property)]
    fn can_go_next(&self) -> bool {
        self.there_is_a_song()
    }

    #[zbus(property)]
    fn can_go_previous(&self) -> bool {
        self.there_is_a_song()
    }

    #[zbus(property)]
    fn can_play(&self) -> bool {
        self.there_is_a_song()
    }

    #[zbus(property)]
    fn can_pause(&self) -> bool {
        self.there_is_a_song()
    }

    #[zbus(property)]
    fn can_seek(&self) -> bool {
        self.there_is_a_song()
    }

    #[zbus(property(emits_changed_signal = "const"))]
    fn can_control(&self) -> bool {
        true
    }
}

/// Puts the player on the session bus. A second window of the app takes a name of
/// its own, as the standard asks.
fn serve(state: Arc<Mutex<State>>, send: Send_) -> zbus::Result<(Connection, String)> {
    let bus = connection::Builder::session()?
        .serve_at(PATH, Root)?
        .serve_at(PATH, Player { state, send })?
        .build()?;
    let flags = RequestNameFlags::DoNotQueue;
    let first = bus.request_name_with_flags(NAME, flags.into());
    let name = if matches!(first, Ok(RequestNameReply::PrimaryOwner)) {
        NAME.to_string()
    } else {
        let name = format!("{NAME}.instance{}", std::process::id());
        bus.request_name_with_flags(name.as_str(), flags.into())?;
        name
    };
    Ok((bus, name))
}

fn tell(bus: &Connection, change: &Change) -> zbus::Result<()> {
    let player = bus.object_server().interface::<_, Player>(PATH)?;
    let emitter = player.signal_emitter();
    let values = player.get();
    zbus::block_on(async {
        if change.metadata {
            values.metadata_changed(emitter).await?;
        }
        if change.status {
            values.playback_status_changed(emitter).await?;
        }
        if change.rate {
            values.rate_changed(emitter).await?;
            values.minimum_rate_changed(emitter).await?;
            values.maximum_rate_changed(emitter).await?;
        }
        if change.volume {
            values.volume_changed(emitter).await?;
        }
        if change.can {
            values.can_go_next_changed(emitter).await?;
            values.can_go_previous_changed(emitter).await?;
            values.can_play_changed(emitter).await?;
            values.can_pause_changed(emitter).await?;
            values.can_seek_changed(emitter).await?;
        }
        if let Some(position) = change.seeked {
            Player::seeked(emitter, position).await?;
        }
        Ok(())
    })
}

fn run(state: Arc<Mutex<State>>, send: Send_, news: Receiver<Change>) {
    let bus = match serve(state, send) {
        Ok((bus, _)) => bus,
        Err(error) => {
            tracing::info!(%error, "no media controls");
            return;
        }
    };
    for change in news {
        if let Err(error) = tell(&bus, &change) {
            tracing::debug!(%error, "media controls not updated");
        }
    }
}

static SESSION: Mutex<Option<Session>> = Mutex::new(None);

pub(crate) fn install(_window: &Window, send: impl Fn(Message) + Send + Sync + 'static) {
    let state = Arc::new(Mutex::new(State::default()));
    let (news, received) = std::sync::mpsc::channel();
    *SESSION.lock() = Some(Session {
        state: state.clone(),
        at: Instant::now(),
        news,
    });
    // The bus can take its time to answer.
    std::thread::spawn(move || run(state, Arc::new(send), received));
}

/// Tells the system what `app` is doing.
pub(crate) fn sync(app: &crate::App) {
    if let Some(session) = SESSION.lock().as_mut() {
        session.update(Shown::of(app), app.volume());
    }
}

#[cfg(test)]
mod tests {
    use std::sync::mpsc::channel;
    use std::time::Duration;

    use zbus::blocking::Proxy;
    use zbus::zvariant::OwnedValue;

    use super::*;

    fn song(title: &str, position: u64) -> Shown {
        Shown {
            title: title.into(),
            artist: "artist".into(),
            album: "album".into(),
            cover: Some("file:/tmp/a cover.png".into()),
            playing: true,
            speed: 1.0,
            position,
            duration: 200_000,
        }
    }

    fn session() -> (Session, Receiver<Change>) {
        let (news, received) = channel();
        let session = Session {
            state: Arc::default(),
            at: Instant::now(),
            news,
        };
        (session, received)
    }

    #[test]
    fn a_jump_is_told_and_time_is_not() {
        let (mut session, news) = session();
        session.update(Some(song("a", 10_000)), 1.0);
        assert!(news.try_recv().expect("a new song").metadata);
        session.update(Some(song("a", 10_200)), 1.0);
        assert!(news.try_recv().is_err());
        session.update(Some(song("a", 90_000)), 1.0);
        let jump = news.try_recv().expect("a jump");
        assert_eq!(jump.seeked, Some(90_000_000));
        assert!(!jump.metadata && !jump.status);
        session.update(Some(song("b", 0)), 1.0);
        assert_eq!(news.try_recv().expect("another song").seeked, None);
    }

    #[test]
    fn a_cover_on_disk_is_a_full_address() {
        assert_eq!(art_url("file:/tmp/a b.png"), "file:///tmp/a%20b.png");
        assert_eq!(art_url("https://x/600x600.jpg"), "https://x/600x600.jpg");
    }

    /// Run with `dbus-run-session`.
    #[test]
    #[ignore = "requires a session bus"]
    fn the_desktop_reads_and_commands_the_player() {
        let (mut session, news) = session();
        let (send, sent) = channel();
        let send: Send_ = Arc::new(move |message| {
            let _ = send.send(message);
        });
        let (bus, name) = serve(session.state.clone(), send).expect("a session bus");
        session.update(Some(song("a", 10_000)), 0.5);

        let client = Connection::session().expect("a session bus");
        let player = Proxy::new(
            &client,
            name.as_str(),
            PATH,
            "org.mpris.MediaPlayer2.Player",
        )
        .expect("the player");
        let mut jumps = player.receive_signal("Seeked").expect("signals");
        for change in news.try_iter() {
            tell(&bus, &change).expect("signals sent");
        }
        let status: String = player.get_property("PlaybackStatus").expect("status");
        assert_eq!(status, "Playing");
        let position: i64 = player.get_property("Position").expect("position");
        assert_eq!(position, 10_000_000);
        let metadata: HashMap<String, OwnedValue> =
            player.get_property("Metadata").expect("metadata");
        let title: &str = metadata["xesam:title"].downcast_ref().expect("a title");
        assert_eq!(title, "a");
        let track: ObjectPath<'_> = metadata["mpris:trackid"].downcast_ref().expect("an id");

        let heard = || {
            sent.recv_timeout(Duration::from_secs(2))
                .expect("a message")
        };
        let call = |method: &str| player.call_method(method, &()).expect("a method");
        call("PlayPause");
        assert!(matches!(heard(), Message::TogglePlay));
        call("Pause");
        assert!(matches!(heard(), Message::Pause));
        call("Next");
        assert!(matches!(heard(), Message::Next));
        call("Previous");
        assert!(matches!(heard(), Message::Previous));
        // Already playing: nothing to do, so the next message is the one after.
        call("Play");
        player.call_method("Seek", &(-4_000_000_i64)).expect("seek");
        assert!(matches!(heard(), Message::Seek(ms) if ms == 6_000.0));
        player
            .call_method("SetPosition", &(&track, 30_000_000_i64))
            .expect("set position");
        assert!(matches!(heard(), Message::Seek(ms) if ms == 30_000.0));
        player.set_property("Volume", 0.25).expect("volume");
        assert!(matches!(heard(), Message::SetVolume(volume) if volume == 0.25));

        session.update(Some(song("a", 90_000)), 0.25);
        for change in news.try_iter() {
            tell(&bus, &change).expect("signals sent");
        }
        let jump = jumps.next().expect("Seeked");
        assert_eq!(
            jump.body().deserialize::<i64>().expect("a time"),
            90_000_000
        );

        // For a look with `playerctl` while the player is up.
        if let Ok(command) = std::env::var("AM_MPRIS_LOOK") {
            let status = std::process::Command::new("sh")
                .args(["-c", &command])
                .status()
                .expect("a shell");
            assert!(status.success());
        }
    }
}
