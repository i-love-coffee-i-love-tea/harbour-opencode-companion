//! HTTP + SSE client for the opencode server API.
//!
//! Endpoints used (verified against server 2.4.4, incl. its `/openapi.json`):
//! - `GET  /api/info`                    — server identity / health
//! - `GET  /api/session`                 — session list (`{data:[Session]}`)
//! - `GET  /api/session/{id}/message`    — message history, paginated
//!   (`limit` is capped at 200 server-side; follow `cursor.next` — the
//!   cursor must NOT be combined with `order`, and must be percent-encoded)
//! - `POST /api/session/{id}/prompt`     — send a prompt (`{"text": …}`)
//! - `POST /api/session/{id}/agent`      — switch the agent (`{"agent": …}`;
//!   the plan/build mode switch — the prompt body carries no agent field)
//! - `POST /api/session/{id}/interrupt`  — stop the running turn
//! - `GET  /api/event`                   — SSE event stream
//! - `GET  /api/session/{id}/permission` — pending permission requests
//! - `POST /api/session/{id}/permission/{rid}/reply` — `{"decision": …}`
//! - `GET  /api/session/{id}/form`       — pending forms (agent questions)
//! - `POST /api/session/{id}/form/{fid}/reply` — `{"answer": {…}}` (204 on OK)
//! - `DELETE /api/session/{id}/form/{fid}`      — cancel a form
//!
//! Authentication is HTTP Basic with username `opencode` and the password
//! the server prints at startup (`~/.config/opencode/service.json` on the
//! server machine). The password is never logged.

use std::pin::Pin;

use futures_util::{Stream, StreamExt};
use reqwest::Client as ReqwestClient;
use serde::de::DeserializeOwned;

use crate::sse::{SseParser, SseFrame};
use crate::types::{unwrap_data, EventEnvelope, Message, ServerInfo, Session};

/// The raw SSE byte stream as delivered by `GET /api/event` (before framing).
pub type ByteStream = Pin<Box<dyn Stream<Item = Result<Vec<u8>, String>> + Send>>;

#[derive(Debug, Clone)]
pub struct Client {
    http: ReqwestClient,
    base: String,
    auth: Option<(String, String)>,
}

impl Client {
    /// `base` like `http://192.168.0.226:49374` (no trailing slash).
    pub fn new(base: String, auth: Option<(String, String)>) -> Self {
        Self {
            http: ReqwestClient::new(),
            base: base.trim_end_matches('/').to_string(),
            auth,
        }
    }

    pub fn base(&self) -> &str {
        &self.base
    }

    fn send(&self, builder: reqwest::RequestBuilder) -> reqwest::RequestBuilder {
        match &self.auth {
            Some((user, pass)) => builder.basic_auth(user, Some(pass)),
            None => builder,
        }
    }

    /// GET a path and return the raw JSON envelope (still wrapped in
    /// `{data: …, cursor: …}` where the server sends one).
    async fn get_value(&self, path: &str) -> Result<serde_json::Value, String> {
        let url = format!("{}{path}", self.base);
        let resp = self
            .send(self.http.get(&url))
            .send()
            .await
            .map_err(|e| format!("GET {path}: {e}"))?;
        let status = resp.status();
        if !status.is_success() {
            return Err(format!("GET {path}: HTTP {status}"));
        }
        resp.json()
            .await
            .map_err(|e| format!("GET {path}: bad JSON: {e}"))
    }

    async fn get_json<T: DeserializeOwned>(&self, path: &str) -> Result<T, String> {
        let value = self.get_value(path).await?;
        serde_json::from_value(unwrap_data(value))
            .map_err(|e| format!("GET {path}: unexpected shape: {e}"))
    }

    /// POST a JSON body and require a success status (204 included); the
    /// body of the response is not needed.
    async fn post_status(&self, path: &str, body: &serde_json::Value) -> Result<(), String> {
        let url = format!("{}{path}", self.base);
        let resp = self
            .send(self.http.post(&url).json(body))
            .send()
            .await
            .map_err(|e| format!("POST {path}: {e}"))?;
        let status = resp.status();
        if status.is_success() {
            Ok(())
        } else {
            let text = resp.text().await.unwrap_or_default();
            Err(format!("POST {path}: HTTP {status}: {}", truncate(&text, 200)))
        }
    }

    async fn delete_status(&self, path: &str) -> Result<(), String> {
        let url = format!("{}{path}", self.base);
        let resp = self
            .send(self.http.delete(&url))
            .send()
            .await
            .map_err(|e| format!("DELETE {path}: {e}"))?;
        let status = resp.status();
        if status.is_success() {
            Ok(())
        } else {
            let text = resp.text().await.unwrap_or_default();
            Err(format!("DELETE {path}: HTTP {status}: {}", truncate(&text, 200)))
        }
    }

    /// `GET /api/info` — also serves as the connection test.
    pub async fn info(&self) -> Result<ServerInfo, String> {
        self.get_json("/api/info").await
    }

    /// `GET /api/session` — all sessions known to the server.
    pub async fn list_sessions(&self) -> Result<Vec<Session>, String> {
        self.get_json("/api/session").await
    }

    /// `GET /api/session/{id}/message` — the FULL history of one session.
    ///
    /// The endpoint paginates (server caps `limit` at 200 and returns a
    /// default page otherwise — a long session used to be silently cut).
    /// First page: oldest first (`order=asc`). Following pages: only the
    /// opaque `cursor.next` — the server rejects `order` combined with a
    /// cursor, and the cursor is base64, so it must be percent-encoded.
    pub async fn messages(&self, session_id: &str) -> Result<Vec<Message>, String> {
        const PAGE_LIMIT: usize = 200;
        /// Safety valve: 25 pages = 5000 messages, far beyond any phone chat.
        const MAX_PAGES: usize = 25;
        let base = format!("/api/session/{}/message", urlencode(session_id));
        let mut path = format!("{base}?limit={PAGE_LIMIT}&order=asc");
        let mut out: Vec<Message> = Vec::new();
        let mut last_cursor: Option<String> = None;
        for _ in 0..MAX_PAGES {
            let value = self.get_value(&path).await?;
            // Cursor first: `unwrap_data` consumes the envelope.
            let next = value
                .get("cursor")
                .and_then(|c| c.get("next"))
                .and_then(|n| n.as_str())
                .map(str::to_string);
            let page: Vec<Message> = serde_json::from_value(unwrap_data(value))
                .map_err(|e| format!("GET {base}: unexpected shape: {e}"))?;
            let done = page.is_empty();
            out.extend(page);
            match next {
                // A repeated cursor means the server is stuck — stop rather
                // than loop forever.
                Some(c) if !done && Some(&c) != last_cursor.as_ref() => {
                    last_cursor = Some(c.clone());
                    path = format!("{base}?limit={PAGE_LIMIT}&cursor={}", urlencode(&c));
                }
                _ => break,
            }
        }
        Ok(out)
    }

    /// `GET /api/session/{id}/message/{messageID}` — one message with full
    /// detail (tokens, timing). Used to stamp generation speed onto a live
    /// message once its turn has ended; the event stream never carries
    /// per-message token counts.
    pub async fn message(&self, session_id: &str, message_id: &str) -> Result<Message, String> {
        let path = format!(
            "/api/session/{}/message/{}",
            urlencode(session_id),
            urlencode(message_id)
        );
        self.get_json(&path).await
    }

    /// `GET /api/session/{id}` — session info. `data.location.directory`
    /// is the project path; `data.tokens` the cumulative usage.
    pub async fn session_info(&self, session_id: &str) -> Result<serde_json::Value, String> {
        self.get_json(&format!("/api/session/{}", urlencode(session_id)))
            .await
    }

    /// `GET /api/session/{id}/context` — the messages that make up the
    /// current context window. Assistant entries carry their settled token
    /// usage, so the last settled one gives the live context size.
    pub async fn context(&self, session_id: &str) -> Result<Vec<serde_json::Value>, String> {
        self.get_json(&format!("/api/session/{}/context", urlencode(session_id)))
            .await
    }

    /// `GET /api/experimental/job?sessionID=…&status=running` — the
    /// background processes owned by a session: `Job.Shell` (kind "shell")
    /// and `Job.Subagent` (kind "subagent", with `childSessionID`/`agent`/
    /// `description`). Passed through as raw JSON — new job kinds (image,
    /// video, …) render generically instead of breaking the client. Shells
    /// are deleted shortly after they exit, so this list IS the running
    /// view; there is no history here by design.
    pub async fn jobs(&self, session_id: &str) -> Result<Vec<serde_json::Value>, String> {
        let path = format!(
            "/api/experimental/job?sessionID={}&status=running",
            urlencode(session_id)
        );
        self.get_json(&path).await
    }

    /// `GET /api/shell/{id}/output` — accumulated output of one shell.
    /// The response `data` is `{output, cursor, size, truncated}`; only the
    /// text is relevant here (a very long run is capped client-side by the
    /// QML viewer).
    pub async fn shell_output(&self, shell_id: &str) -> Result<String, String> {
        let path = format!("/api/shell/{}/output", urlencode(shell_id));
        let value = self.get_value(&path).await?;
        Ok(unwrap_data(value)
            .get("output")
            .and_then(|o| o.as_str())
            .unwrap_or("")
            .to_string())
    }

    /// `GET /api/session/{id}/permission` — pending permission requests
    /// (server schema `Permission.Request`; passed through as raw JSON so
    /// new server fields never break the client).
    pub async fn permissions(&self, session_id: &str) -> Result<Vec<serde_json::Value>, String> {
        self.get_json(&format!("/api/session/{}/permission", urlencode(session_id)))
            .await
    }

    /// `POST …/permission/{requestID}/reply` — `decision` is one of
    /// `once` | `always` | `reject`; `message` is an optional note.
    pub async fn reply_permission(
        &self,
        session_id: &str,
        request_id: &str,
        decision: &str,
        message: Option<&str>,
    ) -> Result<(), String> {
        if !matches!(decision, "once" | "always" | "reject") {
            return Err(format!("invalid permission decision {decision:?}"));
        }
        let mut body = serde_json::json!({"decision": decision});
        if let Some(m) = message {
            body["message"] = serde_json::json!(m);
        }
        self.post_status(
            &format!(
                "/api/session/{}/permission/{}/reply",
                urlencode(session_id),
                urlencode(request_id)
            ),
            &body,
        )
        .await
    }

    /// `GET /api/session/{id}/form` — pending forms (agent questions,
    /// server schema `Form.Info`; passed through as raw JSON).
    pub async fn forms(&self, session_id: &str) -> Result<Vec<serde_json::Value>, String> {
        self.get_json(&format!("/api/session/{}/form", urlencode(session_id)))
            .await
    }

    /// `POST …/form/{formID}/reply` — `answer` maps field keys to values
    /// (string / number / boolean / array-of-string per `Form.Value`).
    pub async fn reply_form(
        &self,
        session_id: &str,
        form_id: &str,
        answer: &serde_json::Value,
    ) -> Result<(), String> {
        self.post_status(
            &format!(
                "/api/session/{}/form/{}/reply",
                urlencode(session_id),
                urlencode(form_id)
            ),
            &serde_json::json!({"answer": answer}),
        )
        .await
    }

    /// `DELETE …/form/{formID}` — cancel a pending form.
    pub async fn cancel_form(&self, session_id: &str, form_id: &str) -> Result<(), String> {
        self.delete_status(&format!(
            "/api/session/{}/form/{}",
            urlencode(session_id),
            urlencode(form_id)
        ))
        .await
    }

    /// `POST /api/session/{id}/prompt` — send a user prompt.
    pub async fn send_prompt(&self, session_id: &str, text: &str) -> Result<(), String> {
        let url = format!("{}/api/session/{}/prompt", self.base, urlencode(session_id));
        let resp = self
            .send(self.http.post(&url).json(&serde_json::json!({"text": text})))
            .send()
            .await
            .map_err(|e| format!("prompt: {e}"))?;
        let status = resp.status();
        if status.is_success() {
            Ok(())
        } else {
            let body = resp.text().await.unwrap_or_default();
            Err(format!("prompt: HTTP {status}: {}", truncate(&body, 200)))
        }
    }

    /// `POST /api/session/{id}/agent` — switch the session's primary agent
    /// (opencode's "plan"/"build" modes). The switch applies to the session
    /// from the next prompt on — the prompt body itself carries no agent.
    pub async fn switch_agent(&self, session_id: &str, agent: &str) -> Result<(), String> {
        self.post_status(
            &format!("/api/session/{}/agent", urlencode(session_id)),
            &serde_json::json!({"agent": agent}),
        )
        .await
    }

    /// `POST /api/session/{id}/interrupt` — stop the running turn.
    pub async fn interrupt(&self, session_id: &str) -> Result<(), String> {
        let url = format!("{}/api/session/{}/interrupt", self.base, urlencode(session_id));
        let resp = self
            .send(self.http.post(&url))
            .send()
            .await
            .map_err(|e| format!("interrupt: {e}"))?;
        let status = resp.status();
        if status.is_success() {
            Ok(())
        } else {
            Err(format!("interrupt: HTTP {status}"))
        }
    }

    /// `GET /api/event` — the live event stream as raw byte chunks.
    ///
    /// The stream is expected to stay open; a dropped connection surfaces as
    /// `Err` from the stream so the caller can reconnect.
    pub async fn event_stream(&self) -> Result<ByteStream, String> {
        let url = format!("{}/api/event", self.base);
        let resp = self
            .send(self.http.get(&url))
            .send()
            .await
            .map_err(|e| format!("event stream: {e}"))?;
        if !resp.status().is_success() {
            return Err(format!("event stream: HTTP {}", resp.status()));
        }
        Ok(Box::pin(resp.bytes_stream().map(|chunk| {
            chunk
                .map_err(|e| format!("event stream: {e}"))
                .map(|bytes| bytes.to_vec())
        })))
    }
}

/// Drive [`Client::event_stream`] through the SSE parser: yields one
/// [`EventEnvelope`] per complete `data:` frame. Frames that are not valid
/// JSON are logged and skipped (a server we only half understand still
/// works).
pub async fn events(client: &Client) -> Result<impl Stream<Item = Result<EventEnvelope, String>>, String> {
    let stream = client.event_stream().await?;
    Ok(futures_util::stream::unfold(
        (stream, SseParser::new(), std::collections::VecDeque::<SseFrame>::new()),
        |(mut stream, mut parser, mut frames)| async move {
            loop {
                if let Some(frame) = frames.pop_front() {
                    return Some((parse_envelope(frame), (stream, parser, frames)));
                }
                match futures_util::StreamExt::next(&mut stream).await {
                    Some(Ok(bytes)) => {
                        parser.feed(&bytes, &mut frames);
                    }
                    Some(Err(e)) => return Some((Err(e), (stream, parser, frames))),
                    None => return None,
                }
            }
        },
    ))
}

/// Turn one SSE frame into an [`EventEnvelope`].
///
/// Contract exercised by the tests below: unknown event types and extra
/// fields pass through (forward compatibility); `data` is an opaque
/// `serde_json::Value`; anything that is not a JSON object with a `type`
/// errors — [`events`] yields the error inline so the worker can log and
/// skip the frame without dropping the stream.
fn parse_envelope(frame: SseFrame) -> Result<EventEnvelope, String> {
    serde_json::from_str(&frame.data).map_err(|e| {
        let preview = truncate(&frame.data, 120);
        format!("event frame not JSON ({e}): {preview}")
    })
}

fn urlencode(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for b in s.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(b as char)
            }
            _ => out.push_str(&format!("%{b:02X}")),
        }
    }
    out
}

fn truncate(s: &str, limit: usize) -> String {
    if s.chars().count() <= limit {
        return s.to_string();
    }
    let cut: String = s.chars().take(limit).collect();
    format!("{cut}…")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn frame(data: &str) -> SseFrame {
        SseFrame {
            data: data.to_string(),
        }
    }

    fn envelope(json: serde_json::Value) -> Result<EventEnvelope, String> {
        parse_envelope(frame(&json.to_string()))
    }

    // ---- urlencode ----

    #[test]
    fn urlencode_keeps_safe_chars() {
        assert_eq!(urlencode("ses_abc-1.2~3"), "ses_abc-1.2~3");
        assert_eq!(urlencode("a/b c"), "a%2Fb%20c");
    }

    #[test]
    fn urlencode_escapes_base64_cursors() {
        // The message-pagination cursor is base64 and must not reach the
        // server raw.
        assert_eq!(urlencode("ab+c/d=="), "ab%2Bc%2Fd%3D%3D");
    }

    // ---- truncate (backs every error preview) ----

    #[test]
    fn truncate_keeps_strings_at_or_under_limit() {
        assert_eq!(truncate("", 5), "");
        assert_eq!(truncate("abc", 3), "abc");
    }

    #[test]
    fn truncate_counts_chars_not_bytes() {
        // Error previews must never cut mid-UTF-8 character (a byte-based
        // cut would split "ä" and produce invalid output).
        assert_eq!(truncate("äääää", 3), "äää…");
        assert_eq!(truncate("hello", 0), "…");
        let t = truncate(&"x".repeat(500), 200);
        assert_eq!(t.chars().count(), 201); // 200 kept + the ellipsis
        assert!(t.ends_with('…'));
    }

    // ---- parse_envelope ----

    #[test]
    fn parse_envelope_full_live_frame() {
        // Exact shape delivered by server 2.4.4, including fields the
        // client does not model (location, durable) — they must be ignored,
        // not rejected.
        let e = parse_envelope(frame(concat!(
            r#"{"id":"evt_01","created":1733600000000,"type":"session.text.delta","#,
            r#""location":{"directory":"/home/u/proj"},"durable":{"aggregateID":"ses_1","seq":7},"#,
            r#""data":{"sessionID":"ses_1","assistantMessageID":"msg_1","ordinal":0,"delta":"hallo"}}"#,
        )))
        .unwrap();
        assert_eq!(e.id, "evt_01");
        assert_eq!(e.created, Some(1733600000000));
        assert_eq!(e.kind, "session.text.delta");
        assert_eq!(e.session_id(), Some("ses_1"));
        assert_eq!(e.assistant_message_id(), Some("msg_1"));
        assert_eq!(e.ordinal(), Some(0));
        assert_eq!(e.delta(), Some("hallo"));
        assert_eq!(e.final_text(), None);
        assert_eq!(e.call_id(), None);
    }

    #[test]
    fn parse_envelope_minimal_frame_gets_defaults() {
        // A frame carrying only the discriminator: every other field falls
        // back to its serde default and the accessors answer None instead
        // of panicking — the worker must survive partial frames.
        let e = parse_envelope(frame(r#"{"type":"server.connected"}"#)).unwrap();
        assert_eq!(e.id, "");
        assert_eq!(e.created, None);
        assert_eq!(e.kind, "server.connected");
        assert_eq!(e.session_id(), None);
        assert_eq!(e.assistant_message_id(), None);
        assert_eq!(e.delta(), None);
        assert_eq!(e.final_text(), None);
        assert_eq!(e.ordinal(), None);
        assert_eq!(e.call_id(), None);
    }

    #[test]
    fn parse_envelope_unknown_event_type_passes_through() {
        // Forward compatibility: a future server event type still parses —
        // the worker dispatches on `kind` and ignores what it doesn't know.
        let e = envelope(serde_json::json!({
            "type": "session.exotic.future.event",
            "data": {"sessionID": "ses_1", "something": [1, 2, 3]},
        }))
        .unwrap();
        assert_eq!(e.kind, "session.exotic.future.event");
        assert_eq!(e.session_id(), Some("ses_1"));
    }

    #[test]
    fn parse_envelope_accepts_any_data_payload() {
        // `data` is a pass-through Value: objects, arrays, strings and null
        // all deserialize; interpretation happens per event type downstream.
        for payload in [
            serde_json::json!({"sessionID": "s", "text": "final"}),
            serde_json::json!([1, 2]),
            serde_json::json!("just a string"),
            serde_json::json!(null),
        ] {
            let e = envelope(serde_json::json!({"type": "x", "data": payload})).unwrap();
            assert_eq!(e.kind, "x");
        }
    }

    #[test]
    fn parse_envelope_utf8_round_trips() {
        // Raw UTF-8 and \u-escaped JSON (incl. a surrogate pair) must yield
        // identical deltas — streamed text is arbitrary user/agent content.
        let raw = parse_envelope(frame(
            r#"{"type":"session.text.delta","data":{"delta":"äöü 🦀漢字"}}"#,
        ))
        .unwrap();
        assert_eq!(raw.delta(), Some("äöü 🦀漢字"));
        let escaped = parse_envelope(frame(
            r#"{"type":"session.text.delta","data":{"delta":"\u00e4\u00f6\u00fc \ud83e\udd80\u6f22\u5b57"}}"#,
        ))
        .unwrap();
        assert_eq!(escaped.delta(), raw.delta());
    }

    #[test]
    fn parse_envelope_rejects_malformed_json_with_bounded_preview() {
        // Bad frames are logged and skipped by the worker; the error must
        // name the problem and carry a preview bounded at 120 chars.
        let err = parse_envelope(frame("{not json at all")).unwrap_err();
        assert!(err.contains("event frame not JSON"), "{err}");

        let err = parse_envelope(frame(&"x".repeat(500))).unwrap_err();
        assert!(err.contains(&"x".repeat(120)), "preview missing: {err}");
        assert!(
            !err.contains(&"x".repeat(121)),
            "preview not truncated: {err}"
        );
        assert!(err.ends_with('…'), "preview must end with ellipsis: {err}");
    }

    #[test]
    fn parse_envelope_rejects_non_object_frames() {
        // Scalars, arrays and truncated JSON are not envelopes: error (and
        // the stream continues) rather than fabricate an empty event.
        for body in ["", "null", "42", "\"text\"", "[1,2]", "{\"type\""] {
            assert!(
                parse_envelope(frame(body)).is_err(),
                "frame {body:?} must not parse as an envelope"
            );
        }
    }

    #[test]
    fn parse_envelope_requires_a_type() {
        // `type` is the discriminator and has no default: without it the
        // frame cannot be dispatched, so it errors instead of masquerading
        // as some kind of event.
        let err = parse_envelope(frame(r#"{"id":"evt_1"}"#)).unwrap_err();
        assert!(err.contains("type"), "{err}");
    }

    #[test]
    fn parse_envelope_hard_errors_on_wrong_scalar_types() {
        // Modeled fields stay strict: a non-numeric `created` is a hard
        // error (silently dropping the timestamp would hide server drift).
        assert!(parse_envelope(frame(r#"{"type":"x","created":"abc"}"#)).is_err());
        assert!(parse_envelope(frame(r#"{"type":"x","id":42}"#)).is_err());
    }

    #[test]
    fn parse_envelope_data_fields_stay_lenient() {
        // ...while wrong types *inside* the opaque `data` payload never
        // error: the accessors answer None and the row layer copes.
        let e = parse_envelope(frame(
            r#"{"type":"x","data":{"ordinal":"0","delta":5,"sessionID":true}}"#,
        ))
        .unwrap();
        assert_eq!(e.ordinal(), None);
        assert_eq!(e.delta(), None);
        assert_eq!(e.session_id(), None);
    }

    // ---- wire pipeline: the pure half of events() ----

    #[test]
    fn wire_stream_becomes_envelopes() {
        // Raw wire bytes -> SseFrames -> envelopes, exactly what events()
        // does per chunk. Fed in three TCP-style pieces that split the
        // stream at its nastiest spots: between a data line and the blank
        // line that dispatches it, and inside a multi-line frame. One bad
        // frame must yield a lone Err without poisoning its neighbours.
        let wire = concat!(
            ": heartbeat\n\n",
            "data: {\"type\":\"session.idle\",\"data\":{\"sessionID\":\"ses_1\"}}\n\n",
            ": heartbeat\n",
            "data: {\"type\":\"session.text.delta\",\n",
            "data: \"data\":{\"sessionID\":\"ses_1\",\"assistantMessageID\":\"msg_1\",\"ordinal\":0,\"delta\":\"done\"}}\n\n",
            "data: not-json\n\n",
        );
        let end_of_first_line =
            wire.find("\"sessionID\":\"ses_1\"}}\n").map(|i| i + 22).unwrap();
        let mid_multiline = wire.find("assistantMessageID").unwrap();
        let mut parser = SseParser::new();
        let mut out = std::collections::VecDeque::new();
        parser.feed(wire[..end_of_first_line].as_bytes(), &mut out);
        assert!(out.is_empty(), "dispatch waits for the blank line");
        parser.feed(wire[end_of_first_line..mid_multiline].as_bytes(), &mut out);
        assert_eq!(out.len(), 1, "the idle frame dispatches on its blank line");
        parser.feed(wire[mid_multiline..].as_bytes(), &mut out);
        let frames: Vec<_> = out.into_iter().collect();
        assert_eq!(frames.len(), 3, "heartbeats and blank lines emit nothing");
        let results: Vec<_> = frames.into_iter().map(parse_envelope).collect();

        let idle = results[0].as_ref().unwrap();
        assert_eq!(idle.kind, "session.idle");
        assert_eq!(idle.session_id(), Some("ses_1"));

        let delta = results[1].as_ref().unwrap();
        assert_eq!(delta.kind, "session.text.delta");
        assert_eq!(delta.delta(), Some("done"));
        assert_eq!(delta.assistant_message_id(), Some("msg_1"));

        assert!(results[2].is_err(), "the bad frame errors on its own");
    }
}