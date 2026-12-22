use forkyard_core::{ManagedWorktree, Provider, SessionRole, SessionStatus, Store, Workspace};

fn project(state: &mut Workspace, name: &str) -> forkyard_core::ProjectId {
    state
        .add_project(name, std::env::temp_dir().join(name), "main")
        .unwrap()
}

#[test]
fn legacy_projects_keep_their_base_and_branch_preferences_round_trip() {
    let mut state = Workspace::default();
    let id = project(&mut state, "branch defaults");
    assert!(!state.projects[0].inactive);
    let mut legacy = serde_json::to_value(&state).unwrap();
    let project = legacy["projects"][0].as_object_mut().unwrap();
    project.remove("default_base_branch");
    project.remove("favorite_base_branches");
    project.remove("inactive");
    let mut loaded: Workspace = serde_json::from_value(legacy).unwrap();
    assert!(!loaded.projects[0].inactive);
    assert_eq!(loaded.projects[0].base_branch(), Some("main"));
    assert!(loaded.projects[0].favorite_base_branches.is_empty());
    loaded.projects[0].default_base_branch = "develop".into();
    loaded.projects[0].favorite_base_branches = vec!["main".into(), "release/stable".into()];
    loaded.projects[0].inactive = true;
    let directory = tempfile::tempdir().unwrap();
    let store = Store::new(directory.path().join("workspace.json"));
    store.save(&loaded).unwrap();
    let saved = store.load().unwrap();
    assert_eq!(saved.projects[0].id, id);
    assert_eq!(saved.projects[0].base_branch(), Some("develop"));
    assert_eq!(
        saved.projects[0].favorite_base_branches,
        ["main", "release/stable"]
    );
    assert_eq!(saved.projects[0].target_branch, "main");
    assert!(saved.projects[0].inactive);
}

#[test]
fn interactive_sessions_persist_without_an_initial_task() {
    let directory = tempfile::tempdir().unwrap();
    let store = Store::new(directory.path().join("workspace.json"));
    let mut state = Workspace::default();
    let project = project(&mut state, "interactive");
    let id = state
        .create_session(
            project,
            "Codex session",
            "",
            Provider::Codex,
            SessionRole::Worker,
        )
        .unwrap();
    store.save(&state).unwrap();
    let restored = store.load().unwrap();
    assert_eq!(restored.session(id).unwrap().prompt, "");
    assert!(
        state
            .create_session(project, "", "", Provider::Codex, SessionRole::Worker)
            .is_err()
    );
}

fn ready_session(
    state: &mut Workspace,
    project: forkyard_core::ProjectId,
) -> forkyard_core::SessionId {
    let id = state
        .create_session(
            project,
            "Fix playback",
            "Fix the transport",
            Provider::Codex,
            SessionRole::Worker,
        )
        .unwrap();
    state.transition(id, SessionStatus::Provisioning).unwrap();
    state.session_mut(id).unwrap().worktree = Some(ManagedWorktree {
        path: std::env::temp_dir().join(id.to_string()),
        branch: format!("forkyard/{id}"),
        base_commit: "a".repeat(40),
    });
    state.transition(id, SessionStatus::Idle).unwrap();
    state.transition(id, SessionStatus::Running).unwrap();
    state
        .transition(id, SessionStatus::ReadyToIntegrate)
        .unwrap();
    id
}

#[test]
fn agent_completion_cannot_mark_a_task_integrated() {
    let mut state = Workspace::default();
    let project = project(&mut state, "music");
    let session = ready_session(&mut state, project);
    assert!(
        state
            .transition(session, SessionStatus::Integrated)
            .is_err()
    );
    assert!(
        state
            .transition(session, SessionStatus::Integrating)
            .is_err()
    );
    assert_eq!(
        state.session(session).unwrap().status,
        SessionStatus::ReadyToIntegrate
    );
}

#[test]
fn integration_queue_serializes_each_project_but_allows_other_projects() {
    let mut state = Workspace::default();
    let a = project(&mut state, "a");
    let b = project(&mut state, "b");
    let a1 = ready_session(&mut state, a);
    let a2 = ready_session(&mut state, a);
    let b1 = ready_session(&mut state, b);
    let first = state.enqueue_integration(a1, &"1".repeat(40)).unwrap();
    state.enqueue_integration(a2, &"2".repeat(40)).unwrap();
    let other = state.enqueue_integration(b1, &"3".repeat(40)).unwrap();
    assert_eq!(state.claim_next_integration(a).unwrap(), Some(first));
    assert_eq!(state.claim_next_integration(a).unwrap(), None);
    assert_eq!(state.claim_next_integration(b).unwrap(), Some(other));
    assert_eq!(
        state.session(a2).unwrap().status,
        SessionStatus::ReadyToIntegrate
    );
}

#[test]
fn repeated_queue_requests_preserve_the_original_source_revision() {
    let mut state = Workspace::default();
    let project = project(&mut state, "a");
    let session = ready_session(&mut state, project);
    let job = state.enqueue_integration(session, &"1".repeat(40)).unwrap();
    assert_eq!(
        state.enqueue_integration(session, &"2".repeat(40)).unwrap(),
        job
    );
    assert_eq!(state.integrations.len(), 1);
    assert_eq!(state.integrations[0].source_commit, "1".repeat(40));
    assert!(state.enqueue_integration(session, "main").is_err());
}

#[test]
fn restarting_preserves_interrupted_work_and_requires_reconciliation() {
    let directory = tempfile::tempdir().unwrap();
    let store = Store::new(directory.path().join("workspace.json"));
    let mut state = Workspace::default();
    let project = project(&mut state, "a");
    let session = ready_session(&mut state, project);
    state.enqueue_integration(session, &"a".repeat(40)).unwrap();
    state.claim_next_integration(project).unwrap();
    store.save(&state).unwrap();
    let mut restored = store.load().unwrap();
    assert!(restored.recover_after_restart());
    assert_eq!(
        restored.session(session).unwrap().status,
        SessionStatus::Interrupted
    );
    assert!(restored.session(session).unwrap().worktree.is_some());
    assert_eq!(
        restored.integrations[0].status,
        forkyard_core::IntegrationStatus::Blocked
    );
    assert!(!restored.recover_after_restart());
}

#[test]
fn malformed_state_is_preserved_instead_of_replaced_with_an_empty_workspace() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("workspace.json");
    std::fs::write(&path, "{ interrupted write").unwrap();
    assert!(Store::new(&path).load().is_err());
    assert_eq!(
        std::fs::read_to_string(path).unwrap(),
        "{ interrupted write"
    );
}

#[test]
fn only_one_app_instance_can_write_the_workspace() {
    let directory = tempfile::tempdir().unwrap();
    let store = Store::new(directory.path().join("workspace.json"));
    let lock = store.acquire_lock().unwrap();
    assert!(store.acquire_lock().is_err());
    drop(lock);
    assert!(store.acquire_lock().is_ok());
}

#[test]
fn invalid_relationships_are_rejected_before_saving() {
    let directory = tempfile::tempdir().unwrap();
    let store = Store::new(directory.path().join("workspace.json"));
    let mut state = Workspace::default();
    let project = project(&mut state, "a");
    ready_session(&mut state, project);
    store.save(&state).unwrap();
    let good_snapshot = std::fs::read(store.path()).unwrap();
    state.projects.clear();
    assert!(store.save(&state).is_err());
    assert_eq!(std::fs::read(store.path()).unwrap(), good_snapshot);
}

#[test]
fn existing_workspace_records_load_with_new_session_defaults() {
    let id = uuid::Uuid::new_v4();
    let session = uuid::Uuid::new_v4();
    let old = serde_json::json!({"schema_version":1,"projects":[{"id":id,"name":"Existing","repository":std::env::temp_dir(),"target_branch":"main"}],"sessions":[{"id":session,"project_id":id,"title":"Existing task","prompt":"Keep working","provider":"codex","role":"worker","status":"idle","worktree":null,"provider_session_id":null,"last_error":null}],"integrations":[]});
    let state: Workspace = serde_json::from_value(old).unwrap();
    state.validate().unwrap();
    assert_eq!(
        state.session(session).unwrap().kind,
        forkyard_core::SessionKind::Agent
    );
    assert!(state.questions.is_empty());
    assert!(!state.session(session).unwrap().resume_on_startup);
    assert!(!state.session(session).unwrap().initial_name_pending);
}

#[test]
fn initial_names_are_short_one_time_and_manual_names_win() {
    let directory = tempfile::tempdir().unwrap();
    let store = Store::new(directory.path().join("workspace.json"));
    let mut state = Workspace::default();
    let project = project(&mut state, "naming");
    let id = state
        .create_session(
            project,
            "Temporary",
            "",
            Provider::Codex,
            SessionRole::Worker,
        )
        .unwrap();
    assert!(
        state
            .name_session_from_task(id, "Unexpected rename")
            .is_err()
    );
    state.session_mut(id).unwrap().initial_name_pending = true;
    for title in [
        "",
        "  ",
        "One two three four",
        "Line\nbreak",
        "ThisTitleIsFarTooLongForTheSidebarNow",
    ] {
        assert!(
            state.name_session_from_task(id, title).is_err(),
            "{title:?}"
        );
        assert!(state.session(id).unwrap().initial_name_pending);
        assert_eq!(state.session(id).unwrap().title, "Temporary");
    }
    store.save(&state).unwrap();
    let mut state = store.load().unwrap();
    state
        .name_session_from_task(id, " Sidebar redesign ")
        .unwrap();
    store.save(&state).unwrap();
    let mut state = store.load().unwrap();
    assert_eq!(state.session(id).unwrap().title, "Sidebar redesign");
    assert!(state.name_session_from_task(id, "Misc fixes").is_err());
    state.rename_session(id, "My custom name").unwrap();
    assert_eq!(state.session(id).unwrap().title, "My custom name");

    // A manual rename while the agent is deciding also cancels initial naming.
    state.session_mut(id).unwrap().initial_name_pending = true;
    state.rename_session(id, "Keep this name").unwrap();
    assert!(state.name_session_from_task(id, "Agent proposal").is_err());
    assert_eq!(state.session(id).unwrap().title, "Keep this name");
}

#[test]
fn restart_recovers_only_known_agent_connections_without_restarting_other_work() {
    use forkyard_core::SessionKind;
    let directory = tempfile::tempdir().unwrap();
    let store = Store::new(directory.path().join("workspace.json"));
    let mut state = Workspace::default();
    let project = project(&mut state, "reconnect");
    let mut expected = vec![];
    for (status, kind, intent, has_id, resumes) in [
        (SessionStatus::Running, SessionKind::Agent, true, true, true),
        (SessionStatus::Idle, SessionKind::Agent, true, true, true),
        (
            SessionStatus::NeedsInput,
            SessionKind::Agent,
            true,
            true,
            true,
        ),
        (
            SessionStatus::Interrupted,
            SessionKind::Agent,
            true,
            true,
            true,
        ),
        (
            SessionStatus::Interrupted,
            SessionKind::Agent,
            false,
            true,
            false,
        ),
        (
            SessionStatus::Running,
            SessionKind::Agent,
            true,
            false,
            false,
        ),
        (SessionStatus::Failed, SessionKind::Agent, true, true, false),
        (
            SessionStatus::Provisioning,
            SessionKind::Agent,
            true,
            true,
            false,
        ),
        (
            SessionStatus::Integrating,
            SessionKind::Agent,
            true,
            true,
            false,
        ),
        (
            SessionStatus::Archived,
            SessionKind::Agent,
            true,
            true,
            false,
        ),
        (
            SessionStatus::Running,
            SessionKind::Terminal,
            true,
            true,
            false,
        ),
    ] {
        let id = state
            .create_session(
                project,
                "Session",
                "Original task must not replay",
                Provider::Codex,
                SessionRole::Worker,
            )
            .unwrap();
        let session = state.session_mut(id).unwrap();
        session.status = status;
        session.kind = kind;
        session.resume_on_startup = intent;
        session.provider_session_id = has_id.then(|| "saved-conversation".into());
        expected.push((id, resumes));
    }
    store.save(&state).unwrap();
    let mut restored = store.load().unwrap();
    assert!(restored.recover_after_restart());
    store.save(&restored).unwrap();
    let mut restored = store.load().unwrap();
    assert!(!restored.recover_after_restart());
    for (id, resumes) in expected {
        assert_eq!(restored.session(id).unwrap().can_auto_resume(), resumes);
    }
}

#[test]
fn project_folder_changes_do_not_expand_existing_worker_scope() {
    let mut state = Workspace::default();
    let project = project(&mut state, "first");
    let second = std::env::temp_dir().join("second");
    state
        .add_folder(
            project,
            forkyard_core::ProjectFolder {
                path: second.clone(),
                target_branch: Some("main".into()),
            },
        )
        .unwrap();
    let session = state
        .create_session(
            project,
            "Task",
            "Work",
            Provider::Codex,
            SessionRole::Worker,
        )
        .unwrap();
    let third = std::env::temp_dir().join("third");
    state
        .add_folder(
            project,
            forkyard_core::ProjectFolder {
                path: third.clone(),
                target_branch: None,
            },
        )
        .unwrap();
    assert_eq!(state.working_folders(session).unwrap().len(), 2);
    assert!(state.working_folders(session).unwrap().contains(&second));
    assert!(!state.working_folders(session).unwrap().contains(&third));
}

#[test]
fn questions_and_answers_survive_restarting_the_app() {
    let directory = tempfile::tempdir().unwrap();
    let store = Store::new(directory.path().join("workspace.json"));
    let mut state = Workspace::default();
    let project = project(&mut state, "a");
    let session = ready_session(&mut state, project);
    let id = state
        .ask_user(session, "Which behavior should take priority?".into())
        .unwrap();
    state
        .questions
        .iter_mut()
        .find(|q| q.id == id)
        .unwrap()
        .answer = Some("Preserve existing shortcuts".into());
    store.save(&state).unwrap();
    let restored = store.load().unwrap();
    assert_eq!(
        restored.questions[0].answer.as_deref(),
        Some("Preserve existing shortcuts")
    );
    assert!(!restored.questions[0].delivered);
}
