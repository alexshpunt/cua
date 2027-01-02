// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Cua AI, Inc.

//! Classic controls whose program does not hear of a UI Automation action.
//!
//! `SelectionItem.Select` on a row of a list box, a Windows Forms tab or an
//! entry of a combo box changes the selection without the notification that a
//! click leads to, so no `SelectedIndexChanged` handler runs. `Invoke` on a
//! Windows Forms button runs the handler inside the call: a handler that shows
//! a dialog holds the call, and with it the UI Automation of the program,
//! until the dialog closes. The messages of the control do neither.

use super::{nav, snapshot::RetainedElement};
use crate::win32::combo;
use std::mem::ManuallyDrop;
use windows::core::Interface;
use windows::Win32::Foundation::{HWND, LPARAM, WPARAM};
use windows::Win32::UI::Accessibility::{
    IUIAutomationElement, IUIAutomationScrollItemPattern, UIA_ListItemControlTypeId,
    UIA_ScrollItemPatternId, UIA_TabItemControlTypeId,
};
use windows::Win32::UI::WindowsAndMessaging::{PostMessageW, BM_CLICK, LB_SETTOPINDEX};

/// The way to click a control so that its program hears of it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ToldClick {
    /// `BM_CLICK`. A Windows Forms button ignores posted mouse messages while
    /// another window covers it, because it asks which window is at the point.
    Button(u64),
    /// Mouse messages to this control, at this point of the screen.
    Point(u64, (i32, i32)),
    /// An entry of a closed combo box, which has no place on the screen.
    Entry(u64, usize),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Control {
    Button,
    List,
    Tabs,
    Combo,
}

fn control(class: &str) -> Option<Control> {
    let class = class.to_ascii_lowercase();
    let forms = class.starts_with("windowsforms10.");
    if forms && class.contains(".button.") {
        Some(Control::Button)
    } else if class == "listbox" || class == "combolbox" || (forms && class.contains(".listbox.")) {
        Some(Control::List)
    } else if forms && class.contains(".systabcontrol32.") {
        Some(Control::Tabs)
    } else if combo::is_combo_class(&class) {
        Some(Control::Combo)
    } else {
        None
    }
}

/// How to click `element`, or `None` when its patterns do all. Asks the
/// provider, so call it under a deadline. Shows a row that is out of view.
pub(crate) fn resolve(element: &RetainedElement) -> Option<ToldClick> {
    let kind = element.cached_control_type()?;
    let item = kind == UIA_ListItemControlTypeId || kind == UIA_TabItemControlTypeId;
    let hwnd = if item {
        element.nearest_native_window_handle()?
    } else {
        element.cached_native_window_handle()?
    };
    let control = control(&combo::class_name(hwnd as isize))?;
    if !item {
        return (control == Control::Button).then_some(ToldClick::Button(hwnd));
    }
    // SAFETY: `element` holds the reference; the view must not release it.
    let view =
        ManuallyDrop::new(unsafe { IUIAutomationElement::from_raw(element.as_ptr() as *mut _) });
    match control {
        Control::Button => None,
        Control::Combo => Some(ToldClick::Entry(hwnd, position(&view)?)),
        Control::List | Control::Tabs => {
            if offscreen(&view)? {
                show(&view, hwnd, control)?;
                if offscreen(&view)? {
                    return None;
                }
            }
            let rect = unsafe { view.CurrentBoundingRectangle() }.ok()?;
            let center = ((rect.left + rect.right) / 2, (rect.top + rect.bottom) / 2);
            (rect.right > rect.left && rect.bottom > rect.top)
                .then_some(ToldClick::Point(hwnd, center))
        }
    }
}

fn offscreen(element: &IUIAutomationElement) -> Option<bool> {
    let offscreen = unsafe { element.CurrentIsOffscreen() }.ok()?;
    Some(offscreen.as_bool())
}

fn show(element: &IUIAutomationElement, hwnd: u64, control: Control) -> Option<()> {
    let scrolled = unsafe {
        element
            .GetCurrentPatternAs::<IUIAutomationScrollItemPattern>(UIA_ScrollItemPatternId)
            .and_then(|pattern| pattern.ScrollIntoView())
    };
    if scrolled.is_ok() {
        return Some(());
    }
    // A row of a Windows Forms list box has no ScrollItemPattern.
    if control != Control::List {
        return None;
    }
    combo::send(hwnd as isize, LB_SETTOPINDEX, position(element)?, 0).map(|_| ())
}

/// The index of an item among the items of its control.
fn position(item: &IUIAutomationElement) -> Option<usize> {
    let read = nav::with_client(|client| unsafe {
        let walker = client.automation.ControlViewWalker().ok()?;
        let mut index = 0;
        let mut before = walker.GetPreviousSiblingElement(item).ok();
        while let Some(sibling) = before {
            // The scroll bars are siblings of the items.
            if sibling.CurrentControlType().ok()? == UIA_ListItemControlTypeId {
                index += 1;
            }
            before = walker.GetPreviousSiblingElement(&sibling).ok();
        }
        Some(index)
    });
    read.ok().flatten()
}

/// Click a button without waiting for its handler.
pub(crate) fn press_button(hwnd: u64) -> anyhow::Result<()> {
    let hwnd = HWND(hwnd as *mut _);
    Ok(unsafe { PostMessageW(Some(hwnd), BM_CLICK, WPARAM(0), LPARAM(0)) }?)
}

#[cfg(test)]
mod tests {
    use super::{control, Control::*};

    #[test]
    fn only_controls_that_keep_an_action_from_their_program_take_messages() {
        for (class, expected) in [
            ("WindowsForms10.BUTTON.app.0.1673f60_r13_ad1", Some(Button)),
            ("WindowsForms10.LISTBOX.app.0.1673f60_r13_ad1", Some(List)),
            ("ListBox", Some(List)),
            ("ComboLBox", Some(List)),
            (
                "WindowsForms10.SysTabControl32.app.0.1673f60_r13_ad1",
                Some(Tabs),
            ),
            ("WindowsForms10.COMBOBOX.app.0.1673f60_r13_ad1", Some(Combo)),
            ("ComboBox", Some(Combo)),
            ("Button", None),
            ("SysTabControl32", None),
            ("WindowsForms10.Window.8.app.0.1673f60_r13_ad1", None),
            ("WindowsForms10.SysTreeView32.app.0.1673f60_r13_ad1", None),
            ("Chrome_WidgetWin_1", None),
            ("", None),
        ] {
            assert_eq!(control(class), expected, "{class}");
        }
    }
}
