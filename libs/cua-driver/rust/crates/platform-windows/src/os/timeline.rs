// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Aleksandr Shpuntenko

//! `input_timeline`, a tool of this fork: keys, buttons, motion, wheel and pen at
//! their times in one call.

use super::{blocking, target::bitmap_to_screen, Native};
use crate::{
    focus::{Front, Fronted, Purpose},
    input::{mouse, timeline as native},
    uia::snapshot::UiaSnapshot,
};
use cua_driver_core::{
    fork::{
        timeline::{Event, Report},
        tools::{self, TimelineCall},
    },
    observations::session_store,
    os::{Refusal, RefusalCode},
    wire::Wire,
};

pub(crate) fn register(wire: &mut Wire, os: Native) {
    tools::input_timeline(wire, move |call| {
        let os = os.clone();
        async move { play(&os, call).await }
    });
}

async fn play(os: &Native, call: TimelineCall) -> Result<Report, Refusal> {
    let TimelineCall {
        pid,
        window,
        call,
        request,
    } = call;
    let own = session_store::<UiaSnapshot>(&call);
    let snapshots = own.as_ref().unwrap_or(&os.state.snapshots);
    let scale = snapshots.screenshot_scale(pid as i32, Some(window), &call)?;
    let program = request.into_program(scale);
    let program = program.map_err(|what| Refusal::new(RefusalCode::InvalidArguments, what))?;
    blocking(move || {
        let owner = crate::win32::window_owner_pid(window);
        if owner != Some(pid) {
            return Err(super::observe::not_of(pid, window, owner));
        }
        native::check_keys(&program)?;
        let points: Vec<_> = program
            .iter()
            .filter_map(|timed| match timed.event {
                Event::Move { x, y }
                | Event::PenDown { x, y, .. }
                | Event::PenMove { x, y, .. }
                | Event::PenUp { x, y, .. } => Some(bitmap_to_screen(window, x, y)),
                _ => None,
            })
            .collect();
        mouse::refuse_outside(window, &points)?;
        let purpose = Purpose::Pointer;
        let front = Fronted::acquire(Front { window, purpose })?;
        native::run(&front, &program, bitmap_to_screen)
    })
    .await?
}
