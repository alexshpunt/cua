// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Aleksandr Shpuntenko

use super::interaction::{self, Press};
use super::paint::{self, Feedback, List, Row, State};
use super::{monitor, rect, Placement};
use cursor_overlay::activity::ActivityRect;
use std::path::Path;
use windows::Win32::Foundation::HWND;
use windows::Win32::Graphics::Gdi::MONITOR_DEFAULTTONEAREST;

struct Drag {
    offset: (i32, i32),
    start: (i32, i32),
}

pub(super) struct ListPlace {
    state: Placement,
    drag: Option<Drag>,
    toggle_press: bool,
    pending_origin: Option<(i32, i32)>,
}

impl ListPlace {
    pub(super) fn load(folder: &Path) -> Self {
        Self {
            state: Placement::load(folder),
            drag: None,
            toggle_press: false,
            pending_origin: None,
        }
    }

    pub(super) fn gesture_active(&self) -> bool {
        self.drag.is_some() || self.toggle_press
    }

    pub(super) fn cancel(&mut self) {
        self.drag = None;
        self.toggle_press = false;
        self.pending_origin = None;
    }

    pub(super) fn press(&mut self, hit: Press, bounds: ActivityRect, content: &List) {
        let width = bounds.width as i32;
        let toggle = content
            .toggle(width)
            .is_some_and(|toggle| paint::contains(toggle, hit.local));
        if hit.down {
            self.toggle_press = toggle;
            if !toggle && paint::contains(content.header(width), hit.local) {
                self.drag = Some(Drag {
                    offset: hit.local,
                    start: hit.screen,
                });
            }
        } else if std::mem::take(&mut self.toggle_press) && toggle {
            self.state.collapsed = !self.state.collapsed;
            self.pending_origin = Some((bounds.x, bounds.y));
        }
    }

    pub(super) fn layout(
        &mut self,
        rows: Vec<Row>,
        controls: bool,
        now_hover: Option<((i32, i32), HWND, ActivityRect)>,
        folder: &Path,
    ) -> Option<(ActivityRect, List)> {
        if !interaction::button_down() {
            self.toggle_press = false;
        }
        let pointer = interaction::pointer();
        let moving = self
            .drag
            .as_ref()
            .zip(pointer)
            .map(|(drag, (x, y))| ((x, y), (x - drag.offset.0, y - drag.offset.1)));
        let drag_finished = self.drag.is_some() && !interaction::button_down();
        let released_after_moving = drag_finished
            && self
                .drag
                .as_ref()
                .zip(pointer)
                .is_some_and(|(drag, at)| at != drag.start);
        let next = moving.map(|(at, _)| at).or(self.pending_origin);
        let display = next
            .and_then(|at| monitor(at, MONITOR_DEFAULTTONEAREST))
            .or_else(|| self.state.monitor())?;
        let collapsed = self.state.collapsed;
        let width = List::width(display.scale, display.work.width);
        if width < super::scaled(130, display.scale) {
            return None;
        }
        let working = rows
            .iter()
            .filter(|row| row.state == State::Working)
            .count();
        let inactive = rows
            .iter()
            .filter(|row| row.state == State::Inactive)
            .count();
        let ended = rows.len() - working - inactive;
        let max_rows = List::max_rows(display.scale, display.work.height);
        let hidden = rows.len().saturating_sub(max_rows);
        let mut content = List {
            scale: display.scale,
            collapsed,
            controls,
            feedback: Feedback::Rest,
            rows: if collapsed {
                Vec::new()
            } else {
                rows.into_iter().take(max_rows).collect()
            },
            hidden,
            working,
            inactive,
            ended,
        };
        if content.height() > display.work.height as i32 {
            return None;
        }
        let existing = self.pending_origin.take();
        let candidate = moving.map(|(_, origin)| origin).or(existing);
        let bounds = self
            .state
            .bounds(&display, width, content.height(), candidate)?;
        if existing.is_some() || released_after_moving {
            self.state.remember(&display, bounds);
            self.state.save(folder);
        }
        if drag_finished {
            self.drag = None;
        }
        content.feedback = if self.drag.is_some() {
            Feedback::Drag
        } else if let Some(((x, y), hwnd, prior)) =
            now_hover.filter(|(position, hwnd, _)| interaction::hovered(*hwnd, *position))
        {
            let _ = hwnd;
            let local = (x - prior.x, y - prior.y);
            if content
                .toggle(width)
                .is_some_and(|target| paint::contains(target, local))
            {
                Feedback::Toggle
            } else if paint::contains(content.header(width), local) {
                Feedback::Header
            } else {
                Feedback::Rest
            }
        } else {
            Feedback::Rest
        };
        Some((rect(bounds.x, bounds.y, width, content.height())?, content))
    }
}
