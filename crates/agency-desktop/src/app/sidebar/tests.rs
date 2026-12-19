use super::{
    model::Model,
    preview,
    style::{Branch, branch_body, branch_header},
    view::{self, Event, show},
};
use crate::{
    app::{
        dashboard,
        navigation::Action,
        panes::{PaneLayouts, ProjectFilter, WorkspaceView},
    },
    settings::view::{SidebarAppearance, SidebarItem, ViewSettings},
    shared::theme,
};
use agency_core::{SessionRole, SessionStatus};
use eframe::egui::{self, Pos2, Rect, vec2};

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

#[test]
fn double_clicking_the_footer_agents_replays_without_locking_the_ui() {
    use std::{sync::mpsc, thread, time::Duration};

    // Bound the wait so a recursive egui context lock fails this test instead of hanging the suite.
    let (tx, rx) = mpsc::channel();
    thread::spawn(move || {
        let ctx = egui::Context::default();
        let footer = Rect::from_min_size(Pos2::ZERO, vec2(256.0, 76.0));
        let draw = |time, events| {
            let mut start = None;
            ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(footer),
                    time: Some(time),
                    events,
                    ..Default::default()
                },
                |ui| {
                    super::agents::footer(ui, footer);
                    let id = ui.make_persistent_id("sidebar_agents");
                    start = ui.data(|data| data.get_temp::<f64>(id));
                },
            )
            .textures_delta
            .clear();
            start
        };
        draw(0.0, vec![]);
        let button = egui::PointerButton::Primary;
        let first = draw(2.0, click(footer.center(), button));
        let second = draw(2.125, click(footer.center(), button));
        let double_clicked = ctx.input(|i| i.pointer.button_double_clicked(button));
        let next = draw(2.25, vec![]);
        tx.send((first, second, double_clicked, next)).unwrap();
    });
    let result = rx
        .recv_timeout(Duration::from_secs(5))
        .expect("footer stopped responding");
    assert_eq!(result, (Some(2.0), Some(2.125), true, Some(2.125)));
}

#[test]
fn sidebar_folder_and_project_name_act_independently_across_styles() {
    use egui::collapsing_header::CollapsingState;
    let ctx = egui::Context::default();
    theme::install(&ctx);
    let workspace = preview::sample_workspace();
    let layouts = PaneLayouts::default();
    let model = Model::new(&workspace, &layouts, None, None, preview::activity);
    let draw = |appearance: SidebarAppearance, events| {
        let mut result = None;
        ctx.run_ui(
            egui::RawInput {
                events,
                ..Default::default()
            },
            |ui| {
                ui.set_width(220.0);
                appearance.apply(ui);
                appearance.project_list(ui);
                let mut state = CollapsingState::load_with_default_open(
                    ui.ctx(),
                    ui.make_persistent_id("project"),
                    false,
                );
                let mut title = None;
                let header = branch_header(
                    ui,
                    &mut state,
                    appearance,
                    Branch::Project {
                        rows: &model.projects[0],
                        selected: false,
                    },
                    |ui| title = Some(ui.button("Project")),
                );
                branch_body(ui, &mut state, appearance, &header, |ui| {
                    ui.label("Session");
                });
                let folder = header.rect.left_center() + egui::vec2(ui.spacing().indent / 2.0, 0.0);
                let title = title.unwrap();
                result = Some((
                    folder,
                    title.rect.center(),
                    state.is_open(),
                    title.clicked(),
                ));
            },
        )
        .textures_delta
        .clear();
        result.unwrap()
    };

    let navy = SidebarAppearance::Navy;
    let (folder, title, expanded, _) = draw(navy, vec![]);
    assert!(!expanded);
    let (_, _, expanded, opened) = draw(navy, click(folder, egui::PointerButton::Primary));
    assert!(expanded && !opened);
    for appearance in SidebarAppearance::ALL {
        assert!(draw(appearance, vec![]).2);
    }
    draw(navy, vec![]);
    let (_, _, expanded, opened) = draw(navy, click(title, egui::PointerButton::Primary));
    assert!(expanded && opened);
    assert!(!draw(navy, click(folder, egui::PointerButton::Primary)).2);
}

#[test]
fn right_clicking_a_sidebar_tab_chooses_which_tabs_are_shown() {
    let ctx = egui::Context::default();
    theme::install(&ctx);
    let mut settings = ViewSettings::default();
    settings.set_hidden(SidebarItem::Manager, true);
    // Returns what the menu switched and where `label` was drawn.
    let draw = |events, label: &str| {
        let mut toggled = None;
        let mut frame = ctx.run_ui(
            egui::RawInput {
                events,
                ..Default::default()
            },
            |ui| {
                ui.set_width(220.0);
                let tab =
                    dashboard::navigation_button(ui, settings.sidebar_appearance, false, 2, 3);
                toggled = view::sidebar_items_menu(&tab, &settings);
            },
        );
        frame.textures_delta.clear();
        let found = frame.shapes.iter().find_map(|shape| match &shape.shape {
            egui::Shape::Text(text) if text.galley.text() == label => {
                Some(text.galley.rect.translate(text.pos.to_vec2()).center())
            }
            _ => None,
        });
        (toggled, found)
    };

    // The menu stays closed until the tab is right-clicked.
    assert_eq!(draw(vec![], "Show in sidebar"), (None, None));
    let tab = draw(vec![], "Dashboard").1.unwrap();
    // A shown tab is hidden, and a hidden one is shown again.
    for (label, toggled) in [
        ("Git", (SidebarItem::Git, true)),
        ("Manager", (SidebarItem::Manager, false)),
    ] {
        draw(click(tab, egui::PointerButton::Secondary), "");
        // The menu is laid out before it takes clicks.
        draw(vec![], "");
        let row = draw(vec![], label).1.unwrap();
        let chosen = draw(click(row, egui::PointerButton::Primary), "").0;
        assert_eq!(chosen, Some(toggled));
        assert_eq!(draw(vec![], "Show in sidebar"), (None, None));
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
    assert_eq!(model.projects[0].working, 1);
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
fn agent_project_rows_show_one_spinner_while_any_child_is_working() {
    use SessionStatus::{Idle, Running};
    let mut workspace = preview::sample_workspace();
    let layouts = PaneLayouts::default();
    // A working coordinator appears under Manager, outside the project's branch.
    workspace.sessions[2].role = SessionRole::Coordinator;
    workspace.sessions[2].status = Running;
    let ctx = egui::Context::default();
    theme::install(&ctx);
    for (parent, nested, expected) in [(Running, Running, 2), (Idle, Running, 1), (Idle, Idle, 0)] {
        workspace.sessions[0].status = parent;
        workspace.sessions[1].status = nested;
        let model = Model::new(&workspace, &layouts, None, None, preview::activity);
        let rows = &model.projects[0];
        assert_eq!(rows.working_children, expected);
        assert_eq!(rows.working, expected + 1);
        for style in [SidebarAppearance::Current, SidebarAppearance::AgentMark] {
            // Draw just the header, as for a collapsed project.
            let mut output = ctx.run_ui(Default::default(), |ui| {
                style.apply(ui);
                style.project_list(ui);
                super::looks::project(ui, style, rows);
            });
            output.textures_delta.clear();
            let spinners = output
                .shapes
                .iter()
                .filter(|s| matches!(s.shape, egui::Shape::Mesh(_)))
                .count();
            assert_eq!(spinners, usize::from(expected > 0), "{style:?}");
        }
    }
}

#[test]
fn agent_sidebars_keep_the_dashboard_label_and_counts_clickable() {
    let workspace = preview::sample_workspace();
    let settings = ViewSettings::default();
    for style in [SidebarAppearance::Current, SidebarAppearance::AgentMark] {
        for (width, working, waiting, view) in [
            (200., 0, 0, WorkspaceView::Project),
            (200., 112, 245, WorkspaceView::Dashboard),
            (256., 6, 3, WorkspaceView::Project),
            (360., 25, 43, WorkspaceView::Dashboard),
        ] {
            let ctx = egui::Context::default();
            theme::install(&ctx);
            let mut layouts = PaneLayouts::default();
            layouts.view = view;
            let mut model = Model::new(&workspace, &layouts, None, None, preview::activity);
            model.working = working;
            model.waiting = waiting;
            let draw = |events| {
                let mut result = None;
                let mut output = ctx.run_ui(
                    egui::RawInput {
                        screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(width, 660.))),
                        events,
                        ..Default::default()
                    },
                    |ui| {
                        egui::CentralPanel::default()
                            .frame(style.frame())
                            .show(ui, |ui| {
                                result = show(ui, &model, &settings, style, None, false);
                            });
                    },
                );
                output.textures_delta.clear();
                (result, output.shapes)
            };
            let (_, shapes) = draw(vec![]);
            let mut highlight = false;
            let mut labels = Vec::new();
            for shape in &shapes {
                if let egui::Shape::Rect(bg) = &shape.shape
                    && bg.rect.top() == 60.
                    && bg.rect.height() == 39.
                {
                    assert!(bg.stroke.is_empty());
                    highlight = true;
                }
                let egui::Shape::Text(text) = &shape.shape else {
                    continue;
                };
                let rect = text.galley.rect.translate(text.pos.to_vec2());
                if (60.0..99.0).contains(&rect.center().y) {
                    assert!(
                        !text.galley.elided,
                        "{style:?} at {width} truncated {}",
                        text.galley.text()
                    );
                    assert!(shape.clip_rect.contains_rect(rect));
                    labels.push((rect, text.galley.text()));
                }
            }
            assert_eq!(highlight, view == WorkspaceView::Dashboard, "{style:?}");
            labels.sort_by(|a, b| a.0.left().total_cmp(&b.0.left()));
            assert_eq!(labels.len(), 3);
            assert_eq!(labels[0].1, "Dashboard");
            assert!(
                labels
                    .windows(2)
                    .all(|pair| pair[0].0.right() < pair[1].0.left())
            );
            let (event, _) = draw(click(labels[2].0.center(), egui::PointerButton::Primary));
            assert!(matches!(event, Some(Event::Navigate(Action::Dashboard))));
        }
    }
}

#[test]
fn all_appearances_open_the_same_session() {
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
    for style in SidebarAppearance::ALL {
        let ctx = egui::Context::default();
        theme::install(&ctx);
        let draw = |width, events| {
            let mut event = None;
            let mut frame = ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(width, 780.0))),
                    events,
                    ..Default::default()
                },
                |ui| {
                    egui::CentralPanel::default()
                        .frame(style.frame())
                        .show(ui, |ui| {
                            if let Some(action) = show(ui, &model, &settings, style, None, false) {
                                event = Some(action);
                            }
                        });
                },
            );
            frame.textures_delta.clear();
            let position = frame.shapes.iter().find_map(|shape| match &shape.shape {
                egui::Shape::Text(t) if t.galley.text() == session.title => {
                    Some(t.pos + vec2(8.0, 6.0))
                }
                _ => None,
            });
            (event, position)
        };
        draw(200.0, vec![]);
        draw(360.0, vec![]);
        let position = draw(360.0, vec![])
            .1
            .unwrap_or_else(|| panic!("Missing session in {style:?}"));
        let clicked = draw(360.0, click(position, egui::PointerButton::Primary)).0;
        assert!(
            matches!(clicked,Some(Event::Navigate(Action::Session(id))) if id == session.id),
            "{style:?}"
        );
    }
}
