import QtQuick 2.6
import Sailfish.Silica 1.0
import "../utils"

// ---- automation jobs ------------------------------------------------------------
//
// All scheduled jobs of the server (cron/every/at/event automations):
// `GET /api/experimental/automation` → `{data: [Automation]}` with
// `{id, name, directory, trigger, action, status, tz, nextDueAt, runCount,
// lastRunAt, lastOutcome, lastOutput}`. Polled through the same bridge as
// the other pages: the worker fetches on `bridge.fetch_automations()` and
// mirrors the result via `status_json().automationsVersion` +
// `bridge.automations_json()`.
//
// Read-only view: active jobs first (next run first), then paused, then
// finished. Each card is name · status · trigger · run counts; tapping it
// expands the action (prompt text or shell command), the project directory
// and the last output.

Page {
    id: page

    property var autos: []
    property string errorText: ""
    property int autosVersion: -1
    /// The first fetch result has arrived — until then "no automations"
    /// would be misleading: the list is still loading.
    property bool loaded: false
    /// The fetch never answered (e.g. disconnected): stop showing "loading".
    property bool loadTimedOut: false
    /// Expanded cards, keyed by automation id.
    property var expanded: ({})
    /// Single dim level for secondary content on this page (audit: no
    /// scattered opacity magic numbers).
    readonly property real dimOpacity: 0.7

    function isExpanded(id) { return page.expanded[id] === true }

    function toggleExpanded(id) {
        var next = {}
        var e = page.expanded
        for (var k in e) next[k] = e[k]
        next[id] = !next[id]
        page.expanded = next
    }

    function statusColor(s) {
        if (s === "active") return "#66bb6a"
        if (s === "paused") return "#ffb300"
        return Theme.secondaryColor
    }

    function outcomeColor(s) {
        if (s === "failed" || s === "late") return Theme.errorColor
        return Theme.secondaryColor
    }

    function pad2(n) { return ("0" + n).slice(-2) }

    function shortDate(ms) {
        if (!ms) return ""
        var d = new Date(ms)
        return pad2(d.getDate()) + "." + pad2(d.getMonth() + 1) + " "
               + pad2(d.getHours()) + ":" + pad2(d.getMinutes())
    }

    /// "5 min ago" / "in 3 h" relative to now.
    function relTime(ms) {
        if (!ms) return ""
        var diff = ms - Date.now()
        var abs = Math.abs(diff)
        var units = [[86400000, "d"], [3600000, "h"], [60000, "min"]]
        for (var i = 0; i < units.length; i++) {
            if (abs >= units[i][0]) {
                var n = Math.round(abs / units[i][0])
                return diff < 0 ? qsTr("%1 %2 ago").arg(n).arg(units[i][1])
                                : qsTr("in %1 %2").arg(n).arg(units[i][1])
            }
        }
        return diff < 0 ? qsTr("just now") : qsTr("any second")
    }

    function triggerText(t) {
        if (!t) return ""
        if (t.type === "at") {
            var ms = typeof t.at === "number" ? t.at : Date.parse(t.at)
            return qsTr("once at %1").arg(shortDate(ms))
        }
        if (t.type === "every")
            return qsTr("every %1").arg(t.every || (t.everyMs || t.ms || 0) / 60000 + " min")
        if (t.type === "cron") return qsTr("cron %1").arg(t.cron || "?")
        if (t.type === "event") return qsTr("on event: %1").arg(t.event || "?")
        return t.type || ""
    }

    function actionText(a) {
        if (!a) return ""
        if (a.type === "prompt") return a.prompt || ""
        if (a.type === "shell") return "$ " + (a.command || "")
        if (a.type === "code") return qsTr("Code Mode script")
        return a.type || ""
    }

    function rank(a) {
        if (a.status === "active") return 0
        if (a.status === "paused") return 1
        return 2
    }

    /// Active jobs first (earliest next run), then paused, then done/most
    /// recently run last. A fresh array per poll — small and static there.
    function sortedAutos() {
        var arr = page.autos.slice(0)
        arr.sort(function (x, y) {
            var d = rank(x) - rank(y)
            if (d !== 0) return d
            if (rank(x) === 0) return (x.nextDueAt || 0) - (y.nextDueAt || 0)
            return (y.lastRunAt || 0) - (x.lastRunAt || 0)
        })
        return arr
    }

    function countActive() {
        var n = 0
        for (var i = 0; i < page.autos.length; i++)
            if (page.autos[i].status === "active") n++
        return n
    }

    function loadAutomations() {
        try {
            var payload = JSON.parse(bridge.automations_json())
            page.loaded = true
            page.loadTimedOut = false
            if (payload.error !== undefined) {
                page.errorText = payload.error
                page.autos = []
            } else {
                page.errorText = ""
                page.autos = payload.data || []
            }
        } catch (e) {
            // bridge not ready yet / malformed payload
        }
    }

    SilicaFlickable {
        anchors.fill: parent
        contentHeight: contentCol.height + Theme.paddingLarge

        PullDownMenu {
            MenuItem {
                text: qsTr("Refresh")
                onClicked: bridge.fetch_automations()
            }
        }

        Column {
            id: contentCol
            width: parent.width
            spacing: Theme.paddingMedium

            NotchGap {}

            PageHeader {
                title: qsTr("Automations")
                description: {
                    if (page.errorText.length > 0) return page.errorText
                    if (!page.loaded)
                        return page.loadTimedOut ? qsTr("could not load") : qsTr("loading…")
                    if (page.autos.length === 0) return qsTr("no automations")
                    return qsTr("%1 jobs  ·  %2 active")
                           .arg(page.autos.length).arg(page.countActive())
                }
            }

            // First-load state: the list is still on its way.
            Row {
                visible: !page.loaded && page.errorText.length === 0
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
                          ? qsTr("Loading failed — pull down to retry.")
                          : qsTr("Loading automations…")
                    wrapMode: Text.Wrap
                    color: Theme.secondaryColor
                    font.pixelSize: Theme.fontSizeSmall
                }
            }

            Label {
                visible: page.loaded && page.autos.length === 0
                         && page.errorText.length === 0
                x: Theme.horizontalPageMargin
                width: parent.width - 2 * Theme.horizontalPageMargin
                text: qsTr("No automations on this server yet. Ask opencode to "
                           + "check back on something later and it shows up here.")
                wrapMode: Text.Wrap
                color: Theme.secondaryColor
                font.pixelSize: Theme.fontSizeSmall
            }

            Repeater {
                model: page.sortedAutos()
                delegate: Column {
                    id: card
                    width: parent.width
                    spacing: 0
                    // Capture the entry: nested children read it through
                    // this property instead of the shadowed `modelData`.
                    property var entry: modelData

                    BackgroundItem {
                        width: parent.width
                        height: headCol.height + 2 * Theme.paddingSmall

                        Column {
                            id: headCol
                            x: Theme.horizontalPageMargin
                            anchors.verticalCenter: parent.verticalCenter
                            width: parent.width - 2 * Theme.horizontalPageMargin
                            spacing: Theme.paddingSmall

                            Row {
                                width: parent.width
                                spacing: Theme.paddingSmall

                                Label {
                                    width: parent.width - statusRow.width - parent.spacing
                                    text: card.entry.name || qsTr("(unnamed)")
                                    font.bold: true
                                    elide: Text.ElideRight
                                }

                                Row {
                                    id: statusRow
                                    spacing: Theme.paddingSmall

                                    Label {
                                        text: card.entry.status || ""
                                        color: page.statusColor(card.entry.status)
                                        font.pixelSize: Theme.fontSizeExtraSmall
                                        font.bold: true
                                    }
                                }
                            }

                            Label {
                                width: parent.width
                                text: {
                                    var t = page.triggerText(card.entry.trigger)
                                    if (card.entry.tz) t += " · " + card.entry.tz
                                    return t
                                }
                                color: Theme.secondaryColor
                                font.pixelSize: Theme.fontSizeExtraSmall
                                elide: Text.ElideRight
                            }

                            Label {
                                width: parent.width
                                text: {
                                    var parts = []
                                    if (card.entry.status === "active" && card.entry.nextDueAt)
                                        parts.push(qsTr("next %1").arg(page.relTime(card.entry.nextDueAt)))
                                    if (card.entry.lastRunAt)
                                        parts.push(qsTr("last %1").arg(page.relTime(card.entry.lastRunAt)))
                                    parts.push(qsTr("%n run", "", card.entry.runCount))
                                    if (card.entry.lastOutcome)
                                        parts.push(card.entry.lastOutcome)
                                    return parts.join("  ·  ")
                                }
                                color: page.outcomeColor(card.entry.lastOutcome)
                                font.pixelSize: Theme.fontSizeExtraSmall
                                wrapMode: Text.Wrap
                            }
                        }

                        onClicked: page.toggleExpanded(card.entry.id)
                    }

                    // Expanded detail: action, directory, last output.
                    Column {
                        visible: page.isExpanded(card.entry.id)
                        width: parent.width
                        spacing: Theme.paddingSmall

                        Label {
                            x: Theme.horizontalPageMargin
                            width: parent.width - 2 * Theme.horizontalPageMargin
                            text: page.actionText(card.entry.action)
                            wrapMode: Text.Wrap
                            font.pixelSize: Theme.fontSizeExtraSmall
                            color: Theme.primaryColor
                        }

                        Label {
                            x: Theme.horizontalPageMargin
                            width: parent.width - 2 * Theme.horizontalPageMargin
                            text: card.entry.directory || ""
                            visible: text.length > 0
                            wrapMode: Text.WrapAnywhere
                            font.pixelSize: Theme.fontSizeExtraSmall
                            font.family: "DejaVu Sans Mono"
                            color: Theme.secondaryColor
                        }

                        Label {
                            x: Theme.horizontalPageMargin
                            width: parent.width - 2 * Theme.horizontalPageMargin
                            text: card.entry.lastOutput
                                  ? qsTr("last output: %1").arg(card.entry.lastOutput) : ""
                            visible: text.length > 0
                            wrapMode: Text.Wrap
                            font.pixelSize: Theme.fontSizeExtraSmall
                            color: Theme.secondaryColor
                        }

                        Item {
                            x: Theme.horizontalPageMargin
                            width: 1
                            height: Theme.paddingSmall
                        }
                    }
                }
            }
        }
    }

    // ---- polling ----------------------------------------------------------------
    // 500 ms: the worker's fetch result lands through the version counter;
    // every fresh visit re-fetches so the "next run" data is current.

    Timer {
        interval: 500
        running: page.status === PageStatus.Active
        repeat: true
        onTriggered: {
            try {
                var s = JSON.parse(bridge.status_json())
                if (s.automationsVersion !== page.autosVersion) {
                    page.autosVersion = s.automationsVersion
                    page.loadAutomations()
                }
            } catch (e) {
                // bridge not ready yet
            }
        }
    }

    // The worker answers a fetch only while connected; if nothing came back
    // within 15 s, say so instead of spinning "loading" forever.
    Timer {
        interval: 15000
        running: page.status === PageStatus.Active && !page.loaded
        onTriggered: page.loadTimedOut = true
    }

    onStatusChanged: {
        if (status === PageStatus.Active) bridge.fetch_automations()
    }

    Component.onCompleted: {
        if (page.status === PageStatus.Active) bridge.fetch_automations()
    }
}
