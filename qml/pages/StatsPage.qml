import QtQuick 2.6
import Sailfish.Silica 1.0
import "../utils"

Page {
    id: page

    property int statsVersion: -1
    property string errorText: ""
    property var models: []
    property var tools: ({})
    property var toolUsage: []
    property var activityCells: []
    property var activityByDate: ({})
    property int maxActivity: 0
    property real maxToolError: 0
    property int sessions: 0
    property int subagents: 0
    property int prompts: 0
    property int steps: 0
    property int activeDays: 0
    property int streak: 0
    property double cost: 0
    property var tokens: ({})

    function fmt(value) {
        return String(value).replace(/\B(?=(\d{3})+(?!\d))/g, ",")
    }

    function compact(value) {
        var n = Number(value) || 0
        var sign = n < 0 ? "-" : ""
        var absolute = Math.abs(n)
        var units = [[1000000000, "b"], [1000000, "m"], [1000, "k"]]
        for (var i = 0; i < units.length; i++) {
            if (absolute >= units[i][0]) {
                var scaled = absolute / units[i][0]
                var text = scaled >= 100 ? scaled.toFixed(0) : scaled.toFixed(1)
                text = text.replace(/\.0$/, "")
                return sign + text + units[i][1]
            }
        }
        return sign + Math.round(absolute).toString()
    }

    function money(value) {
        return "$" + (Number(value) || 0).toFixed(2)
    }

    function percent(value) {
        return (Number(value) || 0).toFixed(1) + "%"
    }

    function tokenTotal(tokens) {
        if (!tokens)
            return 0
        var cache = tokens.cache || {}
        return (Number(tokens.input) || 0) + (Number(tokens.output) || 0)
               + (Number(tokens.reasoning) || 0) + (Number(cache.read) || 0)
               + (Number(cache.write) || 0)
    }

    function cachedInputPercent() {
        var input = Number(page.tokens.input) || 0
        var cache = Number((page.tokens.cache && page.tokens.cache.read) || 0)
        return input + cache > 0 ? cache / (input + cache) * 100 : 0
    }

    function toolSuccess() {
        var totals = page.tools.totals || {}
        var succeeded = Number(totals.succeeded) || 0
        var failed = Number(totals.failed) || 0
        return succeeded + failed > 0 ? succeeded / (succeeded + failed) * 100 : 0
    }

    function errorRate(item) {
        var calls = Number(item.calls) || 0
        var failed = Number(item.failed) || 0
        return calls > 0 ? failed / calls * 100 : 0
    }

    function errorBarWidth(item) {
        if (!page.maxToolError)
            return 0
        return Math.min(1, errorRate(item) / page.maxToolError)
    }

    function pad2(value) {
        return ("0" + value).slice(-2)
    }

    function dateKey(date) {
        return date.getUTCFullYear() + "-" + pad2(date.getUTCMonth() + 1)
               + "-" + pad2(date.getUTCDate())
    }

    function buildActivityCells() {
        var year = new Date().getFullYear()
        var first = new Date(Date.UTC(year, 0, 1))
        var offset = (first.getUTCDay() + 6) % 7
        first.setUTCDate(first.getUTCDate() - offset)
        var now = new Date()
        var cells = []
        for (var week = 0; week < 53; week++) {
            for (var day = 0; day < 7; day++) {
                var date = new Date(first.getTime() + (week * 7 + day) * 86400000)
                if (date.getUTCFullYear() !== year)
                    continue
                var key = dateKey(date)
                cells.push({week: week, day: day,
                            steps: page.activityByDate[key] || 0,
                            future: date > now})
            }
        }
        return cells
    }

    function activityColor(steps) {
        if (!steps || !page.maxActivity)
            return Theme.rgba(Theme.secondaryColor, 0.12)
        var ratio = steps / page.maxActivity
        if (ratio < 0.25)
            return Theme.rgba(Theme.highlightColor, 0.25)
        if (ratio < 0.5)
            return Theme.rgba(Theme.highlightColor, 0.45)
        if (ratio < 0.75)
            return Theme.rgba(Theme.highlightColor, 0.7)
        return Theme.rgba(Theme.highlightColor, 1.0)
    }

    function loadStats() {
        try {
            var payload = JSON.parse(bridge.stats_json())
            if (payload.error) {
                page.errorText = payload.error
                return
            }
            var data = payload.data || payload
            page.errorText = ""
            page.sessions = data.sessions || 0
            page.subagents = data.subagents || 0
            page.prompts = data.prompts || 0
            page.steps = data.steps || 0
            page.activeDays = data.activeDays || 0
            page.streak = data.streak || 0
            page.cost = data.cost || 0
            page.tokens = data.tokens || ({})
            page.tools = data.tools || ({})
            page.toolUsage = (data.tools && data.tools.usage) || []
            var maxToolError = 0
            for (var j = 0; j < page.toolUsage.length; j++) {
                var toolError = errorRate(page.toolUsage[j])
                if (toolError > maxToolError)
                    maxToolError = toolError
            }
            page.maxToolError = maxToolError
            page.models = data.models || []

            var byDate = ({})
            var maxActivity = 0
            var activity = data.activity || []
            for (var i = 0; i < activity.length; i++) {
                byDate[activity[i].date] = activity[i].steps
                if (activity[i].steps > maxActivity)
                    maxActivity = activity[i].steps
            }
            page.activityByDate = byDate
            page.maxActivity = maxActivity
            page.activityCells = page.buildActivityCells()
        } catch (e) {
            page.errorText = qsTr("Could not read statistics: %1").arg(e)
        }
    }

    SilicaFlickable {
        anchors.fill: parent
        contentHeight: column.height + Theme.paddingLarge

        Column {
            id: column
            width: parent.width
            spacing: Theme.paddingMedium

            NotchGap {}

            PageHeader {
                title: qsTr("opencode stats")
            }

            Label {
                width: parent.width - 2 * Theme.horizontalPageMargin
                x: Theme.horizontalPageMargin
                text: qsTr("%1 so far · all projects").arg(new Date().getFullYear())
                color: Theme.secondaryColor
                font.pixelSize: Theme.fontSizeExtraSmall
            }

            Label {
                width: parent.width - 2 * Theme.horizontalPageMargin
                x: Theme.horizontalPageMargin
                text: page.errorText
                visible: page.errorText.length > 0
                color: Theme.highlightColor
                font.bold: true
                wrapMode: Text.Wrap
            }

            Label {
                width: parent.width - 2 * Theme.horizontalPageMargin
                x: Theme.horizontalPageMargin
                text: qsTr("activity")
                font.bold: true
            }

            Item {
                id: activityChart
                x: Theme.horizontalPageMargin
                width: parent.width - 2 * Theme.horizontalPageMargin
                height: page.height * 0.20
                property real labelWidth: 72
                property real cellWidth: Math.max(2, (width - labelWidth - 8) / 53)
                property real cellHeight: height / 7

                Column {
                    width: activityChart.labelWidth
                    Repeater {
                        model: [qsTr("Mon"), qsTr("Tue"), qsTr("Wed"), qsTr("Thu"),
                                qsTr("Fri"), qsTr("Sat"), qsTr("Sun")]
                        delegate: Label {
                            width: parent.width
                            height: activityChart.cellHeight
                            text: modelData
                            color: Theme.secondaryColor
                            font.pixelSize: Theme.fontSizeMedium
                            font.bold: true
                            verticalAlignment: Text.AlignVCenter
                        }
                    }
                }

                Item {
                    x: activityChart.labelWidth + 8
                    width: parent.width - activityChart.labelWidth - 8
                    height: parent.height
                    Repeater {
                        model: page.activityCells
                        delegate: Rectangle {
                            x: modelData.week * activityChart.cellWidth
                            y: modelData.day * activityChart.cellHeight
                            width: Math.max(1, activityChart.cellWidth - 1)
                            height: Math.max(1, activityChart.cellHeight - 1)
                            radius: 2
                            color: modelData.future
                                   ? Theme.rgba(Theme.secondaryColor, 0.05)
                                   : page.activityColor(modelData.steps)
                        }
                    }
                }
            }

            Label {
                width: parent.width - 2 * Theme.horizontalPageMargin
                x: Theme.horizontalPageMargin
                text: qsTr("Each square is one day. Lighter = fewer steps, darker = more steps.")
                color: Theme.secondaryColor
                font.pixelSize: Theme.fontSizeExtraSmall
                wrapMode: Text.Wrap
            }

            Label {
                width: parent.width - 2 * Theme.horizontalPageMargin
                x: Theme.horizontalPageMargin
                text: qsTr("%1 sessions · %2 subagents")
                      .arg(compact(page.sessions)).arg(compact(page.subagents))
                font.bold: true
                wrapMode: Text.Wrap
            }

            Label {
                width: parent.width - 2 * Theme.horizontalPageMargin
                x: Theme.horizontalPageMargin
                text: qsTr("%1 prompts · %2 steps · %3 tokens")
                      .arg(compact(page.prompts)).arg(compact(page.steps))
                      .arg(compact(tokenTotal(page.tokens)))
                wrapMode: Text.Wrap
            }

            Label {
                width: parent.width - 2 * Theme.horizontalPageMargin
                x: Theme.horizontalPageMargin
                text: qsTr("%1 tool success · %2 active days · best streak %3 days")
                      .arg(percent(toolSuccess())).arg(fmt(page.activeDays))
                      .arg(fmt(page.streak))
                color: Theme.secondaryColor
                wrapMode: Text.Wrap
            }

            Label {
                width: parent.width - 2 * Theme.horizontalPageMargin
                x: Theme.horizontalPageMargin
                text: qsTr("cost & tokens")
                font.bold: true
            }

            Label {
                width: parent.width - 2 * Theme.horizontalPageMargin
                x: Theme.horizontalPageMargin
                text: qsTr("cost  %1   input  %2   output  %3   reasoning  %4")
                      .arg(money(page.cost)).arg(compact(page.tokens.input))
                      .arg(compact(page.tokens.output)).arg(compact(page.tokens.reasoning))
                wrapMode: Text.Wrap
            }

            Label {
                width: parent.width - 2 * Theme.horizontalPageMargin
                x: Theme.horizontalPageMargin
                text: qsTr("cache read  %1   cache write  %2   cached input  %3")
                      .arg(compact((page.tokens.cache && page.tokens.cache.read) || 0))
                      .arg(compact((page.tokens.cache && page.tokens.cache.write) || 0))
                      .arg(percent(cachedInputPercent()))
                color: Theme.secondaryColor
                wrapMode: Text.Wrap
            }

            Label {
                width: parent.width - 2 * Theme.horizontalPageMargin
                x: Theme.horizontalPageMargin
                text: qsTr("models")
                font.bold: true
            }

            Repeater {
                model: page.models.slice(0, 5)
                delegate: Column {
                    width: parent.width - 2 * Theme.horizontalPageMargin
                    x: Theme.horizontalPageMargin
                    spacing: Theme.paddingSmall
                    Label {
                        width: parent.width
                        text: modelData.model.providerID + "/" + modelData.model.id
                              + (modelData.model.variant && modelData.model.variant !== "default"
                                 ? "#" + modelData.model.variant : "")
                        elide: Text.ElideRight
                    }
                    Label {
                        width: parent.width
                        text: qsTr("%1 steps · %2 tokens · %3")
                              .arg(compact(modelData.steps))
                              .arg(compact(tokenTotal(modelData.tokens)))
                              .arg(money(modelData.cost))
                        wrapMode: Text.Wrap
                        font.pixelSize: Theme.fontSizeExtraSmall
                        color: Theme.secondaryColor
                    }
                }
            }

            Label {
                width: parent.width - 2 * Theme.horizontalPageMargin
                x: Theme.horizontalPageMargin
                visible: page.models.length > 5
                text: qsTr("+%n more models", "", page.models.length - 5)
                color: Theme.secondaryColor
                font.pixelSize: Theme.fontSizeExtraSmall
            }

            Label {
                width: parent.width - 2 * Theme.horizontalPageMargin
                x: Theme.horizontalPageMargin
                text: qsTr("tool reliability")
                font.bold: true
            }

            Label {
                width: parent.width - 2 * Theme.horizontalPageMargin
                x: Theme.horizontalPageMargin
                text: qsTr("Error rate by tool · lower is better")
                color: Theme.secondaryColor
                font.pixelSize: Theme.fontSizeExtraSmall
                wrapMode: Text.Wrap
            }

            Repeater {
                model: page.toolUsage
                delegate: Column {
                    width: parent.width - 2 * Theme.horizontalPageMargin
                    x: Theme.horizontalPageMargin
                    spacing: Theme.paddingSmall
                    Row {
                        width: parent.width
                        Label {
                            width: parent.width * 0.50
                            text: modelData.name
                            elide: Text.ElideRight
                            font.bold: true
                        }
                        Label {
                            width: parent.width * 0.25
                            text: qsTr("%1 calls").arg(compact(modelData.calls))
                            horizontalAlignment: Text.AlignRight
                            font.pixelSize: Theme.fontSizeSmall
                            color: Theme.primaryColor
                        }
                        Label {
                            width: parent.width * 0.25
                            text: percent(errorRate(modelData))
                            horizontalAlignment: Text.AlignRight
                            color: Theme.highlightColor
                            font.bold: true
                            font.pixelSize: Theme.fontSizeSmall
                        }
                    }
                    Item {
                        width: parent.width
                        height: 14
                        Rectangle {
                            anchors.fill: parent
                            radius: 3
                            color: Theme.rgba(Theme.secondaryColor, 0.12)
                        }
                        Rectangle {
                            width: parent.width * errorBarWidth(modelData)
                            height: parent.height
                            radius: 3
                            color: Theme.highlightColor
                        }
                    }
                    Label {
                        width: parent.width
                        text: qsTr("p50 latency  %1 ms").arg(Math.round(modelData.durationP50 || 0))
                        wrapMode: Text.Wrap
                        font.pixelSize: Theme.fontSizeSmall
                        color: Theme.secondaryColor
                    }
                }
            }

            // Show every tool; SilicaFlickable scrolls on smaller screens.

            Label {
                width: parent.width - 2 * Theme.horizontalPageMargin
                x: Theme.horizontalPageMargin
                text: qsTr("%1 finished calls · %2 unfinished")
                      .arg(compact((page.tools.totals && page.tools.totals.calls) || 0))
                      .arg(fmt((page.tools.totals && page.tools.totals.unfinished) || 0))
                color: Theme.secondaryColor
                wrapMode: Text.Wrap
            }

            Button {
                anchors.horizontalCenter: parent.horizontalCenter
                text: qsTr("Refresh")
                onClicked: bridge.fetch_stats()
            }
        }
    }

    Timer {
        interval: 500
        repeat: true
        running: true
        onTriggered: {
            try {
                var s = JSON.parse(bridge.status_json())
                if (s.statsVersion !== page.statsVersion) {
                    page.statsVersion = s.statsVersion
                    page.loadStats()
                }
            } catch (e) {
                // bridge not ready yet
            }
        }
    }

    Component.onCompleted: bridge.fetch_stats()
}
