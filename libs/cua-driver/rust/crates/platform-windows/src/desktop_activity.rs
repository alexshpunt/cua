// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Aleksandr Shpuntenko

//! Bounded presentation state. Sensitive fields are kept separate from disk snapshots.

use cua_driver_contract::{
    DesktopActivityDelivery, DesktopActivityInput as Update, DesktopActivityKind,
    DesktopActivityLastAction, DesktopActivityLocation, DesktopActivityOutcome,
    DesktopActivityPreview, DesktopActivityWindow as Window, DesktopActivityWindowCaption,
};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::sync::Weak;

#[cfg(windows)]
mod hit_gate;
#[cfg(windows)]
mod ipc;
#[cfg(windows)]
mod native;
#[cfg(windows)]
mod private_pipe;
#[cfg(windows)]
pub(crate) use self::ipc::{
    apply, end, note_direct, note_drag_arrival, note_pointer_arrival, note_posted_pointer,
    note_shared, owns_card, present_transient, update_visual_settings,
};
#[cfg(windows)]
pub(crate) use hit_gate::suppress_hit_regions;
#[cfg(windows)]
pub(crate) use native::is_control as is_interactive_hud;

const LIMIT: usize = 8;
const RECENT_MS: u64 = 20_000;
const STALE_MS: u64 = 2_000;
pub(super) const INACTIVE_MS: u64 = 120_000;
pub(super) const EXPIRE_MS: u64 = 600_000;

macro_rules! labels {
    ($name:ident from $input:ident {$($variant:ident => $label:literal),+ $(,)?}
        $(only {$($internal:ident => $internal_label:literal),+ $(,)?})?
    ) => {
        #[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
        #[serde(rename_all = "snake_case")]
        pub(super) enum $name {$($variant),+ $($(, $internal)+)?}
        impl $name {
            pub(super) fn label(self) -> &'static str {
                match self {
                    $(Self::$variant => $label,)+
                    $($(Self::$internal => $internal_label,)+)?
                }
            }
        }
        impl From<$input> for $name {
            fn from(value: $input) -> Self {
                match value { $($input::$variant => Self::$variant,)+ }
            }
        }
    };
}
labels!(Kind from DesktopActivityKind {
    Read => "Reading", Wait => "Waiting", Click => "Clicking", Drag => "Dragging",
    Scroll => "Scrolling", MovePointer => "Moving pointer", Type => "Typing", Key => "Pressing keys",
    Open => "Opening", Manage => "Managing window", Browser => "Using browser", Clipboard => "Using clipboard",
    Files => "Working with files", Record => "Recording", Other => "Working",
} only { SessionStarted => "Session started", SessionEnded => "Session ended" });
labels!(Location from DesktopActivityLocation { Desktop => "Desktop", Browser => "Browser", SeparateDesktop => "Separate desktop" });
labels!(Delivery from DesktopActivityDelivery { None => "No input", Direct => "Background", Unknown => "Input route unknown" }
    only { Shared => "Shared input" });
labels!(Outcome from DesktopActivityOutcome { Completed => "Completed", Refused => "Refused", Interrupted => "Interrupted", Unknown => "Unknown" });

#[derive(Clone, Debug, Deserialize, Serialize)]
pub(super) struct Action {
    pub(super) kind: Kind,
    pub(super) location: Location,
    pub(super) delivery: Delivery,
    pub(super) window: Option<Window>,
    pub(super) position: Option<(i32, i32)>,
    pub(super) position_frame: Option<cursor_overlay::activity::ActivityRect>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub(super) struct Recent {
    pub(super) kind: Kind,
    pub(super) outcome: Outcome,
    pub(super) at_ms: u64,
    pub(super) shared: bool,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub(super) struct Agent {
    pub(super) id: String,
    pub(super) label: String,
    pub(super) intent: String,
    pub(super) active: bool,
    pub(super) action: Option<Action>,
    pub(super) recent: Vec<Recent>,
    pub(super) panel: bool,
    pub(super) outline: bool,
    pub(super) point: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) cursor: Option<PersistentCursor>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub(super) struct PersistentCursor {
    pub(super) generation: u64,
    pub(super) last_activity_ms: u64,
    pub(super) display: Option<DisplayIdentity>,
    pub(super) pointer: Option<(i32, i32)>,
    pub(super) window: Option<Window>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) private_revision: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) preview_revision: Option<u64>,
    // Published with the window identity so it survives renderer lease handoff.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    window_point: Option<RestingPoint>,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
enum RestingPoint {
    Exact((i32, i32)),
    LastWindow((i32, i32)),
}

impl RestingPoint {
    fn position(self) -> (i32, i32) {
        match self {
            Self::Exact(point) | Self::LastWindow(point) => point,
        }
    }
}

impl PersistentCursor {
    fn resting_point(&self) -> Option<RestingPoint> {
        self.pointer.map(RestingPoint::Exact).or(self.window_point)
    }
    pub(super) fn activity_age(&self, now: u64) -> (u64, bool) {
        let age = now.saturating_sub(self.last_activity_ms);
        (age, age >= INACTIVE_MS)
    }
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub(super) struct DisplayIdentity {
    pub(super) name: String,
    pub(super) pi_pid: u32,
}

/// Never embedded in a snapshot or any recorded result.
#[derive(Clone, Default, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(super) struct PrivateDetails {
    pub(super) caption: Option<DesktopActivityWindowCaption>,
    pub(super) last_action: Option<DesktopActivityLastAction>,
    pub(super) typed: Option<TypedCue>,
}

#[derive(Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(super) struct TypedCue {
    pub(super) until: u64,
    pub(super) text: String,
}

fn exact_window(target: &Window) -> bool {
    #[cfg(windows)]
    return crate::activity::native::same_window(target.window_id, target.pid, &target.identity);
    #[cfg(not(windows))]
    return cursor_overlay::activity::identity_property(&target.identity, target.pid).is_some();
}

fn valid_caption(caption: DesktopActivityWindowCaption) -> Option<DesktopActivityWindowCaption> {
    exact_window(&caption.target).then_some(caption)
}

struct Pending {
    action: Action,
    order: u64,
    shared: Option<Weak<()>>,
    // Physical desktop pixels, ordered by when native execution confirmed the point.
    point: Option<(u64, (i32, i32))>,
}

impl Pending {
    fn sharing_now(&self) -> bool {
        self.shared
            .as_ref()
            .is_some_and(|call| call.strong_count() > 0)
    }
}

pub(super) struct Session {
    row: Agent,
    pending: BTreeMap<u64, Pending>,
    order: u64,
    latest_generation: u64,
    status_sequence: u64,
    last_clear_sequence: u64,
    committed_point_order: u64,
    private_revision: u64,
    private: PrivateDetails,
    preview: Option<DesktopActivityPreview>,
    preview_sequence: u64,
    previews_allowed: bool,
    transient_sequence: u64,
}

impl Session {
    fn new(id: String) -> Self {
        Self {
            row: Agent {
                id,
                label: String::new(),
                intent: String::new(),
                active: false,
                action: None,
                recent: Vec::new(),
                panel: false,
                outline: false,
                point: false,
                cursor: None,
            },
            pending: BTreeMap::new(),
            order: 0,
            latest_generation: 0,
            status_sequence: 0,
            last_clear_sequence: 0,
            committed_point_order: 0,
            private_revision: 0,
            private: PrivateDetails::default(),
            preview: None,
            preview_sequence: 0,
            previews_allowed: true,
            transient_sequence: 0,
        }
    }

    fn revise_private(&mut self) {
        self.private_revision = self.private_revision.wrapping_add(1).max(1);
        if let Some(cursor) = &mut self.row.cursor {
            cursor.private_revision = (self.private.last_action.is_some()
                || self.private.caption.is_some()
                || self.private.typed.is_some())
            .then_some(self.private_revision);
        }
    }

    fn clear_private(&mut self) {
        self.private = PrivateDetails::default();
        self.revise_private();
        self.clear_preview();
    }

    fn clear_preview(&mut self) {
        self.preview = None;
        if let Some(cursor) = &mut self.row.cursor {
            cursor.preview_revision = None;
        }
    }

    fn clear_typed(&mut self) {
        if self.private.typed.take().is_some() {
            self.revise_private();
        }
    }

    fn add_recent(&mut self, kind: Kind, outcome: Outcome, at_ms: u64, shared: bool) {
        self.row.recent.insert(
            0,
            Recent {
                kind,
                outcome,
                at_ms,
                shared,
            },
        );
        self.row.recent.truncate(LIMIT);
    }

    fn finish(&mut self, outcome: Outcome, now: u64) -> bool {
        if !self.row.active {
            return false;
        }
        for entry in std::mem::take(&mut self.pending).into_values() {
            self.add_recent(
                entry.action.kind,
                Outcome::Interrupted,
                now,
                entry.shared.is_some(),
            );
        }
        self.row.active = false;
        self.clear_private();
        self.row.intent.clear();
        self.row.cursor = None;
        self.add_recent(Kind::SessionEnded, outcome, now, false);
        true
    }

    fn expire_anchor(&mut self, now: u64) {
        if self
            .row
            .cursor
            .as_ref()
            .is_some_and(|cursor| now.saturating_sub(cursor.last_activity_ms) >= EXPIRE_MS)
        {
            self.clear_private();
        } else if self
            .private
            .typed
            .as_ref()
            .is_some_and(|typed| now >= typed.until)
        {
            self.private.typed = None;
            self.revise_private();
        }
        if let Some(cursor) = &mut self.row.cursor {
            if now.saturating_sub(cursor.last_activity_ms) >= EXPIRE_MS {
                cursor.pointer = None;
                cursor.window = None;
                cursor.window_point = None;
                for pending in self.pending.values_mut() {
                    pending.point = None;
                }
            }
        }
    }

    fn refresh_window_point(
        &mut self,
        now: u64,
        resolve: impl FnOnce(&Window) -> Option<(i32, i32)>,
    ) -> bool {
        let Some(cursor) = &mut self.row.cursor else {
            return false;
        };
        if !self.row.active
            || !self.row.point
            || cursor.pointer.is_some()
            || now.saturating_sub(cursor.last_activity_ms) >= EXPIRE_MS
        {
            return false;
        }
        let next = cursor.window.as_ref().and_then(resolve).map_or_else(
            // The window can be minimized, destroyed or replaced. Keep its last
            // verified desktop point; no new window inherits the old binding.
            || {
                cursor
                    .window_point
                    .map(|point| RestingPoint::LastWindow(point.position()))
            },
            |point| Some(RestingPoint::Exact(point)),
        );
        if cursor.window_point == next {
            return false;
        }
        cursor.window_point = next;
        true
    }

    fn touch(&mut self, now: u64) {
        if let Some(cursor) = &mut self.row.cursor {
            cursor.last_activity_ms = now;
        }
    }

    fn apply(&mut self, update: Update, now: u64) -> Result<bool, &'static str> {
        update.validate_fields()?;
        self.expire_anchor(now);
        match update {
            Update::Configure {
                label,
                panel,
                outline,
                point,
            } => {
                self.row.label = label.trim().to_owned();
                self.row.panel = panel;
                self.row.outline = outline;
                self.row.point = point;
                if !point {
                    self.clear_typed();
                    self.clear_preview();
                    for pending in self.pending.values_mut() {
                        pending.action.position = None;
                        pending.action.position_frame = None;
                    }
                }
            }
            Update::Begin { intent, generation } => {
                if self.row.label.is_empty() {
                    return Err("activity_unconfigured");
                }
                if self.row.active {
                    return Err("activity_already_active");
                }
                if let Some(generation) = generation {
                    if generation <= self.latest_generation {
                        return Ok(false);
                    }
                    self.latest_generation = generation;
                    self.status_sequence = 0;
                    self.last_clear_sequence = 0;
                    self.preview_sequence = 0;
                    self.transient_sequence = 0;
                    self.clear_private();
                    self.committed_point_order = 0;
                    self.row.cursor = Some(PersistentCursor {
                        generation,
                        last_activity_ms: now,
                        display: None,
                        pointer: None,
                        window: None,
                        private_revision: None,
                        preview_revision: None,
                        window_point: None,
                    });
                } else if self.latest_generation != 0 {
                    return Ok(false);
                }
                self.row.active = true;
                self.row.intent = intent.trim().to_owned();
                self.add_recent(Kind::SessionStarted, Outcome::Completed, now, false);
            }
            Update::StatusUpdate {
                generation,
                sequence,
                name,
                pi_pid,
                intent,
                window,
                window_caption,
                last_action,
            } => {
                let Some(cursor) = &mut self.row.cursor else {
                    return Ok(false);
                };
                if cursor.generation != generation || sequence <= self.status_sequence {
                    return Ok(false);
                }
                if window.as_ref().is_some_and(|window| {
                    cursor_overlay::activity::identity_property(&window.identity, window.pid)
                        .is_none()
                }) {
                    return Err("invalid_activity_window");
                }
                self.status_sequence = sequence;
                cursor.display = Some(DisplayIdentity {
                    name: name.trim().to_owned(),
                    pi_pid,
                });
                if let Some(intent) = intent {
                    self.row.intent = intent.trim().to_owned();
                }
                if now.saturating_sub(cursor.last_activity_ms) < EXPIRE_MS {
                    if window.is_some() {
                        cursor.window = window;
                    }
                    if last_action.is_some() || window_caption.is_some() {
                        if let Some(action) = last_action {
                            self.private.last_action = Some(action);
                        }
                        if let Some(caption) = window_caption {
                            self.private.caption = valid_caption(caption);
                        }
                        self.revise_private();
                    }
                }
            }
            Update::ClearStatus {
                generation,
                sequence,
            } => {
                if self
                    .row
                    .cursor
                    .as_ref()
                    .is_none_or(|cursor| cursor.generation != generation)
                    || sequence <= self.status_sequence
                {
                    return Ok(false);
                }
                self.status_sequence = sequence;
                self.last_clear_sequence = sequence;
                self.clear_private();
            }
            Update::PreviewUpdate {
                generation,
                sequence,
                preview,
            } => {
                let Some(cursor) = &mut self.row.cursor else {
                    return Ok(false);
                };
                if !self.row.active
                    || cursor.generation != generation
                    || now.saturating_sub(cursor.last_activity_ms) >= EXPIRE_MS
                    || sequence <= self.preview_sequence.max(self.last_clear_sequence)
                {
                    return Ok(false);
                }
                self.preview_sequence = sequence;
                self.preview = preview.filter(|_| self.previews_allowed && self.row.point);
                cursor.preview_revision = self.preview.as_ref().map(|_| sequence);
            }
            Update::End { outcome } => {
                return Ok(self.finish(outcome.into(), now));
            }
            Update::ActionStart {
                id,
                kind,
                location,
                window,
                delivery,
            } => {
                if !self.row.active || self.pending.contains_key(&id) {
                    return Ok(false);
                }
                if self.pending.len() >= LIMIT {
                    return Err("activity_busy");
                }
                if window.as_ref().is_some_and(|window| {
                    cursor_overlay::activity::identity_property(&window.identity, window.pid)
                        .is_none()
                }) {
                    return Err("invalid_activity_window");
                }
                if location == DesktopActivityLocation::Desktop {
                    self.touch(now);
                }
                self.order += 1;
                self.pending.insert(
                    id,
                    Pending {
                        action: Action {
                            kind: kind.into(),
                            location: location.into(),
                            delivery: delivery.map_or(Delivery::Unknown, Delivery::from),
                            window,
                            position: None,
                            position_frame: None,
                        },
                        order: self.order,
                        shared: None,
                        point: None,
                    },
                );
            }
            Update::ActionEnd { id, outcome } => {
                let Some(entry) = self.pending.remove(&id) else {
                    return Ok(false);
                };
                if entry.action.location == Location::Desktop {
                    self.touch(now);
                    if let (Some(cursor), Some((order, point)), DesktopActivityOutcome::Completed) =
                        (&mut self.row.cursor, entry.point, outcome)
                    {
                        if order > self.committed_point_order {
                            self.committed_point_order = order;
                            cursor.pointer = Some(point);
                        }
                    }
                }
                self.add_recent(
                    entry.action.kind,
                    outcome.into(),
                    now,
                    entry.shared.is_some(),
                );
            }
        }
        Ok(true)
    }

    // A point comes from a validated native edge, never from the publication request.
    fn note(
        &mut self,
        call: &cua_driver_core::desktop_activity::Call,
        shared: bool,
        position: Option<(i32, i32)>,
        now: u64,
    ) {
        if call.alive.strong_count() == 0 {
            return;
        }
        self.expire_anchor(now);
        let Some(entry) = self.pending.get_mut(&call.id) else {
            return;
        };
        if entry.action.location != Location::Desktop {
            return;
        }
        if shared {
            entry.shared = Some(call.alive.clone());
        } else if call.independent_lane && entry.action.delivery == Delivery::Unknown {
            entry.action.delivery = Delivery::Direct;
        }
        if let Some(cursor) = &mut self.row.cursor {
            if let Some(position) = position
                .filter(|_| matches!(entry.action.kind, Kind::Click | Kind::Drag | Kind::Scroll))
            {
                self.order += 1;
                entry.point = Some((self.order, position));
                cursor.last_activity_ms = now;
            }
        } else if position.is_some() && self.row.point {
            entry.action.position = position;
            #[cfg(windows)]
            {
                entry.action.position_frame = entry.action.window.as_ref().and_then(|w| {
                    crate::activity::native::exact_window_frame(w.window_id, w.pid, &w.identity)
                });
            }
        }
    }

    fn project(&mut self, now: u64) -> Agent {
        self.row
            .recent
            .retain(|entry| now.saturating_sub(entry.at_ms) < RECENT_MS);
        self.expire_anchor(now);
        let mut row = self.row.clone();
        if row
            .cursor
            .as_ref()
            .is_some_and(|cursor| now.saturating_sub(cursor.last_activity_ms) >= EXPIRE_MS)
        {
            // Keep the internal generation for a future operation, not a visible row.
            row.active = false;
            row.panel = false;
            row.recent.clear();
            row.cursor = None;
            return row;
        }
        if let Some(entry) = self
            .pending
            .values()
            .max_by_key(|entry| (entry.sharing_now(), entry.order))
        {
            let mut action = entry.action.clone();
            if entry.sharing_now() {
                action.delivery = Delivery::Shared;
            }
            if !row.point {
                action.position = None;
            }
            if !row.outline && !row.panel && !row.point {
                action.window = None;
            }
            row.action = Some(action);
        }
        row
    }
}

/// A vanished publisher keeps recent entries but cannot keep an active row or cues.
fn expire(row: &mut Agent, seen: u64, now: u64) {
    if row
        .cursor
        .as_ref()
        .is_some_and(|cursor| now.saturating_sub(cursor.last_activity_ms) >= EXPIRE_MS)
    {
        row.active = false;
        row.action = None;
        row.cursor = None;
        row.panel = false;
        row.recent.clear();
        return;
    }
    let age = now.saturating_sub(seen);
    if age >= STALE_MS && row.active {
        row.intent.clear();
        row.active = false;
        row.action = None;
        row.cursor = None;
        row.outline = false;
        row.point = false;
        row.panel = false;
        row.recent.insert(
            0,
            Recent {
                kind: Kind::SessionEnded,
                outcome: Outcome::Interrupted,
                at_ms: seen.saturating_add(STALE_MS),
                shared: false,
            },
        );
    }
    row.recent
        .retain(|entry| now.saturating_sub(entry.at_ms) < RECENT_MS);
    row.recent.truncate(LIMIT);
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;

    #[test]
    fn private_fields_never_enter_a_snapshot_and_clear_blocks_late_updates() {
        let mut session = persistent();
        let mut update = status(1, 1, 100);
        if let Update::StatusUpdate { last_action, .. } = &mut update {
            *last_action = Some(DesktopActivityLastAction {
                kind: DesktopActivityKind::Wait,
                receipt: cua_driver_contract::DesktopActivityReceipt::Verified,
            });
        }
        assert_eq!(session.apply(update.clone(), 4), Ok(true));
        session.private.caption = Some(DesktopActivityWindowCaption {
            target: session
                .row
                .cursor
                .as_ref()
                .unwrap()
                .window
                .as_ref()
                .unwrap()
                .clone(),
            title: Some("PRIVATE_CAPTION_SENTINEL".into()),
            app: None,
        });
        session.private.typed = Some(TypedCue {
            until: 1500,
            text: "PRIVATE_TYPED_SENTINEL".into(),
        });
        session.revise_private();
        let visible = serde_json::to_string(&session.project(5)).unwrap();
        assert!(!visible.contains("PRIVATE_"));
        assert!(!visible.contains("verified"));
        assert!(visible.contains("private_revision"));
        assert_eq!(
            session.apply(
                Update::ClearStatus {
                    generation: 1,
                    sequence: 2
                },
                6
            ),
            Ok(true)
        );
        assert_eq!(session.apply(update, 7), Ok(false));
        assert!(session
            .project(7)
            .cursor
            .unwrap()
            .private_revision
            .is_none());
        assert!(
            session.private.caption.is_none()
                && session.private.typed.is_none()
                && session.private.last_action.is_none()
        );
    }

    fn preview(sequence: u64) -> Update {
        Update::PreviewUpdate {
            generation: 1,
            sequence,
            preview: Some(DesktopActivityPreview {
                target: Window {
                    window_id: 1,
                    pid: 24,
                    identity: "PiComputerUse.00000000000000000000000000000000:24:1".into(),
                },
                data: "UFJJVkFURV9QUkVWSUVX".into(),
            }),
        }
    }

    #[test]
    fn preview_survives_metadata_and_expires_without_persisting_its_bytes() {
        let mut session = persistent();
        assert_eq!(session.apply(preview(2), 3), Ok(true));
        assert_eq!(
            session.apply(start(4, DesktopActivityLocation::Desktop), 4),
            Ok(true)
        );
        assert_eq!(
            session.apply(
                Update::ActionEnd {
                    id: 4,
                    outcome: DesktopActivityOutcome::Completed
                },
                5
            ),
            Ok(true)
        );
        assert_eq!(session.apply(status(1, 5, 100), 5), Ok(true));
        let snapshot = serde_json::to_value(session.project(5)).unwrap();
        assert_eq!(snapshot["cursor"]["preview_revision"], 2);
        assert!(!snapshot.to_string().contains("UFJJVkFURV9QUkVWSUVX"));
        assert!(session.preview.is_some());
        assert_eq!(session.apply(preview(3), 5 + EXPIRE_MS), Ok(false));
        assert!(session.preview.is_none());
        assert!(session.project(5 + EXPIRE_MS).cursor.is_none());
    }

    #[test]
    fn preview_cannot_cross_clear_settings_or_generation_boundaries() {
        let mut session = persistent();
        assert_eq!(session.apply(preview(2), 3), Ok(true));
        assert_eq!(
            session.apply(
                Update::ClearStatus {
                    generation: 1,
                    sequence: 4
                },
                5
            ),
            Ok(true)
        );
        assert_eq!(session.apply(preview(3), 6), Ok(false));
        assert!(session.preview.is_none());
        assert_eq!(session.apply(preview(5), 7), Ok(true));
        assert!(session.preview.is_some());
        session.previews_allowed = false;
        session.clear_preview();
        assert_eq!(session.apply(preview(6), 8), Ok(true));
        assert!(session.preview.is_none());
        assert_eq!(
            session.apply(
                Update::End {
                    outcome: DesktopActivityOutcome::Completed
                },
                9
            ),
            Ok(true)
        );
        assert_eq!(
            session.apply(
                Update::Begin {
                    intent: "New work".into(),
                    generation: Some(2)
                },
                10
            ),
            Ok(true)
        );
        session.previews_allowed = true;
        assert_eq!(session.apply(preview(7), 11), Ok(false));
        assert!(session.preview.is_none());
    }

    fn active() -> Session {
        let mut session = Session::new("publisher".into());
        assert_eq!(
            session.apply(
                Update::Configure {
                    label: "Agent".into(),
                    panel: true,
                    outline: true,
                    point: true
                },
                0
            ),
            Ok(true)
        );
        assert_eq!(
            session.apply(
                Update::Begin {
                    intent: "Check the app".into(),
                    generation: None,
                },
                1
            ),
            Ok(true)
        );
        session
    }

    fn start(id: u64, location: DesktopActivityLocation) -> Update {
        Update::ActionStart {
            id,
            kind: DesktopActivityKind::Click,
            location,
            window: None,
            delivery: None,
        }
    }

    #[test]
    fn concurrent_browser_action_does_not_hide_live_native_input_and_late_completion_is_ignored() {
        let mut session = active();
        assert_eq!(
            session.apply(start(2, DesktopActivityLocation::Desktop), 2),
            Ok(true)
        );
        assert_eq!(
            session.apply(start(1, DesktopActivityLocation::Browser), 3),
            Ok(true)
        );
        let alive = Arc::new(());
        let call = cua_driver_core::desktop_activity::Call {
            owner: String::new(),
            id: 2,
            independent_lane: false,
            alive: Arc::downgrade(&alive),
        };
        session.note(&call, true, Some((-10, 15)), 3);
        let shown = session.project(4).action.unwrap();
        assert_eq!(shown.location, Location::Desktop);
        assert_eq!(shown.delivery, Delivery::Shared);
        assert_eq!(shown.position, Some((-10, 15)));
        drop(alive);
        let shown = session.project(5).action.unwrap();
        assert_eq!(shown.location, Location::Browser);
        assert_eq!(shown.delivery, Delivery::Unknown);
        assert_eq!(
            session.apply(
                Update::ActionEnd {
                    id: 2,
                    outcome: DesktopActivityOutcome::Completed
                },
                6
            ),
            Ok(true)
        );
        assert!(session.project(6).recent[0].shared);
        assert_eq!(
            session.apply(
                Update::End {
                    outcome: DesktopActivityOutcome::Interrupted
                },
                7
            ),
            Ok(true)
        );
        assert_eq!(
            session.apply(
                Update::ActionEnd {
                    id: 1,
                    outcome: DesktopActivityOutcome::Completed
                },
                8
            ),
            Ok(false)
        );
        let shown = session.project(8);
        assert!(!shown.active);
        assert!(shown.action.is_none());
        assert_eq!(shown.recent[0].outcome, Outcome::Interrupted);
    }

    fn begin(generation: u64) -> Update {
        Update::Begin {
            intent: "Inspect scratch window".into(),
            generation: Some(generation),
        }
    }

    fn persistent() -> Session {
        let mut session = active();
        session.finish(Outcome::Completed, 2);
        assert_eq!(session.apply(begin(1), 3), Ok(true));
        session
    }

    fn status(generation: u64, sequence: u64, window_id: u64) -> Update {
        Update::StatusUpdate {
            generation,
            sequence,
            name: "Scratch agent".into(),
            pi_pid: 800,
            intent: None,
            window_caption: None,
            last_action: None,
            window: Some(Window {
                window_id,
                pid: 72,
                identity: "PiComputerUse.0123456789abcdef0123456789abcdef:72:1".into(),
            }),
        }
    }

    #[test]
    fn ends_the_generation_and_never_accepts_old_status_or_position_into_the_next() {
        let mut session = persistent();
        assert_eq!(session.apply(status(1, 2, 100), 4), Ok(true));
        assert_eq!(session.apply(status(1, 1, 101), 5), Ok(false));
        assert_eq!(
            session.project(5).cursor.unwrap().window.unwrap().window_id,
            100
        );
        assert_eq!(
            session.apply(start(10, DesktopActivityLocation::Desktop), 6),
            Ok(true)
        );
        assert!(session.finish(Outcome::Completed, 7));
        assert!(session.project(7).cursor.is_none());
        assert_eq!(session.apply(status(1, 3, 102), 7), Ok(false));
        assert_eq!(session.apply(begin(1), 8), Ok(false));
        assert_eq!(session.apply(begin(2), 8), Ok(true));
        assert_eq!(session.apply(status(1, 4, 102), 9), Ok(false));
        assert_eq!(
            session.apply(
                Update::ActionEnd {
                    id: 10,
                    outcome: DesktopActivityOutcome::Completed
                },
                9
            ),
            Ok(false)
        );
        let cursor = session.project(9).cursor.unwrap();
        assert!(cursor.window.is_none() && cursor.pointer.is_none());
        assert_eq!(session.apply(status(2, 1, 103), 10), Ok(true));
    }

    #[test]
    fn only_a_delivered_native_pointer_candidate_can_replace_the_resting_point() {
        let mut session = persistent();
        assert_eq!(session.apply(status(1, 1, 100), 4), Ok(true));
        let alive = Arc::new(());
        for (index, outcome) in [
            DesktopActivityOutcome::Completed,
            DesktopActivityOutcome::Refused,
            DesktopActivityOutcome::Unknown,
            DesktopActivityOutcome::Interrupted,
        ]
        .into_iter()
        .enumerate()
        {
            let id = index as u64 + 1;
            let tick = id * 10;
            assert_eq!(
                session.apply(start(id, DesktopActivityLocation::Desktop), tick),
                Ok(true)
            );
            let call = cua_driver_core::desktop_activity::Call {
                owner: String::new(),
                id,
                independent_lane: false,
                alive: Arc::downgrade(&alive),
            };
            session.note(
                &call,
                index % 2 != 0,
                Some((-15 + index as i32, 123)),
                tick + 1,
            );
            let projected = session.project(tick + 1);
            assert_eq!(
                projected.action.unwrap().position,
                None,
                "old HUD never draws a duplicate"
            );
            assert_eq!(
                projected.cursor.unwrap().pointer,
                (index != 0).then_some((-15, 123))
            );
            assert_eq!(
                session.apply(Update::ActionEnd { id, outcome }, tick + 2),
                Ok(true)
            );
            assert_eq!(
                session.project(tick + 2).cursor.unwrap().pointer,
                Some((-15, 123))
            );
        }
        assert_eq!(session.apply(status(1, 2, 101), 45), Ok(true));
        let cursor = session.project(45).cursor.unwrap();
        assert_eq!(cursor.pointer, Some((-15, 123)));
        assert_eq!(cursor.window.unwrap().window_id, 101);
    }

    #[test]
    fn published_anchor_follows_a_valid_window_then_outlives_its_lost_geometry() {
        let mut session = persistent();
        assert_eq!(session.apply(status(1, 1, 100), 4), Ok(true));
        assert!(session.refresh_window_point(4, |window| {
            assert_eq!(window.window_id, 100);
            Some((120, 45))
        }));
        assert!(session.refresh_window_point(5, |_| Some((170, 45))));
        assert_eq!(
            session.project(5).cursor.unwrap().resting_point(),
            Some(RestingPoint::Exact((170, 45)))
        );
        assert!(session.refresh_window_point(6, |_| None));
        assert!(!session.refresh_window_point(7, |_| None));
        let snapshot = serde_json::to_string(&session.project(7)).unwrap();
        let other_renderer: Agent = serde_json::from_str(&snapshot).unwrap();
        let mut cursor = other_renderer.cursor.unwrap();
        assert_eq!(
            cursor.resting_point(),
            Some(RestingPoint::LastWindow((170, 45)))
        );
        assert_eq!(cursor.last_activity_ms, 3);
        cursor.pointer = Some((160, 40));
        assert_eq!(cursor.resting_point(), Some(RestingPoint::Exact((160, 40))));

        assert!(!session.refresh_window_point(EXPIRE_MS + 3, |_| Some((500, 300))));
        assert!(session.project(EXPIRE_MS + 3).cursor.is_none());
        assert_eq!(
            session.apply(start(10, DesktopActivityLocation::Desktop), EXPIRE_MS + 4),
            Ok(true)
        );
        assert_eq!(
            session
                .project(EXPIRE_MS + 4)
                .cursor
                .unwrap()
                .resting_point(),
            None
        );
    }

    #[test]
    fn publisher_heartbeats_do_not_delay_inactivity_or_expiry_even_during_an_action() {
        let mut session = persistent();
        assert_eq!(session.apply(status(1, 1, 100), 4), Ok(true));
        assert_eq!(
            session.apply(start(9, DesktopActivityLocation::Desktop), 5),
            Ok(true)
        );
        let idle = 5 + INACTIVE_MS;
        let expired = 5 + EXPIRE_MS;
        assert_eq!(
            session
                .project(idle - 1)
                .cursor
                .unwrap()
                .activity_age(idle - 1),
            (119_999, false)
        );
        assert_eq!(
            session.project(idle).cursor.unwrap().activity_age(idle),
            (120_000, true)
        );
        assert_eq!(session.apply(status(1, 2, 101), expired - 1), Ok(true));
        let mut from_live_publisher = session.project(expired - 1);
        assert!(from_live_publisher.active);
        expire(&mut from_live_publisher, expired - 1, expired);
        assert!(!from_live_publisher.active && from_live_publisher.cursor.is_none());
        assert!(!session.project(expired).active);
        assert_eq!(
            session.apply(
                Update::ActionEnd {
                    id: 9,
                    outcome: DesktopActivityOutcome::Completed
                },
                expired + 1
            ),
            Ok(true)
        );
        let revived = session.project(expired + 1).cursor.unwrap();
        assert_eq!(revived.activity_age(expired + 1), (0, false));
        assert!(revived.window.is_none() && revived.pointer.is_none());
    }

    #[test]
    fn stale_publisher_expires_without_keepalive_and_history_is_bounded() {
        let mut session = active();
        for id in 1..25 {
            assert_eq!(
                session.apply(start(id, DesktopActivityLocation::Desktop), id),
                Ok(true)
            );
            assert_eq!(
                session.apply(
                    Update::ActionEnd {
                        id,
                        outcome: DesktopActivityOutcome::Completed
                    },
                    id
                ),
                Ok(true)
            );
        }
        assert_eq!(
            session.apply(start(25, DesktopActivityLocation::Desktop), 25),
            Ok(true)
        );
        let mut row = session.project(25);
        expire(&mut row, 25, 25 + STALE_MS - 1);
        assert!(row.active);
        expire(&mut row, 25, 25 + STALE_MS);
        assert!(!row.active);
        assert!(row.action.is_none());
        assert!(!row.panel && !row.outline && !row.point);
        assert_eq!(row.recent.len(), LIMIT);
        assert_eq!(row.recent[0].outcome, Outcome::Interrupted);
        expire(&mut row, 25, 25 + STALE_MS + RECENT_MS);
        assert!(row.recent.is_empty());
    }
}
