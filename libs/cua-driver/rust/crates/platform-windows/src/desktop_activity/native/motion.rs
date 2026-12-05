// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Aleksandr Shpuntenko

use super::{rect, ActivityRect};

pub(super) const REVEAL_MS: u64 = 168;
const CONTENT_OPEN_MS: u64 = REVEAL_MS * 3 / 5;
const CONTENT_CLOSE_MS: u64 = REVEAL_MS / 2;
const CARD_CLOSE_FADE_HEIGHT: f64 = 0.35;

pub(super) fn ease_out(elapsed: u64, duration: u64) -> f64 {
    let fraction = elapsed.min(duration) as f64 / duration as f64;
    1.0 - (1.0 - fraction).powi(3)
}

#[derive(Clone, Copy, Default, PartialEq)]
pub(super) struct RevealFrame {
    pub amount: f64,
    pub content: f64,
    backing: f64,
}

impl RevealFrame {
    pub const OPEN: Self = Self {
        amount: 1.0,
        content: 1.0,
        backing: 1.0,
    };
}

#[derive(Default)]
pub(super) struct Reveal {
    from: RevealFrame,
    open: bool,
    since: u64,
}

impl Reveal {
    pub(super) fn snap(&mut self, open: bool) {
        self.open = open;
        self.from = if open {
            RevealFrame::OPEN
        } else {
            RevealFrame::default()
        };
    }

    pub(super) fn sample(&mut self, open: bool, now: u64, snap: bool) -> RevealFrame {
        if snap {
            self.snap(open);
        } else if self.open != open {
            self.from = self.frame(now);
            self.open = open;
            self.since = now;
        }
        self.frame(now)
    }

    fn frame(&self, now: u64) -> RevealFrame {
        let target = f64::from(u8::from(self.open));
        let elapsed = now.saturating_sub(self.since);
        let lerp = |from, duration| {
            if elapsed >= duration {
                target
            } else {
                from + (target - from) * ease_out(elapsed, duration)
            }
        };
        let amount = lerp(self.from.amount, REVEAL_MS);
        let backing = if amount == 0.0 {
            0.0
        } else if self.open {
            if self.from.amount == 0.0 {
                // A fresh opening starts dense as soon as there is anything to show.
                1.0
            } else {
                lerp(self.from.backing, CONTENT_OPEN_MS)
            }
        } else {
            // Ease-out leaves a thin capsule near the end. Quiet the whole
            // surface over the final portion of its visible height, preserving
            // the opacity captured at the instant of a reversal.
            let fade_from = self.from.amount.min(CARD_CLOSE_FADE_HEIGHT);
            self.from.backing * (amount / fade_from).min(1.0)
        };
        RevealFrame {
            amount,
            backing,
            content: lerp(
                self.from.content,
                if self.open {
                    CONTENT_OPEN_MS
                } else {
                    CONTENT_CLOSE_MS
                },
            ),
        }
    }

    pub(super) fn animating(&self, now: u64) -> bool {
        self.frame(now).amount != f64::from(u8::from(self.open))
    }
}

/// Visible bounds and the corresponding slice of a fixed-size backing surface.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) struct View {
    pub bounds: ActivityRect,
    pub backing_height: u32,
    pub source_y: i32,
    pub foreground: u8,
    pub backing: u8,
    /// Header's top in backing coordinates, allowing the list to grow above it.
    pub header_y: i32,
}

impl View {
    pub(super) fn full(bounds: ActivityRect) -> Self {
        Self {
            bounds,
            backing_height: bounds.height,
            source_y: 0,
            foreground: 255,
            backing: 255,
            header_y: 0,
        }
    }

    pub(super) fn card(full: ActivityRect, above_tag: bool, sample: RevealFrame) -> Option<Self> {
        let max_height = full.height as i32;
        let height = (f64::from(max_height) * sample.amount).round() as i32;
        let y = if above_tag {
            full.y + max_height - height
        } else {
            full.y
        };
        let backing = Self::alpha(sample.backing);
        let foreground = Self::alpha(sample.content);
        if backing == 0 && foreground == 0 {
            return None;
        }
        Some(Self {
            bounds: rect(full.x, y, full.width as i32, height)?,
            backing_height: full.height,
            // Both directions show the same header-first prefix. Only the
            // screen-space edge that the viewport grows away from differs.
            source_y: 0,
            foreground,
            backing,
            header_y: 0,
        })
    }

    pub(super) fn list(
        header: ActivityRect,
        full_height: i32,
        above: bool,
        sample: RevealFrame,
    ) -> Self {
        let body = full_height - header.height as i32;
        let shown = (f64::from(body) * sample.amount).round() as i32;
        Self {
            bounds: ActivityRect {
                y: header.y - if above { shown } else { 0 },
                height: header.height + shown as u32,
                ..header
            },
            backing_height: full_height as u32,
            source_y: if above { body - shown } else { 0 },
            foreground: Self::alpha(sample.content),
            backing: 255,
            header_y: if above { body } else { 0 },
        }
    }

    pub(super) fn header_offset(self) -> i32 {
        self.header_y - self.source_y
    }

    pub(super) fn paint_changed(self, other: Self) -> bool {
        self.bounds.height != other.bounds.height
            || self.source_y != other.source_y
            || self.header_y != other.header_y
            || self.foreground != other.foreground
            || self.backing != other.backing
    }

    fn alpha(amount: f64) -> u8 {
        (255.0 * amount).round() as u8
    }
}
