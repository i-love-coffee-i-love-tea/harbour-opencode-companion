#!/usr/bin/env bash
# Move the Unreleased changelog section to the requested release version.
set -euo pipefail

changelog="CHANGELOG.md"
if ! grep -q '^## Unreleased$' "$changelog"; then
    echo "No '## Unreleased' section; skipping"
    exit 0
fi
if grep -q "^## $version" "$changelog"; then
    echo "Version $version already present; skipping"
    exit 0
fi

today=$(LC_ALL=C date +%F)
sed -i '/^## Unreleased$/c\## '"$version"' ('"$today"')' "$changelog"
echo "Stamped $version in $changelog"
