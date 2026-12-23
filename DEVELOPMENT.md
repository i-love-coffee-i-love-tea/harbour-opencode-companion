# Development notes

Commands and architecture: [README-dev.md](README-dev.md). This file
records the platform-specific traps that this project learned the hard
way — things that look wrong or read like accidents but are deliberate.

## Spec / RPM traps (`rpm/harbour-opencode-companion.spec`)

- rpm expands macros even inside comment lines. Never write a macro
  (anything with a percent sign) in spec prose comments.
- Percent signs in scriptlets must be doubled (`%%H:%%M:%%S` in
  `date` formats).
- sfdk injects its auto-debuginfo blocks at the `# >> macros` markers,
  so custom defines such as `__provides_exclude_from` must stay outside
  those marker pairs or rpm reports a "second %install".
- Keep cargo at `-j1` with `RUSTFLAGS=-C link-arg=-Wl,--as-needed`
  (harbour-notesplus pattern): parallel cargo through sb2's pseudo is
  implicated in CI deadlocks, and `--as-needed` drops the spurious
  Qt5Widgets dependency at link time.
- Do not `find target/` in `%install`: walking 100k+ files through
  sb2-pseudo hangs for an hour on CI runners. The spec probes the two
  deterministic `target/<rust-triple>/release/` paths instead.
- The timestamped `=== phase ===` markers in `%build`/`%install` exist
  so a hung CI job immediately shows which phase it hangs in. Keep them.

## CI (`.github/workflows/release.yml`)

- A pushed signed tag builds aarch64, armv7hl and i486 in the Sailfish
  SDK docker image (cached by digest; a healthy run is 10–15 minutes),
  then creates the GitHub Release with `sha256sums.txt`.
- Cross-compilation in sb2 runs at native speed — a slow build means a
  hang, not emulation.
- The OpenRepos publish step is gated behind the `OPENREPOS_PUBLISH`
  repo variable plus both secrets; see AGENTS.md.

## i18n

- Every translatable string is extracted from `qml/` into
  `translations/*.ts` by `lupdate`, driven by
  `harbour-opencode-companion.pro`. That `.pro` exists **only** for the
  linguist tools — the app itself is built with cargo.
- Regenerate after UI string changes. Qt 5.6 linguist lives in the SDK
  build-engine container on the dev machine (install once:
  `zypper -n install qt5-qttools-linguist` inside
  `sailfish-sdk-build-engine_gobuki`):

  ```sh
  rsync -az --exclude target --exclude rpms --exclude .git ./ \
      laptop:~/SailfishWorkspace-opencode/
  ssh laptop docker exec -w /home/gobuki/SailfishWorkspace-opencode \
      sailfish-sdk-build-engine_gobuki \
      lupdate harbour-opencode-companion.pro
  # fill the new <translation type="unfinished"> entries by hand, then:
  ssh laptop docker exec -w /home/gobuki/SailfishWorkspace-opencode \
      sailfish-sdk-build-engine_gobuki \
      lrelease translations/harbour-opencode-companion_de_DE.ts
  ```

- The compiled `.qm` files are committed and installed to
  `/usr/share/harbour-opencode-companion/translations/` (spec
  `%install`). `main.rs` loads them at startup via a `cpp!` shim that
  parents the `QTranslator` to the application object — do **not** use
  sailors' `QmlApp::install_default_translator()` (its translator is a
  stack local and dangles → use-after-free on the next retranslate).
- New language: add
  `translations/harbour-opencode-companion_<locale>.ts` to `TRANSLATIONS`
  in the `.pro`, run lupdate (the locale comes from the file name),
  translate, lrelease, commit both files. No code change needed — the
  loader tries the full locale (`de_DE`) then the bare language (`de`).
- Strings the server provides (statuses, tool actions, model names) are
  deliberately not wrapped in `qsTr()`; only client-synthesised text.

## Device debugging

- SSH alias `phone-wifi`. The app writes a `qtlog.txt` next to its
  `settings.json` (qmake-level Qt messages, readable without root):
  direct SSH launches under `~/.config/harbour-opencode-companion/`,
  sailjail launches under the app's private home in
  `~/.local/share/harbour-opencode-companion/`.
- Test server: `opencode serve` 2.4.4 on the dev machine; its port comes
  from `~/.config/opencode/service.json` and changes on every restart
  (why the app's address field stays editable and pairing exists).
- `pkill -f` self-matches inside `ssh '…'` command lines — use bracket
  patterns like `pkill -f "watch-ci[7]"` in helper scripts.
