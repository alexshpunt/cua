// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Aleksandr Shpuntenko

//! Only the shared list's position and collapsed state survive renderer handoff.

use super::{monitor_info, rect, scaled, Monitor};
use cursor_overlay::activity::ActivityRect;
use serde::{Deserialize, Serialize};
use std::io::Read;
use std::path::Path;
use windows::Win32::Foundation::{LPARAM, RECT};
use windows::Win32::Graphics::Gdi::{EnumDisplayMonitors, HDC, HMONITOR, MONITOR_DEFAULTTOPRIMARY};

const MAX_SETTING_BYTES: u64 = 512;
const STEPS: i32 = 10_000;
const LEGACY_FILE: &str = "list-placement.v2";
const PREVIOUS_STATE: &str = "desktop-activity-v2";
const FILE: &str = "list-placement.v3";
const STAGING: &str = "list-placement.v3.tmp";

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Placement {
    monitor: String,
    x: u16,
    y: u16,
    pub collapsed: bool,
    #[serde(skip)]
    legacy_expanded: bool,
}

impl Default for Placement {
    fn default() -> Self {
        Self {
            monitor: String::new(),
            x: STEPS as u16,
            y: STEPS as u16,
            collapsed: false,
            legacy_expanded: false,
        }
    }
}

impl Placement {
    pub(super) fn load(folder: &Path) -> Self {
        fn read(path: &Path) -> Option<Placement> {
            let mut data = Vec::new();
            std::fs::File::open(path)
                .ok()?
                .take(MAX_SETTING_BYTES + 1)
                .read_to_end(&mut data)
                .ok()?;
            if data.len() as u64 > MAX_SETTING_BYTES {
                return None;
            }
            let placement: Placement = serde_json::from_slice(&data).ok()?;
            (i32::from(placement.x.max(placement.y)) <= STEPS && placement.monitor.len() <= 64)
                .then_some(placement)
        }
        // Drivers with the previous state folder saved the user's place there.
        let previous = folder
            .parent()
            .zip(folder.file_name())
            .map(|(state, session)| state.with_file_name(PREVIOUS_STATE).join(session));
        read(&folder.join(FILE))
            .or_else(|| read(&previous.as_ref()?.join(FILE)))
            .or_else(|| {
                let mut legacy = read(&previous.as_ref()?.join(LEGACY_FILE))?;
                legacy.legacy_expanded = !legacy.collapsed;
                Some(legacy)
            })
            .unwrap_or_default()
    }

    pub(super) fn save(&self, folder: &Path) {
        if let Ok(data) = serde_json::to_vec(self) {
            let staging = folder.join(STAGING);
            if std::fs::write(&staging, data).is_ok() {
                let _ = std::fs::rename(staging, folder.join(FILE));
            }
        }
    }

    pub(super) fn monitor(&self) -> Option<Monitor> {
        if !self.monitor.is_empty() {
            let mut find = (self.monitor.as_str(), None);
            unsafe extern "system" fn visit(
                monitor: HMONITOR,
                _: HDC,
                _: *mut RECT,
                data: LPARAM,
            ) -> windows::core::BOOL {
                let (name, found) = unsafe { &mut *(data.0 as *mut (&str, Option<Monitor>)) };
                *found = monitor_info(monitor).filter(|m| &m.name == name);
                windows::core::BOOL(i32::from(found.is_none()))
            }
            unsafe {
                let _ = EnumDisplayMonitors(
                    None,
                    None,
                    Some(visit),
                    LPARAM((&mut find as *mut (&str, Option<Monitor>)) as isize),
                );
            }
            if find.1.is_some() {
                return find.1;
            }
        }
        super::monitor((0, 0), MONITOR_DEFAULTTOPRIMARY)
    }

    pub(super) fn bounds(
        &self,
        monitor: &Monitor,
        width: i32,
        height: i32,
        fresh_position: Option<(i32, i32)>,
    ) -> Option<ActivityRect> {
        let ((x, extent_x), (y, extent_y)) = ranges(monitor, width, height);
        let (left, top) = fresh_position.map_or_else(
            || {
                (
                    x + normalized_to_pixels(self.x, extent_x),
                    y + normalized_to_pixels(self.y, extent_y),
                )
            },
            |(left, top)| (left.clamp(x, x + extent_x), top.clamp(y, y + extent_y)),
        );
        rect(left, top, width, height)
    }

    // V2 normalized the full or collapsed panel, rather than a fixed header.
    // Restore the old expanded header in screen coordinates on first use.
    pub(super) fn legacy_origin(
        &self,
        monitor: &Monitor,
        width: i32,
        height: i32,
    ) -> Option<(i32, i32)> {
        if !self.legacy_expanded {
            return None;
        }
        let bounds = self.bounds(monitor, width, height, None)?;
        Some((bounds.x, bounds.y))
    }

    pub(super) fn remember(&mut self, monitor: &Monitor, bounds: ActivityRect) {
        self.legacy_expanded = false;
        let ((x, extent_x), (y, extent_y)) =
            ranges(monitor, bounds.width as i32, bounds.height as i32);
        self.monitor.clone_from(&monitor.name);
        self.x = pixels_to_normalized(bounds.x - x, extent_x);
        self.y = pixels_to_normalized(bounds.y - y, extent_y);
    }
}

fn ranges(monitor: &Monitor, width: i32, height: i32) -> ((i32, i32), (i32, i32)) {
    let r = monitor.work;
    let margin = scaled(10, monitor.scale);
    let axis = |origin: i32, extent: u32, length: i32| {
        let free = (extent as i32 - length).max(0);
        let pad = margin.min(free / 2);
        (origin + pad, free - 2 * pad)
    };
    (axis(r.x, r.width, width), axis(r.y, r.height, height))
}

fn normalized_to_pixels(position: u16, extent: i32) -> i32 {
    (i32::from(position) * extent + STEPS / 2) / STEPS
}

fn pixels_to_normalized(offset: i32, extent: i32) -> u16 {
    if extent == 0 {
        return (STEPS / 2) as u16;
    }
    ((offset.clamp(0, extent) * STEPS + extent / 2) / extent) as u16
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn legacy_expanded_placement_can_keep_its_header_when_upgraded() {
        let display = Monitor {
            work: rect(0, 0, 1000, 800).unwrap(),
            screen: rect(0, 0, 1000, 800).unwrap(),
            scale: 100,
            name: "D1".into(),
        };
        let dir = tempfile::tempdir().unwrap();
        let previous = dir.path().join(PREVIOUS_STATE).join("1");
        let folder = dir.path().join("desktop-activity-v3").join("1");
        std::fs::create_dir_all(&previous).unwrap();
        std::fs::create_dir_all(&folder).unwrap();
        std::fs::write(
            previous.join(LEGACY_FILE),
            r#"{"monitor":"D1","x":10000,"y":10000,"collapsed":false}"#,
        )
        .unwrap();
        let mut placement = Placement::load(&folder);
        let origin = placement.legacy_origin(&display, 364, 215);
        assert_eq!(origin, Some((626, 575)));
        let header = placement.bounds(&display, 364, 53, origin).unwrap();
        placement.remember(&display, header);
        placement.collapsed = true;
        placement.save(&folder);
        let reloaded = Placement::load(&folder);
        assert_eq!(reloaded.legacy_origin(&display, 364, 215), None);
        assert_eq!(reloaded.bounds(&display, 364, 53, None), Some(header));
        assert!(reloaded.collapsed);
    }

    #[test]
    fn the_list_keeps_the_place_saved_by_the_previous_state_folder() {
        let dir = tempfile::tempdir().unwrap();
        let previous = dir.path().join(PREVIOUS_STATE).join("1");
        let folder = dir.path().join("desktop-activity-v3").join("1");
        std::fs::create_dir_all(&previous).unwrap();
        std::fs::create_dir_all(&folder).unwrap();
        let saved = Placement {
            x: 10,
            y: 20,
            collapsed: true,
            ..Default::default()
        };
        saved.save(&previous);
        let loaded = Placement::load(&folder);
        assert_eq!((loaded.x, loaded.y, loaded.collapsed), (10, 20, true));
        // Its own saved place wins afterwards.
        Placement {
            x: 30,
            ..Default::default()
        }
        .save(&folder);
        assert_eq!(Placement::load(&folder).x, 30);
    }

    #[test]
    fn restore_clamps_to_the_new_work_area_and_keeps_collapse() {
        let mut placement = Placement {
            collapsed: true,
            ..Default::default()
        };
        let old = Monitor {
            work: rect(-1200, -180, 1200, 828).unwrap(),
            screen: rect(-1200, -180, 1200, 900).unwrap(),
            scale: 150,
            name: "D1".into(),
        };
        let moved = placement
            .bounds(&old, 546, 79, Some((-1137, -114)))
            .unwrap();
        placement.remember(&old, moved);
        assert_eq!(placement.bounds(&old, 546, 79, None), Some(moved));
        let dir = tempfile::tempdir().unwrap();
        placement.save(dir.path());
        let revived = Placement::load(dir.path());
        assert!(revived.collapsed);
        let changed = Monitor {
            work: rect(0, 0, 640, 750).unwrap(),
            screen: rect(0, 0, 640, 800).unwrap(),
            scale: 100,
            name: String::new(),
        };
        assert!(changed
            .work
            .contains(revived.bounds(&changed, 364, 53, None).unwrap()));
    }
}
