// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Aleksandr Shpuntenko

//! Shows people on the desktop which agents work there and where they act: a
//! list of the agents, a cursor and marks. A host asks for it with
//! `CUA_DESKTOP_ACTIVITY=1` and describes its agent with one tool.
//!
//! Each driver process publishes its agent in a file. One process draws all of
//! them. Nothing here sends input or gives a right to it.

mod details_pipe;
mod hit_gate;
mod marks;
mod message;
mod native;
mod publisher;
mod tool;
mod wake;

use marks::Entry;
use message::{is_label, Message, Outcome, LABEL};
use serde::{Deserialize, Serialize};

pub(crate) use tool::register;

/// A finished agent stays in the list this long.
const RECENT_MS: u64 = 20_000;
/// After this time without a file of its process, an agent is gone.
const STALE_MS: u64 = 2_000;
/// An agent that does nothing for this long leaves the list.
const IDLE_MS: u64 = 30_000;

/// What the other drivers read about an agent. It has no private text.
#[derive(Clone, Debug, Deserialize, Serialize)]
struct Agent {
    id: String,
    /// The name at the marks.
    label: String,
    intent: String,
    active: bool,
    /// Newest first.
    recent: Vec<Event>,
    /// Whether the list, the marks and the cursor show this agent. Drivers
    /// before 0.92 choose them one by one.
    panel: bool,
    outline: bool,
    point: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    cursor: Option<Life>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
struct Event {
    kind: EventKind,
    outcome: Outcome,
    at_ms: u64,
    #[serde(default)]
    shared: bool,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
enum EventKind {
    SessionStarted,
    SessionEnded,
    /// Drivers before 0.92 list single actions too.
    #[serde(other)]
    Other,
}

/// From `begin` to `end`.
#[derive(Clone, Debug, Deserialize, Serialize)]
struct Life {
    generation: u64,
    last_activity_ms: u64,
    display: Option<Name>,
    /// Which details the pipe has now, if any.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    private_revision: Option<u64>,
    /// An action runs, however long it takes.
    #[serde(default)]
    in_flight: bool,
    /// Drivers before 0.92 draw no tag at the cursor then.
    #[serde(default)]
    marks: bool,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
struct Name {
    name: String,
    /// The process of the host, which gives the agent its color.
    pi_pid: u32,
}

/// What only the process that draws may read, through the pipe.
#[derive(Clone, Default, Deserialize, Serialize)]
struct Details {
    #[serde(default)]
    marks: Vec<Entry>,
}

impl Life {
    fn idle_for(&self, now: u64) -> u64 {
        now.saturating_sub(self.last_activity_ms)
    }

    fn expired(&self, now: u64) -> bool {
        !self.in_flight && self.idle_for(now) >= IDLE_MS
    }
}

impl Agent {
    fn hide(&mut self) {
        self.active = false;
        self.panel = false;
        self.recent.clear();
        self.cursor = None;
    }

    fn add(&mut self, kind: EventKind, outcome: Outcome, at_ms: u64) {
        let event = Event {
            kind,
            outcome,
            at_ms,
            shared: false,
        };
        self.recent.insert(0, event);
        self.recent.truncate(8);
    }

    /// Bring a row that was written at `seen` up to date. A process that is
    /// gone keeps its recent events, but no active agent.
    fn age(&mut self, seen: u64, now: u64) {
        if self.cursor.as_ref().is_some_and(|life| life.expired(now)) {
            return self.hide();
        }
        if self.active && now.saturating_sub(seen) >= STALE_MS {
            self.active = false;
            self.cursor = None;
            self.intent.clear();
            self.add(
                EventKind::SessionEnded,
                Outcome::Interrupted,
                seen + STALE_MS,
            );
        }
        self.forget(now);
    }

    fn forget(&mut self, now: u64) {
        self.recent
            .retain(|event| now.saturating_sub(event.at_ms) < RECENT_MS);
    }

    fn visible(&self) -> bool {
        self.active || !self.recent.is_empty()
    }
}

/// The agent of this process.
struct Session {
    row: Agent,
    details: Details,
    revision: u64,
    generation: u64,
    sequence: u64,
}

impl Session {
    fn new(id: String) -> Self {
        Self {
            row: Agent {
                id,
                label: String::new(),
                intent: String::new(),
                active: false,
                recent: Vec::new(),
                panel: true,
                outline: true,
                point: true,
                cursor: None,
            },
            details: Details::default(),
            revision: 0,
            generation: 0,
            sequence: 0,
        }
    }

    /// The details changed, so the process that draws has to ask again.
    fn revise(&mut self) {
        self.revision += 1;
        let revision = (!self.details.marks.is_empty()).then_some(self.revision);
        if let Some(life) = &mut self.row.cursor {
            life.private_revision = revision;
            life.marks |= revision.is_some();
        }
    }

    fn finish(&mut self, outcome: Outcome, now: u64) -> bool {
        if !self.row.active {
            return false;
        }
        self.row.active = false;
        self.row.intent.clear();
        self.row.cursor = None;
        self.details = Details::default();
        self.row.add(EventKind::SessionEnded, outcome, now);
        true
    }

    /// The running life, if `generation` names it.
    fn life(&mut self, generation: u64) -> Option<&mut Life> {
        let life = self.row.cursor.as_mut();
        life.filter(|life| life.generation == generation)
    }

    /// Whether the message changed something. A late one of an earlier life
    /// does not.
    fn apply(&mut self, message: Message, now: u64) -> Result<bool, &'static str> {
        message.check()?;
        match message {
            Message::Configure { label } => self.row.label = label.trim().into(),
            Message::Begin { intent, generation } => {
                if self.row.label.is_empty() {
                    return Err("activity_unconfigured");
                }
                if self.row.active || generation <= self.generation {
                    return Ok(false);
                }
                self.generation = generation;
                self.sequence = 0;
                self.row.active = true;
                self.row.intent = intent.trim().into();
                self.row.cursor = Some(Life {
                    generation,
                    last_activity_ms: now,
                    display: None,
                    private_revision: None,
                    in_flight: false,
                    marks: false,
                });
                self.row
                    .add(EventKind::SessionStarted, Outcome::Completed, now);
            }
            Message::StatusUpdate {
                generation,
                sequence,
                name,
                pi_pid,
            } => {
                let newer = sequence > self.sequence;
                let Some(life) = self.life(generation).filter(|_| newer) else {
                    return Ok(false);
                };
                let name = name.trim().into();
                life.display = Some(Name { name, pi_pid });
                self.sequence = sequence;
            }
            Message::MarkStart {
                generation,
                id,
                mark,
            } => {
                let Some(life) = self.life(generation) else {
                    return Ok(false);
                };
                life.last_activity_ms = now;
                if !marks::start(&mut self.details.marks, id, mark, now) {
                    return Ok(false);
                }
                self.revise();
            }
            Message::MarkEnd {
                generation,
                id,
                result,
                final_label,
            } => {
                let Some(life) = self.life(generation) else {
                    return Ok(false);
                };
                life.last_activity_ms = now;
                if !marks::end(&mut self.details.marks, id, result, final_label, now) {
                    return Ok(false);
                }
                self.revise();
            }
            Message::End { outcome } => return Ok(self.finish(outcome, now)),
        }
        Ok(true)
    }

    /// The row to publish now. An idle agent is out of the list, and its next
    /// action brings it back without its old marks.
    fn project(&mut self, now: u64) -> Agent {
        self.row.forget(now);
        let in_flight = self.details.marks.iter().any(Entry::in_flight);
        let Some(life) = &mut self.row.cursor else {
            return self.row.clone();
        };
        life.in_flight = in_flight;
        let expired = life.expired(now);
        if expired && !self.details.marks.is_empty() {
            self.details = Details::default();
            self.revise();
        }
        let mut row = self.row.clone();
        if expired {
            row.hide();
        }
        row
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{json, Value};

    fn send(session: &mut Session, message: Value, now: u64) -> bool {
        let message = serde_json::from_value(message).unwrap();
        session.apply(message, now).unwrap()
    }

    fn started() -> Session {
        let mut session = Session::new("1-a/00".into());
        for message in [
            json!({"operation": "configure", "label": "Tests", "panel": true}),
            json!({"operation": "begin", "intent": "Work", "generation": 1}),
        ] {
            assert!(send(&mut session, message, 1_000));
        }
        session
    }

    fn click(id: u64) -> Value {
        json!({"operation": "mark_start", "generation": 1, "id": id,
            "mark": {"kind": "act", "label": "Click \"Private\"", "point": {"x": 5, "y": 5}}})
    }

    fn done(id: u64) -> Value {
        json!({"operation": "mark_end", "generation": 1, "id": id, "result": "done"})
    }

    #[test]
    fn the_text_of_a_mark_stays_out_of_the_file() {
        let mut session = started();
        assert!(send(&mut session, click(1), 1_100));
        let row = serde_json::to_string(&session.project(1_100)).unwrap();
        assert!(row.contains("private_revision"));
        assert!(!row.contains("Private"));
        assert_eq!(session.details.marks.len(), 1);
    }

    #[test]
    fn an_idle_agent_leaves_and_its_next_action_brings_it_back() {
        let mut session = started();
        send(&mut session, click(1), 2_000);
        // A long action keeps its agent.
        assert!(session.project(2_000 + 2 * IDLE_MS).active);
        send(&mut session, done(1), 90_000);
        assert!(session.project(90_000 + IDLE_MS - 1).active);
        assert!(!session.project(90_000 + IDLE_MS).visible());
        assert!(send(&mut session, click(2), 200_000));
        assert!(session.project(200_000).active);
        assert_eq!(session.details.marks.len(), 1);
    }

    #[test]
    fn a_late_message_of_an_earlier_life_changes_nothing() {
        let mut session = started();
        assert!(send(
            &mut session,
            json!({"operation": "end", "outcome": "completed"}),
            2_000
        ));
        assert!(!send(&mut session, click(1), 2_100));
        let again = json!({"operation": "begin", "intent": "Work", "generation": 1});
        assert!(!send(&mut session, again, 2_200));
        let next = json!({"operation": "begin", "intent": "Work", "generation": 2});
        assert!(send(&mut session, next, 2_300));
        assert!(!send(&mut session, click(1), 2_400));
    }

    #[test]
    fn a_process_that_vanished_has_no_active_agent() {
        let mut session = started();
        let mut row = session.project(1_000);
        row.age(1_000, 1_000 + STALE_MS);
        assert!(!row.active && row.visible());
        assert_eq!(row.recent[0].outcome, Outcome::Interrupted);
        row.age(1_000, 1_000 + STALE_MS + RECENT_MS);
        assert!(!row.visible());
    }

    #[test]
    fn a_label_with_a_hidden_change_of_direction_is_refused() {
        let message = json!({"operation": "configure", "label": "a\u{202e}b"});
        let message = serde_json::from_value(message).unwrap();
        assert!(Session::new("1-a/00".into()).apply(message, 1).is_err());
    }
}
