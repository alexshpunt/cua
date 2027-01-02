// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Cua AI, Inc.

//! What this fork adds to the Windows driver. `docs/fork` has the list of the
//! changes. Upstream files call this module, so a merge meets few lines.

use cua_driver_core::{command::Call, os::Refusal};

/// A call with `uia_only` ends here, after the accessibility of the element
/// did nothing and before a message goes to the window.
pub(crate) fn refuse_messages(call: &Call) -> Result<(), Refusal> {
    if call.uia_only {
        return Err(Refusal::background(
            "the element has no accessibility action for this, and uia_only permits no other way",
        ));
    }
    Ok(())
}
