//! Playback engine.
//!
//! Threading contract (the reason for most of the structure here):
//!
//! * one **decoder thread per deck** reads the [`TrackSource`] into a [`RingBuffer`];
//! * the **output callback** runs a [`Packer`] over the active deck(s) and never
//!   allocates, locks for longer than a copy, or touches the network;
//! * a **control loop** owns the sink, so open/stop/reconfigure happen away from the
//!   callback.
//!
//! Two decks exist so a queued track can be pre-rolled and swapped in without a gap;
//! during an automix crossfade both are summed.

use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender};
use std::sync::Arc;
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use am_automix::{Mix, Path};
use am_core::{SampleKind, SourceQuality};

use crate::levels::{Levels, Meter, BANDS};
use am_output::{AudioSink, DeviceFormat, DeviceInfo, OpenMode, OpenRequest, Packer};
use parking_lot::Mutex;

use crate::blend::Blend;
use crate::diagnostics::{plan, Limitation, PathReport};
use am_core::effect::Effect;

use crate::effect::Reverb;
use crate::error::{EngineError, Result};
use crate::limiter::Limiter;
use crate::ring::RingBuffer;
use crate::source::{FileTrackSource, TrackSource};
use crate::tone::{Ruled, Rules, Tone, Voice};

/// How often the control loop emits a position event.
const TICK: Duration = Duration::from_millis(100);

/// Short fade used on both sides of a seek so the hard splice is not audible.
const SEEK_FADE_MS: u64 = 8;

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Transport {
    Idle,
    Playing,
    Paused,
    /// Track ended and nothing was queued.
    Ended,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Event {
    TransportChanged(Transport),
    /// Playback position so far and the duration when the source knows it.
    Position {
        position_ms: u64,
        duration_ms: Option<u64>,
    },
    /// A deck is ready; carries the measured quality and the path verdict.
    Prepared {
        label: String,
        quality: SourceQuality,
        path: PathReport,
    },
    /// A resume load has applied its saved position and transport.
    SeekCompleted {
        position_ms: u64,
        duration_ms: Option<u64>,
    },
    /// The verdict on the path changed while the song goes on: the volume left its
    /// maximum, or the device was taken again after a pause.
    PathChanged(PathReport),
    /// The active track finished.
    TrackEnded,
    /// The song given to [`Engine::queue_next`] began over the end of the other.
    /// Positions and measures are its own from here on.
    NextStarted {
        id: String,
    },
    /// Two songs have been heard together for so long. `None` once only one of
    /// them is left.
    Mixing(Option<Duration>),
    /// The current track cannot be opened or decoded; another one may still play.
    TrackFailed(String),
    /// The output device refused the stream or went away; retrying is pointless.
    OutputFailed(String),
    /// Non-fatal problem worth surfacing.
    Warning(String),
    /// Live numbers for the diagnostics panel.
    Stats {
        quality: SourceQuality,
        sink_format: Option<DeviceFormat>,
        bit_perfect: bool,
        ring_bytes: u64,
        consumed_frames: u64,
        underruns: u64,
        frames_written: u64,
        volume: f32,
    },
    Error(String),
}

/// Requested engine configuration.
#[derive(Debug, Clone, PartialEq)]
pub struct EngineConfig {
    pub mode: OpenMode,
    pub device: Option<String>,
    pub buffer_frames: u32,
    pub volume: f32,
    /// Emit [`Event::Stats`] on every tick.
    pub debug: bool,
    /// Open shared mode when the exclusive attempt fails.
    pub allow_fallback: bool,
}

impl Default for EngineConfig {
    fn default() -> Self {
        Self {
            mode: OpenMode::Shared,
            device: None,
            buffer_frames: 2048,
            volume: 1.0,
            allow_fallback: true,
            debug: false,
        }
    }
}

enum Command {
    LoadFile(std::path::PathBuf, bool, Rules),
    LoadSource(Box<dyn TrackSource>, bool),
    ResumeFile(std::path::PathBuf, Duration, Transport, Rules),
    ResumeSource(Box<dyn TrackSource>, Duration, Transport),
    Play,
    Pause,
    Stop,
    Seek(Duration),
    SetVolume(f32),
    SetTone(Tone),
    SetEffect(Effect),
    SetRules(Rules),
    Rest(Duration),
    SetDebug(bool),
    Reconfigure {
        mode: OpenMode,
        device: Option<String>,
    },
    Queue(std::path::PathBuf),
    QueueSource(Box<dyn TrackSource>),
    QueueNext {
        id: String,
        source: Box<dyn TrackSource>,
        fade: Duration,
    },
    QueueBlend {
        id: String,
        blend: Box<Blend>,
    },
    DropNext,
    Crossfade(u64),
    Shutdown,
}

/// The song that will begin over the end of the current one.
struct Next {
    id: String,
    /// What it is before it takes the format of the current one.
    quality: SourceQuality,
    fade: Duration,
    /// The mix that brings to it, instead of the fade.
    mix: Option<Mix>,
    /// The song that ends inside the mix.
    current: Option<Arc<Deck>>,
}

/// A mix being heard.
struct Mixing {
    id: String,
    quality: SourceQuality,
    mix: Mix,
    /// The song that is ending, kept to go back to it.
    old: Arc<Deck>,
    new: Arc<Deck>,
    /// The next song is already the current one.
    handed: bool,
}

/// Producer side of the engine.
pub struct Engine {
    tx: Sender<Command>,
    volume: Arc<AtomicU32>,
    levels: Arc<Levels>,
    thread: Mutex<Option<JoinHandle<()>>>,
}

impl Engine {
    /// Starts the engine thread and returns the event stream.
    pub fn spawn(cfg: EngineConfig) -> Result<(Arc<Self>, Receiver<Event>)> {
        let (ev_tx, ev_rx) = std::sync::mpsc::channel();
        let (cmd_tx, cmd_rx) = std::sync::mpsc::channel();
        let volume = Arc::new(AtomicU32::new(cfg.volume.clamp(0.0, 4.0).to_bits()));
        let levels = Arc::new(Levels::default());
        let engine = Arc::new(Self {
            tx: cmd_tx,
            volume: volume.clone(),
            levels: levels.clone(),
            thread: Mutex::new(None),
        });
        let this = engine.clone();
        let handle = std::thread::Builder::new()
            .name("audio-engine".into())
            .spawn(move || control_loop(cfg, cmd_rx, ev_tx, volume, levels))
            .map_err(|e| EngineError::Source(format!("{e}")))?;
        *this.thread.lock() = Some(handle);
        Ok((engine, ev_rx))
    }

    /// How loud five bands of what is playing are, each from 0 to 1. They keep
    /// their last value while nothing plays.
    pub fn levels(&self) -> [f32; BANDS] {
        self.levels.get()
    }

    /// How much the limiter is lowering the sound, in dB.
    pub fn held(&self) -> f32 {
        self.levels.held()
    }

    pub fn load_file(&self, path: impl Into<std::path::PathBuf>, autoplay: bool) {
        self.load_file_with(path, autoplay, Rules::default());
    }

    /// Loads a file that is played following `rules`.
    pub fn load_file_with(
        &self,
        path: impl Into<std::path::PathBuf>,
        autoplay: bool,
        rules: Rules,
    ) {
        let _ = self
            .tx
            .send(Command::LoadFile(path.into(), autoplay, rules));
    }

    /// The equalizer and the even loudness, heard at once.
    pub fn set_tone(&self, tone: Tone) {
        let _ = self.tx.send(Command::SetTone(tone));
    }

    /// The speed and the reverb, heard at once.
    pub fn set_effect(&self, effect: Effect) {
        let _ = self.tx.send(Command::SetEffect(effect.sane()));
    }

    /// Changes the volume and the equalizer the current song asks for.
    pub fn set_rules(&self, rules: Rules) {
        let _ = self.tx.send(Command::SetRules(rules));
    }

    /// Fades to silence, then pauses. Any other command wakes it up.
    pub fn rest(&self, fade: Duration) {
        let _ = self.tx.send(Command::Rest(fade));
    }

    /// Loads an arbitrary decoded source (used for streaming tracks).
    pub fn load(&self, source: Box<dyn TrackSource>, autoplay: bool) {
        let _ = self.tx.send(Command::LoadSource(source, autoplay));
    }

    /// Loads a file and restores its position and transport in one control-loop
    /// turn. This avoids a position event from the beginning of the file winning
    /// the race against the saved position during application startup.
    pub fn resume_file(
        &self,
        path: impl Into<std::path::PathBuf>,
        position: Duration,
        transport: Transport,
        rules: Rules,
    ) {
        let _ = self
            .tx
            .send(Command::ResumeFile(path.into(), position, transport, rules));
    }

    /// Streaming equivalent of [`Engine::resume_file`].
    pub fn resume(&self, source: Box<dyn TrackSource>, position: Duration, transport: Transport) {
        let _ = self
            .tx
            .send(Command::ResumeSource(source, position, transport));
    }

    pub fn play(&self) {
        let _ = self.tx.send(Command::Play);
    }

    pub fn pause(&self) {
        let _ = self.tx.send(Command::Pause);
    }

    pub fn stop(&self) {
        let _ = self.tx.send(Command::Stop);
    }

    pub fn seek(&self, to: Duration) {
        let _ = self.tx.send(Command::Seek(to));
    }

    pub fn set_volume(&self, volume: f32) {
        // Stored where the sink reads it, so the change lands on the very next callback.
        self.volume
            .store(volume.clamp(0.0, 4.0).to_bits(), Ordering::Relaxed);
        let _ = self.tx.send(Command::SetVolume(volume));
    }

    /// Switches output mode or device while playing.
    pub fn reconfigure(&self, mode: am_output::OpenMode, device: Option<String>) {
        let _ = self.tx.send(Command::Reconfigure { mode, device });
    }

    /// Turns the [`Event::Stats`] stream on or off.
    pub fn set_debug(&self, on: bool) {
        let _ = self.tx.send(Command::SetDebug(on));
    }

    pub fn queue_file(&self, path: impl Into<std::path::PathBuf>) {
        let _ = self.tx.send(Command::Queue(path.into()));
    }

    /// Queues an arbitrary decoded source for the next hand-over.
    pub fn queue(&self, source: Box<dyn TrackSource>) {
        let _ = self.tx.send(Command::QueueSource(source));
    }

    /// Prepares the song that will begin `fade` before the current one ends,
    /// while that one fades away. `id` comes back in [`Event::NextStarted`].
    pub fn queue_next(&self, id: String, source: Box<dyn TrackSource>, fade: Duration) {
        let _ = self.tx.send(Command::QueueNext { id, source, fade });
    }

    /// Prepares the song that comes in with the mix `blend`. Its `id` comes back
    /// in [`Event::NextStarted`] when it becomes the one listened to.
    pub fn queue_blend(&self, id: String, blend: Blend) {
        let blend = Box::new(blend);
        let _ = self.tx.send(Command::QueueBlend { id, blend });
    }

    /// Forgets the song prepared with [`Engine::queue_next`] or
    /// [`Engine::queue_blend`], if it has not begun yet. During the first part of
    /// a mix, the song that was ending goes on alone.
    pub fn drop_next(&self) {
        let _ = self.tx.send(Command::DropNext);
    }

    /// Crossfades into the queued deck over `millis`.
    pub fn crossfade(&self, millis: u64) {
        let _ = self.tx.send(Command::Crossfade(millis));
    }

    /// Stops the thread. Safe to call once.
    pub fn shutdown(&self) {
        let _ = self.tx.send(Command::Shutdown);
        if let Some(h) = self.thread.lock().take() {
            let _ = h.join();
        }
    }
}

impl Drop for Engine {
    fn drop(&mut self) {
        let _ = self.tx.send(Command::Shutdown);
    }
}

/// A decoder feeding one ring.
pub struct Deck {
    pub ring: Arc<RingBuffer>,
    finished: Arc<AtomicBool>,
    /// Frames the packer has consumed.
    consumed: Arc<AtomicU64>,
    /// Frames taken from the ring, a little ahead of the ones heard when the
    /// output has another rate.
    popped: AtomicU64,
    /// Where the song is at each moment, when it began inside a mix.
    path: Mutex<Option<Path>>,
    seek_request: Arc<Mutex<Option<Duration>>>,
    /// The samples in the ring.
    quality: SourceQuality,
    /// The song as it was before any conversion.
    origin: SourceQuality,
    duration: Option<Duration>,
    handle: Mutex<Option<JoinHandle<()>>>,
    label: String,
    /// Set once the deck end has been reported upward.
    reported: AtomicBool,
    /// Why decoding stopped early, when it did.
    failure: Arc<Mutex<Option<String>>>,
    voice: Mutex<Voice>,
}

impl Deck {
    pub fn start(source: Box<dyn TrackSource>, capacity: usize) -> Arc<Deck> {
        let origin = source.quality();
        Self::converted(source, origin, capacity)
    }

    /// A deck of `source`, made from a song that was of the quality `origin`.
    fn converted(
        mut source: Box<dyn TrackSource>,
        origin: SourceQuality,
        capacity: usize,
    ) -> Arc<Deck> {
        let quality = source.quality();
        let voice = Voice::new(source.rules(), source.loudness());
        // At least a second of sound, whatever its rate.
        let second = quality.sample_rate as usize
            * quality.sample_kind.bytes()
            * usize::from(quality.channels.count());
        let capacity = capacity.max(second);
        let duration = source.duration();
        let label = source.describe();
        let ring = RingBuffer::with_capacity(capacity);
        let finished = Arc::new(AtomicBool::new(false));
        let consumed = Arc::new(AtomicU64::new(0));
        let seek_request = Arc::new(Mutex::new(None));

        let failure = Arc::new(Mutex::new(None));

        let r = ring.clone();
        let f = finished.clone();
        let broken = failure.clone();
        let s = seek_request.clone();
        let handle = std::thread::Builder::new()
            .name("audio-decode".into())
            .spawn(move || {
                am_output::priority::first();
                let mut buf = vec![0u8; 256 * 1024];
                loop {
                    if f.load(Ordering::Acquire) {
                        break;
                    }
                    if let Some(to) = s.lock().take() {
                        if let Err(e) = source.seek(to) {
                            tracing::warn!(%e, "seek failed");
                        }
                        r.clear();
                    }
                    if r.free() == 0 {
                        std::thread::sleep(Duration::from_millis(2));
                        continue;
                    }
                    match source.read(&mut buf) {
                        Ok(0) => {
                            f.store(true, Ordering::Release);
                            break;
                        }
                        Ok(n) => {
                            let mut rest = &buf[..n];
                            while !rest.is_empty() && !f.load(Ordering::Acquire) {
                                // Held across the push: the control thread takes the same
                                // lock while clearing the ring and posting a seek, so a
                                // chunk decoded before the seek cannot land after the
                                // clear and cancel the fade-in.
                                let request = s.lock();
                                if request.is_some() {
                                    break;
                                }
                                let written = r.push(rest);
                                drop(request);
                                if written == 0 {
                                    std::thread::sleep(Duration::from_millis(1));
                                    continue;
                                }
                                rest = &rest[written..];
                            }
                        }
                        Err(e) => {
                            tracing::warn!(%e, "decode error");
                            *broken.lock() = Some(e.to_string());
                            f.store(true, Ordering::Release);
                            break;
                        }
                    }
                }
            })
            .ok();
        Arc::new(Deck {
            ring,
            finished,
            consumed,
            popped: AtomicU64::new(0),
            path: Mutex::new(None),
            seek_request,
            quality,
            origin,
            duration,
            handle: Mutex::new(handle),
            label,
            reported: AtomicBool::new(false),
            failure,
            voice: Mutex::new(voice),
        })
    }

    /// Nothing is left to hear.
    fn is_over(&self) -> bool {
        self.finished.load(Ordering::Acquire) && self.buffered_frames() == 0
    }

    fn frame_bytes(&self) -> usize {
        self.quality.sample_kind.bytes() * usize::from(self.quality.channels.count())
    }

    /// Frames buffered but not yet played.
    fn buffered_frames(&self) -> u64 {
        (self.ring.len() / self.frame_bytes().max(1)) as u64
    }

    /// Total frames in the source, when the container declared a duration.
    fn total_frames(&self) -> Option<u64> {
        self.duration
            .map(|d| (d.as_secs_f64() * f64::from(self.quality.sample_rate)) as u64)
    }

    /// Frames actually handed to the device.
    ///
    /// The ring holds look-ahead that has not been played yet, so counting it would make
    /// the progress bar jump ahead at every refill.
    fn position_frames(&self) -> u64 {
        let heard = self.consumed.load(Ordering::Relaxed);
        let rate = f64::from(self.quality.sample_rate.max(1));
        self.path.lock().map_or(heard, |path| {
            (path.at(heard as f64 / rate) * rate).max(0.0) as u64
        })
    }

    /// The frame of the ring in which the song reaches `seconds`.
    fn frame_of(&self, seconds: f64) -> u64 {
        let seconds = self.path.lock().map_or(seconds, |path| path.when(seconds));
        (seconds * f64::from(self.quality.sample_rate))
            .round()
            .max(0.0) as u64
    }

    /// Drops what is queued and goes on from `to`.
    fn jump(&self, to: Duration) {
        let frames = (to.as_secs_f64() * f64::from(self.quality.sample_rate)) as u64;
        // Take the same lock as the decoder while clearing the ring. A chunk
        // decoded before the seek therefore cannot land after this clear.
        let mut request = self.seek_request.lock();
        self.ring.clear();
        *self.path.lock() = None;
        self.consumed.store(frames, Ordering::Relaxed);
        self.popped.store(frames, Ordering::Relaxed);
        self.finished.store(false, Ordering::Relaxed);
        *request = Some(to);
    }

    /// Goes to the point the song asks to begin from.
    fn begin(&self) {
        let start = self.voice.lock().rules.start;
        if let Some(start) = start {
            self.jump(start);
        }
    }

    /// Bytes of a frame once taken.
    fn taken_bytes(&self) -> usize {
        MIXED.bytes() * usize::from(self.quality.channels.count()).max(1)
    }

    /// Takes whole frames from the ring with their tone, as [`MIXED`] samples;
    /// returns the bytes written.
    fn take(&self, out: &mut [u8], tone: &Tone) -> usize {
        let width = self.frame_bytes().max(1);
        let taken = self.taken_bytes();
        let mut voice = self.voice.lock();
        let mut sound = voice.room(out.len() / taken * width);
        let got = self.ring.pop_frames(&mut sound, width);
        let frames = got / width;
        self.consumed.fetch_add(frames as u64, Ordering::Relaxed);
        self.popped.fetch_add(frames as u64, Ordering::Relaxed);
        let out = &mut out[..frames * taken];
        voice.apply(sound, got, out, &self.quality, tone);
        out.len()
    }

    /// Takes whole frames from the ring as the decoder left them.
    fn take_untouched(&self, out: &mut [u8]) -> usize {
        let width = self.frame_bytes().max(1);
        let frames = self.ring.pop_frames(out, width) / width;
        self.consumed.fetch_add(frames as u64, Ordering::Relaxed);
        self.popped.fetch_add(frames as u64, Ordering::Relaxed);
        frames
    }

    fn join(&self) {
        self.finished.store(true, Ordering::Release);
        if let Some(h) = self.handle.lock().take() {
            let _ = h.join();
        }
    }
}

impl Drop for Deck {
    fn drop(&mut self) {
        self.finished.store(true, Ordering::Release);
    }
}

/// One crossfade between the two decks.
struct Fade {
    total_frames: u64,
    done: u64,
    /// The new deck begins as the old one goes on: the passage only hides that
    /// they may not be the same to the last bit.
    same: bool,
}

/// Length of the passage from a song to its mix with the next one.
const SPLICE_MS: u64 = 10;

/// What the samples are from the decks to the device. Floats have room above
/// the most a device takes, and hold whole numbers of 24 bits exactly.
const MIXED: SampleKind = SampleKind::F32;

/// Two-deck mixer; the [`Packer`] handed to the sink.
pub struct Mixer {
    pub a: Option<Arc<Deck>>,
    pub b: Option<Arc<Deck>>,
    fade: Option<Fade>,
    /// The frame of the first deck at which the second one takes its place.
    splice: Option<u64>,
    volume: f32,
    scratch_a: Vec<u8>,
    scratch_b: Vec<u8>,
    seek_gain: f32,
    seek_step: f32,
    seek_target: f32,
    seek_hold: bool,
    levels: Arc<Levels>,
    tone: Tone,
    pub effect: Effect,
    /// The volume the sink applies after everything else.
    after: Arc<AtomicU32>,
}

impl Mixer {
    pub fn new(volume: f32) -> Self {
        Self {
            a: None,
            b: None,
            fade: None,
            splice: None,
            volume,
            scratch_a: Vec::new(),
            scratch_b: Vec::new(),
            seek_gain: 1.0,
            seek_step: 0.0,
            seek_target: 1.0,
            seek_hold: false,
            levels: Arc::default(),
            tone: Tone::default(),
            effect: Effect::default(),
            after: Arc::new(AtomicU32::new(1.0f32.to_bits())),
        }
    }

    /// Whether the sound may be louder than what the device takes.
    fn may_exceed(&self) -> bool {
        let shaping = |deck: &Arc<Deck>| deck.voice.lock().is_shaping();
        self.fade.is_some() || self.a.as_ref().is_some_and(shaping)
    }

    /// Starts a short fade to silence before the queued audio is dropped for a seek.
    pub fn begin_seek_fade_out(&mut self, frames: u64) {
        self.seek_target = 0.0;
        self.seek_step = 1.0 / frames.max(1) as f32;
        self.seek_hold = false;
    }

    /// Holds at silence after the ring is cleared, then fades in once new audio arrives.
    pub fn begin_seek_fade_in(&mut self, frames: u64) {
        self.seek_gain = 0.0;
        self.seek_target = 1.0;
        self.seek_step = 1.0 / frames.max(1) as f32;
        self.seek_hold = true;
    }

    /// True once a fade-out has reached silence.
    pub fn seek_faded_out(&self) -> bool {
        self.seek_gain <= 0.0001
    }

    fn apply_seek_gain(
        &mut self,
        out: &mut [u8],
        frames: usize,
        kind: SampleKind,
        frame_bytes: usize,
    ) {
        if self.seek_gain >= 1.0 && self.seek_target >= 1.0 && !self.seek_hold {
            return;
        }
        if self.seek_hold {
            if frames == 0 {
                return;
            }
            self.seek_hold = false;
        }
        if frames == 0 || frame_bytes == 0 {
            return;
        }
        let end = (frames * frame_bytes).min(out.len());
        if self.seek_target <= 0.0 && self.seek_gain <= 0.0 {
            out[..end].fill(0);
            self.seek_step = 0.0;
            return;
        }
        for frame in out[..end].chunks_exact_mut(frame_bytes) {
            if self.seek_gain <= 0.0 {
                frame.fill(0);
            } else if self.seek_gain < 1.0 - f32::EPSILON {
                crate::gain::apply(frame, kind, self.seek_gain);
            }
            if self.seek_gain < self.seek_target {
                self.seek_gain = (self.seek_gain + self.seek_step).min(self.seek_target);
            } else if self.seek_gain > self.seek_target {
                self.seek_gain = (self.seek_gain - self.seek_step).max(self.seek_target);
            }
            if (self.seek_gain - self.seek_target).abs() <= f32::EPSILON {
                self.seek_step = 0.0;
            }
        }
    }

    /// The deck being listened to: the new one as soon as a fade begins.
    fn heard(&self) -> Option<&Arc<Deck>> {
        self.b
            .as_ref()
            .filter(|_| self.fade.is_some())
            .or(self.a.as_ref())
    }

    /// Ends a fade at once, leaving the new deck alone.
    fn settle(&mut self) {
        let Some(fade) = self.fade.take().filter(|_| self.b.is_some()) else {
            return;
        };
        let old = std::mem::replace(&mut self.a, self.b.take());
        if let Some(old) = old.filter(|_| !fade.same) {
            // Not joined: its decoder may be waiting for the network.
            old.finished.store(true, Ordering::Release);
        }
    }

    /// The next `frames`, from one deck or from both.
    fn hear(&mut self, out: &mut [u8], frames: usize) -> usize {
        if self.fade.is_some() && self.b.is_some() {
            return self.pull_mixed(out, frames);
        }
        let place = self
            .splice
            .zip(self.a.as_ref())
            .filter(|_| self.b.is_some());
        let Some((at, a)) = place else {
            return self.pull(out, frames);
        };
        let left = at.saturating_sub(a.popped.load(Ordering::Relaxed));
        let over = a.is_over();
        if left > frames as u64 && !over {
            return self.pull(out, frames);
        }
        let width = a.taken_bytes();
        let rate = u64::from(a.quality.sample_rate);
        let first = if over { 0 } else { left as usize };
        let got = self.pull(&mut out[..first * width], first);
        if got < first {
            // The rest of the song is not there yet.
            return got;
        }
        self.splice = None;
        self.fade = Some(Fade {
            total_frames: (rate * SPLICE_MS / 1000).max(1),
            done: 0,
            same: true,
        });
        first + self.pull_mixed(&mut out[first * width..], frames - first)
    }

    /// Pops frames from the single active deck, applying the current volume.
    fn pull(&mut self, out: &mut [u8], frames: usize) -> usize {
        let Some(deck) = self.a.as_ref() else {
            return 0;
        };
        let fb = deck.taken_bytes();
        let got = deck.take(&mut out[..frames * fb], &self.tone);
        if got > 0 {
            if (self.volume - 1.0).abs() > f32::EPSILON {
                crate::gain::apply(&mut out[..got], MIXED, self.volume);
            }
            self.apply_seek_gain(&mut out[..got], got / fb, MIXED, fb);
        }
        got / fb
    }

    /// Sums both decks with equal-power gains while a fade is armed.
    fn pull_mixed(&mut self, out: &mut [u8], frames: usize) -> usize {
        let (Some(a), Some(b)) = (self.a.clone(), self.b.clone()) else {
            return self.pull(out, frames);
        };
        if a.quality.sample_rate != b.quality.sample_rate
            || a.quality.channels != b.quality.channels
        {
            // A format change during the fade cannot be summed sample by sample.
            return self.pull(out, frames);
        }
        let fb = a.taken_bytes();
        let want = frames * fb;
        let mut sa = std::mem::take(&mut self.scratch_a);
        let mut sb = std::mem::take(&mut self.scratch_b);
        sa.resize(want, 0);
        sb.resize(want, 0);
        let got_a = a.take(&mut sa, &self.tone);
        let got_b = b.take(&mut sb, &self.tone);
        // A frame that did not come is silence, not what was there before.
        sa[got_a..].fill(0);
        sb[got_b..].fill(0);
        let frames_out = got_a.max(got_b) / fb;

        let total = self
            .fade
            .as_ref()
            .map(|f| f.total_frames.max(1))
            .unwrap_or(1);
        let done = self.fade.as_ref().map(|f| f.done).unwrap_or(0);
        let same = self.fade.as_ref().is_some_and(|f| f.same);
        for i in 0..frames_out {
            let t = ((done + i as u64) as f32 / total as f32).clamp(0.0, 1.0);
            let (go, gi) = if same {
                (1.0 - t, t)
            } else {
                crate::gain::equal_power(t)
            };
            let (g_out, g_in) = (go * self.volume, gi * self.volume);
            let pos = i * fb;
            crate::gain::mix_frame(
                &sa[pos..pos + fb],
                &sb[pos..pos + fb],
                MIXED,
                g_out,
                g_in,
                &mut out[pos..pos + fb],
            );
        }
        if let Some(f) = self.fade.as_mut() {
            f.done += frames_out as u64;
            if f.done >= f.total_frames {
                self.settle();
            }
        }
        self.scratch_a = sa;
        self.scratch_b = sb;
        if frames_out > 0 {
            self.apply_seek_gain(&mut out[..frames_out * fb], frames_out, MIXED, fb);
        }
        frames_out
    }
}

/// The packer of a device that is ours alone. The samples go from the decoder to the
/// device as they are: no equalizer, effect, passage, limiter or conversion is on this
/// road, so there is nothing to keep neutral. The only exception are the few
/// milliseconds in which the sound fades around a jump.
struct DirectPacker {
    mixer: Arc<Mutex<Mixer>>,
    /// The samples the device was opened for.
    format: DeviceFormat,
    meter: Meter,
}

impl DirectPacker {
    fn new(mixer: Arc<Mutex<Mixer>>, format: DeviceFormat) -> Self {
        let meter = Meter::new(mixer.lock().levels.clone());
        Self {
            mixer,
            format,
            meter,
        }
    }
}

impl Packer for DirectPacker {
    fn fill(&mut self, out: &mut [u8], frames: usize) -> usize {
        let format = self.format;
        let width = format.frame_bytes();
        let mut mixer = self.mixer.lock();
        // While songs change, the one still there may be of another format.
        let deck = mixer.a.clone();
        let Some(deck) = deck.filter(|deck| format_of(&deck.quality) == format) else {
            return 0;
        };
        let end = (frames * width).min(out.len());
        let got = deck.take_untouched(&mut out[..end]);
        let heard = &mut out[..got * width];
        mixer.apply_seek_gain(heard, got, format.sample_kind, width);
        drop(mixer);
        let channels = usize::from(format.channels);
        self.meter
            .follow(heard, format.sample_kind, channels, format.sample_rate);
        got
    }
}

fn format_of(quality: &SourceQuality) -> DeviceFormat {
    DeviceFormat::new(
        quality.sample_kind,
        quality.sample_rate,
        quality.channels.count(),
    )
}

/// The packer the sink calls.
pub struct MixerPacker {
    pub mixer: Arc<Mutex<Mixer>>,
    /// Actual sink format, filled in once the stream is open.
    sink: Arc<Mutex<am_output::DeviceFormat>>,
    bridge: Option<Bridge>,
    /// Reused bridge buffers so the audio callback does not allocate.
    scratch: Vec<u8>,
    converted: Vec<u8>,
    meter: Meter,
    limiter: Limiter,
    reverb: Reverb,
    /// The last frames heard without a conversion, for one that begins there.
    recent: Vec<u8>,
}

impl MixerPacker {
    #[allow(clippy::new_ret_no_self)]
    pub fn new(
        mixer: Arc<Mutex<Mixer>>,
        requested: am_output::DeviceFormat,
    ) -> (Self, Arc<Mutex<am_output::DeviceFormat>>) {
        let sink = Arc::new(Mutex::new(requested));
        let meter = Meter::new(mixer.lock().levels.clone());
        (
            Self {
                mixer,
                sink: sink.clone(),
                bridge: None,
                scratch: Vec::new(),
                converted: Vec::new(),
                meter,
                limiter: Limiter::default(),
                reverb: Reverb::default(),
                recent: Vec::with_capacity(crate::resample::HALF * 64),
            },
            sink,
        )
    }
}

/// Rate/channel bridge used when the device does not match the source.
struct Bridge {
    resampler: crate::resample::Resampler,
    src_rate: u32,
    dst_rate: u32,
    /// Part of a frame that was heard and not yet counted.
    owed: f64,
    /// The deck that was last heard at another speed.
    turned: Option<usize>,
    src_channels: usize,
    dst_channels: usize,
}

impl Packer for MixerPacker {
    fn fill(&mut self, out: &mut [u8], frames: usize) -> usize {
        let filled = self.mix(out, frames);
        let sink = *self.sink.lock();
        let channels = usize::from(sink.channels);
        let width = channels * MIXED.bytes();
        let (wanted, volume, levels, room) = {
            let mixer = self.mixer.lock();
            let volume = f32::from_bits(mixer.after.load(Ordering::Relaxed));
            let room = mixer.effect.reverb;
            (mixer.may_exceed(), volume, mixer.levels.clone(), room)
        };
        let end = (frames * width).min(out.len());
        let format = (channels, sink.sample_rate);
        let filled = self.reverb.apply(&mut out[..end], filled, format, room);
        let wanted = wanted || self.reverb.is_heard();
        self.limiter.lowest = 1.0;
        let filled = self
            .limiter
            .apply(&mut out[..end], filled, format, volume, wanted);
        let seconds = frames as f32 / sink.sample_rate.max(1) as f32;
        levels.hold(self.limiter.lowest, seconds);
        let end = (filled * width).min(end);
        self.meter
            .follow(&out[..end], MIXED, channels, sink.sample_rate);
        filled
    }
}

impl MixerPacker {
    fn mix(&mut self, out: &mut [u8], frames: usize) -> usize {
        let mut mixer = self.mixer.lock();
        let sink = *self.sink.lock();
        let speed = f64::from(mixer.effect.speed);
        let needs_bridge = mixer.a.as_ref().is_some_and(|deck| {
            let same = deck.quality.sample_rate == sink.sample_rate
                && usize::from(deck.quality.channels.count()) == usize::from(sink.channels);
            // Once the speed was changed the sound keeps passing from there, or
            // leaving it would skip a piece; until the next song of its own.
            let turned = self.bridge.as_ref().is_some_and(|bridge| {
                bridge.turned == Some(Arc::as_ptr(deck) as usize)
                    && bridge.src_rate == deck.quality.sample_rate
            });
            !same || speed != 1.0 || turned
        });
        if !needs_bridge {
            self.bridge = None;
            let got = mixer.hear(out, frames);
            let width = usize::from(sink.channels) * MIXED.bytes();
            let most = crate::resample::HALF * width;
            let new = &out[..(got * width).min(out.len())];
            let new = &new[new.len().saturating_sub(most)..];
            let old = (self.recent.len() + new.len()).saturating_sub(most);
            self.recent.drain(..old.min(self.recent.len()));
            self.recent.extend_from_slice(new);
            return got;
        }

        // Bridge path: pull at the source rate, convert, then map channels.
        let Some(deck) = mixer.a.clone() else {
            return 0;
        };
        let src_rate = deck.quality.sample_rate.max(1);
        let src_channels = usize::from(deck.quality.channels.count()).max(1);
        let dst_channels = usize::from(sink.channels).max(1);

        let stale = self.bridge.as_ref().is_none_or(|b| {
            b.src_rate != src_rate
                || b.dst_rate != sink.sample_rate.max(1)
                || b.src_channels != src_channels
                || b.dst_channels != dst_channels
        });
        let ratio = f64::from(src_rate) / f64::from(sink.sample_rate.max(1));
        // A song that is already playing bends to its new speed, one that
        // begins has it at once.
        let goes_on = self.bridge.is_none() && deck.consumed.load(Ordering::Relaxed) > 0;
        if stale {
            let first = if goes_on { ratio } else { ratio * speed };
            self.bridge = Some(Bridge {
                resampler: crate::resample::Resampler::at(first, deck.quality.channels.count()),
                src_rate,
                dst_rate: sink.sample_rate.max(1),
                owed: 0.0,
                turned: None,
                src_channels,
                dst_channels,
            });
        }
        let Some(bridge) = self.bridge.as_mut() else {
            return 0;
        };
        if stale {
            // Room for the fastest song, also after a late piece: from here on
            // nothing is asked of the system.
            let most = frames as f64 * ratio * f64::from(Effect::SPEEDS.1);
            let most = (most as usize * 2 + 256) * deck.taken_bytes();
            self.scratch.clear();
            self.scratch.reserve(most);
            // The filter hears what came just before, so not a sample is missing.
            let whole = crate::resample::HALF * src_channels * MIXED.bytes();
            if goes_on && self.recent.len() == whole {
                bridge.resampler.push(&self.recent, MIXED);
            }
            self.recent.clear();
        }

        bridge.resampler.approach(ratio * speed);
        let ratio = bridge.resampler.ratio();
        if speed != 1.0 {
            bridge.turned = Some(Arc::as_ptr(&deck) as usize);
        }
        // Ask the resampler how many source frames to pull. It carries the fractional
        // remainder and the kernel's initial look-ahead, so the history stays bounded
        // instead of growing by a fixed pad on every callback.
        let needed = bridge.resampler.input_frames_to_pull(frames);
        let fb = deck.taken_bytes();
        self.scratch.clear();
        self.scratch.resize(needed * fb, 0);
        let got = mixer.hear(&mut self.scratch, needed);
        // The deck that goes on, after a passage that ended in this very piece.
        let deck = mixer.a.clone().unwrap_or(deck);
        if got < needed {
            bridge.resampler.refund_input(needed.saturating_sub(got));
        }
        bridge.resampler.push(&self.scratch[..got * fb], MIXED);

        let width = MIXED.bytes();
        self.converted.clear();
        self.converted.resize(frames * src_channels * width, 0);
        let produced = bridge.resampler.produce(&mut self.converted, frames, MIXED);

        // `pull` counted input frames; what actually plays is the output. Re-account so the
        // position tracks the audio instead of the resampler's backlog.
        let heard = produced as f64 * ratio + bridge.owed;
        let audible = heard.round() as i64;
        bridge.owed = heard - audible as f64;
        let delta = audible - got as i64;
        #[allow(deprecated)]
        let _ = deck
            .consumed
            .fetch_update(Ordering::Relaxed, Ordering::Relaxed, |value| {
                Some((value as i64 + delta).max(0) as u64)
            });
        map_channels(
            &self.converted,
            produced,
            MIXED,
            src_channels,
            dst_channels,
            out,
        );
        produced
    }
}

/// How much of each speaker goes to the left and to the right of a stereo output,
/// with the speakers in the order of WAVE and FLAC files. The centre, where the
/// voice usually is, goes to both; the bass channel is an extra that is left out.
fn fold_down(channels: usize) -> Option<&'static [(f32, f32)]> {
    const HALF: f32 = std::f32::consts::FRAC_1_SQRT_2;
    const LEFT: (f32, f32) = (1.0, 0.0);
    const RIGHT: (f32, f32) = (0.0, 1.0);
    const BOTH: (f32, f32) = (HALF, HALF);
    const BASS: (f32, f32) = (0.0, 0.0);
    const NEAR_LEFT: (f32, f32) = (HALF, 0.0);
    const NEAR_RIGHT: (f32, f32) = (0.0, HALF);
    Some(match channels {
        3 => &[LEFT, RIGHT, BOTH],
        4 => &[LEFT, RIGHT, NEAR_LEFT, NEAR_RIGHT],
        5 => &[LEFT, RIGHT, BOTH, NEAR_LEFT, NEAR_RIGHT],
        6 => &[LEFT, RIGHT, BOTH, BASS, NEAR_LEFT, NEAR_RIGHT],
        7 => &[LEFT, RIGHT, BOTH, BASS, BOTH, NEAR_LEFT, NEAR_RIGHT],
        8 => &[
            LEFT, RIGHT, BOTH, BASS, NEAR_LEFT, NEAR_RIGHT, NEAR_LEFT, NEAR_RIGHT,
        ],
        _ => return None,
    })
}

/// Rewrites an interleaved buffer to a different channel count.
pub(crate) fn map_channels(
    input: &[u8],
    frames: usize,
    kind: am_core::SampleKind,
    from: usize,
    to: usize,
    out: &mut [u8],
) {
    let width = kind.bytes();
    if from == to {
        let len = (frames * from * width).min(out.len()).min(input.len());
        out[..len].copy_from_slice(&input[..len]);
        return;
    }
    if to == 2 {
        if let Some(sides) = fold_down(from) {
            // Loud on every speaker at once still fits.
            let whole: f32 = sides.iter().map(|(left, _)| left).sum();
            for frame in 0..frames {
                let (mut left, mut right) = (0.0, 0.0);
                for (channel, (to_left, to_right)) in sides.iter().enumerate() {
                    let at = (frame * from + channel) * width;
                    let Some(sample) = input.get(at..at + width) else {
                        return;
                    };
                    let sample = am_output::fmt::to_f32(sample, kind);
                    left += sample * to_left;
                    right += sample * to_right;
                }
                for (channel, sum) in [left, right].into_iter().enumerate() {
                    let at = (frame * 2 + channel) * width;
                    let Some(slot) = out.get_mut(at..at + width) else {
                        return;
                    };
                    let (bytes, _) = am_output::fmt::encode_f32(sum / whole, kind);
                    slot.copy_from_slice(&bytes[..width]);
                }
            }
            return;
        }
    }
    for frame in 0..frames {
        for channel in 0..to {
            // Mono duplicates, anything else copies or repeats the last.
            let source = if from == 1 {
                0
            } else if channel < from {
                channel
            } else {
                from - 1
            };
            let src_at = (frame * from + source) * width;
            let dst_at = (frame * to + channel) * width;
            if dst_at + width <= out.len() && src_at + width <= input.len() {
                out[dst_at..dst_at + width].copy_from_slice(&input[src_at..src_at + width]);
            }
        }
    }
}

// -- control loop ---------------------------------------------------------

struct Control {
    sink: Option<Box<dyn AudioSink>>,
    sink_format: Option<DeviceFormat>,
    volume: Arc<AtomicU32>,
    transport: Transport,
    config: EngineConfig,
    mixer: Arc<Mutex<Mixer>>,
    device: Option<DeviceInfo>,
    ended_reported: bool,
    last_sink_error: Option<String>,
    next: Option<Next>,
    mixing: Option<Mixing>,
    /// The sound is fading out, to pause.
    resting: bool,
    /// Why the device could not be ours alone the last time it was asked.
    refusal: Option<Limitation>,
    /// When the device was last given back.
    released: Option<Instant>,
    /// Since when a device of ours has nothing to play.
    idle: Option<Instant>,
}

/// The sound server takes a while to notice a device that was given back: until then,
/// its default output is another one.
const SETTLING: Duration = Duration::from_secs(10);
/// How long the device is kept after the last song.
const KEPT: Duration = Duration::from_secs(5);

impl Control {
    fn is_exclusive(&self) -> bool {
        self.config.mode == OpenMode::Exclusive
    }

    /// Gives a device that is ours alone back to the other programs.
    fn release(&mut self) {
        self.idle = None;
        if self.is_exclusive() && self.sink.is_some() {
            self.sink = None;
            self.sink_format = None;
            self.released = Some(Instant::now());
        }
    }

    /// The path of a song in the format it was made in and in the one it is carried in.
    fn path_of(&self, song: &SourceQuality, carried: &SourceQuality, mixed: bool) -> PathReport {
        let volume = self.config.volume;
        if let Some(sink) = self.sink.as_ref().filter(|sink| sink.caps().exclusive) {
            return crate::diagnostics::measured(song, carried, sink.as_ref(), volume);
        }
        let mut path = match self.device.as_ref() {
            Some(device) if self.is_exclusive() => {
                // Not ours, or not yet.
                let mut path = PathReport::empty();
                path.sink = Some(device.name.clone());
                path
            }
            Some(device) => plan(song, device, self.config.mode, volume, mixed),
            None => PathReport::empty(),
        };
        if let Some(sink) = self.sink.as_ref() {
            path.sink = Some(sink.describe());
            path.sink_format = Some(sink.format());
            path.caps = Some(sink.caps());
            if self.is_exclusive() {
                path.limitations = vec![Limitation::SharedMixer];
                path.limitations.extend(self.refusal);
            }
        }
        path.source = Some(*song);
        path
    }

    fn current_path(&self) -> Option<PathReport> {
        let deck = self.mixer.lock().heard().cloned()?;
        Some(self.path_of(&deck.origin, &deck.quality, false))
    }
}

fn control_loop(
    config: EngineConfig,
    rx: Receiver<Command>,
    events: Sender<Event>,
    volume: Arc<AtomicU32>,
    levels: Arc<Levels>,
) {
    // The sink applies the gain on the frames it hands over, so the mixer stays at
    // unity and no buffered audio keeps the old level.
    let mut mixer = Mixer::new(1.0);
    mixer.levels = levels;
    mixer.after = volume.clone();
    let mixer = Arc::new(Mutex::new(mixer));
    let mut ctl = Control {
        sink: None,
        sink_format: None,
        volume,
        transport: Transport::Idle,
        config,
        mixer,
        device: None,
        ended_reported: false,
        last_sink_error: None,
        next: None,
        mixing: None,
        resting: false,
        refusal: None,
        released: None,
        idle: None,
    };
    ctl.device = resolve_device(&ctl.config);

    loop {
        let received = rx.recv_timeout(TICK);
        wake(&mut ctl, received.as_ref().ok());
        match received {
            Err(RecvTimeoutError::Disconnected) => break,
            Err(RecvTimeoutError::Timeout) => {
                fall_asleep(&mut ctl, &events);
                begin_next(&mut ctl, &events);
                follow_mix(&mut ctl, &events);
                report_position(&mut ctl, &events);
                continue;
            }
            Ok(Command::Shutdown) => break,
            Ok(Command::SetVolume(v)) => {
                let v = v.clamp(0.0, 4.0);
                ctl.mixer.lock().volume = v.min(1.0) * 0.0 + 1.0;
                let before = std::mem::replace(&mut ctl.config.volume, v);
                // Only the maximum leaves the samples alone.
                if ctl.is_exclusive() && (before < 1.0) != (v < 1.0) {
                    if let Some(path) = ctl.current_path() {
                        let _ = events.send(Event::PathChanged(path));
                    }
                }
            }
            Ok(Command::SetTone(tone)) => ctl.mixer.lock().tone = tone,
            Ok(Command::SetEffect(effect)) => ctl.mixer.lock().effect = effect,
            Ok(Command::SetRules(rules)) => {
                let deck = ctl.mixer.lock().heard().cloned();
                if let Some(deck) = deck {
                    let mut voice = deck.voice.lock();
                    voice.rules.volume = rules.volume;
                    voice.rules.equalizer = rules.equalizer;
                }
            }
            Ok(Command::Rest(fade)) => {
                let mut m = ctl.mixer.lock();
                let rate = m.a.as_ref().map(|deck| deck.quality.sample_rate);
                if let Some(rate) = rate.filter(|_| ctl.transport == Transport::Playing) {
                    let frames = (fade.as_secs_f64() * f64::from(rate)) as u64;
                    m.begin_seek_fade_out(frames);
                    drop(m);
                    ctl.resting = true;
                }
            }
            Ok(Command::SetDebug(on)) => ctl.config.debug = on,
            Ok(Command::Reconfigure { mode, device }) => {
                ctl.sink = None;
                ctl.sink_format = None;
                ctl.idle = None;
                ctl.refusal = None;
                ctl.config.mode = mode;
                ctl.config.device = device.clone();
                ctl.device = resolve_device(&ctl.config);
                if ctl.is_exclusive() {
                    // Nothing is mixed on the way to a device that is ours alone.
                    ctl.next = None;
                    let mut m = ctl.mixer.lock();
                    m.settle();
                    m.b = None;
                    m.splice = None;
                    drop(m);
                    end_mix(&mut ctl, &events);
                }
                // Rebuild for whatever is loaded, so the change is audible at once.
                let deck = ctl.mixer.lock().a.clone();
                if let Some(deck) = deck {
                    let playing = ctl.transport == Transport::Playing;
                    if playing || !ctl.is_exclusive() {
                        ensure_sink(&mut ctl, &deck.quality, &events);
                    }
                    let quality = deck.origin;
                    let path = ctl.path_of(&quality, &deck.quality, false);
                    // A paused song stays silent on the new output too.
                    if playing {
                        if let Some(sink) = ctl.sink.as_mut() {
                            let _ = sink.start();
                        }
                    }
                    let _ = events.send(Event::Prepared {
                        label: deck.label.clone(),
                        quality,
                        path,
                    });
                }
            }
            Ok(Command::Play) => {
                if ctl.is_exclusive() && ctl.sink.is_none() {
                    let deck = ctl.mixer.lock().a.clone();
                    if let Some(deck) = deck {
                        ensure_sink(&mut ctl, &deck.quality, &events);
                        if ctl.sink.is_none() {
                            // The reason was already told.
                            continue;
                        }
                        let path = ctl.path_of(&deck.origin, &deck.quality, false);
                        let _ = events.send(Event::PathChanged(path));
                    }
                }
                if let Some(sink) = ctl.sink.as_mut() {
                    let _ = sink.start();
                }
                set_transport(&mut ctl, Transport::Playing, &events);
            }
            Ok(Command::Pause) => {
                if let Some(sink) = ctl.sink.as_mut() {
                    let _ = sink.stop();
                }
                ctl.release();
                set_transport(&mut ctl, Transport::Paused, &events);
            }
            Ok(Command::Stop) => {
                ctl.release();
                let sink = ctl.sink.take();
                drop(sink);
                ctl.sink_format = None;
                end_mix(&mut ctl, &events);
                let mut deck = ctl.mixer.lock().a.take();
                if let Some(d) = deck.as_mut() {
                    d.join();
                }
                ctl.mixer.lock().b = None;
                ctl.mixer.lock().fade = None;
                ctl.mixer.lock().splice = None;
                ctl.next = None;
                ctl.ended_reported = false;
                set_transport(&mut ctl, Transport::Idle, &events);
            }
            Ok(Command::LoadFile(path, autoplay, rules)) => match FileTrackSource::open(&path) {
                Ok(src) => {
                    let song = Ruled::over(Box::new(src), rules);
                    load_deck(song, &mut ctl, &events, autoplay, None)
                }
                Err(e) => {
                    let _ = events.send(Event::TrackFailed(e.to_string()));
                }
            },
            Ok(Command::LoadSource(source, autoplay)) => {
                load_deck(source, &mut ctl, &events, autoplay, None)
            }
            Ok(Command::ResumeFile(path, position, transport, rules)) => {
                match FileTrackSource::open(&path) {
                    Ok(src) => load_deck(
                        Ruled::over(Box::new(src), rules),
                        &mut ctl,
                        &events,
                        false,
                        Some((position, transport)),
                    ),
                    Err(e) => {
                        let _ = events.send(Event::TrackFailed(e.to_string()));
                    }
                }
            }
            Ok(Command::ResumeSource(source, position, transport)) => load_deck(
                source,
                &mut ctl,
                &events,
                false,
                Some((position, transport)),
            ),
            Ok(Command::Seek(to)) => seek(&mut ctl, to, &events),
            Ok(Command::Queue(path)) => match FileTrackSource::open(&path) {
                Ok(src) => {
                    let mut m = ctl.mixer.lock();
                    let capacity = buffer_capacity(&ctl.config);
                    let deck = Deck::start(Box::new(src), capacity);
                    if m.a.is_some() {
                        m.b = Some(deck);
                    } else {
                        m.a = Some(deck);
                    }
                    drop(m);
                    if ctl.transport != Transport::Playing {
                        set_transport(&mut ctl, Transport::Playing, &events);
                    }
                }
                Err(e) => {
                    let _ = events.send(Event::Error(e.to_string()));
                }
            },
            Ok(Command::QueueSource(source)) => {
                let mut m = ctl.mixer.lock();
                let capacity = buffer_capacity(&ctl.config);
                let deck = Deck::start(source, capacity);
                if m.a.is_some() {
                    m.b = Some(deck);
                } else {
                    m.a = Some(deck);
                }
            }
            // Songs follow one another without a passage: the end of the current one
            // begins the next.
            Ok(Command::QueueNext { .. } | Command::QueueBlend { .. } | Command::Crossfade(_))
                if ctl.is_exclusive() => {}
            Ok(Command::QueueNext { id, source, fade }) => {
                let mut m = ctl.mixer.lock();
                let current = m.a.as_ref().map(|deck| deck.quality);
                if let Some(current) = current.filter(|_| m.fade.is_none()) {
                    let quality = source.quality();
                    let source = crate::matched::matched(source, current);
                    let capacity = buffer_capacity(&ctl.config);
                    let deck = Deck::converted(source, quality, capacity);
                    deck.begin();
                    m.b = Some(deck);
                    drop(m);
                    ctl.next = Some(Next {
                        id,
                        quality,
                        fade,
                        mix: None,
                        current: None,
                    });
                }
            }
            Ok(Command::QueueBlend { id, blend }) => {
                let mut m = ctl.mixer.lock();
                let current = m.a.clone().filter(|_| m.fade.is_none());
                if let Some(current) = current {
                    let at = current.frame_of(blend.mix.leaves);
                    if at > current.popped.load(Ordering::Relaxed) {
                        let path = blend.path();
                        let source = crate::matched::matched(blend.source, current.quality);
                        let capacity = buffer_capacity(&ctl.config);
                        let deck = Deck::converted(source, blend.quality, capacity);
                        *deck.path.lock() = Some(path);
                        // It begins with the sound of the song it comes out of.
                        {
                            let mut voice = deck.voice.lock();
                            let own = Voice::new(voice.rules, blend.loudness);
                            *voice = own.coming_from(&current.voice.lock(), blend.mix.length);
                        }
                        m.b = Some(deck);
                        m.splice = Some(at);
                        drop(m);
                        ctl.next = Some(Next {
                            id,
                            quality: blend.quality,
                            fade: Duration::ZERO,
                            mix: Some(blend.mix),
                            current: Some(current),
                        });
                    }
                }
            }
            Ok(Command::DropNext) => {
                follow_mix(&mut ctl, &events);
                if ctl.next.take().is_some() {
                    let mut m = ctl.mixer.lock();
                    m.b = None;
                    m.splice = None;
                } else if let Some(at) = go_back(&mut ctl) {
                    let mut m = ctl.mixer.lock();
                    if let Some(deck) = m.a.clone() {
                        deck.jump(at);
                        let rate = u64::from(deck.quality.sample_rate);
                        m.begin_seek_fade_in((rate * SEEK_FADE_MS / 1000).max(1));
                    }
                    drop(m);
                    end_mix(&mut ctl, &events);
                }
            }
            Ok(Command::Crossfade(millis)) => {
                let mut m = ctl.mixer.lock();
                let rate =
                    m.a.as_ref()
                        .map(|d| d.quality.sample_rate)
                        .unwrap_or(48_000);
                if m.b.is_some() && m.a.is_some() {
                    let frames = (millis as f64 / 1000.0 * f64::from(rate)) as u64;
                    m.fade = Some(Fade {
                        total_frames: frames.max(1),
                        done: 0,
                        same: false,
                    });
                }
            }
        }
    }

    if let Some(sink) = ctl.sink.as_mut() {
        let _ = sink.stop();
    }
}

/// Moves the current song to `to`. A mix that is still to come after that point
/// stays where it is.
fn seek(ctl: &mut Control, to: Duration, events: &Sender<Event>) {
    // Until the next song takes over, the point asked for is one of the song
    // that is ending.
    follow_mix(ctl, events);
    go_back(ctl);
    let mix = ctl.next.as_ref().and_then(|next| next.mix);
    let mix = mix.filter(|mix| to.as_secs_f64() < mix.leaves);
    let deck = {
        let mut m = ctl.mixer.lock();
        if m.splice.take().is_some() && mix.is_none() {
            ctl.next = None;
            m.b = None;
        }
        // The point asked for is one of the song just begun.
        m.settle();
        m.a.clone()
    };
    if let Some(deck) = deck {
        let source_rate = deck.quality.sample_rate.max(1);
        let fade_frames = (u64::from(source_rate) * SEEK_FADE_MS / 1000).max(1);
        if let Some(sink) = ctl
            .sink
            .as_ref()
            .filter(|_| ctl.transport == Transport::Playing)
        {
            ctl.mixer.lock().begin_seek_fade_out(fade_frames);
            let sink_rate = sink.format().sample_rate.max(1);
            let callback_ms = u64::from(ctl.config.buffer_frames) * 1000 / u64::from(sink_rate);
            // Some systems ask for sound at intervals of their own.
            let callback_ms = callback_ms.max(25);
            let deadline =
                Instant::now() + Duration::from_millis(SEEK_FADE_MS + callback_ms * 2 + 10);
            while !ctl.mixer.lock().seek_faded_out() {
                if Instant::now() >= deadline {
                    break;
                }
                std::thread::sleep(Duration::from_millis(1));
            }
        }
        // Drop what is queued and move the cursor now, so the position and the
        // audio agree immediately instead of after the ring drains.
        deck.jump(to);
        let mut m = ctl.mixer.lock();
        // A song that came in with a mix counts its frames in another way from
        // here on.
        m.splice = mix.map(|mix| deck.frame_of(mix.leaves));
        m.begin_seek_fade_in(fade_frames);
    }
    end_mix(ctl, events);
}

/// Follows a mix from its beginning to its end, telling when the next song
/// becomes the one people are listening to.
fn follow_mix(ctl: &mut Control, events: &Sender<Event>) {
    if let Some(mix) = ctl.next.as_ref().and_then(|next| next.mix) {
        let begun = {
            let m = ctl.mixer.lock();
            // The packer took the place of the splice, so the mix is heard.
            let new = m.b.clone().filter(|_| m.fade.is_some()).or(m.a.clone());
            new.filter(|_| m.splice.is_none())
        };
        let Some(new) = begun else {
            return;
        };
        let Some((next, old)) = ctl.next.take().and_then(|mut next| {
            let old = next.current.take()?;
            Some((next, old))
        }) else {
            return;
        };
        ctl.mixing = Some(Mixing {
            id: next.id,
            quality: next.quality,
            mix,
            old,
            new,
            handed: false,
        });
        let _ = events.send(Event::Mixing(Some(Duration::ZERO)));
    }
    let Some(mixing) = ctl.mixing.as_mut() else {
        return;
    };
    let heard = mixing.heard();
    if !mixing.handed && heard >= mixing.mix.swap {
        mixing.handed = true;
        mixing.old.finished.store(true, Ordering::Release);
        let (id, quality) = (mixing.id.clone(), mixing.quality);
        announce(ctl, id, quality, events);
    }
    let over = ctl
        .mixing
        .as_ref()
        .is_some_and(|mixing| heard >= mixing.mix.length);
    if over {
        end_mix(ctl, events);
    }
}

fn end_mix(ctl: &mut Control, events: &Sender<Event>) {
    if let Some(mixing) = ctl.mixing.take() {
        if mixing.handed {
            mixing.old.finished.store(true, Ordering::Release);
        }
        let _ = events.send(Event::Mixing(None));
    }
}

/// During the first part of a mix, puts back the song that was ending. Returns
/// its point; the caller moves it there or elsewhere, since its sound is still
/// that of the moment in which the mix began.
fn go_back(ctl: &mut Control) -> Option<Duration> {
    let mixing = ctl.mixing.as_ref().filter(|mixing| !mixing.handed)?;
    let at = mixing.mix.goes_on(mixing.heard());
    let mut m = ctl.mixer.lock();
    m.fade = None;
    m.b = None;
    m.a = Some(mixing.old.clone());
    mixing.new.finished.store(true, Ordering::Release);
    Some(Duration::from_secs_f64(at.max(0.0)))
}

impl Mixing {
    /// Seconds of the mix that have been heard.
    fn heard(&self) -> f64 {
        let rate = f64::from(self.new.quality.sample_rate.max(1));
        self.new.consumed.load(Ordering::Relaxed) as f64 / rate
    }
}

/// Starts the prepared song once the current one is near enough to its end.
fn begin_next(ctl: &mut Control, events: &Sender<Event>) {
    if ctl.transport != Transport::Playing {
        return;
    }
    let Some(next) = ctl.next.as_ref().filter(|next| next.mix.is_none()) else {
        return;
    };
    let quality = {
        let mut m = ctl.mixer.lock();
        let (Some(a), Some(b)) = (m.a.clone(), m.b.clone()) else {
            return;
        };
        if b.is_over() {
            // It cannot be heard. The current song ends by itself, and the
            // attempt to play this one tells what is wrong.
            m.b = None;
            drop(m);
            ctl.next = None;
            return;
        }
        let rate = f64::from(a.quality.sample_rate);
        let fade = (next.fade.as_secs_f64() * rate) as u64;
        let left = match a.total_frames() {
            _ if a.is_over() => 0,
            Some(total) => total.saturating_sub(a.position_frames()),
            None => return,
        };
        if left > fade || (left > 0 && b.buffered_frames() == 0) {
            return;
        }
        m.fade = Some(Fade {
            total_frames: left.max(1),
            done: 0,
            same: false,
        });
        next.quality
    };
    if let Some(next) = ctl.next.take() {
        announce(ctl, next.id, quality, events);
    }
}

/// Tells that the song `id` is the current one from now on.
fn announce(ctl: &Control, id: String, quality: SourceQuality, events: &Sender<Event>) {
    let path = ctl.path_of(&quality, &quality, true);
    let label = id.clone();
    let _ = events.send(Event::NextStarted { id });
    let _ = events.send(Event::Prepared {
        label,
        quality,
        path,
    });
}

fn report_position(ctl: &mut Control, events: &Sender<Event>) {
    let error = ctl.sink.as_ref().and_then(|sink| sink.last_error());
    if error.is_some() && error != ctl.last_sink_error {
        let _ = events.send(Event::OutputFailed(error.clone().unwrap_or_default()));
        ctl.last_sink_error = error;
    }
    let over = ctl.mixer.lock().heard().is_none_or(|deck| deck.is_over());
    if !over {
        ctl.idle = None;
    } else if ctl.is_exclusive() && ctl.sink.is_some() {
        // Nothing followed the last song: the other programs may have the device.
        let since = *ctl.idle.get_or_insert_with(Instant::now);
        if since.elapsed() > KEPT {
            ctl.release();
        }
    }
    let m = ctl.mixer.lock();
    let Some(deck) = m.heard() else { return };
    if let Some(mixing) = ctl.mixing.as_ref() {
        let heard = Duration::from_secs_f64(mixing.heard());
        let _ = events.send(Event::Mixing(Some(heard)));
    }
    // The song that is ending is still the current one.
    if let Some(mixing) = ctl.mixing.as_ref().filter(|mixing| !mixing.handed) {
        let rate = u64::from(mixing.old.quality.sample_rate).max(1);
        let place = (mixing.mix.leaving.at(mixing.heard()) * 1000.0) as u64;
        let duration_ms = mixing.old.total_frames().map(|f| f * 1000 / rate);
        let _ = events.send(Event::Position {
            // A song held on a few beats may stay longer than it lasts.
            position_ms: duration_ms.map_or(place, |duration| place.min(duration)),
            duration_ms,
        });
        return;
    }
    if deck.finished.load(Ordering::Acquire)
        && deck.buffered_frames() == 0
        && !deck.reported.swap(true, Ordering::AcqRel)
    {
        let _ = events.send(match deck.failure.lock().clone() {
            Some(reason) => Event::TrackFailed(reason),
            None => Event::TrackEnded,
        });
    }
    let rate = u64::from(deck.quality.sample_rate);
    let position_ms = deck.position_frames() * 1000 / rate.max(1);
    let duration_ms = deck.total_frames().map(|f| f * 1000 / rate.max(1));
    let _ = events.send(Event::Position {
        position_ms,
        duration_ms,
    });
    if ctl.config.debug {
        let _ = events.send(Event::Stats {
            quality: deck.origin,
            sink_format: ctl.sink.as_ref().map(|sink| sink.format()),
            bit_perfect: ctl
                .path_of(&deck.origin, &deck.quality, false)
                .is_bit_perfect(),
            ring_bytes: deck.ring.len() as u64,
            consumed_frames: deck.consumed.load(Ordering::Relaxed),
            underruns: ctl.sink.as_ref().map(|s| s.underruns()).unwrap_or(0),
            frames_written: ctl.sink.as_ref().map(|s| s.frames_written()).unwrap_or(0),
            volume: f32::from_bits(ctl.volume.load(Ordering::Relaxed)),
        });
    }
}

fn buffer_capacity(config: &EngineConfig) -> usize {
    usize::try_from(config.buffer_frames).unwrap_or(2048) * 64
}

/// Whatever is asked while the sound fades out brings it back.
fn wake(ctl: &mut Control, command: Option<&Command>) {
    let silent = matches!(
        command,
        None | Some(
            Command::SetVolume(_)
                | Command::SetTone(_)
                | Command::SetEffect(_)
                | Command::SetRules(_)
                | Command::SetDebug(_)
                | Command::QueueNext { .. }
                | Command::QueueBlend { .. }
                | Command::DropNext
        )
    );
    if ctl.resting && !silent {
        ctl.resting = false;
        bring_back(&mut ctl.mixer.lock());
    }
}

fn bring_back(mixer: &mut Mixer) {
    let rate = mixer
        .a
        .as_ref()
        .map_or(48_000, |deck| deck.quality.sample_rate);
    mixer.begin_seek_fade_in((u64::from(rate) * SEEK_FADE_MS / 1000).max(1));
}

/// Pauses once the sound has faded out.
fn fall_asleep(ctl: &mut Control, events: &Sender<Event>) {
    if !ctl.resting || !ctl.mixer.lock().seek_faded_out() {
        return;
    }
    ctl.resting = false;
    if let Some(sink) = ctl.sink.as_mut() {
        let _ = sink.stop();
    }
    ctl.release();
    bring_back(&mut ctl.mixer.lock());
    set_transport(ctl, Transport::Paused, events);
}

/// The format songs are played in when the system mixes them with the other
/// sounds: the one of the device, where they would end up anyway. The songs that
/// follow in a passage are converted to the format of the one before, so it must
/// not depend on that: after an AAC song a Hi-Res one would lose what makes it so.
fn carrier(ctl: &Control, quality: &SourceQuality) -> Option<SourceQuality> {
    if ctl.config.mode != OpenMode::Shared || quality.channels.count() > 2 {
        return None;
    }
    let device = ctl.device.as_ref()?;
    let own = |format: &DeviceFormat| format.sample_rate == quality.sample_rate;
    let rate = if device.formats.iter().any(own) {
        quality.sample_rate
    } else {
        device.best_format()?.sample_rate
    };
    Some(SourceQuality::new(
        quality.codec,
        am_core::SampleKind::S24,
        rate,
        am_core::ChannelLayout::Stereo,
    ))
}

fn load_deck(
    source: Box<dyn TrackSource>,
    ctl: &mut Control,
    events: &Sender<Event>,
    autoplay: bool,
    resume: Option<(Duration, Transport)>,
) {
    let quality = source.quality();
    let source = match carrier(ctl, &quality) {
        Some(format) => crate::matched::matched(source, format),
        None => source,
    };
    let carried = source.quality();
    // A device that is ours alone is taken when there is something to play, not while
    // a paused song is put back at startup.
    let plays = autoplay || matches!(resume, Some((_, Transport::Playing)));
    if plays || !ctl.is_exclusive() {
        // Re-open the sink for this source's format, so a matching one can be exact.
        ensure_sink(ctl, &carried, events);
    } else {
        ctl.release();
    }
    let path = ctl.path_of(&quality, &carried, false);

    let deck = Deck::converted(source, quality, buffer_capacity(&ctl.config));
    ctl.next = None;
    if let Some(mixing) = ctl.mixing.as_ref() {
        mixing.old.finished.store(true, Ordering::Release);
    }
    end_mix(ctl, events);
    let label = deck.label.clone();
    {
        let mut m = ctl.mixer.lock();
        if let Some(old) = m.a.take() {
            old.join();
        }
        m.b = None;
        m.fade = None;
        m.splice = None;
        m.a = Some(deck);
    }
    ctl.ended_reported = false;
    let deck = ctl.mixer.lock().a.clone();
    match (resume, deck) {
        (Some((to, _)), Some(deck)) => deck.jump(to),
        (None, Some(deck)) => deck.begin(),
        _ => {}
    }
    if autoplay {
        if let Some(sink) = ctl.sink.as_mut() {
            let _ = sink.start();
        }
        set_transport(ctl, Transport::Playing, events);
    }
    let _ = events.send(Event::Prepared {
        label,
        quality,
        path,
    });
    if let Some((_, transport)) = resume {
        // The sink may belong to the previous deck. Stop it before restoring
        // the requested transport, then report the exact seek confirmation.
        if let Some(sink) = ctl.sink.as_mut() {
            let _ = sink.stop();
        }
        match transport {
            Transport::Playing => {
                if let Some(sink) = ctl.sink.as_mut() {
                    let _ = sink.start();
                }
                set_transport(ctl, Transport::Playing, events);
            }
            Transport::Paused => set_transport(ctl, Transport::Paused, events),
            Transport::Ended => set_transport(ctl, Transport::Ended, events),
            Transport::Idle => set_transport(ctl, Transport::Idle, events),
        }
        let (position_ms, duration_ms) = ctl
            .mixer
            .lock()
            .a
            .as_ref()
            .map(|deck| {
                let rate = u64::from(deck.quality.sample_rate).max(1);
                (
                    deck.position_frames() * 1000 / rate,
                    deck.total_frames().map(|frames| frames * 1000 / rate),
                )
            })
            .unwrap_or((0, None));
        let _ = events.send(Event::SeekCompleted {
            position_ms,
            duration_ms,
        });
    }
}

fn set_transport(ctl: &mut Control, next: Transport, events: &Sender<Event>) {
    if ctl.transport != next {
        ctl.transport = next;
        let _ = events.send(Event::TransportChanged(next));
    }
}

/// (Re)opens the sink when its format differs from `quality`.
fn ensure_sink(ctl: &mut Control, quality: &SourceQuality, events: &Sender<Event>) {
    let wanted = format_of(quality);
    let sink = ctl.sink.as_ref();
    let works = sink.is_some_and(|sink| sink.last_error().is_none());
    if works && ctl.sink_format == Some(wanted) {
        return;
    }
    let had = ctl.sink.take().is_some();
    ctl.sink_format = None;
    ctl.last_sink_error = None;
    ctl.idle = None;

    let request = OpenRequest {
        mode: ctl.config.mode,
        // Always the mode-specific key, even when config stored a device name.
        device: ctl.device.as_ref().map(|d| d.key.clone()),
        format: wanted,
        buffer_frames: ctl.config.buffer_frames,
        fallback: ctl.device.as_ref().and_then(|d| d.best_format()),
        volume: ctl.volume.clone(),
        samples: MIXED,
    };
    if !ctl.is_exclusive() {
        match open_mixed(ctl, &request) {
            Ok(sink) => {
                ctl.sink = Some(sink);
                ctl.sink_format = Some(wanted);
            }
            Err(e) => {
                let _ = events.send(Event::OutputFailed(e.to_string()));
            }
        }
        return;
    }

    let settled = ctl.released.is_none_or(|at| at.elapsed() > SETTLING);
    if !had && settled {
        // The output of the system may have changed since the last song.
        ctl.device = resolve_device(&ctl.config).or(ctl.device.take());
    }
    let direct = OpenRequest {
        device: ctl.device.as_ref().map(|d| d.key.clone()),
        samples: wanted.sample_kind,
        ..request.clone()
    };
    let packer = Box::new(DirectPacker::new(ctl.mixer.clone(), wanted));
    let error = match am_output::open(&direct, packer) {
        Ok(sink) => {
            ctl.refusal = None;
            ctl.sink = Some(sink);
            ctl.sink_format = Some(wanted);
            return;
        }
        Err(error) => error,
    };
    use am_output::OutputError;
    let refusal = match &error {
        OutputError::DeviceBusy => Limitation::DeviceBusy,
        OutputError::FormatRejected(_) => Limitation::FormatUnsupported,
        OutputError::ExclusiveForbidden => Limitation::ExclusiveForbidden,
        OutputError::NoExclusiveBackend => Limitation::NoExclusiveBackend,
        _ => Limitation::NotExclusive,
    };
    if ctl.config.allow_fallback {
        // The song is heard all the same, through the mixer. The keys of the devices
        // are others there.
        let devices = am_output::enumerate_for(OpenMode::Shared).unwrap_or_default();
        let same = ctl.device.as_ref().filter(|_| ctl.config.device.is_some());
        let same = same.and_then(|device| {
            let named = am_output::chosen(&devices, &device.name);
            named.or_else(|| am_output::chosen(&devices, &device.key))
        });
        let shared = OpenRequest {
            mode: OpenMode::Shared,
            device: same.map(|device| device.key.clone()),
            ..request
        };
        match open_mixed(ctl, &shared) {
            Ok(sink) => {
                tracing::warn!(%error, "exclusive access denied, using the system mixer");
                // Told once, not at every song.
                if ctl.refusal.replace(refusal) != Some(refusal) {
                    let text = "Not bit-perfect for now: the reason is in Settings, Audio Output.";
                    let _ = events.send(Event::Warning(text.into()));
                }
                ctl.sink = Some(sink);
                ctl.sink_format = Some(wanted);
                return;
            }
            Err(also) => tracing::warn!(%also, "the system mixer refused too"),
        }
    }
    let _ = events.send(Event::OutputFailed(error.to_string()));
}

/// Opens a sink that receives what comes out of the mixer.
fn open_mixed(
    ctl: &Control,
    request: &OpenRequest,
) -> std::result::Result<Box<dyn AudioSink>, am_output::OutputError> {
    let (packer, sink_format) = MixerPacker::new(ctl.mixer.clone(), request.format);
    let sink = am_output::open(request, Box::new(packer))?;
    // The shared backend may have fallen back to the device mix format.
    *sink_format.lock() = sink.format();
    Ok(sink)
}

/// Resolves the configured device, or the default one.
fn resolve_device(config: &EngineConfig) -> Option<DeviceInfo> {
    let devices = am_output::enumerate_for(config.mode).unwrap_or_default();
    match &config.device {
        Some(key) => am_output::chosen(&devices, key).cloned(),
        None => devices.into_iter().find(|d| d.is_default),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use am_core::{ChannelLayout, Codec, SampleKind};

    /// Source that yields a fixed byte pattern.
    struct PatternSource {
        bytes: Vec<u8>,
        sent: bool,
        quality: SourceQuality,
    }

    impl PatternSource {
        fn new(bytes: Vec<u8>) -> Self {
            Self {
                bytes,
                sent: false,
                quality: SourceQuality::new(
                    Codec::Pcm,
                    SampleKind::S16,
                    44_100,
                    ChannelLayout::Stereo,
                ),
            }
        }

        fn with_rate(mut self, sample_rate: u32) -> Self {
            self.quality.sample_rate = sample_rate;
            self
        }
    }

    impl TrackSource for PatternSource {
        fn describe(&self) -> String {
            "pattern".into()
        }

        fn quality(&self) -> SourceQuality {
            self.quality
        }

        fn duration(&self) -> Option<Duration> {
            None
        }

        fn read(&mut self, out: &mut [u8]) -> Result<usize> {
            if self.sent {
                return Ok(0);
            }
            self.sent = true;
            let n = out.len().min(self.bytes.len());
            out[..n].copy_from_slice(&self.bytes[..n]);
            Ok(n)
        }

        fn seek(&mut self, _to: Duration) -> Result<()> {
            self.sent = false;
            Ok(())
        }

        fn is_exhausted(&self) -> bool {
            self.sent
        }
    }

    /// What the mixer gives out, as whole numbers of 16 bits.
    fn shorts(out: &[u8]) -> Vec<i16> {
        out.chunks_exact(4)
            .map(|b| f32::from_le_bytes([b[0], b[1], b[2], b[3]]))
            .map(|x| (x * 32_768.0).round() as i16)
            .collect()
    }

    fn wait_for_fill(deck: &Arc<Deck>, bytes: usize) {
        let deadline = std::time::Instant::now() + Duration::from_secs(2);
        while deck.ring.len() < bytes && std::time::Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(2));
        }
        assert!(deck.ring.len() >= bytes, "decoder did not fill the ring");
    }

    /// An underrun can leave half a frame in the ring. Taking it would drop those
    /// bytes and shift every later sample, which plays as loud hiss.
    #[test]
    fn a_partial_frame_stays_queued_until_it_is_whole() {
        let mut source = PatternSource::new(Vec::new());
        source.quality.sample_kind = SampleKind::S24;
        let deck = Deck::start(Box::new(source), 8192);
        deck.join();

        let data: Vec<u8> = (1..=12u8).collect(); // two 6-byte frames
        let mut mixer = Mixer::new(1.0);
        mixer.a = Some(deck.clone());

        let mut out = vec![0u8; 16];
        let whole = |out: &[u8]| -> Vec<u8> {
            let samples = out[..8].chunks_exact(4).flat_map(|b| {
                let value = f32::from_le_bytes([b[0], b[1], b[2], b[3]]);
                am_output::fmt::encode_f32(value, SampleKind::S24).0[..3].to_vec()
            });
            samples.collect()
        };
        deck.ring.push(&data[..8]);
        assert_eq!(mixer.pull(&mut out, 2), 1);
        assert_eq!(whole(&out), data[..6]);

        deck.ring.push(&data[8..]);
        assert_eq!(mixer.pull(&mut out, 2), 1);
        assert_eq!(whole(&out), data[6..]);
    }

    #[test]
    fn unity_volume_path_is_sample_exact() {
        // 16 stereo frames of 16-bit audio: a recognisable ramp.
        let data: Vec<u8> = (0..64u8).collect();
        let deck = Deck::start(Box::new(PatternSource::new(data.clone())), 8192);
        wait_for_fill(&deck, data.len());

        let mut mixer = Mixer::new(1.0);
        mixer.a = Some(deck);
        let mut out = vec![0u8; data.len() * 2];
        let frames = mixer.pull(&mut out, 16);

        assert_eq!(frames, 16);
        let out: Vec<u8> = shorts(&out).iter().flat_map(|x| x.to_le_bytes()).collect();
        assert_eq!(out, data, "the pure path must not touch a single sample");
    }

    #[test]
    fn seek_fade_mutes_then_ramps_the_new_audio() {
        let mut data = Vec::new();
        for _ in 0..4 {
            data.extend_from_slice(&4000i16.to_le_bytes());
            data.extend_from_slice(&0i16.to_le_bytes());
        }
        let deck = Deck::start(Box::new(PatternSource::new(data)), 8192);
        wait_for_fill(&deck, 16);

        let mut mixer = Mixer::new(1.0);
        mixer.a = Some(deck);
        let mut out = vec![0u8; 2 * 8];
        let left = |bytes: &[u8]| shorts(bytes)[0];

        mixer.begin_seek_fade_out(2);
        assert_eq!(mixer.pull(&mut out, 2), 2);
        assert_eq!(left(&out[0..4]), 4000);
        assert_eq!(left(&out[8..12]), 2000);
        assert!(mixer.seek_faded_out());

        mixer.begin_seek_fade_in(2);
        assert_eq!(mixer.pull(&mut out, 2), 2);
        assert_eq!(left(&out[0..4]), 0);
        assert_eq!(left(&out[8..12]), 2000);
    }

    #[test]
    fn volume_below_unity_changes_samples() {
        let data: Vec<u8> = vec![0x40, 0x00, 0x40, 0x00, 0x40, 0x00, 0x40, 0x00];
        let deck = Deck::start(Box::new(PatternSource::new(data.clone())), 8192);
        wait_for_fill(&deck, data.len());

        let mut mixer = Mixer::new(0.5);
        mixer.a = Some(deck);
        let mut out = vec![0u8; data.len() * 2];
        // Two frames of stereo 16-bit audio.
        mixer.pull(&mut out, 2);

        assert_eq!(shorts(&out), [0x20; 4]);
    }

    #[test]
    fn crossfade_sums_both_decks() {
        let left: Vec<u8> = vec![0xE8, 0x03, 0xE8, 0x03]; // 1000, 1000
        let right: Vec<u8> = vec![0xD0, 0x07, 0xD0, 0x07]; // 2000, 2000
        let a = Deck::start(Box::new(PatternSource::new(left)), 8192);
        let b = Deck::start(Box::new(PatternSource::new(right)), 8192);
        wait_for_fill(&a, 4);
        wait_for_fill(&b, 4);

        let mut mixer = Mixer::new(1.0);
        mixer.a = Some(a);
        mixer.b = Some(b);
        // A single-frame fade so the mix point is deterministic.
        // Halfway through a two-frame fade = the equal-power midpoint.
        mixer.fade = Some(Fade {
            total_frames: 2,
            done: 1,
            same: false,
        });
        let mut out = vec![0u8; 8];
        let frames = mixer.pull_mixed(&mut out, 1);

        assert_eq!(frames, 1);
        let value = shorts(&out)[0];
        // Equal-power midpoint of 1000 and 2000 is about 2121.
        assert!((value as i32 - 2121).abs() < 40, "mixed {value}");
    }

    fn control(a: Arc<Deck>, b: Arc<Deck>, fade: Duration) -> Control {
        let mut mixer = Mixer::new(1.0);
        let quality = b.quality;
        mixer.a = Some(a);
        mixer.b = Some(b);
        Control {
            sink: None,
            sink_format: None,
            volume: Arc::new(AtomicU32::new(1.0f32.to_bits())),
            transport: Transport::Playing,
            config: EngineConfig::default(),
            mixer: Arc::new(Mutex::new(mixer)),
            device: None,
            ended_reported: false,
            last_sink_error: None,
            mixing: None,
            resting: false,
            refusal: None,
            released: None,
            idle: None,
            next: Some(Next {
                id: "2".into(),
                quality,
                fade,
                mix: None,
                current: None,
            }),
        }
    }

    /// A deck of one second at a steady level, that says how long it is.
    fn second(level: i16) -> Arc<Deck> {
        let bytes = [level.to_le_bytes(), level.to_le_bytes()].concat();
        let source = PatternSource::new(bytes.repeat(48_000));
        let rate = source.quality.sample_rate;
        let deck = Deck::start(Box::new(source), 1 << 19);
        wait_for_fill(&deck, 48_000 * 4);
        let mut deck = Arc::into_inner(deck).map(Arc::new).expect("only one");
        let length = Duration::from_secs_f64(48_000.0 / f64::from(rate));
        Arc::get_mut(&mut deck).expect("only one").duration = Some(length);
        deck
    }

    /// The whole road of a song to a device that is ours alone, which here writes what
    /// it receives to a file. Everything that changes the sound is on.
    #[cfg(target_os = "linux")]
    #[test]
    fn a_device_of_ours_receives_the_bits_of_the_song() {
        let mut seed = 7u32;
        let mut noise = |bytes: usize| -> Vec<u8> {
            let next = |_| {
                seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                // Never zero, to tell the song from the silence around it.
                (seed >> 24) as u8 | 1
            };
            (0..bytes).map(next).collect()
        };
        for (kind, rate) in [(SampleKind::S16, 44_100), (SampleKind::S24, 192_000)] {
            let folder = tempfile::tempdir().expect("folder");
            let file = folder.path().join("heard.raw");
            let song = noise(6 * 20_000);
            let mut source = PatternSource::new(song.clone()).with_rate(rate);
            source.quality.sample_kind = kind;
            let quality = source.quality;
            let deck = Deck::start(Box::new(source), 8192);
            wait_for_fill(&deck, song.len());

            let mut ctl = control(deck.clone(), second(1), Duration::ZERO);
            ctl.next = None;
            ctl.config.mode = OpenMode::Exclusive;
            let key = format!("file:FILE={},FORMAT=raw", file.display());
            ctl.config.device = Some(key.clone());
            ctl.device = Some(DeviceInfo {
                key: key.clone(),
                name: key,
                is_default: true,
                formats: Vec::new(),
                max_channels: 2,
                exclusive_capable: true,
                open_modes: vec![OpenMode::Exclusive],
            });
            {
                let mut mixer = ctl.mixer.lock();
                mixer.b = None;
                mixer.tone.preamp = 6.0;
                mixer.tone.equalizer = Some(crate::tone::Curve::Bands([6.0; 10]));
                mixer.effect = Effect::new(1.5, 0.5);
            }
            let (events, seen) = std::sync::mpsc::channel();
            ensure_sink(&mut ctl, &quality, &events);
            assert!(seen.try_recv().is_err(), "the device was refused");
            let path = ctl.current_path().expect("path");
            assert!(path.is_bit_perfect(), "{}", path.summary());
            assert_eq!(path.sink_format, Some(format_of(&quality)));
            ctl.sink.as_mut().expect("sink").start().expect("start");
            let limit = Instant::now() + Duration::from_secs(5);
            while !deck.is_over() && Instant::now() < limit {
                std::thread::sleep(Duration::from_millis(5));
            }
            // A lower volume is said, and so is the return to the maximum.
            ctl.config.volume = 0.5;
            let lowered = ctl.current_path().expect("path");
            assert_eq!(lowered.limitations, [Limitation::Volume]);
            ctl.release();
            assert!(ctl.sink.is_none());

            let heard = std::fs::read(&file).expect("heard");
            let begin = heard.iter().position(|byte| *byte != 0).expect("sound");
            assert!(heard[begin..].starts_with(&song), "{kind:?} was changed");
        }
    }

    /// A Hi-Res song after an AAC one, on a device of 192 kHz.
    #[test]
    fn the_format_of_the_output_does_not_depend_on_the_first_song() {
        let mut ctl = control(second(1), second(2), Duration::ZERO);
        ctl.config.mode = OpenMode::Shared;
        let formats = |rates: &[u32]| {
            let kinds = [SampleKind::S16, SampleKind::F32];
            let all = rates
                .iter()
                .flat_map(|rate| kinds.map(|kind| DeviceFormat::new(kind, *rate, 2)));
            all.collect::<Vec<_>>()
        };
        ctl.device = Some(DeviceInfo {
            key: "dac".into(),
            name: "dac".into(),
            is_default: true,
            max_channels: 2,
            formats: formats(&[192_000]),
            exclusive_capable: false,
            open_modes: vec![OpenMode::Shared],
        });
        let song =
            |rate| SourceQuality::new(Codec::Aac, SampleKind::S16, rate, ChannelLayout::Stereo);
        let format = |ctl: &Control, rate| {
            carrier(ctl, &song(rate)).map(|format| (format.sample_kind, format.sample_rate))
        };
        assert_eq!(format(&ctl, 44_100), Some((SampleKind::S24, 192_000)));
        assert_eq!(format(&ctl, 96_000), Some((SampleKind::S24, 192_000)));
        // Nothing is converted where the device takes the song as it is.
        if let Some(device) = ctl.device.as_mut() {
            device.formats = formats(&[44_100, 192_000]);
        }
        assert_eq!(format(&ctl, 44_100), Some((SampleKind::S24, 44_100)));
        ctl.config.mode = OpenMode::Exclusive;
        assert_eq!(format(&ctl, 44_100), None);
    }

    #[test]
    fn the_next_song_begins_over_the_end_of_the_current_one() {
        let (events, seen) = std::sync::mpsc::channel();
        let (a, b) = (second(1_000), second(2_000));
        let mut ctl = control(a, b.clone(), Duration::from_millis(250));
        let rate = f64::from(b.quality.sample_rate);
        let mixer = ctl.mixer.clone();
        let hear = |frames: usize| {
            let mut out = vec![0u8; frames * 8];
            let mut mixer = mixer.lock();
            let got = if mixer.fade.is_some() {
                mixer.pull_mixed(&mut out, frames)
            } else {
                mixer.pull(&mut out, frames)
            };
            assert_eq!(got, frames);
            shorts(&out)[frames * 2 - 2]
        };

        // Too early: the first song goes on alone.
        assert_eq!(hear(1_000), 1_000);
        begin_next(&mut ctl, &events);
        assert!(seen.try_recv().is_err());

        let fade = (0.25 * rate) as usize;
        hear(48_000 - 1_000 - fade + 10);
        begin_next(&mut ctl, &events);
        assert_eq!(seen.try_recv(), Ok(Event::NextStarted { id: "2".into() }));
        // The position is already that of the new song.
        assert_eq!(
            ctl.mixer.lock().heard().map(|deck| deck.position_frames()),
            Some(0)
        );
        // Both in the middle, only the new one at the end.
        assert!(hear(fade / 2) > 2_000);
        hear(fade);
        assert_eq!(hear(100), 2_000);
        let mixer = ctl.mixer.lock();
        assert!(mixer.fade.is_none() && mixer.b.is_none());
        assert!(mixer.a.as_ref().is_some_and(|deck| Arc::ptr_eq(deck, &b)));
    }

    /// A song of 1000s whose mix, of 2000s, begins half a second in and lasts
    /// 0.4 s; the next song comes in from its second 3.
    fn mixed() -> Control {
        let (a, b) = (second(1_000), second(2_000));
        let mix = Mix::simple(am_automix::Style::Fade, 0.5, 0.4, 3.0);
        *b.path.lock() = Some(mix.path);
        let mut ctl = control(a.clone(), b, Duration::ZERO);
        ctl.mixer.lock().splice = Some(a.frame_of(mix.leaves));
        let next = ctl.next.as_mut().expect("next");
        next.mix = Some(mix);
        next.current = Some(a);
        ctl
    }

    fn hear(ctl: &Control, frames: usize) -> Vec<i16> {
        let mut out = vec![0u8; frames * 8];
        assert_eq!(ctl.mixer.lock().hear(&mut out, frames), frames);
        shorts(&out).into_iter().step_by(2).collect()
    }

    fn position(events: &Receiver<Event>) -> u64 {
        let last = events.try_iter().last();
        let Some(Event::Position { position_ms, .. }) = last else {
            panic!("{last:?}");
        };
        position_ms
    }

    #[test]
    fn a_mix_takes_the_place_of_the_song_at_the_exact_frame() {
        let (events, seen) = std::sync::mpsc::channel();
        let mut ctl = mixed();
        let rate = second(1).quality.sample_rate as usize;
        let start = rate / 2;
        let heard = hear(&ctl, start + 1_000);
        assert!(heard[..start].iter().all(|x| *x == 1_000));
        assert!(heard[start + 5] < 1_100 && heard[start + 999] == 2_000);
        follow_mix(&mut ctl, &events);
        assert_eq!(seen.try_recv(), Ok(Event::Mixing(Some(Duration::ZERO))));

        // The song that is ending is the current one until the middle.
        report_position(&mut ctl, &events);
        let now = position(&seen);
        assert!((515..=530).contains(&now), "{now}");
        hear(&ctl, rate / 4);
        follow_mix(&mut ctl, &events);
        assert_eq!(seen.try_recv(), Ok(Event::NextStarted { id: "2".into() }));
        report_position(&mut ctl, &events);
        let now = position(&seen);
        assert!((3_265..=3_280).contains(&now), "{now}");
        hear(&ctl, rate / 5);
        follow_mix(&mut ctl, &events);
        assert_eq!(seen.try_recv(), Ok(Event::Mixing(None)));
        assert!(ctl.mixing.is_none());
    }

    #[test]
    fn during_the_first_part_of_a_mix_one_can_go_back() {
        let (events, _seen) = std::sync::mpsc::channel();
        let mut ctl = mixed();
        let old = ctl.mixer.lock().a.clone().expect("deck");
        hear(&ctl, old.quality.sample_rate as usize / 2 + 1_000);
        follow_mix(&mut ctl, &events);
        let at = go_back(&mut ctl).expect("still the first part");
        assert!((515..=530).contains(&at.as_millis()), "{at:?}");
        let mixer = ctl.mixer.lock();
        assert!(mixer.b.is_none() && mixer.fade.is_none());
        assert!(mixer.a.as_ref().is_some_and(|deck| Arc::ptr_eq(deck, &old)));
        assert!(!old.finished.load(Ordering::Acquire) || old.buffered_frames() > 0);
    }

    #[test]
    fn a_mix_still_to_come_survives_a_seek() {
        let (events, _seen) = std::sync::mpsc::channel();
        let mut ctl = mixed();
        let deck = ctl.mixer.lock().a.clone().expect("deck");
        let rate = u64::from(deck.quality.sample_rate);
        // The current song came in with a mix too, from its second 0.2.
        *deck.path.lock() = Some(Path::plain(0.2));
        ctl.mixer.lock().splice = Some(deck.frame_of(0.5));
        assert_eq!(ctl.mixer.lock().splice, Some(rate * 3 / 10));
        seek(&mut ctl, Duration::from_millis(100), &events);
        assert_eq!(ctl.mixer.lock().splice, Some(rate / 2));
        assert!(ctl.next.is_some() && ctl.mixer.lock().b.is_some());
        // Beyond its beginning, it is too late for it.
        seek(&mut ctl, Duration::from_millis(700), &events);
        let mixer = ctl.mixer.lock();
        assert!(ctl.next.is_none() && mixer.b.is_none() && mixer.splice.is_none());
    }

    #[test]
    fn a_song_that_cannot_be_heard_is_not_faded_in() {
        let (events, seen) = std::sync::mpsc::channel();
        let broken = Deck::start(Box::new(PatternSource::new(Vec::new())), 8192);
        broken.join();
        let a = second(1_000);
        let mut ctl = control(a, broken, Duration::from_secs(5));
        begin_next(&mut ctl, &events);
        assert!(seen.try_recv().is_err());
        assert!(ctl.next.is_none() && ctl.mixer.lock().b.is_none());
    }

    #[test]
    fn the_music_rests_and_wakes_up() {
        let (events, seen) = std::sync::mpsc::channel();
        let mut ctl = control(second(1_000), second(2_000), Duration::ZERO);
        ctl.mixer.lock().begin_seek_fade_out(1_000);
        ctl.resting = true;
        let heard = hear(&ctl, 500);
        assert!(heard[499] < 600, "{}", heard[499]);
        // The volume does not wake it, going on does.
        wake(&mut ctl, Some(&Command::SetVolume(0.5)));
        fall_asleep(&mut ctl, &events);
        assert!(ctl.resting && seen.try_recv().is_err());
        wake(&mut ctl, Some(&Command::Play));
        assert!(!ctl.resting);
        assert_eq!(hear(&ctl, 5_000)[4_999], 1_000);

        ctl.mixer.lock().begin_seek_fade_out(1_000);
        ctl.resting = true;
        assert_eq!(hear(&ctl, 1_500)[1_499], 0);
        fall_asleep(&mut ctl, &events);
        let paused = Event::TransportChanged(Transport::Paused);
        assert_eq!(seen.try_iter().last(), Some(paused));
        assert_eq!(ctl.transport, Transport::Paused);
    }

    #[test]
    fn a_song_begins_where_it_was_asked_to() {
        let bytes = vec![0u8; 44_100 * 4 * 3];
        let source = Ruled::over(
            Box::new(PatternSource::new(bytes)),
            Rules {
                start: Some(Duration::from_secs(1)),
                ..Rules::default()
            },
        );
        let deck = Deck::start(source, 1 << 16);
        deck.begin();
        assert_eq!(deck.position_frames(), 44_100);
    }

    #[test]
    fn seeking_clears_the_queue() {
        let data: Vec<u8> = (0..64u8).collect();
        let deck = Deck::start(Box::new(PatternSource::new(data)), 8192);
        wait_for_fill(&deck, 64);
        *deck.seek_request.lock() = Some(Duration::from_millis(10));
        let deadline = std::time::Instant::now() + Duration::from_secs(2);
        while deck.ring.len() > 8 && std::time::Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(2));
        }
        assert!(deck.ring.len() <= 64);
    }

    #[test]
    fn surround_folds_down_to_stereo_with_its_centre_and_surrounds() {
        use am_core::SampleKind;
        for kind in [SampleKind::F32, SampleKind::S16, SampleKind::S24] {
            for channels in 3..=8 {
                let play = |speaker: Option<usize>| {
                    let mut input = Vec::new();
                    for channel in 0..channels {
                        let level = if speaker.is_none_or(|s| s == channel) {
                            0.9
                        } else {
                            0.0
                        };
                        let (bytes, _) = am_output::fmt::encode_f32(level, kind);
                        input.extend_from_slice(&bytes[..kind.bytes()]);
                    }
                    let mut out = vec![0; 2 * kind.bytes()];
                    map_channels(&input, 1, kind, channels, 2, &mut out);
                    let side = |i: usize| {
                        am_output::fmt::to_f32(&out[i * kind.bytes()..][..kind.bytes()], kind)
                    };
                    (side(0), side(1))
                };
                let (left, right) = play(None);
                assert!((left - 0.9).abs() < 0.01 && (right - 0.9).abs() < 0.01);
                assert!(play(Some(0)).0 > 0.2 && play(Some(0)).1.abs() < 0.001);
                if channels != 4 {
                    let (left, right) = play(Some(2));
                    assert!(
                        left > 0.15 && (left - right).abs() < 0.001,
                        "centre of {channels}"
                    );
                }
                let (left, right) = play(Some(channels - 1));
                assert!(right > 0.15 && (channels == 3 || left.abs() < 0.001));
            }
        }
    }

    /// 48 kHz stereo source, 192 kHz sink: the bridge must keep channels and timing.
    #[test]
    fn bridge_keeps_rate_and_channels() {
        // 40 000 frames so the kernel has enough context.
        let mut data = Vec::with_capacity(40_000 * 4);
        for _ in 0..40_000 {
            data.extend_from_slice(&0x0011i16.to_le_bytes()); // left
            data.extend_from_slice(&0x0022i16.to_le_bytes()); // right
        }
        let deck = Deck::start(Box::new(PatternSource::new(data)), 1 << 18);
        wait_for_fill(&deck, 40_000 * 4);

        let mixer = Arc::new(Mutex::new(Mixer::new(1.0)));
        mixer.lock().a = Some(deck);
        let sink = am_output::DeviceFormat::new(am_core::SampleKind::S16, 192_000, 2);
        let (mut packer, _slot) = MixerPacker::new(mixer, sink);

        // Ask for 4000 device frames: at a 4x ratio that consumes ~1000 source frames.
        let mut out = vec![0u8; 4000 * 8];
        let produced = packer.fill(&mut out, 4000);

        assert!(produced >= 3900, "produced {produced} of 4000");
        let frames: Vec<(i16, i16)> = shorts(&out[..produced * 8])
            .chunks_exact(2)
            .map(|frame| (frame[0], frame[1]))
            .collect();
        let left_ok = frames
            .iter()
            .filter(|(l, _)| (*l - 0x11).abs() <= 2)
            .count();
        let right_ok = frames
            .iter()
            .filter(|(_, r)| (*r - 0x22).abs() <= 2)
            .count();
        assert!(
            left_ok > frames.len() / 2,
            "left channel lost: {left_ok}/{}",
            frames.len()
        );
        assert!(
            right_ok > frames.len() / 2,
            "right channel lost: {right_ok}/{}",
            frames.len()
        );
    }

    /// The whole way of a loud song with the bass raised by 12 dB.
    #[test]
    fn more_bass_is_heard_without_losing_the_rest() {
        use crate::tone::{Curve, BANDS};
        // Bass at 64 Hz and a voice at 2 kHz, together near the top.
        let wave = |i: usize, hertz: f64, height: f64| {
            (std::f64::consts::TAU * hertz * i as f64 / 44_100.0).sin() * height
        };
        let data: Vec<u8> = (0..48_000)
            .flat_map(|i| {
                let x = wave(i, 64.0, 0.45) + wave(i, 2_000.0, 0.45);
                let [low, high] = ((x * 32_767.0) as i16).to_le_bytes();
                [low, high, low, high]
            })
            .collect();
        // How much of each is there, and the highest point.
        let heard = |volume: f32, bass: f32| {
            let deck = Deck::start(Box::new(PatternSource::new(data.clone())), 1 << 19);
            wait_for_fill(&deck, data.len());
            let mut mixer = Mixer::new(1.0);
            mixer.a = Some(deck);
            mixer.after = Arc::new(AtomicU32::new(volume.to_bits()));
            let mut bands = [0.0; BANDS];
            bands[1] = bass;
            mixer.tone.equalizer = Some(Curve::Bands(bands));
            let format = am_output::DeviceFormat::new(SampleKind::S16, 44_100, 2);
            let (mut packer, _slot) = MixerPacker::new(Arc::new(Mutex::new(mixer)), format);
            let mut left = Vec::new();
            let mut out = vec![0u8; 441 * 8];
            for _ in 0..100 {
                assert_eq!(packer.fill(&mut out, 441), 441);
                left.extend(
                    out.chunks_exact(8)
                        .map(|b| f32::from_le_bytes([b[0], b[1], b[2], b[3]]) * volume),
                );
            }
            let part = &left[22_050..];
            let most = part.iter().fold(0f32, |most, x| most.max(x.abs()));
            let level = |hertz: f64| {
                let sum = |quarter: f64| -> f64 {
                    let turn =
                        |i: usize| std::f64::consts::TAU * (hertz * i as f64 / 44_100.0 + quarter);
                    let all = part.iter().enumerate();
                    all.map(|(i, x)| f64::from(*x) * turn(i).sin()).sum()
                };
                20.0 * sum(0.0).hypot(sum(0.25)).log10()
            };
            (level(64.0), level(2_000.0), most)
        };
        for volume in [1.0, 0.25] {
            let (before, after) = (heard(volume, 0.0), heard(volume, 12.0));
            let (bass, voice) = (after.0 - before.0, after.1 - before.1);
            println!(
                "volume {volume}: bass {bass:+.1} dB, voice {voice:+.1} dB, {}",
                after.2
            );
            assert!(after.2 <= 1.0, "{}", after.2);
            assert!((bass - voice - 12.0).abs() < 1.0, "{bass} {voice}");
            if volume < 1.0 {
                assert!(bass > 11.5 && voice > -0.5, "{bass} {voice}");
            } else {
                assert!(bass > 3.0, "{bass}");
            }
        }
    }

    /// A song turned faster and slower while it plays: the pitch follows, the
    /// time of the song too, and nothing breaks where it changes.
    #[test]
    fn the_speed_changes_the_pitch_and_the_time_of_the_song() {
        let data: Vec<u8> = (0..48_000)
            .flat_map(|i| {
                let x = (std::f64::consts::TAU * 440.0 * f64::from(i) / 44_100.0).sin() * 0.5;
                let [low, high] = ((x * 32_767.0) as i16).to_le_bytes();
                [low, high, low, high]
            })
            .collect();
        let deck = Deck::start(Box::new(PatternSource::new(data.clone())), 1 << 19);
        wait_for_fill(&deck, data.len());
        let mixer = Arc::new(Mutex::new(Mixer::new(1.0)));
        mixer.lock().a = Some(deck.clone());
        let format = am_output::DeviceFormat::new(SampleKind::S16, 44_100, 2);
        let (mut packer, _slot) = MixerPacker::new(mixer.clone(), format);
        let mut out = vec![0u8; 441 * 8];
        let mut last: Option<f32> = None;
        let mut widest = 0f32;
        for (speed, exact) in [(1.0, true), (1.25, false), (0.8, false), (1.0, false)] {
            mixer.lock().effect = Effect { speed, reverb: 0.0 };
            let mut left = Vec::new();
            let mut from = 0;
            for turn in 0..25 {
                // The first ones are where it bends.
                if turn == 15 {
                    (from, left) = (deck.consumed.load(Ordering::Relaxed), Vec::new());
                }
                assert_eq!(packer.fill(&mut out, 441), 441);
                let read = |b: &[u8]| f32::from_le_bytes([b[0], b[1], b[2], b[3]]);
                for sample in out.chunks_exact(8).map(read) {
                    widest = widest.max(last.map_or(0.0, |last| (sample - last).abs()));
                    last = Some(sample);
                    left.push(sample);
                }
            }
            assert_eq!(packer.bridge.is_none(), exact);
            let passed = deck.consumed.load(Ordering::Relaxed) - from;
            let expected = 4_410.0 * speed;
            assert!((passed as f32 - expected).abs() <= 2.0, "{speed}: {passed}");
            let rises = left.windows(2).filter(|w| w[0] <= 0.0 && w[1] > 0.0);
            let waves = rises.count() as f32;
            assert!((waves - 44.0 * speed).abs() <= 1.0, "{speed}: {waves}");
        }
        // 0.5 high at 440 Hz moves by 0.031 a sample, a quarter more when fast.
        assert!(widest < 0.045, "{widest}");

        // The next song, without effects, is heard as it is.
        let next = Deck::start(Box::new(PatternSource::new(data.clone())), 1 << 19);
        wait_for_fill(&next, data.len());
        mixer.lock().a = Some(next);
        packer.fill(&mut out, 441);
        assert!(packer.bridge.is_none());
    }

    #[test]
    fn bridge_rebuilds_when_the_source_rate_changes() {
        let data = vec![0u8; 4_000 * 4]; // 4000 stereo S16 frames
        let first = Deck::start(Box::new(PatternSource::new(data.clone())), 1 << 18);
        wait_for_fill(&first, data.len());
        let mixer = Arc::new(Mutex::new(Mixer::new(1.0)));
        mixer.lock().a = Some(first);
        let sink = am_output::DeviceFormat::new(am_core::SampleKind::S16, 48_000, 2);
        let (mut packer, _slot) = MixerPacker::new(mixer.clone(), sink);
        let mut out = vec![0u8; 480 * 8];
        packer.fill(&mut out, 480);
        assert_eq!(
            packer.bridge.as_ref().map(|bridge| bridge.src_rate),
            Some(44_100)
        );

        let second = Deck::start(
            Box::new(PatternSource::new(data.clone()).with_rate(192_000)),
            1 << 18,
        );
        wait_for_fill(&second, data.len());
        mixer.lock().a = Some(second);
        packer.fill(&mut out, 480);
        assert_eq!(
            packer.bridge.as_ref().map(|bridge| bridge.src_rate),
            Some(192_000)
        );
        assert_eq!(
            packer.bridge.as_ref().map(|bridge| bridge.dst_rate),
            Some(48_000)
        );
    }

    #[test]
    fn bridge_history_stays_bounded_during_playback() {
        // 65 536 stereo S16 frames, enough for 400 callbacks at 44.1k -> 192k.
        let data = vec![0u8; 65_536 * 4];
        let deck = Deck::start(Box::new(PatternSource::new(data.clone())), 1 << 18);
        wait_for_fill(&deck, data.len());
        let mixer = Arc::new(Mutex::new(Mixer::new(1.0)));
        mixer.lock().a = Some(deck);
        let sink = am_output::DeviceFormat::new(am_core::SampleKind::S16, 192_000, 2);
        let (mut packer, _slot) = MixerPacker::new(mixer, sink);
        let mut out = vec![0u8; 480 * 8];
        for index in 0..400 {
            let produced = packer.fill(&mut out, 480);
            assert_eq!(produced, 480, "callback {index} produced {produced}");
        }
        let history = packer
            .bridge
            .as_ref()
            .expect("bridge")
            .resampler
            .history_frames();
        assert!(history <= 512, "resampler retained {history} source frames");
    }

    /// Source whose very first read hits a corrupt packet.
    struct CorruptSource;

    impl TrackSource for CorruptSource {
        fn describe(&self) -> String {
            "corrupt".into()
        }

        fn quality(&self) -> SourceQuality {
            PatternSource::new(Vec::new()).quality
        }

        fn duration(&self) -> Option<Duration> {
            None
        }

        fn read(&mut self, _out: &mut [u8]) -> Result<usize> {
            Err(crate::error::EngineError::Decode("corrupt packet".into()))
        }

        fn seek(&mut self, _to: Duration) -> Result<()> {
            Ok(())
        }

        fn is_exhausted(&self) -> bool {
            false
        }
    }

    #[test]
    fn a_decode_error_is_not_reported_as_the_end_of_the_track() {
        let (engine, events) = Engine::spawn(EngineConfig::default()).expect("engine");
        engine.load(Box::new(CorruptSource), true);
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            let left = deadline.saturating_duration_since(Instant::now());
            match events.recv_timeout(left).expect("no end-of-deck event") {
                Event::TrackFailed(reason) => {
                    assert!(reason.contains("corrupt packet"), "{reason}");
                    break;
                }
                Event::TrackEnded => panic!("decode error reported as a normal end"),
                _ => {}
            }
        }
        engine.shutdown();
    }
}
