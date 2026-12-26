// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Aleksandr Shpuntenko

//! Shared card and list paint. Geometry is in physical pixels after applying monitor DPI.

use super::{
    fill, line,
    motion::{RevealFrame, View},
    paint, rect, scaled,
};
use cursor_overlay::activity::{ActivityRect, HudTextWeight};
use std::sync::Arc;
use tiny_skia::{
    Color, FillRule, FilterQuality, GradientStop, LineCap, LineJoin, LinearGradient, Mask, Path,
    PathBuilder, Pixmap, PixmapPaint, PixmapRef, Point, Rect, SpreadMode, Stroke, Transform,
};

const TEXT: [u8; 4] = [244, 247, 253, 255];
const SECONDARY: [u8; 4] = [190, 204, 224, 255];
const ENDED_TEXT: [u8; 4] = [200, 211, 229, 255];
const ENDED_SECONDARY: [u8; 4] = [158, 175, 200, 255];
const BORDER: [u8; 4] = [117, 139, 173, 174];
const SURFACE: [u8; 3] = [15, 23, 38];
const BODY_ALPHA: u8 = 247;
const LIST_HEADER_ALPHA: u8 = 242;
const ROW: [u8; 4] = [127, 149, 187, 25];
const CONTROL: [u8; 4] = [133, 158, 198, 50];
const CONTROL_HOVER: [u8; 4] = [161, 185, 225, 96];
const CONTROL_PRESSED: [u8; 4] = [161, 185, 225, 136];
const SHARED: [u8; 4] = [255, 207, 135, 255];
const SHARED_ENDED: [u8; 4] = [222, 188, 143, 255];
const SHARED_LABEL: &str = "Shared input";
const STEP_FAILED: [u8; 4] = [255, 138, 128, 255];

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum State {
    Working,
    Ended,
}

impl State {
    fn label(self) -> &'static str {
        match self {
            Self::Working => "Working",
            Self::Ended => "Ended",
        }
    }
}

/// The latest actions of a row's agent, which a click on the row opens.
#[derive(Clone, Default, PartialEq, Eq)]
pub(super) struct Steps {
    pub row: String,
    /// What the agent does now, shown instead of the action type.
    pub status: Option<String>,
    /// Oldest first, each with its result.
    pub list: Vec<(String, &'static str)>,
    pub open: bool,
}

#[derive(Clone, PartialEq, Eq)]
pub(super) struct Row {
    pub steps: Steps,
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
            [r / 3 + 62, g / 3 + 70, b / 3 + 81, 180]
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) enum Feedback {
    #[default]
    Rest,
    Header,
    Toggle,
    TogglePressed,
    /// The pointer is over a row with steps.
    Row(usize),
    Drag,
}

pub(super) fn contains(r: ActivityRect, (x, y): (i32, i32)) -> bool {
    x >= r.x && x < r.x + r.width as i32 && y >= r.y && y < r.y + r.height as i32
}

fn rounded_path(bounds: ActivityRect, radius: i32, inset: f32) -> Option<Path> {
    let (x, y) = (bounds.x as f32 + inset, bounds.y as f32 + inset);
    let (w, h) = (
        bounds.width as f32 - 2.0 * inset,
        bounds.height as f32 - 2.0 * inset,
    );
    let r = (radius as f32).min(w.min(h) / 2.0);
    if r <= 0.0 {
        return None;
    }
    let right = x + w;
    let bottom = y + h;
    let k = 0.552_284_8 * r;
    let mut p = PathBuilder::new();
    p.move_to(x + r, y);
    p.line_to(right - r, y);
    p.cubic_to(right - r + k, y, right, y + r - k, right, y + r);
    p.line_to(right, bottom - r);
    p.cubic_to(
        right,
        bottom - r + k,
        right - r + k,
        bottom,
        right - r,
        bottom,
    );
    p.line_to(x + r, bottom);
    p.cubic_to(x + r - k, bottom, x, bottom - r + k, x, bottom - r);
    p.line_to(x, y + r);
    p.cubic_to(x, y + r - k, x + r - k, y, x + r, y);
    p.close();
    p.finish()
}

fn rounded(pixmap: &mut Pixmap, bounds: ActivityRect, radius: i32, rgba: [u8; 4]) {
    if let Some(path) = rounded_path(bounds, radius, 0.0) {
        pixmap.fill_path(
            &path,
            &paint(rgba),
            FillRule::Winding,
            Transform::identity(),
            None,
        );
    }
}

fn round_clip(clip: &mut Mask, bounds: ActivityRect, radius: i32) {
    clip.clear();
    if let Some(path) = rounded_path(bounds, radius, 0.0) {
        clip.fill_path(&path, FillRule::Winding, true, Transform::identity());
    }
}

fn outline(pixmap: &mut Pixmap, bounds: ActivityRect, radius: i32, color: [u8; 4], clip: &Mask) {
    if let Some(path) = rounded_path(bounds, radius, 0.5) {
        pixmap.stroke_path(
            &path,
            &paint(color),
            &Stroke::default(),
            Transform::identity(),
            Some(clip),
        );
    }
}

/// Visible slices in backing coordinates. The header never moves; the body
/// above it slides upward so the first row is revealed first on either side.
struct Panel {
    bounds: ActivityRect,
    header_y: i32,
    header_end: i32,
    body_y: i32,
    body_end: i32,
    radius: i32,
    shadow_depth: i32,
    above: bool,
}

impl Panel {
    fn new(view: View, scale: u32, header_height: i32) -> Self {
        let start = view.source_y;
        let end = start + view.bounds.height as i32;
        let header_y = view.header_y;
        let header_end = (header_y + header_height).min(end);
        let above = header_y > 0;
        let (body_y, body_end) = if above {
            (start, header_y)
        } else {
            (header_end, end)
        };
        Self {
            bounds: ActivityRect {
                x: 0,
                y: start,
                ..view.bounds
            },
            header_y: header_y.max(start),
            header_end,
            body_y,
            body_end,
            radius: scaled(12, scale),
            shadow_depth: scaled(7, scale),
            above,
        }
    }

    fn header_height(&self) -> i32 {
        self.header_end - self.header_y
    }

    fn body_height(&self) -> i32 {
        (self.body_end - self.body_y).max(0)
    }

    fn body_source_y(&self) -> i32 {
        if self.above {
            0
        } else {
            self.header_end
        }
    }

    fn backing(
        &self,
        pixmap: &mut Pixmap,
        clip: &mut Mask,
        header_alpha: u8,
        body_alpha: u8,
        shadow_above: bool,
    ) {
        pixmap.fill(Color::TRANSPARENT);
        round_clip(clip, self.bounds, self.radius);

        let depth = self.shadow_depth.min(self.bounds.height as i32);
        let edge = if shadow_above {
            self.bounds.y
        } else {
            self.bounds.y + self.bounds.height as i32
        };
        let inner = if shadow_above {
            edge + depth
        } else {
            edge - depth
        };
        let shade = |alpha| {
            let rgba = |[r, g, b]: [u8; 3]| Color::from_rgba8(r, g, b, alpha);
            let mut backing = paint([SURFACE[0], SURFACE[1], SURFACE[2], alpha]);
            if let Some(shadow) = LinearGradient::new(
                Point::from_xy(0.0, inner as f32),
                Point::from_xy(0.0, edge as f32),
                vec![
                    GradientStop::new(0.0, rgba(SURFACE)),
                    GradientStop::new(0.5, rgba([12, 19, 32])),
                    GradientStop::new(1.0, rgba([5, 9, 18])),
                ],
                SpreadMode::Pad,
                Transform::identity(),
            ) {
                backing.shader = shadow;
            }
            backing
        };
        let draw = |pixmap: &mut Pixmap, y: i32, h: i32, alpha| {
            if let Some(r) = Rect::from_xywh(0.0, y as f32, self.bounds.width as f32, h as f32) {
                pixmap.fill_rect(r, &shade(alpha), Transform::identity(), Some(clip));
            }
        };
        if header_alpha == body_alpha {
            draw(pixmap, self.bounds.y, self.bounds.height as i32, body_alpha);
        } else {
            draw(pixmap, self.header_y, self.header_height(), header_alpha);
            draw(pixmap, self.body_y, self.body_height(), body_alpha);
        }
    }

    fn foreground(
        &self,
        pixmap: &mut Pixmap,
        source: &Pixmap,
        clip: &Mask,
        alpha: [u8; 2],
        border: [u8; 4],
    ) {
        let stride = source.width() as usize * 4;
        let mut draw = |from: i32, to: i32, height: i32, opacity| {
            if height <= 0 || opacity == 0 {
                return;
            }
            let start = from as usize * stride;
            let end = start + height as usize * stride;
            let slice =
                PixmapRef::from_bytes(&source.data()[start..end], source.width(), height as u32)
                    .expect("foreground strip dimensions");
            pixmap.draw_pixmap(
                0,
                to,
                slice,
                &PixmapPaint {
                    opacity: f32::from(opacity) / 255.0,
                    ..PixmapPaint::default()
                },
                Transform::identity(),
                Some(clip),
            );
        };
        draw(self.header_y, self.header_y, self.header_height(), alpha[0]);
        draw(
            self.body_source_y(),
            self.body_y,
            self.body_height(),
            alpha[1],
        );
        outline(pixmap, self.bounds, self.radius, border, clip);
    }
}

#[cfg(test)]
fn test_view<T>(
    pixmap: &mut Pixmap,
    value: &T,
    view: impl FnOnce(ActivityRect) -> View,
    render: fn(&mut Pixmap, &T, View, &mut Pixmap, &mut Mask),
) {
    let (width, height) = (pixmap.width(), pixmap.height());
    let bounds = rect(0, 0, width as i32, height as i32).unwrap();
    let mut source = Pixmap::new(width, height).unwrap();
    let mut clip = Mask::new(width, height).unwrap();
    render(pixmap, value, view(bounds), &mut source, &mut clip);
}

fn text_width(value: &str, size: i32) -> i32 {
    HudTextWeight::Regular.width(value, size as f32).ceil() as i32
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
    let width = text_width(label, size).min(max_width);
    let x = right - width;
    if width > 0 {
        line(pixmap, label, x, y, width, size, rgba);
    }
    x
}

fn semibold(pixmap: &mut Pixmap, value: &str, x: i32, y: i32, w: i32, size: i32, rgba: [u8; 4]) {
    if let Some(r) = Rect::from_xywh(x as f32, y as f32, w as f32, (size + size / 3) as f32) {
        HudTextWeight::Semibold.paint(pixmap, value, r, size as f32, rgba);
    }
}

pub(super) fn chevron_turn(
    pixmap: &mut Pixmap,
    x: i32,
    y: i32,
    radius: i32,
    turn: f64,
    rgba: [u8; 4],
) {
    let (x, y, r) = (x as f32 + 0.5, y as f32 + 0.5, radius as f32);
    let (sin, cos) = if turn <= 0.0 {
        (0.0, 1.0)
    } else if turn >= 1.0 {
        (0.0, -1.0)
    } else {
        (std::f32::consts::PI * turn as f32).sin_cos()
    };
    let point = |dx, dy| (x + dx * cos - dy * sin, y + dx * sin + dy * cos);
    stroke_chevron(
        pixmap,
        [point(-r, -r / 2.0), point(0.0, r / 2.0), point(r, -r / 2.0)],
        r,
        rgba,
    );
}

pub(super) fn tag_chevron(
    pixmap: &mut Pixmap,
    (x, y): (i32, i32),
    radius: i32,
    amount: f64,
    rgba: [u8; 4],
) {
    let (x, y, r) = (x as f32 + 0.5, y as f32 + 0.5, radius as f32);
    // Flip the centerline rather than the stroke. At half progress the mark
    // becomes a horizontal line without losing its weight.
    let rise = (1.0 - 2.0 * amount as f32) * r / 2.0;
    stroke_chevron(
        pixmap,
        [(x - r, y - rise), (x, y + rise), (x + r, y - rise)],
        r,
        rgba,
    );
}

fn stroke_chevron(
    pixmap: &mut Pixmap,
    [left, middle, right]: [(f32, f32); 3],
    r: f32,
    rgba: [u8; 4],
) {
    let mut builder = PathBuilder::new();
    builder.move_to(left.0, left.1);
    builder.line_to(middle.0, middle.1);
    builder.line_to(right.0, right.1);
    if let Some(path) = builder.finish() {
        pixmap.stroke_path(
            &path,
            &paint(rgba),
            &Stroke {
                width: (r / 3.0).max(1.0),
                line_cap: LineCap::Round,
                line_join: LineJoin::Round,
                ..Default::default()
            },
            Transform::identity(),
            None,
        );
    }
}

fn chip_width(scale: u32) -> i32 {
    scaled(23, scale) + text_width(SHARED_LABEL, scaled(10, scale))
}

fn shared_chip(pixmap: &mut Pixmap, x: i32, y: i32, scale: u32, rgba: [u8; 4]) {
    let s = |n| scaled(n, scale);
    let width = chip_width(scale);
    let height = s(15);
    let mut fill_color = rgba;
    fill_color[3] = 33;
    if let Some(bounds) = rect(x, y, width, height) {
        rounded(pixmap, bounds, s(5), fill_color);
    }
    // Draw the warning mark so its placement doesn't depend on a fallback font.
    let center = (x + s(10)) as f32 + 0.5;
    let top = (y + s(3)) as f32 + 0.5;
    let bottom = (y + height - s(3)) as f32 - 0.5;
    let half = s(5) as f32;
    let mut triangle = PathBuilder::new();
    triangle.move_to(center, top);
    triangle.line_to(center + half, bottom);
    triangle.line_to(center - half, bottom);
    triangle.close();
    if let Some(path) = triangle.finish() {
        pixmap.stroke_path(
            &path,
            &paint(rgba),
            &Stroke {
                width: s(1) as f32 * 0.8,
                line_join: LineJoin::Round,
                ..Default::default()
            },
            Transform::identity(),
            None,
        );
    }
    fill(pixmap, x + s(10), y + s(6), s(1), s(2), rgba);
    fill(pixmap, x + s(10), y + s(9), s(1), s(1), rgba);
    line(
        pixmap,
        SHARED_LABEL,
        x + s(17),
        y + s(1),
        width - s(17),
        s(10),
        rgba,
    );
}

#[derive(PartialEq, Eq)]
pub(super) struct List {
    pub scale: u32,
    pub collapsed: bool,
    pub body: bool,
    pub feedback: Feedback,
    pub controls: bool,
    pub rows: Vec<Row>,
    pub hidden: usize,
    pub working: usize,
    pub ended: usize,
}

impl List {
    const HEADER: i32 = 53;
    const ROW_HEIGHT: i32 = 52;
    const ROW_INSET: i32 = 8;
    const STEP_HEIGHT: i32 = 18;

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
            + if self.body {
                self.rows
                    .iter()
                    .map(|row| self.row_height(row))
                    .sum::<i32>()
                    + s(if self.hidden > 0 { 25 } else { 5 })
            } else {
                0
            }
    }

    fn steps_height(&self, row: &Row) -> i32 {
        if row.steps.open && !row.steps.list.is_empty() {
            scaled(
                Self::STEP_HEIGHT * row.steps.list.len() as i32 + 6,
                self.scale,
            )
        } else {
            0
        }
    }

    fn row_height(&self, row: &Row) -> i32 {
        scaled(Self::ROW_HEIGHT, self.scale) + self.steps_height(row)
    }

    /// The row with steps at a point relative to the header's top left corner.
    pub(super) fn row_at(&self, width: i32, above: bool, (x, y): (i32, i32)) -> Option<usize> {
        if !self.controls || self.collapsed || !self.body || x < 0 || x >= width {
            return None;
        }
        let header = scaled(Self::HEADER, self.scale);
        let mut top = if above {
            header - self.height()
        } else {
            header
        };
        for (index, row) in self.rows.iter().enumerate() {
            let height = self.row_height(row);
            if y >= top && y < top + height {
                return (!row.steps.list.is_empty()).then_some(index);
            }
            top += height;
        }
        None
    }

    /// Reconstruct the maximum height that the prior placement format normalized.
    pub(super) fn height_for(&self, max_rows: usize) -> i32 {
        let s = |n| scaled(n, self.scale);
        let count = self.rows.len().min(max_rows);
        s(Self::HEADER)
            + count as i32 * s(Self::ROW_HEIGHT)
            + s(if count < self.rows.len() { 25 } else { 5 })
    }

    pub(super) fn header(&self, width: i32) -> ActivityRect {
        rect(0, 0, width, scaled(Self::HEADER, self.scale)).expect("list dimensions")
    }

    pub(super) fn toggle(&self, width: i32) -> Option<ActivityRect> {
        let s = |n| scaled(n, self.scale);
        if !self.controls {
            return None;
        }
        let size = s(24);
        rect(width - s(Self::ROW_INSET) - size, s(13), size, size)
    }

    #[cfg(test)]
    pub(super) fn paint(pixmap: &mut Pixmap, list: &Self) {
        test_view(pixmap, list, View::full, Self::paint_frame);
    }

    pub(super) fn paint_frame(
        pixmap: &mut Pixmap,
        list: &Self,
        view: View,
        foreground: &mut Pixmap,
        clip: &mut Mask,
    ) {
        let w = view.bounds.width as i32;
        let h = scaled(Self::HEADER, list.scale);
        let panel = Panel::new(view, list.scale, h);
        let full_body = view.backing_height as i32 - h;
        let turn = if full_body > 0 {
            f64::from(panel.body_height()) / f64::from(full_body)
        } else {
            f64::from(u8::from(!list.collapsed))
        };
        foreground.fill(Color::TRANSPARENT);
        list.paint_header(foreground, w, view.header_y, turn);
        if list.body && panel.body_height() > 0 && view.foreground > 0 {
            list.paint_rows(foreground, w, panel.body_source_y());
        }
        panel.backing(pixmap, clip, LIST_HEADER_ALPHA, BODY_ALPHA, panel.above);
        let border = if list.feedback == Feedback::Drag {
            [139, 196, 255, 255]
        } else {
            BORDER
        };
        panel.foreground(pixmap, foreground, clip, [255, view.foreground], border);
    }

    fn paint_header(&self, pixmap: &mut Pixmap, w: i32, y: i32, turn: f64) {
        let s = |n| scaled(n, self.scale);
        if matches!(self.feedback, Feedback::Header | Feedback::Drag) {
            if let Some(bounds) = rect(s(4), y + s(4), w - s(8), s(44)) {
                rounded(pixmap, bounds, s(8), CONTROL);
            }
        }
        if self.controls {
            for i in 0..3 {
                for j in 0..2 {
                    fill(
                        pixmap,
                        s(9 + j * 5),
                        y + s(20 + i * 5),
                        s(2),
                        s(2),
                        SECONDARY,
                    );
                }
            }
        }
        let lead = s(23);
        let room = w - lead - s(if self.controls { 42 } else { 21 });
        semibold(
            pixmap,
            "Agents on this desktop",
            lead,
            y + s(8),
            room,
            s(16),
            TEXT,
        );
        let summary = format!("{} working · {} ended", self.working, self.ended);
        line(pixmap, &summary, lead, y + s(30), room, s(11), SECONDARY);
        if let Some(mut r) = self.toggle(w) {
            r.y += y;
            let color = match self.feedback {
                Feedback::Toggle => Some(CONTROL_HOVER),
                Feedback::TogglePressed => Some(CONTROL_PRESSED),
                _ => None,
            };
            if let Some(color) = color {
                rounded(pixmap, r, s(6), color);
            }
            chevron_turn(
                pixmap,
                r.x + r.width as i32 / 2,
                r.y + r.height as i32 / 2,
                s(4),
                turn,
                TEXT,
            );
        }
    }

    fn paint_rows(&self, pixmap: &mut Pixmap, w: i32, mut y: i32) {
        let s = |n| scaled(n, self.scale);
        let lead = s(23);
        let room = w - lead - s(23);
        let size = s(11);
        for (index, row) in self.rows.iter().enumerate() {
            let (title, detail, warning) = if row.state == State::Working {
                (TEXT, SECONDARY, SHARED)
            } else {
                (ENDED_TEXT, ENDED_SECONDARY, SHARED_ENDED)
            };
            let inset = s(Self::ROW_INSET);
            if let Some(r) = rect(inset, y, w - 2 * inset, s(47) + self.steps_height(row)) {
                let fill = if self.feedback == Feedback::Row(index) {
                    CONTROL
                } else {
                    ROW
                };
                rounded(pixmap, r, s(7), fill);
            }
            fill(pixmap, s(11), y + s(8), s(4), s(30), row.accent());
            let title_size = s(13);
            let age_x = right_line(
                pixmap,
                &row.age_label(),
                w - s(23),
                y + s(5) + title_size - size,
                s(65),
                size,
                detail,
            );
            semibold(
                pixmap,
                &row.identity(),
                lead,
                y + s(5),
                age_x - lead - s(4),
                title_size,
                title,
            );
            let status = match &row.steps.status {
                Some(now) => now.clone(),
                None if row.state == State::Ended || row.action.is_empty() => {
                    row.state.label().to_owned()
                }
                None => format!("{} · {}", row.state.label(), row.action),
            };
            // The disclosure chevron takes the right end of the status lines.
            let room = if self.controls && !row.steps.list.is_empty() {
                chevron_turn(
                    pixmap,
                    w - s(29),
                    y + s(31),
                    s(3),
                    f64::from(u8::from(row.steps.open)),
                    detail,
                );
                room - s(18)
            } else {
                room
            };
            let status_width = text_width(&status, size);
            let chip = chip_width(self.scale);
            if row.shared && status_width + s(7) + chip > room {
                line(pixmap, &status, lead, y + s(19), room, size, detail);
                let label = text_width("Route", size) + s(7);
                let chip_x = if label + chip <= room {
                    line(pixmap, "Route", lead, y + s(32), label, size, detail);
                    lead + label
                } else {
                    lead
                };
                shared_chip(pixmap, chip_x, y + s(31), self.scale, warning);
            } else {
                line(pixmap, &status, lead, y + s(25), room, size, detail);
                if row.shared {
                    shared_chip(
                        pixmap,
                        lead + status_width + s(7),
                        y + s(24),
                        self.scale,
                        warning,
                    );
                }
            }
            if self.steps_height(row) > 0 {
                let mut step_y = y + s(45);
                for (step, result) in &row.steps.list {
                    let color = match *result {
                        "Refused" | "Not met" => STEP_FAILED,
                        _ => detail,
                    };
                    let state_x = right_line(pixmap, result, w - s(23), step_y, s(70), size, color);
                    line(
                        pixmap,
                        step,
                        lead,
                        step_y,
                        state_x - lead - s(8),
                        size,
                        title,
                    );
                    step_y += s(Self::STEP_HEIGHT);
                }
            }
            y += self.row_height(row);
        }
        if self.hidden > 0 {
            line(
                pixmap,
                &format!("+{} more", self.hidden),
                lead,
                y,
                room,
                size,
                SECONDARY,
            );
        }
    }
}

pub(super) enum Thumbnail {
    Pending,
    Ready(Arc<Pixmap>),
}

impl PartialEq for Thumbnail {
    fn eq(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::Pending, Self::Pending) => true,
            (Self::Ready(a), Self::Ready(b)) => Arc::ptr_eq(a, b),
            _ => false,
        }
    }
}
impl Eq for Thumbnail {}

#[derive(PartialEq, Eq)]
enum Route {
    None,
    Inline(i32),
    Row(i32),
    Stacked,
}

#[derive(PartialEq, Eq)]
pub(super) struct Card {
    scale: u32,
    row: Row,
    above: bool,
    route: Route,
    value_x: i32,
    thumbnail: Option<(Thumbnail, i32, i32)>,
}

impl Card {
    const HEADER: i32 = 46;
    const ROW_TOP: i32 = 7;
    const ROW_STEP: i32 = 18;
    const ACTION_TOP: i32 = Self::ROW_TOP + 3 * Self::ROW_STEP;

    pub(super) fn layout(
        label: ActivityRect,
        work: ActivityRect,
        scale: u32,
        row: Row,
        thumbnail: Option<Thumbnail>,
    ) -> Option<(ActivityRect, Self)> {
        let s = |n| scaled(n, scale);
        let width = s(310).min(work.width as i32);
        if width < s(120) {
            return None;
        }
        let lead = s(14);
        let size = s(11);
        let right = width - lead;
        let headings = ["Intent", "Window", "App", "Last action"];
        let value_x = lead
            + s(12)
            + headings
                .map(|name| text_width(name, size))
                .into_iter()
                .max()?;
        let route = if row.shared {
            let chip = chip_width(scale);
            let inline_x = value_x + text_width(Self::action(&row), size) + s(7);
            let route_x = value_x.min(right - chip);
            if inline_x + chip <= right {
                Route::Inline(inline_x)
            } else if route_x >= lead + text_width("Route", size) + s(7) {
                Route::Row(route_x)
            } else {
                Route::Stacked
            }
        } else {
            Route::None
        };
        let row_bottom = Self::last_row(&row, &route);
        let text_height = s(Self::HEADER) + s(row_bottom + 20);
        let image_top = s(Self::HEADER) + s(row_bottom + 40);
        let image_overhead = image_top + lead;
        let image_size = |thumb: &Thumbnail, room: i32| {
            let (iw, ih) = match thumb {
                Thumbnail::Pending => (16.0, 9.0),
                Thumbnail::Ready(image) => (f64::from(image.width()), f64::from(image.height())),
            };
            let max_h = (room - image_overhead).min(s(110));
            let fit = (f64::from(width - 2 * lead) / iw).min(f64::from(max_h) / ih);
            let (w, h) = ((iw * fit).round() as i32, (ih * fit).round() as i32);
            (w > 0 && h > 0).then_some((w, h))
        };
        let above_edge = label.y - s(6);
        let below_edge = label.y + label.height as i32 + s(6);
        let bottom = work.y + work.height as i32;
        let above_room = above_edge - work.y;
        let below_room = bottom - below_edge;
        let desired = thumbnail
            .as_ref()
            .and_then(|thumb| image_size(thumb, work.height as i32))
            .map_or(text_height, |(_, h)| image_overhead + h);
        let above = below_room < desired && above_room > below_room;
        let room = if above { above_room } else { below_room };
        if room < text_height {
            return None;
        }
        let thumbnail = thumbnail.and_then(|thumb| {
            let (w, h) = image_size(&thumb, room)?;
            Some((thumb, w, h))
        });
        let height = thumbnail
            .as_ref()
            .map_or(text_height, |(_, _, h)| image_overhead + h);
        let y = if above {
            above_edge - height
        } else {
            below_edge
        };
        Some((
            rect(
                label.x.clamp(work.x, work.x + work.width as i32 - width),
                y,
                width,
                height,
            )?,
            Self {
                scale,
                row,
                above,
                route,
                value_x,
                thumbnail,
            },
        ))
    }

    fn action(row: &Row) -> &str {
        if row.action.is_empty() {
            "No result yet"
        } else {
            &row.action
        }
    }

    fn last_row(row: &Row, route: &Route) -> i32 {
        Self::ACTION_TOP
            + match route {
                Route::Row(_) => Self::ROW_STEP,
                Route::Stacked => 2 * Self::ROW_STEP,
                _ => 0,
            }
            + if row.detail.is_empty() {
                0
            } else {
                Self::ROW_STEP
            }
    }

    pub(super) fn view(&self, full: ActivityRect, sample: RevealFrame) -> Option<View> {
        View::card(full, self.above, sample)
    }

    #[cfg(test)]
    pub(super) fn paint(pixmap: &mut Pixmap, card: &Self) {
        test_view(
            pixmap,
            card,
            |bounds| card.view(bounds, RevealFrame::OPEN).unwrap(),
            Self::paint_frame,
        );
    }

    pub(super) fn paint_frame(
        pixmap: &mut Pixmap,
        card: &Self,
        view: View,
        foreground: &mut Pixmap,
        clip: &mut Mask,
    ) {
        let w = view.bounds.width as i32;
        let h = scaled(Self::HEADER, card.scale);
        let panel = Panel::new(view, card.scale, h);
        foreground.fill(Color::TRANSPARENT);
        if view.foreground > 0 {
            card.paint_header(foreground, w, view.header_y);
            if panel.body_height() > 0 {
                card.paint_body(foreground, w, panel.body_source_y(), clip);
            }
        }
        let fade = |alpha: u8| ((u16::from(alpha) * u16::from(view.backing) + 127) / 255) as u8;
        let backing = fade(BODY_ALPHA);
        panel.backing(pixmap, clip, backing, backing, card.above);
        let mut border = BORDER;
        border[3] = fade(border[3]);
        panel.foreground(pixmap, foreground, clip, [view.foreground; 2], border);
    }

    fn paint_header(&self, pixmap: &mut Pixmap, w: i32, y: i32) {
        let s = |n| scaled(n, self.scale);
        let row = &self.row;
        let lead = s(23);
        let right = w - s(14);
        let title_size = s(13);
        let detail_size = s(11);
        fill(pixmap, s(13), y + s(9), s(4), s(13), row.accent);
        let age_x = right_line(
            pixmap,
            &row.age_label(),
            right,
            y + s(8) + title_size - detail_size,
            s(68),
            detail_size,
            SECONDARY,
        );
        semibold(
            pixmap,
            &row.identity(),
            lead,
            y + s(8),
            age_x - lead - s(4),
            title_size,
            TEXT,
        );
        line(
            pixmap,
            row.state.label(),
            lead,
            y + s(25),
            right - lead,
            detail_size,
            SECONDARY,
        );
        fill(pixmap, s(14), y + s(44), w - 2 * s(14), 1, BORDER);
    }

    fn paint_body(&self, pixmap: &mut Pixmap, w: i32, y: i32, clip: &mut Mask) {
        let s = |n| scaled(n, self.scale);
        let row = &self.row;
        let lead = s(14);
        let size = s(11);
        let right = w - lead;
        let (primary, secondary, warning) = (TEXT, SECONDARY, SHARED);
        let heading = |pixmap: &mut Pixmap, label: &str, top| {
            line(
                pixmap,
                label,
                lead,
                y + s(top),
                self.value_x - lead,
                size,
                secondary,
            );
        };
        let mut top = Self::ROW_TOP;
        for (label, value, empty) in [
            ("Intent", row.intent.as_str(), "Not set"),
            ("Window", row.title.as_str(), "Not observed"),
            ("App", row.app.as_str(), "Not observed"),
            ("Last action", row.action.as_str(), "No result yet"),
        ] {
            heading(pixmap, label, top);
            line(
                pixmap,
                if value.is_empty() { empty } else { value },
                self.value_x,
                y + s(top),
                right - self.value_x,
                size,
                if value.is_empty() { secondary } else { primary },
            );
            top += Self::ROW_STEP;
        }
        match self.route {
            Route::None => (),
            Route::Inline(x) => {
                shared_chip(pixmap, x, y + s(Self::ACTION_TOP - 1), self.scale, warning)
            }
            Route::Row(x) => {
                heading(pixmap, "Route", top);
                shared_chip(pixmap, x, y + s(top - 1), self.scale, warning);
            }
            Route::Stacked => {
                heading(pixmap, "Route", top);
                shared_chip(
                    pixmap,
                    lead,
                    y + s(top + Self::ROW_STEP - 1),
                    self.scale,
                    warning,
                );
            }
        }
        let last = Self::last_row(row, &self.route);
        if !row.detail.is_empty() {
            let y = y + s(last);
            if let Some(bounds) = rect(lead - s(4), y - s(2), w - 2 * (lead - s(4)), s(17)) {
                rounded(pixmap, bounds, s(5), ROW);
            }
            line(pixmap, &row.detail, lead, y, w - 2 * lead, size, primary);
        }
        if let Some((thumbnail, width, height)) = &self.thumbnail {
            line(
                pixmap,
                "Last image",
                lead,
                y + s(last + 24),
                w - 2 * lead,
                size,
                secondary,
            );
            let bounds =
                rect(lead, y + s(last + 40), *width, *height).expect("thumbnail dimensions");
            self.paint_thumbnail(pixmap, clip, bounds, thumbnail);
        }
    }

    fn paint_thumbnail(
        &self,
        pixmap: &mut Pixmap,
        clip: &mut Mask,
        bounds: ActivityRect,
        thumbnail: &Thumbnail,
    ) {
        let radius = scaled(6, self.scale);
        round_clip(clip, bounds, radius);
        let (w, h) = (bounds.width as f32, bounds.height as f32);
        let (x, y) = (bounds.x as f32, bounds.y as f32);
        if let Some(r) = Rect::from_xywh(x, y, w, h) {
            pixmap.fill_rect(
                r,
                &paint([28, 39, 56, 255]),
                Transform::identity(),
                Some(clip),
            );
        }
        if let Thumbnail::Ready(image) = thumbnail {
            let (iw, ih) = (image.width() as f32, image.height() as f32);
            let fit = (w / iw).min(h / ih);
            pixmap.draw_pixmap(
                0,
                0,
                image.as_ref().as_ref(),
                &PixmapPaint {
                    quality: FilterQuality::Bilinear,
                    ..PixmapPaint::default()
                },
                Transform::from_scale(fit, fit)
                    .post_translate(x + (w - iw * fit) * 0.5, y + (h - ih * fit) * 0.5),
                Some(clip),
            );
        }
        outline(pixmap, bounds, radius, BORDER, clip);
    }
}
