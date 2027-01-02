// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Aleksandr Shpuntenko

//! Posted input that real programs read or drop, as measured with another window
//! in front and the pointer away from the target.
//!
//! Chrome, Edge and VS Code take posted clicks, drags, keys and text in their
//! top-level window, and chords whose modifiers [`super::key_state`] holds. They
//! also take a posted wheel while the page is visible: see
//! [`super::delivery::chromium_window_is_occluded`]. Blender reads the real
//! pointer and raw keys, so it drops all but the wheel.

use super::{delivery::read_class_name, is_chromium_target_window};
use crate::hybrid_chromium::Event;

/// Whether the window drops this input. `None` for a window that nobody measured.
pub(super) fn drops(hwnd: u64, event: Event) -> Option<bool> {
    if is_chromium_target_window(hwnd) {
        Some(false)
    } else if read_class_name(hwnd) == "GHOST_WindowClass" {
        Some(event != Event::Scroll)
    } else {
        None
    }
}
