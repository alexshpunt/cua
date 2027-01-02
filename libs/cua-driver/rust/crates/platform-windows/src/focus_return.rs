// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Aleksandr Shpuntenko

//! The input of an agent gives the foreground back to the window of the person.
//!
//! With `CUA_FOCUS_RETURN=1` an action that took the foreground gives it back when
//! it is over. It goes to the window that was in front when the person last
//! pressed a key or a mouse button, as [`crate::human_input`] counts them. It is not
//! simply the window from before the action: that one can be the window of an
//! earlier action of the agent.
//!
//! The foreground stays where it is when:
//! - a window that is not of the agent took it meanwhile, for example because the
//!   person clicked there;
//! - a menu or another popup that the agent opened is still open: it would close,
//!   and the next step of the agent needs it;
//! - the target did not read all keys yet: the window of the person would get them;
//! - the window of the person is closed, hidden, minimized or on another desktop.
//!
//! [`crate::focus::Fronted`] begins a loan, and the end of the call ends it. The
//! desktop lane permits one such action at a time.

use crate::win32::{
    capture_foreground_target, foreground_matches_target_or_owned_window, window_owner_pid,
    windows::{for_each_visible_window, ForegroundTarget},
};
use std::{
    sync::{LazyLock, Mutex, MutexGuard},
    thread::sleep,
    time::{Duration, Instant},
};
use windows::Win32::{
    Foundation::{HWND, RECT},
    Graphics::Dwm::{DwmGetWindowAttribute, DWMWA_CLOAKED},
    UI::WindowsAndMessaging::{
        GetClassNameW, GetForegroundWindow, GetWindowLongPtrW, GetWindowRect, IsIconic,
        IsWindowVisible, GWL_EXSTYLE, GWL_STYLE, WS_CAPTION, WS_EX_TRANSPARENT,
    },
};

/// How long a popup that the action opens can take to appear.
const POPUP_SETTLE: Duration = Duration::from_millis(150);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Window {
    hwnd: u64,
    pid: u32,
}

/// What stays between the actions.
#[derive(Default)]
struct Memory {
    /// The window of the person at the end of the last action.
    human: Option<Window>,
    /// The count of presses at this time.
    presses: Option<u64>,
    /// Popups of the target that the last action left open.
    kept: Vec<u64>,
    loan: Option<Loan>,
}

/// The foreground at the start of an action on `target`.
struct Loan {
    target: ForegroundTarget,
    window: Window,
    human: Option<Window>,
    presses: Option<u64>,
    popups: Vec<u64>,
    kept: Vec<u64>,
    /// The target still has keys to read.
    unread: bool,
}

static MEMORY: Mutex<Memory> = Mutex::new(Memory {
    human: None,
    presses: None,
    kept: Vec::new(),
    loan: None,
});

fn memory() -> MutexGuard<'static, Memory> {
    MEMORY.lock().unwrap_or_else(|poison| poison.into_inner())
}

pub(crate) fn enabled() -> bool {
    static ENABLED: LazyLock<bool> =
        LazyLock::new(|| cua_driver_core::fork::enabled("CUA_FOCUS_RETURN"));
    *ENABLED
}

/// Call this before the action takes the foreground for `target`.
pub(crate) fn begin(target: HWND) {
    if !enabled() {
        return;
    }
    let id = target.0 as u64;
    let mut memory = memory();
    if memory
        .loan
        .as_ref()
        .is_some_and(|loan| loan.window.hwnd == id)
    {
        return;
    }
    let (Some(window), Some(target)) = (identify(target), capture_foreground_target(id)) else {
        return;
    };
    // An action that was cancelled, or that goes on in a second window.
    if let Some(loan) = memory.loan.take() {
        (memory.human, memory.presses) = (loan.human, loan.presses);
    }
    let presses = crate::human_input::physical_presses();
    let human = human_at_start(&memory, presses, in_front());
    memory.loan = Some(Loan {
        target,
        window,
        human,
        presses,
        popups: popups(window),
        kept: std::mem::take(&mut memory.kept),
        unread: false,
    });
}

/// Keep the target in front: it did not read all of its input.
pub(crate) fn unread() {
    if let Some(loan) = &mut memory().loan {
        loan.unread = true;
    }
}

/// Whether the action of this moment took the foreground.
pub(crate) fn pending() -> bool {
    enabled() && memory().loan.is_some()
}

/// Call this when the action is over. It can wait for a popup, so it may block.
pub(crate) fn end() {
    let Some(loan) = memory().loan.take() else {
        return;
    };
    let pressed = || crate::human_input::physical_presses() != loan.presses;
    let until = Instant::now() + POPUP_SETTLE;
    let (mut front, mut open, mut popup);
    loop {
        front = in_front();
        open = popups(loan.window);
        popup = open_popup(&loan.popups, &loan.kept, &open);
        let waits = front != loan.human && front.is_some_and(|front| loan.owns(front, pressed()));
        let opened = popup.is_some_and(|popup| !loan.popups.contains(&popup));
        if !waits || opened || Instant::now() >= until {
            break;
        }
        sleep(Duration::from_millis(15));
    }
    let moved = pressed();
    let end = End {
        front,
        human: loan.human,
        pressed: moved,
        owned: front.is_some_and(|front| loan.owns(front, moved)),
        popup: popup.is_some(),
        unread: loan.unread,
        usable: loan.human.is_some_and(usable),
    };
    let outcome = decide(&end);
    tracing::debug!(target: "focus_return", ?outcome, ?end, "the action is over");
    if outcome == Outcome::Return {
        if let Some(human) = loan.human {
            crate::focus::force_foreground_attached(HWND(human.hwnd as *mut _));
        }
    }
    let mut memory = memory();
    memory.human = match outcome {
        Outcome::HumanMoved => front,
        _ => loan.human,
    };
    memory.presses = crate::human_input::physical_presses();
    if outcome == Outcome::Popup {
        open.retain(|popup| loan.kept.contains(popup) || !loan.popups.contains(popup));
        memory.kept = open;
    }
}

impl Loan {
    /// Whether `front` is in front because of the action.
    fn owns(&self, front: Window, pressed: bool) -> bool {
        front == self.window
            || foreground_matches_target_or_owned_window(self.target, front.hwnd)
            // Another window of the app, or any window after the target closed.
            // With a press it can be the choice of the person.
            || (!pressed && (front.pid == self.window.pid || identify_id(self.window.hwnd).is_none()))
    }
}

/// The window of the person when an action starts. Without a press since the last
/// action the window in front can be one of the agent.
fn human_at_start(memory: &Memory, presses: Option<u64>, front: Option<Window>) -> Option<Window> {
    match memory.human {
        Some(human) if presses.is_some() && memory.presses == presses => Some(human),
        human => front.or(human),
    }
}

/// A popup that this action opened, or that an earlier one opened and left.
fn open_popup(before: &[u64], kept: &[u64], now: &[u64]) -> Option<u64> {
    let ours = |popup: &u64| kept.contains(popup) || !before.contains(popup);
    now.iter().copied().find(ours)
}

#[derive(Clone, Copy, Debug)]
struct End {
    front: Option<Window>,
    human: Option<Window>,
    /// The person pressed something during the action.
    pressed: bool,
    /// The window in front is there because of the action.
    owned: bool,
    popup: bool,
    unread: bool,
    /// The window of the person can take the foreground.
    usable: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Outcome {
    Return,
    AlreadyHuman,
    HumanMoved,
    OtherWindow,
    Popup,
    Unread,
    HumanGone,
    NoForeground,
}

fn decide(end: &End) -> Outcome {
    if end.front.is_none() {
        Outcome::NoForeground
    } else if end.front == end.human {
        Outcome::AlreadyHuman
    } else if !end.owned && end.pressed {
        Outcome::HumanMoved
    } else if !end.owned {
        Outcome::OtherWindow
    } else if end.popup {
        Outcome::Popup
    } else if end.unread {
        Outcome::Unread
    } else if !end.usable {
        Outcome::HumanGone
    } else {
        Outcome::Return
    }
}

fn identify(hwnd: HWND) -> Option<Window> {
    identify_id(hwnd.0 as u64)
}

fn identify_id(hwnd: u64) -> Option<Window> {
    let pid = window_owner_pid(hwnd).filter(|_| hwnd != 0)?;
    Some(Window { hwnd, pid })
}

fn in_front() -> Option<Window> {
    identify(unsafe { GetForegroundWindow() })
}

/// Hidden by the system, for example on another virtual desktop.
fn cloaked(hwnd: HWND) -> bool {
    let mut cloaked = 0u32;
    let size = std::mem::size_of::<u32>() as u32;
    let read = unsafe {
        DwmGetWindowAttribute(
            hwnd,
            DWMWA_CLOAKED,
            &mut cloaked as *mut u32 as *mut _,
            size,
        )
    };
    read.is_ok() && cloaked != 0
}

fn usable(human: Window) -> bool {
    let hwnd = HWND(human.hwnd as *mut _);
    identify(hwnd) == Some(human)
        && unsafe { IsWindowVisible(hwnd).as_bool() && !IsIconic(hwnd).as_bool() }
        && !cloaked(hwnd)
}

/// A visible top-level window without a caption, such as a menu or the list of a
/// combo box. Tooltips, input methods and overlays for the eye only do not count.
fn is_popup(hwnd: HWND) -> bool {
    let style = unsafe { GetWindowLongPtrW(hwnd, GWL_STYLE) } as u32;
    let extended = unsafe { GetWindowLongPtrW(hwnd, GWL_EXSTYLE) } as u32;
    let mut rect = RECT::default();
    let mut class = [0u16; 64];
    let read = unsafe { GetClassNameW(hwnd, &mut class) }.max(0) as usize;
    let class = String::from_utf16_lossy(&class[..read]);
    style & WS_CAPTION.0 != WS_CAPTION.0
        && extended & WS_EX_TRANSPARENT.0 == 0
        && unsafe { GetWindowRect(hwnd, &mut rect) }.is_ok()
        && rect.right > rect.left
        && rect.bottom > rect.top
        && !cloaked(hwnd)
        && !matches!(class.as_str(), "tooltips_class32" | "IME" | "MSCTFIME UI")
}

/// The open popups of the process of the target.
fn popups(target: Window) -> Vec<u64> {
    let mut found = Vec::new();
    for_each_visible_window(|pid, hwnd| {
        let id = hwnd.0 as u64;
        if id != target.hwnd && pid == target.pid && is_popup(hwnd) {
            found.push(id);
        }
    });
    found
}

#[cfg(test)]
mod tests {
    use super::*;

    const HUMAN: Window = Window { hwnd: 1, pid: 10 };
    const TARGET: Window = Window { hwnd: 2, pid: 20 };
    const OTHER: Window = Window { hwnd: 3, pid: 30 };

    fn end() -> End {
        End {
            front: Some(TARGET),
            human: Some(HUMAN),
            pressed: false,
            owned: true,
            popup: false,
            unread: false,
            usable: true,
        }
    }

    #[test]
    fn the_window_of_the_person_gets_the_foreground_back() {
        assert_eq!(decide(&end()), Outcome::Return);
        let front = Some(HUMAN);
        assert_eq!(decide(&End { front, ..end() }), Outcome::AlreadyHuman);
    }

    #[test]
    fn a_window_that_the_person_or_another_program_put_in_front_stays() {
        let other = End {
            front: Some(OTHER),
            owned: false,
            ..end()
        };
        assert_eq!(decide(&other), Outcome::OtherWindow);
        let pressed = true;
        assert_eq!(decide(&End { pressed, ..other }), Outcome::HumanMoved);
    }

    #[test]
    fn an_open_popup_unread_keys_or_a_closed_window_keep_the_target_in_front() {
        let popup = true;
        assert_eq!(decide(&End { popup, ..end() }), Outcome::Popup);
        let unread = true;
        assert_eq!(decide(&End { unread, ..end() }), Outcome::Unread);
        let usable = false;
        assert_eq!(decide(&End { usable, ..end() }), Outcome::HumanGone);
    }

    #[test]
    fn without_a_press_since_the_last_action_the_window_in_front_is_not_of_the_person() {
        let memory = Memory {
            human: Some(HUMAN),
            presses: Some(5),
            ..Memory::default()
        };
        let front = Some(TARGET);
        assert_eq!(human_at_start(&memory, Some(5), front), Some(HUMAN));
        assert_eq!(human_at_start(&memory, Some(6), front), front);
        assert_eq!(human_at_start(&memory, None, front), front);
        assert_eq!(human_at_start(&Memory::default(), Some(5), front), front);
    }

    #[test]
    fn only_a_popup_that_the_agent_opened_counts() {
        assert_eq!(open_popup(&[5], &[], &[5]), None);
        assert_eq!(open_popup(&[5], &[], &[5, 6]), Some(6));
        assert_eq!(open_popup(&[6], &[6], &[6]), Some(6));
        assert_eq!(open_popup(&[6], &[6], &[]), None);
    }
}
