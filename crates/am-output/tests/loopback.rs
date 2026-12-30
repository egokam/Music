//! Plays noise on a virtual cable with the device for ourselves and records the other
//! end: what comes out has to be what went in, to the last bit.
//!
//! `AM_CABLE_OUT` and `AM_CABLE_IN` are parts of the names of the two ends. On Linux
//! they are ALSA names, such as `hw:CARD=Loopback,DEV=0` and `hw:CARD=Loopback,DEV=1`;
//! on Windows the second is the address the Scream driver sends to.

use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use am_core::SampleKind;
use am_output::{DeviceFormat, OpenMode, OpenRequest};

/// The samples recorded so far, at the top of 32 bits.
type Tape = Arc<Mutex<Vec<i32>>>;

const FRAMES: usize = 30_000;

/// Noise without zeros, at the top of 32 bits.
fn noise(kind: SampleKind) -> Vec<i32> {
    let mut seed = 5u32;
    let low = 32 - kind.bit_depth().expect("whole numbers");
    let next = |_| {
        seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        // Half as loud as it can be, whatever the cable does to the peaks.
        (((seed as i32) >> 1 >> low) | 1) << low
    };
    (0..FRAMES * 2).map(next).collect()
}

#[cfg(target_os = "linux")]
fn record(name: &str, format: DeviceFormat, tape: Tape) -> impl Drop {
    use alsa::pcm::{Access, Format, HwParams, PCM};
    use std::sync::atomic::{AtomicBool, Ordering};

    struct Stop(Arc<AtomicBool>, Option<std::thread::JoinHandle<()>>);
    impl Drop for Stop {
        fn drop(&mut self) {
            self.0.store(true, Ordering::Relaxed);
            let _ = self.1.take().map(std::thread::JoinHandle::join);
        }
    }

    let pcm = PCM::new(name, alsa::Direction::Capture, false).expect("cable");
    {
        let hwp = HwParams::any(&pcm).expect("parameters");
        hwp.set_access(Access::RWInterleaved).expect("access");
        hwp.set_channels(2).expect("channels");
        hwp.set_rate(format.sample_rate, alsa::ValueOr::Nearest)
            .expect("rate");
        // Both ends of the cable have the same layout.
        let layout = match format.sample_kind {
            SampleKind::S16 => Format::S16LE,
            SampleKind::S24 => Format::S243LE,
            _ => Format::S32LE,
        };
        hwp.set_format(layout).expect("layout");
        pcm.hw_params(&hwp).expect("parameters");
    }
    let stop = Arc::new(AtomicBool::new(false));
    let over = stop.clone();
    let thread = std::thread::spawn(move || {
        let width = format.sample_kind.bytes();
        let mut bytes = vec![0; 512 * 2 * width];
        while !over.load(Ordering::Relaxed) {
            let Ok(frames) = pcm.io_bytes().readi(&mut bytes) else {
                pcm.prepare().expect("prepare");
                continue;
            };
            let samples = bytes[..frames * 2 * width].chunks_exact(width);
            tape.lock().expect("tape").extend(samples.map(|sample| {
                let mut top = [0; 4];
                top[4 - width..].copy_from_slice(sample);
                i32::from_le_bytes(top)
            }));
        }
    });
    Stop(stop, Some(thread))
}

#[cfg(target_os = "macos")]
fn record(name: &str, format: DeviceFormat, tape: Tape) -> cpal::Stream {
    use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};

    let mut inputs = cpal::default_host().input_devices().expect("inputs");
    let input = inputs
        .find(|device| device.name().is_ok_and(|found| found.contains(name)))
        .expect("cable");
    let usual = input.default_input_config().expect("input");
    println!("recording from {:?}: {usual:?}", input.name());
    assert_eq!(
        usual.sample_rate().0,
        format.sample_rate,
        "rate of the cable"
    );
    let channels = usize::from(usual.channels());
    let stream = input
        .build_input_stream(
            &usual.config(),
            move |data: &[f32], _: &cpal::InputCallbackInfo| {
                let mut tape = tape.lock().expect("tape");
                for frame in data.chunks_exact(channels) {
                    let whole = |x: f32| ((f64::from(x) * 8_388_608.0) as i32) << 8;
                    tape.extend(frame[..2].iter().map(|x| whole(*x)));
                }
            },
            |error| println!("{error}"),
            None,
        )
        .expect("recording");
    stream.play().expect("recording");
    stream
}

/// The Scream driver sends what the card would play to an address, in packets with the
/// rate, the bits and the channels before the samples. Microsoft's own recorders go
/// through the mixer, and the other cables resample.
#[cfg(target_os = "windows")]
fn record(address: &str, format: DeviceFormat, tape: Tape) -> impl Drop {
    use std::sync::atomic::{AtomicBool, Ordering};

    struct Stop(Arc<AtomicBool>, Option<std::thread::JoinHandle<()>>);
    impl Drop for Stop {
        fn drop(&mut self) {
            self.0.store(true, Ordering::Relaxed);
            let result = self.1.take().map(std::thread::JoinHandle::join);
            if !std::thread::panicking() {
                result.expect("thread").expect("recording");
            }
        }
    }

    let socket = std::net::UdpSocket::bind(address).expect("address");
    socket
        .set_read_timeout(Some(Duration::from_millis(100)))
        .expect("timeout");
    let stop = Arc::new(AtomicBool::new(false));
    let over = stop.clone();
    let thread = std::thread::spawn(move || {
        let mut packet = [0; 2048];
        let mut before = None;
        while !over.load(Ordering::Relaxed) {
            let Ok(length) = socket.recv(&mut packet) else {
                continue;
            };
            let (header, sound) = packet[..length].split_at(5);
            let base = if header[0] & 128 == 0 { 48_000 } else { 44_100 };
            let rate = base * u32::from(header[0] & 127);
            if before != Some(header[..3].to_vec()) {
                println!(
                    "the card is at {rate} Hz, {} bit, {} channels",
                    header[1], header[2]
                );
                before = Some(header[..3].to_vec());
            }
            assert_eq!((rate, header[2]), (format.sample_rate, 2));
            let width = usize::from(header[1] / 8);
            tape.lock()
                .expect("tape")
                .extend(sound.chunks_exact(width).map(|sample| {
                    let mut top = [0; 4];
                    top[4 - width..].copy_from_slice(sample);
                    i32::from_le_bytes(top)
                }));
        }
    });
    Stop(stop, Some(thread))
}

fn passes(kind: SampleKind, rate: u32) {
    let out = std::env::var("AM_CABLE_OUT").expect("AM_CABLE_OUT");
    let input = std::env::var("AM_CABLE_IN").expect("AM_CABLE_IN");
    let format = DeviceFormat::new(kind, rate, 2);
    let devices = am_output::enumerate_for(OpenMode::Exclusive).expect("devices");
    let names = devices.iter().map(|device| (&device.name, &device.key));
    println!("{:?}", names.collect::<Vec<_>>());
    let cable = devices
        .iter()
        .find(|device| device.key == out || device.name.contains(&out))
        .expect("the cable is not among the devices");

    let song = noise(kind);
    let (mut left, width) = (song.clone().into_iter(), kind.bytes());
    let packer = move |out: &mut [u8], _frames: usize| {
        let mut count = 0;
        for slot in out.chunks_exact_mut(width) {
            let Some(sample) = left.next() else { break };
            slot.copy_from_slice(&sample.to_le_bytes()[4 - width..]);
            count += 1;
        }
        count / 2
    };
    let mut request = OpenRequest::new(format, OpenMode::Exclusive, 2048);
    request.device = Some(cable.key.clone());
    let mut sink = am_output::open(&request, Box::new(packer)).expect("exclusive device");
    println!("{}, {:?}", sink.describe(), sink.caps());
    assert!(sink.caps().bit_perfect());

    let tape = Tape::default();
    let recorder = record(&input, format, tape.clone());
    let until = |done: &dyn Fn(&[i32]) -> bool| {
        let limit = Instant::now() + Duration::from_secs(5);
        while !done(&tape.lock().expect("tape")) && Instant::now() < limit {
            std::thread::sleep(Duration::from_millis(50));
        }
    };
    // The recorder takes a while to begin.
    until(&|tape| tape.len() > 2 * FRAMES / 10);
    let silence = tape.lock().expect("tape").len();
    sink.start().expect("start");
    until(&|tape| {
        let begin = tape.iter().position(|sample| *sample != 0);
        begin.is_some_and(|begin| tape.len() >= begin + song.len())
    });
    let begin = tape.lock().expect("tape").iter().position(|x| *x != 0);
    println!("the noise begins at {begin:?}");
    println!(
        "{silence} samples of silence, then {} frames sent, {} underruns",
        sink.frames_written(),
        sink.underruns()
    );
    assert_eq!(sink.last_error(), None);
    drop(recorder);
    drop(sink);

    let tape = tape.lock().expect("tape");
    let begin = tape.iter().position(|sample| *sample != 0);
    let heard = &tape[begin.expect("only silence came out")..];
    let same = heard.iter().zip(&song).take_while(|(a, b)| a == b).count();
    let near = |all: &[i32]| all.iter().skip(same).take(4).copied().collect::<Vec<_>>();
    assert_eq!(
        same,
        song.len(),
        "{kind:?} {rate}: different from there on, {:x?} instead of {:x?}",
        near(heard),
        near(&song)
    );
    println!(
        "{kind:?} at {rate} Hz: {} samples, all the same",
        song.len()
    );
}

/// One test, since the device is one.
#[test]
#[ignore = "requires a virtual audio cable"]
fn what_comes_out_is_what_went_in() {
    let rates = std::env::var("AM_CABLE_RATES").unwrap_or("44100,96000,192000".into());
    for rate in rates.split(',') {
        let rate = rate.parse().expect("rate");
        passes(SampleKind::S16, rate);
        passes(SampleKind::S24, rate);
    }
}
