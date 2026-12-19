# Agency

A native desktop app for running several coding agents at once. Each agent works in its own Git worktree, and one dashboard shows which are working, which are finished and which need an answer from you.

Agency runs the real command-line tools, with your existing logins: **Codex**, **Claude Code**, **OpenCode**, **Pi** and **Antigravity**. It is written in Rust, with no web view.

## What it does

- **Parallel sessions.** Every session gets its own branch and checkout, so agents don't overwrite each other's work.
- **One dashboard.** Questions, permission requests and errors from every project are in one place, with a count on the macOS Dock icon.
- **Agents keep running.** They live in a background service, so quitting or updating the app doesn't stop them.
- **Review changes.** Compare branches file by file, as you would in a pull request.
- **Merge queue.** Finished work is merged, checked with your tests, pushed and optionally deployed. Conflicts and failing checks go back to the agent that wrote the code.
- **Todos and commands.** Keep a task list per project, start a session from a todo, and run your dev server or tests from the toolbar.
- **iPhone companion.** Follow sessions and answer questions from your phone. You build it yourself in Xcode.

## Platforms

Agency is early software, and you build it from source.

| | |
| --- | --- |
| macOS | The main platform |
| Windows 10 (1809 or later) and 11 | Preview. See [Windows](docs/windows.md) |
| Linux | Not tested |

## Install

You need [Rust](https://rustup.rs) 1.95 or later, Git, and at least one agent CLI, installed and signed in:

| Agent | Version |
| --- | --- |
| [Codex](https://learn.chatgpt.com/docs/app-server) | 0.163 or later |
| [Claude Code](https://code.claude.com/docs) | |
| [OpenCode](https://opencode.ai/docs/) | |
| [Pi](https://github.com/earendil-works/pi) | 1.5.2 or later |
| [Antigravity CLI](https://antigravity.google/docs/cli/reference/) (`agy`) | 1.5.4 or later |

On macOS you also need Xcode's command line tools (`xcode-select --install`). Then run this from a clean checkout of `main`:

```sh
./scripts/install-macos.sh
```

It builds a release, installs `/Applications/Agency.app`, and adds the `agency` command to `~/.local/bin`. To try Agency without installing it, use `cargo run`.

## First session

1. Choose **Add a folder** in the sidebar and pick a Git repository.
2. Press **Command+N** (Ctrl+N on Windows), choose an agent, and describe a task. Leave the task blank to start at the agent's own prompt.
3. Follow it in the **Agent** tab, then review its work in **Changes**.

Agents use your own accounts, so running them uses your plan or API credits.

## Documentation

- [Using Agency](docs/guide.md): sessions, worktrees, questions, todos, commands and settings
- [Merge queue](docs/merge-queue.md): landing and deploying agents' work
- [Windows](docs/windows.md): setup and current limits
- [iPhone companion](ios/README.md): building, pairing and notifications
- [Architecture](docs/architecture.md): how the pieces fit, and where data is stored
- [Development](docs/development.md): building, previewing and testing changes

## License

MIT
