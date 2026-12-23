import QtQuick 2.6
import Sailfish.Silica 1.0
import QtMultimedia 5.0
import "../utils"

Page {
    id: page

    property string statusText: qsTr("Starting camera…")
    property bool hasError: false
    property int pairingVersion: -1
    property bool navigated: false
    property bool capturePending: false
    property bool decoding: false
    property string capturePath: ""

    function beginCapture() {
        if (page.capturePending || page.decoding)
            return
        if (camera.cameraState !== Camera.ActiveState)
            return
        page.hasError = false
        page.capturePending = true
        page.capturePath = StandardPaths.temporary + "/opencode-pair.jpg"
        page.statusText = qsTr("Focusing…")
        focusTimer.restart()
        camera.searchAndLock()
    }

    function captureNow() {
        if (!page.capturePending)
            return
        page.capturePending = false
        focusTimer.stop()
        page.statusText = qsTr("Capturing…")
        camera.imageCapture.captureToLocation(page.capturePath)
    }

    Camera {
        id: camera
        captureMode: Camera.CaptureStillImage
        onError: {
            page.hasError = true
            page.statusText = qsTr("Camera error: %1").arg(errorString)
        }
        onLockStatusChanged: {
            if (page.capturePending && camera.lockStatus === Camera.Locked)
                page.captureNow()
        }
        focus {
            focusMode: Camera.FocusAuto
            focusPointMode: Camera.FocusPointAuto
        }
        imageCapture {
            onImageSaved: {
                page.hasError = false
                page.capturePending = false
                page.decoding = true
                focusTimer.stop()
                page.statusText = qsTr("Decoding QR code…")
                // Keep the camera active so an expired or invalid code can be
                // retried without leaving this page.
                bridge.decode_qr(path)
            }
            onCaptureFailed: {
                page.hasError = true
                page.capturePending = false
                page.decoding = false
                focusTimer.stop()
                page.statusText = qsTr("Capture failed: %1").arg(message)
            }
        }
    }

    // Keep the preview behind the controls and let it fill the whole page.
    VideoOutput {
        id: video
        anchors.fill: parent
        source: camera
        fillMode: VideoOutput.PreserveAspectCrop
    }

    Rectangle {
        id: controlsBackground
        anchors.left: parent.left
        anchors.right: parent.right
        anchors.bottom: parent.bottom
        height: parent.height * 0.45
        // Translucent scrim so the controls stay readable over the preview.
        color: Theme.rgba(Theme.highlightDimmerColor, 0.7)
    }

    SilicaFlickable {
        anchors.fill: controlsBackground
        contentHeight: column.height + Theme.paddingLarge

        Column {
            id: column
            width: parent.width
            spacing: Theme.paddingMedium

            NotchGap {}

            PageHeader {
                title: qsTr("Pair with QR code")
            }

            Label {
                width: parent.width - 2 * Theme.horizontalPageMargin
                x: Theme.horizontalPageMargin
                text: page.statusText
                wrapMode: Text.Wrap
                color: page.hasError ? Theme.highlightColor : Theme.secondaryColor
                font.pixelSize: page.hasError ? Theme.fontSizeMedium : Theme.fontSizeSmall
                font.bold: page.hasError
            }

            Button {
                anchors.horizontalCenter: parent.horizontalCenter
                text: qsTr("Capture QR code")
                enabled: !page.navigated && !page.capturePending && !page.decoding
                         && camera.cameraState === Camera.ActiveState
                onClicked: page.beginCapture()
            }

            Label {
                width: parent.width - 2 * Theme.horizontalPageMargin
                x: Theme.horizontalPageMargin
                text: qsTr("Run `opencode pair` on your computer and scan its QR code with this camera. The code is valid for five minutes and can be used once.")
                wrapMode: Text.Wrap
                color: Theme.secondaryColor
                font.pixelSize: Theme.fontSizeExtraSmall
            }
        }
    }

    Timer {
        id: focusTimer
        interval: 1500
        repeat: false
        onTriggered: page.captureNow()
    }

    Timer {
        interval: 300
        repeat: true
        running: true
        onTriggered: {
            try {
                var s = JSON.parse(bridge.status_json())
                if (s.pairingVersion !== page.pairingVersion) {
                    page.pairingVersion = s.pairingVersion
                    var payload = JSON.parse(bridge.pairing_json())
                    if (payload.error) {
                        page.hasError = true
                        page.capturePending = false
                        page.decoding = false
                        page.statusText = payload.error
                    } else if (payload.status === "decoding") {
                        page.hasError = false
                        page.decoding = true
                        page.statusText = qsTr("Decoding QR code…")
                    } else if (payload.status === "redeeming") {
                        page.hasError = false
                        page.decoding = true
                        page.statusText = qsTr("Redeeming pairing code…")
                    }
                }
                if (s.connection === "connected" && !page.navigated
                        && page.status === PageStatus.Active) {
                    page.navigated = true
                    pageStack.replace(Qt.resolvedUrl("SessionsPage.qml"))
                }
            } catch (e) {
                // bridge not ready yet
            }
        }
    }

    Component.onCompleted: camera.start()
    Component.onDestruction: camera.stop()
}
