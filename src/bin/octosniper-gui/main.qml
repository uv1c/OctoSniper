import QtQuick 2.15
import QtQuick.Controls 2.15
import QtQuick.Layouts 1.15
import OctoSniper 1.0

ApplicationWindow {
    id: window
    visible: true
    width: 820
    height: 700
    minimumWidth: 640
    minimumHeight: 560
    title: "OctoSniper " + backend.version()

    readonly property var levelColors: [palette.windowText, "#2e9d4f", "#c98a00", "#d0342c"]

    Backend {
        id: backend
        onLine: {
            log.append({ "level": level, "text": text })
            logView.positionViewAtEnd()
        }
        onFinished: statusLabel.text = "Finished: " + status
    }

    function snipeForm(live) {
        return JSON.stringify({
            name: nameField.text.trim(),
            timing: timingBox.key,
            exact: exactField.text,
            first: firstField.text,
            last: lastField.text,
            zone: zoneField.text,
            leadMs: leadBox.value,
            everySecs: everyBox.value,
            watchMinutes: minutesBox.value,
            tokensFile: tokensField.text,
            token: tokenField.text,
            live: live
        })
    }

    header: ToolBar {
        RowLayout {
            anchors.fill: parent
            anchors.leftMargin: 12
            anchors.rightMargin: 12
            Label {
                text: "OctoSniper"
                font.bold: true
                font.pixelSize: 18
            }
            Label {
                id: statusLabel
                Layout.fillWidth: true
                horizontalAlignment: Text.AlignRight
                text: backend.countdown !== "" ? backend.countdown
                      : backend.busy ? "Working..." : "Idle"
            }
            BusyIndicator {
                running: backend.busy
                implicitHeight: 28
                implicitWidth: 28
            }
        }
    }

    ColumnLayout {
        anchors.fill: parent
        anchors.margins: 12
        spacing: 8

        // Accounts are shared by every tab.
        GroupBox {
            title: "Accounts"
            Layout.fillWidth: true
            GridLayout {
                anchors.fill: parent
                columns: 2
                Label { text: "Token list" }
                TextField {
                    id: tokensField
                    Layout.fillWidth: true
                    text: backend.default_tokens_path()
                    placeholderText: "Path to tokens.txt (one bearer token per line)"
                    selectByMouse: true
                }
                Label { text: "Or one token" }
                TextField {
                    id: tokenField
                    Layout.fillWidth: true
                    echoMode: TextInput.Password
                    placeholderText: "Paste a bearer token here to use it instead of the list"
                    selectByMouse: true
                }
            }
        }

        TabBar {
            id: tabs
            Layout.fillWidth: true
            TabButton { text: "Snipe" }
            TabButton { text: "Names" }
            TabButton { text: "Tools" }
        }

        StackLayout {
            currentIndex: tabs.currentIndex
            Layout.fillWidth: true
            Layout.fillHeight: false
            Layout.preferredHeight: 210

            // Snipe
            GridLayout {
                columns: 2
                columnSpacing: 10
                Label { text: "Target name" }
                TextField {
                    id: nameField
                    Layout.fillWidth: true
                    placeholderText: "3–16 letters, digits or underscores"
                    validator: RegularExpressionValidator { regularExpression: /[A-Za-z0-9_]{0,16}/ }
                    selectByMouse: true
                }
                Label { text: "Timing" }
                ComboBox {
                    id: timingBox
                    // Watch modes poll availability; the rest send at planned times.
                    readonly property string key: model[currentIndex].key
                    readonly property bool watching: key.indexOf("watch") === 0
                    readonly property bool usesNameMc: key === "namemc" || key === "watchnamemc"
                    Layout.fillWidth: true
                    textRole: "label"
                    model: [
                        { key: "exact", label: "Exact time" },
                        { key: "namemc", label: "NameMC drop window (guarded)" },
                        { key: "threename", label: "3NAME estimate (3-character names)" },
                        { key: "watchnamemc", label: "Track NameMC drop window until it drops" },
                        { key: "watchthreename", label: "Track 3NAME drop window until it drops" },
                        { key: "watch", label: "Watch until available (no known time)" },
                        { key: "soon", label: "Two minutes from now (test)" }
                    ]
                    // Drop windows poll at the 10-second minimum; open-ended watches at 30.
                    onKeyChanged: everyBox.value = key === "watch" ? 30 : 10
                }

                Label { text: "Time"; visible: exactField.visible }
                TextField {
                    id: exactField
                    visible: timingBox.key === "exact"
                    Layout.fillWidth: true
                    placeholderText: "2030-06-01T18:00:00.250Z or Unix milliseconds"
                    selectByMouse: true
                }

                Label { text: "First line"; visible: firstField.visible }
                TextField {
                    id: firstField
                    visible: timingBox.usesNameMc
                    Layout.fillWidth: true
                    placeholderText: "11/9/2026 • 2:38:39 PM"
                    selectByMouse: true
                }
                Label { text: "Last line"; visible: lastField.visible }
                TextField {
                    id: lastField
                    visible: timingBox.usesNameMc
                    Layout.fillWidth: true
                    placeholderText: "11/11/2026 • 10:18:24 AM (optional)"
                    selectByMouse: true
                }
                Label { text: "Time zone"; visible: zoneField.visible }
                TextField {
                    id: zoneField
                    visible: timingBox.usesNameMc
                    Layout.fillWidth: true
                    placeholderText: "Empty for this computer, UTC, or ±HH:MM"
                    selectByMouse: true
                }

                Label { text: "Check at most every (s)"; visible: everyBox.visible }
                SpinBox {
                    id: everyBox
                    visible: timingBox.watching
                    from: 10; to: 3600; value: 30; editable: true
                }
                Label { text: "Give up after (min)"; visible: minutesBox.visible }
                SpinBox {
                    id: minutesBox
                    visible: timingBox.key === "watch"
                    from: 1; to: 10080; value: 1440; editable: true
                }

                Label { text: "Lead (ms)"; visible: leadBox.visible }
                RowLayout {
                    visible: !timingBox.watching
                    SpinBox {
                        id: leadBox
                        from: 0; to: 1000; value: 0; editable: true
                    }
                    Label {
                        text: "Send early by this much. Tools › Ping suggests a value."
                        opacity: 0.7
                        Layout.fillWidth: true
                        elide: Text.ElideRight
                    }
                }

                RowLayout {
                    Layout.columnSpan: 2
                    Button {
                        text: "Preview"
                        visible: !timingBox.watching
                        enabled: !backend.busy
                        onClicked: backend.snipe(window.snipeForm(false))
                    }
                    Button {
                        text: "Watch (report only)"
                        visible: timingBox.watching
                        enabled: !backend.busy
                        onClicked: backend.snipe(window.snipeForm(false))
                    }
                    Button {
                        text: "Start live…"
                        highlighted: true
                        enabled: !backend.busy && nameField.text.length >= 3
                        onClicked: confirm.open()
                    }
                    Button {
                        text: "Cancel"
                        enabled: backend.busy
                        onClicked: backend.cancel()
                    }
                }
            }

            // Names
            ColumnLayout {
                RowLayout {
                    Layout.fillWidth: true
                    TextField {
                        id: lookupField
                        Layout.fillWidth: true
                        placeholderText: "Name to look up"
                        selectByMouse: true
                    }
                    Button {
                        text: "Look up owner"
                        enabled: !backend.busy
                        onClicked: backend.lookup(lookupField.text)
                    }
                    Button {
                        text: "Check availability"
                        enabled: !backend.busy
                        onClicked: backend.availability(lookupField.text, tokensField.text, tokenField.text)
                    }
                }
                Label {
                    Layout.fillWidth: true
                    wrapMode: Text.WordWrap
                    opacity: 0.75
                    text: "Look up owner is public and needs no token. Availability asks Minecraft "
                          + "with your token and is the authoritative answer: a name can have no "
                          + "owner yet still be on hold or blocked."
                }
            }

            // Tools
            ColumnLayout {
                RowLayout {
                    Button { text: "Check tokens"; enabled: !backend.busy; onClicked: backend.check_tokens(tokensField.text, tokenField.text) }
                    Button { text: "UTC clock check"; enabled: !backend.busy; onClicked: backend.clock_check() }
                    Button { text: "Ping Minecraft"; enabled: !backend.busy; onClicked: backend.ping() }
                    Button { text: "Dispatch benchmark"; enabled: !backend.busy; onClicked: backend.run_benchmark() }
                }
                RowLayout {
                    Layout.fillWidth: true
                    TextField {
                        id: proxiesField
                        Layout.fillWidth: true
                        text: "proxies.txt"
                        placeholderText: "Proxy list"
                        selectByMouse: true
                    }
                    Button { text: "Test proxies"; enabled: !backend.busy; onClicked: backend.test_proxies(proxiesField.text) }
                }
            }
        }

        // Log
        Frame {
            Layout.fillWidth: true
            Layout.fillHeight: true
            Layout.minimumHeight: 160
            padding: 4
            ListView {
                id: logView
                anchors.fill: parent
                clip: true
                model: ListModel { id: log }
                ScrollBar.vertical: ScrollBar {}
                delegate: Text {
                    width: logView.width
                    text: model.text
                    color: window.levelColors[model.level]
                    font.family: "monospace"
                    wrapMode: Text.WrapAnywhere
                }
            }
        }
        RowLayout {
            Label {
                Layout.fillWidth: true
                opacity: 0.6
                text: "Keep this window open during a live run. Logs are written per run."
            }
            Button { text: "Clear log"; flat: true; onClicked: log.clear() }
        }
    }

    Dialog {
        id: confirm
        title: "Confirm live claim"
        modal: true
        anchors.centerIn: parent
        standardButtons: Dialog.Ok | Dialog.Cancel
        onOpened: { confirmField.text = ""; confirmField.forceActiveFocus() }
        onAccepted: {
            if (confirmField.text === "RENAME")
                backend.snipe(window.snipeForm(true))
            else
                log.append({ "level": 2, "text": "Live claim cancelled: type RENAME to confirm." })
        }
        ColumnLayout {
            Label {
                text: "This sends real claim requests for <b>" + nameField.text + "</b> with "
                      + (tokenField.text !== "" ? "the pasted token." : "every eligible account in the token list.")
                wrapMode: Text.WordWrap
                Layout.preferredWidth: 380
            }
            Label { text: "Type RENAME to continue:" }
            TextField { id: confirmField; Layout.fillWidth: true }
        }
    }
}
