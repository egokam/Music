//! Plays an animated cover: the H.264 file is decoded on a thread of its own, by
//! Media Foundation on Windows and by OpenH264 elsewhere, and only the latest
//! frame is kept.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use parking_lot::Mutex;
use rust_glass::Waker;

/// Wait before an interrupted cover is started again, doubled up to the last.
const FIRST_RETRY: Duration = Duration::from_millis(250);
const LAST_RETRY: Duration = Duration::from_secs(10);

pub(super) struct Frame {
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
}

/// Decoding stops when this is dropped.
pub(super) struct MotionPlayer {
    frame: Arc<Mutex<Option<Frame>>>,
    stop: Arc<AtomicBool>,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl MotionPlayer {
    pub fn start(video: Vec<u8>, waker: Option<Waker>) -> Self {
        let frame = Arc::new(Mutex::new(None));
        let stop = Arc::new(AtomicBool::new(false));
        let (out, stopped) = (frame.clone(), stop.clone());
        let thread = std::thread::spawn(move || {
            am_output::priority::last();
            let publish = |next: Frame| {
                *out.lock() = Some(next);
                if let Some(waker) = &waker {
                    waker.wake();
                }
            };
            // The decoder is shared with the rest of the system and may be taken
            // away: a cover on screen never stays still because of it.
            let mut wait = FIRST_RETRY;
            while !stopped.load(Ordering::Acquire) {
                let since = Instant::now();
                match platform::play(&video, &stopped, &publish) {
                    Ok(()) => {}
                    Err(error) => tracing::warn!(%error, "animated cover interrupted"),
                }
                if since.elapsed() > LAST_RETRY {
                    wait = FIRST_RETRY;
                }
                let again = Instant::now() + wait;
                while !stopped.load(Ordering::Acquire) && Instant::now() < again {
                    std::thread::sleep(Duration::from_millis(20));
                }
                wait = (wait * 2).min(LAST_RETRY);
            }
        });
        Self {
            frame,
            stop,
            thread: Some(thread),
        }
    }

    /// Asks the decoder to end, without waiting for it.
    pub fn stop(&self) {
        self.stop.store(true, Ordering::Release);
    }

    /// Whether the decoder has ended, so that dropping this takes no time.
    pub fn is_finished(&self) -> bool {
        self.thread
            .as_ref()
            .is_none_or(|thread| thread.is_finished())
    }

    /// The frame decoded since the last call, if any.
    pub fn take_frame(&self) -> Option<Frame> {
        self.frame.lock().take()
    }
}

impl Drop for MotionPlayer {
    fn drop(&mut self) {
        self.stop();
        if let Some(thread) = self.thread.take() {
            // Do not leave COM/Media Foundation threads and their allocations
            // alive after a card has scrolled out of view.
            let _ = thread.join();
        }
    }
}

#[cfg(windows)]
mod platform {
    use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
    use std::time::{Duration, Instant};

    use windows::core::{Result, GUID, HSTRING};
    use windows::Win32::Media::MediaFoundation::*;
    use windows::Win32::System::Com::StructuredStorage::PROPVARIANT;
    use windows::Win32::System::Com::{CoInitializeEx, CoUninitialize, COINIT_MULTITHREADED};

    use super::Frame;

    const VIDEO: u32 = MF_SOURCE_READER_FIRST_VIDEO_STREAM.0 as u32;

    /// Deletes the file Media Foundation reads from.
    struct TempFile(std::path::PathBuf);

    impl Drop for TempFile {
        fn drop(&mut self) {
            let _ = std::fs::remove_file(&self.0);
        }
    }

    pub(super) fn play(
        video: &[u8],
        stop: &AtomicBool,
        publish: &impl Fn(Frame),
    ) -> std::result::Result<(), String> {
        static NEXT: AtomicU32 = AtomicU32::new(0);
        let name = format!(
            "am-cover-{}-{}.mp4",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        );
        let file = TempFile(std::env::temp_dir().join(name));
        std::fs::write(&file.0, video).map_err(|e| e.to_string())?;
        // SAFETY: COM and Media Foundation are started on this thread before use.
        unsafe {
            CoInitializeEx(None, COINIT_MULTITHREADED)
                .ok()
                .map_err(|e| e.to_string())?;
            if let Err(error) = MFStartup(MF_VERSION, MFSTARTUP_LITE) {
                CoUninitialize();
                return Err(error.to_string());
            }
            let result = decode(&file.0, stop, publish).map_err(|e| e.to_string());
            let _ = MFShutdown();
            CoUninitialize();
            result
        }
    }

    unsafe fn open(path: &std::path::Path) -> Result<(IMFSourceReader, u32, u32)> {
        let mut attributes = None;
        MFCreateAttributes(&mut attributes, 1)?;
        let attributes = attributes.expect("attributes were just created");
        attributes.SetUINT32(&MF_SOURCE_READER_ENABLE_VIDEO_PROCESSING, 1)?;
        let reader = MFCreateSourceReaderFromURL(&HSTRING::from(path.as_os_str()), &attributes)?;
        let wanted = MFCreateMediaType()?;
        wanted.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)?;
        wanted.SetGUID(&MF_MT_SUBTYPE, &MFVideoFormat_RGB32)?;
        reader.SetCurrentMediaType(VIDEO, None, &wanted)?;
        let size = reader
            .GetCurrentMediaType(VIDEO)?
            .GetUINT64(&MF_MT_FRAME_SIZE)?;
        Ok((reader, (size >> 32) as u32, size as u32))
    }

    unsafe fn decode(
        path: &std::path::Path,
        stop: &AtomicBool,
        publish: &impl Fn(Frame),
    ) -> Result<()> {
        let (reader, width, height) = open(path)?;
        // The films of Apple start at ten seconds rather than at zero: times
        // are counted from the first picture, or it would stand still so long.
        let mut first = None;
        let mut start = Instant::now();
        let mut decoded = false;
        while !stop.load(Ordering::Acquire) {
            let (mut flags, mut time, mut sample) = (0u32, 0i64, None);
            reader.ReadSample(
                VIDEO,
                0,
                None,
                Some(&mut flags),
                Some(&mut time),
                Some(&mut sample),
            )?;
            if flags & MF_SOURCE_READERF_ENDOFSTREAM.0 as u32 != 0 {
                if !decoded {
                    break;
                }
                reader.SetCurrentPosition(&GUID::zeroed(), &PROPVARIANT::from(0i64))?;
                start = Instant::now();
                decoded = false;
                continue;
            }
            let Some(sample) = sample else { continue };
            decoded = true;
            // Times are in units of 100 ns.
            let time = time - *first.get_or_insert(time);
            let due = start + Duration::from_nanos(time.max(0) as u64 * 100);
            while !stop.load(Ordering::Acquire) {
                let now = Instant::now();
                if now >= due {
                    break;
                }
                std::thread::sleep(std::cmp::min(due - now, Duration::from_millis(10)));
            }
            if stop.load(Ordering::Acquire) {
                return Ok(());
            }
            let buffer = sample.ConvertToContiguousBuffer()?;
            let (mut data, mut length) = (std::ptr::null_mut(), 0u32);
            buffer.Lock(&mut data, None, Some(&mut length))?;
            let bytes = std::slice::from_raw_parts(data, length as usize);
            let frame = rgba(bytes, width, height);
            buffer.Unlock()?;
            if let Some(frame) = frame {
                publish(frame);
            }
        }
        Ok(())
    }

    /// RGB32 is stored as blue, green, red and an unused byte.
    ///
    /// The decoder pads the picture to whole macroblocks of 16 pixels: a
    /// 486 pixel cover arrives in rows of 496, to be cut back here.
    fn rgba(bytes: &[u8], width: u32, height: u32) -> Option<Frame> {
        let (columns, rows) = (width as usize, height as usize);
        let padded = columns.next_multiple_of(16);
        let stride = if bytes.len() >= padded * rows * 4 {
            padded * 4
        } else {
            columns * 4
        };
        let mut rgba = Vec::with_capacity(columns * rows * 4);
        for row in 0..rows {
            let start = row * stride;
            rgba.extend_from_slice(bytes.get(start..start + columns * 4)?);
        }
        for pixel in rgba.as_chunks_mut::<4>().0 {
            pixel.swap(0, 2);
            pixel[3] = 255;
        }
        Some(Frame {
            width,
            height,
            rgba,
        })
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        #[test]
        fn blue_and_red_trade_places() {
            let frame = rgba(&[1, 2, 3, 0, 9, 9, 9, 9], 1, 1).expect("frame");
            assert_eq!(frame.rgba, [3, 2, 1, 255]);
        }

        #[test]
        fn the_padding_of_each_row_is_cut() {
            let mut bytes = vec![0; 16 * 2 * 4];
            bytes[..4].copy_from_slice(&[1, 2, 3, 0]);
            bytes[64..68].copy_from_slice(&[4, 5, 6, 0]);
            let frame = rgba(&bytes, 1, 2).expect("frame");
            assert_eq!(frame.rgba, [3, 2, 1, 255, 6, 5, 4, 255]);
        }

        /// Needs a real cover video: set AM_COVER_MP4 to one.
        #[test]
        #[ignore]
        fn decodes_a_downloaded_cover() {
            let path = std::env::var("AM_COVER_MP4").expect("AM_COVER_MP4");
            let video = std::fs::read(path).expect("video");
            let stop = AtomicBool::new(false);
            let frames = std::cell::RefCell::new(Vec::new());
            play(&video, &stop, &|frame: Frame| {
                let mut frames = frames.borrow_mut();
                frames.push((frame.width, frame.height));
                if frames.len() == 30 {
                    stop.store(true, Ordering::Relaxed);
                }
            })
            .expect("decode");
            let frames = frames.into_inner();
            println!("{} frames of {:?}", frames.len(), frames.first());
            assert_eq!(frames.len(), 30);
        }
    }
}

#[cfg(not(windows))]
mod platform {
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::time::{Duration, Instant};

    use openh264::decoder::{DecodedYUV, Decoder, DecoderConfig, Flush};
    use openh264::formats::YUVSource;
    use openh264::OpenH264API;
    use re_mp4::{Mp4, StsdBoxContent, TrackKind};

    use super::Frame;

    const START_CODE: [u8; 4] = [0, 0, 0, 1];

    /// The film as the decoder reads it, one packet for each picture.
    struct Film {
        packets: Vec<Vec<u8>>,
        /// When each picture is shown, from the first one, in order.
        times: Vec<Duration>,
        length: Duration,
    }

    fn open(video: &[u8]) -> Result<Film, String> {
        let mp4 = Mp4::read_bytes(video).map_err(|e| e.to_string())?;
        let track = mp4
            .tracks()
            .values()
            .find(|track| track.kind == Some(TrackKind::Video))
            .ok_or("no film in the file")?;
        let StsdBoxContent::Avc1(avc1) = &track.trak(&mp4).mdia.minf.stbl.stsd.contents else {
            return Err("the film isn't H.264".into());
        };
        let config = &avc1.avcc.contents;
        let mut headers = Vec::new();
        for unit in config
            .sequence_parameter_sets
            .iter()
            .chain(&config.picture_parameter_sets)
        {
            headers.extend(START_CODE);
            headers.extend(&unit.bytes);
        }
        let length_size = usize::from(config.length_size_minus_one & 3) + 1;
        let mut packets = Vec::with_capacity(track.samples.len());
        for sample in &track.samples {
            let bytes = video
                .get(sample.byte_range())
                .ok_or("the film is cut short")?;
            let mut packet = Vec::with_capacity(bytes.len() + headers.len() + 16);
            if sample.is_sync || packets.is_empty() {
                packet.extend(&headers);
            }
            with_start_codes(bytes, length_size, &mut packet).ok_or("a damaged picture")?;
            packets.push(packet);
        }
        let mut shown: Vec<i64> = track
            .samples
            .iter()
            .map(|sample| {
                // The distance may be negative, which the reader takes for huge.
                let distance = sample.composition_timestamp - sample.decode_timestamp;
                sample.decode_timestamp + i64::from(distance as i32)
            })
            .collect();
        shown.sort_unstable();
        let first = *shown.first().ok_or("an empty film")?;
        let scale = track.timescale.max(1) as f64;
        let after = |time: i64| Duration::from_secs_f64((time - first).max(0) as f64 / scale);
        let last = track.samples.last().map_or(0, |sample| sample.duration);
        Ok(Film {
            packets,
            times: shown.iter().map(|time| after(*time)).collect(),
            length: after(shown[shown.len() - 1]) + Duration::from_secs_f64(last as f64 / scale),
        })
    }

    /// In the file each unit follows its length; the decoder wants a start code.
    fn with_start_codes(mut bytes: &[u8], length_size: usize, out: &mut Vec<u8>) -> Option<()> {
        while !bytes.is_empty() {
            let (length, rest) = bytes.split_at_checked(length_size)?;
            let length = length
                .iter()
                .fold(0usize, |all, byte| (all << 8) | usize::from(*byte));
            let (unit, rest) = rest.split_at_checked(length)?;
            out.extend(START_CODE);
            out.extend(unit);
            bytes = rest;
        }
        Some(())
    }

    pub(super) fn play(
        video: &[u8],
        stop: &AtomicBool,
        publish: &impl Fn(Frame),
    ) -> Result<(), String> {
        let film = open(video)?;
        let mut start = Instant::now();
        while !stop.load(Ordering::Acquire) {
            // Pictures come out in the order they are shown, some of them late.
            let config = DecoderConfig::new().flush_after_decode(Flush::NoFlush);
            let mut decoder = Decoder::with_api_config(OpenH264API::from_source(), config)
                .map_err(|e| e.to_string())?;
            let mut times = film.times.iter();
            let mut show = |picture: &DecodedYUV| {
                let Some(time) = times.next() else { return };
                if wait_until(start + *time, stop) {
                    publish(frame(picture));
                }
            };
            for packet in &film.packets {
                if let Some(picture) = decoder.decode(packet).map_err(|e| e.to_string())? {
                    show(&picture);
                }
                if stop.load(Ordering::Acquire) {
                    return Ok(());
                }
            }
            for picture in decoder.flush_remaining().map_err(|e| e.to_string())? {
                show(&picture);
            }
            if !wait_until(start + film.length, stop) {
                return Ok(());
            }
            // After the computer slept the film goes on from now.
            start = Instant::now();
        }
        Ok(())
    }

    /// False if the film was stopped meanwhile.
    fn wait_until(due: Instant, stop: &AtomicBool) -> bool {
        while !stop.load(Ordering::Acquire) {
            let left = due.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return true;
            }
            std::thread::sleep(left.min(Duration::from_millis(10)));
        }
        false
    }

    fn frame(picture: &DecodedYUV) -> Frame {
        let (width, height) = picture.dimensions();
        let (luma_stride, blue_stride, red_stride) = picture.strides();
        let mut rgba = Vec::with_capacity(width * height * 4);
        for row in 0..height {
            let luma = &picture.y()[row * luma_stride..][..width];
            let blue = &picture.u()[row / 2 * blue_stride..];
            let red = &picture.v()[row / 2 * red_stride..];
            for (column, light) in luma.iter().enumerate() {
                rgba.extend(color(*light, blue[column / 2], red[column / 2]));
            }
        }
        Frame {
            width: width as u32,
            height: height as u32,
            rgba,
        }
    }

    /// The colours of high definition video (BT.709), in 1/65536.
    fn color(light: u8, blue: u8, red: u8) -> [u8; 4] {
        let light = (i32::from(light) - 16) * 76_309 + 32_768;
        let (blue, red) = (i32::from(blue) - 128, i32::from(red) - 128);
        let byte = |value: i32| (value >> 16).clamp(0, 255) as u8;
        [
            byte(light + 117_489 * red),
            byte(light - 13_975 * blue - 34_925 * red),
            byte(light + 138_438 * blue),
            255,
        ]
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        #[test]
        fn colours_are_those_of_high_definition_video() {
            assert_eq!(color(16, 128, 128), [0, 0, 0, 255]);
            assert_eq!(color(235, 128, 128), [255, 255, 255, 255]);
            let [red, green, blue, _] = color(63, 102, 240);
            assert!(red > 250 && green < 5 && blue < 5, "{red} {green} {blue}");
        }

        #[test]
        fn lengths_become_start_codes() {
            let mut out = Vec::new();
            with_start_codes(&[0, 2, 7, 8, 0, 1, 9], 2, &mut out).expect("units");
            assert_eq!(out, [0, 0, 0, 1, 7, 8, 0, 0, 0, 1, 9]);
            assert!(with_start_codes(&[0, 9, 1], 2, &mut out).is_none());
        }

        /// Needs a real cover video: set AM_COVER_MP4 to one.
        #[test]
        #[ignore = "needs a cover video in AM_COVER_MP4"]
        fn every_picture_of_a_cover_is_shown() {
            let path = std::env::var("AM_COVER_MP4").expect("AM_COVER_MP4");
            let video = std::fs::read(path).expect("video");
            let film = open(&video).expect("film");
            let (stop, shown) = (AtomicBool::new(false), std::cell::Cell::new(0));
            let start = Instant::now();
            play(&video, &stop, &|frame: Frame| {
                if shown.get() == 60 {
                    let picture = image::RgbaImage::from_raw(frame.width, frame.height, frame.rgba);
                    let out = std::env::temp_dir().join("am-cover.png");
                    picture.expect("picture").save(out).expect("png");
                }
                shown.set(shown.get() + 1);
                if shown.get() == film.times.len() {
                    stop.store(true, Ordering::Relaxed);
                }
            })
            .expect("play");
            println!("{} pictures in {:?}", shown.get(), start.elapsed());
            assert_eq!(shown.get(), film.times.len());
            assert!(start.elapsed() < film.length + Duration::from_secs(1));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Twelve at once, as many as a full page, for longer than the video.
    /// Needs a real cover video: set AM_COVER_MP4 to one.
    #[test]
    #[ignore = "needs a cover video in AM_COVER_MP4"]
    fn many_covers_keep_moving_past_their_end() {
        let path = std::env::var("AM_COVER_MP4").expect("AM_COVER_MP4");
        let video = std::fs::read(path).expect("video");
        let players: Vec<_> = (0..12)
            .map(|_| MotionPlayer::start(video.clone(), None))
            .collect();
        let start = Instant::now();
        let mut last = vec![start; players.len()];
        let mut longest = vec![Duration::ZERO; players.len()];
        let mut frames = vec![0u32; players.len()];
        while start.elapsed() < Duration::from_secs(40) {
            for (index, player) in players.iter().enumerate() {
                if player.take_frame().is_some() {
                    // The first picture takes the time to open the file.
                    if frames[index] > 0 {
                        longest[index] = longest[index].max(last[index].elapsed());
                    }
                    last[index] = Instant::now();
                    frames[index] += 1;
                }
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        println!("frames {frames:?}\nlongest stop {longest:?}");
        assert!(last.iter().all(|at| at.elapsed() < Duration::from_secs(1)));
        assert!(longest.iter().all(|stop| *stop < Duration::from_secs(1)));
    }

    #[test]
    fn a_stopped_player_ends_even_while_it_waits_to_try_again() {
        let player = MotionPlayer::start(b"not a video".to_vec(), None);
        std::thread::sleep(Duration::from_millis(400));
        assert!(!player.is_finished(), "it goes on trying");
        player.stop();
        // The stop is seen between two attempts, and one attempt on a busy
        // Windows machine can keep Media Foundation for several seconds.
        let deadline = Instant::now() + Duration::from_secs(60);
        while !player.is_finished() && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(player.is_finished());
    }
}
