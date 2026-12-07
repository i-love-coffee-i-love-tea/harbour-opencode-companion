import QtQuick 2.6
import Sailfish.Silica 1.0

Page {
    id: page

    property string sessionId: ""
    property string currentTitle: ""
    // Feed snapshot: { messages: [{id, role, model, created, live, parts:[...]}],
    //                  busy, note, unknown_events, permissions: [], forms: [] }
    property var feed: ({ messages: [], busy: false, note: null, unknown_events: 0,
                          permissions: [], forms: [] })
    property int feedVersion: -1
    // Stick-to-bottom while the agent streams; cleared when the user
    // scrolls up, restored when they scroll back to the end.
    property bool stickToBottom: true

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

    function groupRunning(parts) {
        if (!parts) return false
        for (var i = 0; i < parts.length; i++) {
            if (parts[i].rowType === "tool" && toolRunning(parts[i].rowPart)) return true
        }
        return false
    }

    function groupFailed(parts) {
        if (!parts) return false
        for (var i = 0; i < parts.length; i++) {
            if (parts[i].rowType === "tool" && parts[i].rowPart
                && parts[i].rowPart.status === "failed") return true
        }
        return false
    }

    function summaryText(parts) {
        if (!parts) return ""
        var cmds = 0
        var thoughts = 0
        var runningName = ""
        for (var i = 0; i < parts.length; i++) {
            var r = parts[i]
            if (r.rowType === "tool") {
                cmds++
                if (runningName.length === 0 && toolRunning(r.rowPart)) {
                    runningName = (r.rowPart && r.rowPart.name) || "command"
                }
            } else {
                thoughts++
            }
        }
        if (runningName.length > 0) return "running: " + runningName
        return cmds + (cmds === 1 ? " command" : " commands")
               + "  ·  " + thoughts + (thoughts === 1 ? " thought" : " thoughts")
    }

    /// Append a finished run of tool/reasoning parts to the row list:
    /// a lone part renders as its own row (unchanged behaviour), a run of
    /// two or more compacts into ONE summary row (CLI-style), whose member
    /// rows appear only while the group is expanded.
    ///
    /// Row objects use ListModel role names (`rowType`, `rowIdx`, …):
    /// they are fed to a per-message ListModel (see `syncRows`), and Qt
    /// 5.6 exposes ListModel entries by their keys, not via `modelData`
    /// of a plain array — that distinction is what kept the old
    /// Repeater-over-JS-array design racy (see the delegate comment).
    //
    // NO NULL ROLE VALUES: Qt 5.6 stores a null as an invalid QVariant,
    // and the delegate scope then refuses to resolve the identifier at
    // all ("ReferenceError: rowParts is not defined", observed on-device
    // — unguarded bindings in hidden sibling blocks still evaluate).
    // Empty slots use {} / [] instead, which resolve fine.
    function pushRun(rows, message, run) {
        if (run.length === 0) return
        if (run.length === 1) {
            rows.push(run[0])
            return
        }
        var start = run[0].rowIdx
        rows.push({ rowType: "summary", rowIdx: -1, rowPart: {},
                    rowText: "", rowStart: start, rowParts: run })
        if (page.groupExpanded[message.id + ":" + start] === true) {
            for (var j = 0; j < run.length; j++) rows.push(run[j])
        }
    }

    /// Flat render rows for one message: text parts standalone, consecutive
    /// tool/reasoning parts grouped. Pure function — its result is pushed
    /// into the delegate's row ListModel by `syncRows`, which diffs it
    /// against the previous rows so streaming text updates become in-place
    /// `set()` calls instead of destroying every delegate.
    function partRows(message) {
        var rows = []
        var run = []
        var parts = message.parts || []
        for (var i = 0; i < parts.length; i++) {
            var p = parts[i]
            if (p.kind === "tool" || p.kind === "reasoning") {
                run.push({ rowType: p.kind, rowIdx: i, rowPart: p,
                           rowText: "", rowStart: -1, rowParts: [] })
            } else {
                pushRun(rows, message, run)
                run = []
                // Text-ish parts split into prose/code segments; code
                // segments render as horizontally scrollable rows.
                var raw = p.text !== undefined ? p.text : (p.raw || "")
                var segs = page.mdSegments(raw)
                for (var s = 0; s < segs.length; s++) {
                    rows.push({ rowType: segs[s].type, rowIdx: i, rowPart: {},
                                rowText: segs[s].text, rowStart: -1, rowParts: [] })
                }
            }
        }
        pushRun(rows, message, run)
        return rows
    }

    /// Structural key of a row: its type + the part index it belongs to.
    /// Two row lists with the same key sequence differ only in CONTENT
    /// (streamed text) — those updates go through `set()` and never
    /// recreate a delegate.
    function rowKey(r) {
        return r.rowType + ":" + (r.rowIdx === undefined ? -1 : r.rowIdx)
    }

    /// Diff `partRows(message)` into the delegate's row ListModel:
    /// matching prefix rows are updated in place (`set()` — no delegate
    /// recreation), surplus rows are removed, new rows appended. Called
    /// on message change, delegate creation, and group toggles (`rv`).
    function syncRows(model, message) {
        var rows = partRows(message)
        var n = rows.length
        var m = model.count
        var i = 0
        while (i < n && i < m && rowKey(model.get(i)) === rowKey(rows[i])) {
            var oldR = model.get(i)
            if (JSON.stringify(oldR) !== JSON.stringify(rows[i])) {
                model.set(i, rows[i])
            }
            i++
        }
        while (model.count > i) model.remove(model.count - 1)
        for (; i < n; i++) model.append(rows[i])
    }

    // Message history model — updated in place by `applyMessages`.
    ListModel {
        id: msgModel
    }

    Component.onCompleted: {
        if (sessionId.length > 0) {
            bridge.open_session(sessionId)
        }
    }

    onSessionIdChanged: {
        if (sessionId.length > 0) {
            bridge.open_session(sessionId)
        }
    }

    // Coming back from the cover / a backgrounded state: the SSE stream may
    // have died while the app was suspended, so pull the pending dialogs
    // (and therefore any dialog answered on the desktop) again.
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

    // ---- markdown -> rich text -------------------------------------------------
    // QtQuick 5.6 has no markdown support, and chat text is full of it —
    // raw markup used to show up verbatim. Convert the common subset
    // (fenced code, headings, lists, rules, inline code/bold/italic,
    // links) into the small HTML subset the rich-text engine understands.
    // Everything is escaped BEFORE tags are added, so stray markup in model
    // output can never inject tags.

    function mdEsc(s) {
        return s.replace(/&/g, "&amp;").replace(/</g, "&lt;").replace(/>/g, "&gt;")
    }

    /// Edit-diff lines (server-computed: op " "/"-"/"+") as colored rich
    /// text — removed lines red, added green, context dim. Text is escaped
    /// before any tag is added, same rule as the markdown renderer.
    /// Rich text collapses whitespace runs and eats indentation, so every
    /// space becomes &nbsp; (and a tab, 4 of them) — the diff only makes
    /// sense with the code's alignment intact.
    function hasDiff(part) {
        return !!part && part.diff !== undefined && part.diff !== null
               && part.diff.length > 0
    }

    function diffHtml(lines) {
        if (!lines || lines.length === 0) return ""
        var out = []
        for (var i = 0; i < lines.length; i++) {
            var l = lines[i]
            var color = l.op === "-" ? "#e05c5c"
                      : (l.op === "+" ? "#5ca05c" : Theme.secondaryColor)
            var text = mdEsc((l.op === " " ? "  " : l.op) + " " + (l.text || ""))
            text = text.replace(/\t/g, "&nbsp;&nbsp;&nbsp;&nbsp;")
                       .replace(/ /g, "&nbsp;")
            out.push('<font color="' + color + '">' + text + "</font>")
        }
        return out.join("<br/>")
    }

    function mdInline(s) {
        var h = mdEsc(s)
        // Inline code keeps its spaces (&nbsp;) — code is wrong when
        // reformatted by the HTML whitespace rules. Explicit family:
        // <tt>'s generic monospace does not resolve on-device.
        h = h.replace(/`([^`]+)`/g, function(m, p1) {
            return '<font face="DejaVu Sans Mono">'
                   + p1.replace(/ /g, "&nbsp;") + "</font>"
        })
        h = h.replace(/\*\*([^*]+)\*\*/g, "<b>$1</b>")
        h = h.replace(/__([^_]+)__/g, "<b>$1</b>")
        h = h.replace(/\*([^*\n]+)\*/g, "<i>$1</i>")
        h = h.replace(/(^|\s)_([^_\n]+)_(?=\s|$)/g, "$1<i>$2</i>")
        h = h.replace(/\[([^\]]+)\]\(([^)\s]+)\)/g, "<a href=\"$2\">$1</a>")
        return h
    }

    function mdToHtml(src) {
        if (!src) return ""
        var lines = src.split("\n")
        var out = []
        var inCode = false
        var code = []
        var listTag = ""
        var para = []

        function flushPara() {
            if (para.length > 0) {
                var parts = []
                for (var i = 0; i < para.length; i++) parts.push(mdInline(para[i]))
                out.push(parts.join("<br>"))
                para = []
            }
        }
        function closeList() {
            if (listTag !== "") {
                out.push("</" + listTag + ">")
                listTag = ""
            }
        }
        function flushCode() {
            if (code.length > 0) {
                // Rich text collapses whitespace runs and eats indentation,
                // so code lines keep every space as &nbsp; (tab → 4), one
                // <br> per line inside an explicit monospace family.
                var html = []
                for (var i = 0; i < code.length; i++) {
                    html.push(mdEsc(code[i])
                              .replace(/\t/g, "&nbsp;&nbsp;&nbsp;&nbsp;")
                              .replace(/ /g, "&nbsp;"))
                }
                out.push('<font face="DejaVu Sans Mono">' + html.join("<br>") + "</font>")
                code = []
            }
        }

        for (var i = 0; i < lines.length; i++) {
            var ln = lines[i]
            // Fenced code block: content is escaped but never markup-processed.
            if (/^\s*```/.test(ln)) {
                if (inCode) {
                    flushCode()
                    inCode = false
                } else {
                    flushPara()
                    closeList()
                    inCode = true
                }
                continue
            }
            if (inCode) {
                code.push(ln)
                continue
            }
            var hm = ln.match(/^(#{1,6})\s+(.*)$/)
            if (hm) {
                flushPara()
                closeList()
                var lvl = hm[1].length
                out.push("<h" + lvl + ">" + mdInline(hm[2]) + "</h" + lvl + ">")
                continue
            }
            if (/^\s*(-{3,}|\*{3,}|_{3,})\s*$/.test(ln)) {
                flushPara()
                closeList()
                out.push("<hr>")
                continue
            }
            var ul = ln.match(/^\s*[-*]\s+(.*)$/)
            var ol = ln.match(/^\s*\d+[.)]\s+(.*)$/)
            if (ul || ol) {
                flushPara()
                var want = ul ? "ul" : "ol"
                if (listTag !== want) {
                    closeList()
                    out.push("<" + want + ">")
                    listTag = want
                }
                out.push("<li>" + mdInline((ul || ol)[1]) + "</li>")
                continue
            }
            if (ln.length === 0) {
                flushPara()
                closeList()
                continue
            }
            para.push(ln)
        }
        if (inCode) flushCode()
        flushPara()
        closeList()
        return out.join("")
    }

    /// Split markdown source into alternating prose/code segments at fenced
    /// blocks. Prose segments render as wrapping rich text; code segments
    /// become horizontally scrollable monospace rows (one source line each,
    /// no re-wrap). Mirrors exactly what mdToHtml understands (``` fences).
    function mdSegments(src) {
        if (!src) return []
        var lines = src.split("\n")
        var segs = []
        var buf = []
        var inCode = false
        for (var i = 0; i < lines.length; i++) {
            if (/^\s*(```|~~~)/.test(lines[i])) {
                var text = buf.join("\n")
                if (text.length > 0) {
                    segs.push({ type: inCode ? "code" : "text", text: text })
                }
                buf = []
                inCode = !inCode
                continue
            }
            buf.push(lines[i])
        }
        var tail = buf.join("\n")
        if (tail.length > 0) {
            segs.push({ type: inCode ? "code" : "text", text: tail })
        }
        return segs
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

    function applyMessages(newMsgs) {
        var n = newMsgs.length
        var m = msgModel.count
        var i
        if (n === m) {
            var structural = false
            for (i = 0; i < n; i++) {
                if (msgModel.get(i).msg.id !== newMsgs[i].id) {
                    structural = true
                    break
                }
            }
            if (!structural) {
                for (i = 0; i < n; i++) {
                    var oldM = msgModel.get(i).msg
                    var newM = newMsgs[i]
                    // Same id: only a live message (or one that just
                    // committed) can differ — history is immutable, except
                    // that the generation speed (tps) is stamped onto the
                    // last message right after its turn goes idle.
                    if (oldM.live !== newM.live || newM.live
                        || (oldM.tps || 0) !== (newM.tps || 0)) {
                        if (JSON.stringify(oldM) !== JSON.stringify(newM)) {
                            msgModel.set(i, { msg: newM })
                        }
                    }
                }
                return
            }
        }
        // Pure append (the agent produced a new message): keep the existing
        // delegates and add the tail.
        if (n > m) {
            var prefixOk = true
            for (i = 0; i < m; i++) {
                if (msgModel.get(i).msg.id !== newMsgs[i].id) {
                    prefixOk = false
                    break
                }
            }
            if (prefixOk) {
                for (i = m; i < n; i++) msgModel.append({ msg: newMsgs[i] })
                return
            }
        }
        // Structural change (session open/close): full rebuild.
        msgModel.clear()
        for (i = 0; i < n; i++) msgModel.append({ msg: newMsgs[i] })
    }

    // ---- form answer state ---------------------------------------------------

    function setFormAnswer(key, value) {
        var a = page.formAnswers
        a[key] = value
        page.formAnswers = a
        // Any edit means the user is fixing the previous attempt — the
        // buttons become live again even if the server note didn't change.
        page.formBusy = false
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
            if ((fl.title || "").length > 0) rows.push({ kind: "title", title: fl.title })
            if (fl.type === "string" || fl.type === "number" || fl.type === "integer") {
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
            if (v === undefined) {
                if (fl.default !== undefined) {
                    v = fl.default
                } else if (fl.required === true) {
                    page.dlgError = "Required: " + (fl.title || fl.key)
                    return
                } else {
                    continue
                }
            }
            if (fl.type === "number" || fl.type === "integer") {
                var n = Number(v)
                if (isNaN(n)) {
                    page.dlgError = "Not a number: " + (fl.title || fl.key)
                    return
                }
                if (fl.type === "integer") n = Math.round(n)
                v = n
            } else if (fl.type === "string" && (v === "" || v === null)) {
                if (fl.required === true) {
                    page.dlgError = "Required: " + (fl.title || fl.key)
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

        header: Column {
            width: listView.width

            PageHeader {
                title: page.currentTitle.length > 0 ? page.currentTitle : "Chat"
                description: {
                    if (page.feed.busy) return "working…"
                    var s = msgModel.count + " messages"
                    var ctx = page.feed.context_tokens
                    if (ctx !== undefined && ctx !== null)
                        s += "  ·  ctx " + page.fmtTokens(ctx)
                    return s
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
                    color: "white"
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
                height: column.height + 2 * Theme.paddingMedium
                radius: Theme.paddingSmall
                color: msgItem.isUser ? Theme.rgba(Theme.highlightColor, 0.15)
                                      : "transparent"
                border.color: msgItem.isUser ? "transparent"
                                             : Theme.rgba(Theme.secondaryColor, 0.35)
                border.width: msgItem.isUser ? 0 : 1

                Column {
                    id: column
                    anchors.centerIn: parent
                    width: msgItem.textWidth - 2 * Theme.paddingMedium
                    spacing: Theme.paddingSmall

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
                                text: page.mdToHtml(rowText || "")
                                textFormat: Text.RichText
                                wrapMode: Text.Wrap
                                color: Theme.primaryColor
                                font.pixelSize: Theme.fontSizeSmall
                                onLinkActivated: Qt.openUrlExternally(link)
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

                            // Compacted group: two or more consecutive tool
                            // calls / reasoning parts as ONE row — spinner
                            // while anything runs, red/green dot when done,
                            // "N commands · M thoughts" otherwise. Tap
                            // expands the member rows below it.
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
                                        running: rowType === "summary"
                                                 && page.groupRunning(rowParts)
                                        size: BusyIndicatorSize.ExtraSmall
                                    }

                                    Label {
                                        anchors.centerIn: parent
                                        visible: !sumBusy.running
                                        text: "●"
                                        color: page.groupFailed(rowParts)
                                               ? Theme.errorColor : "#66bb6a"
                                        font.pixelSize: Theme.fontSizeExtraSmall
                                    }
                                }

                                Label {
                                    id: sumLabel
                                    x: sumSlot.width + Theme.paddingSmall
                                    anchors.verticalCenter: parent.verticalCenter
                                    width: parent.width - x - sumHint.width - Theme.paddingSmall
                                    text: page.summaryText(rowParts)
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
                                          ? "tap to hide" : "tap to show"
                                    color: Theme.secondaryColor
                                    font.pixelSize: Theme.fontSizeExtraSmall
                                    font.italic: true
                                    opacity: 0.7
                                }

                                MouseArea {
                                    anchors.fill: parent
                                    onClicked: page.toggleGroup(message.id + ":" + rowStart)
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
                                        text: "reasoning  ·  "
                                              + (page.reasoningExpanded[message.id + ":" + rowIdx]
                                                  ? "tap to hide" : "tap to show")
                                        color: Theme.secondaryColor
                                        font.pixelSize: Theme.fontSizeExtraSmall
                                        font.italic: true
                                        opacity: 0.85
                                    }

                                    MouseArea {
                                        anchors.fill: parent
                                        onClicked: page.toggleReasoning(message.id + ":" + rowIdx)
                                    }
                                }

                                Label {
                                    width: parent.width
                                    visible: page.reasoningExpanded[message.id + ":" + rowIdx] === true
                                    text: rowPart ? page.mdToHtml(rowPart.text || "") : ""
                                    textFormat: Text.RichText
                                    wrapMode: Text.Wrap
                                    color: Theme.secondaryColor
                                    font.pixelSize: Theme.fontSizeExtraSmall
                                    opacity: 0.75
                                    onLinkActivated: Qt.openUrlExternally(link)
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
                                        width: parent.width - x - hintLabel.width - parent.spacing
                                        text: (rowPart && rowPart.name) || ""
                                        elide: Text.ElideRight
                                        color: Theme.secondaryHighlightColor
                                        font.pixelSize: Theme.fontSizeExtraSmall
                                        font.bold: true
                                    }

                                    // Expansion hint, mirrors the reasoning row.
                                    Label {
                                        id: hintLabel
                                        anchors.verticalCenter: parent.verticalCenter
                                        anchors.right: parent.right
                                        text: page.toolExpanded[message.id + ":" + rowIdx]
                                              ? "tap to hide" : "tap to show"
                                        color: Theme.secondaryColor
                                        font.pixelSize: Theme.fontSizeExtraSmall
                                        font.italic: true
                                        opacity: 0.7
                                    }

                                    MouseArea {
                                        anchors.fill: parent
                                        onClicked: page.toggleTool(message.id + ":" + rowIdx)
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

                                    Item {
                                        width: parent.width
                                        height: diffLabel.implicitHeight
                                        visible: page.hasDiff(rowPart)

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
                                                text: page.diffHtml(rowPart ? rowPart.diff : null)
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
                                        visible: !page.hasDiff(rowPart)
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
                                        height: outputLabel.implicitHeight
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
                                                text: (rowPart && rowPart.output) || ""
                                                color: Theme.secondaryColor
                                                font.pixelSize: Theme.fontSizeExtraSmall
                                                font.family: "DejaVu Sans Mono"
                                                opacity: 0.8
                                            }
                                        }

                                        HorizontalScrollDecorator { flickable: outputFlick }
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
        onMovementEnded: page.stickToBottom = listView.atYEnd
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

            TextField {
                id: inputField
                width: composerRow.width - sendBtn.width - parent.spacing
                placeholderText: page.feed.busy ? "Agent is working…" : "Message"
                EnterKey.onClicked: page.send()
            }

            Button {
                id: sendBtn
                text: page.feed.busy ? "Stop" : "Send"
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
                if (page.permList().length > 0) return "Permission needed — tap to answer"
                var f = page.formList()[0]
                return "Question pending: " + ((f && f.title) ? f.title : "tap to answer")
            }
            wrapMode: Text.Wrap
            color: "white"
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
                title: "Permission needed"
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
                    return res.length > 0 ? (r.action || "action") + ":  " + res
                                          : (r.action || "action")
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
                opacity: 0.8
            }

            // Full-width stack — three natural-size buttons would not fit
            // the narrow screens this targets.
            Column {
                width: parent.width

                Button {
                    width: parent.width
                    text: "Reject"
                    enabled: !page.permBusy
                    onClicked: page.answerPermission("reject")
                }
                Button {
                    width: parent.width
                    text: "Allow once"
                    enabled: !page.permBusy
                    onClicked: page.answerPermission("once")
                }
                Button {
                    width: parent.width
                    text: "Always allow"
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
                                                                  : "Question"
                acceptText: ""
                cancelText: ""
            }

            Repeater {
                model: page.formRows
                delegate: Column {
                    width: parent.width
                    spacing: 0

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

                    // string / number / integer -> text field. The initial
                    // value is written ONCE in onCompleted — there is no
                    // live binding reading formAnswers back into `text`;
                    // that write-back corrupted booleans into "false".
                    TextField {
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

                    // external -> informational only
                    Label {
                        x: Theme.horizontalPageMargin
                        width: parent.width - 2 * Theme.horizontalPageMargin
                        visible: modelData.kind === "external"
                        wrapMode: Text.Wrap
                        text: "Answered outside the phone"
                              + ((modelData.url || "").length > 0 ? ": " + modelData.url : "")
                        color: Theme.secondaryColor
                        font.pixelSize: Theme.fontSizeExtraSmall
                        opacity: 0.8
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
                    text: "Submit"
                    enabled: !page.formBusy
                    onClicked: page.submitForm()
                }
                Button {
                    width: parent.width
                    text: "Cancel question"
                    enabled: !page.formBusy
                    onClicked: page.cancelQuestion()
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
                 || page.permDlgShown || page.formDlgShown
        repeat: true
        onTriggered: {
            var s
            try {
                s = JSON.parse(bridge.status_json())
            } catch (e) {
                // Bridge not ready yet at startup; anything later is a bug.
                console.log("poll: status parse error: " + e)
                return
            }
            page.currentTitle = s.currentTitle || ""
            if (s.feedVersion === page.feedVersion) return
            var raw = bridge.feed_json()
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
            page.feedVersion = s.feedVersion
            page.feed = feed
            page.applyMessages(feed.messages)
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
            if (page.stickToBottom) {
                scrollTimer.restart()
            }
        }
    }
}