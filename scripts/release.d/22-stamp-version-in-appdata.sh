#!/usr/bin/env bash
# Add or update the newest AppStream release without discarding older entries.
set -euo pipefail

python3 - <<'PY'
import datetime
import os
import re
from pathlib import Path

path = Path(os.environ["appdata"])
version = os.environ["version"]
text = path.read_text()
today = datetime.date.today().isoformat()
existing = re.compile(
    r'(<release\s+version=")' + re.escape(version) + r'(" date=")[^"]*(">)'
)
if existing.search(text):
    text = existing.sub(
        lambda match: match.group(1) + version + match.group(2) + today + match.group(3),
        text,
        count=1,
    )
else:
    marker = re.search(r'(<releases>\s*\n)', text)
    if marker is None:
        raise SystemExit(f"error: no <releases> element in {path}")
    block = (
        f'    <release version="{version}" date="{today}">\n'
        '      <description>\n'
        f'        <p>Release {version}.</p>\n'
        '      </description>\n'
        '    </release>\n'
    )
    text = text[:marker.end()] + block + text[marker.end():]
path.write_text(text)
PY

echo "Stamped version=$version in $appdata"
