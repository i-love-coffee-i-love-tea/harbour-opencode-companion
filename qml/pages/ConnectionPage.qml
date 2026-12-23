import QtQuick 2.6
import Sailfish.Silica 1.0
import "../utils"

Page {
    id: page

    // Polled from the Rust bridge (the Timer at the bottom of this page).
    property string connection: "disconnected"
    property string detail: ""
    property bool navigated: false

    SilicaFlickable {
        anchors.fill: parent
        contentHeight: column.height + Theme.paddingLarge

        Column {
            id: column
            width: parent.width
            spacing: Theme.paddingMedium

            NotchGap {}

            PageHeader {
                // No title text: the app name is in the header image slot… keep
                // it plain and descriptive instead.
                title: qsTr("opencode connection")
            }

            Label {
                width: parent.width - 2 * Theme.horizontalPageMargin
                x: Theme.horizontalPageMargin
                text: {
                    switch (page.connection) {
                    case "connected":
                        return qsTr("Connected") + (page.detail ? " — " + page.detail : "")
                    case "connecting":
                        return qsTr("Connecting…")
                    case "error":
                        return qsTr("Connection failed") + (page.detail ? ": " + page.detail : "")
                    default:
                        return qsTr("Not connected")
                    }
                }
                color: page.connection === "error" ? Theme.highlightColor : Theme.secondaryColor
                wrapMode: Text.Wrap
                font.pixelSize: Theme.fontSizeSmall
            }

            TextField {
                id: urlField
                width: parent.width - 2 * Theme.horizontalPageMargin
                x: Theme.horizontalPageMargin
                label: qsTr("Server address")
                placeholderText: "http://192.168.0.226:49374"
                inputMethodHints: Qt.ImhUrlCharactersOnly
                EnterKey.onClicked: passField.focus = true
            }

            TextField {
                id: userField
                width: parent.width - 2 * Theme.horizontalPageMargin
                x: Theme.horizontalPageMargin
                label: qsTr("Username")
                text: "opencode"
                EnterKey.onClicked: passField.focus = true
            }

            PasswordField {
                id: passField
                width: parent.width - 2 * Theme.horizontalPageMargin
                x: Theme.horizontalPageMargin
                label: qsTr("Password")
                EnterKey.onClicked: connectBtn.focus = true
            }

            Button {
                id: connectBtn
                anchors.horizontalCenter: parent.horizontalCenter
                text: page.connection === "connected" ? qsTr("Reconnect") : qsTr("Connect")
                enabled: page.connection !== "connecting" && urlField.text.trim().length > 0
                onClicked: {
                    page.navigated = false
                    bridge.connect_server(urlField.text.trim(),
                                          userField.text.trim(),
                                          passField.text)
                }
            }

            Button {
                anchors.horizontalCenter: parent.horizontalCenter
                text: qsTr("Scan QR code")
                enabled: page.connection !== "connecting"
                onClicked: pageStack.push(Qt.resolvedUrl("PairingPage.qml"))
            }

            Label {
                width: parent.width - 2 * Theme.horizontalPageMargin
                x: Theme.horizontalPageMargin
                text: qsTr("The address and password are printed by `opencode serve` on "
                      + "your computer (also in ~/.config/opencode/service.json there). "
                      + "The port may change when the server restarts.")
                color: Theme.secondaryColor
                font.pixelSize: Theme.fontSizeExtraSmall
                wrapMode: Text.Wrap
            }
        }
    }

    // Poll the bridge; on success navigate to the session list (once).
    Timer {
        interval: 300
        running: true
        repeat: true
        onTriggered: {
            try {
                var s = JSON.parse(bridge.status_json())
                page.connection = s.connection
                page.detail = s.detail || ""
                if (s.connection === "connected" && !page.navigated
                        && page.status === PageStatus.Active) {
                    page.navigated = true
                    pageStack.replace(Qt.resolvedUrl("SessionsPage.qml"))
                }
            } catch (e) {
                // bridge not ready yet — keep polling
            }
        }
    }

    // Diagnostic (white-screen saga): proves over SSH that this page actually
    // loaded — QML's own console.log goes to the journal, unreadable for
    // defaultuser. Remove once rendering is confirmed.
    Component.onCompleted: bridge.diag("ConnectionPage completed")
}