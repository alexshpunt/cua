// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Cua AI, Inc.

//! `set_window_state`, a tool of this fork: minimize, maximize or restore a
//! window without giving it the foreground.

use super::{blocking, target::window_of};
use cua_driver_core::{
    desktop_state::desktop,
    os::{Effect, Refusal, RefusalCode},
    protocol::ToolResult,
    wire::{ToolDef, Wire},
};
use serde_json::{json, Value};
use std::time::{Duration, Instant};
use windows::Win32::{
    Foundation::HWND,
    UI::WindowsAndMessaging::{
        GetWindowPlacement, IsIconic, IsZoomed, SetWindowPlacement, ShowWindowAsync,
        SHOW_WINDOW_CMD, SW_SHOWMINNOACTIVE, SW_SHOWNOACTIVATE, WINDOWPLACEMENT,
        WPF_ASYNCWINDOWPLACEMENT, WPF_RESTORETOMAXIMIZED,
    },
};

/// Long enough for the animation of the window.
const SETTLE: Duration = Duration::from_millis(1_000);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum State {
    Normal,
    Minimized,
    Maximized,
}

impl State {
    fn parse(name: &str) -> Option<Self> {
        [Self::Normal, Self::Minimized, Self::Maximized]
            .into_iter()
            .find(|state| state.name() == name)
    }

    fn name(self) -> &'static str {
        match self {
            Self::Normal => "normal",
            Self::Minimized => "minimized",
            Self::Maximized => "maximized",
        }
    }

    fn read(window: HWND) -> Self {
        if unsafe { IsIconic(window) }.as_bool() {
            Self::Minimized
        } else if unsafe { IsZoomed(window) }.as_bool() {
            Self::Maximized
        } else {
            Self::Normal
        }
    }
}

pub(crate) fn register(wire: &mut Wire) {
    let def = ToolDef {
        name: "set_window_state".into(),
        description: "Minimize, maximize or restore a window without giving it the foreground. \
            `normal` gives a minimized or maximized window its own place and size again. The \
            answer has the state before and after. Use `set_window_frame` for a place and a \
            size, and `bring_to_front` for the foreground."
            .into(),
        input_schema: json!({
            "type": "object",
            "additionalProperties": false,
            "required": ["pid", "window_id", "state"],
            "properties": {
                "pid": {"type": "integer", "minimum": 1, "description": "Process of the window."},
                "window_id": {
                    "type": "integer",
                    "minimum": 1,
                    "description": "Window from list_windows."
                },
                "state": {
                    "type": "string",
                    "enum": ["normal", "minimized", "maximized"],
                    "description": "The state to give the window."
                },
                "session": {"type": "string", "description": "Session of the caller."}
            }
        }),
        read_only: false,
        destructive: false,
        idempotent: true,
        open_world: false,
    };
    wire.register_handler(def, |args| async move {
        match run(&args).await {
            Ok((before, after)) => {
                let text = format!("The window was {} and is {}.", before.name(), after.name());
                ToolResult::text(text)
                    .with_structured(json!({"before": before.name(), "after": after.name()}))
            }
            Err(refusal) => refusal.into(),
        }
    });
}

async fn run(args: &Value) -> Result<(State, State), Refusal> {
    let invalid = |what| Refusal::new(RefusalCode::InvalidArguments, what);
    let pid = args["pid"].as_u64().and_then(|pid| u32::try_from(pid).ok());
    let pid = pid.ok_or_else(|| invalid("pid must be a process id"))?;
    let to = args["state"].as_str().and_then(State::parse);
    let to = to.ok_or_else(|| invalid("state must be normal, minimized or maximized"))?;
    let window = window_of(pid, args["window_id"].as_u64()).await?;
    blocking(move || set(pid, window, to)).await?
}

fn set(pid: u32, window: u64, to: State) -> Result<(State, State), Refusal> {
    let owner = crate::win32::window_owner_pid(window);
    if owner != Some(pid) {
        return Err(super::observe::not_of(pid, window, owner));
    }
    let hwnd = HWND(window as *mut _);
    let before = State::read(hwnd);
    if before == to {
        return Ok((before, before));
    }
    let failed = |error| Refusal::failed(format!("the window did not take the state: {error}"));
    match to {
        // Each posts to the thread of the window, so a busy app does not hold us.
        State::Minimized => show(hwnd, SW_SHOWMINNOACTIVE),
        // The placement also forgets that the window was maximized before.
        State::Normal => place(hwnd, SW_SHOWNOACTIVATE, false).map_err(failed)?,
        State::Maximized => {
            // SW_SHOWMAXIMIZED activates. A minimized window that restores to
            // maximized does not.
            if before == State::Normal {
                show(hwnd, SW_SHOWMINNOACTIVE);
                settle(hwnd, State::Minimized);
            }
            place(hwnd, SW_SHOWMINNOACTIVE, true).map_err(failed)?;
            show(hwnd, SW_SHOWNOACTIVATE);
        }
    }
    let after = settle(hwnd, to);
    if after != to {
        let detail = format!("the window is {} after the request", after.name());
        let refusal = Refusal::new(RefusalCode::OperationFailed, detail);
        return Err(refusal.effect(Effect::Uncertain).target(pid, window));
    }
    Ok((before, after))
}

fn show(window: HWND, how: SHOW_WINDOW_CMD) {
    let _ = unsafe { ShowWindowAsync(window, how) };
}

fn place(window: HWND, how: SHOW_WINDOW_CMD, maximized_after: bool) -> windows::core::Result<()> {
    let mut placement = WINDOWPLACEMENT {
        length: std::mem::size_of::<WINDOWPLACEMENT>() as u32,
        ..Default::default()
    };
    unsafe { GetWindowPlacement(window, &mut placement) }?;
    placement.showCmd = how.0 as u32;
    placement.flags = WPF_ASYNCWINDOWPLACEMENT;
    if maximized_after {
        placement.flags |= WPF_RESTORETOMAXIMIZED;
    }
    unsafe { SetWindowPlacement(window, &placement) }
}

/// The state once it is `wanted`, or the last one.
fn settle(window: HWND, wanted: State) -> State {
    let gap = Duration::from_millis(25);
    desktop().await_fact(Instant::now() + SETTLE, gap, gap, || {
        (State::read(window) == wanted).then_some(())
    });
    State::read(window)
}

#[cfg(test)]
mod tests {
    use super::State;

    #[test]
    fn only_the_three_names_are_states() {
        for state in [State::Normal, State::Minimized, State::Maximized] {
            assert_eq!(State::parse(state.name()), Some(state));
        }
        assert_eq!(State::parse("hidden"), None);
    }
}
