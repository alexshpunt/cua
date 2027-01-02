// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Aleksandr Shpuntenko

//! How the list opens and closes.

const OPEN_MS: u64 = 168;
/// The text appears before the list is open, and goes before it is closed.
const TEXT_IN_MS: u64 = OPEN_MS * 3 / 5;
const TEXT_OUT_MS: u64 = OPEN_MS / 2;

/// How far a movement of `duration` is, from 0 to 1.
pub(super) fn ease_out(elapsed: u64, duration: u64) -> f64 {
    let fraction = elapsed.min(duration) as f64 / duration as f64;
    1.0 - (1.0 - fraction).powi(3)
}

/// From 0 to 1.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct Frame {
    pub(super) height: f64,
    pub(super) text: f64,
}

pub(super) struct Reveal {
    from: Frame,
    open: bool,
    since: u64,
}

impl Reveal {
    pub(super) fn new(open: bool) -> Self {
        let at = f64::from(u8::from(open));
        Self {
            from: Frame {
                height: at,
                text: at,
            },
            open,
            since: 0,
        }
    }

    pub(super) fn sample(&mut self, open: bool, now: u64, at_once: bool) -> Frame {
        if at_once {
            *self = Self::new(open);
        } else if self.open != open {
            self.from = self.frame(now);
            self.open = open;
            self.since = now;
        }
        self.frame(now)
    }

    fn frame(&self, now: u64) -> Frame {
        let target = f64::from(u8::from(self.open));
        let elapsed = now.saturating_sub(self.since);
        let at = |from, duration| from + (target - from) * ease_out(elapsed, duration);
        let text = if self.open { TEXT_IN_MS } else { TEXT_OUT_MS };
        Frame {
            height: at(self.from.height, OPEN_MS),
            text: at(self.from.text, text),
        }
    }

    pub(super) fn moving(&self, now: u64) -> bool {
        self.frame(now).height != f64::from(u8::from(self.open))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_change_of_mind_goes_on_from_the_height_of_now() {
        let mut reveal = Reveal::new(false);
        reveal.sample(true, 1_000, false);
        let half = reveal.sample(true, 1_050, false);
        assert!(half.height > 0.2 && half.height < 1.0);
        assert_eq!(reveal.sample(false, 1_050, false), half);
        assert_eq!(reveal.sample(false, 1_050 + OPEN_MS, false).height, 0.0);
        assert!(!reveal.moving(1_050 + OPEN_MS));
    }

    #[test]
    fn without_motion_the_list_is_open_at_once() {
        let mut reveal = Reveal::new(false);
        assert_eq!(reveal.sample(true, 1_000, true).height, 1.0);
        assert!(!reveal.moving(1_000));
    }
}
