---
summary: Starting the project's saved commands, such as its dev server.
---
# Run commands

The user saves shell commands on a project in Forkyard, such as the one that starts its dev server, its build or its tests. `forkyard list-run-commands` lists them with what each one runs. The one marked `default` is what the user's Run button starts, and `running` marks one that is still going in your session.

`forkyard run-command "NAME"` starts one in your session's working folder, in a terminal tab named after it. Use it when the user should see the command running or keep it running after your turn, as with a dev server. Forkyard does not return its output, so check the result yourself, or run the listed shell command in your own shell when you need to read its output. A command that ends, such as a build, stops being listed as `running`; its tab stays open on what it printed.

Running a command again restarts it: its earlier tab in your session is closed first. `forkyard stop-run-command "NAME"` stops one and closes its tab. Stop a server you started only for your own checks once you are done with it, and leave running what the user started or asked you to keep up. The user sees what is running, and can stop it too.

Only the user adds and edits commands. If a command the task needs is missing, say so and give the line to add.
