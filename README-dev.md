# harbour-opencode-companion — development

User guide (setup, coupling the CLI with the phone): see
[README.md](README.md).

## Architecture

```
Cargo workspace
├── oc-client/          pure Rust protocol client — NO Qt, host-unit-testable
│   ├── types.rs        typed views of server objects (verified vs 2.4.4)
│   ├── sse.rs          incremental SSE framing parser
│   ├── feed.rs         event → view state machine (the chat feed)
│   ├── client.rs       HTTP + SSE client (reqwest, Basic auth)
│   └── settings.rs     ~/.config/harbour-opencode-companion/settings.json, mode 0600
├── harbour-opencode-companion/   the Sailfish binary
│   ├── bridge.rs       QObject exposed to QML as the `bridge` context property
│   ├── worker.rs       tokio worker thread: SSE loop, commands, feed state
│   └── main.rs         sailors/QmlApp bootstrap
├── qml/                Silica QML UI (Qt 5.6-safe constructs only)
├── vendor/             MIT-licensed vendored libraries (see below)
└── rpm/                spec, sailjail profile, icons
```

Threading: all IO lives on one worker thread (single-threaded tokio
runtime). QML never touches the network; it polls `bridge.status_json()` on
a timer and pulls JSON payloads when a version counter changed. Qt signals
are never emitted from foreign threads.

The Sailjail sandbox stays **enabled** with `Permissions=Internet` only.

## Security notes

- The server password is stored in `~/.config/harbour-opencode-companion/settings.json`
  with mode `0600` (directory `0700`) and is never logged or hardcoded.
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
cargo test -p oc-client
```

Dependency versions are pinned to what compiles with the SDK's rustc 1.75 —
do not bump without re-checking MSRV (the build runs `cargo build --locked`).

## Deploy

```sh
./deploy-sailfish.sh [rpms/harbour-opencode-companion-0.1.0-3.aarch64.rpm] [phone-wifi]
```

Copies the RPM to the phone's Downloads and triggers the on-device install
prompt over D-Bus. No root password is handled by any script.

## Protocol

Verified live against opencode server 2.4.4:

- `GET /api/info` — identity/health (also the connection test)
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
