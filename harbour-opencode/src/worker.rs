//! The worker thread: owns the opencode client, the SSE stream and the feed.
//!
//! A single-threaded tokio runtime runs here, off the Qt main thread. The
//! loop multiplexes three things: QML commands (polled from a shared queue),
//! server events (pushed by the SSE task) and a slow tick that debounces
//! session-list refreshes.

use std::collections::HashSet;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use futures_util::StreamExt;
use oc_client::feed::{FeedState, MessageView, PartView, Role};
use oc_client::settings::Settings;
use oc_client::types::{EventEnvelope, Session};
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
    client: Option<oc_client::Client>,
    sessions: Vec<Session>,
    current: Option<String>,
    feed: FeedState,
    /// Send on this to stop the SSE task.
    sse_stop: Option<mpsc::UnboundedSender<()>>,
    sse_task: Option<tokio::task::JoinHandle<()>>,
    /// Session list should be refetched (debounced by `SESSION_REFRESH`).
    sessions_dirty: bool,
    last_session_fetch: Option<Instant>,
    /// Server version shown in the status detail while connected.
    detail: String,
    /// Event types already warned about (log once per type).
    logged_unknown: HashSet<String>,
}

const SESSION_REFRESH: Duration = Duration::from_secs(2);
const CMD_TICK: Duration = Duration::from_millis(200);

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
            }
            Some(msg) = rx.recv() => {
                match msg {
                    WorkerMsg::Event(ev) => st.apply_event(ev, &shared).await,
                    WorkerMsg::StreamUp => {
                        log::info!("event stream up");
                        set(&shared, |s| s.detail = st.detail.clone());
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

impl State {
    async fn handle_cmd(&mut self, cmd: Cmd, shared: &Arc<Mutex<Shared>>, tx: &mpsc::UnboundedSender<WorkerMsg>) {
        match cmd {
            Cmd::Connect { url, username, password } => {
                set(shared, |s| {
                    s.connection = "connecting".into();
                    s.detail = String::new();
                });
                let client = oc_client::Client::new(url.clone(), Some((username.clone(), password.clone())));
                match client.info().await {
                    Ok(info) => {
                        log::info!("connected to opencode {} on {}", info.version, info.hostname.as_deref().unwrap_or("?"));
                        // Remember the connection for the next start. The
                        // password is stored in the settings file (0600) and
                        // never logged.
                        let settings = Settings {
                            server_url: url,
                            username,
                            password,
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
                        set(shared, |s| {
                            s.connection = "connected".into();
                            s.detail = self.detail.clone();
                            s.current.clear();
                            s.current_title.clear();
                            s.feed_json = String::new();
                            s.feed_version += 1;
                        });
                        self.refresh_sessions(shared).await;
                        self.start_sse(client, tx.clone());
                    }
                    Err(e) => {
                        // `e` never contains the password (Basic auth lives in
                        // a header reqwest does not render into errors).
                        log::warn!("connect to {url} failed: {e}");
                        set(shared, |s| {
                            s.connection = "error".into();
                            s.detail = e;
                        });
                    }
                }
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
                self.feed = FeedState::new();
                self.sessions_dirty = false;
                set(shared, |s| {
                    s.connection = "disconnected".into();
                    s.detail.clear();
                    s.current.clear();
                    s.current_title.clear();
                    s.busy = false;
                    s.sessions_json = "[]".into();
                    s.sessions_version += 1;
                    s.feed_json = String::new();
                    s.feed_version += 1;
                });
            }
            Cmd::RefreshSessions => {
                self.refresh_sessions(shared).await;
            }
            Cmd::OpenSession { id } => {
                self.current = Some(id.clone());
                self.feed = FeedState::new();
                self.update_current_from_list(shared);
                let Some(client) = self.client.clone() else { return };
                match client.messages(&id).await {
                    Ok(messages) => self.feed.load_history(&messages),
                    Err(e) => {
                        log::warn!("history of {id}: {e}");
                        self.feed.feed.note = Some(format!("history failed: {e}"));
                    }
                }
                // Pending dialogs block the agent — fetch them together with
                // the history so the chat opens with any dialog already up.
                self.refresh_dialogs(shared).await;
            }
            Cmd::CloseSession => {
                self.current = None;
                self.feed = FeedState::new();
                set(shared, |s| {
                    s.current.clear();
                    s.current_title.clear();
                    s.busy = false;
                    s.feed_json = String::new();
                    s.feed_version += 1;
                });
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
                    parts: vec![PartView::Text { text: text.clone() }],
                    live: false,
                });
                self.feed.feed.busy = true;
                self.publish_feed(shared);
                if let Err(e) = client.send_prompt(&current, &text).await {
                    log::warn!("prompt to {current}: {e}");
                    self.feed.feed.note = Some(format!("send failed: {e}"));
                    self.feed.feed.busy = false;
                    self.publish_feed(shared);
                }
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
            Cmd::ReplyPermission { request_id, decision, message } => {
                let Some(client) = self.client.clone() else { return };
                let Some(current) = self.current.clone() else { return };
                let msg = if message.is_empty() { None } else { Some(message.as_str()) };
                match client.reply_permission(&current, &request_id, &decision, msg).await {
                    Ok(()) => {
                        log::info!("permission {request_id}: {decision}");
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
                        self.refresh_dialogs(shared).await;
                    }
                    Err(e) => {
                        log::warn!("cancel form {form_id}: {e}");
                        self.feed.feed.note = Some(format!("cancel failed: {e}"));
                        self.publish_feed(shared);
                    }
                }
            }
            Cmd::Shutdown => {
                // Filtered out by the command loop in `run()` (it returns
                // from there); this arm exists only for exhaustiveness.
            }
        }
    }

    fn start_sse(&mut self, client: oc_client::Client, tx: mpsc::UnboundedSender<WorkerMsg>) {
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
                let view: Vec<serde_json::Value> = self.sessions.iter().map(session_view).collect();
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
            Some(s) => (s.display_title(), s.time.as_ref().map(|t| t.busy.is_some()).unwrap_or(false)),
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
        // Any session.* event can change the session list (titles, order,
        // busy); refetching is debounced in the tick branch.
        if ev.kind.starts_with("session.") {
            self.sessions_dirty = true;
        }
        // Dialog lifecycle events are rare and the refetch is two cheap GETs;
        // they are deliberately NOT gated on a session match (form.created
        // nests the sessionID inside data.form, and payloads may vary).
        let dialog_event =
            ev.kind.starts_with("permission.") || ev.kind.starts_with("form.");
        if !dialog_event {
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
        if dialog_event {
            // The pending lists are the source of truth; event payloads are
            // only a wake-up call.
            self.refresh_dialogs(shared).await;
        } else {
            self.publish_feed(shared);
        }
    }

    /// Fetch the pending permission requests and forms of the current
    /// session and publish the feed. Errors are logged, never fatal: a
    /// failed fetch just means dialogs appear on the next event/open.
    async fn refresh_dialogs(&mut self, shared: &Arc<Mutex<Shared>>) {
        let Some(client) = self.client.clone() else { return };
        let Some(current) = self.current.clone() else { return };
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
        self.feed.set_dialogs(permissions, forms);
        self.publish_feed(shared);
    }

    fn publish_feed(&self, shared: &Arc<Mutex<Shared>>) {
        let json = serde_json::to_string(&self.feed.feed).unwrap_or_else(|_| "{\"messages\":[]}".into());
        let busy = self.feed.feed.busy;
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
async fn run_stream(client: &oc_client::Client, tx: mpsc::UnboundedSender<WorkerMsg>) -> StreamOutcome {
    // Box::pin: the unfold stream's future is not Unpin; Pin<Box<_>> is.
    let mut stream = match oc_client::client::events(client).await {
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
        "title": s.display_title(),
        "directory": s.directory(),
        "model": s.model.as_ref().map(|m| m.to_string()),
        "agent": s.agent,
        "outcome": s.outcome,
        "updated": s.time.as_ref().and_then(|t| t.last_activity()),
        "busy": s.time.as_ref().map(|t| t.busy.is_some()).unwrap_or(false),
    })
}

fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}