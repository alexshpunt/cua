// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Aleksandr Shpuntenko

use super::interaction::{self, Press};
use super::motion::{Reveal, View};
use super::paint::{self, Feedback, List, Row, State};
use super::{monitor, Monitor, Placement};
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
    reveal: Reveal,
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
            pending_origin: None,
            reveal,
        }
    }

    pub(super) fn gesture_active(&self) -> bool {
        self.drag.is_some() || self.toggle_press
    }

    pub(super) fn animating(&self, now: u64) -> bool {
        self.reveal.animating(now)
    }

    pub(super) fn cancel(&mut self) {
        self.drag = None;
        self.toggle_press = false;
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
        motion: (u64, bool),
    ) -> Option<(View, List)> {
        let pointer = self.drag.as_ref().and_then(|_| interaction::pointer());
        let display = pointer
            .or(self.pending_origin)
            .and_then(|at| monitor(at, MONITOR_DEFAULTTONEAREST))
            .or_else(|| self.state.monitor())?;
        let hover = now_hover
            .filter(|(at, hwnd, _)| interaction::hovered(*hwnd, *at))
            .map(|((x, y), _, prior)| (x - prior.x, y - prior.y));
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
        rows: Vec<Row>,
        frame: Frame,
    ) -> Option<(View, List, bool)> {
        if !frame.button_down {
            self.toggle_press = false;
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
        let amount = self.reveal.sample(
            !collapsed,
            frame.now,
            frame.reduced || !frame.controls || self.drag.is_some(),
        );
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
            body: amount > 0.0,
            controls: frame.controls,
            feedback: Feedback::Rest,
            rows: if amount > 0.0 {
                rows.into_iter().take(max_rows).collect()
            } else {
                Vec::new()
            },
            hidden,
            working,
            inactive,
            ended,
        };
        let header = content.header(width).height as i32;
        if content.height() > display.work.height as i32 {
            content.body = false;
            content.rows.clear();
        }
        if header > display.work.height as i32 {
            return None;
        }
        let height = View::list_height(header, content.height(), amount);
        let candidate = moving.or(self.pending_origin);
        let bounds = self.state.bounds(display, width, height, candidate)?;
        let settled_toggle = self.pending_origin.is_some() && !self.reveal.animating(frame.now);
        if settled_toggle {
            self.pending_origin = None;
        }
        let save = released_after_moving || (settled_toggle && self.drag.is_none());
        if save {
            self.state.remember(display, bounds);
        }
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
                Feedback::Toggle
            } else if paint::contains(content.header(width), local) {
                Feedback::Header
            } else {
                Feedback::Rest
            }
        } else {
            Feedback::Rest
        };
        let view = View::list(bounds, content.height(), header, amount);
        Some((view, content, save))
    }
}
