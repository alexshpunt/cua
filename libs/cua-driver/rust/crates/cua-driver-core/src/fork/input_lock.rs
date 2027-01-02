// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Aleksandr Shpuntenko

//! One action at a time on a desktop that several driver processes share.
//!
//! With `CUA_SHARED_INPUT_LOCK=1` an action that needs the desktop holds an
//! exclusive lock on a file in the temporary directory of the user, so the typed
//! text, the drag or the timeline of one agent cannot mix with the input of
//! another. The lock orders agents only, not the person. The operating system
//! releases it when the process exits.
//!
//! [`crate::lanes`] orders the calls inside one process. The turn lives in the
//! hold of its desktop lane, so a worker that outlives its call keeps it.

use super::human_stop;
use crate::protocol::ToolResult;
use std::{
    fs::{File, OpenOptions, TryLockError},
    path::{Path, PathBuf},
    sync::LazyLock,
    time::{Duration, Instant},
};

const CODE: &str = "input_busy";
/// How long a call waits for the action of another agent.
const WAIT: Duration = Duration::from_secs(60);
const POLL: Duration = Duration::from_millis(10);

static LOCK: LazyLock<Option<PathBuf>> = LazyLock::new(|| {
    super::enabled("CUA_SHARED_INPUT_LOCK")
        .then(|| std::env::temp_dir().join("cua-driver-shared-input.lock"))
});

/// The hold of this process. To drop it is to release it.
pub(crate) struct InputTurn(#[allow(dead_code)] File);

/// Wait for the turn. `None` when the host did not ask for the lock.
pub(crate) async fn acquire() -> Result<Option<InputTurn>, ToolResult> {
    match LOCK.as_deref() {
        Some(path) => acquire_at(path, WAIT).await.map(Some),
        None => Ok(None),
    }
}

async fn acquire_at(path: &Path, wait: Duration) -> Result<InputTurn, ToolResult> {
    let unavailable = |error: std::io::Error| {
        let path = path.display();
        let message = format!("the shared input lock {path} is unavailable: {error}");
        super::refusal(CODE, &format!("{CODE}: {message}; nothing was sent"))
    };
    let mut options = OpenOptions::new();
    options.read(true).write(true).create(true).truncate(false);
    let file = options.open(path).map_err(unavailable)?;
    let deadline = Instant::now() + wait;
    loop {
        if human_stop::stopped().is_some() {
            return Err(human_stop::refusal());
        }
        match file.try_lock() {
            Ok(()) => return Ok(InputTurn(file)),
            Err(TryLockError::WouldBlock) if Instant::now() < deadline => {
                tokio::time::sleep(POLL).await
            }
            Err(TryLockError::WouldBlock) => {
                let message = format!(
                    "{CODE}: the input of another agent on this desktop did not finish within \
                     {} s; nothing was sent",
                    wait.as_secs()
                );
                return Err(super::refusal(CODE, &message));
            }
            Err(TryLockError::Error(error)) => return Err(unavailable(error)),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn a_second_process_waits_for_the_turn_and_then_refuses() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("lock");
        let short = Duration::from_millis(30);
        let turn = acquire_at(&path, short).await.unwrap();
        // A second handle stands for a second process.
        let Err(busy) = acquire_at(&path, short).await else {
            panic!("two turns at once");
        };
        assert_eq!(busy.structured_content.unwrap()["code"], CODE);
        let waiting = acquire_at(&path, Duration::from_secs(10));
        let release = async {
            tokio::time::sleep(short).await;
            drop(turn);
        };
        let (next, ()) = tokio::join!(waiting, release);
        assert!(next.is_ok());
    }
}
