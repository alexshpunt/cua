// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Aleksandr Shpuntenko

//! What an agent does, as marks on the desktop: which marks show at a given time,
//! where the cursor rests and what a mark may draw on its window. Pure state on
//! the publisher's clock. Marks are private details: they never reach a snapshot.

use cua_driver_contract::{
    DesktopActivityMark as Mark, DesktopActivityMarkKind as Kind,
    DesktopActivityMarkResult as Outcome, DesktopActivityRect,
};
use cursor_overlay::activity::ActivityRect;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;

/// A mark stays at least this long, however fast the call is.
pub(super) const MIN_MS: u64 = 1_200;
/// The longest a first draw can move the start of a mark.
const DRAW_DELAY_MS: u64 = 500;
/// A finished mark stays this much after a call that outlived the minimum.
const LINGER_MS: u64 = 250;
/// The cursor leaves this long after the last action.
pub(super) const CURSOR_MS: u64 = 3_000;
/// An action that has not been refused by now has moved the cursor.
const COMMIT_MS: u64 = 300;
/// Faded boxes of earlier actions.
const TRAIL: usize = 3;
/// Steps of one agent that the list shows.
pub(super) const KEEP: usize = 5;
/// Slack between the observed window bounds and the current frame.
const SAME_FRAME: i64 = 2;

#[derive(Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Entry {
    pub(super) id: u64,
    pub(super) mark: Mark,
    pub(super) start: u64,
    pub(super) end: Option<u64>,
    pub(super) result: Option<Outcome>,
    pub(super) final_label: Option<String>,
}

impl Entry {
    pub(super) fn label(&self) -> &str {
        self.final_label.as_deref().unwrap_or(&self.mark.label)
    }

    /// The label with the window it concerns, for the list of steps.
    pub(super) fn step(&self) -> String {
        match &self.mark.window_name {
            Some(name) if self.mark.rect.is_some() || self.mark.point.is_some() => {
                format!("{} in {name}", self.label())
            }
            _ => self.label().to_owned(),
        }
    }

    pub(super) fn state(&self) -> &'static str {
        match self.result {
            None => "Now",
            Some(Outcome::Done) => "Done",
            Some(Outcome::Seen) => "Seen",
            Some(Outcome::Verified) => "Verified",
            Some(Outcome::NotMet) => "Not met",
            Some(Outcome::Refused) => "Refused",
            Some(Outcome::Unknown) => "Unknown",
            Some(Outcome::Stopped) => "Stopped",
        }
    }

    pub(super) fn in_flight(&self) -> bool {
        self.end.is_none()
    }

    /// Time until which the mark shows at full strength.
    fn until(&self) -> u64 {
        let Some(end) = self.end else {
            return u64::MAX;
        };
        // A result to read stays the full minimum after it arrived.
        let read = self.mark.kind == Kind::Wait
            || matches!(
                self.result,
                Some(Outcome::Refused | Outcome::Unknown | Outcome::NotMet)
            );
        let linger = if read { MIN_MS } else { LINGER_MS };
        (self.start + MIN_MS).max(end.saturating_add(linger))
    }

    fn positioned(&self) -> bool {
        self.mark.rect.is_some() || self.mark.point.is_some()
    }
}

/// Add a mark. A repeated id is ignored.
pub(super) fn start(entries: &mut Vec<Entry>, id: u64, mark: Mark, now: u64) -> bool {
    if entries.iter().any(|entry| entry.id == id) {
        return false;
    }
    entries.push(Entry {
        id,
        mark,
        start: now,
        end: None,
        result: None,
        final_label: None,
    });
    let excess = entries.len().saturating_sub(KEEP);
    entries.drain(..excess);
    true
}

pub(super) fn end(
    entries: &mut [Entry],
    id: u64,
    result: Outcome,
    final_label: Option<String>,
    now: u64,
) -> bool {
    let Some(entry) = entries
        .iter_mut()
        .find(|entry| entry.id == id && entry.end.is_none())
    else {
        return false;
    };
    entry.end = Some(now);
    entry.result = Some(result);
    entry.final_label = final_label;
    true
}

/// The renderer gets a mark a few frames after the call starts it, so the times of a mark
/// count from its first draw. A late renderer does not replay an old mark.
pub(super) fn from_first_draw(
    entries: &[Entry],
    row: &str,
    seen: &mut HashMap<(String, u64), u64>,
    now: u64,
) -> Vec<Entry> {
    seen.retain(|_, at| now < at.saturating_add(60_000));
    entries
        .iter()
        .cloned()
        .map(|mut entry| {
            let first = *seen.entry((row.to_owned(), entry.id)).or_insert(now);
            entry.start = first.clamp(entry.start, entry.start + DRAW_DELAY_MS);
            entry
        })
        .collect()
}

pub(super) struct Shown<'a> {
    pub(super) entry: &'a Entry,
    /// An earlier action that stays behind the current mark.
    pub(super) faded: bool,
    pub(super) labeled: bool,
}

/// The marks to draw, oldest first. The newest mark shows at once: nothing queues.
pub(super) fn view(entries: &[Entry], now: u64) -> Vec<Shown<'_>> {
    let Some((newest, earlier)) = entries.split_last() else {
        return Vec::new();
    };
    let mut trail = earlier
        .iter()
        .rev()
        .filter(|entry| {
            entry.mark.kind == Kind::Act
                && now < entry.start + MIN_MS
                && (entry.mark.rect.is_none() || entry.mark.rect != newest.mark.rect)
        })
        .take(TRAIL)
        .enumerate()
        .map(|(age, entry)| Shown {
            entry,
            faded: true,
            labeled: age == 0,
        })
        .collect::<Vec<_>>();
    trail.reverse();
    if now < newest.until() {
        trail.push(Shown {
            entry: newest,
            faded: false,
            labeled: true,
        });
    }
    trail
}

/// The action whose target the cursor points at. Looks neither move nor revive it,
/// and a refused action leaves it where it was.
pub(super) fn cursor(entries: &[Entry], now: u64) -> Option<&Entry> {
    let entry = entries.iter().rev().find(|entry| {
        entry.mark.kind == Kind::Act
            && entry.result != Some(Outcome::Refused)
            && (entry.end.is_some() || now >= entry.start + COMMIT_MS)
    })?;
    let fresh = entry
        .end
        .is_none_or(|end| now < end.saturating_add(CURSOR_MS));
    (fresh && entry.positioned()).then_some(entry)
}

/// The current state of the window a mark concerns.
pub(super) enum TargetWindow {
    /// The mark names no window.
    None,
    Shown {
        /// Visible frame, and the outer rectangle that some observations report.
        frame: ActivityRect,
        outer: ActivityRect,
    },
    Minimized,
    /// Closed, hidden or replaced.
    Gone,
}

#[derive(Debug, PartialEq)]
pub(super) enum Placement {
    /// Only a label at the bottom of the screen.
    Minimized,
    Visible {
        window: Option<ActivityRect>,
        element: Option<ActivityRect>,
        point: Option<(i32, i32)>,
    },
}

fn same_frame(observed: DesktopActivityRect, current: ActivityRect) -> bool {
    let near = |a: i64, b: i64| (a - b).abs() <= SAME_FRAME;
    near(observed.x.into(), current.x.into())
        && near(observed.y.into(), current.y.into())
        && near(observed.width.into(), current.width.into())
        && near(observed.height.into(), current.height.into())
}

fn clip(rect: DesktopActivityRect, frame: ActivityRect) -> Option<ActivityRect> {
    let left = rect.x.max(frame.x);
    let top = rect.y.max(frame.y);
    let right = (i64::from(rect.x) + i64::from(rect.width))
        .min(i64::from(frame.x) + i64::from(frame.width));
    let bottom = (i64::from(rect.y) + i64::from(rect.height))
        .min(i64::from(frame.y) + i64::from(frame.height));
    let width = u32::try_from(right - i64::from(left)).ok()?;
    let height = u32::try_from(bottom - i64::from(top)).ok()?;
    (width > 0 && height > 0).then_some(ActivityRect {
        x: left,
        y: top,
        width,
        height,
    })
}

fn unclipped(rect: DesktopActivityRect) -> ActivityRect {
    ActivityRect {
        x: rect.x,
        y: rect.y,
        width: rect.width,
        height: rect.height,
    }
}

/// What a mark may draw now. `None` when nothing is certain: a position inside a
/// window holds only while the window stays where it was observed.
/// A web page mark measures from the page area of its browser window. Rebases it
/// onto the desktop, or drops its element and point when there is no such area.
pub(super) fn from_viewport(mark: &Mark, area: Option<ActivityRect>, frame: ActivityRect) -> Mark {
    let mut placed = mark.clone();
    placed.viewport = false;
    let within = |x: i32, y: i32, area: ActivityRect| {
        x >= 0 && y >= 0 && (x as u32) < area.width && (y as u32) < area.height
    };
    placed.rect = area.and_then(|area| {
        let rect = mark.rect?;
        let center = (
            rect.x.saturating_add(rect.width as i32 / 2),
            rect.y.saturating_add(rect.height as i32 / 2),
        );
        within(center.0, center.1, area).then_some(DesktopActivityRect {
            x: area.x + rect.x,
            y: area.y + rect.y,
            ..rect
        })
    });
    placed.point = area.and_then(|area| {
        let mut point = mark.point?;
        within(point.x, point.y, area).then(|| {
            point.x += area.x;
            point.y += area.y;
            point
        })
    });
    placed.window_rect = Some(DesktopActivityRect {
        x: frame.x,
        y: frame.y,
        width: frame.width,
        height: frame.height,
    });
    placed
}

pub(super) fn place(mark: &Mark, window: TargetWindow) -> Option<Placement> {
    let point = mark.point.map(|point| (point.x, point.y));
    match window {
        TargetWindow::Gone => None,
        TargetWindow::Minimized => Some(Placement::Minimized),
        TargetWindow::None => Some(Placement::Visible {
            window: mark.display.map(unclipped),
            element: mark.rect.map(unclipped),
            point,
        }),
        TargetWindow::Shown { frame, outer } => {
            if mark.rect.is_none() && point.is_none() {
                return Some(Placement::Visible {
                    window: Some(frame),
                    element: None,
                    point: None,
                });
            }
            let observed = mark.window_rect?;
            if !same_frame(observed, frame) && !same_frame(observed, outer) {
                return None;
            }
            let element = match mark.rect {
                Some(rect) => Some(clip(rect, frame)?),
                None => None,
            };
            if point.is_some_and(|(x, y)| !contains(outer, x, y) && !contains(frame, x, y)) {
                return None;
            }
            Some(Placement::Visible {
                window: Some(frame),
                element,
                point,
            })
        }
    }
}

fn contains(rect: ActivityRect, x: i32, y: i32) -> bool {
    let (x, y) = (i64::from(x), i64::from(y));
    x >= i64::from(rect.x)
        && y >= i64::from(rect.y)
        && x < i64::from(rect.x) + i64::from(rect.width)
        && y < i64::from(rect.y) + i64::from(rect.height)
}

/// The display that holds most of the read region, among several.
pub(super) fn display_of(region: ActivityRect, displays: &[ActivityRect]) -> Option<usize> {
    let overlap = |display: &ActivityRect| {
        let side = |a: i32, a_len: u32, b: i32, b_len: u32| {
            (i64::from(a) + i64::from(a_len)).min(i64::from(b) + i64::from(b_len))
                - i64::from(a.max(b))
        };
        side(region.x, region.width, display.x, display.width).max(0)
            * side(region.y, region.height, display.y, display.height).max(0)
    };
    displays
        .iter()
        .enumerate()
        .map(|(index, display)| (overlap(display), index))
        .filter(|(area, _)| *area > 0)
        .max_by_key(|(area, _)| *area)
        .map(|(_, index)| index)
}

#[cfg(test)]
mod tests {
    use super::*;
    use cua_driver_contract::DesktopActivityPoint;

    const WINDOW: ActivityRect = ActivityRect {
        x: 100,
        y: 100,
        width: 800,
        height: 600,
    };

    fn rect(x: i32, y: i32) -> DesktopActivityRect {
        DesktopActivityRect {
            x,
            y,
            width: 80,
            height: 30,
        }
    }

    fn mark(kind: Kind, label: &str, at: Option<DesktopActivityRect>) -> Mark {
        Mark {
            kind,
            label: label.into(),
            window: None,
            window_name: Some("Notepad".into()),
            window_rect: Some(DesktopActivityRect {
                x: WINDOW.x,
                y: WINDOW.y,
                width: WINDOW.width,
                height: WINDOW.height,
            }),
            rect: at,
            point: None,
            display: None,
            ripple: false,
            viewport: false,
        }
    }

    #[test]
    fn a_web_mark_measures_from_the_page_area() {
        let area = ActivityRect {
            x: 10,
            y: 80,
            width: 400,
            height: 300,
        };
        let mut web = mark(
            Kind::Act,
            "Click",
            Some(DesktopActivityRect {
                x: 20,
                y: 30,
                width: 40,
                height: 10,
            }),
        );
        web.viewport = true;
        let placed = from_viewport(&web, Some(area), WINDOW);
        assert_eq!(
            placed.rect.map(|r| (r.x, r.y, r.width)),
            Some((30, 110, 40))
        );
        // Without a certain page area, or outside it, nothing is guessed.
        assert!(from_viewport(&web, None, WINDOW).rect.is_none());
        web.point = Some(DesktopActivityPoint { x: 500, y: 20 });
        assert!(from_viewport(&web, Some(area), WINDOW).point.is_none());
    }

    fn shown(entries: &[Entry], now: u64) -> Vec<(u64, bool, bool)> {
        view(entries, now)
            .iter()
            .map(|shown| (shown.entry.id, shown.faded, shown.labeled))
            .collect()
    }

    fn act(entries: &mut Vec<Entry>, id: u64, at: i32, now: u64, took: u64) {
        start(
            entries,
            id,
            mark(Kind::Act, "Click", Some(rect(at, at))),
            now,
        );
        end(entries, id, Outcome::Done, None, now + took);
    }

    #[test]
    fn a_quick_action_stays_for_the_minimum_time() {
        let mut entries = Vec::new();
        act(&mut entries, 1, 200, 1_000, 20);
        assert_eq!(shown(&entries, 1_000 + MIN_MS - 1), [(1, false, true)]);
        assert!(shown(&entries, 1_000 + MIN_MS).is_empty());
    }
    #[test]
    fn the_minimum_counts_from_the_first_draw_of_a_late_renderer() {
        let mut entries = Vec::new();
        act(&mut entries, 1, 200, 1_000, 20);
        let mut seen = HashMap::new();
        let drawn = from_first_draw(&entries, "row", &mut seen, 1_200);
        assert_eq!(shown(&drawn, 1_200 + MIN_MS - 1), [(1, false, true)]);
        let later = from_first_draw(&entries, "row", &mut seen, 1_200 + MIN_MS);
        assert!(shown(&later, 1_200 + MIN_MS).is_empty());
        let stale = from_first_draw(&entries, "other", &mut seen, 9_000);
        assert!(shown(&stale, 9_000).is_empty());
    }

    #[test]
    fn a_long_call_keeps_its_mark_until_it_ends() {
        let mut entries = Vec::new();
        start(&mut entries, 1, mark(Kind::Act, "Type", None), 1_000);
        assert_eq!(shown(&entries, 60_000), [(1, false, true)]);
        end(&mut entries, 1, Outcome::Done, None, 60_000);
        assert!(shown(&entries, 60_000 + LINGER_MS).is_empty());
    }

    #[test]
    fn a_read_after_a_click_shows_at_once_beside_the_faded_box() {
        let mut entries = Vec::new();
        act(&mut entries, 1, 200, 1_000, 10);
        start(
            &mut entries,
            2,
            mark(Kind::Look, "Reads Notepad", None),
            1_100,
        );
        assert_eq!(shown(&entries, 1_100), [(1, true, true), (2, false, true)]);
        end(&mut entries, 2, Outcome::Seen, None, 1_150);
        assert_eq!(shown(&entries, 1_000 + MIN_MS), [(2, false, true)]);
    }

    #[test]
    fn at_most_three_faded_boxes_and_only_the_newest_has_a_label() {
        let mut entries = Vec::new();
        for id in 1..=5 {
            act(&mut entries, id, 100 * id as i32, 1_000 + id, 1);
        }
        assert_eq!(
            shown(&entries, 1_010),
            [
                (2, true, false),
                (3, true, false),
                (4, true, true),
                (5, false, true)
            ]
        );
        assert_eq!(entries.len(), KEEP);
    }

    #[test]
    fn a_result_to_read_stays_the_minimum_after_it_arrives() {
        let mut entries = Vec::new();
        start(&mut entries, 1, mark(Kind::Wait, "Waits", None), 1_000);
        end(
            &mut entries,
            1,
            Outcome::Verified,
            Some("Verified: done".into()),
            9_000,
        );
        assert_eq!(shown(&entries, 9_000 + MIN_MS - 1), [(1, false, true)]);
        assert_eq!(entries[0].label(), "Verified: done");
        assert_eq!(entries[0].state(), "Verified");
    }

    #[test]
    fn the_cursor_follows_actions_and_leaves_after_three_seconds() {
        let mut entries = Vec::new();
        act(&mut entries, 1, 200, 1_000, 100);
        let at = |entries: &[Entry], now| cursor(entries, now).map(|entry| entry.id);
        assert_eq!(at(&entries, 1_100), Some(1));
        // A read neither moves nor keeps it.
        start(&mut entries, 2, mark(Kind::Look, "Reads", None), 2_000);
        end(&mut entries, 2, Outcome::Seen, None, 3_900);
        assert_eq!(at(&entries, 1_100 + CURSOR_MS - 1), Some(1));
        assert_eq!(at(&entries, 1_100 + CURSOR_MS), None);
    }

    #[test]
    fn a_refused_action_does_not_move_the_cursor() {
        let mut entries = Vec::new();
        act(&mut entries, 1, 200, 1_000, 100);
        start(
            &mut entries,
            2,
            mark(Kind::Act, "Click", Some(rect(400, 400))),
            1_500,
        );
        assert_eq!(cursor(&entries, 1_501).unwrap().id, 1);
        end(&mut entries, 2, Outcome::Refused, None, 1_502);
        assert_eq!(cursor(&entries, 2_000).unwrap().id, 1);
    }

    #[test]
    fn a_position_that_the_window_no_longer_confirms_is_dropped() {
        let click = mark(Kind::Act, "Click", Some(rect(200, 200)));
        let at = |frame| TargetWindow::Shown {
            frame,
            outer: frame,
        };
        assert!(matches!(
            place(&click, at(WINDOW)),
            Some(Placement::Visible {
                element: Some(_),
                ..
            })
        ));
        let moved = ActivityRect { x: 140, ..WINDOW };
        assert_eq!(place(&click, at(moved)), None);
        assert_eq!(place(&click, TargetWindow::Gone), None);
        assert_eq!(
            place(&click, TargetWindow::Minimized),
            Some(Placement::Minimized)
        );
        // A frame-only look follows its window.
        let look = mark(Kind::Look, "Reads Notepad", None);
        assert_eq!(
            place(&look, at(moved)),
            Some(Placement::Visible {
                window: Some(moved),
                element: None,
                point: None
            })
        );
        let mut by_point = mark(Kind::Act, "Click", None);
        by_point.point = Some(DesktopActivityPoint { x: 150, y: 150 });
        assert!(place(&by_point, at(WINDOW)).is_some());
        assert_eq!(place(&by_point, at(moved)), None);
    }

    #[test]
    fn a_read_frames_the_display_that_holds_most_of_it() {
        let left = ActivityRect {
            x: -1920,
            y: 0,
            width: 1920,
            height: 1080,
        };
        let right = ActivityRect {
            x: 0,
            y: 0,
            width: 2560,
            height: 1440,
        };
        assert_eq!(display_of(left, &[left, right]), Some(0));
        assert_eq!(display_of(right, &[left, right]), Some(1));
        let straddling = ActivityRect { x: -100, ..right };
        assert_eq!(display_of(straddling, &[left, right]), Some(1));
        assert_eq!(display_of(ActivityRect { x: 9_000, ..left }, &[left]), None);
    }
}
