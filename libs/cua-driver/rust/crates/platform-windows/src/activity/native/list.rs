// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Aleksandr Shpuntenko

//! The list of the agents on this desktop.

use super::draw::{fill, fill_rect, rounded, scaled, solid, Font, Rgba};
use crate::activity::message::Rect;
use tiny_skia::{
    Color, GradientStop, LineCap, LineJoin, LinearGradient, Mask, PathBuilder, Pixmap, PixmapPaint,
    Point, SpreadMode, Stroke, Transform,
};

const TEXT: Rgba = [244, 247, 253, 255];
const SECONDARY: Rgba = [190, 204, 224, 255];
const ENDED_TEXT: Rgba = [200, 211, 229, 255];
const ENDED_SECONDARY: Rgba = [158, 175, 200, 255];
const FAILED: Rgba = [255, 138, 128, 255];
const BORDER: Rgba = [117, 139, 173, 174];
const DRAGGED: Rgba = [139, 196, 255, 255];
const ROW: Rgba = [127, 149, 187, 25];
const HOVERED: Rgba = [133, 158, 198, 50];
const BUTTON: Rgba = [161, 185, 225, 96];
const BUTTON_PRESSED: Rgba = [161, 185, 225, 136];
const HEADER_ALPHA: u8 = 242;
const BODY_ALPHA: u8 = 247;

const HEADER: i32 = 53;
const ROW_HEIGHT: i32 = 52;
const ROW_INSET: i32 = 8;
const STEP_HEIGHT: i32 = 18;

#[derive(Clone, Debug, PartialEq)]
pub(super) struct Row {
    pub(super) id: String,
    pub(super) name: String,
    /// The process of the host.
    pub(super) pid: Option<u32>,
    pub(super) status: String,
    /// Seconds since the last action.
    pub(super) age: Option<u64>,
    pub(super) working: bool,
    pub(super) accent: Rgba,
    /// The last actions with their results, oldest first.
    pub(super) steps: Vec<(String, &'static str)>,
    pub(super) open: bool,
}

/// What the pointer does with the list.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum Hover {
    Nothing,
    Header,
    Toggle,
    TogglePressed,
    Row(usize),
    Dragging,
}

#[derive(Clone, Debug, PartialEq)]
pub(super) struct List {
    pub(super) scale: u32,
    pub(super) width: i32,
    /// It can be moved, and its rows open.
    pub(super) controls: bool,
    pub(super) hover: Hover,
    pub(super) rows: Vec<Row>,
    /// The rows that find no place.
    pub(super) hidden: usize,
    /// How many agents work, and how many ended.
    pub(super) counts: (usize, usize),
    /// The rows are above the header.
    pub(super) above: bool,
    /// The height of the rows that shows now.
    pub(super) shown: i32,
    pub(super) body_alpha: u8,
}

pub(super) fn age_label(seconds: u64) -> String {
    match seconds {
        0..=59 => format!("{seconds}s ago"),
        60..=3_599 => format!("{}m ago", seconds / 60),
        3_600..=86_399 => format!("{}h ago", seconds / 3_600),
        _ => format!("{}d ago", seconds / 86_400),
    }
}

impl List {
    fn px(&self, value: i32) -> i32 {
        scaled(value, self.scale)
    }

    pub(super) fn header_height(&self) -> i32 {
        self.px(HEADER)
    }

    /// The top of the header in the picture.
    pub(super) fn header_y(&self) -> i32 {
        if self.above {
            self.shown
        } else {
            0
        }
    }

    pub(super) fn body_height(&self) -> i32 {
        if self.rows.is_empty() {
            return 0;
        }
        let rows = self.rows.iter().map(|row| self.row_height(row));
        rows.sum::<i32>() + self.rows_y() + self.px(if self.hidden > 0 { 25 } else { 5 })
    }

    /// The top of the first row in the body. The header is not there to keep it
    /// away from the border.
    fn rows_y(&self) -> i32 {
        if self.above {
            self.px(5)
        } else {
            0
        }
    }

    fn steps_height(&self, row: &Row) -> i32 {
        if row.open && !row.steps.is_empty() {
            self.px(STEP_HEIGHT * row.steps.len() as i32 + 6)
        } else {
            0
        }
    }

    fn row_height(&self, row: &Row) -> i32 {
        self.px(ROW_HEIGHT) + self.steps_height(row)
    }

    /// Close and hide rows until all others fit into `room`.
    pub(super) fn fit(&mut self, room: i32) {
        if self.body_height() <= room {
            return;
        }
        let most = (room - self.px(30)).max(0) / self.px(ROW_HEIGHT);
        self.hidden = self.rows.len().saturating_sub(most as usize);
        self.rows.truncate(most as usize);
        for index in (0..self.rows.len()).rev() {
            if self.body_height() <= room {
                break;
            }
            self.rows[index].open = false;
        }
    }

    /// The row with steps at a point, which counts from the header.
    pub(super) fn row_at(&self, (x, y): (i32, i32)) -> Option<usize> {
        if !self.controls || self.shown == 0 || !(0..self.width).contains(&x) {
            return None;
        }
        let mut top = if self.above {
            -self.shown
        } else {
            self.header_height()
        } + self.rows_y();
        for (index, row) in self.rows.iter().enumerate() {
            let bottom = top + self.row_height(row);
            if (top..bottom).contains(&y) {
                return (!row.steps.is_empty()).then_some(index);
            }
            top = bottom;
        }
        None
    }

    pub(super) fn in_header(&self, (x, y): (i32, i32)) -> bool {
        (0..self.width).contains(&x) && (0..self.header_height()).contains(&y)
    }

    fn toggle(&self) -> Option<Rect> {
        let size = self.px(24);
        let x = self.width - self.px(ROW_INSET) - size;
        Rect::new(x, self.px(13), size, size).filter(|_| self.controls)
    }

    pub(super) fn in_toggle(&self, (x, y): (i32, i32)) -> bool {
        self.toggle().is_some_and(|toggle| toggle.contains(x, y))
    }

    pub(super) fn paint(pixmap: &mut Pixmap, list: &Self) {
        list.draw(pixmap);
    }

    fn draw(&self, pixmap: &mut Pixmap) -> Option<()> {
        let (width, height) = (pixmap.width() as f32, pixmap.height() as f32);
        let identity = Transform::identity();
        let radius = self.px(12) as f32;
        let mut inside = Mask::new(pixmap.width(), pixmap.height())?;
        let plate = rounded(0.0, 0.0, width, height, radius)?;
        inside.fill_path(&plate, tiny_skia::FillRule::Winding, true, identity);

        let (header_y, header) = (self.header_y(), self.header_height());
        let body_y = if self.above { 0 } else { header };
        for (y, high, alpha) in [
            (header_y, header, HEADER_ALPHA),
            (body_y, self.shown, BODY_ALPHA),
        ] {
            let part = tiny_skia::Rect::from_xywh(0.0, y as f32, width, high as f32);
            if let Some(part) = part {
                let shade = self.shade(height, alpha);
                pixmap.fill_rect(part, &shade, identity, Some(&inside));
            }
        }
        self.draw_header(pixmap, header_y);
        if self.shown > 0 && self.body_alpha > 0 {
            let mut body = Pixmap::new(pixmap.width(), self.shown as u32)?;
            self.draw_rows(&mut body);
            let paint = PixmapPaint {
                opacity: f32::from(self.body_alpha) / 255.0,
                ..PixmapPaint::default()
            };
            pixmap.draw_pixmap(0, body_y, body.as_ref(), &paint, identity, Some(&inside));
        }
        let border = match self.hover {
            Hover::Dragging => DRAGGED,
            _ => BORDER,
        };
        let edge = rounded(0.5, 0.5, width - 1.0, height - 1.0, radius)?;
        let line = Stroke::default();
        pixmap.stroke_path(&edge, &solid(border), &line, identity, Some(&inside));
        Some(())
    }

    /// Dark, and darker at the side where the list grows.
    fn shade(&self, height: f32, alpha: u8) -> tiny_skia::Paint<'static> {
        let depth = (self.px(7) as f32).min(height);
        let (inner, edge) = if self.above {
            (depth, 0.0)
        } else {
            (height - depth, height)
        };
        let stop = |at, r, g, b| GradientStop::new(at, Color::from_rgba8(r, g, b, alpha));
        let stops = vec![
            stop(0.0, 15, 23, 38),
            stop(0.5, 12, 19, 32),
            stop(1.0, 5, 9, 18),
        ];
        let (from, to) = (Point::from_xy(0.0, inner), Point::from_xy(0.0, edge));
        let gradient = LinearGradient::new(from, to, stops, SpreadMode::Pad, Transform::identity());
        let mut paint = solid([15, 23, 38, alpha]);
        if let Some(gradient) = gradient {
            paint.shader = gradient;
        }
        paint
    }

    fn plate(&self, pixmap: &mut Pixmap, at: Rect, radius: i32, rgba: Rgba) {
        let (x, y, w, h) = (at.x as f32, at.y as f32, at.width as f32, at.height as f32);
        fill(pixmap, rounded(x, y, w, h, self.px(radius) as f32), rgba);
    }

    fn draw_header(&self, pixmap: &mut Pixmap, y: i32) {
        let s = |n| self.px(n);
        if matches!(self.hover, Hover::Header | Hover::Dragging) {
            if let Some(at) = Rect::new(s(4), y + s(4), self.width - s(8), s(44)) {
                self.plate(pixmap, at, 8, HOVERED);
            }
        }
        if self.controls {
            // The handle.
            for dot in 0..6 {
                let (column, row) = (dot % 2, dot / 2);
                let (x, y) = (s(9 + column * 5), y + s(20 + row * 5));
                fill_rect(pixmap, x, y, s(2), s(2), SECONDARY);
            }
        }
        let lead = s(23);
        let room = self.width - lead - s(if self.controls { 42 } else { 21 });
        let title = "Agents on this desktop";
        Font::Semibold.write(pixmap, title, (lead, y + s(8)), room, s(16), TEXT);
        let (working, ended) = self.counts;
        let counts = format!("{working} working · {ended} ended");
        Font::Regular.write(pixmap, &counts, (lead, y + s(30)), room, s(11), SECONDARY);
        let Some(mut toggle) = self.toggle() else {
            return;
        };
        toggle.y += y;
        match self.hover {
            Hover::Toggle => self.plate(pixmap, toggle, 6, BUTTON),
            Hover::TogglePressed => self.plate(pixmap, toggle, 6, BUTTON_PRESSED),
            _ => {}
        }
        let turn = f64::from(self.shown) / f64::from(self.body_height().max(1));
        chevron(pixmap, toggle.center(), s(4), turn, TEXT);
    }

    fn draw_rows(&self, pixmap: &mut Pixmap) {
        let s = |n| self.px(n);
        let (lead, size) = (s(23), s(11));
        let right = self.width - s(23);
        let mut y = self.rows_y();
        for (index, row) in self.rows.iter().enumerate() {
            let (title, detail) = if row.working {
                (TEXT, SECONDARY)
            } else {
                (ENDED_TEXT, ENDED_SECONDARY)
            };
            let inset = s(ROW_INSET);
            let high = s(47) + self.steps_height(row);
            if let Some(at) = Rect::new(inset, y, self.width - 2 * inset, high) {
                let hovered = self.hover == Hover::Row(index);
                self.plate(pixmap, at, 7, if hovered { HOVERED } else { ROW });
            }
            let accent = match (row.working, row.accent) {
                (true, accent) => accent,
                (false, [r, g, b, _]) => [r / 3 + 62, g / 3 + 70, b / 3 + 81, 180],
            };
            fill_rect(pixmap, s(11), y + s(8), s(4), s(30), accent);
            let age = row.age.map_or_else(String::new, age_label);
            let age_y = y + s(5) + s(13) - size;
            let age_x = write_right(pixmap, &age, (right, age_y), s(65), size, detail);
            let name = match row.pid {
                Some(pid) => format!("{} · Pi {pid}", row.name),
                None => row.name.clone(),
            };
            let room = age_x - lead - s(4);
            Font::Semibold.write(pixmap, &name, (lead, y + s(5)), room, s(13), title);
            let mut room = right - lead;
            if self.controls && !row.steps.is_empty() {
                let at = (self.width - s(29), y + s(31));
                let turn = f64::from(u8::from(row.open));
                chevron(pixmap, at, s(3), turn, detail);
                room -= s(18);
            }
            Font::Regular.write(pixmap, &row.status, (lead, y + s(25)), room, size, detail);
            if self.steps_height(row) > 0 {
                let mut y = y + s(45);
                for (step, result) in &row.steps {
                    let failed = matches!(*result, "Refused" | "Not met");
                    let color = if failed { FAILED } else { detail };
                    let end = write_right(pixmap, result, (right, y), s(70), size, color);
                    let room = end - lead - s(8);
                    Font::Regular.write(pixmap, step, (lead, y), room, size, title);
                    y += s(STEP_HEIGHT);
                }
            }
            y += self.row_height(row);
        }
        if self.hidden > 0 {
            let more = format!("+{} more", self.hidden);
            Font::Regular.write(pixmap, &more, (lead, y), right - lead, size, SECONDARY);
        }
    }
}

/// Write a line that ends at `right`, and return where it begins.
fn write_right(
    pixmap: &mut Pixmap,
    text: &str,
    (right, y): (i32, i32),
    most: i32,
    size: i32,
    rgba: Rgba,
) -> i32 {
    let width = Font::Regular.width(text, size).min(most);
    Font::Regular.write(pixmap, text, (right - width, y), width, size, rgba);
    right - width
}

/// It points down, and up after a whole `turn`.
fn chevron(pixmap: &mut Pixmap, (x, y): (i32, i32), radius: i32, turn: f64, rgba: Rgba) {
    let r = radius as f32;
    let mut path = PathBuilder::new();
    path.move_to(-r, -r / 2.0);
    path.line_to(0.0, r / 2.0);
    path.line_to(r, -r / 2.0);
    let Some(path) = path.finish() else { return };
    let line = Stroke {
        width: (r / 3.0).max(1.0),
        line_cap: LineCap::Round,
        line_join: LineJoin::Round,
        ..Default::default()
    };
    let place =
        Transform::from_rotate(180.0 * turn as f32).post_translate(x as f32 + 0.5, y as f32 + 0.5);
    pixmap.stroke_path(&path, &solid(rgba), &line, place, None);
}
