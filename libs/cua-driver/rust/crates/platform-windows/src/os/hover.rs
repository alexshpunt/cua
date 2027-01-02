// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Cua AI, Inc.

//! `hover`: a pointer move without a button press. A desktop hover and a
//! foreground hover in a window move the real pointer. An app sees nothing of
//! the others.

use super::{
    in_front,
    target::{cursor_key, Target},
    Native,
};
use crate::focus::{Front, Fronted, Purpose};
use cua_driver_core::os::Sent;
use cua_driver_core::{
    action_record::ActionTransport,
    os::{notes, Aimed, DeliveryOutcome, Hover, Input, Refusal},
};
use cursor_overlay::{OverlayCommand, OVERLAY};

pub(super) struct Aim {
    at: (f64, f64),
    /// The window and the point for the real pointer.
    real: Option<(Target, (i32, i32))>,
}

type Act = Aimed<Native, Hover, Aim>;

impl Native {
    pub(super) async fn send_hover(&self, input: Input<Self, Hover>) -> Sent {
        if input.desktop {
            return self.hover_screen(input).await;
        }
        let act = Aimed::prepare(self, input, Self::hover_aim, Self::hover_show).await?;
        act.deliver(self, Self::hover_front, Self::bg_hover, Self::fg_hover)
            .await
    }

    fn hover_front(&self, act: &Act) -> Option<Front> {
        act.aim.real.as_ref()?.0.front(Purpose::Pointer)
    }

    async fn hover_screen(&self, input: Input<Self, Hover>) -> Result<DeliveryOutcome, Refusal> {
        let (x, y) = input
            .call
            .desktop_pixel(input.point.unwrap_or_default(), f64::trunc);
        crate::input::mouse::move_cursor_desktop(x, y)?;
        let route = ActionTransport::WindowsSetCursorPos;
        Ok(DeliveryOutcome::untargeted(route))
    }

    async fn hover_aim(&self, input: &Input<Self, Hover>) -> Result<Aim, Refusal> {
        let Some(window) = input.window_id else {
            let at = input.point.unwrap_or_default();
            return Ok(Aim { at, real: None });
        };
        let target = Target::of(input).await?;
        let point = match target.element() {
            Some(element) => {
                target.onscreen(element.center)?;
                element.center
            }
            None => self.window_point(input, window)?,
        };
        let at = (point.0.into(), point.1.into());
        let foreground = input.call.delivery.is_foreground();
        let real = foreground.then_some((target, point));
        Ok(Aim { at, real })
    }

    async fn hover_show(&self, act: &Act) {
        let (cursor, (x, y)) = (cursor_key(&act.input.call), act.aim.at);
        OVERLAY.send(&cursor, OverlayCommand::Unpin);
        self.state.cursor_registry.aim(&cursor, x, y);
    }
}

impl Native {
    async fn bg_hover(&self, act: Act) -> Result<DeliveryOutcome, Refusal> {
        let shown = DeliveryOutcome::untargeted(ActionTransport::AgentCursorOverlay);
        let (x, y) = act.aim.at;
        Ok(shown.at(x, y).note(notes::CURSOR_ONLY))
    }

    fn fg_hover(&self, front: &Fronted, act: &Act) -> Result<DeliveryOutcome, Refusal> {
        let point = act.aim.real.as_ref().map(|(_, point)| *point);
        crate::input::mouse::hover(front, point.unwrap_or_default())?;
        let (x, y) = act.aim.at;
        Ok(in_front().at(x, y))
    }
}
