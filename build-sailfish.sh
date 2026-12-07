#!/bin/bash
# Build harbour-opencode-companion for Sailfish OS (aarch64) on the dev machine.
#
# The Sailfish SDK lives on the remote dev machine (SSH alias `laptop`), so
# this script syncs the project there, runs `sfdk build`, and copies the
# resulting RPM back into ./rpms/.
#
# Prerequisites (once):
#   - SSH key auth to `laptop` works (BatchMode)
#   - Sailfish SDK on laptop with target SailfishOS-5.1.0.11-aarch64
#
# Usage: ./build-sailfish.sh [extra sfdk args...]

set -e

SCRIPT_DIR="$(cd "$(dirname "$0")" && pwd)"
cd "$SCRIPT_DIR"

REMOTE="${SFOS_BUILD_HOST:-laptop}"
REMOTE_DIR="~/SailfishWorkspace-opencode"
TARGET="${SAILFISH_TARGET:-SailfishOS-5.1.0.11-aarch64}"

echo "=== Syncing project to $REMOTE:$REMOTE_DIR ==="
ssh -o BatchMode=yes "$REMOTE" "mkdir -p $REMOTE_DIR"
# Exclude build outputs and VCS state; keep Cargo.lock (pinned, sed-patched below).
rsync -az --delete \
    --exclude 'target/' \
    --exclude 'rpms/' \
    --exclude '.git/' \
    --exclude 'RPMS/' \
    ./ "$REMOTE:$REMOTE_DIR/"

echo "=== Preparing sfdk workspace ==="
ssh -o BatchMode=yes "$REMOTE" bash -s <<'REMOTE_EOF'
set -e
cd ~/SailfishWorkspace-opencode

# sfdk reads the spec and target from .sfdk/
mkdir -p .sfdk
cp rpm/harbour-opencode-companion.spec .sfdk/spec
echo "SailfishOS-5.1.0.11-aarch64.default" > .sfdk/target

# Clear stale SDK engine locks if no active build is running
if command -v docker >/dev/null 2>&1 && docker ps --format '{{.Names}}' | grep -q 'sailfish-sdk-build-engine'; then
    docker exec sailfish-sdk-build-engine_gobuki bash -c '
        if ! pgrep -u mersdk cargo >/dev/null 2>&1; then
            rm -f /home/mersdk/.mb2.lock* /home/mersdk/.cargo/.package-cache 2>/dev/null || true
            rm -rf /tmp/sb2-* /tmp/rpm-tmp.* 2>/dev/null || true
        fi
    ' 2>/dev/null || true
fi

# Ensure Cargo.lock format matches the SDK's Rust 1.75 (v3, not v4)
if [ -f Cargo.lock ]; then
    sed -i 's/^version = 4$/version = 3/' Cargo.lock
fi
REMOTE_EOF

echo "=== Building via sfdk on $REMOTE ==="
ssh -o BatchMode=yes "$REMOTE" bash -s <<REMOTE_EOF
set -e
cd $REMOTE_DIR
# sfdk may not be on the non-interactive PATH; fall back to the SDK install.
SFDK="\$(command -v sfdk || echo "\$HOME/SailfishOS/bin/sfdk")"
"\$SFDK" -c target='$TARGET' build
REMOTE_EOF

echo "=== Copying RPM back to rpms/ ==="
mkdir -p "$SCRIPT_DIR/rpms"
rsync -az "$REMOTE:$REMOTE_DIR/RPMS/*.aarch64.rpm" "$SCRIPT_DIR/rpms/" 2>/dev/null \
    || rsync -az "$REMOTE:$REMOTE_DIR/rpms/*.rpm" "$SCRIPT_DIR/rpms/" 2>/dev/null \
    || echo "WARNING: no RPM found on $REMOTE"

ls -lh "$SCRIPT_DIR/rpms/"*.rpm 2>/dev/null || true
echo "=== Done ==="