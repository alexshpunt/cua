// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Cua AI, Inc.

//! What this fork adds to the shared tools. `docs/fork` has the list of the
//! changes. Upstream files call this module, so a merge meets few lines.

pub mod human_stop;
pub(crate) mod input_guard;
pub(crate) mod input_lock;
pub mod timeline;
pub mod tools;
mod window_claims;

pub use input_guard::{before_desktop_input, InputGuard, InputGuardFuture};

use crate::{
    accessibility::Node,
    action_record::RequestedDelivery,
    command::Call,
    driver::Command,
    lanes,
    os::{Os, OsCapabilities},
    protocol::ToolResult,
    wire::Wire,
};
use cua_driver_contract::CheckedState;
use serde_json::{json, Map, Value};

/// Whether the host that started this driver asked for a feature of the fork.
pub fn enabled(variable: &str) -> bool {
    std::env::var(variable).is_ok_and(|value| value == "1")
}

/// A refusal before any input. The text has the code too, for a host that
/// reads only the text.
fn refusal(code: &str, message: &str) -> ToolResult {
    ToolResult::error(message).with_structured(json!({
        "status": "refused",
        "effect": "refused",
        "code": code,
        "refusal": { "code": code, "message": message },
    }))
}

/// The tools of the fork that work on each operating system.
pub fn register_tools(wire: &mut Wire) {
    window_claims::register(wire);
}

/// Refuse a call that the person or another agent does not permit.
pub(crate) async fn admit<O: Os>(command: &Command<O>) -> Result<(), ToolResult> {
    let name = command.name.as_str();
    // To end something is not input.
    let ends = matches!(name, "end_session" | "stop_recording" | "release_window");
    if command.read_only || ends {
        return Ok(());
    }
    if human_stop::stopped().is_some() {
        return Err(human_stop::refusal());
    }
    if lanes::is_physical_desktop_action(name) || name == "set_window_state" {
        window_claims::admit(command.window(), command.resolved_pid()).await?;
    }
    Ok(())
}

/// Whether the action can reach the input of another driver process: it takes the
/// foreground, or it has no window of its own.
pub(crate) fn shares_desktop<O: Os>(command: &Command<O>) -> bool {
    command.target.delivery == Some(RequestedDelivery::Foreground)
        || command.target.scope == crate::screen_lock::LockScope::DesktopInput
        || command.window().is_none()
}

/// What a row of the full tree says beside the row of upstream. The full tree
/// gives an index and a token to each row, also to a text that has no action.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct FullRow {
    pub class_name: Option<String>,
    /// Out of view, for example scrolled away.
    pub offscreen: bool,
    pub focused: bool,
    pub expanded: Option<bool>,
    pub checked: Option<CheckedState>,
    /// The selection alone. Upstream puts the state of a check box there too.
    pub selected: Option<bool>,
}

/// Whether a row can be used. In the full tree an index does not say this.
pub(crate) fn is_actionable(node: &Node<'_>) -> bool {
    node.index.is_some() && (node.full.is_none() || !node.actions.is_empty())
}

/// Add what only the full tree knows to a structured row.
pub(crate) fn extend_element(node: &Node<'_>, entry: &mut Value) {
    let Some(full) = node.full else {
        return;
    };
    entry["actionable"] = is_actionable(node).into();
    entry["selected"] = json!(full.selected);
    for (key, value) in [
        ("name", json!(node.name)),
        ("class_name", json!(full.class_name)),
        ("offscreen", json!(full.offscreen.then_some(true))),
        ("focused", json!(full.focused.then_some(true))),
        ("expanded", json!(full.expanded)),
        ("checked", json!(full.checked)),
    ] {
        entry[key] = value;
    }
    if let Value::Object(entry) = entry {
        entry.retain(|_, value| !value.is_null());
    }
}

/// The risk class of a tool of the fork, in the terms of `wire::inventory`. The
/// driver denies each call of a tool that has none.
pub(crate) fn reviewed_class(tool: &str) -> Option<&'static str> {
    match tool {
        "agent_desktop_activity" => Some("r0"),
        "set_window_state" | "claim_window" | "release_window" => Some("r1"),
        _ => is_input(tool).then_some("r1"),
    }
}

/// The tools of the fork that send input to the desktop.
pub(crate) fn is_input(tool: &str) -> bool {
    tool == "input_timeline"
}

/// Whether a hover names an element for the real pointer in place of a point.
pub(crate) fn hovers_element(os: &OsCapabilities, args: &Value, call: &Call) -> bool {
    os.hides_scrolled_rows
        && os.foreground_hover
        && !call.desktop_scope
        && call.delivery.is_foreground()
        && args["element_token"].is_string()
        && args.get("x").is_none()
}

/// Whether the host that started this driver lets `launch_app` start a browser
/// with remote debugging. For a host that gates such launches itself and
/// attaches its own automation.
pub(crate) fn remote_debugging_launch_allowed() -> bool {
    enabled("CUA_DRIVER_ALLOW_DEBUGGING_LAUNCH")
}

/// Arguments of the fork for a tool of upstream.
pub(crate) fn extend_schema(tool: &str, properties: &mut Map<String, Value>) {
    let extra = match tool {
        "click" | "scroll" => json!({"uia_only": {
            "type": "boolean",
            "description": "Windows, in the background: use only the accessibility of the \
                element. If it has no way to do this, refuse with background_unavailable before \
                any message goes to the window. Default false."
        }}),
        "hover" => json!({"element_token": {
            "type": "string",
            "description": "Windows, in the foreground: move the real pointer to the center of \
                this element. Give it in place of x and y."
        }}),
        "get_window_state" => json!({"minimized_capture": {
            "type": "string",
            "enum": ["refuse", "peek"],
            "description": "Windows: how to read the picture of a minimized window. \"peek\" \
                shows the window transparent for the picture, and then minimizes it again. \
                The person sees nothing of it. Default \"refuse\"."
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
    fn a_text_of_the_full_tree_has_a_token_and_is_not_actionable() {
        let full = FullRow {
            class_name: Some("TextBlock".into()),
            offscreen: true,
            ..Default::default()
        };
        let text = Node {
            index: Some(4),
            role: "Text",
            name: Some("Total"),
            label: Some("Total"),
            full: Some(&full),
            ..Default::default()
        };
        assert!(!is_actionable(&text));
        let row = text.element(Some(7)).unwrap();
        assert!(row["element_token"].is_string());
        assert_eq!(row["actionable"], false);
        assert_eq!(row["name"], "Total");
        assert_eq!(row["class_name"], "TextBlock");
        assert_eq!(row["offscreen"], true);
        assert!(row.get("focused").is_none() && row.get("checked").is_none());
    }

    #[test]
    fn the_state_of_a_check_box_is_not_a_selection() {
        let actions = ["toggle".to_owned()];
        let full = FullRow {
            checked: Some(CheckedState::Checked),
            ..Default::default()
        };
        let node = Node {
            index: Some(0),
            role: "CheckBox",
            selected: Some(true),
            actions: &actions,
            full: Some(&full),
            ..Default::default()
        };
        let row = node.element(None).unwrap();
        assert_eq!(row["checked"], true);
        assert_eq!(row["actionable"], true);
        assert!(row.get("selected").is_none());
    }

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
