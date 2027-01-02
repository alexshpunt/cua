// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Aleksandr Shpuntenko

//! Shapes and text in the colors of the list and the marks.

use tiny_skia::{
    Color, FillRule, Paint, Path, PathBuilder, Pixmap, PremultipliedColorU8, Rect, Shader, Stroke,
    Transform,
};

pub(super) type Rgba = [u8; 4];

/// Pixels at `scale` percent.
pub(super) fn scaled(value: i32, scale: u32) -> i32 {
    (value * scale as i32 + 50) / 100
}

pub(super) fn solid([r, g, b, a]: Rgba) -> Paint<'static> {
    Paint {
        shader: Shader::SolidColor(Color::from_rgba8(r, g, b, a)),
        anti_alias: true,
        ..Default::default()
    }
}

pub(super) fn fill_rect(pixmap: &mut Pixmap, x: i32, y: i32, w: i32, h: i32, rgba: Rgba) {
    if let Some(rect) = Rect::from_xywh(x as f32, y as f32, w as f32, h as f32) {
        pixmap.fill_rect(rect, &solid(rgba), Transform::identity(), None);
    }
}

pub(super) fn fill(pixmap: &mut Pixmap, path: Option<Path>, rgba: Rgba) {
    if let Some(path) = path {
        let paint = solid(rgba);
        pixmap.fill_path(
            &path,
            &paint,
            FillRule::Winding,
            Transform::identity(),
            None,
        );
    }
}

pub(super) fn stroke(pixmap: &mut Pixmap, path: Option<Path>, rgba: Rgba, stroke: &Stroke) {
    if let Some(path) = path {
        pixmap.stroke_path(&path, &solid(rgba), stroke, Transform::identity(), None);
    }
}

pub(super) fn rounded(x: f32, y: f32, w: f32, h: f32, radius: f32) -> Option<Path> {
    let r = radius.min(w / 2.0).min(h / 2.0);
    if r <= 0.0 {
        return None;
    }
    let (right, bottom) = (x + w, y + h);
    let near = r * (1.0 - 0.552_284_8);
    let mut path = PathBuilder::new();
    path.move_to(x + r, y);
    path.line_to(right - r, y);
    path.cubic_to(right - near, y, right, y + near, right, y + r);
    path.line_to(right, bottom - r);
    path.cubic_to(
        right,
        bottom - near,
        right - near,
        bottom,
        right - r,
        bottom,
    );
    path.line_to(x + r, bottom);
    path.cubic_to(x + near, bottom, x, bottom - near, x, bottom - r);
    path.line_to(x, y + r);
    path.cubic_to(x, y + near, x + near, y, x + r, y);
    path.close();
    path.finish()
}

/// The whole picture as the plate of a label.
pub(super) fn plate(pixmap: &mut Pixmap, scale: u32, [r, g, b]: [u8; 3], edge: Rgba) {
    let scale = scale as f32 / 100.0;
    let width = scale.max(1.0);
    let path = rounded(
        width / 2.0,
        width / 2.0,
        pixmap.width() as f32 - width,
        pixmap.height() as f32 - width,
        7.0 * scale,
    );
    fill(pixmap, path.clone(), [r, g, b, 255]);
    let line = Stroke {
        width,
        ..Stroke::default()
    };
    stroke(pixmap, path, edge, &line);
}

pub(super) fn dim(pixmap: &mut Pixmap, alpha: u8) {
    if alpha < 255 {
        for byte in pixmap.data_mut() {
            *byte = (u16::from(*byte) * u16::from(alpha) / 255) as u8;
        }
    }
}

#[derive(Clone, Copy)]
pub(super) enum Font {
    Regular,
    Semibold,
}

impl Font {
    fn advance(self, c: char, size: i32) -> i32 {
        let font = cursor_overlay::fork::font(matches!(self, Self::Semibold));
        font.map_or(0, |font| {
            font.metrics(c, size as f32).advance_width.round() as i32
        })
    }

    pub(super) fn width(self, text: &str, size: i32) -> i32 {
        text.chars().map(|c| self.advance(c, size)).sum()
    }

    /// Write one line with its top left corner at `at`. What does not fit into
    /// `room` ends with an ellipsis.
    pub(super) fn write(
        self,
        pixmap: &mut Pixmap,
        text: &str,
        (mut x, y): (i32, i32),
        room: i32,
        size: i32,
        rgba: Rgba,
    ) {
        let Some(font) = cursor_overlay::fork::font(matches!(self, Self::Semibold)) else {
            return;
        };
        let right = x + room;
        let whole = self.width(text, size) <= room;
        let end = right - if whole { 0 } else { self.advance('…', size) };
        let mut letters = text.chars().collect::<Vec<_>>();
        if !whole {
            let mut reach = x;
            letters.retain(|&c| {
                reach += self.advance(c, size);
                reach <= end
            });
            letters.push('…');
        }
        for c in letters {
            let (metrics, coverage) = font.rasterize(c, size as f32);
            let top = y + size - metrics.height as i32 - metrics.ymin;
            for (index, &coverage) in coverage.iter().enumerate() {
                let px = x + metrics.xmin + (index % metrics.width) as i32;
                let py = top + (index / metrics.width) as i32;
                if px < right {
                    blend(pixmap, (px, py), rgba, coverage);
                }
            }
            x += metrics.advance_width.round() as i32;
        }
    }
}

fn blend(pixmap: &mut Pixmap, (x, y): (i32, i32), [r, g, b, a]: Rgba, coverage: u8) {
    let (width, height) = (pixmap.width() as i32, pixmap.height() as i32);
    if coverage == 0 || !(0..width).contains(&x) || !(0..height).contains(&y) {
        return;
    }
    let pixel = &mut pixmap.pixels_mut()[(y * width + x) as usize];
    let cover = u32::from(coverage) * u32::from(a) / 255;
    let mix =
        |new: u8, old: u8| ((u32::from(new) * cover + u32::from(old) * (255 - cover)) / 255) as u8;
    let mixed = PremultipliedColorU8::from_rgba(
        mix(r, pixel.red()),
        mix(g, pixel.green()),
        mix(b, pixel.blue()),
        mix(255, pixel.alpha()),
    );
    *pixel = mixed.unwrap_or(*pixel);
}
