// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Cua AI, Inc.

//! Standard list controls of Windows that one request can read.
//!
//! The walk reads one element per call, because a provider whose children never
//! end hangs its app on a larger request (see [`super::nav`]). A list box of 100
//! items then costs 200 calls. A standard control tells how many items it has, so
//! one with few of them is safe to read at once.

use windows::Win32::Foundation::HWND;
use windows::Win32::UI::Controls::{
    HDM_GETITEMCOUNT, LVM_GETHEADER, LVM_GETITEMCOUNT, TVM_GETCOUNT,
};
use windows::Win32::UI::WindowsAndMessaging::{CB_GETCOUNT, LB_GETCOUNT};

use crate::win32::combo::{class_name, send};

/// More cells than this keep the app busy for longer than a walk should.
const MOST_CELLS: isize = 300;

/// Whether the control has so few items that one request can fetch them all.
pub(super) fn reads_at_once(window: HWND) -> bool {
    !window.is_invalid()
        && cells(window.0 as isize).is_some_and(|cells| (1..=MOST_CELLS).contains(&cells))
}

/// How many items the control has, or `None` for another window.
fn cells(window: isize) -> Option<isize> {
    let ask = |message| send(window, message, 0, 0);
    match standard(&class_name(window))? {
        "listbox" => ask(LB_GETCOUNT),
        "combobox" => ask(CB_GETCOUNT),
        "systreeview32" => ask(TVM_GETCOUNT),
        _ => {
            let columns = ask(LVM_GETHEADER)
                .filter(|header| *header != 0)
                .and_then(|header| send(header, HDM_GETITEMCOUNT, 0, 0));
            ask(LVM_GETITEMCOUNT)?.checked_mul(columns.unwrap_or(1).max(1))
        }
    }
}

/// The standard class behind a class name. Windows Forms puts it into a longer
/// one, such as `WindowsForms10.LISTBOX.app.0.1a2b3c_r8_ad1`.
fn standard(class: &str) -> Option<&'static str> {
    let name = class
        .strip_prefix("WindowsForms10.")
        .and_then(|rest| rest.split('.').next())
        .unwrap_or(class);
    ["listbox", "combobox", "systreeview32", "syslistview32"]
        .into_iter()
        .find(|known| name.eq_ignore_ascii_case(known))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_standard_class_is_found_also_in_windows_forms() {
        assert_eq!(standard("ListBox"), Some("listbox"));
        assert_eq!(
            standard("WindowsForms10.SysListView32.app.0.1a2b3c_r8_ad1"),
            Some("syslistview32")
        );
        for other in [
            "WindowsForms10.Window.8.app.0.1a2b3c_r8_ad1",
            "Chrome_WidgetWin_1",
            "MyListBox",
            "",
        ] {
            assert_eq!(standard(other), None, "{other}");
        }
    }

    #[test]
    fn no_window_is_not_read_at_once() {
        assert!(!reads_at_once(HWND::default()));
    }
}
