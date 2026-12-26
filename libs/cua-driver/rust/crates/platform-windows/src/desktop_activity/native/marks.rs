// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Aleksandr Shpuntenko

//! Draws the marks of agents: a frame around what an agent reads, a box around
//! what it acts on or examines, a ripple and a label. `scene` is pure layout;
//! `Layer` resolves windows and monitors and keeps one passive surface per part.

use super::super::marks::{self, Placement, TargetWindow};
use super::{color, outline_strips, paint, rect, scaled, Agent, Hud, PrivateDetails};
use crate::activity::native::{exact_window_frame, same_window};
use cua_driver_contract::{
    DesktopActivityMark as Mark, DesktopActivityMarkKind as Kind,
    DesktopActivityMarkResult as Outcome,
};
use cursor_overlay::activity::{paint_hud_tag, ActivityRect, HudTextWeight};
use std::borrow::Cow;
use std::collections::HashMap;
use tiny_skia::{FillRule, Path, PathBuilder, Pixmap, Rect, Stroke, StrokeDash, Transform};
use windows::core::{w, BOOL, PCWSTR};
use windows::Win32::Foundation::{HWND, LPARAM, POINT, RECT};
use windows::Win32::Graphics::Gdi::{ClientToScreen, EnumDisplayMonitors, HDC, HMONITOR};
use windows::Win32::UI::WindowsAndMessaging::*;

const RED: [u8; 4] = [214, 58, 52, 255];
const GRAY: [u8; 4] = [128, 138, 152, 255];
const INK: [u8; 4] = [237, 243, 251, 255];
const SURFACE: [u8; 3] = [20, 27, 39];
/// Opacity of an earlier action and of marks of a covered window.
const DIMMED: u8 = 140;
const RIPPLE_MS: u64 = 300;

#[derive(Clone, Copy)]
pub(super) struct Screen {
    pub(super) bounds: ActivityRect,
    pub(super) work: ActivityRect,
    pub(super) scale: u32,
}

/// One mark with the current state of its window.
pub(super) struct Resolved {
    pub(super) id: u64,
    pub(super) kind: Kind,
    pub(super) result: Option<Outcome>,
    pub(super) faded: bool,
    pub(super) labeled: bool,
    pub(super) text: String,
    pub(super) window_id: Option<u64>,
    pub(super) window_name: Option<String>,
    /// Display that a look without a window reads.
    pub(super) display: Option<ActivityRect>,
    pub(super) placement: Placement,
    /// Name of a window that covers the target.
    pub(super) covered: Option<String>,
    /// Age of the mark when it asks for a ripple.
    pub(super) ripple: Option<u64>,
}

pub(super) struct Subject {
    pub(super) row: String,
    pub(super) name: String,
    pub(super) accent: [u8; 4],
    /// "Agent window outlines" is on, so reads may frame a window or a display.
    pub(super) outline: bool,
    pub(super) marks: Vec<Resolved>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum Icon {
    None,
    Cross,
    Question,
    Check,
    Eye,
}

#[derive(Debug, PartialEq)]
pub(super) enum Item {
    Strip {
        color: [u8; 4],
        alpha: u8,
    },
    Box {
        color: [u8; 4],
        alpha: u8,
        dashed: bool,
        scale: u32,
    },
    Ripple {
        color: [u8; 4],
        radius: i32,
        alpha: u8,
        scale: u32,
    },
    Label {
        name: String,
        text: String,
        icon: Icon,
        edge: [u8; 4],
        alpha: u8,
        scale: u32,
    },
}

/// Row, mark and part: a stable identity for one surface.
pub(super) type Key = (String, u64, u8);
const BOX: u8 = 4;
const LABEL: u8 = 5;
const RIPPLE: u8 = 6;

fn screen_for(area: ActivityRect, screens: &[Screen]) -> Option<Screen> {
    let bounds = screens.iter().map(|s| s.bounds).collect::<Vec<_>>();
    marks::display_of(area, &bounds)
        .map(|index| screens[index])
        .or_else(|| screens.first().copied())
}

fn inflate(r: ActivityRect, by: i32) -> ActivityRect {
    ActivityRect {
        x: r.x - by,
        y: r.y - by,
        width: r.width + 2 * by as u32,
        height: r.height + 2 * by as u32,
    }
}

fn overlaps(a: ActivityRect, b: ActivityRect) -> bool {
    a.x < b.x + b.width as i32
        && b.x < a.x + a.width as i32
        && a.y < b.y + b.height as i32
        && b.y < a.y + a.height as i32
}

/// Beside the target without covering it, inside the screen and clear of labels
/// and panels that are already there: above, below, right, left, then inside.
pub(super) fn place_label(
    target: ActivityRect,
    (width, height): (u32, u32),
    screen: ActivityRect,
    taken: &[ActivityRect],
    gap: i32,
) -> ActivityRect {
    let (w, h) = (width as i32, height as i32);
    let right = screen.x + screen.width as i32;
    let bottom = screen.y + screen.height as i32;
    let clamp_x = |x: i32| x.min(right - w).max(screen.x);
    let at = |x: i32, y: i32| ActivityRect {
        x,
        y,
        width,
        height,
    };
    let fits = |r: ActivityRect| {
        r.x >= screen.x
            && r.y >= screen.y
            && r.x + w <= right
            && r.y + h <= bottom
            && !taken.iter().any(|other| overlaps(r, *other))
    };
    let below = target.y + target.height as i32 + gap;
    for candidate in [
        at(clamp_x(target.x), target.y - h - gap),
        at(clamp_x(target.x), below),
        at(target.x + target.width as i32 + gap, target.y),
        at(target.x - w - gap, target.y),
    ] {
        if fits(candidate) {
            return candidate;
        }
    }
    // Inside the target, stepping down and then up past what is already there.
    let x = clamp_x(target.x + gap);
    let start = (target.y + gap).clamp(screen.y, bottom - h);
    let step = h + gap;
    (0..16)
        .flat_map(|n| [start + n * step, start - n * step])
        .map(|y| at(x, y))
        .find(|candidate| fits(*candidate))
        .unwrap_or_else(|| at(x, start))
}

fn label_size(name: &str, text: &str, icon: Icon, screen: Screen) -> (u32, u32) {
    let s = |n| scaled(n, screen.scale);
    let size = s(12) as f32;
    let words =
        HudTextWeight::Semibold.width(name, size) + HudTextWeight::Regular.width(text, size);
    let icon = if icon == Icon::None { 0 } else { s(17) };
    let width = (words.ceil() as i32 + icon + s(5) + 2 * s(9) + 2)
        .min(s(560))
        .min(screen.bounds.width as i32);
    (width.max(1) as u32, s(23).max(1) as u32)
}

fn status(result: Option<Outcome>, kind: Kind, accent: [u8; 4]) -> ([u8; 4], Icon) {
    match result {
        Some(Outcome::Refused | Outcome::NotMet) => (RED, Icon::Cross),
        Some(Outcome::Unknown) => (GRAY, Icon::Question),
        Some(Outcome::Verified) => (accent, Icon::Check),
        _ if kind == Kind::Look => (accent, Icon::Eye),
        _ => (accent, Icon::None),
    }
}

/// Lay out every part of the given marks. `taken` holds panels that labels avoid.
pub(super) fn scene(
    subjects: &[Subject],
    screens: &[Screen],
    mut taken: Vec<ActivityRect>,
    reduced: bool,
) -> Vec<(Key, ActivityRect, Item)> {
    let mut out = Vec::new();
    // Agents that frame the same window or display draw one frame inside the other.
    let mut framed: Vec<(ActivityRect, &str)> = Vec::new();
    for subject in subjects {
        for mark in &subject.marks {
            let key = |part| (subject.row.clone(), mark.id, part);
            let alpha = if mark.faded || mark.covered.is_some() {
                DIMMED
            } else {
                255
            };
            let (tone, icon) = status(mark.result, mark.kind, subject.accent);
            let mut text = mark.text.clone();
            if let Some(cover) = &mark.covered {
                text = format!("{text}, behind {cover}");
            }
            let Placement::Visible {
                window,
                element,
                point,
            } = &mark.placement
            else {
                // Minimized: only a label at the bottom of the screen.
                if !mark.labeled {
                    continue;
                }
                let Some(screen) = screens.first().copied() else {
                    continue;
                };
                if let Some(name) = &mark.window_name {
                    text = format!("{text} in {name}");
                }
                text.push_str(" (minimized)");
                let size = label_size(&subject.name, &text, icon, screen);
                let bottom = ActivityRect {
                    x: screen.work.x + scaled(12, screen.scale),
                    y: screen.work.y + screen.work.height as i32 - scaled(4, screen.scale),
                    width: 1,
                    height: 1,
                };
                let bounds =
                    place_label(bottom, size, screen.work, &taken, scaled(6, screen.scale));
                taken.push(bounds);
                out.push((
                    key(LABEL),
                    bounds,
                    Item::Label {
                        name: subject.name.clone(),
                        text,
                        icon,
                        edge: tone,
                        alpha: 255,
                        scale: screen.scale,
                    },
                ));
                continue;
            };
            let window = window.or(mark.display);
            let at_point = point.map(|(x, y)| ActivityRect {
                x,
                y,
                width: 1,
                height: 1,
            });
            let Some(anchor) = element.or(at_point).or(window) else {
                continue;
            };
            let Some(screen) = screen_for(anchor, screens) else {
                continue;
            };
            let s = |n| scaled(n, screen.scale);
            let frames = mark.kind != Kind::Act || (element.is_none() && point.is_none());
            let framed_window = window.filter(|_| frames && subject.outline && !mark.faded);
            if let Some(frame) = framed_window {
                // A read of a display frames the screen that holds most of it.
                let frame = if mark.window_id.is_none() {
                    screen_for(frame, screens).map_or(frame, |screen| screen.bounds)
                } else {
                    frame
                };
                let index = framed
                    .iter()
                    .filter(|(other, row)| *other == frame && *row != subject.row)
                    .count() as i32;
                framed.push((frame, &subject.row));
                for (part, strip) in outline_strips(frame, index).into_iter().enumerate() {
                    if let Some(bounds) = strip {
                        out.push((key(part as u8), bounds, Item::Strip { color: tone, alpha }));
                    }
                }
            }
            if let Some(element) = element {
                out.push((
                    key(BOX),
                    inflate(*element, s(3)),
                    Item::Box {
                        color: tone,
                        alpha,
                        dashed: mark.kind != Kind::Act,
                        scale: screen.scale,
                    },
                ));
            }
            let target = element.map(|r| inflate(r, s(3))).or(at_point);
            let center = point
                .or_else(|| element.map(|r| (r.x + r.width as i32 / 2, r.y + r.height as i32 / 2)));
            if let (Some(age), Some((x, y))) = (mark.ripple, center) {
                if age < RIPPLE_MS {
                    let (radius, fade) = if reduced {
                        (s(14), 255)
                    } else {
                        let t = age as f32 / RIPPLE_MS as f32;
                        (
                            s(6) + (s(12) as f32 * t) as i32,
                            (255.0 * (1.0 - t * 0.7)) as u8,
                        )
                    };
                    let reach = s(20);
                    out.push((
                        key(RIPPLE),
                        ActivityRect {
                            x: x - reach,
                            y: y - reach,
                            width: 2 * reach as u32,
                            height: 2 * reach as u32,
                        },
                        Item::Ripple {
                            color: tone,
                            radius,
                            alpha: fade,
                            scale: screen.scale,
                        },
                    ));
                }
            }
            if mark.labeled {
                let size = label_size(&subject.name, &text, icon, screen);
                // A frame-only mark labels the top-left corner of its frame.
                let target = target.unwrap_or(ActivityRect {
                    height: 1,
                    width: 1,
                    x: anchor.x + s(6),
                    y: anchor.y + s(34),
                });
                let bounds = place_label(target, size, screen.bounds, &taken, s(4));
                taken.push(bounds);
                out.push((
                    key(LABEL),
                    bounds,
                    Item::Label {
                        name: subject.name.clone(),
                        text,
                        icon,
                        edge: tone,
                        alpha,
                        scale: screen.scale,
                    },
                ));
            }
        }
    }
    out
}

fn rounded(x: f32, y: f32, w: f32, h: f32, r: f32) -> Option<Path> {
    let r = r.min(w / 2.0).min(h / 2.0);
    let mut path = PathBuilder::new();
    path.move_to(x + r, y);
    path.line_to(x + w - r, y);
    path.quad_to(x + w, y, x + w, y + r);
    path.line_to(x + w, y + h - r);
    path.quad_to(x + w, y + h, x + w - r, y + h);
    path.line_to(x + r, y + h);
    path.quad_to(x, y + h, x, y + h - r);
    path.line_to(x, y + r);
    path.quad_to(x, y, x + r, y);
    path.close();
    path.finish()
}

fn stroke(pixmap: &mut Pixmap, path: &Path, rgba: [u8; 4], width: f32, dash: Option<f32>) {
    let stroke = Stroke {
        width,
        dash: dash.and_then(|unit| StrokeDash::new(vec![unit * 3.0, unit * 2.0], 0.0)),
        ..Stroke::default()
    };
    pixmap.stroke_path(path, &paint(rgba), &stroke, Transform::identity(), None);
}

fn dim(pixmap: &mut Pixmap, alpha: u8) {
    if alpha < 255 {
        for byte in pixmap.data_mut() {
            *byte = (u16::from(*byte) * u16::from(alpha) / 255) as u8;
        }
    }
}

fn icon_path(icon: Icon, x: f32, y: f32, size: f32) -> Option<Path> {
    let mut path = PathBuilder::new();
    let at = |a: f32, b: f32| (x + a * size, y + b * size);
    let mut segment = |from: (f32, f32), to: &[(f32, f32)]| {
        path.move_to(from.0, from.1);
        for point in to {
            path.line_to(point.0, point.1);
        }
    };
    match icon {
        Icon::None | Icon::Question => return None,
        Icon::Cross => {
            segment(at(0.15, 0.15), &[at(0.85, 0.85)]);
            segment(at(0.85, 0.15), &[at(0.15, 0.85)]);
        }
        Icon::Check => segment(at(0.1, 0.55), &[at(0.4, 0.85), at(0.9, 0.2)]),
        Icon::Eye => {
            path.move_to(at(0.0, 0.5).0, at(0.0, 0.5).1);
            path.quad_to(
                at(0.5, -0.05).0,
                at(0.5, -0.05).1,
                at(1.0, 0.5).0,
                at(1.0, 0.5).1,
            );
            path.quad_to(
                at(0.5, 1.05).0,
                at(0.5, 1.05).1,
                at(0.0, 0.5).0,
                at(0.0, 0.5).1,
            );
            path.push_circle(at(0.5, 0.5).0, at(0.5, 0.5).1, size * 0.14);
        }
    }
    path.finish()
}

pub(super) fn paint_item(pixmap: &mut Pixmap, item: &Item) {
    let (w, h) = (pixmap.width() as f32, pixmap.height() as f32);
    match item {
        Item::Strip { color: rgba, alpha } => {
            pixmap.fill(color(*rgba));
            dim(pixmap, *alpha);
        }
        Item::Box {
            color: rgba,
            alpha,
            dashed,
            scale,
        } => {
            let unit = scaled(100, *scale) as f32 / 100.0;
            let width = 2.0 * unit;
            let Some(path) = rounded(width / 2.0, width / 2.0, w - width, h - width, 5.0 * unit)
            else {
                return;
            };
            if !dashed {
                let [r, g, b, _] = *rgba;
                pixmap.fill_path(
                    &path,
                    &paint([r, g, b, 33]),
                    FillRule::Winding,
                    Transform::identity(),
                    None,
                );
            }
            stroke(pixmap, &path, *rgba, width, dashed.then_some(2.0 * unit));
            dim(pixmap, *alpha);
        }
        Item::Ripple {
            color: rgba,
            radius,
            alpha,
            scale,
        } => {
            if let Some(path) = PathBuilder::from_circle(w / 2.0, h / 2.0, *radius as f32) {
                stroke(pixmap, &path, *rgba, scaled(2, *scale) as f32, None);
            }
            dim(pixmap, *alpha);
        }
        Item::Label {
            name,
            text,
            icon,
            edge,
            alpha,
            scale,
        } => {
            let s = |n| scaled(n, *scale) as f32;
            let Some(bounds) = Rect::from_xywh(0.0, 0.0, w, h) else {
                return;
            };
            let [r, g, b, _] = *edge;
            paint_hud_tag(pixmap, bounds, *scale as f32 / 100.0, SURFACE, [r, g, b]);
            let mut x = s(9);
            let size = s(12);
            let top = (h - size - size / 3.0) / 2.0;
            if *icon != Icon::None {
                let side = s(11);
                if let Some(path) = icon_path(*icon, x, (h - side) / 2.0, side) {
                    stroke(pixmap, &path, *edge, s(2), None);
                } else if let Some(cell) = Rect::from_xywh(x + s(2), top, side, size + size / 3.0) {
                    HudTextWeight::Semibold.paint(pixmap, "?", cell, size, INK);
                }
                x += s(17);
            }
            let name_width = HudTextWeight::Semibold.width(name, size).ceil() + 1.0;
            let right = w - s(8);
            if let Some(cell) =
                Rect::from_xywh(x, top, name_width.min(right - x), size + size / 3.0)
            {
                HudTextWeight::Semibold.paint(pixmap, name, cell, size, INK);
            }
            x += name_width + s(5);
            if let Some(cell) = Rect::from_xywh(x, top, right - x, size + size / 3.0) {
                HudTextWeight::Regular.paint(pixmap, text, cell, size, INK);
            }
            dim(pixmap, *alpha);
        }
    }
}

fn screens() -> Vec<Screen> {
    unsafe extern "system" fn collect(
        handle: HMONITOR,
        _: HDC,
        _: *mut RECT,
        data: LPARAM,
    ) -> windows::core::BOOL {
        let list = unsafe { &mut *(data.0 as *mut Vec<Screen>) };
        if let Some(info) = super::monitor_info(handle) {
            list.push(Screen {
                bounds: info.screen,
                work: info.work,
                scale: info.scale,
            });
        }
        windows::core::BOOL(1)
    }
    let mut list: Vec<Screen> = Vec::new();
    let _ = unsafe {
        EnumDisplayMonitors(
            None,
            None,
            Some(collect),
            LPARAM(&mut list as *mut Vec<Screen> as isize),
        )
    };
    // The primary display, at the origin, holds minimized labels.
    list.sort_by_key(|screen| (screen.bounds.x, screen.bounds.y) != (0, 0));
    list
}

fn native_rect(r: RECT) -> Option<ActivityRect> {
    rect(r.left, r.top, r.right - r.left, r.bottom - r.top)
}

/// Resolve the window of a mark as it is now.
pub(super) fn target_window(window: Option<&super::Window>) -> TargetWindow {
    let Some(window) = window else {
        return TargetWindow::None;
    };
    let hwnd = HWND(window.window_id as *mut _);
    if let Some(frame) = exact_window_frame(window.window_id, window.pid, &window.identity) {
        let mut outer = RECT::default();
        let outer = unsafe { GetWindowRect(hwnd, &mut outer) }
            .ok()
            .and_then(|()| native_rect(outer))
            .unwrap_or(frame);
        TargetWindow::Shown { frame, outer }
    } else if same_window(window.window_id, window.pid, &window.identity)
        && unsafe { IsIconic(hwnd) }.as_bool()
    {
        TargetWindow::Minimized
    } else {
        TargetWindow::Gone
    }
}

/// The window of a mark, and the mark placed on the desktop if it measures from a web page.
pub(super) fn located(mark: &Mark) -> (Cow<'_, Mark>, TargetWindow) {
    let window = target_window(mark.window.as_ref());
    let mark = match (&window, &mark.window) {
        (TargetWindow::Shown { frame, .. }, Some(target)) if mark.viewport => Cow::Owned(
            marks::from_viewport(mark, web_area(target.window_id), *frame),
        ),
        _ => Cow::Borrowed(mark),
    };
    (mark, window)
}

/// The page area of a Chromium window: the one visible render widget, which spans
/// the web contents. Several of them, such as a docked side panel, leave it unknown.
fn web_area(window_id: u64) -> Option<ActivityRect> {
    unsafe extern "system" fn collect(hwnd: HWND, found: LPARAM) -> BOOL {
        let mut name = [0; 64];
        let size = unsafe { GetClassNameW(hwnd, &mut name) } as usize;
        if unsafe { w!("Chrome_RenderWidgetHostHWND").as_wide() } == &name[..size]
            && unsafe { IsWindowVisible(hwnd) }.as_bool()
        {
            unsafe { &mut *(found.0 as *mut Vec<HWND>) }.push(hwnd);
        }
        true.into()
    }
    let mut found: Vec<HWND> = Vec::new();
    let _ = unsafe {
        EnumChildWindows(
            Some(HWND(window_id as *mut _)),
            Some(collect),
            LPARAM(&mut found as *mut Vec<HWND> as isize),
        )
    };
    let [page] = found[..] else {
        return None;
    };
    let mut client = RECT::default();
    unsafe { GetClientRect(page, &mut client) }.ok()?;
    let mut origin = POINT::default();
    unsafe { ClientToScreen(page, &mut origin) }.ok().ok()?;
    let width = u32::try_from(client.right - client.left).ok()?;
    let height = u32::try_from(client.bottom - client.top).ok()?;
    (width > 0 && height > 0).then_some(ActivityRect {
        x: origin.x,
        y: origin.y,
        width,
        height,
    })
}

const HUD_CLASSES: [PCWSTR; 2] = [
    w!("Cua.ProtectedDesktopActivity"),
    w!("Cua.ProtectedActivityControl"),
];

fn is_hud(hwnd: HWND) -> bool {
    let mut name = [0; 64];
    let size = unsafe { GetClassNameW(hwnd, &mut name) } as usize;
    HUD_CLASSES
        .iter()
        .any(|class| unsafe { class.as_wide() } == &name[..size])
}

fn short_title(hwnd: HWND) -> String {
    let mut title = [0; 128];
    let size = unsafe { GetWindowTextW(hwnd, &mut title) }.max(0) as usize;
    let title = String::from_utf16_lossy(&title[..size]);
    let mut short = title.chars().take(40).collect::<String>();
    if short.trim().is_empty() {
        return "another window".into();
    }
    if short.len() < title.len() {
        short.push('…');
    }
    short
}

/// Panels of other driver processes on this desktop, such as an older driver's
/// list, that labels keep clear of.
fn other_huds() -> Vec<ActivityRect> {
    let mut found = Vec::new();
    for class in HUD_CLASSES {
        let mut after = None;
        for _ in 0..64 {
            let Ok(hwnd) = (unsafe { FindWindowExW(None, after, class, None) }) else {
                break;
            };
            after = Some(hwnd);
            let mut pid = 0;
            unsafe { GetWindowThreadProcessId(hwnd, Some(&mut pid)) };
            let mut bounds = RECT::default();
            // Outline strips are thin and no obstacle to reading.
            if pid != std::process::id()
                && unsafe { IsWindowVisible(hwnd) }.as_bool()
                && unsafe { GetWindowRect(hwnd, &mut bounds) }.is_ok()
                && bounds.right - bounds.left > 16
                && bounds.bottom - bounds.top > 16
            {
                found.extend(native_rect(bounds));
            }
        }
    }
    found
}

/// The name of a window above the target that covers a point of it. Windows of
/// the same process, such as its menus, and click-through overlays do not count.
fn covering(window: &super::Window, (x, y): (i32, i32)) -> Option<String> {
    let mut above = HWND(window.window_id as *mut _);
    for _ in 0..512 {
        above = unsafe { GetWindow(above, GW_HWNDPREV) }.ok()?;
        let mut pid = 0;
        unsafe { GetWindowThreadProcessId(above, Some(&mut pid)) };
        let passive = unsafe { GetWindowLongPtrW(above, GWL_EXSTYLE) } as u32;
        if pid == window.pid
            || pid == std::process::id()
            || passive & WS_EX_TRANSPARENT.0 != 0
            || !unsafe { IsWindowVisible(above) }.as_bool()
            || unsafe { IsIconic(above) }.as_bool()
            || crate::uia::windows_enum::window_is_cloaked(above)
            || is_hud(above)
        {
            continue;
        }
        let mut bounds = RECT::default();
        if unsafe { GetWindowRect(above, &mut bounds) }.is_ok()
            && x >= bounds.left
            && x < bounds.right
            && y >= bounds.top
            && y < bounds.bottom
        {
            return Some(short_title(above));
        }
    }
    None
}

/// The marks of one row, resolved against the desktop.
pub(super) fn subject(
    row: &Agent,
    name: String,
    accent: [u8; 4],
    private: &PrivateDetails,
    seen: &mut HashMap<(String, u64), u64>,
    now: u64,
) -> Subject {
    let entries = marks::from_first_draw(&private.marks, &row.id, seen, now);
    // With cursors and outlines both off, the steps stay in the list only.
    let marks = marks::view(&entries, now)
        .into_iter()
        .filter(|_| row.point || row.outline)
        .filter_map(|shown| {
            let entry = shown.entry;
            let (located, window) = located(&entry.mark);
            let mark = located.as_ref();
            let placement = marks::place(mark, window)?;
            let covered = match (&placement, &mark.window) {
                (
                    Placement::Visible {
                        window: Some(frame),
                        element,
                        point,
                    },
                    Some(window),
                ) => {
                    let area = element.unwrap_or(*frame);
                    let center = point.unwrap_or((
                        area.x + area.width as i32 / 2,
                        area.y + area.height as i32 / 2,
                    ));
                    covering(window, center)
                }
                _ => None,
            };
            Some(Resolved {
                id: entry.id,
                kind: mark.kind,
                result: entry.result,
                faded: shown.faded,
                labeled: shown.labeled,
                text: entry.label().to_owned(),
                window_id: mark.window.as_ref().map(|w| w.window_id),
                window_name: mark.window_name.clone(),
                display: mark.display.map(|d| ActivityRect {
                    x: d.x,
                    y: d.y,
                    width: d.width,
                    height: d.height,
                }),
                placement,
                covered,
                ripple: (mark.ripple && entry.result != Some(Outcome::Refused))
                    .then(|| now.saturating_sub(entry.start)),
            })
        })
        .collect();
    Subject {
        row: row.id.clone(),
        name,
        accent,
        outline: row.outline,
        marks,
    }
}

#[derive(Default)]
pub(super) struct Layer {
    parts: HashMap<Key, Hud<Item>>,
    /// Back to front, as last laid out.
    order: Vec<Key>,
    /// A moving ripple needs the fast frame rate.
    pub(super) animating: bool,
    /// When each mark of a row was first drawn.
    pub(super) seen: HashMap<(String, u64), u64>,
}

impl Layer {
    pub(super) fn render(
        &mut self,
        subjects: &[Subject],
        panel: Option<ActivityRect>,
        reduced: bool,
    ) {
        self.animating = subjects
            .iter()
            .flat_map(|s| &s.marks)
            .any(|mark| !reduced && mark.ripple.is_some_and(|age| age < RIPPLE_MS));
        if subjects.iter().all(|subject| subject.marks.is_empty()) {
            self.clear();
            return;
        }
        let taken = panel.into_iter().chain(other_huds()).collect();
        let parts = scene(subjects, &screens(), taken, reduced);
        self.order = parts.iter().map(|(key, _, _)| key.clone()).collect();
        self.parts.retain(|key, _| self.order.contains(key));
        for (key, bounds, item) in parts {
            let mut slot = self.parts.remove(&key);
            Hud::update(&mut slot, bounds, item, paint_item);
            if let Some(hud) = slot {
                self.parts.insert(key, hud);
            }
        }
    }

    pub(super) fn clear(&mut self) {
        self.parts.clear();
        self.order.clear();
    }

    pub(super) fn pending(&self) -> bool {
        self.parts.values().any(Hud::pending)
    }

    pub(super) fn show(&self) {
        // Frames and boxes first, so that no frame crosses a label.
        for labels in [false, true] {
            for key in &self.order {
                if (key.2 == LABEL) == labels {
                    if let Some(hud) = self.parts.get(key) {
                        hud.show(None);
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn screen(x: i32, scale: u32) -> Screen {
        let bounds = ActivityRect {
            x,
            y: 0,
            width: 1920,
            height: 1080,
        };
        Screen {
            bounds,
            work: ActivityRect {
                height: 1040,
                ..bounds
            },
            scale,
        }
    }

    fn resolved(id: u64, kind: Kind, placement: Placement) -> Resolved {
        Resolved {
            id,
            kind,
            result: None,
            faded: false,
            labeled: true,
            text: "Click \"Save\"".into(),
            window_id: Some(7),
            window_name: Some("Notepad".into()),
            display: None,
            placement,
            covered: None,
            ripple: Some(0),
        }
    }

    fn at(window: ActivityRect, element: Option<(i32, i32)>) -> Placement {
        Placement::Visible {
            window: Some(window),
            element: element.map(|(x, y)| ActivityRect {
                x,
                y,
                width: 120,
                height: 34,
            }),
            point: None,
        }
    }

    fn subject(row: &str, marks: Vec<Resolved>) -> Subject {
        Subject {
            row: row.into(),
            name: row.into(),
            accent: [37, 99, 235, 255],
            outline: true,
            marks,
        }
    }

    fn labels(parts: &[(Key, ActivityRect, Item)]) -> Vec<ActivityRect> {
        parts
            .iter()
            .filter(|(key, _, _)| key.2 == LABEL)
            .map(|(_, bounds, _)| *bounds)
            .collect()
    }

    fn inside(outer: ActivityRect, inner: ActivityRect) -> bool {
        inner.x >= outer.x
            && inner.y >= outer.y
            && inner.x + inner.width as i32 <= outer.x + outer.width as i32
            && inner.y + inner.height as i32 <= outer.y + outer.height as i32
    }

    /// Two monitors of different scales, two agents at one element of one window,
    /// and a read of the other display.
    fn two_monitors() -> (Vec<Screen>, Vec<Subject>) {
        let screens = vec![screen(0, 150), screen(1920, 100)];
        let window = ActivityRect {
            x: 2100,
            y: 100,
            width: 900,
            height: 600,
        };
        let mut read = resolved(
            2,
            Kind::Look,
            Placement::Visible {
                window: None,
                element: None,
                point: None,
            },
        );
        read.window_id = None;
        read.window_name = None;
        read.display = Some(screens[0].bounds);
        read.text = "Reads display 1".into();
        read.ripple = None;
        let mut refused = resolved(1, Kind::Act, at(window, Some((2300, 300))));
        refused.result = Some(Outcome::Refused);
        refused.text = "Refused: \"Save\" is disabled".into();
        let subjects = vec![
            subject(
                "Ada",
                vec![resolved(1, Kind::Act, at(window, Some((2300, 300))))],
            ),
            subject("Bo", vec![refused, read]),
        ];
        (screens, subjects)
    }

    #[test]
    fn labels_stay_on_their_monitor_and_apart_at_both_scales() {
        let (screens, subjects) = two_monitors();
        let parts = scene(&subjects, &screens, Vec::new(), false);
        let labels = labels(&parts);
        assert_eq!(labels.len(), 3);
        assert!(inside(screens[1].bounds, labels[0]) && inside(screens[1].bounds, labels[1]));
        assert!(inside(screens[0].bounds, labels[2]));
        assert!(!overlaps(labels[0], labels[1]));
        // The read frames the whole first display and nothing on the second.
        let strips = parts
            .iter()
            .filter(|(key, _, _)| key.0 == "Bo" && key.1 == 2 && key.2 < BOX)
            .collect::<Vec<_>>();
        assert_eq!(strips.len(), 4);
        assert!(strips
            .iter()
            .all(|(_, bounds, _)| inside(screens[0].bounds, *bounds)));
    }

    #[test]
    fn an_unknown_result_shows_a_gray_box() {
        let window = screen(0, 100).bounds;
        let mut mark = resolved(1, Kind::Act, at(window, Some((300, 300))));
        mark.result = Some(Outcome::Unknown);
        let parts = scene(
            &[subject("Ada", vec![mark])],
            &[screen(0, 100)],
            Vec::new(),
            false,
        );
        assert!(parts.iter().any(|(_, _, item)| matches!(item,
            Item::Box { color, .. } if *color == GRAY)));
    }

    #[test]
    fn reduced_motion_keeps_one_static_ring() {
        let window = screen(0, 100).bounds;
        let ring = |age, reduced| {
            let mut mark = resolved(1, Kind::Act, at(window, Some((300, 300))));
            mark.ripple = Some(age);
            scene(
                &[subject("Ada", vec![mark])],
                &[screen(0, 100)],
                Vec::new(),
                reduced,
            )
            .into_iter()
            .find(|(key, _, _)| key.2 == RIPPLE)
            .map(|(_, bounds, item)| (bounds, item))
        };
        assert_eq!(ring(0, true), ring(200, true));
        assert_ne!(ring(0, false), ring(200, false));
        assert_eq!(ring(RIPPLE_MS, false), None);
    }

    #[test]
    fn marks_of_a_covered_window_are_faded_and_name_the_cover() {
        let window = screen(0, 100).bounds;
        let mut mark = resolved(1, Kind::Act, at(window, Some((300, 300))));
        mark.covered = Some("Calculator".into());
        let parts = scene(
            &[subject("Ada", vec![mark])],
            &[screen(0, 100)],
            Vec::new(),
            false,
        );
        assert!(parts.iter().any(|(_, _, item)| matches!(item,
            Item::Label { text, alpha, .. } if text.ends_with("behind Calculator") && *alpha == DIMMED)));
    }

    /// Set CUA_MARK_IMAGES to a folder to keep one picture per scale.
    #[test]
    fn renders_marks_at_100_and_150_percent() {
        for scale in [100, 150] {
            let screen = Screen {
                bounds: ActivityRect {
                    x: 0,
                    y: 0,
                    width: 960,
                    height: 640,
                },
                work: ActivityRect {
                    x: 0,
                    y: 0,
                    width: 960,
                    height: 600,
                },
                scale,
            };
            let window = ActivityRect {
                x: 40,
                y: 60,
                width: 840,
                height: 480,
            };
            let mut results = Vec::new();
            for (id, (kind, result, text)) in [
                (Kind::Act, None, "Click \"Save\""),
                (
                    Kind::Act,
                    Some(Outcome::Refused),
                    "Refused: \"Print\" is disabled",
                ),
                (
                    Kind::Act,
                    Some(Outcome::Unknown),
                    "Click \"Send\": result unknown",
                ),
                (
                    Kind::Wait,
                    Some(Outcome::Verified),
                    "Verified: \"Saved\" is visible",
                ),
                (Kind::Look, None, "Looks at \"Total\""),
            ]
            .into_iter()
            .enumerate()
            {
                let mut mark = resolved(
                    id as u64 + 1,
                    kind,
                    at(window, Some((90, 130 + 85 * id as i32))),
                );
                mark.result = result;
                mark.text = text.into();
                mark.ripple = (id == 0).then_some(100);
                results.push(mark);
            }
            let parts = scene(&[subject("Ada", results)], &[screen], Vec::new(), false);
            let mut canvas = Pixmap::new(960, 640).unwrap();
            canvas.fill(tiny_skia::Color::from_rgba8(242, 243, 245, 255));
            for (_, bounds, item) in &parts {
                assert!(inside(screen.bounds, *bounds), "{bounds:?} at {scale}%");
                let mut surface = Pixmap::new(bounds.width, bounds.height).unwrap();
                paint_item(&mut surface, item);
                assert!(surface.data().iter().any(|byte| *byte != 0));
                canvas.draw_pixmap(
                    bounds.x,
                    bounds.y,
                    surface.as_ref(),
                    &tiny_skia::PixmapPaint::default(),
                    Transform::identity(),
                    None,
                );
            }
            if let Some(folder) = std::env::var_os("CUA_MARK_IMAGES") {
                let (width, height) = (canvas.width(), canvas.height());
                image::RgbaImage::from_raw(width, height, canvas.data().to_vec())
                    .unwrap()
                    .save(std::path::Path::new(&folder).join(format!("marks-{scale}.png")))
                    .unwrap();
            }
        }
    }
}
