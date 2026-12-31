# Development

```sh
cargo fmt --all --check
cargo clippy --workspace --all-targets --locked -- -D warnings
cargo test --workspace --locked
```

The tests use temporary repositories and stand-in agents. They never call a model. They need Python, as `python3` on macOS and `python` on Windows.

`cargo run` uses your real Forkyard data. Give it a separate folder while developing:

```sh
FORKYARD_DATA_DIR=/tmp/forkyard-dev cargo run
```

## Previews

On macOS, a Preview is a separate app with its own data, so you can work on Forkyard while using it:

```sh
./scripts/dev-preview.sh        # or `forkyard dev` if Forkyard is installed
```

Run it again after each change. Every checkout has its own Preview, with data under `~/Library/Application Support/Forkyard/previews/`. A Preview starts with no projects, but its agents use your normal accounts and can edit any folder you give them.

After the last Preview window closes, an unused backend exits after 15 seconds without a client request. The session host exits after another 15 seconds. Reopening during this time reuses any helpers still running. Open agents, terminals, mobile service and pending work keep the Preview running. Your saved Preview data stays on disk, and the installed workspace keeps its services running as usual.

| Option | Effect |
| --- | --- |
| `--hidden` | Runs without a window. It quits after 30 minutes without a screenshot |
| `--quit-hidden` | Quits the hidden Preview |
| `--no-open` | Builds without opening |

## Screenshots

`forkyard screenshot` saves what the window shows, even when it is covered or hidden. An agent can use it to check its own interface changes:

```sh
forkyard screenshot --data-dir PREVIEW_DATA --output shot.png
forkyard screenshot --data-dir PREVIEW_DATA --view settings:worktrees --output settings.png
forkyard screenshot --data-dir PREVIEW_DATA --click 420,310 --output after-click.png
```

`dev-preview.sh` prints the `PREVIEW_DATA` path. Clicks are real, so use them only on a Preview. `forkyard screenshot --help` lists the views.

## Installing your build on macOS

`./scripts/install-macos.sh` builds a release and installs it. To replace `/Applications/Forkyard.app`, the checkout must be clean and contain the latest local `main` and `origin/main`. Use `--destination /path/Forkyard.app` to install any other build elsewhere.

Installing doesn't restart anything. What to restart depends on what you changed:

| Changed | Restart with | Agents |
| --- | --- | --- |
| App window | **Restart** in the banner the app shows | Keep running |
| Backend | `forkyard backend restart` | Keep running |
| Session host or menu-bar item | **Settings → Session host → Restart when idle** | Stop, then resume their conversations |

The installer signs with your Apple Development certificate if you have exactly one. Otherwise it signs ad hoc, and macOS may ask you to approve Keychain access again after each update. Set `FORKYARD_CODESIGN_IDENTITY` to choose a certificate.

`forkyard --build-info` prints the commit an executable was built from.

The release scripts set `FORKYARD_RELEASE_BUILD=1` at compile time for packaged downloads. Local builds, Previews, and attached viewers skip scheduled update checks and never install public builds over themselves. **Settings → About** can still look up a release. The existing on-disk build watcher handles source installs.

The Mac updater expects a GitHub release tagged `vX.Y.Z` with a `Forkyard-X.Y.Z-macos.zip` asset and a SHA-256 digest. It checks both app signatures against the installed Developer ID team, verifies notarization and reads both executables' build metadata. A DMG-only release links to the release page for manual installation.

To test replacement with local artifacts, set `FORKYARD_TEST_OLD_APP` to an earlier Forkyard.app, `FORKYARD_TEST_MAC_ZIP` to a notarized ZIP and `FORKYARD_TEST_VERSION` to its version without the leading v. Run `cargo test -p forkyard-desktop --bin forkyard signed_update_preserves_preview_session_host -- --ignored`. The test works on copies in a disposable Preview workspace.

## Opt-in tests

These need the real tools, but no model credits:

```sh
# The installed Codex CLI, against a local stand-in model
cargo test -p forkyard-session-host --test codex_remote -- --ignored --nocapture
# The same over the connection Windows uses
FORKYARD_CODEX_TRANSPORT=websocket cargo test -p forkyard-session-host --test codex_remote -- --ignored --nocapture
# The Pi extension, in Node.js
cargo test --locked -p forkyard-agents pi_extension -- --ignored
```

The app icon is drawn by a script; see [assets](../assets/README.md).

## Landing page

The landing page uses Astro and Node 24. Run `npm ci` and `npm run dev` in
`site/` to preview edits. Run `sh scripts/build-site.sh` from the repository
root for a production build in `target/site`. Set `SITE_URL` to the full URL,
including any path prefix, to test a different host.

The tour imports the README [screenshots](images). During the build Astro
checks the latest public GitHub release for both installers. If either is
missing or the build is offline, both buttons lead to the releases page.
Run `node --test` in `site/` to check the download links.

The [Pages workflow](../.github/workflows/pages.yml) deploys the public
`site` branch when it changes. After a successful desktop release it builds
the site from public `main` to pick up the latest downloads.
