#!/usr/bin/env bash
# Reopen the changelog for the next development cycle. This edit is intentionally
# left for the next commit rather than included in the tagged release commit.
set -euo pipefail

changelog="CHANGELOG.md"
if grep -q '^## Unreleased' "$changelog"; then
    echo "'## Unreleased' already present; skipping"
    exit 0
fi

tmpfile=$(mktemp)
awk '/^# Changelog$/ { print; print ""; print "## Unreleased"; next } { print }' "$changelog" > "$tmpfile"
mv "$tmpfile" "$changelog"
echo "Added '## Unreleased' for the next development cycle"
