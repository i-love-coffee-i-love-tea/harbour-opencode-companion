//! The chat feed: turns server events and message history into the view the
//! QML renders, and keeps it live while the agent works.
//!
//! Everything here is pure state logic — no IO — so it is unit-tested against
//! event sequences captured from a real opencode 2.4.4 server.
//!
//! Event vocabulary handled (server 2.4.x, `GET /api/event`):
//! - `session.step.started|first-token|streamed|ended`
//! - `session.text.started|delta|ended`
//! - `session.reasoning.started|delta|ended`
//! - `session.tool.input.started|input.ended|called|progress|success|failed`
//! - `session.idle`, `session.error`
//! - `permission.asked|replied`, `form.created|replied|cancelled` — the
//!   worker refetches the pending lists on these (payloads not parsed here)
//! Unknown event types are counted and reported to the caller for logging —
//! they are never silently dropped.

use std::collections::HashMap;

use serde::Serialize;

use crate::types::{EventEnvelope, Message, MessageTime, MessageTokens};

/// Who wrote a message.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Role {
    User,
    Assistant,
    /// Server system markers from history (`agent-switched`,
    /// `model-switched`, `synthetic`) — rendered as quiet notice lines,
    /// never as chat bubbles.
    System,
}

/// Lifecycle of a tool call, as reported by the server.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum ToolStatus {
    /// Announced, no result yet.
    Pending,
    Running,
    Success,
    Failed,
}

/// A tool call row in the feed: what was called, with what, and how it went.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ToolView {
    pub name: String,
    /// One-line summary of the call input (`command`, file path, …).
    pub input: String,
    pub status: ToolStatus,
    /// First chars of the tool output, when available.
    pub output: Option<String>,
    /// `output` was cut off — QML can fetch the full text from the server
    /// when the row is expanded (see the app's `fetch_part_text`).
    #[serde(default, skip_serializing_if = "is_false")]
    pub output_truncated: bool,
    /// Line diff of an edit-style call (old/new strings present) — the
    /// replacement rendered as removed/added lines instead of raw input.
    pub diff: Option<Vec<DiffLine>>,
}

/// One line of an edit diff. `op` is `" "` (context), `"-"` (removed) or
/// `"+"` (added).
#[derive(Debug, Clone, Serialize)]
pub struct DiffLine {
    pub op: &'static str,
    pub text: String,
}

/// Compact line diff of an edit: the common prefix/suffix stay as context,
/// the replaced middle becomes removals + additions. Capped hard so a huge
/// edit can't bloat the feed: 60 change lines per side, 3 context lines,
/// 160 chars per line. `None` when there is nothing to show.
fn edit_diff(old: &str, new: &str) -> Option<Vec<DiffLine>> {
    const CTX: usize = 3;
    const MAX_CHANGE: usize = 60;
    const LINE_CAP: usize = 160;
    let o: Vec<&str> = old.lines().collect();
    let n: Vec<&str> = new.lines().collect();
    let mut pre = 0;
    while pre < o.len() && pre < n.len() && o[pre] == n[pre] {
        pre += 1;
    }
    let mut suf = 0;
    while suf + pre < o.len() && suf + pre < n.len() && o[o.len() - 1 - suf] == n[n.len() - 1 - suf]
    {
        suf += 1;
    }
    let mid_o = &o[pre..o.len() - suf];
    let mid_n = &n[pre..n.len() - suf];
    if mid_o.is_empty() && mid_n.is_empty() {
        return None;
    }
    let cap = |s: &str| -> String {
        if s.chars().count() <= LINE_CAP {
            s.to_string()
        } else {
            let c: String = s.chars().take(LINE_CAP).collect();
            format!("{c}…")
        }
    };
    let mut out = Vec::new();
    let pstart = pre.saturating_sub(CTX);
    for l in &o[pstart..pre] {
        out.push(DiffLine {
            op: " ",
            text: cap(l),
        });
    }
    let mut hidden = 0;
    for (i, l) in mid_o.iter().enumerate() {
        if i < MAX_CHANGE {
            out.push(DiffLine {
                op: "-",
                text: cap(l),
            });
        } else {
            hidden += 1;
        }
    }
    for (i, l) in mid_n.iter().enumerate() {
        if i < MAX_CHANGE {
            out.push(DiffLine {
                op: "+",
                text: cap(l),
            });
        } else {
            hidden += 1;
        }
    }
    let sstart = o.len().saturating_sub(suf.min(CTX));
    for l in &o[sstart..] {
        out.push(DiffLine {
            op: " ",
            text: cap(l),
        });
    }
    if hidden > 0 {
        out.push(DiffLine {
            op: " ",
            text: format!("… {hidden} more lines"),
        });
    }
    Some(out)
}

/// Extract an edit diff from a tool input object (`oldString`/`newString`).
fn diff_from_input(v: &serde_json::Value) -> Option<Vec<DiffLine>> {
    let old = v.get("oldString").and_then(|s| s.as_str())?;
    let new = v.get("newString").and_then(|s| s.as_str())?;
    edit_diff(old, new)
}

/// Clip to `limit` chars (chars, not bytes — history text is arbitrary
/// UTF-8) with an ellipsis.
fn clipped(s: &str, limit: usize) -> String {
    if s.chars().count() <= limit {
        return s.to_string();
    }
    let c: String = s.chars().take(limit).collect();
    format!("{c}…")
}

/// Notice line for an `agent-switched` history marker.
fn agent_switch_text(m: &Message) -> Option<String> {
    let agent = m.agent.as_deref().filter(|a| !a.is_empty())?;
    let prev = m
        .previous
        .as_ref()
        .and_then(|p| p.as_str())
        .filter(|p| !p.is_empty());
    Some(match prev {
        Some(p) => format!("agent switched: {p} → {agent}"),
        None => format!("agent switched to {agent}"),
    })
}

/// "provider/id" of a raw model object (the `previous` of a
/// `model-switched` marker — kept raw, it is not a `Session.model`).
fn fmt_model_ref(v: &serde_json::Value) -> String {
    let id = v.get("id").and_then(|i| i.as_str()).unwrap_or("?");
    match v.get("providerID").and_then(|p| p.as_str()).filter(|p| !p.is_empty()) {
        Some(p) => format!("{p}/{id}"),
        None => id.to_string(),
    }
}

/// Notice line for a `model-switched` history marker (its target model is
/// the message's own `model` field).
fn model_switch_text(m: &Message) -> Option<String> {
    let cur = m.model.as_ref()?.to_string();
    Some(
        match m.previous.as_ref().filter(|p| p.is_object()) {
            Some(p) => format!("model switched: {} → {cur}", fmt_model_ref(p)),
            None => format!("model switched to {cur}"),
        },
    )
}

/// One renderable part of a message.
#[derive(Debug, Clone, Serialize)]
#[serde(tag = "kind", rename_all = "lowercase")]
pub enum PartView {
    Text {
        text: String,
        /// `text` was cut off for the feed; the full text lives on the
        /// server (fetched on expand, see the app's `fetch_part_text`).
        #[serde(default, skip_serializing_if = "is_false")]
        truncated: bool,
    },
    Reasoning {
        text: String,
        #[serde(default, skip_serializing_if = "is_false")]
        truncated: bool,
    },
    Tool(ToolView),
    /// Quiet system line (agent/model switch, injected input) — dim small
    /// text, no bubble, no markdown.
    Notice { text: String },
    /// A part type this client does not know yet — rendered raw so nothing
    /// the server says is ever invisible.
    Unknown { raw: String },
}

/// One message in the feed.
#[derive(Debug, Clone, Serialize)]
pub struct MessageView {
    pub id: String,
    pub role: Role,
    /// `provider/model` of assistant messages.
    pub model: Option<String>,
    pub created: Option<u64>,
    /// Generated tokens per second of the generation phase
    /// (first token → stream end), rounded to one decimal. `None` while the
    /// message is still streaming or tokens are unavailable.
    pub tps: Option<f64>,
    pub parts: Vec<PartView>,
    /// True while the server is still streaming this message.
    pub live: bool,
}

/// The whole feed of one session, ready to serialize for QML.
#[derive(Debug, Clone, Serialize)]
pub struct Feed {
    pub messages: Vec<MessageView>,
    /// The session is processing right now.
    pub busy: bool,
    /// Last server-side error or notice (shown until replaced).
    pub note: Option<String>,
    /// How many events of unknown types arrived (debug visibility).
    pub unknown_events: usize,
    /// Pending permission requests (server `Permission.Request` objects,
    /// passed through as raw JSON — the QML renders `action`, `resources`,
    /// `message`; new server fields never break the client).
    pub permissions: Vec<serde_json::Value>,
    /// Pending forms — agent questions (server `Form.Info` objects:
    /// `id`, `title`, `fields[]` with `key`/`type`/`title`/`options`/…).
    pub forms: Vec<serde_json::Value>,
    /// Running background processes of the session (server `Job.Info`
    /// objects — shells and subagents; raw JSON passthrough, refetched on
    /// `shell.*` / `experimental.job.*` events and periodically).
    pub jobs: Vec<serde_json::Value>,
    /// Project working directory of the session (from `Session.Info`
    /// `location.directory`; empty until fetched).
    pub project_dir: String,
    /// Approximate size of the current context window in tokens — the last
    /// settled assistant call's prompt (input + cache read/write). `None`
    /// until the first turn of the session has settled.
    pub context_tokens: Option<u64>,
    /// Primary agent of the session — opencode's "plan"/"build" modes
    /// (`Session.Info.agent`). `None` until the session info is fetched or
    /// on servers without the field; then always the current value, kept
    /// in sync on every `…/agent` switch.
    pub agent: Option<String>,
    /// Current model of the session as `providerID/id` (`Session.Info.model`),
    /// kept in sync on every `…/model` switch. `None` until known.
    pub model: Option<String>,
    /// Chat-capable models available at the session's location
    /// (`GET /api/model`), pre-filtered: `{id, providerID, name, variants:
    /// [{id}]}` — the composer's model picker reads this.
    pub models: Vec<serde_json::Value>,
    /// Indices into `messages` whose content changed since the last
    /// publish — the basis for delta publishing. Transport bookkeeping,
    /// never serialized.
    #[serde(skip)]
    pub changed: std::collections::HashSet<usize>,
    /// The published message list is invalid (history reload — the list was
    /// replaced, not just grown): the next publish must be the complete
    /// feed. Message appends and content changes do not set this; they
    /// travel as deltas (`mark_changed`, or indices past the published
    /// length).
    #[serde(skip)]
    pub structural_dirty: bool,
}

/// Which kind of stream a live accumulator tracks.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
enum StreamKind {
    Text,
    Reasoning,
}

/// Mutable bookkeeping behind [`Feed`] (not serialized).
#[derive(Debug, Default)]
pub struct FeedState {
    pub feed: Feed,
    /// message id → index in `feed.messages`.
    msg_index: HashMap<String, usize>,
    /// (message id, ordinal, kind) → part index in that message.
    streams: HashMap<(String, u32, StreamKind), usize>,
    /// (message id, tool call id) → part index in that message.
    tools: HashMap<(String, String), usize>,
    /// Tool call ids already resolved to a part (input.ended may arrive
    /// before/after input.started depending on timing).
    tool_names: HashMap<String, String>,
    /// Whether an execution is currently running (`session.execution.started`
    /// seen, no terminal event yet).
    exec_open: bool,
    /// The assistant message accumulating the running execution. The v2
    /// stream gives every LLM step its own `assistantMessageID`; the feed
    /// folds all step messages of one execution into a single assistant
    /// message — the shape the history uses after a refetch, and what makes
    /// the chat's activity grouping behave as intended: everything between
    /// two text responses becomes one group.
    turn_mid: Option<String>,
}

impl Default for Feed {
    fn default() -> Self {
        Self {
            messages: Vec::new(),
            busy: false,
            note: None,
            unknown_events: 0,
            permissions: Vec::new(),
            forms: Vec::new(),
            jobs: Vec::new(),
            project_dir: String::new(),
            context_tokens: None,
            agent: None,
            model: None,
            models: Vec::new(),
            changed: std::collections::HashSet::new(),
            structural_dirty: true,
        }
    }
}

impl FeedState {
    pub fn new() -> Self {
        Self::default()
    }

    /// Record that message `idx` changed content (streaming text, tool
    /// status, tps …) — it will go out in the next delta publish.
    pub fn mark_changed(&mut self, idx: usize) {
        // A pending structural rebuild publishes everything anyway.
        if !self.feed.structural_dirty {
            self.feed.changed.insert(idx);
        }
    }

    /// Record that the feed's SHAPE changed (rebuild, new message, dialog
    /// or session-meta update): the next publish must be complete.
    pub fn mark_structural(&mut self) {
        self.feed.structural_dirty = true;
        self.feed.changed.clear();
    }

    /// Rebuild the feed from a `GET /api/session/{id}/message` history.
    /// Called on session open and whenever a resync is needed.
    ///
    /// History carries more than chat: `agent-switched` / `model-switched`
    /// markers and injected `synthetic` inputs become quiet `System` notice
    /// lines, `idle` and other contentless markers are skipped — a message
    /// without parts would render as an empty bubble.
    pub fn load_history(&mut self, messages: &[Message]) {
        self.mark_structural();
        self.feed.messages.clear();
        self.msg_index.clear();
        self.streams.clear();
        self.tools.clear();
        self.tool_names.clear();
        self.exec_open = false;
        self.turn_mid = None;
        for m in messages {
            let mut parts = Vec::new();
            let role = match m.kind.as_str() {
                "user" => {
                    if let Some(text) = m.text.as_deref().filter(|t| !t.is_empty()) {
                        parts.push(PartView::Text {
                            text: text.to_string(),
                            truncated: false,
                        });
                    }
                    Role::User
                }
                "assistant" => {
                    for part in &m.content {
                        parts.push(part_view_from_json(part));
                    }
                    Role::Assistant
                }
                "agent-switched" | "model-switched" => {
                    let notice = if m.kind == "agent-switched" {
                        agent_switch_text(m)
                    } else {
                        model_switch_text(m)
                    };
                    if let Some(text) = notice {
                        parts.push(PartView::Notice { text });
                    }
                    Role::System
                }
                "synthetic" => {
                    // Injected harness input — the head of it, as a notice;
                    // the full payload would drown the chat.
                    if let Some(text) = m.text.as_deref().filter(|t| !t.trim().is_empty()) {
                        parts.push(PartView::Notice {
                            text: clipped(text, 400),
                        });
                    }
                    Role::System
                }
                "compaction" => {
                    // The compaction summary lives in `summary`, never in
                    // `content` — a quiet notice line as lead-in, then the
                    // full markdown body as a normal text part. (Summaries
                    // are model-bounded; clip defensively at the same size
                    // a streamed text part caps at.)
                    if let Some(s) = m.summary.as_deref().filter(|t| !t.trim().is_empty()) {
                        parts.push(PartView::Notice {
                            text: "context summary".to_string(),
                        });
                        parts.push(PartView::Text {
                            text: truncate(s, 20_000),
                            truncated: false,
                        });
                    }
                    Role::System
                }
                // shell / skill / location-switched / future types:
                // rendered when they carry text or content at all.
                _ => {
                    if let Some(text) = m.text.as_deref().filter(|t| !t.is_empty()) {
                        parts.push(PartView::Text {
                            text: text.to_string(),
                            truncated: false,
                        });
                    }
                    for part in &m.content {
                        parts.push(part_view_from_json(part));
                    }
                    Role::Assistant
                }
            };
            if parts.is_empty() {
                continue;
            }
            // The v2 history gives every LLM step its own assistant message
            // (exactly like the live stream). Fold consecutive assistant
            // messages into ONE message per execution — same fold the live
            // stream does (turn_mid) — so a refetch keeps the chat's
            // activity group intact instead of shattering it into per-step
            // rows. User turns and system notices break the fold, mirroring
            // the grouping rules in the feed.
            if role == Role::Assistant {
                if let Some(prev) = self.feed.messages.last_mut() {
                    if prev.role == Role::Assistant {
                        prev.parts.extend(parts);
                        continue;
                    }
                }
            }
            let view = MessageView {
                id: m.id.clone(),
                role,
                // A system notice shows its own text; the model it happened
                // to carry (the switch target) would only duplicate it.
                model: match role {
                    Role::System => None,
                    _ => m.model.as_ref().map(|m| m.to_string()),
                },
                created: m.time.as_ref().and_then(|t| t.created),
                tps: compute_tps(m.tokens.as_ref(), m.time.as_ref()),
                parts,
                live: false,
            };
            self.msg_index.insert(view.id.clone(), self.feed.messages.len());
            self.feed.messages.push(view);
        }
    }

    /// Replace the pending dialog lists (permissions / forms) with freshly
    /// fetched server state. Called on session open and after every
    /// `permission.*` / `form.*` event or reply. Returns whether the lists
    /// actually changed, so the periodic refetch can skip a no-op publish.
    pub fn set_dialogs(&mut self, permissions: Vec<serde_json::Value>, forms: Vec<serde_json::Value>) -> bool {
        let changed = self.feed.permissions != permissions || self.feed.forms != forms;
        self.feed.permissions = permissions;
        self.feed.forms = forms;
        changed
    }

    /// Replace the running-jobs list with freshly fetched server state.
    /// Returns whether the list actually changed (see `set_dialogs`).
    pub fn set_jobs(&mut self, jobs: Vec<serde_json::Value>) -> bool {
        let changed = self.feed.jobs != jobs;
        self.feed.jobs = jobs;
        changed
    }

    /// Record the session's project directory, current context size, primary
    /// agent (plan/build mode) and current model — all read from
    /// `Session.Info`. `model` is `providerID/id` (variant omitted).
    pub fn set_session_meta(
        &mut self,
        project_dir: String,
        context_tokens: Option<u64>,
        agent: Option<String>,
        model: Option<String>,
    ) {
        self.feed.project_dir = project_dir;
        self.feed.context_tokens = context_tokens;
        self.feed.agent = agent;
        self.feed.model = model;
    }

    /// Set the model picker's entries (already filtered to chat models).
    pub fn set_models(&mut self, models: Vec<serde_json::Value>) {
        self.feed.models = models;
    }

    /// Stamp the generation speed onto a (live-built) message once its detail
    /// has been fetched — event streams carry no token counts.
    pub fn set_tps(&mut self, message_id: &str, tps: f64) {
        if let Some(&idx) = self.msg_index.get(message_id) {
            self.feed.messages[idx].tps = Some(tps);
            self.mark_changed(idx);
        }
    }

    /// Apply one server event. Returns `Some(event type)` when the type is
    /// not understood, so the caller can log it (once per type) — unknown
    /// events are counted, never silently dropped.
    pub fn apply<'a>(&mut self, ev: &'a EventEnvelope) -> Option<&'a str> {
        match ev.kind.as_str() {
            // One execution = one assistant message (see `turn_mid`): the
            // server opens a fresh assistantMessageID per LLM step, so the
            // first step's message id is remembered until the execution ends
            // and every later step's parts are folded into it.
            "session.execution.started" => {
                self.feed.busy = true;
                self.exec_open = true;
                self.turn_mid = None;
                None
            }
            "session.execution.succeeded" | "session.execution.interrupted" => {
                self.feed.busy = false;
                self.exec_open = false;
                self.turn_mid = None;
                for m in &mut self.feed.messages {
                    m.live = false;
                }
                None
            }
            // A failed execution carries the reason (e.g. the model the
            // session was switched to is unavailable: `provider.no-route`).
            // Surface it as the note banner — without this the turn just
            // stops and the chat shows no cause.
            "session.execution.failed" => {
                self.feed.busy = false;
                self.exec_open = false;
                self.turn_mid = None;
                for m in &mut self.feed.messages {
                    m.live = false;
                }
                self.feed.note = Some(human_error(&ev.data));
                None
            }
            "session.step.started" => {
                self.feed.busy = true;
                if let Some(id) = ev.assistant_message_id() {
                    self.ensure_message(id, Role::Assistant, ev);
                }
                None
            }
            "session.text.started" | "session.reasoning.started" => {
                let kind = if ev.kind.contains("text") { StreamKind::Text } else { StreamKind::Reasoning };
                if let (Some(mid), Some(ord)) = (ev.assistant_message_id(), ev.ordinal()) {
                    self.ensure_stream(mid, ord, kind, ev);
                }
                None
            }
            "session.text.delta" | "session.reasoning.delta" => {
                let kind = if ev.kind.contains("text") { StreamKind::Text } else { StreamKind::Reasoning };
                if let (Some(mid), Some(ord), Some(delta)) =
                    (ev.assistant_message_id(), ev.ordinal(), ev.delta())
                {
                    self.append_stream(mid, ord, kind, delta);
                }
                None
            }
            "session.text.ended" | "session.reasoning.ended" => {
                let kind = if ev.kind.contains("text") { StreamKind::Text } else { StreamKind::Reasoning };
                if let (Some(mid), Some(ord), Some(text)) =
                    (ev.assistant_message_id(), ev.ordinal(), ev.final_text())
                {
                    // The final text is authoritative: it replaces whatever
                    // the deltas accumulated (a dropped chunk cannot corrupt
                    // the view permanently).
                    self.set_stream_final(mid, ord, kind, text);
                }
                None
            }
            "session.tool.input.started" => {
                if let (Some(mid), Some(call)) = (ev.assistant_message_id(), ev.call_id()) {
                    let name = ev
                        .data
                        .get("name")
                        .and_then(|v| v.as_str())
                        .unwrap_or("tool")
                        .to_string();
                    self.tool_names.insert(call.to_string(), name);
                    self.ensure_tool(mid, call, ToolStatus::Running, ev);
                }
                None
            }
            "session.tool.input.ended" => {
                if let (Some(mid), Some(call)) = (ev.assistant_message_id(), ev.call_id()) {
                    let raw = ev.data.get("text").and_then(|v| v.as_str()).unwrap_or("");
                    let summary = summarize_tool_input(raw);
                    // Edit-style inputs also become a rendered line diff.
                    let diff = serde_json::from_str::<serde_json::Value>(raw)
                        .ok()
                        .and_then(|v| diff_from_input(&v));
                    let name = self.tool_names.get(call).cloned().unwrap_or_else(|| "tool".into());
                    self.set_tool_input(mid, call, &name, summary, diff);
                }
                None
            }
            "session.tool.called" | "session.tool.progress" => {
                // `called` repeats the tool with its (possibly streamed) input;
                // `progress` carries metadata we do not render yet. Both are
                // understood — nothing to change in the view.
                None
            }
            "session.tool.success" => {
                if let (Some(mid), Some(call)) = (ev.assistant_message_id(), ev.call_id()) {
                    let (output, output_truncated) = tool_output_preview(&ev.data);
                    self.set_tool_status(mid, call, ToolStatus::Success, output, output_truncated);
                }
                None
            }
            "session.tool.failed" => {
                if let (Some(mid), Some(call)) = (ev.assistant_message_id(), ev.call_id()) {
                    let (output, output_truncated) = tool_output_preview(&ev.data);
                    self.set_tool_status(mid, call, ToolStatus::Failed, output, output_truncated);
                }
                None
            }
            "session.step.ended" => {
                // A step ending with tool calls is followed by the next step;
                // any other finish reason ends the turn.
                let finish = ev.data.get("finish").and_then(|v| v.as_str()).unwrap_or("");
                if finish != "tool-calls" {
                    self.feed.busy = false;
                    self.exec_open = false;
                    self.turn_mid = None;
                    for m in &mut self.feed.messages {
                        m.live = false;
                    }
                }
                None
            }
            "session.idle" => {
                self.feed.busy = false;
                self.exec_open = false;
                self.turn_mid = None;
                for m in &mut self.feed.messages {
                    m.live = false;
                }
                None
            }
            "session.error" => {
                self.feed.busy = false;
                self.exec_open = false;
                self.turn_mid = None;
                self.feed.note = Some(human_error(&ev.data));
                None
            }
            // Dialog lifecycle. The payloads are deliberately NOT parsed
            // here: on any of these the worker refetches the authoritative
            // pending lists from the server (`GET …/permission`, `GET …/form`),
            // so a changed event shape can never desync the UI.
            "permission.asked"
            | "permission.replied"
            | "form.created"
            | "form.replied"
            | "form.cancelled" => None,
            // Compaction lifecycle: a compaction run may end without an
            // `session.idle` (the server reports it as compaction.*), so the
            // busy flag follows its own start/terminal events. Failures carry
            // a structured error (same shape as session.error).
            "session.compaction.started" => {
                self.feed.busy = true;
                None
            }
            "session.compaction.ended" => {
                self.feed.busy = false;
                None
            }
            "session.compaction.failed" => {
                self.feed.busy = false;
                let note = human_error(&ev.data);
                self.feed.note = Some(format!("compact failed: {note}"));
                None
            }
            // Switched from the desktop/TUI: the mode pill and model word
            // follow at once (these events carry the new value).
            "session.agent.selected" => {
                if let Some(a) = ev
                    .data
                    .get("agent")
                    .and_then(|v| v.as_str())
                    .filter(|s| !s.is_empty())
                {
                    self.feed.agent = Some(a.to_string());
                }
                None
            }
            "session.model.selected" => {
                if let Some(m) = ev.data.get("model") {
                    let pid = m.get("providerID").and_then(|p| p.as_str()).unwrap_or("");
                    let id = m.get("id").and_then(|i| i.as_str()).unwrap_or("");
                    if pid != "" && id != "" {
                        self.feed.model = Some(format!("{pid}/{id}"));
                    }
                }
                None
            }
            // Server-level events that carry no per-message content. The
            // worker acts on session lifecycle ones by resyncing the session
            // list; the feed itself stays untouched.
            "server.connected"
            | "session.updated"
            | "session.deleted"
            | "session.usage.updated"
            | "project.updated"
            | "shell.created"
            | "shell.exited"
            | "shell.deleted"
            | "experimental.job.updated" => None,
            other => {
                self.feed.unknown_events += 1;
                Some(other)
            }
        }
    }

    // ---- internals -------------------------------------------------------

    fn ensure_message(&mut self, id: &str, role: Role, ev: &EventEnvelope) -> usize {
        if let Some(&idx) = self.msg_index.get(id) {
            return idx;
        }
        // Fold later steps of a running execution into the message that
        // started it: register the step's message id at the turn message's
        // index instead of creating a second bubble. All part maps are
        // keyed by the step's own message id, whose lookups now land on the
        // turn message — parts simply append in arrival order.
        if role == Role::Assistant && self.exec_open {
            if let Some(turn) = self.turn_mid.clone() {
                if turn != id {
                    if let Some(&idx) = self.msg_index.get(&turn) {
                        self.msg_index.insert(id.to_string(), idx);
                        return idx;
                    }
                }
            }
        }
        let model = ev
            .data
            .get("model")
            .filter(|m| m.is_object())
            .map(|m| {
                format!(
                    "{}/{}",
                    m.get("providerID").and_then(|v| v.as_str()).unwrap_or(""),
                    m.get("id").and_then(|v| v.as_str()).unwrap_or("")
                )
                .trim_matches('/')
                .to_string()
            })
            .filter(|s| !s.is_empty() && s != "/");
        let view = MessageView {
            id: id.to_string(),
            role,
            model,
            created: ev.created,
            tps: None,
            parts: Vec::new(),
            live: true,
        };
        self.msg_index.insert(id.to_string(), self.feed.messages.len());
        self.feed.messages.push(view);
        let idx = self.feed.messages.len() - 1;
        self.mark_changed(idx);
        if role == Role::Assistant && self.exec_open && self.turn_mid.is_none() {
            self.turn_mid = Some(id.to_string());
        }
        idx
    }

    fn ensure_stream(&mut self, mid: &str, ord: u32, kind: StreamKind, ev: &EventEnvelope) {
        let key = (mid.to_string(), ord, kind);
        if self.streams.contains_key(&key) {
            return;
        }
        let msg_idx = self.ensure_message(mid, Role::Assistant, ev);
        let part = match kind {
            StreamKind::Text => PartView::Text {
                text: String::new(),
                truncated: false,
            },
            StreamKind::Reasoning => PartView::Reasoning {
                text: String::new(),
                truncated: false,
            },
        };
        self.feed.messages[msg_idx].parts.push(part);
        self.mark_changed(msg_idx);
        self.streams.insert(key, self.feed.messages[msg_idx].parts.len() - 1);
    }

    fn append_stream(&mut self, mid: &str, ord: u32, kind: StreamKind, delta: &str) {
        self.ensure_stream(mid, ord, kind, &EventEnvelope::synthetic());
        let Some(&part_idx) = self.streams.get(&(mid.to_string(), ord, kind)) else { return };
        let msg_idx = self.msg_index[mid] as usize;
        if let Some(PartView::Text { text, .. }) | Some(PartView::Reasoning { text, .. }) =
            self.feed.messages[msg_idx].parts.get_mut(part_idx)
        {
            text.push_str(delta);
        }
        self.mark_changed(msg_idx);
    }

    fn set_stream_final(&mut self, mid: &str, ord: u32, kind: StreamKind, text: &str) {
        let Some(&part_idx) = self.streams.get(&(mid.to_string(), ord, kind)) else { return };
        let msg_idx = self.msg_index[mid] as usize;
        let part = match kind {
            StreamKind::Text => PartView::Text {
                text: text.to_string(),
                truncated: false,
            },
            StreamKind::Reasoning => PartView::Reasoning {
                text: text.to_string(),
                truncated: false,
            },
        };
        if part_idx < self.feed.messages[msg_idx].parts.len() {
            self.feed.messages[msg_idx].parts[part_idx] = part;
            self.mark_changed(msg_idx);
        }
    }

    fn ensure_tool(&mut self, mid: &str, call: &str, status: ToolStatus, ev: &EventEnvelope) {
        let key = (mid.to_string(), call.to_string());
        if self.tools.contains_key(&key) {
            return;
        }
        let msg_idx = self.ensure_message(mid, Role::Assistant, ev);
        let name = self.tool_names.get(call).cloned().unwrap_or_else(|| "tool".into());
        self.feed.messages[msg_idx].parts.push(PartView::Tool(ToolView {
            name,
            input: String::new(),
            status,
            output: None,
            output_truncated: false,
            diff: None,
        }));
        self.tools.insert(key, self.feed.messages[msg_idx].parts.len() - 1);
        self.mark_changed(msg_idx);
    }

    fn tool_part_mut(&mut self, mid: &str, call: &str) -> Option<&mut PartView> {
        let &part_idx = self.tools.get(&(mid.to_string(), call.to_string()))?;
        let msg_idx = *self.msg_index.get(mid)? as usize;
        self.feed.messages[msg_idx].parts.get_mut(part_idx)
    }

    fn set_tool_input(
        &mut self,
        mid: &str,
        call: &str,
        name: &str,
        summary: String,
        diff: Option<Vec<DiffLine>>,
    ) {
        self.tool_names.insert(call.to_string(), name.to_string());
        // The part may not exist yet (input.ended racing input.started).
        if self.tool_part_mut(mid, call).is_none() {
            let ev = EventEnvelope::synthetic();
            self.ensure_tool(mid, call, ToolStatus::Pending, &ev);
        }
        if let Some(PartView::Tool(t)) = self.tool_part_mut(mid, call) {
            t.input = summary;
            if t.diff.is_none() {
                t.diff = diff;
            }
            if t.name.is_empty() || t.name == "tool" {
                t.name = name.to_string();
            }
        }
        if let Some(&idx) = self.msg_index.get(mid) {
            self.mark_changed(idx);
        }
    }

    fn set_tool_status(
        &mut self,
        mid: &str,
        call: &str,
        status: ToolStatus,
        output: Option<String>,
        output_truncated: bool,
    ) {
        if let Some(PartView::Tool(t)) = self.tool_part_mut(mid, call) {
            t.status = status;
            if output.is_some() {
                t.output_truncated = output_truncated;
                t.output = output;
            }
        }
        if let Some(&idx) = self.msg_index.get(mid) {
            self.mark_changed(idx);
        }
    }
}

impl EventEnvelope {
    /// A minimal envelope for internal calls that only need the type.
    fn synthetic() -> Self {
        Self {
            id: String::new(),
            created: None,
            kind: String::new(),
            data: serde_json::Value::Null,
        }
    }
}

/// Generated tokens per second over the generation phase (first token →
/// stream end) — the queueing/tool time before the first token is excluded,
/// so the number reflects how fast the model actually wrote. Rounded to one
/// decimal; `None` when tokens or usable timestamps are missing.
pub fn compute_tps(tokens: Option<&MessageTokens>, time: Option<&MessageTime>) -> Option<f64> {
    let tokens = tokens?;
    let generated = tokens.output.unwrap_or(0) as f64 + tokens.reasoning.unwrap_or(0) as f64;
    if generated <= 0.0 {
        return None;
    }
    let time = time?;
    let start = time.first_token.or(time.created)?;
    let end = time.streamed?;
    let secs = (end.saturating_sub(start)) as f64 / 1000.0;
    if secs < 0.05 {
        return None;
    }
    Some((generated / secs * 10.0).round() / 10.0)
}

/// Map one raw history content part to a view part.
fn part_view_from_json(part: &serde_json::Value) -> PartView {
    let ptype = part.get("type").and_then(|v| v.as_str()).unwrap_or("");
    match ptype {
        "text" => {
            let full = part.get("text").and_then(|v| v.as_str()).unwrap_or("");
            PartView::Text {
                truncated: full.chars().count() > 20_000,
                text: truncate(full, 20_000),
            }
        }
        // Reasoning blocks are the biggest feed contributor in long
        // sessions (multi-KB per part, hundreds of parts). The collapsed
        // thought row shows a preview and the full text is fetched on
        // expand, so keep the preview short but still a screen full.
        "reasoning" => {
            let full = part.get("text").and_then(|v| v.as_str()).unwrap_or("");
            PartView::Reasoning {
                truncated: full.chars().count() > 2_500,
                text: truncate(full, 2_500),
            }
        }
        "tool" => {
            let name = part.get("name").and_then(|v| v.as_str()).unwrap_or("tool").to_string();
            let state = part.get("state");
            let status = state
                .and_then(|s| s.get("status"))
                .and_then(|v| v.as_str())
                .map(|s| match s {
                    "completed" | "success" => ToolStatus::Success,
                    "error" | "failed" => ToolStatus::Failed,
                    "running" => ToolStatus::Running,
                    _ => ToolStatus::Pending,
                })
                .unwrap_or(ToolStatus::Pending);
            let input_value = state.and_then(|s| s.get("input"));
            let input = input_value
                .map(summarize_tool_input_value)
                .unwrap_or_default();
            let diff = input_value.and_then(diff_from_input);
            let (output, output_truncated) = match state
                .and_then(|s| s.get("output").or_else(|| s.get("content")))
            {
                Some(v) => tool_output_from_value(v),
                None => (None, false),
            };
            PartView::Tool(ToolView {
                name,
                input,
                status,
                output,
                output_truncated,
                diff,
            })
        }
        other => {
            // Error-shaped parts (e.g. `provider.no-route` when the
            // session's model is unavailable) carry a human `message`.
            // Render that as a quiet system line instead of the raw JSON
            // blob — the note banner already shows it in red; this keeps
            // the message history readable after a reload.
            let message = part
                .get("message")
                .and_then(|v| v.as_str())
                .unwrap_or("");
            if !message.is_empty() {
                log::debug!("feed: history part {other:?} → notice: {message:?}");
                PartView::Notice {
                    text: message.to_string(),
                }
            } else {
                log::debug!("feed: unknown history part type {other:?}, showing raw");
                PartView::Unknown {
                    raw: part.to_string(),
                }
            }
        }
    }
}

/// Tool output preview from a `session.tool.success`-style payload
/// (`data.content` is a list of `{type:"text",text:…}` parts).
fn tool_output_preview(data: &serde_json::Value) -> (Option<String>, bool) {
    match data.get("content") {
        Some(v) => tool_output_from_value(v),
        None => (None, false),
    }
}

/// Join a tool output payload (`string`, or list of `{type:"text",…}`)
/// without any cap.
fn tool_output_uncapped(v: &serde_json::Value) -> Option<String> {
    let mut text = String::new();
    if let Some(items) = v.as_array() {
        for item in items {
            if let Some(t) = item.get("text").and_then(|t| t.as_str()) {
                if !text.is_empty() {
                    text.push('\n');
                }
                text.push_str(t);
            }
        }
    } else if let Some(s) = v.get("text").and_then(|t| t.as_str()) {
        text.push_str(s);
    } else if let Some(s) = v.as_str() {
        text.push_str(s);
    }
    if text.trim().is_empty() {
        None
    } else {
        Some(text)
    }
}

fn tool_output_from_value(v: &serde_json::Value) -> (Option<String>, bool) {
    // Generous preview cap: long enough that real command output is readable
    // in full, small enough that a pathological tool result cannot bloat the
    // QML snapshot (the complete output stays on the server / desktop UI).
    const LIMIT: usize = 2000;
    match tool_output_uncapped(v) {
        Some(t) if t.chars().count() > LIMIT => (Some(truncate(&t, LIMIT)), true),
        other => (other, false),
    }
}

/// Summarize a tool input given as a raw JSON string (from
/// `session.tool.input.ended` `data.text`).
pub fn summarize_tool_input(raw: &str) -> String {
    match serde_json::from_str::<serde_json::Value>(raw) {
        Ok(v) => summarize_tool_input_value(&v),
        Err(_) => one_line(raw.trim()),
    }
}

/// Collapse all whitespace runs (including newlines) into single spaces:
/// the row preview is a single-line label, and a multi-line command must
/// not stretch the row or overlap its neighbours.
fn one_line(s: &str) -> String {
    truncate(&s.split_whitespace().collect::<Vec<_>>().join(" "), 300)
}

/// Summarize a tool input object: pick the most meaningful field, fall back
/// to the first string value, then to truncated raw JSON.
fn summarize_tool_input_value(v: &serde_json::Value) -> String {
    const FIELDS: [&str; 8] = [
        "command", "filePath", "path", "pattern", "query", "url", "description", "prompt",
    ];
    if let Some(obj) = v.as_object() {
        for field in FIELDS {
            if let Some(s) = obj.get(field).and_then(|f| f.as_str()) {
                if !s.trim().is_empty() {
                    return one_line(s.trim());
                }
            }
        }
        for value in obj.values() {
            if let Some(s) = value.as_str() {
                if !s.trim().is_empty() {
                    return one_line(s.trim());
                }
            }
        }
    }
    if let Some(s) = v.as_str() {
        return one_line(s.trim());
    }
    one_line(&v.to_string())
}

/// serde helper: omit `truncated` flags that are false, keeping the feed
/// JSON of ordinary parts unchanged.
fn is_false(v: &bool) -> bool {
    !v
}

/// Uncapped text of a raw history content part: `text` for text/reasoning
/// parts, the tool output for tool parts. Used to serve the full text of a
/// part the feed snapshot only carries in truncated form.
pub fn full_part_text(part: &serde_json::Value) -> Option<String> {
    match part.get("type").and_then(|v| v.as_str()) {
        Some("text") | Some("reasoning") => part
            .get("text")
            .and_then(|v| v.as_str())
            .filter(|t| !t.trim().is_empty())
            .map(str::to_string),
        Some("tool") => part
            .get("state")
            .and_then(|s| s.get("output").or_else(|| s.get("content")))
            .and_then(tool_output_uncapped),
        _ => None,
    }
}

fn truncate(s: &str, limit: usize) -> String {
    if s.chars().count() <= limit {
        return s.to_string();
    }
    let cut: String = s.chars().take(limit).collect();
    format!("{cut}…")
}

/// Server error payload (`data.error` = `{name, data:{message, …}}`) →
/// a one-line human message.
fn human_error(data: &serde_json::Value) -> String {
    let err = data.get("error").unwrap_or(data);
    let name = err
        .get("name")
        .or_else(|| err.get("type"))
        .and_then(|v| v.as_str())
        .unwrap_or("Error");
    let message = err
        .pointer("/data/message")
        .or_else(|| err.get("message"))
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string();
    if message.is_empty() {
        name.to_string()
    } else {
        format!("{name}: {message}")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn ev(kind: &str, data: serde_json::Value) -> EventEnvelope {
        serde_json::from_value(json!({
            "id": "evt_1", "created": 1000, "type": kind, "data": data
        }))
        .unwrap()
    }

    fn text_delta(mid: &str, ord: u32, delta: &str) -> EventEnvelope {
        ev("session.text.delta", json!({"sessionID": "ses_1", "assistantMessageID": mid, "ordinal": ord, "delta": delta}))
    }

    #[test]
    fn streams_text_and_reasoning_live() {
        let mut st = FeedState::new();
        st.apply(&ev("session.step.started", json!({"sessionID": "ses_1", "assistantMessageID": "msg_1", "model": {"id": "m", "providerID": "p"}})));
        assert!(st.feed.busy);

        st.apply(&ev("session.reasoning.started", json!({"sessionID": "ses_1", "assistantMessageID": "msg_1", "ordinal": 0})));
        st.apply(&ev("session.reasoning.delta", json!({"sessionID": "ses_1", "assistantMessageID": "msg_1", "ordinal": 0, "delta": "thinking..."})));
        st.apply(&ev("session.reasoning.ended", json!({"sessionID": "ses_1", "assistantMessageID": "msg_1", "ordinal": 0, "text": "thinking..."})));

        st.apply(&text_delta("msg_1", 0, "Hello"));
        st.apply(&text_delta("msg_1", 0, ", world"));
        st.apply(&ev("session.text.ended", json!({"sessionID": "ses_1", "assistantMessageID": "msg_1", "ordinal": 0, "text": "Hello, world"})));

        assert_eq!(st.feed.messages.len(), 1);
        let m = &st.feed.messages[0];
        assert_eq!(m.id, "msg_1");
        assert!(m.live);
        assert_eq!(m.model.as_deref(), Some("p/m"));
        assert_eq!(m.parts.len(), 2);
        match &m.parts[0] {
            PartView::Reasoning { text, .. } => assert_eq!(text, "thinking..."),
            other => panic!("expected reasoning, got {other:?}"),
        }
        match &m.parts[1] {
            PartView::Text { text, .. } => assert_eq!(text, "Hello, world"),
            other => panic!("expected text, got {other:?}"),
        }

        // A non-tool finish ends the turn.
        st.apply(&ev("session.step.ended", json!({"sessionID": "ses_1", "assistantMessageID": "msg_1", "finish": "stop"})));
        assert!(!st.feed.busy);
        assert!(!st.feed.messages[0].live);
    }

    #[test]
    fn tool_steps_keep_the_session_busy() {
        let mut st = FeedState::new();
        st.apply(&ev("session.step.started", json!({"sessionID": "ses_1", "assistantMessageID": "msg_1"})));
        st.apply(&ev("session.step.ended", json!({"sessionID": "ses_1", "assistantMessageID": "msg_1", "finish": "tool-calls"})));
        assert!(st.feed.busy, "tool-calls finish must keep busy until the next step ends");
        st.apply(&ev("session.step.ended", json!({"sessionID": "ses_1", "assistantMessageID": "msg_1", "finish": "stop"})));
        assert!(!st.feed.busy);
    }

    #[test]
    fn execution_steps_fold_into_one_message() {
        // Live server shape (captured 2026-12-23): every LLM step of one
        // execution has its own assistantMessageID. The feed must present
        // the execution as ONE assistant message whose parts arrive in
        // order — reasoning and tools then group between the text parts.
        let mut st = FeedState::new();
        st.apply(&ev("session.execution.started", json!({"sessionID": "ses_1"})));

        // Step 1: reasoning, narration text, tool call.
        st.apply(&ev("session.step.started", json!({"sessionID": "ses_1", "assistantMessageID": "msg_1"})));
        st.apply(&ev("session.reasoning.started", json!({"sessionID": "ses_1", "assistantMessageID": "msg_1", "ordinal": 0})));
        st.apply(&ev("session.reasoning.ended", json!({"sessionID": "ses_1", "assistantMessageID": "msg_1", "ordinal": 0, "text": "think 1"})));
        st.apply(&ev("session.text.started", json!({"sessionID": "ses_1", "assistantMessageID": "msg_1", "ordinal": 1})));
        st.apply(&ev("session.text.ended", json!({"sessionID": "ses_1", "assistantMessageID": "msg_1", "ordinal": 1, "text": "I will run pwd."})));
        st.apply(&ev("session.tool.input.started", json!({"sessionID": "ses_1", "assistantMessageID": "msg_1", "id": "c1", "name": "shell"})));
        st.apply(&ev("session.tool.success", json!({"sessionID": "ses_1", "assistantMessageID": "msg_1", "id": "c1"})));
        st.apply(&ev("session.step.ended", json!({"sessionID": "ses_1", "assistantMessageID": "msg_1", "finish": "tool-calls"})));

        // Step 2: new message id, no text at all.
        st.apply(&ev("session.step.started", json!({"sessionID": "ses_1", "assistantMessageID": "msg_2"})));
        st.apply(&ev("session.reasoning.started", json!({"sessionID": "ses_1", "assistantMessageID": "msg_2", "ordinal": 0})));
        st.apply(&ev("session.reasoning.ended", json!({"sessionID": "ses_1", "assistantMessageID": "msg_2", "ordinal": 0, "text": "think 2"})));
        st.apply(&ev("session.tool.input.started", json!({"sessionID": "ses_1", "assistantMessageID": "msg_2", "id": "c2", "name": "shell"})));
        st.apply(&ev("session.tool.success", json!({"sessionID": "ses_1", "assistantMessageID": "msg_2", "id": "c2"})));
        st.apply(&ev("session.step.ended", json!({"sessionID": "ses_1", "assistantMessageID": "msg_2", "finish": "tool-calls"})));

        // Step 3: final answer.
        st.apply(&ev("session.step.started", json!({"sessionID": "ses_1", "assistantMessageID": "msg_3"})));
        st.apply(&ev("session.text.started", json!({"sessionID": "ses_1", "assistantMessageID": "msg_3", "ordinal": 0})));
        st.apply(&ev("session.text.ended", json!({"sessionID": "ses_1", "assistantMessageID": "msg_3", "ordinal": 0, "text": "Done."})));
        st.apply(&ev("session.step.ended", json!({"sessionID": "ses_1", "assistantMessageID": "msg_3", "finish": "stop"})));
        st.apply(&ev("session.execution.succeeded", json!({"sessionID": "ses_1"})));

        assert_eq!(st.feed.messages.len(), 1, "the whole execution is one message");
        let m = &st.feed.messages[0];
        assert_eq!(m.id, "msg_1");
        assert!(!m.live);
        let kinds: Vec<&str> = m
            .parts
            .iter()
            .map(|p| match p {
                PartView::Reasoning { .. } => "reasoning",
                PartView::Text { .. } => "text",
                PartView::Tool(_) => "tool",
                _ => "other",
            })
            .collect();
        assert_eq!(
            kinds,
            vec!["reasoning", "text", "tool", "reasoning", "tool", "text"]
        );
        // The folded ids resolve to the same message (tool updates landed).
        match &m.parts[2] {
            PartView::Tool(t) => assert_eq!(t.status, ToolStatus::Success),
            other => panic!("expected tool, got {other:?}"),
        }
    }

    #[test]
    fn messages_outside_an_execution_stay_separate() {
        // Without an open execution nothing folds: e.g. two independent
        // replies must remain two messages.
        let mut st = FeedState::new();
        st.apply(&ev("session.step.started", json!({"sessionID": "ses_1", "assistantMessageID": "msg_a"})));
        st.apply(&ev("session.step.ended", json!({"sessionID": "ses_1", "assistantMessageID": "msg_a", "finish": "stop"})));
        st.apply(&ev("session.step.started", json!({"sessionID": "ses_1", "assistantMessageID": "msg_b"})));
        st.apply(&ev("session.step.ended", json!({"sessionID": "ses_1", "assistantMessageID": "msg_b", "finish": "stop"})));
        assert_eq!(st.feed.messages.len(), 2);
    }

    #[test]
    fn tool_lifecycle_renders_one_row() {
        let mut st = FeedState::new();
        st.apply(&ev("session.step.started", json!({"sessionID": "ses_1", "assistantMessageID": "msg_1"})));
        st.apply(&ev("session.tool.input.started", json!({"sessionID": "ses_1", "assistantMessageID": "msg_1", "id": "call_1", "name": "shell"})));
        st.apply(&ev("session.tool.input.ended", json!({"sessionID": "ses_1", "assistantMessageID": "msg_1", "id": "call_1", "text": "{\"command\":\"ls -la\"}"})));
        st.apply(&ev("session.tool.success", json!({"sessionID": "ses_1", "assistantMessageID": "msg_1", "id": "call_1", "content": [{"type": "text", "text": "total 0"}]})));

        assert_eq!(st.feed.messages.len(), 1);
        match &st.feed.messages[0].parts[0] {
            PartView::Tool(t) => {
                assert_eq!(t.name, "shell");
                assert_eq!(t.input, "ls -la");
                assert_eq!(t.status, ToolStatus::Success);
                assert_eq!(t.output.as_deref(), Some("total 0"));
            }
            other => panic!("expected tool, got {other:?}"),
        }
    }

    #[test]
    fn unknown_event_types_are_counted_not_dropped() {
        let mut st = FeedState::new();
        let ev = ev("session.some.future.event", json!({}));
        let unknown = st.apply(&ev);
        assert_eq!(unknown, Some("session.some.future.event"));
        assert_eq!(st.feed.unknown_events, 1);
    }

    #[test]
    fn compaction_lifecycle_drives_busy_and_notes() {
        let mut st = FeedState::new();
        st.apply(&ev("session.compaction.started", json!({"sessionID": "ses_1", "reason": "manual"})));
        assert!(st.feed.busy);
        st.apply(&ev("session.compaction.ended", json!({"sessionID": "ses_1", "reason": "manual"})));
        assert!(!st.feed.busy);
        assert_eq!(st.feed.note, None);

        st.apply(&ev("session.compaction.started", json!({"sessionID": "ses_1", "reason": "manual"})));
        assert!(st.feed.busy);
        st.apply(&ev("session.compaction.failed", json!({
            "sessionID": "ses_1", "reason": "manual",
            "error": {"type": "ProviderError", "message": "context overflow"}
        })));
        assert!(!st.feed.busy);
        assert_eq!(st.feed.note.as_deref(), Some("compact failed: ProviderError: context overflow"));
    }

    #[test]
    fn history_maps_system_markers_and_skips_contentless() {
        let mut st = FeedState::new();
        let messages: Vec<Message> = vec![
            serde_json::from_value(json!({ "id": "m1", "type": "user",
                "time": {"created": 1}, "text": "hi" }))
                .unwrap(),
            // the "empty rectangle" offenders from real 2.4.x history
            serde_json::from_value(json!({ "id": "m2", "type": "agent-switched",
                "time": {"created": 2}, "agent": "plan", "previous": "build" }))
                .unwrap(),
            serde_json::from_value(json!({ "id": "m3", "type": "model-switched",
                "time": {"created": 3},
                "model": {"id": "m", "providerID": "p"},
                "previous": {"id": "m0", "providerID": "p0"} }))
                .unwrap(),
            serde_json::from_value(json!({ "id": "m4", "type": "synthetic",
                "time": {"created": 4}, "text": "<background-result .../>" }))
                .unwrap(),
            serde_json::from_value(json!({ "id": "m5", "type": "idle",
                "time": {"created": 5}, "outcome": "interrupted" }))
                .unwrap(),
            serde_json::from_value(json!({ "id": "m6", "type": "assistant",
                "time": {"created": 6}, "content": [{"type": "text", "text": "ok"}] }))
                .unwrap(),
        ];
        st.load_history(&messages);

        // idle (no parts) is dropped entirely; the rest keeps chat order.
        assert_eq!(st.feed.messages.len(), 5);
        let ids: Vec<&str> = st.feed.messages.iter().map(|m| m.id.as_str()).collect();
        assert_eq!(ids, ["m1", "m2", "m3", "m4", "m6"]);

        assert_eq!(st.feed.messages[1].role, Role::System);
        match &st.feed.messages[1].parts[0] {
            PartView::Notice { text } => assert_eq!(text, "agent switched: build → plan"),
            other => panic!("{other:?}"),
        }
        // a system notice shows its own text; the switch target model is not
        // repeated as a badge
        assert_eq!(st.feed.messages[1].model, None);
        match &st.feed.messages[2].parts[0] {
            PartView::Notice { text } => {
                assert_eq!(text, "model switched: p0/m0 → p/m")
            }
            other => panic!("{other:?}"),
        }
        match &st.feed.messages[3].parts[0] {
            PartView::Notice { text } => assert_eq!(text, "<background-result .../>"),
            other => panic!("{other:?}"),
        }
        // chat messages untouched by all this
        assert_eq!(st.feed.messages[0].role, Role::User);
        assert_eq!(st.feed.messages[4].role, Role::Assistant);
    }

    #[test]
    fn compaction_history_message_renders_summary() {
        // Real 2.6.7 shape: `type: "compaction"`, empty content, the whole
        // summary in `summary` — it must show up in the chat as a system
        // message, not be silently dropped.
        let mut st = FeedState::new();
        let messages: Vec<Message> = vec![
            serde_json::from_value(json!({
                "id": "msg_c", "type": "compaction", "time": {"created": 2},
                "status": "completed", "reason": "manual", "content": [],
                "summary": "## Objective\n- ship the app\n"
            }))
            .unwrap(),
            // contentless compaction (still running / failed) is dropped
            serde_json::from_value(json!({
                "id": "msg_c2", "type": "compaction", "time": {"created": 3},
                "status": "pending", "content": []
            }))
            .unwrap(),
        ];
        st.load_history(&messages);
        assert_eq!(st.feed.messages.len(), 1);
        let m = &st.feed.messages[0];
        assert_eq!(m.role, Role::System);
        match (&m.parts[0], &m.parts[1]) {
            (PartView::Notice { text }, PartView::Text { text: body, truncated }) => {
                assert_eq!(text, "context summary");
                assert_eq!(body, "## Objective\n- ship the app\n");
                assert!(!truncated);
            }
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn agent_switch_notice_survives_missing_previous() {
        let m: Message = serde_json::from_value(json!({
            "id": "m", "type": "agent-switched", "time": {"created": 1},
            "agent": "build"
        }))
        .unwrap();
        assert_eq!(agent_switch_text(&m).as_deref(), Some("agent switched to build"));

        // agent name missing (future shape?) → no notice, message is skipped
        let m: Message = serde_json::from_value(json!({
            "id": "m", "type": "agent-switched", "time": {"created": 1}
        }))
        .unwrap();
        assert_eq!(agent_switch_text(&m), None);
    }

    #[test]
    fn error_event_sets_note_and_clears_busy() {
        let mut st = FeedState::new();
        st.feed.busy = true;
        st.apply(&ev("session.error", json!({"sessionID": "ses_1", "error": {"name": "APIError", "data": {"message": "rate limited"}}})));
        assert!(!st.feed.busy);
        assert_eq!(st.feed.note.as_deref(), Some("APIError: rate limited"));
    }

    #[test]
    fn failed_execution_sets_note_and_clears_busy() {
        // A failed run (e.g. the session's model is unavailable) must
        // surface its reason as the note banner, not just stop the busy
        // flag — otherwise the chat shows no cause at all.
        let mut st = FeedState::new();
        st.feed.busy = true;
        st.apply(&ev("session.execution.started", json!({"sessionID": "ses_1"})));
        st.apply(&ev(
            "session.execution.failed",
            json!({"sessionID": "ses_1",
                   "error": {"type": "provider.no-route",
                             "message": "Model unavailable: nosuchprov/nosuchmodel"}}),
        ));
        assert!(!st.feed.busy);
        assert_eq!(
            st.feed.note.as_deref(),
            Some("provider.no-route: Model unavailable: nosuchprov/nosuchmodel")
        );
    }

    #[test]
    fn error_part_with_message_becomes_notice() {
        // The history of a failed run carries a `provider.no-route` part
        // with a human message; it must render as a quiet system line,
        // not as a raw JSON blob.
        let mut st = FeedState::new();
        let messages: Vec<Message> = vec![serde_json::from_value(json!({
            "id": "msg_a", "type": "assistant", "time": {"created": 2},
            "model": {"id": "nosuchmodel", "providerID": "nosuchprov"},
            "content": [
                {"type": "provider.no-route",
                 "message": "Model unavailable: nosuchprov/nosuchmodel"}
            ]
        }))
        .unwrap()];
        st.load_history(&messages);
        match &st.feed.messages[0].parts[0] {
            PartView::Notice { text } => {
                assert_eq!(text, "Model unavailable: nosuchprov/nosuchmodel")
            }
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn history_maps_user_and_assistant_messages() {
        let mut st = FeedState::new();
        let messages: Vec<Message> = vec![
            serde_json::from_value(json!({
                "id": "msg_u", "type": "user", "time": {"created": 1}, "text": "do the thing"
            }))
            .unwrap(),
            serde_json::from_value(json!({
                "id": "msg_a", "type": "assistant", "time": {"created": 2},
                "model": {"id": "m", "providerID": "p"},
                "content": [
                    {"type": "reasoning", "text": "hmm"},
                    {"type": "text", "text": "done"},
                    {"type": "tool", "id": "c1", "name": "read", "state": {"status": "completed", "input": {"filePath": "/x/y.rs"}}},
                    {"type": "something.new", "whatever": 1}
                ]
            }))
            .unwrap(),
        ];
        st.load_history(&messages);
        assert_eq!(st.feed.messages.len(), 2);
        assert_eq!(st.feed.messages[0].role, Role::User);
        match &st.feed.messages[0].parts[0] {
            PartView::Text { text, .. } => assert_eq!(text, "do the thing"),
            other => panic!("{other:?}"),
        }
        let a = &st.feed.messages[1];
        assert_eq!(a.parts.len(), 4);
        assert!(!a.live);
        match &a.parts[2] {
            PartView::Tool(t) => {
                assert_eq!(t.name, "read");
                assert_eq!(t.input, "/x/y.rs");
                assert_eq!(t.status, ToolStatus::Success);
            }
            other => panic!("{other:?}"),
        }
        assert!(matches!(a.parts[3], PartView::Unknown { .. }));
    }

    #[test]
    fn history_folds_consecutive_assistant_steps_into_one_message() {
        // The v2 history gives one message per LLM step. Consecutive
        // assistant messages must fold into ONE execution message (mirrors
        // the live turn fold) so the activity group survives a refetch;
        // user turns and system notices end the fold.
        let mut st = FeedState::new();
        let messages: Vec<Message> = vec![
            serde_json::from_value(json!({
                "id": "msg_u", "type": "user", "time": {"created": 1}, "text": "go"
            }))
            .unwrap(),
            serde_json::from_value(json!({
                "id": "msg_a1", "type": "assistant", "time": {"created": 2},
                "content": [
                    {"type": "reasoning", "text": "think"},
                    {"type": "tool", "id": "c1", "name": "bash", "state": {"status": "completed", "input": {"command": "ls"}}}
                ]
            }))
            .unwrap(),
            serde_json::from_value(json!({
                "id": "msg_a2", "type": "assistant", "time": {"created": 3},
                "content": [
                    {"type": "text", "text": "bridging sentence"},
                    {"type": "tool", "id": "c2", "name": "read", "state": {"status": "completed", "input": {"filePath": "/a"}}}
                ]
            }))
            .unwrap(),
            serde_json::from_value(json!({
                "id": "msg_syn", "type": "synthetic", "time": {"created": 4}, "text": "injected input"
            }))
            .unwrap(),
            serde_json::from_value(json!({
                "id": "msg_a3", "type": "assistant", "time": {"created": 5},
                "content": [{"type": "text", "text": "final answer"}]
            }))
            .unwrap(),
        ];
        st.load_history(&messages);
        assert_eq!(st.feed.messages.len(), 4);
        let run = &st.feed.messages[1];
        assert_eq!(run.role, Role::Assistant);
        // keeps the FIRST step's id — the key the expanded-group state uses
        assert_eq!(run.id, "msg_a1");
        assert_eq!(run.parts.len(), 4);
        assert_eq!(st.feed.messages[2].role, Role::System);
        assert_eq!(st.feed.messages[3].parts.len(), 1);
    }

    #[test]
    fn input_summaries_pick_the_meaningful_field() {
        assert_eq!(summarize_tool_input(r#"{"command":"grep -r foo ."}"#), "grep -r foo .");
        assert_eq!(summarize_tool_input(r#"{"filePath":"/a/b.txt","offset":3}"#), "/a/b.txt");
        assert_eq!(summarize_tool_input("not json at all"), "not json at all");
        let long = summarize_tool_input(&format!("{{\"command\":\"{}\"}}", "x".repeat(400)));
        assert!(long.chars().count() <= 301, "summary must be truncated: {long}");
    }

    #[test]
    fn edit_diffs_show_only_the_changed_middle() {
        let d = edit_diff("a\nb\nc\nd\ne\nf\ng\nh", "a\nb\nX\nY\ne\nf\ng\nh").unwrap();
        let rendered: Vec<String> = d.iter().map(|l| format!("{}{}", l.op, l.text)).collect();
        // 2 prefix context lines, the replaced middle, 3 suffix context.
        assert_eq!(
            rendered,
            vec![" a", " b", "-c", "-d", "+X", "+Y", " f", " g", " h"]
        );
    }

    #[test]
    fn edit_diff_edge_cases() {
        // Identical strings have nothing to show.
        assert!(edit_diff("same\nlines", "same\nlines").is_none());
        // Pure insertion: only additions.
        let d = edit_diff("a\nb", "a\nb\nc").unwrap();
        let rendered: Vec<String> = d.iter().map(|l| format!("{}{}", l.op, l.text)).collect();
        assert_eq!(rendered, vec![" a", " b", "+c"]);
        // The input-object extractor needs both fields.
        assert!(diff_from_input(&serde_json::json!({"path": "/x"})).is_none());
        assert!(diff_from_input(&serde_json::json!({"oldString": "a", "newString": "b"})).is_some());
    }

    #[test]
    fn dialog_events_are_known_and_lists_serialize() {
        let mut st = FeedState::new();
        for kind in [
            "permission.asked",
            "permission.replied",
            "form.created",
            "form.replied",
            "form.cancelled",
        ] {
            assert_eq!(
                st.apply(&ev(kind, serde_json::json!({"sessionID": "ses_1"}))),
                None,
                "{kind} must be a known event"
            );
        }
        assert_eq!(st.feed.unknown_events, 0);

        st.set_dialogs(
            vec![serde_json::json!({"id": "per_1", "action": "bash", "resources": ["ls"]})],
            vec![serde_json::json!({"id": "frm_1", "title": "Q", "fields": []})],
        );
        st.set_jobs(vec![serde_json::json!({
            "kind": "shell", "id": "job_1", "sessionID": "ses_1",
            "status": "running", "command": "ls -la",
            "time": {"started": 1000}
        })]);
        let v = serde_json::to_value(&st.feed).unwrap();
        assert_eq!(v["permissions"][0]["id"], "per_1");
        assert_eq!(v["permissions"][0]["action"], "bash");
        assert_eq!(v["forms"][0]["title"], "Q");
        assert_eq!(v["jobs"][0]["kind"], "shell");
        assert_eq!(v["jobs"][0]["command"], "ls -la");
    }

    #[test]
    fn agent_and_model_selection_events_update_the_pill_and_model_word() {
        let mut st = FeedState::new();
        // Switch from the desktop/TUI: event carries the new value.
        assert_eq!(
            st.apply(&ev(
                "session.agent.selected",
                json!({"sessionID": "ses_1", "agent": "plan", "previous": "build"})
            )),
            None
        );
        assert_eq!(st.feed.agent.as_deref(), Some("plan"));
        assert_eq!(st.feed.unknown_events, 0);
        assert_eq!(
            st.apply(&ev(
                "session.model.selected",
                json!({
                    "sessionID": "ses_1",
                    "model": {"providerID": "radiance-8017", "id": "deepseek-v4.1-flash-1214"},
                    "previous": {"providerID": "radiance-8017", "id": "other"}
                })
            )),
            None
        );
        assert_eq!(
            st.feed.model.as_deref(),
            Some("radiance-8017/deepseek-v4.1-flash-1214")
        );
        // Empty/incomplete payloads never blank the existing value.
        st.apply(&ev("session.agent.selected", json!({"agent": ""})));
        assert_eq!(st.feed.agent.as_deref(), Some("plan"));
        st.apply(&ev("session.model.selected", json!({"model": {"id": ""}})));
        assert_eq!(
            st.feed.model.as_deref(),
            Some("radiance-8017/deepseek-v4.1-flash-1214")
        );
    }

    #[test]
    fn tool_output_preview_allows_long_output() {
        let data = serde_json::json!({"content": [{"type": "text", "text": "o".repeat(2500)}]});
        let (out, truncated) = tool_output_preview(&data);
        let out = out.unwrap();
        // 2000 chars + ellipsis — long enough to be readable, capped for QML.
        assert_eq!(out.chars().count(), 2001);
        assert!(out.ends_with('…'));
        assert!(truncated);
    }

    #[test]
    fn delta_tracking_defers_to_structural() {
        let mut st = FeedState::new();
        // Simulate a baseline already being published (fresh feeds demand
        // a full one first).
        st.feed.structural_dirty = false;
        st.mark_changed(3);
        assert!(st.feed.changed.contains(&3));
        // A structural change supersedes pending deltas.
        st.mark_structural();
        assert!(st.feed.changed.is_empty());
        assert!(st.feed.structural_dirty);
        // Deltas recorded while a full publish is pending are pointless.
        st.mark_changed(1);
        assert!(st.feed.changed.is_empty());
    }

    #[test]
    fn summarize_tool_input_collapses_multiline_commands() {
        let raw = serde_json::json!({
            "command": "for i in 1 2; do\n    echo $i\n  sleep 1\ndone"
        })
        .to_string();
        assert_eq!(summarize_tool_input(&raw), "for i in 1 2; do echo $i sleep 1 done");
    }

    #[test]
    fn long_history_reasoning_is_capped_and_flagged() {
        let part = serde_json::json!({"type": "reasoning", "text": "x".repeat(2501)});
        match part_view_from_json(&part) {
            PartView::Reasoning { text, truncated } => {
                assert!(truncated);
                assert_eq!(text.chars().count(), 2501); // 2500 + ellipsis
                assert!(text.ends_with('…'));
            }
            other => panic!("unexpected {other:?}"),
        }
        // One under the cap: unchanged and unflagged.
        let short = serde_json::json!({"type": "reasoning", "text": "x".repeat(2000)});
        match part_view_from_json(&short) {
            PartView::Reasoning { text, truncated } => {
                assert!(!truncated);
                assert_eq!(text.chars().count(), 2000);
            }
            other => panic!("unexpected {other:?}"),
        }
    }

    #[test]
    fn full_part_text_is_uncapped() {
        let big = "y".repeat(9000);
        let reasoning = serde_json::json!({"type": "reasoning", "text": big});
        assert_eq!(full_part_text(&reasoning).as_deref(), Some(big.as_str()));
        let tool = serde_json::json!({"type": "tool",
            "state": {"output": [{"type": "text", "text": big}]}});
        assert_eq!(full_part_text(&tool).as_deref(), Some(big.as_str()));
        // Non-text parts carry nothing to load.
        let marker = serde_json::json!({"type": "model-switched"});
        assert_eq!(full_part_text(&marker), None);
    }

    #[test]
    fn feed_serializes_for_qml() {
        let mut st = FeedState::new();
        st.apply(&text_delta("msg_1", 0, "hi"));
        let v = serde_json::to_value(&st.feed).unwrap();
        assert_eq!(v["messages"][0]["parts"][0]["kind"], "text");
        assert_eq!(v["messages"][0]["parts"][0]["text"], "hi");
    }

    #[test]
    fn tps_is_generated_tokens_over_generation_time() {
        let tokens = serde_json::from_value::<MessageTokens>(
            json!({"output": 900, "reasoning": 100}),
        )
        .unwrap();
        // 1000 tokens over (5000 - 3000) ms = 500 tok/s.
        let time =
            serde_json::from_value::<MessageTime>(json!({"created": 1000, "firstToken": 3000, "streamed": 5000}))
                .unwrap();
        assert_eq!(compute_tps(Some(&tokens), Some(&time)), Some(500.0));

        // Missing timestamps / tokens / zero output → no speed shown.
        assert_eq!(compute_tps(None, Some(&time)), None);
        assert_eq!(compute_tps(Some(&tokens), None), None);
        let no_tokens = serde_json::from_value::<MessageTokens>(json!({})).unwrap();
        assert_eq!(compute_tps(Some(&no_tokens), Some(&time)), None);
        let fast =
            serde_json::from_value::<MessageTime>(json!({"created": 1, "firstToken": 2, "streamed": 3}))
                .unwrap();
        assert_eq!(compute_tps(Some(&tokens), Some(&fast)), None);
        // Falls back to `created` when there is no first-token marker.
        let no_first =
            serde_json::from_value::<MessageTime>(json!({"created": 1000, "streamed": 3000})).unwrap();
        assert_eq!(compute_tps(Some(&tokens), Some(&no_first)), Some(500.0));
    }

    #[test]
    fn history_carries_tps_and_set_tps_stamps_live_messages() {
        let mut st = FeedState::new();
        let messages: Vec<Message> = vec![serde_json::from_value(json!({
            "id": "msg_a", "type": "assistant",
            "time": {"created": 1000, "firstToken": 2000, "streamed": 4000},
            "tokens": {"output": 500, "reasoning": 0},
            "content": [{"type": "text", "text": "done"}]
        }))
        .unwrap()];
        st.load_history(&messages);
        assert_eq!(st.feed.messages[0].tps, Some(250.0));

        // Live-built messages start without tps; the worker stamps them
        // after fetching the settled message detail.
        let mut st2 = FeedState::new();
        st2.apply(&text_delta("msg_l", 0, "hi"));
        assert_eq!(st2.feed.messages[0].tps, None);
        st2.set_tps("msg_l", 42.5);
        assert_eq!(st2.feed.messages[0].tps, Some(42.5));
        let v = serde_json::to_value(&st2.feed).unwrap();
        assert_eq!(v["messages"][0]["tps"], 42.5);
    }
}