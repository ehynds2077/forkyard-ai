//! Versioned local protocol between the backend and its viewers: the app and
//! the `forkyard` command. Runtime and storage objects never cross this boundary.
use crate::{
    agent::ChatState,
    terminal::{TerminalCursor, TerminalInfo, TerminalKey},
};
use forkyard_agents::SavedConversation;
use forkyard_core::{ProjectId, SessionId, Workspace};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{collections::HashMap, path::PathBuf};
use uuid::Uuid;

pub mod connection;
pub mod guide;
pub mod instructions;
pub mod worktrees;

pub const VERSION: u32 = 1;
pub const CAPABILITIES: &[&str] = &[
    "workspace_v1",
    "terminal_snapshots_v1",
    "companion_v1",
    "persistent_sessions_v1",
];
pub const MERGE_QUEUE_CAPABILITY: &str = "project_merge_queue_v1";
/// Mechanical queue: check/deploy settings and removing items.
pub const MECHANICAL_MERGE_QUEUE_CAPABILITY: &str = "mechanical_merge_queue_v1";
pub const PROJECT_ACTIVITY_CAPABILITY: &str = "project_activity_v1";
pub const CHANGES_CAPABILITY: &str = "session_changes_v1";
pub const CHANGE_COMPARISON_CAPABILITY: &str = "change_comparisons_v1";
pub const GIT_OVERVIEW_CAPABILITY: &str = "git_overview_v1";
pub const GIT_PROJECT_FILTER_CAPABILITY: &str = "git_project_filter_v1";
pub const TERMINAL_TABS_CAPABILITY: &str = "session_terminal_tabs_v1";
pub const SESSION_WORKTREE_DELETION_CAPABILITY: &str = "session_worktree_deletion_v1";
/// Delete a project along with its sessions and their worktrees.
pub const PROJECT_DELETION_CAPABILITY: &str = "project_deletion_v1";
/// Change the name Forkyard shows for a project.
pub const PROJECT_RENAME_CAPABILITY: &str = "project_rename_v1";
/// Choose the picture shown beside a project's name.
pub const PROJECT_ICON_CAPABILITY: &str = "project_icon_v1";
/// Make a new folder and add it as a project.
pub const PROJECT_CREATION_CAPABILITY: &str = "project_creation_v1";
/// Honor the branch selected when registering an existing repository.
pub const PROJECT_BASE_CAPABILITY: &str = "project_base_v1";
pub const WORKTREE_LIST_CAPABILITY: &str = "worktree_list_v1";
/// Check only the worktrees a viewer names, queue removals, and report the
/// ones still being removed.
pub const WORKTREE_INSPECT_CAPABILITY: &str = "worktree_inspect_v1";
pub const DEFAULT_AGENT_CAPABILITY: &str = "default_agent_v1";
/// Agents saved with a model and effort, and starting new sessions with one.
pub const AGENT_PRESETS_CAPABILITY: &str = "agent_presets_v1";
/// Read and edit the instructions agents start with.
pub const INSTRUCTIONS_CAPABILITY: &str = "agent_instructions_v1";
/// Viewers mark a stopped session as seen once the user has looked at it.
pub const SESSION_SEEN_CAPABILITY: &str = "session_seen_v1";
/// `forkyard screenshot`: the backend relays capture requests to viewers, which
/// render their own window to a PNG.
pub const SCREENSHOT_CAPABILITY: &str = "viewer_screenshot_v1";
/// The backend relays pointer input to play before a screenshot.
pub const SCREENSHOT_INPUT_CAPABILITY: &str = "viewer_screenshot_input_v1";
/// The user's todos and notes on projects and sessions.
pub const TODOS_CAPABILITY: &str = "todos_v1";
/// Put todos and notes in order, and attach images to them.
pub const TODO_IMAGES_AND_ORDER_CAPABILITY: &str = "todo_images_and_order_v1";
/// The user gives a session a todo from its project's list.
pub const TODO_ASSIGNMENT_CAPABILITY: &str = "todo_assignment_v1";
/// A session is started for a todo, and has it from the start.
pub const TODO_NEW_SESSION_CAPABILITY: &str = "todo_new_session_v1";
/// A list's todos and notes are filed under sections the user names.
pub const TODO_SECTIONS_CAPABILITY: &str = "todo_sections_v1";
/// Change the branch a project's merge queue lands on.
pub const MERGE_TARGET_CAPABILITY: &str = "merge_target_v1";
/// A project's saved commands, and running one in a session.
pub const PROJECT_COMMANDS_CAPABILITY: &str = "project_commands_v1";
#[derive(Clone, Serialize, Deserialize)]
pub struct Endpoint {
    pub protocol: u32,
    #[serde(default)]
    pub capabilities: Vec<String>,
    pub instance: Uuid,
    pub address: std::net::SocketAddr,
    pub token: String,
    pub pid: u32,
    pub version: String,
}

#[derive(Serialize, Deserialize)]
pub struct Request {
    pub protocol: u32,
    pub instance: Uuid,
    pub token: String,
    pub client: Uuid,
    pub id: Uuid,
    pub command: Command,
}

/// An image to attach to a todo. The file itself is sent, because the user
/// gave it to the viewer: macOS may not let the backend read where it is.
#[derive(Clone, PartialEq, Serialize, Deserialize)]
pub struct NewTodoImage {
    pub name: String,
    #[serde(with = "base64_bytes")]
    pub data: Vec<u8>,
}

impl std::fmt::Debug for NewTodoImage {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "NewTodoImage({:?}, {} bytes)",
            self.name,
            self.data.len()
        )
    }
}

/// As many bytes of images as one command takes. In base64 they are a third
/// larger, and have to fit in a frame.
pub const MAX_NEW_TODO_IMAGES_BYTES: usize = 40 * 1024 * 1024;

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct TodoImageChanges {
    #[serde(default)]
    pub add: Vec<NewTodoImage>,
    #[serde(default)]
    pub remove: Vec<Uuid>,
}

impl TodoImageChanges {
    pub fn is_empty(&self) -> bool {
        self.add.is_empty() && self.remove.is_empty()
    }
}

/// The picture to show beside a project's name.
#[derive(Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum NewProjectIcon {
    Automatic,
    Hidden,
    /// An image in the project's folders.
    File(PathBuf),
    /// A PNG for the backend to keep. It is sent for the reason a
    /// [`NewTodoImage`] is.
    Image(#[serde(with = "base64_bytes")] Vec<u8>),
}

/// Viewers send an icon scaled down, so it is never near this.
pub const MAX_PROJECT_ICON_BYTES: usize = 1024 * 1024;

mod base64_bytes {
    use base64::{Engine, prelude::BASE64_STANDARD};
    use serde::{Deserialize, Deserializer, Serializer, de::Error};

    pub fn serialize<S: Serializer>(bytes: &[u8], serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(&BASE64_STANDARD.encode(bytes))
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Vec<u8>, D::Error> {
        let text = String::deserialize(deserializer)?;
        BASE64_STANDARD.decode(text).map_err(D::Error::custom)
    }
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(tag = "command", content = "params", rename_all = "snake_case")]
pub enum Command {
    RegisterViewer {
        executable: PathBuf,
    },
    Watch {
        sessions: Vec<SessionId>,
        terminals: Vec<TerminalCursor>,
        /// The workspace this viewer already holds. While the backend's
        /// workspace is unchanged, the reply leaves it out.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        workspace: Option<WorkspaceVersion>,
    },
    AddProject {
        path: PathBuf,
        name: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        base_branch: Option<String>,
    },
    /// Make the folder `path`, which must not exist yet, with a Git repository
    /// in it, and add it as a project.
    CreateProject {
        path: PathBuf,
        name: String,
    },
    AddFolder {
        project: ProjectId,
        path: PathBuf,
    },
    ProjectBranches {
        project: ProjectId,
        default: String,
        favorites: Vec<String>,
    },
    ProjectActive {
        project: ProjectId,
        active: bool,
    },
    /// Change the name Forkyard shows for a project. Its folders keep theirs.
    RenameProject {
        project: ProjectId,
        name: String,
    },
    SetProjectIcon {
        project: ProjectId,
        icon: NewProjectIcon,
    },
    /// What deleting a project would do to its sessions' managed worktrees.
    PreviewProjectDeletion(ProjectId),
    /// Deletes a project with its sessions, and the listed worktrees with
    /// everything in them. The project's folders are never touched.
    DeleteProject {
        project: ProjectId,
        worktrees: Vec<PathBuf>,
    },
    ConfigureMergeAgent {
        project: ProjectId,
        settings: forkyard_core::MergeAgentSettings,
    },
    MergeTarget {
        project: ProjectId,
        branch: String,
    },
    EnqueueMerge(SessionId),
    RetryMerge(forkyard_core::IntegrationId),
    DismissMerge(forkyard_core::IntegrationId),
    /// Ask an open viewer to write its window to `path` (absolute PNG path).
    RequestScreenshot {
        path: PathBuf,
        /// Optional view to open first, e.g. `merge-queue:PROJECT`.
        #[serde(default)]
        view: Option<String>,
        /// Pointer input the viewer plays, in order, before the capture.
        #[serde(default)]
        input: Vec<ScreenshotInput>,
    },
    ScreenshotStatus(Uuid),
    /// A viewer finished a capture; `error` is None on success.
    CompleteScreenshot {
        id: Uuid,
        error: Option<String>,
    },
    Workflow(Box<forkyard_core::workflow::Change>),
    CreateSession(SessionRequest),
    EnsureManagerProject,
    ImportConversation {
        conversation: SavedConversation,
        /// The folder the agent keeps its data in.
        home: PathBuf,
    },
    /// The conversations an agent saved on its own, or only the one asked for.
    Conversations {
        provider: forkyard_core::Provider,
        home: PathBuf,
        id: Option<String>,
    },
    /// The models and effort levels this agent's CLI offers.
    AgentModels {
        provider: forkyard_core::Provider,
    },
    Start(SessionId),
    Stop(SessionId),
    OpenShell(SessionId),
    NewTerminal(SessionId),
    StartTerminal {
        session: SessionId,
        terminal: Uuid,
    },
    CloseTerminal {
        session: SessionId,
        terminal: Uuid,
    },
    StopShell(SessionId),
    Rename {
        session: SessionId,
        title: String,
    },
    Pause {
        session: SessionId,
        paused: bool,
    },
    MarkSeen(SessionId),
    Archive(SessionId),
    BeginArchive(SessionId),
    CancelArchive(SessionId),
    Restore(SessionId),
    /// Older viewers only confirmed removal of clean worktrees.
    Delete(SessionId),
    PreviewSessionDeletion(SessionId),
    DeleteSessionAndWorktrees {
        session: SessionId,
        worktrees: Vec<PathBuf>,
    },
    GitOverview {
        references: std::collections::BTreeMap<PathBuf, forkyard_git::overview::Reference>,
        fetch: Option<PathBuf>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        projects: Option<std::collections::BTreeSet<ProjectId>>,
    },
    Worktrees,
    ListWorktrees,
    /// Check only these worktrees. The answer leaves out any that is no longer
    /// registered or is being removed.
    InspectWorktrees {
        worktrees: Vec<worktrees::WorktreeRef>,
    },
    RemoveWorktree {
        path: PathBuf,
        #[serde(default)]
        delete_ignored: bool,
    },
    ReviewWorktree {
        path: PathBuf,
        repository: PathBuf,
        provider: forkyard_core::Provider,
    },
    CleanupWorktrees {
        provider: forkyard_core::Provider,
    },
    Send {
        session: SessionId,
        text: String,
        generation: Option<Uuid>,
    },
    Interrupt {
        session: SessionId,
        generation: Option<Uuid>,
    },
    Answer {
        question: Uuid,
        text: String,
    },
    DismissQuestion {
        session: SessionId,
        question: Uuid,
    },
    /// Add a todo or a note to the end of a project's or a session's list.
    AddTodo {
        owner: forkyard_core::TodoOwner,
        kind: forkyard_core::TodoKind,
        title: String,
        #[serde(default)]
        details: String,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        images: Vec<NewTodoImage>,
        /// The section of the list to file it under. With none, it is in no section.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        section: Option<Uuid>,
    },
    EditTodo {
        todo: Uuid,
        title: String,
        details: String,
        #[serde(default, skip_serializing_if = "TodoImageChanges::is_empty")]
        images: TodoImageChanges,
    },
    /// Put a todo or a note in front of another on its list, or last.
    MoveTodo {
        todo: Uuid,
        before: Option<Uuid>,
    },
    CompleteTodo {
        todo: Uuid,
        done: bool,
    },
    DeleteTodo(Uuid),
    /// File a todo or a note under a section of its list, or under none, in
    /// front of another item filed there or after them all.
    PlaceTodo {
        todo: Uuid,
        section: Option<Uuid>,
        before: Option<Uuid>,
    },
    /// Add a section after those a project's or a session's list has.
    AddTodoSection {
        owner: forkyard_core::TodoOwner,
        name: String,
    },
    RenameTodoSection {
        section: Uuid,
        name: String,
    },
    /// Put a section in front of another on its list, or last.
    MoveTodoSection {
        section: Uuid,
        before: Option<Uuid>,
    },
    /// Take a section off its list. What was filed under it stays on the list.
    DeleteTodoSection(Uuid),
    /// Move a todo from its project's list to a session's, and send the
    /// session's agent `text` about it. The todo stays where it is unless the
    /// message was sent.
    AssignTodo {
        todo: Uuid,
        session: SessionId,
        text: String,
        generation: Option<Uuid>,
    },
    /// Replace a project's saved commands, in the order they are listed.
    ProjectCommands {
        project: ProjectId,
        commands: Vec<forkyard_core::ProjectCommand>,
        /// The one a session's Run button starts. With none, the first.
        #[serde(default)]
        default: Option<Uuid>,
    },
    /// Run one of the session's project's commands in a terminal tab of the
    /// session. Replies with the tab's ID.
    RunCommand {
        session: SessionId,
        command: Uuid,
    },
    Respond {
        session: SessionId,
        generation: Uuid,
        request: Value,
        response: Value,
    },
    DefaultWorktree(bool),
    /// Set or clear the preferred agent. Include the worktree choice only if it was edited too.
    SessionDefaults {
        provider: Option<forkyard_core::Provider>,
        /// A saved preset to prefer, by name. Its agent takes the place of
        /// `provider`, which a backend without presets is left with.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        preset: Option<String>,
        worktree: Option<bool>,
    },
    /// Replace the saved agent presets with these, in their order.
    AgentPresets(Vec<forkyard_core::AgentPreset>),
    Instructions,
    /// Replace one of the instruction texts, named by its id. `previous` is the
    /// text being edited.
    SetInstructions {
        id: String,
        previous: String,
        text: String,
    },
    /// Save, add or (with no `content`) remove a guide page. `previous` is the
    /// page being edited, or nothing for a new one.
    SetGuidePage {
        name: String,
        previous: Option<guide::Content>,
        content: Option<guide::Content>,
    },
    EnableCompanion,
    BeginPairing,
    CancelPairing,
    TerminalClaim(TerminalKey),
    TerminalWrite {
        key: TerminalKey,
        bytes: Vec<u8>,
        generation: Uuid,
    },
    TerminalPaste {
        key: TerminalKey,
        text: String,
        submit: bool,
        generation: Uuid,
    },
    TerminalResize {
        key: TerminalKey,
        rows: u16,
        cols: u16,
        generation: Uuid,
    },
    Changes {
        session: SessionId,
        folder: usize,
        #[serde(default)]
        comparison: forkyard_git::changes::Comparison,
        patch: Option<forkyard_git::changes::PatchRequest>,
    },
    ChangeBranches {
        session: SessionId,
        folder: usize,
    },
    Diff {
        session: SessionId,
        folder: usize,
    },
    Checkout {
        path: PathBuf,
    },
    Shutdown,
    /// Release only the workspace controller; the session host remains alive.
    Detach,
}

#[derive(Clone, Serialize, Deserialize)]
pub struct SessionRequest {
    #[serde(default)]
    pub model_options: Option<forkyard_core::ModelOptions>,
    pub project_id: ProjectId,
    /// Leave blank to use a temporary title and request initial agent naming.
    pub title: String,
    pub prompt: String,
    pub provider: forkyard_core::Provider,
    pub kind: forkyard_core::SessionKind,
    pub role: forkyard_core::SessionRole,
    pub isolated: bool,
    /// Overrides the project's default for this session's primary worktree.
    #[serde(default)]
    pub base_branch: Option<String>,
    pub parent: Option<SessionId>,
    /// A todo on the project's list that the session is started for. It moves
    /// to the session's list, or the session is not created.
    #[serde(default)]
    pub todo: Option<Uuid>,
}

impl Command {
    pub fn response_timeout(&self) -> std::time::Duration {
        // A detailed inspection can still be walking large checkouts after the
        // viewer receives the quick listing. Let that background request finish.
        std::time::Duration::from_secs(
            if matches!(self, Self::Worktrees | Self::InspectWorktrees { .. }) {
                300
            } else {
                30
            },
        )
    }
}

#[derive(Serialize, Deserialize)]
pub struct Response<T = Value> {
    pub instance: Uuid,
    pub revision: u64,
    pub result: Result<T, String>,
}

#[derive(Clone, Serialize, Deserialize)]
pub struct SessionState {
    pub running: bool,
    pub starting: bool,
    pub stopping: bool,
    pub reconnecting: bool,
    pub chat: Option<ChatState>,
    pub generation: Option<Uuid>,
    pub history_loading: bool,
    pub input_reason: Option<String>,
}
#[derive(Clone, Serialize, Deserialize)]
pub struct History {
    pub events: Vec<forkyard_agents::AgentEvent>,
    pub error: Option<String>,
}
/// Identifies a workspace a backend sent to viewers. Versions restart with
/// each backend instance.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkspaceVersion {
    pub instance: Uuid,
    pub version: u64,
}

#[derive(Clone, Serialize, Deserialize)]
pub struct Snapshot {
    pub instance: Uuid,
    pub revision: u64,
    pub pid: u32,
    pub version: String,
    /// Left out when the Watch named the current `workspace_version`. Viewers
    /// that name no version always receive it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workspace: Option<Workspace>,
    #[serde(default)]
    pub workspace_version: u64,
    pub sessions: HashMap<SessionId, SessionState>,
    pub histories: HashMap<SessionId, History>,
    pub terminals: Vec<TerminalInfo>,
    pub default_worktree: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default_provider: Option<forkyard_core::Provider>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default_preset: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub agent_presets: Vec<forkyard_core::AgentPreset>,
    pub companion_enabled: bool,
    pub pairing: Value,
    pub notice: Option<String>,
    /// Pending window captures for viewers to perform.
    #[serde(default)]
    pub screenshots: Vec<ScreenshotRequest>,
}

/// Where pairing an iPhone stands.
#[derive(Clone, Serialize, Deserialize)]
pub enum PairingStatus {
    Closed,
    Active { code: String, seconds_left: u64 },
    Expired,
    Locked,
    Paired,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ScreenshotRequest {
    pub id: Uuid,
    pub path: PathBuf,
    #[serde(default)]
    pub view: Option<String>,
    #[serde(default)]
    pub input: Vec<ScreenshotInput>,
}

/// One pointer action at a position given in pixels of the screenshot.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct ScreenshotInput {
    pub action: PointerAction,
    pub x: f32,
    pub y: f32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum PointerAction {
    Click,
    RightClick,
    /// Move the pointer there and leave it, as for a tooltip.
    Hover,
}

/// `done` is false while waiting; then `error` tells whether the PNG was written.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ScreenshotState {
    pub done: bool,
    pub error: Option<String>,
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::terminal::{TerminalFrame, TerminalState};
    use alacritty_terminal::{
        grid::{Dimensions, Scroll},
        term::TermMode,
    };
    use serde_json::json;
    /// A deploy restarts the backend under a running window, so viewers and
    /// backends on either side of workspace versions must still understand
    /// each other.
    #[test]
    fn watches_without_workspace_versions_still_receive_workspaces() {
        let old_watch = json!({"command": "watch", "params": {"sessions": [], "terminals": []}});
        let Command::Watch { workspace, .. } = serde_json::from_value(old_watch).unwrap() else {
            panic!("not a watch");
        };
        assert_eq!(workspace, None);

        let mut old_snapshot = json!({
            "instance": Uuid::nil(),
            "revision": 1,
            "pid": 1,
            "version": "old",
            "workspace": Workspace::default(),
            "sessions": {},
            "histories": {},
            "terminals": [],
            "default_worktree": true,
            "companion_enabled": false,
            "pairing": "closed",
            "notice": null,
        });
        let snapshot: Snapshot = serde_json::from_value(old_snapshot.clone()).unwrap();
        assert!(snapshot.workspace.is_some());
        assert_eq!(snapshot.workspace_version, 0);
        // What an old viewer reads from a new backend's reply.
        old_snapshot["workspace_version"] = json!(7);
        let sent = serde_json::to_value(serde_json::from_value::<Snapshot>(old_snapshot).unwrap())
            .unwrap();
        assert!(sent["workspace"].is_object());
    }
    #[test]
    fn reconnect_restores_terminal_grid_cursor_colors_modes_and_unicode() {
        let mut host = TerminalState::new(4, 20);
        host.process("shell世界\r\n".as_bytes());
        host.process(b"\x1b[?1049h\x1b[2J\x1b[H\x1b[31mTUI\x1b[?2004h\x1b[?1006h\x1b[?1000h\x1b[?1h\x1b[3;5H\x1b[6 q");
        let wire = serde_json::to_vec(&TerminalFrame::capture(&host)).unwrap();
        let frame: TerminalFrame = serde_json::from_slice(&wire).unwrap();
        let mut viewer = TerminalState::new(30, 100);
        frame.apply(&mut viewer);
        assert_eq!(viewer.contents(), host.contents());
        assert_eq!(
            viewer.term.grid().cursor.point,
            host.term.grid().cursor.point
        );
        assert!(viewer.term.mode().contains(
            TermMode::ALT_SCREEN
                | TermMode::BRACKETED_PASTE
                | TermMode::APP_CURSOR
                | TermMode::SGR_MOUSE
        ));
        assert_eq!(viewer.term.cursor_style(), host.term.cursor_style());
        host.process(b"\x1b[?1049l");
        TerminalFrame::capture(&host).apply(&mut viewer);
        assert_eq!(viewer.contents(), host.contents());
        assert!(!viewer.term.mode().contains(TermMode::ALT_SCREEN));
        assert!(viewer.contents().contains("世界"));
    }
    #[test]
    fn viewer_scroll_is_local_and_snapshot_history_is_bounded() {
        let mut host = TerminalState::new(3, 20);
        for n in 0..5000 {
            host.process(format!("line {n}\r\n").as_bytes());
        }
        let frame = TerminalFrame::capture(&host);
        assert!(frame.grid.total_lines() <= 2003);
        for line in -2000..3 {
            assert_eq!(
                frame.grid[alacritty_terminal::index::Line(line)],
                host.term.grid()[alacritty_terminal::index::Line(line)]
            );
        }
        let mut viewer = TerminalState::new(3, 20);
        frame.apply(&mut viewer);
        viewer.term.scroll_display(Scroll::Delta(10));
        let offset = viewer.term.grid().display_offset();
        TerminalFrame::capture(&host).apply(&mut viewer);
        assert_eq!(viewer.term.grid().display_offset(), offset);
        assert_eq!(host.term.grid().display_offset(), 0);
    }

    #[test]
    fn typed_terminal_replies_preserve_the_existing_wire_format() {
        use crate::wire::{read_frame, write_frame};

        let mut host = TerminalState::new(30, 100);
        for line in 0..100 {
            host.process(format!("\x1b[31mline {line} 世界\x1b[0m\r\n").as_bytes());
        }
        let frame = TerminalFrame::capture(&host);
        let instance = Uuid::new_v4();
        // Existing services send Value payloads; updated viewers decode the
        // same bytes directly without allocating a second terminal tree.
        let mut wire = Vec::new();
        write_frame(
            &mut wire,
            &Response {
                instance,
                revision: 42,
                result: Ok(serde_json::to_value(&frame).unwrap()),
            },
        )
        .unwrap();
        let response: Response<TerminalFrame> = read_frame(&mut wire.as_slice()).unwrap();
        assert_eq!(response.instance, instance);
        assert_eq!(response.revision, 42);
        assert_eq!(
            serde_json::to_value(response.result.unwrap()).unwrap(),
            serde_json::to_value(&frame).unwrap()
        );

        // The persistent host's bare Result envelope is compatible too.
        wire.clear();
        write_frame(
            &mut wire,
            &Ok::<_, String>(serde_json::to_value(&frame).unwrap()),
        )
        .unwrap();
        let reply: Result<TerminalFrame, String> = read_frame(&mut wire.as_slice()).unwrap();
        let mut viewer = TerminalState::new(30, 100);
        reply.unwrap().apply(&mut viewer);
        assert_eq!(viewer.contents(), host.contents());
        assert_eq!(
            viewer.term.grid().history_size(),
            host.term.grid().history_size()
        );

        wire.clear();
        write_frame(
            &mut wire,
            &Response::<Value> {
                instance,
                revision: 43,
                result: Err("Backend restarted".into()),
            },
        )
        .unwrap();
        let response: Response<TerminalFrame> = read_frame(&mut wire.as_slice()).unwrap();
        assert_eq!(response.result.err().as_deref(), Some("Backend restarted"));
    }
}
