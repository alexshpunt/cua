// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Aleksandr Shpuntenko

//! The native side of `input_timeline`: SendInput for keys, buttons, motion and
//! wheel, and one synthetic pen for pen contacts.

use super::{
    inject::injection_point,
    keyboard::{key_input, key_name_to_vk},
    mouse::{
        at_point, await_click_point_owned, insert, mouse_input, pointer_position, WHEEL_DELTA,
        WHEEL_ROUTING,
    },
};
use crate::focus::{foreground_refused, Fronted};
use anyhow::{anyhow, ensure, Result};
use cua_driver_core::fork::timeline::{self, Backend, Button, Event, Pen, Report, Timed};
use cua_driver_core::{
    desktop_state::Dispatch,
    os::{Refusal, RefusalCode},
};
use std::{
    sync::Mutex,
    thread::sleep,
    time::{Duration, Instant},
};
use windows::Win32::{
    Foundation::POINT,
    UI::{
        Controls::{
            CreateSyntheticPointerDevice, HSYNTHETICPOINTERDEVICE, POINTER_FEEDBACK_DEFAULT,
            POINTER_TYPE_INFO, POINTER_TYPE_INFO_0,
        },
        Input::{
            KeyboardAndMouse::{
                GetAsyncKeyState, INPUT, MOUSEEVENTF_HWHEEL, MOUSEEVENTF_LEFTDOWN,
                MOUSEEVENTF_LEFTUP, MOUSEEVENTF_MIDDLEDOWN, MOUSEEVENTF_MIDDLEUP, MOUSEEVENTF_MOVE,
                MOUSEEVENTF_MOVE_NOCOALESCE, MOUSEEVENTF_RIGHTDOWN, MOUSEEVENTF_RIGHTUP,
                MOUSEEVENTF_WHEEL, MOUSEEVENTF_XDOWN, MOUSEEVENTF_XUP, MOUSE_EVENT_FLAGS,
                VK_LBUTTON, VK_MBUTTON, VK_RBUTTON,
            },
            Pointer::{
                InjectSyntheticPointerInput, POINTER_FLAGS, POINTER_FLAG_DOWN,
                POINTER_FLAG_INCONTACT, POINTER_FLAG_INRANGE, POINTER_FLAG_UP, POINTER_FLAG_UPDATE,
                POINTER_INFO, POINTER_PEN_INFO,
            },
        },
        WindowsAndMessaging::{GetForegroundWindow, PT_PEN},
    },
};

const PEN_FLAG_BARREL: u32 = 0x1;
const PEN_FLAG_INVERTED: u32 = 0x2;
const PEN_FLAG_ERASER: u32 = 0x4;
const PEN_MASK_PRESSURE: u32 = 0x1;
const PEN_MASK_TILT_X: u32 = 0x4;
const PEN_MASK_TILT_Y: u32 = 0x8;
const XBUTTON1: i32 = 0x1;
const XBUTTON2: i32 = 0x2;

/// A pixel of the window picture as a point on the screen, where the window is now.
type Place = fn(u64, i32, i32) -> (i32, i32);

struct Native<'a> {
    front: &'a Fronted,
    place: Place,
    started: Instant,
    sent: bool,
    moved: Option<Instant>,
    held_keys: Vec<String>,
    held_buttons: Vec<Button>,
    held_pen: Option<(i32, i32, Pen)>,
}

fn button_flags(button: Button, down: bool) -> (MOUSE_EVENT_FLAGS, i32) {
    match (button, down) {
        (Button::Left, true) => (MOUSEEVENTF_LEFTDOWN, 0),
        (Button::Left, false) => (MOUSEEVENTF_LEFTUP, 0),
        (Button::Right, true) => (MOUSEEVENTF_RIGHTDOWN, 0),
        (Button::Right, false) => (MOUSEEVENTF_RIGHTUP, 0),
        (Button::Middle, true) => (MOUSEEVENTF_MIDDLEDOWN, 0),
        (Button::Middle, false) => (MOUSEEVENTF_MIDDLEUP, 0),
        (Button::X1, true) => (MOUSEEVENTF_XDOWN, XBUTTON1),
        (Button::X1, false) => (MOUSEEVENTF_XUP, XBUTTON1),
        (Button::X2, true) => (MOUSEEVENTF_XDOWN, XBUTTON2),
        (Button::X2, false) => (MOUSEEVENTF_XUP, XBUTTON2),
    }
}

impl Native<'_> {
    fn insert(&mut self, event: INPUT) -> Result<()> {
        ensure!(insert(&[event]), "SendInput did not insert the event");
        self.sent = true;
        Ok(())
    }

    fn screen(&self, x: i32, y: i32) -> (i32, i32) {
        (self.place)(self.front.hwnd.0 as u64, x, y)
    }

    fn pen(&mut self, flags: POINTER_FLAGS, x: i32, y: i32, pen: Pen) -> Result<()> {
        let (left, top) = self.screen(x, y);
        let (left, top) = injection_point(left, top);
        let info = POINTER_TYPE_INFO {
            r#type: PT_PEN,
            Anonymous: POINTER_TYPE_INFO_0 {
                penInfo: POINTER_PEN_INFO {
                    pointerInfo: POINTER_INFO {
                        pointerType: PT_PEN,
                        pointerFlags: flags,
                        ptPixelLocation: POINT { x: left, y: top },
                        ..Default::default()
                    },
                    penFlags: frame_pen_flags(flags, pen.barrel, pen.eraser),
                    penMask: PEN_MASK_PRESSURE | PEN_MASK_TILT_X | PEN_MASK_TILT_Y,
                    pressure: frame_pressure(flags, pen.pressure),
                    rotation: 0,
                    tiltX: pen.tilt_x,
                    tiltY: pen.tilt_y,
                },
            },
        };
        unsafe { InjectSyntheticPointerInput(pen_device()?, &[info]) }
            .map_err(|error| anyhow!("Windows did not take the pen: {error}"))?;
        self.sent = true;
        if flags.0 & POINTER_FLAG_INCONTACT.0 != 0 {
            self.held_pen = Some((x, y, pen));
        } else if flags.0 & POINTER_FLAG_UP.0 != 0 {
            self.held_pen = None;
        }
        Ok(())
    }

    fn lift(&mut self, x: i32, y: i32, pen: Pen) -> Result<()> {
        self.pen(POINTER_FLAG_UP | POINTER_FLAG_INRANGE, x, y, pen)?;
        self.pen(POINTER_FLAG_UPDATE, x, y, pen)
    }

    fn button(&mut self, button: Button, down: bool) -> Result<()> {
        let (flags, data) = button_flags(button, down);
        self.insert(mouse_input((0, 0), data, flags))?;
        if down {
            self.held_buttons.push(button);
        } else {
            self.held_buttons.retain(|held| *held != button);
        }
        Ok(())
    }

    fn key(&mut self, key: &str, down: bool) -> Result<()> {
        self.insert(key_input(key_name_to_vk(key)?, !down))?;
        if down {
            self.held_keys.push(key.to_owned());
        } else {
            self.held_keys.retain(|held| held != key);
        }
        Ok(())
    }
}

impl Backend for Native<'_> {
    fn check_target(&mut self) -> Result<()> {
        Dispatch::current().admit()?;
        let actual = unsafe { GetForegroundWindow() };
        if !self.front.is(actual) {
            return Err(foreground_refused(self.front.hwnd, "the target lost the front").into());
        }
        Ok(())
    }

    fn wait_until(&mut self, at_ms: u64) -> Result<()> {
        let deadline = self.started + Duration::from_millis(at_ms);
        loop {
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return Ok(());
            }
            self.check_target()?;
            sleep(left.min(Duration::from_millis(5)));
        }
    }

    fn send(&mut self, event: &Event) -> Result<()> {
        match event {
            Event::KeyDown(key) => self.key(key, true),
            Event::KeyUp(key) => self.key(key, false),
            Event::ButtonDown(button) => {
                // A captured pointer is hidden and has no place of its own.
                if let Some(at) = pointer_position().filter(|_| self.held_buttons.is_empty()) {
                    await_click_point_owned(self.front, at)?;
                }
                self.button(*button, true)
            }
            Event::ButtonUp(button) => self.button(*button, false),
            Event::Move { x, y } => {
                let at = self.screen(*x, *y);
                self.moved = Some(Instant::now());
                self.insert(at_point(at, MOUSEEVENTF_MOVE | MOUSEEVENTF_MOVE_NOCOALESCE))
            }
            Event::MoveRelative { dx, dy } => {
                let flags = MOUSEEVENTF_MOVE | MOUSEEVENTF_MOVE_NOCOALESCE;
                self.insert(mouse_input((*dx, *dy), 0, flags))
            }
            Event::Wheel { dx, dy } => {
                if let Some(moved) = self.moved.take() {
                    sleep(WHEEL_ROUTING.saturating_sub(moved.elapsed()));
                }
                // A positive detent scrolls down. Windows counts up as positive.
                for (detents, flag) in [(-dy, MOUSEEVENTF_WHEEL), (*dx, MOUSEEVENTF_HWHEEL)] {
                    if detents != 0 {
                        self.insert(mouse_input((0, 0), detents * WHEEL_DELTA, flag))?;
                    }
                }
                Ok(())
            }
            Event::PenDown { x, y, pen } => {
                await_click_point_owned(self.front, self.screen(*x, *y))?;
                // In range above the point first, so the app sees a normal start.
                self.pen(POINTER_FLAG_UPDATE | POINTER_FLAG_INRANGE, *x, *y, *pen)?;
                let contact = POINTER_FLAG_DOWN | POINTER_FLAG_INRANGE | POINTER_FLAG_INCONTACT;
                self.pen(contact, *x, *y, *pen)
            }
            Event::PenMove { x, y, pen } => {
                let contact = POINTER_FLAG_UPDATE | POINTER_FLAG_INRANGE | POINTER_FLAG_INCONTACT;
                self.pen(contact, *x, *y, *pen)
            }
            Event::PenUp { x, y, pen } => self.lift(*x, *y, *pen),
        }
    }

    fn release(
        &mut self,
        keys: &[String],
        buttons: &[Button],
        pen: Option<(i32, i32, Pen)>,
    ) -> Result<()> {
        let mut released = Ok(());
        if let Some((x, y, pen)) = self.held_pen.or(pen) {
            released = released.and(self.lift(x, y, pen));
        }
        for button in buttons.iter().rev() {
            released = released.and(self.button(*button, false));
        }
        for key in keys.iter().rev() {
            released = released.and(self.key(key, false));
        }
        released
    }
}

impl Drop for Native<'_> {
    /// An unwinding worker too releases what it holds, and nothing else.
    fn drop(&mut self) {
        let (keys, buttons) = (self.held_keys.clone(), self.held_buttons.clone());
        let _ = self.release(&keys, &buttons, None);
    }
}

/// The one synthetic pen of this process. Programs such as GIMP remember each pen
/// and its settings, so a new device for each call would be a new pen for them.
fn pen_device() -> Result<HSYNTHETICPOINTERDEVICE> {
    static PEN: Mutex<usize> = Mutex::new(0);
    let mut device = PEN.lock().unwrap_or_else(|poison| poison.into_inner());
    if *device == 0 {
        let created = unsafe { CreateSyntheticPointerDevice(PT_PEN, 1, POINTER_FEEDBACK_DEFAULT) };
        *device = created
            .map_err(|error| anyhow!("Windows has no synthetic pen: {error}"))?
            .0 as usize;
    }
    Ok(HSYNTHETICPOINTERDEVICE(*device as _))
}

/// A pen frame carries its pressure only in contact: a real pen above the surface, or just
/// lifted, reports none.
fn frame_pressure(flags: POINTER_FLAGS, pressure: u32) -> u32 {
    if flags.0 & POINTER_FLAG_INCONTACT.0 != 0 {
        pressure
    } else {
        0
    }
}

/// The eraser is the other end of the pen: the pen is inverted all the time, and it erases only
/// in contact. Windows drops the eraser flag from a pen that is not inverted or that hovers.
fn frame_pen_flags(flags: POINTER_FLAGS, barrel: bool, eraser: bool) -> u32 {
    let in_contact = flags.0 & POINTER_FLAG_INCONTACT.0 != 0;
    (if barrel { PEN_FLAG_BARREL } else { 0 })
        | (if eraser { PEN_FLAG_INVERTED } else { 0 })
        | (if eraser && in_contact {
            PEN_FLAG_ERASER
        } else {
            0
        })
}

/// The keys must exist, before the window comes forward.
pub(crate) fn check_keys(program: &[Timed]) -> Result<(), Refusal> {
    for timed in program {
        if let Event::KeyDown(key) = &timed.event {
            key_name_to_vk(key)
                .map_err(|error| Refusal::new(RefusalCode::InvalidArguments, error.to_string()))?;
        }
    }
    Ok(())
}

/// Run the whole program in the window that is in front.
pub(crate) fn run(front: &Fronted, program: &[Timed], place: Place) -> Result<Report, Refusal> {
    let held = |key: u16| unsafe { GetAsyncKeyState(i32::from(key)) } < 0;
    // A side button does not draw or drag, and tests of other programs leave it held.
    if [VK_LBUTTON, VK_RBUTTON, VK_MBUTTON]
        .iter()
        .any(|key| held(key.0))
    {
        let detail = "a mouse button is already held";
        return Err(Refusal::new(RefusalCode::UserBusy, detail));
    }
    let length = Duration::from_millis(program.last().map_or(0, |timed| timed.at_ms));
    let _holding = Dispatch::current().drag(length);
    let mut native = Native {
        front,
        place,
        started: Instant::now(),
        sent: false,
        moved: None,
        held_keys: Vec::new(),
        held_buttons: Vec::new(),
        held_pen: None,
    };
    let mut report = timeline::execute(program, &mut native);
    report.elapsed_ms = native.started.elapsed().as_millis() as u64;
    if native.sent {
        // Nothing tells when the app has read a mixed stream.
        sleep(Duration::from_millis(40));
    }
    Ok(report)
}

#[cfg(test)]
mod tests {
    use super::{
        frame_pen_flags, frame_pressure, PEN_FLAG_BARREL, PEN_FLAG_ERASER, PEN_FLAG_INVERTED,
    };
    use windows::Win32::UI::Input::Pointer::{
        POINTER_FLAG_DOWN, POINTER_FLAG_INCONTACT, POINTER_FLAG_INRANGE, POINTER_FLAG_UP,
        POINTER_FLAG_UPDATE,
    };

    #[test]
    fn only_frames_in_contact_carry_pressure() {
        assert_eq!(
            frame_pressure(
                POINTER_FLAG_DOWN | POINTER_FLAG_INRANGE | POINTER_FLAG_INCONTACT,
                77
            ),
            77
        );
        assert_eq!(
            frame_pressure(
                POINTER_FLAG_UPDATE | POINTER_FLAG_INRANGE | POINTER_FLAG_INCONTACT,
                77
            ),
            77
        );
        assert_eq!(
            frame_pressure(POINTER_FLAG_UPDATE | POINTER_FLAG_INRANGE, 77),
            0
        );
        assert_eq!(
            frame_pressure(POINTER_FLAG_UP | POINTER_FLAG_INRANGE, 512),
            0
        );
        assert_eq!(frame_pressure(POINTER_FLAG_UPDATE, 512), 0);
    }

    #[test]
    fn the_eraser_is_an_inverted_pen_that_erases_only_in_contact() {
        let hover = POINTER_FLAG_UPDATE | POINTER_FLAG_INRANGE;
        let down = POINTER_FLAG_DOWN | POINTER_FLAG_INRANGE | POINTER_FLAG_INCONTACT;
        let up = POINTER_FLAG_UP | POINTER_FLAG_INRANGE;
        assert_eq!(frame_pen_flags(hover, false, true), PEN_FLAG_INVERTED);
        assert_eq!(
            frame_pen_flags(down, false, true),
            PEN_FLAG_INVERTED | PEN_FLAG_ERASER
        );
        assert_eq!(frame_pen_flags(up, false, true), PEN_FLAG_INVERTED);
        assert_eq!(frame_pen_flags(down, true, false), PEN_FLAG_BARREL);
        assert_eq!(frame_pen_flags(down, false, false), 0);
    }
}
