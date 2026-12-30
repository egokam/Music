//! Greetings written by hand: each one is the path of the pen, so it can be
//! drawn while it is being written.
//!
//! Points are `x,y`; the pen runs through them in a smooth curve. `!` marks a
//! corner, `|` lifts the pen and `@x,y,r` is a circle.

use rust_glass::geometry::lerp;
use rust_glass::paint::Painter;
use rust_glass::prelude::*;

/// Joined letters: advance and path, with `y` going up from the baseline. Each
/// one starts where the previous one ends.
const LETTERS: &[(char, f32, &str)] = &[
    (
        'h',
        52.0,
        "14,30 24,70 23,97 14,92 10,60 8,0! 15,24 28,40 36,30 35,10 42,0 52,6",
    ),
    ('e', 33.0, "13,12 25,26 20,40 9,33 7,14 17,0 33,6"),
    ('l', 31.0, "13,30 24,70 23,97 14,92 10,55 11,14 19,0 31,6"),
    (
        'o',
        46.0,
        "6,20 13,36 26,40! 13,36 6,20 14,2 29,3 37,21 27,39 33,33 46,35",
    ),
    ('c', 34.0, "6,22 16,38 30,34! 16,38 6,22 10,3 20,0 34,6"),
    ('i', 28.0, "9,22 14,40! 11,14 17,0 28,6|16,58 17,59"),
    (
        'a',
        48.0,
        "6,22 16,38 32,36! 16,38 6,22 11,2 23,5 32,22 35,40! 32,12 38,0 48,6",
    ),
    (
        'b',
        46.0,
        "13,30 24,70 23,97 14,92 10,55 9,14 18,0 31,6 36,22 28,38 30,30 46,34",
    ),
    (
        'n',
        52.0,
        "7,24 12,38 15,28 12,0! 18,25 29,40 36,30 35,10 41,0 52,6",
    ),
    (
        'm',
        74.0,
        "7,24 12,38 15,28 12,0! 18,25 28,40 35,30 33,0! 39,25 50,40 57,30 56,10 63,0 74,6",
    ),
    (
        'j',
        28.0,
        "9,22 15,40! 11,0 5,-32 -7,-42 -11,-30 4,-12 28,6|17,58 18,59",
    ),
    (
        'u',
        50.0,
        "9,22 13,40! 10,14 17,0 29,10 36,40! 33,12 39,0 50,6",
    ),
    ('r', 40.0, "8,24 12,43 17,35 28,37 26,14 31,0 40,6"),
    (
        'p',
        53.0,
        "8,22 14,40! 9,-42! 14,16 28,40 37,29 36,10 42,0 53,6",
    ),
    (
        'á',
        48.0,
        "6,22 16,38 32,36! 16,38 6,22 11,2 23,5 32,22 35,40! 32,12 38,0 48,6|24,54 33,70",
    ),
];

/// Characters written on their own, in a box of 100 by 100 with `y` going down.
const SIGNS: &[(char, &str)] = &[
    ('你', "30,8 22,30 8,52|20,36 20,95|48,8 44,24 34,42|44,26 90,26! 84,42|65,28 65,88! 55,82|50,50 46,64 35,80|79,50 88,64 95,78"),
    ('好', "26,8 13,56! 44,88|42,32 33,64 8,92|4,38 50,34|56,16 90,16! 73,38|73,38 77,66 73,92 60,86|50,56 98,54"),
    ('こ', "25,22 50,19 74,23 62,34|24,64 32,83 56,88 80,84"),
    ('ん', "54,8 34,50 14,90! 34,56 48,55 52,76 64,88 80,78 90,56"),
    ('に', "22,14 16,50 20,88! 28,72|46,28 66,26 82,30|44,64 50,80 66,84 86,80"),
    ('ち', "16,30 50,28 82,22|46,8 37,38 26,62! 46,50 70,49 82,65 72,83 44,92"),
    ('は', "20,12 14,50 18,88! 26,72|42,34 66,34 90,30|68,10 69,50 66,78 52,88 42,79 53,68 74,74 90,88"),
    ('안', "@30,28,18|68,6 68,58|68,32 86,32|24,66 24,90! 80,90"),
    ('녕', "14,10 14,40! 44,38|50,16 70,16|50,30 70,30|72,6 72,56|@46,78,16"),
    ('하', "26,10 42,10|12,25 56,25|@34,57,18|72,6 72,94|72,46 92,46"),
    ('세', "28,16 24,50 8,78|26,46 46,74|42,42 58,42|60,10 60,90|80,6 80,94"),
    ('요', "@50,28,20|38,54 38,78|62,54 62,78|8,80 92,80"),
];

/// Russian joined letters share their shape with these Latin ones.
const CYRILLIC: &[(char, char)] = &[
    ('п', 'n'),
    ('р', 'p'),
    ('и', 'u'),
    ('в', 'b'),
    ('е', 'e'),
    ('т', 'm'),
];

/// Slant and widening of the joined letters.
const SLANT: f32 = 0.22;
const STRETCH: f32 = 1.3;
/// Distance between two signs.
const SIGN_ADVANCE: f32 = 108.0;
/// Pieces a curve is drawn with between two points.
const STEPS: usize = 12;
/// Length of path a lift of the pen is worth, as a pause.
const LIFT: f32 = 26.0;
/// Width of the line, in the units of the paths.
const WIDTH: f32 = 6.6;

/// A greeting ready to be drawn.
#[derive(Default)]
pub(super) struct Ink {
    strokes: Vec<Vec<Vec2>>,
    bounds: Rect,
    /// Length of the whole path, pauses included.
    pub(super) length: f32,
}

type Knot = (Vec2, bool);

fn knots(path: &str) -> Vec<Knot> {
    let numbers = |text: &str| -> Vec<f32> {
        text.split(',')
            .filter_map(|number| number.parse().ok())
            .collect()
    };
    if let Some(circle) = path.strip_prefix('@') {
        let [x, y, r] = numbers(circle)[..] else {
            return Vec::new();
        };
        return (0..=12)
            .map(|step| {
                let angle = (step % 12) as f32 * std::f32::consts::TAU / 12.0;
                (vec2(x + r * angle.sin(), y - r * angle.cos()), false)
            })
            .collect();
    }
    path.split_whitespace()
        .filter_map(|point| {
            let corner = point.ends_with('!');
            match numbers(point.trim_end_matches('!'))[..] {
                [x, y] => Some((vec2(x, y), corner)),
                _ => None,
            }
        })
        .collect()
}

/// Evens out the bends between knots, leaving the ends in place. Letters need
/// it: their knots are few and the pen turns tightly around them.
fn relax(line: Vec<Vec2>) -> Vec<Vec2> {
    const SPACING: f32 = 2.5;
    const PASSES: usize = 6;
    let Some(&last) = line.last() else {
        return line;
    };
    let mut even = vec![line[0]];
    let mut left = SPACING;
    for pair in line.windows(2) {
        let length = (pair[1] - pair[0]).length();
        let mut at = left;
        while at < length {
            even.push(pair[0].lerp(pair[1], at / length));
            at += SPACING;
        }
        left = at - length;
    }
    even.push(last);
    for _ in 0..PASSES {
        let before = even.clone();
        for index in 1..even.len() - 1 {
            even[index] = before[index] * 0.5 + (before[index - 1] + before[index + 1]) * 0.25;
        }
    }
    even
}

/// The curve through the knots, broken at the corners.
fn smooth(knots: &[Knot], joined: bool) -> Vec<Vec2> {
    let mut line = Vec::new();
    let mut add = |run: &[Vec2]| {
        let mut part = Vec::new();
        curve(run, &mut part);
        line.extend(if joined { relax(part) } else { part });
    };
    let mut run: Vec<Vec2> = Vec::new();
    for &(point, corner) in knots {
        run.push(point);
        if corner && run.len() > 1 {
            add(&run);
            run = vec![point];
        }
    }
    add(&run);
    line
}

/// A centripetal Catmull-Rom spline, which never overshoots between knots.
fn curve(run: &[Vec2], line: &mut Vec<Vec2>) {
    let (Some(&first), Some(&last)) = (run.first(), run.last()) else {
        return;
    };
    if run.len() == 1 {
        return;
    }
    let closed = run.len() > 3 && (first - last).length() < 0.01;
    let before = if closed {
        run[run.len() - 2]
    } else {
        first * 2.0 - run[1]
    };
    let after = if closed {
        run[1]
    } else {
        last * 2.0 - run[run.len() - 2]
    };
    let mut points = vec![before];
    points.extend_from_slice(run);
    points.push(after);
    let gap = |a: Vec2, b: Vec2| (b - a).length().sqrt().max(1e-3);
    for four in points.windows(4) {
        let [a, b, c, d] = four else { continue };
        let (a, b, c, d) = (*a, *b, *c, *d);
        let t1 = gap(a, b);
        let t2 = t1 + gap(b, c);
        let t3 = t2 + gap(c, d);
        let mix =
            |p: Vec2, q: Vec2, from: f32, to: f32, t: f32| p.lerp(q, (t - from) / (to - from));
        for step in 0..=STEPS {
            let t = lerp(t1, t2, step as f32 / STEPS as f32);
            let (ab, bc, cd) = (
                mix(a, b, 0.0, t1, t),
                mix(b, c, t1, t2, t),
                mix(c, d, t2, t3, t),
            );
            line.push(mix(
                mix(ab, bc, 0.0, t2, t),
                mix(bc, cd, t1, t3, t),
                t1,
                t2,
                t,
            ));
        }
    }
}

fn joined(word: &str) -> Option<Vec<Vec<Vec2>>> {
    let shift = |knots: Vec<Knot>, x: f32| -> Vec<Knot> {
        knots
            .into_iter()
            .map(|(point, corner)| (point + vec2(x, 0.0), corner))
            .collect()
    };
    let mut pen: Vec<Knot> = vec![(vec2(-6.0, -1.0), false)];
    let mut marks = Vec::new();
    let mut x = 0.0;
    for letter in word.chars() {
        let letter = CYRILLIC
            .iter()
            .find(|(cyrillic, _)| *cyrillic == letter)
            .map_or(letter, |(_, latin)| *latin);
        let (_, advance, path) = LETTERS.iter().find(|entry| entry.0 == letter)?;
        let mut parts = path.split('|');
        pen.extend(shift(knots(parts.next()?), x));
        marks.extend(parts.map(|mark| shift(knots(mark), x)));
        x += advance;
    }
    // Dots and accents come after the word, as when writing by hand.
    let slanted = |knots: Vec<Knot>| -> Vec<Vec2> {
        let shaped: Vec<Knot> = knots
            .into_iter()
            .map(|(p, corner)| (vec2(p.x * STRETCH + p.y * SLANT, -p.y), corner))
            .collect();
        smooth(&shaped, true)
    };
    Some(std::iter::once(pen).chain(marks).map(slanted).collect())
}

fn signs(word: &str) -> Vec<Vec<Vec2>> {
    let mut strokes = Vec::new();
    for (index, sign) in word.chars().enumerate() {
        let Some((_, path)) = SIGNS.iter().find(|entry| entry.0 == sign) else {
            continue;
        };
        let origin = vec2(index as f32 * SIGN_ADVANCE, 0.0);
        strokes.extend(path.split('|').map(|stroke| {
            smooth(&knots(stroke), false)
                .into_iter()
                .map(|point| point + origin)
                .collect()
        }));
    }
    strokes
}

impl Ink {
    pub(super) fn new(word: &str) -> Self {
        let strokes = joined(word).unwrap_or_else(|| signs(word));
        let mut points = strokes.iter().flatten().copied();
        let first = points.next().unwrap_or(Vec2::ZERO);
        let (min, max) = points.fold((first, first), |(min, max), p| (min.min(p), max.max(p)));
        let length = strokes
            .iter()
            .map(|stroke| {
                LIFT + stroke
                    .windows(2)
                    .map(|p| (p[1] - p[0]).length())
                    .sum::<f32>()
            })
            .sum();
        Self {
            strokes,
            bounds: Rect { min, max },
            length,
        }
    }

    /// The largest scale at which the greeting fits `space`.
    pub(super) fn scale(&self, space: Vec2) -> f32 {
        // A short word is not blown up to the full width.
        (space.x / self.bounds.width().max(1.0)).min(space.y / 100.0)
    }

    /// The area covered around `center`.
    pub(super) fn area(&self, center: Vec2, scale: f32) -> Rect {
        Rect::from_center_size(center, self.bounds.size() * scale).expand(WIDTH * scale)
    }

    /// Draws the first `written` of the path, from 0 to 1. The color has to be
    /// opaque: the pieces overlap.
    pub(super) fn draw(
        &self,
        painter: &mut Painter,
        center: Vec2,
        scale: f32,
        written: f32,
        color: Color,
    ) {
        let middle = self.bounds.center();
        let place = |point: Vec2| center + (point - middle) * scale;
        let mut left = self.length * written;
        for stroke in &self.strokes {
            for pair in stroke.windows(2) {
                if left <= 0.0 {
                    return;
                }
                let length = (pair[1] - pair[0]).length();
                let end = if length > left {
                    pair[0].lerp(pair[1], left / length)
                } else {
                    pair[1]
                };
                painter.line(place(pair[0]), place(end), WIDTH * scale, color);
                left -= length;
            }
            left -= LIFT;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_greeting_has_all_its_signs() {
        for greeting in super::super::texts::GREETINGS {
            let known = |sign: char| {
                LETTERS.iter().any(|entry| entry.0 == sign)
                    || SIGNS.iter().any(|entry| entry.0 == sign)
                    || CYRILLIC.iter().any(|entry| entry.0 == sign)
            };
            assert!(greeting.word.chars().all(known), "{}", greeting.word);
            let ink = Ink::new(greeting.word);
            assert!(ink.strokes.iter().all(|stroke| stroke.len() > 1));
            assert!(ink.length > 200.0 && ink.length.is_finite());
        }
    }
}
