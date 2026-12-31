# Forkyard backend

Forkyard runs a workspace backend and a persistent session host per workspace. Viewers connect to the backend, and the backend connects to the host. Restarting the backend leaves agents, terminals and native approvals alive in the host. The desktop is a client; quitting it does not stop agent processes, shells, MCP tools, mobile connections, notifications, or controller work. On macOS the session host owns an accessory application with an `NSStatusItem`, showing connected sessions, working/waiting counts, Open Forkyard, and an explicit confirmed stop action.

## Ownership

- `forkyard-backend::controller` owns the workspace/store, session lifecycle, provisioning, manager tools, questions, mobile delivery and push tracking. Its event loop runs independently of rendering.
- `forkyard-session-host` owns provider processes, PTYs, terminal emulation, native questions and normalized event history. The backend reaches it through `forkyard-backend::session_host`, whose copies of terminals own no process, so dropping them never stops one.
- `forkyard-protocol::client` keeps viewer caches and sends commands. `forkyard-desktop` renders them and owns navigation, drafts, selection, scroll and layouts. Multiple windows acquire distinct layout slots under `viewers/`.
- `forkyard-menubar` contains the small native AppKit target/action adapter. It receives backend status updates and survives both viewer exits and backend restarts, displaying a disconnected status when the backend heartbeat stops.

The backend's event loop serializes mutations. Git status/diff queries and provider catalog reads execute on bounded connection workers, so a slow read does not stop agent-tool or mobile request processing. Provisioning retains its existing background execution.

## Startup, discovery, and updates

The viewer uses a startup lock to avoid racing another viewer, then connects to `backend/endpoint.json`. The backend alone holds `workspace.lock`. A legacy GUI holding that lock produces an actionable migration error; it is never killed or bypassed.

The endpoint contains a random instance ID, loopback address, protocol version, capabilities and a random token. Its directory is private on Unix. The endpoint is never a LAN API and never reuses agent control tokens or mobile credentials.

Before starting a backend or session host, Forkyard copies its executable into `backend/builds/<sha256>/` or `session-host/builds/<sha256>/`. The host has an independent OS ownership lock and a private `session-host/endpoint.json`. On macOS the installer signs a nested Forkyard Backend app. Startup copies that complete bundle so Keychain can recognize the backend across updates. The session host and unpackaged development backends use workspace-specific accessory bundles. New agents use the launching backend's immutable executable for hooks/MCP helpers, so new controller tools are available even when a compatible older host is reused. Existing agents keep their launch-time helpers and stable host control tokens across backend restarts. Old builds are retained; no background cleanup deletes running code.

A reachable backend is reused even when the GUI build differs. Version/capability mismatch fails visibly without restarting the service. `forkyard --connect WORKSPACE_DIRECTORY` attaches another GUI without starting a service. Ordinary GUI starts attach or launch; reconnect loops never restart a deliberately stopped backend.

After a manual upgrade, a packaged viewer that finds an older compatible backend offers **Restart backend**. For an in-app Mac upgrade, **Restart & Update** swaps the app's contents, runs the new build's backend restart against the same workspace, checks the backend version and verifies that the same session host still responds. Only then does the window relaunch. If the backend restart fails, Forkyard attempts to restore the previous app and reconnect. Session host upgrades remain a separate decision under **Settings → Session host**.

`forkyard backend restart [--data-dir PATH]` replaces the backend using the invoking build while retaining the existing host. `backend stop` releases only the backend; `backend start` attaches a new one. `backend status` and `host status` identify each process. `backend stop-all`, `host stop`, and the menu-bar Stop action stop all sessions. Updating host code requires that explicit stop followed by a backend start; saved provider conversations can then resume. **Settings › Session host** shows whether the running host is the installed build and restarts it now or once every session is idle; the window does this because it runs outside the host. `forkyard host restart [--data-dir PATH]` does the same from a terminal outside Forkyard, and refuses while sessions are busy. Compatible running hosts are reused regardless of the backend build. Incompatible or still-owned hosts are never silently replaced.

The first migration from a backend that owns its agents requires one idle restart. There is no login item or survival across logout, reboot, or a session-host crash. During a backend outage, the merge queue and backend-dependent tools pause. The queue resumes in-flight items from their receipts after the restart. A surviving repair agent keeps its assignment when the backend reconnects to the same host; a lost one leaves a blocked item for review and retry. Filesystem tools executed directly by providers continue running.

The host keeps a disk outbox of controller state transitions while the backend is absent. The workspace commits an outbox checkpoint atomically with the corresponding questions and status changes. Reconnection restores live process generations and terminal grids, then replays unapplied transitions without launching replacement agents. Agent MCP tokens and the control address remain stable. Unclaimed tool requests wait up to 60 seconds for the backend. A tool already claimed by a disconnected backend reports uncertain completion instead of being executed again; expired queued requests never execute.

## Restart guidance for coding agents

On macOS, Forkyard starts both terminal services with the system's application scheduling policy (`/usr/sbin/taskpolicy -a`). Use `ProcessType=Standard` for launchd jobs that coordinate restarts. Background scheduling can delay terminal input and timer wake-ups even when CPU usage is low.

Before replacing the installed app, land the change on `main` and build from a clean, current `main` checkout. Recheck `main` before installing, and rebuild if it advanced. See [installing your build](development.md#installing-your-build-on-macos).

Working agents do not by themselves block a GUI restart or a compatible backend restart. Verify the target workspace with `forkyard backend status --data-dir PATH` and `forkyard host status --data-dir PATH`, and confirm the responding backend advertises `persistent_sessions_v1`. Use an explicit data directory so an inherited Preview setting cannot redirect a production command. Record the backend PID and host PID/instance; never print endpoint tokens.

| What needs updating | Action | What stays running |
| --- | --- | --- |
| GUI | Normally quit the exact GUI process, wait for exit, and reopen its bundle | Backend, session host and all agents |
| Compatible backend/controller | New build's `forkyard backend restart --data-dir PATH` | Same session host, agents, terminals and native approvals |
| Session host/runtime or menu bar | Ask the user to use **Settings › Session host** (Restart when idle), or coordinated `forkyard backend stop-all --data-dir PATH`, then new build's `forkyard backend start --data-dir PATH` | Agent processes stop; saved conversations can resume afterward |

GUI and compatible backend restarts do not require waiting for every agent to become idle or for the current turn to finish. Backend-dependent tools and services briefly pause; allow backend-owned provisioning, integration and completion/deployment jobs to finish if their work would be interrupted. Run a backend restart from an agent shell or an independent process, not a job owned by the backend being replaced. Claimed tool calls can return uncertain completion; do not automatically repeat their side effects.

After a GUI restart, verify both service identities are unchanged. After a backend restart, verify the backend PID changed, its pinned executable reports the intended `--build-info`, and the host PID/instance is unchanged. Installing a new bundle does not replace a compatible running host, so runtime or menu-bar changes need the host-upgrade path. If a replacement backend fails, leave the host running and recover with a compatible build's `backend start`.

Reserve the all-sessions idle check and deferred restart for host upgrades, legacy migration, or uncertain process ownership. If the current session is in the host being replaced, stop it only after this turn finishes and a final idle check. Use Preview while other work prevents that upgrade, unless interruption was explicitly authorized. Never use `backend stop-all`, `host stop`, a broad process kill or lock deletion as a shortcut for an ordinary GUI/backend restart.

Launchd jobs that start the backend or host must use `ProcessType=Interactive`: these processes serve keyboard and scrolling input. `Background` imposes scheduling limits inherited by the services and their agent/PTY children, stretching millisecond timers into visible input delays. Checking build IDs alone will not catch this; also verify service scheduling and live response timing after a coordinated restart. A GUI-only relaunch does not replace throttled services.

## Protocol and reconnects

Workers and managers can run the read-only `forkyard list-activity` command to observe all nonarchived sessions. It distinguishes a connected process from an active turn, identifies the caller, reports pending questions, native requests and integrations, and lists host-upgrade blockers (including queued deliveries, integrations and uncertain terminal activity). Paused sessions and asynchronous questions cannot hide a working turn. The caller remains part of `all_idle`; idle means between turns, not that its task is complete. Poll occasionally and recheck all work before any host shutdown: this observation does not reserve an idle window.

The command runs in the backend after a successful host poll. It needs only a compatible backend/helper update, not a host upgrade: a running agent can use a newly installed command at once, because it runs `forkyard` from its shell with its existing Forkyard environment. A failed host poll cannot produce a successful cached idle response. Other sessions' prompts, transcripts, credentials and control commands are not exposed by this command.

When a parent worker runs `forkyard send-subsession-message`, Forkyard delivers the message as a follow-up prompt when the child is ready. A child running the same command saves a reply in the parent's inbox without starting a turn. The parent can run `forkyard read-subsession-message` during its own turn, optionally with the child's `--session-id` and up to 10 `--wait-seconds`. Pass the last returned message ID as `--after-message-id` to advance through the inbox. Reads leave messages available for retry, and Forkyard saves inbox messages across backend restarts.

Viewer protocol v1 and independently versioned host protocol v1 use length-prefixed JSON over authenticated loopback TCP. Requests and responses are bounded at 64 MiB, connections have deadlines, and concurrent connections/queued calls are capped. Version and required capability checks precede commands. Breaking wire changes, including terminal serialization, require a version bump on the affected protocol. The viewer capability `persistent_sessions_v1` rejects older backends that still own agents, leaving them running. The `project_merge_queue_v1` capability is required for queue commands, project merge-agent settings and session-specific model options; `agent_models_v1` is required to list an agent's models and to choose one for an agent other than Codex. Viewers can still connect to a persistent backend that predates the queue.

The optional `project_activity_v1` viewer capability enables the active/inactive project command. It is checked only for that command, so ordinary viewing and explicit backend upgrades still work with older backends. The setting is persisted project metadata and never stops or archives sessions; sidebar filters belong to each viewer's saved layout.

The optional `project_deletion_v1` viewer capability enables previewing and deleting a project. The backend refuses while any of the project's sessions is being set up or merged. Otherwise it stops and deletes every session of the project as a session deletion would, removes only the managed worktrees the viewer confirmed, releases the project's pinned merge-queue revisions and deletes the queue's clones of it. Registered project folders are never modified.

The backend persists each project's merge queue, pins submitted Git revisions, and runs the mechanical pipeline (merge, check, push, deploy, verify) on a background thread that acknowledges a durable receipt before each external change. Conflicts and failing checks go to the source session, or to a temporary repair agent hosted by the session host when the source is gone. Processing continues while the GUI is closed.

Each viewer fetches ordered state snapshots on a background thread. Visible terminals use a 16 ms wait between requests, interrupted immediately by input acknowledgements; other views use a 150 ms wait. History retrieval stays at the slower cadence. Workspace and connection state are authoritative; history and terminal payloads are subscribed to only while used. Snapshot revisions prevent stale responses overwriting newer state. After a gap the viewer receives a fresh snapshot; no user prompts, input or approvals are automatically replayed. Cached state stays visible while disconnected, with controls disabled.

Mutations carry client/request UUIDs. Reusing a request returns its cached outcome; reusing its ID for a different operation fails. Older processed IDs remain tombstoned after result eviction so they cannot execute twice during that backend lifetime. Requests name the backend instance; native replies and terminal input also name their connection generation. Questions already answered elsewhere cannot be overwritten.

The session host interprets terminal output and answers escape-sequence queries. A viewer receives a render snapshot including cells, colors, input modes and cursor state; its scroll and selection remain local. Host emulation retains its existing history while v1 viewer snapshots include up to 2,000 scrollback lines. Only the controlling viewer can write or resize a terminal. Clicking the terminal or Take control transfers ownership; a disconnected/hidden viewer releases it. Stale process generations cannot receive input.

Terminal cursors can opt into changed-row updates with `supports_deltas`. Both hops (host to backend and backend to viewer) send these only against the acknowledged revision and process generation. Resizes, alternate-screen switches, large redraws, and missed baselines fall back to full frames. Older peers omit the opt-in and keep receiving the existing full-frame format. Applying a delta preserves local scroll and selection; a mismatched base is ignored until a full frame arrives. Each service retains one bounded baseline per terminal and serializes snapshots on connection workers, keeping per-cell JSON allocation out of the input dispatch loop.

Terminal writes, pastes, resizes and control transfers use an ordered worker queue so rendering never waits for their network replies. Adjacent writes can be batched without crossing control boundaries. Queued commands retain their original backend instance and terminal generation; an error discards pending input and reports it, rather than retrying keystrokes or delivering a queued Return after a failed write. The queue is bounded at 256 commands and 4 MiB of pending text.

## Verification

The workspace suite covers existing runtime/controller/mobile behavior and adds live loopback tests for:

- Two clients observing a shared rename, disconnecting, and reconnecting to the same process ID.
- Worker progress reports completing with every viewer gone.
- Single workspace ownership, incompatible versions, invalid credentials and stale backend instances.
- Duplicate mutations, single-answer questions, terminal control transfer and stale-input rejection.
- Backend detach and crash recovery with unchanged terminal PIDs and generations, output produced during downtime, preserved native approvals, and one provider initialization.
- Tool calls queued during downtime, claimed-call uncertainty, attachment fencing and atomic workspace/outbox checkpoint recovery.
- Explicit shutdown of the host and sessions without viewer-triggered restart.
- Terminal snapshot round trips preserving alternate screens, Unicode, cursor, colors/modes and independent scroll.
- Fragmented requests and large responses under socket backpressure.
- Terminal input ordering, nonblocking submission, bounded pending input and failure cancellation.

For a manual macOS check, launch an isolated Preview, open a terminal, record its PID, quit the GUI, observe the menu bar, and reopen. The backend and terminal PIDs must stay unchanged. Build another Preview while the service runs and open both against the same workspace. Production remains a separate workspace/backend.

For a backend update check, leave a terminal command running and invoke the new build with `backend restart --data-dir PATH`. The backend PID must change while the session-host PID, terminal PID and terminal generation stay unchanged. The menu bar must remain visible throughout.
