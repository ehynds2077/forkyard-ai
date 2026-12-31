<p align="center">
  <img src="assets/forkyard-icon.png" width="128" alt="">
</p>

<h1 align="center">Forkyard</h1>

<p align="center">
  Run several coding agents at once, each in its own Git worktree, and see from one dashboard which of them need you.
</p>

<p align="center">
  <a href="https://github.com/ehynds2077/forkyard-ai/releases/latest"><b>Download for macOS or Windows</b></a> ·
  <a href="docs/guide.md">Guide</a> ·
  <a href="docs/architecture.md">Architecture</a>
</p>

![The dashboard factory floor with agents at their desks, waiting for a reply or resting after a finished task](docs/images/dashboard.png)

Forkyard runs the real command-line tools, with your existing logins: **Codex**, **Claude Code**, **OpenCode**, **Pi** and **Antigravity**. It is a native app written in Rust, with no web view.

## What it does

**Agents work in parallel.** Every session gets its own branch and checkout, so agents don't overwrite each other's work. They run in a background service, so quitting or updating the app doesn't stop them.

**Questions come to you.** When an agent needs a decision, its session moves to the top of the dashboard. Answer when you're ready, and the agent picks up from there.

![Choosing which results the keyboard shortcut should show before sending a reply to the agent](docs/images/question.png)

**Coordinate a workflow.** Give two agents the same brief, compare their results and choose which change to keep. The [workflow editor](docs/guide.md#workflow-editor) lets you try the steps before running them in your project.

![A workflow run with Codex and Claude Code trying two approaches to keyboard search](docs/images/workflow.png)

**Review before you merge.** Compare branches file by file, as you would in a pull request.

![The changes an agent made, as a file list and a diff](docs/images/changes.png)

**Land work in order.** The merge queue merges finished work, runs your tests on the result, pushes it and can deploy it. Conflicts and failing checks go back to the agent that wrote the code.

![The project's merge queue showing three finished submissions and their commits](docs/images/merge-queue.png)

**And also:**

- Keep todos and notes for each project, and start a session from a todo.
- Save commands such as your dev server or tests, and run them from the toolbar.
- Follow sessions and answer questions from your iPhone, with a [companion app](ios/README.md) you build in Xcode.

## Install

Forkyard is early software. macOS is the main platform, Windows is a preview, and Linux is not tested.

You need Git and at least one agent CLI, installed and signed in:

| Agent | Version |
| --- | --- |
| [Codex](https://learn.chatgpt.com/docs/app-server) | 0.163 or later |
| [Claude Code](https://code.claude.com/docs) | |
| [OpenCode](https://opencode.ai/docs/) | |
| [Pi](https://github.com/earendil-works/pi) | 1.5.2 or later |
| [Antigravity CLI](https://antigravity.google/docs/cli/reference/) (`agy`) | 1.5.4 or later |

Then download Forkyard from the [latest release](https://github.com/ehynds2077/forkyard-ai/releases/latest).

### macOS

Double-click the Mac `.zip` or `.dmg` and drag Forkyard to Applications. It runs on Apple silicon and Intel Macs.

Signed Mac releases with the updater check GitHub when you open Forkyard and every six hours after that. When a newer ZIP is ready, choose **Restart & Update** or **Later**. Agents and terminals keep running. **Settings → About** lets you check manually, finish a deferred update or turn off automatic checks and downloads. If you installed v0.4.2 or earlier, download a newer version once to get the updater.

Older downloads may lack Apple notarization. If macOS says it can't verify the developer, look for a newer signed download on the [releases page](https://github.com/ehynds2077/forkyard-ai/releases).

### Windows

Windows 10 version 1809 or later, or Windows 11. Extract the `.zip` to a folder you want to keep, and open `forkyard.exe`. It isn't signed, so SmartScreen may warn you: choose **More info → Run anyway**. See [Windows](docs/windows.md) for current limits.

Windows releases show an alert with a link to the new download. Close the window and extract the new ZIP to update.

### From source

You need [Rust](https://rustup.rs) 1.95 or later. On macOS you also need Xcode's command line tools (`xcode-select --install`). From a clean checkout of `main`, run:

```sh
./scripts/install-macos.sh
```

It installs `/Applications/Forkyard.app` and adds the `forkyard` command to `~/.local/bin`. On Windows, use [the PowerShell script](docs/windows.md#from-source). To try Forkyard without installing it, use `cargo run`.

## First session

1. Choose **Add a project** in the sidebar. Pick a Git repository, or name a new project.
2. Press **Command+N** (Ctrl+N on Windows), choose an agent, and describe a task. Leave the task blank to start at the agent's own prompt.
3. Follow it in the **Agent** tab, then review its work in **Changes**.

Agents use your own accounts, so running them uses your plan or API credits.

## Documentation

- [Using Forkyard](docs/guide.md): sessions, worktrees, questions, todos, commands and settings
- [Merge queue](docs/merge-queue.md): landing and deploying agents' work
- [Windows](docs/windows.md): setup and current limits
- [iPhone companion](ios/README.md): building, pairing and notifications
- [Architecture](docs/architecture.md): how the pieces fit, and where data is stored
- [Development](docs/development.md): building, previewing and testing changes

## License

[MIT](LICENSE)
