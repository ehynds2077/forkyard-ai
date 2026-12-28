use forkyard_core::{
    ImageFormat, MAX_TODO_IMAGES, MAX_TODO_SECTION_NAME, MAX_TODO_SECTIONS, MAX_TODO_TITLE,
    Provider, SessionId, SessionRole, Store, TodoImage, TodoKind, TodoOwner, Workspace,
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

/// A list as the user reads it: what is in no section, then each section
/// under its name.
fn outline(state: &Workspace, owner: TodoOwner) -> Vec<String> {
    let filed = |section| {
        state
            .todos(owner)
            .filter(move |todo| todo.section == section)
            .map(|todo| todo.title.clone())
    };
    let mut lines = filed(None).collect::<Vec<_>>();
    for section in state.todo_sections(owner) {
        lines.push(format!("[{}]", section.name));
        lines.extend(filed(Some(section.id)));
    }
    // The same order, with nothing left out, is what an agent is given.
    let listed = state.todos_by_section(owner);
    let shown = lines.iter().filter(|line| !line.starts_with('['));
    assert!(shown.eq(listed.iter().map(|todo| &todo.title)));
    lines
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
    // Asking first gets the same answers, and moves nothing.
    let before = state.clone();
    for refused in [note, done] {
        assert!(state.check_todo_claim(session, refused).is_err());
    }
    assert!(state.check_todo_claim(outsider, first).is_err());
    state.check_todo_claim(session, first).unwrap();
    state.check_todo_claim(session, own).unwrap();
    assert_eq!(state, before);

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

#[test]
fn a_list_is_filed_under_sections_that_are_named_and_put_in_order() {
    let (mut state, project, session) = fixture();
    let list = TodoOwner::Project(project);
    let mine = TodoOwner::Session(session);
    let mut add = |owner, title| state.add_todo(owner, TodoKind::Todo, title, "").unwrap();
    let tests = add(list, "Write the tests");
    let ci = add(list, "Move CI");
    let keys = add(list, "Rotate the keys");
    let theirs = add(mine, "Theirs");
    let infra = state.add_todo_section(list, "  Infrastructure ").unwrap();
    let urgent = state.add_todo_section(list, "Urgent").unwrap();
    let own = state.add_todo_section(mine, "Urgent").unwrap();
    assert_eq!(state.todo_section_name(&state.todos[0]), None);

    // An item goes under a section in front of another there, or after them all.
    state.place_todo(keys, Some(infra), None).unwrap();
    state.place_todo(ci, Some(infra), Some(keys)).unwrap();
    state.place_todo(tests, Some(infra), None).unwrap();
    state.place_todo(tests, Some(infra), Some(ci)).unwrap();
    assert_eq!(
        outline(&state, list),
        [
            "[Infrastructure]",
            "Write the tests",
            "Move CI",
            "Rotate the keys",
            "[Urgent]"
        ]
    );
    state.place_todo(ci, Some(urgent), None).unwrap();
    state.place_todo(tests, None, None).unwrap();
    assert_eq!(
        outline(&state, list),
        [
            "Write the tests",
            "[Infrastructure]",
            "Rotate the keys",
            "[Urgent]",
            "Move CI"
        ]
    );
    let moved = state.todos.iter().find(|todo| todo.id == ci).unwrap();
    assert_eq!(state.todo_section_name(moved), Some("Urgent"));

    // Sections are renamed and put in order on their own list.
    state.rename_todo_section(infra, "Infra").unwrap();
    state.move_todo_section(urgent, Some(infra)).unwrap();
    assert_eq!(
        outline(&state, list),
        [
            "Write the tests",
            "[Urgent]",
            "Move CI",
            "[Infra]",
            "Rotate the keys"
        ]
    );
    state.move_todo_section(urgent, None).unwrap();
    assert_eq!(
        outline(&state, list),
        [
            "Write the tests",
            "[Infra]",
            "Rotate the keys",
            "[Urgent]",
            "Move CI"
        ]
    );
    assert_eq!(outline(&state, mine), ["Theirs", "[Urgent]"]);
    state.validate().unwrap();

    // What makes no sense, or comes after the list has changed, changes nothing.
    let before = state.clone();
    for name in [
        "",
        "  ",
        "two\nlines",
        &"x".repeat(MAX_TODO_SECTION_NAME + 1),
    ] {
        assert!(state.add_todo_section(list, name).is_err(), "{name:?}");
        assert!(state.rename_todo_section(infra, name).is_err(), "{name:?}");
    }
    let error = state.add_todo_section(list, "urgent").unwrap_err();
    assert_eq!(
        error.to_string(),
        "This list already has a section called urgent"
    );
    assert!(state.rename_todo_section(infra, "URGENT").is_err());
    state.rename_todo_section(infra, "Infra").unwrap();
    let missing = uuid::Uuid::new_v4();
    assert!(
        state
            .add_todo_section(TodoOwner::Project(missing), "Lost")
            .is_err()
    );
    assert!(state.rename_todo_section(missing, "Lost").is_err());
    assert!(state.move_todo_section(infra, Some(own)).is_err());
    assert!(state.move_todo_section(missing, None).is_err());
    state.move_todo_section(infra, Some(infra)).unwrap();
    assert!(state.delete_todo_section(missing).is_err());
    assert!(state.place_todo(tests, Some(own), None).is_err());
    assert!(state.place_todo(tests, Some(missing), None).is_err());
    // In front of an item that is filed somewhere else by now.
    assert!(state.place_todo(tests, Some(infra), Some(ci)).is_err());
    assert!(state.place_todo(tests, None, Some(theirs)).is_err());
    assert!(state.place_todo(missing, None, None).is_err());
    assert_eq!(state, before);

    // A todo in a section of another list is caught before it is saved.
    let mut misfiled = state.clone();
    misfiled
        .todos
        .iter_mut()
        .find(|todo| todo.id == theirs)
        .unwrap()
        .section = Some(infra);
    assert!(misfiled.validate().is_err());
    let mut orphaned = state.clone();
    orphaned.todo_sections[0].owner = TodoOwner::Project(missing);
    assert!(orphaned.validate().is_err());

    for index in state.todo_sections(list).count()..MAX_TODO_SECTIONS {
        state
            .add_todo_section(list, &format!("Section {index}"))
            .unwrap();
    }
    assert!(state.add_todo_section(list, "One too many").is_err());
    state.add_todo_section(mine, "Later").unwrap();
    state.validate().unwrap();
}

#[test]
fn deleting_a_section_keeps_what_was_filed_under_it() {
    let (mut state, project, session) = fixture();
    let list = TodoOwner::Project(project);
    let mut add = |title| state.add_todo(list, TodoKind::Todo, title, "").unwrap();
    let loose = add("Loose");
    let ci = add("Move CI");
    let later = add("Later");
    let keys = add("Rotate the keys");
    let finished = add("Finished");
    let claimed = add("Claimed");
    let infra = state.add_todo_section(list, "Infrastructure").unwrap();
    let someday = state.add_todo_section(list, "Someday").unwrap();
    for todo in [ci, keys, finished, claimed] {
        state.place_todo(todo, Some(infra), None).unwrap();
    }
    state.place_todo(later, Some(someday), None).unwrap();
    state.complete_todo(finished, true).unwrap();
    state.claim_todo(session, claimed).unwrap();

    state.delete_todo_section(infra).unwrap();
    assert_eq!(
        outline(&state, list),
        [
            "Loose",
            "Move CI",
            "Rotate the keys",
            "Finished",
            "[Someday]",
            "Later"
        ]
    );
    state.validate().unwrap();
    // The todo a session took from it has no section to go back to.
    state.archive_session(session).unwrap();
    assert_eq!(
        outline(&state, list),
        [
            "Loose",
            "Move CI",
            "Rotate the keys",
            "Finished",
            "Claimed",
            "[Someday]",
            "Later"
        ]
    );
    assert_eq!(
        state.todos.iter().filter(|todo| todo.id == loose).count(),
        1
    );
    state.validate().unwrap();
}

#[test]
fn a_claimed_todo_leaves_its_section_and_is_handed_back_to_it() {
    let (mut state, project, session) = fixture();
    let list = TodoOwner::Project(project);
    let mine = TodoOwner::Session(session);
    let urgent = state.add_todo_section(list, "Urgent").unwrap();
    let doing = state.add_todo_section(mine, "Doing").unwrap();
    let mut add = |owner, title| state.add_todo(owner, TodoKind::Todo, title, "").unwrap();
    let claimed = add(list, "Claimed");
    let stays = add(list, "Stays");
    let own = add(mine, "Own");
    let kept = add(mine, "Kept");
    state.place_todo(claimed, Some(urgent), None).unwrap();
    state.place_todo(stays, Some(urgent), None).unwrap();
    state.place_todo(own, Some(doing), None).unwrap();
    state.place_todo(kept, Some(doing), None).unwrap();
    state.complete_todo(kept, true).unwrap();

    // The session's list has sections of its own, and the todo is in none of them yet.
    state.claim_todo(session, claimed).unwrap();
    assert_eq!(outline(&state, list), ["[Urgent]", "Stays"]);
    assert_eq!(outline(&state, mine), ["Claimed", "[Doing]", "Own", "Kept"]);
    state.validate().unwrap();
    state.place_todo(claimed, Some(doing), Some(own)).unwrap();
    assert_eq!(outline(&state, mine), ["[Doing]", "Claimed", "Own", "Kept"]);

    // Handed back, it is under the project's section again. A todo the
    // session wrote itself has none there, and what stays keeps its place.
    state.archive_session(session).unwrap();
    assert_eq!(
        outline(&state, list),
        ["Own", "[Urgent]", "Stays", "Claimed"]
    );
    assert_eq!(outline(&state, mine), ["[Doing]", "Kept"]);
    state.validate().unwrap();

    // A deleted session takes its sections with it, and a deleted project all of them.
    state.delete_session(session).unwrap();
    assert_eq!(state.todo_sections.len(), 1);
    state.validate().unwrap();
    state.delete_project(project).unwrap();
    assert!(state.todo_sections.is_empty() && state.todos.is_empty());
    state.validate().unwrap();
}

#[test]
fn sections_survive_a_restart_and_older_workspaces_load_without_them() {
    let (mut state, project, _) = fixture();
    let list = TodoOwner::Project(project);
    let todo = state.add_todo(list, TodoKind::Todo, "Filed", "").unwrap();
    let plain = serde_json::to_value(&state).unwrap();
    assert!(plain.get("todo_sections").is_none());
    assert!(plain["todos"][0].get("section").is_none());
    let section = state.add_todo_section(list, "Urgent").unwrap();
    state.place_todo(todo, Some(section), None).unwrap();

    let folder = tempfile::tempdir().unwrap();
    let store = Store::new(folder.path().join("workspace.json"));
    store.save(&state).unwrap();
    let loaded = store.load().unwrap();
    assert_eq!(loaded, state);
    assert_eq!(outline(&loaded, list), ["[Urgent]", "Filed"]);
    let older: Workspace = serde_json::from_value(plain).unwrap();
    assert_eq!(outline(&older, list), ["Filed"]);
}
