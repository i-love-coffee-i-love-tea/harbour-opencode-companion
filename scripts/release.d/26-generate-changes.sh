#!/usr/bin/env bash
# Generate the RPM changelog entry from the release's Markdown bullets.
set -euo pipefail

python3 - <<'PY'
import datetime
import os
import re
from pathlib import Path

version = os.environ["version"]
changes = Path(os.environ["changes"])
changelog = Path("CHANGELOG.md").read_text()
section = re.search(
    r"(?ms)^## " + re.escape(version) + r"[^\n]*\n(.*?)(?=^## |\Z)",
    changelog,
)
if section is None:
    raise SystemExit(f"error: no changelog section for {version}")
bullets = re.findall(r"(?m)^- (.+)$", section.group(1))
if not bullets:
    raise SystemExit(f"error: no bullet items for {version}")

entry_version = f"{version}-1"
old = changes.read_text() if changes.exists() else ""
if re.search(r"(?m)^\* .* " + re.escape(entry_version) + r"$", old):
    print(f"RPM changelog already contains {entry_version}; skipping")
    raise SystemExit(0)

header = "# harbour-opencode-companion changelog\n\n"
body = old[len(header):] if old.startswith(header) else old
date = datetime.datetime.now().strftime("%a %b %d %Y")
entry = (
    f"* {date} gobuki <github.com@gobuki.org> {entry_version}\n"
    + "".join(f"- {bullet}\n" for bullet in bullets)
)
new = header + entry
if body.strip():
    new += "\n" + body.lstrip("\n")
changes.write_text(new)
print(f"Generated {changes} from CHANGELOG.md")
PY
