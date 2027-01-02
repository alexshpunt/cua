// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Cua AI, Inc.

//! Windows that belong to no application, but hold controls to act on: the
//! taskbar, the open list of the hidden tray icons and an open native menu.

use super::windows::{get_window_bounds, window_class_name, window_owner_pid, WindowInfo};
use windows::core::{w, PCWSTR};
use windows::Win32::Foundation::HWND;
use windows::Win32::UI::WindowsAndMessaging::{FindWindowExW, IsWindowVisible};

struct Special {
    class: PCWSTR,
    /// `kind` in the output of `list_windows`.
    kind: &'static str,
    /// Its own title is empty or an internal name in the language of Windows.
    title: &'static str,
}

const SPECIAL: [Special; 3] = [
    Special {
        class: w!("Shell_TrayWnd"),
        kind: "taskbar",
        title: "Taskbar",
    },
    // Visible only while the list of the hidden icons is open.
    Special {
        class: w!("TopLevelWindowForOverflowXamlIsland"),
        kind: "hidden_tray_icons",
        title: "Hidden tray icons",
    },
    Special {
        class: w!("#32768"),
        kind: "menu",
        title: "Menu",
    },
];

/// The visible special windows, each with its kind. `list_windows` of this
/// module's parent leaves them out, because a caller that takes the first
/// window of Explorer wants a folder and not the taskbar.
pub(crate) fn list(filter_pid: Option<u32>) -> Vec<(WindowInfo, &'static str)> {
    let found = SPECIAL.iter().flat_map(|special| {
        let windows = of_class(special.class).filter_map(|hwnd| info(hwnd, special));
        windows.map(|window| (window, special.kind))
    });
    found
        .filter(|(window, _)| filter_pid.is_none_or(|pid| window.pid == pid))
        .collect()
}

/// One special window by its handle, so that a read and an action can name it.
pub(super) fn find(hwnd: u64) -> Option<WindowInfo> {
    let class = window_class_name(HWND(hwnd as *mut _));
    let named = |special: &&Special| unsafe { special.class.to_string() }.is_ok_and(|n| n == class);
    info(hwnd, SPECIAL.iter().find(named)?)
}

fn of_class(class: PCWSTR) -> impl Iterator<Item = u64> {
    let next = move |after: HWND| {
        let found = unsafe { FindWindowExW(None, Some(after), class, PCWSTR::null()) };
        found.ok().filter(|hwnd| !hwnd.0.is_null())
    };
    std::iter::successors(next(HWND::default()), move |&hwnd| next(hwnd)).map(|hwnd| hwnd.0 as u64)
}

fn info(hwnd: u64, special: &Special) -> Option<WindowInfo> {
    let native = HWND(hwnd as *mut _);
    let pid = window_owner_pid(hwnd)?;
    if !unsafe { IsWindowVisible(native) }.as_bool() {
        return None;
    }
    let (x, y, width, height) = get_window_bounds(native);
    Some(WindowInfo {
        hwnd,
        pid,
        title: special.title.to_owned(),
        x,
        y,
        width,
        height,
        is_on_screen: width > 0 && height > 0,
        minimized: false,
    })
}

#[cfg(test)]
mod tests {
    use super::super::{windows::find_window_by_pid_and_handle, windows::list_windows};
    use windows::core::w;
    use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
    use windows::Win32::UI::WindowsAndMessaging::{
        CreateWindowExW, DefWindowProcW, DestroyWindow, RegisterClassW, WINDOW_EX_STYLE, WNDCLASSW,
        WS_EX_TOOLWINDOW, WS_POPUP, WS_VISIBLE,
    };

    unsafe extern "system" fn window_proc(
        hwnd: HWND,
        msg: u32,
        wparam: WPARAM,
        lparam: LPARAM,
    ) -> LRESULT {
        DefWindowProcW(hwnd, msg, wparam, lparam)
    }

    #[test]
    fn a_special_window_is_addressable_but_no_ordinary_window() {
        let class = WNDCLASSW {
            lpfnWndProc: Some(window_proc),
            lpszClassName: w!("TopLevelWindowForOverflowXamlIsland"),
            ..Default::default()
        };
        let native = unsafe {
            assert_ne!(RegisterClassW(&class), 0, "register window class");
            CreateWindowExW(
                WINDOW_EX_STYLE(WS_EX_TOOLWINDOW.0),
                class.lpszClassName,
                w!(""),
                WS_POPUP | WS_VISIBLE,
                0,
                0,
                40,
                40,
                None,
                None,
                None,
                None,
            )
            .expect("create special window")
        };
        let (pid, hwnd) = (std::process::id(), native.0 as u64);
        let special = super::list(Some(pid));
        let addressable = find_window_by_pid_and_handle(pid, hwnd);
        let ordinary = list_windows(None).iter().any(|window| window.hwnd == hwnd);
        unsafe { DestroyWindow(native) }.expect("destroy special window");

        let found: Vec<_> = special.iter().map(|(w, kind)| (w.hwnd, *kind)).collect();
        assert_eq!(found, [(hwnd, "hidden_tray_icons")]);
        assert!(addressable.is_some());
        assert!(!ordinary);
    }
}
