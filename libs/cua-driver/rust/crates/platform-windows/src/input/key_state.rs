// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Aleksandr Shpuntenko

//! Modifier and button state for posted input, set only in the target's thread.
//!
//! Posted `WM_KEYDOWN(VK_CONTROL)` messages and `MK_*` flags do not change what the
//! target reads from `GetKeyState`, and most toolkits read modifiers there: a
//! posted Ctrl+A types a control character, a posted Ctrl+click is a plain click.
//! While a [`HeldKeys`] is alive, this thread is attached to the UI thread of the
//! target and their shared key state has the keys down. At its end it waits until
//! the target read the posted messages, and puts the earlier state back. The thread
//! of the person's window and the global key state stay as they are.

use cua_driver_core::os::Refusal;
use std::thread::sleep;
use std::time::Duration;
use windows::Win32::Foundation::{HWND, LPARAM, WPARAM};
use windows::Win32::System::Threading::{AttachThreadInput, GetCurrentThreadId};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetKeyboardState, SetKeyboardState, VIRTUAL_KEY, VK_CONTROL, VK_LCONTROL, VK_LMENU, VK_LSHIFT,
    VK_LWIN, VK_MENU, VK_SHIFT,
};
use windows::Win32::UI::WindowsAndMessaging::{
    GetWindowThreadProcessId, SendMessageTimeoutW, SMTO_ABORTIFHUNG, SMTO_BLOCK, WM_NULL,
};

/// The generic key and its left variant, which make a modifier read as held.
fn keys(name: &str) -> &'static [VIRTUAL_KEY] {
    match name.to_ascii_lowercase().as_str() {
        "ctrl" | "control" => &[VK_CONTROL, VK_LCONTROL],
        "shift" => &[VK_SHIFT, VK_LSHIFT],
        "alt" | "menu" | "option" => &[VK_MENU, VK_LMENU],
        "win" | "meta" | "windows" | "cmd" | "command" => &[VK_LWIN],
        _ => &[],
    }
}

/// `MK_CONTROL` and `MK_SHIFT` for posted mouse messages.
pub(super) fn mouse_flags(modifiers: &[String]) -> usize {
    let flag = |name: &String| match keys(name) {
        [VK_CONTROL, ..] => 0x0008,
        [VK_SHIFT, ..] => 0x0004,
        _ => 0,
    };
    modifiers.iter().map(flag).fold(0, |all, flag| all | flag)
}

/// Modifiers that the UI thread of one window reads as held.
pub(super) struct HeldKeys {
    target: HWND,
    own_thread: u32,
    target_thread: u32,
    saved: [u8; 256],
    /// The messages that the target must read before the keys go up again.
    posted: usize,
}

impl HeldKeys {
    /// Hold the modifiers for `posted` messages to `target`, which the caller
    /// posts next. Nothing changes if this fails.
    pub(super) fn hold(
        target: HWND,
        modifiers: &[String],
        posted: usize,
    ) -> Result<Option<Self>, Refusal> {
        if modifiers.is_empty() {
            return Ok(None);
        }
        let refused = |why: &str| Err(Refusal::background(format!("no modifiers: {why}")));
        let target_thread = unsafe { GetWindowThreadProcessId(target, None) };
        let own_thread = unsafe { GetCurrentThreadId() };
        if target_thread == 0 || target_thread == own_thread {
            return refused("the window has no thread of its own");
        }
        if !unsafe { AttachThreadInput(own_thread, target_thread, true) }.as_bool() {
            return refused("Windows does not share the keys of the window");
        }
        let mut saved = [0; 256];
        if unsafe { GetKeyboardState(&mut saved) }.is_err() {
            let _ = unsafe { AttachThreadInput(own_thread, target_thread, false) };
            return refused("the keys of the window could not be read");
        }
        let mut held = Self {
            target,
            own_thread,
            target_thread,
            saved,
            posted: 0,
        };
        let mut state = saved;
        for key in modifiers.iter().flat_map(|name| keys(name)) {
            state[usize::from(key.0)] |= 0x80;
        }
        if unsafe { SetKeyboardState(&state) }.is_err() {
            return refused("the keys of the window could not be set");
        }
        held.posted = posted;
        Ok(Some(held))
    }
}

impl Drop for HeldKeys {
    fn drop(&mut self) {
        // The target answers a sent message before it reads the next posted one. So
        // one answer for each posted message, and one more, come after all of them.
        for _ in 0..=self.posted.min(64) {
            let flags = SMTO_ABORTIFHUNG | SMTO_BLOCK;
            let (none, zero) = (WPARAM(0), LPARAM(0));
            let _ =
                unsafe { SendMessageTimeoutW(self.target, WM_NULL, none, zero, flags, 250, None) };
        }
        // Games read the keys with their next frame.
        sleep(Duration::from_millis(30));
        let _ = unsafe { SetKeyboardState(&self.saved) };
        let _ = unsafe { AttachThreadInput(self.own_thread, self.target_thread, false) };
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_flags_of_the_mouse_know_control_and_shift() {
        let names = |names: &[&str]| {
            names
                .iter()
                .map(|name| (*name).to_owned())
                .collect::<Vec<_>>()
        };
        assert_eq!(mouse_flags(&names(&["Ctrl", "shift", "alt"])), 0x000C);
        assert_eq!(mouse_flags(&[]), 0);
        assert_eq!(keys("alt"), &[VK_MENU, VK_LMENU]);
        assert!(keys("hyper").is_empty());
    }
}
