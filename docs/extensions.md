# Forkyard extensions

Forkyard should let someone build a project dashboard, explore a codebase on a
map, or orchestrate agents on a canvas without rebuilding the desktop app.
These are three target examples. Publish their source as examples
that developers can copy, edit, and reload.

Keep the existing Dashboard, Git view, project pages, and session tabs in place.
Start with a separate workspace destination. We may eventually build more of
Forkyard with this framework. There is no migration of the app in this plan.

## Working views

Open **Project overview** from the sidebar's **⋯** menu or the quick switcher.
This built-in Rust view combines a filterable workload ring, a session tree,
activity strips and links to sessions, the project page and the merge queue.
Its implementation lives in
[app/extensions](../crates/forkyard-desktop/src/app/extensions).

[Performance and Token usage](guide.md#performance-and-token-usage) use the
same renderer. The view tree describes time series, gauges, storage breakdowns
and tables that stack their cells in narrow windows. Table rows can include
agent art, status badges, sparklines, meters and expandable branches. The host
handles hover comparisons, keyboard input and layout. While a view is open
the host samples the selected data on background threads. Each source allows
one in-flight sample. The renderer receives display values and typed actions.

In a development Preview, choose **Sample overview** and use the sidebar’s
**⋯** menu to switch between populated dashboards. These fixtures run without
sampling the machine or contacting providers. **Workflow editor** in the
sample lets you rehearse without saving or launching anything. External
runtimes and the architecture graph are planned.

## Native views and drawing

[Token usage](../crates/forkyard-desktop/src/app/extensions/monitor/tokens/allowance.rs)
is a worked example. It builds both the account meters and the input history
inspector from [serializable view data](../crates/forkyard-desktop/src/app/extensions/ui.rs).

- `Surface` groups children with adjustable padding and spacing. `Split` gives
  the leading pane a fixed width and stacks below a breakpoint. `Grid` wraps
  its items according to column count, minimum width and gap.
- `Canvas` takes a keyed scene with a height and ordered layers. `Pos(500, -4, 20)`
  places a point four logical points left of center, twenty below the top.
  Use rectangles, circles, paths, text with optional units, or animated meters.
  Meters take basis points from 0 to 10,000. Spacing zero draws a solid fill.
- `Region` adds a tooltip and an optional typed action with keyboard focus.
  Keep scene keys unique and stable across updates. Navigable scenes support
  pinch zoom, drag and double-click reset. The host clips drawing and hit
  testing to the viewport and keeps camera state outside the view tree.
- A table cell can dispatch its own action within a clickable row. For example,
  a session row opens the conversation and its recent input graph opens an
  inspector. The inspector receives counts only.

## Three pieces

- **Forkyard UI** describes a native interface as a tree of components. Rust
  renders it with egui, using Forkyard's typography, agent art, spacing, and
  Night shift and Day shift colors. It requires no webview.
- **Forkyard SDK** gives Rust and TypeScript authors the same components,
  events, data subscriptions, and permission-checked actions.
- **Forkyard Extensions** discovers packages, checks manifests, runs their
  code, and handles updates, failures, and reloads.

Use the public SDK for the built-ins. If the workflow editor needs a feature
that another developer couldn't use, consider adding it to the SDK. A practical
test is whether an independent developer can reproduce the editor without
changing Forkyard. During development, start with trusted built-in Rust code
behind the view contract. Keep access to egui and the desktop controller on the
host side so the same view can later move into an extension runtime.

## The three examples

### Project dashboard

The existing Dashboard answers “Which agents need me?” The extension helps
answer “What's happening in this project?” Start with a live overview that
links to the relevant sessions. Add a customizable grid of widgets as the
framework grows.

```text
Project overview                                      + Add widget
┌────────────────────┬────────────────────┬────────────────────┐
│ Active agents      │ Files changed      │ Merge queue        │
│ 12                 │ 148                │ 3                  │
├────────────────────┴────────────────────┼────────────────────┤
│ Activity over time                      │ Agent usage        │
│       ╭──╮            ╭────╮            │ Codex         62%  │
│ ──────╯  ╰────────────╯    ╰──────      │ Claude        38%  │
├─────────────────────────────────────────┴────────────────────┤
│ Recent changes                            Files       Lines │
│ Authentication                               12        +342 │
│ Settings redesign                             8        +128 │
└──────────────────────────────────────────────────────────────┘
```

Allow people to move, resize, add, and configure widgets. Save the layout per
project and viewer. Show where measurements come from. For instance, label
provider counts as a share of sessions and use recorded events for a historical
chart. Reuse Git's file inventories, handle multiple repositories, and avoid
loading every diff just to show a count. Open the appropriate built-in view
when a user drills into a widget.

This example exercises responsive layouts, tables, charts, subscriptions,
drag-and-drop, and persistent preferences.

### Architecture graph

Show agents working directly on a map of the codebase. The canvas fills the
workspace, with search, layer controls, fit-to-view, and a selection inspector.

```text
Architecture                  Search…      Layers    Fit
┌──────────────────────────────────────┬──────────────────┐
│            Desktop                   │ Backend          │
│           ↙       ↘                  │ 32 files         │
│      Backend ───▶ Protocol           │ 4 agents         │
│        ↓            ↓                │                  │
│       Git ───────▶ Core              │ Changes +142 −38 │
│                                      │ Open files       │
│                                      │ Start session…   │
└──────────────────────────────────────┴──────────────────┘
```

- Start with package dependencies from repository manifests. Add modules,
  functions, and call relationships through a graph provider such as
  codebase-memory. The existing “Open in Code Atlas” action launches an editor.
  Reading graph data requires its own integration.
- Pan, zoom, collapse groups, search nodes, and follow dependencies. Preserve
  positions and selection across updates.
- Overlay each session's changed files and highlight overlaps. Keep the
  worktree and revision associated with each result, and distinguish shared
  paths from confirmed merge conflicts.
- Select a module to inspect relevant changes or open the new-session form
  with the selection as context. Keep opening files and starting sessions
  under the user's control.

### Visual workflow editor

[Workflow editor](guide.md#workflow-editor) is a built-in Rust extension.
The document is a versioned, serializable graph of typed nodes and edges.
A node stores its canvas position and references presets or project commands
by name or ID. The JSON template contains the graph alone. It has no access
to launch operations. Import validates the format, limits and wiring.

- [Document and templates](../crates/forkyard-desktop/src/app/extensions/workflow.rs)
  implement edits, undo history, automatic layout and simulated steps.
- [Graph renderer](../crates/forkyard-desktop/src/app/extensions/renderer/graph.rs)
  owns hit testing, camera, selection and drawing. The
  [editor](../crates/forkyard-desktop/src/app/extensions/renderer/workflow.rs)
  emits typed changes and navigation actions to the desktop host.
- [Core](../crates/shared/forkyard-core/src/workflow.rs) validates graphs and
  advances dependencies in topological order. Rehearsals use the same scheduler.
  Joins wait for all active inputs and skip paths the condition ruled out.
- [Backend](../crates/forkyard-backend/src/workflow.rs) checks revisions to
  reject stale launches and saves, persists intent before each effect and
  records attempts in the workspace. Only explicit live actions launch workers,
  run saved commands or submit commits to the existing queue. The backend
  polls check exit codes and queue results. Workers and approvals require
  explicit decisions. Unknown outcomes need reconciliation before retry.

The next step for the public SDK is to expose graph interaction and inspector
controls to external extensions with the same typed event boundary. Combining
multiple worktrees automatically remains outside the join operation.

## Native UI framework

| Family | Proposed components |
| --- | --- |
| Layout | Row, Column, Grid, Stack, Split, Scroll, Dock |
| Controls | Button, Text, Input, Select, Toggle, Slider, Menu |
| Data | Table, Tree, VirtualList, Chart, Markdown, Code |
| Graphics | Canvas, Path, Image, Graph, Node, Connection |
| Forkyard | SessionCard, AgentAvatar, AgentStatus, ProjectPicker, AgentPresetPicker, GitDiff, CommandPicker, MergeQueue |

Start with the components the examples actually need. Use stable keys for
controls and list items so focus, selection, and scroll position survive an
update. Provide keyboard navigation, accessible names, and sensible layouts at
narrow widths. Keep the extension's domain state separate from transient UI
state such as hover and pointer capture.

The programmable canvas should support vector paths, images, transformations,
clipping, hit testing, dragging, selection, keyboard and pointer events, zoom,
pan, and animations. Allow ordinary controls inside nodes, including a real
preset picker or progress indicator. Keep interaction and drawing local to the
desktop. Send changes such as a completed connection back to the extension.
Cull offscreen content and batch drawing work for large graphs.

## Runtime and API

```text
Forkyard desktop
  Existing views                  Extension workspace
                                        │
                                Native Forkyard UI
                                        ↕
                           View updates and input events
                                        ↕
Extension host             Rust/WASM       TypeScript/JS
                              Wasmtime     JavaScript engine
                                        ↕
                              Versioned Forkyard SDK
                                        ↕
Forkyard backend       Projects · Sessions · Git · Commands · Workflows
```

Define a shared, versioned data contract with typed events, stable IDs,
requests, replies, and errors. Rust authors use native builders and compile
to WebAssembly. TypeScript authors can use TSX with a custom JSX runtime that
creates the same component descriptions. Choose the JavaScript engine after
measuring startup time, memory, and interaction latency with these examples.

Host extension logic away from the rendering thread. Deliver an initial
snapshot and subsequent changes for subscribed data. Retain the current view
description, apply small updates, and let egui paint it each frame without
waiting for guest code. Bound message sizes, work, and memory per extension.
On a crash or timeout, leave the rest of Forkyard usable and offer a reload.

Enforce permissions at the host boundary for each project and operation.
Distinguish reading session summaries, reading source, starting agents, running
commands, and submitting merges. Require explicit grants for sensitive
operations. Never expose the raw desktop controller or backend credentials to
a guest. Keep extension preferences separate from shared project state.

## Integration and authoring

Open extension workspaces from the sidebar’s **⋯** menu or the quick switcher
(⌘K or Ctrl+K). The desktop adds a star to the shared workspace header.
Starred views appear below **Dashboard** in the order of `Builtin::ALL`.
Keep each view’s `Builtin::id` stable across title changes so its shortcut
survives an update. The session tab registry remains independent.

| Location | Example |
| --- | --- |
| Workspace | Architecture graph or workflow editor |
| Project tab | Project dashboard |
| Session tab | Test runner |
| Sidebar | Pull requests |
| Toolbar | Agent action |
| Command palette | Run workflow |
| Context menu | Explain selected changes |
| Settings | Extension configuration |

A proposed package looks like this.

```text
architecture-graph/
├── forkyard.toml
├── icon.svg
├── src/
│   ├── main.tsx
│   ├── graph.tsx
│   └── inspector.tsx
└── package.json
```

```toml
[extension]
id = "forkyard.architecture"
name = "Architecture Graph"
version = "1.0.0"
runtime = "typescript"

[permissions]
projects = "read"
sessions = "read"
git = "read"

[[views]]
id = "architecture"
title = "Architecture"
icon = "network"
location = "workspace"
```

Rust packages use Cargo.toml, Rust sources, and a compiled WASM component.
Offer starter templates for both languages, a development reload command,
an inspector for the component tree and events, and metrics for startup,
memory, update size, and time spent rendering.

## Delivery order

| Phase | Deliverable and check |
| --- | --- |
| 1. UI foundation | Render a real built-in view from declarative components. Exercise state, input, navigation, both themes, and narrow windows without changing existing views. |
| 2. Extension foundation | Load Rust/WASM and TypeScript examples through the same SDK. Test matching output, permission denial, reload, and failure isolation. |
| 3. Dashboard | Connect project widgets to live data. Save custom layouts and check drill-down navigation. |
| 4. Canvas | Exercise a draggable workflow node early. Add drawing, controls, connections, pan, zoom, and selection shared by both graph views. |
| 5. Architecture graph | Explore real dependencies and verify per-worktree changes and overlaps. |
| 6. Workflow editor | Create, connect, configure, validate, save, reopen, and simulate a workflow. |
| 7. Workflow execution | Run through the backend. Verify joins, explicit results, approvals, cancellation, and recovery across restarts. |

Build small working pieces of the dashboard and workflow editor as the
framework develops. Measure responsiveness with real workloads, including
large session lists, rapid changes, and graphs with many offscreen nodes.
