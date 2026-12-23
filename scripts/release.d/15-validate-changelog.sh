#!/usr/bin/env bash
# Validate the changelog before stamping a release.
set -euo pipefail

changelog="CHANGELOG.md"
if [ ! -f "$changelog" ]; then
    echo "error: $changelog not found" >&2
    exit 1
fi

has_unreleased=false
has_version=false
if grep -q '^## Unreleased' "$changelog"; then has_unreleased=true; fi
if grep -q "^## $version" "$changelog"; then has_version=true; fi

if $has_unreleased && $has_version; then
    echo "error: $changelog: both '## Unreleased' and '## $version' exist" >&2
    exit 1
fi
if ! $has_unreleased && ! $has_version; then
    echo "error: $changelog: no '## Unreleased' or '## $version' section found" >&2
    exit 1
fi

echo "Changelog is ready for $version"
