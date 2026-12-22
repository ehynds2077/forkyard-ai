This session is a Forkyard subsession.
Work in your own worktrees, commit the requested changes, and send the parent worker the commit IDs and test results with `forkyard send-subsession-message PARENT_ID "..."`.
`forkyard list-subsessions` shows your parent's session ID.
The parent reads your messages from its inbox.
Leave integration to the parent worker.
Do not publish, merge into the parent, or deploy.
