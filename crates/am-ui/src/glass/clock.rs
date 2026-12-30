//! Tall, narrow digits drawn with a line of constant width. No interface font
//! has them, and stretching one would thicken only its horizontal strokes.

use std::f32::consts::{FRAC_PI_2, PI};

use rust_glass::prelude::*;
use rust_glass::Painter;

/// Width of a digit and of its line, for a height of 1.
const WIDTH: f32 = 0.25;
const LINE: f32 = 0.065;
const GAP: f32 = 0.115;
const COLON: f32 = 0.02;

/// A piece of a digit, in a box `WIDTH` wide and 1 tall.
#[derive(Clone, Copy)]
enum Stroke {
    Line(Vec2, Vec2),
    /// A quarter of a circle as wide as the digit, clockwise from the angle.
    Bend(Vec2, f32),
}

fn strokes(digit: char) -> Vec<Stroke> {
    use Stroke::{Bend, Line};
    let (w, r) = (WIDTH, WIDTH * 0.5);
    let m = 0.47;
    let line = |x: f32, y: f32, to_x: f32, to_y: f32| Line(vec2(x, y), vec2(to_x, to_y));
    // Quarters around a centre at height `y`, named by the corner they round.
    let top_left = |y: f32| Bend(vec2(r, y), PI);
    let top_right = |y: f32| Bend(vec2(r, y), PI + FRAC_PI_2);
    let low_right = |y: f32| Bend(vec2(r, y), 0.0);
    let low_left = |y: f32| Bend(vec2(r, y), FRAC_PI_2);
    let end = 1.0 - r;
    match digit {
        '0' => vec![
            top_left(r),
            top_right(r),
            line(w, r, w, end),
            low_right(end),
            low_left(end),
            line(0.0, r, 0.0, end),
        ],
        '1' => vec![
            line(w * 0.2, 0.16, w * 0.65, 0.0),
            line(w * 0.65, 0.0, w * 0.65, 1.0),
        ],
        '2' => vec![
            top_left(r),
            top_right(r),
            line(w, r, w, 0.34),
            line(w, 0.34, 0.0, 1.0),
            line(0.0, 1.0, w, 1.0),
        ],
        '3' => vec![
            top_left(r),
            top_right(r),
            line(w, r, w, m - r),
            low_right(m - r),
            top_right(m + r),
            line(w, m + r, w, end),
            low_right(end),
            low_left(end),
        ],
        '4' => vec![
            line(w * 0.6, 0.0, 0.0, 0.7),
            line(0.0, 0.7, w, 0.7),
            line(w * 0.78, 0.45, w * 0.78, 1.0),
        ],
        '5' => vec![
            line(0.0, 0.0, w, 0.0),
            line(0.0, 0.0, 0.0, m - 0.04),
            line(0.0, m - 0.04, r, m - 0.04),
            top_right(m - 0.04 + r),
            line(w, m - 0.04 + r, w, end),
            low_right(end),
            low_left(end),
        ],
        '6' => vec![
            top_left(r),
            top_right(r),
            line(0.0, r, 0.0, end),
            low_left(end),
            low_right(end),
            line(w, m + r, w, end),
            top_right(m + r),
            top_left(m + r),
        ],
        '7' => vec![line(0.0, 0.0, w, 0.0), line(w, 0.0, w * 0.3, 1.0)],
        '8' => vec![
            top_left(r),
            top_right(r),
            line(w, r, w, m - r),
            low_right(m - r),
            low_left(m - r),
            line(0.0, r, 0.0, m - r),
            top_left(m + r),
            top_right(m + r),
            line(w, m + r, w, end),
            low_right(end),
            low_left(end),
            line(0.0, m + r, 0.0, end),
        ],
        '9' => vec![
            top_left(r),
            top_right(r),
            line(0.0, r, 0.0, m + 0.06 - r),
            low_left(m + 0.06 - r),
            low_right(m + 0.06 - r),
            line(w, r, w, end),
            low_right(end),
            low_left(end),
        ],
        _ => Vec::new(),
    }
}

/// Draws `time` centred under `top`, fading from one color to the other. The
/// strokes overlap at every bend, so the colors have to be opaque.
pub(super) fn draw(
    painter: &mut Painter<'_>,
    time: &str,
    top: Vec2,
    height: f32,
    first: Color,
    second: Color,
) {
    let advance = |glyph: char| if glyph == ':' { COLON } else { WIDTH };
    let count = time.chars().count() as f32;
    let width: f32 = time.chars().map(advance).sum::<f32>() + GAP * (count - 1.0).max(0.0);
    let line = LINE * height;
    // Keeps the line inside the height.
    let tall = height - line;
    let shade = |y: f32| first.lerp(second, y.clamp(0.0, 1.0));
    let mut x = top.x - width * tall * 0.5;
    for glyph in time.chars() {
        let place = |point: Vec2| vec2(x, top.y + line * 0.5) + point * tall;
        if glyph == ':' {
            for y in [0.34, 0.66] {
                let dot = vec2(line * 1.35, line * 1.35);
                painter.fill(
                    Rect::from_center_size(place(vec2(COLON * 0.5, y)), dot),
                    Corner::Capsule,
                    shade(y),
                );
            }
        }
        for stroke in strokes(glyph) {
            match stroke {
                Stroke::Bend(centre, start) => {
                    let radius = WIDTH * 0.5;
                    let height = |angle: f32| centre.y + radius * angle.sin();
                    painter.arc(
                        place(centre),
                        // The painter keeps the line inside the radius.
                        radius * tall + line * 0.5,
                        line,
                        start,
                        FRAC_PI_2,
                        shade(height(start)),
                        shade(height(start + FRAC_PI_2)),
                    );
                }
                Stroke::Line(from, to) if from.x == to.x => {
                    let (above, below) = (place(from), place(to));
                    let half = line * 0.5;
                    painter.gradient(
                        rect(
                            above.x - half,
                            above.y - half,
                            line,
                            below.y - above.y + line,
                        ),
                        Corner::Capsule,
                        shade(from.y),
                        shade(to.y),
                        vec2(0.0, 1.0),
                    );
                }
                Stroke::Line(from, to) => {
                    // A slanted line has one color, so it is cut in a few.
                    let pieces = ((to.y - from.y).abs() / 0.17).ceil().max(1.0);
                    for piece in 0..pieces as usize {
                        let start = from.lerp(to, piece as f32 / pieces);
                        let end = from.lerp(to, (piece + 1) as f32 / pieces);
                        let color = shade((start.y + end.y) * 0.5);
                        painter.line(place(start), place(end), line, color);
                    }
                }
            }
        }
        x += (advance(glyph) + GAP) * tall;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_digit_stays_in_its_box() {
        for digit in '0'..='9' {
            let strokes = strokes(digit);
            assert!(!strokes.is_empty(), "{digit}");
            let r = WIDTH * 0.5;
            for stroke in strokes {
                let (low, high) = match stroke {
                    Stroke::Line(from, to) => (from.min(to), from.max(to)),
                    Stroke::Bend(centre, _) => (centre - Vec2::splat(r), centre + Vec2::splat(r)),
                };
                assert!(low.x >= -0.001 && high.x <= WIDTH + 0.001, "{digit}");
                assert!(low.y >= -0.001 && high.y <= 1.001, "{digit}");
            }
        }
    }
}
