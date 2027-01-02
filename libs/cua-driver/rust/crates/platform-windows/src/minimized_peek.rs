// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Aleksandr Shpuntenko

//! Read the pixels of a minimized window by restoring it invisibly for the length of one capture.
//!
//! A minimized window has no fresh pixels to read. DWM stops composing it, so Windows Graphics
//! Capture delivers no frames, `PrintWindow` and `BitBlt` return black, a DWM thumbnail stays on
//! the last visible frame, and many apps (every Chromium browser) stop rendering altogether.
//! The only way to a fresh frame is to make the window non-iconic for a moment. This module does
//! that without touching what the human sees or types into:
//!
//! 1. The window gets `WS_EX_LAYERED | WS_EX_TRANSPARENT | WS_EX_NOACTIVATE` and a layered alpha
//!    of 0: fully transparent, click-through and never activated. Window animations are switched
//!    off for the window while it is restored.
//! 2. `SW_SHOWNOACTIVATE` restores it (a window minimized from maximized comes back maximized),
//!    and a `HWND_TOPMOST` z-order step keeps Chromium's occlusion tracking from hiding it again.
//! 3. After a settle time the caller captures the now ordinary window.
//! 4. The window is minimized again with `SW_SHOWMINNOACTIVE` and every changed style, z-order
//!    and animation bit is put back.
//!
//! Before the first change the original state is written to a journal; a guard undoes the change
//! on every exit path, and the next driver start undoes a change left by a driver that died.

use anyhow::{bail, Context, Result};
use serde::{Deserialize, Serialize};
use std::path::PathBuf;
use std::sync::Mutex;
use std::time::{Duration, Instant};
use windows::Win32::Foundation::{COLORREF, HWND};
use windows::Win32::Graphics::Dwm::{
    DwmGetWindowAttribute, DwmSetWindowAttribute, DWMWA_TRANSITIONS_FORCEDISABLED,
};
use windows::Win32::UI::WindowsAndMessaging::{
    GetForegroundWindow, GetLayeredWindowAttributes, GetWindowLongW, GetWindowThreadProcessId,
    IsHungAppWindow, IsIconic, IsWindow, IsWindowVisible, SetLayeredWindowAttributes,
    SetWindowLongW, SetWindowPos, ShowWindow, GWL_EXSTYLE, HWND_NOTOPMOST, HWND_TOPMOST,
    LAYERED_WINDOW_ATTRIBUTES_FLAGS, LWA_ALPHA, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE,
    SW_SHOWMINNOACTIVE, SW_SHOWNOACTIVATE, WS_EX_LAYERED, WS_EX_TOPMOST,
};

/// Time the restored window gets to paint before the capture: Chromium shows its first fresh
/// frame about 12 ms after the restore and the compositor needs a few more.
const SETTLE: Duration = Duration::from_millis(150);
/// How often a capture of one flat colour is retried, and the wait before each retry.
const MAX_REPAINT_WAITS: u32 = 4;
const REPAINT_WAIT: Duration = Duration::from_millis(250);

/// True when (almost) every pixel of a BGRA/RGBA frame has the colour of the first one: a window
/// that has not painted yet shows its frame colour and nothing else. Real content, even a mostly
/// empty page, has text, controls or edges.
pub(crate) fn is_flat_frame(pixels: &[u8]) -> bool {
    let Some(first) = pixels.get(..4) else {
        return false;
    };
    let total = pixels.len() / 4;
    let different = pixels
        .chunks_exact(4)
        .filter(|pixel| *pixel != first)
        .count();
    different * 1000 <= total
}

/// `WS_EX_LAYERED | WS_EX_TRANSPARENT | WS_EX_NOACTIVATE`.
const GHOST_BITS: u32 = 0x0008_0000 | 0x0000_0020 | 0x0800_0000;

/// `SetLayeredWindowAttributes` state of a window that was layered already.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
struct Layered {
    key: u32,
    alpha: u8,
    flags: u32,
}

/// The window state to put back; the journal holds exactly this.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
struct Saved {
    hwnd: u64,
    pid: u32,
    ex_style: u32,
    layered: Option<Layered>,
    /// The window's own `DWMWA_TRANSITIONS_FORCEDISABLED` before the peek.
    transitions_disabled: bool,
}

/// One ghost at a time: a second concurrent peek would only add risk.
static ONE_PEEK: Mutex<()> = Mutex::new(());
const RESTORE_TIMEOUT: Duration = Duration::from_millis(1500);

fn hwnd_of(raw: u64) -> HWND {
    HWND(raw as *mut _)
}

const JOURNAL_PREFIX: &str = "minimized-peek-journal-";

fn journal_dir() -> PathBuf {
    std::env::var_os("CUA_DRIVER_RS_HOME")
        .filter(|value| !value.is_empty())
        .map(PathBuf::from)
        .or_else(|| {
            std::env::var_os("LOCALAPPDATA").map(|dir| PathBuf::from(dir).join("cua-driver"))
        })
        .unwrap_or_else(std::env::temp_dir)
}

/// One journal per driver process, so a driver never undoes a peek another live driver runs.
fn journal_path() -> PathBuf {
    journal_dir().join(format!("{JOURNAL_PREFIX}{}.json", std::process::id()))
}

fn write_journal(saved: &Saved) -> Result<()> {
    let path = journal_path();
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let staging = path.with_extension("json.tmp");
    std::fs::write(&staging, serde_json::to_vec(saved)?)?;
    std::fs::rename(&staging, &path)?;
    Ok(())
}

fn remove_journal() {
    let _ = std::fs::remove_file(journal_path());
}

fn process_is_alive(pid: u32) -> bool {
    use windows::Win32::Foundation::CloseHandle;
    use windows::Win32::System::Threading::{
        GetExitCodeProcess, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION,
    };
    const STILL_ACTIVE: u32 = 259;
    unsafe {
        let Ok(process) = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) else {
            return false;
        };
        let mut code = 0u32;
        let alive = GetExitCodeProcess(process, &mut code).is_ok() && code == STILL_ACTIVE;
        let _ = CloseHandle(process);
        alive
    }
}

unsafe fn ex_style(hwnd: HWND) -> u32 {
    GetWindowLongW(hwnd, GWL_EXSTYLE) as u32
}

/// Whether a peek shows this window now. Its own surface has the picture. The screen and the
/// compositor show what is behind it.
pub(crate) fn is_ghost(hwnd: HWND) -> bool {
    let mut alpha = u8::MAX;
    let mut flags = LAYERED_WINDOW_ATTRIBUTES_FLAGS(0);
    let styled = unsafe {
        ex_style(hwnd) & GHOST_BITS == GHOST_BITS
            && GetLayeredWindowAttributes(hwnd, None, Some(&mut alpha), Some(&mut flags)).is_ok()
    };
    styled && alpha == 0 && flags == LWA_ALPHA
}

unsafe fn read_transitions_disabled(hwnd: HWND) -> bool {
    let mut value: i32 = 0;
    let read = DwmGetWindowAttribute(
        hwnd,
        DWMWA_TRANSITIONS_FORCEDISABLED,
        &mut value as *mut _ as *mut _,
        4,
    );
    read.is_ok() && value != 0
}

unsafe fn set_transitions_disabled(hwnd: HWND, disabled: bool) {
    let value: i32 = i32::from(disabled);
    let _ = DwmSetWindowAttribute(
        hwnd,
        DWMWA_TRANSITIONS_FORCEDISABLED,
        &value as *const _ as *const _,
        4,
    );
}

/// Put the window back as it was. Safe to call again and on a window that is gone.
unsafe fn undo(saved: &Saved, minimize: bool, topmost_set: bool) {
    let hwnd = hwnd_of(saved.hwnd);
    if !IsWindow(Some(hwnd)).as_bool() {
        return;
    }
    // A reused handle belongs to someone else: never touch it.
    let mut pid = 0u32;
    GetWindowThreadProcessId(hwnd, Some(&mut pid));
    if pid != saved.pid {
        return;
    }
    // Minimize first, while the window is still invisible.
    if minimize {
        let _ = ShowWindow(hwnd, SW_SHOWMINNOACTIVE);
    }
    if topmost_set {
        let _ = SetWindowPos(
            hwnd,
            Some(HWND_NOTOPMOST),
            0,
            0,
            0,
            0,
            SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
        );
    }
    set_transitions_disabled(hwnd, saved.transitions_disabled);
    match saved.layered {
        Some(layered) => {
            let _ = SetLayeredWindowAttributes(
                hwnd,
                COLORREF(layered.key),
                layered.alpha,
                LAYERED_WINDOW_ATTRIBUTES_FLAGS(layered.flags),
            );
        }
        None => {
            let _ = SetLayeredWindowAttributes(hwnd, COLORREF(0), 255, LWA_ALPHA);
        }
    }
    SetWindowLongW(hwnd, GWL_EXSTYLE, saved.ex_style as i32);
}

/// Give the foreground back to the window that had it when the app took it for itself.
/// Returns whether the foreground had to be returned.
unsafe fn give_foreground_back(window: HWND, before: HWND) -> bool {
    if before == window || GetForegroundWindow() != window {
        return false;
    }
    restore_foreground(before);
    true
}

/// Make `before` the foreground window again if it is still an ordinary visible window.
unsafe fn restore_foreground(before: HWND) -> bool {
    if before.0.is_null()
        || !IsWindow(Some(before)).as_bool()
        || IsIconic(before).as_bool()
        || !IsWindowVisible(before).as_bool()
        || GetForegroundWindow() == before
    {
        return false;
    }
    // The app that took the foreground is not this process: Windows may refuse a plain request.
    crate::focus::force_foreground_assisted(before);
    GetForegroundWindow() == before
}

/// Undoes the peek on every exit path, including a panic in the capture.
struct Ghost {
    saved: Saved,
    restored: bool,
    topmost_set: bool,
    done: bool,
}

impl Ghost {
    fn finish(&mut self, minimize: bool) {
        if self.done {
            return;
        }
        self.done = true;
        unsafe { undo(&self.saved, minimize && self.restored, self.topmost_set) };
        remove_journal();
    }
}

impl Drop for Ghost {
    fn drop(&mut self) {
        self.finish(true);
    }
}

/// Restore the windows of drivers that died during a peek. Called at start-up.
pub(crate) fn recover_stale() {
    let Ok(entries) = std::fs::read_dir(journal_dir()) else {
        return;
    };
    for entry in entries.flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        let Some(owner) = name
            .strip_prefix(JOURNAL_PREFIX)
            .and_then(|rest| rest.strip_suffix(".json"))
            .and_then(|pid| pid.parse::<u32>().ok())
        else {
            continue;
        };
        if owner == std::process::id() || process_is_alive(owner) {
            continue;
        }
        let path = entry.path();
        match std::fs::read(&path)
            .map_err(|error| error.to_string())
            .and_then(|bytes| {
                serde_json::from_slice::<Saved>(&bytes).map_err(|error| error.to_string())
            }) {
            Ok(saved) => unsafe {
                let foreground = GetForegroundWindow() == hwnd_of(saved.hwnd);
                undo(&saved, !foreground, true);
                tracing::warn!(
                    target: "cua-driver",
                    "minimized peek: undid a change left by driver {owner} on window 0x{:x}",
                    saved.hwnd
                );
            },
            Err(error) => tracing::warn!(
                target: "cua-driver",
                "minimized peek: ignoring an unreadable journal: {error}"
            ),
        }
        let _ = std::fs::remove_file(path);
    }
}

/// Restore the minimized window invisibly, let it paint, run `capture` on the ordinary
/// window, then minimize it again and undo every change. A refusal says why the window was
/// left untouched.
pub(crate) fn run<T>(
    hwnd: u64,
    capture: impl Fn() -> Result<T>,
    unpainted: impl Fn(&T) -> bool,
) -> Result<T> {
    let _one = ONE_PEEK.lock().unwrap_or_else(|poison| poison.into_inner());
    let window = hwnd_of(hwnd);
    unsafe {
        if !IsWindow(Some(window)).as_bool() {
            bail!("cannot capture minimized window 0x{hwnd:x}: it no longer exists");
        }
        if !IsIconic(window).as_bool() {
            bail!("cannot peek at window 0x{hwnd:x}: it is not minimized");
        }
        if IsHungAppWindow(window).as_bool() {
            bail!(
                "cannot capture minimized window 0x{hwnd:x}: its app is not responding, \
                 so it cannot be restored"
            );
        }
        let mut pid = 0u32;
        GetWindowThreadProcessId(window, Some(&mut pid));
        let original = ex_style(window);
        let layered = if original & WS_EX_LAYERED.0 != 0 {
            let mut key = COLORREF(0);
            let mut alpha = 255u8;
            let mut flags = LAYERED_WINDOW_ATTRIBUTES_FLAGS(0);
            GetLayeredWindowAttributes(window, Some(&mut key), Some(&mut alpha), Some(&mut flags))
                .map_err(|_| {
                    anyhow::anyhow!(
                        "cannot capture minimized window 0x{hwnd:x}: it draws with per-pixel \
                     alpha, which cannot be made invisible and restored exactly"
                    )
                })?;
            Some(Layered {
                key: key.0,
                alpha,
                flags: flags.0,
            })
        } else {
            None
        };
        let saved = Saved {
            hwnd,
            pid,
            ex_style: original,
            layered,
            transitions_disabled: read_transitions_disabled(window),
        };
        write_journal(&saved).context("cannot record the window state before changing it")?;
        let mut ghost = Ghost {
            saved,
            restored: false,
            topmost_set: false,
            done: false,
        };

        // 1. Invisible, click-through, never activated.
        SetWindowLongW(window, GWL_EXSTYLE, (original | GHOST_BITS) as i32);
        let applied = ex_style(window) & GHOST_BITS == GHOST_BITS;
        if !applied || SetLayeredWindowAttributes(window, COLORREF(0), 0, LWA_ALPHA).is_err() {
            ghost.finish(false);
            bail!(
                "cannot capture minimized window 0x{hwnd:x}: Windows refused to change its \
                 style (an elevated app or another desktop)"
            );
        }
        set_transitions_disabled(window, true);

        // 2. Restore without activation; stay on top so occlusion tracking keeps it visible.
        let foreground_before = GetForegroundWindow();
        let restored_at = Instant::now();
        let _ = ShowWindow(window, SW_SHOWNOACTIVATE);
        ghost.restored = true;
        while IsIconic(window).as_bool() {
            if restored_at.elapsed() > RESTORE_TIMEOUT {
                ghost.finish(true);
                bail!(
                    "cannot capture minimized window 0x{hwnd:x}: it did not restore \
                     within {} ms",
                    RESTORE_TIMEOUT.as_millis()
                );
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        if original & WS_EX_TOPMOST.0 == 0
            && SetWindowPos(
                window,
                Some(HWND_TOPMOST),
                0,
                0,
                0,
                0,
                SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
            )
            .is_ok()
        {
            ghost.topmost_set = true;
        }

        // 3. Let the app paint. Some apps activate themselves when restored: the foreground goes
        // back at once, so the human's keystrokes do not land in a transparent window.
        let mut foreground_returned = false;
        let settle_started = Instant::now();
        while settle_started.elapsed() < SETTLE {
            std::thread::sleep(Duration::from_millis(10));
            foreground_returned |= give_foreground_back(window, foreground_before);
        }
        foreground_returned |= give_foreground_back(window, foreground_before);
        let mut outcome = capture();
        // An app that was hidden for a while can need longer than the settle time for its
        // first frame; until then the capture shows its frame colour and nothing else.
        let mut repaint_waits = 0u32;
        while repaint_waits < MAX_REPAINT_WAITS && outcome.as_ref().map(&unpainted).unwrap_or(false)
        {
            repaint_waits += 1;
            std::thread::sleep(REPAINT_WAIT);
            foreground_returned |= give_foreground_back(window, foreground_before);
            outcome = capture();
        }
        let held = restored_at.elapsed();
        foreground_returned |= give_foreground_back(window, foreground_before);
        ghost.finish(true);
        // Minimizing an active window activates the next one in z-order, not the human's, and
        // an app that took the foreground once may take it again as its restore settles.
        if foreground_returned {
            for _ in 0..4 {
                restore_foreground(foreground_before);
                std::thread::sleep(Duration::from_millis(40));
            }
            restore_foreground(foreground_before);
        }
        foreground_returned |= give_foreground_back(window, foreground_before);
        tracing::debug!(
            target: "cua-driver",
            "minimized peek of 0x{hwnd:x}: held {held:?}, {repaint_waits} waits for a frame, \
             foreground returned {foreground_returned}, now {:?}, before {foreground_before:?}",
            GetForegroundWindow(),
        );
        outcome
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_journal_round_trips_every_field_needed_to_undo() {
        let saved = Saved {
            hwnd: 0x2ee154a,
            pid: 20228,
            ex_style: 0x0020_0100,
            layered: Some(Layered {
                key: 0x00ff_00ff,
                alpha: 200,
                flags: 2,
            }),
            transitions_disabled: true,
        };
        let bytes = serde_json::to_vec(&saved).unwrap();
        assert_eq!(serde_json::from_slice::<Saved>(&bytes).unwrap(), saved);
    }

    #[test]
    fn a_frame_of_one_colour_is_unpainted_but_any_content_is_not() {
        let flat = [214u8, 226, 251, 255].repeat(10_000);
        assert!(is_flat_frame(&flat));
        // A dark page with a few pixels of text is real content.
        let mut page = [16u8, 26, 50, 255].repeat(10_000);
        for pixel in page.chunks_exact_mut(4).take(200) {
            pixel.copy_from_slice(&[255, 255, 255, 255]);
        }
        assert!(!is_flat_frame(&page));
        assert!(!is_flat_frame(&[]));
        assert!(!is_flat_frame(&[1, 2, 3]));
    }
}
