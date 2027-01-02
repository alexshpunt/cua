// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Aleksandr Shpuntenko

//! Foreground keys for a classic console window.
//!
//! Windows names the program inside the console as the owner of the window, and
//! the window of another thread reads the keys. So the activation of that window
//! could never be confirmed, and each foreground key was refused. PowerShell also
//! ignores Unicode packets there. It reads only keys.

use super::delivery::read_class_name;
use windows::Win32::Foundation::HWND;
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetKeyState, GetKeyboardLayout, VkKeyScanExW, HKL, INPUT, VIRTUAL_KEY, VK_CAPITAL, VK_SHIFT,
};
use windows::Win32::UI::WindowsAndMessaging::GetWindowThreadProcessId;

#[link(name = "imm32")]
extern "system" {
    fn ImmGetDefaultIMEWnd(window: HWND) -> HWND;
}

fn is_console(window: HWND) -> bool {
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

/// Turns characters into the keys of a console.
pub(super) struct Layout {
    keys: HKL,
    caps_lock: bool,
}

impl Layout {
    /// None for a window that reads Unicode packets.
    pub(super) fn of(window: HWND) -> Option<Self> {
        is_console(window).then(|| Self {
            keys: unsafe { GetKeyboardLayout(gui_thread(window)) },
            caps_lock: unsafe { GetKeyState(VK_CAPITAL.0 as i32) } & 1 == 1,
        })
    }

    /// The key presses for one UTF-16 unit. None if the layout has no key for it,
    /// or only one with AltGr.
    pub(super) fn press(&self, unit: u16) -> Option<Vec<INPUT>> {
        let scan = unsafe { VkKeyScanExW(unit, self.keys) } as u16;
        let (key, modifiers) = (VIRTUAL_KEY(scan & 0xFF), scan >> 8);
        if unit < 0x20 || scan == 0xFFFF || modifiers & !1 != 0 {
            return None;
        }
        let letter = char::from_u32(unit.into()).is_some_and(char::is_alphabetic);
        let shift = (modifiers == 1) != (self.caps_lock && letter);
        let event = super::keyboard::key_input;
        let mut events = vec![event(key, false), event(key, true)];
        if shift {
            events.insert(0, event(VK_SHIFT, false));
            events.push(event(VK_SHIFT, true));
        }
        Some(events)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows::Win32::UI::Input::KeyboardAndMouse::{LoadKeyboardLayoutW, KLF_NOTELLSHELL};

    fn downs_and_ups(caps_lock: bool, unit: char) -> Option<Vec<bool>> {
        let us = windows::core::w!("00000409");
        let keys = unsafe { LoadKeyboardLayoutW(us, KLF_NOTELLSHELL) }.unwrap();
        let events = Layout { keys, caps_lock }.press(unit as u16)?;
        let up = |event: &INPUT| unsafe { event.Anonymous.ki }.dwFlags.0 & 2 != 0;
        Some(events.iter().map(up).collect())
    }

    #[test]
    fn a_character_is_a_key_with_shift_around_it_when_the_layout_needs_it() {
        let plain = Some(vec![false, true]);
        let shifted = Some(vec![false, false, true, true]);
        assert_eq!(downs_and_ups(false, 'a'), plain);
        assert_eq!(downs_and_ups(false, 'A'), shifted);
        assert_eq!(downs_and_ups(false, '_'), shifted);
        assert_eq!(downs_and_ups(true, 'a'), shifted);
        assert_eq!(downs_and_ups(true, 'A'), plain);
        assert_eq!(downs_and_ups(true, '_'), shifted);
        assert_eq!(downs_and_ups(false, 'я'), None);
    }
}
