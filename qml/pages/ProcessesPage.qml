import QtQuick 2.6
import Sailfish.Silica 1.0
import "../utils"

// ---- processes view ---------------------------------------------------------
//
// Running background processes of the session: shells (`Job.Shell`: command,
// cwd) and subagents (`Job.Subagent`: agent, description, child session).
// The list is the worker's `feed.jobs` (server `GET …/experimental/job`,
// running-only), polled through the same bridge as the chat page — the
// floating button on ChatPage opens this view.

Page {
    id: page

    property string sessionId: ""
    // Feed snapshot — only `jobs` matters here; version-gated like ChatPage.
    property var feed: ({ jobs: [] })
    property int feedVersion: -1
    // Ticked by the poll timer so elapsed times stay live.
    property int nowMs: Date.now()

    function jobs() { return page.feed.jobs || [] }

    function fmtDur(ms) {
        if (ms < 0) ms = 0
        var s = Math.floor(ms / 1000)
        if (s < 60) return s + "s"
        var m = Math.floor(s / 60)
        if (m < 60) return m + "m " + (s % 60) + "s"
        var h = Math.floor(m / 60)
        return h + "h " + (m % 60) + "m"
    }

    function startedAgo(job) {
        var started = (job.time && job.time.started) || 0
        if (started <= 0) return ""
        return page.fmtDur(page.nowMs - started)
    }

    // ---- shell output viewer ---------------------------------------------------

    property string outputId: ""
    property string outputText: ""
    property int outputVersion: -1

    function showOutput(shellId) {
        if (!shellId || shellId.length === 0) return
        page.outputId = shellId
        page.outputText = ""
        page.outputVersion = -1
        bridge.request_shell_output(shellId)
        outputDialog.open()
    }

    // One pull per second: elapsed times tick, the job list follows the
    // worker's refetch (events + 5s safety net), and the output viewer
    // picks up its fetch as soon as it lands.
    Timer {
        interval: 1000
        running: page.status === PageStatus.Active
        repeat: true
        onTriggered: {
            page.nowMs = Date.now()
            try {
                var s = JSON.parse(bridge.status_json())
                // The feed is the worker's CURRENT session; only consume it
                // while it belongs to this page's session (otherwise a
                // session switch would briefly show the other session's
                // jobs here).
                if (s.feedVersion !== page.feedVersion && s.current === page.sessionId) {
                    page.feedVersion = s.feedVersion
                    page.feed = JSON.parse(bridge.feed_json())
                }
                if (s.shellOutputVersion !== undefined
                    && s.shellOutputVersion !== page.outputVersion) {
                    page.outputVersion = s.shellOutputVersion
                    var o = JSON.parse(bridge.shell_output_json())
                    if (o.id === page.outputId) {
                        page.outputText = o.text || ""
                    }
                }
            } catch (e) {
                // bridge not ready yet
            }
        }
    }

    SilicaListView {
        id: listView
        anchors.fill: parent
        clip: true
        // The pending jobs, straight from the feed snapshot. A fresh array
        // per evaluation is fine — the list is tiny and rebuilt only when
        // the feed version changed.
        model: page.jobs()

        header: Column {
            width: listView.width

            NotchGap {}

            PageHeader {
                title: qsTr("Processes")
                description: page.jobs().length === 0 ? qsTr("nothing running")
                                                      : qsTr("%n running", "", page.jobs().length)
            }
        }

        delegate: Item {
            width: ListView.view.width
            height: row.height + 2 * Theme.paddingMedium

            property var job: modelData

            // Shells open their accumulated output; subagents open the
            // child session's chat (watch the subagent work live). Other
            // kinds have nowhere to go yet.
            MouseArea {
                anchors.fill: parent
                enabled: ((job.kind === "shell" && (job.shellID || "").length > 0)
                          || (job.kind === "subagent"
                              && (job.childSessionID || "").length > 0))
                onClicked: {
                    if (job.kind === "shell") {
                        page.showOutput(job.shellID)
                    } else if (job.kind === "subagent") {
                        pageStack.push(Qt.resolvedUrl("ChatPage.qml"),
                                       { sessionId: job.childSessionID })
                    }
                }
            }

            Column {
                id: row
                width: parent.width - 2 * Theme.horizontalPageMargin
                x: Theme.horizontalPageMargin
                y: Theme.paddingMedium
                spacing: Theme.paddingSmall

                // Spinner for running jobs replaces the dot (same pattern
                // as the chat's tool rows; Item, not Row — vertical center).
                Item {
                    width: parent.width
                    height: Math.max(jobSlot.height, kindLabel.implicitHeight)

                    Item {
                        id: jobSlot
                        width: 22
                        height: 22
                        anchors.verticalCenter: parent.verticalCenter

                        BusyIndicator {
                            id: jobBusy
                            anchors.centerIn: parent
                            scale: 0.6
                            visible: running
                            running: (job.status || "running") === "running"
                            size: BusyIndicatorSize.ExtraSmall
                        }

                        Label {
                            anchors.centerIn: parent
                            visible: !jobBusy.running
                            text: "●"
                            color: {
                                switch (job.status) {
                                case "completed": return "#66bb6a"
                                case "error": return Theme.errorColor
                                default: return Theme.secondaryColor
                                }
                            }
                            font.pixelSize: Theme.fontSizeExtraSmall
                        }
                    }

                    Label {
                        id: kindLabel
                        x: jobSlot.width + Theme.paddingSmall
                        width: parent.width - x
                        anchors.verticalCenter: parent.verticalCenter
                        text: {
                            var kind = (job.kind || "job").toUpperCase()
                            var ago = page.startedAgo(job)
                            return kind + (ago.length > 0 ? "  ·  " + ago : "")
                        }
                        elide: Text.ElideRight
                        color: Theme.secondaryHighlightColor
                        font.pixelSize: Theme.fontSizeExtraSmall
                        font.bold: true
                    }
                }

                // Shell: the command. Subagent: its description. Others: title.
                Label {
                    width: parent.width
                    visible: text.length > 0
                    text: {
                        if (job.kind === "shell") return job.command || ""
                        if (job.kind === "subagent") return job.description || job.title || ""
                        return job.title || ""
                    }
                    wrapMode: Text.Wrap
                    color: Theme.primaryColor
                    font.pixelSize: Theme.fontSizeSmall
                }

                // Subagent: the agent handling it. Shell: the working dir.
                Label {
                    width: parent.width
                    visible: text.length > 0
                    text: {
                        if (job.kind === "subagent") {
                            return (job.agent || "").length > 0 ? qsTr("agent: %1").arg(job.agent) : ""
                        }
                        if (job.kind === "shell") {
                            return (job.cwd || "").length > 0 ? qsTr("in %1").arg(job.cwd) : ""
                        }
                        return ""
                    }
                    elide: Text.ElideMiddle
                    color: Theme.secondaryColor
                    font.pixelSize: Theme.fontSizeExtraSmall
                }
            }
        }

        VerticalScrollDecorator {}

        Label {
            anchors.centerIn: parent
            visible: page.jobs().length === 0
            width: parent.width - 2 * Theme.horizontalPageMargin
            horizontalAlignment: Text.AlignHCenter
            wrapMode: Text.Wrap
            text: qsTr("No shells or subagents are running right now.")
            color: Theme.secondaryColor
            font.pixelSize: Theme.fontSizeMedium
        }
    }

    // Shell output — scrollable, monospace-ish small text. The SilicaFlickable
    // + contentHeight pattern is the proven jolla-settings dialog idiom.
    Dialog {
        id: outputDialog

        DialogHeader {
            title: qsTr("Shell output")
            acceptText: qsTr("Close")
        }

        SilicaFlickable {
            anchors.fill: parent
            clip: true
            contentHeight: outputColumn.height

            Column {
                id: outputColumn
                width: parent.width
                spacing: Theme.paddingSmall

                Item { width: 1; height: Theme.paddingMedium }

                Label {
                    width: parent.width - 2 * Theme.horizontalPageMargin
                    x: Theme.horizontalPageMargin
                    textFormat: Text.PlainText
                    wrapMode: Text.Wrap
                    color: Theme.primaryColor
                    font.pixelSize: Theme.fontSizeExtraSmall
                    text: page.outputText.length > 0 ? page.outputText : qsTr("loading…")
                }

                Item { width: 1; height: Theme.paddingMedium }
            }

            VerticalScrollDecorator {}
        }
    }
}