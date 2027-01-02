// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Cua AI, Inc.

//! `set_window_state`, a tool of this fork: minimize, maximize or restore a
//! window without giving it the foreground.

use super::{blocking, target::window_of};
use cua_driver_core::{
    desktop_state::desktop,
    fork::tools::{self, WindowChange, WindowState},
    os::{Effect, Refusal, RefusalCode},
    wire::Wire,
};
use std::time::{Duration, Instant};
use windows::Win32::{
    Foundation::HWND,
    UI::WindowsAndMessaging::{
        GetWindowPlacement, IsIconic, IsZoomed, SetWindowPlacement, ShowWindowAsync,
        SHOW_WINDOW_CMD, SW_SHOWMINNOACTIVE, SW_SHOWNOACTIVATE, WINDOWPLACEMENT,
        WPF_ASYNCWINDOWPLACEMENT, WPF_RESTORETOMAXIMIZED,
    },
};

/// Long enough for the animation of the window.
const SETTLE: Duration = Duration::from_millis(1_000);

pub(crate) fn register(wire: &mut Wire) {
    tools::window_state(wire, |pid, window, change| async move {
        let window = window_of(pid, Some(window)).await?;
        blocking(move || set(pid, window, change)).await?
    });
}

/// The state that follows from `before`. A window that was maximized before it
/// was minimized comes back maximized, as with a click on the taskbar.
fn result(change: WindowChange, before: WindowState, comes_back_maximized: bool) -> WindowState {
    match change {
        WindowChange::Minimize => WindowState::Minimized,
        WindowChange::Maximize => WindowState::Maximized,
        WindowChange::Restore if before == WindowState::Minimized && comes_back_maximized => {
            WindowState::Maximized
        }
        WindowChange::Restore => WindowState::Normal,
    }
}

fn read(window: HWND) -> WindowState {
    if unsafe { IsIconic(window) }.as_bool() {
        WindowState::Minimized
    } else if unsafe { IsZoomed(window) }.as_bool() {
        WindowState::Maximized
    } else {
        WindowState::Normal
    }
}

fn set(pid: u32, window: u64, change: WindowChange) -> Result<(WindowState, WindowState), Refusal> {
    let owner = crate::win32::window_owner_pid(window);
    if owner != Some(pid) {
        return Err(super::observe::not_of(pid, window, owner));
    }
    let hwnd = HWND(window as *mut _);
    let before = read(hwnd);
    let failed = |error| Refusal::failed(format!("the window did not take the state: {error}"));
    let flags = placement(hwnd).map_err(failed)?.flags;
    let to = result(change, before, flags.contains(WPF_RESTORETOMAXIMIZED));
    if before == to {
        return Ok((before, before));
    }
    match to {
        // Each posts to the thread of the window, so a busy app does not hold us.
        WindowState::Minimized => show(hwnd, SW_SHOWMINNOACTIVE),
        WindowState::Normal => place(hwnd, SW_SHOWNOACTIVATE, false).map_err(failed)?,
        WindowState::Maximized => {
            // SW_SHOWMAXIMIZED activates. A minimized window that comes back
            // maximized does not.
            if before == WindowState::Normal {
                show(hwnd, SW_SHOWMINNOACTIVE);
                settle(hwnd, WindowState::Minimized);
            }
            place(hwnd, SW_SHOWMINNOACTIVE, true).map_err(failed)?;
            show(hwnd, SW_SHOWNOACTIVATE);
        }
    }
    let after = settle(hwnd, to);
    if after != to {
        let detail = format!("the window is {} after the request", after.name());
        let refusal = Refusal::new(RefusalCode::OperationFailed, detail);
        return Err(refusal.effect(Effect::Uncertain).target(pid, window));
    }
    Ok((before, after))
}

fn show(window: HWND, how: SHOW_WINDOW_CMD) {
    let _ = unsafe { ShowWindowAsync(window, how) };
}

fn placement(window: HWND) -> windows::core::Result<WINDOWPLACEMENT> {
    let mut placement = WINDOWPLACEMENT {
        length: std::mem::size_of::<WINDOWPLACEMENT>() as u32,
        ..Default::default()
    };
    unsafe { GetWindowPlacement(window, &mut placement) }?;
    Ok(placement)
}

fn place(window: HWND, how: SHOW_WINDOW_CMD, maximized_after: bool) -> windows::core::Result<()> {
    let mut placement = placement(window)?;
    placement.showCmd = how.0 as u32;
    placement.flags = WPF_ASYNCWINDOWPLACEMENT;
    if maximized_after {
        placement.flags |= WPF_RESTORETOMAXIMIZED;
    }
    unsafe { SetWindowPlacement(window, &placement) }
}

/// The state once it is `wanted`, or the last one.
fn settle(window: HWND, wanted: WindowState) -> WindowState {
    let gap = Duration::from_millis(25);
    desktop().await_fact(Instant::now() + SETTLE, gap, gap, || {
        (read(window) == wanted).then_some(())
    });
    read(window)
}

#[cfg(test)]
mod tests {
    use super::{result, WindowChange::Restore, WindowState::*};

    #[test]
    fn a_restored_window_is_as_it_was_before_it_was_minimized() {
        assert_eq!(result(Restore, Minimized, true), Maximized);
        assert_eq!(result(Restore, Minimized, false), Normal);
        assert_eq!(result(Restore, Maximized, true), Normal);
        assert_eq!(result(Restore, Normal, true), Normal);
    }
}
