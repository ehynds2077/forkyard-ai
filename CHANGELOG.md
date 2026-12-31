# Changelog

## Unreleased

## 0.4.3

- **On Mac with 0.4.2 or earlier**, download the Mac ZIP once, open it,
  and drag Forkyard to Applications. Quit the old window and open the new
  app. This universal build is signed and notarized for Apple silicon and
  Intel Macs.
- Forkyard now checks for stable releases on launch and every six hours.
  On Mac, it downloads and verifies updates in the background. Choose
  **Restart & Update** when you're ready, or **Later** to keep working.
  On Windows, the alert links to the new download.
- **Settings → About** lets you check for updates, return to a deferred
  update, or turn off automatic checks.
- If a manual upgrade leaves an older backend running, choose **Restart
  backend** to switch to the installed version. Agents and terminals keep
  running while the backend restarts.

## 0.4.2

- Import local Claude Code conversations alongside Codex sessions. Press
  **⌘K** (Ctrl+K on Windows), choose **Import a session**, then filter by
  **Claude Code**. Imported sessions stay idle until you choose **Resume**.
  Exit the original conversation first, then continue in Forkyard with the
  same working folder and history.
- Run `forkyard open claude` to browse saved conversations from the terminal
  or `forkyard open claude SESSION_ID` to import one directly. From inside
  a conversation, ask Claude to run `forkyard open claude --current`.

## 0.4.1

- Add the same Git repository as separate projects by choosing a different
  **Base branch** for each in **Add a project → Existing folder**. Each
  project's worktrees start from its branch, and its merge queue initially
  targets that branch. Your checkout stays on the branch you're using.
- The Git view now compares each project's sessions with its own base branch.
  Settings → Worktrees shows which project owns each checkout.

## 0.4.0

- Drag a session's tab to an edge to split the view there, or into another
  split to move it. Each tab is now in one split only, instead of every split
  showing all of them. Drag along the row to reorder tabs.
- The workflow inspector groups agent settings and shows the manual trigger.
  Conditions can now check task text, agent outputs, command outcomes and
  approvals. Choose the Yes and No paths directly in the inspector.
- Star a view such as **Token usage** or **Performance** to keep it below
  **Dashboard** in the sidebar.
- A session's **⋯** menu is now in the top bar, where the project's was. The
  project's **⋯** menu shows on the project's own page.
- The iPhone and iPad companion you build in Xcode has the desktop's Night and
  Day shifts and its factory floor. Its dashboard groups sessions by who is
  waiting for you, working or lounging.
- On macOS, Forkyard's background service shows the app's icon in Activity
  Monitor.

## 0.3.0

- Open **Workflow editor** from the sidebar’s **⋯** menu to connect agents,
  checks, conditions and approvals on a canvas. Rehearse a template, then
  save a project workflow and supervise live runs through the merge queue.
- Workflows can now clarify tasks without opening sessions, pass typed
  results to agents, share file access on a branch, and compare competing
  implementations before choosing one to land. Try **Shared workspace** or
  **Compare two builds** in the workflow editor.
- Workflow agents now share an expandable sidebar row. Open a run to follow
  parallel steps and handoffs. Quiet, finished teams fold into **Past runs**.
- Use **Back** and **Forward** in the top bar to return to the projects,
  sessions, and other views you've opened in this window.
- The factory floor on **Dashboard** shows your agents at work. Each working
  session has a desk. Agents waiting for you gather by the railing. Once you
  read a finished turn, the agent settles into an armchair and its yellow dot
  turns blue. Click any character to open its conversation.
- **Dashboard** in the sidebar shows a mark only when there is something to
  say: a yellow badge counts the sessions waiting for you, and a turning green
  ring the ones working. Point at it to see which sessions are waiting, and
  change the size of both in Settings › View.
- Projects show their app icon beside their name in the sidebar. Forkyard finds
  it in the project's folders. To use another one, right-click the project and
  choose **Change icon…**: pick from the icons in the project, choose an image
  or SVG of your own, or show no icon.
- The Todos tab has a quieter look. Section headings are filled bands that
  stand apart from the todos under them. The line that adds an item starts with
  a yellow **+** and opens into a field with its buttons when you click it. A
  todo's grip and its **⋯** show while you point at it; a right-click opens the
  same menu. Tabs show their count after the name, as in **Todos 3**.
- A project's **Merge queue** tab shows the current merge, what's next,
  blocked submissions and recent results. The tab counts all open submissions.
  A purple Git icon animates beside the project in the sidebar during a merge.
- Divide a list of todos into sections. **Add section** under a project's or
  a session's list adds a heading such as **Infrastructure** or **Urgent**. Drag
  todos and notes under it, fold it with a click, drag the heading to move the
  whole section, and rename or delete it from its menu. Deleting a section
  keeps its items. Agents are told which section each item is under.
- Create a project without leaving Forkyard: **+** in the sidebar now has a
  **New project** tab beside **Existing folder**. Type a name, and Forkyard
  makes a folder with a new Git repository next to your other projects, or
  wherever you choose.
- Drag a todo from a project's list onto one of the project's sessions in the
  sidebar to give it to that session. The todo moves to the session's list, and
  its agent is asked to look at it.
- Drop the todo on the project itself to start a new session for it. The
  new-session form opens with the todo as the task, so you still choose the
  agent, and the todo moves to the new session's list when it starts. **Start a
  session…** in a todo's menu now moves the todo in the same way.
- Rename a project: right-click it in the sidebar, or use the `…` menu on its
  page, and choose **Rename…**. Only the name Forkyard shows changes. The
  project's folder keeps its own.
- New session keeps presets. Save an agent with its model and effort under a
  name, then start a session with all three in one click, or choose Custom to
  pick them yourself. Settings › General can make a preset the default.
- Settings › Worktrees is quicker to use. Each worktree is checked as the list
  loads, so you can remove one as soon as its own check is done. Removing one
  no longer checks all the others again, and you can remove several in a row.
- Settings › Worktrees asks before removing a worktree in a dialog. It lists the
  ignored files that would be deleted along with the checkout.
- The sidebar's project list has a filter button beside **+**. It chooses
  between active, inactive and all projects, and shows archived sessions.
  Before, you had to click the list's title.
- Open **Project overview** from the sidebar’s **⋯** menu to see recent
  session activity, filter by status and follow subsessions in a tree.
- **Performance** charts CPU and memory, with a process tree, recent tool
  calls and a storage breakdown. **Token usage** shows each conversation’s
  context, remaining account limits and estimates based on recent usage.
  Select an input graph to inspect individual readings. New and resumed
  Claude sessions now collect usage alongside personal status commands.

## 0.2.0

Agency is now **Forkyard**.

- The app, its command (`forkyard`) and its data folder have the new name. The
  first start moves your projects, sessions and settings over from Agency.
  Sessions that are open keep their checkouts where they are, and branches named
  `agency/…` still work. Once Forkyard has opened, you can delete the Agency
  app.
- Because the app has a new identifier, macOS asks once more for access to the
  keychain, and an iPhone has to be paired again.
- A new look: a dark Night shift and a light Day shift, a forklift for an icon,
  and a dashboard that lists the sessions waiting for you first. Choose the
  shift in Settings › View.
- The sidebar has one design, with a refined or a classic project tree. The
  earlier designs are gone.
- The factory floor at the foot of the sidebar can be turned off in
  Settings › View.
- On macOS, other apps can add todos by opening a `forkyard://add-todos` link.
  Forkyard asks which project a todo is for when the link doesn't say.
- A Claude Code session can no longer slip into Claude Code's own background
  (`←` on an empty prompt did it), and one that is parked there is taken back
  when you resume it.
- A Codex session with a very long conversation resumes again. It failed with
  "Message too long".

## 0.1.1

- Downloads for macOS (Apple silicon and Intel) and Windows.
- The README has screenshots and install steps.
- A new sidebar design, Agent mark, is the default. The others are in Settings › View.

## 0.1.0

The first public release.

- Run Codex, Claude Code, OpenCode, Pi and Antigravity side by side, each session
  in its own Git worktree.
- See every session's status, questions and permission requests on one dashboard.
- Agents keep running when you quit or update the app.
- Review changes file by file, and land them through a merge queue that runs your
  checks and deploy commands.
- Keep todos and saved commands for each project.
- Follow sessions and answer questions from an iPhone companion you build in Xcode.

macOS is the main platform. Windows support is a preview.
