// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Aleksandr Shpuntenko

//! What an operating system does before input that can land on any window, such
//! as to let it through its own windows on the desktop.

use crate::protocol::ToolResult;
use std::{future::Future, pin::Pin, sync::OnceLock};

/// Holds for one input.
pub type InputGuard = Box<dyn Send + Sync>;
/// An error is the reason why the input would land on the wrong window.
pub type InputGuardFuture =
    Pin<Box<dyn Future<Output = Result<Option<InputGuard>, &'static str>> + Send>>;

static BEFORE: OnceLock<fn() -> InputGuardFuture> = OnceLock::new();

pub fn before_desktop_input(guard: fn() -> InputGuardFuture) {
    let _ = BEFORE.set(guard);
}

pub(crate) async fn acquire() -> Result<Option<InputGuard>, ToolResult> {
    let Some(guard) = BEFORE.get() else {
        return Ok(None);
    };
    let refusal = |reason| super::refusal("desktop_activity_hit_regions_busy", reason);
    guard().await.map_err(refusal)
}
