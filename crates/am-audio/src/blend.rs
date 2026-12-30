//! A song that begins inside the end of another one: the two are mixed before
//! they are heard, and the engine only passes from the first to the mix.

use std::sync::Arc;
use std::time::Duration;

use am_analysis::{Shape, Small};
use am_automix::{Mix, Path, Pcm, Piece, Score, Style};
use am_core::SourceQuality;

use crate::error::Result;
use crate::matched::matched;
use crate::source::TrackSource;

/// Seconds read before the part of a song that is needed, to recognise it.
const BEFORE: f64 = 2.0;

/// Listens to a whole song, to know how it is built. Slow: it reads all of it.
pub fn study(mut source: Box<dyn TrackSource>) -> Result<Shape> {
    let quality = source.quality();
    let channels = usize::from(quality.channels.count()).max(1);
    let mut small = Small::new(quality.sample_rate, channels);
    pour(source.as_mut(), f64::INFINITY, &mut |part| small.push(part))?;
    Ok(am_analysis::shape(&small))
}

/// What a mix is made from.
pub struct BlendRequest {
    /// The song being played, opened a second time.
    pub current: Box<dyn TrackSource>,
    pub next: Box<dyn TrackSource>,
    /// How they are built, as [`study`] found in some copy of them.
    pub shapes: [Arc<Shape>; 2],
    /// What [`am_automix::plan`] chose for them.
    pub mix: Mix,
    pub score: Score,
}

/// The next song with the mix before it.
pub struct Blend {
    pub(crate) source: Box<dyn TrackSource>,
    pub(crate) quality: SourceQuality,
    pub(crate) loudness: Option<crate::Loudness>,
    pub mix: Mix,
}

/// Mixes the two songs. Slow: it reads the part of them that is heard in the
/// mix. `None` when the next song is over before its own mix.
pub fn blend(request: BlendRequest) -> Result<Option<Blend>> {
    let BlendRequest {
        mut current,
        mut next,
        shapes,
        mut mix,
        mut score,
    } = request;
    let quality = next.quality();
    let loudness = next.loudness();
    // The better of the two: the song that comes in goes on in this format.
    let mut format = current.quality();
    format.sample_kind = am_core::SampleKind::S24;
    format.sample_rate = format.sample_rate.max(quality.sample_rate);
    let [old, new] = score.parts(&mix);
    let begin = |source: &mut dyn TrackSource, from: f64| {
        let from = (from - BEFORE).max(0.0);
        if from > 0.0 {
            source.seek(Duration::from_secs_f64(from))?;
        }
        Ok::<_, crate::EngineError>(from)
    };
    let first = begin(current.as_mut(), old.0)?;
    let mut current = matched(current, format);
    let ending = listen(current.as_mut(), old.1 - first + 1.0)?;
    let second = begin(next.as_mut(), new.0)?;
    let mut next = matched(next, format);
    let beginning = listen(next.as_mut(), new.1 - second + 1.0)?;
    if second + beginning.seconds() < new.1 {
        return Ok(None);
    }

    // This copy may be some hundredths of a second away from the one that was
    // studied.
    let shift = |pcm: &Pcm, from: f64, shape: &Shape| {
        let mut small = Small::new(pcm.rate, pcm.channels);
        small.push(&pcm.samples);
        shape.shift_of(&small, from)
    };
    let shifts = (
        shift(&ending, first, &shapes[0]),
        shift(&beginning, second, &shapes[1]),
    );
    mix.moved(&mut score, shifts.0, shifts.1);
    tracing::info!(?mix, ?shifts, "mix ready");
    let made = am_automix::render(
        Piece {
            pcm: &ending,
            from: first,
        },
        Piece {
            pcm: &beginning,
            from: second,
        },
        &mix,
        &score,
    );

    let known = (second * f64::from(beginning.rate)).round() as usize;
    let mut head = Vec::new();
    let rest = made.next.saturating_sub(known) * beginning.channels;
    let rest = beginning.samples.get(rest..).unwrap_or_default();
    for sample in made.samples.iter().chain(rest) {
        let (bytes, width) = am_output::fmt::encode_f32(*sample, format.sample_kind);
        head.extend_from_slice(&bytes[..width]);
    }
    Ok(Some(Blend {
        source: Box::new(Begun {
            head,
            sent: 0,
            rest: next,
        }),
        quality,
        loudness,
        mix,
    }))
}

impl Blend {
    pub fn style(&self) -> Style {
        self.mix.style
    }

    /// Writes the first `seconds` as a 16 bit WAV file, to listen to a mix alone.
    pub fn write_wav(mut self, path: &std::path::Path, seconds: f64) -> Result<Mix> {
        let sound = listen(self.source.as_mut(), seconds)?;
        let size = (sound.samples.len() * 2) as u32;
        let width = sound.channels as u16 * 2;
        let mut file = Vec::with_capacity(size as usize + 44);
        file.extend_from_slice(b"RIFF");
        file.extend_from_slice(&(size + 36).to_le_bytes());
        file.extend_from_slice(b"WAVEfmt \x10\0\0\0\x01\0");
        file.extend_from_slice(&(sound.channels as u16).to_le_bytes());
        file.extend_from_slice(&sound.rate.to_le_bytes());
        file.extend_from_slice(&(sound.rate * u32::from(width)).to_le_bytes());
        file.extend_from_slice(&width.to_le_bytes());
        file.extend_from_slice(b"\x10\0data");
        file.extend_from_slice(&size.to_le_bytes());
        for sample in &sound.samples {
            let (bytes, _) = am_output::fmt::encode_f32(*sample, am_core::SampleKind::S16);
            file.extend_from_slice(&bytes[..2]);
        }
        let written = std::fs::write(path, file);
        written.map_err(|error| crate::EngineError::Source(error.to_string()))?;
        Ok(self.mix)
    }

    pub(crate) fn path(&self) -> Path {
        self.mix.path
    }
}

/// Reads `source` until its end or for so many seconds.
pub fn listen(source: &mut dyn TrackSource, seconds: f64) -> Result<Pcm> {
    let quality = source.quality();
    let channels = usize::from(quality.channels.count()).max(1);
    let mut samples = Vec::new();
    pour(source, seconds, &mut |part| samples.extend_from_slice(part))?;
    Ok(Pcm::new(quality.sample_rate, channels, samples))
}

/// Gives what `source` plays to `take`, whole frames at a time.
fn pour(source: &mut dyn TrackSource, seconds: f64, take: &mut dyn FnMut(&[f32])) -> Result<()> {
    let quality = source.quality();
    let kind = quality.sample_kind;
    let channels = usize::from(quality.channels.count()).max(1);
    let width = kind.bytes() * channels;
    let most = seconds * f64::from(quality.sample_rate);
    let mut buffer = vec![0u8; 256 * 1024];
    let mut samples = Vec::new();
    let (mut kept, mut frames) = (0, 0.0);
    // Whole reads: what is after the last one is still inside the source.
    while frames < most {
        let read = source.read(&mut buffer[kept..])?;
        if read == 0 {
            break;
        }
        let length = kept + read;
        let whole = length / width * width;
        samples.clear();
        let pieces = buffer[..whole].chunks_exact(kind.bytes());
        samples.extend(pieces.map(|sample| am_output::fmt::to_f32(sample, kind)));
        take(&samples);
        frames += (whole / width) as f64;
        buffer.copy_within(whole..length, 0);
        kept = length - whole;
    }
    Ok(())
}

/// Sound already made, then the song that continues it.
struct Begun {
    head: Vec<u8>,
    sent: usize,
    rest: Box<dyn TrackSource>,
}

impl TrackSource for Begun {
    fn describe(&self) -> String {
        self.rest.describe()
    }

    fn quality(&self) -> SourceQuality {
        self.rest.quality()
    }

    fn duration(&self) -> Option<Duration> {
        self.rest.duration()
    }

    fn read(&mut self, out: &mut [u8]) -> Result<usize> {
        if self.sent == self.head.len() {
            return self.rest.read(out);
        }
        let count = out.len().min(self.head.len() - self.sent);
        out[..count].copy_from_slice(&self.head[self.sent..self.sent + count]);
        self.sent += count;
        if self.sent == self.head.len() {
            (self.head, self.sent) = (Vec::new(), 0);
        }
        Ok(count)
    }

    fn seek(&mut self, to: Duration) -> Result<()> {
        (self.head, self.sent) = (Vec::new(), 0);
        self.rest.seek(to)
    }

    fn is_exhausted(&self) -> bool {
        self.head.is_empty() && self.rest.is_exhausted()
    }

    fn loudness(&self) -> Option<crate::Loudness> {
        self.rest.loudness()
    }

    fn rules(&self) -> crate::Rules {
        self.rest.rules()
    }
}
