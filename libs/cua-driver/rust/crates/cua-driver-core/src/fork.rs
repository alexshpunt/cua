// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Cua AI, Inc.

//! What this fork adds to the shared tools. `docs/fork` has the list of the
//! changes. Upstream files call this module, so a merge meets few lines.

use serde_json::{json, Map, Value};

/// Arguments of the fork for a tool of upstream.
pub(crate) fn extend_schema(tool: &str, properties: &mut Map<String, Value>) {
    let extra = match tool {
        "click" | "scroll" => json!({"uia_only": {
            "type": "boolean",
            "description": "Windows, in the background: use only the accessibility of the \
                element. If it has no way to do this, refuse with background_unavailable before \
                any message goes to the window. Default false."
        }}),
        "get_window_state" => json!({"minimized_capture": {
            "type": "string",
            "enum": ["refuse", "peek"],
            "description": "Windows: how to read the picture of a minimized window. \"peek\" \
                shows the window transparent and behind all others for the picture, and then \
                minimizes it again. Default \"refuse\"."
        }}),
        _ => return,
    };
    if let Value::Object(extra) = extra {
        properties.extend(extra);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_argument_of_the_fork_is_accepted_only_by_its_tool() {
        let accepts = |tool: &str, name: &str| {
            let mut properties = Map::new();
            extend_schema(tool, &mut properties);
            properties.contains_key(name)
        };
        assert!(accepts("click", "uia_only"));
        assert!(accepts("scroll", "uia_only"));
        assert!(accepts("get_window_state", "minimized_capture"));
        assert!(!accepts("type_text", "uia_only"));
    }
}
