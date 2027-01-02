// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Aleksandr Shpuntenko

//! Draws the agents of all driver processes. One thread of one process does it.

mod cursor;
mod draw;
mod home;
mod list;
mod list_control;
mod motion;
mod palette;
mod scene;
mod surface;

use super::{
    details_pipe::Cache,
    hit_gate::{self, GATE, REQUEST},
    marks::{self, Placement, TargetWindow},
    message::{MarkResult, Rect, Window},
    Agent, Details,
};
use crate::win32::window_is_cloaked;
use cursor::Cursor;
use draw::Rgba;
use list::List;
use list_control::{ListControl, Now};
use scene::{Item, Key, Marked, Seen};
use std::collections::HashMap;
use std::fs::File;
use std::path::Path;
use surface::{is_ours, Surface, CONTROL, PICTURE};
use windows::core::{BOOL, PCWSTR};
use windows::Win32::Foundation::{HWND, LPARAM, POINT, RECT};
use windows::Win32::Graphics::Dwm::{DwmGetWindowAttribute, DWMWA_EXTENDED_FRAME_BOUNDS};
use windows::Win32::Graphics::Gdi::{
    EnumDisplayMonitors, GetMonitorInfoW, HDC, HMONITOR, MONITORINFOEXW,
};
use windows::Win32::UI::Input::KeyboardAndMouse::{GetAsyncKeyState, VK_LBUTTON};
use windows::Win32::UI::Shell::GetScaleFactorForMonitor;
use windows::Win32::UI::WindowsAndMessaging::*;

/// The time between two pictures while nothing moves.
const PICTURE_MS: u64 = 70;

pub(super) struct Renderer {
    list: Option<Surface<List>>,
    parts: HashMap<Key, Surface<Item>>,
    cursors: HashMap<String, Cursor>,
    // The windows above go before it, so no input waits for a dead list.
    gate: Option<Gate>,
    control: ListControl,
    /// When each mark of an agent was first drawn.
    first_drawn: HashMap<(String, u64), u64>,
    moving: bool,
    drawn_at: u64,
    pointer: Option<(i32, i32)>,
    takes_clicks: bool,
}

impl Renderer {
    pub(super) fn new(folder: &Path, session: u32) -> Option<Self> {
        crate::dpi::use_per_monitor_v2_for_current_thread().ok()?;
        surface::register();
        let interactive = cua_driver_core::fork::enabled("CUA_DESKTOP_ACTIVITY_INTERACTIVE");
        Some(Self {
            list: None,
            parts: HashMap::new(),
            cursors: HashMap::new(),
            gate: interactive.then(|| Gate::open(session)).flatten(),
            control: ListControl::load(folder),
            first_drawn: HashMap::new(),
            moving: false,
            drawn_at: 0,
            pointer: None,
            takes_clicks: false,
        })
    }

    /// Whether `render` has to run for each frame. Input of a driver waits
    /// until the list lets it through.
    pub(super) fn animating(&self) -> bool {
        self.moving || self.gate.is_some()
    }

    /// Let the input of a driver through the list.
    fn make_way(&mut self) {
        self.control.let_go();
        if self
            .list
            .as_ref()
            .is_some_and(|list| !list.take_clicks(false))
        {
            self.list = None;
        }
        self.takes_clicks = false;
        if let Some(gate) = &mut self.gate {
            gate.release();
        }
    }

    /// `polite`: all drivers make the list passive before their input, so it
    /// may take the clicks of a person.
    pub(super) fn render(
        &mut self,
        rows: &[Agent],
        polite: bool,
        now: u64,
        details: Option<&Cache>,
    ) {
        let events = surface::events();
        let controls = polite && self.gate.is_some();
        let keeps = |gate: &mut Gate| gate.held && gate.take();
        let interactive =
            controls && !events.displays_changed && self.gate.as_mut().is_some_and(keeps);
        if !interactive {
            self.make_way();
        } else if let Some(list) = &self.list {
            for press in events.presses.iter().filter(|press| list.is(press.window)) {
                self.control.press(press, &list.content);
            }
        }
        let pointer = controls.then(pointer).flatten();
        let moved = std::mem::replace(&mut self.pointer, pointer) != pointer;
        let busy = self.moving || moved || self.control.held() || !events.presses.is_empty();
        let same = self.takes_clicks == interactive && !events.displays_changed;
        if same && !busy && now.saturating_sub(self.drawn_at) < PICTURE_MS {
            return;
        }
        self.drawn_at = now;

        let sample = |row: &Agent| details.and_then(|cache| cache.sample(row));
        let monitors = monitors();
        let still = !animations_on();
        self.update_list(rows, &sample, &monitors, interactive, (now, still));
        self.update_marks(rows, &sample, &monitors, (now, still));

        // A new window stays hidden until captures leave it out.
        let is_new = self.list.as_ref().is_some_and(Surface::is_new)
            || self.parts.values().any(Surface::is_new)
            || self.cursors.values().any(Cursor::is_new);
        if is_new && !surface::wait_for_captures() {
            self.parts.clear();
            self.cursors.clear();
            self.list = None;
        }
        if let Some(list) = &self.list {
            let wanted = interactive || controls && self.gate.as_mut().is_some_and(Gate::take);
            self.takes_clicks = wanted && list.take_clicks(true);
            list.show();
        }
        if !self.takes_clicks {
            self.make_way();
        }
        for labels in [false, true] {
            for (key, part) in &self.parts {
                if (key.2 == scene::Part::Label) == labels {
                    part.show();
                }
            }
        }
        for cursor in self.cursors.values() {
            cursor.show();
        }
    }

    fn update_list<'a>(
        &mut self,
        rows: &'a [Agent],
        sample: &impl Fn(&'a Agent) -> Option<&'a Details>,
        monitors: &[Monitor],
        interactive: bool,
        (ms, still): (u64, bool),
    ) {
        let mut listed = Vec::new();
        if rows.iter().any(|row| row.panel) {
            listed.extend(rows.iter().map(|row| list_row(row, ms, sample(row))));
            listed.sort_by_key(|row| (!row.working, row.name.to_lowercase()));
        }
        let hovered = |list: &Surface<List>, (x, y)| {
            interactive && list.is(unsafe { WindowFromPoint(POINT { x, y }) })
        };
        let now = Now {
            ms,
            still,
            controls: self.gate.is_some(),
            pointer: self.pointer,
            button_down: unsafe { GetAsyncKeyState(i32::from(VK_LBUTTON.0)) } < 0,
            hovered: (self.list.as_ref().zip(self.pointer))
                .is_some_and(|(list, at)| hovered(list, at)),
        };
        let last = self
            .list
            .as_ref()
            .map(|list| (list.bounds(), &list.content));
        let next = if listed.is_empty() {
            None
        } else {
            self.control.layout(monitors, listed, last, &now)
        };
        self.moving = next.is_some() && self.control.moving(ms);
        match next {
            Some((bounds, list)) => {
                Surface::update(&mut self.list, CONTROL, bounds, list, List::paint);
            }
            None => self.list = None,
        }
    }

    fn update_marks<'a>(
        &mut self,
        rows: &'a [Agent],
        sample: &impl Fn(&'a Agent) -> Option<&'a Details>,
        monitors: &[Monitor],
        time: (u64, bool),
    ) {
        let (now, still) = time;
        let mut marked = Vec::new();
        let mut cursors = HashMap::new();
        for row in rows.iter().filter(|row| row.active) {
            let (Some(life), Some(details)) = (&row.cursor, sample(row)) else {
                continue;
            };
            let drawn = marks::from_first_draw(&details.marks, &row.id, &mut self.first_drawn, now);
            let agent = Marked {
                row: row.id.clone(),
                name: name(row),
                accent: accent(row),
                marks: marks::view(&drawn, now)
                    .iter()
                    .filter(|_| row.outline || row.point)
                    .filter_map(|shown| seen(shown, now))
                    .collect(),
            };
            let target = marks::cursor(&details.marks, now).filter(|_| row.point);
            if let Some(target) = target.and_then(target_point) {
                let mut cursor = self.cursors.remove(&row.id).unwrap_or_default();
                let name = agent.marks.is_empty().then(|| agent.name.clone());
                let to = (life.generation, target);
                if cursor
                    .update(to, name, agent.accent, monitors, time)
                    .is_some()
                {
                    self.moving |= cursor.moving(now);
                    cursors.insert(row.id.clone(), cursor);
                }
            }
            marked.push(agent);
        }
        self.cursors = cursors;

        let all = || marked.iter().flat_map(|agent| &agent.marks);
        let young = |mark: &Seen| mark.ripple.is_some_and(|age| age < scene::RIPPLE_MS);
        self.moving |= !still && all().any(young);
        let mut parts = HashMap::new();
        if all().next().is_some() {
            let mut taken = other_lists();
            taken.extend(self.list.as_ref().map(Surface::bounds));
            for (key, bounds, item) in scene::scene(&marked, monitors, taken, still) {
                let mut slot = self.parts.remove(&key);
                Surface::update(&mut slot, PICTURE, bounds, item, scene::paint);
                parts.extend(slot.map(|part| (key, part)));
            }
        }
        self.parts = parts;
    }
}

/// The renderer's side of the gate for the input of all drivers. While it holds
/// the gate, no driver sends input to the desktop.
struct Gate {
    request: File,
    gate: File,
    held: bool,
}

impl Gate {
    fn open(session: u32) -> Option<Self> {
        let folder = hit_gate::folder(session)?;
        std::fs::create_dir_all(&folder).ok()?;
        Some(Self {
            request: hit_gate::open(&folder, REQUEST).ok()?,
            gate: hit_gate::open(&folder, GATE).ok()?,
            held: false,
        })
    }

    /// Hold the gate, unless a driver asks for it.
    fn take(&mut self) -> bool {
        if self.request.try_lock().is_err() {
            return false;
        }
        self.held = self.held || self.gate.try_lock().is_ok();
        self.request.unlock().is_ok() && self.held
    }

    /// Only after the list is passive.
    fn release(&mut self) {
        if self.held && self.gate.unlock().is_ok() {
            self.held = false;
        }
    }
}

fn name(row: &Agent) -> String {
    let display = row.cursor.as_ref().and_then(|life| life.display.as_ref());
    display.map_or_else(|| row.label.clone(), |display| display.name.clone())
}

fn accent(row: &Agent) -> Rgba {
    let display = row.cursor.as_ref().and_then(|life| life.display.as_ref());
    match display {
        Some(display) => palette::accent(display.pi_pid),
        None => {
            let [r, g, b] = cursor_overlay::raster::session_fill(&row.id);
            [r, g, b, 255]
        }
    }
}

fn list_row(row: &Agent, now: u64, details: Option<&Details>) -> list::Row {
    let life = row.cursor.as_ref();
    let marks = details.map_or(&[][..], |details| &details.marks);
    let status = if !row.active {
        "Ended".into()
    } else if let Some(mark) = marks.iter().rev().find(|mark| mark.in_flight()) {
        mark.step()
    } else if life.is_some_and(|life| life.marks) {
        "Thinking".into()
    } else {
        "Working".into()
    };
    let ended = || Some(now.saturating_sub(row.recent.first()?.at_ms));
    let age = life.map(|life| life.idle_for(now)).or_else(ended);
    let steps = marks.iter().map(|mark| (mark.step(), mark.state()));
    list::Row {
        id: row.id.clone(),
        name: name(row),
        pid: life.and_then(|life| Some(life.display.as_ref()?.pi_pid)),
        status,
        age: age.map(|age| age / 1_000),
        working: row.active,
        accent: accent(row),
        steps: steps.collect(),
        open: false,
    }
}

/// Where the cursor of an agent belongs after the action of `entry`.
fn target_point(entry: &marks::Entry) -> Option<(i32, i32)> {
    match marks::place(&entry.mark, find(entry.mark.window.as_ref()))? {
        Placement::Minimized => None,
        Placement::Visible { element, point, .. } => {
            point.or_else(|| element.map(|element| element.center()))
        }
    }
}

fn seen(shown: &marks::Shown<'_>, now: u64) -> Option<Seen> {
    let (entry, mark) = (shown.entry, &shown.entry.mark);
    let placement = marks::place(mark, find(mark.window.as_ref()))?;
    let behind = match (&placement, &mark.window) {
        (
            Placement::Visible {
                window: Some(frame),
                element,
                point,
            },
            Some(window),
        ) => in_front(window, point.unwrap_or(element.unwrap_or(*frame).center())),
        _ => None,
    };
    let ripples = mark.ripple && entry.result != Some(MarkResult::Refused);
    Some(Seen {
        id: entry.id,
        result: entry.result,
        faded: shown.faded,
        labeled: shown.labeled,
        text: entry.label().to_owned(),
        window_name: mark.window_name.clone(),
        placement,
        behind,
        ripple: ripples.then(|| now.saturating_sub(entry.start)),
    })
}

fn handle(window_id: u64) -> HWND {
    HWND(window_id as *mut _)
}

fn process(window: HWND) -> u32 {
    let mut pid = 0;
    unsafe { GetWindowThreadProcessId(window, Some(&mut pid)) };
    pid
}

fn outer_bounds(window: HWND) -> Option<Rect> {
    let mut bounds = RECT::default();
    unsafe { GetWindowRect(window, &mut bounds) }.ok()?;
    Rect::from_native(bounds)
}

fn is_shown(window: HWND) -> bool {
    let open = unsafe { IsWindowVisible(window).as_bool() && !IsIconic(window).as_bool() };
    open && window_is_cloaked(window) != Some(true)
}

/// Where the window of a mark is now. Windows gives the numbers of closed
/// windows to new ones, so a property of the window has to match too.
fn find(window: Option<&Window>) -> TargetWindow {
    let Some(target) = window else {
        return TargetWindow::None;
    };
    let window = handle(target.window_id);
    let same = target.property().is_some_and(|(name, value)| {
        let name = name.encode_utf16().chain([0]).collect::<Vec<_>>();
        unsafe { GetPropW(window, PCWSTR(name.as_ptr())) }.0 as usize == value
    });
    if !same || process(window) != target.pid {
        return TargetWindow::Gone;
    }
    if unsafe { IsIconic(window) }.as_bool() {
        return TargetWindow::Minimized;
    }
    let mut frame = RECT::default();
    let read = unsafe {
        let size = std::mem::size_of::<RECT>() as u32;
        let to = (&raw mut frame).cast();
        DwmGetWindowAttribute(window, DWMWA_EXTENDED_FRAME_BOUNDS, to, size)
    };
    let frame = read.ok().and_then(|()| Rect::from_native(frame));
    match frame.filter(|_| is_shown(window)) {
        Some(frame) => TargetWindow::Shown {
            frame,
            outer: outer_bounds(window).unwrap_or(frame),
        },
        None => TargetWindow::Gone,
    }
}

/// The title of a window of another program that is in front of `target` at a
/// point. A window that lets clicks through does not count.
fn in_front(target: &Window, (x, y): (i32, i32)) -> Option<String> {
    let mut window = handle(target.window_id);
    for _ in 0..512 {
        window = unsafe { GetWindow(window, GW_HWNDPREV) }.ok()?;
        let style = unsafe { GetWindowLongPtrW(window, GWL_EXSTYLE) } as u32;
        if style & WS_EX_TRANSPARENT.0 == 0
            && is_shown(window)
            && outer_bounds(window).is_some_and(|bounds| bounds.contains(x, y))
            && ![target.pid, std::process::id()].contains(&process(window))
            && !is_ours(window)
        {
            return Some(short_title(window));
        }
    }
    None
}

fn short_title(window: HWND) -> String {
    let mut title = [0; 128];
    let size = unsafe { GetWindowTextW(window, &mut title) }.max(0) as usize;
    let title = String::from_utf16_lossy(&title[..size]);
    let mut short = title.trim().chars().take(40).collect::<String>();
    if short.is_empty() {
        return "another window".into();
    }
    if short.len() < title.trim().len() {
        short.push('…');
    }
    short
}

/// The lists that other driver processes show, such as older ones.
fn other_lists() -> Vec<Rect> {
    let mut found = Vec::new();
    let mut last = None;
    for _ in 0..64 {
        let Ok(window) = (unsafe { FindWindowExW(None, last, CONTROL, None) }) else {
            break;
        };
        last = Some(window);
        if process(window) != std::process::id() && is_shown(window) {
            found.extend(outer_bounds(window));
        }
    }
    found
}

fn pointer() -> Option<(i32, i32)> {
    let mut at = POINT::default();
    unsafe { GetCursorPos(&mut at) }.ok()?;
    Some((at.x, at.y))
}

/// Whether the person wants animations.
fn animations_on() -> bool {
    let mut on = BOOL(0);
    let to = Some((&raw mut on).cast());
    let flags = SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0);
    let read = unsafe { SystemParametersInfoW(SPI_GETCLIENTAREAANIMATION, 0, to, flags) };
    read.is_ok() && on.as_bool()
}

#[derive(Clone, Debug)]
struct Monitor {
    screen: Rect,
    /// Without the taskbar.
    work: Rect,
    /// In percent.
    scale: u32,
    name: String,
}

/// All monitors, the primary one first.
fn monitors() -> Vec<Monitor> {
    unsafe extern "system" fn add(monitor: HMONITOR, _: HDC, _: *mut RECT, to: LPARAM) -> BOOL {
        // SAFETY: the call below passes this vector and waits for the end.
        let monitors = unsafe { &mut *(to.0 as *mut Vec<Monitor>) };
        monitors.extend(Monitor::read(monitor));
        true.into()
    }
    let mut monitors: Vec<Monitor> = Vec::new();
    let to = LPARAM(&raw mut monitors as isize);
    let _ = unsafe { EnumDisplayMonitors(None, None, Some(add), to) };
    monitors.sort_by_key(|monitor| (monitor.screen.x, monitor.screen.y) != (0, 0));
    monitors
}

impl Monitor {
    fn read(monitor: HMONITOR) -> Option<Self> {
        let mut info = MONITORINFOEXW::default();
        info.monitorInfo.cbSize = std::mem::size_of::<MONITORINFOEXW>() as u32;
        if !unsafe { GetMonitorInfoW(monitor, &mut info.monitorInfo) }.as_bool() {
            return None;
        }
        let scale = unsafe { GetScaleFactorForMonitor(monitor) };
        let name = info.szDevice.split(|&unit| unit == 0).next()?;
        Some(Self {
            screen: Rect::from_native(info.monitorInfo.rcMonitor)?,
            work: Rect::from_native(info.monitorInfo.rcWork)?,
            scale: scale.map_or(100, |scale| scale.0.clamp(100, 300) as u32),
            name: String::from_utf16_lossy(name),
        })
    }
}

/// The monitor at a point, or the one closest to it.
fn nearest(monitors: &[Monitor], (x, y): (i32, i32)) -> Option<&Monitor> {
    let away = |monitor: &&Monitor| {
        let screen = monitor.screen;
        let dx = i64::from(x - x.clamp(screen.x, screen.right() - 1));
        let dy = i64::from(y - y.clamp(screen.y, screen.bottom() - 1));
        dx * dx + dy * dy
    };
    monitors.iter().min_by_key(away)
}
