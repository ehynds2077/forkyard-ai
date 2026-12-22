# Architecture

Forkyard is three processes, so that agents outlive the window and most updates:

| Process | Owns | Stops when |
| --- | --- | --- |
| **Desktop app** | The window, layouts and drafts | You quit it |
| **Backend** | Projects, sessions, questions, todos, the merge queue and the phone connection | `forkyard backend stop` |
| **Session host** | Agent processes, terminals and, on macOS, the menu-bar item | `forkyard backend stop-all`, or Stop in the menu bar |

The app starts the other two when needed. Restarting the backend leaves agents running; replacing the session host stops them, and they resume their saved conversations afterwards. [Backend](backend.md) covers startup, updates and the protocol between them.

## Crates

`crates/` has one crate per process:

| Crate | Responsibility |
| --- | --- |
| `forkyard-desktop` | The desktop app (egui), the `forkyard` command, and the entry point of all three processes |
| `forkyard-backend` | The backend, including the merge queue and the phone server |
| `forkyard-session-host` | The session host: agent processes, terminals, the Codex connection and conversation history |

`crates/shared/` has what they have in common:

| Crate | Responsibility |
| --- | --- |
| `forkyard-protocol` | The messages the processes send each other, and the clients that send them |
| `forkyard-core` | Projects, sessions, questions, todos and the saved workspace |
| `forkyard-git` | Repositories, worktrees and diffs |
| `forkyard-agents` | One adapter per agent: launch settings, hooks and transcripts |
| `forkyard-menubar` | The macOS menu-bar item, and receiving `forkyard://` links |
| `forkyard-pairing` | Pairing cryptography shared with the iPhone app |

The backend and the session host never depend on each other, only on `shared/`. `forkyard-desktop` depends on both because there is one executable: the app starts it again with `--backend` or `--session-host`.

## How agents connect

Each agent runs its own CLI in a real terminal. Forkyard follows along without replacing it:

- **Codex** runs with a private app-server for each session. The terminal and Forkyard both connect to it, over a Unix socket on macOS and an authenticated loopback WebSocket on Windows.
- **Claude Code, OpenCode, Pi and Antigravity** report activity through hooks or an extension, and Forkyard reads their saved transcripts.

[Coding-agent adapters](coding-agent-adapters.md) explains how to add another.

Agents talk back by running `forkyard` commands, such as `forkyard ask-user`, in their shell. Each session gets a token of its own, and the backend checks what that session is allowed to do. `forkyard commands` lists them.

Claude Code and Codex are launched with permission to run exactly these commands without asking. Nothing else is pre-approved. Forkyard changes two things in your global configuration: it adds `rules/forkyard.rules` to your Codex home, which also applies to Codex sessions outside Forkyard, and it marks its own worktree folder as trusted in Claude Code.

## Where data is stored

Everything is in `~/Library/Application Support/Forkyard` on macOS and `%LOCALAPPDATA%\Forkyard` on Windows. Set `FORKYARD_DATA_DIR` to use another folder.

| Path | Contents |
| --- | --- |
| `workspace.json` | Projects, sessions, questions, todos and the merge queue |
| `settings.json` | Defaults for new sessions, and [MCP server scopes](coding-agent-adapters.md#mcp-server-scopes) |
| `instructions/` | Your edits to agent instructions |
| `sessions/<id>/` | Event history, terminal logs and hook files |
| `worktrees/<repository>/<three-words>/` | Session checkouts |
| `merge-queue/` | The queue's own clones |
| `todo-images/` | Images attached to todos |
| `manager/` | The manager's working folder |
| `viewers/` | Window layouts |
| `backend/`, `session-host/` | Connection details, and copies of the running executables |

Logs and history stay on your computer and can contain your code and conversations. One backend owns a data folder at a time. Don't sync the folder between computers, or use one repository from two data folders at once.
