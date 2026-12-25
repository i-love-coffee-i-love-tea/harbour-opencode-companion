//! The worker thread: owns the opencode client, the SSE stream and the feed.
//!
//! A single-threaded tokio runtime runs here, off the Qt main thread. The
//! loop multiplexes three things: QML commands (polled from a shared queue),
//! server events (pushed by the SSE task) and a slow tick that debounces
//! session-list refreshes.

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use futures_util::StreamExt;
use opencode_client::feed::{FeedState, MessageView, PartView, Role};
use opencode_client::settings::Settings;
use opencode_client::types::{EventEnvelope, Session};
use tokio::sync::mpsc;

use crate::bridge::{Cmd, Shared};

/// Messages from the SSE task to the main worker loop.
enum WorkerMsg {
    Event(EventEnvelope),
    /// The event stream (re)opened.
    StreamUp,
    /// The event stream broke; the task retries with backoff.
    StreamDown(String),
}

/// Spawn the worker thread. Returns its join handle (mostly for orderly
/// shutdown; the process can also just exit).
pub fn spawn(
    cmds: Arc<Mutex<Vec<Cmd>>>,
    shared: Arc<Mutex<Shared>>,
) -> std::thread::JoinHandle<()> {
    std::thread::Builder::new()
        .name("oc-worker".into())
        .spawn(move || {
            let rt = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .expect("tokio runtime");
            rt.block_on(run(cmds, shared));
        })
        .expect("spawn worker thread")
}

#[derive(Default)]
struct State {
    client: Option<opencode_client::Client>,
    sessions: Vec<Session>,
    current: Option<String>,
    feed: FeedState,
    /// Send on this to stop the SSE task.
    sse_stop: Option<mpsc::UnboundedSender<()>>,
    sse_task: Option<tokio::task::JoinHandle<()>>,
    /// Session list should be refetched (debounced by `SESSION_REFRESH`).
    sessions_dirty: bool,
    /// Live "the AI agent is doing something" state per session, driven by
    /// execution events (`session.execution.*`, `session.idle`, …). These
    /// events carry the sessionID of *every* session, so the session list
    /// can show live agent activity — the `time.busy` timestamp alone cannot,
    /// because the server keeps it after a turn has ended.
    session_busy: HashMap<String, bool>,
    last_session_fetch: Option<Instant>,
    /// Last pending-dialog fetch (debounced by `DIALOG_REFRESH`).
    last_dialog_fetch: Option<Instant>,
    /// Server version shown in the status detail while connected.
    detail: String,
    /// Event types already warned about (log once per type).
    logged_unknown: HashSet<String>,
    /// The jobs endpoint is experimental; a missing/broken one is warned
    /// about once, then silently tolerated (the rest of the app works).
    jobs_error_logged: bool,
    /// Model list was fetched for this project directory (refresh only when
    /// the session's directory changes).
    models_dir: Option<String>,
    /// A content event changed the feed; the serialized feed is published
    /// at most every `FEED_COALESCE` — text deltas arrive in bursts and
    /// serializing the whole feed per delta was the main worker-side cost
    /// while the agent streams.
    feed_dirty: bool,
    /// When the feed was last published (drives the coalescing window).
    last_publish: Option<Instant>,
    /// Non-message feed fields (busy/note/dialogs/jobs/session meta/models)
    /// as of the last publish. Any difference publishes those fields again
    /// (as part of a delta — they are repeated there); no difference and no
    /// message change skips the publish entirely.
    pub_side: Option<serde_json::Value>,
    /// `feed.messages.len()` at the last publish — messages past this index
    /// are appends and travel in the next delta.
    pub_len: usize,
}

const SESSION_REFRESH: Duration = Duration::from_secs(2);
const CMD_TICK: Duration = Duration::from_millis(100);
/// Pending dialogs block the agent, so they are refetched periodically
/// even without any SSE event — a silently dead stream (suspend, half-open
/// TCP) must never leave a stale dialog on screen.
const DIALOG_REFRESH: Duration = Duration::from_secs(5);
/// Minimum spacing between two feed publications while content events
/// stream in (text deltas). The QML poll is the real render cadence; this
/// only bounds how often the worker re-serializes the whole feed.
const FEED_COALESCE: Duration = Duration::from_millis(100);

async fn run(cmds: Arc<Mutex<Vec<Cmd>>>, shared: Arc<Mutex<Shared>>) {
    let mut st = State::default();
    let (tx, mut rx) = mpsc::unbounded_channel::<WorkerMsg>();
    let mut ticker = tokio::time::interval(CMD_TICK);

    loop {
        tokio::select! {
            _ = ticker.tick() => {
                let pending: Vec<Cmd> = {
                    let Ok(mut q) = cmds.lock() else { continue };
                    std::mem::take(&mut *q)
                };
                for cmd in pending {
                    if matches!(cmd, Cmd::Shutdown) {
                        log::info!("shutdown: stopping worker");
                        if let Some(stop) = st.sse_stop.take() {
                            let _ = stop.send(());
                        }
                        if let Some(task) = st.sse_task.take() {
                            task.abort();
                        }
                        return;
                    }
                    st.handle_cmd(cmd, &shared, &tx).await;
                }
                let due = st.sessions_dirty
                    && st
                        .last_session_fetch
                        .map(|t| t.elapsed() >= SESSION_REFRESH)
                        .unwrap_or(true);
                if due {
                    st.refresh_sessions(&shared).await;
                    st.sessions_dirty = false;
                }
                let dialogs_due = st.current.is_some()
                    && st
                        .last_dialog_fetch
                        .map(|t| t.elapsed() >= DIALOG_REFRESH)
                        .unwrap_or(true);
                if dialogs_due {
                    st.refresh_dialogs(&shared).await;
                }
                // Coalesced feed publication: content events set
                // `feed_dirty` instead of serializing; this flushes at
                // most every `FEED_COALESCE`.
                let publish_due = st.feed_dirty
                    && st
                        .last_publish
                        .map(|t| t.elapsed() >= FEED_COALESCE)
                        .unwrap_or(true);
                if publish_due {
                    st.feed_dirty = false;
                    st.publish_feed(&shared);
                }
            }
            Some(msg) = rx.recv() => {
                match msg {
                    WorkerMsg::Event(ev) => st.apply_event(ev, &shared).await,
                    WorkerMsg::StreamUp => {
                        log::info!("event stream up");
                        set(&shared, |s| s.detail = st.detail.clone());
                        // Everything that happened while the stream was down
                        // is lost; rebuild the current view from the server.
                        st.sessions_dirty = true;
                        st.resync_after_stream_up(&shared).await;
                    }
                    WorkerMsg::StreamDown(e) => {
                        log::warn!("event stream down, reconnecting: {e}");
                        set(&shared, |s| s.detail = format!("reconnecting: {e}"));
                    }
                }
            }
        }
    }
}

async fn redeem_pairing_url(url: &str) -> Result<(String, String), String> {
    let (base, code) = crate::qr::pairing_parts(url)?;
    let client = opencode_client::Client::new(base.clone(), None);
    let token = client.redeem_pairing_code(&code).await?;
    Ok((base, token))
}

impl State {
    async fn connect_client(
        &mut self,
        url: String,
        username: String,
        password: String,
        shared: &Arc<Mutex<Shared>>,
        tx: &mpsc::UnboundedSender<WorkerMsg>,
    ) {
        let password = if password.is_empty() {
            match crate::load_secret() {
                Ok(password) => password,
                Err(e) => {
                    set(shared, |s| {
                        s.connection = "error".into();
                        s.detail = format!("Could not load OpenCode password: {e}");
                    });
                    return;
                }
            }
        } else {
            password
        };
        set(shared, |s| {
            s.connection = "connecting".into();
            s.detail = String::new();
        });
        let client = opencode_client::Client::new(url.clone(), Some((username.clone(), password.clone())));
        match client.info().await {
            Ok(info) => {
                log::info!("connected to opencode {} on {}", info.version, info.hostname.as_deref().unwrap_or("?"));
                // Keep the Secret Store in sync with the verified password.
                // A standalone secret cannot be overwritten (the store API
                // requires delete-then-store), so the store is only touched
                // when the stored value actually differs — and the previous
                // secret is restored if writing the new one fails, so a
                // secret-service hiccup cannot lose the only credential.
                let mut secret_saved = true;
                match crate::load_secret() {
                    Ok(stored) if stored == password => {}
                    Ok(stored) => {
                        let _ = crate::delete_secret();
                        if let Err(e) = crate::store_secret(&password) {
                            log::warn!("could not store OpenCode password in Secret Store: {e}");
                            if let Err(e2) = crate::store_secret(&stored) {
                                log::warn!("could not restore previous Secret Store password: {e2}");
                            }
                            secret_saved = false;
                        }
                    }
                    Err(_) => {
                        if let Err(e) = crate::store_secret(&password) {
                            log::warn!("could not store OpenCode password in Secret Store: {e}");
                            secret_saved = false;
                        }
                    }
                }
                if secret_saved {
                    log::info!("OpenCode password is in the Sailfish Secret Store");
                }
                let settings = Settings {
                    server_url: url,
                    username,
                    password: if secret_saved { String::new() } else { password },
                };
                if let Err(e) = settings.save() {
                    log::warn!("settings not saved: {e}");
                }
                self.detail = match (info.version.is_empty(), &info.hostname) {
                    (false, Some(h)) => format!("opencode {} · {}", info.version, h),
                    (false, None) => format!("opencode {}", info.version),
                    _ => "connected".into(),
                };
                self.client = Some(client.clone());
                self.feed = FeedState::new();
                self.current = None;
                self.feed_dirty = false;
                set(shared, |s| {
                    s.connection = "connected".into();
                    s.detail = self.detail.clone();
                    s.current.clear();
                    s.current_title.clear();
                });
                self.publish_feed(shared);
                self.refresh_sessions(shared).await;
                self.start_sse(client, tx.clone());
            }
            Err(e) => {
                log::warn!("connect to {url} failed: {e}");
                set(shared, |s| {
                    s.connection = "error".into();
                    s.detail = e;
                });
            }
        }
    }

    async fn redeem_pairing(
        &mut self,
        url: String,
        shared: &Arc<Mutex<Shared>>,
        tx: &mpsc::UnboundedSender<WorkerMsg>,
    ) {
        set(shared, |s| {
            s.pairing_json = serde_json::json!({"status":"redeeming"}).to_string();
            s.pairing_version += 1;
        });
        match redeem_pairing_url(&url).await {
            Ok((base, token)) => {
                self.connect_client(base, "opencode".to_string(), token, shared, tx).await;
                let connected = shared
                    .lock()
                    .map(|s| s.connection == "connected")
                    .unwrap_or(false);
                set(shared, |s| {
                    s.pairing_json = if connected {
                        serde_json::json!({"status":"connected"}).to_string()
                    } else {
                        serde_json::json!({"error":"connection failed"}).to_string()
                    };
                    s.pairing_version += 1;
                });
            }
            Err(e) => {
                log::warn!("pairing failed: {e}");
                set(shared, |s| {
                    s.pairing_json = serde_json::json!({"error": e}).to_string();
                    s.pairing_version += 1;
                });
            }
        }
    }

    async fn handle_cmd(&mut self, cmd: Cmd, shared: &Arc<Mutex<Shared>>, tx: &mpsc::UnboundedSender<WorkerMsg>) {
        match cmd {
            Cmd::Connect { url, username, password } => {
                self.connect_client(url, username, password, shared, tx).await;
            }
            Cmd::Disconnect => {
                if let Some(stop) = self.sse_stop.take() {
                    let _ = stop.send(());
                }
                if let Some(task) = self.sse_task.take() {
                    task.abort();
                }
                self.client = None;
                self.current = None;
                self.sessions.clear();
                self.session_busy.clear();
                self.feed = FeedState::new();
                self.feed_dirty = false;
                self.sessions_dirty = false;
                set(shared, |s| {
                    s.connection = "disconnected".into();
                    s.detail.clear();
                    s.current.clear();
                    s.current_title.clear();
                    s.busy = false;
                    s.sessions_json = "[]".into();
                    s.sessions_version += 1;
                });
                self.publish_feed(shared);
            }
            Cmd::RedeemPairing { url } => {
                self.redeem_pairing(url, shared, tx).await;
            }
            Cmd::FetchStats => {
                let Some(client) = self.client.clone() else {
                    set(shared, |s| {
                        s.stats_json = serde_json::json!({"error":"not connected"}).to_string();
                        s.stats_version += 1;
                    });
                    return;
                };
                match client.stats().await {
                    Ok(stats) => {
                        let value = serde_json::json!(stats);
                        set(shared, |s| {
                            s.stats_json = serde_json::json!({"data": value}).to_string();
                            s.stats_version += 1;
                        });
                    }
                    Err(e) => {
                        log::warn!("stats fetch failed: {e}");
                        set(shared, |s| {
                            s.stats_json = serde_json::json!({"error": e}).to_string();
                            s.stats_version += 1;
                        });
                    }
                }
            }
            Cmd::FetchVcs { directory } => {
                let Some(client) = self.client.clone() else { return };
                // Info may fail (no repo) while status works or vice versa;
                // the page needs both, so info degrades to null.
                let info = client.vcs_info(&directory).await.ok();
                match client.vcs_status(&directory).await {
                    Ok(files) => set(shared, |s| {
                        s.vcs_json = serde_json::json!({
                            "info": info.unwrap_or(serde_json::Value::Null),
                            "files": files,
                        })
                        .to_string();
                        s.vcs_dir = directory.clone();
                        s.vcs_version += 1;
                    }),
                    Err(e) => {
                        log::warn!("vcs status of {directory}: {e}");
                        set(shared, |s| {
                            s.vcs_json = serde_json::json!({"error": e}).to_string();
                            s.vcs_dir = directory.clone();
                            s.vcs_version += 1;
                        });
                    }
                }
            }
            Cmd::FetchVcsDiff { directory } => {
                let Some(client) = self.client.clone() else { return };
                match client.vcs_diff(&directory).await {
                    Ok(diffs) => set(shared, |s| {
                        s.vcs_diff_json = serde_json::Value::Array(diffs).to_string();
                        s.vcs_diff_dir = directory.clone();
                        s.vcs_diff_version += 1;
                    }),
                    Err(e) => {
                        log::warn!("vcs diff of {directory}: {e}");
                        set(shared, |s| {
                            s.vcs_diff_json = serde_json::json!({"error": e}).to_string();
                            s.vcs_diff_dir = directory.clone();
                            s.vcs_diff_version += 1;
                        });
                    }
                }
            }
            Cmd::FetchContextUsage { sessionId } => {
                let Some(client) = self.client.clone() else { return };
                match client.context_usage(&sessionId).await {
                    Ok(usage) => set(shared, |s| {
                        s.usage_json = usage.to_string();
                        s.usage_session = sessionId.clone();
                        s.usage_version += 1;
                    }),
                    Err(e) => {
                        log::warn!("context usage of {sessionId}: {e}");
                        set(shared, |s| {
                            s.usage_json = serde_json::json!({"error": e}).to_string();
                            s.usage_session = sessionId.clone();
                            s.usage_version += 1;
                        });
                    }
                }
            }
            Cmd::FetchAutomations => {
                let Some(client) = self.client.clone() else {
                    set(shared, |s| {
                        s.automations_json =
                            serde_json::json!({"error":"not connected"}).to_string();
                        s.automations_version += 1;
                    });
                    return;
                };
                match client.list_automations().await {
                    Ok(autos) => set(shared, |s| {
                        s.automations_json =
                            serde_json::json!({"data": autos}).to_string();
                        s.automations_version += 1;
                    }),
                    Err(e) => {
                        log::warn!("automations fetch failed: {e}");
                        set(shared, |s| {
                            s.automations_json = serde_json::json!({"error": e}).to_string();
                            s.automations_version += 1;
                        });
                    }
                }
            }
            Cmd::DecodeQr { path } => {
                set(shared, |s| {
                    s.pairing_json = serde_json::json!({"status":"decoding"}).to_string();
                    s.pairing_version += 1;
                });
                let decoded = tokio::task::spawn_blocking(move || crate::qr::decode(&path)).await;
                match decoded {
                    Ok(Ok(url)) => {
                        self.redeem_pairing(url, shared, tx).await;
                    }
                    Ok(Err(e)) => {
                        set(shared, |s| {
                            s.pairing_json = serde_json::json!({"error": e}).to_string();
                            s.pairing_version += 1;
                        });
                    }
                    Err(e) => {
                        set(shared, |s| {
                            s.pairing_json = serde_json::json!({"error": format!("QR decoder failed: {e}")}).to_string();
                            s.pairing_version += 1;
                        });
                    }
                }
            }
            Cmd::RefreshSessions => {
                self.refresh_sessions(shared).await;
            }
            Cmd::OpenSession { id } => {
                self.open_session_into(id, shared).await;
            }
            Cmd::CloseSession => {
                self.close_current(shared);
            }
            Cmd::SendPrompt { text } => {
                let Some(client) = self.client.clone() else { return };
                let Some(current) = self.current.clone() else { return };
                // Show the user's message immediately; the server confirms it
                // through the history on the next reload.
                let now = now_ms();
                self.feed.feed.messages.push(MessageView {
                    id: format!("local-{now}"),
                    role: Role::User,
                    model: None,
                    created: Some(now),
                    tps: None,
                    parts: vec![PartView::Text {
                        text: text.clone(),
                        truncated: false,
                    }],
                    live: false,
                });
                let idx = self.feed.feed.messages.len() - 1;
                self.feed.mark_changed(idx);
                self.feed.feed.busy = true;
                self.publish_feed(shared);
                match client.send_prompt(&current, &text).await {
                    Ok(()) => {
                        // A stale error banner should not linger over the new turn.
                        if self.feed.feed.note.take().is_some() {
                            self.publish_feed(shared);
                        }
                    }
                    Err(e) => {
                        log::warn!("prompt to {current}: {e}");
                        self.feed.feed.note = Some(format!("send failed: {e}"));
                        self.feed.feed.busy = false;
                        self.publish_feed(shared);
                    }
                }
            }
            Cmd::SetAgent { agent } => {
                let Some(client) = self.client.clone() else { return };
                let Some(current) = self.current.clone() else { return };
                match client.switch_agent(&current, &agent).await {
                    Ok(()) => {
                        log::info!("session {current}: agent → {agent}");
                        // Reflect the switch immediately — the server also
                        // emits session.agent.selected, but the feed is the
                        // UI's source of truth and must not wait on it.
                        self.feed.feed.agent = Some(agent);
                        self.publish_feed(shared);
                        self.sessions_dirty = true;
                    }
                    Err(e) => {
                        log::warn!("switch agent on {current}: {e}");
                        self.feed.feed.note = Some(format!("mode switch failed: {e}"));
                        self.publish_feed(shared);
                    }
                }
            }
            Cmd::SetModel { provider_id, model_id, variant } => {
                let Some(client) = self.client.clone() else { return };
                let Some(current) = self.current.clone() else { return };
                let var = if variant.is_empty() { None } else { Some(variant.as_str()) };
                match client.switch_model(&current, &provider_id, &model_id, var).await {
                    Ok(()) => {
                        log::info!("session {current}: model → {provider_id}/{model_id} ({variant})");
                        self.feed.feed.model = Some(format!("{provider_id}/{model_id}"));
                        self.publish_feed(shared);
                        self.sessions_dirty = true;
                    }
                    Err(e) => {
                        log::warn!("switch model on {current}: {e}");
                        self.feed.feed.note = Some(format!("model switch failed: {e}"));
                        self.publish_feed(shared);
                    }
                }
            }
            Cmd::NewSession { directory } => {
                let Some(client) = self.client.clone() else { return };
                match client.create_session(&directory).await {
                    Ok(id) => {
                        log::info!("new session {id} in {directory}");
                        self.sessions_dirty = true;
                        self.open_session_into(id, shared).await;
                    }
                    Err(e) => {
                        log::warn!("create session in {directory}: {e}");
                        set(shared, |s| s.detail = format!("new session failed: {e}"));
                    }
                }
            }
            Cmd::RenameSession { id, title } => {
                let Some(client) = self.client.clone() else { return };
                match client.rename_session(&id, &title).await {
                    Ok(()) => {
                        log::info!("renamed session {id}");
                        self.sessions_dirty = true;
                        if self.current.as_deref() == Some(id.as_str()) {
                            set(shared, |s| s.current_title = title.clone());
                        }
                    }
                    Err(e) => {
                        log::warn!("rename session {id}: {e}");
                        set(shared, |s| s.detail = format!("rename failed: {e}"));
                    }
                }
            }
            Cmd::DeleteSession { id } => {
                let Some(client) = self.client.clone() else { return };
                match client.delete_session(&id).await {
                    Ok(()) => {
                        log::info!("deleted session {id}");
                        self.sessions_dirty = true;
                        if self.current.as_deref() == Some(id.as_str()) {
                            self.close_current(shared);
                        }
                    }
                    Err(e) => {
                        log::warn!("delete session {id}: {e}");
                        set(shared, |s| s.detail = format!("delete failed: {e}"));
                    }
                }
            }
            Cmd::CompactSession => {
                let Some(client) = self.client.clone() else { return };
                let Some(current) = self.current.clone() else { return };
                match client.compact_session(&current).await {
                    Ok(()) => {
                        log::info!("session {current}: compaction queued");
                        self.feed.feed.busy = true;
                        self.publish_feed(shared);
                    }
                    Err(e) => {
                        log::warn!("compact {current}: {e}");
                        self.feed.feed.note = Some(format!("compact failed: {e}"));
                        self.publish_feed(shared);
                    }
                }
            }
            Cmd::ListProjects => {
                let Some(client) = self.client.clone() else { return };
                match client.list_projects().await {
                    Ok(projects) => {
                        let view: Vec<serde_json::Value> = projects
                            .iter()
                            .map(|p| {
                                serde_json::json!({
                                    "id": p.get("id").and_then(|v| v.as_str()).unwrap_or(""),
                                    "canonical": p.get("canonical").and_then(|v| v.as_str()).unwrap_or(""),
                                    "name": p.get("name").and_then(|v| v.as_str()).unwrap_or(""),
                                })
                            })
                            .collect();
                        set(shared, |s| s.projects_json = serde_json::Value::Array(view).to_string());
                    }
                    Err(e) => log::warn!("project list: {e}"),
                }
            }
            Cmd::ListSavedPermissions => {
                let Some(client) = self.client.clone() else { return };
                let Some(current) = self.current.clone() else { return };
                self.fetch_saved_permissions(&client, &current, shared).await;
            }
            Cmd::RemoveSavedPermission { id } => {
                let Some(client) = self.client.clone() else { return };
                match client.remove_saved_permission(&id).await {
                    Ok(()) => {
                        log::info!("revoked saved permission {id}");
                        if let Some((current, _)) = self.project_id_for_saved(shared) {
                            // Re-list right away so the row disappears.
                            self.fetch_saved_permissions(&client, &current, shared).await;
                        }
                    }
                    Err(e) => {
                        log::warn!("revoke saved permission {id}: {e}");
                        set(shared, |s| {
                            s.saved_permissions_json = serde_json::json!({"error": e}).to_string();
                            s.saved_permissions_version += 1;
                        });
                    }
                }
            }
            Cmd::FetchSessionDiff { sessionId } => {
                let Some(client) = self.client.clone() else { return };
                match client.session_diff(&sessionId).await {
                    Ok(diffs) => set(shared, |s| {
                        s.diff_json = serde_json::Value::Array(diffs).to_string();
                        s.diff_session = sessionId.clone();
                        s.diff_version += 1;
                    }),
                    Err(e) => {
                        log::warn!("session diff of {sessionId}: {e}");
                        set(shared, |s| {
                            s.diff_json = serde_json::json!({"error": e}).to_string();
                            s.diff_session = sessionId.clone();
                            s.diff_version += 1;
                        });
                    }
                }
            }
            Cmd::FetchPartText { message_id, index } => {
                let Some(client) = self.client.clone() else { return };
                let Some(current) = self.current.clone() else { return };
                let outcome = match client.message(&current, &message_id).await {
                    Ok(msg) => {
                        let part = if index >= 0 {
                            msg.content.get(index as usize).cloned()
                        } else {
                            None
                        };
                        match part.as_ref().and_then(opencode_client::full_part_text) {
                            Some(text) => serde_json::json!({
                                "mid": message_id, "idx": index, "text": text,
                            }),
                            None => serde_json::json!({
                                "mid": message_id, "idx": index,
                                "error": "part has no text",
                            }),
                        }
                    }
                    Err(e) => {
                        log::warn!("fetch part text {message_id}#{index}: {e}");
                        serde_json::json!({"mid": message_id, "idx": index, "error": e})
                    }
                };
                set(shared, |s| {
                    s.part_text_json = outcome.to_string();
                    s.part_text_version += 1;
                });
            }
            Cmd::FullFeed => {
                self.feed.mark_structural();
                self.publish_feed(shared);
            }
            Cmd::Interrupt => {
                let Some(client) = self.client.clone() else { return };
                let Some(current) = self.current.clone() else { return };
                if let Err(e) = client.interrupt(&current).await {
                    log::warn!("interrupt {current}: {e}");
                    self.feed.feed.note = Some(format!("stop failed: {e}"));
                    self.publish_feed(shared);
                }
            }
            Cmd::BackgroundSession => {
                let Some(client) = self.client.clone() else { return };
                let Some(current) = self.current.clone() else { return };
                match client.background_session(&current).await {
                    Ok(()) => {
                        log::info!("session {current}: foreground tools → background");
                        // The jobs list is the source of truth for what now
                        // runs in the background; refetch it so the processes
                        // view (and the chat's tool rows) update at once.
                        self.refresh_dialogs(shared).await;
                    }
                    Err(e) => {
                        log::warn!("background {current}: {e}");
                        self.feed.feed.note = Some(format!("background failed: {e}"));
                        self.publish_feed(shared);
                    }
                }
            }
            Cmd::ReplyPermission { request_id, decision, message } => {
                let Some(client) = self.client.clone() else { return };
                let Some(current) = self.current.clone() else { return };
                let msg = if message.is_empty() { None } else { Some(message.as_str()) };
                match client.reply_permission(&current, &request_id, &decision, msg).await {
                    Ok(()) => {
                        log::info!("permission {request_id}: {decision}");
                        self.feed.feed.note = None;
                        self.refresh_dialogs(shared).await;
                    }
                    Err(e) => {
                        log::warn!("reply to {request_id}: {e}");
                        self.feed.feed.note = Some(format!("permission reply failed: {e}"));
                        self.publish_feed(shared);
                    }
                }
            }
            Cmd::ReplyForm { form_id, answer_json } => {
                let Some(client) = self.client.clone() else { return };
                let Some(current) = self.current.clone() else { return };
                let answer: serde_json::Value = match serde_json::from_str(&answer_json) {
                    Ok(v) => v,
                    Err(e) => {
                        log::warn!("form answer not JSON: {e}");
                        self.feed.feed.note = Some(format!("form answer invalid: {e}"));
                        self.publish_feed(shared);
                        return;
                    }
                };
                match client.reply_form(&current, &form_id, &answer).await {
                    Ok(()) => {
                        log::info!("form {form_id} answered");
                        self.feed.feed.note = None;
                        self.refresh_dialogs(shared).await;
                    }
                    Err(e) => {
                        log::warn!("form reply {form_id}: {e}");
                        self.feed.feed.note = Some(format!("form reply failed: {e}"));
                        self.publish_feed(shared);
                    }
                }
            }
            Cmd::CancelForm { form_id } => {
                let Some(client) = self.client.clone() else { return };
                let Some(current) = self.current.clone() else { return };
                match client.cancel_form(&current, &form_id).await {
                    Ok(()) => {
                        log::info!("form {form_id} cancelled");
                        self.feed.feed.note = None;
                        self.refresh_dialogs(shared).await;
                    }
                    Err(e) => {
                        log::warn!("cancel form {form_id}: {e}");
                        self.feed.feed.note = Some(format!("cancel failed: {e}"));
                        self.publish_feed(shared);
                    }
                }
            }
            Cmd::ClearNote => {
                if self.feed.feed.note.take().is_some() {
                    self.publish_feed(shared);
                }
            }
            Cmd::RefreshDialogs => {
                // Sent by the QML page when it becomes active again — the
                // stream may have died while the app was suspended.
                self.refresh_dialogs(shared).await;
            }
            Cmd::ShowShellOutput { shell_id } => {
                let text = match self.client.clone() {
                    Some(client) => match client.shell_output(&shell_id).await {
                        Ok(t) => t,
                        Err(e) => {
                            log::warn!("shell output of {shell_id}: {e}");
                            format!("output unavailable: {e}")
                        }
                    },
                    None => "not connected".to_string(),
                };
                set(shared, |s| {
                    s.shell_output_id = shell_id.clone();
                    s.shell_output_text = text;
                    s.shell_output_version += 1;
                });
            }
            Cmd::Shutdown => {
                // Filtered out by the command loop in `run()` (it returns
                // from there); this arm exists only for exhaustiveness.
            }
        }
    }

    /// Open a session: set it current, load its history, pending dialogs,
    /// metadata and model list. Called from `Cmd::OpenSession` and by
    /// `Cmd::NewSession` after creating the session server-side.
    async fn open_session_into(&mut self, id: String, shared: &Arc<Mutex<Shared>>) {
        self.current = Some(id.clone());
        self.feed = FeedState::new();
        self.models_dir = None;
        self.feed_dirty = false;
        self.update_current_from_list(shared);
        set(shared, |s| {
            s.current = id.clone();
            s.open_version += 1;
            // The history fetch below can take a while on a long session;
            // flag it so the chat shows a loading indicator instead of an
            // empty transcript.
            s.history_loading = true;
        });
        // Publish the now-empty feed right away. The chat page gates its
        // render on `current === sessionId`; without this bump the previous
        // session's feed (unchanged version) would still be on screen for
        // the new page's first poll — the "tapped one session, saw the
        // previous one" bug.
        self.publish_feed(shared);
        let Some(client) = self.client.clone() else {
            set(shared, |s| s.history_loading = false);
            return;
        };
        match client.messages(&id).await {
            Ok(messages) => self.feed.load_history(&messages),
            Err(e) => {
                log::warn!("history of {id}: {e}");
                self.feed.feed.note = Some(format!("history failed: {e}"));
            }
        }
        // History is in the feed: clear the loading flag and publish it in
        // the same step so the spinner and the transcript appear together.
        set(shared, |s| s.history_loading = false);
        self.publish_feed(shared);
        // Pending dialogs block the agent — fetch them together with
        // the history so the chat opens with any dialog already up.
        self.refresh_dialogs(shared).await;
        self.refresh_session_meta(shared).await;
    }

    /// Drop the current session (the chat page's sessionId now points at
    /// nothing). Shared by `Cmd::CloseSession` and `Cmd::DeleteSession` when
    /// the deleted session was the open one.
    fn close_current(&mut self, shared: &Arc<Mutex<Shared>>) {
        self.current = None;
        self.feed = FeedState::new();
        self.feed_dirty = false;
        set(shared, |s| {
            s.current.clear();
            s.current_title.clear();
            s.busy = false;
            s.open_version += 1;
            s.history_loading = false;
        });
        // Publish the empty feed (valid JSON + version bump) instead of an
        // empty string — QML parses it cleanly instead of logging a parse
        // error on every poll while no session is open.
        self.publish_feed(shared);
    }

    /// `projectID` of the current session, resolved from the last session
    /// list snapshot (no extra request). Returns `(session_id, project_id)`.
    fn project_id_for_saved(&self, shared: &Arc<Mutex<Shared>>) -> Option<(String, String)> {
        let current = self.current.clone()?;
        let projects: Vec<serde_json::Value> = {
            let g = shared.lock().ok()?;
            serde_json::from_str(&g.sessions_json).ok()?
        };
        let pid = projects
            .iter()
            .find(|s| s.get("id").and_then(|v| v.as_str()) == Some(current.as_str()))
            .and_then(|s| s.get("projectID").and_then(|v| v.as_str()))
            .filter(|p| !p.is_empty())?
            .to_string();
        Some((current, pid))
    }

    /// Fetch the saved permissions of the project that owns `session`.
    /// `projectID` comes from the session list snapshot; when the session is
    /// not in it yet (fresh session, stale list) we fetch the session info.
    async fn fetch_saved_permissions(
        &mut self,
        client: &opencode_client::Client,
        session: &str,
        shared: &Arc<Mutex<Shared>>,
    ) {
        let project = match self.project_id_for_saved(shared) {
            Some((_, pid)) => pid,
            None => match client.session_info(session).await {
                Ok(info) => info
                    .get("projectID")
                    .and_then(|p| p.as_str())
                    .unwrap_or("")
                    .to_string(),
                Err(e) => {
                    log::warn!("session info for saved permissions {session}: {e}");
                    String::new()
                }
            },
        };
        if project.is_empty() {
            log::warn!("no projectID for session {session}: saving permissions unavailable");
            set(shared, |s| {
                s.saved_permissions_json = serde_json::json!({"error": "project unknown"}).to_string();
                s.saved_permissions_project.clear();
                s.saved_permissions_version += 1;
            });
            return;
        }
        let json = match client.saved_permissions(&project).await {
            Ok(list) => {
                let view: Vec<serde_json::Value> = list
                    .iter()
                    .map(|p| {
                        serde_json::json!({
                            "id": p.get("id").and_then(|v| v.as_str()).unwrap_or(""),
                            "action": p.get("action").and_then(|v| v.as_str()).unwrap_or(""),
                            "resource": p.get("resource").and_then(|v| v.as_str()).unwrap_or(""),
                            "created": p.get("time").and_then(|t| t.get("created")).and_then(|v| v.as_u64()),
                        })
                    })
                    .collect();
                serde_json::Value::Array(view).to_string()
            }
            Err(e) => {
                log::warn!("saved permissions of {project}: {e}");
                serde_json::json!({"error": e}).to_string()
            }
        };
        set(shared, |s| {
            s.saved_permissions_project = project;
            s.saved_permissions_json = json;
            s.saved_permissions_version += 1;
        });
    }

    fn start_sse(&mut self, client: opencode_client::Client, tx: mpsc::UnboundedSender<WorkerMsg>) {
        if let Some(stop) = self.sse_stop.take() {
            let _ = stop.send(());
        }
        if let Some(task) = self.sse_task.take() {
            task.abort();
        }
        let (stop_tx, mut stop_rx) = mpsc::unbounded_channel::<()>();
        self.sse_stop = Some(stop_tx);
        self.sse_task = Some(tokio::spawn(async move {
            let mut backoff = Duration::from_secs(1);
            loop {
                tokio::select! {
                    _ = stop_rx.recv() => return,
                    outcome = run_stream(&client, tx.clone()) => {
                        match outcome {
                            StreamOutcome::Clean => return,
                            StreamOutcome::Ended => {
                                let _ = tx.send(WorkerMsg::StreamDown("server closed the stream".into()));
                            }
                            StreamOutcome::Error(e) => {
                                let _ = tx.send(WorkerMsg::StreamDown(e));
                            }
                        }
                        tokio::select! {
                            _ = stop_rx.recv() => return,
                            _ = tokio::time::sleep(backoff) => {}
                        }
                        backoff = (backoff * 2).min(Duration::from_secs(10));
                    }
                }
            }
        }));
    }

    async fn refresh_sessions(&mut self, shared: &Arc<Mutex<Shared>>) {
        let Some(client) = self.client.clone() else { return };
        self.last_session_fetch = Some(Instant::now());
        match client.list_sessions().await {
            Ok(sessions) => {
                self.sessions = sessions;
                self.update_current_from_list(shared);
                let view: Vec<serde_json::Value> = self
                    .sessions
                    .iter()
                    .map(|s| {
                        let mut v = session_view(s);
                        // Live event-driven state wins over the list's
                        // timestamps while we have seen execution events.
                        if let Some(&busy) = self.session_busy.get(&s.id) {
                            v["busy"] = serde_json::Value::Bool(busy);
                        }
                        v
                    })
                    .collect();
                set(shared, |s| {
                    s.sessions_json = serde_json::Value::Array(view).to_string();
                    s.sessions_version += 1;
                });
            }
            Err(e) => {
                log::warn!("session list: {e}");
            }
        }
    }

    fn update_current_from_list(&self, shared: &Arc<Mutex<Shared>>) {
        let Some(current) = self.current.as_deref() else { return };
        let entry = self.sessions.iter().find(|s| s.id == current);
        let (title, busy) = match entry {
            Some(s) => {
                let busy = self.session_busy.get(&s.id).copied().unwrap_or_else(|| {
                    s.time.as_ref().map(|t| t.is_busy()).unwrap_or(false)
                });
                (s.display_title(), busy)
            }
            None => (String::new(), false),
        };
        set(shared, |s| {
            s.current_title = title;
            // The list is authoritative for busy while no stream events say
            // otherwise; event-driven busy wins when the feed is live.
            if !self.feed.feed.busy {
                s.busy = busy;
            }
        });
    }

    async fn apply_event(&mut self, ev: EventEnvelope, shared: &Arc<Mutex<Shared>>) {
        // Live "agent is working" indicator for every session-list row.
        // Execution events arrive for all sessions, not only the open one,
        // so the list shows real agent activity instead of the server's
        // (always-present after the first turn) `time.busy` timestamp.
        let busy_change = match ev.kind.as_str() {
            "session.execution.started" | "session.step.started" => Some(true),
            "session.execution.succeeded" | "session.execution.failed"
            | "session.execution.interrupted" | "session.idle" => Some(false),
            "session.step.ended" => {
                // A step finishing in "tool-calls" is followed by another
                // step; only a final finish means the agent stopped working.
                (ev.data.get("finish").and_then(|v| v.as_str()) != Some("tool-calls"))
                    .then_some(false)
            }
            _ => None,
        };
        if let (Some(busy), Some(id)) = (busy_change, ev.session_id()) {
            self.session_busy.insert(id.to_string(), busy);
            self.update_session_busy_view(shared, id, busy);
        }
        // Any session.* event can change the session list (titles, order,
        // busy); refetching is debounced in the tick branch.
        if ev.kind.starts_with("session.") {
            self.sessions_dirty = true;
        }
        // Dialog lifecycle events are rare and the refetch is two cheap GETs;
        // they are deliberately NOT gated on a session match (form.created
        // nests the sessionID inside data.form, and payloads may vary).
        // Process events (shell lifecycle, job updates) likewise carry no
        // top-level sessionID; the jobs refetch filters by the current
        // session server-side.
        let dialog_event =
            ev.kind.starts_with("permission.") || ev.kind.starts_with("form.");
        let process_event =
            ev.kind.starts_with("shell.") || ev.kind.starts_with("experimental.job.");
        if !(dialog_event || process_event) {
            let Some(current) = self.current.clone() else { return };
            if ev.session_id() != Some(current.as_str()) {
                return;
            }
        }
        if let Some(unknown) = self.feed.apply(&ev) {
            if self.logged_unknown.insert(unknown.to_string()) {
                log::warn!(
                    "event type {unknown:?} is not handled by this client yet (counted, shown in status)"
                );
            }
        }
        if dialog_event || process_event {
            // The pending lists and the running-jobs list are the source of
            // truth; event payloads are only a wake-up call.
            self.refresh_dialogs(shared).await;
        } else {
            if ev.kind == "session.idle" || ev.kind == "session.compaction.ended" {
                // Turn over: the settled message now carries tokens + timing,
                // and the context window has its new size. (A compaction's
                // summary changes the context size too.)
                if ev.kind == "session.compaction.ended" {
                    // The summary is a history-only message (`type:
                    // "compaction"`, text in `summary`) — it is never
                    // streamed as content events, so reload the history to
                    // surface it without reopening the session.
                    if let (Some(client), Some(current)) =
                        (self.client.clone(), self.current.clone())
                    {
                        match client.messages(&current).await {
                            Ok(messages) => self.feed.load_history(&messages),
                            Err(e) => {
                                log::warn!("reload history after compaction: {e}")
                            }
                        }
                    }
                }
                self.stamp_last_tps().await;
                self.refresh_session_meta(shared).await;
                // refresh_session_meta just published the settled feed.
                self.feed_dirty = false;
            } else {
                // Content event (text delta, tool update, step lifecycle):
                // mark dirty; the tick flushes at most every FEED_COALESCE.
                self.feed_dirty = true;
            }
        }
    }

    /// Fetch the last assistant message's settled detail (tokens, timing)
    /// and stamp its generation speed onto the view. The event stream never
    /// carries per-message token counts, so a message built live would
    /// otherwise show no speed until the app is reopened.
    async fn stamp_last_tps(&mut self) {
        let Some(client) = self.client.clone() else { return };
        let Some(current) = self.current.clone() else { return };
        let last_id = self
            .feed
            .feed
            .messages
            .iter()
            .rev()
            .find(|m| m.role == opencode_client::feed::Role::Assistant)
            .map(|m| m.id.clone());
        let Some(mid) = last_id else { return };
        let Ok(detail) = client.message(&current, &mid).await else {
            return;
        };
        if let Some(tps) = opencode_client::feed::compute_tps(detail.tokens.as_ref(), detail.time.as_ref()) {
            log::info!("message {mid}: {tps} tok/s");
            self.feed.set_tps(&mid, tps);
        }
    }

    /// Fetch the pending permission requests and forms of the current
    /// session, plus its running background jobs, and publish the feed.
    /// Errors are logged, never fatal: a failed fetch just means the next
    /// event/open repopulates the lists.
    async fn refresh_dialogs(&mut self, shared: &Arc<Mutex<Shared>>) {
        let Some(client) = self.client.clone() else { return };
        let Some(current) = self.current.clone() else { return };
        self.last_dialog_fetch = Some(Instant::now());
        let permissions = match client.permissions(&current).await {
            Ok(p) => p,
            Err(e) => {
                log::warn!("pending permissions of {current}: {e}");
                Vec::new()
            }
        };
        let forms = match client.forms(&current).await {
            Ok(f) => f,
            Err(e) => {
                log::warn!("pending forms of {current}: {e}");
                Vec::new()
            }
        };
        // Experimental endpoint — a server without it (or a hiccup) must
        // not spam the log every few seconds.
        let jobs = match client.jobs(&current).await {
            Ok(j) => {
                self.jobs_error_logged = false;
                j
            }
            Err(e) => {
                if !self.jobs_error_logged {
                    log::warn!("running jobs of {current}: {e}");
                    self.jobs_error_logged = true;
                }
                Vec::new()
            }
        };
        // The periodic refetch runs every DIALOG_REFRESH even while idle.
        // Publishing unconditionally bumped `feed_version` every few seconds,
        // which made the chat poll re-apply the feed and (when stuck to the
        // bottom) snap the list to the end mid-fling — the "scrolls on
        // chunks" regression. Only publish when the lists really changed.
        let mut changed = self.feed.set_dialogs(permissions, forms);
        changed |= self.feed.set_jobs(jobs);
        if changed {
            self.publish_feed(shared);
        }
    }

    /// Fetch the session's project directory, primary agent, current model
    /// and current context-window size. Context size = the last settled
    /// assistant call's prompt tokens (input + cache read/write — cached
    /// tokens still occupy the window).
    /// It only changes when a turn completes, so this runs on session open
    /// and on `session.idle`, not per event. Errors are tolerated: the
    /// header simply shows no figure until the next attempt.
    async fn refresh_session_meta(&mut self, shared: &Arc<Mutex<Shared>>) {
        let Some(client) = self.client.clone() else { return };
        let Some(current) = self.current.clone() else { return };
        let mut project_dir = String::new();
        let mut agent = None;
        let mut model = None;
        let mut context_tokens = None;
        if let Ok(info) = client.session_info(&current).await {
            project_dir = info
                .get("location")
                .and_then(|l| l.get("directory"))
                .and_then(|d| d.as_str())
                .unwrap_or("")
                .to_string();
            agent = info
                .get("agent")
                .and_then(|a| a.as_str())
                .filter(|a| !a.is_empty())
                .map(str::to_string);
            // `model: {providerID, id, variant?}` → "providerID/id" (the
            // variant is not shown in the composer word).
            model = info
                .get("model")
                .and_then(|m| {
                    let pid = m.get("providerID").and_then(|p| p.as_str()).unwrap_or("");
                    let id = m.get("id").and_then(|i| i.as_str()).unwrap_or("");
                    (pid != "" && id != "")
                        .then(|| format!("{pid}/{id}"))
                });
        }
        // Model picker entries for this location; refetched only when the
        // directory changes (models are stable within a session).
        if !project_dir.is_empty() && self.models_dir.as_deref() != Some(project_dir.as_str()) {
            match client.list_models(&project_dir).await {
                Ok(models) => {
                    // Only chat models the server reports as enabled: the
                    // picker should not offer embeddings or disabled ones.
                    let view: Vec<serde_json::Value> = models
                        .iter()
                        .filter(|m| {
                            let ty = m.get("type").and_then(|v| v.as_str()).unwrap_or("chat");
                            let en = m.get("enabled");
                            (ty == "chat" || ty == "") && !matches!(en, Some(serde_json::Value::Bool(false)))
                        })
                        .map(|m| {
                            let variants: Vec<serde_json::Value> = m
                                .get("variants")
                                .and_then(|v| v.as_array())
                                .map(|a| {
                                    a.iter()
                                        .map(|v| serde_json::json!({
                                            "id": v.get("id").and_then(|i| i.as_str()).unwrap_or(""),
                                        }))
                                        .collect()
                                })
                                .unwrap_or_default();
                            serde_json::json!({
                                "id": m.get("id").and_then(|v| v.as_str()).unwrap_or(""),
                                "providerID": m.get("providerID").and_then(|v| v.as_str()).unwrap_or(""),
                                "name": m.get("name").and_then(|v| v.as_str()).unwrap_or(""),
                                "variants": variants,
                            })
                        })
                        .collect();
                    self.feed.set_models(view);
                    self.models_dir = Some(project_dir.clone());
                }
                Err(e) => log::warn!("model list of {project_dir}: {e}"),
            }
        }
        if let Ok(ctx) = client.context(&current).await {
            // Newest first: the last assistant call with settled tokens IS
            // the current context size.
            for m in ctx.iter().rev() {
                if m.get("type").and_then(|t| t.as_str()) != Some("assistant") {
                    continue;
                }
                let Some(tokens) = m.get("tokens").filter(|t| t.is_object()) else {
                    continue;
                };
                let input = tokens
                    .get("input")
                    .and_then(|v| v.as_u64())
                    .unwrap_or(0);
                let cache = tokens.get("cache");
                let read = cache
                    .and_then(|c| c.get("read"))
                    .and_then(|v| v.as_u64())
                    .unwrap_or(0);
                let write = cache
                    .and_then(|c| c.get("write"))
                    .and_then(|v| v.as_u64())
                    .unwrap_or(0);
                if input + read + write > 0 {
                    context_tokens = Some(input + read + write);
                }
                break;
            }
        }
        // A session-info fetch that carries no agent must not blank the
        // pill — the optimistic value from a mode switch stays plausible.
        let agent = agent.or_else(|| self.feed.feed.agent.clone());
        // Same for the model word: keep the optimistic value on a failed fetch.
        let model = model.or_else(|| self.feed.feed.model.clone());
        self.feed.set_session_meta(project_dir, context_tokens, agent, model);
        self.publish_feed(shared);
    }

    /// Rebuild the current session's view after the event stream
    /// (re)connected: events missed during the gap never arrive, so history
    /// (and with it the live message state) is refetched, and the pending
    /// dialogs are pulled along by `refresh_dialogs`.
    async fn resync_after_stream_up(&mut self, shared: &Arc<Mutex<Shared>>) {
        let Some(client) = self.client.clone() else { return };
        let Some(current) = self.current.clone() else { return };
        // Events missed while the stream was down are never replayed, so the
        // live per-session busy state starts over from the list timestamps.
        self.session_busy.clear();
        match client.messages(&current).await {
            Ok(messages) => {
                log::info!("resynced history of {current} after stream (re)connect");
                self.feed.load_history(&messages);
            }
            Err(e) => log::warn!("resync history of {current}: {e}"),
        }
        self.refresh_dialogs(shared).await;
        self.refresh_session_meta(shared).await;
    }

    /// Patch the busy flag of one session-list row without refetching: the
    /// execution events arrive for every session, so the list can show live
    /// agent activity instead of waiting for the next list refresh.
    fn update_session_busy_view(&self, shared: &Arc<Mutex<Shared>>, id: &str, busy: bool) {
        set(shared, |s| {
            let Ok(mut rows) = serde_json::from_str::<Vec<serde_json::Value>>(&s.sessions_json)
            else {
                return;
            };
            let mut changed = false;
            for row in rows.iter_mut() {
                if row.get("id").and_then(|v| v.as_str()) == Some(id) {
                    row["busy"] = serde_json::Value::Bool(busy);
                    changed = true;
                }
            }
            if changed {
                s.sessions_json = serde_json::Value::Array(rows).to_string();
                s.sessions_version += 1;
            }
        });
    }

    fn publish_feed(&mut self, shared: &Arc<Mutex<Shared>>) {
        // The non-message fields the UI reads from the feed. Deltas repeat
        // them, so consumers that read `feed_json` directly (processes
        // page) see a complete picture in either shape.
        let side = {
            let f = &self.feed.feed;
            serde_json::json!({
                "busy": f.busy,
                "note": f.note,
                "unknown_events": f.unknown_events,
                "permissions": f.permissions,
                "forms": f.forms,
                "jobs": f.jobs,
                "project_dir": f.project_dir,
                "context_tokens": f.context_tokens,
                "agent": f.agent,
                "model": f.model,
                "models": f.models,
            })
        };
        let side_changed = self.pub_side.as_ref().map_or(true, |prev| *prev != side);
        let side_now = side.clone();
        let json = {
            let feed = &self.feed.feed;
            // Messages changed this round plus messages appended since the
            // last publish; QML merges them into its copy by index. Only a
            // history rebuild (`structural_dirty`, or a list that shrank)
            // invalidates that copy — then a full snapshot goes out. QML
            // re-parsing a multi-megabyte feed per publish was the stutter
            // in very long chats, streaming or idle.
            let grown = feed.messages.len() >= self.pub_len;
            let mut idxs: Vec<usize> = feed
                .changed
                .iter()
                .copied()
                .filter(|&i| i < feed.messages.len())
                .collect();
            if grown {
                idxs.extend(self.pub_len..feed.messages.len());
            }
            idxs.sort_unstable();
            idxs.dedup();
            let delta_ok = !feed.structural_dirty && grown && idxs.len() <= 32;
            if !delta_ok {
                serde_json::to_string(feed).unwrap_or_else(|_| "{\"messages\":[]}".into())
            } else if !side_changed && idxs.is_empty() {
                // A periodic refetch hit a session that changed nothing:
                // no version bump, so the UI stays quiet (idle chats must
                // not repaint under a scroll).
                return;
            } else {
                let items: Vec<serde_json::Value> = idxs
                    .iter()
                    .map(|&i| serde_json::json!({ "i": i, "msg": &feed.messages[i] }))
                    .collect();
                let mut obj = side;
                obj["delta"] = serde_json::Value::Array(items);
                obj["messages"] = serde_json::json!([]);
                obj.to_string()
            }
        };
        self.pub_side = Some(side_now);
        self.pub_len = self.feed.feed.messages.len();
        self.feed.feed.structural_dirty = false;
        self.feed.feed.changed.clear();
        let busy = self.feed.feed.busy;
        self.last_publish = Some(Instant::now());
        set(shared, |s| {
            s.feed_json = json;
            s.feed_version += 1;
            s.busy = busy;
        });
    }
}

enum StreamOutcome {
    /// Stopped because the worker went away.
    Clean,
    /// The server closed the stream cleanly.
    Ended,
    Error(String),
}

/// Consume one SSE stream until it breaks; report via `tx`.
async fn run_stream(client: &opencode_client::Client, tx: mpsc::UnboundedSender<WorkerMsg>) -> StreamOutcome {
    // Box::pin: the unfold stream's future is not Unpin; Pin<Box<_>> is.
    let mut stream = match opencode_client::client::events(client).await {
        Ok(s) => Box::pin(s),
        Err(e) => return StreamOutcome::Error(e),
    };
    let _ = tx.send(WorkerMsg::StreamUp);
    loop {
        match stream.as_mut().next().await {
            Some(Ok(ev)) => {
                if tx.send(WorkerMsg::Event(ev)).is_err() {
                    return StreamOutcome::Clean;
                }
            }
            Some(Err(e)) => return StreamOutcome::Error(e),
            None => return StreamOutcome::Ended,
        }
    }
}

fn set(shared: &Arc<Mutex<Shared>>, f: impl FnOnce(&mut Shared)) {
    if let Ok(mut g) = shared.lock() {
        f(&mut g);
    }
}

fn session_view(s: &Session) -> serde_json::Value {
    serde_json::json!({
        "id": s.id,
        "projectID": s.project_id.clone().unwrap_or_default(),
        "title": s.display_title(),
        "directory": s.directory(),
        "model": s.model.as_ref().map(|m| m.to_string()),
        "agent": s.agent,
        "outcome": s.outcome,
        "updated": s.time.as_ref().and_then(|t| t.last_activity()),
        "busy": s.time.as_ref().map(|t| t.is_busy()).unwrap_or(false),
    })
}

fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}