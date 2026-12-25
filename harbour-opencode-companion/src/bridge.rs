//! The QML ↔ worker bridge.
//!
//! Threading model (deliberately boring):
//! - The QML main thread owns [`AppBridge`] (a `QObject`).
//! - A worker thread owns all IO (tokio runtime, HTTP, SSE).
//! - QML → worker: [`Cmd`]s pushed into a shared queue, drained by the worker.
//! - Worker → QML: JSON snapshots in [`Shared`], bumped version counters.
//!   Qt signals are never emitted from foreign threads; QML polls
//!   `bridge.status_json()` on a timer and pulls the payloads when a version
//!   changed.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

// Glob import: the QObject derive expands to references to the crate's
// exported macros (qt_base_class!, qt_method!, …) and helpers (MO, …),
// which must be in scope at the use site.
use qmetaobject::*;
use opencode_client::nested_payload;

/// One request from the QML thread to the worker.
#[derive(Debug, Clone)]
pub enum Cmd {
    Connect {
        url: String,
        username: String,
        password: String,
    },
    Disconnect,
    RedeemPairing {
        url: String,
    },
    FetchStats,
    DecodeQr {
        path: String,
    },
    RefreshSessions,
    OpenSession {
        id: String,
    },
    CloseSession,
    SendPrompt {
        text: String,
    },
    /// Switch the session's primary agent — the plan/build mode toggle
    /// (`agent` is a server agent name, normally "plan" or "build").
    SetAgent {
        agent: String,
    },
    /// Switch the session's model (`provider_id`, `model_id`, optional
    /// `variant`; empty variant = default).
    SetModel {
        provider_id: String,
        model_id: String,
        variant: String,
    },
    /// Fetch the FULL text of one message part (a reasoning block or tool
    /// output the feed snapshot only carries truncated) and publish it as
    /// `{mid, idx, text}` (`{"mid","idx","error"}` on failure).
    FetchPartText {
        message_id: String,
        index: i64,
    },
    /// Create a session at `directory` (absolute path on the server) and
    /// open it in the chat.
    NewSession {
        directory: String,
    },
    /// Rename a session (`PATCH /api/session/{id}` `{"title": …}`).
    RenameSession {
        id: String,
        title: String,
    },
    /// Delete a session (and its children).
    DeleteSession {
        id: String,
    },
    /// Queue a compaction summary of the current session's history.
    CompactSession,
    /// Fetch the project list for the "new session" picker.
    ListProjects,
    /// Fetch the saved "always allow" permissions of the current session's
    /// project (`GET /api/permission/saved?projectID=…`).
    ListSavedPermissions,
    /// Revoke one saved permission.
    RemoveSavedPermission {
        id: String,
    },
    /// Fetch the session's per-file diff (`GET …/diff`) for the diff page.
    FetchSessionDiff {
        sessionId: String,
    },
    /// Fetch all automation jobs (`GET /api/experimental/automation`).
    FetchAutomations,
    /// Fetch one session's context-window usage for the chat meter.
    FetchContextUsage {
        sessionId: String,
    },
    /// Fetch one project's VCS info + dirty files (`/api/vcs`, status).
    FetchVcs {
        directory: String,
    },
    /// Fetch a project's working-tree diffs (`/api/vcs/diff?mode=working`).
    FetchVcsDiff {
        directory: String,
    },
    Interrupt,
    /// The UI lost its full-feed baseline (page mounted mid delta-stream):
    /// force the next feed publish to be the complete snapshot.
    FullFeed,
    /// Move the session's active foreground backgroundable tools (running
    /// shell commands) into background observation — `POST …/background`.
    BackgroundSession,
    /// Answer a pending permission request (`decision`: once|always|reject;
    /// empty `message` = no note attached).
    ReplyPermission {
        request_id: String,
        decision: String,
        message: String,
    },
    /// Answer a pending form; `answer_json` is a JSON object mapping field
    /// keys to values (string / number / boolean / array of string).
    ReplyForm {
        form_id: String,
        answer_json: String,
    },
    /// Cancel (dismiss) a pending form.
    CancelForm {
        form_id: String,
    },
    /// Dismiss the error/notice banner (tap on the red banner).
    ClearNote,
    /// Refetch pending dialogs — sent by the QML page when it becomes
    /// active again, in case the event stream died while the app was
    /// suspended.
    RefreshDialogs,
    /// Fetch one shell's accumulated output for the viewer (keyed by
    /// `shell_id`; the result arrives via `Shared::shell_output*`).
    ShowShellOutput {
        shell_id: String,
    },
    /// Sent by `main` after the QML event loop ends; exits the worker loop.
    Shutdown,
}

/// State written by the worker, read by the QML thread. All payloads are
/// pre-serialized JSON strings; `*_version` counters let QML skip parsing
/// unchanged data.
#[derive(Default)]
pub struct Shared {
    /// `disconnected` | `connecting` | `connected` | `error`
    pub connection: String,
    /// Human detail: server version when connected, error message otherwise.
    pub detail: String,
    /// Id of the session currently open in the chat (empty = none).
    pub current: String,
    pub current_title: String,
    pub busy: bool,
    pub sessions_version: u64,
    pub feed_version: u64,
    pub sessions_json: String,
    pub feed_json: String,
    /// Shell the viewer currently shows (echoed back so QML can match).
    pub shell_output_id: String,
    /// Accumulated output text (or the error message) of that shell.
    pub shell_output_text: String,
    /// Bumped on every finished viewer fetch.
    pub shell_output_version: u64,
    /// Project list JSON for the "new session" picker (`{id, canonical, name?}`).
    pub projects_json: String,
    /// Saved permissions JSON of the current session's project, and the
    /// project id it belongs to (empty while unknown).
    pub saved_permissions_json: String,
    pub saved_permissions_project: String,
    pub saved_permissions_version: u64,
    /// Session diff JSON (`[{file, patch, additions, deletions, status}]`)
    /// and the session id it was fetched for (`diffVersion` bumps per fetch).
    pub diff_json: String,
    pub diff_session: String,
    pub diff_version: u64,
    /// Full text of one message part: `{mid, idx, text}` or
    /// `{mid, idx, error}`; `partTextVersion` bumps per fetch.
    pub part_text_json: String,
    pub part_text_version: u64,
    /// Pairing progress/error JSON and its change counter.
    pub pairing_json: String,
    pub pairing_version: u64,
    /// Statistics response or error JSON and its change counter.
    pub stats_json: String,
    pub stats_version: u64,
    /// Automation list (`[Automation.Info]`) or error JSON and its counter.
    pub automations_json: String,
    pub automations_version: u64,
    /// Context usage JSON of one session and its session id
    /// (`contextUsageVersion` bumps per fetch).
    pub usage_json: String,
    pub usage_session: String,
    pub usage_version: u64,
    /// VCS status payload `{info, files}` (or `{"error":…}`) of one project
    /// directory (`vcsVersion` bumps per fetch). `info` is the `/api/vcs`
    /// reply or null when the directory is no repository.
    pub vcs_json: String,
    pub vcs_dir: String,
    pub vcs_version: u64,
    /// VCS working-tree diff payload (`[FileDiff.Info]`, `{"error":…}` or
    /// `[]` for a clean tree) and its directory (`vcsDiffVersion`).
    pub vcs_diff_json: String,
    pub vcs_diff_dir: String,
    pub vcs_diff_version: u64,
    /// Bumped whenever a session is opened or closed (the worker's
    /// `open_session_into` / `close_current`); QML watches it to navigate.
    pub open_version: u64,
    /// True while the opened session's history is still being fetched (the
    /// feed is published empty first, then repopulated). QML shows a loading
    /// indicator so a long history does not look like an empty chat.
    pub history_loading: bool,
}

/// The QObject exposed to QML as the `bridge` context property.
#[derive(Default, QObject)]
pub struct AppBridge {
    base: qt_base_class!(trait QObject),
    commands: Arc<Mutex<Vec<Cmd>>>,
    shared: Arc<Mutex<Shared>>,
    /// Set on the first bridge call from QML — proves the UI loaded and is
    /// polling (diagnostic for the white-screen saga; QML's own console.log
    /// goes to the journal, unreadable for defaultuser).
    qml_hello: AtomicBool,

    // ---- QML-invokable ---------------------------------------------------

    /// Ask the worker to connect (and remember the settings on success).
    connect_server: qt_method!(fn connect_server(&self, url: QString, username: QString, password: QString) {
        self.push(Cmd::Connect {
            url: url.to_string(),
            username: username.to_string(),
            password: password.to_string(),
        });
    }),

    disconnect_server: qt_method!(fn disconnect_server(&self) {
        self.push(Cmd::Disconnect);
    }),

    refresh_sessions: qt_method!(fn refresh_sessions(&self) {
        self.push(Cmd::RefreshSessions);
    }),

    open_session: qt_method!(fn open_session(&self, id: QString) {
        self.push(Cmd::OpenSession { id: id.to_string() });
    }),

    close_session: qt_method!(fn close_session(&self) {
        self.push(Cmd::CloseSession);
    }),

    request_full_feed: qt_method!(fn request_full_feed(&self) {
        self.push(Cmd::FullFeed);
    }),

    send_prompt: qt_method!(fn send_prompt(&self, text: QString) {
        self.push(Cmd::SendPrompt { text: text.to_string() });
    }),

    /// Switch the session's primary agent (plan/build mode). The current
    /// value arrives back through the feed (`feed.agent`).
    set_agent: qt_method!(fn set_agent(&self, agent: QString) {
        self.push(Cmd::SetAgent { agent: agent.to_string() });
    }),

    /// Switch the session's model. The current value arrives back through
    /// the feed (`feed.model`).
    set_model: qt_method!(fn set_model(&self, provider_id: QString, model_id: QString, variant: QString) {
        self.push(Cmd::SetModel {
            provider_id: provider_id.to_string(),
            model_id: model_id.to_string(),
            variant: variant.to_string(),
        });
    }),

    /// Fetch the full text of one message part (truncated reasoning or
    /// tool output) from the server; result via `part_text_json` once
    /// `partTextVersion` changes.
    fetch_part_text: qt_method!(fn fetch_part_text(&self, message_id: QString, index: i32) {
        self.push(Cmd::FetchPartText {
            message_id: message_id.to_string(),
            index: index as i64,
        });
    }),

    /// Create a session at `directory` and open it.
    new_session: qt_method!(fn new_session(&self, directory: QString) {
        self.push(Cmd::NewSession { directory: directory.to_string() });
    }),

    /// Rename a session.
    rename_session: qt_method!(fn rename_session(&self, id: QString, title: QString) {
        self.push(Cmd::RenameSession { id: id.to_string(), title: title.to_string() });
    }),

    /// Delete a session (and its children).
    delete_session: qt_method!(fn delete_session(&self, id: QString) {
        self.push(Cmd::DeleteSession { id: id.to_string() });
    }),

    /// Queue a compaction summary of the current session.
    compact_session: qt_method!(fn compact_session(&self) {
        self.push(Cmd::CompactSession);
    }),

    /// Fetch the project list for the "new session" picker.
    list_projects: qt_method!(fn list_projects(&self) {
        self.push(Cmd::ListProjects);
    }),

    /// Fetch the saved permissions of the current session's project.
    list_saved_permissions: qt_method!(fn list_saved_permissions(&self) {
        self.push(Cmd::ListSavedPermissions);
    }),

    /// Revoke one saved permission.
    remove_saved_permission: qt_method!(fn remove_saved_permission(&self, id: QString) {
        self.push(Cmd::RemoveSavedPermission { id: id.to_string() });
    }),

    /// Fetch the per-file diff of a session (diff page).
    fetch_session_diff: qt_method!(fn fetch_session_diff(&self, session_id: QString) {
        self.push(Cmd::FetchSessionDiff { sessionId: session_id.to_string() });
    }),

    interrupt: qt_method!(fn interrupt(&self) {
        self.push(Cmd::Interrupt);
    }),

    /// Move the session's active foreground backgroundable tools (running
    /// shell commands) into background observation.
    background_session: qt_method!(fn background_session(&self) {
        self.push(Cmd::BackgroundSession);
    }),

    /// Answer a pending permission request. `decision` is one of
    /// `once` | `always` | `reject`; `message` may be empty.
    reply_permission: qt_method!(fn reply_permission(&self, request_id: QString, decision: QString, message: QString) {
        self.push(Cmd::ReplyPermission {
            request_id: request_id.to_string(),
            decision: decision.to_string(),
            message: message.to_string(),
        });
    }),

    /// Answer a pending form. `answer_json` is a JSON object of
    /// field-key → value (validated server-side).
    reply_form: qt_method!(fn reply_form(&self, form_id: QString, answer_json: QString) {
        self.push(Cmd::ReplyForm {
            form_id: form_id.to_string(),
            answer_json: answer_json.to_string(),
        });
    }),

    /// Cancel a pending form.
    cancel_form: qt_method!(fn cancel_form(&self, form_id: QString) {
        self.push(Cmd::CancelForm { form_id: form_id.to_string() });
    }),

    /// Dismiss the error/notice banner.
    clear_note: qt_method!(fn clear_note(&self) {
        self.push(Cmd::ClearNote);
    }),

    /// Refetch pending dialogs (called when the chat page becomes active).
    refresh_dialogs: qt_method!(fn refresh_dialogs(&self) {
        self.push(Cmd::RefreshDialogs);
    }),

    /// Fetch one shell's output for the processes viewer.
    request_shell_output: qt_method!(fn request_shell_output(&self, shell_id: QString) {
        self.push(Cmd::ShowShellOutput { shell_id: shell_id.to_string() });
    }),

    /// Small JSON snapshot polled by QML:
    /// `{connection, detail, current, currentTitle, busy, sessionsVersion, feedVersion}`
    status_json: qt_method!(fn status_json(&self) -> QString {
        if !self.qml_hello.swap(true, Ordering::Relaxed) {
            log::info!("qml is alive: first status_json() call from the UI");
        }
        let guard = match self.shared.lock() {
            Ok(g) => g,
            Err(_) => return QString::from("{\"connection\":\"error\"}"),
        };
        let json = serde_json::json!({
            "connection": guard.connection.clone(),
            "detail": guard.detail.clone(),
            "current": guard.current.clone(),
            "currentTitle": guard.current_title.clone(),
            "busy": guard.busy,
            "sessionsVersion": guard.sessions_version,
            "feedVersion": guard.feed_version,
            "shellOutputVersion": guard.shell_output_version,
            "savedPermissionsVersion": guard.saved_permissions_version,
            "diffVersion": guard.diff_version,
            "partTextVersion": guard.part_text_version,
            "pairingVersion": guard.pairing_version,
            "statsVersion": guard.stats_version,
            "automationsVersion": guard.automations_version,
            "contextUsageVersion": guard.usage_version,
            "vcsVersion": guard.vcs_version,
            "vcsDiffVersion": guard.vcs_diff_version,
            "openVersion": guard.open_version,
            "historyLoading": guard.history_loading,
        });
        QString::from(json.to_string().as_str())
    }),

    /// Full session list JSON (fetch when `sessionsVersion` changed).
    sessions_json: qt_method!(fn sessions_json(&self) -> QString {
        match self.shared.lock() {
            Ok(g) => QString::from(g.sessions_json.as_str()),
            Err(_) => QString::from("[]"),
        }
    }),

    /// Full feed JSON of the current session (fetch when `feedVersion` changed).
    feed_json: qt_method!(fn feed_json(&self) -> QString {
        match self.shared.lock() {
            Ok(g) => QString::from(g.feed_json.as_str()),
            Err(_) => QString::from("{\"messages\":[]}"),
        }
    }),

    /// Shell viewer payload `{id, text}` (fetch when `shellOutputVersion`
    /// changed). `text` carries the error message when the fetch failed.
    shell_output_json: qt_method!(fn shell_output_json(&self) -> QString {
        match self.shared.lock() {
            Ok(g) => QString::from(
                serde_json::json!({ "id": g.shell_output_id.as_str(),
                                    "text": g.shell_output_text.as_str() })
                    .to_string()
                    .as_str(),
            ),
            Err(_) => QString::from("{\"id\":\"\",\"text\":\"\"}"),
        }
    }),

    /// Project list JSON for the "new session" picker.
    projects_json: qt_method!(fn projects_json(&self) -> QString {
        match self.shared.lock() {
            Ok(g) => QString::from(g.projects_json.as_str()),
            Err(_) => QString::from("[]"),
        }
    }),

    /// Saved permissions of the current session's project: `{project, data}`
    /// — `data` carries the error message when the fetch failed.
    saved_permissions_json: qt_method!(fn saved_permissions_json(&self) -> QString {
        match self.shared.lock() {
            Ok(g) => QString::from(
                nested_payload("project", &g.saved_permissions_project, &g.saved_permissions_json)
                    .to_string()
                    .as_str(),
            ),
            Err(_) => QString::from("{\"project\":\"\",\"data\":[]}"),
        }
    }),

    /// Full part text `{mid, idx, text}` (or `{mid, idx, error}`) of the
    /// last `fetch_part_text` request (read when `partTextVersion` changed).
    part_text_json: qt_method!(fn part_text_json(&self) -> QString {
        match self.shared.lock() {
            Ok(g) => QString::from(g.part_text_json.as_str()),
            Err(_) => QString::from(""),
        }
    }),

    /// Session diff payload `{session, data}` (fetch when `diffVersion`
    /// changed). `data` is the JSON array of FileDiff.Info or an error object.
    diff_json: qt_method!(fn diff_json(&self) -> QString {
        match self.shared.lock() {
            Ok(g) => QString::from(
                nested_payload("session", &g.diff_session, &g.diff_json)
                    .to_string()
                    .as_str(),
            ),
            Err(_) => QString::from("{\"session\":\"\",\"data\":[]}"),
        }
    }),

    /// Redeem a scanned `/auth/connect/<code>` pairing URL.
    redeem_pairing: qt_method!(fn redeem_pairing(&self, url: QString) {
        self.push(Cmd::RedeemPairing { url: url.to_string() });
    }),

    /// Fetch aggregate session statistics.
    fetch_stats: qt_method!(fn fetch_stats(&self) {
        self.push(Cmd::FetchStats);
    }),

    /// Fetch all automation jobs of the server (automations page).
    fetch_automations: qt_method!(fn fetch_automations(&self) {
        self.push(Cmd::FetchAutomations);
    }),

    /// Fetch one session's context-window usage (chat meter).
    fetch_context_usage: qt_method!(fn fetch_context_usage(&self, session_id: QString) {
        self.push(Cmd::FetchContextUsage { sessionId: session_id.to_string() });
    }),

    /// Fetch a project's VCS info + dirty files (VCS status page).
    fetch_vcs: qt_method!(fn fetch_vcs(&self, directory: QString) {
        self.push(Cmd::FetchVcs { directory: directory.to_string() });
    }),

    /// VCS status payload `{directory, data}` (fetch when `vcsVersion`
    /// changed); `data` is `{info, files}` or an error object.
    vcs_json: qt_method!(fn vcs_json(&self) -> QString {
        match self.shared.lock() {
            Ok(g) => QString::from(
                nested_payload("directory", &g.vcs_dir, &g.vcs_json)
                    .to_string()
                    .as_str(),
            ),
            Err(_) => QString::from("{\"directory\":\"\",\"data\":{}}"),
        }
    }),

    /// Fetch a project's working-tree diffs (VCS status page detail).
    fetch_vcs_diff: qt_method!(fn fetch_vcs_diff(&self, directory: QString) {
        self.push(Cmd::FetchVcsDiff { directory: directory.to_string() });
    }),

    /// VCS diff payload `{directory, data}` (fetch when `vcsDiffVersion`
    /// changed); `data` is the JSON array of FileDiff.Info or an error.
    vcs_diff_json: qt_method!(fn vcs_diff_json(&self) -> QString {
        match self.shared.lock() {
            Ok(g) => QString::from(
                nested_payload("directory", &g.vcs_diff_dir, &g.vcs_diff_json)
                    .to_string()
                    .as_str(),
            ),
            Err(_) => QString::from("{\"directory\":\"\",\"data\":[]}"),
        }
    }),

    /// Decode a QR image captured by the camera.
    decode_qr: qt_method!(fn decode_qr(&self, path: QString) {
        self.push(Cmd::DecodeQr { path: path.to_string() });
    }),

    pairing_json: qt_method!(fn pairing_json(&self) -> QString {
        match self.shared.lock() {
            Ok(g) => QString::from(g.pairing_json.as_str()),
            Err(_) => QString::from("{\"error\":\"bridge unavailable\"}"),
        }
    }),

    stats_json: qt_method!(fn stats_json(&self) -> QString {
        match self.shared.lock() {
            Ok(g) => QString::from(g.stats_json.as_str()),
            Err(_) => QString::from("{\"error\":\"bridge unavailable\"}"),
        }
    }),

    automations_json: qt_method!(fn automations_json(&self) -> QString {
        match self.shared.lock() {
            Ok(g) => QString::from(g.automations_json.as_str()),
            Err(_) => QString::from("{\"error\":\"bridge unavailable\"}"),
        }
    }),

    /// Context usage payload `{session, data}` (fetch when
    /// `contextUsageVersion` changed). `data` is the usage object or an
    /// error object.
    context_usage_json: qt_method!(fn context_usage_json(&self) -> QString {
        match self.shared.lock() {
            Ok(g) => QString::from(
                nested_payload("session", &g.usage_session, &g.usage_json)
                    .to_string()
                    .as_str(),
            ),
            Err(_) => QString::from("{\"session\":\"\",\"data\":{}}"),
        }
    }),

    /// Diagnostic: QML pages call this from `Component.onCompleted` so the
    /// stderr log shows exactly which page loaded.
    diag: qt_method!(fn diag(&self, msg: QString) {
        log::info!("qml: {}", msg.to_string());
    }),
}

impl AppBridge {
    /// Startup auto-connect (the `qt_method!` invokables are private; this
    /// is the pub entry point for the Rust side).
    pub fn connect(&self, url: &str, username: &str, password: &str) {
        self.push(Cmd::Connect {
            url: url.to_string(),
            username: username.to_string(),
            password: password.to_string(),
        });
    }

    /// Clones of the queues, handed to the worker thread before the bridge is
    /// pinned for QML.
    pub fn queues(&self) -> (Arc<Mutex<Vec<Cmd>>>, Arc<Mutex<Shared>>) {
        (self.commands.clone(), self.shared.clone())
    }

    /// Ask the worker to exit its loop. Called after the QML event loop
    /// ends; without this the worker thread runs forever and `join()` hangs.
    pub fn shutdown(&self) {
        self.push(Cmd::Shutdown);
    }

    fn push(&self, cmd: Cmd) {
        if let Ok(mut q) = self.commands.lock() {
            q.push(cmd);
        }
    }
}
