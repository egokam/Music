//! A single line of titles that scrolls slowly when it does not fit, with faded
//! edges, and whose names can be clicked.

use rust_glass::context::Cursor;
use rust_glass::paint::Feather;
use rust_glass::prelude::*;

/// Points per second the line travels.
const SPEED: f64 = 26.0;
/// Seconds the start of the line rests before moving again.
const REST: f64 = 2.5;
/// Empty space between the end of the line and its next copy.
const GAP: f32 = 48.0;
/// Width of the faded edges.
const FADE: f32 = 20.0;
/// How much a name grows under the pointer.
const GROW: f32 = 0.05;

/// A piece of the line. `link` marks the ones that can be clicked.
pub(super) struct Segment {
    pub text: String,
    pub link: bool,
}

impl Segment {
    pub fn link(text: impl Into<String>) -> Self {
        Self {
            text: text.into(),
            link: true,
        }
    }

    pub fn plain(text: impl Into<String>) -> Self {
        Self {
            text: text.into(),
            link: false,
        }
    }
}

#[derive(Clone, Default)]
struct Scroll {
    line: String,
    elapsed: f64,
    seen: f64,
}

/// Draws the segments on one line inside `area`, centred when they fit and
/// `centred` is set. Returns the index of the clicked segment.
pub(super) fn line(
    ui: &mut Ui,
    key: &str,
    area: Rect,
    segments: &[Segment],
    style: &TextStyle,
    color: Color,
    centred: bool,
) -> Option<usize> {
    let layouts: Vec<_> = segments
        .iter()
        .map(|segment| ui.layout_text(&segment.text, style))
        .collect();
    let width: f32 = layouts.iter().map(|layout| layout.size.x).sum();
    let overflows = width > area.width();
    let id = ui.make_id(key);

    // The clock stops while the pointer is over the line, so that a name can be
    // clicked without chasing it.
    let hovered = ui.interact(id.with("line"), area, Sense::Hover).hovered;
    let text: String = segments.iter().map(|s| s.text.as_str()).collect();
    let now = ui.ctx.time;
    let mut scroll: Scroll = ui.ctx.get(id);
    if scroll.line != text {
        scroll = Scroll {
            line: text,
            elapsed: 0.0,
            seen: now,
        };
    }
    if !hovered {
        scroll.elapsed += (now - scroll.seen).clamp(0.0, 0.1);
    }
    scroll.seen = now;

    let travel = width + GAP;
    let offset = if overflows {
        let cycle = REST + f64::from(travel) / SPEED;
        ((scroll.elapsed % cycle - REST).max(0.0) * SPEED) as f32
    } else {
        0.0
    };
    ui.ctx.set(id, scroll);
    if overflows && !hovered {
        ui.ctx
            .request_repaint_after(std::time::Duration::from_millis(33));
    }

    // Room above and below for the glow and the growth.
    let visible = rect(
        area.min.x,
        area.min.y - 6.0,
        area.width(),
        area.height() + 12.0,
    );
    let old_mask = ui.mask;
    if overflows {
        // The left edge fades in only once the line has started to move.
        let feather = Feather {
            left: FADE
                * (offset / FADE)
                    .min((travel - offset) / FADE)
                    .clamp(0.0, 1.0),
            top: 0.0,
            right: FADE,
            bottom: 0.0,
        };
        ui.mask = ui.painter().add_mask(visible, 0.0, false, feather);
    }

    let start = if overflows {
        area.min.x - offset
    } else if centred {
        area.center().x - width * 0.5
    } else {
        area.min.x
    };
    let copies: &[f32] = if overflows { &[0.0, 1.0] } else { &[0.0] };
    let mut clicked = None;
    for &copy in copies {
        let mut x = start + copy * travel;
        for (index, (segment, layout)) in segments.iter().zip(&layouts).enumerate() {
            let position = vec2(x, area.min.y);
            x += layout.size.x;
            let bounds = rect(position.x, position.y, layout.size.x, layout.size.y);
            let shown = bounds.intersect(visible);
            if shown.width() <= 0.0 {
                continue;
            }
            let mut grow = 0.0;
            if segment.link {
                let link = id.with((index, copy > 0.0));
                let response = ui.interact(link, shown, Sense::Click);
                ui.ctx.focusable(response.id);
                ui.ctx.access_label(response.id, &segment.text);
                if response.hovered {
                    ui.ctx.cursor = Cursor::Pointer;
                }
                if response.clicked {
                    clicked = Some(index);
                }
                grow = ui
                    .ctx
                    .animate_bool(response.id, response.hovered, Tuning::SNAP);
                ui.focus_ring(response.id, shown, Corner::Radius(4.0));
            }
            let scale = 1.0 + GROW * grow;
            let origin = bounds.center();
            let bright = crate::song_tone::text(ui.surface.text_color());
            let mut painter = ui.painter();
            painter.clip = painter.clip.intersect(visible);
            if grow > 0.01 {
                // A halo made of faint copies of the letters themselves.
                for (radius, alpha) in [(1.0, 0.16), (2.4, 0.07)] {
                    for step in 0..8 {
                        let angle = step as f32 * std::f32::consts::FRAC_PI_4;
                        let shift = vec2(angle.cos(), angle.sin()) * radius;
                        painter.text_scaled(
                            position + shift,
                            layout,
                            bright.alpha(alpha * grow),
                            scale,
                            origin + shift,
                        );
                    }
                }
            }
            let ink = if grow > 0.5 { bright } else { color };
            painter.text_scaled(position, layout, ink, scale, origin);
        }
    }
    ui.mask = old_mask;
    clicked
}
