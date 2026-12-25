import QtQuick 2.6
import Sailfish.Silica 1.0
import "../utils"

// ---- session diff view -------------------------------------------------------
//
// Per-file diffs of the session's turns: `GET /api/session/{id}/diff` →
// `{data: [FileDiff.Info]}` with `{file, patch, additions, deletions,
// status}`. Polled through the same bridge as the other pages: the worker
// fetches on `bridge.fetch_session_diff(sessionId)` and mirrors the result
// via `status_json().diffVersion` + `bridge.diff_json()`.
//
// Each file is a collapsed card (path · status chip · +N −M); tapping it
// expands its unified `patch` text as colored monospace lines, horizontally
// scrollable (the same SilicaFlickable idiom as code blocks in chat).

Page {
    id: page

    property string sessionId: ""
    property var diffs: []
    property string diffError: ""
    property int diffVersion: -1
    /// The first fetch result for this session has arrived — until then the
    /// page must not claim "no files changed", it is still loading.
    property bool loaded: false
    /// The fetch never answered (e.g. disconnected): stop showing "loading".
    property bool loadTimedOut: false
    // Expanded cards, keyed by list index (stable across patch refreshes).
    property var expanded: ({})
    /// Single dim level for secondary content on this page (audit: no
    /// scattered opacity magic numbers).
    readonly property real dimOpacity: 0.7

    function isExpanded(i) { return page.expanded[i] === true }

    function toggleExpanded(i) {
        var next = {}
        var e = page.expanded
        for (var k in e) next[k] = e[k]
        next[i] = !e[i]
        page.expanded = next
    }

    function statusColor(s) {
        if (s === "added") return "#66bb6a"
        if (s === "deleted") return Theme.errorColor
        return Theme.secondaryHighlightColor
    }

    function totalAdditions() {
        var n = 0
        for (var i = 0; i < page.diffs.length; i++) n += page.diffs[i].additions || 0
        return n
    }

    function totalDeletions() {
        var n = 0
        for (var i = 0; i < page.diffs.length; i++) n += page.diffs[i].deletions || 0
        return n
    }

    // Split a unified diff patch into lines tagged by visual class. A patch
    // is a train of "\\n"-separated lines starting with `+`, `-`, ` ` (ctx)
    // or `@@` (hunk header); a trailing empty line is dropped.
    //
    // Long runs of unchanged lines are collapsed into a single
    // "⋯ N unchanged lines · tap to show" row so the actual changes are
    // easy to jump between (the server already trims to `context=3`; this
    // also guards whole-file patches from older servers). `fileIdx` keeps
    // the collapse keys stable per card.
    function patchLines(patch, fileIdx) {
        if (!patch) return []
        var raw = []
        var lines = patch.split("\n")
        for (var i = 0; i < lines.length; i++) {
            var l = lines[i]
            if (l.length === 0) continue
            var c = l.charAt(0)
            if (l.indexOf("@@") === 0) raw.push({ kind: "hunk", text: l })
            else if (l.indexOf("+++ ") === 0 || l.indexOf("--- ") === 0
                     || l.indexOf("diff --git") === 0 || l.indexOf("index ") === 0)
                raw.push({ kind: "hunk", text: l })
            else if (c === "+") raw.push({ kind: "add", text: l })
            else if (c === "-") raw.push({ kind: "del", text: l })
            else raw.push({ kind: "ctx", text: l })
        }
        var out = []
        var i = 0
        while (i < raw.length) {
            if (raw[i].kind !== "ctx") { out.push(raw[i]); i++; continue }
            var j = i
            while (j < raw.length && raw[j].kind === "ctx") j++
            var key = fileIdx + ":" + i
            if (j - i > 8 && page.openRuns[key] !== true) {
                for (var a = i; a < i + 4; a++) out.push(raw[a])
                out.push({ kind: "collapse", key: key,
                           text: qsTr("⋯  %1 unchanged lines  ·  tap to show")
                                 .arg(j - i - 8) })
                for (var b = j - 4; b < j; b++) out.push(raw[b])
            } else {
                for (; i < j; i++) out.push(raw[i])
            }
            i = j
        }
        return out
    }

    /// Tap-to-show state of the collapsed unchanged runs, keyed per card
    /// and run (same replace-object pattern as `expanded`).
    property var openRuns: ({})

    function toggleRun(key) {
        var next = {}
        var e = page.openRuns
        for (var k in e) next[k] = e[k]
        next[key] = !e[key]
        page.openRuns = next
    }

    function lineColor(k) {
        if (k === "add") return "#66bb6a"
        if (k === "del") return Theme.errorColor
        if (k === "hunk") return Theme.highlightColor
        return Theme.secondaryColor
    }

    /// Card delegates read `cardDiffs`: the raw diffs enriched with the
    /// expand key (`index`) and pre-split patch lines. A fresh array is
    /// computed per feed update (plain JS array Repeater — fine here, the
    /// list is static per poll and small).
    function decoratedDiffs() {
        var src = page.diffs || []
        var out = []
        for (var i = 0; i < src.length; i++) {
            var d = src[i]
            out.push({ index: i,
                       file: d.file || "",
                       status: d.status || "",
                       additions: d.additions || 0,
                       deletions: d.deletions || 0,
                       lines: page.patchLines(d.patch || "", i) })
        }
        return out
    }

    // ---- polling ----------------------------------------------------------------
    // 500 ms: the worker's fetch result lands through the version counter;
    // `OnCompleted` asks for the first fetch.

    Timer {
        interval: 500
        running: page.status === PageStatus.Active
        repeat: true
        onTriggered: {
            try {
                var s = JSON.parse(bridge.status_json())
                if (s.diffVersion !== page.diffVersion) {
                    page.diffVersion = s.diffVersion
                    var d = JSON.parse(bridge.diff_json())
                    if (d.session === page.sessionId) {
                        page.loaded = true
                        page.loadTimedOut = false
                        if (d.data && d.data.error !== undefined) {
                            page.diffError = d.data.error
                            page.diffs = []
                        } else if (d.data) {
                            page.diffError = ""
                            page.diffs = d.data
                        }
                    }
                }
            } catch (e) {
                // bridge not ready yet
            }
        }
    }

    Component.onCompleted: {
        if (page.sessionId.length > 0) bridge.fetch_session_diff(page.sessionId)
    }

    // The worker answers a fetch only while connected; if nothing came back
    // within 15 s, say so instead of spinning "loading" forever.
    Timer {
        interval: 15000
        running: page.status === PageStatus.Active && !page.loaded
        onTriggered: page.loadTimedOut = true
    }

    // ---- UI ---------------------------------------------------------------------

    SilicaFlickable {
        anchors.fill: parent
        contentHeight: diffsCol.height + Theme.paddingLarge

        PullDownMenu {
            MenuItem {
                text: qsTr("Refresh")
                onClicked: bridge.fetch_session_diff(page.sessionId)
            }
        }

        Column {
            id: diffsCol
            width: parent.width
            spacing: Theme.paddingSmall

            NotchGap {}

            PageHeader {
                title: qsTr("Changes")
                description: {
                    if (page.diffError.length > 0) return page.diffError
                    if (!page.loaded)
                        return page.loadTimedOut ? qsTr("could not load changes")
                                                 : qsTr("loading changes…")
                    if (page.diffs.length === 0) return qsTr("no file changes")
                    return qsTr("%1 files  ·  +%2 −%3")
                           .arg(page.diffs.length).arg(page.totalAdditions())
                           .arg(page.totalDeletions())
                }
            }

            // First-load state: the diff is still on its way.
            Row {
                visible: !page.loaded && page.diffError.length === 0
                x: Theme.horizontalPageMargin
                width: parent.width - 2 * Theme.horizontalPageMargin
                spacing: Theme.paddingMedium
                opacity: page.dimOpacity

                BusyIndicator {
                    running: visible
                    size: BusyIndicatorSize.Small
                    anchors.verticalCenter: parent.verticalCenter
                }

                Label {
                    anchors.verticalCenter: parent.verticalCenter
                    text: page.loadTimedOut
                          ? qsTr("Loading the changes failed — pull down to retry.")
                          : qsTr("Loading changes…")
                    wrapMode: Text.Wrap
                    color: Theme.secondaryColor
                    font.pixelSize: Theme.fontSizeSmall
                }
            }

            Label {
                visible: page.loaded && page.diffs.length === 0 && page.diffError.length === 0
                x: Theme.horizontalPageMargin
                width: parent.width - 2 * Theme.horizontalPageMargin
                text: qsTr("This session has not changed any files yet.")
                wrapMode: Text.Wrap
                color: Theme.secondaryColor
                font.pixelSize: Theme.fontSizeSmall
            }

            Repeater {
                model: page.decoratedDiffs()
                delegate: Column {
                    id: card
                    width: parent.width
                    spacing: 0
                    // Capture the card entry: nested children (and the nested
                    // lines Repeater) read it through this property instead of
                    // the shadowed `modelData` (Qt 5.6 pattern).
                    property var entry: modelData

                    // File header card: path · status · +N −M; tap to expand.
                    BackgroundItem {
                        width: parent.width
                        height: fh.height + 2 * Theme.paddingSmall
                        highlighted: page.isExpanded(card.entry.index)

                        Column {
                            id: fh
                            x: Theme.horizontalPageMargin
                            width: parent.width - 2 * Theme.horizontalPageMargin
                            y: Theme.paddingSmall
                            spacing: Theme.paddingSmall / 2

                            Label {
                                width: parent.width
                                text: card.entry.file || ""
                                elide: Text.ElideMiddle
                                color: page.isExpanded(card.entry.index)
                                       ? Theme.secondaryHighlightColor
                                       : Theme.primaryColor
                                font.pixelSize: Theme.fontSizeSmall
                                font.bold: true
                            }

                            Row {
                                spacing: Theme.paddingSmall

                                Label {
                                    text: card.entry.status || ""
                                    color: page.statusColor(card.entry.status)
                                    font.pixelSize: Theme.fontSizeExtraSmall
                                }

                                Label {
                                    text: "+" + (card.entry.additions || 0)
                                          + "  −" + (card.entry.deletions || 0)
                                    color: Theme.secondaryColor
                                    font.pixelSize: Theme.fontSizeExtraSmall
                                }
                            }
                        }

                        onClicked: page.toggleExpanded(card.entry.index)
                    }

                    // Patch: unified diff as colored monospace lines — the
                    // per-line text is pre-split by `decoratedDiffs()`.
                    Item {
                        width: parent.width
                        height: visible ? patchCol.height + Theme.paddingSmall : 0
                        visible: page.isExpanded(card.entry.index)

                        SilicaFlickable {
                            id: patchFlick
                            anchors.fill: parent
                            clip: true
                            contentWidth: patchCol.width
                            contentHeight: patchCol.height

                            Column {
                                id: patchCol
                                x: Theme.horizontalPageMargin

                                Repeater {
                                    model: card.entry.lines || []
                                    delegate: Label {
                                        property var patchLine: modelData
                                        readonly property bool isCollapse:
                                            patchLine.kind === "collapse"
                                        text: patchLine.text || ""
                                        textFormat: Text.PlainText
                                        wrapMode: Text.NoWrap
                                        color: isCollapse ? Theme.highlightColor
                                                          : page.lineColor(patchLine.kind)
                                        opacity: isCollapse ? page.dimOpacity : 1.0
                                        font.pixelSize: Theme.fontSizeExtraSmall
                                        font.family: "DejaVu Sans Mono"

                                        // Collapsed unchanged runs expand on tap.
                                        MouseArea {
                                            anchors.fill: parent
                                            enabled: parent.isCollapse
                                            onClicked: page.toggleRun(parent.patchLine.key)
                                        }
                                    }
                                }
                            }
                        }

                        HorizontalScrollDecorator { flickable: patchFlick }
                    }
                }
            }
        }
    }
}
