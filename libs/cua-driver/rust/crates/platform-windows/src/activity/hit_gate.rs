// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Aleksandr Shpuntenko

//! Native input and human hit regions are mutually exclusive across processes.
//!
//! An action holds shared locks on both files for its entire lifetime. The
//! request lock asks the renderer to yield; the gate proves it has yielded.
//! A renderer may acquire the exclusive gate only while it also owns the
//! exclusive request lock. It must keep the gate until its HWNDs are passive.
//! This ordering also protects an action during renderer election and handoff.

use cua_driver_core::fork::{InputGuard, InputGuardFuture};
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

struct Passive {
    // The gate opens before the request ends, so no renderer races it.
    _gate: File,
    _request: File,
}

/// Make the list passive for one input. `None` is for a desktop without a list.
pub(super) fn make_way() -> InputGuardFuture {
    Box::pin(async {
        let Some(session) = super::publisher::interactive_session() else {
            return Ok(None);
        };
        let busy = || "the list of agents on the desktop did not let the input through";
        let folder = folder(session).ok_or_else(busy)?;
        std::fs::create_dir_all(&folder).map_err(|_| busy())?;
        let request = open(&folder, REQUEST).map_err(|_| busy())?;
        let gate = open(&folder, GATE).map_err(|_| busy())?;
        let deadline = tokio::time::Instant::now() + WAIT;
        for file in [&request, &gate] {
            while let Err(error) = file.try_lock_shared() {
                let held = matches!(error, std::fs::TryLockError::WouldBlock);
                if !held || tokio::time::Instant::now() >= deadline {
                    return Err(busy());
                }
                tokio::time::sleep(RETRY).await;
            }
        }
        Ok(Some(Box::new(Passive {
            _gate: gate,
            _request: request,
        }) as InputGuard))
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
