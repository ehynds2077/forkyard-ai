use forkyard_core::{
    MAX_COMMAND_LINE, MAX_COMMAND_NAME, MAX_PROJECT_COMMANDS, ProjectCommand, ProjectId,
    SessionTerminal, Store, Workspace,
};
use uuid::Uuid;

fn fixture() -> (Workspace, ProjectId) {
    let mut state = Workspace::default();
    let project = state
        .add_project("Project", std::env::temp_dir().join("project"), "main")
        .unwrap();
    (state, project)
}

fn command(name: &str, line: &str) -> ProjectCommand {
    ProjectCommand {
        id: Uuid::new_v4(),
        name: name.into(),
        command: line.into(),
    }
}

fn names(state: &Workspace) -> Vec<&str> {
    state.projects[0]
        .commands
        .iter()
        .map(|command| command.name.as_str())
        .collect()
}

#[test]
fn a_projects_commands_are_saved_in_order_with_a_default_and_survive_a_restart() {
    let (mut state, project) = fixture();
    assert!(state.projects[0].default_command().is_none());
    let dev = command("  Dev server ", " yarn dev\t");
    let test = command("Test", "cargo test --workspace && yarn test");
    state
        .set_project_commands(project, &[dev.clone(), test.clone()], None)
        .unwrap();
    assert_eq!(names(&state), ["Dev server", "Test"]);
    let saved = &state.projects[0];
    assert_eq!(saved.commands[0].command, "yarn dev");
    assert_eq!(saved.commands[0].id, dev.id);
    // With none chosen, the first is the default.
    assert_eq!(saved.default_command().unwrap().id, dev.id);
    // Agents name a command as the user wrote it, in any case.
    assert_eq!(saved.command_named(" TEST ").unwrap().id, test.id);
    assert!(saved.command_named("Tes").is_none());

    state
        .set_project_commands(project, &[dev.clone(), test.clone()], Some(test.id))
        .unwrap();
    assert_eq!(state.projects[0].default_command().unwrap().id, test.id);

    let dir = tempfile::tempdir().unwrap();
    let store = Store::new(dir.path().join("workspace.json"));
    store.save(&state).unwrap();
    let mut restored = store.load().unwrap();
    assert_eq!(restored, state);
    let mut without = state.clone();
    without.projects[0].commands.clear();
    assert!(!state.same_for_viewers(&without));

    // Deleting the default leaves the first in its place, and a default that
    // is not on the list is not kept.
    restored
        .set_project_commands(project, std::slice::from_ref(&dev), Some(test.id))
        .unwrap();
    assert_eq!(restored.projects[0].default_command, None);
    assert_eq!(restored.projects[0].default_command().unwrap().id, dev.id);
    restored.set_project_commands(project, &[], None).unwrap();
    assert!(restored.projects[0].default_command().is_none());
}

#[test]
fn commands_that_could_not_be_run_or_told_apart_are_refused() {
    let (mut state, project) = fixture();
    let dev = command("Dev server", "yarn dev");
    state
        .set_project_commands(project, std::slice::from_ref(&dev), None)
        .unwrap();
    let same_id = ProjectCommand {
        id: dev.id,
        ..command("Other", "true")
    };
    for (commands, problem) in [
        (vec![command(" ", "yarn dev")], "name"),
        (vec![command("Dev", "  ")], "Say what Dev runs"),
        (vec![command("Two\nlines", "yarn dev")], "single line"),
        // A new line typed into a shell would run what is before it.
        (vec![command("Dev", "yarn\nrm -rf .")], "one line"),
        (vec![command("Dev", "yarn\u{1b}[201~")], "one line"),
        (
            vec![command(&"x".repeat(MAX_COMMAND_NAME + 1), "true")],
            "characters",
        ),
        (
            vec![command("Dev", &"x".repeat(MAX_COMMAND_LINE + 1))],
            "characters",
        ),
        (
            vec![dev.clone(), command("dev SERVER", "true")],
            "already called",
        ),
        (vec![dev.clone(), same_id], "same ID"),
        (
            (0..=MAX_PROJECT_COMMANDS)
                .map(|n| command(&format!("Command {n}"), "true"))
                .collect(),
            "up to",
        ),
    ] {
        let error = state
            .set_project_commands(project, &commands, None)
            .unwrap_err()
            .to_string();
        assert!(error.contains(problem), "{error}");
        // A refused change leaves the saved commands as they were.
        assert_eq!(names(&state), ["Dev server"]);
    }
    assert!(
        state
            .set_project_commands(Uuid::new_v4(), &[], None)
            .is_err()
    );
    // The manager's own folder is not a project of the user's.
    state.projects[0].manager = true;
    assert!(state.set_project_commands(project, &[], None).is_err());
}

#[test]
fn workspaces_saved_before_commands_load_with_none() {
    let (mut state, project) = fixture();
    let session = state
        .create_session(
            project,
            "Builder",
            "",
            forkyard_core::Provider::Codex,
            forkyard_core::SessionRole::Worker,
        )
        .unwrap();
    state.terminals.push(SessionTerminal {
        id: Uuid::new_v4(),
        session,
        title: "Terminal 1".into(),
        closed: false,
        command: None,
    });
    let saved = serde_json::to_value(&state).unwrap();
    // Nothing is written for a project without commands or an ordinary tab,
    // so an older Forkyard reads the same file it always did.
    for key in ["commands", "default_command"] {
        assert!(saved["projects"][0].get(key).is_none(), "{key}");
    }
    assert!(saved["terminals"][0].get("command").is_none());
    let restored: Workspace = serde_json::from_value(saved).unwrap();
    assert!(restored.projects[0].commands.is_empty());
    assert_eq!(restored.terminals[0].command, None);
}
