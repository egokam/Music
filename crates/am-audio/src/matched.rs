//! A source heard in the format of another one, so that two songs can overlap
//! on an output that is already open.

use std::time::Duration;

use am_core::{ChannelLayout, SampleKind, SourceQuality};

use crate::engine::map_channels;
use crate::error::Result;
use crate::resample::Resampler;
use crate::source::TrackSource;
use crate::tone::{Loudness, Rules};

/// Frames of silence that push the last ones out of the resampler.
const FLUSH: usize = 64;

pub(crate) struct Matched {
    source: Box<dyn TrackSource>,
    from: SourceQuality,
    to: SourceQuality,
    /// `None` when only the samples or the channels change.
    resampler: Option<Resampler>,
    input: Vec<u8>,
    /// Bytes of `input` still to convert, less than a frame.
    pending: usize,
    /// Sound at the wanted rate and kind, still with the channels of `from`.
    middle: Vec<u8>,
    ready: Vec<u8>,
    sent: usize,
    ended: bool,
}

/// `source` as it is, or converted to the samples, rate and channels of `to`.
pub(crate) fn matched(source: Box<dyn TrackSource>, to: SourceQuality) -> Box<dyn TrackSource> {
    let from = source.quality();
    if (from.sample_kind, from.sample_rate, from.channels.count())
        == (to.sample_kind, to.sample_rate, to.channels.count())
    {
        return source;
    }
    Box::new(Matched {
        resampler: resampler(&from, &to),
        source,
        from,
        to,
        input: vec![0; 64 * 1024],
        pending: 0,
        middle: Vec::new(),
        ready: Vec::new(),
        sent: 0,
        ended: false,
    })
}

fn resampler(from: &SourceQuality, to: &SourceQuality) -> Option<Resampler> {
    (from.sample_rate != to.sample_rate)
        .then(|| Resampler::new(from.sample_rate, to.sample_rate, from.channels.count()))
}

fn width(kind: SampleKind, channels: ChannelLayout) -> usize {
    kind.bytes() * usize::from(channels.count()).max(1)
}

impl Matched {
    /// Converts one more piece of the source into `ready`.
    fn advance(&mut self) -> Result<()> {
        let from = width(self.from.sample_kind, self.from.channels);
        let read = self.source.read(&mut self.input[self.pending..])?;
        let mut length = self.pending + read;
        if read == 0 {
            self.ended = true;
            length = 0;
        }
        let whole = length / from * from;
        let kind = self.to.sample_kind;
        self.middle.clear();
        match &mut self.resampler {
            Some(resampler) => {
                resampler.push(&self.input[..whole], self.from.sample_kind);
                if self.ended {
                    resampler.push(&vec![0; FLUSH * from], self.from.sample_kind);
                }
                let ratio = f64::from(self.to.sample_rate) / f64::from(self.from.sample_rate);
                // All that is in, with the little it had kept.
                let frames = ((whole / from + 4 * FLUSH) as f64 * ratio) as usize;
                let size = width(kind, self.from.channels);
                self.middle.resize(frames * size, 0);
                let made = resampler.produce(&mut self.middle, frames, kind);
                self.middle.truncate(made * size);
            }
            None => {
                for sample in self.input[..whole].chunks_exact(self.from.sample_kind.bytes()) {
                    let value = am_output::fmt::to_f32(sample, self.from.sample_kind);
                    let (bytes, _) = am_output::fmt::encode_f32(value, kind);
                    self.middle.extend_from_slice(&bytes[..kind.bytes()]);
                }
            }
        }
        self.input.copy_within(whole..length, 0);
        self.pending = length - whole;

        let frames = self.middle.len() / width(kind, self.from.channels);
        self.ready.clear();
        self.ready.resize(frames * width(kind, self.to.channels), 0);
        self.sent = 0;
        map_channels(
            &self.middle,
            frames,
            kind,
            usize::from(self.from.channels.count()).max(1),
            usize::from(self.to.channels.count()).max(1),
            &mut self.ready,
        );
        Ok(())
    }
}

impl TrackSource for Matched {
    fn describe(&self) -> String {
        self.source.describe()
    }

    fn quality(&self) -> SourceQuality {
        SourceQuality {
            codec: self.from.codec,
            bitrate: self.from.bitrate,
            dolby: self.from.dolby,
            ..self.to
        }
    }

    fn duration(&self) -> Option<Duration> {
        self.source.duration()
    }

    fn read(&mut self, out: &mut [u8]) -> Result<usize> {
        while self.sent == self.ready.len() {
            if self.ended {
                return Ok(0);
            }
            self.advance()?;
        }
        let count = out.len().min(self.ready.len() - self.sent);
        out[..count].copy_from_slice(&self.ready[self.sent..self.sent + count]);
        self.sent += count;
        Ok(count)
    }

    fn seek(&mut self, to: Duration) -> Result<()> {
        self.source.seek(to)?;
        self.resampler = resampler(&self.from, &self.to);
        self.pending = 0;
        self.ready.clear();
        self.sent = 0;
        self.ended = false;
        Ok(())
    }

    fn is_exhausted(&self) -> bool {
        self.ended && self.sent == self.ready.len()
    }

    fn loudness(&self) -> Option<Loudness> {
        self.source.loudness()
    }

    fn rules(&self) -> Rules {
        self.source.rules()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use am_core::Codec;

    /// A steady level: 0.25 on the left and -0.25 on the right.
    struct Steady {
        quality: SourceQuality,
        left: usize,
    }

    impl TrackSource for Steady {
        fn describe(&self) -> String {
            "steady".into()
        }
        fn quality(&self) -> SourceQuality {
            self.quality
        }
        fn duration(&self) -> Option<Duration> {
            None
        }
        fn read(&mut self, out: &mut [u8]) -> Result<usize> {
            // Odd sizes, so that frames arrive in pieces.
            let kind = self.quality.sample_kind;
            let mut all = Vec::new();
            for value in [0.25, -0.25] {
                let (bytes, _) = am_output::fmt::encode_f32(value, kind);
                all.extend_from_slice(&bytes[..kind.bytes()]);
            }
            let count = self.left.min(out.len()).min(1001);
            let done = self.left;
            for (index, byte) in out[..count].iter_mut().enumerate() {
                let at = (all.len() - done % all.len() + index) % all.len();
                *byte = all[at];
            }
            self.left -= count;
            Ok(count)
        }
        fn seek(&mut self, _to: Duration) -> Result<()> {
            Ok(())
        }
        fn is_exhausted(&self) -> bool {
            self.left == 0
        }
    }

    fn quality(kind: SampleKind, rate: u32) -> SourceQuality {
        SourceQuality::new(Codec::Alac, kind, rate, ChannelLayout::Stereo)
    }

    #[test]
    fn another_rate_and_depth_keep_length_and_level() {
        for (rate, to) in [(96_000, 44_100), (44_100, 48_000), (48_000, 48_000)] {
            let from = quality(SampleKind::S24, rate);
            let source = Steady {
                quality: from,
                left: rate as usize / 2 * 6,
            };
            let mut source = matched(Box::new(source), quality(SampleKind::S16, to));
            assert_eq!(source.quality().sample_rate, to);
            let (mut all, mut buffer) = (Vec::new(), vec![0; 4096]);
            loop {
                let read = source.read(&mut buffer).expect("read");
                if read == 0 {
                    break;
                }
                all.extend_from_slice(&buffer[..read]);
            }
            let frames = all.len() / 4;
            let wanted = to as usize / 2;
            assert!(frames.abs_diff(wanted) < 100, "{rate} to {to}: {frames}");
            let middle = frames / 2 * 4;
            let sample = |at: usize| i16::from_le_bytes([all[at], all[at + 1]]);
            assert!((i32::from(sample(middle)) - 8_192).abs() < 60);
            assert!((i32::from(sample(middle + 2)) + 8_192).abs() < 60);
        }
    }
}
