// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Aleksandr Shpuntenko

use super::interaction::{self, Press};
use super::motion::{Reveal, View};
use super::paint::{self, Feedback, List, Row, State};
use super::{monitor, scaled, Monitor, Placement};
use std::collections::{HashMap, HashSet};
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
    toggle_changed: bool,
    reveal: Reveal,
    /// Rows the user opened, the row under a button press and the last steps of
    /// each row, which an ended row keeps. All of it stays in memory.
    open: HashSet<String>,
    row_press: Option<String>,
    /// A frame saw the button up since the last press.
    released: bool,
    steps: HashMap<String, Vec<(String, &'static str)>>,
}

pub(super) struct Frame {
    pub now: u64,
    pub reduced: bool,
    pub controls: bool,
    pub pointer: Option<(i32, i32)>,
    pub button_down: bool,
    pub hover: Option<(i32, i32)>,
}

impl ListPlace {
    pub(super) fn load(folder: &Path) -> Self {
        Self::new(Placement::load(folder))
    }

    pub(super) fn new(state: Placement) -> Self {
        let mut reveal = Reveal::default();
        reveal.snap(!state.collapsed);
        Self {
            state,
            drag: None,
            toggle_press: false,
            toggle_changed: false,
            reveal,
            open: HashSet::new(),
            row_press: None,
            released: false,
            steps: HashMap::new(),
        }
    }

    pub(super) fn gesture_active(&self) -> bool {
        self.drag.is_some() || self.toggle_press || self.row_press.is_some()
    }

    pub(super) fn animating(&self, now: u64) -> bool {
        self.reveal.animating(now)
    }

    pub(super) fn cancel(&mut self) {
        self.drag = None;
        self.toggle_press = false;
        self.row_press = None;
    }

    pub(super) fn press(&mut self, hit: Press, view: View, content: &List) {
        let width = view.bounds.width as i32;
        let local = (hit.local.0, hit.local.1 - view.header_offset());
        let toggle = content
            .toggle(width)
            .is_some_and(|toggle| paint::contains(toggle, local));
        let row = content
            .row_at(width, view.header_y > 0, local)
            .map(|index| content.rows[index].steps.row.clone());
        let pressed_row = self.row_press.take();
        if hit.down {
            self.released = false;
            self.row_press = row.clone();
        } else if let Some(row) = pressed_row.filter(|pressed| row.as_ref() == Some(pressed)) {
            if !self.open.remove(&row) {
                self.open.insert(row);
            }
        }
        if hit.down {
            self.toggle_press = toggle;
            if !toggle && paint::contains(content.header(width), local) {
                self.drag = Some(Drag {
                    offset: local,
                    start: hit.screen,
                });
            }
        } else if std::mem::take(&mut self.toggle_press) && toggle {
            self.state.collapsed = !self.state.collapsed;
            self.toggle_changed = true;
        }
    }

    pub(super) fn layout(
        &mut self,
        rows: Vec<Row>,
        controls: bool,
        now_hover: Option<((i32, i32), HWND, View)>,
        folder: &Path,
        motion: (u64, bool),
    ) -> Option<(View, List)> {
        let pointer = self.drag.as_ref().and_then(|_| interaction::pointer());
        let display = pointer
            .and_then(|at| monitor(at, MONITOR_DEFAULTTONEAREST))
            .or_else(|| self.state.monitor())?;
        let hover = now_hover
            .filter(|(at, hwnd, _)| interaction::hovered(*hwnd, *at))
            .map(|((x, y), _, prior)| {
                (
                    x - prior.bounds.x,
                    y - prior.bounds.y - prior.header_offset(),
                )
            });
        let (view, content, save) = self.layout_on(
            &display,
            rows,
            Frame {
                now: motion.0,
                reduced: motion.1,
                controls,
                pointer,
                button_down: self.gesture_active() && interaction::button_down(),
                hover,
            },
        )?;
        if save {
            self.state.save(folder);
        }
        Some((view, content))
    }

    pub(super) fn layout_on(
        &mut self,
        display: &Monitor,
        mut rows: Vec<Row>,
        frame: Frame,
    ) -> Option<(View, List, bool)> {
        // The up event of a short click can arrive a frame after the button reads up.
        if frame.button_down {
            self.released = false;
        } else if std::mem::replace(&mut self.released, true) {
            self.toggle_press = false;
            self.row_press = None;
        }
        let present = rows
            .iter()
            .map(|row| row.steps.row.clone())
            .collect::<HashSet<_>>();
        self.open.retain(|row| present.contains(row));
        self.steps.retain(|row, _| present.contains(row));
        for row in &mut rows {
            if !row.steps.list.is_empty() {
                self.steps
                    .insert(row.steps.row.clone(), row.steps.list.clone());
            } else if row.state == State::Ended {
                if let Some(list) = self.steps.get(&row.steps.row) {
                    row.steps.list = list.clone();
                }
            }
            row.steps.open = self.open.contains(&row.steps.row);
        }
        let moving = self
            .drag
            .as_ref()
            .zip(frame.pointer)
            .map(|(drag, (x, y))| (x - drag.offset.0, y - drag.offset.1));
        let drag_finished = self.drag.is_some() && !frame.button_down;
        let released_after_moving = drag_finished
            && self
                .drag
                .as_ref()
                .zip(frame.pointer)
                .is_some_and(|(drag, at)| at != drag.start);
        let collapsed = self.state.collapsed;
        let sample = self.reveal.sample(
            !collapsed,
            frame.now,
            frame.reduced || !frame.controls || self.drag.is_some(),
        );
        let width = List::width(display.scale, display.work.width);
        if width < scaled(130, display.scale) {
            return None;
        }
        let working = rows
            .iter()
            .filter(|row| row.state == State::Working)
            .count();
        let ended = rows.len() - working;
        let mut content = List {
            scale: display.scale,
            collapsed,
            body: true,
            controls: frame.controls,
            feedback: Feedback::Rest,
            rows,
            hidden: 0,
            working,
            ended,
        };
        let header_height = content.header(width).height as i32;
        if header_height > display.work.height as i32 {
            return None;
        }
        let legacy_rows = List::max_rows(display.scale, display.work.height);
        let legacy_height = content
            .height_for(legacy_rows)
            .min(display.work.height as i32);
        let legacy_origin = self.state.legacy_origin(display, width, legacy_height);
        // Persist and hit-test the header, not the changing bounds of its body.
        let header = self
            .state
            .bounds(display, width, header_height, moving.or(legacy_origin))?;
        let room_above = header.y - display.work.y;
        let room_below = display.work.y + display.work.height as i32 - header.y - header_height;
        // The side depends only on the anchor, not on how many rows are visible.
        let above = room_above > room_below;
        let room = room_above.max(room_below);
        if content.height() - header_height > room {
            let max_rows = List::max_rows(display.scale, (room + header_height) as u32);
            content.hidden = content.rows.len().saturating_sub(max_rows);
            content.rows.truncate(max_rows);
            // Keep the rows themselves before anyone's open steps.
            for index in (0..content.rows.len()).rev() {
                if content.height() - header_height <= room {
                    break;
                }
                content.rows[index].steps.open = false;
            }
            if content.height() - header_height > room {
                content.body = false;
            }
        }
        let anchor_changed = released_after_moving || legacy_origin.is_some();
        if anchor_changed {
            self.state.remember(display, header);
        }
        let save = anchor_changed | std::mem::take(&mut self.toggle_changed);
        if drag_finished {
            self.drag = None;
        }
        content.feedback = if self.drag.is_some() {
            Feedback::Drag
        } else if let Some(local) = frame.hover {
            if content
                .toggle(width)
                .is_some_and(|target| paint::contains(target, local))
            {
                if self.toggle_press {
                    Feedback::TogglePressed
                } else {
                    Feedback::Toggle
                }
            } else if paint::contains(content.header(width), local) {
                Feedback::Header
            } else {
                content
                    .row_at(width, above, local)
                    .map_or(Feedback::Rest, Feedback::Row)
            }
        } else {
            Feedback::Rest
        };
        let view = View::list(header, content.height(), above, sample);
        Some((view, content, save))
    }
}
