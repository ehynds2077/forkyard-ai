use super::*;
use crate::shared::theme;
use egui::{Pos2, Rect, vec2};
use forkyard_core::{Provider, SessionKind, SessionStatus};
use ui::View;

fn state(s: &Session) -> Activity {
    use activity::Group::*;
    let group = match s.status {
        SessionStatus::NeedsInput => Attention,
        SessionStatus::Running => Working,
        _ => Ready,
    };
    Activity {
        group,
        working: group == Working,
        label: group.label(),
        detail: String::new(),
        seen: s.seen,
    }
}

fn sample() -> Workspace {
    let mut workspace = Workspace::default();
    let id = workspace
        .add_project("Sample", "/tmp/sample".into(), "main")
        .unwrap();
    for (name, provider, status) in [
        ("First", Provider::Claude, SessionStatus::Running),
        ("Second", Provider::Codex, SessionStatus::NeedsInput),
        ("Seen", Provider::Codex, SessionStatus::Idle),
        ("Archived", Provider::Codex, SessionStatus::Archived),
        ("Terminal", Provider::Codex, SessionStatus::Idle),
    ] {
        let session = workspace
            .create_session(id, name, "private prompt", provider, SessionRole::Worker)
            .unwrap();
        let s = workspace.session_mut(session).unwrap();
        s.status = status;
        s.seen = name == "Seen";
        if name == "Terminal" {
            s.kind = SessionKind::Terminal;
        }
    }
    workspace
}

#[test]
fn project_summaries_exclude_unrelated_or_closed_work() {
    let mut w = sample();
    let a = w.projects[0].id;
    let b = w
        .add_project("Second project", "/tmp/second".into(), "main")
        .unwrap();
    let owner = TodoOwner::Project(a);
    w.add_todo(owner, TodoKind::Note, "Note", "").unwrap();
    w.add_todo(owner, TodoKind::Todo, "Open", "").unwrap();
    let done = w.add_todo(owner, TodoKind::Todo, "Done", "").unwrap();
    w.complete_todo(done, true).unwrap();
    w.add_todo(
        TodoOwner::Session(w.sessions[0].id),
        TodoKind::Todo,
        "Claimed",
        "",
    )
    .unwrap();
    let data = snapshot(&w, Some(a), state);
    assert_eq!(data.open_todos, 1);
    assert_eq!(data.sessions.len(), 3);
    let view = overview::view(&data, Group::All, false);
    let json = serde_json::to_string(&view).unwrap();
    assert!(!json.contains("private prompt"));
    assert_eq!(serde_json::from_str::<View<Message>>(&json).unwrap(), view);
    let View::Column(items) = view else { panic!() };
    let metrics = items
        .iter()
        .find_map(|v| match v {
            View::Pair(left, _) => match left.as_ref() {
                View::Metrics(m) => Some(m),
                _ => None,
            },
            _ => None,
        })
        .unwrap();
    assert_eq!(
        metrics.iter().map(|m| m.value).collect::<Vec<_>>(),
        [3, 1, 1, 1]
    );
    let mut host = Host {
        filter: Group::Waiting,
        ..Default::default()
    };
    host.update(data);
    w.projects[0].inactive = true;
    let next = snapshot(&w, Some(a), state);
    assert_eq!(next.selected, Some(b));
    assert_eq!(next.open_todos, 0);
    assert!(next.sessions.is_empty());
    host.update(next);
    assert_eq!(host.filter, Group::All);
    w.projects.clear();
    let data = snapshot(&w, Some(b), state);
    assert!(data.selected.is_none());
    assert!(data.sessions.is_empty());
    let View::Column(items) = host.update(data) else {
        panic!()
    };
    assert!(items.iter().any(|v| matches!(
        v,
        View::Button {
            action: Message::AddProject,
            ..
        }
    )));
}

fn render_frame<M>(
    ctx: &egui::Context,
    width: f32,
    click: Option<Pos2>,
    mut show: impl FnMut(&mut egui::Ui) -> Option<M>,
) -> (std::collections::HashMap<String, Pos2>, Option<M>) {
    let mut input = egui::RawInput {
        screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(width, 920.))),
        ..Default::default()
    };
    if let Some(pos) = click {
        input.events.push(egui::Event::PointerMoved(pos));
        for pressed in [true, false] {
            input.events.push(egui::Event::PointerButton {
                pos,
                pressed,
                button: egui::PointerButton::Primary,
                modifiers: egui::Modifiers::NONE,
            });
        }
    }
    let mut event = None;
    let mut output = ctx.run_ui(input, |ui| {
        egui::CentralPanel::default().show(ui, |ui| {
            event = show(ui);
        });
    });
    output.textures_delta.clear();
    let mut labels = std::collections::HashMap::new();
    for shape in output.shapes {
        if let egui::Shape::Text(text) = shape.shape {
            let rect = text.galley.rect.translate(text.pos.to_vec2());
            assert!(
                rect.right() <= width + 1.,
                "text outside {width}: {} {rect:?}",
                text.galley.text()
            );
            labels.insert(text.galley.text().to_owned(), rect.center());
        }
    }
    (labels, event)
}

#[test]
fn overview_accepts_live_changes_and_routes_clicks_in_both_layouts() {
    for width in [320., 910.] {
        let ctx = egui::Context::default();
        theme::install(&ctx);
        let mut w = sample();
        let id = w.sessions[1].id;
        let mut selected = None;
        let mut host = Host::default();
        let mut frame = |w: &Workspace, click: Option<Pos2>| {
            render_frame(&ctx, width, click, |ui| {
                host.show_overview(ui, w, &mut selected, &mut Controls::default(), state)
            })
        };
        frame(&w, None);
        let (full, _) = frame(&w, None);
        assert!(full.contains_key("First") && full.contains_key("Second"));
        frame(&w, Some(full["Waiting"]));
        let (waiting, _) = frame(&w, None);
        assert!(waiting.contains_key("Second") && !waiting.contains_key("First"));
        assert_eq!(
            frame(&w, Some(waiting["Second"])).1,
            Some(Action::Session(id))
        );
        w.session_mut(id).unwrap().status = SessionStatus::Running;
        let (updated, _) = frame(&w, None);
        assert!(!updated.contains_key("Second"));
        frame(&w, Some(updated["All sessions"]));
        assert!(frame(&w, None).0.contains_key("Second"));
    }
}

#[test]
fn monitoring_controls_and_tables_work_at_mobile_and_desktop_widths() {
    for width in [320., 1024.] {
        let ctx = egui::Context::default();
        theme::install(&ctx);
        let view = View::Column(vec![
            View::Gauges(vec![ui::Gauge {
                title: "Account".into(),
                tone: ui::Tone::Live,
                note: "".into(),
                hint: "".into(),
                windows: vec![ui::Reading {
                    label: "Weekly".into(),
                    value: "75% left".into(),
                    detail: "Resets in 2d".into(),
                    percent: Some(75),
                    tone: ui::Tone::Live,
                }],
            }]),
            View::Tabs {
                aside: None,
                selected: 0_u8,
                options: vec![("Agents".into(), 0), ("Storage".into(), 1)],
            },
            View::Table {
                headers: vec![
                    ("Session".into(), 280),
                    ("CPU".into(), 100),
                    ("RSS".into(), 100),
                ],
                rows: vec![ui::Record {
                    key: None,
                    marks: vec![],
                    cell_actions: vec![],
                    cells: vec!["Example".into(), "33%".into(), "75 MiB".into()],
                    action: Some(2),
                }],
            },
        ]);
        let encoded = serde_json::to_vec(&view).unwrap();
        assert_eq!(serde_json::from_slice::<View<u8>>(&encoded).unwrap(), view);
        let frame = |click: Option<Pos2>| {
            render_frame(&ctx, width, click, |ui| {
                renderer::show(ui, &view, &mut Controls::default())
            })
        };
        frame(None);
        let labels = frame(None).0;
        assert!(labels.contains_key("75%") && labels.contains_key("75 MiB"));
        assert_eq!(frame(Some(labels["Storage"])).1, Some(1));
        assert_eq!(frame(Some(labels["Example"])).1, Some(2));
    }
}

#[test]
fn timeline_keeps_gaps_and_the_tree_follows_session_parentage() {
    let mut w = sample();
    w.sessions[1].parent_session_id = Some(w.sessions[0].id);
    let mut data = snapshot(&w, None, state);
    let mut timeline = Timeline::default();
    timeline.observe(&mut data, 1);
    data.sessions[0].group = Group::Other;
    timeline.observe(&mut data, 3);
    timeline.observe(&mut data, 3);
    assert_eq!(
        data.sessions[0].activity,
        [Some(Group::Working), None, Some(Group::Other)]
    );
    timeline.observe(&mut data, 34);
    assert_eq!(data.sessions[0].activity.len(), 30);
    assert!(data.sessions[0].activity[..29].iter().all(Option::is_none));
    let View::Column(items) = overview::view(&data, Group::All, true) else {
        panic!()
    };
    let Some(View::List(rows)) = items.last() else {
        panic!()
    };
    let parent = rows
        .iter()
        .position(|row| row.id == w.sessions[0].id)
        .unwrap();
    let child = &rows[parent + 1];
    assert_eq!((child.id, child.depth), (w.sessions[1].id, 1));
}

#[test]
fn every_extension_header_toggles_a_favorite_without_navigating() {
    let w = sample();
    for id in Builtin::ALL {
        for width in [360., 1024.] {
            let ctx = egui::Context::default();
            theme::install(&ctx);
            let mut host = Host::default();
            let mut selected = None;
            let mut frame = |favorite, click| {
                render_frame(&ctx, width, click, |ui| {
                    let mut navigation = Controls::default();
                    navigation.favorite = Some(favorite);
                    host.show_sample(ui, id, &w, &mut selected, &mut navigation, state);
                    assert!(navigation.clicked.is_none());
                    navigation.favorite
                })
            };
            frame(false, None);
            let outline = frame(false, None).0["☆"];
            assert_eq!(frame(false, Some(outline)).1, Some(true));
            let filled = frame(true, None).0["★"];
            assert_eq!(frame(true, Some(filled)).1, Some(false));
        }
    }
}

#[test]
fn populated_monitors_fit_compact_and_wide_panes() {
    let w = sample();
    for width in [320., 560., 780., 910., 1300.] {
        for id in [Builtin::Performance, Builtin::TokenUsage] {
            let ctx = egui::Context::default();
            theme::install(&ctx);
            let mut host = Host::default();
            let mut selected = None;
            let mut frame = |click| {
                render_frame(&ctx, width, click, |ui| {
                    host.show_sample(ui, id, &w, &mut selected, &mut Controls::default(), state);
                    None::<()>
                })
                .0
            };
            frame(None);
            let labels = frame(None);
            let (first, second, tabs) = match id {
                Builtin::Performance => (
                    "Forkyard CPU",
                    "Resident memory",
                    &["All processes", "Tool activity", "Storage"][..],
                ),
                Builtin::TokenUsage => (
                    "5h window",
                    "Weekly",
                    &["Token counts", "Session context", "Limit history"][..],
                ),
                _ => unreachable!(),
            };
            assert!(
                labels.contains_key(first) && labels.contains_key(second),
                "{width} {:?}",
                labels.keys()
            );
            for tab in tabs {
                let labels = frame(None);
                frame(Some(labels[*tab]));
                frame(None);
            }
        }
    }
}

#[test]
fn token_canvas_and_chart_actions_switch_views_and_return() {
    let ctx = egui::Context::default();
    theme::install(&ctx);
    let w = sample();
    let mut host = Host::default();
    let mut selected = None;
    let mut frame = |click| {
        render_frame(&ctx, 1024., click, |ui| {
            host.show_sample(
                ui,
                Builtin::TokenUsage,
                &w,
                &mut selected,
                &mut Controls::default(),
                state,
            );
            None::<()>
        })
        .0
    };
    frame(None);
    let all = frame(None);
    // The graph is an independent action within the open-session row.
    let graph = Pos2::new(all["RECENT INPUTS"].x, all["First"].y);
    frame(Some(graph));
    let detail = frame(None);
    assert!(detail.contains_key("Open session"));
    frame(Some(detail["Back to sessions"]));
    let all = frame(None);
    assert!(all.contains_key("Second"));
    frame(Some(all["5h window"]));
    let history = frame(None);
    assert!(history.contains_key("Claude Code · 5h"));
    frame(Some(history["Claude Code"]));
    let filtered = frame(None);
    assert!(filtered.contains_key("First") && !filtered.contains_key("Second"));
}

#[test]
fn workflow_rehearsal_and_approval_emit_no_host_actions() {
    for width in [360., 960.] {
        let ctx = egui::Context::default();
        theme::install(&ctx);
        let mut editor = renderer::workflow::Editor::default();
        let mut selected = None;
        let workspace = sample();
        let mut render = |click| {
            let (labels, event) = render_frame(&ctx, width, click, |ui| {
                editor.show(
                    ui,
                    renderer::workflow::Input::new(&workspace, &[], false),
                    &mut selected,
                    &mut Controls::default(),
                )
            });
            assert!(event.is_none(), "Simulation leaked a backend request");
            labels
        };
        render(None);
        let labels = render(None);
        render(Some(labels["Rehearse"]));
        for _ in 0..4 {
            render(None);
            let labels = render(None);
            render(Some(labels["Pass now"]));
        }
        render(None);
        let labels = render(None);
        render(Some(labels["Approve"]));
        assert!(render(None).contains_key("Run complete"));
    }
}

#[test]
fn workflow_inspector_separates_manual_trigger_and_agent_controls() {
    let ctx = egui::Context::default();
    theme::install(&ctx);
    let mut editor = renderer::workflow::Editor::default();
    let mut selected = None;
    let workspace = sample();
    let mut render = |click| {
        let (labels, event) = render_frame(&ctx, 960., click, |ui| {
            editor.show(
                ui,
                renderer::workflow::Input::new(&workspace, &[], false),
                &mut selected,
                &mut Controls::default(),
            )
        });
        assert!(event.is_none());
        labels
    };
    render(None);
    let first = render(None);
    render(Some(first["New task"]));
    render(None);
    let trigger = render(None);
    assert!(trigger.contains_key("Manual task") && trigger.contains_key("SAMPLE TASK"));
    assert!(!trigger.contains_key("AGENT MODE"));
    // The trigger inspector also lists the destination names.
    render(Some(trigger["Close"]));
    render(None);
    let canvas = render(None);
    render(Some(canvas["Build the UI"]));
    render(None);
    let agent = render(None);
    assert!(agent.contains_key("AGENT MODE") && agent.contains_key("INSTRUCTIONS"));
    assert!(!agent.contains_key("SAMPLE TASK"));
    assert!(!agent.contains_key("Direct API · no tools"));
    assert!(!agent.contains_key("NEXT STEPS"));
    render(Some(agent["Connections"]));
    assert!(render(None).contains_key("NEXT STEPS"));
}

#[test]
fn workflow_save_emits_project_scoped_graph() {
    let ctx = egui::Context::default();
    theme::install(&ctx);
    let mut editor = renderer::workflow::Editor::default();
    let mut selected = None;
    let workspace = sample();
    let mut render = |click| {
        render_frame(&ctx, 960., click, |ui| {
            editor.show(
                ui,
                renderer::workflow::Input::new(&workspace, &[], false),
                &mut selected,
                &mut Controls::default(),
            )
        })
    };
    render(None);
    let labels = render(None).0;
    let Some(renderer::workflow::Event::Update(change)) = render(Some(labels["Save"])).1 else {
        panic!("Missing save")
    };
    assert_eq!(change.project, workspace.projects[0].id);
    assert_eq!(change.expected, 0);
    let forkyard_core::workflow::Op::Save(graph) = change.op else {
        panic!("Expected a graph")
    };
    graph.validate(None).unwrap();
}

#[test]
fn run_overview_opens_the_chosen_worker_and_stays_on_the_requested_run() {
    let mut w = sample();
    crate::app::sidebar::preview::add_sample_run(&mut w);
    let saved = &mut w.workflows[0];
    let mut first = saved.runs[0].clone();
    first.id = uuid::Uuid::new_v4();
    first.task = "Earlier draft".into();
    first.cancelled = true;
    let previous = first.id;
    saved.runs.insert(0, first);
    let run = &w.workflows[0].runs[1];
    let worker = run.steps[&2].current.session.unwrap();
    for width in [380., 960.] {
        let mut page = renderer::workflow::Editor::default();
        let ctx = egui::Context::default();
        theme::install(&ctx);
        let mut render = |id, click| {
            render_frame(&ctx, width, click, |ui| {
                page.details(
                    ui,
                    id,
                    &renderer::workflow::Input::new(&w, &[], false),
                    &mut Controls::default(),
                )
            })
        };
        render(previous, None);
        assert!(render(previous, None).0.contains_key("Earlier draft"));
        render(run.id, None);
        let labels = render(run.id, None).0;
        assert!(labels.contains_key("Needs outcome"));
        render(run.id, Some(labels["Clarify the brief"]));
        let labels = render(run.id, None).0;
        let event = render(run.id, Some(labels["Open session · Idle"])).1;
        assert!(
            matches!(event,Some(renderer::workflow::Event::Navigate(Action::Session(id))) if id==worker)
        );
    }
}
