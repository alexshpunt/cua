// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Aleksandr Shpuntenko

//! One heartbeat file per process and one renderer lease per protocol and interactive desktop.
//! Legacy files can veto hit-testing, but never participate in election or authorize input.

use super::*;
use cua_driver_core::session::SessionEndReason;
use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{mpsc, Mutex, OnceLock};
use std::time::Duration;
use windows::Win32::System::StationsAndDesktops::{
    GetProcessWindowStation, GetUserObjectInformationW, UOI_NAME,
};
use windows::Win32::System::SystemInformation::GetTickCount64;

const MAX_LOCAL: usize = 16;
const MAX_ROWS: usize = 128;
const MAX_BYTES: u64 = 128 * 1024;
const HEARTBEAT_MS: u64 = 500;
const DESKTOP_REFRESH_MS: u64 = 70;
const RENDERER_LOCK: &str = "renderer.lock";

#[derive(Deserialize, Serialize)]
struct Snapshot {
    seen: u64,
    #[serde(default)]
    hit_protocol: u8,
    rows: Vec<Agent>,
}

#[derive(Default)]
struct Publications {
    sessions: BTreeMap<String, Session>,
    retired: Vec<Agent>,
    next_id: u64,
}

impl Publications {
    fn project(&mut self, now: u64) -> Vec<Agent> {
        self.retired.retain_mut(|row| {
            expire(row, now, now);
            !row.recent.is_empty()
        });
        self.sessions
            .values_mut()
            .map(|session| {
                if session
                    .preview
                    .as_ref()
                    .is_some_and(|sample| !exact_window(&sample.target))
                {
                    session.clear_preview();
                }
                session.project(now)
            })
            .filter(|row| row.active || !row.recent.is_empty())
            .chain(self.retired.iter().cloned())
            .collect()
    }

    fn refresh_window_points(&mut self, now: u64) -> bool {
        let mut changed = false;
        for session in self.sessions.values_mut() {
            changed |= session.refresh_window_point(now, super::native::window_center);
        }
        changed
    }

    fn retire(&mut self, owner: &str, reason: Option<SessionEndReason>, now: u64) {
        // SDK idle reclamation releases tool resources. The persistent HUD has
        // its own clock and keeps this transport's generation and private state.
        if reason == Some(SessionEndReason::IdleTimeout)
            && self
                .sessions
                .get(owner)
                .is_some_and(|session| session.row.cursor.is_some())
        {
            return;
        }
        if let Some(mut session) = self.sessions.remove(owner) {
            session.finish(Outcome::Interrupted, now);
            let row = session.project(now);
            if !row.recent.is_empty() {
                self.retired.insert(0, row);
                self.retired.truncate(MAX_LOCAL);
            }
        }
    }
}
struct Publisher {
    id: String,
    session: u32,
    folder: PathBuf,
    legacy_folder: PathBuf,
    path: PathBuf,
    staging: PathBuf,
    publications: Mutex<Publications>,
    visible_here: AtomicBool,
    io: Mutex<()>,
    wake: mpsc::SyncSender<()>,
}

static PUBLISHER: OnceLock<Option<Publisher>> = OnceLock::new();

fn now() -> u64 {
    unsafe { GetTickCount64() }
}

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

/// Drivers that cannot draw each other's rows use separate state, so that each draws its
/// own: a v2 renderer does not draw marks. v2 takes turns with v3 through the input gate.
fn folders(local_app_data: &Path, session: u32) -> (PathBuf, PathBuf) {
    let cua = local_app_data.join("Cua");
    let session = session.to_string();
    (
        cua.join("desktop-activity-v3").join(&session),
        cua.join("desktop-activity-v1").join(session),
    )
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

fn init() -> Option<Publisher> {
    if !cua_driver_core::desktop_activity::enabled() {
        return None;
    }
    let session = interactive_session()?;
    let local_app_data = PathBuf::from(std::env::var_os("LOCALAPPDATA")?);
    let (folder, legacy_folder) = folders(&local_app_data, session);
    fs::create_dir_all(&folder).ok()?;
    let mut nonce = [0; 16];
    getrandom::fill(&mut nonce).ok()?;
    let id = format!("{}-{:032x}", std::process::id(), u128::from_ne_bytes(nonce));
    let (wake, rx) = mpsc::sync_channel(1);
    std::thread::Builder::new()
        .name("cua-desktop-activity".into())
        .spawn(move || {
            if let Some(publisher) = PUBLISHER.wait().as_ref() {
                publisher.run(rx);
            }
        })
        .ok()?;
    Some(Publisher {
        path: folder.join(format!("{id}.json")),
        staging: folder.join(format!("{id}.tmp")),
        id,
        session,
        folder,
        legacy_folder,
        publications: Mutex::default(),
        visible_here: AtomicBool::new(false),
        io: Mutex::default(),
        wake,
    })
}

fn read_snapshot<T: serde::de::DeserializeOwned>(path: &Path) -> io::Result<T> {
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

/// A live v1 publisher cannot yield interactive regions to the v2 input gate.
/// Inspect only its liveness, never its rows, and never write in its namespace.
fn legacy_clear(folder: &Path, observed: u64) -> bool {
    let files = match fs::read_dir(folder) {
        Ok(files) => files,
        Err(error) => return error.kind() == io::ErrorKind::NotFound,
    };
    match File::open(folder.join(RENDERER_LOCK)) {
        // A held lease can outlast the heartbeat of a stalled renderer.
        Ok(lease) if lease.try_lock_shared().is_ok() => {}
        Err(error) if error.kind() == io::ErrorKind::NotFound => {}
        _ => return false,
    }
    #[derive(Deserialize)]
    struct Heartbeat {
        seen: u64,
    }
    for file in files {
        let Ok(file) = file else {
            return false;
        };
        let path = file.path();
        if !is_snapshot(&path) {
            continue;
        }
        match file.file_type() {
            Ok(kind) if !kind.is_file() => continue,
            Ok(_) => {}
            Err(error) if error.kind() == io::ErrorKind::NotFound => continue,
            Err(_) => return false,
        }
        match read_snapshot::<Heartbeat>(&path) {
            Ok(heartbeat) if heartbeat.seen.abs_diff(observed) < STALE_MS => return false,
            Ok(_) => {}
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(_) => return false,
        }
    }
    true
}

impl Publisher {
    fn publish(&self) -> std::io::Result<()> {
        let _io = self
            .io
            .lock()
            .map_err(|_| std::io::Error::other("activity publisher lock poisoned"))?;
        let seen = now();
        let rows = self
            .publications
            .lock()
            .map_err(|_| std::io::Error::other("activity publisher state poisoned"))?
            .project(seen);
        self.visible_here.store(
            rows.iter()
                .any(|row| row.panel || (row.active && (row.outline || row.point))),
            Ordering::Relaxed,
        );
        if rows.is_empty() {
            let _ = fs::remove_file(&self.path);
            return Ok(());
        }
        let data = serde_json::to_vec(&Snapshot {
            seen,
            rows,
            hit_protocol: 1,
        })?;
        let mut file = File::create(&self.staging)?;
        file.write_all(&data)?;
        drop(file);
        fs::rename(&self.staging, &self.path)
    }

    fn rows(&self, now: u64) -> (Vec<Agent>, bool) {
        let mut rows = Vec::new();
        let mut coordinated = legacy_clear(&self.legacy_folder, now);
        let Ok(files) = fs::read_dir(&self.folder) else {
            return (rows, false);
        };
        for file in files.flatten() {
            let path = file.path();
            if !is_snapshot(&path) || !file.file_type().is_ok_and(|kind| kind.is_file()) {
                continue;
            }
            let Ok(snapshot) = read_snapshot::<Snapshot>(&path) else {
                continue;
            };
            let observed = now.max(self::now());
            if observed.saturating_sub(snapshot.seen) >= RECENT_MS + STALE_MS
                || snapshot.seen.saturating_sub(observed) >= STALE_MS
            {
                // Live publishers replace heartbeat files. Never remove our own
                // or a newer one written between the read and cleanup.
                if path != self.path
                    && read_snapshot::<Snapshot>(&path)
                        .is_ok_and(|current| current.seen == snapshot.seen)
                {
                    let _ = fs::remove_file(path);
                }
                continue;
            }
            if observed.saturating_sub(snapshot.seen) < STALE_MS && snapshot.hit_protocol != 1 {
                coordinated = false;
            }
            for mut row in snapshot.rows.into_iter().take(2 * MAX_LOCAL) {
                expire(&mut row, snapshot.seen, observed);
                if row.active || !row.recent.is_empty() {
                    rows.push(row);
                }
            }
        }
        rows.sort_by(|a, b| b.active.cmp(&a.active).then_with(|| a.id.cmp(&b.id)));
        rows.truncate(MAX_ROWS);
        (rows, coordinated)
    }

    fn lookup(&self, expected: &private_pipe::Reference) -> Option<PrivateDetails> {
        if cua_driver_core::human_stop::stopped() {
            return None;
        }
        let state = self.publications.lock().ok()?;
        let now = now();
        let owner = state.sessions.values().find(|owner| {
            private_pipe::current(&owner.row, now, expected, private_pipe::Lane::Metadata)
        })?;
        let mut sample = owner.private.clone();
        if sample
            .typed
            .as_ref()
            .is_some_and(|typed| now >= typed.until)
        {
            sample.typed = None;
        }
        Some(sample)
    }

    fn lookup_preview(&self, expected: &private_pipe::Reference) -> Option<DesktopActivityPreview> {
        if cua_driver_core::human_stop::stopped() {
            return None;
        }
        let state = self.publications.lock().ok()?;
        let now = now();
        let owner = state.sessions.values().find(|owner| {
            private_pipe::current(&owner.row, now, expected, private_pipe::Lane::Preview)
        })?;
        owner
            .preview
            .as_ref()
            .filter(|sample| exact_window(&sample.target))
            .cloned()
    }

    fn run(&'static self, rx: mpsc::Receiver<()>) {
        let mut renderer: Option<super::native::Renderer> = None;
        let mut lease: Option<File> = None;
        let mut last_publish = 0;
        let mut dirty = false;
        let mut last_lease_attempt = 0;
        let mut last_scan = 0;
        let mut last_geometry = 0;
        let mut rows = Vec::new();
        let mut coordinated = false;
        let mut private = private_pipe::Cache::start(
            self.session,
            &self.id,
            private_pipe::Lane::Metadata,
            move |expected| self.lookup(expected),
            private_pipe::checked_details,
        );
        let mut previews = private_pipe::Cache::start(
            self.session,
            &self.id,
            private_pipe::Lane::Preview,
            move |expected| self.lookup_preview(expected),
            private_pipe::decode_thumbnail,
        );
        loop {
            let interval = if renderer
                .as_ref()
                .is_some_and(|renderer| renderer.animating())
            {
                16
            } else if self.visible_here.load(Ordering::Relaxed) {
                DESKTOP_REFRESH_MS
            } else {
                HEARTBEAT_MS
            };
            let wake = match rx.recv_timeout(Duration::from_millis(interval)) {
                Ok(()) => true,
                Err(mpsc::RecvTimeoutError::Timeout) => false,
                Err(mpsc::RecvTimeoutError::Disconnected) => break,
            };
            let now = now();
            dirty |= wake;
            if self.visible_here.load(Ordering::Relaxed)
                && now.saturating_sub(last_geometry) >= DESKTOP_REFRESH_MS
            {
                if let Ok(mut state) = self.publications.lock() {
                    dirty |= state.refresh_window_points(now);
                }
                last_geometry = now;
            }
            if (dirty && now.saturating_sub(last_publish) >= 50)
                || now.saturating_sub(last_publish) >= HEARTBEAT_MS
            {
                let _ = self.publish();
                dirty = false;
                last_publish = now;
            }
            if cua_driver_core::human_stop::stopped() {
                if let Ok(mut state) = self.publications.lock() {
                    for session in state.sessions.values_mut() {
                        session.finish(Outcome::Interrupted, now);
                    }
                }
                let _ = self.publish();
                break;
            }
            if !self.visible_here.load(Ordering::Relaxed) {
                renderer = None;
                lease = None;
                rows.clear();
                if let Some(cache) = &mut private {
                    cache.clear();
                }
                if let Some(cache) = &mut previews {
                    cache.clear();
                }
                last_scan = 0;
                continue;
            }
            if lease.is_none() && now.saturating_sub(last_lease_attempt) >= 250 {
                last_lease_attempt = now;
                if let Some(file) = try_renderer_lease(&self.folder) {
                    renderer = super::native::Renderer::new(&self.folder, self.session);
                    if renderer.is_some() {
                        lease = Some(file);
                    }
                }
            }
            if let Some(renderer) = &mut renderer {
                if now.saturating_sub(last_scan) >= DESKTOP_REFRESH_MS {
                    (rows, coordinated) = self.rows(now);
                    if let Some(cache) = &mut private {
                        cache.refresh(now, &rows);
                    }
                    if let Some(cache) = &mut previews {
                        cache.refresh(now, &rows);
                    }
                    last_scan = now;
                }
                renderer.render(&rows, coordinated, now, private.as_ref(), previews.as_ref());
            }
        }
        // Drop every native surface before another process can acquire the lease.
        drop(renderer);
        drop(lease);
    }
}

pub(crate) fn apply(owner: &str, mut update: Update) -> Result<bool, &'static str> {
    if matches!(
        update,
        Update::Begin {
            generation: Some(_),
            ..
        } | Update::StatusUpdate { .. }
            | Update::ClearStatus { .. }
            | Update::PreviewUpdate { .. }
    ) && !cua_driver_core::desktop_activity::persistent_cursor_enabled()
    {
        return Err("persistent_cursor_unavailable");
    }
    let publisher = PUBLISHER
        .get_or_init(init)
        .as_ref()
        .ok_or("desktop_activity_unavailable")?;
    let mut state = publisher
        .publications
        .lock()
        .map_err(|_| "desktop_activity_unavailable")?;
    if !state.sessions.contains_key(owner) {
        if !matches!(update, Update::Configure { .. }) {
            return Ok(false);
        }
        if state.sessions.len() >= MAX_LOCAL {
            return Err("desktop_activity_busy");
        }
        let next = format!("{}/{:02}", publisher.id, state.next_id);
        state.next_id += 1;
        state.sessions.insert(owner.to_owned(), Session::new(next));
    }
    update.validate_fields()?;
    if let Update::PreviewUpdate { preview, .. } = &mut update {
        if preview
            .as_ref()
            .is_some_and(|sample| !exact_window(&sample.target))
        {
            *preview = None;
        }
    }
    let synchronous = matches!(
        update,
        Update::Begin { .. }
            | Update::End { .. }
            | Update::Configure { .. }
            | Update::ClearStatus { .. }
            | Update::PreviewUpdate { preview: None, .. }
    );
    let changed = state
        .sessions
        .get_mut(owner)
        .expect("this owner was prepared")
        .apply(update, now())?;
    drop(state);
    if changed {
        if synchronous {
            let _ = publisher.publish();
        }
        let _ = publisher.wake.try_send(());
    }
    Ok(changed)
}

pub(crate) fn owns_card(owner: &str) -> bool {
    PUBLISHER
        .get()
        .and_then(Option::as_ref)
        .and_then(|publisher| publisher.publications.lock().ok())
        .and_then(|rows| {
            rows.sessions.get(owner).map(|session| {
                session.row.active && session.row.point && session.row.cursor.is_some()
            })
        })
        .unwrap_or(false)
}

/// Route action details to the same persistent card. An explicitly scoped
/// request never falls back to a standalone card when its generation is gone.
pub(crate) fn present_transient(
    owner: &str,
    key: &str,
    scope: Option<(u64, u64)>,
    event: &cursor_overlay::activity::ActivityEvent,
) -> Option<&'static str> {
    use cursor_overlay::activity::{ActivityKind, ActivitySource, TTL_MS};
    let publisher = PUBLISHER.get().and_then(Option::as_ref)?;
    let mut state = publisher.publications.lock().ok()?;
    let session = state.sessions.get_mut(owner)?;
    let cursor = session
        .row
        .cursor
        .as_ref()
        .filter(|_| session.row.active && session.row.point)?;
    // Older adapters do not tag the transient request; suppress the extra card
    // but do not assign an uncorrelated private payload to this generation.
    let Some((generation, sequence)) = scope else {
        return Some("disabled");
    };
    if generation != cursor.generation || sequence < session.last_clear_sequence {
        return Some("stale");
    }
    if event.generation <= session.transient_sequence {
        return Some("stale");
    }
    session.transient_sequence = event.generation;
    let now = now();
    session.expire_anchor(now);
    let status = if event.kind == ActivityKind::Clear {
        session.clear_typed();
        "cleared"
    } else {
        let typed = event.typed_text.as_deref().filter(|text| {
            event.kind == ActivityKind::Action
                && event.outcome.as_deref() == Some("delivered")
                && cua_driver_contract::activity_label_is_valid(text, 200)
                && crate::activity::event_allowed(&crate::activity::settings(key), event)
                && event.source.as_ref().is_some_and(|source| {
                    matches!(source, ActivitySource::Window { .. })
                        && crate::activity::native::source_valid(source)
                })
        });
        if let Some(text) = typed {
            session.private.typed = Some(TypedCue {
                until: now.saturating_add(TTL_MS.into()),
                text: text.to_owned(),
            });
            session.revise_private();
            "queued"
        } else {
            "disabled"
        }
    };
    drop(state);
    let _ = publisher.wake.try_send(());
    Some(status)
}

pub(crate) fn update_visual_settings(
    owner: &str,
    settings: &cursor_overlay::activity::VisualSettings,
) {
    let Some(publisher) = PUBLISHER.get().and_then(Option::as_ref) else {
        return;
    };
    let mut cleared = false;
    if let Ok(mut state) = publisher.publications.lock() {
        if let Some(session) = state.sessions.get_mut(owner) {
            session.clear_typed();
            session.previews_allowed = settings.observations && settings.previews();
            if !session.previews_allowed {
                cleared = session.preview.is_some();
                session.clear_preview();
            }
        }
    }
    if cleared {
        let _ = publisher.publish();
    }
    let _ = publisher.wake.try_send(());
}

pub(crate) fn end(owner: &str, reason: Option<SessionEndReason>) {
    let Some(publisher) = PUBLISHER.get().and_then(Option::as_ref) else {
        return;
    };
    if let Ok(mut state) = publisher.publications.lock() {
        state.retire(owner, reason, now());
    }
    let _ = publisher.publish();
    let _ = publisher.wake.try_send(());
}

fn note(shared: bool, position: Option<(i32, i32)>) {
    let Some(call) = cua_driver_core::desktop_activity::current() else {
        return;
    };
    let Some(publisher) = PUBLISHER.get().and_then(Option::as_ref) else {
        return;
    };
    if let Ok(mut state) = publisher.publications.lock() {
        if let Some(session) = state.sessions.get_mut(&call.owner) {
            session.note(&call, shared, position, now());
        }
    }
    let _ = publisher.wake.try_send(());
}

pub(crate) fn note_shared() {
    note(true, None);
}
pub(crate) fn note_direct() {
    note(false, None);
}

/// Publish a point proven by the native posted-message coordinate transform.
pub(crate) fn note_posted_pointer(x: i32, y: i32) {
    if cua_driver_core::desktop_activity::persistent_cursor_enabled() {
        note(false, Some((x, y)));
    }
}

pub(crate) fn note_pointer_arrival(x: i32, y: i32) {
    note_physical_arrival(x, y, 0);
}

/// SendInput absolute coordinates can round to a neighboring desktop pixel.
pub(crate) fn note_drag_arrival(x: i32, y: i32) {
    if cua_driver_core::desktop_activity::persistent_cursor_enabled() {
        note_physical_arrival(x, y, 1);
    }
}

fn note_physical_arrival(x: i32, y: i32, tolerance: u32) {
    use windows::Win32::Foundation::POINT;
    use windows::Win32::UI::WindowsAndMessaging::GetPhysicalCursorPos;
    if cua_driver_core::desktop_activity::current().is_none() {
        return;
    }
    let mut point = POINT::default();
    if unsafe { GetPhysicalCursorPos(&mut point) }.is_ok()
        && point.x.abs_diff(x) <= tolerance
        && point.y.abs_diff(y) <= tolerance
    {
        note(true, Some((point.x, point.y)));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn legacy_lease_keeps_v3_passive_without_blocking_its_renderer_or_sharing_rows() {
        let temp = tempfile::tempdir().unwrap();
        let (folder, legacy_folder) = folders(temp.path(), 42);
        assert!(legacy_clear(&legacy_folder, 0));
        fs::create_dir_all(&folder).unwrap();
        fs::create_dir_all(&legacy_folder).unwrap();

        // Simulate the old process holding the actual v1 interprocess lease.
        let legacy = try_renderer_lease(&legacy_folder).unwrap();
        let lease = try_renderer_lease(&folder).expect("v1 must not block v2 election");
        assert!(try_renderer_lease(&folder).is_none());
        let tick = now();
        assert!(!legacy_clear(&legacy_folder, tick));
        let path = legacy_folder.join("old.json");
        let mut session = Session::new("new-agent".into());
        session
            .apply(
                Update::Configure {
                    label: "New agent".into(),
                    panel: true,
                    outline: false,
                    point: true,
                },
                tick,
            )
            .unwrap();
        session
            .apply(
                Update::Begin {
                    intent: "Check a scratch window".into(),
                    generation: Some(1),
                },
                tick,
            )
            .unwrap();
        let row = session.project(tick);
        let mut old_row = serde_json::to_value(&row).unwrap();
        old_row["id"] = serde_json::json!("old-agent");
        let old_bytes = serde_json::to_vec(&serde_json::json!({
            "seen": tick,
            "rows": [old_row],
        }))
        .unwrap();
        fs::write(&path, &old_bytes).unwrap();

        let publisher = Publisher {
            id: "new".into(),
            session: 42,
            path: folder.join("new.json"),
            staging: folder.join("new.tmp"),
            folder,
            legacy_folder,
            publications: Mutex::default(),
            visible_here: AtomicBool::new(false),
            io: Mutex::default(),
            wake: mpsc::sync_channel(1).0,
        };
        fs::write(
            &publisher.path,
            serde_json::to_vec(&Snapshot {
                seen: tick,
                hit_protocol: 1,
                rows: vec![row],
            })
            .unwrap(),
        )
        .unwrap();
        let (rows, interactive) = publisher.rows(tick);
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].id, "new-agent");
        assert!(rows[0].active);
        assert!(!interactive);
        drop(legacy);
        assert!(!legacy_clear(&publisher.legacy_folder, tick + STALE_MS - 1));
        assert!(legacy_clear(&publisher.legacy_folder, tick + STALE_MS));
        assert_eq!(
            fs::read(path).unwrap(),
            old_bytes,
            "v2 must not alter v1 snapshots"
        );
        drop(lease);
        assert!(try_renderer_lease(&publisher.folder).is_some());
    }

    #[test]
    fn idle_reclamation_preserves_the_persistent_row_until_terminal_cleanup() {
        for terminal in [SessionEndReason::Explicit, SessionEndReason::ProcessExit] {
            let mut state = Publications::default();
            let mut session = Session::new("persistent".into());
            session
                .apply(
                    Update::Configure {
                        label: "Fixture agent".into(),
                        panel: true,
                        outline: false,
                        point: true,
                    },
                    0,
                )
                .unwrap();
            session
                .apply(
                    Update::Begin {
                        intent: "Inspect an owned fixture".into(),
                        generation: Some(3),
                    },
                    1,
                )
                .unwrap();
            session.row.cursor.as_mut().unwrap().pointer = Some((150, 200));
            state.sessions.insert("owner".into(), session);
            let before = serde_json::to_value(state.project(2)).unwrap();

            state.retire("owner", Some(SessionEndReason::IdleTimeout), 2);

            assert_eq!(serde_json::to_value(state.project(2)).unwrap(), before);
            state.retire("owner", Some(terminal), 3);
            assert!(state.sessions.is_empty());
            assert!(state
                .project(3)
                .iter()
                .all(|row| !row.active && row.cursor.is_none()));
        }
    }

    #[test]
    fn idle_reclamation_still_retires_legacy_activity() {
        let mut state = Publications::default();
        let mut session = Session::new("legacy".into());
        session
            .apply(
                Update::Configure {
                    label: "Fixture agent".into(),
                    panel: true,
                    outline: false,
                    point: true,
                },
                0,
            )
            .unwrap();
        session
            .apply(
                Update::Begin {
                    intent: "Inspect an owned fixture".into(),
                    generation: None,
                },
                1,
            )
            .unwrap();
        state.sessions.insert("owner".into(), session);

        state.retire("owner", Some(SessionEndReason::IdleTimeout), 2);

        assert!(state.sessions.is_empty());
        assert!(!state.project(2)[0].active);
    }

    #[test]
    fn closing_a_transport_frees_its_slot_and_keeps_only_bounded_recent_activity() {
        let mut state = Publications::default();
        for i in 0..MAX_LOCAL + 3 {
            let mut session = Session::new(format!("agent-{i}"));
            session
                .apply(
                    Update::Configure {
                        label: format!("Agent {i}"),
                        panel: true,
                        outline: true,
                        point: false,
                    },
                    1,
                )
                .unwrap();
            session
                .apply(
                    Update::Begin {
                        intent: "Check a scratch window".into(),
                        generation: None,
                    },
                    2,
                )
                .unwrap();
            state.sessions.insert("transport".into(), session);
            state.retire("transport", Some(SessionEndReason::ProcessExit), 3);
            assert!(state.sessions.is_empty());
        }
        let rows = state.project(4);
        assert_eq!(rows.len(), MAX_LOCAL);
        assert!(rows.iter().all(|row| {
            !row.active
                && row.intent.is_empty()
                && row.action.is_none()
                && row.recent[0].outcome == Outcome::Interrupted
        }));
        assert_eq!(rows.last().unwrap().id, "agent-3");
        assert!(state.project(RECENT_MS + 3).is_empty());
    }
}
