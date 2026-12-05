// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Cua AI, Inc.

//! Background mouse injection via PostMessage.
//!
//! All clicks target the **deepest child** HWND at the click point
//! (via ChildWindowFromPointEx), so the message never reaches the top-level
//! chrome that would call SetForegroundWindow in response to WM_LBUTTONDOWN.

use anyhow::{anyhow, bail, Result};
use std::thread::sleep;
use std::time::{Duration, Instant};
use windows::core::{Error, Owned};
use windows::Win32::Foundation::{HANDLE, HWND, LPARAM, POINT, WPARAM};
use windows::Win32::Graphics::Gdi::{ClientToScreen, ScreenToClient};
use windows::Win32::System::Diagnostics::Debug::{self, GetThreadContext, CONTEXT};
use windows::Win32::System::Threading;
use windows::Win32::UI::Input::KeyboardAndMouse::{
    INPUT, INPUT_0, INPUT_MOUSE, MOUSEEVENTF_ABSOLUTE, MOUSEEVENTF_HWHEEL, MOUSEEVENTF_LEFTDOWN,
    MOUSEEVENTF_LEFTUP, MOUSEEVENTF_MIDDLEDOWN, MOUSEEVENTF_MIDDLEUP, MOUSEEVENTF_MOVE,
    MOUSEEVENTF_RIGHTDOWN, MOUSEEVENTF_RIGHTUP, MOUSEEVENTF_VIRTUALDESK, MOUSEEVENTF_WHEEL,
    MOUSEINPUT,
};
use windows::Win32::UI::WindowsAndMessaging::{
    ChildWindowFromPointEx, GetAncestor, GetClassLongPtrW, GetForegroundWindow, GetSystemMetrics,
    PostMessageW, SetCursorPos, CS_DBLCLKS, CWP_SKIPDISABLED, CWP_SKIPINVISIBLE,
    CWP_SKIPTRANSPARENT, GA_ROOT, GCL_STYLE, SM_CXVIRTUALSCREEN, SM_CYVIRTUALSCREEN,
    SM_XVIRTUALSCREEN, SM_YVIRTUALSCREEN, WM_LBUTTONDBLCLK, WM_LBUTTONDOWN, WM_LBUTTONUP,
    WM_MBUTTONDBLCLK, WM_MBUTTONDOWN, WM_MBUTTONUP, WM_MOUSEMOVE, WM_RBUTTONDBLCLK, WM_RBUTTONDOWN,
    WM_RBUTTONUP,
};

// Global pointer insertion has no supported receiver-read witness. Keep that
// uncertainty across calls; a later keyboard receipt cannot acknowledge it.
unsafe fn send_unconfirmed_input(events: &[INPUT], size: i32) -> u32 {
    let inserted = unsafe { crate::input::send_desktop_input(events, size) };
    if inserted > 0 {
        crate::focus_return::note_unconfirmed_input();
    }
    inserted
}

const MK_LBUTTON: u32 = 0x0001;
const MK_MBUTTON: u32 = 0x0010;
const MK_RBUTTON: u32 = 0x0002;

const CLICK_DELAY_MS: u64 = 35;

#[repr(C, align(16))]
struct AlignedContext(CONTEXT);

struct SuspendedThread(Owned<HANDLE>);

impl SuspendedThread {
    fn suspend(hwnd: HWND) -> windows::core::Result<Option<Self>> {
        let thread_id = unsafe { crate::input::GetWindowThreadProcessId(hwnd, None) };
        if thread_id == 0 || thread_id == unsafe { Threading::GetCurrentThreadId() } {
            return Ok(None);
        }
        let access = Threading::THREAD_SUSPEND_RESUME | Threading::THREAD_GET_CONTEXT;
        let Ok(handle) = (unsafe { Threading::OpenThread(access, false, thread_id) }) else {
            return Ok(None);
        };
        let handle = unsafe { Owned::new(handle) };
        if unsafe { Threading::SuspendThread(*handle) } == u32::MAX {
            return Ok(None);
        }
        let suspended = Self(handle);
        let mut context = AlignedContext(CONTEXT::default());
        #[cfg(target_arch = "x86_64")]
        {
            context.0.ContextFlags = Debug::CONTEXT_CONTROL_AMD64;
        }
        #[cfg(target_arch = "aarch64")]
        {
            context.0.ContextFlags = Debug::CONTEXT_CONTROL_ARM64;
        }
        if unsafe { GetThreadContext(*suspended.0, &mut context.0) }.is_err() {
            suspended.resume()?;
            return Ok(None);
        }
        Ok(Some(suspended))
    }

    fn resume(self) -> windows::core::Result<()> {
        if unsafe { Threading::ResumeThread(*self.0) } == u32::MAX {
            return Err(Error::from_win32());
        }
        drop(unsafe { std::ptr::read(&std::mem::ManuallyDrop::new(self).0) });
        Ok(())
    }
}

impl Drop for SuspendedThread {
    fn drop(&mut self) {
        unsafe { Threading::ResumeThread(*self.0) };
    }
}

fn posted_press_message(down: u32, double: u32, click_index: usize, wants_double: bool) -> u32 {
    if wants_double && click_index % 2 == 1 {
        double
    } else {
        down
    }
}

/// Walk from `root` down to the deepest visible child that contains
/// `screen_pt`.
///
/// Posting to the deepest child avoids the top-level window responding to
/// WM_LBUTTONDOWN by activating itself (focus-steal).
fn deepest_child(root: HWND, screen_pt: POINT) -> (HWND, POINT) {
    let mut current = root;
    for _ in 0..16 {
        let mut client = screen_pt;
        unsafe {
            let _ = ScreenToClient(current, &mut client);
        }
        let child = unsafe {
            ChildWindowFromPointEx(
                current,
                client,
                CWP_SKIPINVISIBLE | CWP_SKIPDISABLED | CWP_SKIPTRANSPARENT,
            )
        };
        // No deeper child, or same window, or outside root's subtree.
        if child.is_invalid() || child == current {
            break;
        }
        // Verify the child is actually a descendant of root.
        let is_child = unsafe { windows::Win32::UI::WindowsAndMessaging::IsChild(root, child) };
        if !is_child.as_bool() && child != root {
            break;
        }
        current = child;
    }
    // Return child-local client coordinates for `current`.
    let mut client = screen_pt;
    unsafe {
        let _ = ScreenToClient(current, &mut client);
    }
    (current, client)
}

// The LPARAM carries two signed words. Don't claim a visual receipt for a
// clipped coordinate, a failed mapping, a reparented window, or DPI virtualization.
fn posted_point_proven(root: HWND, target: HWND, client: POINT, screen: POINT) -> bool {
    if cua_driver_core::desktop_activity::current().is_none()
        || !crate::dpi::current_thread_uses_per_monitor_v2()
        || i16::try_from(client.x).is_err()
        || i16::try_from(client.y).is_err()
        || (target != root
            && !unsafe { windows::Win32::UI::WindowsAndMessaging::IsChild(root, target) }.as_bool())
    {
        return false;
    }
    let mut mapped = client;
    unsafe { ClientToScreen(target, &mut mapped) }.as_bool()
        && (mapped.x, mapped.y) == (screen.x, screen.y)
}

/// Post a click at **client-area** coordinates of `root_hwnd`.
///
/// Resolves to the deepest child HWND at the click point before posting,
/// so top-level browser/chrome windows don't activate in response.
pub fn post_click(root: u64, x: i32, y: i32, count: usize, button: &str) -> Result<()> {
    let root_hwnd = HWND(root as *mut _);

    // Convert root-local client → screen.
    let mut screen_pt = POINT { x, y };
    unsafe {
        let _ = ClientToScreen(root_hwnd, &mut screen_pt);
    }

    // Find deepest child and its local client coordinates.
    let (target, client) = deepest_child(root_hwnd, screen_pt);

    post_click_on(target, client.x, client.y, count, button, &[])
}

/// Post a click at **screen** coordinates, resolving the deepest child of
/// `root_hwnd` at that point.  Call this when you already have screen coords.
/// `modifiers` (ctrl, shift, alt, win) are held in the target thread's key state.
pub fn post_click_screen(
    root: u64,
    sx: i32,
    sy: i32,
    count: usize,
    button: &str,
    modifiers: &[&str],
) -> Result<()> {
    let root_hwnd = HWND(root as *mut _);
    let screen_pt = POINT { x: sx, y: sy };
    let (target, client) = deepest_child(root_hwnd, screen_pt);
    let proven = posted_point_proven(root_hwnd, target, client, screen_pt);
    post_click_on(target, client.x, client.y, count, button, modifiers)?;
    if proven && count > 0 && posted_point_proven(root_hwnd, target, client, screen_pt) {
        crate::desktop_activity::note_posted_pointer(sx, sy);
    }
    Ok(())
}

/// Prefix of the error when posted pointer input cannot reach the window at the point.
pub(crate) const POINTER_SURFACE_UNAVAILABLE: &str = "background_pointer_surface_unavailable";

/// XAML islands and UWP frames ignore posted pointer messages: their input stack
/// reads pointer input only from the system queue (LPT-1846: Notepad's menu bar,
/// Explorer's command bar, Paint's canvas, Windows Terminal, Calculator buttons).
/// Their elements still take UIA patterns, and keys posted to their input site.
fn refuses_posted_pointer(hwnd: HWND) -> Result<()> {
    let class = crate::input::delivery::read_class_name(hwnd.0 as u64);
    let island = class.ends_with("DesktopChildSiteBridge")
        || class.ends_with("DesktopWindowContentBridge")
        || matches!(
            class.as_str(),
            "InputSiteWindowClass"
                | "Windows.UI.Input.InputSite.WindowClass"
                | "Windows.UI.Core.CoreWindow"
                | "ApplicationFrameWindow"
                | "ApplicationFrameInputSinkWindow"
        );
    if island {
        bail!(
            "{POINTER_SURFACE_UNAVAILABLE}: the point is on a XAML or UWP surface ({class}), which \
             ignores pointer input sent to its window; nothing was sent"
        );
    }
    Ok(())
}

/// Internal: post click messages to `hwnd` using its own client coordinates.
fn post_click_on(
    hwnd: HWND,
    x: i32,
    y: i32,
    count: usize,
    button: &str,
    modifiers: &[&str],
) -> Result<()> {
    // UIPI check — Medium-IL daemon → High-IL target silently drops mouse
    // messages just like keyboard ones. Surface an actionable error before
    // PostMessage returns its misleading TRUE. See post_message_blocked_by_uipi.
    if let Some(msg) = crate::input::post_message_blocked_by_uipi(hwnd.0 as u64) {
        anyhow::bail!(msg);
    }
    refuses_posted_pointer(hwnd)?;

    let (down_msg, double_msg, up_msg, mk_flag) = match button {
        "right" => (WM_RBUTTONDOWN, WM_RBUTTONDBLCLK, WM_RBUTTONUP, MK_RBUTTON),
        "middle" => (WM_MBUTTONDOWN, WM_MBUTTONDBLCLK, WM_MBUTTONUP, MK_MBUTTON),
        _ => (WM_LBUTTONDOWN, WM_LBUTTONDBLCLK, WM_LBUTTONUP, MK_LBUTTON),
    };
    let lparam = make_lparam(x, y);
    let held_flags = crate::input::key_state::mouse_key_flags(modifiers);
    let wdown = WPARAM(mk_flag as usize | held_flags);
    let wup = WPARAM(held_flags);
    let held: Vec<u16> = modifiers
        .iter()
        .flat_map(|m| crate::input::key_state::modifier_keys(m).iter().copied())
        .collect();
    let mut held = crate::input::key_state::HeldKeys::hold(hwnd, &held)?;
    let wants_double = unsafe { (GetClassLongPtrW(hwnd, GCL_STYLE) as u32 & CS_DBLCLKS.0) != 0 };
    let prev_fg = unsafe { GetForegroundWindow() };
    let target_root = unsafe {
        let root = GetAncestor(hwnd, GA_ROOT);
        if root.0.is_null() {
            hwnd
        } else {
            root
        }
    };

    // Posted pointer messages are normally non-activating, but WebView hosts can
    // call SetForegroundWindow from their event handlers. Keep the top-level
    // categorically non-activatable until the complete burst has settled.
    let _noact = crate::input::NoActivateGuard::arm(hwnd);
    let unavailable = |error: Error| anyhow!("target thread: {error}");
    for i in 0..count {
        let press_msg = posted_press_message(down_msg, double_msg, i, wants_double);
        let suspended = SuspendedThread::suspend(hwnd).map_err(unavailable)?;
        let posted = unsafe {
            // WM_MOUSEMOVE first so hover state is correct before the click.
            PostMessageW(Some(hwnd), WM_MOUSEMOVE, wup, lparam)
                // Win32 controls do not infer a double-click from two posted DOWN
                // messages. The second press must use WM_*BUTTONDBLCLK.
                .and_then(|()| PostMessageW(Some(hwnd), press_msg, wdown, lparam))
                .and_then(|()| PostMessageW(Some(hwnd), up_msg, wup, lparam))
        };
        if let Some(suspended) = suspended {
            suspended.resume().map_err(unavailable)?;
        }
        posted?;
        if i + 1 < count {
            sleep(Duration::from_millis(80));
        }
    }
    // Held modifiers go up once the target processed the clicks.
    if let Some(keys) = held.as_mut() {
        keys.posted(3 * count);
    }
    drop(held);
    sleep(Duration::from_millis(50));
    unsafe {
        if !prev_fg.0.is_null()
            && prev_fg != target_root
            && GetForegroundWindow() == target_root
            && !crate::focus_return::has_unconfirmed_input()
        {
            crate::input::force_foreground_attached(prev_fg);
            sleep(Duration::from_millis(12));
            crate::input::force_foreground_attached(prev_fg);
        }
    }
    Ok(())
}

/// Post a press-drag-release gesture via PostMessage.
///
/// Coordinates are root-hwnd client-area relative.
#[allow(clippy::too_many_arguments)]
pub fn post_drag(
    hwnd: u64,
    from_x: i32,
    from_y: i32,
    to_x: i32,
    to_y: i32,
    duration_ms: u64,
    steps: usize,
    button: &str,
) -> Result<()> {
    let root = HWND(hwnd as *mut _);
    let (down_msg, up_msg, mk_flag) = match button {
        "right" => (WM_RBUTTONDOWN, WM_RBUTTONUP, MK_RBUTTON),
        "middle" => (WM_MBUTTONDOWN, WM_MBUTTONUP, MK_MBUTTON),
        _ => (WM_LBUTTONDOWN, WM_LBUTTONUP, MK_LBUTTON),
    };
    let wparam = WPARAM(mk_flag as usize);
    let steps = steps.max(1);
    let step_delay_ms = if steps > 1 {
        duration_ms / steps as u64
    } else {
        duration_ms
    };

    unsafe {
        PostMessageW(Some(root), down_msg, wparam, make_lparam(from_x, from_y))?;
    }
    sleep(Duration::from_millis(CLICK_DELAY_MS));

    for i in 1..=steps {
        let t = i as f64 / steps as f64;
        let ix = from_x + ((to_x - from_x) as f64 * t).round() as i32;
        let iy = from_y + ((to_y - from_y) as f64 * t).round() as i32;
        unsafe {
            PostMessageW(Some(root), WM_MOUSEMOVE, wparam, make_lparam(ix, iy))?;
        }
        if step_delay_ms > 0 {
            sleep(Duration::from_millis(step_delay_ms));
        }
    }

    unsafe {
        PostMessageW(Some(root), up_msg, WPARAM(0), make_lparam(to_x, to_y))?;
    }
    Ok(())
}

/// Press-drag-release via PostMessage, resolving the **deepest child** at the
/// drag-start screen point and posting in that child's client coordinates.
///
/// `post_drag` (above) posts to the top-level frame, so a child-windowed
/// control (a WinForms `Panel`, a Win32 child canvas, …) never sees the drag —
/// the frame gets messages over a region it doesn't own and ignores them. This
/// variant mirrors `post_click`: it hit-tests down to the deepest descendant
/// under the start point and targets that HWND for the whole gesture (a drag
/// stays within one control), with each point converted to the child's own
/// client space. Endpoints are given in **screen** coordinates.
#[allow(clippy::too_many_arguments)]
pub fn post_drag_screen(
    root: u64,
    sx_from: i32,
    sy_from: i32,
    sx_to: i32,
    sy_to: i32,
    duration_ms: u64,
    steps: usize,
    button: &str,
    modifiers: &[&str],
) -> Result<()> {
    let root_hwnd = HWND(root as *mut _);
    let (target, c_from) = deepest_child(
        root_hwnd,
        POINT {
            x: sx_from,
            y: sy_from,
        },
    );
    let mut c_to = POINT { x: sx_to, y: sy_to };
    unsafe {
        let _ = ScreenToClient(target, &mut c_to);
    }
    if let Some(msg) = crate::input::post_message_blocked_by_uipi(target.0 as u64) {
        anyhow::bail!(msg);
    }
    refuses_posted_pointer(target)?;
    let (down_msg, up_msg, mk_flag) = match button {
        "right" => (WM_RBUTTONDOWN, WM_RBUTTONUP, MK_RBUTTON),
        "middle" => (WM_MBUTTONDOWN, WM_MBUTTONUP, MK_MBUTTON),
        _ => (WM_LBUTTONDOWN, WM_LBUTTONUP, MK_LBUTTON),
    };
    let held_flags = crate::input::key_state::mouse_key_flags(modifiers);
    let wparam = WPARAM(mk_flag as usize | held_flags);
    let wfree = WPARAM(held_flags);
    let steps = steps.max(1);
    let step_delay_ms = if steps > 1 {
        duration_ms / steps as u64
    } else {
        duration_ms
    };
    let held: Vec<u16> = modifiers
        .iter()
        .flat_map(|m| crate::input::key_state::modifier_keys(m).iter().copied())
        .collect();
    let mut held = crate::input::key_state::HeldKeys::hold(target, &held)?;
    let prev_fg = unsafe { GetForegroundWindow() };
    let target_root = unsafe {
        let root = GetAncestor(target, GA_ROOT);
        if root.0.is_null() {
            target
        } else {
            root
        }
    };
    // An app that recently had real input may activate itself on a posted press.
    let _noact = crate::input::NoActivateGuard::arm(target);
    unsafe {
        // Pre-drag MOUSEMOVE (no buttons down yet) then DOWN at from.
        PostMessageW(
            Some(target),
            WM_MOUSEMOVE,
            wfree,
            make_lparam(c_from.x, c_from.y),
        )?;
        PostMessageW(
            Some(target),
            down_msg,
            wparam,
            make_lparam(c_from.x, c_from.y),
        )?;
    }
    sleep(Duration::from_millis(CLICK_DELAY_MS));
    for i in 1..=steps {
        let t = i as f64 / steps as f64;
        let ix = c_from.x + ((c_to.x - c_from.x) as f64 * t).round() as i32;
        let iy = c_from.y + ((c_to.y - c_from.y) as f64 * t).round() as i32;
        unsafe {
            PostMessageW(Some(target), WM_MOUSEMOVE, wparam, make_lparam(ix, iy))?;
        }
        if step_delay_ms > 0 {
            sleep(Duration::from_millis(step_delay_ms));
        }
    }
    let screen = POINT { x: sx_to, y: sy_to };
    let proven = posted_point_proven(root_hwnd, target, c_to, screen);
    unsafe {
        PostMessageW(Some(target), up_msg, wfree, make_lparam(c_to.x, c_to.y))?;
    }
    if proven {
        crate::desktop_activity::note_posted_pointer(sx_to, sy_to);
    }
    if let Some(keys) = held.as_mut() {
        keys.posted(steps + 3);
    }
    drop(held);
    sleep(Duration::from_millis(50));
    unsafe {
        if !prev_fg.0.is_null()
            && prev_fg != target_root
            && GetForegroundWindow() == target_root
            && !crate::focus_return::has_unconfirmed_input()
        {
            crate::input::force_foreground_attached(prev_fg);
            sleep(Duration::from_millis(12));
            crate::input::force_foreground_attached(prev_fg);
        }
    }
    Ok(())
}

/// Post wheel notches at a **screen** point to the deepest child of `root` there.
/// Positive `delta_y` scrolls content down, positive `delta_x` scrolls right, as in
/// `scroll_at`. The vertical axis goes first. The pointer and the foreground stay.
pub fn post_wheel_screen(root: u64, sx: i32, sy: i32, delta_x: i32, delta_y: i32) -> Result<()> {
    use windows::Win32::UI::WindowsAndMessaging::{WM_MOUSEHWHEEL, WM_MOUSEWHEEL};
    const WHEEL_DELTA: i32 = 120;
    let root_hwnd = HWND(root as *mut _);
    let screen = POINT { x: sx, y: sy };
    let (target, client) = deepest_child(root_hwnd, screen);
    let proven = i16::try_from(sx).is_ok()
        && i16::try_from(sy).is_ok()
        && posted_point_proven(root_hwnd, target, client, screen);
    if let Some(msg) = crate::input::post_message_blocked_by_uipi(target.0 as u64) {
        anyhow::bail!(msg);
    }
    refuses_posted_pointer(target)?;
    // Wheel messages carry screen coordinates.
    let lparam = make_lparam(sx, sy);
    let wheel = |message: u32, notches: i32, step: i32| -> Result<()> {
        for _ in 0..notches.unsigned_abs() {
            let delta = (step * notches.signum()) as i16 as u16 as usize;
            unsafe {
                PostMessageW(Some(target), message, WPARAM(delta << 16), lparam)?;
            }
            sleep(Duration::from_millis(10));
        }
        Ok(())
    };
    // Windows counts a wheel turn away from the user (content up) as positive.
    wheel(WM_MOUSEWHEEL, delta_y, -WHEEL_DELTA)?;
    wheel(WM_MOUSEHWHEEL, delta_x, WHEEL_DELTA)?;
    if proven && (delta_x != 0 || delta_y != 0) {
        crate::desktop_activity::note_posted_pointer(sx, sy);
    }
    Ok(())
}

/// Pack two 16-bit integers into a LPARAM (low word = x, high word = y).
///
/// Delegates the bit-math to [`crate::lparam::pack_xy`] so the
/// receiver-side `GET_X_LPARAM` / `GET_Y_LPARAM` sign-extension contract is
/// covered by cross-platform unit tests (see #1979's audit: the PostMessage
/// path packing was a suspect for the multi-monitor wrong-screen symptom,
/// turned out to be correct, and now has regression coverage).
///
/// On the (currently unreachable) out-of-range path we log + clamp rather
/// than panic — every existing call site passes post-`ScreenToClient`
/// window-local coords that fit in `i16` by construction, but if a future
/// caller passes a raw screen coord on a >32k-px virtual desktop, clamping
/// is at least visible in the log instead of silently wrapping.
fn make_lparam(x: i32, y: i32) -> LPARAM {
    match crate::lparam::pack_xy(x, y) {
        Ok(packed) => LPARAM(packed as isize),
        Err(err) => {
            tracing::warn!(
                target: "click",
                "make_lparam: {err}; clamping to i16 range. \
                 If you see this, the caller is passing non-window-local coords."
            );
            let clamp = |v: i32| v.clamp(i16::MIN as i32, i16::MAX as i32);
            let cx = clamp(x);
            let cy = clamp(y);
            let packed =
                crate::lparam::pack_xy(cx, cy).expect("clamped values always fit in i16 range");
            LPARAM(packed as isize)
        }
    }
}

/// Returns `true` when `hwnd` is a top-level frame of a Chromium-based browser
/// — Edge, Chrome, Brave, Vivaldi, Opera, Chromium, Arc, Thorium, Iridium,
/// Yandex, or any other Chromium-derivative. Matches by window class name,
/// which is stable across versions and consistent across Chromium forks.
///
/// Chromium uses the window class `Chrome_WidgetWin_1` (or `Chrome_WidgetWin_0`
/// for in-process child frames; both should be treated the same way). Electron
/// apps that embed Chromium also use this class, so Electron app coord clicks
/// will route through the SendInput path too — that's intentional, same root
/// cause (#1623).
///
/// Cheap call: one `GetClassNameW` to a 32-char buffer + a `matches!` against
/// the known prefixes. Suitable to call inline in the click dispatch hot path.
pub fn is_chromium_target_window(hwnd: u64) -> bool {
    use windows::Win32::UI::WindowsAndMessaging::GetClassNameW;
    if hwnd == 0 {
        tracing::debug!(target: "click", "is_chromium_target_window: hwnd=0 short-circuit");
        return false;
    }
    let mut buf = [0u16; 64];
    let n = unsafe { GetClassNameW(HWND(hwnd as *mut _), &mut buf) };
    if n <= 0 {
        tracing::debug!(
            target: "click",
            "is_chromium_target_window: GetClassNameW returned {n} for hwnd=0x{hwnd:x}"
        );
        return false;
    }
    let class_name = String::from_utf16_lossy(&buf[..n as usize]);
    // Chromium-family classes. Match by prefix because Chromium suffixes a
    // 0/1 digit; future Chromium forks may use other suffixes.
    let is_chromium = class_name.starts_with("Chrome_WidgetWin_")
        // Electron sometimes uses CefBrowserWindow or similar — be permissive.
        || class_name.starts_with("CefBrowser");
    tracing::debug!(
        target: "click",
        "is_chromium_target_window: hwnd=0x{hwnd:x} class={class_name:?} → {is_chromium}"
    );
    is_chromium
}

/// Return true when `hwnd` hosts a Chromium/WebView2 renderer child even if
/// its own top-level class is framework-specific (for example a Tauri host).
/// Keep this separate from [`is_chromium_target_window`]: embedded WebView2
/// surfaces support some UIA/top-level background routes that direct Chromium
/// frames do not, so delivery policy needs to distinguish the two shapes.
pub fn has_chromium_descendant(hwnd: u64) -> bool {
    use windows::core::BOOL;
    use windows::Win32::Foundation::{FALSE, LPARAM, TRUE};
    use windows::Win32::UI::WindowsAndMessaging::{EnumChildWindows, GetClassNameW};

    if hwnd == 0 {
        return false;
    }
    struct Scan {
        found: bool,
    }
    unsafe extern "system" fn child_cb(child: HWND, lparam: LPARAM) -> BOOL {
        let scan = &mut *(lparam.0 as *mut Scan);
        let mut buf = [0u16; 64];
        let n = GetClassNameW(child, &mut buf);
        if n > 0 {
            let class = String::from_utf16_lossy(&buf[..n as usize]);
            if class.starts_with("Chrome_WidgetWin_") || class.starts_with("CefBrowser") {
                scan.found = true;
                return FALSE;
            }
        }
        TRUE
    }

    let mut scan = Scan { found: false };
    unsafe {
        let _ = EnumChildWindows(
            Some(HWND(hwnd as *mut _)),
            Some(child_cb),
            LPARAM(&mut scan as *mut Scan as isize),
        );
    }
    scan.found
}

/// Click at **screen** coordinates `(sx, sy)` via `SendInput` against the
/// system input queue, briefly focusing `target` so the click lands there.
///
/// Why this exists alongside `post_click_screen`: PostMessage(WM_LBUTTONDOWN)
/// to Chromium-based browsers' top-level frame HWND (or Chrome_RenderWidgetHostHWND
/// descendant) doesn't fire DOM `onclick` / `mousedown` handlers. Chromium's
/// input thread architecture requires events with `SendInput`-queue origin —
/// the same constraint that broke modifier-state hotkey delivery (#1614/#1618)
/// applies to coord clicks on Chromium content (#1623).
///
/// `SendInput` puts the synthetic mouse events on the **system input queue**,
/// where Chromium's input filter accepts them. The trade-off is a brief
/// foreground swap + visible cursor jump. This legacy non-activating route
/// refuses before input because it cannot safely undo its pointer and z-order
/// changes without a receiver-read witness.
///
/// UIAccess constraint: `SetForegroundWindow` is restricted from non-UIAccess
/// processes when not driven by user input. The `cua-driver-uia` worker runs
/// at UIAccess integrity precisely so this restriction is lifted; outside the
/// worker, the foreground swap may silently fail and SendInput land on the
/// wrong window. Callers should funnel Chromium coord clicks through the
/// uia worker (the MCP proxy already prefers the uia pipe over the regular
/// pipe when both are running).
pub fn send_click_synthesized(
    target: u64,
    sx: i32,
    sy: i32,
    count: usize,
    button: &str,
) -> Result<()> {
    send_click_synthesized_mods(target, sx, sy, count, button, &[])
}

/// Like [`send_click_synthesized`] but HOLDS the named modifier keys
/// (cmd/shift/option/ctrl) for the duration of the click: modifier-down via
/// SendInput before the click sequence, modifier-up after. Mirrors the macOS
/// click `modifier` surface. Only this SendInput (foreground / desktop-scope)
/// path can carry modifiers — the background UIA-Invoke and PostMessage paths
/// have no keyboard state to hold them, so a `modifier` passed to a background
/// pixel/element click is necessarily ignored on those rungs.
pub fn send_click_synthesized_mods(
    _target: u64,
    _sx: i32,
    _sy: i32,
    _count: usize,
    _button: &str,
    _modifiers: &[&str],
) -> Result<()> {
    bail!(
        "background_unavailable: non-activating SendInput would change pointer and z-order \
         without a receiver-read witness for safe restoration. No input was sent; use \
         delivery_mode:\"foreground\"."
    )
}

/// SendInput click for an explicit foreground request. Unlike the historical
/// z-order-assisted path, this activates the target and does not add
/// `WS_EX_NOACTIVATE`, so retained-mode frameworks such as WPF process the
/// system-queue pointer event. The caller owns any later foreground restore.
///
/// Returns the window of the target's process that took the foreground when
/// the click closed the target, such as OK in a dialog; `None` when the target
/// or one of its owned windows stays in front.
pub fn send_click_synthesized_active_mods(
    target: u64,
    sx: i32,
    sy: i32,
    count: usize,
    button: &str,
    modifiers: &[&str],
) -> Result<ClickReceipt> {
    send_click_synthesized_mods_impl(target, sx, sy, count, button, modifiers)
}

/// Explicit desktop clicks leave the hardware cursor at the requested point.
pub fn send_click_synthesized_desktop_mods(
    target: u64,
    sx: i32,
    sy: i32,
    count: usize,
    button: &str,
    modifiers: &[&str],
) -> Result<()> {
    send_click_synthesized_mods_impl(target, sx, sy, count, button, modifiers).map(|_| ())
}

/// What a foreground click reports.
#[derive(Clone, Copy, Debug)]
pub struct ClickReceipt {
    /// The window of the target's process that took the foreground when the click closed
    /// the target, such as OK in a dialog.
    pub after: Option<u64>,
    /// `Drained` when the target's input thread was seen reading every inserted event.
    pub read: cua_driver_core::protocol::InputReadCompletion,
}

/// How long one press or release may take to be read by the target.
const CLICK_READ_TIMEOUT: Duration = Duration::from_millis(1000);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum PhaseRead {
    Observed,
    Unobservable,
    TimedOut,
    Lost,
}

impl PhaseRead {
    fn can_continue(self) -> bool {
        matches!(self, Self::Observed | Self::Unobservable)
    }

    fn final_release_inserted(self, foreground_valid: bool) -> bool {
        foreground_valid && self != Self::Lost
    }
}

#[cfg(test)]
mod phase_read_tests {
    use super::PhaseRead;

    #[test]
    fn only_a_final_release_can_finish_after_an_unread_timeout() {
        assert!(!PhaseRead::TimedOut.can_continue());
        assert!(PhaseRead::TimedOut.final_release_inserted(true));
        assert!(!PhaseRead::TimedOut.final_release_inserted(false));
        assert!(!PhaseRead::Lost.final_release_inserted(true));
        assert!(PhaseRead::Observed.can_continue());
        assert!(PhaseRead::Unobservable.can_continue());
    }
}

/// Watches a foreground click being read by the target's input thread. Attached to that
/// thread, the shared key state shows a mouse button or a modifier as down once the thread
/// has read its press and as up once it has read its release. Events are inserted one phase
/// at a time; when a phase is not seen in time, the rest of the click is unconfirmed input.
struct ClickWitness {
    attachment: Option<crate::input::keyboard::InputQueueAttachment>,
    button: u16,
    modifiers: Vec<u16>,
    inserted: bool,
    target: crate::win32::ForegroundTarget,
}

impl ClickWitness {
    fn start(
        enabled: bool,
        target: crate::win32::ForegroundTarget,
        button: &str,
        modifiers: Vec<u16>,
    ) -> Self {
        use windows::Win32::UI::Input::KeyboardAndMouse::{VK_LBUTTON, VK_MBUTTON, VK_RBUTTON};
        use windows::Win32::UI::WindowsAndMessaging::SM_SWAPBUTTON;
        // With swapped buttons, the physical left button is the logical right one.
        let swapped = unsafe { GetSystemMetrics(SM_SWAPBUTTON) } != 0;
        let button = match (button, swapped) {
            ("middle", _) => VK_MBUTTON.0,
            ("right", false) | ("left", true) => VK_RBUTTON.0,
            ("right", true) => VK_LBUTTON.0,
            _ => VK_LBUTTON.0,
        };
        let mut witness = Self {
            attachment: None,
            button,
            modifiers,
            inserted: false,
            target,
        };
        if !enabled {
            return witness;
        }
        let foreground = unsafe { GetForegroundWindow() };
        // Attaching to an input queue before the target thread processes
        // activation can prevent that same activation from being delivered.
        if !crate::input::keyboard::wait_for_thread_activation(
            foreground,
            Duration::from_millis(500),
        ) || unsafe { GetForegroundWindow() } != foreground
        {
            return witness;
        }
        witness.attachment = crate::input::keyboard::InputQueueAttachment::attach(foreground);
        // A button or key that is already down cannot show this click's press.
        let all_up = crate::input::keyboard::keyboard_state().is_some_and(|state| {
            std::iter::once(witness.button)
                .chain(witness.modifiers.iter().copied())
                .all(|key| state[key as usize] & 0x80 == 0)
        });
        if !all_up {
            witness.attachment = None;
        }
        witness
    }

    /// Refuse any new press or movement after another window takes the
    /// foreground. Owned releases remain allowed so inputs cannot stay held.
    fn insert(&mut self, events: &[INPUT], release: bool) -> u32 {
        let actual = unsafe { GetForegroundWindow() }.0 as usize as u64;
        if !release && !crate::win32::foreground_matches_target_or_owned_window(self.target, actual)
        {
            self.give_up();
            return 0;
        }
        let size = std::mem::size_of::<INPUT>() as i32;
        if self.attachment.is_none() {
            let sent = unsafe { send_unconfirmed_input(events, size) };
            self.inserted |= sent > 0;
            return sent;
        }
        let sent = unsafe { crate::input::send_desktop_input(events, size) };
        self.inserted |= sent > 0;
        sent
    }

    /// Distinguish an unread timeout from a lost reader so the final inserted
    /// release can remain unobservable without allowing more input to follow it.
    fn await_keys(&mut self, keys: &[u16], down: bool) -> PhaseRead {
        if self.attachment.is_none() || keys.is_empty() {
            return PhaseRead::Unobservable;
        }
        let deadline = Instant::now() + CLICK_READ_TIMEOUT;
        loop {
            let attachment = self.attachment.as_ref().expect("checked above");
            attachment.idle(Duration::ZERO);
            let foreground = unsafe { GetForegroundWindow() };
            if !attachment.matches_foreground(foreground) || !attachment.has_no_misrouted_input() {
                self.give_up();
                return PhaseRead::Lost;
            }
            if let Some(state) = crate::input::keyboard::keyboard_state() {
                if keys
                    .iter()
                    .all(|key| (state[*key as usize] & 0x80 != 0) == down)
                {
                    return PhaseRead::Observed;
                }
            }
            if Instant::now() >= deadline {
                self.give_up();
                return PhaseRead::TimedOut;
            }
            sleep(Duration::from_millis(1));
        }
    }

    fn await_button(&mut self, down: bool) -> PhaseRead {
        let button = [self.button];
        self.await_keys(&button, down)
    }

    fn await_modifiers(&mut self, down: bool) -> PhaseRead {
        let modifiers = std::mem::take(&mut self.modifiers);
        let observed = self.await_keys(&modifiers, down);
        self.modifiers = modifiers;
        observed
    }

    fn foreground_valid(&self) -> bool {
        let actual = unsafe { GetForegroundWindow() }.0 as usize as u64;
        crate::win32::foreground_matches_target_or_owned_window(self.target, actual)
    }

    /// The witness lost sight of the click: what it inserted is unconfirmed from now on.
    fn give_up(&mut self) {
        if self.attachment.take().is_some() && self.inserted {
            crate::focus_return::note_unconfirmed_input();
        }
    }

    fn finish(mut self) -> cua_driver_core::protocol::InputReadCompletion {
        use cua_driver_core::protocol::InputReadCompletion;
        let read = if self.attachment.is_some() && self.inserted {
            InputReadCompletion::Drained
        } else if self.inserted || self.attachment.is_none() {
            InputReadCompletion::Unobservable
        } else {
            InputReadCompletion::NotSent
        };
        self.attachment = None;
        read
    }
}

/// A completed final click may dismiss a window without an owner. This
/// observes a transition, not whether the input was read.
fn completed_click_dismissed(
    final_click: bool,
    target_closed: bool,
    accepted_after_click: bool,
) -> bool {
    final_click && target_closed && accepted_after_click
}

fn final_click_dismissed(
    target: crate::win32::ForegroundTarget,
    target_hwnd: u64,
    actual: u64,
    final_click: bool,
) -> bool {
    completed_click_dismissed(
        final_click,
        crate::win32::window_closed_or_hidden(target_hwnd),
        crate::win32::foreground_after_click_matches(target, actual),
    )
}

#[cfg(test)]
mod completed_click_dismissed_tests {
    use super::completed_click_dismissed;

    #[test]
    fn only_a_completed_final_click_can_accept_a_dismissed_target() {
        assert!(completed_click_dismissed(true, true, true));
        assert!(!completed_click_dismissed(false, true, true));
        assert!(!completed_click_dismissed(true, false, true));
        assert!(!completed_click_dismissed(true, true, false));
    }
}

fn send_click_synthesized_mods_impl(
    target: u64,
    sx: i32,
    sy: i32,
    count: usize,
    button: &str,
    modifiers: &[&str],
) -> Result<ClickReceipt> {
    crate::human_input::check().map_err(anyhow::Error::msg)?;
    let target = HWND(target as *mut _);
    if target.0.is_null() {
        bail!("invalid target hwnd");
    }
    if let Some(msg) = crate::input::post_message_blocked_by_uipi(target.0 as u64) {
        // Same UIPI defense as PostMessage path — SendInput from non-UIAccess
        // would fail just as silently as PostMessage when target is at higher
        // integrity. Surface the diagnostic early.
        bail!(msg);
    }

    let (down_flag, up_flag) = match button {
        "right" => (MOUSEEVENTF_RIGHTDOWN, MOUSEEVENTF_RIGHTUP),
        "middle" => (MOUSEEVENTF_MIDDLEDOWN, MOUSEEVENTF_MIDDLEUP),
        _ => (MOUSEEVENTF_LEFTDOWN, MOUSEEVENTF_LEFTUP),
    };

    // Convert screen pixel coords to normalized absolute coords spanning the
    // virtual desktop (0..65535 across the union of all monitors). This is
    // what `MOUSEEVENTF_ABSOLUTE | MOUSEEVENTF_VIRTUALDESK` expects.
    //
    // Without VIRTUALDESK the coords are relative to the primary monitor only;
    // multi-monitor setups would misroute. Better to always use VIRTUALDESK.
    //
    // Math lives in `crate::virtualdesk` so it can be unit-tested cross-platform
    // (no Win32 runtime required) — see issue #1979 for the negative-offset
    // multi-monitor case the tests there pin down.
    let (vd_x, vd_y) = unsafe {
        (
            GetSystemMetrics(SM_XVIRTUALSCREEN),
            GetSystemMetrics(SM_YVIRTUALSCREEN),
        )
    };
    let (vd_w, vd_h) = unsafe {
        (
            GetSystemMetrics(SM_CXVIRTUALSCREEN).max(1),
            GetSystemMetrics(SM_CYVIRTUALSCREEN).max(1),
        )
    };
    let (norm_x, norm_y) =
        crate::virtualdesk::to_virtualdesk_absolute(sx, sy, vd_x, vd_y, vd_w, vd_h);

    let move_input = INPUT {
        r#type: INPUT_MOUSE,
        Anonymous: INPUT_0 {
            mi: MOUSEINPUT {
                dx: norm_x,
                dy: norm_y,
                mouseData: 0,
                dwFlags: MOUSEEVENTF_MOVE | MOUSEEVENTF_ABSOLUTE | MOUSEEVENTF_VIRTUALDESK,
                time: 0,
                dwExtraInfo: 0,
            },
        },
    };
    let down_input = INPUT {
        r#type: INPUT_MOUSE,
        Anonymous: INPUT_0 {
            mi: MOUSEINPUT {
                dx: 0,
                dy: 0,
                mouseData: 0,
                dwFlags: down_flag,
                time: 0,
                dwExtraInfo: 0,
            },
        },
    };
    let up_input = INPUT {
        r#type: INPUT_MOUSE,
        Anonymous: INPUT_0 {
            mi: MOUSEINPUT {
                dx: 0,
                dy: 0,
                mouseData: 0,
                dwFlags: up_flag,
                time: 0,
                dwExtraInfo: 0,
            },
        },
    };

    unsafe {
        if !crate::input::force_foreground_assisted(target).0 {
            let actual = GetForegroundWindow();
            bail!(
                "foreground_unavailable: Windows did not activate exact target HWND {:?} \
                 (actual foreground HWND {:?}); no mouse input was sent",
                target.0,
                actual.0
            );
        }
        let Some(foreground_target) =
            crate::win32::capture_foreground_target(target.0 as usize as u64)
        else {
            bail!(
                "foreground_unavailable: exact target HWND {:?} disappeared before mouse \
                 input could be sent",
                target.0
            );
        };

        // Hold modifier keys (ctrl/shift/alt/win) across the click — the macOS
        // `modifier` surface. Pressed via the system input queue so apps that
        // poll GetKeyState (WPF, Chromium) observe the held state, then released
        // after the click loop below.
        let (mod_downs, _) = crate::input::keyboard::modifier_hold_inputs(modifiers);
        // After the target is raised, a window still on top at the point would take the press.
        let occluded = crate::input::occlusion::check_point(target.0 as usize as u64, sx, sy).err();
        // Read witness: attached to the target's input thread, its key state shows a button or a
        // key as down once the thread has read the press, and as up once it has read the release.
        // While every phase is seen, the inserted click is read and the foreground can go back.
        let mut witness = ClickWitness::start(
            occluded.is_none(),
            foreground_target,
            button,
            modifiers
                .iter()
                .filter_map(|name| {
                    crate::input::key_state::modifier_keys(name)
                        .first()
                        .copied()
                })
                .collect(),
        );
        let mut sent_ok = true;
        let mut held_modifiers = 0;
        if occluded.is_none() && !mod_downs.is_empty() {
            let sent = witness.insert(&mod_downs, false);
            held_modifiers = sent as usize;
            sent_ok = held_modifiers == mod_downs.len();
            sent_ok &= witness.await_modifiers(true).can_continue();
            sleep(Duration::from_millis(5));
        }

        let count = count.max(1);
        let mut button_held = false;
        for i in 0..count {
            if !sent_ok || occluded.is_some() {
                break;
            }
            // Only the move record carries absolute coordinates. Button-only
            // records act at the current pointer position; adding ABSOLUTE to
            // them can prevent retained-mode controls from seeing the press.
            // XAML popups (WinUI flyouts and menus) ignore a press that arrives in
            // the same batch as the pointer entering them: let the move and the
            // press each be processed before the next event.
            let mut sent = 0;
            // A press needs 30 ms after the pointer arrives; the release only needs to be
            // a separate, later event.
            for (index, event) in [move_input, down_input, up_input].iter().enumerate() {
                if index > 0 {
                    sleep(Duration::from_millis(if index == 1 { 30 } else { 15 }));
                }
                let inserted = witness.insert(std::slice::from_ref(event), index == 2);
                sent += inserted;
                if inserted == 0 {
                    break;
                }
                if index == 1 {
                    crate::desktop_activity::note_pointer_arrival(sx, sy);
                    button_held = true;
                    if !witness.await_button(true).can_continue() {
                        sent_ok = false;
                        break;
                    }
                } else if index == 2 {
                    button_held = false;
                    let phase = witness.await_button(false);
                    if !phase.can_continue() {
                        if i + 1 == count
                            && phase.final_release_inserted(witness.foreground_valid())
                        {
                            break;
                        }
                        // A completed click may close its target and hand focus
                        // to another window in the same app. It is successful
                        // but unobservable and may not restore the old focus.
                        let actual = GetForegroundWindow().0 as usize as u64;
                        if !final_click_dismissed(
                            foreground_target,
                            target.0 as usize as u64,
                            actual,
                            i + 1 == count,
                        ) && (i + 1 != count
                            || (crate::win32::window_owner_pid(target.0 as usize as u64).is_some()
                                && !foreground_target
                                    .is_same_live_window(target.0 as usize as u64))
                            || !crate::win32::foreground_after_target_closed(
                                foreground_target,
                                actual,
                            ))
                        {
                            sent_ok = false;
                        }
                        break;
                    }
                }
            }
            if sent != 3 || !sent_ok {
                sent_ok = false;
                break;
            }
            if i + 1 < count {
                sleep(Duration::from_millis(80));
            }
        }

        if button_held {
            // The normal UP inserted nothing; clean up only our inserted DOWN.
            let _ = send_unconfirmed_input(&[up_input], std::mem::size_of::<INPUT>() as i32);
        }
        sent_ok &= crate::input::keyboard::release_inserted_keys(&mod_downs, held_modifiers);
        if held_modifiers > 0 {
            let phase = witness.await_modifiers(false);
            sent_ok &= phase.final_release_inserted(witness.foreground_valid());
        }
        let read = witness.finish();

        // SendInput success confirms insertion, not receiver retrieval. Without a
        // complete read witness, pointer and foreground stay with the target: a
        // timed restore can divert the queued release.
        if let Some(occluded) = occluded {
            return Err(occluded.into());
        }

        if !sent_ok {
            bail!(
                "Foreground click stopped because the target lost foreground, input was not \
                 fully inserted, or the established reader did not confirm a phase. Some input \
                 may already have been delivered; owned releases were attempted. Inspect the \
                 target before retrying."
            );
        }
        let snapshot = foreground_target;
        // A click that closes its target hands the foreground to another window of
        // its app; Windows may take a few milliseconds to do so. This observes the
        // post-click window identity; it does not confirm receiver retrieval.
        let deadline = Instant::now() + Duration::from_millis(300);
        loop {
            let actual = GetForegroundWindow().0 as usize as u64;
            if final_click_dismissed(snapshot, target.0 as usize as u64, actual, true) {
                crate::focus_return::note_unconfirmed_input();
                return Ok(ClickReceipt {
                    after: (actual != 0).then_some(actual),
                    read: crate::typing_turn::TypingTurn::Unobservable,
                });
            }
            if (crate::win32::window_owner_pid(target.0 as usize as u64).is_none()
                || snapshot.is_same_live_window(target.0 as usize as u64))
                && crate::win32::foreground_after_target_closed(snapshot, actual)
            {
                // A successor window never supplies a restoration receipt.
                if read == crate::typing_turn::TypingTurn::Drained {
                    crate::focus_return::note_unconfirmed_input();
                }
                return Ok(ClickReceipt {
                    after: Some(actual),
                    read: crate::typing_turn::TypingTurn::Unobservable,
                });
            }
            if crate::win32::foreground_matches_target_or_owned_window(snapshot, actual) {
                return Ok(ClickReceipt { after: None, read });
            }
            if Instant::now() >= deadline {
                bail!(
                    "foreground_unavailable: exact target HWND {:?}, a verified same-process \
                     post-action window or a window embedded in the target was not \
                     foreground after the click \
                     (actual foreground HWND 0x{actual:x})",
                    target.0
                );
            }
            sleep(Duration::from_millis(10));
        }
    }
}

/// A foreground click's result with its receipt: the window that took the foreground
/// (see [`note_foreground_after`]) and, when the target was seen reading every inserted
/// event, the read evidence that lets focus return hand the foreground back.
pub fn note_click_receipt(
    result: cua_driver_core::protocol::ToolResult,
    receipt: ClickReceipt,
) -> cua_driver_core::protocol::ToolResult {
    let result = note_foreground_after(result, receipt.after);
    if receipt.read == cua_driver_core::protocol::InputReadCompletion::Drained {
        crate::typing_turn::completion_result(result, receipt.read)
    } else {
        result
    }
}

/// Adds the window that took the foreground after a click closed its target to
/// the click's result: `foreground_after` in its structured content and a line
/// of its text.
pub fn note_foreground_after(
    result: cua_driver_core::protocol::ToolResult,
    after: Option<u64>,
) -> cua_driver_core::protocol::ToolResult {
    let Some(hwnd) = after else {
        return result;
    };
    let title = crate::input::occlusion::window_title(hwnd);
    let mut result = result;
    let mut structured = result
        .structured_content
        .take()
        .unwrap_or_else(|| serde_json::json!({}));
    if let Some(object) = structured.as_object_mut() {
        object.insert(
            "foreground_after".into(),
            serde_json::json!({
                "window_id": hwnd,
                "pid": crate::win32::window_owner_pid(hwnd),
                "title": title,
            }),
        );
    }
    result.structured_content = Some(structured);
    result
        .content
        .push(cua_driver_core::protocol::Content::text(format!(
            "The click closed its target; window {hwnd} of the same process is now in front: {}.",
            serde_json::to_string(&title).unwrap_or_default()
        )));
    result
}

/// Press-hold-move-release drag via `SendInput`.
///
/// Both the desktop and explicit-window routes retain this fork's exact-target
/// activation and press-point ownership checks. Moves use `SendInput` alone:
/// warping the pointer ahead of its move event can make canvas strokes empty.
/// Neither route restores the pointer or foreground after the gesture.
///
/// `modifiers` (ctrl/shift/alt/win) are held through the system input queue
/// from before the press until after the release, so targets that read live
/// key state (WPF `Keyboard.Modifiers`, Excel's Ctrl-drag copy) see a
/// modified drag.
#[allow(clippy::too_many_arguments)]
pub fn send_drag_synthesized(
    target: u64,
    sx_from: i32,
    sy_from: i32,
    sx_to: i32,
    sy_to: i32,
    duration_ms: u64,
    steps: usize,
    button: &str,
    modifiers: &[&str],
) -> Result<cua_driver_core::protocol::InputReadCompletion> {
    crate::human_input::check().map_err(anyhow::Error::msg)?;
    let target = HWND(target as *mut _);
    if target.0.is_null() {
        bail!("invalid target hwnd");
    }
    if let Some(msg) = crate::input::post_message_blocked_by_uipi(target.0 as u64) {
        bail!(msg);
    }

    let (down_flag, up_flag) = match button {
        "right" => (MOUSEEVENTF_RIGHTDOWN, MOUSEEVENTF_RIGHTUP),
        "middle" => (MOUSEEVENTF_MIDDLEDOWN, MOUSEEVENTF_MIDDLEUP),
        _ => (MOUSEEVENTF_LEFTDOWN, MOUSEEVENTF_LEFTUP),
    };
    let (mod_downs, _) = crate::input::keyboard::modifier_hold_inputs(modifiers);

    let (vd_x, vd_y, vd_w, vd_h) = unsafe {
        (
            GetSystemMetrics(SM_XVIRTUALSCREEN),
            GetSystemMetrics(SM_YVIRTUALSCREEN),
            GetSystemMetrics(SM_CXVIRTUALSCREEN).max(1),
            GetSystemMetrics(SM_CYVIRTUALSCREEN).max(1),
        )
    };
    let norm = |sx: i32, sy: i32| -> (i32, i32) {
        crate::virtualdesk::to_virtualdesk_absolute(sx, sy, vd_x, vd_y, vd_w, vd_h)
    };
    let make_input = |dx: i32, dy: i32, flags| INPUT {
        r#type: INPUT_MOUSE,
        Anonymous: INPUT_0 {
            mi: MOUSEINPUT {
                dx,
                dy,
                mouseData: 0,
                dwFlags: flags | MOUSEEVENTF_ABSOLUTE | MOUSEEVENTF_VIRTUALDESK,
                time: 0,
                dwExtraInfo: 0,
            },
        },
    };

    let steps = steps.max(1);
    let step_delay_ms = if steps > 1 {
        duration_ms / steps as u64
    } else {
        0
    };

    // Button records carry no coordinates: they act where the pointer is, like a real mouse.
    let button_input = |flags| INPUT {
        r#type: INPUT_MOUSE,
        Anonymous: INPUT_0 {
            mi: MOUSEINPUT {
                dx: 0,
                dy: 0,
                mouseData: 0,
                dwFlags: flags,
                time: 0,
                dwExtraInfo: 0,
            },
        },
    };
    let release_modifiers =
        || crate::input::keyboard::release_inserted_keys(&mod_downs, mod_downs.len());

    unsafe {
        if !crate::input::force_foreground_assisted(target).0 {
            bail!(
                "foreground_unavailable: Windows did not activate exact target HWND {:?}; no drag input was sent",
                target.0
            );
        }
    }
    // Only the press point matters: the window that takes the press captures the moves.
    crate::input::occlusion::check_point(target.0 as usize as u64, sx_from, sy_from)?;
    let foreground_target = crate::win32::capture_foreground_target(target.0 as usize as u64)
        .ok_or_else(|| {
            anyhow!("foreground_unavailable: exact drag target disappeared before input")
        })?;
    // Input is read in order, so a release seen read means every move before it was read.
    let mut witness = ClickWitness::start(
        true,
        foreground_target,
        button,
        modifiers
            .iter()
            .filter_map(|name| {
                crate::input::key_state::modifier_keys(name)
                    .first()
                    .copied()
            })
            .collect(),
    );
    let send = |witness: &mut ClickWitness, input: INPUT, release: bool| {
        witness.insert(&[input], release) == 1
    };
    // Hold the modifiers before the press.
    if !mod_downs.is_empty() {
        let sent = witness.insert(&mod_downs, false);
        if sent as usize != mod_downs.len() {
            let _ = crate::input::keyboard::release_inserted_keys(&mod_downs, sent as usize);
            witness.give_up();
            bail!(
                "SendInput inserted {sent}/{} modifier key presses; no mouse input was sent",
                mod_downs.len()
            );
        }
        if !witness.await_modifiers(true).can_continue() {
            let _ = release_modifiers();
            bail!("The established drag reader did not confirm modifier presses; no mouse input was sent.");
        }
        sleep(Duration::from_millis(5));
    }
    let (nfx, nfy) = norm(sx_from, sy_from);
    if !send(&mut witness, make_input(nfx, nfy, MOUSEEVENTF_MOVE), false) {
        let _ = release_modifiers();
        witness.give_up();
        bail!("SendInput did not insert the drag's first move; no button was pressed");
    }
    sleep(Duration::from_millis(30));
    if !send(&mut witness, button_input(down_flag), false) {
        let _ = release_modifiers();
        witness.give_up();
        bail!("SendInput did not insert the drag's button press");
    }
    if !witness.await_button(true).can_continue() {
        // SAFETY: the slice contains one initialized INPUT and the size is the
        // exact size of that type. This best-effort release cannot confirm receipt.
        let _ = unsafe {
            send_unconfirmed_input(
                &[button_input(up_flag)],
                std::mem::size_of::<INPUT>() as i32,
            )
        };
        let _ = release_modifiers();
        bail!("The established drag reader did not confirm the button press; owned releases were attempted.");
    }
    sleep(Duration::from_millis(30));
    let mut moves_ok = true;
    let mut cursor_at = (sx_from, sy_from);
    for i in 1..=steps {
        let t = i as f64 / steps as f64;
        let x = sx_from + ((sx_to - sx_from) as f64 * t).round() as i32;
        let y = sy_from + ((sy_to - sy_from) as f64 * t).round() as i32;
        let (nx, ny) = norm(x, y);
        if !send(&mut witness, make_input(nx, ny, MOUSEEVENTF_MOVE), false) {
            moves_ok = false;
            break;
        }
        cursor_at = (x, y);
        if step_delay_ms > 0 {
            sleep(Duration::from_millis(step_delay_ms));
        }
    }
    // Always release, even after a failed move, so no button stays held.
    let released = send(&mut witness, button_input(up_flag), true)
        || send(&mut witness, button_input(up_flag), true);
    let release_phase = if released {
        witness.await_button(false)
    } else {
        PhaseRead::Lost
    };
    let release_accepted =
        released && release_phase.final_release_inserted(witness.foreground_valid());
    // A target that samples live key state while handling the release still
    // sees the modifiers held; release them after the settle.
    sleep(Duration::from_millis(40));
    let modifiers_released = release_modifiers();
    let modifiers_accepted = if modifiers_released && !mod_downs.is_empty() {
        let phase = witness.await_modifiers(false);
        phase.final_release_inserted(witness.foreground_valid())
    } else {
        modifiers_released
    };
    if !released || !modifiers_released || !moves_ok || !release_accepted || !modifiers_accepted {
        witness.give_up();
    }
    let read = witness.finish();
    if !released {
        let (cx, cy) = cursor_at;
        bail!(
            "SendInput did not insert the drag's button release after a retry; the \
             button may still be held at screen ({cx},{cy}), so the cursor was left there."
        );
    }
    if !modifiers_released {
        bail!(
            "SendInput did not insert all of the drag's owned modifier key releases; \
             modifier keys may still be held."
        );
    }
    if !moves_ok {
        bail!(
            "The drag stopped after input began because the target lost foreground or a move \
               was not inserted. The button was released; inspect the target before retrying."
        );
    }
    if !release_accepted || !modifiers_accepted {
        bail!("The established drag reader did not confirm an inserted release; inspect the target before retrying.");
    }
    crate::desktop_activity::note_drag_arrival(sx_to, sy_to);
    Ok(read)
}

/// Explicit-window entry point, with the same exact-target guards and physical
/// motion as the desktop route.
#[allow(clippy::too_many_arguments)]
pub fn send_drag_synthesized_active(
    target: u64,
    sx_from: i32,
    sy_from: i32,
    sx_to: i32,
    sy_to: i32,
    duration_ms: u64,
    steps: usize,
    button: &str,
    modifiers: &[&str],
) -> Result<cua_driver_core::protocol::InputReadCompletion> {
    send_drag_synthesized(
        target,
        sx_from,
        sy_from,
        sx_to,
        sy_to,
        duration_ms,
        steps,
        button,
        modifiers,
    )
}

/// Standard wheel notch delta. A `mouseData` value of `±WHEEL_DELTA` is one
/// detent of the physical mouse wheel.
const WHEEL_DELTA: i32 = 120;

/// Compute the `MOUSEINPUT::mouseData` value for a wheel event of `ticks`
/// detents. Positive ticks = wheel forward/up (vertical) or right (horizontal);
/// negative = down / left. `mouseData` is a `u32` field carrying a signed
/// 32-bit delta, so we compute as `i32` then bit-cast to `u32` (this is what
/// the Win32 docs mean by "the value is a multiple of WHEEL_DELTA").
///
/// Factored out of [`send_wheel_synthesized`] so the sign/magnitude encoding is
/// unit-testable without a live display / `SendInput`.
fn wheel_mouse_data(ticks: i32) -> u32 {
    (WHEEL_DELTA * ticks) as u32
}

/// Synthesize a single mouse-wheel event at screen coordinates `(sx, sy)` via
/// `SendInput`.
///
/// The OS routes wheel input to the window **under the cursor**, not the
/// foreground window, so we `SetCursorPos(sx, sy)` first to place the wheel
/// over the intended target. `ticks` encodes both magnitude and direction:
/// positive scrolls up (vertical) / right (horizontal), negative scrolls down /
/// left — matching the `MOUSEEVENTF_WHEEL` / `MOUSEEVENTF_HWHEEL` convention
/// where `mouseData = WHEEL_DELTA * ticks`.
///
/// Unlike [`send_click_synthesized`] this does NOT do a foreground swap: wheel
/// delivery follows the cursor, so positioning the cursor is sufficient. After
/// insertion the cursor stays at the target because receiver retrieval cannot
/// be observed; a timed cursor restore can reroute the queued wheel.
pub fn send_wheel_synthesized(sx: i32, sy: i32, ticks: i32, horizontal: bool) -> Result<()> {
    crate::human_input::check().map_err(anyhow::Error::msg)?;
    let flag = if horizontal {
        MOUSEEVENTF_HWHEEL
    } else {
        MOUSEEVENTF_WHEEL
    };
    let mouse_data = wheel_mouse_data(ticks);

    let wheel_input = INPUT {
        r#type: INPUT_MOUSE,
        Anonymous: INPUT_0 {
            mi: MOUSEINPUT {
                dx: 0,
                dy: 0,
                mouseData: mouse_data,
                dwFlags: flag,
                time: 0,
                dwExtraInfo: 0,
            },
        },
    };

    unsafe {
        // Wheel routes to the window under the cursor — place it on the target.
        SetCursorPos(sx, sy)?;
        crate::desktop_activity::note_shared();
        crate::desktop_activity::note_pointer_arrival(sx, sy);
        crate::focus_return::note_unconfirmed_input();

        let events = [wheel_input];
        let sent = send_unconfirmed_input(&events, std::mem::size_of::<INPUT>() as i32);
        if sent as usize != events.len() {
            bail!("SendInput inserted {sent}/{} wheel events", events.len());
        }

        // Successful insertion has no external wheel-read witness. Keep the
        // cursor over the target rather than redirecting a queued wheel.
    }

    Ok(())
}

/// Resolve the top-level window at a desktop point before moving the cursor overlay.
pub(crate) fn window_at_screen_point(x: i32, y: i32) -> Result<u64> {
    use windows::Win32::UI::WindowsAndMessaging::WindowFromPoint;
    let target = unsafe { WindowFromPoint(POINT { x, y }) };
    if target.0.is_null() {
        bail!("No window under screen point ({x},{y}).");
    }
    let root = unsafe { GetAncestor(target, GA_ROOT) };
    Ok(if root.0.is_null() { target } else { root }.0 as u64)
}

pub fn foreground_window() -> Result<u64> {
    let hwnd = unsafe { GetForegroundWindow() };
    if hwnd.0.is_null() {
        bail!("no foreground window is available");
    }
    Ok(hwnd.0 as u64)
}

/// Move the real OS pointer to a desktop coordinate.
pub fn move_cursor_desktop(x: i32, y: i32) -> Result<()> {
    unsafe { SetCursorPos(x, y) }
        .map_err(|error| anyhow::anyhow!("SetCursorPos({x}, {y}) failed: {error}"))?;
    crate::desktop_activity::note_shared();
    crate::desktop_activity::note_pointer_arrival(x, y);
    crate::focus_return::note_unconfirmed_input();
    Ok(())
}

/// Classify a `WM_NCHITTEST` result into the non-client regions where a
/// posted-message drag can NEVER work: the OS handles caption and border
/// drags with its interactive move/resize modal loop
/// (`WM_NCLBUTTONDOWN` → `DefWindowProc` → `WM_SYSCOMMAND SC_MOVE/SC_SIZE`),
/// which only real pointer input off the system input queue can drive.
/// Posted `WM_MOUSEMOVE` streams are simply discarded, so background
/// delivery must refuse with `background_unavailable` instead of reporting
/// a success that moved nothing.
pub fn classify_nc_move_resize_hit(hit: isize) -> Option<&'static str> {
    // Constant values per winuser.h; kept as literals because the windows
    // crate exposes hit-test codes as u32 while SendMessage returns LRESULT.
    match hit {
        2 => Some("caption / title bar"), // HTCAPTION
        4 => Some("size box"),            // HTGROWBOX / HTSIZE
        10..=17 => Some("resize border"), // HTLEFT..HTBOTTOMRIGHT
        _ => None,
    }
}

/// Screen-coordinate `WM_NCHITTEST` against the drag target's top-level
/// window. Returns the human-readable region name when the point falls on a
/// caption / resize border (the regions a posted drag cannot actuate), else
/// `None`. Uses `SendMessageTimeoutW(SMTO_ABORTIFHUNG)` so a hung target
/// cannot wedge the daemon; timeouts fail open (`None`) — the posted drag
/// then proceeds exactly as before this check existed.
pub fn non_client_move_resize_hit(root: u64, sx: i32, sy: i32) -> Option<&'static str> {
    use windows::Win32::UI::WindowsAndMessaging::{
        SendMessageTimeoutW, SMTO_ABORTIFHUNG, WM_NCHITTEST,
    };
    if root == 0 {
        return None;
    }
    let hwnd = HWND(root as *mut _);
    // Hit-test the top-level frame: the caption belongs to the root window
    // even when the caller resolved a child HWND as the drag target.
    let top = unsafe { GetAncestor(hwnd, GA_ROOT) };
    let top = if top.0.is_null() { hwnd } else { top };
    // WM_NCHITTEST takes SCREEN coordinates packed in LPARAM (signed 16-bit
    // each — correct for any virtual-desktop position within ±32767).
    let lp = LPARAM((((sy as i16 as u16 as u32) << 16) | (sx as i16 as u16 as u32)) as isize);
    let mut result: usize = 0;
    let ok = unsafe {
        SendMessageTimeoutW(
            top,
            WM_NCHITTEST,
            WPARAM(0),
            lp,
            SMTO_ABORTIFHUNG,
            200, // ms — a live window answers this in microseconds
            Some(&mut result),
        )
    };
    if ok.0 == 0 {
        return None; // timed out / hung target: fail open, post as before
    }
    classify_nc_move_resize_hit(result as isize)
}

#[cfg(test)]
mod nc_hit_tests {
    use super::classify_nc_move_resize_hit;

    #[test]
    fn caption_and_borders_refuse_posted_drags_client_area_does_not() {
        assert_eq!(
            classify_nc_move_resize_hit(2), // HTCAPTION
            Some("caption / title bar")
        );
        assert_eq!(classify_nc_move_resize_hit(4), Some("size box")); // HTGROWBOX
        for border in 10..=17 {
            // HTLEFT..HTBOTTOMRIGHT
            assert_eq!(classify_nc_move_resize_hit(border), Some("resize border"));
        }
        assert_eq!(classify_nc_move_resize_hit(1), None); // HTCLIENT
        assert_eq!(classify_nc_move_resize_hit(0), None); // HTNOWHERE
        assert_eq!(classify_nc_move_resize_hit(3), None); // HTSYSMENU (click, not drag-move)
        assert_eq!(classify_nc_move_resize_hit(-1), None); // HTERROR
        assert_eq!(classify_nc_move_resize_hit(18), None); // HTBORDER (non-resizable edge)
    }
}

#[cfg(test)]
mod wheel_tests {
    use super::{post_click_on, posted_press_message, wheel_mouse_data};
    use std::sync::atomic::{AtomicBool, AtomicI32, AtomicU32, AtomicUsize, Ordering};
    use std::sync::{mpsc, Arc};
    use std::thread::JoinHandle;
    use std::time::{Duration, Instant};
    use windows::core::{w, HSTRING, PCWSTR};
    use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, WPARAM};
    use windows::Win32::Graphics::Gdi::ScreenToClient;
    use windows::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows::Win32::UI::Controls::WM_MOUSELEAVE;
    use windows::Win32::UI::Input::KeyboardAndMouse::{
        TrackMouseEvent, TME_LEAVE, TRACKMOUSEEVENT,
    };
    use windows::Win32::UI::WindowsAndMessaging::{
        CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, GetCursorPos,
        GetWindowLongPtrW, PeekMessageW, RegisterClassW, SetWindowLongPtrW, UnregisterClassW,
        CS_DBLCLKS, GWLP_USERDATA, MSG, PM_REMOVE, WINDOW_EX_STYLE, WM_LBUTTONDBLCLK,
        WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MOUSEMOVE, WNDCLASSW, WS_POPUP,
    };

    const TRACE_CAPACITY: usize = 1024;
    const PUMP_TIMEOUT: Duration = Duration::from_secs(10);
    // The receiver is a hidden 100x100 window far off every monitor, so the
    // real cursor is never over it. Its button is the centre square.
    const ORIGIN: i32 = -32000;
    const SIZE: i32 = 100;
    const BUTTON: std::ops::Range<i32> = 40..60;
    const ON_BUTTON: i32 = 50;

    /// Receiver state shaped after SDL 2's Win32 window procedure (#5071):
    /// the pointer position comes only from `WM_MOUSEMOVE` and
    /// `WM_MOUSELEAVE`, and a click completes on a release over the button
    /// that a press over the button started. Atomics only, so the window
    /// procedure neither allocates nor locks while its thread is suspended.
    struct MouseTrace {
        len: AtomicUsize,
        messages: [AtomicU32; TRACE_CAPACITY],
        x: AtomicI32,
        y: AtomicI32,
        tracked: AtomicBool,
        pressed: AtomicBool,
        clicks: AtomicUsize,
    }

    impl MouseTrace {
        fn new() -> Arc<Self> {
            Arc::new(Self {
                len: AtomicUsize::new(0),
                messages: std::array::from_fn(|_| AtomicU32::new(0)),
                x: AtomicI32::new(-1),
                y: AtomicI32::new(-1),
                tracked: AtomicBool::new(false),
                pressed: AtomicBool::new(false),
                clicks: AtomicUsize::new(0),
            })
        }

        fn on_button(&self) -> bool {
            BUTTON.contains(&self.x.load(Ordering::Acquire))
                && BUTTON.contains(&self.y.load(Ordering::Acquire))
        }

        fn move_to(&self, x: i32, y: i32) {
            self.x.store(x, Ordering::Release);
            self.y.store(y, Ordering::Release);
            if !self.on_button() {
                self.pressed.store(false, Ordering::Release);
            }
        }

        fn press(&self) {
            self.pressed.store(self.on_button(), Ordering::Release);
        }

        fn release(&self) {
            if self.pressed.swap(false, Ordering::AcqRel) && self.on_button() {
                self.clicks.fetch_add(1, Ordering::AcqRel);
            }
        }

        fn record(&self, msg: u32) {
            let index = self.len.fetch_add(1, Ordering::AcqRel);
            if let Some(slot) = self.messages.get(index) {
                slot.store(msg, Ordering::Release);
            }
        }

        fn snapshot(&self) -> Vec<u32> {
            let len = self.len.load(Ordering::Acquire);
            assert!(
                len <= TRACE_CAPACITY,
                "trace overflowed with {len} messages"
            );
            self.messages[..len]
                .iter()
                .map(|msg| msg.load(Ordering::Acquire))
                .collect()
        }
    }

    /// Like SDL, the first move while untracked asks Windows for a leave.
    /// The cursor is not over the window, so Windows posts `WM_MOUSELEAVE`
    /// at once. The leave moves the pointer to the real cursor clamped to the
    /// window, which is off the button and cancels a pending press.
    unsafe extern "system" fn sdl_like_window_proc(
        hwnd: HWND,
        msg: u32,
        wparam: WPARAM,
        lparam: LPARAM,
    ) -> LRESULT {
        let trace = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *const MouseTrace;
        let Some(trace) = trace.as_ref() else {
            return DefWindowProcW(hwnd, msg, wparam, lparam);
        };
        match msg {
            WM_MOUSEMOVE => {
                if !trace.tracked.load(Ordering::Acquire) {
                    let mut track = TRACKMOUSEEVENT {
                        cbSize: std::mem::size_of::<TRACKMOUSEEVENT>() as u32,
                        dwFlags: TME_LEAVE,
                        hwndTrack: hwnd,
                        dwHoverTime: 0,
                    };
                    let tracked = TrackMouseEvent(&mut track).is_ok();
                    trace.tracked.store(tracked, Ordering::Release);
                }
                let x = (lparam.0 & 0xFFFF) as i16 as i32;
                let y = ((lparam.0 >> 16) & 0xFFFF) as i16 as i32;
                trace.move_to(x, y);
            }
            WM_LBUTTONDOWN | WM_LBUTTONDBLCLK => trace.press(),
            WM_LBUTTONUP => trace.release(),
            WM_MOUSELEAVE => {
                let mut cursor = POINT::default();
                let _ = GetCursorPos(&mut cursor);
                let _ = ScreenToClient(hwnd, &mut cursor);
                trace.move_to(cursor.x.clamp(0, SIZE - 1), cursor.y.clamp(0, SIZE - 1));
                trace.tracked.store(false, Ordering::Release);
            }
            _ => return DefWindowProcW(hwnd, msg, wparam, lparam),
        }
        trace.record(msg);
        DefWindowProcW(hwnd, msg, wparam, lparam)
    }

    struct PumpedWindow {
        hwnd: HWND,
        trace: Arc<MouseTrace>,
        stop: Arc<AtomicBool>,
        stopped: mpsc::Receiver<()>,
        pump: Option<JoinHandle<()>>,
    }

    impl PumpedWindow {
        fn spawn(class_name: &'static str) -> Self {
            let trace = MouseTrace::new();
            let pump_trace = Arc::clone(&trace);
            let stop = Arc::new(AtomicBool::new(false));
            let pump_stop = Arc::clone(&stop);
            let (hwnd_tx, hwnd_rx) = mpsc::channel();
            let (stopped_tx, stopped) = mpsc::channel();
            let pump = std::thread::spawn(move || unsafe {
                let instance = GetModuleHandleW(None).expect("module handle");
                let class_name = HSTRING::from(class_name);
                let class = WNDCLASSW {
                    style: CS_DBLCLKS,
                    lpfnWndProc: Some(sdl_like_window_proc),
                    hInstance: instance.into(),
                    lpszClassName: PCWSTR(class_name.as_ptr()),
                    ..Default::default()
                };
                assert_ne!(RegisterClassW(&class), 0, "register window class");
                let hwnd = CreateWindowExW(
                    WINDOW_EX_STYLE(0),
                    class.lpszClassName,
                    w!(""),
                    WS_POPUP,
                    ORIGIN,
                    ORIGIN,
                    SIZE,
                    SIZE,
                    None,
                    None,
                    Some(instance.into()),
                    None,
                )
                .expect("create SDL-like window");
                SetWindowLongPtrW(hwnd, GWLP_USERDATA, Arc::as_ptr(&pump_trace) as isize);
                hwnd_tx.send(hwnd.0 as isize).expect("send window handle");
                let mut msg = MSG::default();
                while !pump_stop.load(Ordering::Acquire) {
                    if PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() {
                        DispatchMessageW(&msg);
                    } else {
                        std::thread::yield_now();
                    }
                }
                let _ = DestroyWindow(hwnd);
                let _ = UnregisterClassW(class.lpszClassName, Some(instance.into()));
                drop(pump_trace);
                let _ = stopped_tx.send(());
            });
            let hwnd = hwnd_rx.recv_timeout(PUMP_TIMEOUT).expect("SDL-like window");
            Self {
                hwnd: HWND(hwnd as *mut _),
                trace,
                stop,
                stopped,
                pump: Some(pump),
            }
        }

        fn finish(mut self, expected: usize) -> (Vec<u32>, usize) {
            let deadline = Instant::now() + PUMP_TIMEOUT;
            while self.trace.len.load(Ordering::Acquire) < expected {
                assert!(
                    Instant::now() < deadline,
                    "pump recorded {expected} messages in time"
                );
                std::thread::sleep(Duration::from_millis(1));
            }
            self.stop.store(true, Ordering::Release);
            self.stopped
                .recv_timeout(PUMP_TIMEOUT)
                .expect("pump thread stopped in time");
            let pump = self.pump.take().expect("pump thread");
            pump.join().expect("pump thread panicked");
            (
                self.trace.snapshot(),
                self.trace.clicks.load(Ordering::Acquire),
            )
        }
    }

    impl Drop for PumpedWindow {
        fn drop(&mut self) {
            self.stop.store(true, Ordering::Release);
            if self.stopped.recv_timeout(PUMP_TIMEOUT).is_ok() {
                if let Some(pump) = self.pump.take() {
                    let _ = pump.join();
                }
            }
        }
    }

    #[test]
    #[ignore = "requires a Win32 window and interactive desktop"]
    fn foreground_loss_refuses_new_mouse_input_even_without_a_witness() {
        use super::{ClickWitness, INPUT, INPUT_0, INPUT_MOUSE, MOUSEEVENTF_MOVE, MOUSEINPUT};
        use windows::Win32::UI::WindowsAndMessaging::GetForegroundWindow;

        // This window is hidden and cannot be foreground. The first attempted
        // move must be refused before SendInput, even with no queue attachment.
        let window = PumpedWindow::spawn("CuaMouseForegroundLoss");
        let target = crate::win32::capture_foreground_target(window.hwnd.0 as usize as u64)
            .expect("live target identity");
        let actual = unsafe { GetForegroundWindow() }.0 as usize as u64;
        assert!(!crate::win32::foreground_matches_target_or_owned_window(
            target, actual
        ));
        let mut witness = ClickWitness::start(false, target, "left", Vec::new());
        let movement = INPUT {
            r#type: INPUT_MOUSE,
            Anonymous: INPUT_0 {
                mi: MOUSEINPUT {
                    dx: 1,
                    dwFlags: MOUSEEVENTF_MOVE,
                    ..Default::default()
                },
            },
        };
        assert_eq!(witness.insert(&[movement], false), 0);
        assert!(!witness.inserted);
    }

    #[test]
    #[ignore = "requires Win32 window and a message-pump thread"]
    fn posted_click_is_delivered_when_calling_thread_cannot_be_paused() {
        unsafe {
            let instance = GetModuleHandleW(None).expect("module handle");
            let class = WNDCLASSW {
                lpfnWndProc: Some(sdl_like_window_proc),
                hInstance: instance.into(),
                lpszClassName: w!("CuaPostedClickCallingThread"),
                ..Default::default()
            };
            assert_ne!(RegisterClassW(&class), 0);
            let hwnd = CreateWindowExW(
                WINDOW_EX_STYLE(0),
                class.lpszClassName,
                w!(""),
                WS_POPUP,
                ORIGIN,
                ORIGIN,
                SIZE,
                SIZE,
                None,
                None,
                Some(instance.into()),
                None,
            )
            .expect("create window");
            let trace = MouseTrace::new();
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, Arc::as_ptr(&trace) as isize);
            assert!(super::SuspendedThread::suspend(hwnd).unwrap().is_none());
            post_click_on(hwnd, ON_BUTTON, ON_BUTTON, 1, "left", &[]).expect("post without pause");

            let mut msg = MSG::default();
            while PeekMessageW(&mut msg, Some(hwnd), 0, 0, PM_REMOVE).as_bool() {
                DispatchMessageW(&msg);
            }
            assert_eq!(
                trace.snapshot(),
                [WM_MOUSEMOVE, WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MOUSELEAVE]
            );
            assert_eq!(trace.clicks.load(Ordering::Acquire), 1);
            DestroyWindow(hwnd).expect("destroy window");
            UnregisterClassW(class.lpszClassName, Some(instance.into())).expect("unregister class");
        }
    }

    #[test]
    #[ignore = "requires Win32 window and a message-pump thread"]
    fn posted_click_completes_before_the_leave_its_move_triggers() {
        let window = PumpedWindow::spawn("CuaPostedClickSdlLeave");
        for _ in 0..200 {
            post_click_on(window.hwnd, ON_BUTTON, ON_BUTTON, 1, "left", &[]).expect("post click");
        }
        let (trace, clicks) = window.finish(200 * 4);

        for (click, messages) in trace.chunks(4).enumerate() {
            assert_eq!(
                messages,
                [WM_MOUSEMOVE, WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MOUSELEAVE],
                "click {click}"
            );
        }
        assert_eq!(trace.len(), 200 * 4);
        assert_eq!(clicks, 200);
    }

    #[test]
    #[ignore = "requires Win32 window and a message-pump thread"]
    fn posted_double_click_queues_move_press_release_per_click() {
        let window = PumpedWindow::spawn("CuaPostedClickSdlDouble");
        post_click_on(window.hwnd, ON_BUTTON, ON_BUTTON, 2, "left", &[])
            .expect("post double click");
        let (trace, clicks) = window.finish(2 * 4);
        let messages: Vec<u32> = trace
            .into_iter()
            .filter(|&msg| msg != WM_MOUSELEAVE)
            .collect();

        assert_eq!(
            messages,
            [
                WM_MOUSEMOVE,
                WM_LBUTTONDOWN,
                WM_LBUTTONUP,
                WM_MOUSEMOVE,
                WM_LBUTTONDBLCLK,
                WM_LBUTTONUP
            ]
        );
        assert_eq!(clicks, 2);
    }

    #[test]
    fn posted_double_click_uses_the_win32_double_click_message() {
        assert_eq!(
            posted_press_message(WM_LBUTTONDOWN, WM_LBUTTONDBLCLK, 0, true),
            WM_LBUTTONDOWN
        );
        assert_eq!(
            posted_press_message(WM_LBUTTONDOWN, WM_LBUTTONDBLCLK, 1, true),
            WM_LBUTTONDBLCLK
        );
        assert_eq!(
            posted_press_message(WM_LBUTTONDOWN, WM_LBUTTONDBLCLK, 2, true),
            WM_LBUTTONDOWN
        );
        assert_eq!(
            posted_press_message(WM_LBUTTONDOWN, WM_LBUTTONDBLCLK, 1, false),
            WM_LBUTTONDOWN
        );
    }

    #[test]
    fn wheel_data_is_signed_wheel_delta_per_tick_bit_cast_to_u32() {
        // +ticks scroll up / right; -ticks down / left. The signed notch count
        // is carried as a two's-complement u32 in `mouseData`.
        for (ticks, expected) in [
            (0, 0u32),
            (1, 120),
            (3, 360),
            (-1, 0xFFFF_FF88),
            (-3, 0xFFFF_FE98),
        ] {
            assert_eq!(wheel_mouse_data(ticks), expected, "ticks={ticks}");
        }
    }
}

#[cfg(test)]
mod foreground_after_tests {
    use super::note_foreground_after;
    use cua_driver_core::protocol::ToolResult;
    use serde_json::json;

    #[test]
    fn a_click_that_closed_its_target_names_the_window_now_in_front() {
        let click =
            ToolResult::text("Sent click").with_structured(json!({"effect": "unverifiable"}));
        let noted = note_foreground_after(click, Some(0x2a));
        let structured = noted.structured_content.as_ref().unwrap();
        assert_eq!(structured["effect"], "unverifiable");
        assert_eq!(structured["foreground_after"]["window_id"], 0x2a);
        assert_eq!(noted.content.len(), 2);
        let unchanged = note_foreground_after(ToolResult::text("Sent click"), None);
        assert!(unchanged.structured_content.is_none());
        assert_eq!(unchanged.content.len(), 1);
    }
}
