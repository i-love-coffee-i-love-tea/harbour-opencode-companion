#!/usr/bin/env bash
# Prepare a local OpenCode Companion release. No GitHub login or push is used.
set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "$0")" && pwd)"
PROJECT_ROOT="$(cd "$SCRIPT_DIR/.." && pwd)"

dry_run=false
no_tag=false
while [ $# -gt 0 ]; do
    case "$1" in
        --dry-run) dry_run=true; shift ;;
        --no-tag)  no_tag=true; shift ;;
        *) break ;;
    esac
done

if [ $# -ne 1 ]; then
    echo "usage: $0 [--dry-run] [--no-tag] <version>"
    echo "  e.g. $0 0.2.0"
    echo "       $0 --dry-run 0.2.0"
    echo "       $0 --no-tag 0.2.0  # prepare files without commit or tag"
    exit 1
fi

cd "$PROJECT_ROOT"
version="$1"
if ! [[ "$version" =~ ^[0-9]+\.[0-9]+\.[0-9]+$ ]]; then
    echo "error: version must be X.Y.Z (got '$version')" >&2
    exit 1
fi

cargo_toml="Cargo.toml"
app_manifest="harbour-opencode-companion/Cargo.toml"
client_manifest="opencode-client/Cargo.toml"
spec="rpm/harbour-opencode-companion.spec"
appdata="rpm/harbour-opencode-companion.appdata.xml"
changes="rpm/harbour-opencode-companion.changes"
hook_dir="$SCRIPT_DIR/release.d"
export version cargo_toml app_manifest client_manifest spec appdata changes dry_run no_tag

# A tagged release must contain already-committed feature work. --no-tag is
# deliberately allowed with a dirty tree for local release preparation.
if ! $dry_run && ! $no_tag; then
    if [ -n "$(git status --porcelain)" ]; then
        echo "error: commit all feature work before creating a tagged release" >&2
        git status --short >&2
        exit 1
    fi
fi

if $dry_run; then
    echo "[dry-run] Running validation hooks..."
    errors=0
    for hook in "$hook_dir"/1[0-9]-*.sh; do
        [ -x "$hook" ] || continue
        name=$(basename "$hook")
        output=$("$hook" 2>&1) && rc=0 || rc=$?
        if [ "$rc" -eq 0 ]; then
            printf "  %-40s OK\n" "$name"
        else
            printf "  %-40s FAIL\n" "$name"
            echo "$output" | sed 's/^/    /'
            errors=$((errors + 1))
        fi
    done
    echo ""
    if [ "$errors" -gt 0 ]; then
        echo "[dry-run] $errors error(s) found. Fix the issues above and re-run." >&2
        exit 1
    fi
    echo "[dry-run] 0 error(s) found."
    exit 0
fi

for hook in "$hook_dir"/*.sh; do
    [ -x "$hook" ] || continue
    name=$(basename "$hook")
    if $no_tag && [[ "$name" == 9[0-9]-* ]]; then
        echo "Skipping hook: $name (--no-tag)"
        continue
    fi
    echo "Running hook: $name"
    "$hook"
done

if $no_tag; then
    echo "Local release files prepared for $version; no commit or tag was created."
else
    echo "Local release commit and tag created for $version; no push was performed."
fi
