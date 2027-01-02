// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Aleksandr Shpuntenko

//! The cursor and the fonts for the pictures that this fork draws itself.

use crate::raster::{rasterize, Look};
use std::sync::OnceLock;
use tiny_skia::{IntSize, Pixmap};

/// The cursor at rest, and where its tip is.
pub fn pointer(fill: [u8; 3], scale: f32) -> Option<(Pixmap, (i32, i32))> {
    let drawn = rasterize(&Look {
        fill,
        label: None,
        ripple: None,
        pressed: false,
        alpha: 1.0,
        scale,
    })?;
    let size = IntSize::from_wh(drawn.width, drawn.height)?;
    Some((Pixmap::from_vec(drawn.pixels, size)?, drawn.hotspot))
}

pub fn font(semibold: bool) -> Option<&'static fontdue::Font> {
    static SEMIBOLD: OnceLock<Option<fontdue::Font>> = OnceLock::new();
    if !semibold {
        return crate::raster::font();
    }
    let load = || {
        let bytes: &[u8] = include_bytes!("../assets/Inter-SemiBold.ttf");
        fontdue::Font::from_bytes(bytes, fontdue::FontSettings::default()).ok()
    };
    SEMIBOLD.get_or_init(load).as_ref()
}
