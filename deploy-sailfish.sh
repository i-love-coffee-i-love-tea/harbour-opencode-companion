#!/bin/bash
# Deploy an RPM package to the Sailfish OS device and trigger the on-device
# install prompt (via fileservice D-Bus — no root password is handled here).
#
# Usage:
#   ./deploy-sailfish.sh [path-to-rpm] [target-host]
#
# Examples:
#   ./deploy-sailfish.sh
#   ./deploy-sailfish.sh rpms/harbour-opencode-companion-0.1.0-1.aarch64.rpm phone-wifi

set -e

SCRIPT_DIR="$(cd "$(dirname "$0")" && pwd)"
APP_NAME="harbour-opencode-companion"

RPM_PATH="$1"
TARGET_HOST="$2"

# 1. Locate RPM package
if [ -z "$RPM_PATH" ] || [ ! -f "$RPM_PATH" ]; then
    if [ -n "$RPM_PATH" ] && [ ! -f "$RPM_PATH" ]; then
        if [ -z "$TARGET_HOST" ]; then
            TARGET_HOST="$RPM_PATH"
            RPM_PATH=""
        fi
    fi
fi

if [ -z "$RPM_PATH" ]; then
    RPM_PATH="$(ls -t "$SCRIPT_DIR/rpms/"*.rpm 2>/dev/null | head -n 1 || true)"
fi

if [ -z "$RPM_PATH" ] || [ ! -f "$RPM_PATH" ]; then
    echo "ERROR: No RPM package found to deploy."
    echo "Build first with ./build-sailfish.sh or pass an RPM path."
    exit 1
fi

RPM_FILE="$(basename "$RPM_PATH")"

# 2. Determine target host
if [ -z "$TARGET_HOST" ]; then
    if [ -n "$PHONE_HOST" ]; then
        TARGET_HOST="$PHONE_HOST"
    else
        for candidate in phone-wifi phone-usb phone-bt jolla-bt 192.168.1.200 172.28.172.1; do
            if ssh -o ConnectTimeout=2 -o BatchMode=yes "$candidate" true 2>/dev/null; then
                TARGET_HOST="$candidate"
                break
            fi
        done
        TARGET_HOST="${TARGET_HOST:-phone-wifi}"
    fi
fi

echo "=== Deploying $RPM_FILE to $TARGET_HOST ==="

# 3. Verify remote SSH connectivity
REMOTE_INFO="$(ssh -o ConnectTimeout=5 "$TARGET_HOST" 'id -u; echo "$HOME"' 2>/dev/null)" || {
    echo "ERROR: Failed to connect to $TARGET_HOST via SSH."
    echo "Ensure developer mode / SSH is active on the phone and the host is reachable."
    exit 1
}

REMOTE_UID="$(echo "$REMOTE_INFO" | sed -n '1p')"
REMOTE_HOME="$(echo "$REMOTE_INFO" | sed -n '2p')"

if ! echo "$REMOTE_UID" | grep -qE '^[0-9]+$'; then
    echo "ERROR: Unexpected REMOTE_UID '$REMOTE_UID'."
    exit 1
fi
if [ -z "$REMOTE_HOME" ] || [ "${REMOTE_HOME#/}" = "$REMOTE_HOME" ]; then
    echo "ERROR: Unexpected REMOTE_HOME '$REMOTE_HOME'."
    exit 1
fi
REMOTE_DOWNLOADS="$REMOTE_HOME/Downloads"
REMOTE_DEST="$REMOTE_DOWNLOADS/$RPM_FILE"

# 4. Copy RPM to the phone's Downloads directory
echo "Stopping any running $APP_NAME processes on $TARGET_HOST..."
ssh "$TARGET_HOST" "killall -9 $APP_NAME 2>/dev/null || true"

echo "Copying $RPM_FILE to $TARGET_HOST:$REMOTE_DOWNLOADS/..."
ssh "$TARGET_HOST" "mkdir -p '$REMOTE_DOWNLOADS'"
scp -p "$RPM_PATH" "$TARGET_HOST:$REMOTE_DEST"

# 5a. Remember the currently installed build time so we can verify the install.
INSTALLED_BEFORE="$(ssh "$TARGET_HOST" "rpm -q --qf '%{INSTALLTIME}' $APP_NAME 2>/dev/null || true")"
INSTALLED_BUILD="$(ssh "$TARGET_HOST" "rpm -q --qf '%{BUILDTIME}' $APP_NAME 2>/dev/null || true")"

# 5c. Trigger installation dialog + notification on device via D-Bus
echo "Triggering package install prompt on device..."
ssh "$TARGET_HOST" bash -s <<EOF
set -e
BUS="unix:path=/run/user/$REMOTE_UID/dbus/user_bus_socket"
if [ ! -e "/run/user/$REMOTE_UID/dbus/user_bus_socket" ]; then
    BUS="\$DBUS_SESSION_BUS_ADDRESS"
fi

DBUS_SESSION_BUS_ADDRESS="\$BUS" gdbus call --session \
    --dest org.sailfishos.fileservice \
    --object-path / \
    --method org.sailfishos.fileservice.openUrl \
    "file://$REMOTE_DEST" >/dev/null 2>&1 || true

DBUS_SESSION_BUS_ADDRESS="\$BUS" dbus-send --session \
    --dest=org.freedesktop.Notifications \
    --type=method_call \
    /org/freedesktop/Notifications \
    org.freedesktop.Notifications.Notify \
    string:"$APP_NAME" \
    uint32:0 \
    string:"icon-m-service-download" \
    string:"$APP_NAME Update" \
    string:"Tap to install $RPM_FILE" \
    array:string:"default","Install" \
    dict:string:variant:"x-nemo-remote-action-default",string:"org.sailfishos.fileservice / org.sailfishos.fileservice openUrl file://$REMOTE_DEST","x-nemo-preview-summary",string:"$APP_NAME Update Ready","x-nemo-preview-body",string:"Tap to install $RPM_FILE" \
    int32:-1 >/dev/null 2>&1 || true
EOF

# 6. Wait for the install to happen (user confirms the prompt on the phone).
# Note: if the phone is locked, the prompt only appears after unlocking it.
WAIT_SECONDS=30
echo "Waiting up to ${WAIT_SECONDS}s for the install to complete..."
echo "(If the phone is locked, unlock it and tap the install prompt.)"
INSTALLED=0
for _ in $(seq 1 "$WAIT_SECONDS"); do
    sleep 1
    NOW="$(ssh "$TARGET_HOST" "rpm -q --qf '%{INSTALLTIME}' $APP_NAME 2>/dev/null || true")"
    if [ -n "$NOW" ] && [ "$NOW" != "$INSTALLED_BEFORE" ]; then
        INSTALLED=1
        break
    fi
done

if [ "$INSTALLED" = "1" ]; then
    echo "=== SUCCESS: $APP_NAME was installed on $TARGET_HOST ==="
else
    echo "=== Install NOT confirmed within ${WAIT_SECONDS}s ==="
    if [ -n "$INSTALLED_BUILD" ]; then
        echo "The prompt may not appear because this exact build is already installed."
        echo "Build a new RPM (bump the spec Release) to force a fresh install prompt."
    else
        echo "No previous install found; the prompt may have been dismissed."
    fi
    echo "If the phone was locked, unlock it and tap the install notification, then re-run."
fi