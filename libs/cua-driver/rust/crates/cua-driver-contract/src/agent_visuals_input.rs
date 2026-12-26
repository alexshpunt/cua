// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Aleksandr Shpuntenko

//! Typed presentation requests. Presentation never grants capture or input authority.
use crate::{ToolInput, VisualPreset, VisualQuality};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::Value;

const MAX_GENERATION: u64 = (1u64 << 53) - 1;
pub const MAX_ACTIVITY_PREVIEW_DATA: usize = 48 * 1024;

/// Metadata for the calling transport's desktop activity. No input is sent by this tool.
#[derive(Clone, Serialize, Deserialize, JsonSchema, uniffi::Enum)]
#[serde(tag = "operation", rename_all = "snake_case", deny_unknown_fields)]
pub enum DesktopActivityInput {
    Configure {
        label: String,
        panel: bool,
        outline: bool,
        point: bool,
    },
    Begin {
        intent: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        generation: Option<u64>,
    },
    StatusUpdate {
        generation: u64,
        sequence: u64,
        name: String,
        pi_pid: u32,
        #[serde(skip_serializing_if = "Option::is_none")]
        intent: Option<String>,
        #[serde(skip_serializing_if = "Option::is_none")]
        window: Option<DesktopActivityWindow>,
        #[serde(skip_serializing_if = "Option::is_none")]
        window_caption: Option<DesktopActivityWindowCaption>,
        #[serde(skip_serializing_if = "Option::is_none")]
        last_action: Option<DesktopActivityLastAction>,
    },
    ClearStatus {
        generation: u64,
        sequence: u64,
    },
    PreviewUpdate {
        generation: u64,
        sequence: u64,
        preview: Option<DesktopActivityPreview>,
    },
    End {
        outcome: DesktopActivityOutcome,
    },
    ActionStart {
        id: u64,
        kind: DesktopActivityKind,
        location: DesktopActivityLocation,
        #[serde(skip_serializing_if = "Option::is_none")]
        window: Option<DesktopActivityWindow>,
        #[serde(skip_serializing_if = "Option::is_none")]
        delivery: Option<DesktopActivityDelivery>,
    },
    ActionEnd {
        id: u64,
        outcome: DesktopActivityOutcome,
    },
    /// Show where the agent acts or looks, before the call is dispatched.
    MarkStart {
        generation: u64,
        id: u64,
        mark: DesktopActivityMark,
    },
    /// Close a mark with its result. A refused or unknown call keeps the mark on screen.
    MarkEnd {
        generation: u64,
        id: u64,
        result: DesktopActivityMarkResult,
        /// Replaces the label, for a refusal reason or a wait result.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        final_label: Option<String>,
    },
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize, JsonSchema, uniffi::Enum)]
#[serde(rename_all = "snake_case")]
pub enum DesktopActivityMarkKind {
    Act,
    Look,
    Wait,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize, JsonSchema, uniffi::Enum)]
#[serde(rename_all = "snake_case")]
pub enum DesktopActivityMarkResult {
    Done,
    Seen,
    Verified,
    NotMet,
    Refused,
    Unknown,
    Stopped,
}

/// Physical screen pixels. Presentation only, never input authority.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize, JsonSchema, uniffi::Record)]
#[serde(deny_unknown_fields)]
pub struct DesktopActivityRect {
    pub x: i32,
    pub y: i32,
    pub width: u32,
    pub height: u32,
}

/// A physical screen pixel. Presentation only, never input authority.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize, JsonSchema, uniffi::Record)]
#[serde(deny_unknown_fields)]
pub struct DesktopActivityPoint {
    pub x: i32,
    pub y: i32,
}

/// One visible step of an agent. Kept in memory only, never in a snapshot or a log.
#[derive(Clone, Serialize, Deserialize, JsonSchema, uniffi::Record)]
#[serde(deny_unknown_fields)]
pub struct DesktopActivityMark {
    pub kind: DesktopActivityMarkKind,
    /// What the agent does, such as `Click "Save"`. No typed secrets.
    pub label: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub window: Option<DesktopActivityWindow>,
    /// Short public name of the window, such as its application.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub window_name: Option<String>,
    /// Window bounds of the observation that the element rectangle comes from.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub window_rect: Option<DesktopActivityRect>,
    /// Element the step concerns.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rect: Option<DesktopActivityRect>,
    /// Point of a step by coordinates.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub point: Option<DesktopActivityPoint>,
    /// Bounds of the display that the agent reads.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub display: Option<DesktopActivityRect>,
    /// Show a short ring at the target.
    #[serde(default)]
    pub ripple: bool,
    /// `rect` and `point` are physical pixels from the top-left of the web page
    /// area of a browser window, which the driver locates itself.
    #[serde(default)]
    pub viewport: bool,
}

pub const MAX_ACTIVITY_MARK_LABEL: usize = 200;
const MAX_MARK_COORDINATE: u32 = 1_000_000;

impl DesktopActivityMark {
    pub fn validate(&self) -> Result<(), &'static str> {
        if !activity_label_is_valid(&self.label, MAX_ACTIVITY_MARK_LABEL)
            || self
                .window_name
                .as_deref()
                .is_some_and(|name| !activity_label_is_valid(name, 64))
        {
            return Err("invalid_activity_label");
        }
        if self.window.as_ref().is_some_and(|window| {
            !(1..=MAX_GENERATION).contains(&window.window_id)
                || window.pid == 0
                || window.identity.len() > 128
        }) {
            return Err("invalid_activity_window");
        }
        let near = |x: i32, y: i32| {
            x.unsigned_abs() <= MAX_MARK_COORDINATE && y.unsigned_abs() <= MAX_MARK_COORDINATE
        };
        if [self.window_rect, self.rect, self.display]
            .into_iter()
            .flatten()
            .any(|r| {
                !near(r.x, r.y)
                    || !(1..=MAX_MARK_COORDINATE).contains(&r.width)
                    || !(1..=MAX_MARK_COORDINATE).contains(&r.height)
            })
            || self.point.is_some_and(|point| !near(point.x, point.y))
            // Page positions mean nothing without the browser window they measure from.
            || (self.viewport && self.window.is_none())
        {
            return Err("invalid_activity_geometry");
        }
        Ok(())
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize, JsonSchema, uniffi::Enum)]
#[serde(rename_all = "snake_case")]
pub enum DesktopActivityKind {
    Read,
    Wait,
    Click,
    Drag,
    Scroll,
    MovePointer,
    Type,
    Key,
    Open,
    Manage,
    Browser,
    Clipboard,
    Files,
    Record,
    Other,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize, JsonSchema, uniffi::Enum)]
#[serde(rename_all = "snake_case")]
pub enum DesktopActivityLocation {
    Desktop,
    Browser,
    SeparateDesktop,
}

/// Shared delivery is measured natively and cannot be published by the adapter.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize, JsonSchema, uniffi::Enum)]
#[serde(rename_all = "snake_case")]
pub enum DesktopActivityDelivery {
    None,
    Direct,
    Unknown,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize, JsonSchema, uniffi::Enum)]
#[serde(rename_all = "snake_case")]
pub enum DesktopActivityOutcome {
    Completed,
    Refused,
    Interrupted,
    Unknown,
}

#[derive(Clone, Debug, Serialize, Deserialize, JsonSchema, uniffi::Record)]
#[serde(deny_unknown_fields)]
pub struct DesktopActivityWindow {
    pub window_id: u64,
    pub pid: u32,
    pub identity: String,
}

/// A bounded base64 JPEG of a previously returned window image. Never capture authority.
#[derive(Clone, Serialize, Deserialize, JsonSchema, uniffi::Record)]
#[serde(deny_unknown_fields)]
pub struct DesktopActivityPreview {
    pub target: DesktopActivityWindow,
    pub data: String,
}

impl DesktopActivityPreview {
    pub fn validate(&self) -> Result<(), &'static str> {
        if !(1..=MAX_GENERATION).contains(&self.target.window_id)
            || self.target.pid == 0
            || self.target.identity.len() > 128
        {
            return Err("invalid_activity_window");
        }
        let data = self.data.as_bytes();
        if data.is_empty()
            || data.len() > MAX_ACTIVITY_PREVIEW_DATA
            || data.len() % 4 != 0
            || !data
                .iter()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'+' | b'/' | b'='))
        {
            return Err("invalid_activity_preview");
        }
        Ok(())
    }
}

/// Caption already observed for an exact native window. Never a source of position or authority.
#[derive(Clone, Serialize, Deserialize, JsonSchema, uniffi::Record)]
#[serde(deny_unknown_fields)]
pub struct DesktopActivityWindowCaption {
    pub target: DesktopActivityWindow,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub app: Option<String>,
}

impl DesktopActivityWindowCaption {
    pub fn validate(&self) -> Result<(), &'static str> {
        if !(1..=MAX_GENERATION).contains(&self.target.window_id)
            || self.target.pid == 0
            || self.target.identity.len() > 128
        {
            return Err("invalid_activity_window");
        }
        if self
            .title
            .as_deref()
            .is_some_and(|title| !activity_label_is_valid(title, 120))
            || self
                .app
                .as_deref()
                .is_some_and(|app| !activity_label_is_valid(app, 64))
        {
            return Err("invalid_activity_caption");
        }
        Ok(())
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize, JsonSchema, uniffi::Enum)]
#[serde(rename_all = "snake_case")]
pub enum DesktopActivityReceipt {
    Delivered,
    Refused,
    Unknown,
    Verified,
    Observed,
    Listed,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize, JsonSchema, uniffi::Record)]
#[serde(deny_unknown_fields)]
pub struct DesktopActivityLastAction {
    pub kind: DesktopActivityKind,
    pub receipt: DesktopActivityReceipt,
}

/// Check that an activity label is nonblank, bounded, and safe to display as one line.
pub fn activity_label_is_valid(value: &str, limit: usize) -> bool {
    !value.trim().is_empty()
        && value.chars().count() <= limit
        && value.chars().all(|c| {
            !c.is_control() && !matches!(c, '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
        })
}

impl DesktopActivityInput {
    /// Validate fields without consulting platform state or establishing window identity.
    pub fn validate_fields(&self) -> Result<(), &'static str> {
        match self {
            Self::Configure { label, .. } if !activity_label_is_valid(label, 48) => {
                Err("invalid_activity_label")
            }
            Self::Begin {
                generation: Some(generation),
                ..
            }
            | Self::StatusUpdate { generation, .. }
            | Self::ClearStatus { generation, .. }
            | Self::PreviewUpdate { generation, .. }
                if !(1..=MAX_GENERATION).contains(generation) =>
            {
                Err("invalid_activity_generation")
            }
            Self::StatusUpdate { sequence, .. }
            | Self::ClearStatus { sequence, .. }
            | Self::PreviewUpdate { sequence, .. }
                if !(1..=MAX_GENERATION).contains(sequence) =>
            {
                Err("invalid_activity_sequence")
            }
            Self::StatusUpdate { name, pi_pid, .. }
                if !activity_label_is_valid(name, 48) || *pi_pid == 0 =>
            {
                Err("invalid_activity_identity")
            }
            Self::Begin { intent, .. }
            | Self::StatusUpdate {
                intent: Some(intent),
                ..
            } if !activity_label_is_valid(intent, 120) => Err("invalid_activity_intent"),
            Self::End { outcome }
                if !matches!(
                    outcome,
                    DesktopActivityOutcome::Completed | DesktopActivityOutcome::Interrupted
                ) =>
            {
                Err("invalid_activity_outcome")
            }
            Self::ActionStart { id, .. } | Self::ActionEnd { id, .. }
                if !(1..=MAX_GENERATION).contains(id) =>
            {
                Err("invalid_activity_action")
            }
            Self::ActionStart {
                location,
                window: Some(_),
                ..
            } if *location != DesktopActivityLocation::Desktop => Err("invalid_activity_window"),
            Self::ActionStart {
                window: Some(window),
                ..
            }
            | Self::StatusUpdate {
                window: Some(window),
                ..
            } if !(1..=MAX_GENERATION).contains(&window.window_id)
                || window.pid == 0
                || window.identity.len() > 128 =>
            {
                Err("invalid_activity_window")
            }
            Self::PreviewUpdate {
                preview: Some(preview),
                ..
            } => preview.validate(),
            Self::MarkStart { generation, id, .. } | Self::MarkEnd { generation, id, .. }
                if !(1..=MAX_GENERATION).contains(generation)
                    || !(1..=MAX_GENERATION).contains(id) =>
            {
                Err("invalid_activity_action")
            }
            Self::MarkStart { mark, .. } => mark.validate(),
            Self::MarkEnd {
                final_label: Some(label),
                ..
            } if !activity_label_is_valid(label, MAX_ACTIVITY_MARK_LABEL) => {
                Err("invalid_activity_label")
            }
            Self::StatusUpdate {
                window_caption,
                last_action,
                ..
            } => {
                if let Some(caption) = window_caption {
                    caption.validate()?;
                }
                if last_action.as_ref().is_some_and(|action| {
                    action.receipt == DesktopActivityReceipt::Verified
                        && action.kind != DesktopActivityKind::Wait
                }) {
                    return Err("invalid_activity_receipt");
                }
                Ok(())
            }
            _ => Ok(()),
        }
    }
}

impl ToolInput for DesktopActivityInput {
    const TOOL_NAME: &'static str = "agent_desktop_activity";

    fn input_schema() -> Value {
        visual_schema(Self::TOOL_NAME)
    }

    fn validate(&self) -> Result<(), String> {
        self.validate_fields().map_err(str::to_owned)
    }
}

/// An omitted setting keeps its current value, rather than resetting the session.
#[derive(Clone, Default, Serialize, Deserialize, JsonSchema, uniffi::Record)]
#[serde(deny_unknown_fields)]
pub struct SetAgentVisualsInput {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub preset: Option<VisualPreset>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub observations: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub previews: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pointer: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scroll_drag: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub keyboard: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub opacity: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub quality: Option<VisualQuality>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reduced_motion: Option<bool>,
}
impl ToolInput for SetAgentVisualsInput {
    const TOOL_NAME: &'static str = "set_agent_visuals";
    fn input_schema() -> Value {
        visual_schema(Self::TOOL_NAME)
    }
    fn validate(&self) -> Result<(), String> {
        if self
            .opacity
            .is_some_and(|v| !v.is_finite() || !(0.0..=1.0).contains(&v))
        {
            return Err("invalid_visual_opacity".into());
        }
        Ok(())
    }
}

#[derive(Clone, Copy, Serialize, Deserialize, JsonSchema, uniffi::Enum, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum AgentActivityKind {
    Overview,
    Detail,
    Inspect,
    Verify,
    Action,
    Clear,
}
#[derive(Clone, Copy, Serialize, Deserialize, JsonSchema, uniffi::Enum, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum AgentActivityOutcome {
    Delivered,
    Refused,
    Unknown,
    Verified,
}
#[derive(Clone, Copy, Serialize, Deserialize, JsonSchema, uniffi::Enum)]
pub enum AgentActivityImageMime {
    #[serde(rename = "image/png")]
    Png,
    #[serde(rename = "image/jpeg")]
    Jpeg,
}
#[derive(Clone, Copy, Serialize, Deserialize, JsonSchema, uniffi::Record)]
#[serde(deny_unknown_fields)]
pub struct AgentActivityRect {
    pub x: i32,
    pub y: i32,
    pub width: u32,
    pub height: u32,
}
impl AgentActivityRect {
    fn valid(self) -> bool {
        self.x.unsigned_abs() <= 2_000_000
            && self.y.unsigned_abs() <= 2_000_000
            && (1..=32768).contains(&self.width)
            && (1..=32768).contains(&self.height)
    }
    fn contains(self, other: Self) -> bool {
        self.valid()
            && other.valid()
            && other.x >= self.x
            && other.y >= self.y
            && i64::from(other.x) + i64::from(other.width)
                <= i64::from(self.x) + i64::from(self.width)
            && i64::from(other.y) + i64::from(other.height)
                <= i64::from(self.y) + i64::from(self.height)
    }
}
#[derive(Clone, Copy, Serialize, Deserialize, JsonSchema, uniffi::Record)]
#[serde(deny_unknown_fields)]
pub struct AgentActivityPoint {
    pub x: i32,
    pub y: i32,
}
/// The variants prevent mixing a display source with window ownership evidence.
#[derive(Clone, Serialize, Deserialize, JsonSchema, uniffi::Enum)]
#[serde(untagged, deny_unknown_fields)]
pub enum AgentActivitySource {
    Window {
        window_id: u64,
        pid: u32,
        identity: String,
        bounds: AgentActivityRect,
    },
    Display {
        display: String,
        bounds: AgentActivityRect,
    },
}
impl AgentActivitySource {
    fn bounds(&self) -> AgentActivityRect {
        match self {
            Self::Window { bounds, .. } | Self::Display { bounds, .. } => *bounds,
        }
    }
    fn valid(&self) -> bool {
        if !self.bounds().valid() {
            return false;
        }
        match self {
            Self::Window {
                window_id,
                pid,
                identity,
                ..
            } => {
                if *window_id == 0
                    || *window_id > MAX_GENERATION
                    || *pid == 0
                    || identity.len() > 128
                {
                    return false;
                }
                let parts: Vec<_> = identity.split(':').collect();
                if parts.len() != 3 || parts[1] != pid.to_string() || parts[2].starts_with('0') {
                    return false;
                }
                let Some(property) = parts[0].strip_prefix("PiComputerUse.") else {
                    return false;
                };
                property.len() == 32
                    && property.bytes().all(|c| c.is_ascii_hexdigit())
                    && parts[2].parse::<u64>().is_ok_and(|v| v > 0)
            }
            Self::Display { display, .. } => {
                !display.is_empty()
                    && display.len() <= 256
                    && !display.chars().any(char::is_control)
            }
        }
    }
}
/// No Debug implementation: image bytes must not enter diagnostics.
#[derive(Clone, Serialize, Deserialize, JsonSchema, uniffi::Record)]
#[serde(deny_unknown_fields)]
pub struct AgentActivityImage {
    pub data: String,
    pub mime_type: AgentActivityImageMime,
}
/// One bounded publication of already-returned pixels; this request captures nothing.
#[derive(Clone, Serialize, Deserialize, JsonSchema, uniffi::Record)]
#[serde(deny_unknown_fields)]
pub struct PresentAgentActivityInput {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session: Option<String>,
    pub generation: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub desktop_generation: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub desktop_sequence: Option<u64>,
    pub kind: AgentActivityKind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source: Option<AgentActivitySource>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub region: Option<AgentActivityRect>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub point: Option<AgentActivityPoint>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub image: Option<AgentActivityImage>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub action: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub outcome: Option<AgentActivityOutcome>,
    /// Text an action types, shown to the human beside the action. Only actions carry it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub typed_text: Option<String>,
}
impl ToolInput for PresentAgentActivityInput {
    const TOOL_NAME: &'static str = "present_agent_activity";
    fn input_schema() -> Value {
        visual_schema(Self::TOOL_NAME)
    }
    fn validate(&self) -> Result<(), String> {
        if !(1..=MAX_GENERATION).contains(&self.generation)
            || match (self.desktop_generation, self.desktop_sequence) {
                (None, None) => false,
                (Some(generation), Some(sequence)) => {
                    !(1..=MAX_GENERATION).contains(&generation)
                        || !(1..=MAX_GENERATION).contains(&sequence)
                }
                _ => true,
            }
        {
            return Err("invalid_generation".into());
        }
        if self.kind == AgentActivityKind::Clear {
            return if self.source.is_none()
                && self.image.is_none()
                && self.region.is_none()
                && self.point.is_none()
            {
                Ok(())
            } else {
                Err("invalid_clear".into())
            };
        }
        let source = self.source.as_ref().ok_or("source_required")?;
        if !source.valid() {
            return Err("invalid_source".into());
        }
        let bounds = source.bounds();
        if self.region.is_some_and(|r| !bounds.contains(r)) {
            return Err("region_outside_source".into());
        }
        if self.point.is_some_and(|p| {
            !bounds.contains(AgentActivityRect {
                x: p.x,
                y: p.y,
                width: 1,
                height: 1,
            })
        }) {
            return Err("point_outside_source".into());
        }
        if let Some(image) = &self.image {
            if image.data.is_empty() || image.data.len() > 12 * 1024 * 1024 {
                return Err("invalid_preview".into());
            }
            if self.kind == AgentActivityKind::Action
                || matches!(
                    self.outcome,
                    Some(AgentActivityOutcome::Refused | AgentActivityOutcome::Unknown)
                )
            {
                return Err("preview_without_observation".into());
            }
        }
        if self.action.as_ref().is_some_and(|s| {
            s.len() > 64 || !s.bytes().all(|c| c.is_ascii_lowercase() || c == b'_')
        }) {
            return Err("invalid_action".into());
        }
        if let Some(text) = &self.typed_text {
            if !valid_activity_text(text) {
                return Err("invalid_typed_text".into());
            }
            if self.kind != AgentActivityKind::Action {
                return Err("text_without_action".into());
            }
        }
        Ok(())
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn observed_window() -> Value {
        json!({"generation":2,"kind":"overview","source":{
            "window_id":73,"pid":42,"identity":"PiComputerUse.00000000000000000000000000000001:42:1",
            "bounds":{"x":-20,"y":10,"width":80,"height":40}},
            "region":{"x":-10,"y":12,"width":10,"height":8},
            "point":{"x":-9,"y":13},"image":{"data":"YWJj","mime_type":"image/jpeg"},
            "action":"observe","outcome":"verified"})
    }
    #[test]
    fn typed_window_publication_round_trips_the_existing_wire_shape() {
        let value = observed_window();
        let input: PresentAgentActivityInput = serde_json::from_value(value.clone()).unwrap();
        assert!(input.validate().is_ok());
        assert_eq!(serde_json::to_value(input).unwrap(), value);
    }
    #[test]
    fn invalid_geometry_and_window_ownership_are_not_admitted() {
        for identity in [
            "PiComputerUse.00000000000000000000000000000001:41:1",
            "PiComputerUse.00000000000000000000000000000001:42:01",
            "PiComputerUse.invalid:42:1",
        ] {
            let mut value = observed_window();
            value["source"]["identity"] = json!(identity);
            assert!(serde_json::from_value::<PresentAgentActivityInput>(value)
                .unwrap()
                .validate()
                .is_err());
        }
        for (field, value) in [
            ("generation", json!(0)),
            ("generation", json!(9007199254740992u64)),
            ("region", json!({"x":60,"y":10,"width":1,"height":1})),
            ("point", json!({"x":60,"y":10})),
            ("action", json!("unsafe action")),
            ("outcome", json!("unknown")),
        ] {
            let mut input = observed_window();
            input[field] = value;
            assert!(serde_json::from_value::<PresentAgentActivityInput>(input)
                .unwrap()
                .validate()
                .is_err());
        }
    }
    #[test]
    fn partial_configuration_rejects_nonfinite_and_out_of_range_opacity() {
        for opacity in [f64::NAN, f64::INFINITY, -0.1, 1.1] {
            assert!(SetAgentVisualsInput {
                opacity: Some(opacity),
                ..Default::default()
            }
            .validate()
            .is_err());
        }
        for opacity in [0.0, 0.5, 1.0] {
            assert!(SetAgentVisualsInput {
                opacity: Some(opacity),
                ..Default::default()
            }
            .validate()
            .is_ok());
        }
    }
}

/// 1..=200 characters without control characters, so one line on the card shows it as typed.
pub fn valid_activity_text(text: &str) -> bool {
    let count = text.chars().count();
    (1..=200).contains(&count) && !text.chars().any(char::is_control)
}

fn visual_schema(name: &str) -> Value {
    super::agent_visuals::contracts()
        .into_iter()
        .find(|tool| tool.name == name)
        .expect("visual tool has a canonical contract")
        .input_schema
}
