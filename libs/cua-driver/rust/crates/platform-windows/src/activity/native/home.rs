// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Aleksandr Shpuntenko

//! Where a person put the list. It survives the process that draws it.

use super::{draw::scaled, Monitor};
use crate::activity::message::Rect;
use serde::{Deserialize, Serialize};
use std::fs;
use std::path::Path;

/// The place is a share of the free room, so it also fits another resolution.
const WHOLE: i32 = 10_000;
// Drivers from 0.73 on read and write this file too.
const FILE: &str = "list-placement.v3";
const STAGING: &str = "list-placement.v3.tmp";

#[derive(Deserialize, Serialize)]
pub(super) struct Home {
    monitor: String,
    x: u16,
    y: u16,
    pub(super) collapsed: bool,
}

impl Default for Home {
    fn default() -> Self {
        Self {
            monitor: String::new(),
            x: WHOLE as u16,
            y: WHOLE as u16,
            collapsed: false,
        }
    }
}

impl Home {
    pub(super) fn load(folder: &Path) -> Self {
        let text = fs::read(folder.join(FILE)).unwrap_or_default();
        let home = serde_json::from_slice(&text).ok();
        let sane = |home: &Self| i32::from(home.x.max(home.y)) <= WHOLE;
        home.filter(sane).unwrap_or_default()
    }

    pub(super) fn save(&self, folder: &Path) {
        let Ok(text) = serde_json::to_vec(self) else {
            return;
        };
        let staging = folder.join(STAGING);
        if fs::write(&staging, text).is_ok() {
            let _ = fs::rename(staging, folder.join(FILE));
        }
    }

    /// The monitor of the list, or the primary one while that is unplugged.
    pub(super) fn monitor<'a>(&self, monitors: &'a [Monitor]) -> Option<&'a Monitor> {
        let named = monitors.iter().find(|monitor| monitor.name == self.monitor);
        named.or_else(|| monitors.first())
    }

    /// The header of the list at its place, or as close to `wanted` as fits.
    pub(super) fn header(
        &self,
        monitor: &Monitor,
        (width, height): (i32, i32),
        wanted: Option<(i32, i32)>,
    ) -> Option<Rect> {
        let ((left, wide), (top, high)) = free_room(monitor, width, height);
        let at = |share: u16, room: i32| (i32::from(share) * room + WHOLE / 2) / WHOLE;
        let (x, y) = match wanted {
            Some((x, y)) => (x.clamp(left, left + wide), y.clamp(top, top + high)),
            None => (left + at(self.x, wide), top + at(self.y, high)),
        };
        Rect::new(x, y, width, height)
    }

    pub(super) fn remember(&mut self, monitor: &Monitor, header: Rect) {
        let (width, height) = (header.width as i32, header.height as i32);
        let ((left, wide), (top, high)) = free_room(monitor, width, height);
        let share = |offset: i32, room: i32| match room {
            0 => (WHOLE / 2) as u16,
            _ => ((offset.clamp(0, room) * WHOLE + room / 2) / room) as u16,
        };
        self.monitor.clone_from(&monitor.name);
        self.x = share(header.x - left, wide);
        self.y = share(header.y - top, high);
    }
}

/// Where the left and the top side can begin, and how far they can go.
fn free_room(monitor: &Monitor, width: i32, height: i32) -> ((i32, i32), (i32, i32)) {
    let work = monitor.work;
    let axis = |start: i32, extent: u32, length: i32| {
        let free = (extent as i32 - length).max(0);
        let margin = scaled(10, monitor.scale).min(free / 2);
        (start + margin, free - 2 * margin)
    };
    (
        axis(work.x, work.width, width),
        axis(work.y, work.height, height),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn monitor(name: &str, width: i32, height: i32) -> Monitor {
        let screen = Rect::new(0, 0, width, height).unwrap();
        Monitor {
            screen,
            work: Rect::new(0, 0, width, height - 40).unwrap(),
            scale: 100,
            name: name.into(),
        }
    }

    #[test]
    fn the_place_survives_and_fits_a_smaller_monitor() {
        let folder = tempfile::tempdir().unwrap();
        let (large, small) = (monitor("A", 1920, 1080), monitor("B", 800, 600));
        let mut home = Home::load(folder.path());
        let size = (364, 53);
        // A list that nobody moved is at the bottom on the right.
        let first = home.header(&large, size, None).unwrap();
        assert_eq!((first.right(), first.bottom()), (1910, 1030));
        let moved = home.header(&large, size, Some((-50, 300))).unwrap();
        home.remember(&large, moved);
        home.collapsed = true;
        home.save(folder.path());
        let home = Home::load(folder.path());
        assert!(home.collapsed);
        let back = home.header(&large, size, None).unwrap();
        assert_eq!(back.x, 10);
        assert!(back.y.abs_diff(300) <= 1);
        let shrunk = home.header(&small, size, None).unwrap();
        assert!(small.work.shared(&shrunk) == 364 * 53);
        assert_eq!(home.monitor(&[small, large]).unwrap().name, "A");
    }
}
