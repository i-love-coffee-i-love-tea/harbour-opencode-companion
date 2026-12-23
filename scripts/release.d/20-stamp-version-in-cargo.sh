#!/usr/bin/env bash
# Stamp the workspace version shared by the application and protocol client.
set -euo pipefail

sed -i "s/^version = \".*\"/version = \"$version\"/" "$cargo_toml"
for manifest in "$app_manifest" "$client_manifest"; do
    if ! grep -q '^version.workspace = true$' "$manifest"; then
        echo "error: $manifest must inherit the workspace version" >&2
        exit 1
    fi
done

echo "Stamped $version in $cargo_toml"
