import QtQuick 2.6
import Sailfish.Silica 1.0

CoverBackground {
    id: cover

    // Poll the bridge so the cover shows live connection state.
    property string connection: "disconnected"
    property string currentTitle: ""

    Timer {
        interval: 1000
        running: true
        repeat: true
        onTriggered: {
            try {
                var s = JSON.parse(bridge.status_json())
                cover.connection = s.connection
                cover.currentTitle = s.currentTitle || ""
            } catch (e) {
                // bridge not ready
            }
        }
    }

    CoverPlaceholder {
        text: "OpenCode Companion"
    }

    Column {
        anchors {
            top: parent.top
            left: parent.left
            right: parent.right
            topMargin: Theme.paddingLarge
        }
        spacing: Theme.paddingSmall

        Label {
            width: parent.width
            horizontalAlignment: Text.AlignHCenter
            text: {
                switch (cover.connection) {
                case "connected": return "connected"
                case "connecting": return "connecting…"
                case "error": return "error"
                default: return "not connected"
                }
            }
            color: cover.connection === "error" ? Theme.highlightColor : Theme.secondaryColor
            font.pixelSize: Theme.fontSizeSmall
        }

        Label {
            width: parent.width
            horizontalAlignment: Text.AlignHCenter
            text: cover.currentTitle
            elide: Text.ElideRight
            visible: text.length > 0
            font.pixelSize: Theme.fontSizeSmall
        }
    }
}