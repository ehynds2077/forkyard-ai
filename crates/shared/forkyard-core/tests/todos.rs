use forkyard_core::{
    ImageFormat, MAX_TODO_IMAGES, MAX_TODO_TITLE, Provider, SessionId, SessionRole, Store,
    TodoImage, TodoKind, TodoOwner, Workspace,
};

fn worker(state: &mut Workspace, project: forkyard_core::ProjectId, title: &str) -> SessionId {
    state
        .create_session(project, title, "", Provider::Codex, SessionRole::Worker)
        .unwrap()
}

fn fixture() -> (Workspace, forkyard_core::ProjectId, SessionId) {
    let mut state = Workspace::default();
    let project = state
        .add_project("Project", std::env::temp_dir().join("project"), "main")
        .unwrap();
    let session = worker(&mut state, project, "Builder");
    (state, project, session)
}

fn titles(state: &Workspace, owner: TodoOwner) -> Vec<&str> {
    state.todos(owner).map(|todo| todo.title.as_str()).collect()
}

#[test]
fn todos_and_notes_are_edited_completed_and_deleted_and_survive_a_restart() {
    let (mut state, project, session) = fixture();
    let list = TodoOwner::Project(project);
    let todo = state
        .add_todo(list, TodoKind::Todo, "  Fix the sidebar  ", " Details\n")
        .unwrap();
    let note = state
        .add_todo(list, TodoKind::Note, "Uses egui", "")
        .unwrap();
    state
        .add_todo(TodoOwner::Session(session), TodoKind::Todo, "Mine", "")
        .unwrap();
    assert_eq!(titles(&state, list), ["Fix the sidebar", "Uses egui"]);
    assert_eq!(titles(&state, TodoOwner::Session(session)), ["Mine"]);
    assert_eq!(state.todos(list).next().unwrap().details, "Details");

    for (title, details) in [
        (" ", String::new()),
        ("two\nlines", String::new()),
        (&*"x".repeat(MAX_TODO_TITLE + 1), String::new()),
        ("Fine", "x".repeat(forkyard_core::MAX_TODO_DETAILS + 1)),
    ] {
        assert!(
            state
                .add_todo(list, TodoKind::Todo, title, &details)
                .is_err()
        );
        assert!(state.edit_todo(todo, title, &details).is_err());
    }
    assert!(
        state
            .add_todo(
                TodoOwner::Project(uuid::Uuid::new_v4()),
                TodoKind::Todo,
                "Lost",
                ""
            )
            .is_err()
    );
    assert!(
        state
            .add_todo(
                TodoOwner::Session(uuid::Uuid::new_v4()),
                TodoKind::Todo,
                "Lost",
                ""
            )
            .is_err()
    );

    state.edit_todo(todo, "Fix the sidebar width", "").unwrap();
    state.complete_todo(todo, true).unwrap();
    assert!(state.complete_todo(note, true).is_err());
    assert!(!state.todos(list).any(|todo| todo.is_open()));

    let dir = tempfile::tempdir().unwrap();
    let store = Store::new(dir.path().join("workspace.json"));
    store.save(&state).unwrap();
    let mut restored = store.load().unwrap();
    assert_eq!(restored, state);
    assert!(!state.same_for_viewers(&Workspace {
        todos: vec![],
        ..state.clone()
    }));

    restored.complete_todo(todo, false).unwrap();
    assert!(restored.todos(list).next().unwrap().is_open());
    restored.delete_todo(note).unwrap();
    assert!(restored.delete_todo(note).is_err());
    assert_eq!(titles(&restored, list), ["Fix the sidebar width"]);
}

#[test]
fn workspaces_saved_before_todos_load_with_none() {
    let (state, ..) = fixture();
    let mut saved = serde_json::to_value(&state).unwrap();
    assert!(saved.get("todos").is_none(), "An empty list is not saved");
    saved.as_object_mut().unwrap().remove("todos");
    let restored: Workspace = serde_json::from_value(saved).unwrap();
    assert!(restored.todos.is_empty());
}

#[test]
fn a_session_claims_only_open_todos_from_its_own_project() {
    let (mut state, project, session) = fixture();
    let other = worker(&mut state, project, "Other");
    let elsewhere = state
        .add_project("Elsewhere", std::env::temp_dir().join("elsewhere"), "main")
        .unwrap();
    let outsider = worker(&mut state, elsewhere, "Outsider");
    let list = TodoOwner::Project(project);
    let first = state.add_todo(list, TodoKind::Todo, "First", "").unwrap();
    let second = state.add_todo(list, TodoKind::Todo, "Second", "").unwrap();
    let note = state.add_todo(list, TodoKind::Note, "Note", "").unwrap();
    let done = state.add_todo(list, TodoKind::Todo, "Done", "").unwrap();
    state.complete_todo(done, true).unwrap();
    let own = state
        .add_todo(TodoOwner::Session(session), TodoKind::Todo, "Own", "")
        .unwrap();

    assert!(state.claim_todo(outsider, first).is_err());
    assert!(state.claim_todo(session, note).is_err());
    assert!(state.claim_todo(session, done).is_err());
    assert!(state.claim_todo(session, uuid::Uuid::new_v4()).is_err());
    assert!(state.claim_todo(uuid::Uuid::new_v4(), first).is_err());

    // The claimed todo joins the end of the session's list.
    state.claim_todo(session, first).unwrap();
    assert_eq!(titles(&state, list), ["Second", "Note", "Done"]);
    assert_eq!(
        titles(&state, TodoOwner::Session(session)),
        ["Own", "First"]
    );
    // A repeated claim after a lost reply changes nothing.
    let before = state.clone();
    state.claim_todo(session, first).unwrap();
    state.claim_todo(session, own).unwrap();
    assert_eq!(state, before);
    let error = state.claim_todo(other, first).unwrap_err().to_string();
    assert!(error.contains("already claimed"), "{error}");
    assert_eq!(state, before);

    state.archive_session(other).unwrap();
    assert!(state.claim_todo(other, second).is_err());
    state.validate().unwrap();
}

#[test]
fn archiving_or_deleting_a_session_returns_its_open_todos_to_the_project() {
    let (mut state, project, session) = fixture();
    let list = TodoOwner::Project(project);
    let mine = TodoOwner::Session(session);
    state.add_todo(list, TodoKind::Todo, "Backlog", "").unwrap();
    let claimed = state.add_todo(list, TodoKind::Todo, "Claimed", "").unwrap();
    state.claim_todo(session, claimed).unwrap();
    let finished = state
        .add_todo(mine, TodoKind::Todo, "Finished", "")
        .unwrap();
    state.complete_todo(finished, true).unwrap();
    state.add_todo(mine, TodoKind::Note, "Context", "").unwrap();
    let other = worker(&mut state, project, "Other");
    state
        .add_todo(TodoOwner::Session(other), TodoKind::Todo, "Theirs", "")
        .unwrap();

    state.archive_session(session).unwrap();
    assert_eq!(titles(&state, list), ["Backlog", "Claimed"]);
    assert_eq!(titles(&state, mine), ["Finished", "Context"]);
    assert_eq!(titles(&state, TodoOwner::Session(other)), ["Theirs"]);
    state.validate().unwrap();

    // Restoring does not take them back, and deleting drops what stayed.
    state.restore_session(session).unwrap();
    assert_eq!(titles(&state, mine), ["Finished", "Context"]);
    state.add_todo(mine, TodoKind::Todo, "Late", "").unwrap();
    state.delete_session(session).unwrap();
    assert_eq!(titles(&state, list), ["Backlog", "Claimed", "Late"]);
    assert!(state.todos(mine).next().is_none());
    assert_eq!(titles(&state, TodoOwner::Session(other)), ["Theirs"]);
    state.validate().unwrap();
}

#[test]
fn sessions_outside_user_projects_keep_their_todos_until_deleted() {
    let (mut state, project, _) = fixture();
    state.projects[0].manager = true;
    let manager = state
        .create_session(
            project,
            "Manager",
            "",
            Provider::Codex,
            SessionRole::Coordinator,
        )
        .unwrap();
    let mine = TodoOwner::Session(manager);
    state
        .add_todo(mine, TodoKind::Todo, "Coordinate", "")
        .unwrap();
    state.archive_session(manager).unwrap();
    assert_eq!(titles(&state, mine), ["Coordinate"]);
    state.delete_session(manager).unwrap();
    assert!(state.todos.is_empty());
    state.validate().unwrap();
}

#[test]
fn todos_for_missing_owners_and_completed_notes_are_rejected_before_saving() {
    let (mut state, project, session) = fixture();
    let id = state
        .add_todo(TodoOwner::Session(session), TodoKind::Note, "Note", "")
        .unwrap();
    state.validate().unwrap();
    let mut completed = state.clone();
    completed.todos[0].done = true;
    assert!(completed.validate().is_err());
    let mut duplicate = state.clone();
    duplicate.todos.push(state.todos[0].clone());
    assert!(duplicate.validate().is_err());
    let mut orphaned = state.clone();
    orphaned.todos[0].owner = TodoOwner::Project(uuid::Uuid::new_v4());
    assert!(orphaned.validate().is_err());
    orphaned.todos[0].owner = TodoOwner::Project(project);
    orphaned.validate().unwrap();
    assert_eq!(state.todos[0].id, id);
}

#[test]
fn todos_and_notes_are_put_in_order_within_their_own_list() {
    let (mut state, project, session) = fixture();
    let list = TodoOwner::Project(project);
    let mine = TodoOwner::Session(session);
    let mut add = |owner, title| state.add_todo(owner, TodoKind::Todo, title, "").unwrap();
    let first = add(list, "First");
    let other = add(mine, "Other");
    let second = add(list, "Second");
    let third = add(list, "Third");

    state.move_todo(third, Some(first)).unwrap();
    assert_eq!(titles(&state, list), ["Third", "First", "Second"]);
    state.move_todo(third, Some(second)).unwrap();
    assert_eq!(titles(&state, list), ["First", "Third", "Second"]);
    state.move_todo(first, None).unwrap();
    assert_eq!(titles(&state, list), ["Third", "Second", "First"]);
    assert_eq!(titles(&state, mine), ["Other"]);

    // Moves that make no sense, or come after the list has changed, change nothing.
    let before = state.clone();
    state.move_todo(second, Some(second)).unwrap();
    assert!(state.move_todo(first, Some(other)).is_err());
    assert!(state.move_todo(first, Some(uuid::Uuid::new_v4())).is_err());
    assert!(state.move_todo(uuid::Uuid::new_v4(), None).is_err());
    assert_eq!(state, before);
    state.validate().unwrap();
}

#[test]
fn images_are_attached_up_to_a_limit_and_stay_with_a_claimed_todo() {
    let (mut state, project, session) = fixture();
    let list = TodoOwner::Project(project);
    let todo = state.add_todo(list, TodoKind::Todo, "First", "").unwrap();
    let image = || TodoImage {
        id: uuid::Uuid::new_v4(),
        name: "Screenshot.png".into(),
        format: ImageFormat::Png,
    };
    let saved = serde_json::to_value(&state).unwrap();
    assert!(saved["todos"][0].get("images").is_none());
    let (one, two) = (image(), image());
    let both = vec![one.clone(), two.clone()];
    state.change_todo_images(todo, both, &[]).unwrap();
    state.change_todo_images(todo, vec![], &[one.id]).unwrap();
    assert_eq!(state.todos[0].images, std::slice::from_ref(&two));
    let many = (0..MAX_TODO_IMAGES).map(|_| image()).collect::<Vec<_>>();
    assert!(state.change_todo_images(todo, many.clone(), &[]).is_err());
    assert_eq!(state.todos[0].images, std::slice::from_ref(&two));
    state.change_todo_images(todo, many, &[two.id]).unwrap();
    state
        .change_todo_images(todo, vec![two.clone()], &[])
        .unwrap_err();

    state.claim_todo(session, todo).unwrap();
    assert_eq!(state.todos[0].images.len(), MAX_TODO_IMAGES);
    let saved = serde_json::to_value(&state).unwrap();
    assert_eq!(serde_json::from_value::<Workspace>(saved).unwrap(), state);
    state.validate().unwrap();
    let copy = state.todos[0].images[0].clone();
    state.todos[0].images[1] = copy;
    assert!(state.validate().is_err());
}

#[test]
fn an_image_is_known_by_its_contents() {
    for (bytes, format) in [
        (&b"\x89PNG\r\n\x1a\n...."[..], Some(ImageFormat::Png)),
        (b"\xff\xd8\xff\xe0....", Some(ImageFormat::Jpeg)),
        (b"GIF89a....", Some(ImageFormat::Gif)),
        (b"RIFF\x10\0\0\0WEBPVP8 ", Some(ImageFormat::Webp)),
        (b"RIFF\x10\0\0\0WAVEfmt ", None),
        (b"<svg></svg>", None),
        (b"", None),
    ] {
        assert_eq!(ImageFormat::of(bytes), format);
    }
}
