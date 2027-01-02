// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Aleksandr Shpuntenko

//! The person at the machine ends all agent input of this process.
//!
//! A platform signal, on Windows three physical Escape presses, calls
//! [`trigger`]. From then on the process refuses every tool that is not
//! read-only, and running input stops at its next step. The stop lasts until the
//! process exits: a host that wants to continue starts a new driver once the
//! person allows it.

use crate::protocol::ToolResult;
use std::sync::atomic::{AtomicBool, Ordering};

pub const CODE: &str = "human_stop";

/// What a refusal and an interrupted action say.
pub const MESSAGE: &str = "human_stop: the human pressed Escape three times and stopped agent \
    input. This driver accepts no more input; the host starts a new one when the human allows it.";

static STOPPED: AtomicBool = AtomicBool::new(false);

/// Callable from any thread, also from a hook.
pub fn trigger() {
    STOPPED.store(true, Ordering::Release);
}

pub fn stopped() -> Option<&'static str> {
    STOPPED.load(Ordering::Acquire).then_some(MESSAGE)
}

pub fn check() -> anyhow::Result<()> {
    stopped().map_or(Ok(()), |why| Err(anyhow::anyhow!(why)))
}

pub(crate) fn refusal() -> ToolResult {
    super::refusal(CODE, MESSAGE)
}
