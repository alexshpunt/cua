// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Aleksandr Shpuntenko

//! `input_timeline`, a tool of this fork: keys, buttons, motion, wheel and pen at
//! their times in one call.

use super::{blocking, target::bitmap_to_screen, Native};
use crate::{
    focus::{Front, Fronted, Purpose},
    input::{mouse, timeline as native},
    timeline::{Event, Report, Request, MAX_DURATION_MS, MAX_EVENTS},
};
use cua_driver_core::{
    command::Call,
    os::{Refusal, RefusalCode},
    protocol::ToolResult,
    wire::{ToolDef, Wire},
};
use serde_json::{json, Value};

pub(crate) fn register(wire: &mut Wire, os: Native) {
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
    wire.register_handler(def, move |args| {
        let os = os.clone();
        async move {
            match run(&os, &args).await {
                Ok(report) => answer(report),
                Err(refusal) => refusal.into(),
            }
        }
    });
}

async fn run(os: &Native, args: &Value) -> Result<Report, Refusal> {
    let invalid = |what: &'static str| Refusal::new(RefusalCode::InvalidArguments, what);
    let pid = args["pid"].as_u64().and_then(|pid| u32::try_from(pid).ok());
    let pid = pid.ok_or_else(|| invalid("pid must be a process id"))?;
    let window = args["window_id"].as_u64().filter(|&window| window > 0);
    let window = window.ok_or_else(|| invalid("window_id must be a window"))?;
    let request = Request::parse(args).map_err(invalid)?;
    let call = Call::parse(args);
    if !call.delivery.is_foreground() {
        let detail = "timed input needs the foreground";
        return Err(Refusal::background(detail).target(pid, window));
    }
    let scale = os
        .state
        .snapshots
        .screenshot_scale(pid as i32, Some(window), &call)?;
    let program = request.into_program(scale).map_err(invalid)?;
    blocking(move || {
        let owner = crate::win32::window_owner_pid(window);
        if owner != Some(pid) {
            return Err(super::observe::not_of(pid, window, owner));
        }
        native::check_keys(&program)?;
        let points: Vec<_> = program
            .iter()
            .filter_map(|timed| match timed.event {
                Event::Move { x, y }
                | Event::PenDown { x, y, .. }
                | Event::PenMove { x, y, .. }
                | Event::PenUp { x, y, .. } => Some(bitmap_to_screen(window, x, y)),
                _ => None,
            })
            .collect();
        mouse::refuse_outside(window, &points)?;
        let purpose = Purpose::Pointer;
        let front = Fronted::acquire(Front { window, purpose })?;
        native::run(&front, &program, bitmap_to_screen)
    })
    .await?
}

fn answer(report: Report) -> ToolResult {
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
