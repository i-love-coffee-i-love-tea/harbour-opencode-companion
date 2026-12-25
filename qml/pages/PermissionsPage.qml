import QtQuick 2.6
import Sailfish.Silica 1.0
import "../utils"

// ---- saved permissions manager ----------------------------------------------
//
// Saved "always allow" rules of the project that owns a session:
// `GET /api/permission/saved?projectID=…` → `{data: [PermissionSaved.Info]}`
// with `{id, projectID, action, resource, time:{created,updated}}`.
// Revoke one: `DELETE /api/permission/saved/{id}`.
//
// Polled through the same bridge as the other pages: the worker fetches on
// `bridge.list_saved_permissions()` and mirrors the result via
// `status_json().savedPermissionsVersion` + `bridge.saved_permissions_json()`.
// `sessionId` picks the project (the worker resolves its projectID from the
// session list snapshot, falling back to the session info).

Page {
    id: page

    property string sessionId: ""
    property var saved: []
    property string errorText: ""
    property string projectId: ""
    property int savedVersion: -1
    /// Id of the row whose revoke is in flight (blocks double taps).
    property string revoking: ""
    /// The first fetch result has arrived — before that, "No rules saved
    /// yet" would be misleading: the list is still loading.
    property bool loaded: false
    /// The fetch never answered (e.g. disconnected): stop showing "loading".
    property bool loadTimedOut: false
    /// Single dim level for secondary content on this page (audit: no
    /// scattered opacity magic numbers).
    readonly property real dimOpacity: 0.7

    function fmtDate(ms) {
        if (!ms) return ""
        var d = new Date(ms)
        var now = new Date()
        if (d.toDateString() === now.toDateString()) {
            return Qt.formatTime(d, "HH:mm")
        }
        return Qt.formatDate(d, "dd.MM.")
    }

    function revoke(id) {
        if (!id || page.revoking.length > 0) return
        page.revoking = id
        bridge.remove_saved_permission(id)
    }

    Timer {
        interval: 500
        running: page.status === PageStatus.Active
        repeat: true
        onTriggered: {
            try {
                var s = JSON.parse(bridge.status_json())
                if (s.savedPermissionsVersion !== page.savedVersion) {
                    page.savedVersion = s.savedPermissionsVersion
                    var o = JSON.parse(bridge.saved_permissions_json())
                    page.projectId = o.project || ""
                    page.loaded = true
                    page.loadTimedOut = false
                    var data = o.data
                    if (data && data.error !== undefined) {
                        page.errorText = data.error
                        page.saved = []
                    } else if (data) {
                        page.errorText = ""
                        page.saved = data
                    }
                    // A fresh list means the last revoke finished (success or
                    // failure — the worker re-lists in both cases).
                    page.revoking = ""
                }
            } catch (e) {
                // bridge not ready yet
            }
        }
    }

    Component.onCompleted: {
        if (page.sessionId.length > 0) bridge.list_saved_permissions()
    }

    // The worker answers a fetch only while connected; if nothing came back
    // within 15 s, say so instead of spinning "loading" forever.
    Timer {
        interval: 15000
        running: page.status === PageStatus.Active && !page.loaded
        onTriggered: page.loadTimedOut = true
    }

    SilicaFlickable {
        anchors.fill: parent
        contentHeight: contentCol.height + Theme.paddingLarge

        PullDownMenu {
            MenuItem {
                text: qsTr("Refresh")
                onClicked: bridge.list_saved_permissions()
            }
        }

        Column {
            id: contentCol
            width: parent.width
            spacing: Theme.paddingSmall

            NotchGap {}

            PageHeader {
                title: qsTr("Saved permissions")
                description: {
                    if (page.errorText.length > 0) return page.errorText
                    if (!page.loaded)
                        return page.loadTimedOut ? qsTr("could not load") : qsTr("loading…")
                    if (page.saved.length === 0) return qsTr("none")
                    return qsTr("%n rule", "", page.saved.length)
                }
            }

            // Errors typed out (bad project resolution, server rejected).
            Label {
                visible: page.errorText.length > 0
                x: Theme.horizontalPageMargin
                width: parent.width - 2 * Theme.horizontalPageMargin
                text: page.errorText
                wrapMode: Text.Wrap
                color: Theme.errorColor
                font.pixelSize: Theme.fontSizeSmall
            }

            Label {
                visible: page.loaded && page.errorText.length === 0 && page.saved.length === 0
                x: Theme.horizontalPageMargin
                width: parent.width - 2 * Theme.horizontalPageMargin
                text: qsTr("No rules saved yet. \"Always allow\" answers from the\npermission dialog are remembered here.")
                wrapMode: Text.Wrap
                color: Theme.secondaryColor
                font.pixelSize: Theme.fontSizeSmall
            }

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
                          : qsTr("Loading saved permissions…")
                    wrapMode: Text.Wrap
                    color: Theme.secondaryColor
                    font.pixelSize: Theme.fontSizeSmall
                }
            }

            Repeater {
                model: page.saved
                delegate: BackgroundItem {
                    width: parent.width
                    height: row.height + 2 * Theme.paddingSmall

                    Column {
                        id: row
                        x: Theme.horizontalPageMargin
                        y: Theme.paddingSmall
                        spacing: Theme.paddingSmall / 2
                        width: parent.width - 2 * Theme.horizontalPageMargin - removeBtn.width - Theme.paddingSmall

                        Label {
                            width: parent.width
                            text: modelData.action || ""
                            elide: Text.ElideRight
                            color: Theme.primaryColor
                            font.pixelSize: Theme.fontSizeSmall
                            font.bold: true
                        }

                        Label {
                            width: parent.width
                            text: modelData.resource || ""
                            elide: Text.ElideMiddle
                            color: Theme.secondaryHighlightColor
                            font.pixelSize: Theme.fontSizeExtraSmall
                            wrapMode: Text.Wrap
                        }

                        Label {
                            width: parent.width
                            visible: text.length > 0
                            text: qsTr("since %1").arg(page.fmtDate(modelData.created || 0))
                            color: Theme.secondaryColor
                            font.pixelSize: Theme.fontSizeExtraSmall
                            opacity: page.dimOpacity
                        }
                    }

                    IconButton {
                        id: removeBtn
                        anchors.verticalCenter: parent.verticalCenter
                        anchors.right: parent.right
                        anchors.rightMargin: Theme.paddingSmall
                        icon.source: "image://theme/icon-m-delete"
                        icon.width: Theme.iconSizeSmall
                        icon.height: Theme.iconSizeSmall
                        width: Theme.itemSizeExtraSmall
                        height: Theme.itemSizeExtraSmall
                        enabled: page.revoking !== modelData.id
                        opacity: page.revoking === modelData.id ? 0.4 : 1.0
                        // Remorse guard: revoke is immediate and silent, so
                        // confirm it (same pattern as the session delete).
                        onClicked: {
                            var permissionId = modelData.id
                            remorsePopup.trigger(qsTr("Revoke"),
                                                 "image://theme/icon-m-delete",
                                                 function () {
                                                     page.revoke(permissionId)
                                                 })
                        }
                    }
                }
            }
        }
    }
}
