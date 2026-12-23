# Agent guide

Rules for automated assistants working in this repository. Human-facing
build and release documentation: [README-dev.md](README-dev.md) and
[DEVELOPMENT.md](DEVELOPMENT.md).

## Language & style

- Code, comments, commit messages: English, concise.
- Commits: imperative subject ≤ 72 chars, short bullet body; the repo
  config signs every commit (SSH key). Split commits by topic.
- Audit reports under `docs/audit/` are local working notes — never
  commit them.

## Hard constraints

- QML must stay Qt 5.6 / Silica-safe: no ES6 syntax (`let`, `const`,
  arrow functions, template strings), no ListModel roles holding
  objects, no null role values, and watch for `modelData` shadowing in
  nested Repeaters.
- The MSRV is the Sailfish 5.1 SDK's rustc 1.75. Builds run
  `cargo build --locked`; keep `Cargo.lock` at lockfile format `version = 3`
  and do not bump dependency pins without re-checking in the SDK.
- `cargo test -p opencode-client` must stay green (host-runnable,
  Qt-free). The main crate only compiles inside the SDK (its build.rs
  needs qmake), so a plain host `cargo check` on it is expected to fail.
- The test device is a real phone without root: installs always go
  through the on-device confirmation prompt (`deploy-sailfish.sh`),
  which a human taps.

## UI rules

- Every client-side user-facing string goes through `qsTr()`. Strings
  that come from the server (statuses, tool actions, model names) stay
  as-is. After adding or changing strings, regenerate the catalogues —
  see the i18n section of DEVELOPMENT.md.
- No hardcoded colors or opacity magic numbers: use `Theme.primaryColor`
  / `Theme.secondaryColor` / `Theme.rgba(...)` and the per-page
  `readonly property real dimOpacity: 0.7` for secondary content.

## Release

- `./scripts/release.sh X.Y.Z` validates, stamps versions, runs the host
  tests, commits and creates the signed tag; then push commits **and**
  the tag to trigger CI (`.github/workflows/release.yml`), which builds
  all three architectures and publishes the GitHub Release.
- The OpenRepos publish is gated behind the `OPENREPOS_PUBLISH` repo
  variable (OpenRepos has been down for weeks; re-enable with
  `gh variable set OPENREPOS_PUBLISH` when it recovers).
