# Development

```sh
cargo fmt --all --check
cargo clippy --workspace --all-targets --locked -- -D warnings
cargo test --workspace --locked
```

The tests use temporary repositories and stand-in agents. They never call a model. They need Python, as `python3` on macOS and `python` on Windows.

`cargo run` uses your real Agency data. Give it a separate folder while developing:

```sh
AGENCY_DATA_DIR=/tmp/agency-dev cargo run
```

## Previews

On macOS, a Preview is a separate app with its own data, so you can work on Agency while using it:

```sh
./scripts/dev-preview.sh        # or `agency dev` if Agency is installed
```

Run it again after each change. Every checkout has its own Preview, with data under `~/Library/Application Support/Agency/previews/`. A Preview starts with no projects, but its agents use your normal accounts and can edit any folder you give them.

| Option | Effect |
| --- | --- |
| `--hidden` | Runs without a window. It quits after 30 minutes without a screenshot |
| `--quit-hidden` | Quits the hidden Preview |
| `--no-open` | Builds without opening |

## Screenshots

`agency screenshot` saves what the window shows, even when it is covered or hidden. An agent can use it to check its own interface changes:

```sh
agency screenshot --data-dir PREVIEW_DATA --output shot.png
agency screenshot --data-dir PREVIEW_DATA --view settings:worktrees --output settings.png
agency screenshot --data-dir PREVIEW_DATA --click 420,310 --output after-click.png
```

`dev-preview.sh` prints the `PREVIEW_DATA` path. Clicks are real, so use them only on a Preview. `agency screenshot --help` lists the views.

## Installing your build on macOS

`./scripts/install-macos.sh` builds a release and installs it. To replace `/Applications/Agency.app`, the checkout must be clean and contain the latest local `main` and `origin/main`. Use `--destination /path/Agency.app` to install any other build elsewhere.

Installing doesn't restart anything. What to restart depends on what you changed:

| Changed | Restart with | Agents |
| --- | --- | --- |
| App window | **Restart** in the banner the app shows | Keep running |
| Backend | `agency backend restart` | Keep running |
| Session host or menu-bar item | **Settings → Session host → Restart when idle** | Stop, then resume their conversations |

The installer signs with your Apple Development certificate if you have exactly one. Otherwise it signs ad hoc, and macOS may ask you to approve Keychain access again after each update. Set `AGENCY_CODESIGN_IDENTITY` to choose a certificate.

`agency --build-info` prints the commit an executable was built from.

## Opt-in tests

These need the real tools, but no model credits:

```sh
# The installed Codex CLI, against a local stand-in model
cargo test -p agency-session-host --test codex_remote -- --ignored --nocapture
# The same over the connection Windows uses
AGENCY_CODEX_TRANSPORT=websocket cargo test -p agency-session-host --test codex_remote -- --ignored --nocapture
# The Pi extension, in Node.js
cargo test --locked -p agency-agents pi_extension -- --ignored
```

The app icon is drawn by a script; see [assets](../assets/README.md).
