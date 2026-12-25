//! Typed views of the opencode server objects this client reads.
//!
//! Schema verified against opencode server 2.4.4 (`GET /api/info`,
//! `GET /api/session`, `GET /api/session/{id}/message`, `GET /api/event`).
//! Parsing is deliberately tolerant: fields the UI does not show are dropped,
//! and unknown fields never fail a parse (`deny_unknown_fields` is used
//! nowhere) so a server upgrade cannot brick the client.

use serde::{Deserialize, Serialize};

/// `GET /api/info` — server identity and reachability.
#[derive(Debug, Clone, Deserialize)]
pub struct ServerInfo {
    #[serde(default)]
    pub version: String,
    #[serde(default)]
    pub hostname: Option<String>,
    #[serde(default)]
    pub pid: Option<u32>,
}

/// Model reference attached to sessions and assistant messages.
#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct ModelRef {
    pub id: String,
    #[serde(rename = "providerID", default)]
    pub provider_id: String,
    #[serde(default)]
    pub variant: Option<String>,
}

impl std::fmt::Display for ModelRef {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        if self.provider_id.is_empty() {
            write!(f, "{}", self.id)
        } else {
            write!(f, "{}/{}", self.provider_id, self.id)
        }
    }
}

/// `time` object of a session. Milliseconds since the epoch; all optional —
/// an older server may omit some.
#[derive(Debug, Clone, Default, Deserialize)]
pub struct SessionTime {
    #[serde(default)]
    pub created: Option<u64>,
    #[serde(default)]
    pub updated: Option<u64>,
    /// Timestamp of the last transition into the busy state; kept after the
    /// turn ends (use `is_busy()` for the current state).
    #[serde(default)]
    pub busy: Option<u64>,
    /// Timestamp of the last transition into the idle state.
    #[serde(default)]
    pub idle: Option<u64>,
    #[serde(default)]
    pub viewed: Option<u64>,
}

impl SessionTime {
    /// The most recent activity timestamp available for this session.
    pub fn last_activity(&self) -> Option<u64> {
        self.updated
            .or(self.idle)
            .or(self.busy)
            .or(self.created)
    }

    /// Whether the session is currently processing.
    ///
    /// The server does not clear `busy` when a turn ends: `busy` and `idle`
    /// are the timestamps of the last busy/idle transitions. A session is
    /// busy only while its busy marker is newer than its idle marker —
    /// testing `busy.is_some()` alone would mark every session that was ever
    /// busy as working forever.
    pub fn is_busy(&self) -> bool {
        match (self.busy, self.idle) {
            (Some(busy), Some(idle)) => busy > idle,
            (Some(_), None) => true,
            _ => false,
        }
    }
}

/// One entry of `GET /api/session` (`{data: [Session]}`).
#[derive(Debug, Clone, Deserialize)]
pub struct Session {
    pub id: String,
    /// Project owning the session (`Session.Info.projectID`) — used to look
    /// up the saved-permission rules of the session's project.
    #[serde(rename = "projectID", default)]
    pub project_id: Option<String>,
    #[serde(default)]
    pub title: Option<String>,
    #[serde(default)]
    pub agent: Option<String>,
    #[serde(default)]
    pub model: Option<ModelRef>,
    /// Server-reported session state, e.g. busy/idle style outcomes.
    #[serde(default)]
    pub outcome: Option<String>,
    #[serde(default)]
    pub time: Option<SessionTime>,
    /// `location.directory` — the working directory on the server machine.
    #[serde(default, rename = "location")]
    pub location: Option<SessionLocation>,
}

#[derive(Debug, Clone, Deserialize)]
pub struct SessionLocation {
    #[serde(default)]
    pub directory: Option<String>,
}

impl Session {
    pub fn directory(&self) -> Option<&str> {
        self.location.as_ref().and_then(|l| l.directory.as_deref())
    }

    /// A title that is never empty: the directory, else the id prefix.
    pub fn display_title(&self) -> String {
        match self.title.as_deref() {
            Some(t) if !t.trim().is_empty() => t.trim().to_string(),
            _ => self
                .directory()
                .map(|d| d.trim_end_matches('/').rsplit('/').next().unwrap_or(d).to_string())
                .unwrap_or_else(|| self.id.chars().take(12).collect()),
        }
    }
}

/// `time` object of a message.
#[derive(Debug, Clone, Default, Deserialize)]
pub struct MessageTime {
    #[serde(default)]
    pub created: Option<u64>,
    #[serde(default, rename = "firstToken")]
    pub first_token: Option<u64>,
    #[serde(default)]
    pub streamed: Option<u64>,
}

/// `tokens` object of an assistant message (server schema `TokenUsage.Info`;
/// only the generated counts matter for the render speed).
#[derive(Debug, Clone, Default, Deserialize)]
pub struct MessageTokens {
    #[serde(default)]
    pub output: Option<u64>,
    #[serde(default)]
    pub reasoning: Option<u64>,
}

/// One entry of `GET /api/session/{id}/message` (`{data: [Message]}`).
///
/// User messages carry their text at the top level; assistant messages carry
/// `content` parts. Parts are kept as raw JSON here — the feed state machine
/// (`feed.rs`) maps them to view parts, so a new server part type degrades to
/// a visible placeholder instead of a parse failure.
#[derive(Debug, Clone, Deserialize)]
pub struct Message {
    pub id: String,
    /// `"user"` or `"assistant"`.
    #[serde(rename = "type", default)]
    pub kind: String,
    #[serde(default)]
    pub text: Option<String>,
    /// `compaction` messages only: the generated context summary. It lives
    /// in this field — the message's `content` is empty.
    #[serde(default)]
    pub summary: Option<String>,
    #[serde(default)]
    pub time: Option<MessageTime>,
    #[serde(default)]
    pub agent: Option<String>,
    #[serde(default)]
    pub model: Option<ModelRef>,
    /// `previous` of the switch-marker messages: a bare agent name on
    /// `agent-switched`, a model object on `model-switched`. Raw — each
    /// consumer reads the shape it expects.
    #[serde(default)]
    pub previous: Option<serde_json::Value>,
    #[serde(default)]
    pub content: Vec<serde_json::Value>,
    /// Token usage — assistant messages only, and only once the message has
    /// settled (live-streamed messages report `null` until then).
    #[serde(default)]
    pub tokens: Option<MessageTokens>,
}

impl Message {
    pub fn is_user(&self) -> bool {
        self.kind == "user"
    }
}

/// One frame of the `GET /api/event` SSE stream, parsed from its `data:`
/// payload: `{id, created, type, location, data, durable}`.
#[derive(Debug, Clone, Deserialize)]
pub struct EventEnvelope {
    #[serde(default)]
    pub id: String,
    #[serde(default)]
    pub created: Option<u64>,
    /// Event type discriminator, e.g. `session.text.delta`.
    #[serde(rename = "type")]
    pub kind: String,
    #[serde(default)]
    pub data: serde_json::Value,
}

impl EventEnvelope {
    /// `data.sessionID` — the session an event belongs to (None for
    /// server-level events such as `server.connected`).
    pub fn session_id(&self) -> Option<&str> {
        self.data.get("sessionID").and_then(|v| v.as_str())
    }

    /// `data.assistantMessageID` — the assistant message an event belongs to.
    pub fn assistant_message_id(&self) -> Option<&str> {
        self.data.get("assistantMessageID").and_then(|v| v.as_str())
    }

    /// `data.delta` — streamed text chunk (text/reasoning deltas).
    pub fn delta(&self) -> Option<&str> {
        self.data.get("delta").and_then(|v| v.as_str())
    }

    /// `data.text` — final text of a completed stream (`*.ended` events).
    pub fn final_text(&self) -> Option<&str> {
        self.data.get("text").and_then(|v| v.as_str())
    }

    /// `data.ordinal` — which stream within the message (text/reasoning use
    /// ordinals; tools are keyed by `data.id` instead).
    pub fn ordinal(&self) -> Option<u32> {
        self.data.get("ordinal").and_then(|v| v.as_u64()).map(|v| v as u32)
    }

    /// `data.id` — tool call id for `session.tool.*` events.
    pub fn call_id(&self) -> Option<&str> {
        self.data.get("id").and_then(|v| v.as_str())
    }
}

/// Parse a `{data: T}` (or `{location, data}`) response envelope. A bare
/// value is returned unchanged so the helper also works on unenveloped
/// endpoints.
pub fn unwrap_data(mut v: serde_json::Value) -> serde_json::Value {
    if let Some(map) = v.as_object_mut() {
        if let Some(data) = map.remove("data") {
            return data;
        }
    }
    v
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_session_from_live_schema() {
        let v = serde_json::json!({
            "id": "ses_abc",
            "projectID": "prj",
            "agent": "build",
            "model": {"id": "m1", "providerID": "radiance", "variant": "default"},
            "outcome": "failed",
            "time": {"created": 1, "updated": 2, "busy": 3, "idle": 4, "viewed": 5},
            "title": "my session",
            "location": {"directory": "/home/user/project"}
        });
        let s: Session = serde_json::from_value(v).unwrap();
        assert_eq!(s.id, "ses_abc");
        assert_eq!(s.display_title(), "my session");
        assert_eq!(s.directory(), Some("/home/user/project"));
        assert_eq!(s.model.as_ref().unwrap().to_string(), "radiance/m1");
        assert_eq!(s.time.unwrap().last_activity(), Some(2));
    }

    #[test]
    fn busy_requires_a_newer_busy_than_idle_marker() {
        // Busy marker older than the idle marker: the turn has ended.
        let t = SessionTime { busy: Some(3), idle: Some(4), ..Default::default() };
        assert!(!t.is_busy());
        // Idle marker newer: idle.
        let t = SessionTime { busy: Some(3), idle: Some(2), ..Default::default() };
        assert!(t.is_busy());
        // Busy marker without any idle marker: still processing.
        let t = SessionTime { busy: Some(3), ..Default::default() };
        assert!(t.is_busy());
        // Never busy: idle.
        let t = SessionTime::default();
        assert!(!t.is_busy());
        let t = SessionTime { idle: Some(4), ..Default::default() };
        assert!(!t.is_busy());
    }

    #[test]
    fn title_falls_back_to_directory_then_id() {
        let v = serde_json::json!({"id": "ses_0123456789abcdef", "location": {"directory": "/a/b/myproj"}});
        let s: Session = serde_json::from_value(v).unwrap();
        assert_eq!(s.display_title(), "myproj");
        let v2 = serde_json::json!({"id": "ses_0123456789abcdef"});
        let s2: Session = serde_json::from_value(v2).unwrap();
        assert_eq!(s2.display_title(), "ses_01234567");
    }

    #[test]
    fn parses_event_envelope() {
        let v = serde_json::json!({
            "id": "evt_1",
            "created": 123,
            "type": "session.text.delta",
            "location": {"directory": "/x"},
            "data": {"sessionID": "ses_1", "assistantMessageID": "msg_1", "ordinal": 0, "delta": "hi"},
            "durable": {"aggregateID": "ses_1", "seq": 1, "version": 1}
        });
        let e: EventEnvelope = serde_json::from_value(v).unwrap();
        assert_eq!(e.kind, "session.text.delta");
        assert_eq!(e.session_id(), Some("ses_1"));
        assert_eq!(e.assistant_message_id(), Some("msg_1"));
        assert_eq!(e.delta(), Some("hi"));
        assert_eq!(e.ordinal(), Some(0));
    }

    #[test]
    fn unwrap_data_handles_both_shapes() {
        assert_eq!(unwrap_data(serde_json::json!({"data": [1, 2]})), serde_json::json!([1, 2]));
        assert_eq!(unwrap_data(serde_json::json!([1, 2])), serde_json::json!([1, 2]));
    }
}