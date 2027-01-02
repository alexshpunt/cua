// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Aleksandr Shpuntenko

//! The tool with which a host describes its agent.

use super::{hit_gate, publisher, Message};
use cua_driver_core::{
    fork,
    protocol::ToolResult,
    wire::{ToolDef, Wire},
};
use serde_json::json;

const TOOL: &str = "agent_desktop_activity";

/// Nothing shows on the desktop, unless the host of this process asks for it.
pub(crate) fn register(wire: &mut Wire) {
    if !fork::enabled("CUA_DESKTOP_ACTIVITY") {
        return;
    }
    // Any process can draw the list over the target, also when this one does not.
    fork::before_desktop_input(hit_gate::make_way);
    let def = ToolDef {
        name: TOOL.into(),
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
    wire.register_handler(def, |args| async move {
        let done = match serde_json::from_value::<Message>(args) {
            // It writes a small file.
            Ok(message) => tokio::task::spawn_blocking(|| publisher::apply(message))
                .await
                .unwrap_or(Err("desktop_activity_unavailable")),
            Err(_) => Err("invalid_desktop_activity"),
        };
        match done {
            Ok(changed) => ToolResult::text("The desktop shows the agent.")
                .with_structured(json!({"status": if changed { "accepted" } else { "ignored" }})),
            Err(code) => ToolResult::error("The desktop cannot show the agent.")
                .with_structured(json!({"status": "unavailable", "code": code})),
        }
    });
}
