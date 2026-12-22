---
summary: What happens to a submission, and how to fix one that blocks.
---
# Merge queue

Submit finished, committed work with `forkyard merge-queue enqueue --summary "..."` and a short summary. Then run `forkyard merge-queue status --watch --mine` and wait for it.

Forkyard merges the exact commit with the latest target, runs the project's checks, publishes without force, and verifies deployment mechanically.

Finish your turn when the watch ends:

- **Shipped:** report that it is live.
- **Blocked** on a conflict or failing check: merge the latest target into your branch, fix, commit, enqueue again and watch again. Merge rather than rebase, so submitted commits are not rewritten. The new submission replaces the old one. Ask the user instead if the fix needs their decision.
- **Exit code 2:** it is still in progress, so run the watch again.

If you are not watching when an item blocks, you will receive a message asking you to fix it.

Do not queue:

- Tasks with an explicit preview-only, local-only or no-deploy scope.
- Work from a subsession. Subsessions report commits to their parent.

`forkyard merge-queue status` lists the project's queue and recent results. `forkyard merge-queue --help` describes every option.
