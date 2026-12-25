import QtQuick 2.6
import Sailfish.Silica 1.0
import "../utils/md.js" as MD
import "../utils"

Page {
    id: page

    property string sessionId: ""
    property string currentTitle: ""
    // Feed snapshot: { messages: [{id, role, model, created, live, parts:[...]}],
    //                  busy, note, unknown_events, permissions: [], forms: [],
    //                  agent, model, models: [{id, providerID, name,
    //                  variants: [{id}]}], jobs: [] }
    property var feed: ({ messages: [], busy: false, note: null, unknown_events: 0,
                          permissions: [], forms: [], jobs: [], agent: null,
                          model: null, models: [] })
    property int feedVersion: -1
    /// An `open_session` for this page's sessionId is in flight (or the
    /// worker's current session differs and we are re-asserting it). While
    /// true the poll does not re-send `open_session`; it clears once the
    /// worker's `current` matches this page's `sessionId`.
    property bool reopenPending: false
    /// The sessionId for which `open_session` was last sent from
    /// onCompleted/onSessionIdChanged. Pushing a page with `{sessionId: id}`
    /// fires BOTH handlers for the same initial id, so without this guard the
    /// worker opens (and re-fetches the history of) the session twice — the
    /// loading indicator flashing loading → content → loading → content.
    property string openedSessionId: ""
    /// message.id -> {key, rows} memoization of `partRows` for committed
    /// (immutable) messages — the flick-scroll fast path. Cleared on session
    /// switch and on full transcript rebuilds.
    property var rowsCache: ({})
    /// The worker is fetching this session's history (a long transcript
    /// takes a while). True only while the worker's current session is this
    /// page's; drives the centred loading indicator below.
    property bool historyLoading: false

    /// Send `open_session` for the current sessionId, at most once per
    /// session. Shared by Component.onCompleted and onSessionIdChanged, both
    /// of which fire for the initial sessionId when the page is pushed with
    /// `{sessionId: id}`.
    function openSessionIfNeeded() {
        if (sessionId.length === 0) return
        if (sessionId === page.openedSessionId) return
        page.openedSessionId = sessionId
        page.reopenPending = true
        page.rowsCache = ({})
        page.partTexts = ({})
        page.partTextRequested = ({})
        bridge.open_session(sessionId)
    }

    /// Re-assert this page's session on the worker. Called when the page
    /// becomes active and from the poll whenever the worker's current
    /// session is not this one (e.g. the user came back from another
    /// chat). Guarded by `reopenPending` so it fires at most once per
    /// divergence.
    function ensureCurrent() {
        if (page.sessionId.length === 0 || page.reopenPending) return
        page.reopenPending = true
        bridge.open_session(page.sessionId)
    }

    /// Context-window usage of the open session (`…/context/usage`),
    /// rendered as a meter under the header; null until the first result
    /// (or on error/old servers — then the meter stays hidden).
    property var usage: null
    property int usageVersion: -1
    /// When the usage was last requested (Date.now) — refetches are
    /// throttled to one per 5 s so a chatty feed does not spam the API.
    property real lastUsageFetch: 0

    function fetchUsage() {
        if (page.sessionId.length === 0) return
        page.lastUsageFetch = Date.now()
        bridge.fetch_context_usage(page.sessionId)
    }

    function loadUsage() {
        try {
            var o = JSON.parse(bridge.context_usage_json())
            if (o.session !== page.sessionId) return
            var d = o.data
            page.usage = (d && d.window) ? d : null
        } catch (e) {
            // bridge not ready yet
        }
    }
    // Stick-to-bottom while the agent streams; cleared when the user
    // scrolls up, restored when they scroll back to the end.
    property bool stickToBottom: true
    /// Unified dim levels (audit: no scattered opacity magic numbers):
    /// `dimOpacity` for secondary content, `hintOpacity` for the italic
    /// tap-to-expand hints.
    readonly property real dimOpacity: 0.7
    readonly property real hintOpacity: 0.85
    /// Extra bottom air inside chat bubbles: generous padding plus one
    /// text line of slack for reflowing streamed text (see the bubble).
    readonly property real bubbleBottomAir: Math.round(Theme.paddingMedium
                                                        + Theme.fontSizeSmall * 1.35)

    // ---- dialog state (permissions / forms) ---------------------------------
    //
    // The Rust feed carries the server's pending lists verbatim
    // (`feed.permissions`, `feed.forms`). The lists are the single source
    // of truth: every reply/cancel and every `permission.*`/`form.*` event
    // triggers a refetch worker-side, and the dialogs simply follow what
    // is pending. Silica Dialog open/close are methods, so visibility is
    // tracked here and synced from the poll timer.

    /// User-entered form answers, field key → value. Page-level so the
    /// state survives delegate rebuilds while the user types.
    property var formAnswers: ({})
    /// Client-side validation message shown inside the form dialog.
    property string dlgError: ""
    property bool permDlgShown: false
    property bool formDlgShown: false
    property bool permDlgDismissed: false
    property bool formDlgDismissed: false
    /// Last-seen server note. A change re-enables submit buttons: a new
    /// note means the previous reply finished (success clears it, failure
    /// replaces it), so the user may act again.
    property string lastNote: ""
    /// A submit/cancel is in flight — blocks double taps. The server answers
    /// the second one with 409 FormAlreadySettled, which used to surface as
    /// a stream of red "reply failed" banners.
    property bool formBusy: false
    property bool permBusy: false
    /// An agent (plan/build mode) switch is in flight — blocks double taps;
    /// cleared by the next feed update (the switch publishes either way).
    property bool modeBusy: false
    /// A model switch is in flight — same pattern.
    property bool modelBusy: false
    /// Model picker dialog state (shown while tapping the model word).
    property bool modelDlgShown: false
    /// Last model-switch/compat result note is the feed's own `note`.
    /// Flat render rows for the form dialog — one control per row, see
    /// `rebuildFormRows`.
    property var formRows: []
    /// Id of the form the current rows/answers belong to.
    property string activeFormId: ""
    /// Which reasoning parts are expanded, keyed "messageId:partIndex".
    /// Reasoning is hidden by default; page-level state so live in-place
    /// updates never collapse an open section.
    property var reasoningExpanded: ({})

    /// Same pattern for tool calls: the status row stays visible, the
    /// command input and output text are hidden until tapped.
    property var toolExpanded: ({})
    /// Expanded state of compacted activity groups (consecutive
    /// tool/reasoning runs), keyed "messageId:startIndex".
    property var groupExpanded: ({})
    /// Full texts of truncated parts (reasoning blocks, tool outputs)
    /// fetched from the server on expand, keyed "messageId#partIndex".
    /// In-place updates — `partTextTick` gives the rows a change signal.
    property var partTexts: ({})
    /// Keys whose fetch has been sent (cleared when the answer lands).
    property var partTextRequested: ({})
    /// Mirror of the bridge's `partTextVersion`.
    property int partTextVersion: 0
    /// When the (multi-MB) feed JSON was last parsed — throttles refresh of
    /// huge feeds during streaming (see the poll).
    property real lastFeedParse: 0
    /// Bumped on every merged part text so bindings that read `partTexts`
    /// re-evaluate (JS-object mutation alone would not notify them).
    property int partTextTick: 0

    /// Text of part `idx` of `mid`: the fetched full text when available,
    /// otherwise the feed's (possibly truncated) `fallback`.
    function partText(mid, idx, fallback) {
        if (page.partTextTick < 0) return ""   // dependency sink
        var v = page.partTexts[mid + "#" + idx]
        return v !== undefined ? v : fallback
    }

    /// Fetch the server-side full text of a truncated part — once per key,
    /// and only when the feed actually flagged it truncated.
    function requestPartText(mid, idx, truncated) {
        if (truncated !== true) return
        var k = mid + "#" + idx
        if (page.partTextRequested[k]) return
        page.partTextRequested[k] = true
        bridge.fetch_part_text(mid, idx)
    }

    /// True while a fetched text was asked for but has not arrived.
    function partTextLoading(mid, idx) {
        if (page.partTextTick < 0) return false   // dependency sink
        var k = mid + "#" + idx
        return page.partTextRequested[k] === true && page.partTexts[k] === undefined
    }
    /// Bumped whenever the ROW STRUCTURE of any message can change
    /// (group expand/collapse adds/removes member rows). Every message
    /// delegate mirrors it in `rv` and re-syncs its row model — the
    /// delegates have no other way to hear about a group toggle.
    property int rowsVersion: 0

    function toggleReasoning(key) {
        var next = {}
        var m = page.reasoningExpanded
        for (var k in m) next[k] = m[k]
        next[key] = !m[key]
        page.reasoningExpanded = next
    }

    function toggleTool(key) {
        var next = {}
        var m = page.toolExpanded
        for (var k in m) next[k] = m[k]
        next[key] = !m[key]
        page.toolExpanded = next
    }

    function toggleGroup(key) {
        var next = {}
        var m = page.groupExpanded
        for (var k in m) next[k] = m[k]
        next[key] = !m[key]
        page.groupExpanded = next
        // Member rows appear/disappear: every delegate must re-sync.
        page.rowsVersion++
    }

    /// A tool call counts as running while executing (or announced while
    /// the session is busy — stale pending rows in idle history must not).
    function toolRunning(t) {
        if (!t) return false
        return t.status === "running"
               || (t.status === "pending" && page.feed.busy)
    }

    /// Tools `POST …/background` can actually move: running shell-style
    /// jobs. Thinking or a non-shell tool must not offer the action — the
    /// endpoint would only no-op on them.
    function backgroundable(t) {
        if (!t || t.kind !== "tool") return false
        var n = (t.name || "").toLowerCase()
        return n === "shell" || n === "bash" || n === "exec" || n === "execute"
    }

    /// Activity-group label, as in the opencode TUI's `activitySummary`:
    /// finished work counted by kind — "2 commands, 1 edit, 3 thoughts,
    /// 4 reads". Running items are not counted; they drive the spinner and
    /// the `busyLabel` shown while nothing has finished yet.
    function activityLabel(cmds, edits, thoughts, reads, tools) {
        var bits = []
        if (cmds > 0) bits.push(qsTr("%n command", "", cmds))
        if (edits > 0) bits.push(qsTr("%n edit", "", edits))
        if (thoughts > 0) bits.push(qsTr("%n thought", "", thoughts))
        if (reads > 0) bits.push(qsTr("%n read", "", reads))
        if (tools > 0) bits.push(qsTr("%n tool", "", tools))
        return bits.join(", ")
    }

    /// Status line for a still-running item (TUI `busyLabel`): "Thinking…"
    /// for reasoning, "Running/Preparing <noun>…" for a tool. shell is a
    /// "command", execute is "code"; other tools keep their own name.
    function busyLabel(part) {
        if (part.kind === "reasoning") return qsTr("Thinking…")
        var name = (part.name || "").toLowerCase()
        var noun = name === "shell" ? qsTr("command")
                 : name === "execute" ? qsTr("code")
                 : (part.name || qsTr("command"))
        var verb = part.status === "streaming" ? qsTr("Preparing") : qsTr("Running")
        return verb + " " + noun + "…"
    }

    /// Emit one activity run — a contiguous run of tool/reasoning parts —
    /// as render rows, grouped as in the opencode TUI. Every run compact
    /// into ONE summary row (TUI `ActivityGroup`: even a lone tool renders
    /// as "+ 1 command", not as its own line) whose label counts the
    /// finished work by kind ("2 commands, 1 read, 3 thoughts").
    /// The summary carries a spinner while anything in the run is still
    /// running (and the group is collapsed), a red/green dot once done.
    /// Member rows appear only while the group is expanded.
    ///
    /// The summary row carries PRECOMPUTED SCALARS — `rowText` is the label,
    /// `rowRunning`/`rowFailed` drive the spinner and dot. The members are
    /// NOT stored as a role: a `rowParts` array-of-objects role read back as
    /// empty on the device (Qt 5.6 ListModel role corruption), so scalars
    /// only. Row objects use ListModel role names (`rowType`, `rowIdx`, …);
    /// Qt 5.6 exposes ListModel entries by their keys, not via `modelData`
    /// of a plain array. NO NULL ROLE VALUES: empty slots use {} / false,
    /// which resolve fine where null would not.
    function emitActivity(rows, message, parts, ids, start) {
        if (ids.length === 0) return
        var cmds = 0
        var edits = 0
        var thoughts = 0
        var reads = 0
        var tools = 0
        var failed = false
        var finished = 0
        var activePart = null
        var shellActive = false
        // Last VISIBLE part: invisible fillers at the end must not hide the
        // fact that this reasoning part is the live, still-streaming one.
        var lastIdx = -1
        for (var k = parts.length - 1; k >= 0; k--) {
            if (partVisible(parts[k])) { lastIdx = k; break }
        }
        for (var i = 0; i < ids.length; i++) {
            var p = parts[ids[i]]
            if (p.kind === "reasoning") {
                // A reasoning part is still streaming only when it is the
                // message's last part and the message is live.
                if (message.live && ids[i] === lastIdx) {
                    if (activePart === null) activePart = p
                } else {
                    thoughts++
                    finished++
                }
                continue
            }
            // Tool part.
            var name = (p.name || "").toLowerCase()
            if (p.status === "failed") failed = true
            if (toolRunning(p)) {
                if (activePart === null) activePart = p
                if (backgroundable(p)) shellActive = true
                continue
            }
            finished++
            if (name === "shell") cmds++
            else if (name === "edit" || name === "write" || name === "patch") edits++
            else if (name === "read") reads++
            else tools++
        }
        var expanded = page.groupExpanded[message.id + ":" + start] === true
        // While something in the run is still working, lead with its busy
        // status (TUI shows the live action, not just completed counts) and
        // append what is already done. Once idle, show only the counts.
        var running = activePart !== null
        var doneText = finished > 0
                ? activityLabel(cmds, edits, thoughts, reads, tools) : ""
        var label = running
                ? (doneText.length > 0
                   ? busyLabel(activePart) + "  ·  " + doneText
                   : busyLabel(activePart))
                : doneText
        rows.push({ rowType: "summary", rowIdx: -1, rowPart: {},
                    rowText: label, rowStart: start,
                    rowRunning: running && !expanded,
                    rowFailed: failed, rowShell: shellActive })
        if (expanded) {
            for (var j = 0; j < ids.length; j++) {
                var m = parts[ids[j]]
                rows.push({ rowType: m.kind, rowIdx: ids[j], rowPart: m,
                            rowText: "", rowStart: -1,
                            rowRunning: false, rowFailed: false,
                            rowShell: false })
            }
        }
    }

    /// Flat render rows for one message, grouped as in the opencode TUI:
    /// every contiguous run of visible tool/reasoning parts becomes one
    /// activity group; visible text, notice and unknown parts break the run
    /// and render in place. (The TUI's `partPath` gives text an empty
    /// grouping path, so a bridging sentence between two tool calls starts a
    /// new group — while whitespace-only text parts are invisible fillers
    /// that break nothing, see `partVisible`.) Pure
    /// function — its result is pushed into the delegate's row ListModel by
    /// `syncRows`, which diffs it against the previous rows so streaming
    /// text updates become in-place `set()` calls instead of destroying
    /// every delegate.
    function partRows(message) {
        // Committed messages are immutable (applyMessages only ever updates
        // live ones), so their rows are memoized: a long transcript flicked
        // through pays the markdown splitting ONCE per message, not once per
        // delegate creation. Live messages bypass the cache. Keyed by
        // content shape; any group toggle bumps rowsVersion and re-keys
        // everything once (expansion changes the row list).
        var live = message.live === true
        var key = live ? "" : rowsCacheKey(message)
        if (!live) {
            var hit = page.rowsCache[message.id]
            if (hit && hit.key === key) return hit.rows
        }
        var rows = computeRows(message)
        if (!live) page.rowsCache[message.id] = { key: key, rows: rows }
        return rows
    }

    /// Cache key for a committed message's rows: part count + total text
    /// length + the global rows version (group toggles change structure).
    function rowsCacheKey(message) {
        var parts = message.parts || []
        var len = 0
        for (var i = 0; i < parts.length; i++) {
            var p = parts[i]
            len += ((p.text !== undefined ? p.text : (p.raw || "")) + "").length
        }
        return page.rowsVersion + ":" + parts.length + ":" + len
    }

    /// TUI visibility rule (`rows.ts`: a part with no visible text is never
    /// projected into the timeline): whitespace-only text parts and thoughts
    /// that are empty or pure `[REDACTED]` markers do not exist for the UI.
    /// The server emits empty bridging text parts between most steps — as
    /// invisible fillers they neither render nor end an activity run, which
    /// is what keeps a long tool sequence in ONE group instead of a wall of
    /// "1 thought, 1 read" boxes.
    function partVisible(p) {
        if (p.kind === "text") return ((p.text || "") + "").trim().length > 0
        if (p.kind === "reasoning") {
            return ((p.text || "") + "").replace(/\[REDACTED\]/g, "").trim().length > 0
        }
        return true
    }

    /// Open a tapped link only when it is a web/mail URL — link targets come
    /// from model output, and the rich-text engine would otherwise hand the
    /// handler arbitrary schemes (file:, qrc:, data:).
    function openLink(link) {
        if (/^(https?:\/\/|mailto:)/i.test(link + "")) Qt.openUrlExternally(link)
    }

    function computeRows(message) {
        var parts = message.parts || []
        var rows = []
        var i = 0
        while (i < parts.length) {
            var p = parts[i]
            if (!partVisible(p)) {
                i++
                continue
            }
            if (p.kind === "tool" || p.kind === "reasoning") {
                // Contiguous run of visible tool/reasoning parts: one
                // activity group. Invisible fillers inside the run are
                // skipped without breaking it (see `partVisible`).
                var start = i
                var ids = []
                while (i < parts.length) {
                    if (!partVisible(parts[i])) i++
                    else if (parts[i].kind === "tool" || parts[i].kind === "reasoning") {
                        ids.push(i)
                        i++
                    } else break
                }
                emitActivity(rows, message, parts, ids, start)
            } else if (p.kind === "notice") {
                // System marker (agent/model switch, injected input): verbatim
                // plain text — no markdown, no code/table splitting.
                rows.push({ rowType: "notice", rowIdx: i, rowPart: {},
                            rowText: p.text || "", rowStart: -1,
                            rowRunning: false, rowFailed: false,
                            rowShell: false })
                i++
            } else {
                // Text (or an unknown kind, whose `raw` text we extract):
                // split into prose/code segments; code segments render as
                // horizontally scrollable rows. Empty/whitespace text parts
                // (a step that streamed no real answer) render nothing.
                var raw = p.text !== undefined ? p.text : (p.raw || "")
                if (raw.trim().length > 0) {
                    var segs = MD.mdSegments(raw)
                    for (var s = 0; s < segs.length; s++) {
                        rows.push({ rowType: segs[s].type, rowIdx: i, rowPart: {},
                                    rowText: segs[s].text, rowStart: -1,
                                    rowRunning: false, rowFailed: false,
                                    rowShell: false })
                    }
                }
                i++
            }
        }
        return rows
    }

    /// Structural key of a row: its type + the part index it belongs to
    /// (summaries key on their run start, since `rowIdx` is -1 for all).
    /// Two row lists with the same key sequence differ only in CONTENT
    /// (streamed text) — those updates go through `set()` and never
    /// recreate a delegate.
    function rowKey(r) {
        if (r.rowType === "summary") return "summary:" + r.rowStart
        return r.rowType + ":" + (r.rowIdx === undefined ? -1 : r.rowIdx)
    }

    /// Diff `partRows(message)` into the delegate's row ListModel:
    /// matching prefix rows are updated in place (`set()` — no delegate
    /// recreation), surplus rows are removed, new rows appended. Called
    /// on message change, delegate creation, and group toggles (`rv`).
    function syncRows(model, message) {
        var t0 = Date.now()
        var rows = partRows(message)
        var n = rows.length
        var m = model.count
        var i = 0
        while (i < n && i < m) {
            var oldR = model.get(i)
            if (rowKey(oldR) !== rowKey(rows[i])) break
            if (!rowEqual(oldR, rows[i])) model.set(i, rows[i])
            i++
        }
        while (model.count > i) model.remove(model.count - 1)
        for (; i < n; i++) model.append(rows[i])
    }

    /// Field-wise row equality — replaces two JSON.stringify calls per row
    /// (serializing multi-KB markdown text just to compare it is the single
    /// most expensive thing the old diff did). String compares short-circuit
    /// on length, so unchanged streamed text is nearly free.
    function rowEqual(a, b) {
        if (a.rowType !== b.rowType) return false
        if (a.rowIdx !== b.rowIdx) return false
        if (a.rowStart !== b.rowStart) return false
        if ((a.rowText || "") !== (b.rowText || "")) return false
        if ((a.rowRunning === true) !== (b.rowRunning === true)) return false
        if ((a.rowFailed === true) !== (b.rowFailed === true)) return false
        if ((a.rowShell === true) !== (b.rowShell === true)) return false
        var pa = a.rowPart
        var pb = b.rowPart
        if (pa === pb) return true
        if (!pa || !pb) return false
        if ((pa.kind || "") !== (pb.kind || "")) return false
        if ((pa.name || "") !== (pb.name || "")) return false
        if ((pa.status || "") !== (pb.status || "")) return false
        if ((pa.text || "") !== (pb.text || "")) return false
        if ((pa.input || "") !== (pb.input || "")) return false
        if ((pa.output || "") !== (pb.output || "")) return false
        if ((pa.diff || "") !== (pb.diff || "")) return false
        return true
    }

    // Message history model — updated in place by `applyMessages`.
    ListModel {
        id: msgModel
    }

    Component.onCompleted: page.openSessionIfNeeded()

    onSessionIdChanged: page.openSessionIfNeeded()

    // Coming back from the cover / a backgrounded state: the SSE stream may
    // have died while the app was suspended, so pull the pending dialogs
    // (and therefore any dialog answered on the desktop) again. Re-opening
    // this page's session if another chat took over is handled by the poll
    // timer (it re-asserts whenever `current` differs) — not here, so that
    // closing a dialog does not refetch the whole history.
    onStatusChanged: {
        if (status === PageStatus.Active && sessionId.length > 0) {
            bridge.refresh_dialogs()
        }
    }

    function send() {
        var t = inputField.text.trim()
        if (t.length === 0) return
        bridge.send_prompt(t)
        inputField.text = ""
        page.stickToBottom = true
        scrollTimer.restart()
    }

    /// The session's primary agent — opencode's "plan"/"build" modes.
    /// Unknown/custom agents pass through for display unchanged.
    function currentMode() {
        return page.feed.agent || ""
    }

    /// The mode the toggle pill switches TO: plan ⇄ build (the two
    /// primary agents); any other agent switches to plan first.
    function nextMode() {
        return page.currentMode() === "plan" ? "build" : "plan"
    }

    /// Current model as "providerID/id" (`feed.model`), and the short word
    /// shown in the composer: the model id without the provider prefix and
    /// without the "-free" suffix-free plain id (opencode shows the bare
    /// model name, e.g. "deepseek-v4.1-flash").
    function currentModel() {
        return page.feed.model || ""
    }
    function modelWord() {
        var m = page.currentModel()
        var i = m.indexOf("/")
        m = i >= 0 ? m.substring(i + 1) : m
        // Keep the composer word short: a 24-char cap with an ellipsis (a
        // Label elided against its own implicitWidth would be a binding loop).
        if (m.length > 22) m = m.substring(0, 21) + "…"
        return m
    }
    /// Split "providerID/id" into parts for the picker's highlight + matching.
    function modelProvider() {
        var m = page.currentModel()
        var i = m.indexOf("/")
        return i >= 0 ? m.substring(0, i) : ""
    }
    function modelId() {
        var m = page.currentModel()
        var i = m.indexOf("/")
        return i >= 0 ? m.substring(i + 1) : m
    }
    /// Find the picker entry matching the current model (null if unknown).
    function currentModelEntry() {
        var list = page.feed.models || []
        var pid = page.modelProvider(), mid = page.modelId()
        for (var i = 0; i < list.length; i++) {
            if (list[i].providerID === pid && list[i].id === mid) return list[i]
        }
        return null
    }
    /// Pick a model from the picker: entry + optional variant. Closes the
    /// dialog and publishes the request; the feed's `model` updates on OK.
    function pickModel(entry, variant) {
        if (!entry || page.modelBusy) return
        page.modelBusy = true
        page.closeModelPicker()
        bridge.set_model(entry.providerID || "", entry.id || "", variant || "")
    }
    function openModelPicker() {
        if ((page.feed.models || []).length === 0) return
        page.modelDlgShown = true
        modelDialog.open()
    }
    function closeModelPicker() {
        page.modelDlgShown = false
        modelDialog.close()
    }

    function fmtTime(ms) {
        if (!ms) return ""
        return Qt.formatTime(new Date(ms), "HH:mm")
    }

    /// Metadata line under an assistant message: model · time · tok/s.
    /// `tps` (generated tokens per second) appears once the message has
    /// settled and its token counts are known.
    /// 47270 -> "47.3k" — compact token counts for the header.
    function fmtTokens(n) {
        if (n < 1000) return "" + n
        if (n < 1000000) return (Math.round(n / 100) / 10) + "k"
        return (Math.round(n / 100000) / 10) + "M"
    }

    function metaLine(message) {
        var bits = []
        if ((message.model || "").length > 0) bits.push(message.model)
        if ((message.created || 0) > 0) bits.push(page.fmtTime(message.created))
        if ((message.tps || 0) > 0) bits.push(message.tps + " tok/s")
        return bits.join("  ·  ")
    }

    function permList() { return page.feed.permissions || [] }
    function formList() { return page.feed.forms || [] }

    /// Follow the pending lists: open/close the dialogs, show the banner
    /// when one was pulley-dismissed while still pending. Permissions take
    /// precedence (they block a running tool call).
    function syncDialogs() {
        var perms = page.permList()
        var forms = page.formList()
        if (perms.length > 0) {
            if (!page.permDlgShown) {
                page.permDlgShown = true
                permissionDialog.open()
            }
        } else if (page.permDlgShown) {
            page.permDlgShown = false
            page.permDlgDismissed = false
            permissionDialog.close()
        }
        if (perms.length === 0 && forms.length > 0 && !page.formDlgDismissed) {
            // A different form (or none seen yet): rebuild the rows and
            // reset the answers for it. The rows stay stable while the same
            // form is pending, so typing is never disturbed by a poll.
            if (forms[0].id !== page.activeFormId) page.rebuildFormRows()
            if (!page.formDlgShown) {
                page.formDlgShown = true
                page.dlgError = ""
                formDialog.open()
            }
        } else if (page.formDlgShown && (forms.length === 0 || perms.length > 0)) {
            page.formDlgShown = false
            formDialog.close()
        }
    }

    /// Banner tap: reopen whichever dialog is still pending.
    function reopenDialogs() {
        if (page.permList().length > 0) {
            page.permDlgDismissed = false
            page.permDlgShown = true
            permissionDialog.open()
        } else if (page.formList().length > 0) {
            page.formDlgDismissed = false
            page.dlgError = ""
            page.formDlgShown = true
            formDialog.open()
        }
    }

    // ---- message model diffing --------------------------------------------
    // The feed snapshot carries a fresh copy of every message. Pushing that
    // straight into a JS-array model reset the whole ListView on every poll:
    // all delegates were destroyed and recreated, so the view flickered and
    // snapped back to the top (the red note lives in the list header). The
    // ListModel instead is updated in place: unchanged history messages are
    // skipped (immutable once committed), only live/changed messages are
    // `set()`, appends append, and a structural change rebuilds.
    //
    // Reading a role back out of a ListModel crosses the C++ boundary per
    // call, which is measurable at 500+ messages — so the ids live in a JS
    // mirror (`msgIds`) and everything below `committedCount` (committed =
    // immutable) is skipped without touching the model at all.

    /// JS mirror of the model's message ids, kept in sync by every
    /// mutation path of `applyMessages`.
    property var msgIds: []
    /// Index of the first message that can still be live; the model only
    /// ever holds live messages at or above this index.
    property int committedCount: 0

    /// True once this page renders at least one message — the big-feed
    /// parse gates use it to let the first feed of a freshly opened session
    /// through without the idle throttle (the loading spinner is already
    /// gone by then, so every skipped tick shows a blank chat).
    function feedHasContent() {
        return page.rawMsgs.length > 0
    }

    /// Raw (unfolded) messages of the last applied publish. The display
    /// fold is recomputed from these on every apply.
    property var rawMsgs: []

    /// Build the TUI's display list (`reduceSessionRows`): an assistant
    /// message never projects its own header — its parts join ONE flat
    /// timeline that runs across message boundaries until the next
    /// user/system message. So consecutive assistant messages of a turn
    /// fold into a single display message whose `parts` are the raw parts
    /// in order. Every folded part is tagged with its origin (`_mid`, `_i`)
    /// so expand-fetches and the part-text cache still address the real
    /// server-side message, not the fold.
    function foldMessages(raw) {
        var out = []
        var disp = []          // raw index -> display index
        var cur = null
        for (var i = 0; i < raw.length; i++) {
            var m = raw[i]
            if (m.role === "assistant") {
                if (cur === null) {
                    cur = { id: m.id, role: "assistant",
                            model: m.model || "", created: m.created || 0,
                            tps: m.tps || 0, live: false, parts: [] }
                    out.push(cur)
                }
                var p = m.parts || []
                for (var j = 0; j < p.length; j++) {
                    p[j]._mid = m.id
                    p[j]._i = j
                    cur.parts.push(p[j])
                }
                if (m.live === true) cur.live = true
                if ((m.tps || 0) > 0) cur.tps = m.tps
            } else {
                cur = null
                out.push(m)
            }
            disp.push(out.length - 1)
        }
        return { display: out, disp: disp }
    }

    /// Raw coordinates of a row's part: folded parts carry their origin
    /// tags; unfolded (user/system passthrough) rows are their own origin.
    function rawMid(message, part) {
        return (part && part._mid !== undefined) ? part._mid : message.id
    }

    function rawIdx(message, rowIdx, part) {
        return (part && part._i !== undefined) ? part._i : rowIdx
    }

    /// Index of the first live raw message; everything before it is
    /// committed (immutable apart from the tps stamp, which arrives by
    /// delta). When no message is live the whole list is committed.
    function firstLive(raw) {
        var c = 0
        while (c < raw.length && raw[c].live !== true) c++
        return c
    }

    function applyMessages(newMsgs, deltaIdx) {
        var fold = foldMessages(newMsgs)
        var d = fold.display
        var disp = fold.disp
        var n = d.length
        var ids = page.msgIds
        var m = ids.length
        var i

        // Display list unchanged (same group ids): refresh only the groups
        // this publish touched — the delta entries plus the live tail (raw
        // messages at or after the first live one). History below that is
        // immutable apart from the tps stamp, which also arrives named in
        // the delta. Fold groups make up the bulk of the map, so the
        // touched set is typically ONE group (the streaming turn).
        if (n === m) {
            var same = true
            for (i = 0; i < n; i++) {
                if (ids[i] !== d[i].id) {
                    same = false
                    break
                }
            }
            if (same) {
                var touched = ({})
                if (deltaIdx) {
                    for (var k = 0; k < deltaIdx.length; k++) {
                        if (deltaIdx[k] < disp.length)
                            touched[disp[deltaIdx[k]]] = true
                    }
                }
                for (i = page.committedCount; i < newMsgs.length; i++)
                    touched[disp[i]] = true
                for (var key in touched) {
                    // Object keys are strings; the model wants a numeric index.
                    var di = parseInt(key, 10)
                    if (JSON.stringify(msgModel.get(di).msg)
                        !== JSON.stringify(d[di]))
                        msgModel.set(di, { msg: d[di] })
                }
                page.committedCount = firstLive(newMsgs)
                page.rawMsgs = newMsgs
                return
            }
        }
        // Display prefix unchanged, whole new groups appended (a message
        // opened a new turn — e.g. the user's own): keep the existing
        // delegates and add the tail. The previous tail group closed in
        // the same publish (its live message committed), so refresh it.
        if (n > m) {
            var prefixOk = true
            for (i = 0; i < m; i++) {
                if (ids[i] !== d[i].id) {
                    prefixOk = false
                    break
                }
            }
            if (prefixOk) {
                if (m > 0)
                    msgModel.set(m - 1, { msg: d[m - 1] })
                for (i = m; i < n; i++) {
                    msgModel.append({ msg: d[i] })
                    ids.push(d[i].id)
                }
                page.committedCount = firstLive(newMsgs)
                page.rawMsgs = newMsgs
                return
            }
        }
        // Structural change (session open/close/reload): full rebuild. The
        // memoized rows belong to the previous transcript — drop them.
        page.rowsCache = ({})
        page.partTexts = ({})
        page.partTextRequested = ({})
        msgModel.clear()
        var mirror = []
        for (i = 0; i < n; i++) {
            msgModel.append({ msg: d[i] })
            mirror.push(d[i].id)
        }
        page.msgIds = mirror
        page.committedCount = firstLive(newMsgs)
        page.rawMsgs = newMsgs
    }

    // ---- form answer state ---------------------------------------------------

    function setFormAnswer(key, value) {
        var a = page.formAnswers
        a[key] = value
        // Free text TYPED into a select field's box deselects that field's
        // bullets — the last interaction (bullet or typing) wins. Emptying
        // the box does NOT deselect (that is a bullet pick clearing it).
        var base = ""
        if (key.length > 8 && key.slice(-8) === "__custom") {
            base = key.slice(0, -8)
            if (String(value).trim().length > 0) delete a[base]
        }
        page.formAnswers = a
        // Any edit means the user is fixing the previous attempt — the
        // buttons become live again even if the server note didn't change.
        page.formBusy = false
        if (base.length > 0) {
            for (var i = 0; i < formRepeater.count; i++) {
                var it = formRepeater.itemAt(i)
                if (it && it.applyRadio) it.applyRadio(base, a[base])
            }
        }
    }

    // Single-select pick: store the option, clear the field's free-text
    // box and re-check only the clicked bullet. Radio state lives in the
    // delegates (formAnswers is mutated in place, so no live binding on
    // it would refresh the siblings).
    function selectFormOption(key, value) {
        var a = page.formAnswers
        a[key] = value
        a[key + "__custom"] = ""
        page.formAnswers = a
        page.formBusy = false
        for (var i = 0; i < formRepeater.count; i++) {
            var it = formRepeater.itemAt(i)
            if (!it) continue
            if (it.clearCustom) it.clearCustom(key)
            if (it.applyRadio) it.applyRadio(key, value)
        }
    }

    function toggleFormOption(key, value, on) {
        var v = page.formAnswers[key]
        var arr = (v && v.length !== undefined) ? v.slice(0) : []
        var i = arr.indexOf(value)
        if (on && i < 0) arr.push(value)
        if (!on && i >= 0) arr.splice(i, 1)
        page.setFormAnswer(key, arr)
    }

    // ---- form render rows ----------------------------------------------------
    // The current form is flattened into one row per control. The previous
    // design put every control type inside every field's delegate and hid
    // the unused ones with `visible` — but a hidden TextField still
    // evaluated `text: String(default)` and wrote the STRING "false" back
    // through onTextChanged, corrupting boolean answers into `"false"`
    // (server: "expected boolean for form field …"). Flat rows mean only
    // the right control exists per field; they also avoid the nested
    // Repeater `modelData` capture that Qt 5.6 refused to resolve
    // ("field is not defined"). Rows are rebuilt only when the pending form
    // changes, never by a plain poll.

    function rebuildFormRows() {
        var f = page.formList()[0] || null
        page.formAnswers = ({})
        page.dlgError = ""
        page.formBusy = false
        if (!f) {
            page.activeFormId = ""
            page.formRows = []
            return
        }
        page.activeFormId = f.id
        var rows = []
        var fields = f.fields || []
        for (var i = 0; i < fields.length; i++) {
            var fl = fields[i]
            if (fl.hidden === true) continue
            if (fl.type === "external") {
                rows.push({ kind: "external", url: fl.url || "" })
                continue
            }
            if (fl.type === "boolean") {
                // Title/description travel inside the switch itself.
                rows.push({ kind: "bool", key: fl.key,
                            title: fl.title || fl.key || "",
                            desc: fl.description || "",
                            initial: fl.default === true })
                continue
            }
            if ((fl.title || "").length > 0) {
                rows.push({ kind: "title", title: fl.title,
                            desc: fl.description || "" })
            }
            if (fl.type === "string" && fl.options && fl.options.length > 0) {
                // Single-select string field (the CLI shows bullets): one
                // exclusive bullet per option, plus a free-text row unless
                // the server set custom:false. Last interaction wins.
                var dv = fl.default !== undefined ? String(fl.default) : ""
                var isOption = false
                for (var k = 0; k < fl.options.length; k++)
                    if (String(fl.options[k].value) === dv) isOption = true
                if (isOption && dv.length > 0) {
                    var seed = page.formAnswers
                    seed[fl.key] = dv
                    page.formAnswers = seed
                }
                for (var o = 0; o < fl.options.length; o++) {
                    rows.push({ kind: "radio", key: fl.key,
                                value: fl.options[o].value,
                                label: fl.options[o].label || fl.options[o].value || "",
                                desc: fl.options[o].description || "" })
                }
                if (fl.custom !== false) {
                    rows.push({ kind: "text", key: fl.key + "__custom", type: "string",
                                placeholder: qsTr("Or type your own answer"),
                                initial: isOption ? "" : dv })
                }
            } else if (fl.type === "string" || fl.type === "number" || fl.type === "integer") {
                rows.push({ kind: "text", key: fl.key, type: fl.type,
                            placeholder: fl.placeholder || "",
                            initial: fl.default !== undefined ? String(fl.default) : "" })
            } else if (fl.type === "multiselect") {
                var opts = fl.options || []
                var defs = (fl.default !== undefined && fl.default.length !== undefined)
                           ? fl.default : []
                for (var j = 0; j < opts.length; j++) {
                    rows.push({ kind: "option", key: fl.key, value: opts[j].value,
                                label: opts[j].label || opts[j].value || "",
                                desc: opts[j].description || "",
                                initial: defs.indexOf(opts[j].value) >= 0 })
                }
            }
        }
        page.formRows = rows
    }

    /// Build the `Form.Answer` object from the field schemas + entered
    /// values and hand it to the worker. Client-side checks mirror the
    /// server's (required / numeric); anything else the server rejects
    /// surfaces as a feed note.
    function submitForm() {
        var f = formDialog.form
        if (!f || page.formBusy) return
        page.dlgError = ""
        var answer = ({})
        var fields = f.fields || []
        for (var i = 0; i < fields.length; i++) {
            var fl = fields[i]
            if (fl.hidden === true) continue
            if (fl.type === "external") continue // answered outside the phone
            var v = page.formAnswers[fl.key]
            if (fl.options && fl.options.length > 0) {
                // Single-select field: whatever the user touched LAST wins
                // (selectFormOption clears the box, setFormAnswer unticks
                // the bullets) — the stored answers already encode that,
                // a non-empty box simply overrides the bullet.
                var customv = page.formAnswers[fl.key + "__custom"]
                if (customv !== undefined && String(customv).trim().length > 0) {
                    v = String(customv)
                }
            }
            if (v === undefined) {
                if (fl.default !== undefined) {
                    v = fl.default
                } else if (fl.required === true) {
                    page.dlgError = qsTr("Required: %1").arg(fl.title || fl.key)
                    return
                } else {
                    continue
                }
            }
            if (fl.type === "number" || fl.type === "integer") {
                var n = Number(v)
                if (isNaN(n)) {
                    page.dlgError = qsTr("Not a number: %1").arg(fl.title || fl.key)
                    return
                }
                if (fl.type === "integer") n = Math.round(n)
                v = n
            } else if (fl.type === "string" && (v === "" || v === null)) {
                if (fl.required === true) {
                    page.dlgError = qsTr("Required: %1").arg(fl.title || fl.key)
                    return
                }
                continue
            }
            answer[fl.key] = v
        }
        page.formBusy = true
        bridge.reply_form(f.id, JSON.stringify(answer))
    }

    /// Answer a pending permission request. `permBusy` blocks double taps.
    function answerPermission(decision) {
        var p = permissionDialog.request
        if (!p || page.permBusy) return
        page.permBusy = true
        bridge.reply_permission(p.id, decision, "")
    }

    /// Cancel (dismiss) the pending form.
    function cancelQuestion() {
        var f = formDialog.form
        if (!f || page.formBusy) return
        page.formBusy = true
        bridge.cancel_form(f.id)
    }

    SilicaListView {
        id: listView
        anchors {
            fill: parent
            // Keep the last message clear of the composer overlay — without
            // this margin the bottom half of the final line hid behind it.
            bottomMargin: composer.height
        }
        clip: true
        boundsBehavior: Flickable.StopAtBounds
        // Instantiate delegates one viewport ahead of the visible range: a
        // fling then picks up ready-made items instead of paying delegate
        // creation (markdown rows, RichText layout) inside scroll frames.
        cacheBuffer: height

        header: Column {
            width: listView.width

            NotchGap {}

            PageHeader {
                title: page.currentTitle.length > 0 ? page.currentTitle : qsTr("Chat")
                description: {
                    if (page.feed.busy) return qsTr("working…")
                    return qsTr("%n message", "", msgModel.count)
                }
            }

            // Project path of the session — one dim line under the header,
            // elided in the middle so the distinctive tail stays visible.
            Label {
                visible: (page.feed.project_dir || "").length > 0
                width: parent.width - 2 * Theme.horizontalPageMargin
                x: Theme.horizontalPageMargin
                text: page.feed.project_dir || ""
                elide: Text.ElideMiddle
                color: Theme.secondaryColor
                font.pixelSize: Theme.fontSizeExtraSmall
            }

            // ---- context meter ---------------------------------------------
            // How much of the model's context window this session occupies
            // (GET …/context/usage, refetched whenever a run/compaction ends).
            // Bar turns highlight-colored near 70 %, red when the server's
            // compaction trigger is reached. Tap for the full breakdown.
            // The headline (percent) stays on its own line — short enough to
            // end before the display notch; tokens & compaction details go
            // to the second line.
            // The MouseArea must NOT live inside the Column: `anchors.fill`
            // on a Column child is illegal in Qt 5 and silently breaks the
            // whole Column's layout — the two text rows stacked at (0,0),
            // hiding the tokens/compaction line behind the headline.
            Item {
                id: ctxMeter
                visible: page.usage !== null && page.usage.window
                         && page.usage.window.limit > 0
                width: parent.width - 2 * Theme.horizontalPageMargin
                x: Theme.horizontalPageMargin
                height: ctxCol.height

                property var w: page.usage !== null ? page.usage.window : null
                property real ratio: w && w.limit > 0
                                     ? Math.min(1, w.measured / w.limit) : 0
                property real trigRatio: w && w.limit > 0 && w.compactionTrigger
                                         ? w.compactionTrigger / w.limit : 0

                Column {
                    id: ctxCol
                    width: parent.width
                    spacing: Theme.paddingSmall

                    Rectangle {
                        width: parent.width
                        height: 6
                        radius: 3
                        color: Theme.rgba(Theme.secondaryColor, 0.2)

                        Rectangle {
                            width: parent.width * ctxMeter.ratio
                            height: parent.height
                            radius: parent.radius
                            color: ctxMeter.trigRatio > 0 && ctxMeter.ratio >= ctxMeter.trigRatio
                                   ? Theme.errorColor
                                   : (ctxMeter.ratio >= 0.7 ? Theme.highlightColor
                                                            : Theme.secondaryHighlightColor)
                        }
                    }

                    Label {
                        width: parent.width
                        text: qsTr("context %1%").arg(Math.round(ctxMeter.ratio * 100))
                        color: Theme.secondaryColor
                        font.pixelSize: Theme.fontSizeExtraSmall
                    }

                    Label {
                        width: parent.width
                        text: {
                            var u = page.usage
                            if (!u || !u.window) return ""
                            // Read the fresh usage, not `ctxMeter.w` — that
                            // mirror binding may not have re-evaluated yet.
                            var w = u.window
                            var s = page.fmtTokens(w.measured) + " / " + page.fmtTokens(w.limit)
                            if (w.compactionTrigger)
                                s += "  ·  " + qsTr("compacts at %1").arg(page.fmtTokens(w.compactionTrigger))
                            if (u.compactionCount > 0)
                                s += "  ·  " + qsTr("%1× compacted").arg(u.compactionCount)
                            return s
                        }
                        color: Theme.secondaryColor
                        font.pixelSize: Theme.fontSizeExtraSmall
                        elide: Text.ElideRight
                    }
                }

                MouseArea {
                    anchors.fill: parent
                    onClicked: usageDialog.open()
                }
            }

            // Session actions as small text links under the path: compact
            // the context (POST …/compact) and open the session diff page.
            Row {
                width: parent.width - 2 * Theme.horizontalPageMargin
                x: Theme.horizontalPageMargin
                spacing: Theme.paddingLarge

                Label {
                    text: qsTr("Compact")
                    color: Theme.highlightColor
                    font.pixelSize: Theme.fontSizeExtraSmall
                    font.bold: true
                    opacity: page.feed.busy ? 0.5 : 1.0

                    MouseArea {
                        anchors.fill: parent
                        enabled: !page.feed.busy
                        onClicked: bridge.compact_session()
                    }
                }

                Label {
                    text: qsTr("Changes")
                    color: Theme.highlightColor
                    font.pixelSize: Theme.fontSizeExtraSmall
                    font.bold: true

                    MouseArea {
                        anchors.fill: parent
                        onClicked: pageStack.push(Qt.resolvedUrl("DiffPage.qml"),
                                                  { sessionId: page.sessionId })
                    }
                }

                // Move the session's active foreground backgroundable tools
                // (running shell commands) into background observation, so
                // the turn stops blocking on them (POST …/background). Only
                // meaningful while the agent is working; an idle request is
                // a server-side no-op.
                Label {
                    text: qsTr("Background")
                    color: Theme.highlightColor
                    font.pixelSize: Theme.fontSizeExtraSmall
                    font.bold: true
                    opacity: page.feed.busy ? 1.0 : 0.5

                    MouseArea {
                        anchors.fill: parent
                        enabled: page.feed.busy
                        onClicked: bridge.background_session()
                    }
                }
            }

            // Server-side error / notice; replaced by the next note, cleared
            // by successful actions — or by tapping it.
            Rectangle {
                width: parent.width
                height: visible ? noteLabel.height + Theme.paddingMedium : 0
                visible: (page.feed.note || "").length > 0
                color: Theme.rgba(Theme.errorColor, 0.9)

                Label {
                    id: noteLabel
                    anchors {
                        left: parent.left
                        right: parent.right
                        verticalCenter: parent.verticalCenter
                        leftMargin: Theme.horizontalPageMargin
                        rightMargin: Theme.horizontalPageMargin
                    }
                    text: page.feed.note || ""
                    wrapMode: Text.Wrap
                    color: Theme.primaryColor
                    font.pixelSize: Theme.fontSizeExtraSmall
                }

                MouseArea {
                    anchors.fill: parent
                    onClicked: bridge.clear_note()
                }
            }
        }

        // ListModel, NOT the JS array: the feed diff in `applyMessages`
        // updates changed messages in place via `set()`. Replacing the array
        // on every poll destroyed and rebuilt all delegates — the whole list
        // flickered and snapped back to its top (the note banner) on every
        // feed update while the agent was active.
        model: msgModel

        delegate: Item {
            id: msgItem
            width: ListView.view.width
            height: bubble.height + 2 * Theme.paddingMedium

            property var message: msg
            property bool isUser: message.role === "user"
            property bool isSystem: message.role === "system"
            // Width available for content inside a bubble.
            property real textWidth: msgItem.width - 2 * Theme.horizontalPageMargin

            // ---- per-message row model ------------------------------------
            // The rows of THIS message live in a delegate-local ListModel,
            // NOT in a Repeater fed by `partRows(message)` directly. That
            // direct feed was a Qt 5.6 trap: the function returns a fresh
            // JS array on every evaluation, so every in-place `set()` of a
            // streaming message destroyed and re-created every row delegate
            // — and during that churn the `modelData` context intermittently
            // failed to resolve ("ReferenceError: modelData is not
            // defined", thousands of hits in the device log), leaving the
            // re-created rows' bindings dead: invisible text rows, empty
            // reasoning expansions.
            //
            // With a ListModel, `syncRows` diffs old vs new rows: content
            // changes (streamed text) become `set()` — updated in place, no
            // delegate recreation — and only real structural changes
            // (new part, group expand/collapse) append/remove rows.
            // ListModel entries are exposed by their keys (`rowType`, …),
            // the same role access the outer `msg` role uses — the pattern
            // proven on the device.
            ListModel { id: rowsModel }
            /// Mirror of `page.rowsVersion` (group toggles change row
            /// structure; delegates otherwise have no way to hear about it).
            property int rv: page.rowsVersion

            Component.onCompleted: page.syncRows(rowsModel, message)
            onMessageChanged: page.syncRows(rowsModel, message)
            onRvChanged: page.syncRows(rowsModel, message)

            Rectangle {
                id: bubble
                // User bubbles hug the right edge, assistant bubbles the left.
                x: msgItem.isUser ? msgItem.width - width - Theme.horizontalPageMargin
                                  : Theme.horizontalPageMargin
                y: Theme.paddingMedium
                width: column.width + 2 * Theme.paddingMedium
                // Extra air below the text (one text line): when a streamed
                // word wraps, the text grows a line before this box binding
                // catches up — it used to draw past the border for a frame
                // and then shift up. The reserved line absorbs that.
                height: column.height + 2 * Theme.paddingMedium + page.bubbleBottomAir
                radius: Theme.paddingSmall
                color: msgItem.isUser ? Theme.rgba(Theme.highlightColor, 0.15)
                                      : "transparent"
                border.color: (msgItem.isUser || msgItem.isSystem)
                              ? "transparent" : Theme.rgba(Theme.secondaryColor, 0.35)
                border.width: (msgItem.isUser || msgItem.isSystem) ? 0 : 1
                // Text reflowing to a new line mid-stream can briefly
                // outgrow `column.height` before the delegate re-lays out
                // (a frame of overflow past the bubble border). Clip to the
                // rounded box while the column catches up — without the
                // radius clip, the first frames of every streamed wrap spill.
                clip: true

                Column {
                    id: column
                    // Centred horizontally; lifted by half the extra bottom
                    // air so the extra space sits all below the text (the
                    // top edge keeps its normal padding).
                    anchors.centerIn: parent
                    anchors.verticalCenterOffset: -page.bubbleBottomAir / 2
                    width: msgItem.textWidth - 2 * Theme.paddingMedium
                    spacing: Theme.paddingSmall
                    clip: true

                    // Metadata line: model · time · tok/s (assistant only).
                    Label {
                        visible: !msgItem.isUser && page.metaLine(message).length > 0
                        width: parent.width
                        text: page.metaLine(message)
                        color: Theme.secondaryColor
                        font.pixelSize: Theme.fontSizeExtraSmall
                        elide: Text.ElideRight
                    }

                    // Parts render as plain children of each row with
                    // visibility switches -- deliberately NO Loader/Component
                    // indirection (page-level Components previously threw
                    // "modelData is not defined" on device). Rows come from
                    // the delegate-local `rowsModel` ListModel (diffed from
                    // `partRows(message)` by `syncRows`), so row data is
                    // read by role name (`rowType`, `rowText`, `rowPart`,
                    // …) — never via a plain-array Repeater, whose
                    // recreate-on-every-change behaviour raced on Qt 5.6.
                    Repeater {
                        model: rowsModel
                        delegate: Column {
                            width: column.width
                            spacing: 2

                            // Text row: one prose segment (also the fallback
                            // for unknown kinds, whose `raw` text partRows
                            // already extracted).
                            Label {
                                width: parent.width
                                visible: rowType === "text"
                                text: MD.mdToHtml(rowText || "")
                                textFormat: Text.RichText
                                wrapMode: Text.Wrap
                                color: Theme.primaryColor
                                font.pixelSize: Theme.fontSizeSmall
                                onLinkActivated: page.openLink(link)
                            }

                            // Notice row: system marker (agent/model switch,
                            // injected harness input) — dim, small, plain.
                            Label {
                                width: parent.width
                                visible: rowType === "notice"
                                text: rowText || ""
                                textFormat: Text.PlainText
                                wrapMode: Text.Wrap
                                color: Theme.secondaryColor
                                font.pixelSize: Theme.fontSizeExtraSmall
                                opacity: page.dimOpacity
                            }

                            // Code row: fenced-block content, monospace, one
                            // source line per rendered line — scrolled
                            // HORIZONTALLY instead of re-wrapped, like a
                            // terminal. Same SilicaFlickable idiom as the
                            // shell-output dialog, contentWidth-driven.
                            Item {
                                width: parent.width
                                height: codeLabel.implicitHeight
                                visible: rowType === "code"

                                SilicaFlickable {
                                    id: codeFlick
                                    anchors.fill: parent
                                    clip: true
                                    contentWidth: codeLabel.implicitWidth
                                    contentHeight: codeLabel.implicitHeight

                                    Label {
                                        id: codeLabel
                                        textFormat: Text.PlainText
                                        wrapMode: Text.NoWrap
                                        text: rowText || ""
                                        color: Theme.secondaryColor
                                        font.pixelSize: Theme.fontSizeExtraSmall
                                        font.family: "DejaVu Sans Mono"
                                    }
                                }

                                HorizontalScrollDecorator { flickable: codeFlick }
                            }

                            // Table row: a GFM pipe table rendered as a
                            // rich-text <table>. Qt lays the table out at
                            // its natural width, so columns never squash —
                            // a wide table scrolls HORIZONTALLY instead of
                            // re-wrapping cell text (which would destroy
                            // the columns). Same idiom as the code row.
                            Item {
                                width: parent.width
                                height: tableLabel.implicitHeight
                                visible: rowType === "table"

                                SilicaFlickable {
                                    id: tableFlick
                                    anchors.fill: parent
                                    clip: true
                                    contentWidth: tableLabel.implicitWidth
                                    contentHeight: tableLabel.implicitHeight

                                    Label {
                                        id: tableLabel
                                        textFormat: Text.RichText
                                        wrapMode: Text.NoWrap
                                        text: MD.mdTableHtml(rowText || "")
                                        color: Theme.primaryColor
                                        font.pixelSize: Theme.fontSizeExtraSmall
                                        onLinkActivated: page.openLink(link)
                                    }
                                }

                                HorizontalScrollDecorator { flickable: tableFlick }
                            }

                            // Activity group: two or more consecutive tool
                            // calls / reasoning parts as ONE row — spinner
                            // while anything runs, red/green dot when done,
                            // the TUI-style count ("2 commands, 1 read,
                            // 3 thoughts") otherwise. Tap expands the member
                            // rows below it.
                            Item {
                                width: parent.width
                                height: Math.max(sumSlot.height, sumLabel.implicitHeight)
                                visible: rowType === "summary"

                                Item {
                                    id: sumSlot
                                    width: 22
                                    height: 22
                                    anchors.verticalCenter: parent.verticalCenter

                                    BusyIndicator {
                                        id: sumBusy
                                        anchors.centerIn: parent
                                        scale: 0.6
                                        visible: running
                                        running: rowType === "summary" && rowRunning
                                        size: BusyIndicatorSize.ExtraSmall
                                    }

                                    Label {
                                        anchors.centerIn: parent
                                        visible: !sumBusy.running
                                        text: "●"
                                        color: rowFailed ? Theme.errorColor : "#66bb6a"
                                        font.pixelSize: Theme.fontSizeExtraSmall
                                    }
                                }

                                Label {
                                    id: sumLabel
                                    x: sumSlot.width + Theme.paddingSmall
                                    anchors.verticalCenter: parent.verticalCenter
                                    width: Math.max(0, parent.width - x
                                                    - sumHint.width
                                                    - (sumBg.visible
                                                       ? sumBg.width + Theme.paddingSmall : 0)
                                                    - Theme.paddingSmall)
                                    text: rowText || ""
                                    elide: Text.ElideRight
                                    color: Theme.secondaryHighlightColor
                                    font.pixelSize: Theme.fontSizeExtraSmall
                                    font.bold: true
                                }

                                Label {
                                    id: sumHint
                                    anchors.verticalCenter: parent.verticalCenter
                                    anchors.right: parent.right
                                    text: page.groupExpanded[message.id + ":" + rowStart]
                                          ? qsTr("tap to hide") : qsTr("tap to show")
                                    color: Theme.secondaryColor
                                    font.pixelSize: Theme.fontSizeExtraSmall
                                    font.italic: true
                                    opacity: page.hintOpacity
                                }

                                MouseArea {
                                    anchors.fill: parent
                                    onClicked: page.toggleGroup(message.id + ":" + rowStart)
                                }

                                // See the tool row: background from where
                                // the running command is actually visible.
                                Label {
                                    id: sumBg
                                    anchors.verticalCenter: parent.verticalCenter
                                    anchors.right: sumHint.left
                                    rightPadding: Theme.paddingSmall
                                    text: qsTr("Background")
                                    visible: rowType === "summary" && rowRunning && rowShell
                                    color: Theme.highlightColor
                                    font.pixelSize: Theme.fontSizeExtraSmall
                                    font.bold: true
                                    MouseArea {
                                        anchors.fill: parent
                                        onClicked: bridge.background_session()
                                    }
                                }
                            }

                            // Reasoning part — HIDDEN by default, expandable
                            // via the toggle row. State is page-level keyed
                            // by message + part index, so streaming updates
                            // (in-place set()) never collapse an open section.
                            Column {
                                width: parent.width
                                visible: rowType === "reasoning"
                                spacing: 2

                                Item {
                                    width: parent.width
                                    height: reasoningToggle.implicitHeight + 4

                                    Label {
                                        id: reasoningToggle
                                        anchors.verticalCenter: parent.verticalCenter
                                        width: parent.width
                                        text: qsTr("reasoning  ·  %1")
                                              .arg(page.reasoningExpanded[message.id + ":" + rowIdx]
                                                   ? qsTr("tap to hide") : qsTr("tap to show"))
                                        color: Theme.secondaryColor
                                        font.pixelSize: Theme.fontSizeExtraSmall
                                        font.italic: true
                                        opacity: page.hintOpacity
                                    }

                                    MouseArea {
                                        anchors.fill: parent
                                        onClicked: {
                                            page.toggleReasoning(message.id + ":" + rowIdx)
                                            // Expanding a truncated block
                                            // pulls its full text from the
                                            // server (once per part).
                                            if (page.reasoningExpanded[message.id + ":" + rowIdx]
                                                    && rowPart)
                                                page.requestPartText(
                                                    page.rawMid(message, rowPart),
                                                    page.rawIdx(message, rowIdx, rowPart),
                                                    rowPart.truncated)
                                        }
                                    }
                                }

                                Label {
                                    width: parent.width
                                    visible: page.reasoningExpanded[message.id + ":" + rowIdx] === true
                                             && page.partTextLoading(page.rawMid(message, rowPart),
                                                                     page.rawIdx(message, rowIdx, rowPart))
                                    text: qsTr("loading full text …")
                                    color: Theme.secondaryColor
                                    font.pixelSize: Theme.fontSizeExtraSmall
                                    font.italic: true
                                    opacity: page.hintOpacity
                                }

                                // Expanded text. Long full texts (fetched
                                // from the server) get their own viewport —
                                // a 50 KB thought must not turn the message
                                // delegate into a ten-screen column.
                                SilicaFlickable {
                                    id: reasoningFlick
                                    width: parent.width
                                    visible: page.reasoningExpanded[message.id + ":" + rowIdx] === true
                                    height: Math.min(reasoningText.implicitHeight,
                                                     Screen.height / 2)
                                    contentHeight: reasoningText.implicitHeight
                                    clip: true
                                    boundsBehavior: Flickable.StopAtBounds

                                    Label {
                                        id: reasoningText
                                        width: parent.width
                                        text: rowPart
                                              ? MD.mdToHtml(page.partText(page.rawMid(message, rowPart),
                                                                          page.rawIdx(message, rowIdx, rowPart),
                                                                          rowPart.text || ""))
                                              : ""
                                        textFormat: Text.RichText
                                        wrapMode: Text.Wrap
                                        color: Theme.secondaryColor
                                        font.pixelSize: Theme.fontSizeExtraSmall
                                        opacity: page.dimOpacity
                                        onLinkActivated: page.openLink(link)
                                    }
                                }

                                VerticalScrollDecorator {
                                    flickable: reasoningFlick
                                    visible: reasoningFlick.visible
                                             && reasoningFlick.contentHeight > reasoningFlick.height
                                }
                            }

                            // Tool call: compact status row (spinner/dot +
                            // name); the command input and output text are
                            // HIDDEN by default and revealed by tapping the
                            // row — same page-level keyed state as reasoning.
                            Column {
                                width: parent.width
                                visible: rowType === "tool"
                                spacing: 2

                                // Status + name: the spinner REPLACES the dot
                                // while the call runs; terminal states keep
                                // the colored dot. Plain Item (not Row) so
                                // both can be vertically centered — Rows
                                // top-align, which left the name hanging
                                // below the centered dot.
                                Item {
                                    width: parent.width
                                    height: Math.max(statusSlot.height, nameLabel.implicitHeight)

                                    Item {
                                        id: statusSlot
                                        width: 22
                                        height: 22
                                        anchors.verticalCenter: parent.verticalCenter

                                        BusyIndicator {
                                            id: toolBusy
                                            anchors.centerIn: parent
                                            // 36px theme icon, scaled to dot size.
                                            scale: 0.6
                                            visible: running
                                            running: rowType === "tool"
                                                     && page.toolRunning(rowPart)
                                            size: BusyIndicatorSize.ExtraSmall
                                        }

                                        Label {
                                            id: statusDot
                                            anchors.centerIn: parent
                                            visible: !toolBusy.running
                                            text: "●"
                                            color: {
                                                switch (rowPart ? rowPart.status : "") {
                                                case "success": return "#66bb6a"
                                                case "failed": return Theme.errorColor
                                                default: return Theme.secondaryColor
                                                }
                                            }
                                            font.pixelSize: Theme.fontSizeExtraSmall
                                        }
                                    }

                                    Label {
                                        id: nameLabel
                                        x: statusSlot.width + Theme.paddingSmall
                                        anchors.verticalCenter: parent.verticalCenter
                                        width: Math.max(0, Math.min(
                                                   implicitWidth,
                                                   parent.width - x
                                                   - hintLabel.width
                                                   - 2 * Theme.paddingSmall))
                                        text: (rowPart && rowPart.name) || ""
                                        elide: Text.ElideRight
                                        color: Theme.secondaryHighlightColor
                                        font.pixelSize: Theme.fontSizeExtraSmall
                                        font.bold: true
                                    }

                                    // Input summary (file path / command) right
                                    // after the name, so an expanded group shows
                                    // WHAT each read/edit/shell call touched
                                    // without tapping every row. Elides; the
                                    // full value is in the tap-to-show block.
                                    Label {
                                        id: rowInput
                                        x: nameLabel.x + nameLabel.width + Theme.paddingSmall
                                        anchors.verticalCenter: parent.verticalCenter
                                        width: Math.max(0, parent.width - x
                                                        - hintLabel.width
                                                        - (rowBg.visible
                                                           ? rowBg.width + Theme.paddingSmall : 0)
                                                        - Theme.paddingSmall)
                                        text: (rowPart && rowPart.input) || ""
                                        visible: text.length > 0
                                        elide: Text.ElideMiddle
                                        color: Theme.secondaryColor
                                        font.pixelSize: Theme.fontSizeExtraSmall
                                        font.family: "DejaVu Sans Mono"
                                    }

                                    // Expansion hint, mirrors the reasoning row.
                                    Label {
                                        id: hintLabel
                                        anchors.verticalCenter: parent.verticalCenter
                                        anchors.right: parent.right
                                        text: page.toolExpanded[message.id + ":" + rowIdx]
                                              ? qsTr("tap to hide") : qsTr("tap to show")
                                        color: Theme.secondaryColor
                                        font.pixelSize: Theme.fontSizeExtraSmall
                                        font.italic: true
                                        opacity: page.hintOpacity
                                    }

                                    MouseArea {
                                        anchors.fill: parent
                                        onClicked: {
                                            page.toggleTool(message.id + ":" + rowIdx)
                                            // Expanding a row whose output was
                                            // capped pulls the full text once.
                                            if (page.toolExpanded[message.id + ":" + rowIdx]
                                                    && rowPart)
                                                page.requestPartText(
                                                    page.rawMid(message, rowPart),
                                                    page.rawIdx(message, rowIdx, rowPart),
                                                    rowPart.outputTruncated)
                                        }
                                    }

                                    // Background the running command right
                                    // from the row it runs in — the header
                                    // action sits at the top of the list and
                                    // scrolls out of view in a long chat,
                                    // exactly when it is needed. Declared
                                    // after the row MouseArea so its own
                                    // clicks win over the row toggle.
                                    Label {
                                        id: rowBg
                                        anchors.verticalCenter: parent.verticalCenter
                                        anchors.right: hintLabel.left
                                        rightPadding: Theme.paddingSmall
                                        text: qsTr("Background")
                                        visible: page.toolRunning(rowPart)
                                                 && page.backgroundable(rowPart)
                                        color: Theme.highlightColor
                                        font.pixelSize: Theme.fontSizeExtraSmall
                                        font.bold: true
                                        MouseArea {
                                            anchors.fill: parent
                                            onClicked: bridge.background_session()
                                        }
                                    }
                                }

                                // Input + output, revealed on tap. Edit-style
                                // calls show a colored line diff instead of
                                // the raw input summary. All three scroll
                                // horizontally (code, not prose) — explicit
                                // heights because they sit in a Column.
                                Column {
                                    width: parent.width
                                    spacing: 2
                                    visible: page.toolExpanded[message.id + ":" + rowIdx] === true

                                    Label {
                                        width: parent.width
                                        visible: rowPart
                                                 && rowPart.outputTruncated === true
                                                 && page.partTextLoading(page.rawMid(message, rowPart),
                                                                         page.rawIdx(message, rowIdx, rowPart))
                                        text: qsTr("loading full output …")
                                        color: Theme.secondaryColor
                                        font.pixelSize: Theme.fontSizeExtraSmall
                                        font.italic: true
                                        opacity: page.hintOpacity
                                    }

                                    Item {
                                        width: parent.width
                                        height: diffLabel.implicitHeight
                                        visible: MD.hasDiff(rowPart)

                                        SilicaFlickable {
                                            id: diffFlick
                                            anchors.fill: parent
                                            clip: true
                                            contentWidth: diffLabel.implicitWidth
                                            contentHeight: diffLabel.implicitHeight

                                            Label {
                                                id: diffLabel
                                                // Rich text (per-line colors)
                                                // collapses whitespace runs,
                                                // so diffHtml keeps &nbsp;.
                                                text: MD.diffHtml(rowPart ? rowPart.diff : null, Theme.secondaryColor)
                                                textFormat: Text.RichText
                                                wrapMode: Text.NoWrap
                                                color: Theme.secondaryColor
                                                font.pixelSize: Theme.fontSizeExtraSmall
                                                font.family: "DejaVu Sans Mono"
                                            }
                                        }

                                        HorizontalScrollDecorator { flickable: diffFlick }
                                    }

                                    Item {
                                        width: parent.width
                                        height: inputLabel.implicitHeight
                                        visible: !MD.hasDiff(rowPart)
                                                 && (rowPart ? (rowPart.input || "").length > 0 : false)

                                        SilicaFlickable {
                                            id: inputFlick
                                            anchors.fill: parent
                                            clip: true
                                            contentWidth: inputLabel.implicitWidth
                                            contentHeight: inputLabel.implicitHeight

                                            Label {
                                                id: inputLabel
                                                textFormat: Text.PlainText
                                                wrapMode: Text.NoWrap
                                                text: (rowPart && rowPart.input) || ""
                                                color: Theme.secondaryColor
                                                font.pixelSize: Theme.fontSizeExtraSmall
                                                font.family: "DejaVu Sans Mono"
                                            }
                                        }

                                        HorizontalScrollDecorator { flickable: inputFlick }
                                    }

                                    Item {
                                        width: parent.width
                                        // Fetched outputs can be hundreds of
                                        // KB — keep the row a viewport tall
                                        // and let `outputFlick` scroll the rest.
                                        height: Math.min(outputLabel.implicitHeight,
                                                         Screen.height / 2)
                                        visible: rowPart ? (rowPart.output || "").length > 0 : false

                                        SilicaFlickable {
                                            id: outputFlick
                                            anchors.fill: parent
                                            clip: true
                                            contentWidth: outputLabel.implicitWidth
                                            contentHeight: outputLabel.implicitHeight

                                            Label {
                                                id: outputLabel
                                                textFormat: Text.PlainText
                                                wrapMode: Text.NoWrap
                                                text: page.partText(page.rawMid(message, rowPart),
                                                                    page.rawIdx(message, rowIdx, rowPart),
                                                                    (rowPart && rowPart.output) || "")
                                                color: Theme.secondaryColor
                                                font.pixelSize: Theme.fontSizeExtraSmall
                                                font.family: "DejaVu Sans Mono"
                                                opacity: page.dimOpacity
                                            }
                                        }

                                        HorizontalScrollDecorator { flickable: outputFlick }
                                        VerticalScrollDecorator {
                                            flickable: outputFlick
                                            visible: outputFlick.contentHeight > outputFlick.height
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }

        VerticalScrollDecorator {}

        // Stickiness: any user flick re-evaluates against the bottom edge.
        // Flick inertia is computed against ESTIMATED delegate heights and
        // can land past the real content end — in that unrendered blank
        // band `atYEnd` reads false, so a sticky view would never recover
        // (no further content event fires while idle). Land on the real end
        // before evaluating stickiness (blank chat after opening a long
        // session and flicking early).
        onMovementEnded: {
            if (listView.contentY > listView.contentHeight - listView.height)
                listView.positionViewAtEnd()
            page.stickToBottom = listView.atYEnd
        }

        // Delegates keep growing after the publish that added them lands
        // (markdown layout, tool output and diffs arriving): the publish-time
        // snap runs against a still-estimated contentHeight and lands short
        // of the real end, leaving the newest lines below the fold with no
        // further event to re-snap on. Re-arm the follow snap on every
        // content growth while stuck — it converges once layout settles.
        onContentHeightChanged: {
            if (moving)
                return
            if (page.stickToBottom) {
                scrollTimer.restart()
                return
            }
            // Settling layout can shrink the real end under a view that was
            // already at (or estimated past) it — same blank band as an
            // inertia overshoot, clamp it back onto the last row.
            if (listView.contentY > listView.contentHeight - listView.height)
                listView.positionViewAtEnd()
        }
    }

    // ---- history loading indicator ----------------------------------------
    //
    // A long session's history takes a while to fetch; the worker publishes
    // an empty feed first and flags `historyLoading` until the transcript
    // lands. Show a centred spinner over the (empty) list so the chat does
    // not look blank while it loads. Offset up by half the composer so it
    // sits in the middle of the visible list area, not behind the composer.
    Column {
        anchors.centerIn: parent
        anchors.verticalCenterOffset: -composer.height / 2
        spacing: Theme.paddingSmall
        visible: page.historyLoading
        z: 50

        BusyIndicator {
            anchors.horizontalCenter: parent.horizontalCenter
            running: page.historyLoading
            size: BusyIndicatorSize.Small
        }

        Label {
            anchors.horizontalCenter: parent.horizontalCenter
            text: qsTr("Loading conversation…")
            color: Theme.secondaryColor
            font.pixelSize: Theme.fontSizeSmall
        }
    }

    // ---- composer ----------------------------------------------------------

    Rectangle {
        id: composer
        anchors {
            left: parent.left
            right: parent.right
            bottom: parent.bottom
        }
        height: composerRow.height + 2 * Theme.paddingSmall
        color: Theme.rgba(Theme.backgroundColor, 0.95)

        Row {
            id: composerRow
            anchors {
                left: parent.left
                right: parent.right
                verticalCenter: parent.verticalCenter
                leftMargin: Theme.horizontalPageMargin
                rightMargin: Theme.horizontalPageMargin
            }
            spacing: Theme.paddingSmall

            // Plan/build mode switch: plain text like the web UI — blue
            // "build", orange "plan" — a tap flips the session's agent
            // (POST …/session/{id}/agent). Hidden until the session's
            // agent is known (older servers, session info not fetched yet).
            Item {
                id: modePill
                anchors.verticalCenter: parent.verticalCenter
                visible: page.currentMode().length > 0
                opacity: page.modeBusy ? 0.4 : 1.0
                width: modeLabel.width + Theme.paddingSmall
                height: Math.max(modeLabel.height, Theme.itemSizeExtraSmall)

                Label {
                    id: modeLabel
                    anchors.centerIn: parent
                    text: page.currentMode()
                    // opencode's own agent colors: default-theme blue for
                    // build, orange for plan.
                    color: page.currentMode() === "plan" ? "#ff9800"
                                                         : "#5c9cf5"
                    font.pixelSize: Theme.fontSizeSmall
                    font.bold: true
                }

                MouseArea {
                    anchors.fill: parent
                    enabled: !page.modeBusy
                    onClicked: {
                        page.modeBusy = true
                        bridge.set_agent(page.nextMode())
                    }
                }
            }

            // Model word: the session's current model (bare model id, e.g.
            // "deepseek-v4.1-flash"), dim. A tap opens the model picker
            // (POST …/session/{id}/model). Hidden until known.
            Item {
                id: modelWord
                anchors.verticalCenter: parent.verticalCenter
                visible: page.modelWord().length > 0 && (page.feed.models || []).length > 0
                opacity: page.modelBusy ? 0.4 : 1.0
                width: modelLabel.width + Theme.paddingSmall
                height: Math.max(modelLabel.height, Theme.itemSizeExtraSmall)

                Label {
                    id: modelLabel
                    anchors.centerIn: parent
                    text: page.modelWord()
                    color: Theme.secondaryHighlightColor
                    font.pixelSize: Theme.fontSizeExtraSmall
                }

                MouseArea {
                    anchors.fill: parent
                    enabled: !page.modelBusy && !page.feed.busy
                    onClicked: page.openModelPicker()
                }
            }

            TextField {
                id: inputField
                width: composerRow.width - sendBtn.width - parent.spacing
                       - (modePill.visible ? modePill.width + parent.spacing : 0)
                       - (modelWord.visible ? modelWord.width + parent.spacing : 0)
                placeholderText: page.feed.busy ? qsTr("Agent is working…") : qsTr("Message")
                EnterKey.onClicked: page.send()
            }

            // Native Sailfish send arrow (icon-m-send), same idiom as the
            // notesplus prompt bar; while the agent works the button
            // becomes the interrupt control (stop icon — icon-m-clear
            // reads as "clear the field", not "stop").
            IconButton {
                id: sendBtn
                anchors.verticalCenter: parent.verticalCenter
                icon.source: page.feed.busy ? "image://theme/icon-m-stop" : "image://theme/icon-m-send"
                icon.width: Theme.iconSizeSmall
                icon.height: Theme.iconSizeSmall
                width: Theme.itemSizeExtraSmall
                height: Theme.itemSizeExtraSmall
                enabled: page.feed.busy || inputField.text.trim().length > 0
                onClicked: {
                    if (page.feed.busy) {
                        bridge.interrupt()
                    } else {
                        page.send()
                    }
                }
            }
        }
    }

    // ---- floating process indicator ------------------------------------------
    // While shell or subagent jobs of this session run, a floating button
    // appears above the composer; tapping it opens the processes view.
    // Driven by the same feed as the rest of the page (refetched on
    // `shell.*` / `experimental.job.*` events and every few seconds).

    function runningJobs() {
        var jobs = page.feed.jobs || []
        var out = []
        for (var i = 0; i < jobs.length; i++) {
            if ((jobs[i].status || "running") === "running") out.push(jobs[i])
        }
        return out
    }

    function openProcesses() {
        pageStack.push(Qt.resolvedUrl("ProcessesPage.qml"), { sessionId: page.sessionId })
    }

    Rectangle {
        id: jobsFab
        width: 60
        height: 60
        radius: 30
        color: Theme.highlightColor
        border.color: Theme.rgba(Theme.backgroundColor, 0.55)
        border.width: 2
        visible: page.runningJobs().length > 0
        z: 30
        anchors {
            right: parent.right
            rightMargin: Theme.horizontalPageMargin
            bottom: composer.top
            bottomMargin: Theme.paddingMedium
        }

        MouseArea {
            anchors.fill: parent
            onClicked: page.openProcesses()
        }

        Column {
            anchors.centerIn: parent
            spacing: 0

            // The spinner's layout box stays the theme icon's 36px even
            // when scaled to ~22px — wrap it in a box matching the visual
            // size, so spinner + count are balanced around the circle's
            // center instead of hanging low.
            Item {
                width: 24
                height: 24

                BusyIndicator {
                    anchors.centerIn: parent
                    running: true
                    scale: 0.6
                    size: BusyIndicatorSize.ExtraSmall
                    color: Theme.secondaryHighlightColor
                }
            }
            Label {
                anchors.horizontalCenter: parent.horizontalCenter
                text: page.runningJobs().length
                color: Theme.secondaryHighlightColor
                font.pixelSize: Theme.fontSizeExtraSmall
                font.bold: true
            }
        }
    }

    // ---- pending-dialog banner ------------------------------------------------
    // Shown when a dialog was pulley-dismissed while its item is still
    // pending; tapping it reopens the dialog.

    Rectangle {
        id: dialogBanner
        anchors {
            left: parent.left
            right: parent.right
            bottom: composer.top
        }
        height: visible ? bannerLabel.height + Theme.paddingMedium : 0
        visible: (page.permList().length > 0 && page.permDlgDismissed)
                 || (page.permList().length === 0 && page.formList().length > 0
                     && page.formDlgDismissed)
        color: Theme.rgba(Theme.highlightColor, 0.92)
        z: 10

        Label {
            id: bannerLabel
            anchors {
                left: parent.left
                right: parent.right
                verticalCenter: parent.verticalCenter
                leftMargin: Theme.horizontalPageMargin
                rightMargin: Theme.horizontalPageMargin
            }
            text: {
                if (page.permList().length > 0) return qsTr("Permission needed — tap to answer")
                var f = page.formList()[0]
                return qsTr("Question pending: %1")
                       .arg((f && f.title) ? f.title : qsTr("tap to answer"))
            }
            wrapMode: Text.Wrap
            color: Theme.primaryColor
            font.pixelSize: Theme.fontSizeSmall
        }

        MouseArea {
            anchors.fill: parent
            onClicked: page.reopenDialogs()
        }
    }

    // ---- permission dialog ------------------------------------------------------
    // Server schema Permission.Request: {id, action, resources[], save[],
    // metadata{}, message?} — raw JSON from the feed, unknown fields ignored.
    // Decisions per the server's Permission.Reply enum: once|always|reject.

    // ---- context usage details -------------------------------------------------
    // Opened by tapping the header meter: the raw numbers behind the bar.
    // "Refresh" re-fetches (e.g. right after a manual compact).

    Dialog {
        id: usageDialog

        function rows() {
            var u = page.usage
            if (!u || !u.window) return []
            var w = u.window
            var out = []
            out.push({ k: qsTr("window"), v: qsTr("%1 / %2 tokens").arg(w.measured).arg(w.limit) })
            if (w.compactionTrigger)
                out.push({ k: qsTr("compaction"),
                           v: qsTr("triggers at %1, reserve %2")
                             .arg(w.compactionTrigger).arg(w.reserve || 0) })
            out.push({ k: qsTr("compacted"),
                       v: (u.compactionCount || 0) > 0
                          ? qsTr("%1 times").arg(u.compactionCount) : qsTr("not yet") })
            if (u.estimatedTotal !== undefined)
                out.push({ k: qsTr("estimated total"), v: qsTr("%1 tokens").arg(u.estimatedTotal) })
            var c = u.cache || null
            if (c && c.session)
                out.push({ k: qsTr("cache (session)"),
                           v: qsTr("%1 input, %2 cache read")
                             .arg(c.session.input || 0).arg(c.session.cacheRead || 0) })
            if (c && c.misses)
                out.push({ k: qsTr("cache misses"), v: "" + c.misses })
            if (w.lastOutput !== undefined || w.lastReasoning !== undefined)
                out.push({ k: qsTr("last step"),
                           v: qsTr("%1 output, %2 reasoning tokens")
                             .arg(w.lastOutput || 0).arg(w.lastReasoning || 0) })
            if (w.model && w.model.id)
                out.push({ k: qsTr("model"),
                           v: (w.model.providerID || "") + "/" + w.model.id
                             + (w.model.variant && w.model.variant !== "default"
                                ? "#" + w.model.variant : "") })
            return out
        }

        onAccepted: page.fetchUsage()

        DialogHeader {
            title: qsTr("Context usage")
            acceptText: qsTr("Refresh")
        }

        Repeater {
            model: usageDialog.rows()
            delegate: Row {
                x: Theme.horizontalPageMargin
                width: parent.width - 2 * Theme.horizontalPageMargin
                spacing: Theme.paddingMedium

                Label {
                    width: parent.width * 0.38
                    text: modelData.k
                    font.bold: true
                    font.pixelSize: Theme.fontSizeSmall
                    wrapMode: Text.Wrap
                }

                Label {
                    width: parent.width * 0.62 - parent.spacing
                    text: modelData.v
                    wrapMode: Text.Wrap
                    color: Theme.secondaryColor
                    font.pixelSize: Theme.fontSizeSmall
                }
            }
        }
    }

    Dialog {
        id: permissionDialog

        property var request: {
            var p = page.permList()
            return p.length > 0 ? p[0] : null
        }

        onDone: {
            page.permDlgShown = false
            // Still pending? Then the user pulley-dismissed it — banner.
            page.permDlgDismissed = page.permList().length > 0
        }

        Column {
            width: parent.width

            DialogHeader {
                title: qsTr("Permission needed")
                acceptText: ""
                cancelText: ""
            }

            Label {
                x: Theme.horizontalPageMargin
                width: parent.width - 2 * Theme.horizontalPageMargin
                wrapMode: Text.Wrap
                visible: text.length > 0
                text: {
                    if (!permissionDialog.request) return ""
                    var r = permissionDialog.request
                    var res = (r.resources || []).join(", ")
                    return res.length > 0 ? (r.action || qsTr("action")) + ":  " + res
                                          : (r.action || qsTr("action"))
                }
                color: Theme.primaryColor
                font.pixelSize: Theme.fontSizeMedium
            }

            Label {
                x: Theme.horizontalPageMargin
                width: parent.width - 2 * Theme.horizontalPageMargin
                wrapMode: Text.Wrap
                visible: text.length > 0
                // The most interesting metadata field first (e.g. a bash
                // command); other shapes are covered by the line above.
                text: {
                    if (!permissionDialog.request) return ""
                    var m = permissionDialog.request.metadata
                    return (m && m.command) ? String(m.command) : ""
                }
                color: Theme.secondaryColor
                font.pixelSize: Theme.fontSizeSmall
            }

            Label {
                x: Theme.horizontalPageMargin
                width: parent.width - 2 * Theme.horizontalPageMargin
                wrapMode: Text.Wrap
                visible: text.length > 0
                text: permissionDialog.request ? (permissionDialog.request.message || "") : ""
                color: Theme.secondaryColor
                font.pixelSize: Theme.fontSizeExtraSmall
                opacity: page.dimOpacity
            }

            // Full-width stack — three natural-size buttons would not fit
            // the narrow screens this targets.
            Column {
                width: parent.width

                Button {
                    width: parent.width
                    text: qsTr("Reject")
                    enabled: !page.permBusy
                    onClicked: page.answerPermission("reject")
                }
                Button {
                    width: parent.width
                    text: qsTr("Allow once")
                    enabled: !page.permBusy
                    onClicked: page.answerPermission("once")
                }
                Button {
                    width: parent.width
                    text: qsTr("Always allow")
                    enabled: !page.permBusy
                    onClicked: page.answerPermission("always")
                }
            }
        }
    }

    // ---- form dialog (agent questions) ------------------------------------------
    // Server schema Form.Info: {id, title, fields[]}; field types: string /
    // number / integer / boolean / multiselect / external. `when` conditions
    // and `external` fields are not answerable here; a server 400 (if any)
    // surfaces as the feed note.

    Dialog {
        id: formDialog

        property var form: {
            var f = page.formList()
            return f.length > 0 ? f[0] : null
        }

        onDone: {
            page.formDlgShown = false
            page.formDlgDismissed = page.formList().length > 0
        }

        onOpened: page.dlgError = ""

        Column {
            width: parent.width

            DialogHeader {
                title: (formDialog.form && formDialog.form.title) ? formDialog.form.title
                                                                  : qsTr("Question")
                acceptText: ""
                cancelText: ""
            }

            Repeater {
                id: formRepeater
                model: page.formRows
                delegate: Column {
                    width: parent.width
                    spacing: 0

                    // Radio-group housekeeping (called by the page after a
                    // bullet pick or free-text edit — formAnswers is mutated
                    // in place, so no live binding on it would refresh the
                    // siblings; these method calls are the notification).
                    function applyRadio(k, v) {
                        if (modelData.kind === "radio" && String(modelData.key) === String(k))
                            radioItem.sel = String(modelData.value) === String(v)
                    }
                    function clearCustom(k) {
                        if (modelData.kind === "text" && String(modelData.key) === String(k) + "__custom")
                            formText.text = ""
                    }

                    // Field title (text-ish and multiselect fields; boolean
                    // rows carry their title inside the switch itself).
                    Label {
                        x: Theme.horizontalPageMargin
                        width: parent.width - 2 * Theme.horizontalPageMargin
                        visible: modelData.kind === "title"
                        text: modelData.title || ""
                        wrapMode: Text.Wrap
                        color: Theme.secondaryColor
                        font.pixelSize: Theme.fontSizeExtraSmall
                    }

                    // The field's description — in question dialogs this is
                    // the actual question text, so it gets a readable style.
                    Label {
                        x: Theme.horizontalPageMargin
                        width: parent.width - 2 * Theme.horizontalPageMargin
                        visible: modelData.kind === "title" && (modelData.desc || "").length > 0
                        text: modelData.desc || ""
                        wrapMode: Text.Wrap
                        color: Theme.primaryColor
                        font.pixelSize: Theme.fontSizeSmall
                    }

                    // string / number / integer -> text field. The initial
                    // value is written ONCE in onCompleted — there is no
                    // live binding reading formAnswers back into `text`;
                    // that write-back corrupted booleans into "false".
                    TextField {
                        id: formText
                        width: parent.width - 2 * Theme.horizontalPageMargin
                        x: Theme.horizontalPageMargin
                        visible: modelData.kind === "text"
                        placeholderText: modelData.placeholder || ""
                        inputMethodHints: {
                            if (modelData.type === "integer") {
                                return Qt.ImhDigitsOnly | Qt.ImhNoPredictiveText
                            }
                            if (modelData.type === "number") {
                                return Qt.ImhFormattedNumbersOnly | Qt.ImhNoPredictiveText
                            }
                            return Qt.ImhNone
                        }
                        Component.onCompleted: text = modelData.initial || ""
                        onTextChanged: {
                            if (modelData.kind === "text") {
                                page.setFormAnswer(modelData.key, text)
                            }
                        }
                    }

                    // boolean -> switch; one-time initial state, then purely
                    // user-driven.
                    TextSwitch {
                        width: parent.width
                        visible: modelData.kind === "bool"
                        text: modelData.title || ""
                        description: modelData.desc || ""
                        Component.onCompleted: checked = modelData.initial === true
                        onCheckedChanged: {
                            if (modelData.kind === "bool") {
                                page.setFormAnswer(modelData.key, checked)
                            }
                        }
                    }

                    // multiselect -> one switch per option row.
                    TextSwitch {
                        width: parent.width
                        visible: modelData.kind === "option"
                        text: modelData.label || ""
                        description: modelData.desc || ""
                        Component.onCompleted: checked = modelData.initial === true
                        onCheckedChanged: {
                            if (modelData.kind === "option") {
                                page.toggleFormOption(modelData.key, modelData.value, checked)
                            }
                        }
                    }

                    // single-select option bullet (string field with choices
                    // — the CLI's bullet list). Silica has no RadioButton,
                    // so: BackgroundItem + hand-drawn circle. `sel` is plain
                    // state, driven by applyRadio (see delegate functions).
                    BackgroundItem {
                        id: radioItem
                        width: parent.width
                        height: radioDescLbl.visible
                                ? radioDescLbl.y + radioDescLbl.height + Theme.paddingMedium
                                : radioLbl.y + radioLbl.height + Theme.paddingMedium
                        visible: modelData.kind === "radio"
                        property bool sel: false
                        Component.onCompleted:
                            sel = String(modelData.value) === String(page.formAnswers[modelData.key])
                        onClicked: page.selectFormOption(modelData.key, modelData.value)

                        Rectangle {
                            id: radioDot
                            x: Theme.horizontalPageMargin
                            y: radioLbl.y + (radioLbl.height - height) / 2
                            width: Theme.iconSizeExtraSmall
                            height: width
                            radius: width / 2
                            color: "transparent"
                            border.width: 2 * Theme.pixelRatio
                            border.color: radioItem.sel
                                          ? Theme.highlightColor : Theme.secondaryHighlightColor
                            Rectangle {
                                anchors.centerIn: parent
                                width: parent.width * 0.5
                                height: width
                                radius: width / 2
                                color: Theme.highlightColor
                                visible: radioItem.sel
                            }
                        }
                        Label {
                            id: radioLbl
                            x: radioDot.x + radioDot.width + Theme.paddingMedium
                            y: Theme.paddingMedium
                            width: parent.width - x - Theme.horizontalPageMargin
                            text: modelData.label || ""
                            wrapMode: Text.Wrap
                            color: radioItem.sel ? Theme.highlightColor : Theme.primaryColor
                            font.pixelSize: Theme.fontSizeMedium
                        }
                        Label {
                            id: radioDescLbl
                            visible: text.length > 0
                            x: radioLbl.x
                            y: radioLbl.y + radioLbl.height + 2
                            width: radioLbl.width
                            text: modelData.desc || ""
                            wrapMode: Text.Wrap
                            color: Theme.secondaryColor
                            font.pixelSize: Theme.fontSizeExtraSmall
                        }
                    }

                    // external -> informational only
                    Label {
                        x: Theme.horizontalPageMargin
                        width: parent.width - 2 * Theme.horizontalPageMargin
                        visible: modelData.kind === "external"
                        wrapMode: Text.Wrap
                        text: qsTr("Answered outside the phone")
                              + ((modelData.url || "").length > 0 ? ": " + modelData.url : "")
                        color: Theme.secondaryColor
                        font.pixelSize: Theme.fontSizeExtraSmall
                        opacity: page.dimOpacity
                    }
                }
            }

            // Client-side validation message.
            Label {
                x: Theme.horizontalPageMargin
                width: parent.width - 2 * Theme.horizontalPageMargin
                visible: page.dlgError.length > 0
                wrapMode: Text.Wrap
                text: page.dlgError
                color: Theme.errorColor
                font.pixelSize: Theme.fontSizeExtraSmall
            }

            Column {
                width: parent.width

                Button {
                    width: parent.width
                    text: qsTr("Submit")
                    enabled: !page.formBusy
                    onClicked: page.submitForm()
                }
                Button {
                    width: parent.width
                    text: qsTr("Cancel question")
                    enabled: !page.formBusy
                    onClicked: page.cancelQuestion()
                }
            }
        }
    }

    // ---- model picker dialog -----------------------------------------------------
    // Feed carries `models` (chat models at the session's location, each
    // `{id, providerID, name, variants: [{id}]}`) and `model` (current,
    // "providerID/id"). Dialog role is a Page-stack item, so it blocks scrolling
    // of the page behind it (Silica standard).
    //
    // Long list -> a Flickable over nearly the full screen height. (SFOS
    // 5.1's Silica Dialog has no `allowVerticalScrolling` property — the
    // Dialog must scroll its content itself; an early height cap of 700 px
    // trapped the scrollable area in the top third of the screen.)

    Dialog {
        id: modelDialog

        // The model list can be long — 20+ providers × models on a real
        // server — so it scrolls over almost the whole screen.
        onDone: page.modelDlgShown = false

        Flickable {
            id: modelFlick
            width: parent.width
            height: Math.min(contentCol.height, Screen.height - Theme.itemSizeLarge)
            contentHeight: contentCol.height
            clip: true
            flickableDirection: Flickable.VerticalFlick

            Column {
                id: contentCol
                width: parent.width

                DialogHeader {
                    title: qsTr("Model")
                    acceptText: ""
                    cancelText: ""
                }

                Repeater {
                    model: page.feed.models || []
                    delegate: Column {
                        width: parent.width
                        // Capture the entry (Qt 5.6: a nested Repeater
                        // shadows `modelData` — the variant delegate must read
                        // the model through this property, and its own item
                        // via an id).
                        property var entry: modelData

                        // Entry: name + provider hint; tapping selects the
                        // model with no variant (server default). The variant
                        // chips below pick a specific variant instead.
                        Item {
                            width: parent.width
                            height: entryCol.height + 2 * Theme.paddingSmall

                            Column {
                                id: entryCol
                                x: Theme.horizontalPageMargin
                                width: parent.width - 2 * Theme.horizontalPageMargin
                                y: Theme.paddingSmall
                                spacing: Theme.paddingSmall / 2

                                Label {
                                    id: entryLabel
                                    x: 0
                                    text: entry.name || entry.id || ""
                                    elide: Text.ElideRight
                                    color: page.modelProvider() === entry.providerID
                                           && page.modelId() === entry.id
                                           ? Theme.highlightColor
                                           : Theme.primaryColor
                                    font.pixelSize: Theme.fontSizeSmall
                                    font.bold: page.modelProvider() === entry.providerID
                                               && page.modelId() === entry.id
                                    width: parent.width
                                }

                                Label {
                                    x: 0
                                    visible: (entry.providerID || "").length > 0
                                             && (entry.providerID || "") !== "opencode"
                                    text: entry.providerID || ""
                                    color: Theme.secondaryColor
                                    font.pixelSize: Theme.fontSizeExtraSmall
                                    opacity: page.dimOpacity
                                }

                                Row {
                                    spacing: Theme.paddingMedium
                                    visible: (entry.variants || []).length > 0
                                    width: parent.width
                                    // Variants: horizontal chips, tap to pick
                                    // the variant instead of the default.
                                    Repeater {
                                        model: entry.variants || []
                                        delegate: Label {
                                            property var variant: modelData
                                            text: variant.id || ""
                                            color: Theme.highlightColor
                                            font.pixelSize: Theme.fontSizeExtraSmall

                                            MouseArea {
                                                anchors.fill: parent
                                                onClicked: page.pickModel(entry,
                                                                          variant.id || "")
                                            }
                                        }
                                    }
                                }
                            }

                            MouseArea {
                                anchors.fill: parent
                                onClicked: page.pickModel(entry, "")
                            }
                        }
                    }
                }
            }
        }
    }

    // Scroll-to-end, deferred one frame so the re-assigned model has laid
    // out. (Qt.callLater is not available on this Qt.)
    Timer {
        id: scrollTimer
        interval: 30
        repeat: false
        onTriggered: listView.positionViewAtEnd()
    }

    // Poll the bridge; refetch the feed when its version changed.
    //
    // The gate MUST include the dialog-shown flags: a Silica Dialog is a
    // page-stack item, so while one is open this page is no longer
    // PageStatus.Active. Gating on Active alone stopped the poll exactly
    // when it mattered — a form answered on the DESKTOP was never noticed,
    // because the close chain (syncDialogs) only runs from this timer.
    Timer {
        interval: 250
        running: page.status === PageStatus.Active
                 || page.permDlgShown || page.formDlgShown || page.modelDlgShown
        repeat: true
        onTriggered: {
            var s
            var statusRaw = bridge.status_json()
            try {
                s = JSON.parse(statusRaw)
            } catch (e) {
                // Bridge not ready yet at startup; anything later is a bug.
                console.log("poll: status parse error: " + e)
                return
            }
            page.currentTitle = s.currentTitle || ""
            // Loading indicator only while the worker is fetching THIS
            // page's history (never another session's, never once it landed).
            page.historyLoading = s.historyLoading === true
                                  && s.current === page.sessionId
            // A finished part-text fetch (reasoning/tool output expanded
            // from the server)? Merge it into `partTexts` exactly once.
            if (s.partTextVersion !== undefined
                    && s.partTextVersion !== page.partTextVersion) {
                page.partTextVersion = s.partTextVersion
                try {
                    var pt = JSON.parse(bridge.part_text_json())
                    var ptk = pt.mid + "#" + pt.idx
                    page.partTexts[ptk] = pt.text !== undefined ? pt.text : ""
                    page.partTextRequested[ptk] = false
                    page.partTextTick++
                } catch (e) {
                    console.log("poll: part text parse error: " + e)
                }
            }
            // Keep this page's session asserted on the worker. While the
            // worker's current differs (open_session in flight, or another
            // chat took over while this page was covered), re-assert at
            // most once; clear the guard once they match again.
            if (s.current === page.sessionId) {
                page.reopenPending = false
            } else if (page.status === PageStatus.Active) {
                page.ensureCurrent()
            }
            if (s.contextUsageVersion !== page.usageVersion) {
                page.usageVersion = s.contextUsageVersion
                page.loadUsage()
            }
            if (s.feedVersion === page.feedVersion) return
            var raw = bridge.feed_json()
            // Multi-MB feeds (long sessions): the JSON.parse is the single
            // most expensive GUI-thread step (~50 ms on a phone). During
            // streaming there is a new version every poll — cap huge feeds
            // to ~2 refreshes per second instead; everything else (status,
            // dialogs, indicators) keeps its normal cadence.
            // Full publishes (new message, turn end) are skipped entirely
            // while the list moves — parsing 5 MB mid-fling would stutter
            // even if the result were dropped. The version is not consumed,
            // so the newest snapshot lands the moment movement ends.
            // Both big-feed gates apply only while the page actually shows
            // a transcript: right after opening a session the loading flag
            // is already cleared, and throttling then would leave the page
            // visibly empty until the next tick ("spinner, then blank chat").
            if (raw.length > 3000000 && page.feedHasContent()) {
                if (listView.moving || listView.flicking)
                    return
                if (Date.now() - page.lastFeedParse < 400)
                    return
            }
            page.lastFeedParse = Date.now()
            var feed
            try {
                feed = JSON.parse(raw)
            } catch (e) {
                // Do NOT consume the version on a parse failure: the next
                // tick retries. (Consuming it first would freeze the feed —
                // and the dialog sync — until the following version bump.)
                console.log("poll: feed parse error: " + e + " len=" + raw.length
                            + " head=" + raw.slice(0, 60))
                return
            }
            // Scrolling through a long transcript while the agent streams:
            // applying even a small delta costs a delegate rebind plus row
            // rebuild (tens of ms) — exactly the frame budget a fling needs.
            // Skip deltas while the user moves the list; the version is not
            // consumed, so the newest state lands the moment movement ends.
            if (feed.delta && (listView.moving || listView.flicking))
                return
            // Content-only delta publish (worker `publish_feed`): merge the
            // changed messages into the retained full feed. Between a full
            // publish and its deltas the feed-wide state (busy, note,
            // dialogs, session meta) is guaranteed unchanged, so everything
            // but `messages` carries over from the base.
            var msgs = feed.messages
            var deltaIdx = null
            if (feed.delta) {
                var base = page.feed
                if (base && base.messages) {
                    var arr = base.messages.slice()
                    var ok = true
                    var idxs = []
                    for (var d = 0; d < feed.delta.length; d++) {
                        var it = feed.delta[d]
                        // Indices arrive ascending; entries at the very end
                        // of the list are appends (new live messages).
                        if (it.i === arr.length)
                            arr.push(it.msg)
                        else if (it.i < arr.length)
                            arr[it.i] = it.msg
                        else {
                            ok = false
                            break
                        }
                        idxs.push(it.i)
                    }
                    if (ok) {
                        // `feed` itself carries all non-message fields; only
                        // the message list arrives as a sparse patch.
                        feed.messages = arr
                        msgs = arr
                        deltaIdx = idxs
                    }
                }
                if (deltaIdx === null) {
                    // Delta without a baseline (page mounted mid-stream):
                    // demand the complete feed and retry next tick.
                    bridge.request_full_feed()
                    return
                }
            }
            // The feed is the worker's CURRENT session. Until this page's
            // session is current again (open_session still in flight), keep
            // the previous content and retry next tick — never render the
            // previous session's messages under this page.
            if (s.current !== page.sessionId) return
            page.feedVersion = s.feedVersion
            page.feed = feed
            page.modeBusy = false
            page.modelBusy = false
            page.applyMessages(msgs, deltaIdx)
            // The window usage changed with the run that just finished (or
            // with a compaction/model switch — all of them bump the feed);
            // refetch the meter, throttled.
            if (!feed.busy && Date.now() - page.lastUsageFetch > 5000) page.fetchUsage()
            var note = feed.note || ""
            if (note !== page.lastNote) {
                // A new note means the previous submit finished —
                // success clears it, failure replaces it — so the
                // dialog buttons may be pressed again.
                page.lastNote = note
                page.formBusy = false
                page.permBusy = false
            }
            page.syncDialogs()
            // Do not yank the list to the end while the user is mid-fling or
            // mid-drag: `stickToBottom` only updates on movementEnded, so it
            // is still true during a fling that started at the bottom. Without
            // this gate every feed publish snapped the fling back to the end —
            // the "scrolls on chunks" feel. The fling completes, then
            // movementEnded re-evaluates stickToBottom.
            if (page.stickToBottom && !listView.moving) {
                scrollTimer.restart()
            }
        }
    }
}