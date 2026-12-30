use forkyard_core::{
    IntegrationJob, IntegrationStatus, ManagerNotification, ProjectFolder, Provider, SessionRole,
    SessionStatus, Store, Workspace,
};

fn fixture() -> (Workspace, forkyard_core::SessionId) {
    let mut state = Workspace::default();
    let project = state
        .add_project("Project", std::env::temp_dir(), "main")
        .unwrap();
    let session = state
        .create_session(
            project,
            "Original",
            "Keep my task",
            Provider::Codex,
            SessionRole::Coordinator,
        )
        .unwrap();
    (state, session)
}

#[test]
fn rename_and_archive_restore_survive_restart_without_relaunching() {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::new(dir.path().join("workspace.json"));
    let (mut state, id) = fixture();
    let session = state.session_mut(id).unwrap();
    session.status = SessionStatus::Running;
    session.resume_on_startup = true;
    session.provider_session_id = Some("existing-conversation".into());
    assert!(state.rename_session(id, " \n ").is_err());
    assert!(state.rename_session(id, "two\nlines").is_err());
    state.rename_session(id, "  A better name 🧭  ").unwrap();
    state.archive_session(id).unwrap();
    store.save(&state).unwrap();
    let mut restored = store.load().unwrap();
    assert!(!restored.recover_after_restart());
    let session = restored.session(id).unwrap();
    assert_eq!(session.title, "A better name 🧭");
    assert!(session.is_archived());
    assert!(!session.can_auto_resume());
    restored.restore_session(id).unwrap();
    let session = restored.session(id).unwrap();
    assert_eq!(session.status, SessionStatus::Idle);
    assert!(!session.resume_on_startup);
    assert_eq!(session.prompt, "Keep my task");
    assert_eq!(
        session.provider_session_id.as_deref(),
        Some("existing-conversation")
    );
}

#[test]
fn paused_sessions_survive_restart_without_changing_connection_or_workflow_state() {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::new(dir.path().join("workspace.json"));
    let (mut state, id) = fixture();
    let session = state.session_mut(id).unwrap();
    session.status = SessionStatus::Idle;
    session.provider_session_id = Some("saved-conversation".into());
    session.resume_on_startup = true;
    state.set_session_paused(id, true).unwrap();
    store.save(&state).unwrap();
    let mut restarted = store.load().unwrap();
    restarted.recover_after_restart();
    let session = restarted.session(id).unwrap();
    assert!(session.paused);
    assert!(!session.is_archived());
    assert!(session.can_auto_resume());
    assert_eq!(session.status, SessionStatus::Idle);
    restarted.set_session_paused(id, false).unwrap();
    assert!(!restarted.session(id).unwrap().paused);
    restarted.set_session_paused(id, true).unwrap();
    restarted.archive_session(id).unwrap();
    restarted.restore_session(id).unwrap();
    assert!(!restarted.session(id).unwrap().paused);
}

#[test]
fn old_workspaces_default_to_active_and_new_questions_reactivate_paused_sessions() {
    let (mut state, id) = fixture();
    state.session_mut(id).unwrap().status = SessionStatus::Idle;
    let mut old = serde_json::to_value(&state).unwrap();
    old["sessions"][0].as_object_mut().unwrap().remove("paused");
    let restored: Workspace = serde_json::from_value(old).unwrap();
    assert!(!restored.session(id).unwrap().paused);
    state.set_session_paused(id, true).unwrap();
    assert!(state.ask_user(id, " ".into()).is_err());
    assert!(state.session(id).unwrap().paused);
    state.ask_user(id, "Which approach?".into()).unwrap();
    assert!(!state.session(id).unwrap().paused);
}

/// Agents in older sessions were told to use Forkyard's MCP tools, and a
/// resumed conversation may still hold those instructions.
#[test]
fn new_sessions_use_shell_commands_and_older_ones_keep_their_tools() {
    let (state, id) = fixture();
    assert!(state.session(id).unwrap().cli_commands);
    let mut old = serde_json::to_value(&state).unwrap();
    let session = old["sessions"][0].as_object_mut().unwrap();
    assert!(session.remove("cli_commands").is_some());
    let restored: Workspace = serde_json::from_value(old).unwrap();
    assert!(!restored.session(id).unwrap().cli_commands);
}

#[test]
fn archive_preserves_workflow_state_and_protects_in_flight_setup_and_integration() {
    let (mut state, id) = fixture();
    for status in [
        SessionStatus::Queued,
        SessionStatus::ReadyToIntegrate,
        SessionStatus::Integrated,
        SessionStatus::Failed,
    ] {
        state.session_mut(id).unwrap().status = status;
        state.archive_session(id).unwrap();
        state.restore_session(id).unwrap();
        assert_eq!(state.session(id).unwrap().status, status);
    }
    for status in [SessionStatus::Provisioning, SessionStatus::Integrating] {
        state.session_mut(id).unwrap().status = status;
        assert!(state.archive_session(id).is_err());
        assert!(state.set_session_paused(id, true).is_err());
        assert!(state.delete_session(id).is_err());
        assert_eq!(state.session(id).unwrap().status, status);
    }
    state.session_mut(id).unwrap().status = SessionStatus::ReadyToIntegrate;
    state.integrations.push(IntegrationJob {
        merge: None,
        id: uuid::Uuid::new_v4(),
        project_id: state.session(id).unwrap().project_id,
        session_id: id,
        source_commit: "a".repeat(40),
        status: IntegrationStatus::Queued,
        last_error: None,
    });
    assert!(state.archive_session(id).is_err());
    assert!(state.delete_session(id).is_err());
    assert!(state.set_session_paused(id, true).is_err());
}

#[test]
fn deleting_a_manager_cleans_references_and_persists_history_cleanup() {
    let (mut state, manager) = fixture();
    let project = state.session(manager).unwrap().project_id;
    let child = state
        .create_session(
            project,
            "Worker",
            "Task",
            Provider::Codex,
            SessionRole::Worker,
        )
        .unwrap();
    state.session_mut(child).unwrap().parent_session_id = Some(manager);
    state.ask_user(manager, "Manager question".into()).unwrap();
    state.ask_user(child, "Worker question".into()).unwrap();
    state.manager_notifications.push(ManagerNotification {
        id: uuid::Uuid::new_v4(),
        manager,
        text: "Worker finished".into(),
    });
    state.integrations.push(IntegrationJob {
        merge: None,
        id: uuid::Uuid::new_v4(),
        project_id: project,
        session_id: manager,
        source_commit: "a".repeat(40),
        status: IntegrationStatus::Landed,
        last_error: None,
    });
    state.delete_session(manager).unwrap();
    state.validate().unwrap();
    assert!(state.session(manager).is_err());
    assert_eq!(state.session(child).unwrap().parent_session_id, None);
    assert_eq!(state.questions.len(), 1);
    assert!(state.manager_notifications.is_empty());
    assert!(state.integrations.is_empty());
    let restored: Workspace = serde_json::from_slice(&serde_json::to_vec(&state).unwrap()).unwrap();
    assert_eq!(restored.pending_session_deletions, vec![manager]);
    state.pending_session_deletions.push(child);
    assert!(
        state.validate().is_err(),
        "cleanup must never target a retained session"
    );
}

#[test]
fn deleting_a_project_takes_its_sessions_and_todos_and_leaves_other_projects_alone() {
    use forkyard_core::{TodoKind, TodoOwner};
    let mut state = Workspace::default();
    let worker = |state: &mut Workspace, project, title: &str| {
        state
            .create_session(project, title, "Task", Provider::Codex, SessionRole::Worker)
            .unwrap()
    };
    let doomed = state
        .add_project("Doomed", std::env::temp_dir().join("doomed"), "main")
        .unwrap();
    let kept = state
        .add_project("Kept", std::env::temp_dir().join("kept"), "main")
        .unwrap();
    let (first, second) = (
        worker(&mut state, doomed, "First"),
        worker(&mut state, doomed, "Second"),
    );
    let other = worker(&mut state, kept, "Other");
    state.archive_session(second).unwrap();
    // A session elsewhere started by one that is going.
    state.session_mut(other).unwrap().parent_session_id = Some(first);
    state.ask_user(first, "Question".into()).unwrap();
    for owner in [
        TodoOwner::Project(doomed),
        TodoOwner::Session(first),
        TodoOwner::Project(kept),
    ] {
        state.add_todo(owner, TodoKind::Todo, "Todo", "").unwrap();
    }
    let job = |session, status| IntegrationJob {
        merge: None,
        id: uuid::Uuid::new_v4(),
        project_id: doomed,
        session_id: session,
        source_commit: "a".repeat(40),
        status,
        last_error: None,
    };
    state
        .integrations
        .push(job(first, IntegrationStatus::Blocked));

    // One session in the middle of a merge holds the whole project.
    state
        .integrations
        .push(job(second, IntegrationStatus::Queued));
    let error = state.delete_project(doomed).unwrap_err().to_string();
    assert!(error.starts_with("Session “Second”: "), "{error}");
    assert_eq!(state.sessions.len(), 3);
    state.integrations.pop();

    state.delete_project(doomed).unwrap();
    state.validate().unwrap();
    assert_eq!(
        state.projects.iter().map(|p| p.id).collect::<Vec<_>>(),
        [kept]
    );
    assert_eq!(
        state.sessions.iter().map(|s| s.id).collect::<Vec<_>>(),
        [other]
    );
    assert_eq!(state.session(other).unwrap().parent_session_id, None);
    assert!(state.questions.is_empty() && state.integrations.is_empty());
    assert_eq!(state.todos.len(), 1);
    assert_eq!(state.todos[0].owner, TodoOwner::Project(kept));
    // The sessions' saved history is cleaned up as when deleting them one by one.
    assert_eq!(state.pending_session_deletions, [first, second]);
    assert!(state.delete_project(doomed).is_err());
}

#[test]
fn only_primary_repositories_with_distinct_worktree_bases_can_be_shared() {
    let mut state = Workspace::default();
    let repo = std::env::temp_dir().join("apps");
    let extra = repo.with_file_name("extra");
    let plain = repo.with_file_name("plain");
    let first = state.add_project("First", repo.clone(), "main").unwrap();
    state.projects[0].default_base_branch = "develop".into();
    assert!(
        state
            .add_project("Same base", repo.clone(), "develop")
            .is_err()
    );
    assert!(state.add_project("No branch", repo.clone(), "").is_err());
    state.add_project("Second", repo.clone(), "stable").unwrap();
    state.add_project("Plain", plain.clone(), "").unwrap();
    assert!(state.add_project("Duplicate", plain, "main").is_err());
    let folder = |path| ProjectFolder {
        path,
        target_branch: Some("main".into()),
    };
    assert!(state.add_folder(first, folder(repo)).is_err());
    state.add_folder(first, folder(extra.clone())).unwrap();
    assert!(state.add_project("Duplicate", extra, "stable").is_err());
}

#[test]
fn a_project_takes_a_new_name_that_no_other_project_has() {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::new(dir.path().join("workspace.json"));
    let (mut state, session) = fixture();
    let project = state.session(session).unwrap().project_id;
    let other = state
        .add_project("Storefront", dir.path().join("storefront"), "main")
        .unwrap();
    let folder = state.projects[0].repository.clone();

    state.rename_project(project, "  Back office \n").unwrap();
    assert_eq!(state.projects[0].name, "Back office");
    // Only the name changes: the folder, the sessions and their project stay.
    assert_eq!(state.projects[0].repository, folder);
    assert_eq!(state.session(session).unwrap().project_id, project);
    store.save(&state).unwrap();
    assert_eq!(store.load().unwrap().projects[0].name, "Back office");

    for (name, problem) in [
        ("  ", "Give the project a name"),
        ("Back\noffice", "Use a single line for the project name"),
        ("storefront", "Another project is already called storefront"),
    ] {
        let error = state.rename_project(project, name).unwrap_err();
        assert_eq!(error.to_string(), problem);
    }
    assert_eq!(state.projects[0].name, "Back office");
    // A project can change the case of its own name, or keep it.
    state.rename_project(project, "back office").unwrap();
    assert_eq!(state.projects[0].name, "back office");
    state.rename_project(other, "Storefront").unwrap();
    assert!(
        state
            .rename_project(uuid::Uuid::new_v4(), "Nowhere")
            .is_err()
    );

    // Forkyard's own projects keep the names it gave them, and are not in the way.
    state.projects[1].manager = true;
    let error = state.rename_project(other, "Mine").unwrap_err();
    assert_eq!(error.to_string(), "Forkyard names this project itself");
    state.rename_project(project, "Storefront").unwrap();
    state.projects[1].manager = false;
    state.projects[1].miscellaneous = true;
    assert!(state.rename_project(other, "Mine").is_err());
    assert_eq!(state.projects[1].name, "Storefront");
}

#[test]
fn forkyard_own_projects_cannot_be_deleted() {
    let (mut state, session) = fixture();
    let project = state.session(session).unwrap().project_id;
    state.projects[0].manager = true;
    assert!(state.delete_project(project).is_err());
    state.projects[0].manager = false;
    state.projects[0].miscellaneous = true;
    assert!(state.delete_project(project).is_err());
    assert!(state.session(session).is_ok());
}

#[test]
fn viewers_see_the_same_workspace_whatever_the_runtime_checkpoint() {
    let (state, session) = fixture();
    let mut next = state.clone();
    next.runtime_checkpoint = Some((uuid::Uuid::new_v4(), 42));
    assert!(state.same_for_viewers(&next));
    next.session_mut(session).unwrap().title = "Renamed".into();
    assert!(!state.same_for_viewers(&next));
}

/// Workspaces saved before every agent could take a model, be imported from,
/// or repair a merge.
#[test]
fn earlier_saved_names_and_queue_settings_still_load() {
    let mut workspace = Workspace::default();
    let project = workspace
        .add_project("Repo", std::env::temp_dir(), "main")
        .unwrap();
    let session = workspace
        .create_session(project, "Task", "", Provider::Claude, SessionRole::Worker)
        .unwrap();
    let mut saved = serde_json::to_value(&workspace).unwrap();
    let stored = saved["sessions"][0].as_object_mut().unwrap();
    assert!(stored.remove("imported").is_some() && !stored.contains_key("model_options"));
    stored.insert(
        "codex_options".into(),
        serde_json::json!({"model": "one", "reasoning_effort": "high"}),
    );
    stored.insert(
        "imported_codex".into(),
        serde_json::json!({"home": "/home/agent", "transcript": null}),
    );
    saved["projects"][0]["merge_agent"] =
        serde_json::json!({"model": "two", "reasoning_effort": "medium", "check_command": "true"});
    let loaded: Workspace = serde_json::from_value(saved).unwrap();
    let session = loaded.session(session).unwrap();
    assert_eq!(
        session.model_options.as_ref().unwrap().model.as_deref(),
        Some("one")
    );
    assert_eq!(
        session.imported.as_ref().unwrap().home,
        std::path::PathBuf::from("/home/agent")
    );
    let queue = &loaded.projects[0].merge_agent;
    assert_eq!(
        (queue.provider, queue.options().unwrap().model.as_deref()),
        (Provider::default(), Some("two"))
    );
    // Saved again under the names every agent shares.
    let resaved = serde_json::to_value(&loaded).unwrap();
    assert!(resaved["sessions"][0].get("codex_options").is_none());
    assert_eq!(resaved["sessions"][0]["model_options"]["model"], "one");
    assert!(resaved["sessions"][0]["imported"].is_object());
    // A queue that names no model leaves its agent's own.
    assert_eq!(forkyard_core::MergeAgentSettings::default().options(), None);
}

#[test]
fn a_preset_names_an_agent_with_the_model_and_effort_it_starts() {
    use forkyard_core::{AgentPreset, MAX_AGENT_PRESETS, ModelOptions};
    let preset = |name: &str, provider, model: &str, effort: &str| AgentPreset {
        name: name.into(),
        provider,
        model: model.into(),
        reasoning_effort: effort.into(),
    };
    let opus = preset("Opus · medium", Provider::Claude, "opus", "medium");
    assert_eq!(
        opus.options(),
        Some(ModelOptions {
            model: Some("opus".into()),
            reasoning_effort: Some("medium".into()),
        })
    );
    // An empty model or effort leaves the agent's own, and is not saved.
    let quick = preset("Quick", Provider::Codex, "", "low");
    assert_eq!(quick.options().unwrap().model, None);
    assert_eq!(
        serde_json::to_value(&quick).unwrap(),
        serde_json::json!({"name": "Quick", "provider": "codex", "reasoning_effort": "low"})
    );
    let agent: AgentPreset =
        serde_json::from_value(serde_json::json!({"name": "Pi", "provider": "pi"})).unwrap();
    assert_eq!(agent, preset("Pi", Provider::Pi, "", ""));
    assert_eq!(agent.options(), None);

    // Two presets are the same choice whatever they are called.
    assert!(opus.same_choice(&preset("Another", Provider::Claude, "opus", "medium")));
    assert!(!opus.same_choice(&preset("Opus · medium", Provider::Claude, "opus", "high")));
    assert!(!opus.same_choice(&preset("Opus · medium", Provider::Codex, "opus", "medium")));

    // A name is short, trimmed text. The model and effort are checked as
    // they are for a session.
    let long = "n".repeat(41);
    for name in ["", " Padded", "Two\nlines", long.as_str()] {
        assert!(preset(name, Provider::Claude, "", "").validate().is_err());
    }
    preset(&"é".repeat(40), Provider::Claude, "", "")
        .validate()
        .unwrap();
    assert!(
        preset("Flag", Provider::Claude, "--model", "")
            .validate()
            .is_err()
    );
    assert!(
        preset("Level", Provider::Claude, "", "Very High")
            .validate()
            .is_err()
    );

    // A list has no two presets of one name, and an end.
    AgentPreset::validate_all(&[opus.clone(), quick.clone(), agent]).unwrap();
    let twice = [
        opus.clone(),
        preset("Opus · medium", Provider::Codex, "", ""),
    ];
    assert!(AgentPreset::validate_all(&twice).is_err());
    let many = |count| {
        (0..count)
            .map(|index| preset(&format!("Preset {index}"), Provider::Claude, "", ""))
            .collect::<Vec<_>>()
    };
    AgentPreset::validate_all(&many(MAX_AGENT_PRESETS)).unwrap();
    assert!(AgentPreset::validate_all(&many(MAX_AGENT_PRESETS + 1)).is_err());
}

/// Completion workflows are gone. What they saved is dropped on load, and a
/// session they finished reads as archived.
#[test]
fn what_completion_workflows_saved_is_dropped_on_load() {
    let (state, session) = fixture();
    let mut saved = serde_json::to_value(&state).unwrap();
    let project = saved["projects"][0]["id"].clone();
    saved["completions"] = serde_json::json!([
        {"id": uuid::Uuid::new_v4(), "project_id": project, "session_id": session, "status": "complete"}
    ]);
    saved["projects"][0]["completion"] = serde_json::json!({"enabled": true, "remote": "origin"});
    saved["projects"][0]["completion_presets"] = serde_json::json!([{"name": "Release"}]);
    saved["sessions"][0]["completion_setup"] = serde_json::json!({"project": project});
    saved["sessions"][0]["status"] = serde_json::json!("completed");

    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("workspace.json");
    std::fs::write(&path, serde_json::to_vec(&saved).unwrap()).unwrap();
    let store = Store::new(path.clone());
    let mut loaded = store.load().unwrap();
    assert_eq!(
        loaded.session(session).unwrap().status,
        SessionStatus::Archived
    );
    loaded.restore_session(session).unwrap();
    assert_eq!(loaded.session(session).unwrap().status, SessionStatus::Idle);

    store.save(&loaded).unwrap();
    let resaved = std::fs::read_to_string(path).unwrap();
    assert!(!resaved.contains("completion") && !resaved.contains("completed"));
}
