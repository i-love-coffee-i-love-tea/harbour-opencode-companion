#!/usr/bin/env bash
# Create a local signed annotated tag; publishing is a separate manual step.
set -euo pipefail

if ! git rev-parse -q --verify "refs/tags/v$version" >/dev/null; then
    git tag -s -m "Release v$version" "v$version"
    echo "Created local signed tag v$version"
else
    echo "Tag v$version already exists"
fi
