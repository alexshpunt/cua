// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Aleksandr Shpuntenko

//! Shared card and list paint. Geometry is in physical pixels after applying monitor DPI.

use super::{fill, line, paint, rect, scaled};
use cursor_overlay::activity::{ActivityRect, HudTextWeight};
use tiny_skia::{
    Color, FillRule, GradientStop, LinearGradient, Paint, PathBuilder, Pixmap, Point, Rect,
    SpreadMode, Stroke, Transform,
};

const TEXT: [u8; 4] = [244, 247, 253, 255];
const SECONDARY: [u8; 4] = [190, 204, 224, 255];
const BORDER: [u8; 4] = [117, 139, 173, 174];
const SURFACE: [u8; 4] = [15, 23, 38, 234];
const ROW: [u8; 4] = [127, 149, 187, 25];
const CONTROL: [u8; 4] = [133, 158, 198, 50];
const CONTROL_HOVER: [u8; 4] = [161, 185, 225, 96];
const SHARED: [u8; 4] = [255, 207, 135, 255];

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum State {
    Working,
    Inactive,
    Ended,
}

impl State {
    fn label(self) -> &'static str {
        match self {
            Self::Working => "Working",
            Self::Inactive => "Inactive",
            Self::Ended => "Ended",
        }
    }
}

#[derive(Clone, PartialEq, Eq)]
pub(super) struct Row {
    pub name: String,
    pub pid: Option<u32>,
    pub intent: String,
    pub title: String,
    pub app: String,
    pub action: String,
    pub detail: String,
    pub age: Option<u64>,
    pub state: State,
    pub accent: [u8; 4],
    pub shared: bool,
}

impl Row {
    pub(super) fn age_label(&self) -> String {
        self.age.map_or_else(String::new, |seconds| {
            let (value, unit) = match seconds {
                0..=59 => (seconds, "s"),
                60..=3599 => (seconds / 60, "m"),
                3600..=86399 => (seconds / 3600, "h"),
                _ => (seconds / 86400, "d"),
            };
            format!("{value}{unit} ago")
        })
    }

    fn identity(&self) -> String {
        self.pid.map_or_else(
            || self.name.clone(),
            |pid| format!("{} · Pi {pid}", self.name),
        )
    }

    fn accent(&self) -> [u8; 4] {
        if self.state == State::Working {
            self.accent
        } else {
            let [r, g, b, _] = self.accent;
            [r / 2 + 79, g / 2 + 79, b / 2 + 79, 205]
        }
    }
}

#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub(super) enum Feedback {
    #[default]
    Rest,
    Header,
    Toggle,
    Drag,
}

pub(super) fn contains(r: ActivityRect, (x, y): (i32, i32)) -> bool {
    x >= r.x && x < r.x + r.width as i32 && y >= r.y && y < r.y + r.height as i32
}

fn rounded(
    pixmap: &mut Pixmap,
    bounds: ActivityRect,
    radius: i32,
    rgba: [u8; 4],
    border: Option<[u8; 4]>,
) {
    draw_rounded(pixmap, bounds, radius, &paint(rgba), border);
}

fn draw_rounded(
    pixmap: &mut Pixmap,
    bounds: ActivityRect,
    radius: i32,
    fill: &Paint<'_>,
    border: Option<[u8; 4]>,
) {
    let (x, y, w, h) = (
        bounds.x as f32 + 0.5,
        bounds.y as f32 + 0.5,
        bounds.width as f32 - 1.0,
        bounds.height as f32 - 1.0,
    );
    let r = (radius as f32).min(w.min(h) / 2.0);
    if r <= 0.0 {
        return;
    }
    let mut p = PathBuilder::new();
    p.move_to(x + r, y);
    p.line_to(x + w - r, y);
    p.quad_to(x + w, y, x + w, y + r);
    p.line_to(x + w, y + h - r);
    p.quad_to(x + w, y + h, x + w - r, y + h);
    p.line_to(x + r, y + h);
    p.quad_to(x, y + h, x, y + h - r);
    p.line_to(x, y + r);
    p.quad_to(x, y, x + r, y);
    p.close();
    if let Some(path) = p.finish() {
        pixmap.fill_path(&path, fill, FillRule::Winding, Transform::identity(), None);
        if let Some(border) = border {
            pixmap.stroke_path(
                &path,
                &paint(border),
                &Stroke::default(),
                Transform::identity(),
                None,
            );
        }
    }
}

/// Shade inside the existing backing so decorative pixels never enlarge its hit region.
fn panel(pixmap: &mut Pixmap, w: i32, h: i32, scale: u32, border: [u8; 4]) {
    let depth = scaled(7, scale).min(h);
    let mut backing = paint(SURFACE);
    if let Some(shadow) = LinearGradient::new(
        Point::from_xy(0.0, (h - depth) as f32),
        Point::from_xy(0.0, h as f32),
        vec![
            GradientStop::new(0.0, Color::from_rgba8(15, 23, 38, SURFACE[3])),
            GradientStop::new(0.5, Color::from_rgba8(12, 19, 32, SURFACE[3])),
            GradientStop::new(1.0, Color::from_rgba8(5, 9, 18, SURFACE[3])),
        ],
        SpreadMode::Pad,
        Transform::identity(),
    ) {
        backing.shader = shadow;
    }
    draw_rounded(
        pixmap,
        rect(0, 0, w, h).unwrap(),
        scaled(11, scale),
        &backing,
        Some(border),
    );
}

/// Measure the visible line with the same font and advances used by `line`.
fn right_line(
    pixmap: &mut Pixmap,
    label: &str,
    right: i32,
    y: i32,
    max_width: i32,
    size: i32,
    rgba: [u8; 4],
) -> i32 {
    let width = (HudTextWeight::Regular.width(label, size as f32).ceil() as i32).min(max_width);
    let x = right - width;
    if width > 0 {
        line(pixmap, label, x, y, width, size, rgba);
    }
    x
}

fn text(
    pixmap: &mut Pixmap,
    weight: HudTextWeight,
    value: &str,
    x: i32,
    y: i32,
    w: i32,
    size: i32,
    rgba: [u8; 4],
) {
    if let Some(r) = Rect::from_xywh(x as f32, y as f32, w as f32, (size + size / 3) as f32) {
        weight.paint(pixmap, value, r, size as f32, rgba);
    }
}

pub(super) fn chevron(
    pixmap: &mut Pixmap,
    x: i32,
    y: i32,
    radius: i32,
    expanded: bool,
    rgba: [u8; 4],
) {
    let mut builder = PathBuilder::new();
    let (x, y, r) = (x as f32 + 0.5, y as f32 + 0.5, radius as f32);
    let dir = if expanded { -1.0 } else { 1.0 };
    builder.move_to(x - r, y - dir * r / 2.0);
    builder.line_to(x, y + dir * r / 2.0);
    builder.line_to(x + r, y - dir * r / 2.0);
    if let Some(path) = builder.finish() {
        pixmap.stroke_path(
            &path,
            &paint(rgba),
            &Stroke {
                width: (r / 3.0).max(1.0),
                ..Default::default()
            },
            Transform::identity(),
            None,
        );
    }
}

#[derive(PartialEq, Eq)]
pub(super) struct List {
    pub scale: u32,
    pub collapsed: bool,
    pub feedback: Feedback,
    pub controls: bool,
    pub rows: Vec<Row>,
    pub hidden: usize,
    pub working: usize,
    pub inactive: usize,
    pub ended: usize,
}

impl List {
    const HEADER: i32 = 53;
    const ROW_HEIGHT: i32 = 52;

    pub(super) fn width(scale: u32, work_width: u32) -> i32 {
        scaled(364, scale).min(work_width as i32)
    }

    pub(super) fn max_rows(scale: u32, height: u32) -> usize {
        ((height as i32 - scaled(Self::HEADER + 30, scale)).max(0)
            / scaled(Self::ROW_HEIGHT, scale)) as usize
    }

    pub(super) fn height(&self) -> i32 {
        let s = |n| scaled(n, self.scale);
        s(Self::HEADER)
            + if self.collapsed {
                0
            } else {
                self.rows.len() as i32 * s(Self::ROW_HEIGHT)
                    + s(if self.hidden > 0 { 25 } else { 5 })
            }
    }

    pub(super) fn header(&self, width: i32) -> ActivityRect {
        rect(0, 0, width, scaled(Self::HEADER, self.scale)).expect("list dimensions")
    }

    pub(super) fn toggle(&self, width: i32) -> Option<ActivityRect> {
        let s = |n| scaled(n, self.scale);
        self.controls
            .then(|| rect(width - s(38), s(9), s(29), s(32)))
            .flatten()
    }

    pub(super) fn paint(pixmap: &mut Pixmap, list: &Self) {
        let s = |n| scaled(n, list.scale);
        let (w, h) = (pixmap.width() as i32, pixmap.height() as i32);
        let dragging = list.feedback == Feedback::Drag;
        let border = if dragging {
            [139, 196, 255, 255]
        } else {
            BORDER
        };
        panel(pixmap, w, h, list.scale, border);
        if matches!(list.feedback, Feedback::Header | Feedback::Drag) {
            rounded(
                pixmap,
                rect(s(4), s(4), w - s(8), s(44)).unwrap(),
                s(8),
                CONTROL,
                None,
            );
        }
        let lead = if list.controls { s(32) } else { s(14) };
        if list.controls {
            for i in 0..3 {
                for j in 0..2 {
                    fill(pixmap, s(13 + j * 5), s(20 + i * 5), s(2), s(2), SECONDARY);
                }
            }
        }
        text(
            pixmap,
            HudTextWeight::Semibold,
            "Computer activity",
            lead,
            s(8),
            w - lead - s(44),
            s(16),
            TEXT,
        );
        let summary = format!(
            "{} working   ·   {} inactive   ·   {} ended",
            list.working, list.inactive, list.ended
        );
        line(
            pixmap,
            &summary,
            lead,
            s(30),
            w - lead - s(42),
            s(11),
            SECONDARY,
        );
        if let Some(r) = list.toggle(w) {
            rounded(
                pixmap,
                r,
                s(7),
                if list.feedback == Feedback::Toggle {
                    CONTROL_HOVER
                } else {
                    CONTROL
                },
                None,
            );
            chevron(
                pixmap,
                r.x + r.width as i32 / 2,
                r.y + r.height as i32 / 2,
                s(4),
                !list.collapsed,
                TEXT,
            );
        }
        if list.collapsed {
            return;
        }
        let mut y = s(Self::HEADER);
        for row in &list.rows {
            if let Some(r) = rect(s(8), y, w - s(16), s(47)) {
                rounded(pixmap, r, s(7), ROW, None);
            }
            fill(pixmap, s(12), y + s(8), s(3), s(30), row.accent());
            let age_x = right_line(
                pixmap,
                &row.age_label(),
                w - s(21),
                y + s(7),
                s(65),
                s(11),
                SECONDARY,
            );
            text(
                pixmap,
                HudTextWeight::Semibold,
                &row.identity(),
                s(23),
                y + s(5),
                age_x - s(27),
                s(13),
                TEXT,
            );
            let route = if row.shared { " · Shared input" } else { "" };
            let detail = if row.state == State::Ended || row.action.is_empty() {
                format!("{}{route}", row.state.label())
            } else {
                format!("{} · {}{route}", row.state.label(), row.action)
            };
            line(
                pixmap,
                &detail,
                s(23),
                y + s(25),
                w - s(46),
                s(11),
                if row.shared { SHARED } else { SECONDARY },
            );
            y += s(Self::ROW_HEIGHT);
        }
        if list.hidden > 0 {
            line(
                pixmap,
                &format!("+{} more", list.hidden),
                s(18),
                y,
                w - s(36),
                s(11),
                SECONDARY,
            );
        }
    }
}

#[derive(PartialEq, Eq)]
pub(super) struct Card {
    scale: u32,
    row: Row,
    opacity: u8,
}

impl Card {
    pub(super) fn layout(
        label: ActivityRect,
        work: ActivityRect,
        scale: u32,
        row: Row,
        cursor_opacity: u8,
    ) -> Option<(ActivityRect, Self)> {
        let s = |n| scaled(n, scale);
        let width = s(310).min(work.width as i32);
        let height = s(if row.detail.is_empty() && !row.shared {
            113
        } else {
            134
        });
        // Fade with the cursor, but keep the backing near 89% so desktop text
        // does not compete with the card's small status text.
        let opacity = 255 - (255 - cursor_opacity) / 11;
        if width < s(120) || height > work.height as i32 {
            return None;
        }
        // The name lives in the tag. Touch its edge when placement has room.
        let below = label.y + label.height as i32 - s(1);
        let bottom = work.y + work.height as i32;
        let y = if below + height <= bottom {
            below
        } else {
            label.y - height + s(1)
        };
        Some((
            rect(
                label.x.clamp(work.x, work.x + work.width as i32 - width),
                y.clamp(work.y, bottom - height),
                width,
                height,
            )?,
            Self {
                scale,
                row,
                opacity,
            },
        ))
    }

    pub(super) fn paint(pixmap: &mut Pixmap, card: &Self) {
        let s = |n| scaled(n, card.scale);
        let (w, h) = (pixmap.width() as i32, pixmap.height() as i32);
        let row = &card.row;
        panel(pixmap, w, h, card.scale, BORDER);
        fill(pixmap, s(13), s(9), s(3), s(14), row.accent);
        let right = right_line(
            pixmap,
            &row.age_label(),
            w - s(14),
            s(10),
            s(68),
            s(11),
            SECONDARY,
        );
        let summary = row.pid.map_or_else(
            || row.state.label().to_owned(),
            |pid| format!("{} · Pi {pid}", row.state.label()),
        );
        text(
            pixmap,
            HudTextWeight::Semibold,
            &summary,
            s(23),
            s(8),
            right - s(30),
            s(13),
            TEXT,
        );
        fill(pixmap, s(13), s(28), w - s(26), 1, BORDER);
        let fallback = |is_empty, label| if is_empty { label } else { "" };
        for (i, (heading, value, empty)) in [
            ("Intent", row.intent.as_str(), "Not set"),
            ("Window", row.title.as_str(), "Not observed"),
            ("App", row.app.as_str(), "Not observed"),
            ("Last action", row.action.as_str(), "No result yet"),
        ]
        .into_iter()
        .enumerate()
        {
            let y = s(36 + i as i32 * 18);
            line(pixmap, heading, s(14), y, s(62), s(11), SECONDARY);
            line(
                pixmap,
                if value.is_empty() {
                    fallback(true, empty)
                } else {
                    value
                },
                s(80),
                y,
                w - s(94),
                s(11),
                TEXT,
            );
        }
        if !row.detail.is_empty() {
            if let Some(r) = rect(s(10), s(108), w - s(20), s(18)) {
                rounded(pixmap, r, s(5), ROW, None);
            }
            line(pixmap, &row.detail, s(15), s(110), w - s(30), s(11), TEXT);
        } else if row.shared {
            line(
                pixmap,
                "Shared input",
                s(14),
                s(110),
                w - s(28),
                s(11),
                SHARED,
            );
        }
        // Fade the already-composited card as a single premultiplied surface.
        if card.opacity != 255 {
            for channel in pixmap.data_mut() {
                *channel = ((u16::from(*channel) * u16::from(card.opacity) + 127) / 255) as u8;
            }
        }
    }
}
