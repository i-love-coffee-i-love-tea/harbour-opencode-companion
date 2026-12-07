import QtQuick 2.6
import Sailfish.Silica 1.0

Page {
    id: page

    property var sessions: []
    property int sessionsVersion: -1
    property string detail: ""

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

        header: PageHeader {
            title: "Sessions"
            description: page.detail
        }

        PullDownMenu {
            MenuItem {
                text: "Refresh"
                onClicked: bridge.refresh_sessions()
            }
            MenuItem {
                text: "Disconnect"
                onClicked: {
                    bridge.disconnect_server()
                    pageStack.replace(Qt.resolvedUrl("ConnectionPage.qml"))
                }
            }
        }

        // JS array of session objects; the delegate reads `modelData`.
        model: page.sessions

        delegate: BackgroundItem {
            id: item
            width: ListView.view.width
            height: contents.height + 2 * Theme.paddingMedium

            Column {
                id: contents
                width: parent.width - 2 * Theme.horizontalPageMargin
                x: Theme.horizontalPageMargin
                y: Theme.paddingMedium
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
                    text: (modelData.busy ? "● working   " : "") + (modelData.directory || "")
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
            visible: page.sessions.length === 0
            horizontalAlignment: Text.AlignHCenter
            text: "No sessions yet. Start one from the computer, or open a\nchat and send a message."
            color: Theme.secondaryColor
            font.pixelSize: Theme.fontSizeSmall
            wrapMode: Text.Wrap
        }
    }

    // Poll the bridge; refetch the list when its version changed.
    Timer {
        interval: 500
        running: page.status === PageStatus.Active
        repeat: true
        onTriggered: {
            try {
                var s = JSON.parse(bridge.status_json())
                page.detail = s.detail || ""
                if (s.sessionsVersion !== page.sessionsVersion) {
                    page.sessionsVersion = s.sessionsVersion
                    page.sessions = JSON.parse(bridge.sessions_json())
                }
            } catch (e) {
                // bridge not ready yet
            }
        }
    }

    Component.onCompleted: bridge.refresh_sessions()
}