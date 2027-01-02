// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Aleksandr Shpuntenko

//! What the host says about its agent. Other drivers read marks from the pipe, so
//! the names of the fields stay.

use serde::{Deserialize, Serialize};
use windows::Win32::Foundation::RECT;

pub(super) const LABEL: usize = 200;
const NAME: usize = 120;
const FAR: u32 = 1_000_000;

#[derive(Deserialize)]
#[serde(tag = "operation", rename_all = "snake_case")]
pub(super) enum Message {
    /// The name at the marks.
    Configure {
        label: String,
    },
    Begin {
        intent: String,
        generation: u64,
    },
    /// The name at the cursor and in the list, and the process of the host.
    StatusUpdate {
        generation: u64,
        sequence: u64,
        name: String,
        pi_pid: u32,
    },
    /// The agent acts now.
    MarkStart {
        generation: u64,
        id: u64,
        mark: Mark,
    },
    MarkEnd {
        generation: u64,
        id: u64,
        result: MarkResult,
        /// In place of the label, such as the reason of a refusal.
        #[serde(default)]
        final_label: Option<String>,
    },
    End {
        outcome: Outcome,
    },
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum Outcome {
    Completed,
    Refused,
    Interrupted,
    Unknown,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum MarkResult {
    Done,
    Seen,
    Verified,
    NotMet,
    Refused,
    Unknown,
    Stopped,
}

/// Only actions have marks. Drivers before 0.92 need the field.
#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum Kind {
    #[default]
    Act,
}

/// Pixels of the screen.
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub(super) struct Rect {
    pub x: i32,
    pub y: i32,
    pub width: u32,
    pub height: u32,
}

impl Rect {
    pub(super) fn new(x: i32, y: i32, width: i32, height: i32) -> Option<Self> {
        let (width, height) = (u32::try_from(width).ok()?, u32::try_from(height).ok()?);
        (width > 0 && height > 0).then_some(Self {
            x,
            y,
            width,
            height,
        })
    }

    pub(super) fn from_native(r: RECT) -> Option<Self> {
        Self::new(
            r.left,
            r.top,
            r.right.checked_sub(r.left)?,
            r.bottom.checked_sub(r.top)?,
        )
    }

    pub(super) fn right(&self) -> i32 {
        self.x + self.width as i32
    }

    pub(super) fn bottom(&self) -> i32 {
        self.y + self.height as i32
    }

    pub(super) fn center(&self) -> (i32, i32) {
        (
            self.x + self.width as i32 / 2,
            self.y + self.height as i32 / 2,
        )
    }

    pub(super) fn grown(&self, by: u32) -> Self {
        Self {
            x: self.x - by as i32,
            y: self.y - by as i32,
            width: self.width + 2 * by,
            height: self.height + 2 * by,
        }
    }

    /// The pixels that both have.
    pub(super) fn shared(&self, other: &Self) -> i64 {
        let wide = self.right().min(other.right()) - self.x.max(other.x);
        let high = self.bottom().min(other.bottom()) - self.y.max(other.y);
        i64::from(wide.max(0)) * i64::from(high.max(0))
    }

    pub(super) fn contains(&self, x: i32, y: i32) -> bool {
        let (x, y) = (i64::from(x), i64::from(y));
        x >= i64::from(self.x)
            && y >= i64::from(self.y)
            && x < i64::from(self.x) + i64::from(self.width)
            && y < i64::from(self.y) + i64::from(self.height)
    }
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub(super) struct Point {
    pub x: i32,
    pub y: i32,
}

/// One window for its whole life. The host puts `identity` on it as a property,
/// because Windows gives the number of a closed window to a new one.
#[derive(Clone, Debug, Deserialize, Serialize)]
pub(super) struct Window {
    pub window_id: u64,
    pub pid: u32,
    pub identity: String,
}

impl Window {
    /// The name and the value of the property.
    pub(super) fn property(&self) -> Option<(&str, usize)> {
        let mut parts = self.identity.split(':');
        let (name, pid, value) = (parts.next()?, parts.next()?, parts.next()?);
        let hex = name.strip_prefix("PiComputerUse.")?;
        if parts.next().is_some()
            || pid != self.pid.to_string()
            || value.starts_with('0')
            || hex.len() != 32
            || !hex.bytes().all(|c| c.is_ascii_hexdigit())
        {
            return None;
        }
        Some((name, value.parse().ok()?))
    }
}

/// One action of an agent. It stays in memory, because the label can be private.
#[derive(Clone, Deserialize, Serialize)]
pub(super) struct Mark {
    #[serde(default)]
    kind: Kind,
    pub label: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub window: Option<Window>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub window_name: Option<String>,
    /// Where the window was when the agent read the element.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub window_rect: Option<Rect>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rect: Option<Rect>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub point: Option<Point>,
    /// A short ring at the target.
    #[serde(default)]
    pub ripple: bool,
}

/// Text that is safe to draw: short, on one line and in its written order.
pub(super) fn is_label(text: &str, limit: usize) -> bool {
    !text.trim().is_empty()
        && text.chars().count() <= limit
        && !text.chars().any(|c| {
            c.is_control() || matches!(c, '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
        })
}

impl Mark {
    pub(super) fn check(&self) -> Result<(), &'static str> {
        let name = self.window_name.as_deref();
        if !is_label(&self.label, LABEL) || name.is_some_and(|name| !is_label(name, NAME)) {
            return Err("invalid_activity_label");
        }
        let window = self.window.as_ref();
        if window.is_some_and(|window| window.property().is_none()) {
            return Err("invalid_activity_window");
        }
        let near = |x: i32, y: i32| x.unsigned_abs() <= FAR && y.unsigned_abs() <= FAR;
        let rects = [self.window_rect, self.rect].into_iter().flatten();
        let sane = |r: Rect| {
            near(r.x, r.y) && (1..=FAR).contains(&r.width) && (1..=FAR).contains(&r.height)
        };
        if !rects.into_iter().all(sane) || self.point.is_some_and(|at| !near(at.x, at.y)) {
            return Err("invalid_activity_geometry");
        }
        Ok(())
    }
}

impl Message {
    pub(super) fn check(&self) -> Result<(), &'static str> {
        let texts = match self {
            Self::Configure { label } => is_label(label, NAME),
            Self::Begin { intent, .. } => is_label(intent, NAME),
            Self::StatusUpdate { name, pi_pid, .. } => is_label(name, NAME) && *pi_pid != 0,
            Self::MarkStart { mark, .. } => return mark.check(),
            Self::MarkEnd { final_label, .. } => final_label
                .as_deref()
                .is_none_or(|label| is_label(label, LABEL)),
            Self::End { .. } => true,
        };
        texts.then_some(()).ok_or("invalid_activity_label")
    }
}
