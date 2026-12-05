// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Aleksandr Shpuntenko

//! Native input and human hit regions are mutually exclusive across processes.
//!
//! An action holds shared locks on both files for its entire lifetime. The
//! request lock asks the renderer to yield; the gate proves it has yielded.
//! A renderer may acquire the exclusive gate only while it also owns the
//! exclusive request lock. It must keep the gate until its HWNDs are passive.
//! This ordering also protects an action during renderer election and handoff.

use cua_driver_core::{protocol::ToolResult, tool::DesktopInputGuardFuture};
use serde_json::json;
use std::fs::{File, OpenOptions};
use std::path::Path;
use std::time::Duration;

pub(super) const REQUEST: &str = "native-input-request.lock";
pub(super) const GATE: &str = "interactive-hit-regions.lock";
const WAIT: Duration = Duration::from_millis(350);
const RETRY: Duration = Duration::from_millis(8);

pub(super) fn open(folder: &Path, file: &str) -> std::io::Result<File> {
    OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(folder.join(file))
}

/// Use the OS-known Windows profile folder rather than a caller-controlled
/// environment variable. Both native input and the renderer use this path.
pub(super) fn folder(session: u32) -> Option<std::path::PathBuf> {
    use windows::Win32::System::Com::CoTaskMemFree;
    use windows::Win32::UI::Shell::{FOLDERID_LocalAppData, SHGetKnownFolderPath, KF_FLAG_DEFAULT};
    let path =
        unsafe { SHGetKnownFolderPath(&FOLDERID_LocalAppData, KF_FLAG_DEFAULT, None) }.ok()?;
    let result = unsafe { path.to_string() };
    unsafe {
        CoTaskMemFree(Some(path.0.cast()));
    }
    Some(
        std::path::PathBuf::from(result.ok()?)
            .join("Cua")
            .join("desktop-activity-input")
            .join(session.to_string()),
    )
}

fn refusal() -> ToolResult {
    let code = "desktop_activity_hit_regions_busy";
    let message = "Native input was refused because the desktop activity HUD could not be made click-through.";
    ToolResult::error(message).with_structured(json!({
        "status":"refused", "effect":"refused", "code":code,
        "refusal":{"code":code,"message":message}
    }))
}

struct Suppressed {
    // Release proof before withdrawing the request so no renderer races it.
    _gate: File,
    _request: File,
}

pub(crate) fn suppress_hit_regions() -> DesktopInputGuardFuture {
    Box::pin(async {
        let Some(session) = super::ipc::interactive_session() else {
            // No renderer on a noninteractive or private desktop.
            return Ok(None);
        };
        let folder = folder(session).ok_or_else(refusal)?;
        let (request, gate) = match std::fs::create_dir_all(&folder)
            .and_then(|()| Ok((open(&folder, REQUEST)?, open(&folder, GATE)?)))
        {
            Ok(files) => files,
            Err(_) => return Err(refusal()),
        };
        let deadline = tokio::time::Instant::now() + WAIT;
        for file in [&request, &gate] {
            loop {
                match file.try_lock_shared() {
                    Ok(()) => break,
                    Err(std::fs::TryLockError::WouldBlock)
                        if tokio::time::Instant::now() < deadline =>
                    {
                        tokio::time::sleep(RETRY).await;
                    }
                    Err(_) => return Err(refusal()),
                }
            }
        }
        Ok(Some(Box::new(Suppressed {
            _gate: gate,
            _request: request,
        }) as Box<dyn Send + Sync>))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn input_and_renderer_ownership_are_exclusive_through_handoff() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path();
        let renderer_request = open(path, REQUEST).unwrap();
        let renderer_gate = open(path, GATE).unwrap();
        let input_request = open(path, REQUEST).unwrap();
        let input_gate = open(path, GATE).unwrap();
        renderer_request.try_lock().unwrap();
        renderer_gate.try_lock().unwrap();
        assert!(matches!(
            input_request.try_lock_shared(),
            Err(std::fs::TryLockError::WouldBlock)
        ));
        renderer_request.unlock().unwrap();
        input_request.try_lock_shared().unwrap();
        assert!(matches!(
            input_gate.try_lock_shared(),
            Err(std::fs::TryLockError::WouldBlock)
        ));
        drop(renderer_gate); // The owner demotes or destroys every hit region before dropping it.
        input_gate.try_lock_shared().unwrap();
        let successor = open(path, GATE).unwrap();
        assert!(matches!(
            successor.try_lock(),
            Err(std::fs::TryLockError::WouldBlock)
        ));
        assert!(matches!(
            renderer_request.try_lock(),
            Err(std::fs::TryLockError::WouldBlock)
        ));
        drop(input_gate);
        drop(input_request);
        renderer_request.try_lock().unwrap();
        successor.try_lock().unwrap();
    }
}
