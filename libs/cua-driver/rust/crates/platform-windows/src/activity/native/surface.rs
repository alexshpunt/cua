// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Aleksandr Shpuntenko

//! The windows that show the list, the cursors and the marks. They are on top,
//! never take the focus and are in no screenshot. Only the list takes clicks.

use crate::activity::message::Rect;
use crate::overlay::layered;
use std::cell::RefCell;
use tiny_skia::Pixmap;
use windows::core::{w, PCWSTR};
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::Graphics::Dwm::DwmFlush;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Input::{
    GetCurrentInputMessageSource, IMO_HARDWARE, IMO_INJECTED, INPUT_MESSAGE_SOURCE,
};
use windows::Win32::UI::WindowsAndMessaging::*;

// Drivers from 0.73 on know these classes, and look through their windows.
pub(super) const PICTURE: PCWSTR = w!("Cua.ProtectedDesktopActivity");
pub(super) const CONTROL: PCWSTR = w!("Cua.ProtectedActivityControl");

/// Only for a test that films the desktop: the windows are in captures, and the
/// list takes the clicks of programs.
const FILMED: bool = cfg!(feature = "recordable-marks");

/// A left button that went down or up on a window of this thread.
#[derive(Clone, Copy)]
pub(super) struct Press {
    pub(super) window: HWND,
    pub(super) local: (i32, i32),
    pub(super) screen: (i32, i32),
    pub(super) down: bool,
}

#[derive(Default)]
pub(super) struct Events {
    pub(super) presses: Vec<Press>,
    /// A monitor came, went or changed its size.
    pub(super) displays_changed: bool,
}

thread_local! {
    static EVENTS: RefCell<Events> = RefCell::default();
}

/// Whether the window belongs to the list, the cursors or the marks of any
/// driver process.
pub(super) fn is_ours(window: HWND) -> bool {
    let mut name = [0; 64];
    let size = unsafe { GetClassNameW(window, &mut name) } as usize;
    let named = |class: PCWSTR| unsafe { class.as_wide() } == &name[..size];
    named(PICTURE) || named(CONTROL)
}

pub(super) fn register() {
    for class in [PICTURE, CONTROL] {
        let class = WNDCLASSEXW {
            cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
            lpfnWndProc: Some(procedure),
            hInstance: unsafe { GetModuleHandleW(None) }.unwrap_or_default().into(),
            lpszClassName: class,
            ..Default::default()
        };
        // It fails when an earlier renderer of this process did it already.
        unsafe { RegisterClassExW(&class) };
    }
}

/// Answer the messages of the windows, and say what a person did with them.
pub(super) fn events() -> Events {
    let mut message = MSG::default();
    while unsafe { PeekMessageW(&mut message, None, 0, 0, PM_REMOVE) }.as_bool() {
        unsafe { DispatchMessageW(&message) };
    }
    EVENTS.take()
}

unsafe extern "system" fn procedure(window: HWND, msg: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    match msg {
        WM_NCHITTEST if is_passive(window) => LRESULT(HTTRANSPARENT as isize),
        WM_MOUSEACTIVATE => LRESULT(MA_NOACTIVATE as isize),
        WM_DISPLAYCHANGE => {
            EVENTS.with_borrow_mut(|events| events.displays_changed = true);
            LRESULT(0)
        }
        // The next picture has the scale of the new monitor.
        WM_DPICHANGED => LRESULT(0),
        WM_LBUTTONDOWN | WM_LBUTTONUP => {
            let mut source = INPUT_MESSAGE_SOURCE::default();
            let known = unsafe { GetCurrentInputMessageSource(&mut source) }.is_ok();
            let person =
                source.originId == IMO_HARDWARE || FILMED && source.originId == IMO_INJECTED;
            if known && person && !is_passive(window) {
                let split = |at: i32| (i32::from(at as i16), i32::from((at >> 16) as i16));
                let press = Press {
                    window,
                    local: split(l.0 as i32),
                    screen: split(unsafe { GetMessagePos() } as i32),
                    down: msg == WM_LBUTTONDOWN,
                };
                EVENTS.with_borrow_mut(|events| events.presses.push(press));
            }
            LRESULT(0)
        }
        _ => unsafe { DefWindowProcW(window, msg, w, l) },
    }
}

fn is_passive(window: HWND) -> bool {
    let style = unsafe { GetWindowLongPtrW(window, GWL_EXSTYLE) } as u32;
    style & WS_EX_TRANSPARENT.0 != 0
}

struct Window(HWND);

impl Drop for Window {
    fn drop(&mut self) {
        let _ = unsafe { DestroyWindow(self.0) };
    }
}

impl Window {
    /// A hidden window that lets clicks through.
    fn create(class: PCWSTR) -> Option<Self> {
        let style = WS_EX_TRANSPARENT | WS_EX_LAYERED | WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW;
        let window = unsafe {
            let instance = GetModuleHandleW(None).ok()?.into();
            let none = PCWSTR::null();
            let made = CreateWindowExW(
                style,
                class,
                none,
                WS_POPUP,
                0,
                0,
                1,
                1,
                None,
                None,
                Some(instance),
                None,
            );
            Self(made.ok()?)
        };
        (FILMED || window.leave_captures()).then_some(window)
    }

    fn leave_captures(&self) -> bool {
        // An old Windows takes the flag and shows a black box in a capture.
        let mut set = 0;
        let known = unsafe {
            SetWindowDisplayAffinity(self.0, WDA_EXCLUDEFROMCAPTURE).is_ok()
                && GetWindowDisplayAffinity(self.0, &mut set).is_ok()
        };
        known && set == WDA_EXCLUDEFROMCAPTURE.0
    }
}

/// A window and what it shows.
pub(super) struct Surface<T> {
    window: Window,
    bounds: Rect,
    pub(super) content: T,
}

impl<T: PartialEq> Surface<T> {
    /// Show `content` in the surface of `slot`. It takes the place of the old
    /// one in one step. A new surface is hidden until `show`.
    pub(super) fn update(
        slot: &mut Option<Self>,
        class: PCWSTR,
        bounds: Rect,
        content: T,
        paint: impl FnOnce(&mut Pixmap, &T),
    ) {
        let size = |of: &Rect| (of.width, of.height);
        if let Some(surface) = slot {
            if surface.content == content && size(&surface.bounds) == size(&bounds) {
                if surface.bounds != bounds {
                    surface.bounds = bounds;
                    let flags = SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE;
                    let window = surface.window.0;
                    let _ = unsafe { SetWindowPos(window, None, bounds.x, bounds.y, 0, 0, flags) };
                }
                return;
            }
        }
        let window = slot.take().map(|surface| surface.window);
        let Some(window) = window.or_else(|| Window::create(class)) else {
            return;
        };
        let Some(mut pixmap) = Pixmap::new(bounds.width, bounds.height) else {
            return;
        };
        paint(&mut pixmap, &content);
        let mut pixels = pixmap.take();
        for pixel in pixels.chunks_exact_mut(4) {
            pixel.swap(0, 2);
        }
        let origin = (bounds.x, bounds.y);
        if layered::paint(window.0, &pixels, size(&bounds), origin).is_ok() {
            *slot = Some(Self {
                window,
                bounds,
                content,
            });
        }
    }
}

impl<T> Surface<T> {
    pub(super) fn bounds(&self) -> Rect {
        self.bounds
    }

    pub(super) fn is(&self, window: HWND) -> bool {
        self.window.0 == window
    }

    pub(super) fn is_new(&self) -> bool {
        !unsafe { IsWindowVisible(self.window.0) }.as_bool()
    }

    /// Bring it in front of all windows.
    pub(super) fn show(&self) {
        let flags = SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE | SWP_NOOWNERZORDER | SWP_SHOWWINDOW;
        let _ = unsafe { SetWindowPos(self.window.0, Some(HWND_TOPMOST), 0, 0, 0, 0, flags) };
    }

    /// Whether the window takes clicks now as `wanted`.
    pub(super) fn take_clicks(&self, wanted: bool) -> bool {
        let window = self.window.0;
        if is_passive(window) != wanted {
            return true;
        }
        let flags = SWP_NOMOVE
            | SWP_NOSIZE
            | SWP_NOZORDER
            | SWP_NOOWNERZORDER
            | SWP_NOACTIVATE
            | SWP_FRAMECHANGED;
        unsafe {
            let style = GetWindowLongPtrW(window, GWL_EXSTYLE) ^ WS_EX_TRANSPARENT.0 as isize;
            SetWindowLongPtrW(window, GWL_EXSTYLE, style);
            let _ = SetWindowPos(window, None, 0, 0, 0, 0, flags);
        }
        is_passive(window) != wanted
    }
}

/// Wait until Windows leaves the new windows out of captures.
pub(super) fn wait_for_captures() -> bool {
    (0..2).all(|_| unsafe { DwmFlush() }.is_ok())
}
