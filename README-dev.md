# harbour-opencode-companion — development

User guide (setup, coupling the CLI with the phone): see
[README.md](README.md).

## Architecture

```
Cargo workspace
├── opencode-client/          pure Rust protocol client — NO Qt, host-unit-testable
│   ├── types.rs        typed views of server objects (verified vs 2.4.4)
│   ├── sse.rs          incremental SSE framing parser
│   ├── feed.rs         event → view state machine (the chat feed)
│   ├── client.rs       HTTP + SSE client (reqwest, Basic auth)
│   ├── json.rs         nested JSON payload construction and tests
│   ├── stats.rs        typed session statistics views
│   └── settings.rs     Sailjail-qualified connection settings
├── harbour-opencode-companion/   the Sailfish binary
│   ├── bridge.rs       QObject exposed to QML as the `bridge` context property
│   ├── worker.rs       tokio worker thread: SSE loop, commands, feed state
│   ├── qr.rs           camera image QR decoding and pairing URL parsing
│   └── main.rs         sailors/QmlApp bootstrap
├── qml/                Silica QML UI (Qt 5.6-safe constructs only)
├── vendor/             MIT-licensed vendored libraries (see below)
└── rpm/                spec, sailjail profile, icons
```

Threading: network and worker IO lives on one worker thread (single-threaded
tokio runtime). Settings bootstrap reads the config file on the main thread,
and QR image decoding uses `spawn_blocking`. QML never touches the network; it
polls `bridge.status_json()` on a timer and pulls JSON payloads when a version
counter changed. Qt signals are never emitted from foreign threads.

The Sailjail sandbox stays **enabled** with `Permissions=Internet;Camera;Microphone;Secrets`.

## Security notes

- The server password is stored in Sailfish Secret Store as a standalone
  device-lock secret. Settings use the Sailjail-qualified
  `org.gobuki/harbour-opencode-companion` directory. A `0600` password
  fallback is used when Secret Store cannot save the password. The password
  is never logged or hardcoded.
- The connection is plain HTTP on the LAN — the opencode server does not
  serve TLS itself. Do not expose it beyond your LAN.
- Settings survive reboots; the **port may change** when `opencode serve`
  restarts (it is not pinned in `~/.config/opencode/service.json`), so the
  address is editable in the app.

## Vendored libraries (MIT)

`vendor/` contains two MIT-licensed libraries, vendored because they are
proven on this exact target (SFOS 5.1 aarch64, Qt 5.6):

- `vendor/sailors` — Sailfish QML bootstrap by Ruben De Smet
  (MIT, © Ruben De Smet)
- `vendor/qmetaobject-sfos-rs` — fork of woboq/qmetaobject-rs exposing Rust
  QObjects to QML (MIT, © Olivier Goffart / woboq)

Both retain their LICENSE files. One intentional deviation: in
`vendor/qmetaobject-sfos-rs/qmetaobject/build.rs` the `QT_SELECT=qt5`
environment override was removed from the qmake query, because the Sailfish
SDK build engine's qtchooser has no "qt5" installation registered and the
query fails there (marked with a comment at the patch site). Everything
else is unmodified. The protocol client, feed state machine, bridge and UI
in this repository are original work.

## Build

The Sailfish SDK lives on the dev machine (SSH alias `laptop`):

```sh
./build-sailfish.sh          # rsync → laptop:~/SailfishWorkspace-opencode → sfdk build → RPMs back in ./rpms/
```

Host-side tests for the protocol crate (no Qt needed):

```sh
cargo test -p opencode-client
```

## Translations

All UI text is extracted with `lupdate` from
`harbour-opencode-companion.pro` into `translations/*.ts`; the compiled
`.qm` catalogues are committed and installed with the RPM (German ships
in 0.2.1). Regenerate after UI string changes — the exact commands and
the runtime-loader rationale are in
[DEVELOPMENT.md](DEVELOPMENT.md#i18n).

Dependency versions are pinned to what compiles with the SDK's rustc 1.75 —
do not bump without re-checking MSRV (the build runs `cargo build --locked`).

## Local release

The release hooks follow the Notesplus pipeline: validate the changelog, stamp
the workspace/RPM/AppStream versions, run the host tests, and generate the RPM
changelog. They do not perform a GitHub login or push.

```sh
# Validate without changing files.
./scripts/release.sh --dry-run X.Y.Z

# Prepare 0.2.0 locally: metadata, tests, and changelogs, but no commit or tag.
./scripts/release.sh --no-tag 0.2.0

# Build the resulting RPM through the Sailfish SDK.
./build-sailfish.sh
```

For a full local release, commit the feature work first and run
`./scripts/release.sh X.Y.Z`. A tagged release requires a clean working tree;
the script creates a local release commit and `vX.Y.Z` tag, then leaves a new
`Unreleased` changelog section for the next development commit. No push is
performed automatically.

## Deploy

```sh
./deploy-sailfish.sh [rpms/harbour-opencode-companion-0.2.0-1.aarch64.rpm] [phone-wifi]
```

Copies the RPM to the phone's Downloads and triggers the on-device install
prompt over D-Bus. No root password is handled by any script.

## Protocol

Verified live against opencode server 2.4.4:

- `GET /api/info` — identity/health (also the connection test)
- `POST /api/pair` — create a short-lived, single-use pairing code
- `GET /auth/connect/{code}` — redeem a pairing code with `Accept: application/json`; returns `{token}`
- `GET /api/experimental/session/stats` — aggregate session, token, tool, and model statistics
- `GET /api/session` — session list, `{data: [...]}` envelope
- `POST /api/session` — create a session at a directory (`{"location": {"directory": …}}`)
- `PATCH /api/session/{id}` — rename (`{"title": …}`)
- `DELETE /api/session/{id}` — delete a session (and its children)
- `GET /api/session/{id}/message` — history
- `POST /api/session/{id}/prompt` — `{"text": ...}`
- `POST /api/session/{id}/agent` — `{"agent": "plan"|"build"}` (mode switch;
  the prompt body itself carries no agent — it is session state)
- `POST /api/session/{id}/model` — `{"model": {"providerID", "id", "variant"?}}`
- `GET /api/model?location[directory]=…` — chat models at a location
- `POST /api/session/{id}/compact` — queue a compaction summary
- `GET /api/session/{id}/diff` — per-file diffs of the session's turns
- `GET /api/project` — projects known to the server
- `GET /api/permission/saved?projectID=…` — saved "always allow" rules
- `DELETE /api/permission/saved/{id}` — revoke a saved rule
- `POST /api/session/{id}/interrupt` — stop the running turn
- `GET /api/event` — SSE stream (`data: {json}` frames + `: heartbeat`s)

Event vocabulary used: `server.connected`, `session.step.*`,
`session.text.*`, `session.reasoning.*`, `session.tool.*`, `session.idle`,
`session.error`. Unknown event types are counted, logged once per type and
surfaced in the feed's `unknownEvents` — never silently dropped.

Busy state: the server keeps `time.busy` / `time.idle` as transition
timestamps, so a session is busy only while its busy marker is newer than
its idle marker (`SessionTime::is_busy`). The session list additionally
tracks live agent activity from the `session.execution.*` / `session.idle`
events, which carry the sessionID of every session.

## License

MIT — see the vendored libraries for their individual notices.
