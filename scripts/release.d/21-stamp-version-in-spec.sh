#!/usr/bin/env bash
# Stamp the RPM version and start a new RPM release series.
set -euo pipefail

sed -i "s/^Version:.*/Version:    $version/" "$spec"
sed -i "s/^Release:.*/Release:    1/" "$spec"
echo "Stamped Version=$version Release=1 in $spec"
