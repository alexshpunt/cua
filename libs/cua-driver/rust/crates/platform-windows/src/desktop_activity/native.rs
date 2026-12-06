// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Aleksandr Shpuntenko

//! Owner-thread presentation for the elected desktop worker.

use super::{
    exact_window,
    private_pipe::{Cache, RenderPreview},
    Action, Agent, Delivery, Kind, Location, PersistentCursor, PrivateDetails, RestingPoint,
    Window, INACTIVE_MS,
};
use crate::activity::native::{
    create_protected_hud, exact_window_frame, flush_capture_exclusion, register_protected_hud_class,
};
use crate::overlay::{WinSurface, WinZOrderEnforcer};
use cursor_overlay::activity::{paint_hud_tag, paint_hud_text, ActivityRect, HudTextWeight};
use cursor_overlay::{paint_default_resting_pointer, session_fill_rgba, ZOrderEnforcer};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use tiny_skia::{Color, FillRule, Mask, Paint, PathBuilder, Pixmap, Rect, Stroke, Transform};
use windows::core::{w, PCWSTR};
use windows::Win32::Foundation::{HWND, POINT};
use windows::Win32::Graphics::Gdi::{
    GetMonitorInfoW, MonitorFromPoint, HMONITOR, MONITORINFOEXW, MONITOR_DEFAULTTONEAREST,
    MONITOR_DEFAULTTONULL, MONITOR_FROM_FLAGS,
};
use windows::Win32::UI::HiDpi::{
    SetThreadDpiAwarenessContext, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2,
};
use windows::Win32::UI::Shell::GetScaleFactorForMonitor;
use windows::Win32::UI::WindowsAndMessaging::*;

const CLASS: PCWSTR = w!("Cua.ProtectedDesktopActivity");

#[derive(Clone, Copy)]
enum HudLayer {
    List,
    Tag,
    Card,
    Cursor,
}

// This order is shared by the HWND stack and the offscreen production-paint proof.
const HUD_STACK: [HudLayer; 4] = [
    HudLayer::List,
    HudLayer::Tag,
    HudLayer::Card,
    HudLayer::Cursor,
];
mod interaction;
mod list;
mod motion;
#[cfg(test)]
mod motion_proof;
mod paint;
mod palette;
mod placement;
pub(crate) use interaction::is_control;
use list::ListPlace;
use motion::{Reveal, View};
use paint::{Card, Feedback, List, Row, State};
use placement::Placement;
const TEXT: [u8; 4] = [237, 243, 251, 255];
const MUTED: [u8; 4] = [165, 181, 203, 255];
const BACKGROUND: [u8; 4] = [20, 27, 39, 250];

/// Win32 window and its premultiplied alpha surface. Both stay on the worker thread.
struct Hud<T> {
    hwnd: HWND,
    view: View,
    surface: WinSurface,
    frame_buffers: Option<(Pixmap, Mask)>,
    content: T,
}

impl<T> Drop for Hud<T> {
    fn drop(&mut self) {
        unsafe {
            let _ = ShowWindow(self.hwnd, SW_HIDE);
            let _ = DestroyWindow(self.hwnd);
        }
    }
}

type PaintFrame<T> = fn(&mut Pixmap, &T, View, &mut Pixmap, &mut Mask);

enum Raster<T> {
    Static(fn(&mut Pixmap, &T)),
    Frame(PaintFrame<T>),
}

impl<T: PartialEq> Hud<T> {
    fn update(
        slot: &mut Option<Self>,
        bounds: ActivityRect,
        content: T,
        paint: fn(&mut Pixmap, &T),
    ) {
        Self::update_class(slot, bounds, content, paint, CLASS);
    }

    fn update_class(
        slot: &mut Option<Self>,
        bounds: ActivityRect,
        content: T,
        paint: fn(&mut Pixmap, &T),
        class: PCWSTR,
    ) {
        Self::update_view(
            slot,
            View::full(bounds),
            content,
            Raster::Static(paint),
            class,
        );
    }

    fn update_frame(slot: &mut Option<Self>, view: View, content: T, paint: PaintFrame<T>) {
        Self::update_view(
            slot,
            view,
            content,
            Raster::Frame(paint),
            interaction::CLASS,
        );
    }

    fn update_view(
        slot: &mut Option<Self>,
        view: View,
        content: T,
        raster: Raster<T>,
        class: PCWSTR,
    ) {
        let bounds = view.bounds;
        let allocate = || {
            let frame_buffers = if matches!(raster, Raster::Frame(_)) {
                Some((
                    Pixmap::new(bounds.width, view.backing_height)?,
                    Mask::new(bounds.width, view.backing_height)?,
                ))
            } else {
                None
            };
            let surface = unsafe {
                WinSurface::create(
                    bounds.x,
                    bounds.y,
                    bounds.width as i32,
                    view.backing_height as i32,
                )?
            };
            Some((surface, frame_buffers))
        };
        if let Some(hud) = slot {
            let resized = (hud.view.bounds.width, hud.view.backing_height)
                != (bounds.width, view.backing_height);
            if resized {
                let Some((surface, frame_buffers)) = allocate() else {
                    *slot = None;
                    return;
                };
                hud.surface = surface;
                hud.frame_buffers = frame_buffers;
            }
            let redraw = resized || hud.content != content || hud.view.paint_changed(view);
            let reposition = hud.view != view;
            hud.view = view;
            if redraw {
                hud.content = content;
                hud.raster(raster);
            }
            if redraw || reposition {
                hud.surface.move_hud(bounds.x, bounds.y);
                if !hud.present() {
                    *slot = None;
                }
            }
            return;
        }
        let Some((surface, frame_buffers)) = allocate() else {
            return;
        };
        let Some(hwnd) = create_protected_hud(class, bounds) else {
            return;
        };
        let mut hud = Self {
            hwnd,
            view,
            surface,
            frame_buffers,
            content,
        };
        hud.raster(raster);
        if hud.present() {
            *slot = Some(hud);
        }
    }

    fn raster(&mut self, raster: Raster<T>) {
        let pixmap = &mut self.surface.pixmap;
        match raster {
            Raster::Static(paint) => {
                pixmap.fill(Color::TRANSPARENT);
                paint(pixmap, &self.content);
            }
            Raster::Frame(paint) => {
                let (foreground, clip) = self.frame_buffers.as_mut().expect("frame buffers");
                paint(pixmap, &self.content, self.view, foreground, clip);
            }
        }
        self.surface
            .upload_hud_slice(self.view.source_y, self.view.bounds.height as i32);
    }

    fn present(&self) -> bool {
        unsafe {
            self.surface.present_hud_slice(
                self.hwnd,
                self.view.source_y,
                self.view.bounds.height as i32,
            )
        }
    }

    fn show(&self, target: Option<u64>) {
        if target.is_some() {
            WinZOrderEnforcer {
                hwnd_isize: self.hwnd.0 as isize,
            }
            .reassert(target);
        } else {
            // Global panel and unbound point are always legible. No foreground transition.
            let _ = unsafe {
                SetWindowPos(
                    self.hwnd,
                    Some(HWND_TOPMOST),
                    0,
                    0,
                    0,
                    0,
                    SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE | SWP_NOOWNERZORDER | SWP_SHOWWINDOW,
                )
            };
        }
    }

    fn pending(&self) -> bool {
        !unsafe { IsWindowVisible(self.hwnd) }.as_bool()
    }
}

#[derive(Default)]
struct Cues {
    outline: [Option<Hud<[u8; 4]>>; 4],
    point: Option<Hud<PointMark>>,
}

pub(super) struct Renderer {
    panel: Option<Hud<List>>,
    cues: HashMap<String, Cues>,
    cursors: HashMap<String, PersistentMark>,
    // Native surfaces above must drop before their exclusive gate.
    gate: Option<interaction::Gate>,
    folder: PathBuf,
    placement: ListPlace,
    animating: bool,
    motion_checked_at: u64,
    reduce_motion: bool,
    last_render_at: u64,
    last_pointer: Option<(i32, i32)>,
    input_enabled: bool,
    suppressing: bool,
}

impl Renderer {
    pub(super) fn new(folder: &Path, session: u32) -> Option<Self> {
        let old =
            unsafe { SetThreadDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2) };
        if old.0.is_null() {
            return None;
        }
        register_protected_hud_class(CLASS);
        interaction::register();
        let gate = if std::env::var("CUA_DESKTOP_ACTIVITY_INTERACTIVE").as_deref() == Ok("1") {
            interaction::Gate::open(session)
        } else {
            None
        };
        Some(Self {
            panel: None,
            cues: HashMap::new(),
            cursors: HashMap::new(),
            gate,
            folder: folder.to_path_buf(),
            placement: ListPlace::load(folder),
            animating: false,
            motion_checked_at: 0,
            reduce_motion: false,
            last_render_at: 0,
            last_pointer: None,
            input_enabled: false,
            suppressing: false,
        })
    }

    pub(super) fn animating(&self) -> bool {
        // Poll native messages and pending suppression quickly, but paint idle lists more slowly.
        self.animating || self.gate.is_some()
    }

    fn suppress(&mut self) {
        self.placement.cancel();
        let mut confirmed = disable(&mut self.panel);
        for mark in self.cursors.values_mut() {
            mark.pressed = false;
            confirmed &= disable(&mut mark.tag);
            confirmed &= disable(&mut mark.card);
        }
        if confirmed {
            if let Some(gate) = &mut self.gate {
                gate.release();
            }
        } else {
            // No acknowledgement until a later pass proves every surface passive.
            self.suppressing = true;
        }
    }

    pub(super) fn render(
        &mut self,
        rows: &[Agent],
        coordinated: bool,
        now: u64,
        private: Option<&Cache<PrivateDetails>>,
        previews: Option<&Cache<RenderPreview>>,
    ) {
        let controls = coordinated && self.gate.is_some();
        let mut interact = controls
            && !self.suppressing
            && self
                .gate
                .as_mut()
                .is_some_and(|gate| gate.held() && gate.try_interact());
        if !interact {
            self.suppressing = false;
            self.suppress();
        }
        let events = interaction::poll();
        if self.suppressing {
            return;
        }
        let pointer = controls.then(interaction::pointer).flatten();
        let pointer_changed = self.last_pointer != pointer;
        self.last_pointer = pointer;
        let pending_interaction = !events.presses.is_empty() || events.topology_changed;
        if events.topology_changed {
            interact = false;
            self.suppress();
            if self.suppressing {
                return;
            }
        }
        if interact {
            for press in events.presses {
                if let Some(panel) = self.panel.as_ref().filter(|panel| panel.hwnd == press.hwnd) {
                    self.placement.press(press, panel.view, &panel.content);
                } else {
                    for mark in self.cursors.values_mut() {
                        mark.press(press);
                    }
                }
            }
        }
        if self.input_enabled == interact
            && !self.animating
            && !pointer_changed
            && !pending_interaction
            && !self.placement.gesture_active()
            && now.saturating_sub(self.last_render_at) < 70
        {
            return;
        }
        self.last_render_at = now;
        if pending_interaction
            || self.motion_checked_at == 0
            || now.saturating_sub(self.motion_checked_at) >= 1_000
        {
            self.motion_checked_at = now;
            self.reduce_motion = reduce_motion_requested();
        }
        let list_visible = rows.iter().any(|row| row.panel);
        let mut list_rows = rows
            .iter()
            .filter(|_| list_visible)
            .map(|row| row_content(row, now, private.and_then(|cache| cache.sample(row))))
            .collect::<Vec<_>>();
        list_rows.sort_by_key(|row| {
            (
                match row.state {
                    State::Working => 0,
                    State::Inactive => 1,
                    State::Ended => 2,
                },
                !row.shared,
                row.name.to_lowercase(),
            )
        });
        let hover = interact
            .then_some(pointer)
            .flatten()
            .zip(self.panel.as_ref())
            .map(|(position, panel)| (position, panel.hwnd, panel.view));
        let layout = (!list_rows.is_empty())
            .then(|| {
                self.placement.layout(
                    list_rows,
                    controls,
                    hover,
                    &self.folder,
                    (now, self.reduce_motion),
                )
            })
            .flatten();
        self.animating = layout.is_some() && self.placement.animating(now);
        if let Some((view, panel)) = layout {
            Hud::update_frame(&mut self.panel, view, panel, List::paint_frame);
        } else {
            self.placement.cancel();
            self.panel = None;
        }
        let mut used = HashSet::new();
        let mut outline_counts: HashMap<u64, i32> = HashMap::new();
        let mut anchored = Vec::new();
        for agent in rows.iter().filter(|a| a.active && (a.outline || a.point)) {
            let Some(action) = agent
                .action
                .as_ref()
                .filter(|a| matches!(a.location, Location::Desktop))
            else {
                continue;
            };
            let frame = window_frame(action);
            if action.window.is_some() && frame.is_none() {
                continue;
            }
            used.insert(agent.id.as_str());
            let cue = self.cues.entry(agent.id.clone()).or_default();
            let color = agent_accent(agent);
            if let Some((id, frame)) = frame.filter(|_| agent.outline) {
                let count = outline_counts.entry(id).or_default();
                cue.set_outline(frame, *count, color);
                *count += 1;
            } else {
                cue.outline = Default::default();
            }
            let dot = action.position.filter(|&(x, y)| {
                agent.cursor.is_none()
                    && frame
                        .is_none_or(|(_, r)| action.position_frame == Some(r) && contains(r, x, y))
            });
            if let Some((bounds, mark)) = dot.filter(|_| agent.point).and_then(|(x, y)| {
                PointMark::layout(x, y, &agent.label, action.kind.label(), color)
            }) {
                Hud::update(&mut cue.point, bounds, mark, PointMark::paint);
            } else {
                cue.point = None;
            }
            anchored.push((agent.id.as_str(), action, frame));
        }
        self.cues.retain(|id, _| used.contains(id.as_str()));
        let mut resting = HashSet::new();
        let mut frames = Vec::new();
        let mut card_bounds = Vec::new();
        for row in rows.iter().filter(|row| row.active && row.point) {
            let Some(cursor) = &row.cursor else { continue };
            let Some(point) = cursor.resting_point() else {
                continue;
            };
            let mark = self.cursors.entry(row.id.clone()).or_default();
            if let Some(frame) = mark.prepare(
                row,
                cursor,
                point,
                now,
                self.reduce_motion,
                private.and_then(|cache| cache.sample(row)),
                previews.and_then(|cache| cache.sample(row)),
                controls,
                interact.then_some(pointer).flatten(),
            ) {
                self.animating |= mark.animating;
                let id = row.id.as_str();
                resting.insert(id);
                if let Some((full, _, _)) = &frame.card {
                    card_bounds.push(*full);
                }
                frames.push((id, frame));
            }
        }
        self.cursors.retain(|id, _| resting.contains(id.as_str()));
        // Use the entire expanded footprint so tags don't hop mid-reveal, and
        // use this frame's geometry rather than whichever HWND was updated first.
        for (id, frame) in frames {
            self.cursors
                .get_mut(id)
                .expect("prepared mark")
                .present(frame, &card_bounds);
        }

        // New protected HWNDs stay hidden until the compositor commits exclusion.
        let pending = self.panel.as_ref().is_some_and(Hud::pending)
            || self.cues.values().any(Cues::pending)
            || self.cursors.values().any(|mark| {
                mark.glyph.as_ref().is_some_and(Hud::pending)
                    || mark.tag.as_ref().is_some_and(Hud::pending)
                    || mark.card.as_ref().is_some_and(Hud::pending)
            });
        if pending && !flush_capture_exclusion() {
            self.cues.clear();
            self.cursors.clear();
            self.panel = None;
            self.suppress();
            return;
        }
        for (id, action, frame) in anchored {
            // A target may change during upload or the DWM barrier.
            if window_frame(action) != frame {
                self.cues.remove(id);
                continue;
            }
            let cue = &self.cues[id];
            let target = frame.map(|(id, _)| id);
            for hud in cue.outline.iter().flatten() {
                hud.show(target);
            }
            if let Some(point) = &cue.point {
                point.show(target);
            }
        }
        let active_surfaces = self.panel.is_some()
            || self
                .cursors
                .values()
                .any(|mark| mark.tag.is_some() || mark.card.is_some());
        // Create and prove capture exclusion before acquiring a gate for new HWNDs.
        // An input call must not wait on a renderer that has no live hit region.
        if active_surfaces && !interact && controls && !events.topology_changed {
            interact = self
                .gate
                .as_mut()
                .is_some_and(interaction::Gate::try_interact);
        }
        let mut enabled = true;
        for layer in HUD_STACK {
            match layer {
                HudLayer::List => {
                    if let Some(panel) = &self.panel {
                        enabled &= show_control(panel, interact);
                    }
                }
                HudLayer::Tag => {
                    for mark in rows.iter().filter_map(|row| self.cursors.get(&row.id)) {
                        if let Some(tag) = &mark.tag {
                            enabled &= show_control(tag, interact);
                        }
                    }
                }
                HudLayer::Card => {
                    for mark in rows.iter().filter_map(|row| self.cursors.get(&row.id)) {
                        if let Some(card) = &mark.card {
                            enabled &= show_control(card, interact);
                        }
                    }
                }
                HudLayer::Cursor => {
                    for mark in rows.iter().filter_map(|row| self.cursors.get(&row.id)) {
                        if let Some(glyph) = &mark.glyph {
                            glyph.show(None);
                        }
                    }
                }
            }
        }
        if !active_surfaces || !enabled {
            self.suppress();
        }
        self.input_enabled = interact && active_surfaces && enabled;
    }
}

fn show_control<T: PartialEq>(hud: &Hud<T>, interactive: bool) -> bool {
    let enabled = !interactive || interaction::set_input(hud.hwnd, true);
    hud.show(None);
    enabled
}

fn disable<T>(slot: &mut Option<Hud<T>>) -> bool {
    let Some(hud) = slot else {
        return true;
    };
    if interaction::set_input(hud.hwnd, false) {
        return true;
    }
    if unsafe { !IsWindowVisible(hud.hwnd).as_bool() } {
        *slot = None;
        true
    } else {
        false
    }
}

fn agent_accent(agent: &Agent) -> [u8; 4] {
    // A replacement driver creates a new row for the same Pi process.
    match agent
        .cursor
        .as_ref()
        .and_then(|cursor| cursor.display.as_ref())
    {
        Some(display) => palette::pi_pid_accent(display.pi_pid),
        None => session_fill_rgba(&agent.id),
    }
}

fn row_content(agent: &Agent, now: u64, private: Option<&PrivateDetails>) -> Row {
    use cua_driver_contract::DesktopActivityReceipt as Receipt;
    let display = agent
        .cursor
        .as_ref()
        .and_then(|cursor| cursor.display.as_ref());
    let last = agent.recent.first();
    let age = agent
        .cursor
        .as_ref()
        .map(|cursor| cursor.activity_age(now).0)
        .or_else(|| last.map(|event| now.saturating_sub(event.at_ms)));
    let state = if !agent.active {
        State::Ended
    } else if age.is_some_and(|age| age >= INACTIVE_MS) {
        State::Inactive
    } else {
        State::Working
    };
    let shared = agent
        .action
        .as_ref()
        .is_some_and(|a| a.delivery == Delivery::Shared);
    let action = agent
        .action
        .as_ref()
        .map(|a| a.kind.label().to_owned())
        .or_else(|| {
            (!agent.active)
                .then(|| last.map(|r| r.outcome.label().to_owned()))
                .flatten()
        })
        .unwrap_or_default();
    let action = private
        .and_then(|data| data.last_action)
        .map_or(action, |last| {
            let status = match last.receipt {
                Receipt::Delivered => "Delivered",
                Receipt::Refused => "Refused",
                Receipt::Unknown => "Unknown",
                Receipt::Verified => "Verified",
                Receipt::Observed => "Observed",
                Receipt::Listed => "Listed",
            };
            format!("{} · {status}", Kind::from(last.kind).label())
        });
    let caption = private.and_then(|data| data.caption.as_ref());
    let title = caption
        .and_then(|caption| caption.title.clone())
        .unwrap_or_default();
    let app = caption
        .and_then(|caption| caption.app.clone())
        .unwrap_or_default();
    let detail = private
        .and_then(|data| data.typed.as_ref())
        .filter(|typed| now < typed.until)
        .map_or_else(String::new, |typed| typed.text.clone());
    Row {
        name: display.map_or_else(|| agent.label.clone(), |display| display.name.clone()),
        pid: display.map(|display| display.pi_pid),
        intent: agent.intent.clone(),
        title,
        app,
        action,
        detail,
        age: age.map(|age| age / 1_000),
        state,
        accent: agent_accent(agent),
        shared,
    }
}

impl Cues {
    fn set_outline(&mut self, frame: ActivityRect, index: i32, color: [u8; 4]) {
        for (slot, bounds) in self.outline.iter_mut().zip(outline_strips(frame, index)) {
            if let Some(bounds) = bounds {
                Hud::update(slot, bounds, color, |pixmap, &[r, g, b, _]| {
                    pixmap.fill(Color::from_rgba8(r, g, b, 245));
                });
            } else {
                *slot = None;
            }
        }
    }

    fn pending(&self) -> bool {
        self.point.as_ref().is_some_and(Hud::pending)
            || self.outline.iter().flatten().any(Hud::pending)
    }
}

fn window_frame(action: &Action) -> Option<(u64, ActivityRect)> {
    let w = action.window.as_ref()?;
    let frame = exact_window_frame(w.window_id, w.pid, &w.identity)?;
    // Pinned z-order requires the top-level HWND whose geometry we just validated.
    let hwnd = HWND(w.window_id as *mut _);
    (unsafe { GetAncestor(hwnd, GA_ROOT) } == hwnd).then_some((w.window_id, frame))
}

fn rect(x: i32, y: i32, w: i32, h: i32) -> Option<ActivityRect> {
    let rect = ActivityRect {
        x,
        y,
        width: w.try_into().ok()?,
        height: h.try_into().ok()?,
    };
    rect.valid().then_some(rect)
}

fn contains(r: ActivityRect, x: i32, y: i32) -> bool {
    x >= r.x && y >= r.y && x < r.x + r.width as i32 && y < r.y + r.height as i32
}

fn outline_strips(frame: ActivityRect, index: i32) -> [Option<ActivityRect>; 4] {
    const STROKE: i32 = 3;
    // Concentric edges show concurrent work on one exact window with independently colored cues.
    let inset = index * (STROKE + 1);
    let x = frame.x + inset;
    let y = frame.y + inset;
    let w = frame.width as i32 - 2 * inset;
    let h = frame.height as i32 - 2 * inset;
    if w < 2 * STROKE || h < 2 * STROKE {
        return [None; 4];
    }
    [
        rect(x, y, w, STROKE),
        rect(x, y + h - STROKE, w, STROKE),
        rect(x, y + STROKE, STROKE, h - 2 * STROKE),
        rect(x + w - STROKE, y + STROKE, STROKE, h - 2 * STROKE),
    ]
}

struct Monitor {
    work: ActivityRect,
    screen: ActivityRect,
    scale: u32,
    name: String,
}

fn monitor((x, y): (i32, i32), fallback: MONITOR_FROM_FLAGS) -> Option<Monitor> {
    let handle = unsafe { MonitorFromPoint(POINT { x, y }, fallback) };
    monitor_info(handle)
}

fn monitor_info(handle: HMONITOR) -> Option<Monitor> {
    if handle.0.is_null() {
        return None;
    }
    let mut info = MONITORINFOEXW::default();
    info.monitorInfo.cbSize = std::mem::size_of::<MONITORINFOEXW>() as u32;
    if !unsafe { GetMonitorInfoW(handle, &mut info.monitorInfo) }.as_bool() {
        return None;
    }
    let scale = unsafe { GetScaleFactorForMonitor(handle) }
        .ok()
        .map_or(100, |s| s.0.clamp(100, 300) as u32);
    let convert = |r: windows::Win32::Foundation::RECT| {
        rect(r.left, r.top, r.right - r.left, r.bottom - r.top)
    };
    Some(Monitor {
        work: convert(info.monitorInfo.rcWork)?,
        screen: convert(info.monitorInfo.rcMonitor)?,
        scale,
        name: String::from_utf16_lossy(
            &info.szDevice[..info
                .szDevice
                .iter()
                .position(|&c| c == 0)
                .unwrap_or(info.szDevice.len())],
        ),
    })
}

#[derive(PartialEq, Eq)]
struct PointMark {
    origin: (i32, i32),
    label: String,
    action: &'static str,
    color: [u8; 4],
    scale: u32,
    put_label_right: bool,
}

impl PointMark {
    fn layout(
        x: i32,
        y: i32,
        label: &str,
        action: &'static str,
        color: [u8; 4],
    ) -> Option<(ActivityRect, Self)> {
        let Monitor { screen, scale, .. } = monitor((x, y), MONITOR_DEFAULTTONULL)?;
        let s = |n| scaled(n, scale);
        let right = screen.x + screen.width as i32;
        let bottom = screen.y + screen.height as i32;
        let w = s(168).min(screen.width as i32);
        let h = s(28).min(screen.height as i32);
        let put_label_right = right - x > x - screen.x;
        let left = (x - if put_label_right { s(10) } else { w - s(10) }).clamp(screen.x, right - w);
        let top = (y - h / 2).clamp(screen.y, bottom - h);
        Some((
            rect(left, top, w, h)?,
            Self {
                origin: (x - left, y - top),
                label: label.to_owned(),
                action,
                color,
                scale,
                put_label_right,
            },
        ))
    }

    fn paint(pixmap: &mut Pixmap, mark: &Self) {
        let s = |n| scaled(n, mark.scale);
        let (x, y) = mark.origin;
        let w = pixmap.width() as i32;
        let (lead, trail) = if mark.put_label_right {
            (x + s(10), w)
        } else {
            (0, x - s(10))
        };
        let label_x = lead + s(6);
        let label_width = trail - lead - s(12);
        fill(pixmap, lead, 0, trail - lead, s(28), BACKGROUND);
        line(pixmap, &mark.label, label_x, s(1), label_width, s(12), TEXT);
        line(
            pixmap,
            mark.action,
            label_x,
            s(14),
            label_width,
            s(11),
            MUTED,
        );
        if let Some(ring) = PathBuilder::from_circle(x as f32 + 0.5, y as f32 + 0.5, s(7) as f32) {
            pixmap.fill_path(
                &ring,
                &paint(BACKGROUND),
                FillRule::Winding,
                Transform::identity(),
                None,
            );
        }
        if let Some(dot) = PathBuilder::from_circle(x as f32 + 0.5, y as f32 + 0.5, s(4) as f32) {
            pixmap.fill_path(
                &dot,
                &paint(mark.color),
                FillRule::Winding,
                Transform::identity(),
                None,
            );
        }
    }
}

fn reduce_motion_requested() -> bool {
    let mut enabled = windows::core::BOOL(0);
    unsafe {
        SystemParametersInfoW(
            SPI_GETCLIENTAREAANIMATION,
            0,
            Some((&mut enabled as *mut windows::core::BOOL).cast()),
            SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0),
        )
        .is_err()
            || !enabled.as_bool()
    }
}

pub(super) fn window_center(window: &Window) -> Option<(i32, i32)> {
    let hwnd = HWND(window.window_id as *mut _);
    if unsafe { GetAncestor(hwnd, GA_ROOT) } != hwnd {
        return None;
    }
    let frame = exact_window_frame(window.window_id, window.pid, &window.identity)?;
    Some((
        frame.x + frame.width as i32 / 2,
        frame.y + frame.height as i32 / 2,
    ))
}

#[derive(Clone, Copy)]
struct CursorArea {
    bounds: ActivityRect,
    scale: u32,
}

fn clamp_to_rect((x, y): (i32, i32), rect: ActivityRect) -> (i32, i32) {
    (
        x.clamp(rect.x, rect.x + rect.width as i32 - 1),
        y.clamp(rect.y, rect.y + rect.height as i32 - 1),
    )
}

fn place_cursor(point: RestingPoint, display: Monitor) -> ((i32, i32), CursorArea) {
    let pixel = point.position();
    // A verified point on a connected display can lie in reserved space, e.g.
    // over the taskbar. Only a lost window or missing display needs recovery.
    let bounds = if matches!(point, RestingPoint::Exact(_))
        && clamp_to_rect(pixel, display.screen) == pixel
    {
        display.screen
    } else {
        display.work
    };
    (
        clamp_to_rect(pixel, bounds),
        CursorArea {
            bounds,
            scale: display.scale,
        },
    )
}

const GLIDE_MS: u64 = 160;
const FADE_MS: u64 = 450;
const INACTIVE_OPACITY: u8 = 153;

fn cursor_fade(age: u64, inactive: bool, reduced: bool) -> (u8, bool) {
    if !inactive {
        return (255, false);
    }
    let elapsed = if reduced {
        FADE_MS
    } else {
        age.saturating_sub(INACTIVE_MS).min(FADE_MS)
    };
    (
        255 - (u64::from(255 - INACTIVE_OPACITY) * elapsed / FADE_MS) as u8,
        elapsed < FADE_MS,
    )
}

#[derive(Default)]
struct PersistentMark {
    glyph: Option<Hud<CursorGlyph>>,
    tag: Option<Hud<CursorTag>>,
    card: Option<Hud<Card>>,
    expanded: bool,
    reveal: Reveal,
    pressed: bool,
    generation: u64,
    from: (i32, i32),
    to: (i32, i32),
    since: u64,
    animating: bool,
}

struct MarkFrame {
    tag: TagLayout,
    card: Option<(ActivityRect, View, Card)>,
}

impl PersistentMark {
    fn press(&mut self, press: interaction::Press) {
        if press.down {
            self.pressed = self.tag.as_ref().is_some_and(|hud| hud.hwnd == press.hwnd);
        } else if std::mem::take(&mut self.pressed)
            && self.tag.as_ref().is_some_and(|hud| hud.hwnd == press.hwnd)
        {
            self.expanded = !self.expanded;
        }
    }

    fn position(&self, now: u64) -> (i32, i32) {
        let t = motion::ease_out(now.saturating_sub(self.since), GLIDE_MS);
        let lerp =
            |from, to| (f64::from(from) + (f64::from(to) - f64::from(from)) * t).round() as i32;
        (lerp(self.from.0, self.to.0), lerp(self.from.1, self.to.1))
    }

    fn prepare(
        &mut self,
        row: &Agent,
        cursor: &PersistentCursor,
        point: RestingPoint,
        now: u64,
        reduced: bool,
        private: Option<&PrivateDetails>,
        preview: Option<&RenderPreview>,
        controls: bool,
        pointer: Option<(i32, i32)>,
    ) -> Option<MarkFrame> {
        let destination_monitor = monitor(point.position(), MONITOR_DEFAULTTONEAREST)?;
        let (destination, destination_area) = place_cursor(point, destination_monitor);
        if self.generation != cursor.generation {
            self.generation = cursor.generation;
            self.expanded = false;
            self.reveal.snap(false);
            self.pressed = false;
            self.from = destination;
            self.to = destination;
        } else if reduced {
            self.from = destination;
            self.to = destination;
        } else if self.to != destination {
            self.from = self.position(now);
            self.to = destination;
            self.since = now;
        }
        let interpolated = self.position(now);
        let (position, area) = if interpolated == destination {
            (destination, destination_area)
        } else if let Some(display) = monitor(interpolated, MONITOR_DEFAULTTONULL) {
            let frame = match point {
                RestingPoint::Exact(_) => RestingPoint::Exact(interpolated),
                RestingPoint::LastWindow(_) => RestingPoint::LastWindow(interpolated),
            };
            place_cursor(frame, display)
        } else {
            // Missing monitor space is not a new destination. Do not glide through it.
            self.from = self.to;
            (destination, destination_area)
        };
        let (age, inactive) = cursor.activity_age(now);
        let (opacity, fading) = cursor_fade(age, inactive, reduced);
        let expanded = self.expanded || !controls;
        let sample = self.reveal.sample(expanded, now, reduced || !controls);
        self.animating = position != self.to || fading || self.reveal.animating(now);
        if self.pressed && !interaction::button_down() {
            self.pressed = false;
        }
        let card_row = row_content(row, now, private);
        let detail = if inactive {
            "Inactive".to_owned()
        } else if !expanded {
            card_row.detail.clone()
        } else {
            String::new()
        };
        let hovered = self
            .tag
            .as_ref()
            .zip(pointer)
            .is_some_and(|(hud, at)| interaction::hovered(hud.hwnd, at));
        let marks = CursorAppearance {
            color: card_row.accent,
            opacity,
        };
        let (glyph_bounds, glyph) = CursorGlyph::layout_on(position, marks, area);
        Hud::update(&mut self.glyph, glyph_bounds, glyph, CursorGlyph::paint);
        self.glyph.as_ref()?;
        let tag = TagLayout::new(
            position,
            &card_row.name,
            detail,
            marks,
            inactive,
            controls.then(|| TagControl::new(sample.amount, hovered)),
            area,
        );
        let card = tag
            .bounds(&[])
            .filter(|_| sample.amount > 0.0)
            .and_then(|label| {
                let display = monitor(position, MONITOR_DEFAULTTONEAREST)?;
                let preview = preview
                    .filter(|sample| exact_window(&sample.target))
                    .map(|sample| paint::Thumbnail::Ready(sample.pixmap.clone()));
                Card::layout(
                    label,
                    display.work,
                    area.scale,
                    card_row,
                    opacity,
                    cursor
                        .preview_revision
                        .map(|_| preview.unwrap_or(paint::Thumbnail::Pending)),
                )
                .and_then(|(full, card)| card.view(full, sample).map(|view| (full, view, card)))
            });
        Some(MarkFrame { tag, card })
    }

    fn present(&mut self, frame: MarkFrame, card_bounds: &[ActivityRect]) {
        let positioned = frame.tag.place(card_bounds);
        let tag_hidden = positioned.is_none();
        if let Some((bounds, tag)) = positioned {
            Hud::update_class(
                &mut self.tag,
                bounds,
                tag,
                CursorTag::paint,
                interaction::CLASS,
            );
        } else {
            self.pressed = false;
            self.tag = None;
        }
        if let Some((_, view, card)) = frame.card.filter(|_| tag_hidden || self.tag.is_some()) {
            Hud::update_frame(&mut self.card, view, card, Card::paint_frame);
        } else {
            self.card = None;
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct CursorAppearance {
    color: [u8; 4],
    /// Progress of the existing inactivity fade, applied to pigment and glow only.
    opacity: u8,
}

#[derive(PartialEq, Eq)]
struct CursorGlyph {
    tip: (i32, i32),
    scale: u32,
    appearance: CursorAppearance,
}

impl CursorGlyph {
    fn layout_on(
        (x, y): (i32, i32),
        appearance: CursorAppearance,
        CursorArea { bounds, scale }: CursorArea,
    ) -> (ActivityRect, Self) {
        let w = scaled(86, scale).min(bounds.width as i32);
        let h = scaled(86, scale).min(bounds.height as i32);
        let left = (x - w / 2).clamp(bounds.x, bounds.x + bounds.width as i32 - w);
        let top = (y - h / 2).clamp(bounds.y, bounds.y + bounds.height as i32 - h);
        (
            rect(left, top, w, h).expect("positive monitor size"),
            Self {
                tip: (x - left, y - top),
                scale,
                appearance,
            },
        )
    }

    fn paint(pixmap: &mut Pixmap, glyph: &Self) {
        let quiet = palette::quiet(glyph.appearance.opacity);
        let pigment = palette::Pigments::from_accent(glyph.appearance.color, quiet, false);
        paint_default_resting_pointer(
            pixmap,
            (glyph.tip.0 as f32, glyph.tip.1 as f32),
            glyph.scale as f32 / 100.0,
            pigment.pointer,
            1.0 - quiet,
        );
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct TagControl {
    reveal: u8,
    hovered: bool,
}

impl TagControl {
    fn new(amount: f64, hovered: bool) -> Self {
        Self {
            reveal: (255.0 * amount).round() as u8,
            hovered,
        }
    }

    fn amount(self) -> f64 {
        f64::from(self.reveal) / 255.0
    }
}

#[derive(PartialEq, Eq)]
struct CursorTag {
    name_width: i32,
    name: String,
    detail: String,
    scale: u32,
    appearance: CursorAppearance,
    inactive: bool,
    control: Option<TagControl>,
}

/// A tag can move independently of the glyph and of its card's reveal anchor.
struct TagLayout {
    candidates: [Option<ActivityRect>; 4],
    tag: CursorTag,
    padding: i32,
    priority: i32,
}

impl TagLayout {
    fn new(
        (x, y): (i32, i32),
        name: &str,
        detail: String,
        appearance: CursorAppearance,
        inactive: bool,
        control: Option<TagControl>,
        CursorArea {
            bounds: screen,
            scale,
        }: CursorArea,
    ) -> Self {
        let s = |n| scaled(n, scale);
        let right = screen.x + screen.width as i32;
        let bottom = screen.y + screen.height as i32;
        let gap = s(23);
        let edge = s(5);
        let label_h = s(24);
        let detail_width = if detail.is_empty() {
            0
        } else {
            (HudTextWeight::Regular.width(&detail, s(11) as f32).ceil() as i32 + s(7)).min(s(115))
        };
        let name_width = (HudTextWeight::Semibold.width(name, s(13) as f32).ceil() as i32 + s(1))
            .clamp(s(11), s(132));
        let padding =
            s(8) * 2 + if control.is_some() { s(14) } else { 0 } + if inactive { s(11) } else { 0 };
        let desired = padding + name_width + detail_width;
        let room_right = right - x - gap - edge;
        let room_left = x - screen.x - gap - edge;
        let prefer_right =
            room_right >= desired || (room_left < desired && room_right >= room_left);
        let prefer_below = bottom - y >= label_h + s(17) + edge;
        let candidate = |on_right, below| {
            let w = desired.min(if on_right { room_right } else { room_left });
            if w - padding < s(10) || screen.height as i32 <= label_h + edge * 2 {
                return None;
            }
            let left = if on_right { x + gap } else { x - gap - w };
            let top = if below { y + s(17) } else { y - label_h - s(7) }
                .clamp(screen.y + edge, bottom - label_h - edge);
            rect(left, top, w, label_h)
        };
        Self {
            candidates: [
                candidate(prefer_right, prefer_below),
                candidate(!prefer_right, prefer_below),
                candidate(prefer_right, !prefer_below),
                candidate(!prefer_right, !prefer_below),
            ],
            tag: CursorTag {
                name_width,
                name: name.to_owned(),
                detail,
                scale,
                appearance,
                inactive,
                control,
            },
            padding,
            priority: if inactive { detail_width } else { 0 },
        }
    }

    fn bounds(&self, cards: &[ActivityRect]) -> Option<ActivityRect> {
        let clearance = scaled(6, self.tag.scale);
        self.candidates.into_iter().flatten().find(|tag| {
            cards.iter().all(|card| {
                tag.x + tag.width as i32 <= card.x - clearance
                    || card.x + card.width as i32 + clearance <= tag.x
                    || tag.y + tag.height as i32 <= card.y - clearance
                    || card.y + card.height as i32 + clearance <= tag.y
            })
        })
    }

    fn place(mut self, cards: &[ActivityRect]) -> Option<(ActivityRect, CursorTag)> {
        let bounds = self.bounds(cards)?;
        let name_room = bounds.width as i32 - self.padding - self.priority;
        self.tag.name_width = self
            .tag
            .name_width
            .min(name_room.max(scaled(10, self.tag.scale)));
        Some((bounds, self.tag))
    }
}

impl CursorTag {
    #[cfg(test)]
    fn layout_on(
        position: (i32, i32),
        name: &str,
        detail: String,
        appearance: CursorAppearance,
        inactive: bool,
        control: Option<TagControl>,
        area: CursorArea,
    ) -> Option<(ActivityRect, Self)> {
        TagLayout::new(position, name, detail, appearance, inactive, control, area).place(&[])
    }

    fn paint(pixmap: &mut Pixmap, tag: &Self) {
        let s = |n| scaled(n, tag.scale);
        let (w, h) = (pixmap.width() as i32, pixmap.height() as i32);
        let marks = tag.appearance;
        let quiet = palette::quiet(marks.opacity);
        let hovered = tag.control.is_some_and(|control| control.hovered);
        let pigments = palette::Pigments::from_accent(marks.color, quiet, hovered);
        let bounds = Rect::from_xywh(0.0, 0.0, w as f32, h as f32).expect("tag dimensions");
        paint_hud_tag(
            pixmap,
            bounds,
            tag.scale as f32 / 100.0,
            pigments.tag,
            pigments.edge,
        );
        let ink = if tag.inactive {
            [62, 70, 83, 255]
        } else {
            [14, 18, 30, 255]
        };
        let mut text_x = s(8);
        if tag.inactive {
            let mut dot = PathBuilder::new();
            dot.push_circle(s(11) as f32, h as f32 / 2.0, s(3) as f32);
            if let Some(path) = dot.finish() {
                pixmap.stroke_path(
                    &path,
                    &paint(ink),
                    &Stroke {
                        width: s(1) as f32,
                        ..Stroke::default()
                    },
                    Transform::identity(),
                    None,
                );
            }
            text_x += s(11);
        }
        let size = s(13);
        if let Some(bounds) = Rect::from_xywh(
            text_x as f32,
            s(4) as f32,
            tag.name_width as f32,
            (size + size / 3) as f32,
        ) {
            HudTextWeight::Semibold.paint(pixmap, &tag.name, bounds, size as f32, ink);
        }
        let detail_x = text_x + tag.name_width + s(7);
        line(
            pixmap,
            &tag.detail,
            detail_x,
            s(6),
            w - s(if tag.control.is_some() { 22 } else { 8 }) - detail_x,
            s(11),
            ink,
        );
        if let Some(control) = tag.control {
            paint::tag_chevron(pixmap, (w - s(11), h / 2), s(4), control.amount(), ink);
        }
    }
}

fn scaled(value: i32, scale: u32) -> i32 {
    (value * scale as i32 + 50) / 100
}

fn color([r, g, b, a]: [u8; 4]) -> Color {
    Color::from_rgba8(r, g, b, a)
}

fn paint(rgba: [u8; 4]) -> Paint<'static> {
    Paint {
        shader: tiny_skia::Shader::SolidColor(color(rgba)),
        anti_alias: true,
        ..Default::default()
    }
}

fn fill(pixmap: &mut Pixmap, x: i32, y: i32, w: i32, h: i32, rgba: [u8; 4]) {
    if let Some(rect) = Rect::from_xywh(x as f32, y as f32, w as f32, h as f32) {
        pixmap.fill_rect(rect, &paint(rgba), Transform::identity(), None);
    }
}

fn line(pixmap: &mut Pixmap, text: &str, x: i32, y: i32, w: i32, size: i32, rgba: [u8; 4]) {
    if let Some(rect) = Rect::from_xywh(x as f32, y as f32, w as f32, (size + size / 3) as f32) {
        paint_hud_text(pixmap, text, rect, size as f32, rgba);
    }
}

#[cfg(test)]
mod visual_proof {
    use super::*;
    use std::path::PathBuf;
    use tiny_skia::PixmapPaint;

    #[test]
    fn fits_tag_beside_hotspot_within_monitor_at_both_scales() {
        let screen = rect(-840, -320, 840, 620).unwrap();
        for scale in [100, 150] {
            for ((x, y), name, left, above) in [
                ((-800, -280), "I", false, false),
                (
                    (-45, -280),
                    "An agent name that must fit beside the cursor",
                    true,
                    false,
                ),
                ((-43, 290), "Charlie", true, true),
            ] {
                let area = CursorArea {
                    bounds: screen,
                    scale,
                };
                let appearance = CursorAppearance {
                    color: session_fill_rgba(name),
                    opacity: INACTIVE_OPACITY,
                };
                let (glyph_bounds, glyph) = CursorGlyph::layout_on((x, y), appearance, area);
                let (tag, _) = CursorTag::layout_on(
                    (x, y),
                    name,
                    "Inactive · 2m".into(),
                    appearance,
                    true,
                    None,
                    area,
                )
                .unwrap();
                assert!(screen.contains(glyph_bounds) && screen.contains(tag));
                assert_eq!(
                    (glyph_bounds.x + glyph.tip.0, glyph_bounds.y + glyph.tip.1),
                    (x, y)
                );
                assert_eq!(
                    if left {
                        x - tag.x - tag.width as i32
                    } else {
                        tag.x - x
                    },
                    scaled(23, scale)
                );
                assert_eq!(tag.height, scaled(24, scale) as u32);
                assert_eq!(tag.y < y, above);
            }
        }
    }

    #[test]
    fn verified_hotspots_stay_exact_and_only_lost_points_use_the_work_area() {
        let screen = rect(-840, -320, 840, 620).unwrap();
        let work = rect(-816, -305, 800, 570).unwrap();
        for (point, expected, region) in [
            (RestingPoint::Exact((-300, 289)), (-300, 289), screen),
            (RestingPoint::LastWindow((-300, 289)), (-300, 264), work),
            (RestingPoint::Exact((2560, -670)), (-17, -305), work),
            (RestingPoint::LastWindow((-1000, 440)), (-816, 264), work),
        ] {
            let display = Monitor {
                work,
                screen,
                scale: 150,
                name: String::new(),
            };
            let (position, area) = place_cursor(point, display);
            assert_eq!(position, expected);
            let (bounds, glyph) = CursorGlyph::layout_on(
                position,
                CursorAppearance {
                    color: [90, 160, 223, 255],
                    opacity: 255,
                },
                area,
            );
            assert!(region.contains(bounds));
            assert_eq!((bounds.x + glyph.tip.0, bounds.y + glyph.tip.1), expected);
        }
    }

    #[test]
    fn inactive_pointer_replaces_glow_without_fading_the_silhouette() {
        let area = CursorArea {
            bounds: rect(0, 0, 500, 300).unwrap(),
            scale: 150,
        };
        let draw = |position, opacity| {
            let appearance = CursorAppearance {
                color: session_fill_rgba("Cairn"),
                opacity,
            };
            let (bounds, glyph) = CursorGlyph::layout_on(position, appearance, area);
            let mut image = Pixmap::new(bounds.width, bounds.height).unwrap();
            CursorGlyph::paint(&mut image, &glyph);
            image
        };
        let active = draw((100, 100), 255);
        let inactive = draw((100, 100), INACTIVE_OPACITY);
        assert!(active
            .pixels()
            .iter()
            .zip(inactive.pixels())
            .any(|(on, off)| on.alpha() > 0 && off.alpha() == 0));
        let [r, g, b, _] = session_fill_rgba("Cairn");
        let body = active
            .pixels()
            .iter()
            .position(|pixel| {
                [pixel.red(), pixel.green(), pixel.blue(), pixel.alpha()] == [r, g, b, 255]
            })
            .expect("Opaque pointer body");
        assert_eq!(inactive.pixels()[body].alpha(), 255);
        // Existing shadow pixels can be dark in both states. Compare the same
        // pixels over white: losing the halo alone can't make them darker.
        let blue_over_white =
            |pixel: &tiny_skia::PremultipliedColorU8| 255 - pixel.alpha() + pixel.blue();
        assert!(
            active
                .pixels()
                .iter()
                .zip(inactive.pixels())
                .any(|(on, off)| {
                    let off = blue_over_white(off);
                    off <= 160 && blue_over_white(on).saturating_sub(off) >= 32
                }),
            "The inactive rim adds a visible dark edge over white content"
        );
    }

    fn sample_persistent_agent(publisher: &str, name: &str, pid: u32) -> Agent {
        let mut session = super::super::Session::new(publisher.into());
        session
            .apply(
                super::super::Update::Configure {
                    label: name.into(),
                    panel: true,
                    outline: false,
                    point: true,
                },
                0,
            )
            .unwrap();
        session
            .apply(
                super::super::Update::Begin {
                    intent: "Check the desktop fixture".into(),
                    generation: Some(1),
                },
                1,
            )
            .unwrap();
        session
            .apply(
                super::super::Update::StatusUpdate {
                    generation: 1,
                    sequence: 1,
                    name: name.into(),
                    pi_pid: pid,
                    intent: None,
                    window_caption: None,
                    last_action: None,
                    window: None,
                },
                2,
            )
            .unwrap();
        session.project(2)
    }

    #[test]
    fn a_replacement_publisher_keeps_the_pi_process_accent() {
        let first = row_content(
            &sample_persistent_agent("old-publisher/00", "Atlas", 8296),
            2,
            None,
        );
        let replacement = row_content(
            &sample_persistent_agent("new-publisher/00", "Atlas", 8296),
            2,
            None,
        );
        let peer = row_content(
            &sample_persistent_agent("other-publisher/00", "Atlas", 8292),
            2,
            None,
        );

        assert_eq!(first.accent, replacement.accent);
        assert_ne!(first.accent, peer.accent);
    }

    #[test]
    fn protected_hud_paint_proof() {
        let evidence = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../build-evidence");
        let sample = |name: &str, pid, state, age, action: &str, title: &str, app: &str| Row {
            name: name.into(),
            pid: Some(pid),
            state,
            age: Some(age),
            intent: "Check the desktop fixture".into(),
            title: title.into(),
            app: app.into(),
            action: action.into(),
            detail: String::new(),
            accent: if state == State::Ended {
                session_fill_rgba(name)
            } else {
                agent_accent(&sample_persistent_agent(name, name, pid))
            },
            shared: name == "Atlas",
        };
        let atlas = sample(
            "Atlas",
            8296,
            State::Working,
            4,
            "Clicking · Delivered",
            "Quarterly draft",
            "Notepad",
        );
        let beacon = sample(
            "Beacon",
            8292,
            State::Working,
            12,
            "Reading · Observed",
            "Inbox",
            "Outlook",
        );
        let cairn = sample(
            "Cairn",
            8304,
            State::Inactive,
            122,
            "Waiting · Verified",
            "Fixtures",
            "Explorer",
        );
        let drift = sample("Drift", 8348, State::Ended, 7, "Completed", "", "");
        assert_ne!(atlas.accent, beacon.accent);
        assert_eq!(atlas.age_label(), "4s ago");
        assert_eq!(cairn.age_label(), "2m ago");
        for (scheme, background, document, rule, ink) in [
            (
                "light",
                [221, 231, 244, 255],
                [246, 249, 253, 255],
                [126, 151, 185, 255],
                [37, 58, 84, 255],
            ),
            (
                "dark",
                [27, 38, 57, 255],
                [42, 57, 80, 255],
                [108, 136, 176, 255],
                [216, 229, 248, 255],
            ),
        ] {
            for scale in [100, 150] {
                let s = |n| scaled(n, scale);
                let mut desk = Pixmap::new(s(1200) as u32, s(815) as u32).unwrap();
                desk.fill(color(background));
                fill(&mut desk, s(16), s(43), s(1168), s(756), document);
                // A synthetic document with real ink and rules tests translucency
                // against busy content without capturing anyone's desktop.
                for (i, y) in (90..780).step_by(23).enumerate() {
                    fill(&mut desk, s(41), s(y), s(1085 - y % 100), 1, rule);
                    if i % 3 == 1 {
                        for (x, label) in [
                            (44, "Workspace  /  Quarterly notes"),
                            (373, "Build log  ·  16 tasks complete"),
                            (718, "Selection  ·  Windows artifacts"),
                        ] {
                            line(&mut desk, label, s(x), s(y + 3), s(300), s(11), ink);
                        }
                    }
                }
                line(
                    &mut desk,
                    &format!("Production HUD · {scheme} desktop · {scale}% DPI"),
                    s(17),
                    s(10),
                    s(1120),
                    s(20),
                    ink,
                );
                let raster = |bounds: ActivityRect, f: &dyn Fn(&mut Pixmap)| {
                    let mut surface = Pixmap::new(bounds.width, bounds.height).unwrap();
                    f(&mut surface);
                    (bounds, surface)
                };
                let composite = |desk: &mut Pixmap, (bounds, surface): &(ActivityRect, Pixmap)| {
                    desk.draw_pixmap(
                        bounds.x,
                        bounds.y,
                        surface.as_ref(),
                        &PixmapPaint::default(),
                        Transform::identity(),
                        None,
                    );
                };
                let rows = vec![atlas.clone(), beacon.clone(), cairn.clone(), drift.clone()];
                let expanded = List {
                    scale,
                    collapsed: false,
                    body: true,
                    feedback: Feedback::Toggle,
                    controls: true,
                    rows,
                    hidden: 0,
                    working: 2,
                    inactive: 1,
                    ended: 1,
                };
                let work = rect(s(16), s(43), s(1168), s(756)).unwrap();
                let width = List::width(scale, work.width);
                let list_bounds = rect(s(1170) - width, s(108), width, expanded.height()).unwrap();
                let list = raster(list_bounds, &|pixmap| List::paint(pixmap, &expanded));
                assert_eq!(list.1.pixel(0, 0).unwrap().alpha(), 0);
                let header_alpha = list.1.pixel(s(6) as u32, s(32) as u32).unwrap().alpha();
                let body_alpha = list.1.pixel(s(6) as u32, s(80) as u32).unwrap().alpha();
                assert!(
                    (241..=243).contains(&header_alpha),
                    "Header alpha: {header_alpha}"
                );
                assert!(
                    (246..=248).contains(&body_alpha),
                    "Body alpha: {body_alpha}"
                );
                let collapsed = List {
                    scale,
                    collapsed: true,
                    body: false,
                    feedback: Feedback::Drag,
                    controls: true,
                    rows: Vec::new(),
                    ..expanded
                };
                let drag_bounds =
                    rect(list_bounds.x - s(12), s(640), width, collapsed.height()).unwrap();
                let drag = raster(drag_bounds, &|pixmap| List::paint(pixmap, &collapsed));
                let area = CursorArea {
                    bounds: work,
                    scale,
                };
                let mut thumb = Pixmap::new(240, 135).unwrap();
                thumb.fill(color([237, 243, 251, 255]));
                fill(&mut thumb, 0, 0, 240, 27, [81, 113, 169, 255]);
                line(
                    &mut thumb,
                    "Synthetic fixture",
                    12,
                    6,
                    212,
                    13,
                    [255, 255, 255, 255],
                );
                for (i, title) in ["Overview", "Review notes", "Desktop evidence"]
                    .into_iter()
                    .enumerate()
                {
                    let y = 35 + i as i32 * 30;
                    fill(&mut thumb, 8, y, 224, 25, [209, 224, 245, 255]);
                    line(&mut thumb, title, 15, y + 5, 210, 12, [37, 58, 84, 255]);
                }
                let thumb = std::sync::Arc::new(thumb);
                let mut cards: Vec<(ActivityRect, Pixmap)> = Vec::new();
                let mut cursors = Vec::new();
                let mut tags = Vec::new();
                for (pos, row, open, hover, opacity, detail) in [
                    ((s(80), s(160)), atlas.clone(), true, false, 255, ""),
                    // The peer's default tag crosses Atlas's card edge, but the
                    // upper candidate has room. Its actual cursor stays on the card.
                    ((s(379), s(205)), beacon.clone(), false, true, 255, ""),
                    (
                        (s(440), s(403)),
                        cairn.clone(),
                        true,
                        false,
                        INACTIVE_OPACITY,
                        "Inactive",
                    ),
                ] {
                    let appearance = CursorAppearance {
                        color: row.accent,
                        opacity,
                    };
                    let (bounds, glyph) = CursorGlyph::layout_on(pos, appearance, area);
                    let tag = TagLayout::new(
                        pos,
                        &row.name,
                        detail.into(),
                        appearance,
                        row.state == State::Inactive,
                        Some(TagControl::new(f64::from(u8::from(open)), hover)),
                        area,
                    );
                    if open {
                        let (card, content) = Card::layout(
                            tag.bounds(&[]).unwrap(),
                            work,
                            scale,
                            row.clone(),
                            opacity,
                            Some(paint::Thumbnail::Ready(thumb.clone())),
                        )
                        .unwrap();
                        assert!(work.contains(card));
                        let painted = raster(card, &|pixmap| Card::paint(pixmap, &content));
                        let backing = painted.1.pixel(card.width - 4, card.height / 2).unwrap();
                        let edge = painted.1.pixel(card.width / 2, card.height - 3).unwrap();
                        assert!(
                            (246..=248).contains(&backing.alpha()),
                            "The card must mute busy content behind it, even when inactive"
                        );
                        assert_eq!(edge.alpha(), backing.alpha());
                        assert!(edge.blue() < backing.blue(), "Soft shadow inside the panel");
                        if opacity != 255 {
                            let (plain, _) = Card::layout(
                                tag.bounds(&[]).unwrap(),
                                work,
                                scale,
                                row,
                                opacity,
                                None,
                            )
                            .unwrap();
                            assert!(card.height >= plain.height + scaled(89, scale) as u32);
                            let active: &(ActivityRect, Pixmap) = &cards[0];
                            let ink = |surface: &Pixmap| {
                                surface
                                    .pixel(
                                        surface.width() / 2,
                                        surface.height() - scaled(25, scale) as u32,
                                    )
                                    .unwrap()
                                    .blue()
                            };
                            assert!(
                                ink(&painted.1) + 35 < ink(&active.1),
                                "Inactive thumbnail must be visibly quieter"
                            );
                        }
                        cards.push(painted);
                    }
                    tags.push(tag);
                    cursors.push(raster(bounds, &|pixmap| CursorGlyph::paint(pixmap, &glyph)));
                }
                let card_bounds: Vec<_> = cards.iter().map(|(bounds, _)| *bounds).collect();
                let atlas_card = card_bounds[0];
                let preferred = tags[1].bounds(&[]).unwrap();
                assert!(paint::contains(
                    atlas_card,
                    (preferred.x + s(4), preferred.y + s(10))
                ));
                assert!(!paint::contains(
                    atlas_card,
                    (
                        preferred.x + preferred.width as i32 - s(4),
                        preferred.y + s(10)
                    )
                ));
                assert!(
                    tags[1].bounds(&[work]).is_none(),
                    "All candidates covered: no tag"
                );
                let tags: Vec<_> = tags
                    .into_iter()
                    .map(|tag| tag.place(&card_bounds).expect("Free fixture placement"))
                    .map(|(label, tag)| raster(label, &|pixmap| CursorTag::paint(pixmap, &tag)))
                    .collect();
                let peer_tag = tags[1].0;
                assert_ne!(peer_tag, preferred);
                assert!(peer_tag.y + peer_tag.height as i32 + s(6) <= atlas_card.y);
                for layer in HUD_STACK {
                    match layer {
                        HudLayer::List => {
                            composite(&mut desk, &list);
                            composite(&mut desk, &drag);
                        }
                        HudLayer::Tag => tags
                            .iter()
                            .for_each(|surface| composite(&mut desk, surface)),
                        HudLayer::Card => cards
                            .iter()
                            .for_each(|surface| composite(&mut desk, surface)),
                        HudLayer::Cursor => cursors
                            .iter()
                            .for_each(|surface| composite(&mut desk, surface)),
                    }
                }
                let (peer, peer_pixels) = &cursors[1];
                let inactive_card = cards[1].0;
                assert!(atlas_card.x + (atlas_card.width as i32) < inactive_card.x);
                assert!(inactive_card.x + (inactive_card.width as i32) < drag_bounds.x);
                let ((sample_x, sample_y), cursor_pixel) = (0..peer.height)
                    .flat_map(|y| (0..peer.width).map(move |x| (x, y)))
                    .find_map(|(x, y)| {
                        let at = (peer.x + x as i32, peer.y + y as i32);
                        let pixel = peer_pixels.pixel(x, y)?;
                        (pixel.alpha() == 255 && paint::contains(atlas_card, at))
                            .then_some((at, pixel))
                    })
                    .expect("Opaque peer cursor pixels overlap the other agent's card");
                assert_eq!(
                    desk.pixel(sample_x as u32, sample_y as u32),
                    Some(cursor_pixel),
                    "The cursor paints above the other agent's card"
                );
                for (left, top) in [(list_bounds.x, s(79)), (drag_bounds.x, s(611))] {
                    fill(&mut desk, left - s(4), top - s(2), s(180), s(19), document);
                }
                line(
                    &mut desk,
                    "Expanded list · toggle hover",
                    list_bounds.x,
                    s(79),
                    width,
                    s(12),
                    ink,
                );
                line(
                    &mut desk,
                    "Collapsed list · dragging",
                    drag_bounds.x,
                    s(611),
                    width,
                    s(12),
                    ink,
                );
                // The fork Windows workflow already uploads this directory.
                // Outside that workflow the test only paints and checks in memory.
                if evidence.is_dir() {
                    let path = evidence.join(format!("desktop-activity-{scheme}-{scale}.png"));
                    image::save_buffer(
                        path,
                        desk.data(),
                        desk.width(),
                        desk.height(),
                        image::ColorType::Rgba8,
                    )
                    .unwrap();
                }
            }
        }
    }

    /// Paint only the cursor surface. This creates no HWND and opens no display.
    #[test]
    #[ignore = "manual offscreen PNG export for visual review"]
    fn export_cursor_contact_sheet() {
        let path = PathBuf::from(
            std::env::var_os("CUA_CURSOR_PROOF_PNG").expect("Set an artifact destination"),
        );
        let mut sheet = Pixmap::new(1_048, 478).unwrap();
        sheet.fill(Color::from_rgba8(16, 22, 33, 255));
        for (row, scale) in [(0, 100), (1, 150)] {
            let y = 16 + 231 * row;
            for (column, (theme, background, foreground)) in [
                ("Light background", [235, 239, 247, 255], [39, 54, 72, 255]),
                ("Dark background", [32, 41, 58, 255], [226, 234, 246, 255]),
            ]
            .into_iter()
            .enumerate()
            {
                let x = 16 + 516 * column as i32;
                fill(&mut sheet, x, y, 500, 215, background);
                line(
                    &mut sheet,
                    &format!("{theme} · {scale}% DPI"),
                    x + 15,
                    y + 5,
                    470,
                    16,
                    foreground,
                );
                let screen = rect(x, y, 500, 215).unwrap();
                for ((dx, dy), (name, detail, opacity)) in
                    [(42, 44), (231, 96), (83, 143)].into_iter().zip([
                        ("Alpha", "2s ago", 255),
                        ("Bravo", "15s ago", 255),
                        ("Charlie", "Inactive · 2m", INACTIVE_OPACITY),
                    ])
                {
                    let position = (x + dx, y + dy);
                    let area = CursorArea {
                        bounds: screen,
                        scale,
                    };
                    let appearance = CursorAppearance {
                        color: session_fill_rgba(name),
                        opacity,
                    };
                    let (bounds, glyph) = CursorGlyph::layout_on(position, appearance, area);
                    let (label, tag) = CursorTag::layout_on(
                        position,
                        name,
                        detail.into(),
                        appearance,
                        opacity != 255,
                        None,
                        area,
                    )
                    .unwrap();
                    let mut tag_pixels = Pixmap::new(label.width, label.height).unwrap();
                    let mut glyph_pixels = Pixmap::new(bounds.width, bounds.height).unwrap();
                    CursorTag::paint(&mut tag_pixels, &tag);
                    CursorGlyph::paint(&mut glyph_pixels, &glyph);
                    for (rect, surface) in [(label, tag_pixels), (bounds, glyph_pixels)] {
                        sheet.draw_pixmap(
                            rect.x,
                            rect.y,
                            surface.as_ref(),
                            &PixmapPaint::default(),
                            Transform::identity(),
                            None,
                        );
                    }
                }
            }
        }
        image::save_buffer(
            &path,
            sheet.data(),
            sheet.width(),
            sheet.height(),
            image::ColorType::Rgba8,
        )
        .expect("write the cursor contact sheet");
    }
}
