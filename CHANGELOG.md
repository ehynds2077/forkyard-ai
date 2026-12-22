# Changelog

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
