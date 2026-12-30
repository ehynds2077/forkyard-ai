# Using Forkyard

Use **Back** and **Forward** in the top bar to revisit projects, sessions, and other views in the current window. Opening a different view after going back clears the forward history. Switching tabs within a project or session doesn't add a step.

Open an extension from **⋯** beside Forkyard and click the star in its header
to add it below **Dashboard** in the sidebar. Favorites appear in menu order
and stay there when you reopen Forkyard. Click the star again to remove the
shortcut.

## Projects

A project is one or more folders, usually Git repositories. Add one with **+** in the sidebar. **Existing folder** adds a folder you already have. **New project** asks for a name and makes the folder for you, with a new Git repository and an empty first commit. It goes where most of your projects are, or in `~/Projects` if you have none; change **Location** to put it elsewhere. Add further folders later with **Manage folders…** in the **⋯** menu at the top of the project's page; they apply to new sessions.

To keep two apps in one repository separate, add the same **Existing folder** twice. Give each project a different **Base branch**, such as `web/develop` and `mobile/develop`. You can choose a local or fetched remote branch. New worktrees start from that branch, and the project's merge queue initially targets it. Use **Worktree defaults…** to save the app's stable branch as a favorite. Adding a project leaves your checkout alone. Sessions without a worktree share the folder and its checked-out branch.

A project's app icon is shown beside its name in the sidebar. Forkyard looks for one in the project's folders: an Xcode icon set, an `.icns` file, an Android launcher icon, an image named like `icon` or `app-icon`, then a website's touch icon, favicon or logo. It looks again every ten minutes, so an icon added later appears by itself. Right-click the project and choose **Change icon…** to pick another icon from the project, use an image or SVG of your own, or show none.

Right-click a project to rename it, change its icon, mark it inactive, change its folders or delete it. Renaming changes only the name Forkyard shows: the project's folder keeps its own. An inactive project is left out of the dashboard and badges, but its agents keep running. Deleting a project removes its sessions, their history in Forkyard and the worktrees Forkyard made for them. Your folders, branches and the agents' own saved conversations stay.

A project's page has three tabs, **Todos**, **Commands** and **Merge queue**.
The [merge queue](merge-queue.md) tab counts active, waiting and blocked
submissions. The count disappears when the queue is empty.
While a merge runs, a purple Git icon appears on the project's sidebar row.
Hover over the project name to see the current step.

Choose **Project overview** from the **⋯** menu beside Forkyard or search
for it with ⌘K (Ctrl+K on Windows). This built-in extension shows one active
project at a time. Select a session count to filter the agent breakdown and
list, then open a session from a row. The activity strip shows the last five
minutes in ten-second steps. Gaps mean the view had no reading. Choose
**Session tree** to see which sessions started subsessions.

The open todo count excludes notes, completed items and tasks already assigned
to sessions. The merge queue count includes blocked work. See the
[extensions plan](extensions.md) for the proposed SDK.

## Performance and token usage

Open either dashboard from **⋯** beside Forkyard or search by name with
⌘K (Ctrl+K on Windows). Choose a session row to open the conversation.

**Performance** samples CPU and resident memory while the view is open.
Choose one or five minutes and hover over either chart to compare both
readings at the same time. Sort running agents by CPU or memory, or choose
**All processes › Process tree** to expand or collapse their children.
100% CPU means one busy core. An agent includes its child processes.
Separate terminal tabs appear under **All processes**. Resident memory can
include shared pages in more than one process.

**Tool activity** lists active and recent tool calls in the last 512 KiB of
each running agent's event log. Counts cover that part of the log. The view
omits arguments and output. **Storage** measures selected folders on demand
and shows free space on the volume holding Forkyard's data. Shared files can
count toward multiple folders. See **Settings › Worktrees** for individual
checkouts.

**Token usage** shows the remaining percentage and reset time for each
reported account window, such as five hours or a week. Select a provider's
name to filter sessions, or select a window to see **Limit history**. An expired
window waits for a new report. A dash means there is no reading.

**Session context** shows how much of the model's window a conversation uses.
Choose **Highest use** to find conversations closest to filling it. Select a
small graph to inspect up to 32 recent readings from the session log. They
are spaced by reading, oldest first. Hover for exact token counts and changes,
pinch to zoom and drag to pan. Double-click to reset. Choose **Open session**
to continue working. **Token counts** shows totals across requests and the
last request when the provider reports them.

**Limit history** plots up to an hour of reported account usage. With a known
reset time and at least three recent reports spanning ten minutes, Forkyard can
estimate whether rising usage will reach the limit before the reset. It assumes
the same pace continues. A reset, falling usage or a gap over ten minutes starts
a new series. Each dashboard samples only while open and keeps its charts in
memory.

- **Codex** uses the [local app server](https://developers.openai.com/codex/app-server/)
  for account limits and live context. Saved readings can come from the end
  of the linked conversation's local log. An older session host can show the
  Codex server's resource use under Session host. Restart the host from
  **Settings › Session host** when your sessions are idle for full attribution
  and live context.
- **Claude Code** shares context through its [status line](https://code.claude.com/docs/en/statusline).
  Start or resume a Claude session in Forkyard and send a prompt. Eligible
  plans can report five-hour and weekly limits after a reply. Forkyard passes
  the original input to your personal status command and keeps its output.
  Project status lines and disabled or unreadable settings are left alone.
  **Last input** uses the most recent recorded input, including cached tokens,
  when no status report exists. It does not predict an account limit.
- **Pi** can report estimated context (≈) and last-call tokens. **OpenCode**
  can report last-call tokens. Other values appear only when available.

## Workflow editor

Open **⋯ → Workflow editor** in the sidebar or search for it with ⌘K
(Ctrl+K on Windows). The workflow name opens the list of saved designs and
templates. **Feature delivery** starts with three parallel agents, a join,
a review and human sign-off. **Test & triage** splits after a saved check.

### Try a rehearsal

Choose **Rehearse**. Nothing launches or changes in your project. Pause to
choose a running step, then **Pass now** or **Simulate failure**. Try failing
**Run checks** in **Test & triage** to see the investigation path light up.
A human checkpoint waits for **Approve** or **Reject**. Choose **Back to
editor** to leave the simulation.

### Build a workflow

- Click or drag steps from the bottom bar. Drag a right port onto another
  step to connect it. You can also click the port and then the destination.
  Select a step to configure it. In **Connections** you can remove a wire,
  choose an existing destination or create a connected step. **More** holds
  Duplicate and Delete.
- Start with one **Trigger**. The available trigger is **Manual task**.
  Choose **Run live…** to enter a task or pick a project to-do. Assigning
  a to-do by itself won't start a run. Enter a **Sample task** in the trigger
  inspector to try task-based conditions during rehearsal.
- An output can feed several parallel steps. Add a join to wait for all
  active paths.
- Drag empty space to pan, pinch to zoom and double-click the background
  to fit. Shift-click steps or Shift-drag a box for a group. Use ⌘D to
  duplicate, Delete to remove, ⌘Z to undo and ⇧⌘Z to redo. Use Ctrl in
  place of ⌘ on Windows. **Arrange** lays out steps in dependency order.
- Choose **Edit** to rename, duplicate or share the design as JSON. Review
  the prompts before sharing. Importing creates a draft. Choose saved
  commands and presets available in the destination project.
- **Save** keeps the layout and settings in the chosen project. You can save
  unfinished designs. The editor checks the connections again before running.

### Set a condition

Select **Condition** and choose **Check step**. This sets the incoming wire.
Pick a rule for that step and set its **Yes** and **No** destinations.
The upper green port is Yes. The lower red port is No. **Swap paths**
exchanges the two destinations.

- Check the trigger's task text, a command's exit status, an approval
  decision, or the outcome of an agent step. Commands discard their output.
- For an agent you can also check the handoff text or a named output field.
  For example, add a number field called `score` to the agent. Select
  **Field · score**, choose **Greater than**, then enter `80`. Text and list
  matches are case-sensitive.
- Existing conditions check for success. A rule checking an outcome routes
  a failure immediately. A rule checking an agent's output needs a completed
  handoff, so retry a failed step or cancel the run.

### Choose where agents work

Try **Shared workspace** for one branch or **Compare two builds** for
alternatives. Replace the example paths with small areas of your project.
Select an agent and choose its **Agent mode**. Expand **File access** to
choose the worktree and paths for a reader or scoped worker.

- **Lightweight** clarifies a task, summarizes a handoff or makes a decision.
  The output stays on the step. No agent session or checkout is created.
- **Reader** gets a snapshot of selected files in an upstream **Worktree**.
- **Scoped worker** can also propose full text replacements and new files
  under **Read & write**. Forkyard checks the proposed paths and the original
  file contents before applying changes. No file deletions or shell commands.
- **Private worker** starts a normal, interactive session in its own
  worktree. Existing designs keep this behavior. Choose this mode for
  open-ended coding, larger changes and tools.

One-shot modes use Codex or Claude Code in a temporary directory with
restricted tools. This depends on your installed CLI and isn't an OS sandbox.
For a direct request without local provider tools, open **Advanced**, enable
**Direct API** and choose a preset with an API model. This uses **separate API billing**.
The backend needs `OPENAI_API_KEY` or `ANTHROPIC_API_KEY` in its environment.
A failed request never switches providers or billing modes. The default
time limit is five minutes.

The task is always included. **Inputs** can include every upstream handoff,
only particular steps or fields, or just the original task. To return
structured data, expand **Output**, choose **+ Add field**, enter a name
and pick **Text**, **Number**, **Yes / no** or **List**. Lists contain text
items. Invalid output fails the step before edits are applied.
Select a node to see indirect data links in violet and workspace links in teal.

### Share a branch or compare alternatives

- Create a **Worktree** from the project's primary repository, an explicit
  base branch or another workspace's committed tip. Each tree has a paused
  owner under the run for inspection and cleanup. Forking excludes dirty edits.
- Connect two agents to the same tree. Give them separate writable files
  or folders, such as `src/ui` and `src/api`. Both may read a shared file.
  Paths are comma or newline separated and relative to the checkout.
  Forkyard sends the selected readable and writable files to the provider.
  Check for secrets first. Each snapshot can include up to 128 UTF-8 files
  totaling 256 KiB. Symlinks and paths beginning with .git or .env are refused.
- Overlapping writes or a read during a write reserve the paths. **Wait**
  lets you queue a launch, **Ask** prompts before queuing, and **Deny** blocks
  queuing. A queued launch runs as soon as the reservation clears. These rules
  coordinate workflow steps. Outside editors and terminals can still change files.
- Add a **Join** before reviewing a shared branch. **Checkpoint** stages
  and commits all changes, including untracked files Git would normally add,
  after confirmation. Its step name becomes the commit message.
- For competing implementations, give each its own tree and checkpoint.
  Connect both to **Compare**. Review the diff summaries and handoffs, then
  select the branch to pass to a command or merge step. A merge from a
  comparison or checkpoint stops if the reviewed commit changes. Both
  branches stay available. **Archive after landing** applies to an idle, clean
  tree at the landed commit when a merge finishes the run.

### Run with your project

Choose **Run live…** and type a task or copy one from a project to-do.
**Start run** records the task and a snapshot of the saved workflow.
Select ready steps to launch them individually. Several can run in parallel.

- **Private worker** creates a worker in a separate worktree. Open the session to
  review it, then record success or failure and a handoff. An idle session
  stays pending until you decide. Subsequent agents receive the task, upstream
  results and branch names. A join collects results and leaves branches separate.
- **Command** shows the saved command before running it in the project checkout
  or the selected upstream workspace. Use non-interactive checks that
  finish on their own. Forkyard uses `/bin/sh` or Windows `cmd.exe` and records
  the exit status. Command output is discarded.
- **Approval** waits for a decision. **Merge queue** requires you to select
  **Enqueue merge** to submit an agent's committed changes. The step tracks
  the queue through landing or blockage. **Note** records text in this run.
- If the backend loses track of an attempt, inspect the session, command or
  queue before confirming failure. Forkyard never relaunches it on its own.
  Cancelling a run discards late one-shot results. An API request may still
  complete and incur usage. Sessions, commands and queue
  jobs already started continue.

### Follow a run

In the project sidebar, each active workflow has a row with a branching icon,
its name and the task. Click the name to open **Overview**. Select a step
to see its instructions, branch and handoff, or switch to **Canvas** to
follow the connections. **Needs outcome** means the workflow is waiting for
you to record the result. Use **Back** to return from a session to its run.

Expand the arrow beside the run to see its agents and earlier attempts.
If a step still has the default name **Agent**, the first line of its
instructions supplies a short label. Give the step an explicit name to
choose your own label.

Finished or cancelled runs with quiet agents fold into **Past runs**.
An agent that is still working or needs attention keeps its run visible.
Folding leaves sessions and worktrees intact. You can still manage individual
sessions from their menus. The workflow editor's **Runs** menu retains
the eight most recent runs plus older runs with unarchived agents.

## Sessions

A session is one agent conversation with its own terminal. Choose **New session**, then pick a project and an agent. For Claude Code and Codex you can also pick a model and effort level.

To keep an agent with its model and effort, choose **Save as preset** under them and give it a name, such as "Opus · medium". Presets then head the dialog: choose one to start with all three at once, or **Custom** to pick them yourself. **Remove** forgets the chosen preset. Settings › General can make a preset the one new sessions start with.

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

These **⋯** actions are in the menu at the top right of the window. Splitting, moving or switching tabs never starts a second agent.

To see two tabs at once, drag one to an edge of the pane: it moves into a new split on that side. Drop a tab in the middle of another split, or in its row of tabs, to move it there, and drag along the row to reorder it. Press **Esc** to cancel a drag. A tab is only ever in one split, and a split closes when its last tab leaves. **⋯ → Split** moves the open tab without dragging. Each split has its own **⋯** for its view, where **Close this split** gives its tabs to the split beside it. New terminals open in the split you used last.

### Status

| Mark | Meaning |
| --- | --- |
| Turning green ring | Working |
| Yellow dot | Waiting for you: it finished and you haven't looked yet, it has a question or a permission request, it hit an error, or it is disconnected |
| Blue ring in the sidebar, blue dot on Dashboard | Lounging. The agent has finished and you've read its latest turn. |
| No mark | Paused or archived |

The factory floor on **Dashboard** shows one character per active agent. Agents at computers are working. Those by the railing are waiting for you. An agent that asks a question while it keeps working stays at its computer with a question mark. Hover over a character to see the session, project and activity. Click it to open the conversation.

When you open a finished session, its yellow dot becomes a blue ring in the sidebar. The agent takes an armchair and the session moves to **Lounging** on the dashboard. Click the seated agent to return to the conversation. When work resumes, the agent goes back to its desk.

The dashboard lists the sessions that are **Waiting for you** first. The macOS Dock badge and the yellow badge on **Dashboard** in the sidebar count them. Both disappear when nobody is waiting. The number in the green ring shows how many agents are working. **Pause session** sets a finished one aside until something new happens in it.

Forkyard has a dark **Night shift** and a light **Day shift**. Choose one in **Settings › View**, where you can also give the sidebar's projects a classic tree with triangles, change the size of the badges on **Dashboard**, and turn off the factory floor at the foot of the sidebar.

### Archiving and deleting

**Archive session** stops the agent and removes its worktree if it is clean. The branch and conversation are kept, and **Restore session** brings the worktree back. Worktrees with uncommitted, untracked or ignored files are kept for you to review.

**Delete session…** permanently removes the session's history and its worktrees, including uncommitted files. It lists them first.

Show archived sessions, or inactive projects, from the filter button above the project list.

## Worktrees

With **Create a new worktree** on, each session gets a branch named `forkyard/<three-words>` and its own checkout of every Git repository in the project. Forkyard fetches first and starts from the latest remote commit of the base branch. A branch that exists only on your computer starts from its last commit. Uncommitted edits in your own checkout are not touched or copied.

Folders that aren't Git repositories are shared between sessions.

Set a project's usual base branch under **Worktree defaults…** in its menu. **Settings → Worktrees** lists every checkout Forkyard made, its size, and whether it is safe to remove. Each one is checked as the list loads, so you can remove a worktree as soon as its own check is done, and several in a row. **Clean up with AI** opens a session that reviews the unused ones with you.

## Questions

Agents ask questions with `forkyard ask-user`, and Codex can also ask them natively. Both appear in the **Questions** tab and on the dashboard. Answers are saved, and delivered when the agent is ready for them. If you carry on in chat instead, earlier questions move to **Dismissed**.

Permission prompts from agents other than Codex are answered in the **Agent** tab's terminal.

## Reviewing changes

**Changes** has two modes:

- **Branches** shows what one branch adds since it split from another, as a pull request does.
- **Unstaged** shows uncommitted edits, including untracked files.

You can filter files, mark them as viewed, and switch between unified and split diffs. The sidebar's **Git** tab compares session branches across projects.

## Todos

Projects and sessions each have a list of todos and notes, and you can attach images to them. Click the line with the yellow **+** at the top of a list to add one: **Enter** adds a todo, and **Add note** keeps what you typed as a note. Point at a todo to show its **⋯** menu, or right-click it. From that menu:

- **Start a session…** opens the new-session form with the todo as its task. A todo on the project's list moves to the new session's list when the session starts.
- **Send to session** gives it to an agent that is already running.

You can also drag a todo from a project's list onto one of the project's sessions in the sidebar. The todo moves to that session's list, and its agent is asked to look at it. The session has to be ready for a message. Drop the todo on the project itself to start a new session for it: the new-session form opens as it does from **Start a session…**, so you still choose the agent.

A list can be divided into sections, such as **Infrastructure** or **Urgent**. **Add section** under the list adds one, and each list has its own.

- Drag a todo or a note onto a section's heading, or to a place among its items, to file it there. **Move to section** in the item's **⋯** menu does the same. Dropping an item above the first heading takes it out of every section.
- Click a heading to fold its section. Each window remembers what it has folded.
- Drag a heading to move the section with everything in it.
- The **+** on a heading adds a todo straight into the section. Its **⋯** menu renames or deletes it. Deleting a section keeps its items: they move to the top of the list.

A todo that a session takes from the project leaves its section, because the session's list has sections of its own. If the session is archived before the todo is done, the todo goes back under the section it came from.

Agents can read the lists, including the section each item is under, and can claim a todo from the project for their own session. Only you can add, complete or delete items, and only you change sections.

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

You can bring in a local Claude Code or Codex conversation you started outside Forkyard. It keeps its original working folder and history.

Press ⌘K and search for **Import a session**, or use the button on an empty dashboard. Choose an agent from **All agents**, search by name, folder, or session ID, then choose **Open in Forkyard**. You can also import from a terminal.

```sh
forkyard open claude              # choose from a list
forkyard open claude SESSION_ID
forkyard open claude --current    # from inside the conversation

forkyard open codex               # choose from a list
forkyard open codex SESSION_ID
forkyard open codex --current     # from inside the conversation
```

If you use a custom `CLAUDE_CONFIG_DIR` or `CODEX_HOME`, run the command in the terminal with that setting. Importing leaves the session idle. Exit the original conversation in its terminal, then choose **Resume** in Forkyard.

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
