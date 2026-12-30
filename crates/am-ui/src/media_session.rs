//! The song shown by the system, where its media keys, headphones and the
//! lock screen command it: SMTC on Windows, MPRIS on Linux, nothing elsewhere.

#[cfg(not(target_os = "linux"))]
use rust_glass::winit::window::Window;

use crate::App;
#[cfg(not(target_os = "linux"))]
use crate::Message;

/// What the system shows.
#[derive(Debug, Clone, PartialEq, Default)]
struct Shown {
    title: String,
    artist: String,
    album: String,
    cover: Option<String>,
    playing: bool,
    speed: f32,
    /// In milliseconds.
    position: u64,
    duration: u64,
}

impl Shown {
    fn of(app: &App) -> Option<Self> {
        // The video has controls of its own.
        let track = app.now.as_ref().filter(|_| app.video.open.is_none())?;
        Some(Self {
            title: track.title.clone(),
            artist: track.artist.clone(),
            album: track.album.clone(),
            cover: track.artwork.as_ref().map(|art| art.sized(600)),
            playing: app.transport == am_audio::Transport::Playing,
            speed: app.effect().speed,
            position: app.position_ms,
            duration: app.duration_ms.unwrap_or(0),
        })
    }

    /// Whether only the time that passes sets it apart from `before`, `passed`
    /// milliseconds ago.
    fn follows(&self, before: &Self, passed: u64) -> bool {
        let passed = (passed as f32 * before.speed) as u64;
        let expected = before.position + if before.playing { passed } else { 0 };
        let there = Self {
            position: self.position,
            ..before.clone()
        };
        *self == there && self.position.abs_diff(expected) < 1_500
    }
}

#[cfg(windows)]
mod native {
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::mpsc::Sender;
    use std::sync::Arc;
    use std::time::{Duration, Instant};

    use parking_lot::Mutex;
    use rust_glass::winit::raw_window_handle::{HasWindowHandle, RawWindowHandle};
    use windows::core::{factory, Result, HSTRING};
    use windows::Foundation::{TimeSpan, TypedEventHandler, Uri};
    use windows::Media::{
        MediaPlaybackStatus, MediaPlaybackType, SystemMediaTransportControls as Controls,
        SystemMediaTransportControlsButton as Button,
        SystemMediaTransportControlsTimelineProperties,
    };
    use windows::Storage::Streams::{
        DataWriter, InMemoryRandomAccessStream, RandomAccessStreamReference,
    };
    use windows::Win32::Foundation::HWND;
    use windows::Win32::System::WinRT::ISystemMediaTransportControlsInterop;

    use super::{Message, Shown, Window};

    /// The time is written again after this long, as Windows asks.
    const REFRESH: Duration = Duration::from_secs(5);

    struct Session {
        shown: Option<Shown>,
        at: Instant,
        news: Sender<Option<Shown>>,
    }

    static SESSION: Mutex<Option<Session>> = Mutex::new(None);

    pub fn install(window: &Window, send: impl Fn(Message) + Send + Sync + 'static) {
        let handle = window.window_handle().map(|handle| handle.as_raw());
        let Ok(RawWindowHandle::Win32(handle)) = handle else {
            return;
        };
        let playing = Arc::new(AtomicBool::new(false));
        let controls = match connect(handle.hwnd.get(), playing.clone(), send) {
            Ok(controls) => controls,
            Err(error) => {
                tracing::warn!(%error, "no media controls");
                return;
            }
        };
        let (news, received) = std::sync::mpsc::channel();
        *SESSION.lock() = Some(Session {
            shown: None,
            at: Instant::now(),
            news,
        });
        // Windows can take its time, and a cover is read from the disk.
        std::thread::spawn(move || {
            let mut before = None;
            for shown in received {
                let done = write(&controls, before.as_ref(), shown.as_ref());
                if let Err(error) = done {
                    tracing::debug!(%error, "media controls not updated");
                }
                playing.store(
                    shown.as_ref().is_some_and(|shown: &Shown| shown.playing),
                    Ordering::Release,
                );
                before = shown;
            }
        });
    }

    fn connect(
        window: isize,
        playing: Arc<AtomicBool>,
        send: impl Fn(Message) + Send + Sync + 'static,
    ) -> Result<Controls> {
        let interop = factory::<Controls, ISystemMediaTransportControlsInterop>()?;
        // SAFETY: the window is alive, and belongs to this thread.
        let controls: Controls = unsafe { interop.GetForWindow(HWND(window as _)) }?;
        controls.SetIsPlayEnabled(true)?;
        controls.SetIsPauseEnabled(true)?;
        controls.SetIsNextEnabled(true)?;
        controls.SetIsPreviousEnabled(true)?;
        let send = Arc::new(send);
        let pressed = send.clone();
        controls.ButtonPressed(&TypedEventHandler::new(
            move |_,
                  event: windows::core::Ref<
                '_,
                windows::Media::SystemMediaTransportControlsButtonPressedEventArgs,
            >| {
                let button = event.ok()?.Button()?;
                match button {
                    Button::Play if !playing.load(Ordering::Acquire) => {
                        pressed(Message::TogglePlay)
                    }
                    Button::Pause => pressed(Message::Pause),
                    Button::Next => pressed(Message::Next),
                    Button::Previous => pressed(Message::Previous),
                    _ => {}
                }
                Ok(())
            },
        ))?;
        controls.PlaybackPositionChangeRequested(&TypedEventHandler::new(
            move |_,
                  event: windows::core::Ref<
                '_,
                windows::Media::PlaybackPositionChangeRequestedEventArgs,
            >| {
                let to = event.ok()?.RequestedPlaybackPosition()?;
                send(Message::Seek((to.Duration.max(0) / 10_000) as f32));
                Ok(())
            },
        ))?;
        Ok(controls)
    }

    pub fn sync(shown: Option<Shown>) {
        let mut session = SESSION.lock();
        let Some(session) = session.as_mut() else {
            return;
        };
        let passed = session.at.elapsed();
        let same = match (&shown, &session.shown) {
            (Some(now), Some(before)) => {
                now.follows(before, passed.as_millis() as u64) && (passed < REFRESH || !now.playing)
            }
            (None, None) => true,
            _ => false,
        };
        if !same {
            session.shown.clone_from(&shown);
            session.at = Instant::now();
            let _ = session.news.send(shown);
        }
    }

    fn write(controls: &Controls, before: Option<&Shown>, shown: Option<&Shown>) -> Result<()> {
        controls.SetIsEnabled(shown.is_some())?;
        let updater = controls.DisplayUpdater()?;
        let Some(shown) = shown else {
            controls.SetPlaybackStatus(MediaPlaybackStatus::Closed)?;
            updater.ClearAll()?;
            return updater.Update();
        };
        controls.SetPlaybackStatus(if shown.playing {
            MediaPlaybackStatus::Playing
        } else {
            MediaPlaybackStatus::Paused
        })?;
        controls.SetPlaybackRate(f64::from(shown.speed))?;
        let words = |shown: &Shown| {
            let Shown {
                title,
                artist,
                album,
                cover,
                ..
            } = shown.clone();
            (title, artist, album, cover)
        };
        if before.map(words) != Some(words(shown)) {
            updater.ClearAll()?;
            updater.SetType(MediaPlaybackType::Music)?;
            let music = updater.MusicProperties()?;
            music.SetTitle(&HSTRING::from(&shown.title))?;
            music.SetArtist(&HSTRING::from(&shown.artist))?;
            music.SetAlbumTitle(&HSTRING::from(&shown.album))?;
            let picture = shown.cover.as_deref().map(picture).transpose();
            match picture {
                Ok(Some(picture)) => updater.SetThumbnail(&picture)?,
                Ok(None) => {}
                Err(error) => tracing::debug!(%error, "no cover for the media controls"),
            }
            updater.Update()?;
        }
        let time = |ms: u64| TimeSpan {
            Duration: i64::try_from(ms).unwrap_or(0).saturating_mul(10_000),
        };
        let line = SystemMediaTransportControlsTimelineProperties::new()?;
        line.SetStartTime(time(0))?;
        line.SetMinSeekTime(time(0))?;
        line.SetEndTime(time(shown.duration))?;
        line.SetMaxSeekTime(time(shown.duration))?;
        line.SetPosition(time(shown.position.min(shown.duration)))?;
        controls.UpdateTimelineProperties(&line)
    }

    fn picture(address: &str) -> Result<RandomAccessStreamReference> {
        let Some(path) = address.strip_prefix("file:") else {
            return RandomAccessStreamReference::CreateFromUri(&Uri::CreateUri(&HSTRING::from(
                address,
            ))?);
        };
        let bytes = std::fs::read(path)?;
        let stream = InMemoryRandomAccessStream::new()?;
        let writer = DataWriter::CreateDataWriter(&stream)?;
        writer.WriteBytes(&bytes)?;
        writer.StoreAsync()?.join()?;
        writer.DetachStream()?;
        stream.Seek(0)?;
        RandomAccessStreamReference::CreateFromStream(&stream)
    }
}

#[cfg(windows)]
pub(crate) fn install(window: &Window, send: impl Fn(Message) + Send + Sync + 'static) {
    native::install(window, send);
}

/// Tells the system what `app` is doing, when that changed.
#[cfg(windows)]
pub(crate) fn sync(app: &App) {
    native::sync(Shown::of(app));
}

#[cfg(target_os = "linux")]
mod mpris;
#[cfg(target_os = "linux")]
pub(crate) use mpris::{install, sync};

#[cfg(not(any(windows, target_os = "linux")))]
pub(crate) fn install(_window: &Window, _send: impl Fn(Message) + Send + Sync + 'static) {}

#[cfg(not(any(windows, target_os = "linux")))]
pub(crate) fn sync(app: &App) {
    // Nobody to tell.
    let _ = Shown::of(app).map(|shown| shown.follows(&Shown::default(), 0));
}

#[cfg(test)]
mod tests {
    use super::Shown;

    #[test]
    fn only_what_time_does_not_explain_is_told() {
        let before = Shown {
            title: "a".into(),
            playing: true,
            speed: 1.0,
            position: 10_000,
            duration: 200_000,
            ..Shown::default()
        };
        let at = |position| Shown {
            position,
            ..before.clone()
        };
        assert!(at(12_000).follows(&before, 2_000));
        assert!(!at(60_000).follows(&before, 2_000));
        let paused = Shown {
            playing: false,
            ..at(12_000)
        };
        assert!(!paused.follows(&before, 2_000));
        let still = |position| Shown {
            position,
            ..paused.clone()
        };
        assert!(still(12_000).follows(&paused, 60_000));
    }
}
