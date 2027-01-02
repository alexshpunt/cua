// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Aleksandr Shpuntenko

//! Where the marks of the agents go, and how they look: a box around the
//! element of an action or a frame around its window, a ripple and a label.

use super::draw::{dim, fill, plate, rounded, scaled, stroke, Font, Rgba};
use super::Monitor;
use crate::activity::{
    marks::Placement,
    message::{MarkResult, Rect},
};
use tiny_skia::{PathBuilder, Pixmap, Stroke};

const RED: Rgba = [214, 58, 52, 255];
const GRAY: Rgba = [128, 138, 152, 255];
const INK: Rgba = [237, 243, 251, 255];
const PLATE: [u8; 3] = [20, 27, 39];
/// For an earlier action, and for a window behind another one.
const DIMMED: u8 = 140;
pub(super) const RIPPLE_MS: u64 = 300;

/// A mark, and where its window is now.
pub(super) struct Seen {
    pub(super) id: u64,
    pub(super) result: Option<MarkResult>,
    pub(super) faded: bool,
    pub(super) labeled: bool,
    pub(super) text: String,
    pub(super) window_name: Option<String>,
    pub(super) placement: Placement,
    /// The title of a window in front of the target.
    pub(super) behind: Option<String>,
    /// The age of a mark with a ripple.
    pub(super) ripple: Option<u64>,
}

/// The marks of one agent.
pub(super) struct Marked {
    pub(super) row: String,
    pub(super) name: String,
    pub(super) accent: Rgba,
    pub(super) marks: Vec<Seen>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum Icon {
    Cross,
    Question,
    Check,
}

/// One picture on the desktop.
#[derive(Debug, PartialEq)]
pub(super) enum Item {
    Edge {
        color: Rgba,
        alpha: u8,
    },
    Box {
        color: Rgba,
        alpha: u8,
        scale: u32,
    },
    Ripple {
        color: Rgba,
        radius: i32,
        alpha: u8,
        scale: u32,
    },
    Label {
        name: String,
        text: String,
        icon: Option<Icon>,
        edge: Rgba,
        alpha: u8,
        scale: u32,
    },
}

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub(super) enum Part {
    Edge(u8),
    Box,
    Ripple,
    Label,
}

/// The same part of the same mark keeps its window on the desktop.
pub(super) type Key = (String, u64, Part);
type Scene = Vec<(Key, Rect, Item)>;

fn spot((x, y): (i32, i32)) -> Rect {
    Rect {
        x,
        y,
        width: 1,
        height: 1,
    }
}

/// Above, below, right or left of the target, else in it. It stays on the
/// screen and off the places that are `taken`.
fn beside(target: Rect, (w, h): (i32, i32), screen: Rect, taken: &[Rect], gap: i32) -> Rect {
    let x_on_screen = |x: i32| x.min(screen.right() - w).max(screen.x);
    let at = |x, y| Rect {
        x,
        y,
        width: w as u32,
        height: h as u32,
    };
    let fits = |r: &Rect| {
        let free = taken.iter().all(|other| r.shared(other) == 0);
        free && screen.shared(r) == i64::from(w) * i64::from(h)
    };
    let around = [
        at(x_on_screen(target.x), target.y - h - gap),
        at(x_on_screen(target.x), target.bottom() + gap),
        at(target.right() + gap, target.y),
        at(target.x - w - gap, target.y),
    ];
    let x = x_on_screen(target.x + gap);
    let lowest = (screen.bottom() - h).max(screen.y);
    let first = (target.y + gap).clamp(screen.y, lowest);
    let step = h + gap;
    let within = (0..16).flat_map(|n| [first + n * step, first - n * step]);
    let mut all = around.into_iter().chain(within.map(|y| at(x, y)));
    all.find(fits).unwrap_or_else(|| at(x, first))
}

fn label_size(name: &str, text: &str, icon: Option<Icon>, monitor: &Monitor) -> (i32, i32) {
    let s = |n| scaled(n, monitor.scale);
    let words = Font::Semibold.width(name, s(12)) + Font::Regular.width(text, s(12));
    let icon = icon.map_or(0, |_| s(17));
    let width = words + icon + s(5) + 2 * s(9) + 2;
    (width.min(s(560)).min(monitor.screen.width as i32), s(23))
}

/// Four strips inside the edges of a window. The frame of the next agent is
/// inside the one before.
fn edges(frame: Rect, index: i32) -> Vec<Rect> {
    const WIDTH: i32 = 3;
    let inset = index * (WIDTH + 1);
    let (x, y) = (frame.x + inset, frame.y + inset);
    let (w, h) = (
        frame.width as i32 - 2 * inset,
        frame.height as i32 - 2 * inset,
    );
    if w < 2 * WIDTH || h < 2 * WIDTH {
        return Vec::new();
    }
    let strips = [
        Rect::new(x, y, w, WIDTH),
        Rect::new(x, y + h - WIDTH, w, WIDTH),
        Rect::new(x, y + WIDTH, WIDTH, h - 2 * WIDTH),
        Rect::new(x + w - WIDTH, y + WIDTH, WIDTH, h - 2 * WIDTH),
    ];
    strips.into_iter().flatten().collect()
}

/// Lay out all marks, back to front. Labels keep off the places in `taken`.
pub(super) fn scene(
    agents: &[Marked],
    monitors: &[Monitor],
    mut taken: Vec<Rect>,
    still: bool,
) -> Scene {
    let mut scene = Vec::new();
    let mut framed: Vec<(Rect, &str)> = Vec::new();
    for agent in agents {
        for mark in &agent.marks {
            lay_out(
                agent,
                mark,
                monitors,
                &mut taken,
                &mut framed,
                still,
                &mut scene,
            );
        }
    }
    // No box crosses a label.
    scene.sort_by_key(|((_, _, part), ..)| *part == Part::Label);
    scene
}

fn lay_out<'a>(
    agent: &'a Marked,
    mark: &Seen,
    monitors: &[Monitor],
    taken: &mut Vec<Rect>,
    framed: &mut Vec<(Rect, &'a str)>,
    still: bool,
    scene: &mut Scene,
) -> Option<()> {
    let (color, icon) = match mark.result {
        Some(MarkResult::Refused | MarkResult::NotMet) => (RED, Some(Icon::Cross)),
        Some(MarkResult::Unknown) => (GRAY, Some(Icon::Question)),
        Some(MarkResult::Verified) => (agent.accent, Some(Icon::Check)),
        _ => (agent.accent, None),
    };
    let dimmed = mark.faded || mark.behind.is_some();
    let alpha = if dimmed { DIMMED } else { 255 };
    let mut add = |part, bounds, item| {
        scene.push(((agent.row.clone(), mark.id, part), bounds, item));
    };
    let mut text = mark.text.clone();
    let (target, monitor, area) = match mark.placement {
        // A label at the bottom of the primary monitor.
        Placement::Minimized => {
            let monitor = monitors.first()?;
            if let Some(name) = &mark.window_name {
                text = format!("{text} in {name}");
            }
            text.push_str(" (minimized)");
            let s = |n| scaled(n, monitor.scale);
            let corner = (monitor.work.x + s(12), monitor.work.bottom() - s(4));
            (spot(corner), monitor, monitor.work)
        }
        Placement::Visible {
            window,
            element,
            point,
        } => {
            if let Some(front) = &mark.behind {
                text = format!("{text}, behind {front}");
            }
            let target = element.or(point.map(spot));
            let anchor = target.or(window)?;
            let most = monitors.iter().max_by_key(|m| m.screen.shared(&anchor));
            let monitor = most?;
            let scale = monitor.scale;
            let s = |n| scaled(n, scale);
            let boxed = element.map(|element| element.grown(s(3) as u32));
            if let Some(bounds) = boxed {
                let item = Item::Box {
                    color,
                    alpha,
                    scale,
                };
                add(Part::Box, bounds, item);
            }
            if let (None, Some(frame), false) = (target, window, mark.faded) {
                let others = framed
                    .iter()
                    .filter(|(other, row)| *other == frame && *row != agent.row);
                let index = others.count() as i32;
                framed.push((frame, &agent.row));
                for (side, bounds) in (0..).zip(edges(frame, index)) {
                    add(Part::Edge(side), bounds, Item::Edge { color, alpha });
                }
            }
            let center = point.or(element.map(|element| element.center()));
            if let (Some(age @ 0..RIPPLE_MS), Some(center)) = (mark.ripple, center) {
                let (radius, alpha) = if still {
                    (s(14), 255)
                } else {
                    let t = age as f32 / RIPPLE_MS as f32;
                    let radius = s(6) + (s(12) as f32 * t) as i32;
                    (radius, (255.0 * (1.0 - t * 0.7)) as u8)
                };
                let item = Item::Ripple {
                    color,
                    radius,
                    alpha,
                    scale,
                };
                add(Part::Ripple, spot(center).grown(s(20) as u32), item);
            }
            // The label of a whole window goes below its title.
            let target = boxed.or(target);
            let target = target.unwrap_or(spot((anchor.x + s(6), anchor.y + s(34))));
            (target, monitor, monitor.screen)
        }
    };
    if mark.labeled {
        let size = label_size(&agent.name, &text, icon, monitor);
        let gap = scaled(4, monitor.scale);
        let bounds = beside(target, size, area, taken, gap);
        taken.push(bounds);
        let item = Item::Label {
            name: agent.name.clone(),
            text,
            icon,
            edge: color,
            alpha,
            scale: monitor.scale,
        };
        add(Part::Label, bounds, item);
    }
    Some(())
}

pub(super) fn paint(pixmap: &mut Pixmap, item: &Item) {
    let (w, h) = (pixmap.width() as f32, pixmap.height() as f32);
    match item {
        Item::Edge { color, alpha } => {
            let [r, g, b, a] = *color;
            pixmap.fill(tiny_skia::Color::from_rgba8(r, g, b, a));
            dim(pixmap, *alpha);
        }
        Item::Box {
            color,
            alpha,
            scale,
        } => {
            let unit = *scale as f32 / 100.0;
            let width = 2.0 * unit;
            let path = rounded(unit, unit, w - width, h - width, 5.0 * unit);
            let [r, g, b, _] = *color;
            fill(pixmap, path.clone(), [r, g, b, 33]);
            line(pixmap, path, *color, width);
            dim(pixmap, *alpha);
        }
        Item::Ripple {
            color,
            radius,
            alpha,
            scale,
        } => {
            let path = PathBuilder::from_circle(w / 2.0, h / 2.0, *radius as f32);
            line(pixmap, path, *color, scaled(2, *scale) as f32);
            dim(pixmap, *alpha);
        }
        Item::Label {
            name,
            text,
            icon,
            edge,
            alpha,
            scale,
        } => {
            plate(pixmap, *scale, PLATE, *edge);
            let s = |n| scaled(n, *scale);
            let size = s(12);
            let top = (pixmap.height() as i32 - size - size / 3) / 2;
            let mut x = s(9);
            if let Some(icon) = icon {
                let side = s(11) as f32;
                let at = |a: f32, b: f32| (x as f32 + a * side, (h - side) / 2.0 + b * side);
                let strokes: &[&[(f32, f32)]] = match icon {
                    Icon::Cross => &[&[(0.15, 0.15), (0.85, 0.85)], &[(0.85, 0.15), (0.15, 0.85)]],
                    Icon::Check => &[&[(0.1, 0.55), (0.4, 0.85), (0.9, 0.2)]],
                    Icon::Question => &[],
                };
                let mut path = PathBuilder::new();
                for points in strokes {
                    for (index, &(a, b)) in points.iter().enumerate() {
                        let (x, y) = at(a, b);
                        match index {
                            0 => path.move_to(x, y),
                            _ => path.line_to(x, y),
                        }
                    }
                }
                line(pixmap, path.finish(), *edge, s(2) as f32);
                if *icon == Icon::Question {
                    Font::Semibold.write(pixmap, "?", (x + s(2), top), s(11), size, INK);
                }
                x += s(17);
            }
            let right = pixmap.width() as i32 - s(8);
            let width = Font::Semibold.width(name, size) + 1;
            Font::Semibold.write(pixmap, name, (x, top), width.min(right - x), size, INK);
            x += width + s(5);
            Font::Regular.write(pixmap, text, (x, top), right - x, size, INK);
            dim(pixmap, *alpha);
        }
    }
}

fn line(pixmap: &mut Pixmap, path: Option<tiny_skia::Path>, color: Rgba, width: f32) {
    let line = Stroke {
        width,
        ..Stroke::default()
    };
    stroke(pixmap, path, color, &line);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn monitor(x: i32, scale: u32) -> Monitor {
        Monitor {
            screen: Rect::new(x, 0, 1920, 1080).unwrap(),
            work: Rect::new(x, 0, 1920, 1040).unwrap(),
            scale,
            name: x.to_string(),
        }
    }

    fn mark(id: u64, element: Option<Rect>) -> Seen {
        Seen {
            id,
            result: None,
            faded: false,
            labeled: true,
            text: "Click \"Save\"".into(),
            window_name: Some("Notepad".into()),
            placement: Placement::Visible {
                window: Rect::new(100, 100, 800, 600),
                element,
                point: None,
            },
            behind: None,
            ripple: None,
        }
    }

    fn agent(row: &str, marks: Vec<Seen>) -> Marked {
        Marked {
            row: row.into(),
            name: "Fox".into(),
            accent: [94, 192, 232, 255],
            marks,
        }
    }

    fn part(scene: &Scene, wanted: Part) -> Vec<&(Key, Rect, Item)> {
        scene.iter().filter(|(key, ..)| key.2 == wanted).collect()
    }

    #[test]
    fn labels_stay_apart_and_on_the_monitor_of_their_target() {
        let monitors = [monitor(0, 100), monitor(1920, 150)];
        let corners = [(0, 0), (1900, 1060), (1925, 2), (3800, 1050), (3790, 1040)];
        let marks = (0..)
            .zip(corners)
            .map(|(id, (x, y))| mark(id, Rect::new(x, y, 30, 16)));
        let agents = [agent("a", marks.collect())];
        let scene = scene(&agents, &monitors, Vec::new(), false);
        let labels = part(&scene, Part::Label);
        assert_eq!(labels.len(), 5);
        for (index, (_, label, item)) in labels.iter().enumerate() {
            let area = i64::from(label.width) * i64::from(label.height);
            let home = monitors
                .iter()
                .find(|m| m.screen.shared(label) == area)
                .unwrap();
            assert!(matches!(item, Item::Label { scale, .. } if *scale == home.scale));
            assert!(labels[index + 1..]
                .iter()
                .all(|(_, other, _)| label.shared(other) == 0));
        }
    }

    #[test]
    fn a_result_gives_the_color() {
        let color = |result| {
            let mut mark = mark(1, Rect::new(200, 200, 90, 30));
            mark.result = result;
            let scene = scene(
                &[agent("a", vec![mark])],
                &[monitor(0, 100)],
                Vec::new(),
                false,
            );
            match part(&scene, Part::Box)[..] {
                [(_, _, Item::Box { color, .. })] => *color,
                _ => panic!("{scene:?}"),
            }
        };
        assert_eq!(color(Some(MarkResult::Refused)), RED);
        assert_eq!(color(Some(MarkResult::Unknown)), GRAY);
        assert_eq!(color(Some(MarkResult::Done)), color(None));
    }

    #[test]
    fn two_agents_frame_one_window_side_by_side() {
        let agents = [
            agent("a", vec![mark(1, None)]),
            agent("b", vec![mark(1, None)]),
        ];
        let scene = scene(&agents, &[monitor(0, 100)], Vec::new(), false);
        let tops = part(&scene, Part::Edge(0));
        assert_eq!(
            tops.iter().map(|(_, r, _)| r.y).collect::<Vec<_>>(),
            [100, 104]
        );
    }

    #[test]
    fn a_mark_behind_a_window_is_dim_and_says_so() {
        let mut mark = mark(1, Rect::new(200, 200, 90, 30));
        mark.behind = Some("Paint".into());
        let scene = scene(
            &[agent("a", vec![mark])],
            &[monitor(0, 100)],
            Vec::new(),
            false,
        );
        let (_, _, label) = part(&scene, Part::Label)[0];
        assert!(matches!(label, Item::Label { text, alpha: DIMMED, .. }
            if text == "Click \"Save\", behind Paint"));
    }

    #[test]
    fn without_motion_a_ripple_is_one_ring() {
        let ring = |age| {
            let mut mark = mark(1, Rect::new(200, 200, 90, 30));
            mark.ripple = Some(age);
            scene(
                &[agent("a", vec![mark])],
                &[monitor(0, 100)],
                Vec::new(),
                true,
            )
        };
        assert_eq!(ring(0), ring(RIPPLE_MS - 1));
        assert_eq!(part(&ring(0), Part::Ripple).len(), 1);
        assert!(part(&ring(RIPPLE_MS), Part::Ripple).is_empty());
    }
}
