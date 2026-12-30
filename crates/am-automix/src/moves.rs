//! What the hands do in each kind of mix. The times are bars of the mix,
//! turned into seconds by [`Moment::time`].

use crate::knobs::{Knobs, Lane};
use crate::plan::{crowded, hidden, Style, View};
use crate::render::Score;
use crate::song::Cut;

/// The two songs at the moment of the mix.
pub(crate) struct Moment<'a> {
    pub old: &'a View,
    pub new: &'a View,
    /// The bar of each with which the mix begins.
    pub current: i64,
    pub next: i64,
    /// Bars until the next song has the bass, and bars of the whole mix.
    pub swap: i64,
    pub bars: i64,
    /// Bars of the current song, and how many, that are heard again and again
    /// in its place: after the swap, or for the whole loop.
    pub held: Option<(i64, i64)>,
    /// The second at which a bar of the mix begins.
    pub time: &'a dyn Fn(f64) -> f64,
}

impl Moment<'_> {
    fn mean(&self, bars: std::ops::Range<i64>, get: impl Fn(i64) -> f32) -> f32 {
        let count = (bars.end - bars.start).max(1) as f32;
        bars.map(get).sum::<f32>() / count
    }

    /// How much the current song sings in some bars of the mix.
    fn voices(&self, bars: std::ops::Range<i64>) -> f32 {
        self.mean(bars, |bar| self.old.voice(self.current + bar))
    }
}

pub(crate) fn score(style: Style, moment: &Moment) -> Score {
    match style {
        Style::Build => build(moment),
        Style::Loop => held(moment),
        _ => swap(moment),
    }
}

/// The next song shows up without bass, more and more open, and takes the bass
/// from the current one, which goes on over it, thinner and thinner.
fn swap(moment: &Moment) -> Score {
    let t = moment.time;
    let (takes, ends) = (moment.swap as f64, moment.bars as f64);
    let mut new = Knobs {
        bass: Lane::still(-1.0).jump(t(takes), 0.0),
        ..Default::default()
    };
    let (cuts, first) = beginning(moment);
    let (one, other) = ((moment.old, moment.current), (moment.new, moment.next));
    // How closed the wall is at first and half way, and how loud it is behind
    // it: less when both of them sing.
    let behind = hidden(one, other, moment.swap);
    let (closed, half, full) = if behind {
        (-0.7, -0.6, 0.75)
    } else {
        (-0.5, -0.2, 1.0)
    };
    // How many bars of the next song there are to show.
    let shown = (moment.swap - first) as f64;
    let bright = moment.mean(first..moment.swap, |bar| {
        moment.new.bar(moment.next + bar).high
    });
    // The gaps are filled by the current song.
    let strong = moment.mean(0..4, |bar| moment.old.bar(moment.current + bar).bass);
    let whole = shown >= takes && takes >= 8.0;
    if whole && bright > -20.0 && strong > -8.0 {
        // In pieces first, then from behind a wall that opens.
        let unit = if takes >= 16.0 { 2.0 } else { 1.0 };
        let mut volume = Lane::still(1.0);
        for piece in [0.5, 1.5] {
            volume = volume
                .jump(t(piece * unit), 0.0)
                .jump(t((piece + 0.5) * unit), 1.0);
        }
        new.volume = volume
            .jump(t(2.5 * unit), 0.0)
            .to(t(3.5 * unit), full)
            .to(t(takes * 0.8), full)
            .to(t(takes), 1.0);
        new.filter = Lane::still(0.0)
            .to(t(2.5 * unit), 0.0)
            .to(t(3.0 * unit), closed)
            .to(t(takes * 0.65), half)
            .to(t(takes), 0.0);
    } else if whole && !behind && strong > -8.0 {
        // A taste of it, then all of it behind a wall that opens.
        new.volume = Lane::still(0.0)
            .jump(t(1.0), 1.0)
            .jump(t(2.0), 0.0)
            .jump(t(3.0), 1.0);
        new.filter = Lane::still(0.0)
            .to(t(2.0), 0.0)
            .jump(t(3.0), -0.7)
            .to(t(takes * 0.65), half)
            .to(t(takes), 0.0);
    } else {
        let from = first as f64;
        new.volume = Lane::still(0.0)
            .to(t(from), 0.0)
            .to(t(from + shown * 0.25), full)
            .to(t(from + shown * 0.8), full)
            .to(t(takes), 1.0);
        new.filter = Lane::still(closed)
            .to(t(from), closed)
            .to(t(from + shown * 0.5), half)
            .to(t(takes), 0.0);
    }

    let mut old = Knobs {
        bass: Lane::still(0.0).jump(t(takes), -1.0),
        ..Default::default()
    };
    let sings = moment.voices(moment.swap..moment.bars);
    let after = ends - takes;
    let mut rings = 0.6;
    if moment.held.is_some() || sings <= 0.3 {
        // Music alone: thinner and thinner under the next song.
        old.filter = Lane::still(0.0).jump(t(takes), 0.33).to(t(ends), 0.95);
        old.volume = Lane::still(1.0).ease(t(ends - after * 0.35), t(ends), 0.0);
    } else if crowded(one, other, moment.swap, moment.bars) {
        // Where there are words in both, the old ones go at once.
        old.filter = Lane::still(0.0).jump(t(takes), 0.45).to(t(ends), 0.85);
        old.volume = Lane::still(1.0).ease(t(takes + after * 0.25), t(ends), 0.0);
        rings = 0.8;
    } else {
        // Its words stay in front, over the beat of the next song.
        old.filter = Lane::still(0.0)
            .jump(t(takes), 0.25)
            .to(t(ends - after * 0.3), 0.45)
            .to(t(ends), 0.8);
        old.volume = Lane::still(1.0).ease(t(ends - 1.0), t(ends), 0.0);
    }
    old.reverb = Lane::still(0.0)
        .to(t(ends - after * 0.4), 0.0)
        .to(t(ends - 0.25), rings);
    // A breath before the next song comes in in full.
    let falls = moment.new.bar(moment.next + moment.swap).drop > 0.6;
    if falls && moment.old.voice(moment.current + moment.swap - 1) < 0.4 {
        let breath = takes - 0.25;
        let volume = std::mem::take(&mut old.volume);
        let rest = volume.after(t(takes));
        old.volume = Lane::still(1.0)
            .jump(t(breath), 0.0)
            .jump(t(takes), 1.0)
            .then(rest);
        let room = std::mem::take(&mut old.reverb).after(t(takes));
        old.reverb = Lane::still(0.0)
            .to(t(breath - 0.5), 0.0)
            .to(t(breath), 0.5)
            .to(t(takes), 0.0)
            .then(room);
    }
    let at = |bar: i64| moment.old.grid.at(bar as f64);
    let held = moment.held.map(|(start, long)| {
        let first = moment.current + moment.swap;
        let places = (first..moment.current + moment.bars).step_by(long as usize);
        let cuts = places.map(|bar| Cut {
            at: at(bar),
            from: at(start),
        });
        cuts.collect()
    });
    Score {
        knobs: [old, new],
        cuts: [held.unwrap_or_default(), cuts],
        ..Default::default()
    }
}

/// The bars before the next song begins are made of a piece of it, heard again
/// and again. Also tells the first bar of the mix in which there is something
/// of it.
fn beginning(moment: &Moment) -> (Vec<Cut>, i64) {
    let new = moment.new;
    let waits = new.waits(moment.next);
    let first = moment.next + waits;
    let begins = new.begins;
    let Some((_, long)) = new.piece.filter(|_| first < begins) else {
        return (Vec::new(), waits.min(moment.swap));
    };
    // The last piece ends where the song begins.
    let at = |bar: i64| new.grid.at(bar as f64);
    let bars = (first..begins).filter(|bar| *bar == first || (bar - begins) % long == 0);
    let mut cuts: Vec<Cut> = bars
        .filter_map(|bar| {
            Some(Cut {
                at: at(bar),
                from: at(new.heard(bar)?),
            })
        })
        .collect();
    // Then the song itself.
    cuts.push(Cut {
        at: at(begins),
        from: at(begins),
    });
    (cuts, waits)
}

/// The current song is cut and only its room is left; it comes back from
/// behind a wall, without bass, and rises with the next one up to the bar in
/// which that drops.
fn build(moment: &Moment) -> Score {
    let ends = moment.bars as f64;
    let unit = ends / 16.0;
    let t = |bar: f64| (moment.time)(bar * unit);
    let mut old = Knobs {
        volume: Lane::still(1.0)
            .jump(t(1.5), 0.0)
            .jump(t(4.0), 1.0)
            .ease(t(15.5), t(16.0), 0.0),
        bass: Lane::still(0.0).jump(t(4.0), -1.0),
        filter: Lane::still(0.0)
            .to(t(1.5), 0.0)
            .to(t(2.0), -1.0)
            .jump(t(4.0), -0.66)
            .to(t(16.0), 0.55),
        reverb: Lane::still(0.0)
            .to(t(1.5), 0.7)
            .to(t(4.0), 0.0)
            .to(t(15.5), 1.0),
        ..Default::default()
    };
    let mut new = Knobs {
        volume: Lane::still(0.0).jump(t(1.5), 1.0),
        bass: Lane::still(-1.0).jump(t(4.0), 1.0).to(t(16.0), 0.0),
        filter: Lane::still(-0.7).to(t(1.5), -0.7).to(t(2.0), 0.0),
        ..Default::default()
    };
    let alone = moment.mean(1..moment.swap, |bar| {
        moment.new.bar(moment.next + bar).middle
    });
    if alone < -3.0 {
        // The next one is still too quiet to be left alone: the wall closes
        // over the current one, instead of a cut.
        old.volume = Lane::still(1.0).ease(t(15.5), t(16.0), 0.0);
        old.filter = Lane::still(0.0).to(t(4.0), -0.66).to(t(16.0), 0.55);
        old.reverb = Lane::still(0.0)
            .to(t(2.0), 0.0)
            .to(t(4.0), 0.35)
            .to(t(8.0), 0.1)
            .to(t(15.5), 1.0);
        new.volume = Lane::still(0.0).to(t(2.0), 1.0);
        new.filter = Lane::still(0.0);
    }
    Score {
        knobs: [old, new],
        ..Default::default()
    }
}

/// Some bars of the current song again and again, then shorter and shorter
/// pieces of them, until the next one takes its place.
fn held(moment: &Moment) -> Score {
    let t = moment.time;
    let ends = moment.bars as f64;
    let (start, long) = moment.held.unwrap_or((moment.current, 1));
    let at = |bar: i64, into: f64| moment.old.grid.at(bar as f64 + into);
    let mut cuts = Vec::new();
    let mut bar = 0.0;
    while bar < ends {
        cuts.push(Cut {
            at: at(moment.current, bar),
            from: at(start, 0.0),
        });
        let left = ends - bar;
        bar += match left {
            left if left > ends * 0.5 => (long as f64).min(left - ends * 0.5),
            left if left > ends * 0.25 => 1.0,
            left if left > ends * 0.125 => 0.5,
            left if left > 0.5 => 0.25,
            _ => 0.125,
        };
    }
    // The next song has the bass as soon as it plays any.
    let strong = |bar: i64| moment.new.bar(moment.next + bar).bass > -8.0;
    let takes = (2..moment.bars).find(|bar| strong(*bar));
    let takes = takes.unwrap_or(moment.bars) as f64;
    let thins = takes.max(ends * 0.25).min(ends * 0.75);
    let old = Knobs {
        volume: Lane::still(1.0).jump(t(ends), 0.0),
        bass: Lane::still(0.0).jump(t(thins), -1.0),
        filter: Lane::still(0.0).ease(t(ends * 0.45), t(ends), 0.8),
        reverb: Lane::still(0.0)
            .to(t(ends * 0.4), 0.0)
            .to(t(ends - 0.25), 0.9),
        ..Default::default()
    };
    // At another tempo, it waits for the two to be nearer.
    let far = {
        let (first, last) = (t(1.0) - t(0.0), t(ends) - t(ends - 1.0));
        (first / last - 1.0).abs() > 0.12
    };
    let (pieces, first) = beginning(moment);
    let waits = (first as f64).max(if far { ends * 0.2 } else { 0.0 });
    let opens = waits + if far { ends * 0.4 } else { 2.0 };
    let new = Knobs {
        bass: Lane::still(-1.0).jump(t(thins), 0.0),
        volume: Lane::still(0.0).to(t(waits), 0.0).to(t(waits + 1.0), 1.0),
        filter: Lane::still(-0.5).to(t(waits), -0.5).to(t(opens), 0.0),
        ..Default::default()
    };
    Score {
        knobs: [old, new],
        cuts: [cuts, pieces],
        ..Default::default()
    }
}

/// One goes away while the other comes in. With words up to the last moment,
/// they are left to ring.
pub(crate) fn fade(length: f64, rings: bool, beats: bool) -> Score {
    if length < 4.0 {
        let old = Lane::still(1.0).ease(0.0, length, 0.0);
        let new = Lane::still(0.0).to(length * 0.5, 1.0);
        return volumes(old, new);
    }
    let old = Knobs {
        volume: Lane::still(1.0).ease(length * 0.35, length, 0.0),
        filter: Lane::still(0.0).to(length * 0.3, 0.0).to(length, 0.5),
        reverb: Lane::still(0.0)
            .to(length * 0.3, 0.0)
            .to(length * 0.9, if rings { 0.7 } else { 0.4 }),
        echo: Lane::still(0.0)
            .to(length * 0.4, 0.0)
            .to(length * 0.7, if rings && beats { 0.4 } else { 0.0 }),
        ..Default::default()
    };
    let new = Knobs {
        volume: Lane::still(0.0).ease(0.0, length * 0.55, 1.0),
        filter: Lane::still(-0.55).to(length * 0.55, 0.0),
        ..Default::default()
    };
    Score {
        knobs: [old, new],
        ..Default::default()
    }
}

pub(crate) fn joined(length: f64) -> Score {
    volumes(
        Lane::still(1.0).to(length, 0.0),
        Lane::still(0.0).to(length, 1.0),
    )
}

fn volumes(old: Lane, new: Lane) -> Score {
    let knobs = [old, new].map(|volume| Knobs {
        volume,
        ..Default::default()
    });
    Score {
        knobs,
        ..Default::default()
    }
}
