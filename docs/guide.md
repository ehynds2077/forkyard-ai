# Using Forkyard

## Projects

A project is one or more folders, usually Git repositories. Add one with **Add a folder**, or **+** in the sidebar. Add further folders later with **Manage folders…** in the project's menu; they apply to new sessions.

Right-click a project to mark it inactive, change its folders or delete it. An inactive project is left out of the dashboard and badges, but its agents keep running. Deleting a project removes its sessions, their history in Forkyard and the worktrees Forkyard made for them. Your folders, branches and the agents' own saved conversations stay.

A project's page has two tabs, **Todos** and **Commands**.

## Sessions

A session is one agent conversation with its own terminal. Choose **New session**, then pick a project and an agent. For Claude Code and Codex you can also pick a model and effort level.

- **Task** is optional. Without one, the agent opens at its prompt.
- **Session name** is optional. Without one, the agent names the session from your first request.
- **Create a new worktree** is on by default.

Each session has these tabs:

| Tab | What it shows |
| --- | --- |
| **Agent** | The agent's own terminal interface. **⋯ → Agent view → Chat** shows the same conversation as messages |
| **Questions** | What the agent has asked you, and your answers |
| **Changes** | The session's diff |
| **Todos** | Tasks and notes for this session |
| **Terminal** | Your own shell in the session's folder |

Use **⋯ → Split** to see two side by side. Splitting or switching tabs never starts a second agent.

### Status

| Mark | Meaning |
| --- | --- |
| Turning green ring | Working |
| Yellow dot | Waiting for you: it finished and you haven't looked yet, it has a question or a permission request, it hit an error, or it is disconnected |
| No mark | Finished and you have looked, or paused |

The dashboard lists the sessions that are **Waiting for you** first, and the macOS Dock badge counts them. **Pause session** sets a finished one aside until something new happens in it.

Forkyard has a dark **Night shift** and a light **Day shift**. Choose one in **Settings › View**, where you can also give the sidebar's projects a classic tree with triangles, and turn off the factory floor at the foot of the sidebar.

### Archiving and deleting

**Archive session** stops the agent and removes its worktree if it is clean. The branch and conversation are kept, and **Restore session** brings the worktree back. Worktrees with uncommitted, untracked or ignored files are kept for you to review.

**Delete session…** permanently removes the session's history and its worktrees, including uncommitted files. It lists them first.

Show archived sessions from the **⋯** menu beside the project list.

## Worktrees

With **Create a new worktree** on, each session gets a branch named `forkyard/<three-words>` and its own checkout of every Git repository in the project. Forkyard fetches first and starts from the latest remote commit of the base branch. A branch that exists only on your computer starts from its last commit. Uncommitted edits in your own checkout are not touched or copied.

Folders that aren't Git repositories are shared between sessions.

Set a project's usual base branch under **Worktree defaults…** in its menu. **Settings → Worktrees** lists every checkout Forkyard made, its size, and whether it is safe to remove. **Clean up with AI** opens a session that reviews the unused ones with you.

## Questions

Agents ask questions with `forkyard ask-user`, and Codex can also ask them natively. Both appear in the **Questions** tab and on the dashboard. Answers are saved, and delivered when the agent is ready for them. If you carry on in chat instead, earlier questions move to **Dismissed**.

Permission prompts from agents other than Codex are answered in the **Agent** tab's terminal.

## Reviewing changes

**Changes** has two modes:

- **Branches** shows what one branch adds since it split from another, as a pull request does.
- **Unstaged** shows uncommitted edits, including untracked files.

You can filter files, mark them as viewed, and switch between unified and split diffs. The sidebar's **Git** tab compares session branches across projects.

## Todos

Projects and sessions each have a list of todos and notes, and you can attach images to them. From a todo's **⋯** menu:

- **Start a session…** opens the new-session form with the todo as its task.
- **Send to session** gives it to an agent that is already running.

Agents can read the lists, and can claim a todo from the project for their own session. Only you can add, complete or delete items.

On macOS, other apps can add todos by opening a link:

```text
forkyard://add-todos?todos=[{"title":"Fix the login page","details":"It times out","project":"my-app"}]
```

Percent-encode the JSON. `details` and `project` are optional. A todo goes to the project with that name. If none matches, Forkyard asks which project to add it to. A link never starts an agent.

## Commands

Save the commands you run in a project, such as its dev server or tests, on the project's **Commands** tab. The toolbar's **Run** button starts the default one in the open session's folder, and its menu has the others. Agents can start saved commands, but only you can change them.

## Manager and subsessions

A **manager** is an agent that works across projects: it can list, start, message and stop other sessions. Open it from the sidebar.

Any session can also delegate if you ask it to. It can have up to five **subsessions**, each in its own worktree, and merges what they return.

## Importing a session

You can bring in a conversation you started outside Forkyard. It keeps its original folder. Only Codex conversations can be imported so far.

Press ⌘K and search for **Import a session**, or use the button on an empty dashboard. From a terminal:

```sh
forkyard open codex               # choose from a list
forkyard open codex SESSION_ID
forkyard open codex --current     # from inside the conversation
```

Exit the original terminal, then choose **Resume** in Forkyard.

## Instructions for agents

**Settings → Instructions** holds what Forkyard tells every agent. Use **Your instructions** for your own working rules, such as when to commit. Add detail as **Guide** pages, which agents open only when they need them. Rules for a single project belong in its `CLAUDE.md` or `AGENTS.md`.

Changes apply to new sessions.

## Quitting

Quitting the window leaves your agents running. To stop everything, use the menu-bar item on macOS, or run `forkyard backend stop-all`. After a reboot, open Forkyard again and the sessions that were connected resume their saved conversations.

## Keyboard shortcuts

Use Ctrl instead of Command on Windows.

| Shortcut | Action |
| --- | --- |
| Command+K | Search projects, sessions and actions |
| Command+N | New session |
| Command+Shift+N | Add a project |
| Command+T | New terminal |
| Command+Shift+D | Dashboard |
| Command+, | Settings |

In a terminal, Shift+Enter starts a new line in the agent's prompt, and holding Shift selects text when the agent has captured the mouse.
