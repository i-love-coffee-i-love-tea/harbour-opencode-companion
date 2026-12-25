import QtQuick 2.6
import Sailfish.Silica 1.0
import "../utils"

Page {
    id: page

    property var sessions: []
    property int sessionsVersion: -1
    property string detail: ""
    /// Raw session-list JSON last applied to `sessions` — the poll only
    /// reassigns the model when the content actually changed, so a no-op
    /// refresh (same list, bumped version) does not rebuild every delegate.
    property string lastSessionsJson: ""
    /// Search: case-insensitive substring over title / directory / model.
    /// Empty = show everything. Toggled from the pull-down menu.
    property string searchTerm: ""
    property bool searchVisible: false

    /// The sessions matching `searchTerm` (title, directory or model).
    /// Empty term = the full list. Re-evaluated by the ListView model
    /// binding whenever `sessions` or `searchTerm` changes.
    function filteredSessions() {
        var term = page.searchTerm.trim().toLowerCase()
        if (term.length === 0) return page.sessions
        var out = []
        for (var i = 0; i < page.sessions.length; i++) {
            var s = page.sessions[i]
            var hay = ((s.title || "") + " " + (s.directory || "") + " "
                       + (s.model || "")).toLowerCase()
            if (hay.indexOf(term) >= 0) out.push(s)
        }
        return out
    }
    /// Single dim level for secondary content on this page (audit: no
    /// scattered opacity magic numbers).
    readonly property real dimOpacity: 0.7

    // ---- "agent working" spinner -------------------------------------------
    // Same braille frames and 80 ms interval as the opencode CLI
    // (spinner.tsx SPINNER_FRAMES). One shared frame keeps all busy rows in
    // sync and only animates while at least one session is busy.
    property var spinnerFrames: ["⠋", "⠙", "⠹", "⠸", "⠼", "⠴", "⠦", "⠧", "⠇", "⠏"]
    property int spinnerFrameIndex: 0
    property string spinnerFrame: spinnerFrames[0]
    property bool anyAgentBusy: {
        for (var i = 0; i < page.sessions.length; i++) {
            if (page.sessions[i].busy) return true
        }
        return false
    }

    Timer {
        interval: 80
        repeat: true
        running: page.anyAgentBusy
        onTriggered: {
            page.spinnerFrameIndex = (page.spinnerFrameIndex + 1) % page.spinnerFrames.length
            page.spinnerFrame = page.spinnerFrames[page.spinnerFrameIndex]
        }
    }

    // ---- dialogs (rename / new session) ------------------------------------
    // Silica Dialog open/close are methods; the dialog-shown flags keep the
    // poll timer alive while a dialog sits on the page stack (same pattern
    // as ChatPage).

    property string renameTargetId: ""
    property string renameTargetTitle: ""
    property bool renameDlgShown: false

    // New session: the project list comes from the worker
    // (`bridge.list_projects()`); each entry is `{id, canonical, name}`.
    property var projects: []
    property string newSessionDir: ""
    property bool newDlgShown: false
    /// Set when "Create" was tapped: the worker creates the session and
    /// bumps `status.openVersion` when it opens it; we then open the chat on
    /// `status.current`.
    property bool waitingForNew: false
    property int lastOpenVersion: -1

    function openNewSession() {
        bridge.list_projects()
        page.newSessionDir = ""
        page.newDlgShown = true
        newSessionDialog.open()
    }

    /// Create the session in the picked project's canonical directory; the
    /// worker sets `status.current` to the new id when it opens it.
    function createSession() {
        if (page.newSessionDir.length === 0) return
        var dir = page.newSessionDir
        page.newDlgShown = false
        page.waitingForNew = true
        newSessionDialog.close()
        bridge.new_session(dir)
    }

    function projectName(path) {
        if (!path) return ""
        var parts = path.split("/")
        for (var i = parts.length - 1; i >= 0; i--) {
            if (parts[i].length > 0)
                return parts[i]
        }
        return path
    }

    function shortProjectPath(path) {
        if (!path) return ""
        var raw = path.split("/")
        var parts = []
        for (var i = 0; i < raw.length; i++) {
            if (raw[i].length > 0)
                parts.push(raw[i])
        }
        if (parts.length <= 3)
            return path
        return "…/" + parts.slice(-3).join("/")
    }

    function openRename(id, title) {
        page.renameTargetId = id
        page.renameTargetTitle = title || ""
        page.renameDlgShown = true
        renameDialog.open()
    }

    function submitRename(text) {
        var t = (text || "").trim()
        if (t.length === 0) return
        page.renameDlgShown = false
        renameDialog.close()
        bridge.rename_session(page.renameTargetId, t)
        page.sessionsVersion = -1 // refetch the list on the next poll
    }

    // ms-since-epoch → "hh:mm" today, "dd.MM." otherwise.
    function fmtTime(ms) {
        if (!ms) return ""
        var d = new Date(ms)
        var now = new Date()
        if (d.toDateString() === now.toDateString()) {
            return Qt.formatTime(d, "HH:mm")
        }
        return Qt.formatDate(d, "dd.MM.")
    }

    SilicaListView {
        id: listView
        anchors.fill: parent
        clip: true

        header: Column {
            width: listView.width

            NotchGap {}

            PageHeader {
                title: qsTr("Sessions")
                description: page.detail
            }

            // Search field (toggled from the pull-down menu). Filters the
            // list by title / directory / model as you type.
            Row {
                width: parent.width
                visible: page.searchVisible
                spacing: 0

                TextField {
                    id: searchField
                    width: parent.width - clearButton.width
                    placeholderText: qsTr("Search sessions")
                    text: page.searchTerm
                    onTextChanged: page.searchTerm = text
                    EnterKey.onClicked: listView.focus = true
                }

                Item {
                    id: clearButton
                    width: Theme.itemSizeSmall
                    height: Theme.itemSizeSmall

                    Label {
                        anchors.centerIn: parent
                        width: parent.width
                        horizontalAlignment: Text.AlignHCenter
                        text: "✕"
                        color: Theme.secondaryColor
                        font.pixelSize: Theme.fontSizeSmall

                        MouseArea {
                            anchors.fill: parent
                            onClicked: {
                                page.searchTerm = ""
                                searchField.text = ""
                            }
                        }
                    }
                }
            }
        }

        PullDownMenu {
            MenuItem {
                text: qsTr("New session")
                onClicked: page.openNewSession()
            }
            MenuItem {
                // Silica's MenuItem is a Label and has no checkable/checked
                // properties in this Qt 5.6 build — assigning them made the
                // page fail to load. Signal the toggle state with a check
                // prefix instead.
                text: (page.searchVisible ? "✓ " : "") + qsTr("Search")
                onClicked: {
                    page.searchVisible = !page.searchVisible
                    if (!page.searchVisible) {
                        page.searchTerm = ""
                        searchField.text = ""
                    }
                }
            }
            MenuItem {
                text: qsTr("Saved permissions")
                enabled: page.sessions.length > 0
                onClicked: pageStack.push(Qt.resolvedUrl("PermissionsPage.qml"),
                                          { sessionId: page.sessions[0].id })
            }
            MenuItem {
                text: qsTr("Refresh")
                onClicked: bridge.refresh_sessions()
            }
            MenuItem {
                text: qsTr("Statistics")
                onClicked: pageStack.push(Qt.resolvedUrl("StatsPage.qml"))
            }
            MenuItem {
                text: qsTr("Automations")
                onClicked: pageStack.push(Qt.resolvedUrl("AutomationsPage.qml"))
            }
            MenuItem {
                text: qsTr("Disconnect")
                onClicked: {
                    bridge.disconnect_server()
                    pageStack.replace(Qt.resolvedUrl("ConnectionPage.qml"))
                }
            }
        }

        // JS array of session objects; the delegate reads `modelData`.
        model: page.filteredSessions()

        delegate: ListItem {
            id: item
            width: ListView.view.width
            contentHeight: contents.height + 2 * Theme.paddingMedium

            // Long-press rename / delete. A ListItem feeds the menu to
            // Silica's ViewItem, which opens it on press-and-hold and
            // EXPANDS the row around it (implicitHeight = menu + content).
            // (The earlier custom BackgroundItem kept a fixed row height,
            // so the menu grew beyond the row and painted over the
            // neighbouring rows' content.)
            menu: ContextMenu {
                MenuItem {
                    text: qsTr("Rename")
                    onClicked: page.openRename(modelData.id, modelData.title)
                }
                MenuItem {
                    text: qsTr("Delete")
                    onClicked: {
                        var sid = modelData.id
                        item.remorseAction(qsTr("Delete"), function () {
                            bridge.delete_session(sid)
                            page.sessionsVersion = -1
                        })
                    }
                }
            }

            Column {
                id: contents
                // Direct child of the row: keeps our own margins instead of
                // the ColumnController slot, and hides while the context
                // menu is expanded (ViewItem dims the delegate itself).
                parent: item
                visible: !item.menuOpen
                x: Theme.horizontalPageMargin
                y: Theme.paddingMedium
                width: item.width - 2 * Theme.horizontalPageMargin
                spacing: Theme.paddingSmall

                Row {
                    width: parent.width
                    spacing: Theme.paddingSmall

                    Label {
                        id: titleLabel
                        width: parent.width - timeLabel.width - parent.spacing
                        text: modelData.title
                        elide: Text.ElideRight
                        color: item.highlighted ? Theme.secondaryHighlightColor
                                                : Theme.primaryColor
                    }

                    Label {
                        id: timeLabel
                        width: Theme.itemSizeMedium
                        horizontalAlignment: Text.AlignRight
                        text: page.fmtTime(modelData.updated)
                        color: Theme.secondaryColor
                        font.pixelSize: Theme.fontSizeExtraSmall
                    }
                }

                Label {
                    width: parent.width
                    text: (modelData.busy ? page.spinnerFrame + " " + qsTr("agent working") + "   " : "") + (modelData.directory || "")
                    elide: Text.ElideMiddle
                    color: modelData.busy ? Theme.highlightColor : Theme.secondaryColor
                    font.pixelSize: Theme.fontSizeExtraSmall
                    visible: text.length > 0
                }

                Label {
                    width: parent.width
                    text: modelData.model || ""
                    elide: Text.ElideRight
                    color: Theme.secondaryHighlightColor
                    font.pixelSize: Theme.fontSizeExtraSmall
                    visible: text.length > 0
                }
            }

            onClicked: pageStack.push(Qt.resolvedUrl("ChatPage.qml"), { sessionId: modelData.id })
        }

        VerticalScrollDecorator {}

        footer: Label {
            width: listView.width
            height: visible ? implicitHeight : 0
            visible: page.filteredSessions().length === 0
            horizontalAlignment: Text.AlignHCenter
            text: page.searchTerm.trim().length > 0
                    ? qsTr("No sessions match “%1”.").arg(page.searchTerm.trim())
                    : qsTr("No sessions yet. Start one from the computer, or open a\nchat and send a message.")
            color: Theme.secondaryColor
            font.pixelSize: Theme.fontSizeSmall
            wrapMode: Text.Wrap
        }
    }

    // ---- rename dialog --------------------------------------------------------

    Dialog {
        id: renameDialog

        onDone: page.renameDlgShown = false

        onOpened: renameField.text = page.renameTargetTitle

        Column {
            width: parent.width

            DialogHeader {
                title: qsTr("Rename session")
                acceptText: qsTr("Rename")
                cancelText: qsTr("Cancel")
            }

            TextField {
                id: renameField
                width: parent.width - 2 * Theme.horizontalPageMargin
                x: Theme.horizontalPageMargin
                label: qsTr("Title")
                placeholderText: qsTr("Session title")
                EnterKey.onClicked: page.submitRename(text)
            }
        }

        onAccepted: page.submitRename(renameField.text)
    }

    // ---- new-session dialog: pick a project directory -------------------------

    Dialog {
        id: newSessionDialog

        // The project list can grow past one screen: a Flickable over nearly
        // the full screen height scrolls it (SFOS 5.1 Dialogs do not scroll
        // their content by themselves).
        onDone: page.newDlgShown = false

        Flickable {
            width: parent.width
            height: Math.min(newSessionCol.height,
                             Screen.height - Theme.itemSizeLarge)
            contentHeight: newSessionCol.height
            clip: true
            flickableDirection: Flickable.VerticalFlick

            Column {
                id: newSessionCol
                width: parent.width

                DialogHeader {
                    title: qsTr("New session")
                    acceptText: qsTr("Create")
                    cancelText: qsTr("Cancel")
                }

                // Project list from the server: one row per project (canonical
                // directory); tapping picks it.
                Repeater {
                    model: page.projects
                    delegate: BackgroundItem {
                        width: parent.width
                        height: projCol.height + 2 * Theme.paddingSmall
                        highlighted: page.newSessionDir === modelData.canonical

                        Column {
                            id: projCol
                            x: Theme.horizontalPageMargin
                            width: parent.width - 2 * Theme.horizontalPageMargin
                            y: Theme.paddingSmall
                            spacing: Theme.paddingSmall / 2

                            Label {
                                width: parent.width
                                text: modelData.name || page.projectName(modelData.canonical)
                                      || modelData.canonical || ""
                                elide: Text.ElideRight
                                color: page.newSessionDir === modelData.canonical
                                       ? Theme.highlightColor : Theme.primaryColor
                                font.pixelSize: Theme.fontSizeSmall
                            }

                            Label {
                                width: parent.width
                                visible: text.length > 0
                                text: page.shortProjectPath(modelData.canonical)
                                elide: Text.ElideMiddle
                                color: Theme.secondaryColor
                                font.pixelSize: Theme.fontSizeExtraSmall
                                opacity: page.dimOpacity
                            }
                        }

                        onClicked: page.newSessionDir = modelData.canonical
                    }
                }

                Label {
                    visible: page.projects.length === 0
                    x: Theme.horizontalPageMargin
                    width: parent.width - 2 * Theme.horizontalPageMargin
                    text: qsTr("No projects known to the server.")
                    color: Theme.secondaryColor
                    font.pixelSize: Theme.fontSizeSmall
                }
            }
        }

        onAccepted: page.createSession()
    }

    // Poll the bridge; refetch the list when its version changed.
    Timer {
        interval: 500
        running: page.status === PageStatus.Active
                 || page.renameDlgShown || page.newDlgShown
        repeat: true
        onTriggered: {
            try {
                var s = JSON.parse(bridge.status_json())
                page.detail = s.detail || ""
                if (s.sessionsVersion !== page.sessionsVersion) {
                    page.sessionsVersion = s.sessionsVersion
                    var raw = bridge.sessions_json()
                    // Only rebuild the list when the content actually
                    // changed — a no-op refresh (same list, bumped version)
                    // must not destroy and recreate every delegate.
                    if (raw !== page.lastSessionsJson) {
                        page.lastSessionsJson = raw
                        page.sessions = JSON.parse(raw)
                    }
                }
                if (page.newDlgShown) {
                    page.projects = JSON.parse(bridge.projects_json())
                }
                // The worker signals a freshly-opened session by bumping
                // openVersion: a new-session create navigates to the chat.
                var ov = s.openVersion === undefined ? -1 : s.openVersion
                var opened = ov !== page.lastOpenVersion
                if (page.lastOpenVersion !== -1 && opened && page.waitingForNew
                    && (s.current || "").length > 0) {
                    page.waitingForNew = false
                    pageStack.push(Qt.resolvedUrl("ChatPage.qml"), { sessionId: s.current })
                }
                page.lastOpenVersion = ov
            } catch (e) {
                // bridge not ready yet
            }
        }
    }

    Component.onCompleted: bridge.refresh_sessions()
}
