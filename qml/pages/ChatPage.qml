import QtQuick 2.6
import Sailfish.Silica 1.0

Page {
    id: page

    property string sessionId: ""
    property string currentTitle: ""
    // Feed snapshot: { messages: [{id, role, model, created, live, parts:[...]}],
    //                  busy, note, unknown_events }
    property var feed: ({ messages: [], busy: false, note: null, unknown_events: 0 })
    property int feedVersion: -1
    // Stick-to-bottom while the agent streams; cleared when the user
    // scrolls up, restored when they scroll back to the end.
    property bool stickToBottom: true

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

    SilicaListView {
        id: listView
        anchors.fill: parent
        clip: true
        boundsBehavior: Flickable.StopAtBounds

        header: Column {
            width: listView.width

            PageHeader {
                title: page.currentTitle.length > 0 ? page.currentTitle : "Chat"
                description: page.feed.busy ? "working…" : ""
            }

            // Server-side error / notice; replaces itself with the next note.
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
            }
        }

        // JS array of message objects; the delegate reads `modelData`.
        model: page.feed.messages

        delegate: Item {
            id: msgItem
            width: ListView.view.width
            height: bubble.height + 2 * Theme.paddingMedium

            property var message: modelData
            property bool isUser: message.role === "user"
            // Width available for content inside a bubble.
            property real textWidth: msgItem.width - 2 * Theme.horizontalPageMargin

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

                    // Metadata line: model · time (assistant messages only).
                    Label {
                        visible: !msgItem.isUser && ((message.model || "").length > 0
                                 || (message.created || 0) > 0)
                        width: parent.width
                        text: (message.model || "")
                              + ((message.model || "").length > 0 && (message.created || 0) > 0
                                 ? "  ·  " : "")
                              + page.fmtTime(message.created || 0)
                        color: Theme.secondaryColor
                        font.pixelSize: Theme.fontSizeExtraSmall
                        elide: Text.ElideRight
                    }

                    // Parts render as plain children of the delegate with
                    // visibility switches -- deliberately NO Loader/Component
                    // indirection, so every binding lexically sees
                    // `modelData` from the delegate scope. (Page-level
                    // Components previously threw "modelData is not defined"
                    // on device; Column skips invisible children in layout.)
                    Repeater {
                        model: message.parts
                        delegate: Column {
                            width: column.width
                            spacing: 2

                            // Text part (also the fallback for unknown kinds).
                            Label {
                                width: parent.width
                                visible: modelData.kind !== "tool"
                                         && modelData.kind !== "reasoning"
                                text: modelData.text || ""
                                textFormat: Text.PlainText
                                wrapMode: Text.Wrap
                                color: Theme.primaryColor
                                font.pixelSize: Theme.fontSizeSmall
                            }

                            // Reasoning part, dimmed.
                            Label {
                                width: parent.width
                                visible: modelData.kind === "reasoning"
                                text: modelData.text || ""
                                textFormat: Text.PlainText
                                wrapMode: Text.Wrap
                                color: Theme.secondaryColor
                                font.pixelSize: Theme.fontSizeExtraSmall
                                opacity: 0.75
                            }

                            // Tool call: status dot + name, input, output.
                            Column {
                                width: parent.width
                                visible: modelData.kind === "tool"
                                spacing: 2

                                Row {
                                    width: parent.width
                                    spacing: Theme.paddingSmall

                                    Label {
                                        id: statusDot
                                        // Colored status dot -- font-safe everywhere.
                                        text: "●"
                                        color: {
                                            switch (modelData.status) {
                                            case "success": return "#66bb6a"
                                            case "failed": return Theme.errorColor
                                            case "running": return Theme.highlightColor
                                            default: return Theme.secondaryColor
                                            }
                                        }
                                        font.pixelSize: Theme.fontSizeExtraSmall
                                    }

                                    Label {
                                        width: parent.width - statusDot.width - parent.spacing
                                        text: modelData.name || ""
                                        elide: Text.ElideRight
                                        color: Theme.secondaryHighlightColor
                                        font.pixelSize: Theme.fontSizeExtraSmall
                                        font.bold: true
                                    }
                                }

                                Label {
                                    width: parent.width
                                    text: modelData.input || ""
                                    elide: Text.ElideMiddle
                                    color: Theme.secondaryColor
                                    font.pixelSize: Theme.fontSizeExtraSmall
                                    visible: text.length > 0
                                }

                                Label {
                                    width: parent.width
                                    text: modelData.output || ""
                                    textFormat: Text.PlainText
                                    wrapMode: Text.Wrap
                                    color: Theme.secondaryColor
                                    font.pixelSize: Theme.fontSizeExtraSmall
                                    opacity: 0.8
                                    visible: text.length > 0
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

    // Scroll-to-end, deferred one frame so the re-assigned model has laid
    // out. (Qt.callLater is not available on this Qt.)
    Timer {
        id: scrollTimer
        interval: 30
        repeat: false
        onTriggered: listView.positionViewAtEnd()
    }

    // Poll the bridge; refetch the feed when its version changed.
    Timer {
        interval: 250
        running: page.status === PageStatus.Active
        repeat: true
        onTriggered: {
            try {
                var s = JSON.parse(bridge.status_json())
                page.currentTitle = s.currentTitle || ""
                if (s.feedVersion !== page.feedVersion) {
                    page.feedVersion = s.feedVersion
                    page.feed = JSON.parse(bridge.feed_json())
                    if (page.stickToBottom) {
                        scrollTimer.restart()
                    }
                }
            } catch (e) {
                // bridge not ready yet
            }
        }
    }
}