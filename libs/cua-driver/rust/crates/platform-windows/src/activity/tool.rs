// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Aleksandr Shpuntenko

//! The tool with which a host describes its agent.

use super::{hit_gate, publisher, Message};
use cua_driver_core::{
    fork::{self, tools},
    wire::Wire,
};

/// Nothing shows on the desktop, unless the host of this process asks for it.
pub(crate) fn register(wire: &mut Wire) {
    if !fork::enabled("CUA_DESKTOP_ACTIVITY") {
        return;
    }
    // Any process can draw the list over the target, also when this one does not.
    fork::before_desktop_input(hit_gate::make_way);
    tools::desktop_activity(wire, |message| async move {
        let message = serde_json::from_value::<Message>(message);
        let message = message.map_err(|_| "invalid_desktop_activity")?;
        // It writes a small file.
        let applied = tokio::task::spawn_blocking(|| publisher::apply(message)).await;
        applied.unwrap_or(Err("desktop_activity_unavailable"))
    });
}
