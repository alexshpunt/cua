// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Aleksandr Shpuntenko

use super::{rect, ActivityRect};

pub(super) const REVEAL_MS: u64 = 168;

pub(super) fn ease_out(elapsed: u64, duration: u64) -> f64 {
    let fraction = elapsed.min(duration) as f64 / duration as f64;
    1.0 - (1.0 - fraction).powi(3)
}

#[derive(Default)]
pub(super) struct Reveal {
    from: f64,
    open: bool,
    since: u64,
}

impl Reveal {
    pub(super) fn snap(&mut self, open: bool) {
        self.open = open;
        self.from = f64::from(u8::from(open));
    }

    pub(super) fn sample(&mut self, open: bool, now: u64, snap: bool) -> f64 {
        if snap {
            self.snap(open);
        } else if self.open != open {
            self.from = self.amount(now);
            self.open = open;
            self.since = now;
        }
        self.amount(now)
    }

    fn amount(&self, now: u64) -> f64 {
        let target = f64::from(u8::from(self.open));
        let elapsed = now.saturating_sub(self.since);
        if elapsed >= REVEAL_MS {
            return target;
        }
        self.from + (target - self.from) * ease_out(elapsed, REVEAL_MS)
    }

    pub(super) fn animating(&self, now: u64) -> bool {
        self.amount(now) != f64::from(u8::from(self.open))
    }
}

/// Visible bounds and the corresponding slice of a fixed-size backing surface.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) struct View {
    pub bounds: ActivityRect,
    pub backing_height: u32,
    pub source_y: i32,
    pub opacity: u8,
    /// Optional fade for rows below the stable list header (source coordinates).
    pub body: Option<(i32, u8)>,
}

impl View {
    pub(super) fn full(bounds: ActivityRect) -> Self {
        Self {
            bounds,
            backing_height: bounds.height,
            source_y: 0,
            opacity: 255,
            body: None,
        }
    }

    pub(super) fn card(full: ActivityRect, above_tag: bool, amount: f64) -> Option<Self> {
        let alpha = Self::alpha(amount);
        if alpha == 0 {
            return None;
        }
        let max_height = full.height as i32;
        let height = ((f64::from(max_height) * amount).round() as i32).max(1);
        let source_y = if above_tag { max_height - height } else { 0 };
        Some(Self {
            bounds: rect(full.x, full.y + source_y, full.width as i32, height)?,
            backing_height: full.height,
            source_y,
            opacity: alpha,
            body: None,
        })
    }

    pub(super) fn list(
        bounds: ActivityRect,
        backing_height: i32,
        header: i32,
        amount: f64,
    ) -> Self {
        let alpha = Self::alpha(amount);
        Self {
            bounds,
            backing_height: backing_height as u32,
            body: (alpha != 255).then_some((header, alpha)),
            ..Self::full(bounds)
        }
    }

    pub(super) fn list_height(header: i32, full: i32, amount: f64) -> i32 {
        header + (f64::from(full - header) * amount).round() as i32
    }

    fn alpha(amount: f64) -> u8 {
        (255.0 * amount).round() as u8
    }
}
