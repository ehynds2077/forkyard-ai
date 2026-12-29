use super::{
    model::Model,
    preview,
    view::{Event, dashboard_tooltip, show},
};
use crate::{
    app::{
        extensions::Builtin,
        navigation::Action,
        panes::{PaneLayouts, ProjectFilter, WorkspaceView},
    },
    settings::view::{ProjectTree, SidebarItem, ViewSettings},
    shared::theme,
};
use eframe::egui::{self, Pos2, Rect, vec2};
use forkyard_core::{SessionRole, SessionStatus};

fn click(pos: egui::Pos2, button: egui::PointerButton) -> Vec<egui::Event> {
    let mut events = vec![egui::Event::PointerMoved(pos)];
    for pressed in [true, false] {
        events.push(egui::Event::PointerButton {
            pos,
            button,
            pressed,
            modifiers: egui::Modifiers::NONE,
        });
    }
    events
}

/// One frame of the sidebar: what it asked for, and what it drew.
struct Drawn {
    event: Option<Event>,
    shapes: Vec<egui::epaint::ClippedShape>,
}

impl Drawn {
    /// Every piece of text, with where it is.
    fn labels(&self) -> Vec<(String, Rect, bool)> {
        self.shapes
            .iter()
            .filter_map(|shape| match &shape.shape {
                egui::Shape::Text(text) => Some((
                    text.galley.text().to_owned(),
                    text.galley.rect.translate(text.pos.to_vec2()),
                    text.galley.elided,
                )),
                _ => None,
            })
            .collect()
    }

    fn find(&self, label: &str) -> Option<Rect> {
        self.labels()
            .into_iter()
            .find(|(text, ..)| text == label)
            .map(|(_, rect, _)| rect)
    }
}

fn draw(
    ctx: &egui::Context,
    model: &Model<'_>,
    settings: &ViewSettings,
    tree: ProjectTree,
    size: egui::Vec2,
    events: Vec<egui::Event>,
) -> Drawn {
    let mut event = None;
    let mut output = ctx.run_ui(
        egui::RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, size)),
            events,
            ..Default::default()
        },
        |ui| {
            egui::CentralPanel::default()
                .frame(egui::Frame::new().fill(theme::sidebar()))
                .show(ui, |ui| {
                    event = show(ui, model, settings, tree, None, false);
                });
        },
    );
    output.textures_delta.clear();
    Drawn {
        event,
        shapes: output.shapes,
    }
}

fn context() -> egui::Context {
    let ctx = egui::Context::default();
    theme::install(&ctx);
    // Folds open at once, so the frame after a click shows what it did.
    ctx.global_style_mut(|style| style.animation_time = 0.0);
    ctx
}

#[test]
fn the_fold_and_the_project_name_act_separately_in_both_trees() {
    let workspace = preview::sample_workspace();
    let layouts = PaneLayouts::default();
    let settings = ViewSettings::default();
    let model = Model::new(&workspace, &layouts, None, None, preview::activity);
    let studio = workspace.projects[1].id;
    for tree in ProjectTree::ALL {
        let ctx = context();
        let size = vec2(280.0, 780.0);
        let frame = |events| draw(&ctx, &model, &settings, tree, size, events);
        frame(vec![]);
        let name = frame(vec![]).find("Studio").unwrap();
        assert!(frame(vec![]).find("Audio timeline").is_none(), "{tree:?}");
        // The fold sits before the name: 9 of room, then a slot of 20.
        let fold = egui::pos2(name.left() - 19.0, name.center().y);
        let folded = frame(click(fold, egui::PointerButton::Primary));
        assert!(folded.event.is_none(), "{tree:?}");
        frame(vec![]);
        assert!(frame(vec![]).find("Audio timeline").is_some(), "{tree:?}");
        // The name opens the project's page and leaves the fold as it is.
        let opened = frame(click(name.center(), egui::PointerButton::Primary));
        assert!(
            matches!(opened.event, Some(Event::Navigate(Action::Project(id))) if id == studio),
            "{tree:?}"
        );
        assert!(frame(vec![]).find("Audio timeline").is_some(), "{tree:?}");
        frame(click(fold, egui::PointerButton::Primary));
        frame(vec![]);
        assert!(frame(vec![]).find("Audio timeline").is_none(), "{tree:?}");
    }
}

#[test]
fn a_todo_held_over_its_folded_project_finds_the_projects_sessions() {
    use forkyard_core::{Todo, TodoKind, TodoOwner};
    let workspace = preview::sample_workspace();
    let layouts = PaneLayouts::default();
    let settings = ViewSettings::default();
    let model = Model::new(&workspace, &layouts, None, None, preview::activity);
    let studio = workspace.projects[1].id;
    let timeline = workspace.sessions[4].id;
    let item = |owner, kind| Todo {
        id: uuid::Uuid::new_v4(),
        owner,
        kind,
        title: "Trim the silence".into(),
        details: String::new(),
        done: false,
        images: vec![],
        section: None,
        from_section: None,
    };
    // Only a todo an agent of the project could claim is on its way to a session.
    for (todo, unfolds) in [
        (item(TodoOwner::Project(studio), TodoKind::Todo), true),
        (item(TodoOwner::Project(studio), TodoKind::Note), false),
        (
            item(TodoOwner::Project(workspace.projects[0].id), TodoKind::Todo),
            false,
        ),
        (item(TodoOwner::Session(timeline), TodoKind::Todo), false),
    ] {
        let ctx = context();
        let size = vec2(280.0, 780.0);
        let frame = |events| {
            draw(
                &ctx,
                &model,
                &settings,
                ProjectTree::default(),
                size,
                events,
            )
        };
        frame(vec![]);
        let name = frame(vec![]).find("Studio").unwrap();
        crate::todo::testing::hold(&ctx, &todo);
        // Passing by leaves the project folded.
        frame(vec![egui::Event::PointerMoved(
            name.center() + vec2(0.0, 80.0),
        )]);
        assert!(frame(vec![]).find("Audio timeline").is_none());
        frame(vec![egui::Event::PointerMoved(name.center())]);
        frame(vec![]);
        let row = frame(vec![]).find("Audio timeline");
        assert_eq!(
            row.is_some(),
            unfolds,
            "{:?} of {:?}",
            todo.kind,
            todo.owner
        );
        // The project's row and its sessions' rows are where a todo is
        // dropped, whoever is dragging.
        use crate::todo::testing::{Place, dropped_on};
        assert_eq!(
            dropped_on(&ctx, name.center()),
            Some(Place::Project(studio))
        );
        if let Some(row) = row {
            assert_eq!(
                dropped_on(&ctx, row.center()),
                Some(Place::Session(timeline))
            );
        }
    }
}

#[test]
fn favorite_views_open_from_below_dashboard_in_menu_order() {
    let workspace = preview::sample_workspace();
    let layouts = PaneLayouts::default();
    let model = Model::new(&workspace, &layouts, None, None, preview::activity);
    let ctx = context();
    let frame = |settings: &ViewSettings, events| {
        draw(
            &ctx,
            &model,
            settings,
            ProjectTree::Refined,
            vec2(220., 640.),
            events,
        )
    };
    let mut settings = ViewSettings::default();
    let empty = frame(&settings, vec![]);
    for view in Builtin::ALL.into_iter().rev() {
        assert!(empty.find(view.title()).is_none());
        settings.set_favorite(view, true);
    }
    frame(&settings, vec![]);
    let sidebar = frame(&settings, vec![]);
    let mut previous = sidebar.find("Dashboard").unwrap();
    for view in Builtin::ALL {
        let row = sidebar.find(view.title()).unwrap();
        assert!(row.top() > previous.bottom());
        let clicked = frame(&settings, click(row.center(), egui::PointerButton::Primary));
        assert!(
            matches!(clicked.event, Some(Event::Navigate(Action::Extension(id))) if id == view)
        );
        previous = row;
    }
    assert!(sidebar.find("Git").unwrap().top() > previous.bottom());
    settings.set_favorite(Builtin::Performance, false);
    let removed = frame(&settings, vec![]);
    assert!(removed.find(Builtin::Performance.title()).is_none());
    assert!(removed.find(Builtin::TokenUsage.title()).is_some());
}

#[test]
fn right_clicking_a_sidebar_tab_chooses_which_tabs_are_shown() {
    let workspace = preview::sample_workspace();
    let layouts = PaneLayouts::default();
    let mut settings = ViewSettings::default();
    settings.set_hidden(SidebarItem::Manager, true);
    let model = Model::new(&workspace, &layouts, None, None, preview::activity);
    let ctx = context();
    let frame = |events| {
        draw(
            &ctx,
            &model,
            &settings,
            ProjectTree::Refined,
            vec2(280.0, 780.0),
            events,
        )
    };
    frame(vec![]);
    // The menu stays closed until the tab is right-clicked, and a hidden tab
    // is not drawn.
    let closed = frame(vec![]);
    assert!(closed.find("Show in sidebar").is_none());
    assert!(closed.find("Manager").is_none());
    let tab = closed.find("Dashboard").unwrap().center();
    // A shown tab is hidden, and a hidden one is shown again.
    for (label, item, hide) in [
        ("Git", SidebarItem::Git, true),
        ("Manager", SidebarItem::Manager, false),
    ] {
        frame(click(tab, egui::PointerButton::Secondary));
        // The menu is laid out before it takes clicks.
        frame(vec![]);
        let menu = frame(vec![]);
        assert!(menu.find("Show in sidebar").is_some());
        // The menu opens at the pointer, to the right of the tabs' names.
        let row = menu
            .labels()
            .into_iter()
            .filter(|(text, ..)| text == label)
            .map(|(_, rect, _)| rect)
            .max_by(|a, b| a.left().total_cmp(&b.left()))
            .unwrap();
        let chosen = frame(click(row.center(), egui::PointerButton::Primary)).event;
        assert!(
            matches!(chosen, Some(Event::Hidden(chosen, hidden)) if chosen == item && hidden == hide),
            "{label}"
        );
        frame(vec![]);
        assert!(frame(vec![]).find("Show in sidebar").is_none());
    }
}

#[test]
fn filters_preserve_children_and_workspace_counts() {
    let mut workspace = preview::sample_workspace();
    let project = workspace.projects[0].id;
    let parent = workspace.sessions[0].id;
    let child = workspace.sessions[1].id;
    workspace.sessions[0].status = SessionStatus::Archived;
    workspace.projects[1].inactive = true;
    let mut layouts = PaneLayouts::default();
    let mut calls = 0;
    let model = Model::new(
        &workspace,
        &layouts,
        Some(project),
        Some(child),
        |session| {
            calls += 1;
            preview::activity(session)
        },
    );
    assert_eq!(calls, workspace.sessions.len() - 1);
    assert_eq!(model.active, Some(child));
    assert!(model.projects[0].selected);
    assert_eq!(model.projects[0].children[&None][0].id, child);
    assert_eq!((model.working, model.waiting), (1, 2));

    layouts.show_archived_sessions = true;
    layouts.view = WorkspaceView::Dashboard;
    let model = Model::new(
        &workspace,
        &layouts,
        Some(project),
        Some(child),
        preview::activity,
    );
    assert_eq!(model.projects[0].children[&Some(parent)][0].id, child);
    assert!(!model.projects[0].selected);
    assert!(model.active.is_none());
    layouts.project_filter = ProjectFilter::Inactive;
    let model = Model::new(&workspace, &layouts, None, None, preview::activity);
    assert_eq!(model.projects.len(), 1);
    assert_eq!(model.projects[0].working_children, 1);
    assert_eq!((model.working, model.waiting), (1, 2));
}

#[test]
fn coordinators_do_not_duplicate_in_the_project_tree() {
    let mut workspace = preview::sample_workspace();
    let manager = workspace.sessions[2].id;
    workspace.sessions[2].role = SessionRole::Coordinator;
    let layouts = PaneLayouts::default();
    let model = Model::new(
        &workspace,
        &layouts,
        Some(workspace.projects[0].id),
        Some(manager),
        preview::activity,
    );
    assert!(model.manager_selected());
    assert_eq!(model.managers.len(), 1);
    assert_eq!(model.projects[0].count, 3);
    assert!(
        model.projects[0]
            .children
            .values()
            .flatten()
            .all(|s| s.id != manager)
    );
}

#[test]
fn a_project_row_shows_one_spinner_while_any_of_its_sessions_is_working() {
    use SessionStatus::{Idle, Running};
    let mut workspace = preview::sample_workspace();
    let layouts = PaneLayouts::default();
    let settings = ViewSettings::default();
    // A working coordinator appears under Manager, outside the project's branch.
    workspace.sessions[2].role = SessionRole::Coordinator;
    workspace.sessions[2].status = Running;
    for (parent, nested, expected) in [(Running, Running, 2), (Idle, Running, 1), (Idle, Idle, 0)] {
        workspace.sessions[0].status = parent;
        workspace.sessions[1].status = nested;
        let model = Model::new(&workspace, &layouts, None, None, preview::activity);
        let rows = &model.projects[0];
        assert_eq!(rows.working_children, expected);
        for tree in ProjectTree::ALL {
            // No project is selected, so every one of them is folded.
            let ctx = context();
            let size = vec2(280.0, 780.0);
            draw(&ctx, &model, &settings, tree, size, vec![]);
            let drawn = draw(&ctx, &model, &settings, tree, size, vec![]);
            // The wordmark comes first; the project's row is the one below.
            let name = drawn
                .labels()
                .into_iter()
                .filter(|(text, ..)| text == "Forkyard")
                .map(|(_, rect, _)| rect)
                .max_by(|a, b| a.center().y.total_cmp(&b.center().y))
                .unwrap();
            // Icons and the turning ring are the row's only pictures. The
            // classic tree draws its fold as a triangle, which is not one.
            let pictures = drawn
                .shapes
                .iter()
                .filter(|shape| match &shape.shape {
                    egui::Shape::Mesh(mesh) => {
                        let bounds = mesh.calc_bounds();
                        (bounds.center().y - name.center().y).abs() < 8.0
                    }
                    _ => false,
                })
                .count();
            let folder = usize::from(tree == ProjectTree::Refined);
            assert_eq!(pictures, folder + usize::from(expected > 0), "{tree:?}");
        }
    }
}

#[test]
fn only_an_active_merge_marks_its_project() {
    use forkyard_core::{IntegrationJob, IntegrationStatus::*, MergeWork};
    let mut workspace = preview::sample_workspace();
    let layouts = PaneLayouts::default();
    workspace.integrations.push(IntegrationJob {
        id: uuid::Uuid::new_v4(),
        project_id: workspace.projects[0].id,
        session_id: workspace.sessions[0].id,
        source_commit: "abc".into(),
        status: Queued,
        last_error: None,
        merge: Some(MergeWork {
            sources: vec![],
            summary: String::new(),
            state_since: 0,
            agent: None,
            result: None,
            progress: vec![],
            policy: None,
            step: "Running checks".into(),
            repair: None,
            repair_attempts: 0,
            next_poll: 0,
        }),
    });
    for status in [
        Queued,
        Preparing,
        Checking,
        Resolving,
        ReadyToLand,
        Blocked,
        Landed,
        Superseded,
    ] {
        workspace.integrations[0].status = status;
        let model = Model::new(&workspace, &layouts, None, None, preview::activity);
        let active = matches!(status, Preparing | Checking | Resolving | ReadyToLand);
        assert_eq!(
            model.projects[0].merge_step,
            active.then_some("Running checks"),
            "{status:?}"
        );
        assert!(
            model.projects[1..]
                .iter()
                .all(|row| row.merge_step.is_none())
        );
    }
    // Legacy integrations have no merge queue item.
    workspace.integrations[0].status = Checking;
    workspace.integrations[0].merge = None;
    let model = Model::new(&workspace, &layouts, None, None, preview::activity);
    assert!(model.projects[0].merge_step.is_none());
}

#[test]
fn a_folded_project_fits_both_indicators_and_respects_the_motion_setting() {
    let workspace = preview::sample_workspace();
    let layouts = PaneLayouts::default();
    let settings = ViewSettings::default();
    let mut model = Model::new(&workspace, &layouts, None, None, preview::activity);
    model.projects[1].merge_step = Some("");
    for tree in ProjectTree::ALL {
        let ctx = context();
        let frame = || draw(&ctx, &model, &settings, tree, vec2(220.0, 780.0), vec![]);
        frame();
        let drawn = frame();
        let name = drawn.find("Studio").unwrap();
        let icon = |ink| {
            drawn
                .shapes
                .iter()
                .find_map(|shape| {
                    let egui::Shape::Mesh(mesh) = &shape.shape else {
                        return None;
                    };
                    let bounds = mesh.calc_bounds();
                    (name.y_range().contains(bounds.center().y) && mesh.vertices[0].color == ink)
                        .then_some(bounds)
                })
                .unwrap()
        };
        let branch = icon(theme::violet());
        let spinner = icon(theme::live());
        assert!(
            name.right() < branch.left() && branch.right() < spinner.left(),
            "{tree:?}"
        );
        let commit = |drawn: &Drawn| {
            drawn.shapes.iter().find_map(|shape| match &shape.shape {
                egui::Shape::Circle(dot) if branch.contains(dot.center) => Some(dot.center),
                _ => None,
            })
        };
        assert!(commit(&drawn).is_none());
        ctx.global_style_mut(|style| style.animation_time = 0.1);
        let start = commit(&frame()).unwrap();
        let next = commit(&frame()).unwrap();
        assert_ne!(start, next, "{tree:?}");
    }
}

#[test]
fn the_dashboard_row_keeps_its_name_and_counts_apart_and_clickable() {
    let workspace = preview::sample_workspace();
    let mut settings = ViewSettings::default();
    for (width, size, working, waiting, view) in [
        (220., 22., 0, 0, WorkspaceView::Project),
        (220., 22., 6, 3, WorkspaceView::Project),
        (220., 28., 112, 245, WorkspaceView::Dashboard),
        (280., 22., 0, 3, WorkspaceView::Project),
        (280., 18., 6, 0, WorkspaceView::Project),
        (280., 28., 112, 245, WorkspaceView::Project),
        (380., 22., 25, 43, WorkspaceView::Dashboard),
    ] {
        settings.dashboard_badge_size = size;
        let ctx = context();
        let mut layouts = PaneLayouts::default();
        layouts.view = view;
        let mut model = Model::new(&workspace, &layouts, None, None, preview::activity);
        model.working = working;
        model.waiting = waiting;
        let frame = |events| {
            draw(
                &ctx,
                &model,
                &settings,
                ProjectTree::Refined,
                vec2(width, 780.0),
                events,
            )
        };
        frame(vec![]);
        let drawn = frame(vec![]);
        let name = drawn.find("Dashboard").unwrap();
        let mut row: Vec<_> = drawn
            .labels()
            .into_iter()
            .filter(|(_, rect, _)| (rect.center().y - name.center().y).abs() < 6.0)
            .collect();
        row.sort_by(|a, b| a.1.left().total_cmp(&b.1.left()));
        let texts: Vec<_> = row.iter().map(|(text, ..)| text.as_str()).collect();
        let count = |count: usize| {
            if count > 99 {
                "99+".to_owned()
            } else {
                count.to_string()
            }
        };
        // Nothing is said about a zero. The narrowest sidebar has no room for
        // two large counts: the one that says who is waiting stays.
        let mut expected = vec!["Dashboard".to_owned()];
        if working > 0 && !(width == 220. && working > 99) {
            expected.push(count(working));
        }
        if waiting > 0 {
            expected.push(count(waiting));
        }
        assert_eq!(texts, expected, "{width}");
        // The yellow is there only while someone waits.
        let badge = drawn.shapes.iter().any(|shape| match &shape.shape {
            egui::Shape::Rect(fill) => {
                fill.fill == theme::yellow() && (fill.rect.center().y - name.center().y).abs() < 6.0
            }
            _ => false,
        });
        assert_eq!(badge, waiting > 0, "{width}");
        for pair in row.windows(2) {
            assert!(pair[0].1.right() < pair[1].1.left(), "{width}: {texts:?}");
        }
        assert!(row.iter().all(|(.., elided)| !elided), "{width}");
        // The row is filled in only while the dashboard is open.
        let selected = drawn.shapes.iter().any(|shape| match &shape.shape {
            egui::Shape::Rect(fill) => {
                fill.fill == theme::select() && fill.rect.contains(name.center())
            }
            _ => false,
        });
        assert_eq!(selected, view == WorkspaceView::Dashboard, "{width}");
        let last = row.last().unwrap().1.center();
        let clicked = frame(click(last, egui::PointerButton::Primary));
        assert!(matches!(
            clicked.event,
            Some(Event::Navigate(Action::Dashboard))
        ));
    }
}

#[test]
fn the_dashboard_tooltip_names_who_is_waiting() {
    assert_eq!(
        dashboard_tooltip(0, &[]),
        "No agents working or waiting for you"
    );
    assert_eq!(dashboard_tooltip(3, &[]), "3 working");
    assert_eq!(
        dashboard_tooltip(1, &["Fix login", "Docs"]),
        "2 waiting for you:\n• Fix login\n• Docs\n1 working"
    );
    assert!(dashboard_tooltip(0, &["a"; 7]).ends_with("• a\nand 2 more"));
}

#[test]
fn reading_a_finished_session_replaces_the_dot_with_a_blue_ring_and_clears_its_badge() {
    let mut workspace = preview::sample_workspace();
    workspace.sessions.retain(|s| s.title == "Release notes");
    let project = Some(workspace.sessions[0].project_id);
    let active = Some(workspace.sessions[0].id);
    let layouts = PaneLayouts::default();
    let settings = ViewSettings::default();
    for tree in ProjectTree::ALL {
        let ctx = context();
        let size = vec2(280.0, 780.0);
        for (seen, paused) in [(false, false), (true, false), (true, true), (false, false)] {
            workspace.sessions[0].seen = seen;
            workspace.sessions[0].paused = paused;
            let model = Model::new(&workspace, &layouts, project, active, preview::activity);
            assert_eq!(model.waiting, usize::from(!seen));
            assert_eq!(model.working, 0);
            draw(&ctx, &model, &settings, tree, size, vec![]);
            let drawn = draw(&ctx, &model, &settings, tree, size, vec![]);
            let title = drawn.find("Release notes").unwrap();
            let dot = drawn.shapes.iter().find_map(|shape| match &shape.shape {
                egui::Shape::Circle(dot)
                    if dot.center.x > title.right() && title.y_range().contains(dot.center.y) =>
                {
                    Some(dot)
                }
                _ => None,
            });
            if paused {
                assert!(dot.is_none());
            } else if seen {
                let ring = dot.unwrap();
                assert!(ring.stroke.width > 0.0);
                assert_eq!(ring.stroke.color, theme::lounge().gamma_multiply(0.8));
                assert!(ring.fill.a() > 0 && ring.fill.a() < ring.stroke.color.a());
                assert!(ring.fill.b() > ring.fill.r());
            } else {
                assert_eq!(dot.unwrap().fill, theme::wait());
            }
        }
    }
}

#[test]
fn both_trees_open_the_same_session_at_any_width() {
    let workspace = preview::sample_workspace();
    let layouts = PaneLayouts::default();
    let settings = ViewSettings::default();
    let model = Model::new(
        &workspace,
        &layouts,
        Some(workspace.projects[0].id),
        None,
        preview::activity,
    );
    let session = &workspace.sessions[3];
    for tree in ProjectTree::ALL {
        for width in [220.0, 280.0, 380.0] {
            let ctx = context();
            let size = vec2(width, 780.0);
            draw(&ctx, &model, &settings, tree, size, vec![]);
            let title = draw(&ctx, &model, &settings, tree, size, vec![])
                .find(&session.title)
                .unwrap_or_else(|| panic!("Missing session in {tree:?} at {width}"));
            let clicked = draw(
                &ctx,
                &model,
                &settings,
                tree,
                size,
                click(title.center(), egui::PointerButton::Primary),
            );
            assert!(
                matches!(clicked.event, Some(Event::Navigate(Action::Session(id))) if id == session.id),
                "{tree:?} at {width}"
            );
        }
    }
}

#[test]
fn the_station_of_the_open_session_is_drawn_only_where_there_is_room() {
    let workspace = preview::sample_workspace();
    let layouts = PaneLayouts::default();
    let project = Some(workspace.projects[0].id);
    let open = Some(workspace.sessions[2].id);
    // The floor's larger moving parts are wider than any icon.
    let drawn = |settings: &ViewSettings, active, height| {
        let model = Model::new(&workspace, &layouts, project, active, preview::activity);
        let ctx = context();
        let size = vec2(280.0, height);
        draw(&ctx, &model, settings, ProjectTree::Refined, size, vec![]);
        draw(&ctx, &model, settings, ProjectTree::Refined, size, vec![])
            .shapes
            .iter()
            .filter(|shape| match &shape.shape {
                // A list that scrolls fades at its edge, with no picture.
                egui::Shape::Mesh(mesh) if mesh.texture_id != egui::TextureId::default() => {
                    let bounds = mesh.calc_bounds();
                    bounds.width() > 30.0 && bounds.top() >= height - 168.0
                }
                _ => false,
            })
            .count()
    };
    let settings = ViewSettings::default();
    let floor = |active, height| drawn(&settings, active, height);
    assert!(floor(open, 820.0) > 3);
    assert_eq!(floor(None, 820.0), 0);
    assert_eq!(floor(open, 480.0), 0);
    let mut favorites = ViewSettings::default();
    for view in Builtin::ALL {
        favorites.set_favorite(view, true);
    }
    assert_eq!(drawn(&favorites, open, 640.0), 0);
    assert!(drawn(&favorites, open, 820.0) > 3);
    // Turned off in Settings, it leaves its room to the project tree.
    let mut off = ViewSettings::default();
    off.sidebar_factory = false;
    assert_eq!(drawn(&off, open, 820.0), 0);
}

#[test]
fn a_run_opens_separately_from_its_fold_and_agents_are_not_duplicated() {
    let mut w = preview::sample_workspace();
    preview::add_sample_run(&mut w);
    let project = w.projects[0].id;
    let layouts = PaneLayouts::default();
    let model = Model::new(&w, &layouts, Some(project), None, preview::activity);
    let run = &w.workflows[0].runs[0];
    let worker = run.steps[&2].current.session.unwrap();
    let rows = &model.projects[0];
    assert_eq!(rows.runs[0].agents.len(), 3);
    assert_eq!(rows.count, 7);
    assert_eq!(rows.working_children, 2);
    assert!(
        !rows.children[&None]
            .iter()
            .any(|s| model.members.contains_key(&s.id))
    );
    let settings = ViewSettings::default();
    for tree in ProjectTree::ALL {
        let ctx = context();
        let frame = |events| draw(&ctx, &model, &settings, tree, vec2(280., 920.), events);
        frame(vec![]);
        let closed = frame(vec![]);
        let name = closed.find("Parallel build").unwrap();
        assert!(closed.find("Clarify the brief").is_none());
        assert!(
            matches!(frame(click(name.center(),egui::PointerButton::Primary)).event,Some(Event::Navigate(Action::WorkflowRun(id))) if id==run.id)
        );
        let toggle = egui::pos2(name.left() - 47., name.center().y + 8.);
        assert!(
            frame(click(toggle, egui::PointerButton::Primary))
                .event
                .is_none()
        );
        frame(vec![]);
        let open = frame(vec![]);
        assert!(open.find("Agent").is_none());
        let title = open.find("Clarify the brief").unwrap();
        assert!(open.find("Claude Code · clarify-search").is_some());
        assert!(open.find("Codex · keyboard-search").is_some());
        assert!(
            matches!(frame(click(title.center(),egui::PointerButton::Primary)).event,Some(Event::Navigate(Action::Session(id))) if id==worker)
        );
    }
}

#[test]
fn finished_runs_fold_with_past_runs_but_live_workers_stay_visible() {
    let mut w = preview::sample_workspace();
    preview::add_sample_run(&mut w);
    let project = w.projects[0].id;
    w.workflows[0].runs[0].cancelled = true;
    let layouts = PaneLayouts::default();
    let model = Model::new(&w, &layouts, Some(project), None, preview::activity);
    assert!(!model.projects[0].runs[0].past);
    let workers: Vec<_> = w.workflows[0].runs[0]
        .agents()
        .map(|(_, _, id)| id)
        .collect();
    for id in &workers {
        let s = w.session_mut(*id).unwrap();
        s.seen = true;
        s.status = SessionStatus::Idle;
    }
    w.session_mut(workers[0]).unwrap().status = SessionStatus::Archived;
    let model = Model::new(&w, &layouts, Some(project), None, preview::activity);
    assert!(model.projects[0].runs[0].past);
    assert_eq!(model.projects[0].runs[0].agents.len(), 2);
    let ctx = context();
    let settings = ViewSettings::default();
    let frame = |events| {
        draw(
            &ctx,
            &model,
            &settings,
            ProjectTree::Classic,
            vec2(280., 940.),
            events,
        )
    };
    frame(vec![]);
    let folded = frame(vec![]);
    assert!(folded.find("Parallel build").is_none());
    let past = folded.find("Past runs  ·  1").unwrap();
    frame(click(past.center(), egui::PointerButton::Primary));
    frame(vec![]);
    assert!(frame(vec![]).find("Parallel build").is_some());
}
