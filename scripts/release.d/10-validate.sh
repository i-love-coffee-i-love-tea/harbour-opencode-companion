#!/usr/bin/env bash
# Check that all files needed by the local release pipeline exist.
set -euo pipefail

for file in "$cargo_toml" "$app_manifest" "$client_manifest" "$spec" "$appdata" "$changes" "CHANGELOG.md"; do
    if [ ! -f "$file" ]; then
        echo "error: $file not found" >&2
        exit 1
    fi
done

if ! command -v python3 >/dev/null 2>&1; then
    echo "error: python3 is required by the release hooks" >&2
    exit 1
fi

echo "All release files present"
