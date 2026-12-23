#!/usr/bin/env bash
# Commit only release metadata. Feature work must already be committed.
set -euo pipefail

git add "$cargo_toml" Cargo.lock "$spec" "$appdata" "$changes" CHANGELOG.md
if git diff --cached --quiet; then
    echo "Release commit already up to date for $version"
    exit 0
fi

git commit -m "chore(release): bump version to $version"
echo "Created local release commit for $version"
