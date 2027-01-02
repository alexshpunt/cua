// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Aleksandr Shpuntenko

//! Foreground keys for a classic console window.
//!
//! Windows names the program inside the console as the owner of the window, and
//! the window of another thread reads the keys. So the activation of that window
//! could never be confirmed, and each foreground key was refused. PowerShell also
//! ignores Unicode packets there, but takes each character that its window gets.

use super::delivery::read_class_name;
use windows::Win32::Foundation::{HWND, LPARAM, WPARAM};
use windows::Win32::UI::WindowsAndMessaging::{GetWindowThreadProcessId, PostMessageW, WM_CHAR};

#[link(name = "imm32")]
extern "system" {
    fn ImmGetDefaultIMEWnd(window: HWND) -> HWND;
}

pub(super) fn is_console(window: HWND) -> bool {
    read_class_name(window.0 as u64) == "ConsoleWindowClass"
}

/// The thread that reads the input of `window`.
pub(crate) fn gui_thread(window: HWND) -> u32 {
    let thread = |window| unsafe { GetWindowThreadProcessId(window, None) };
    if is_console(window) {
        // The input method window of a window belongs to its real thread.
        let real = thread(unsafe { ImmGetDefaultIMEWnd(window) });
        if real != 0 {
            return real;
        }
    }
    thread(window)
}

/// Give one UTF-16 unit to the console, whatever the keyboard layout. The console
/// reads it before the keys that are sent after it.
pub(super) fn post_char(window: HWND, unit: u16) -> windows::core::Result<()> {
    unsafe { PostMessageW(Some(window), WM_CHAR, WPARAM(unit.into()), LPARAM(1)) }
}
