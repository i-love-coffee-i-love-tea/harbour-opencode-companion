import QtQuick 2.6
import Sailfish.Silica 1.0

// Diagnostic page (OPENCODE_TRIVIAL_QML=1): if THIS renders, the Rust
// bootstrap (bridge, worker, type registration) is fine and the white page
// lives in the real QML content. Delete once the app renders for real.
ApplicationWindow {
    initialPage: Component {
        Page {
            Label {
                anchors.centerIn: parent
                text: "TRIVIAL QML OK"
                color: Theme.primaryColor
                font.pixelSize: Theme.fontSizeLarge
            }
        }
    }
}