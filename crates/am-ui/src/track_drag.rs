//! Dragging a track to another place of a playlist.
//!
//! A press that moves more than a few points picks the row up. While it is
//! carried, the page scrolls by itself when the pointer nears the top or the
//! bottom edge: gently at first, then really fast, so a song can cross a long
//! playlist without the wheel. A line shows where the row would land, and
//! letting the pointer go applies the move.

use rust_glass::geometry::{Rect, Vec2};

/// Movement in points before a press turns into a drag.
pub(crate) const SLOP: f32 = 6.0;
/// Thickness of the edge zones that scroll the page by themselves.
const EDGE: f32 = 72.0;
/// Seconds inside a zone from the gentle speed to the top one.
const RAMP: f32 = 1.0;
/// Points per second when a zone is just entered: about four rows.
const BASE_SPEED: f32 = 220.0;
/// Points per second once the ramp is over: over a hundred rows at once.
const TOP_SPEED: f32 = 6000.0;
/// How far outside the rows a drop is still taken.
const REACH: f32 = 28.0;

/// The row carried between two frames of the interface.
#[derive(Debug, Clone)]
pub(crate) struct TrackDrag {
    /// Playlist page the row was picked up on.
    pub playlist: String,
    /// Place of the row in the list shown on the page.
    pub from: usize,
    /// Where the pointer sat inside the row, from its top.
    pub grab: f32,
    /// Seconds the pointer has spent in a scrolling zone without leaving one.
    pub zone: f32,
    /// Where the row would land now.
    pub target: usize,
}

impl TrackDrag {
    /// Signed points to scroll the page this frame: up near the top edge,
    /// down near the bottom one, nothing between the two. The speed starts
    /// gentle and grows with the time spent in the zone, the more the deeper
    /// the pointer sits in it, so a held drag reaches the top speed only
    /// after a moment and long lists stay under control.
    pub fn auto_scroll(&mut self, view: Rect, pointer_y: f32, dt: f32) -> f32 {
        let over_top = view.min.y + EDGE - pointer_y;
        let over_bottom = pointer_y - (view.max.y - EDGE);
        let (direction, closeness) = if over_top > 0.0 {
            (-1.0, (over_top / EDGE).min(1.0))
        } else if over_bottom > 0.0 {
            (1.0, (over_bottom / EDGE).min(1.0))
        } else {
            self.zone = 0.0;
            return 0.0;
        };
        self.zone += dt;
        let ramp = (self.zone / RAMP).min(1.0);
        // Quadratic ease-in: the first moments barely move, the end is fast.
        let speed = BASE_SPEED + (TOP_SPEED - BASE_SPEED) * ramp * ramp;
        direction * speed * (0.45 + 0.55 * closeness) * dt
    }
}

/// The place the row carried from `from` takes with the pointer at `pointer`,
/// counted once it has left its own: the edits remove it, then insert it
/// there. It lands before the first other row whose center is below. `rows`
/// are the rows of the page in order with their place in the list; the list
/// has `count` rows. `None` when the pointer is away from the rows, which
/// cancels the move instead of landing the row somewhere unexpected.
pub(crate) fn insertion(
    rows: &[(usize, Rect)],
    from: usize,
    pointer: Vec2,
    count: usize,
) -> Option<usize> {
    let first = rows.first()?.1;
    let last = rows.last()?.1;
    let reach = Rect {
        min: first.min,
        max: last.max,
    }
    .expand(REACH);
    if !reach.contains(pointer) {
        return None;
    }
    // Rows before the pointer, the carried one excluded: it lands among them.
    let before = rows
        .iter()
        .filter(|(index, row)| *index != from && row.center().y <= pointer.y)
        .count();
    Some(before.min(count.saturating_sub(1)))
}

/// Where the line that shows the landing place is drawn: over the top edge
/// of the row that will follow the moved one, or under the bottom edge of
/// the one it goes after. `None` when the row is already there.
pub(crate) fn line_y(rows: &[(usize, Rect)], from: usize, target: usize) -> Option<f32> {
    if target == from {
        return None;
    }
    if target < from {
        rows.iter()
            .find(|(i, _)| *i == target)
            .map(|(_, row)| row.min.y)
    } else {
        rows.iter()
            .find(|(i, _)| *i == target)
            .map(|(_, row)| row.max.y)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rust_glass::geometry::{rect, vec2};

    /// Rows of five songs, 48 points tall, one under the other.
    fn rows() -> Vec<(usize, Rect)> {
        (0..5)
            .map(|index| (index, rect(0.0, index as f32 * 48.0, 600.0, 48.0)))
            .collect()
    }

    fn view() -> Rect {
        rect(0.0, 0.0, 600.0, 500.0)
    }

    fn drag() -> TrackDrag {
        TrackDrag {
            playlist: "db:1".into(),
            from: 0,
            grab: 24.0,
            zone: 0.0,
            target: 0,
        }
    }

    /// Speed in points per second at `pointer_y` after `zone` seconds in it.
    fn speed(drag: &mut TrackDrag, zone: f32, pointer_y: f32) -> f32 {
        drag.zone = zone;
        drag.auto_scroll(view(), pointer_y, 1.0 / 60.0) * 60.0
    }

    #[test]
    fn the_page_scrolls_towards_the_edge_the_pointer_is_on() {
        let mut drag = drag();
        // Between the zones nothing moves.
        assert_eq!(drag.auto_scroll(view(), 250.0, 1.0 / 60.0), 0.0);
        // Near the top the page goes up, near the bottom down.
        assert!(speed(&mut drag, 0.0, 20.0) < 0.0);
        assert!(speed(&mut drag, 0.0, 480.0) > 0.0);
        // On the edge and past it the speed is the full one, not more.
        let on_edge = speed(&mut drag, 0.0, view().max.y);
        let beyond = speed(&mut drag, 0.0, view().max.y + 400.0);
        assert_eq!(on_edge, beyond);
    }

    #[test]
    fn the_speed_starts_gentle_and_grows_to_the_top_one() {
        let mut drag = drag();
        let entered = speed(&mut drag, 0.0, 480.0);
        assert!(entered > 0.0 && entered < 200.0, "start: {entered}");
        // Halfway through the ramp it is well under the top speed.
        let halfway = speed(&mut drag, RAMP * 0.5, 480.0);
        assert!(
            entered < halfway && halfway < TOP_SPEED * 0.725,
            "halfway: {halfway}"
        );
        // After the ramp it has reached the top speed and stops growing.
        let top = speed(&mut drag, RAMP, 480.0);
        let held = speed(&mut drag, 5.0 * RAMP, 480.0);
        assert!((top - held).abs() < 0.01, "end: {top} then {held}");
        assert!(top > 1500.0, "cruising speed: {top}");
    }

    #[test]
    fn leaving_the_zone_starts_the_speed_again() {
        let mut drag = drag();
        assert!(speed(&mut drag, 2.0 * RAMP, 480.0) > 1500.0);
        // Back between the zones the ramp forgets everything.
        assert_eq!(drag.auto_scroll(view(), 250.0, 1.0 / 60.0), 0.0);
        assert_eq!(drag.zone, 0.0);
        let again = speed(&mut drag, 0.0, 480.0);
        assert!(again < 200.0, "starting again: {again}");
    }

    #[test]
    fn the_row_lands_before_the_first_row_under_the_pointer() {
        let rows = rows();
        // The second row up before the first one.
        assert_eq!(insertion(&rows, 1, vec2(300.0, 10.0), 5), Some(0));
        // One place down, past the third row.
        assert_eq!(insertion(&rows, 1, vec2(300.0, 130.0), 5), Some(2));
        // Past the fourth one, and not yet past the last.
        assert_eq!(insertion(&rows, 1, vec2(300.0, 180.0), 5), Some(3));
        // Just under the last row it takes the last place there is.
        assert_eq!(insertion(&rows, 1, vec2(300.0, 250.0), 5), Some(4));
        // Over its own place nothing changes.
        assert_eq!(insertion(&rows, 2, vec2(300.0, 100.0), 5), Some(2));
        assert_eq!(insertion(&rows, 2, vec2(300.0, 140.0), 5), Some(2));
        // The last row over the first place.
        assert_eq!(insertion(&rows, 4, vec2(300.0, 10.0), 5), Some(0));
    }

    #[test]
    fn a_drop_away_from_the_rows_is_cancelled() {
        let rows = rows();
        assert_eq!(insertion(&rows, 1, vec2(300.0, -200.0), 5), None);
        assert_eq!(insertion(&rows, 1, vec2(300.0, 500.0), 5), None);
        assert_eq!(insertion(&rows, 1, vec2(-100.0, 100.0), 5), None);
        assert_eq!(insertion(&rows, 1, vec2(900.0, 100.0), 5), None);
        // No rows laid out at all: nowhere to land.
        assert_eq!(insertion(&[], 1, vec2(300.0, 100.0), 5), None);
    }

    #[test]
    fn the_line_sits_where_the_row_will_land() {
        let rows = rows();
        // Over another row: over its top edge.
        assert_eq!(line_y(&rows, 3, 0), Some(0.0));
        // Under another row: under its bottom edge.
        assert_eq!(line_y(&rows, 1, 3), Some(192.0));
        // One place down: under the next row.
        assert_eq!(line_y(&rows, 1, 2), Some(144.0));
        // In place: no line.
        assert_eq!(line_y(&rows, 2, 2), None);
    }

    /// What the page does with the answer: the row ends up on the line.
    #[test]
    fn the_moved_row_ends_where_the_line_was() {
        let rows = rows();
        for from in 0..5 {
            for step in 0..48 {
                let pointer = vec2(300.0, step as f32 * 5.0);
                let to = insertion(&rows, from, pointer, 5).expect("over the rows");
                let mut order: Vec<usize> = (0..5).collect();
                let moved = order.remove(from);
                order.insert(to, moved);
                let Some(line) = line_y(&rows, from, to) else {
                    assert_eq!(to, from);
                    continue;
                };
                // Every row above the line comes before the moved one.
                let above = rows
                    .iter()
                    .filter(|(i, row)| *i != from && row.center().y < line);
                assert_eq!(above.count(), to, "from {from} to {to}");
                assert_eq!(order[to], from);
            }
        }
    }
}
