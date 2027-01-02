// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Aleksandr Shpuntenko

//! The tools that only this fork has. The code of an OS gets typed requests and
//! gives typed results, as with the tools of upstream. The words are here.

use super::timeline::{Report, Request, MAX_DURATION_MS, MAX_EVENTS};
use crate::{
    command::Call,
    os::{Refusal, RefusalCode},
    protocol::ToolResult,
    wire::{ToolDef, Wire},
};
use serde_json::{json, Value};
use std::future::Future;

/// What a caller can ask of `set_window_state`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WindowChange {
    Restore,
    Minimize,
    Maximize,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WindowState {
    Normal,
    Minimized,
    Maximized,
}

impl WindowChange {
    fn parse(name: &str) -> Option<Self> {
        Some(match name {
            "restored" => Self::Restore,
            "minimized" => Self::Minimize,
            "maximized" => Self::Maximize,
            _ => return None,
        })
    }
}

impl WindowState {
    pub fn name(self) -> &'static str {
        match self {
            Self::Normal => "normal",
            Self::Minimized => "minimized",
            Self::Maximized => "maximized",
        }
    }
}

fn invalid(what: &'static str) -> Refusal {
    Refusal::new(RefusalCode::InvalidArguments, what)
}

fn target(args: &Value) -> Result<(u32, u64), Refusal> {
    let pid = args["pid"].as_u64().and_then(|pid| u32::try_from(pid).ok());
    let pid = pid.ok_or_else(|| invalid("pid must be a process id"))?;
    let window = args["window_id"].as_u64().filter(|&window| window > 0);
    let window = window.ok_or_else(|| invalid("window_id must be a window"))?;
    Ok((pid, window))
}

/// `set` gives a window of a process another state, and returns the state before
/// and after.
pub fn window_state<F, R>(wire: &mut Wire, set: F)
where
    F: Fn(u32, u64, WindowChange) -> R + Clone + Send + Sync + 'static,
    R: Future<Output = Result<(WindowState, WindowState), Refusal>> + Send + 'static,
{
    let def = ToolDef {
        name: "set_window_state".into(),
        description: "Minimize, maximize or restore a window without giving it the foreground. \
            `restored` shows a minimized window as it was before, and gives a maximized window \
            its own place and size again. The answer has the state before and after. Use `set_window_frame` for a place and a \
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
                    "enum": ["restored", "minimized", "maximized"],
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
    wire.register_handler(def, move |args| {
        let set = set.clone();
        async move {
            let run = async {
                let (pid, window) = target(&args)?;
                let to = args["state"].as_str().and_then(WindowChange::parse);
                let to =
                    to.ok_or_else(|| invalid("state must be restored, minimized or maximized"))?;
                set(pid, window, to).await
            };
            match run.await {
                Ok((before, after)) => {
                    let (before, after) = (before.name(), after.name());
                    ToolResult::text(format!("The window was {before} and is {after}."))
                        .with_structured(json!({"before": before, "after": after}))
                }
                Err(refusal) => refusal.into(),
            }
        }
    });
}

/// A program of timed input for one window in the foreground.
pub struct TimelineCall {
    pub pid: u32,
    pub window: u64,
    pub call: Call,
    pub request: Request,
}

impl TimelineCall {
    fn parse(call: Call, args: &Value) -> Result<Self, Refusal> {
        let (pid, window) = target(args)?;
        let request = Request::parse(args).map_err(invalid)?;
        if !call.delivery.is_foreground() {
            let detail = "timed input needs the foreground";
            return Err(Refusal::background(detail).target(pid, window));
        }
        Ok(Self {
            pid,
            window,
            call,
            request,
        })
    }
}

pub fn input_timeline<F, R>(wire: &mut Wire, play: F)
where
    F: Fn(TimelineCall) -> R + Clone + Send + Sync + 'static,
    R: Future<Output = Result<Report, Refusal>> + Send + 'static,
{
    let def = ToolDef {
        name: "input_timeline".into(),
        description:
            "Windows: run one program of timed input in a window in the foreground: keys, \
            mouse buttons, motion, wheel, and a pen with pressure and tilt. Each event runs at its \
            at_ms, in order. What is still held at the end, after an error or after the loss of \
            the foreground is released. x and y are pixels of the last screenshot of the window. \
            Use it for games, for canvases and for a press that holds a key. Needs \
            delivery_mode \"foreground\". Do not repeat a program that stopped in the middle."
                .into(),
        input_schema: json!({
            "type": "object",
            "additionalProperties": false,
            "required": ["pid", "window_id", "events"],
            "properties": {
                "pid": {"type": "integer", "minimum": 1, "description": "Process of the window."},
                "window_id": {
                    "type": "integer",
                    "minimum": 1,
                    "description": "Window from list_windows."
                },
                "events": {
                    "type": "array",
                    "minItems": 1,
                    "maxItems": MAX_EVENTS,
                    "description": "The events, in the order of at_ms.",
                    "items": {
                        "type": "object",
                        "additionalProperties": false,
                        "required": ["at_ms", "type"],
                        "properties": {
                            "at_ms": {"type": "integer", "minimum": 0, "maximum": MAX_DURATION_MS,
                                "description": "Milliseconds after the start."},
                            "type": {"type": "string", "enum": ["key_down", "key_up",
                                "button_down", "button_up", "move", "move_relative", "wheel",
                                "pen_down", "pen_move", "pen_up"]},
                            "key": {"type": "string", "description": "Key of key_down and key_up."},
                            "button": {"type": "string",
                                "enum": ["left", "right", "middle", "x1", "x2"],
                                "description": "Default left."},
                            "x": {"type": "number", "minimum": 0},
                            "y": {"type": "number", "minimum": 0},
                            "dx": {"type": "integer", "description": "Raw motion of \
                                move_relative, or detents of wheel, positive to the right."},
                            "dy": {"type": "integer", "description": "Raw motion of \
                                move_relative, or detents of wheel, positive down."},
                            "pressure": {"type": "number", "minimum": 0, "maximum": 1,
                                "description": "Of the pen. Default 0.5."},
                            "tilt_x": {"type": "integer", "minimum": -90, "maximum": 90},
                            "tilt_y": {"type": "integer", "minimum": -90, "maximum": 90},
                            "eraser": {"type": "boolean"},
                            "barrel": {"type": "boolean"}
                        }
                    }
                },
                "delivery_mode": {
                    "type": "string",
                    "enum": ["background", "foreground"],
                    "description": "Must be foreground."
                },
                "session": {"type": "string", "description": "Session of the caller."}
            }
        }),
        read_only: false,
        destructive: true,
        idempotent: false,
        open_world: true,
    };
    wire.register_call_handler(def, move |call, args, _| {
        let play = play.clone();
        async move {
            let played = match TimelineCall::parse(call, &args) {
                Ok(call) => play(call).await,
                Err(refusal) => Err(refusal),
            };
            played.map_or_else(Into::into, timeline_answer)
        }
    });
}

fn timeline_answer(report: Report) -> ToolResult {
    let done = format!(
        "{} of {} events were sent in {} ms",
        report.sent, report.total, report.elapsed_ms
    );
    let timeline = report.to_json();
    let Some(error) = report.error else {
        return ToolResult::text(format!("{done}. Look at the window for the result."))
            .with_structured(json!({"timeline": timeline}));
    };
    if report.sent == 0 && report.released {
        return Refusal::from(error).into();
    }
    let held = if report.released {
        "all that was held is released"
    } else {
        "a key, a button or the pen may still be held"
    };
    Refusal::uncertain(format!("{done}, and {held}: {error:#}")).into()
}

/// The tool with which a host describes its agent. `apply` returns whether the
/// desktop shows a change, or the code of a fault.
pub fn desktop_activity<F, R>(wire: &mut Wire, apply: F)
where
    F: Fn(Value) -> R + Clone + Send + Sync + 'static,
    R: Future<Output = Result<bool, &'static str>> + Send + 'static,
{
    let def = ToolDef {
        name: "agent_desktop_activity".into(),
        description: "For the host: show on the desktop which agent works and where it acts. \
            Sends no input."
            .into(),
        input_schema: json!({
            "type": "object",
            "required": ["operation"],
            "properties": {
                "operation": {
                    "type": "string",
                    "enum": [
                        "configure", "begin", "status_update", "mark_start", "mark_end", "end"
                    ]
                }
            }
        }),
        read_only: true,
        destructive: false,
        idempotent: false,
        open_world: false,
    };
    wire.register_handler(def, move |args| {
        let apply = apply.clone();
        async move {
            match apply(args).await {
                Ok(changed) => {
                    let status = if changed { "accepted" } else { "ignored" };
                    ToolResult::text("The desktop shows the agent.")
                        .with_structured(json!({"status": status}))
                }
                Err(code) => ToolResult::error("The desktop cannot show the agent.")
                    .with_structured(json!({"status": "unavailable", "code": code})),
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Without a class the driver lists a tool, but denies each call of it.
    #[test]
    fn each_tool_of_the_fork_is_reviewed() {
        let mut wire = Wire::new();
        window_state(&mut wire, |_, _, _| async {
            Ok((WindowState::Normal, WindowState::Normal))
        });
        input_timeline(&mut wire, |_| async {
            Err(Refusal::new(RefusalCode::InvalidArguments, "test"))
        });
        desktop_activity(&mut wire, |_| async { Ok(true) });
        crate::fork::register_tools(&mut wire);
        let list = wire.tools_list();
        let names = list["tools"].as_array().unwrap().iter();
        let names: Vec<_> = names.filter_map(|tool| tool["name"].as_str()).collect();
        assert!(names.contains(&"agent_desktop_activity") && names.contains(&"claim_window"));
        for name in names {
            assert!(crate::wire::reviewed_class(name).is_some(), "{name}");
        }
    }
}
