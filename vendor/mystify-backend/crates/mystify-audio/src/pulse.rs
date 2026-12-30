//! Output through the PulseAudio protocol, which PulseAudio and PipeWire both serve.
//!
//! A sound server knows every device once, Bluetooth included, and shows the stream under the
//! name of the app, which is how mixers, visualizers and widgets find it.
use futures::{executor::block_on, FutureExt};
use pulseaudio::protocol::{
    stream::{BufferAttr, StreamFlags},
    ChannelMap, PlaybackStreamParams, Prop, Props, SampleFormat, SampleSpec,
};
use pulseaudio::{Client, PlaybackSource, PlaybackStream};
use std::ffi::CString;
use std::os::unix::net::UnixStream;
use std::pin::Pin;
use std::sync::mpsc::{self, RecvTimeoutError};
use std::task::{Context, Poll};
use std::thread;
use std::time::Duration;

/// Starts the id of every device of the server. The name of its sink follows.
pub const SCHEME: &str = "pulseaudio:";
pub const CHANNELS: u16 = 2;
/// Time from here to the speakers. PipeWire keeps half of what is above 40 ms for itself and asks
/// for more once 20 ms are gone, so 80 of these are left to bridge a busy desktop. Pause and volume
/// still feel immediate.
pub const BUFFER: Duration = Duration::from_millis(160);
/// How long a pause lasts before its stream is corked: by then the fade to silence and what the
/// server held have been heard. A corked stream lets the server put the device to sleep.
const SETTLE: Duration = Duration::from_millis(600);

/// Connects to the sound server. `None` without one, and then ALSA has to do.
pub fn connect() -> Option<Client> {
    greet(UnixStream::connect(pulseaudio::socket_path_from_env()?).ok()?)
}

fn greet(socket: UnixStream) -> Option<Client> {
    // The greeting blocks, and a server that hangs must not take the player with it.
    socket.set_read_timeout(Some(Duration::from_secs(2))).ok()?;
    let cookie = pulseaudio::cookie_path_from_env().and_then(|path| std::fs::read(path).ok());
    Client::new_unix(c"Mystify", socket, cookie).ok()
}

/// Id and name of every device.
pub fn outputs(server: &Client) -> Vec<(String, String)> {
    // shortcut: a device that is being set up right now makes the whole reply unreadable, so the
    // list stays empty until it is refreshed. Gone once pulseaudio-rs#16 is fixed in a release.
    let sinks = block_on(server.list_sinks()).unwrap_or_default();
    sinks
        .into_iter()
        .map(|sink| {
            let label = sink.description.as_ref().unwrap_or(&sink.name);
            (
                format!("{SCHEME}{}", sink.name.to_string_lossy()),
                label.to_string_lossy().into_owned(),
            )
        })
        .collect()
}

fn text(s: &str) -> CString {
    CString::new(s.replace('\0', "")).unwrap_or_default()
}

/// What the desktop gets to know about a stream that plays `title`.
fn props(title: &str) -> Props {
    let binary = std::env::current_exe().ok();
    let binary = binary.as_deref().and_then(|p| p.file_name()?.to_str());
    let mut props = Props::new();
    for (key, value) in [
        (Prop::ApplicationId, "mystify"),
        (Prop::ApplicationIconName, "mystify"),
        (Prop::ApplicationVersion, env!("CARGO_PKG_VERSION")),
        (Prop::ApplicationProcessBinary, binary.unwrap_or("Mystify")),
        (Prop::MediaRole, "music"),
        (Prop::MediaName, title),
    ] {
        props.set(key, text(value));
    }
    props
}

/// Writes whole frames only. The rest of a request waits for the next one: a part of a frame would
/// put everything after it out of step, which is noise until the stream ends.
struct Frames {
    fill: Box<dyn FnMut(&mut [f32]) + Send>,
    samples: Vec<f32>,
}
impl PlaybackSource for Frames {
    fn poll_read(mut self: Pin<&mut Self>, _: &mut Context<'_>, out: &mut [u8]) -> Poll<usize> {
        let count = out.len() / (4 * CHANNELS as usize) * CHANNELS as usize;
        if count == 0 {
            return Poll::Pending;
        }
        let Self { fill, samples } = &mut *self;
        samples.resize(count, 0.);
        fill(samples);
        for (bytes, sample) in out.chunks_exact_mut(4).zip(samples) {
            bytes.copy_from_slice(&sample.to_le_bytes());
        }
        Poll::Ready(count * 4)
    }
}

/// A stream that plays until it is dropped.
pub struct Stream {
    stream: PlaybackStream,
    /// Tells the corker of the stream whether the music is paused.
    paused: mpsc::Sender<bool>,
}

/// Plays what `fill` writes on `sink`, or on the default device and wherever that moves.
pub fn play(
    server: &Client,
    sink: Option<&str>,
    rate: u32,
    title: &str,
    fill: impl FnMut(&mut [f32]) + Send + 'static,
) -> Result<Stream, String> {
    let sample_spec = SampleSpec {
        format: SampleFormat::Float32Le,
        channels: CHANNELS as u8,
        sample_rate: rate,
    };
    let frames = rate as u128 * BUFFER.as_millis() / 1000;
    let params = PlaybackStreamParams {
        sample_spec,
        channel_map: ChannelMap::stereo(),
        sink_name: sink.map(text),
        buffer_attr: BufferAttr {
            target_length: frames as u32 * CHANNELS as u32 * 4,
            ..Default::default()
        },
        flags: StreamFlags {
            adjust_latency: true,
            ..Default::default()
        },
        props: props(title),
        ..Default::default()
    };
    let source = Frames {
        fill: Box::new(fill),
        samples: Vec::new(),
    };
    let stream = block_on(server.create_playback_stream(params, source))
        .map_err(|e| format!("sound server: {e}"))?;
    let (paused, wishes) = mpsc::channel();
    let corker = stream.clone();
    thread::spawn(move || cork_while_paused(&corker, &wishes));
    Ok(Stream { stream, paused })
}

/// Corks the stream once a pause has been heard and uncorks it as soon as the music goes on. A
/// stream that only plays silence keeps the device awake. Ends with the stream.
fn cork_while_paused(stream: &PlaybackStream, wishes: &mpsc::Receiver<bool>) {
    // A pause began and the stream is not corked yet.
    let mut due = false;
    let mut corked = false;
    loop {
        let paused = if due {
            match wishes.recv_timeout(SETTLE) {
                Ok(paused) => paused,
                Err(RecvTimeoutError::Timeout) => {
                    due = false;
                    corked = block_on(stream.cork()).is_ok();
                    continue;
                }
                Err(RecvTimeoutError::Disconnected) => return,
            }
        } else {
            let Ok(paused) = wishes.recv() else { return };
            paused
        };
        if paused {
            due = !corked;
        } else {
            due = false;
            if corked {
                corked = block_on(stream.uncork()).is_err();
            }
        }
    }
}

impl Stream {
    /// The server is gone, as after a restart of PipeWire, and nothing will be heard any more.
    pub fn is_lost(&self) -> bool {
        self.stream.source_eof().now_or_never().is_some()
    }

    /// While the music is paused the stream is corked, once the fade has been heard.
    pub fn set_paused(&self, paused: bool) {
        let _ = self.paused.send(paused);
    }
}

impl Drop for Stream {
    /// The server still holds the end of the track, or of the fade that hides a cut. It gets the
    /// time to play that before the stream goes.
    fn drop(&mut self) {
        let stream = self.stream.clone();
        let _ = stream.drain().now_or_never();
        thread::spawn(move || {
            thread::sleep(BUFFER * 3);
            drop(stream);
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use pulseaudio::protocol::*;
    use std::io::BufReader;
    use std::time::Instant;

    #[test]
    fn a_request_for_half_a_frame_waits() {
        let mut source = Frames {
            fill: Box::new(|out| out.fill(0.5)),
            samples: Vec::new(),
        };
        let mut read = |len: usize| {
            let mut out = vec![9; len];
            let mut cx = Context::from_waker(futures::task::noop_waker_ref());
            (Pin::new(&mut source).poll_read(&mut cx, &mut out), out)
        };
        let half = 0.5f32.to_le_bytes();
        let (written, out) = read(18);
        assert_eq!(written, Poll::Ready(16));
        assert_eq!(
            out,
            [half, half, half, half]
                .concat()
                .into_iter()
                .chain([9, 9])
                .collect::<Vec<_>>()
        );
        assert_eq!(read(2).0, Poll::Pending, "0 would end the stream");
        assert_eq!(read(8).0, Poll::Ready(8));
    }

    #[test]
    fn the_desktop_learns_who_plays_what_and_where() {
        let (ours, theirs) = UnixStream::pair().unwrap();
        // A sound server that takes one stream and then goes away.
        let asked = thread::spawn(move || {
            let mut socket = BufReader::new(theirs);
            let (seq, _) = read_command_message(&mut socket, MAX_VERSION).unwrap();
            let hello = AuthReply {
                version: MAX_VERSION,
                use_memfd: false,
                use_shm: false,
            };
            write_reply_message(socket.get_mut(), seq, &hello, MAX_VERSION).unwrap();
            let (seq, name) = read_command_message(&mut socket, MAX_VERSION).unwrap();
            let named = SetClientNameReply { client_id: 1 };
            write_reply_message(socket.get_mut(), seq, &named, MAX_VERSION).unwrap();
            let (seq, stream) = read_command_message(&mut socket, MAX_VERSION).unwrap();
            let created = CreatePlaybackStreamReply::default();
            write_reply_message(socket.get_mut(), seq, &created, MAX_VERSION).unwrap();
            (name, stream)
        });
        let server = greet(ours).unwrap();
        let stream = play(
            &server,
            Some("phones"),
            44_100,
            "Vera Lund - Low Sun",
            |_| (),
        )
        .unwrap();
        let (Command::SetClientName(app), Command::CreatePlaybackStream(params)) =
            asked.join().unwrap()
        else {
            panic!("the client asked for something else")
        };
        for (props, key, value) in [
            (&app, Prop::ApplicationName, "Mystify"),
            (&params.props, Prop::ApplicationIconName, "mystify"),
            (&params.props, Prop::MediaRole, "music"),
            (&params.props, Prop::MediaName, "Vera Lund - Low Sun"),
        ] {
            assert_eq!(
                props.get(key),
                Some(text(value).as_bytes_with_nul()),
                "{key:?}"
            );
        }
        assert_eq!(params.sink_name, Some(text("phones")));
        assert_eq!(params.buffer_attr.target_length, 44_100 * 160 / 1000 * 8);
        let start = Instant::now();
        while !stream.is_lost() {
            assert!(
                start.elapsed().as_secs() < 5,
                "nobody noticed that the server is gone"
            );
            thread::sleep(Duration::from_millis(5));
        }
    }

    #[test]
    fn a_pause_that_was_heard_corks_the_stream_and_play_uncorks_it() {
        let (ours, theirs) = UnixStream::pair().unwrap();
        // Nothing may hang the test if no cork comes.
        theirs
            .set_read_timeout(Some(Duration::from_secs(5)))
            .unwrap();
        // A sound server that takes one stream and notes when it is corked and uncorked.
        let corks = thread::spawn(move || {
            let mut socket = BufReader::new(theirs);
            let (seq, _) = read_command_message(&mut socket, MAX_VERSION).unwrap();
            let hello = AuthReply {
                version: MAX_VERSION,
                use_memfd: false,
                use_shm: false,
            };
            write_reply_message(socket.get_mut(), seq, &hello, MAX_VERSION).unwrap();
            let (seq, _) = read_command_message(&mut socket, MAX_VERSION).unwrap();
            let named = SetClientNameReply { client_id: 1 };
            write_reply_message(socket.get_mut(), seq, &named, MAX_VERSION).unwrap();
            let (seq, _) = read_command_message(&mut socket, MAX_VERSION).unwrap();
            let created = CreatePlaybackStreamReply::default();
            write_reply_message(socket.get_mut(), seq, &created, MAX_VERSION).unwrap();
            let mut corks = Vec::new();
            while corks.len() < 2 {
                let (seq, command) = read_command_message(&mut socket, MAX_VERSION).unwrap();
                if let Command::CorkPlaybackStream(params) = command {
                    corks.push((params.cork, Instant::now()));
                }
                write_ack_message(socket.get_mut(), seq).unwrap();
            }
            corks
        });
        let server = greet(ours).unwrap();
        let stream = play(&server, None, 44_100, "Vera Lund - Low Sun", |out| {
            out.fill(0.)
        })
        .unwrap();
        // Play again before the pause was heard: nothing to cork.
        stream.set_paused(true);
        thread::sleep(SETTLE / 2);
        stream.set_paused(false);
        thread::sleep(SETTLE);
        let paused = Instant::now();
        stream.set_paused(true);
        thread::sleep(SETTLE + Duration::from_millis(400));
        let resumed = Instant::now();
        stream.set_paused(false);
        let corks = corks.join().expect("the stream was corked and uncorked");
        assert!(corks[0].0 && !corks[1].0, "{corks:?}");
        assert!(
            corks[0].1 >= paused + SETTLE,
            "corked before the pause was heard"
        );
        assert!(corks[1].1 >= resumed, "uncorked before the music went on");
    }
}
