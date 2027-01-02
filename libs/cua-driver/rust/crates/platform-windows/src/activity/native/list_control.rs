// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Aleksandr Shpuntenko

//! How a person moves, opens and closes the list and its rows.

use super::{
    draw::scaled,
    home::Home,
    list::{Hover, List, Row},
    motion::Reveal,
    nearest,
    surface::Press,
    Monitor,
};
use crate::activity::message::Rect;
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

/// What the button went down on.
enum Hold {
    Toggle,
    Row(String),
    /// Where in the header it went down, and where on the screen.
    Header {
        local: (i32, i32),
        start: (i32, i32),
    },
}

pub(super) struct ListControl {
    folder: PathBuf,
    home: Home,
    reveal: Reveal,
    hold: Option<Hold>,
    /// A frame saw the button up since the last press.
    released: bool,
    /// The rows that a person opened.
    open: HashSet<String>,
    /// The last steps of each row. An agent that ended sends them no more.
    steps: HashMap<String, Vec<(String, &'static str)>>,
}

/// The pointer and the clock at one frame.
pub(super) struct Now {
    pub(super) ms: u64,
    pub(super) still: bool,
    pub(super) controls: bool,
    pub(super) pointer: Option<(i32, i32)>,
    pub(super) button_down: bool,
    /// The pointer is on the list, and nothing covers the list there.
    pub(super) hovered: bool,
}

impl ListControl {
    pub(super) fn load(folder: &Path) -> Self {
        let home = Home::load(folder);
        Self {
            folder: folder.to_path_buf(),
            reveal: Reveal::new(!home.collapsed),
            home,
            hold: None,
            released: false,
            open: HashSet::new(),
            steps: HashMap::new(),
        }
    }

    pub(super) fn held(&self) -> bool {
        self.hold.is_some()
    }

    pub(super) fn moving(&self, now: u64) -> bool {
        self.reveal.moving(now)
    }

    pub(super) fn let_go(&mut self) {
        self.hold = None;
    }

    pub(super) fn press(&mut self, press: &Press, list: &List) {
        let at = (press.local.0, press.local.1 - list.header_y());
        let row = list.row_at(at).map(|index| list.rows[index].id.clone());
        if press.down {
            self.released = false;
            self.hold = if list.in_toggle(at) {
                Some(Hold::Toggle)
            } else if list.in_header(at) {
                let start = press.screen;
                Some(Hold::Header { local: at, start })
            } else {
                row.map(Hold::Row)
            };
            return;
        }
        match &self.hold {
            Some(Hold::Toggle) if list.in_toggle(at) => {
                self.home.collapsed = !self.home.collapsed;
                self.home.save(&self.folder);
            }
            Some(Hold::Row(held)) if row.as_ref() == Some(held) => {
                if !self.open.remove(held) {
                    self.open.insert(held.clone());
                }
            }
            // The next frame puts the list down.
            Some(Hold::Header { .. }) => return,
            _ => {}
        }
        self.hold = None;
    }

    /// The list and its place. `None` if it does not fit on the monitor.
    pub(super) fn layout(
        &mut self,
        monitors: &[Monitor],
        mut rows: Vec<Row>,
        last: Option<(Rect, &List)>,
        now: &Now,
    ) -> Option<(Rect, List)> {
        self.remember_steps(&mut rows);
        let drag = match (&self.hold, now.pointer) {
            (Some(Hold::Header { local, start }), Some(at)) => {
                Some(((at.0 - local.0, at.1 - local.1), at, at != *start))
            }
            _ => None,
        };
        let monitor = match drag {
            Some((_, at, _)) => nearest(monitors, at),
            None => self.home.monitor(monitors),
        }?;
        let still = now.still || !now.controls || drag.is_some();
        let frame = self.reveal.sample(!self.home.collapsed, now.ms, still);
        let working = rows.iter().filter(|row| row.working).count();
        let mut list = List {
            scale: monitor.scale,
            width: scaled(364, monitor.scale).min(monitor.work.width as i32),
            controls: now.controls,
            hover: Hover::Nothing,
            counts: (working, rows.len() - working),
            rows,
            hidden: 0,
            above: false,
            shown: 0,
            body_alpha: (255.0 * frame.text).round() as u8,
        };
        let high = list.header_height();
        if list.width < scaled(130, list.scale) || high > monitor.work.height as i32 {
            return None;
        }
        let wanted = drag.map(|(to, ..)| to);
        let header = self.home.header(monitor, (list.width, high), wanted)?;
        // The header stays where it is, and the rows go to the larger side.
        let above = header.y - monitor.work.y;
        let below = monitor.work.bottom() - header.bottom();
        list.above = above > below;
        list.fit(above.max(below));
        list.shown = (f64::from(list.body_height()) * frame.height).round() as i32;

        // The button can read up a frame before the message of a short click.
        let was_released = std::mem::replace(&mut self.released, !now.button_down);
        if !now.button_down {
            if let Some((.., moved)) = drag {
                if moved {
                    self.home.remember(monitor, header);
                    self.home.save(&self.folder);
                }
                self.hold = None;
            } else if was_released {
                self.hold = None;
            }
        }
        list.hover = self.hover(&list, last, now);
        let top = header.y - list.header_y();
        let bounds = Rect::new(header.x, top, list.width, high + list.shown)?;
        Some((bounds, list))
    }

    fn hover(&self, list: &List, last: Option<(Rect, &List)>, now: &Now) -> Hover {
        if matches!(self.hold, Some(Hold::Header { .. })) {
            return Hover::Dragging;
        }
        let (Some((x, y)), Some((bounds, before)), true) = (now.pointer, last, now.hovered) else {
            return Hover::Nothing;
        };
        let at = (x - bounds.x, y - bounds.y - before.header_y());
        if list.in_toggle(at) {
            match self.hold {
                Some(Hold::Toggle) => Hover::TogglePressed,
                _ => Hover::Toggle,
            }
        } else if list.in_header(at) {
            Hover::Header
        } else {
            list.row_at(at).map_or(Hover::Nothing, Hover::Row)
        }
    }

    fn remember_steps(&mut self, rows: &mut [Row]) {
        let here = |id: &String| rows.iter().any(|row| row.id == *id);
        self.open.retain(here);
        self.steps.retain(|id, _| here(id));
        for row in rows {
            if !row.steps.is_empty() {
                self.steps.insert(row.id.clone(), row.steps.clone());
            } else if let (false, Some(steps)) = (row.working, self.steps.get(&row.id)) {
                row.steps.clone_from(steps);
            }
            row.open = self.open.contains(&row.id);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows::Win32::Foundation::HWND;

    fn row(id: &str, working: bool) -> Row {
        Row {
            id: id.into(),
            name: id.into(),
            pid: Some(40),
            status: "Thinking".into(),
            age: Some(3),
            working,
            accent: [94, 192, 232, 255],
            steps: vec![("Click \"Save\"".into(), "Done")],
            open: false,
        }
    }

    struct Desk {
        folder: tempfile::TempDir,
        control: ListControl,
        monitors: [Monitor; 1],
        rows: Vec<Row>,
        last: Option<(Rect, List)>,
    }

    impl Desk {
        fn new(height: i32, rows: Vec<Row>) -> Self {
            let folder = tempfile::tempdir().unwrap();
            let control = ListControl::load(folder.path());
            let screen = Rect::new(0, 0, 1920, height).unwrap();
            let monitor = Monitor {
                screen,
                work: screen,
                scale: 100,
                name: "A".into(),
            };
            Self {
                folder,
                control,
                monitors: [monitor],
                rows,
                last: None,
            }
        }

        fn frame(&mut self, pointer: (i32, i32), button_down: bool) -> (Rect, List) {
            let now = Now {
                ms: 1_000,
                still: true,
                controls: true,
                pointer: Some(pointer),
                button_down,
                hovered: true,
            };
            let last = self.last.as_ref().map(|(bounds, list)| (*bounds, list));
            let rows = self.rows.clone();
            let next = self.control.layout(&self.monitors, rows, last, &now);
            self.last = next.clone();
            next.unwrap()
        }

        fn press(&mut self, at: (i32, i32), down: bool) {
            let (bounds, list) = self.last.as_ref().unwrap();
            let press = Press {
                window: HWND::default(),
                local: (at.0 - bounds.x, at.1 - bounds.y),
                screen: at,
                down,
            };
            self.control.press(&press, list);
        }
    }

    #[test]
    fn a_click_opens_a_row_also_when_the_button_reads_up_first() {
        let mut desk = Desk::new(1080, vec![row("a", true), row("b", true)]);
        let (bounds, list) = desk.frame((0, 0), false);
        assert!(list.above);
        // The first row keeps away from the border, and the second one begins later.
        let row_at = |y| list.row_at((50, y - list.header_y()));
        assert_eq!(
            (row_at(3), row_at(54), row_at(60)),
            (None, Some(0), Some(1))
        );
        let second = (bounds.x + 50, bounds.y + 60);
        desk.press(second, true);
        desk.frame(second, false);
        desk.press(second, false);
        let (_, list) = desk.frame(second, false);
        assert_eq!(
            list.rows.iter().map(|row| row.open).collect::<Vec<_>>(),
            [false, true]
        );
        assert_eq!(list.hover, Hover::Row(1));
    }

    #[test]
    fn the_header_stays_when_the_list_closes_and_moves_with_a_drag() {
        let mut desk = Desk::new(1080, vec![row("a", true)]);
        let (bounds, list) = desk.frame((0, 0), false);
        let header = bounds.y + list.header_y();
        let toggle = (bounds.right() - 20, header + 25);
        desk.press(toggle, true);
        desk.press(toggle, false);
        let (closed, _) = desk.frame(toggle, false);
        assert_eq!((closed.y, closed.height), (header, 53));

        let grip = (closed.x + 20, closed.y + 20);
        desk.press(grip, true);
        let (moved, list) = desk.frame((grip.0 - 300, grip.1 - 500), true);
        assert_eq!((moved.x, moved.y), (closed.x - 300, closed.y - 500));
        assert_eq!(list.hover, Hover::Dragging);
        desk.press((grip.0 - 300, grip.1 - 500), false);
        desk.frame((grip.0 - 300, grip.1 - 500), false);
        let again = ListControl::load(desk.folder.path());
        assert!(again.home.collapsed);
        let place = again
            .home
            .header(&desk.monitors[0], (364, 53), None)
            .unwrap();
        assert!(place.x.abs_diff(moved.x) <= 1 && place.y.abs_diff(moved.y) <= 1);
    }

    #[test]
    fn rows_that_do_not_fit_are_counted() {
        let rows = (0..9).map(|n| row(&n.to_string(), true)).collect();
        let mut desk = Desk::new(400, rows);
        let (bounds, list) = desk.frame((0, 0), false);
        assert!(bounds.y >= 0 && bounds.bottom() <= 400);
        assert_eq!(list.rows.len() + list.hidden, 9);
        assert!(list.hidden > 0 && !list.rows.is_empty());
    }

    #[test]
    fn an_agent_that_ended_keeps_its_steps() {
        let mut desk = Desk::new(1080, vec![row("a", true)]);
        desk.frame((0, 0), false);
        desk.rows[0].working = false;
        desk.rows[0].steps.clear();
        let (_, list) = desk.frame((0, 0), false);
        assert_eq!(list.rows[0].steps.len(), 1);
        assert_eq!(list.counts, (0, 1));
    }
}
