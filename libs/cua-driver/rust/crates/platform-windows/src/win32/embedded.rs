// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Aleksandr Shpuntenko

//! Windows that a program of another process shows inside its own, with
//! `SetParent`: an editor in the tab of a terminal, or a player in a browser.
//! The user sees one window, so input for the outer one may go to the inner.

use super::windows::{chain_reaches_target, window_owner_pid};
use windows::Win32::{
    Foundation::HWND,
    UI::WindowsAndMessaging::{GetAncestor, GetDesktopWindow, IsWindowVisible, GA_PARENT},
};

/// Whether `inner` is a visible window inside `outer`, of any process.
pub(crate) fn is_embedded(outer: u64, inner: u64) -> bool {
    outer != inner
        && window_owner_pid(outer).is_some()
        && unsafe { IsWindowVisible(HWND(inner as *mut _)) }.as_bool()
        && chain_reaches_target(outer, inner, parent_of)
}

/// The parent, or none for a top-level window. A popup that moved into another
/// window keeps its style, and `GetParent` then names its owner.
fn parent_of(window: u64) -> Option<u64> {
    let parent = unsafe { GetAncestor(HWND(window as *mut _), GA_PARENT) };
    (!parent.is_invalid() && parent != unsafe { GetDesktopWindow() }).then_some(parent.0 as u64)
}

#[cfg(test)]
mod tests {
    use super::chain_reaches_target;

    #[test]
    fn a_popup_in_a_container_of_the_target_is_inside_the_target() {
        let parents = [(30, 20), (20, 10)];
        let parent = |window| {
            let of = parents.iter().find(|(child, _)| *child == window);
            of.map(|(_, parent)| *parent)
        };
        assert!(chain_reaches_target(10, 30, parent));
        assert!(!chain_reaches_target(30, 10, parent));
    }
}
