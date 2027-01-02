// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Aleksandr Shpuntenko

//! The cursor of an agent at its last action.

use super::draw::{plate, scaled, Font, Rgba};
use super::surface::{Surface, PICTURE};
use super::{motion::ease_out, nearest, palette, Monitor};
use crate::activity::message::Rect;
use tiny_skia::Pixmap;

const GLIDE_MS: u64 = 160;
const INK: Rgba = [14, 18, 30, 255];

/// The color and the scale.
type Pointer = (Rgba, u32);

#[derive(PartialEq)]
struct Tag {
    name: String,
    accent: Rgba,
    scale: u32,
}

#[derive(Default)]
pub(super) struct Cursor {
    pointer: Option<Surface<Pointer>>,
    tag: Option<Surface<Tag>>,
    generation: u64,
    from: (i32, i32),
    to: (i32, i32),
    since: u64,
}

impl Cursor {
    /// Move to a new target. The first one of each life is there at once.
    fn aim(&mut self, generation: u64, to: (i32, i32), now: u64, still: bool) {
        if still || self.generation != generation {
            self.generation = generation;
            (self.from, self.to) = (to, to);
        } else if self.to != to {
            self.from = self.at(now);
            (self.to, self.since) = (to, now);
        }
    }

    fn at(&self, now: u64) -> (i32, i32) {
        let t = ease_out(now.saturating_sub(self.since), GLIDE_MS);
        let between = |from: i32, to: i32| from + (f64::from(to - from) * t).round() as i32;
        (
            between(self.from.0, self.to.0),
            between(self.from.1, self.to.1),
        )
    }

    /// Put the cursor at `target`, or on its way there. `name` shows beside
    /// it, unless a mark has the name already.
    pub(super) fn update(
        &mut self,
        (generation, target): (u64, (i32, i32)),
        name: Option<String>,
        accent: Rgba,
        monitors: &[Monitor],
        (now, still): (u64, bool),
    ) -> Option<()> {
        self.aim(generation, target, now, still);
        let (x, y) = self.at(now);
        let monitor = nearest(monitors, (x, y))?;
        let scale = monitor.scale;
        let [r, g, b, _] = accent;
        let (picture, tip) = cursor_overlay::fork::pointer([r, g, b], scale as f32 / 100.0)?;
        let bounds = Rect {
            x: x - tip.0,
            y: y - tip.1,
            width: picture.width(),
            height: picture.height(),
        };
        Surface::update(
            &mut self.pointer,
            PICTURE,
            bounds,
            (accent, scale),
            |p, _| {
                *p = picture;
            },
        );
        let tag = name.and_then(|name| {
            let bounds = tag_place((x, y), &name, monitor)?;
            let tag = Tag {
                name,
                accent,
                scale,
            };
            Some((bounds, tag))
        });
        match tag {
            Some((bounds, tag)) => {
                Surface::update(&mut self.tag, PICTURE, bounds, tag, paint_tag);
            }
            None => self.tag = None,
        }
        Some(())
    }

    pub(super) fn moving(&self, now: u64) -> bool {
        self.at(now) != self.to
    }

    pub(super) fn is_new(&self) -> bool {
        self.pointer.as_ref().is_some_and(Surface::is_new)
            || self.tag.as_ref().is_some_and(Surface::is_new)
    }

    pub(super) fn show(&self) {
        if let Some(tag) = &self.tag {
            tag.show();
        }
        if let Some(pointer) = &self.pointer {
            pointer.show();
        }
    }
}

/// Right and below the cursor, if there is room.
fn tag_place((x, y): (i32, i32), name: &str, monitor: &Monitor) -> Option<Rect> {
    let s = |n| scaled(n, monitor.scale);
    let screen = monitor.screen;
    let (gap, edge, height) = (s(23), s(5), s(24));
    let width = (Font::Semibold.width(name, s(13)) + s(1)).clamp(s(11), s(132)) + 2 * s(8);
    let right = screen.right() - x - gap - edge;
    let left = x - screen.x - gap - edge;
    let on_right = right >= width || right >= left;
    let width = width.min(if on_right { right } else { left });
    let below = screen.bottom() - y >= height + s(17) + edge;
    Rect::new(
        if on_right { x + gap } else { x - gap - width },
        if below { y + s(17) } else { y - height - s(7) },
        width,
        height,
    )
}

fn paint_tag(pixmap: &mut Pixmap, tag: &Tag) {
    let s = |n| scaled(n, tag.scale);
    let (fill, [r, g, b]) = palette::tag(tag.accent);
    plate(pixmap, tag.scale, fill, [r, g, b, 255]);
    let room = pixmap.width() as i32 - 2 * s(8);
    Font::Semibold.write(pixmap, &tag.name, (s(8), s(4)), room, s(13), INK);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_tag_is_beside_the_cursor_and_on_its_monitor() {
        let screen = Rect::new(0, 0, 1920, 1080).unwrap();
        for scale in [100, 150] {
            let monitor = Monitor {
                screen,
                work: screen,
                scale,
                name: String::new(),
            };
            for at in [(5, 5), (1915, 5), (5, 1075), (1915, 1075), (960, 540)] {
                let tag = tag_place(at, "Brave Fox", &monitor).unwrap();
                let area = i64::from(tag.width) * i64::from(tag.height);
                assert_eq!(screen.shared(&tag), area, "{at:?} {tag:?}");
                assert!(!tag.contains(at.0, at.1));
            }
        }
    }

    #[test]
    fn a_cursor_glides_within_a_life_and_jumps_into_the_next() {
        let mut cursor = Cursor::default();
        cursor.aim(1, (100, 100), 1_000, false);
        assert_eq!(cursor.at(1_000), (100, 100));
        cursor.aim(1, (300, 100), 2_000, false);
        let (x, _) = cursor.at(2_000 + GLIDE_MS / 2);
        assert!(x > 100 && x < 300);
        assert_eq!(cursor.at(2_000 + GLIDE_MS), (300, 100));
        cursor.aim(2, (900, 900), 3_000, false);
        assert_eq!(cursor.at(3_000), (900, 900));
        cursor.aim(2, (50, 50), 4_000, true);
        assert_eq!(cursor.at(4_000), (50, 50));
    }
}
