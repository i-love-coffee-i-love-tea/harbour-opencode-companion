//! HTTP + SSE client for the opencode server API.
//!
//! Endpoints used (verified against server 2.4.4, incl. its `/openapi.json`):
//! - `GET  /api/info`                    — server identity / health
//! - `POST /api/pair`                    — create a short-lived pairing code
//! - `GET  /auth/connect/{code}`         — redeem a pairing code for a token
//! - `GET  /api/experimental/session/stats` — aggregate usage statistics
//! - `GET  /api/session`                 — session list (`{data:[Session]}`)
//! - `POST /api/session`                 — create a session at a directory
//! - `PATCH /api/session/{id}`           — rename (`{"title": …}`)
//! - `DELETE /api/session/{id}`          — delete a session (children too)
//! - `GET  /api/session/{id}/message`    — message history, paginated
//!   (`limit` is capped at 200 server-side; follow `cursor.next` — the
//!   cursor must NOT be combined with `order`, and must be percent-encoded)
//! - `POST /api/session/{id}/prompt`     — send a prompt (`{"text": …}`)
//! - `POST /api/session/{id}/agent`      — switch the agent (`{"agent": …}`;
//!   the plan/build mode switch — the prompt body carries no agent field)
//! - `POST /api/session/{id}/model`      — switch the model
//!   (`{"model": {"providerID", "id", "variant"?}}`, 204)
//! - `GET  /api/model`                   — models at a location
//!   (`location[directory]=…` → `{location, data: [Model.Info]}`)
//! - `POST /api/session/{id}/compact`    — queue a compaction summary
//! - `GET  /api/session/{id}/diff`       — per-file diffs of the session's
//!   turns (`{data: [FileDiff.Info]}`: file, patch, additions, deletions, status)
//! - `GET  /api/session/{id}/context/usage` — context-window usage (meter)
//! - `GET  /api/experimental/automation` — scheduled jobs (automations page)
//! - `GET  /api/vcs` `/api/vcs/status` `/api/vcs/diff` — project branch,
//!   dirty files and working-tree diffs (`location[directory]=…` queries)
//! - `GET  /api/project`                 — projects known to the server (bare array)
//! - `GET  /api/permission/saved`        — saved "always allow" permissions
//!   (`projectID` query → `{data: [PermissionSaved.Info]}`)
//! - `DELETE /api/permission/saved/{id}` — revoke a saved permission
//! - `POST /api/session/{id}/interrupt`  — stop the running turn
//! - `POST /api/session/{id}/background` — move active foreground
//!   backgroundable tools (running shells) into background observation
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

/// Half-dead servers (sleeping laptop, flaky wifi) must not be able to park
/// a request forever: TCP connect is bounded, every unary call carries a
/// whole-request timeout. The event stream is exempt from the request
/// timeout and instead watched with [`EVENT_IDLE_TIMEOUT`].
const CONNECT_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(10);
const REQUEST_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(30);
pub const EVENT_IDLE_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(90);

impl Client {
    /// `base` like `http://192.168.0.226:49374` (no trailing slash).
    pub fn new(base: String, auth: Option<(String, String)>) -> Self {
        let http = ReqwestClient::builder()
            .connect_timeout(CONNECT_TIMEOUT)
            .build()
            .unwrap_or_else(|_| ReqwestClient::new());
        Self {
            http,
            base: base.trim_end_matches('/').to_string(),
            auth,
        }
    }

    pub fn base(&self) -> &str {
        &self.base
    }

    /// Attach credentials only — for long-lived requests (the event stream)
    /// that must not inherit the unary request timeout.
    fn authed(&self, builder: reqwest::RequestBuilder) -> reqwest::RequestBuilder {
        match &self.auth {
            Some((user, pass)) => builder.basic_auth(user, Some(pass)),
            None => builder,
        }
    }

    /// Every unary call: credentials + whole-request timeout.
    fn send(&self, builder: reqwest::RequestBuilder) -> reqwest::RequestBuilder {
        self.authed(builder).timeout(REQUEST_TIMEOUT)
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

    /// Redeem a `/auth/connect/<code>` pairing link and return its token.
    /// JSON clients receive the token directly instead of a browser cookie.
    pub async fn redeem_pairing_code(&self, code: &str) -> Result<String, String> {
        let path = format!("/auth/connect/{}", urlencode(code));
        let url = format!("{}{path}", self.base);
        let resp = self
            .send(
                self.http
                    .get(&url)
                    .header(reqwest::header::ACCEPT, "application/json"),
            )
            .send()
            .await
            .map_err(|e| format!("GET {path}: {e}"))?;
        let status = resp.status();
        if !status.is_success() {
            let text = resp.text().await.unwrap_or_default();
            if status == reqwest::StatusCode::UNAUTHORIZED {
                let message = serde_json::from_str::<serde_json::Value>(&text)
                    .ok()
                    .and_then(|value| {
                        value
                            .get("message")
                            .and_then(serde_json::Value::as_str)
                            .map(str::to_string)
                    })
                    .filter(|message| !message.is_empty());
                if let Some(message) = message {
                    return Err(message);
                }
            }
            return Err(format!("GET {path}: HTTP {status}: {}", truncate(&text, 200)));
        }
        let value: serde_json::Value = resp
            .json()
            .await
            .map_err(|e| format!("GET {path}: bad JSON: {e}"))?;
        value
            .get("token")
            .and_then(|v| v.as_str())
            .map(str::to_string)
            .ok_or_else(|| format!("GET {path}: response has no token"))
    }

    /// Aggregate session activity, token usage, and tool reliability.
    pub async fn stats(&self) -> Result<crate::stats::Stats, String> {
        self.get_json("/api/experimental/session/stats?tools=detail")
            .await
    }

    /// `GET /api/experimental/automation` — all automation jobs of the
    /// server (`{id, name, directory, trigger, action, status, nextDueAt,
    /// runCount, lastRunAt, lastOutcome, lastOutput, …}`). Kept as raw
    /// JSON: the trigger/action variants are rendered straight from it.
    pub async fn list_automations(&self) -> Result<Vec<serde_json::Value>, String> {
        self.get_json("/api/experimental/automation").await
    }

    /// `GET /api/vcs?location[directory]=…` — repository info of the
    /// project that owns a directory: `{provider, branch:{current, default}}`.
    pub async fn vcs_info(&self, directory: &str) -> Result<serde_json::Value, String> {
        self.get_json(&format!("/api/vcs?location[directory]={}", urlencode(directory)))
            .await
    }

    /// `GET /api/vcs/status?…` — the project's dirty files
    /// (`[{file, additions, deletions, status}]`; empty when the tree is clean).
    pub async fn vcs_status(&self, directory: &str) -> Result<Vec<serde_json::Value>, String> {
        self.get_json(&format!(
            "/api/vcs/status?location[directory]={}",
            urlencode(directory)
        ))
        .await
    }

    /// `GET /api/vcs/diff?…mode=working&context=3` — per-file working-tree
    /// diffs in the same `FileDiff.Info` shape as the session diff (`more`
    /// marks server-truncated patches). The server answers 404 when there
    /// is nothing to show — mapped here to an empty list.
    pub async fn vcs_diff(&self, directory: &str) -> Result<Vec<serde_json::Value>, String> {
        let path = format!(
            "/api/vcs/diff?location[directory]={}&mode=working&context=3",
            urlencode(directory)
        );
        match self.get_value(&path).await {
            Ok(v) => serde_json::from_value(unwrap_data(v))
                .map_err(|e| format!("GET {path}: unexpected shape: {e}")),
            Err(e) if e.contains("404") => Ok(Vec::new()),
            Err(e) => Err(e),
        }
    }

    /// `GET /api/experimental/session/{id}/context/usage` — context-window
    /// usage of one session (`window.{measured,limit,compactionTrigger,
    /// reserve}`, `compacted`, `compactionCount`, `cache`, `estimatedTotal`).
    /// Raw JSON for the chat's usage meter.
    pub async fn context_usage(&self, session_id: &str) -> Result<serde_json::Value, String> {
        self.get_json(&format!(
            "/api/experimental/session/{}/context/usage",
            urlencode(session_id)
        ))
        .await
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

    /// `POST /api/session/{id}/model` — switch the session's model
    /// (`Model.Ref`: `providerID` + `id`, optional `variant`). 204 on OK.
    pub async fn switch_model(
        &self,
        session_id: &str,
        provider_id: &str,
        model_id: &str,
        variant: Option<&str>,
    ) -> Result<(), String> {
        let mut model = serde_json::json!({"providerID": provider_id, "id": model_id});
        if let Some(v) = variant.filter(|v| !v.is_empty()) {
            model["variant"] = serde_json::json!(v);
        }
        self.post_status(
            &format!("/api/session/{}/model", urlencode(session_id)),
            &serde_json::json!({"model": model}),
        )
        .await
    }

    /// `GET /api/model?location[directory]=…` — chat-capable models at a
    /// location (`Model.Info`: `id`, `providerID`, `name`, `variants[]`, …).
    /// Kept as raw JSON: unknown fields never break the picker.
    pub async fn list_models(&self, directory: &str) -> Result<Vec<serde_json::Value>, String> {
        let path = format!("/api/model?location[directory]={}", urlencode(directory));
        let value = self.get_value(&path).await?;
        Ok(unwrap_data(value)
            .as_array()
            .map(|a| a.to_vec())
            .unwrap_or_default())
    }

    /// `POST /api/session` — create a session at the given directory.
    /// Returns the new session's id; `data.location.directory` etc. are
    /// ignored here (the caller refetches the session list).
    pub async fn create_session(&self, directory: &str) -> Result<String, String> {
        let url = format!("{}/api/session", self.base);
        let resp = self
            .send(self.http.post(&url).json(&serde_json::json!({
                "location": {"directory": directory}
            })))
            .send()
            .await
            .map_err(|e| format!("create session: {e}"))?;
        let status = resp.status();
        if !status.is_success() {
            let text = resp.text().await.unwrap_or_default();
            return Err(format!("create session: HTTP {status}: {}", truncate(&text, 200)));
        }
        let value: serde_json::Value = resp
            .json()
            .await
            .map_err(|e| format!("create session: bad JSON: {e}"))?;
        unwrap_data(value)
            .get("id")
            .and_then(|i| i.as_str())
            .map(str::to_string)
            .ok_or_else(|| "create session: response has no id".to_string())
    }

    /// `PATCH /api/session/{id}` — rename (`{"title": …}`; the v2 spec has
    /// no separate rename route).
    pub async fn rename_session(&self, session_id: &str, title: &str) -> Result<(), String> {
        let path = format!("/api/session/{}", urlencode(session_id));
        let url = format!("{}{path}", self.base);
        let resp = self
            .send(self.http.patch(&url).json(&serde_json::json!({"title": title})))
            .send()
            .await
            .map_err(|e| format!("PATCH {path}: {e}"))?;
        let status = resp.status();
        if status.is_success() {
            Ok(())
        } else {
            let text = resp.text().await.unwrap_or_default();
            Err(format!("PATCH {path}: HTTP {status}: {}", truncate(&text, 200)))
        }
    }

    /// `DELETE /api/session/{id}` — delete a session (and its children).
    pub async fn delete_session(&self, session_id: &str) -> Result<(), String> {
        self.delete_status(&format!("/api/session/{}", urlencode(session_id)))
            .await
    }

    /// `POST /api/session/{id}/compact` — queue a compaction summary of the
    /// session's history before the next model call.
    pub async fn compact_session(&self, session_id: &str) -> Result<(), String> {
        self.post_status(
            &format!("/api/session/{}/compact", urlencode(session_id)),
            &serde_json::json!({}),
        )
        .await
    }

    /// `GET /api/project` — projects known to the server (bare array of
    /// `{id, canonical, name?}`).
    pub async fn list_projects(&self) -> Result<Vec<serde_json::Value>, String> {
        let value = self.get_value("/api/project").await?;
        Ok(unwrap_data(value)
            .as_array()
            .map(|a| a.to_vec())
            .unwrap_or_default())
    }

    /// `GET /api/permission/saved?projectID=…` — saved "always allow"
    /// permissions of one project (`PermissionSaved.Info`: id, projectID,
    /// action, resource, time{created,updated}).
    pub async fn saved_permissions(&self, project_id: &str) -> Result<Vec<serde_json::Value>, String> {
        let path = format!("/api/permission/saved?projectID={}", urlencode(project_id));
        self.get_json(&path).await
    }

    /// `DELETE /api/permission/saved/{id}` — revoke a saved permission.
    pub async fn remove_saved_permission(&self, id: &str) -> Result<(), String> {
        self.delete_status(&format!("/api/permission/saved/{}", urlencode(id)))
            .await
    }

    /// `GET /api/session/{id}/diff?context=3` — per-file diffs of the
    /// session's turns (`FileDiff.Info`: file, patch, additions, deletions,
    /// status). `context=3` limits each hunk to three unchanged lines around
    /// every change — omitting it makes the server return FULL-FILE patches,
    /// which drown the diff view in unchanged lines.
    pub async fn session_diff(&self, session_id: &str) -> Result<Vec<serde_json::Value>, String> {
        self.get_json(&format!("/api/session/{}/diff?context=3", urlencode(session_id)))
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

    /// `POST /api/session/{id}/background` — move the session's active
    /// foreground backgroundable tools (running shell commands, …) into
    /// background observation, so the turn stops blocking on them. An
    /// idle session is a no-op (204). 204 on success.
    pub async fn background_session(&self, session_id: &str) -> Result<(), String> {
        self.post_status(
            &format!("/api/session/{}/background", urlencode(session_id)),
            &serde_json::json!({}),
        )
        .await
    }

    /// `GET /api/event` — the live event stream as raw byte chunks.
    ///
    /// The stream is expected to stay open; a dropped connection surfaces as
    /// `Err` from the stream so the caller can reconnect.
    pub async fn event_stream(&self) -> Result<ByteStream, String> {
        let url = format!("{}/api/event", self.base);
        let resp = self
            .authed(self.http.get(&url))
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
                // Idle detection: the server heartbeats well below
                // EVENT_IDLE_TIMEOUT, so silence that long means the
                // connection died without a TCP close — yield Err and let
                // the worker reconnect.
                let next = tokio::time::timeout(
                    EVENT_IDLE_TIMEOUT,
                    futures_util::StreamExt::next(&mut stream),
                )
                .await;
                match next {
                    Ok(Some(Ok(bytes))) => {
                        parser.feed(&bytes, &mut frames);
                    }
                    Ok(Some(Err(e))) => return Some((Err(e), (stream, parser, frames))),
                    Ok(None) => return None,
                    Err(_) => {
                        return Some((
                            Err(format!(
                                "event stream idle for {}s",
                                EVENT_IDLE_TIMEOUT.as_secs()
                            )),
                            (stream, parser, frames),
                        ));
                    }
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
}#[cfg(test)]
mod ext_tests {
    use std::sync::Arc;
    use std::sync::Mutex as StdMutex;

    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    /// Captured request: method + path (with query) + body.
    #[derive(Clone, Debug)]
    pub struct Hit {
        pub method: String,
        pub path: String,
        pub body: String,
    }

    /// Tiny HTTP/1.0 test server: replies with the canned status/body per
    /// route prefix and records every request the client makes.
    pub struct MockServer {
        pub hits: Arc<StdMutex<Vec<Hit>>>,
        pub addr: String,
    }

    pub fn spawn_mock(routes: Vec<(&'static str, u16, &'static str)>) -> MockServer {
        let hits = Arc::new(StdMutex::new(Vec::new()));
        let hits2 = hits.clone();
        let addr_cell = Arc::new(StdMutex::new(String::new()));
        let addr2 = addr_cell.clone();
        let routes: Vec<(&'static str, u16, String)> = routes
            .into_iter()
            .map(|(p, s, b)| (p, s, b.to_string()))
            .collect();
        std::thread::spawn(move || {
            let rt = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .unwrap();
            rt.block_on(async move {
                let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
                *addr2.lock().unwrap() = listener.local_addr().unwrap().to_string();
                loop {
                    let Ok((mut sock, _)) = listener.accept().await else { break };
                    let mut buf = vec![0u8; 8192];
                    let n = sock.read(&mut buf).await.unwrap_or(0);
                    let raw = String::from_utf8_lossy(&buf[..n]).to_string();
                    let mut lines = raw.split("\r\n");
                    let first = lines.next().unwrap_or("");
                    let mut parts = first.split(' ');
                    let method = parts.next().unwrap_or("").to_string();
                    let path = parts.next().unwrap_or("").to_string();
                    let mut body = String::new();
                    let mut content_len = 0usize;
                    for l in lines.clone() {
                        if l.is_empty() { break }
                        if let Some(rest) = l.to_lowercase().strip_prefix("content-length:") {
                            content_len = rest.trim().parse().unwrap_or(0);
                        }
                    }
                    let header_end = raw.find("\r\n\r\n").map(|i| i + 4).unwrap_or(raw.len());
                    body = raw[header_end..].to_string();
                    // content may arrive in more than one read
                    while body.len() < content_len {
                        let m = sock.read(&mut buf).await.unwrap_or(0);
                        if m == 0 { break }
                        body.push_str(&String::from_utf8_lossy(&buf[..m]));
                    }
                    hits2.lock().unwrap().push(Hit { method: method.clone(), path: path.clone(), body });
                    let (status, resp) = routes
                        .iter()
                        .find(|(p, _, _)| path.starts_with(*p))
                        .map(|(_, s, b)| (*s, b.as_str()))
                        .unwrap_or((404, "not found"));
                    let out = if resp.is_empty() {
                        format!("HTTP/1.1 {status} X\r\nContent-Length: 0\r\n\r\n")
                    } else {
                        format!("HTTP/1.1 {status} X\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{resp}", resp.len())
                    };
                    let _ = sock.write_all(out.as_bytes()).await;
                }
            });
        });
        // wait for the listener to be ready
        for _ in 0..200 {
            let a = addr_cell.lock().unwrap().clone();
            if !a.is_empty() {
                return MockServer { hits, addr: a };
            }
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        panic!("mock server did not start");
    }

    #[test]
    fn ext_models_switch_model() {
        let m = spawn_mock(vec![(
            "/api/model",
            200,
            "{\"location\":{\"directory\":\"/x\"},\"data\":[{\"id\":\"m1\",\"providerID\":\"p1\",\"name\":\"M1\",\"variants\":[{\"id\":\"low\"}],\"enabled\":true}]}",
        ), (
            "/api/session/ses_1/model",
            204,
            "",
        )]);
        let c = crate::Client::new(format!("http://{}", m.addr), None);
        let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
        rt.block_on(async {
            let models = c.list_models("/x").await.unwrap();
            assert_eq!(models.len(), 1);
            assert_eq!(models[0]["id"], "m1");
            c.switch_model("ses_1", "p1", "m1", None).await.unwrap();
            c.switch_model("ses_1", "p1", "m1", Some("high")).await.unwrap();
        });
        let hits = m.hits.lock().unwrap();
        let h = hits.iter().find(|h| h.path.starts_with("/api/model")).unwrap();
        assert_eq!(h.method, "GET");
        assert!(h.path.contains("location[directory]=%2Fx"), "query encoded: {}", h.path);
        let posts: Vec<_> = hits.iter().filter(|h| h.path == "/api/session/ses_1/model").collect();
        assert_eq!(posts.len(), 2);
        let b0: serde_json::Value = serde_json::from_str(&posts[0].body).unwrap();
        assert_eq!(b0, serde_json::json!({"model": {"providerID": "p1", "id": "m1"}}));
        let b1: serde_json::Value = serde_json::from_str(&posts[1].body).unwrap();
        assert_eq!(b1, serde_json::json!({"model": {"providerID": "p1", "id": "m1", "variant": "high"}}));
    }

    #[test]
    fn ext_session_create_rename_delete_compact() {
        let m = spawn_mock(vec![
            ("/api/session", 200, "{\"data\":{\"id\":\"ses_new\",\"location\":{\"directory\":\"/x\"}}}"),
            ("/api/session/ses_new", 200, "{\"data\":{\"id\":\"ses_new\"}}"),
            ("/api/session/ses_new/compact", 200, "{\"data\":{\"id\":\"m\"}}"),
        ]);
        let c = crate::Client::new(format!("http://{}", m.addr), None);
        let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
        rt.block_on(async {
            let id = c.create_session("/x").await.unwrap();
            assert_eq!(id, "ses_new");
            c.rename_session("ses_new", "My title").await.unwrap();
            c.compact_session("ses_new").await.unwrap();
            c.delete_session("ses_new").await.unwrap();
        });
        let hits = m.hits.lock().unwrap();
        let post = hits.iter().find(|h| h.method == "POST" && h.path == "/api/session").unwrap();
        let b: serde_json::Value = serde_json::from_str(&post.body).unwrap();
        assert_eq!(b, serde_json::json!({"location": {"directory": "/x"}}));
        let patch = hits.iter().find(|h| h.method == "PATCH").unwrap();
        assert_eq!(patch.path, "/api/session/ses_new");
        let pb: serde_json::Value = serde_json::from_str(&patch.body).unwrap();
        assert_eq!(pb, serde_json::json!({"title": "My title"}));
        let comp = hits.iter().find(|h| h.path == "/api/session/ses_new/compact").unwrap();
        assert_eq!(comp.method, "POST");
        let del = hits.iter().find(|h| h.method == "DELETE").unwrap();
        assert_eq!(del.path, "/api/session/ses_new");
    }

    #[test]
    fn ext_projects_saved_perms_and_diff() {
        let m = spawn_mock(vec![
            ("/api/project", 200, "[{\"id\":\"pr1\",\"canonical\":\"/x\"}]"),
            ("/api/permission/saved", 200, "{\"data\":[{\"id\":\"ps1\",\"projectID\":\"pr1\",\"action\":\"bash\",\"resource\":\"ls\"}]}"),
            ("/api/permission/saved/ps1", 200, "{\"data\":{}}"),
            ("/api/session/ses_1/diff", 200, "{\"data\":[{\"file\":\"a.rs\",\"patch\":\"@@\\n+p\",\"additions\":1,\"deletions\":0,\"status\":\"modified\"}]}"),
        ]);
        let c = crate::Client::new(format!("http://{}", m.addr), None);
        let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
        rt.block_on(async {
            let projs = c.list_projects().await.unwrap();
            assert_eq!(projs.len(), 1);
            assert_eq!(projs[0]["canonical"], "/x");
            let saved = c.saved_permissions("pr1").await.unwrap();
            assert_eq!(saved.len(), 1);
            assert_eq!(saved[0]["action"], "bash");
            c.remove_saved_permission("ps1").await.unwrap();
            let diff = c.session_diff("ses_1").await.unwrap();
            assert_eq!(diff.len(), 1);
            assert_eq!(diff[0]["file"], "a.rs");
            assert_eq!(diff[0]["status"], "modified");
        });
        let hits = m.hits.lock().unwrap();
        let saved = hits.iter().find(|h| h.path.starts_with("/api/permission/saved")).unwrap();
        assert!(saved.path.contains("projectID=pr1"), "{}", saved.path);
        let del = hits.iter().find(|h| h.method == "DELETE").unwrap();
        assert_eq!(del.path, "/api/permission/saved/ps1");
        let d = hits.iter().find(|h| h.path == "/api/session/ses_1/diff?context=3").unwrap();
        assert_eq!(d.method, "GET");
    }

    #[test]
    fn context_usage_unwraps_data_envelope() {
        let m = spawn_mock(vec![(
            "/api/experimental/session/ses_1/context/usage",
            200,
            "{\"data\":{\"sessionID\":\"ses_1\",\"compacted\":false,\"window\":{\"measured\":145945,\"limit\":200000,\"compactionTrigger\":160000}}}",
        )]);
        let c = crate::Client::new(format!("http://{}", m.addr), None);
        let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
        let u = rt.block_on(async { c.context_usage("ses_1").await.unwrap() });
        assert_eq!(u["window"]["limit"], 200000);
        assert_eq!(u["window"]["measured"], 145945);
    }

    #[test]
    fn background_session_posts_empty_body() {
        let m = spawn_mock(vec![("/api/session/ses_1/background", 204, "")]);
        let c = crate::Client::new(format!("http://{}", m.addr), None);
        let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
        rt.block_on(async { c.background_session("ses_1").await.unwrap() });
        let hits = m.hits.lock().unwrap();
        let h = hits
            .iter()
            .find(|h| h.path == "/api/session/ses_1/background")
            .unwrap();
        assert_eq!(h.method, "POST");
        // The endpoint takes no body; an empty JSON object is fine.
        let b: serde_json::Value = serde_json::from_str(&h.body).unwrap();
        assert_eq!(b, serde_json::json!({}));
    }

    #[test]
    fn vcs_endpoints_and_clean_tree() {
        let m = spawn_mock(vec![
            // routes match by prefix — the specific ones must come first;
            // a clean tree answers 404, which the client maps to "no diffs".
            ("/api/vcs/status", 200, "{\"data\":[{\"file\":\"a.rs\",\"additions\":2,\"deletions\":1,\"status\":\"modified\"}]}"),
            ("/api/vcs/diff", 404, ""),
            ("/api/vcs", 200, "{\"data\":{\"provider\":\"git\",\"branch\":{\"current\":\"main\",\"default\":\"main\"}}}"),
        ]);
        let c = crate::Client::new(format!("http://{}", m.addr), None);
        let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
        rt.block_on(async {
            let info = c.vcs_info("/x").await.unwrap();
            assert_eq!(info["branch"]["current"], "main");
            let st = c.vcs_status("/x").await.unwrap();
            assert_eq!(st[0]["file"], "a.rs");
            let df = c.vcs_diff("/x").await.unwrap();
            assert!(df.is_empty());
        });
        let hits = m.hits.lock().unwrap();
        let d = hits.iter().find(|h| h.path.starts_with("/api/vcs/diff")).unwrap();
        assert!(d.path.contains("mode=working") && d.path.contains("context=3"), "{}", d.path);
    }

    #[test]
    fn list_automations_unwraps_data_envelope() {        let m = spawn_mock(vec![(
            "/api/experimental/automation",
            200,
            "{\"data\":[{\"id\":\"aut_1\",\"name\":\"nightly\",\"status\":\"active\",\"trigger\":{\"type\":\"cron\",\"cron\":\"0 9 * * 1-5\"}}]}",
        )]);
        let c = crate::Client::new(format!("http://{}", m.addr), None);
        let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
        let autos = rt.block_on(async { c.list_automations().await.unwrap() });
        assert_eq!(autos.len(), 1);
        assert_eq!(autos[0]["status"], "active");
        assert_eq!(autos[0]["trigger"]["cron"], "0 9 * * 1-5");
    }

    #[test]
    fn ext_pairing_expired_error_uses_server_message() {
        let m = spawn_mock(vec![(
            "/auth/connect/",
            401,
            r#"{"_tag":"UnauthorizedError","message":"Pairing link expired or already used"}"#,
        )]);
        let c = crate::Client::new(format!("http://{}", m.addr), None);
        let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
        let error = rt.block_on(c.redeem_pairing_code("old-code")).unwrap_err();
        assert_eq!(error, "Pairing link expired or already used");
    }

    #[test]
    fn ext_pairing_other_unauthorized_uses_server_message() {
        let m = spawn_mock(vec![(
            "/auth/connect/",
            401,
            r#"{"_tag":"UnauthorizedError","message":"Invalid pairing code"}"#,
        )]);
        let c = crate::Client::new(format!("http://{}", m.addr), None);
        let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
        let error = rt.block_on(c.redeem_pairing_code("bad-code")).unwrap_err();
        assert_eq!(error, "Invalid pairing code");
    }
}
