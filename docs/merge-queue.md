# Merge queue

The merge queue lands agents' work on a shared branch, one item at a time. Each project has its own queue.

Agents submit committed work from their session:

```sh
forkyard merge-queue enqueue --summary "Add CSV export"
forkyard merge-queue status --watch --mine
```

You can also choose **Add to merge queue** from a session's menu.

On the project's **Merge queue** tab, follow the current merge, see what's
next, check why an item is blocked and review recent results. Choose
**Show checks** to see the command for the current merge. To retry or remove
an item or change settings, open **Merge queue…** in the project's menu.

## Setup

Open **Merge queue… → Queue settings**, or use the command line:

```sh
forkyard merge-queue configure --target main --check 'cargo test --locked'
forkyard merge-queue show
```

Items wait until a check command is set. The target branch can change only while nothing is queued.

| Deployment | What happens after the push |
| --- | --- |
| `none` | Nothing. Landing is the release |
| `github-actions` | Waits for the workflow named with `--workflow` |
| `github-deployment` | Waits for GitHub's deployment to an environment, also named with `--workflow` |
| `command` | Runs `--deploy`, then retries `--verify` for up to 15 minutes |

Deploy and verify commands run in a clean checkout of the landed commit, with its ID in `FORKYARD_DEPLOY_COMMIT`.

## What happens to an item

1. Forkyard fetches the target into its own clone and merges the submitted commit. It never rebases, and never drops one side of a merge.
2. It runs your check command on the merged result. Checks must not commit or change tracked files.
3. It pushes exactly the commit that passed, without force. If the target has moved, it starts again from the new target.
4. It fast-forwards your local target branch, unless you have uncommitted changes or unpushed commits there.
5. It deploys and verifies, if you set that up.

Progress is saved before each step, so a restart resumes an item instead of repeating it. A deploy command is never run twice automatically.

## When an item blocks

A conflict or failing check goes back to the session that wrote the code. That agent merges the target into its branch, fixes the problem and submits again, which replaces the old item. Other items keep moving in the meantime.

If that session is gone, a temporary repair agent attempts the fix. It may only fix the conflict or the failing check, and Forkyard runs the checks again afterwards. After two failed repairs, the item waits for you. Choose which agent does this, and its model and effort, in **Queue settings**.

## Watching from a script

`forkyard merge-queue status --watch` exits with 0 when the items ship, 1 when one blocks, and 2 when `--timeout` runs out first. `forkyard merge-queue --help` lists every option.
