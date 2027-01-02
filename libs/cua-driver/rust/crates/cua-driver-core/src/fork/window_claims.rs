// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Aleksandr Shpuntenko

//! Windows that one agent holds on a desktop with several agents.
//!
//! Each agent drives the desktop through its own driver process. An agent claims
//! a window to keep the others out: its process holds an exclusive lock on
//! `<window_id>-<pid>.lock` in the temporary directory of the user, and the other
//! processes refuse input to this window meanwhile. The operating system releases
//! the lock when the process exits, so an agent that crashed frees its windows.
//!
//! The pid is a part of the name, because the system can give the handle of a
//! closed window to a window of another process. A file beside the lock names the
//! holder for refusals: Windows does not let others read a locked file.

use crate::{
    protocol::ToolResult,
    wire::{ToolDef, Wire},
};
use serde_json::{json, Value};
use std::{
    collections::HashMap,
    fs::{File, OpenOptions, TryLockError},
    path::PathBuf,
    sync::{LazyLock, Mutex, MutexGuard},
    time::{Duration, Instant},
};

const CODE: &str = "window_claimed";
const UNKNOWN_HOLDER: &str = "another agent";
const HOLDER_MAX_CHARS: usize = 80;
/// Another process can hold a lock for a moment only to look at it.
const LOOK: Duration = Duration::from_millis(150);
const POLL: Duration = Duration::from_millis(5);

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
struct Claimed {
    window: u64,
    pid: u32,
}

/// The claims of one folder. A process has one, and a test has its own.
struct Claims {
    folder: PathBuf,
    held: Mutex<HashMap<Claimed, File>>,
}

static CLAIMS: LazyLock<Claims> =
    LazyLock::new(|| Claims::new(std::env::temp_dir().join("cua-driver-window-claims")));

#[derive(Debug)]
enum NotClaimed {
    HeldBy(String),
    Failed(std::io::Error),
}

impl Claims {
    fn new(folder: PathBuf) -> Self {
        Self {
            folder,
            held: Mutex::default(),
        }
    }

    fn held(&self) -> MutexGuard<'_, HashMap<Claimed, File>> {
        self.held
            .lock()
            .unwrap_or_else(|poison| poison.into_inner())
    }

    fn file(&self, claimed: Claimed, extension: &str) -> PathBuf {
        let Claimed { window, pid } = claimed;
        self.folder.join(format!("{window}-{pid}.{extension}"))
    }

    fn holder(&self, claimed: Claimed) -> String {
        std::fs::read(self.file(claimed, "json"))
            .ok()
            .and_then(|bytes| serde_json::from_slice::<Value>(&bytes).ok())
            .and_then(|value| holder_name(value["holder"].as_str()))
            .unwrap_or_else(|| UNKNOWN_HOLDER.to_owned())
    }

    /// A claim of a window that this process holds already gives it a new holder.
    async fn claim(&self, claimed: Claimed, holder: &str) -> Result<(), NotClaimed> {
        if !self.held().contains_key(&claimed) {
            std::fs::create_dir_all(&self.folder).map_err(NotClaimed::Failed)?;
            let mut options = OpenOptions::new();
            options.read(true).write(true).create(true).truncate(false);
            let file = options.open(self.file(claimed, "lock"));
            let file = file.map_err(NotClaimed::Failed)?;
            if !lock(&file).await.map_err(NotClaimed::Failed)? {
                return Err(NotClaimed::HeldBy(self.holder(claimed)));
            }
            self.held().insert(claimed, file);
        }
        // A rename, so no reader sees half of it. Without the file the claim
        // counts all the same.
        let staged = self.file(claimed, &format!("{}.tmp", std::process::id()));
        if std::fs::write(&staged, json!({ "holder": holder }).to_string()).is_ok()
            && std::fs::rename(&staged, self.file(claimed, "json")).is_err()
        {
            let _ = std::fs::remove_file(&staged);
        }
        Ok(())
    }

    fn release(&self, window: u64) -> bool {
        let mut held = self.held();
        let before = held.len();
        held.retain(|claimed, _| {
            if claimed.window == window {
                // While the lock still keeps others out. The lock file stays:
                // without it, one that has it open and one that makes it again
                // could both hold the window.
                let _ = std::fs::remove_file(self.file(*claimed, "json"));
            }
            claimed.window != window
        });
        held.len() < before
    }

    /// The agent of another process that holds the window.
    async fn other_holder(&self, claimed: Claimed) -> Option<String> {
        if self.held().contains_key(&claimed) {
            return None;
        }
        // Without the file nobody ever claimed the window.
        let mut options = OpenOptions::new();
        let file = options.read(true).write(true);
        let file = file.open(self.file(claimed, "lock")).ok()?;
        match lock(&file).await {
            Ok(false) => Some(self.holder(claimed)),
            Ok(true) | Err(_) => None,
        }
    }
}

/// Whether the file is ours now. An idle lock needs no wait.
async fn lock(file: &File) -> std::io::Result<bool> {
    let deadline = Instant::now() + LOOK;
    loop {
        match file.try_lock() {
            Ok(()) => return Ok(true),
            Err(TryLockError::WouldBlock) if Instant::now() < deadline => {
                tokio::time::sleep(POLL).await
            }
            Err(TryLockError::WouldBlock) => return Ok(false),
            Err(TryLockError::Error(error)) => return Err(error),
        }
    }
}

/// Refuse a change of a window that the agent of another process holds.
pub(crate) async fn admit(window: Option<u64>, pid: Option<u32>) -> Result<(), ToolResult> {
    let (Some(window), Some(pid)) = (window, pid) else {
        return Ok(());
    };
    match CLAIMS.other_holder(Claimed { window, pid }).await {
        Some(holder) => Err(refusal(window, &holder)),
        None => Ok(()),
    }
}

fn refusal(window: u64, holder: &str) -> ToolResult {
    let message = format!(
        "{CODE}: window {window} is held by {holder}; nothing was sent. Work in another window, \
         or wait until that agent releases it."
    );
    let mut refused = super::refusal(CODE, &message);
    if let Some(structured) = &mut refused.structured_content {
        structured["window_id"] = window.into();
        structured["holder"] = holder.into();
    }
    refused
}

/// One line that other agents can read.
fn holder_name(name: Option<&str>) -> Option<String> {
    let clean = name?.chars().filter(|character| !character.is_control());
    let clean: String = clean.take(HOLDER_MAX_CHARS).collect();
    let clean = clean.trim();
    (!clean.is_empty()).then(|| clean.to_owned())
}

pub(crate) fn register(wire: &mut Wire) {
    let def = |name: &str, description: &str, input_schema| ToolDef {
        name: name.into(),
        description: description.into(),
        input_schema,
        read_only: false,
        destructive: false,
        idempotent: true,
        open_world: false,
    };
    let session = json!({"type": "string", "description": "Session of the caller."});
    let claim = def(
        "claim_window",
        "Hold a window for this driver process: other Cua Driver processes on this desktop then \
         refuse input and window changes there with window_claimed and the name of the holder. \
         The hold lasts until release_window or the end of this process. A window that another \
         process holds is refused with window_claimed.",
        json!({
            "type": "object",
            "additionalProperties": false,
            "required": ["pid", "window_id", "holder"],
            "properties": {
                "pid": {"type": "integer", "minimum": 1, "description": "Process of the window."},
                "window_id": {"type": "integer", "minimum": 1, "description": "Window to hold."},
                "holder": {
                    "type": "string",
                    "maxLength": HOLDER_MAX_CHARS,
                    "description": "Name of the agent, for the other agents."
                },
                "session": session
            }
        }),
    );
    wire.register_handler(claim, |args| async move {
        let pid = args["pid"].as_u64().and_then(|pid| u32::try_from(pid).ok());
        let (Some(pid), Some(window)) = (pid, args["window_id"].as_u64()) else {
            return super::refusal(
                "invalid_arguments",
                "claim_window needs a pid and a window_id",
            );
        };
        let Some(holder) = holder_name(args["holder"].as_str()) else {
            return super::refusal(
                "invalid_arguments",
                "claim_window needs the name of a holder",
            );
        };
        match CLAIMS.claim(Claimed { window, pid }, &holder).await {
            Ok(()) => ToolResult::text(format!("Holding window {window} as {holder}."))
                .with_structured(json!({
                    "status": "claimed",
                    "pid": pid,
                    "window_id": window,
                    "holder": holder,
                })),
            Err(NotClaimed::HeldBy(other)) => refusal(window, &other),
            Err(NotClaimed::Failed(error)) => {
                super::refusal("operation_failed", &format!("the claim failed: {error}"))
            }
        }
    });
    let release = def(
        "release_window",
        "Release a window that this driver process holds with claim_window, so that other agents \
         can act on it again. status is not_held when this process did not hold it.",
        json!({
            "type": "object",
            "additionalProperties": false,
            "required": ["window_id"],
            "properties": {
                "window_id": {
                    "type": "integer",
                    "minimum": 1,
                    "description": "Window to release."
                },
                "session": session
            }
        }),
    );
    wire.register_handler(release, |args| async move {
        let Some(window) = args["window_id"].as_u64() else {
            return super::refusal("invalid_arguments", "release_window needs a window_id");
        };
        let (status, text) = if CLAIMS.release(window) {
            ("released", format!("Released window {window}."))
        } else {
            let text = format!("This process did not hold window {window}.");
            ("not_held", text)
        };
        ToolResult::text(text).with_structured(json!({"status": status, "window_id": window}))
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    const WINDOW: Claimed = Claimed {
        window: 9101,
        pid: 42,
    };

    fn holder_at(folder: &std::path::Path) -> Claims {
        Claims::new(folder.to_owned())
    }

    #[tokio::test]
    async fn a_window_of_another_agent_is_refused_until_that_agent_is_gone() {
        let folder = tempfile::tempdir().unwrap();
        // Two holders with their own handles stand for two processes.
        let (alpha, beta) = (holder_at(folder.path()), holder_at(folder.path()));
        assert_eq!(beta.other_holder(WINDOW).await, None);
        alpha.claim(WINDOW, "agent Alpha").await.unwrap();
        assert_eq!(alpha.other_holder(WINDOW).await, None);
        let seen = beta.other_holder(WINDOW).await;
        assert_eq!(seen.as_deref(), Some("agent Alpha"));
        let refused = beta.claim(WINDOW, "agent Beta").await;
        assert!(matches!(refused, Err(NotClaimed::HeldBy(name)) if name == "agent Alpha"));
        // The handle of the window now belongs to another process.
        let reused = Claimed { pid: 43, ..WINDOW };
        assert_eq!(beta.other_holder(reused).await, None);
        // The process ends without a release.
        drop(alpha);
        assert_eq!(beta.other_holder(WINDOW).await, None);
        beta.claim(WINDOW, "agent Beta").await.unwrap();
    }

    #[tokio::test]
    async fn a_second_claim_renames_the_holder_and_a_release_frees_the_window() {
        let folder = tempfile::tempdir().unwrap();
        let (alpha, beta) = (holder_at(folder.path()), holder_at(folder.path()));
        alpha.claim(WINDOW, "agent Alpha").await.unwrap();
        alpha.claim(WINDOW, "agent Gamma").await.unwrap();
        let seen = beta.other_holder(WINDOW).await;
        assert_eq!(seen.as_deref(), Some("agent Gamma"));
        assert!(alpha.release(WINDOW.window));
        assert!(!alpha.release(WINDOW.window));
        assert_eq!(beta.other_holder(WINDOW).await, None);
    }

    #[test]
    fn the_name_of_a_holder_is_one_short_line() {
        assert_eq!(holder_name(Some("  Pi\u{7} ")).as_deref(), Some("Pi"));
        assert_eq!(holder_name(Some(" \n ")), None);
        let long = holder_name(Some(&"x".repeat(200))).unwrap();
        assert_eq!(long.chars().count(), HOLDER_MAX_CHARS);
    }
}
