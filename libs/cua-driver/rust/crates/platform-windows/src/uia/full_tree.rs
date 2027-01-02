// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Cua AI, Inc.

//! The rest of a row of the full tree (`cua_driver_core::fork`), from the
//! properties that the walk fetched together with the element.

use super::{read_cached_bool, read_cached_bstr};
use cua_driver_contract::CheckedState;
use cua_driver_core::fork::FullRow;
use windows::Win32::System::Variant::VT_I4;
use windows::Win32::UI::Accessibility::{
    ExpandCollapseState_Collapsed, ExpandCollapseState_Expanded,
    ExpandCollapseState_PartiallyExpanded, IUIAutomationElement, ToggleState_Indeterminate,
    ToggleState_Off, ToggleState_On, UIA_ClassNamePropertyId,
    UIA_ExpandCollapseExpandCollapseStatePropertyId, UIA_HasKeyboardFocusPropertyId,
    UIA_IsOffscreenPropertyId, UIA_IsSelectionItemPatternAvailablePropertyId,
    UIA_SelectionItemIsSelectedPropertyId, UIA_ToggleToggleStatePropertyId, UIA_PROPERTY_ID,
};

pub(super) const PROPERTIES: &[UIA_PROPERTY_ID] = &[
    UIA_ClassNamePropertyId,
    UIA_IsOffscreenPropertyId,
    UIA_HasKeyboardFocusPropertyId,
    UIA_ExpandCollapseExpandCollapseStatePropertyId,
];

pub(super) fn read(element: &IUIAutomationElement) -> FullRow {
    let is = |property| read_cached_bool(element, property) == Some(true);
    FullRow {
        class_name: read_cached_bstr(element, UIA_ClassNamePropertyId),
        offscreen: is(UIA_IsOffscreenPropertyId),
        focused: is(UIA_HasKeyboardFocusPropertyId),
        expanded: number(element, UIA_ExpandCollapseExpandCollapseStatePropertyId)
            .and_then(expanded),
        checked: number(element, UIA_ToggleToggleStatePropertyId).and_then(checked),
        selected: is(UIA_IsSelectionItemPatternAvailablePropertyId)
            .then(|| read_cached_bool(element, UIA_SelectionItemIsSelectedPropertyId))
            .flatten(),
    }
}

/// `None` when the provider does not support the property. Without the flag,
/// UIA answers with a default, and each button would be collapsed.
fn number(element: &IUIAutomationElement, property: UIA_PROPERTY_ID) -> Option<i32> {
    unsafe {
        let value = element.GetCachedPropertyValueEx(property, true).ok()?;
        (value.vt() == VT_I4).then(|| value.Anonymous.Anonymous.Anonymous.lVal)
    }
}

/// `None` for a leaf, which has nothing to expand.
fn expanded(state: i32) -> Option<bool> {
    let open = [
        ExpandCollapseState_Expanded.0,
        ExpandCollapseState_PartiallyExpanded.0,
    ];
    (open.contains(&state) || state == ExpandCollapseState_Collapsed.0)
        .then(|| open.contains(&state))
}

fn checked(state: i32) -> Option<CheckedState> {
    [
        (ToggleState_On.0, CheckedState::Checked),
        (ToggleState_Off.0, CheckedState::Unchecked),
        (ToggleState_Indeterminate.0, CheckedState::Mixed),
    ]
    .into_iter()
    .find_map(|(value, checked)| (value == state).then_some(checked))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_leaf_is_neither_open_nor_closed() {
        assert_eq!(
            [0, 1, 2, 3].map(expanded),
            [Some(false), Some(true), Some(true), None]
        );
    }

    #[test]
    fn a_check_box_has_three_states() {
        use CheckedState::{Checked, Mixed, Unchecked};
        let states = [0, 1, 2, 9].map(checked);
        assert_eq!(states, [Some(Unchecked), Some(Checked), Some(Mixed), None]);
    }
}
