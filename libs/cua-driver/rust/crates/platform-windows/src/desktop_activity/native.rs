// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Aleksandr Shpuntenko

//! Owner-thread presentation for the elected desktop worker.

use super::{
    Action, Agent, Delivery, Location, PersistentCursor, RestingPoint, Window, INACTIVE_MS,
};
use crate::activity::native::{
    create_protected_hud, exact_window_frame, flush_capture_exclusion, register_protected_hud_class,
};
use crate::overlay::{WinSurface, WinZOrderEnforcer};
use cua_driver_contract::activity_label_is_valid;
use cursor_overlay::activity::{paint_hud_tag, paint_hud_text, ActivityRect, HudTextWeight};
use cursor_overlay::{
    paint_compiled_theme_with_tint, session_fill_rgba, CursorVisualState, ReducedMotion,
    ZOrderEnforcer,
};
use std::cmp::Reverse;
use std::collections::{HashMap, HashSet};
use tiny_skia::{Color, FillRule, Paint, PathBuilder, Pixmap, Rect, Transform};
use windows::core::{w, PCWSTR};
use windows::Win32::Foundation::{HWND, POINT};
use windows::Win32::Graphics::Gdi::{
    GetMonitorInfoW, MonitorFromPoint, MONITORINFO, MONITOR_DEFAULTTONEAREST,
    MONITOR_DEFAULTTONULL, MONITOR_DEFAULTTOPRIMARY, MONITOR_FROM_FLAGS,
};
use windows::Win32::UI::HiDpi::{
    SetThreadDpiAwarenessContext, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2,
};
use windows::Win32::UI::Shell::GetScaleFactorForMonitor;
use windows::Win32::UI::WindowsAndMessaging::*;

const CLASS: PCWSTR = w!("Cua.ProtectedDesktopActivity");
const RECENT_LIMIT: usize = 5;
const AGENT_ROW_HEIGHT: i32 = 62;
const TEXT: [u8; 4] = [237, 243, 251, 255];
const MUTED: [u8; 4] = [165, 181, 203, 255];
const SHARED: [u8; 4] = [255, 202, 119, 255];
const BACKGROUND: [u8; 4] = [20, 27, 39, 250];
const ROW: [u8; 4] = [29, 39, 55, 255];
const FRAME: [u8; 4] = [63, 80, 104, 255];

/// Win32 window and its premultiplied alpha surface. Both stay on the worker thread.
struct Hud<T> {
    hwnd: HWND,
    bounds: ActivityRect,
    surface: WinSurface,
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

impl<T: PartialEq> Hud<T> {
    fn update(
        slot: &mut Option<Self>,
        bounds: ActivityRect,
        content: T,
        paint: impl FnOnce(&mut Pixmap, &T),
    ) {
        if slot.as_ref().is_some_and(|hud| {
            (hud.bounds.width, hud.bounds.height) != (bounds.width, bounds.height)
        }) {
            *slot = None;
        }
        if let Some(hud) = slot {
            let redraw = hud.content != content;
            if redraw {
                hud.surface.pixmap.fill(Color::TRANSPARENT);
                paint(&mut hud.surface.pixmap, &content);
                hud.content = content;
            }
            let moved = hud.bounds != bounds;
            if moved {
                hud.surface.move_hud(bounds.x, bounds.y);
                hud.bounds = bounds;
            }
            if (redraw || moved) && !unsafe { hud.surface.present_hud(hud.hwnd) } {
                *slot = None;
            }
            return;
        }
        let Some(surface) = (unsafe {
            WinSurface::create(
                bounds.x,
                bounds.y,
                bounds.width as i32,
                bounds.height as i32,
            )
        }) else {
            return;
        };
        let Some(hwnd) = create_protected_hud(CLASS, bounds) else {
            return;
        };
        let mut hud = Self {
            hwnd,
            bounds,
            surface,
            content,
        };
        paint(&mut hud.surface.pixmap, &hud.content);
        if unsafe { hud.surface.present_hud(hud.hwnd) } {
            *slot = Some(hud);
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

#[derive(Default)]
pub(super) struct Renderer {
    panel: Option<Hud<Panel>>,
    cues: HashMap<String, Cues>,
    applications: HashMap<String, Option<String>>,
    cursors: HashMap<String, PersistentMark>,
    animating: bool,
    motion_checked_at: u64,
    reduce_motion: bool,
}

impl Renderer {
    pub(super) fn new() -> Option<Self> {
        let old =
            unsafe { SetThreadDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2) };
        if old.0.is_null() {
            return None;
        }
        register_protected_hud_class(CLASS);
        Some(Self::default())
    }

    pub(super) fn animating(&self) -> bool {
        self.animating
    }

    pub(super) fn render(&mut self, rows: &[Agent], panel: bool, now: u64) {
        unsafe {
            let mut message = MSG::default();
            while PeekMessageW(&mut message, None, 0, 0, PM_REMOVE).as_bool() {
                let _ = TranslateMessage(&message);
                DispatchMessageW(&message);
            }
        }
        let mut used_applications = HashSet::new();
        let layout = (panel && !rows.is_empty())
            .then(|| {
                Panel::layout(rows, now, |action| {
                    let window = action
                        .window
                        .as_ref()
                        .filter(|_| window_frame(action).is_some())?;
                    used_applications.insert(window.identity.as_str());
                    let name = self
                        .applications
                        .entry(window.identity.clone())
                        .or_insert_with(|| {
                            crate::win32::process_name(window.pid)
                                .filter(|name| activity_label_is_valid(name, 64))
                        });
                    Some(match name.as_deref() {
                        Some(application) => application.to_owned(),
                        None => format!("Window {}", window.window_id),
                    })
                })
            })
            .flatten();
        self.applications
            .retain(|identity, _| used_applications.contains(identity.as_str()));
        if let Some((bounds, panel)) = layout {
            Hud::update(&mut self.panel, bounds, panel, Panel::paint);
        } else {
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
            let color = session_fill_rgba(&agent.id);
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
        if self.motion_checked_at == 0 || now.saturating_sub(self.motion_checked_at) >= 1_000 {
            self.motion_checked_at = now;
            self.reduce_motion = reduce_motion_requested();
        }
        let mut resting = HashSet::new();
        self.animating = false;
        for row in rows.iter().filter(|row| row.active && row.point) {
            let Some(cursor) = &row.cursor else { continue };
            let Some(point) = cursor.resting_point() else {
                continue;
            };
            let mark = self.cursors.entry(row.id.clone()).or_default();
            if mark.update(row, cursor, point, now, self.reduce_motion) {
                self.animating |= mark.animating;
                resting.insert(row.id.as_str());
            }
        }
        self.cursors.retain(|id, _| resting.contains(id.as_str()));

        // New protected HWNDs stay hidden until the compositor commits exclusion.
        let pending = self.panel.as_ref().is_some_and(Hud::pending)
            || self.cues.values().any(Cues::pending)
            || self
                .cursors
                .values()
                .any(|mark| mark.hud.as_ref().is_some_and(Hud::pending));
        if pending && !flush_capture_exclusion() {
            self.cues.clear();
            self.cursors.clear();
            self.panel = None;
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
        if let Some(panel) = &self.panel {
            panel.show(None);
        }
        // Reassert above normal and competing topmost windows even when the point
        // is unchanged. The cursor never becomes the foreground window.
        for mark in self.cursors.values() {
            if let Some(hud) = &mark.hud {
                hud.show(None);
            }
        }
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
}

fn monitor((x, y): (i32, i32), fallback: MONITOR_FROM_FLAGS) -> Option<Monitor> {
    let handle = unsafe { MonitorFromPoint(POINT { x, y }, fallback) };
    if handle.0.is_null() {
        return None;
    }
    let mut info = MONITORINFO {
        cbSize: std::mem::size_of::<MONITORINFO>() as u32,
        ..Default::default()
    };
    if !unsafe { GetMonitorInfoW(handle, &mut info) }.as_bool() {
        return None;
    }
    let scale = unsafe { GetScaleFactorForMonitor(handle) }
        .ok()
        .map_or(100, |s| s.0.clamp(100, 300) as u32);
    let convert = |r: windows::Win32::Foundation::RECT| {
        rect(r.left, r.top, r.right - r.left, r.bottom - r.top)
    };
    Some(Monitor {
        work: convert(info.rcWork)?,
        screen: convert(info.rcMonitor)?,
        scale,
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

#[derive(Default)]
struct PersistentMark {
    hud: Option<Hud<CursorGlyph>>,
    generation: u64,
    from: (i32, i32),
    to: (i32, i32),
    since: u64,
    animating: bool,
}

impl PersistentMark {
    fn position(&self, now: u64) -> (i32, i32) {
        let t = (now.saturating_sub(self.since) as f64 / GLIDE_MS as f64).min(1.0);
        let t = 1.0 - (1.0 - t).powi(3);
        let lerp =
            |from, to| (f64::from(from) + (f64::from(to) - f64::from(from)) * t).round() as i32;
        (lerp(self.from.0, self.to.0), lerp(self.from.1, self.to.1))
    }

    fn update(
        &mut self,
        row: &Agent,
        cursor: &PersistentCursor,
        point: RestingPoint,
        now: u64,
        reduced: bool,
    ) -> bool {
        let Some(destination_monitor) = monitor(point.position(), MONITOR_DEFAULTTONEAREST) else {
            return false;
        };
        let (destination, destination_area) = place_cursor(point, destination_monitor);
        if self.generation != cursor.generation || reduced {
            self.generation = cursor.generation;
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
        let fade = if reduced {
            FADE_MS
        } else {
            age.saturating_sub(INACTIVE_MS).min(FADE_MS)
        };
        let opacity = if inactive {
            255 - (u64::from(255 - INACTIVE_OPACITY) * fade / FADE_MS) as u8
        } else {
            255
        };
        self.animating = position != self.to || (inactive && fade < FADE_MS);
        let name = cursor
            .display
            .as_ref()
            .map_or_else(|| row.label.as_str(), |display| display.name.as_str());
        let seconds = age / 1_000;
        let elapsed = if seconds < 60 {
            format!("{seconds}s")
        } else {
            format!("{}m", seconds / 60)
        };
        let state = if inactive {
            format!("Inactive · {elapsed}")
        } else {
            format!("{elapsed} ago")
        };
        let Some((bounds, glyph)) = CursorGlyph::layout_on(
            position,
            name,
            state,
            session_fill_rgba(&row.id),
            opacity,
            area,
        ) else {
            return false;
        };
        Hud::update(&mut self.hud, bounds, glyph, CursorGlyph::paint);
        self.hud.is_some()
    }
}

#[derive(PartialEq, Eq)]
struct CursorGlyph {
    tip: (i32, i32),
    label: (i32, i32, i32),
    name_width: i32,
    flip_x: bool,
    flip_y: bool,
    name: String,
    detail: String,
    scale: u32,
    color: [u8; 4],
    opacity: u8,
}

impl CursorGlyph {
    fn layout_on(
        (x, y): (i32, i32),
        name: &str,
        detail: String,
        color: [u8; 4],
        opacity: u8,
        CursorArea {
            bounds: screen,
            scale,
        }: CursorArea,
    ) -> Option<(ActivityRect, Self)> {
        let s = |n| scaled(n, scale);
        let right = screen.x + screen.width as i32;
        let bottom = screen.y + screen.height as i32;
        let flip_x = right - x < s(42);
        let flip_y = bottom - y < s(42);
        let gap = s(23);
        let edge = s(5);
        let detail_width = HudTextWeight::Regular.width(&detail, s(11) as f32).ceil() as i32 + s(1);
        let name_width = (HudTextWeight::Semibold.width(name, s(13) as f32).ceil() as i32 + s(1))
            .clamp(s(11), s(132));
        let padding = s(8) * 2 + s(7);
        let desired = padding + name_width + detail_width;
        let room_right = right - x - gap - edge;
        let room_left = x - screen.x - gap - edge;
        let use_right = room_right >= desired || (room_left < desired && room_right >= room_left);
        let label_w = desired.min(if use_right { room_right } else { room_left });
        let name_width = name_width.min(label_w - padding - detail_width);
        if name_width < s(10) {
            return None;
        }
        let label_x = if use_right {
            x + gap
        } else {
            x - gap - label_w
        };
        let label_h = s(24);
        if screen.height as i32 <= label_h + edge * 2 {
            return None;
        }
        let label_y = if bottom - y >= label_h + s(17) + edge {
            y + s(17)
        } else {
            y - label_h - s(7)
        }
        .clamp(screen.y + edge, bottom - label_h - edge);
        // Keep a fixed surface across movement and label changes on one monitor.
        let width = s(320).min(screen.width as i32);
        let height = s(104).min(screen.height as i32);
        let left = (x - s(48))
            .min(label_x - edge)
            .clamp(screen.x, right - width);
        let top = (y - s(48))
            .min(label_y - edge)
            .clamp(screen.y, bottom - height);
        Some((
            rect(left, top, width, height)?,
            Self {
                tip: (x - left, y - top),
                label: (label_x - left, label_y - top, label_w),
                name_width,
                flip_x,
                flip_y,
                name: name.to_owned(),
                detail,
                scale,
                color,
                opacity,
            },
        ))
    }

    fn paint(pixmap: &mut Pixmap, glyph: &Self) {
        let s = |n| scaled(n, glyph.scale);
        let (x, y, w) = glyph.label;
        let opacity = f32::from(glyph.opacity) / 255.0;
        let [r, g, b, _] = glyph.color;
        // A paler fill keeps the dark text readable as the tag and glyph fade together.
        let tint = 38 + (65.0 * (1.0 - opacity)).round() as u16;
        if let Some(bounds) = Rect::from_xywh(x as f32, y as f32, w as f32, s(24) as f32) {
            paint_hud_tag(
                pixmap,
                bounds,
                glyph.scale as f32 / 100.0,
                [r, g, b].map(|c| ((u16::from(c) * (100 - tint) + 255 * tint) / 100) as u8),
                [r, g, b].map(|c| ((u16::from(c) * 57 + 18 * 43) / 100) as u8),
                opacity,
            );
        }
        let text_x = x + s(8);
        let size = s(13);
        if let Some(bounds) = Rect::from_xywh(
            text_x as f32,
            (y + s(4)) as f32,
            glyph.name_width as f32,
            (size + size / 3) as f32,
        ) {
            HudTextWeight::Semibold.paint(
                pixmap,
                &glyph.name,
                bounds,
                size as f32,
                [14, 18, 30, 250],
            );
        }
        let detail_x = text_x + glyph.name_width + s(7);
        line(
            pixmap,
            &glyph.detail,
            detail_x,
            y + s(6),
            x + w - s(8) - detail_x,
            s(11),
            [35, 40, 57, 245],
        );
        let heading = match (glyph.flip_x, glyph.flip_y) {
            (false, false) => 1.0,
            (true, false) => 3.0,
            (true, true) => 5.0,
            (false, true) => 7.0,
        } * std::f32::consts::FRAC_PI_4;
        let visual = CursorVisualState {
            reduced_motion: ReducedMotion::On,
            ..Default::default()
        };
        paint_compiled_theme_with_tint(
            pixmap,
            &cursor_overlay::embedded_default_theme(),
            &visual,
            glyph.tip.0 as f32,
            glyph.tip.1 as f32,
            heading,
            glyph.scale as f32 / 100.0,
            f32::from(glyph.opacity) / 255.0,
            Some(glyph.color),
        );
    }
}

#[derive(PartialEq, Eq)]
struct PanelAgent {
    name: String,
    purpose: String,
    route: String,
    status: &'static str,
    color: [u8; 4],
    shared: bool,
}

#[derive(PartialEq, Eq)]
struct Panel {
    scale: u32,
    active: Vec<PanelAgent>,
    hidden: usize,
    shared: usize,
    unknown: usize,
    recent: Vec<(String, String)>,
}

impl Panel {
    fn layout<'a>(
        rows: &'a [Agent],
        now: u64,
        mut target_name: impl FnMut(&'a Action) -> Option<String>,
    ) -> Option<(ActivityRect, Self)> {
        let Monitor { work, scale, .. } = monitor((0, 0), MONITOR_DEFAULTTOPRIMARY)?;
        let s = |n| scaled(n, scale);
        let width = s(456).min(work.width as i32 - s(24));
        let height_limit = work.height as i32 - s(24);
        let mut active = rows.iter().filter(|agent| agent.active).collect::<Vec<_>>();
        let shared = active
            .iter()
            .filter(|a| {
                a.action
                    .as_ref()
                    .is_some_and(|action| matches!(action.delivery, Delivery::Shared))
            })
            .count();
        let unknown = active
            .iter()
            .filter(|a| {
                a.action
                    .as_ref()
                    .is_some_and(|action| matches!(action.delivery, Delivery::Unknown))
            })
            .count();
        active.sort_by_key(|&a| {
            (
                !a.action
                    .as_ref()
                    .is_some_and(|action| matches!(action.delivery, Delivery::Shared)),
                a.action.is_none(),
                a.label.as_str(),
                a.id.as_str(),
            )
        });
        let reserve = if rows.iter().any(|a| !a.recent.is_empty()) {
            s(67)
        } else {
            0
        };
        let max_agents = ((height_limit - s(78) - reserve).max(0) / s(AGENT_ROW_HEIGHT)) as usize;
        let hidden = active.len().saturating_sub(max_agents);
        let active = active
            .into_iter()
            .take(max_agents)
            .map(|agent| {
                let (status, route, shared) = agent.action.as_ref().map_or(
                    ("Between actions", String::new(), false),
                    |action| {
                        let location = match action.location {
                            Location::Desktop => target_name(action)
                                .unwrap_or_else(|| "Desktop · target unknown".to_owned()),
                            other => other.label().to_owned(),
                        };
                        (
                            action.kind.label(),
                            format!("{}  ·  {}", action.delivery.label(), location),
                            matches!(action.delivery, Delivery::Shared),
                        )
                    },
                );
                let (status, route) = agent.cursor.as_ref().map_or((status, route.clone()), |c| {
                    let age = now.saturating_sub(c.last_activity_ms);
                    let age_text = format!("{}s since activity", age / 1_000);
                    (
                        if age >= INACTIVE_MS {
                            "Inactive"
                        } else {
                            status
                        },
                        if route.is_empty() || age >= INACTIVE_MS {
                            age_text
                        } else {
                            format!("{route}  ·  {age_text}")
                        },
                    )
                });
                PanelAgent {
                    name: agent.label.clone(),
                    purpose: agent.intent.clone(),
                    route,
                    status,
                    color: session_fill_rgba(&agent.id),
                    shared,
                }
            })
            .collect::<Vec<_>>();
        let active_height =
            s(58) + active.len() as i32 * s(AGENT_ROW_HEIGHT) + if hidden > 0 { s(19) } else { 0 };
        let max_recent = ((height_limit - active_height - s(25)).max(0) / s(21)) as usize;
        let mut recent = rows
            .iter()
            .flat_map(|a| a.recent.iter().map(|entry| (&a.label, entry)))
            .collect::<Vec<_>>();
        recent.sort_by_key(|&(name, entry)| (Reverse(entry.at_ms), name.as_str()));
        let recent = recent
            .into_iter()
            .take(max_recent.min(RECENT_LIMIT))
            .map(|(name, entry)| {
                let shared = if entry.shared { " · Shared input" } else { "" };
                (
                    name.clone(),
                    format!(
                        "{} · {}{}",
                        entry.kind.label(),
                        entry.outcome.label(),
                        shared
                    ),
                )
            })
            .collect::<Vec<_>>();
        let height = active_height
            + if recent.is_empty() {
                0
            } else {
                s(25) + recent.len() as i32 * s(21)
            };
        let bounds = rect(
            work.x + work.width as i32 - width - s(12),
            work.y + work.height as i32 - height - s(12),
            width,
            height,
        )?;
        Some((
            bounds,
            Self {
                scale,
                active,
                hidden,
                shared,
                unknown,
                recent,
            },
        ))
    }

    fn paint(pixmap: &mut Pixmap, panel: &Self) {
        let s = |n| scaled(n, panel.scale);
        let (w, h) = (pixmap.width() as i32, pixmap.height() as i32);
        pixmap.fill(color(FRAME));
        fill(pixmap, 1, 1, w - 2, h - 2, BACKGROUND);
        line(
            pixmap,
            "Computer activity",
            s(14),
            s(8),
            w - s(28),
            s(19),
            TEXT,
        );
        let shared = match panel.shared {
            0 => "No shared input observed".to_owned(),
            1 => "1 agent using shared input".to_owned(),
            n => format!("{n} agents using shared input"),
        };
        let summary = if panel.unknown == 0 {
            shared
        } else {
            format!("{shared}  ·  {} unknown", panel.unknown)
        };
        line(
            pixmap,
            &summary,
            s(14),
            s(35),
            w - s(28),
            s(13),
            if panel.shared > 0 { SHARED } else { MUTED },
        );
        let mut y = s(55);
        let split = (w / 3).max(s(24));
        for a in &panel.active {
            fill(pixmap, s(8), y, w - s(16), s(AGENT_ROW_HEIGHT - 4), ROW);
            fill(pixmap, s(8), y, s(3), s(AGENT_ROW_HEIGHT - 4), a.color);
            line(pixmap, &a.name, s(16), y + s(3), split - s(22), s(14), TEXT);
            line(
                pixmap,
                a.status,
                split,
                y + s(3),
                w - split - s(14),
                s(14),
                if a.shared { SHARED } else { TEXT },
            );
            line(
                pixmap,
                &a.purpose,
                s(16),
                y + s(37),
                w - s(32),
                s(12),
                MUTED,
            );
            line(
                pixmap,
                &a.route,
                split,
                y + s(20),
                w - split - s(14),
                s(12),
                MUTED,
            );
            y += s(AGENT_ROW_HEIGHT);
        }
        if panel.hidden > 0 {
            line(
                pixmap,
                &format!("+{} more active", panel.hidden),
                s(14),
                y,
                w - s(28),
                s(12),
                MUTED,
            );
            y += s(19);
        }
        if !panel.recent.is_empty() {
            fill(pixmap, s(14), y + s(3), w - s(28), 1, FRAME);
            line(pixmap, "Recent", s(14), y + s(8), w - s(28), s(14), TEXT);
            y += s(25);
            for (name, detail) in &panel.recent {
                line(pixmap, name, s(14), y, split - s(20), s(12), MUTED);
                line(pixmap, detail, split, y, w - split - s(14), s(12), TEXT);
                y += s(21);
            }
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
                let (bounds, glyph) = CursorGlyph::layout_on(
                    (x, y),
                    name,
                    "Inactive · 2m".into(),
                    session_fill_rgba(name),
                    INACTIVE_OPACITY,
                    CursorArea {
                        bounds: screen,
                        scale,
                    },
                )
                .unwrap();
                assert!(screen.contains(bounds));
                assert_eq!((bounds.x + glyph.tip.0, bounds.y + glyph.tip.1), (x, y));
                let (tag_x, tag_y, width) = glyph.label;
                let gap = scaled(23, scale);
                assert_eq!(
                    if left {
                        glyph.tip.0 - tag_x - width
                    } else {
                        tag_x - glyph.tip.0
                    },
                    gap,
                );
                assert!(tag_x >= 0 && tag_x + width <= bounds.width as i32);
                assert!(tag_y >= 0 && tag_y + scaled(24, scale) <= bounds.height as i32);
                assert_eq!(tag_y < glyph.tip.1, above);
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
            };
            let (position, area) = place_cursor(point, display);
            assert_eq!(position, expected);
            let (bounds, glyph) = CursorGlyph::layout_on(
                position,
                "Agent",
                "4s ago".into(),
                [90, 160, 223, 255],
                255,
                area,
            )
            .unwrap();
            assert!(region.contains(bounds));
            assert_eq!((bounds.x + glyph.tip.0, bounds.y + glyph.tip.1), expected);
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
                    let (bounds, glyph) = CursorGlyph::layout_on(
                        (x + dx, y + dy),
                        name,
                        detail.into(),
                        session_fill_rgba(name),
                        opacity,
                        CursorArea {
                            bounds: screen,
                            scale,
                        },
                    )
                    .unwrap();
                    let mut surface = Pixmap::new(bounds.width, bounds.height).unwrap();
                    CursorGlyph::paint(&mut surface, &glyph);
                    sheet.draw_pixmap(
                        bounds.x,
                        bounds.y,
                        surface.as_ref(),
                        &PixmapPaint::default(),
                        Transform::identity(),
                        None,
                    );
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
