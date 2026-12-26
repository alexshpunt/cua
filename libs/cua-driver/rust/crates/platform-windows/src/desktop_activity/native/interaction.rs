// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Aleksandr Shpuntenko

//! Owner-thread hit regions and the renderer side of native input suppression.

use super::super::hit_gate::{self, GATE, REQUEST};
use crate::activity::native::register_hud_class;
use std::cell::RefCell;
use std::fs::File;
use windows::core::{w, PCWSTR};
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, WPARAM};
use windows::Win32::UI::Input::KeyboardAndMouse::{GetAsyncKeyState, VK_LBUTTON};
use windows::Win32::UI::Input::{
    GetCurrentInputMessageSource, IMO_HARDWARE, IMO_INJECTED, INPUT_MESSAGE_SOURCE,
};
use windows::Win32::UI::WindowsAndMessaging::*;

pub(super) const CLASS: PCWSTR = w!("Cua.ProtectedActivityControl");
const CLASS_NAME: &str = "Cua.ProtectedActivityControl";

pub(crate) fn is_control(hwnd: HWND) -> bool {
    let mut name = [0; 64];
    let size = unsafe { GetClassNameW(hwnd, &mut name) } as usize;
    size == CLASS_NAME.len() && name[..size].iter().copied().eq(CLASS_NAME.encode_utf16())
}

#[derive(Clone, Copy)]
pub(super) struct Press {
    pub hwnd: HWND,
    pub local: (i32, i32),
    pub screen: (i32, i32),
    pub down: bool,
}

#[derive(Default)]
pub(super) struct Events {
    pub presses: Vec<Press>,
    pub topology_changed: bool,
}

thread_local! {
    static EVENTS: RefCell<Events> = RefCell::new(Events::default());
}

pub(super) fn register() {
    register_hud_class(CLASS, procedure);
}

pub(super) fn poll() -> Events {
    unsafe {
        let mut message = MSG::default();
        while PeekMessageW(&mut message, None, 0, 0, PM_REMOVE).as_bool() {
            let _ = TranslateMessage(&message);
            DispatchMessageW(&message);
        }
    }
    EVENTS.with(|slot| std::mem::take(&mut *slot.borrow_mut()))
}

pub(super) fn pointer() -> Option<(i32, i32)> {
    let mut p = POINT::default();
    unsafe { GetCursorPos(&mut p) }.ok()?;
    Some((p.x, p.y))
}

pub(super) fn hovered(hwnd: HWND, (x, y): (i32, i32)) -> bool {
    unsafe { WindowFromPoint(POINT { x, y }) == hwnd }
}

pub(super) fn button_down() -> bool {
    unsafe { GetAsyncKeyState(i32::from(VK_LBUTTON.0)) < 0 }
}

unsafe extern "system" fn procedure(hwnd: HWND, msg: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    match msg {
        // WS_EX_TRANSPARENT is what makes this hit-through across threads.
        WM_NCHITTEST if passive(hwnd) => LRESULT(HTTRANSPARENT as isize),
        WM_MOUSEACTIVATE => LRESULT(MA_NOACTIVATE as isize),
        WM_DISPLAYCHANGE => {
            EVENTS.with(|slot| slot.borrow_mut().topology_changed = true);
            LRESULT(0)
        }
        // A drag crossing onto another DPI is not a topology change. Layout uses
        // the destination monitor's current scale rather than the suggested rect.
        WM_DPICHANGED => LRESULT(0),
        WM_LBUTTONDOWN | WM_LBUTTONUP => {
            let mut source = INPUT_MESSAGE_SOURCE::default();
            if !passive(hwnd)
                && unsafe { GetCurrentInputMessageSource(&mut source) }.is_ok()
                // A test build also takes injected clicks, so a live run can open the list.
                && (source.originId == IMO_HARDWARE
                    || cfg!(feature = "recordable-marks") && source.originId == IMO_INJECTED)
            {
                let local = (l.0 as i16 as i32, (l.0 >> 16) as i16 as i32);
                let p = unsafe { GetMessagePos() };
                let screen = (p as i16 as i32, (p >> 16) as i16 as i32);
                EVENTS.with(|slot| {
                    let mut events = slot.borrow_mut();
                    if events.presses.len() < 64 {
                        events.presses.push(Press {
                            hwnd,
                            local,
                            screen,
                            down: msg == WM_LBUTTONDOWN,
                        });
                    }
                });
            }
            LRESULT(0)
        }
        _ => unsafe { DefWindowProcW(hwnd, msg, w, l) },
    }
}

fn passive(hwnd: HWND) -> bool {
    unsafe { GetWindowLongPtrW(hwnd, GWL_EXSTYLE) as u32 & WS_EX_TRANSPARENT.0 != 0 }
}

pub(super) fn set_input(hwnd: HWND, enabled: bool) -> bool {
    if passive(hwnd) != enabled {
        return true;
    }
    unsafe {
        let old = GetWindowLongPtrW(hwnd, GWL_EXSTYLE);
        let transparent = WS_EX_TRANSPARENT.0 as isize;
        let next = if enabled {
            old & !transparent
        } else {
            old | transparent
        };
        SetWindowLongPtrW(hwnd, GWL_EXSTYLE, next);
        let changed = SetWindowPos(
            hwnd,
            None,
            0,
            0,
            0,
            0,
            SWP_NOZORDER
                | SWP_NOOWNERZORDER
                | SWP_NOACTIVATE
                | SWP_NOMOVE
                | SWP_NOSIZE
                | SWP_FRAMECHANGED,
        )
        .is_ok()
            && passive(hwnd) != enabled;
        if changed || enabled {
            return changed;
        }
        // Style transition failed: hide first, and let the owner drop the surface.
        let _ = ShowWindow(hwnd, SW_HIDE);
        false
    }
}

pub(super) struct Gate {
    request: File,
    gate: File,
    held: bool,
}

impl Gate {
    pub(super) fn open(session: u32) -> Option<Self> {
        let folder = hit_gate::folder(session)?;
        std::fs::create_dir_all(&folder).ok()?;
        Some(Self {
            request: hit_gate::open(&folder, REQUEST).ok()?,
            gate: hit_gate::open(&folder, GATE).ok()?,
            held: false,
        })
    }

    pub(super) fn held(&self) -> bool {
        self.held
    }

    /// Attempt interaction or detect a request to release it. Never waits for input.
    pub(super) fn try_interact(&mut self) -> bool {
        if self.request.try_lock().is_err() {
            return false;
        }
        if !self.held {
            self.held = self.gate.try_lock().is_ok();
        }
        self.request.unlock().is_ok() && self.held
    }

    /// Call only after every interactive surface confirmed the passive transition or was destroyed.
    pub(super) fn release(&mut self) {
        if self.held && self.gate.unlock().is_ok() {
            self.held = false;
        }
    }
}
