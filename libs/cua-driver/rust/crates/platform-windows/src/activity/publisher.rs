// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Aleksandr Shpuntenko

//! Publishes the agent of this process, and draws the agents of all processes
//! when this one holds the lease for it.

use super::{
    details_pipe::{self, Cache, Reference},
    native::Renderer,
    Agent, Details, Message, Outcome, Session, RECENT_MS, STALE_MS,
};
use cua_driver_core::fork::human_stop;
use serde::{Deserialize, Serialize};
use std::fs::{self, File, OpenOptions};
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{mpsc, Mutex, MutexGuard, OnceLock, PoisonError};
use std::time::Duration;
use windows::Win32::System::StationsAndDesktops::{
    GetProcessWindowStation, GetUserObjectInformationW, UOI_NAME,
};
use windows::Win32::System::SystemInformation::GetTickCount64;

/// The process that holds it draws the agents.
const RENDERER_LOCK: &str = "renderer.lock";
const MAX_ROWS: usize = 128;
const MAX_BYTES: u64 = 128 * 1024;
const HEARTBEAT_MS: u64 = 500;
const REFRESH_MS: u64 = 70;
const FRAME_MS: u64 = 16;
/// The lease changes its process rarely.
const LEASE_MS: u64 = 250;

#[derive(Deserialize, Serialize)]
struct Snapshot {
    seen: u64,
    /// 1: this process makes the list passive for its input.
    #[serde(default)]
    hit_protocol: u8,
    rows: Vec<Agent>,
}

struct Publisher {
    id: String,
    desktop: u32,
    folder: PathBuf,
    path: PathBuf,
    staging: PathBuf,
    agent: Mutex<Session>,
    visible: AtomicBool,
    /// Held while the file changes, so an old row cannot follow a new one.
    writing: Mutex<()>,
    wake: mpsc::SyncSender<()>,
}

static PUBLISHER: OnceLock<Option<Publisher>> = OnceLock::new();

/// Take in what the host says. `false` is for a message that came too late.
pub(super) fn apply(message: Message) -> Result<bool, &'static str> {
    let publisher = PUBLISHER.get_or_init(start).as_ref();
    let publisher = publisher.ok_or("desktop_activity_unavailable")?;
    // A person sees the begin and the end at once, also when the host quits.
    let at_once = matches!(message, Message::Begin { .. } | Message::End { .. });
    let changed = publisher.agent().apply(message, now())?;
    if changed {
        if at_once {
            let _ = publisher.publish();
        }
        let _ = publisher.wake.try_send(());
    }
    Ok(changed)
}

fn now() -> u64 {
    unsafe { GetTickCount64() }
}

/// The Windows session of this process, if a person can see its desktop.
pub(super) fn interactive_session() -> Option<u32> {
    let desktop = crate::diagnostics::desktop_state();
    let session = desktop.session_id.filter(|id| *id != 0)?;
    if !desktop
        .thread_desktop_name
        .as_deref()?
        .eq_ignore_ascii_case("Default")
    {
        return None;
    }
    let station = unsafe { GetProcessWindowStation() }.ok()?;
    let mut name = [0u16; 64];
    unsafe {
        GetUserObjectInformationW(
            windows::Win32::Foundation::HANDLE(station.0),
            UOI_NAME,
            Some(name.as_mut_ptr().cast()),
            std::mem::size_of_val(&name) as u32,
            None,
        )
        .ok()?;
    }
    let end = name.iter().position(|c| *c == 0)?;
    if !String::from_utf16_lossy(&name[..end]).eq_ignore_ascii_case("WinSta0") {
        return None;
    }
    Some(session)
}

fn try_renderer_lease(folder: &Path) -> Option<File> {
    let file = OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(folder.join(RENDERER_LOCK))
        .ok()?;
    file.try_lock().ok()?;
    Some(file)
}

fn start() -> Option<Publisher> {
    let desktop = interactive_session()?;
    // Drivers from 0.73 on read and draw the rows of each other here.
    let folder = PathBuf::from(std::env::var_os("LOCALAPPDATA")?)
        .join("Cua")
        .join("desktop-activity-v3")
        .join(desktop.to_string());
    fs::create_dir_all(&folder).ok()?;
    let id = format!("{}-{}", std::process::id(), uuid::Uuid::new_v4().simple());
    let (wake, woken) = mpsc::sync_channel(1);
    std::thread::Builder::new()
        .name("cua-desktop-activity".into())
        .spawn(move || {
            if let Some(publisher) = PUBLISHER.wait().as_ref() {
                publisher.run(&woken);
            }
        })
        .ok()?;
    Some(Publisher {
        path: folder.join(format!("{id}.json")),
        staging: folder.join(format!("{id}.tmp")),
        agent: Mutex::new(Session::new(format!("{id}/00"))),
        id,
        desktop,
        folder,
        visible: AtomicBool::new(false),
        writing: Mutex::default(),
        wake,
    })
}

fn read_snapshot(path: &Path) -> io::Result<Snapshot> {
    let mut buffer = Vec::new();
    File::open(path)?
        .take(MAX_BYTES + 1)
        .read_to_end(&mut buffer)?;
    if buffer.len() as u64 > MAX_BYTES {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "oversize snapshot",
        ));
    }
    serde_json::from_slice(&buffer)
        .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))
}

fn is_snapshot(path: &Path) -> bool {
    path.extension().and_then(|value| value.to_str()) == Some("json")
}

/// Read the agents of all processes. The flag says whether all of them make the
/// list passive for their input, so that it may take the clicks of a person.
fn read_rows(folder: &Path, own: &Path) -> (Vec<Agent>, bool) {
    let mut rows = Vec::new();
    let mut polite = true;
    let Ok(files) = fs::read_dir(folder) else {
        return (rows, false);
    };
    for path in files.flatten().map(|file| file.path()) {
        if !is_snapshot(&path) {
            continue;
        }
        let Ok(snapshot) = read_snapshot(&path) else {
            continue;
        };
        let now = now();
        let age = now.saturating_sub(snapshot.seen);
        // The clock starts again with the computer.
        let from_before = snapshot.seen.saturating_sub(now) >= STALE_MS;
        if age >= RECENT_MS + STALE_MS || from_before {
            let same = read_snapshot(&path).is_ok_and(|current| current.seen == snapshot.seen);
            if path != own && same {
                let _ = fs::remove_file(path);
            }
            continue;
        }
        polite &= age >= STALE_MS || snapshot.hit_protocol == 1;
        for mut row in snapshot.rows.into_iter().take(MAX_ROWS) {
            row.age(snapshot.seen, now);
            if row.visible() {
                rows.push(row);
            }
        }
    }
    rows.sort_by(|a, b| b.active.cmp(&a.active).then_with(|| a.id.cmp(&b.id)));
    rows.truncate(MAX_ROWS);
    (rows, polite)
}

impl Publisher {
    fn agent(&self) -> MutexGuard<'_, Session> {
        self.agent.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn publish(&self) -> io::Result<()> {
        let _writing = self.writing.lock().unwrap_or_else(PoisonError::into_inner);
        let seen = now();
        let row = self.agent().project(seen);
        self.visible.store(row.visible(), Ordering::Relaxed);
        if !row.visible() {
            let _ = fs::remove_file(&self.path);
            return Ok(());
        }
        let snapshot = Snapshot {
            seen,
            hit_protocol: 1,
            rows: vec![row],
        };
        fs::write(&self.staging, serde_json::to_vec(&snapshot)?)?;
        fs::rename(&self.staging, &self.path)
    }

    fn details(&self, reference: &Reference) -> Option<Details> {
        let agent = self.agent();
        details_pipe::is_current(&agent.row, now(), reference).then(|| agent.details.clone())
    }

    fn run(&'static self, woken: &mpsc::Receiver<()>) {
        let lookup = move |reference: &Reference| self.details(reference);
        let mut details = Cache::start(self.desktop, &self.id, lookup);
        // The lease drops after the renderer, so two never draw at once.
        let mut drawing: Option<(Renderer, File)> = None;
        let mut rows = (Vec::new(), false);
        let mut dirty = false;
        let (mut published, mut asked, mut read) = (0, 0, 0);
        loop {
            let animating = drawing.as_ref().is_some_and(|(r, _)| r.animating());
            let interval = match self.visible.load(Ordering::Relaxed) {
                true if animating => FRAME_MS,
                true => REFRESH_MS,
                false => HEARTBEAT_MS,
            };
            match woken.recv_timeout(Duration::from_millis(interval)) {
                Ok(()) => dirty = true,
                Err(mpsc::RecvTimeoutError::Timeout) => {}
                Err(mpsc::RecvTimeoutError::Disconnected) => return,
            }
            let now = now();
            if human_stop::stopped().is_some() {
                self.agent().finish(Outcome::Interrupted, now);
                let _ = self.publish();
                return;
            }
            let since = now.saturating_sub(published);
            if (dirty && since >= 50) || since >= HEARTBEAT_MS {
                let _ = self.publish();
                (dirty, published) = (false, now);
            }
            if !self.visible.load(Ordering::Relaxed) {
                drawing = None;
                read = 0;
                continue;
            }
            if drawing.is_none() && now.saturating_sub(asked) >= LEASE_MS {
                asked = now;
                drawing = try_renderer_lease(&self.folder)
                    .and_then(|lease| Some((Renderer::new(&self.folder, self.desktop)?, lease)));
            }
            let Some((renderer, _)) = &mut drawing else {
                continue;
            };
            if now.saturating_sub(read) >= REFRESH_MS {
                rows = read_rows(&self.folder, &self.path);
                if let Some(details) = &mut details {
                    details.refresh(now, &rows.0);
                }
                read = now;
            }
            renderer.render(&rows.0, rows.1, now, details.as_ref());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_list_takes_clicks_only_when_every_live_process_lets_input_through() {
        let folder = tempfile::tempdir().unwrap();
        let own = folder.path().join("own.json");
        let mut session = Session::new("1-a/00".into());
        for message in [
            r#"{"operation": "configure", "label": "Tests"}"#,
            r#"{"operation": "begin", "intent": "Work", "generation": 1}"#,
        ] {
            let message = serde_json::from_str(message).unwrap();
            session.apply(message, now()).unwrap();
        }
        let mut publish = |file: &str, seen, hit_protocol| {
            let rows = vec![session.project(now())];
            let snapshot = Snapshot {
                seen,
                hit_protocol,
                rows,
            };
            let text = serde_json::to_vec(&snapshot).unwrap();
            fs::write(folder.path().join(file), text).unwrap();
        };
        publish("own.json", now(), 1);
        let (rows, polite) = read_rows(folder.path(), &own);
        assert_eq!((rows.len(), polite), (1, true));
        publish("older.json", now(), 0);
        let (rows, polite) = read_rows(folder.path(), &own);
        assert_eq!((rows.len(), polite), (2, false));
        // A file from before the last start of Windows.
        publish("older.json", now() + 10 * STALE_MS, 0);
        assert_eq!(read_rows(folder.path(), &own).0.len(), 1);
        assert!(!folder.path().join("older.json").exists());
    }
}
