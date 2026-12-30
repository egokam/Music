//! A single, lazy encoder per song. A speaker can open overlapping requests,
//! probe the prefix and seek back without restarting the encoder.

use mystify_audio::{Mp3Stream, StreamDecoder};
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, MutexGuard};
use tempfile::{spooled_tempfile, SpooledTempFile};

const BLOCK: usize = 8 * 1024;

pub struct Transcoded {
    // Existing bytes remain readable while the decoder waits for a download.
    encoder: Mutex<Option<Encoder>>,
    spool: Mutex<Spool>,
    rate: u32,
    channels: u16,
    cancelled: AtomicBool,
}

struct Encoder {
    source: Mp3Stream,
    buf: Vec<u8>,
}

struct Spool {
    file: SpooledTempFile,
    written: u64,
    total: Option<u64>,
    error: Option<String>,
}

impl std::fmt::Debug for Transcoded {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Transcoded")
            .field("len", &self.len())
            .finish_non_exhaustive()
    }
}

impl Transcoded {
    pub(super) fn new(decoder: StreamDecoder) -> Result<Self, String> {
        let encoder = Mp3Stream::new(decoder)?;
        let spool = Spool {
            // Short probes stay in memory. The OS removes the temporary file
            // when the last reader lets go, even if the application exits.
            file: spooled_tempfile(64 * 1024),
            written: 0,
            total: encoder.byte_len(),
            error: None,
        };
        Ok(Self {
            rate: encoder.sample_rate(),
            channels: encoder.channel_count(),
            encoder: Mutex::new(Some(Encoder {
                source: encoder,
                buf: Vec::with_capacity(BLOCK + 1024),
            })),
            spool: Mutex::new(spool),
            cancelled: AtomicBool::new(false),
        })
    }

    fn spool(&self) -> MutexGuard<'_, Spool> {
        self.spool.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub(super) fn len(&self) -> Option<u64> {
        self.spool().total
    }

    /// Called on a blocking thread before registering a Samsung D-series URL.
    /// A tail probe must not wait for the rest of the song to encode.
    /// Use the actual byte count, even if the source reported a frame count.
    pub(super) fn prepare_sized(&self) -> io::Result<(u64, u32, u16)> {
        {
            let mut spool = self.spool();
            if spool.written == 0 {
                spool.total = None;
            }
        }
        self.ensure(u64::MAX)?;
        if self.cancelled.load(Ordering::Acquire) {
            return Err(io::ErrorKind::Interrupted.into());
        }
        let spool = self.spool();
        if let Some(error) = &spool.error {
            return Err(io::Error::other(error.clone()));
        }
        let bytes = spool
            .total
            .filter(|&n| n > 0)
            .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "empty MP3 stream"))?;
        Ok((bytes, self.rate, self.channels))
    }

    pub(super) fn error(&self) -> Option<String> {
        self.spool().error.clone()
    }

    pub(super) fn cancel(&self) {
        self.cancelled.store(true, Ordering::Release);
    }

    // Publish the first frame immediately, then coalesce later frames into
    // small sequential writes.
    fn append(&self, encoder: &mut Encoder) -> io::Result<bool> {
        let written = self.spool().written;
        let target = if written == 0 { 1 } else { BLOCK };
        let buf = &mut encoder.buf;
        buf.clear();
        while buf.len() < target {
            match encoder.source.next_frame().map_err(io::Error::other)? {
                Some(frame) => buf.extend_from_slice(&frame),
                None => break,
            }
        }
        let mut spool = self.spool();
        spool.file.seek(SeekFrom::Start(written))?;
        spool.file.write_all(buf)?;
        spool.written += buf.len() as u64;
        if buf.len() < target {
            if spool.total.is_some_and(|total| total != spool.written) {
                return Err(io::Error::other("MP3 length did not match the source"));
            }
            spool.total = Some(spool.written);
        }
        Ok(spool.total == Some(spool.written))
    }

    /// Honor short, bounded probes before the total length is known. For a
    /// suffix or a request for the whole track, start a regular GET instead
    /// of waiting for the entire download before sending the first byte.
    pub(super) fn probe(&self, end: u64) -> io::Result<bool> {
        let written = self.spool().written;
        if end <= written {
            return Ok(true);
        }
        if end - written > BLOCK as u64 {
            return Ok(false);
        }
        self.ensure(end)?;
        Ok(true)
    }

    fn ensure(&self, end: u64) -> io::Result<()> {
        loop {
            // A long seek yields between blocks so a concurrent reader can
            // pick up its prefix without waiting for the end of the song.
            let mut encoder = self.encoder.lock().unwrap_or_else(|e| e.into_inner());
            if self.spool().written >= end {
                return Ok(());
            }
            if self.cancelled.load(Ordering::Acquire) {
                return Err(io::ErrorKind::Interrupted.into());
            }
            let Some(source) = encoder.as_mut() else {
                return self.error().map_or(Ok(()), |e| Err(io::Error::other(e)));
            };
            match self.append(source) {
                Ok(false) => continue,
                Ok(true) => {
                    *encoder = None;
                    return Ok(());
                }
                Err(e) => {
                    self.spool().error = Some(e.to_string());
                    *encoder = None;
                    return Err(e);
                }
            }
        }
    }

    pub(super) fn write_range(
        &self,
        mut start: u64,
        mut remaining: u64,
        out: &mut impl Write,
    ) -> io::Result<()> {
        let mut buf = [0; 2 * BLOCK];
        while remaining > 0 && !self.cancelled.load(Ordering::Acquire) {
            let mut spool = self.spool();
            if start >= spool.written {
                if spool.total == Some(spool.written) {
                    break;
                }
                drop(spool);
                self.ensure(start + 1)?;
                continue;
            }
            let n = remaining.min(spool.written - start).min(buf.len() as u64) as usize;
            spool.file.seek(SeekFrom::Start(start))?;
            spool.file.read_exact(&mut buf[..n])?;
            drop(spool);
            out.write_all(&buf[..n])?;
            start += n as u64;
            remaining -= n as u64;
        }
        Ok(())
    }
}

#[cfg(test)]
#[test]
fn short_reads_reuse_the_prefix_and_longer_reads_spill_to_disk() {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../mystify-audio/testdata/sweep.ogg");
    let song = Transcoded::new(StreamDecoder::file(&path).unwrap()).unwrap();
    assert!(song.len().is_some());
    assert_eq!(song.spool().written, 0);
    let mut out = io::sink();
    song.write_range(0, 256, &mut out).unwrap();
    let first = song.spool().written;
    assert!((256..1024).contains(&first));
    song.write_range(0, 256, &mut out).unwrap();
    assert_eq!(song.spool().written, first);
    assert!(!song.spool().file.is_rolled());
    song.write_range(70_000, 100, &mut out).unwrap();
    assert!(song.spool().file.is_rolled());
    let before_stop = song.spool().written;
    song.cancel();
    song.write_range(0, u64::MAX, &mut out).unwrap();
    assert_eq!(song.spool().written, before_stop);
}

#[cfg(test)]
mod sized_tests {
    use super::*;
    use mystify_audio::GrowingAudio;
    use std::sync::Arc;
    use std::time::{Duration, Instant};

    #[test]
    fn tv_tail_probe_never_waits_for_an_encoder_even_on_known_length_audio() {
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../mystify-audio/testdata/sweep.flac");
        let song = Transcoded::new(StreamDecoder::file(&path).unwrap()).unwrap();
        let expected = song.len().unwrap();
        let (size, rate, _) = song.prepare_sized().unwrap();
        assert_eq!(size, expected);
        assert_eq!(rate, 44_100);
        assert_eq!(song.spool().written, size);
        assert!(song.encoder.lock().unwrap().is_none());
    }

    fn partial_vorbis() -> (Transcoded, Arc<GrowingAudio>, &'static [u8]) {
        let data = include_bytes!("../../../../mystify-audio/testdata/sweep.ogg");
        let (first, last) = data.split_at(data.len() / 2);
        let audio = GrowingAudio::in_memory();
        audio.push(first).unwrap();
        let song = Transcoded::new(StreamDecoder::growing(audio.clone()).unwrap()).unwrap();
        assert_eq!(song.len(), None);
        (song, audio, last)
    }

    #[test]
    fn sized_stream_finishes_once_and_can_serve_the_tail_first() {
        let (song, audio, last) = partial_vorbis();
        let format = std::thread::scope(|scope| {
            let task = scope.spawn(|| song.prepare_sized());
            let deadline = Instant::now() + Duration::from_secs(15);
            while song.spool().written == 0 && !task.is_finished() && Instant::now() < deadline {
                std::thread::sleep(Duration::from_millis(1));
            }
            let pending = song.spool().written > 0 && !task.is_finished();
            // Unblock the reader before asserting, even on timeout.
            audio.push(last).unwrap();
            audio.finish();
            assert!(pending);
            task.join().unwrap().unwrap()
        });
        let size = song.spool().written;
        assert_eq!(format, (size, 44_100, 2));
        assert!(song.spool().file.is_rolled());
        assert!(song.encoder.lock().unwrap().is_none());
        assert_eq!(song.prepare_sized().unwrap(), format);
        let mut tail = Vec::new();
        song.write_range(size - 128, 128, &mut tail).unwrap();
        let mut full = Vec::new();
        song.write_range(0, u64::MAX, &mut full).unwrap();
        assert_eq!(full.len() as u64, size);
        assert_eq!(tail, &full[full.len() - 128..]);
    }

    #[test]
    fn sized_stream_never_reports_a_partial_download_as_complete() {
        let (song, audio, _) = partial_vorbis();
        song.ensure(1).unwrap();
        audio.fail("interrupted download");
        let err = song.prepare_sized().unwrap_err();
        assert!(err.to_string().contains("interrupted download"), "{err}");
        assert_eq!(song.len(), None);
        assert!(song.prepare_sized().is_err());
    }

    #[test]
    fn cancelled_preparation_does_not_encode_the_rest() {
        let (song, audio, _) = partial_vorbis();
        song.cancel();
        audio.fail("cancelled");
        let err = song.prepare_sized().unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::Interrupted);
        assert_eq!(song.spool().written, 0);
    }
}
