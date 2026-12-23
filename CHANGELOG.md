# Changelog

## Unreleased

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
