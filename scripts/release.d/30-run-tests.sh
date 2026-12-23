#!/usr/bin/env bash
# Run the host-testable protocol suite before preparing release files.
set -euo pipefail

cargo test -p opencode-client --quiet
# The Sailfish 5.1 SDK's Cargo 1.75 requires lockfile format v3.
sed -i 's/^version = 4$/version = 3/' Cargo.lock
echo "All host tests passed"
