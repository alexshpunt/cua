// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Aleksandr Shpuntenko

//! The pause between two pictures. The drawing thread owns windows, and each
//! program that reads the title of a window waits until its thread answers. So
//! the thread answers during the pause too: otherwise each list of the windows,
//! also that of this driver, waits for one pause per window.

use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
use std::time::{Duration, Instant};
use windows::Win32::{
    Foundation::{HANDLE, WAIT_OBJECT_0},
    System::Threading::{CreateEventW, SetEvent},
    UI::WindowsAndMessaging::{
        MsgWaitForMultipleObjects, PeekMessageW, MSG, PEEK_MESSAGE_REMOVE_TYPE, PM_NOREMOVE,
        PM_QS_SENDMESSAGE, QS_SENDMESSAGE,
    },
};

pub(super) struct Wake(OwnedHandle);

impl Wake {
    pub(super) fn new() -> windows::core::Result<Self> {
        let event = unsafe { CreateEventW(None, false, false, None) }?;
        // SAFETY: the new handle has no other owner.
        Ok(Self(unsafe { OwnedHandle::from_raw_handle(event.0) }))
    }

    fn handle(&self) -> HANDLE {
        HANDLE(self.0.as_raw_handle())
    }

    /// End the pause, or the next one if there is none now.
    pub(super) fn wake(&self) {
        let _ = unsafe { SetEvent(self.handle()) };
    }

    /// Whether somebody ended the pause. Input of the person stays in the queue.
    pub(super) fn pause(&self, length: Duration) -> bool {
        let end = Instant::now() + length;
        loop {
            let left = end.saturating_duration_since(Instant::now()).as_millis() as u32;
            let woken = unsafe {
                MsgWaitForMultipleObjects(Some(&[self.handle()]), false, left, QS_SENDMESSAGE)
            };
            if woken == WAIT_OBJECT_0 {
                return true;
            }
            if woken.0 != WAIT_OBJECT_0.0 + 1 || left == 0 {
                return false;
            }
            let sent = PEEK_MESSAGE_REMOVE_TYPE(PM_NOREMOVE.0 | PM_QS_SENDMESSAGE.0);
            let _ = unsafe { PeekMessageW(&mut MSG::default(), None, 0, 0, sent) };
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{mpsc, Arc};
    use windows::core::w;
    use windows::Win32::{
        Foundation::HWND,
        UI::WindowsAndMessaging::{
            CreateWindowExW, DestroyWindow, GetWindowTextLengthW, WS_EX_NOACTIVATE, WS_POPUP,
        },
    };

    #[test]
    fn the_thread_answers_for_its_windows_during_a_pause() {
        let wake = Arc::new(Wake::new().unwrap());
        let (made, window) = mpsc::channel();
        let pause = wake.clone();
        let thread = std::thread::spawn(move || unsafe {
            let (style, name) = (WS_POPUP, w!("four"));
            let window = CreateWindowExW(
                WS_EX_NOACTIVATE,
                w!("STATIC"),
                name,
                style,
                0,
                0,
                1,
                1,
                None,
                None,
                None,
                None,
            )
            .unwrap();
            made.send(window.0 as isize).unwrap();
            let woken = pause.pause(Duration::from_secs(20));
            DestroyWindow(window).unwrap();
            woken
        });
        let window = HWND(window.recv().unwrap() as *mut _);
        let asked = Instant::now();
        assert_eq!(unsafe { GetWindowTextLengthW(window) }, 4);
        assert!(asked.elapsed() < Duration::from_secs(5));
        wake.wake();
        assert!(thread.join().unwrap());
        assert!(!wake.pause(Duration::from_millis(1)));
    }
}
