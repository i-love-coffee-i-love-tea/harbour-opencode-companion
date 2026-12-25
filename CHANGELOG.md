# Changelog

## Unreleased

## 0.2.2 (2026-12-25)

### Added

- Session search: filter the session list by title, directory or model.
- "Background" action in the chat: move the session's active foreground
  tools (running shell commands) into background observation, so the turn
  stops blocking on them.
- A loading indicator while a long session's history is being fetched, so
  the chat no longer looks blank on open.
- Expanding a long reasoning block or tool output now fetches the full
  text from the server — the chat snapshot only carries a readable preview
  so long sessions stay fast, nothing is lost.
- Compaction summaries show up in the chat: the server delivers them as a
  `compaction` message whose text is the summary; it renders as a "context
  summary" notice, and a live compaction reloads the history in place.

### Fixed

- Translations load again (and English finally has a catalogue of its
  own): plural forms like "2 commands" were broken because no translation
  file was ever found at runtime.
- Tool rows now show what the call targets (file path, command) directly
  in the row.
- Opening a chat no longer flickers between loading and content: the
  duplicated history fetch that ran on every open is gone.
- Long chats scroll as fast as short ones: committed messages cache their
  rendered rows, the feed snapshot carries capped reasoning/output text,
  and the list pre-builds items ahead of the fling.
- Tapping a session could briefly show the previously open session: the
  chat now renders only the worker's current session and re-asserts its
  own session when another chat took over.
- Switching to an unavailable model no longer fails silently — the reason
  ("Model unavailable: …") shows as an error banner, and the error part in
  the message history renders as a readable line instead of raw JSON.
- The session list no longer fails to load with "Page loading failed": the
  search menu item used a `checkable` property that this Qt 5.6 build's
  Silica MenuItem does not have.
- Chat scrolling is smooth again: the periodic feed refetch no longer
  republishes an unchanged feed every few seconds, and a fling in progress
  is no longer cut short by the stick-to-bottom snap.
- Chat turns no longer break apart into a wall of per-step boxes: an
  assistant turn folds across its message boundaries like the opencode
  TUI (no per-message headers, one box per turn), and invisible
  whitespace-only text parts no longer split activity runs.

### Changed

- Performance: the feed is published coalesced (at most every 100 ms while
  the agent streams), the command tick dropped to 100 ms, and the session
  list is only rebuilt when its content actually changed.
- Chat activity now groups like the opencode TUI: runs of tool and
  reasoning parts break at text, and the summary counts the finished work
  by kind ("2 commands, 1 read, 3 thoughts").
- The "Background" action only appears for running shell-style commands;
  it no longer sits on thinking or non-shell tools.

## 0.2.1 (2026-12-23)

### Added

- Translation support: all user-facing strings go through `qsTr`, linguist
  scaffolding (`.pro` + `translations/`) and a compiled German catalogue.

### Fixed

- Hardcoded white labels and scattered opacity magic numbers replaced with
  `Theme` colors and per-page dim-level constants.
- Permission revocation now uses a remorse confirmation instead of an
  immediate delete.

### Changed

- Release build profile is size-optimised (`opt-level = "s"`, thin LTO,
  single codegen unit).

## 0.2.0 (2026-12-22)

### Added

- QR code pairing and camera-based connection setup.
- Session statistics with an activity heatmap, cost/token details, and tool reliability charts.
- Sailfish Secret Store password storage with a settings-file fallback.

### Changed

- Improved new-session project selection.

## 0.1.0 (2026-12-07)

### Added

- Initial release of OpenCode Companion for Sailfish OS.
