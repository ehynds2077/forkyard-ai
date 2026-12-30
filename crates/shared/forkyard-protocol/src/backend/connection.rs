//! Finding, starting and calling a workspace's backend. Never replace a
//! running backend.
use super::*;
use crate::{
    launch::{pin_executable, service_command},
    wire::{read_frame, write_frame},
};
use anyhow::{Context, Result, ensure};
use std::{
    fs,
    io::Write,
    net::TcpStream,
    path::Path,
    time::{Duration, Instant},
};

pub fn read_endpoint(root: &Path) -> Result<Endpoint> {
    let endpoint: Endpoint =
        serde_json::from_slice(&fs::read(root.join("backend/endpoint.json"))?)?;
    ensure!(
        endpoint.address.ip().is_loopback(),
        "Backend endpoint must be local"
    );
    Ok(endpoint)
}
pub fn save_endpoint(root: &Path, endpoint: &Endpoint) -> Result<()> {
    let directory = root.join("backend");
    fs::create_dir_all(&directory)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&directory, fs::Permissions::from_mode(0o700))?;
    }
    let mut file = tempfile::NamedTempFile::new_in(&directory)?;
    serde_json::to_writer(&mut file, endpoint)?;
    file.flush()?;
    file.as_file().sync_all()?;
    file.persist(directory.join("endpoint.json"))?;
    Ok(())
}
pub fn exchange(endpoint: &Endpoint, client: Uuid, id: Uuid, command: Command) -> Result<Response> {
    exchange_typed(endpoint, client, id, command)
}

/// Decode directly into the requested response type. Terminal grids contain
/// thousands of cells; an intermediate JSON Value allocates a map per cell.
pub fn exchange_typed<T: serde::de::DeserializeOwned>(
    endpoint: &Endpoint,
    client: Uuid,
    id: Uuid,
    command: Command,
) -> Result<Response<T>> {
    ensure!(
        endpoint.protocol == VERSION,
        "GUI protocol {} is incompatible with running backend protocol {}. The backend was left running",
        VERSION,
        endpoint.protocol
    );
    ensure!(
        CAPABILITIES.iter().all(|capability| endpoint
            .capabilities
            .iter()
            .any(|supported| supported == capability)),
        "This backend is missing capabilities required by this GUI. Use a compatible GUI or explicitly update the backend"
    );
    if matches!(
        command,
        Command::EnqueueMerge(_) | Command::RetryMerge(_) | Command::ConfigureMergeAgent { .. }
    ) || matches!(&command, Command::CreateSession(request) if request.model_options.is_some())
    {
        ensure!(
            endpoint
                .capabilities
                .iter()
                .any(|c| c == MERGE_QUEUE_CAPABILITY),
            "Update the Forkyard backend to use merge queues and session model options"
        );
    }
    // Older backends would drop the check and deploy settings, or lack the command.
    if matches!(
        command,
        Command::ConfigureMergeAgent { .. } | Command::DismissMerge(_)
    ) {
        ensure!(
            endpoint
                .capabilities
                .iter()
                .any(|c| c == MECHANICAL_MERGE_QUEUE_CAPABILITY),
            "Update the Forkyard backend to use the mechanical merge queue"
        );
    }
    // Gate this additive command without preventing viewers or the restart CLI
    // from connecting to a backend that predates project activity settings.
    if matches!(command, Command::ProjectActive { .. }) {
        ensure!(
            endpoint
                .capabilities
                .iter()
                .any(|capability| capability == PROJECT_ACTIVITY_CAPABILITY),
            "Update the Forkyard backend to change active/inactive project settings"
        );
    }
    if matches!(
        command,
        Command::PreviewSessionDeletion(_) | Command::DeleteSessionAndWorktrees { .. }
    ) {
        ensure!(
            endpoint
                .capabilities
                .iter()
                .any(|c| c == SESSION_WORKTREE_DELETION_CAPABILITY),
            "Update the Forkyard backend to delete a session and its worktrees"
        );
    }
    if matches!(
        command,
        Command::PreviewProjectDeletion(_) | Command::DeleteProject { .. }
    ) {
        ensure!(
            endpoint
                .capabilities
                .iter()
                .any(|c| c == PROJECT_DELETION_CAPABILITY),
            "Update the Forkyard backend to delete projects"
        );
    }
    if matches!(command, Command::RenameProject { .. }) {
        ensure!(
            endpoint
                .capabilities
                .iter()
                .any(|c| c == PROJECT_RENAME_CAPABILITY),
            "Update the Forkyard backend to rename projects"
        );
    }
    if matches!(command, Command::SetProjectIcon { .. }) {
        ensure!(
            endpoint
                .capabilities
                .iter()
                .any(|c| c == PROJECT_ICON_CAPABILITY),
            "Update the Forkyard backend to choose project icons"
        );
    }
    if matches!(command, Command::CreateProject { .. }) {
        ensure!(
            endpoint
                .capabilities
                .iter()
                .any(|c| c == PROJECT_CREATION_CAPABILITY),
            "Update the Forkyard backend to create projects"
        );
    }
    // An older backend would silently register the checked-out branch.
    if matches!(
        command,
        Command::AddProject {
            base_branch: Some(_),
            ..
        }
    ) {
        ensure!(
            endpoint
                .capabilities
                .iter()
                .any(|c| c == PROJECT_BASE_CAPABILITY),
            "Update the Forkyard backend to choose a project's base branch"
        );
    }
    if matches!(command, Command::MarkSeen(_)) {
        ensure!(
            endpoint
                .capabilities
                .iter()
                .any(|c| c == SESSION_SEEN_CAPABILITY),
            "Update the Forkyard backend to mark sessions as seen"
        );
    }
    if matches!(
        command,
        Command::AddTodo { .. }
            | Command::EditTodo { .. }
            | Command::CompleteTodo { .. }
            | Command::DeleteTodo(_)
    ) {
        ensure!(
            endpoint.capabilities.iter().any(|c| c == TODOS_CAPABILITY),
            "Update the Forkyard backend to use todos"
        );
    }
    // An older backend would save the text and drop the images.
    if match &command {
        Command::AddTodo { images, .. } => !images.is_empty(),
        Command::EditTodo { images, .. } => !images.is_empty(),
        Command::MoveTodo { .. } => true,
        _ => false,
    } {
        ensure!(
            endpoint
                .capabilities
                .iter()
                .any(|c| c == TODO_IMAGES_AND_ORDER_CAPABILITY),
            "Update the Forkyard backend to attach images to todos or change their order"
        );
    }
    if matches!(command, Command::AssignTodo { .. }) {
        ensure!(
            endpoint
                .capabilities
                .iter()
                .any(|c| c == TODO_ASSIGNMENT_CAPABILITY),
            "Update the Forkyard backend to give a todo to a session"
        );
    }
    // An older backend would add the todo and leave it out of the section.
    if match &command {
        Command::AddTodo { section, .. } => section.is_some(),
        Command::PlaceTodo { .. }
        | Command::AddTodoSection { .. }
        | Command::RenameTodoSection { .. }
        | Command::MoveTodoSection { .. }
        | Command::DeleteTodoSection(_) => true,
        _ => false,
    } {
        ensure!(
            endpoint
                .capabilities
                .iter()
                .any(|c| c == TODO_SECTIONS_CAPABILITY),
            "Update the Forkyard backend to put todos in sections"
        );
    }
    // An older backend would start the session and leave the todo where it is.
    if matches!(&command, Command::CreateSession(request) if request.todo.is_some()) {
        ensure!(
            endpoint
                .capabilities
                .iter()
                .any(|c| c == TODO_NEW_SESSION_CAPABILITY),
            "Update the Forkyard backend to start a session with a todo"
        );
    }
    if matches!(
        command,
        Command::ProjectCommands { .. } | Command::RunCommand { .. }
    ) {
        ensure!(
            endpoint
                .capabilities
                .iter()
                .any(|c| c == PROJECT_COMMANDS_CAPABILITY),
            "Update the Forkyard backend to save and run project commands"
        );
    }
    if matches!(command, Command::MergeTarget { .. }) {
        ensure!(
            endpoint
                .capabilities
                .iter()
                .any(|c| c == MERGE_TARGET_CAPABILITY),
            "Update the Forkyard backend to change a project's target branch"
        );
    }
    if matches!(command, Command::AgentPresets(_)) {
        ensure!(
            endpoint
                .capabilities
                .iter()
                .any(|c| c == AGENT_PRESETS_CAPABILITY),
            "Update the Forkyard backend to save agent presets"
        );
    }
    if matches!(command, Command::SessionDefaults { .. }) {
        ensure!(
            endpoint
                .capabilities
                .iter()
                .any(|c| c == DEFAULT_AGENT_CAPABILITY),
            "Update the Forkyard backend to set a default agent"
        );
    }
    if matches!(
        command,
        Command::Instructions | Command::SetInstructions { .. } | Command::SetGuidePage { .. }
    ) {
        ensure!(
            endpoint
                .capabilities
                .iter()
                .any(|c| c == INSTRUCTIONS_CAPABILITY),
            "Update the Forkyard backend to edit agent instructions"
        );
    }
    if matches!(command, Command::Changes { .. }) {
        ensure!(
            endpoint
                .capabilities
                .iter()
                .any(|c| c == CHANGES_CAPABILITY),
            "Update the Forkyard backend to review changed files"
        );
    }
    if matches!(&command, Command::ChangeBranches { .. })
        || matches!(&command, Command::Changes { comparison, .. }
            if comparison != &forkyard_git::changes::Comparison::Session)
    {
        ensure!(
            endpoint
                .capabilities
                .iter()
                .any(|c| c == CHANGE_COMPARISON_CAPABILITY),
            "Update the Forkyard backend to compare branches or review unstaged changes"
        );
    }
    if let Command::GitOverview { projects, .. } = &command {
        let required = if projects.is_some() {
            GIT_PROJECT_FILTER_CAPABILITY
        } else {
            GIT_OVERVIEW_CAPABILITY
        };
        ensure!(
            endpoint
                .capabilities
                .iter()
                .any(|capability| capability == required),
            "Update the Forkyard backend to view Git comparisons for the selected projects"
        );
    }
    // Older backends return the same Inventory with all inspections complete,
    // which also answers for the worktrees a viewer asks about by name.
    let supports = |capability: &str| endpoint.capabilities.iter().any(|c| c == capability);
    let command = match command {
        Command::ListWorktrees if !supports(WORKTREE_LIST_CAPABILITY) => Command::Worktrees,
        Command::InspectWorktrees { .. } if !supports(WORKTREE_INSPECT_CAPABILITY) => {
            Command::Worktrees
        }
        command => command,
    };
    let mut stream = TcpStream::connect_timeout(&endpoint.address, Duration::from_secs(1))
        .context("Forkyard backend is unavailable")?;
    stream.set_nodelay(true)?;
    stream.set_read_timeout(Some(command.response_timeout() + Duration::from_secs(5)))?;
    stream.set_write_timeout(Some(Duration::from_secs(5)))?;
    write_frame(
        &mut stream,
        &Request {
            protocol: VERSION,
            instance: endpoint.instance,
            token: endpoint.token.clone(),
            client,
            id,
            command,
        },
    )?;
    let response: Response<T> = read_frame(&mut stream)?;
    ensure!(
        response.instance == endpoint.instance,
        "Backend instance changed. Reconnect before continuing"
    );
    Ok(response)
}

pub fn ensure_running(root: &Path, executable: &Path, name: &str) -> Result<Endpoint> {
    fs::create_dir_all(root)?;
    // A startup mutex serializes racing GUI launches without owning workspace data.
    let startup = forkyard_core::Store::new(root.join("backend-startup.json")).acquire_lock();
    if startup.is_err() {
        let deadline = Instant::now() + Duration::from_secs(15);
        while Instant::now() < deadline {
            if let Ok(endpoint) = read_endpoint(root)
                && probe(&endpoint).is_ok()
            {
                return Ok(endpoint);
            }
            std::thread::sleep(Duration::from_millis(100));
        }
        anyhow::bail!("Another viewer is starting the backend. Try again shortly");
    }
    let _startup = startup?;
    if let Ok(endpoint) = read_endpoint(root) {
        // A reachable incompatible backend must never be replaced automatically.
        if TcpStream::connect_timeout(&endpoint.address, Duration::from_millis(300)).is_ok() {
            probe(&endpoint)?;
            return Ok(endpoint);
        }
    }
    // Detect legacy GUI ownership before launching anything.
    drop(forkyard_core::Store::new(root.join("workspace.json")).acquire_lock()
        .context("This workspace is owned by an older Forkyard GUI. Its first migration requires closing that app once")?);
    let pinned = pin_executable(root, executable, "backend")?;
    let directory = root.join("backend");
    fs::create_dir_all(&directory)?;
    let log = fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(directory.join("service.log"))?;
    let mut child = service_command(&pinned)
        .arg("--backend")
        .arg(root)
        .env("FORKYARD_DATA_DIR", root)
        .env("FORKYARD_BACKEND_NAME", name)
        .env("FORKYARD_GUI_EXECUTABLE", executable)
        .stdout(log.try_clone()?)
        .stderr(log)
        .spawn()
        .context("Start Forkyard backend")?;
    let deadline = Instant::now() + Duration::from_secs(15);
    while Instant::now() < deadline {
        if let Some(status) = child.try_wait()? {
            anyhow::bail!(
                "Backend exited ({status}). See {}",
                directory.join("service.log").display()
            );
        }
        if let Ok(endpoint) = read_endpoint(root)
            && endpoint.pid == child.id()
            && probe(&endpoint).is_ok()
        {
            return Ok(endpoint);
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    anyhow::bail!(
        "Backend is still starting. See {}",
        directory.join("service.log").display()
    )
}
fn probe(endpoint: &Endpoint) -> Result<()> {
    exchange(
        endpoint,
        Uuid::new_v4(),
        Uuid::new_v4(),
        Command::Watch {
            sessions: vec![],
            terminals: vec![],
            workspace: None,
        },
    )?
    .result
    .map_err(anyhow::Error::msg)?;
    Ok(())
}
