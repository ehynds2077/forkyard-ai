//! The condition editor changes the same edges that the canvas draws.
use super::*;

pub(super) fn condition(ui: &mut Ui, g: &mut Graph, id: u32, rehearsal_task: &mut String) {
    let current = g.condition_source(id);
    let old = current.map(|n| n.id);
    let mut selected = old;
    label(ui, "Check step");
    theme::combo_box("condition-source")
        .width(ui.available_width())
        .selected_text(
            current.map_or_else(|| "Choose a step".into(), |n| short(&n.display_title(), 28)),
        )
        .show_ui(ui, |ui| {
            let mut count = 0;
            for n in &g.nodes {
                if matches!(
                    n.kind,
                    Kind::Start | Kind::Command | Kind::Approval | Kind::Agent
                ) && !g.ancestors(n.id).contains(&id)
                {
                    ui.selectable_value(
                        &mut selected,
                        Some(n.id),
                        format!("{}  ·  {}", short(&n.display_title(), 24), n.kind.label()),
                    );
                    count += 1;
                }
            }
            if count == 0 {
                note(ui, "Add a trigger, agent, command or approval first.");
            }
            if old.is_some() {
                ui.separator();
                ui.selectable_value(&mut selected, None, "Disconnect input");
            }
        });
    if selected != old
        && let Err(e) = g.set_condition_source(id, selected)
    {
        ui.colored_label(theme::red(), e.to_string());
    }
    if let Some(source) = g.condition_source(id).cloned() {
        let rule = &mut g
            .nodes
            .iter_mut()
            .find(|n| n.id == id)
            .unwrap()
            .options
            .condition;
        let subjects = Condition::subjects(&source);
        if subjects.len() > 1 || !subjects.iter().any(|(s, _)| s == &rule.subject) {
            label(ui, "Check");
            let previous = rule.subject.clone();
            theme::combo_box("condition-subject")
                .width(ui.available_width())
                .selected_text(
                    subjects
                        .iter()
                        .find(|(s, _)| s == &rule.subject)
                        .map_or_else(|| "Choose an output".into(), |(_, name)| short(name, 28)),
                )
                .show_ui(ui, |ui| {
                    for (s, title) in subjects {
                        ui.selectable_value(&mut rule.subject, s, title);
                    }
                });
            if previous != rule.subject {
                rule.test = rule.tests(&source)[0];
                rule.value.clear();
            }
        }
        label(
            ui,
            match &rule.subject {
                Subject::Text if source.kind == Kind::Start => "If task text",
                Subject::Text => "If handoff text",
                Subject::Field(_) => "If field value",
                Subject::Outcome => "Condition",
            },
        );
        let tests = rule.tests(&source);
        let previous = rule.test;
        theme::combo_box("condition-test")
            .width(ui.available_width())
            .selected_text(if tests.contains(&rule.test) {
                rule.label(&source)
            } else {
                "Choose a rule"
            })
            .show_ui(ui, |ui| {
                for &test in tests {
                    let alternative = Condition {
                        test,
                        ..Default::default()
                    };
                    ui.selectable_value(&mut rule.test, test, alternative.label(&source));
                }
            });
        if rule.test.takes_value() {
            let number = tests.contains(&Test::Greater);
            ui.add(
                egui::TextEdit::singleline(&mut rule.value).hint_text(if number {
                    "Number"
                } else {
                    "Text to match"
                }),
            );
        } else if previous != rule.test {
            rule.value.clear();
        }
        if let Err(e) = rule.validate(&source) {
            ui.colored_label(theme::wait(), e.to_string());
        } else if source.kind == Kind::Start {
            note(ui, "Matches are case-sensitive.");
            ui.collapsing("Try with a sample task", |ui| {
                ui.add(
                    egui::TextEdit::singleline(rehearsal_task).hint_text("Used in rehearsal only"),
                );
                if !rehearsal_task.trim().is_empty()
                    && let Ok(yes) = rule.evaluate(true, rehearsal_task)
                {
                    ui.colored_label(
                        if yes { theme::live() } else { theme::red() },
                        if yes {
                            "Takes the Yes path"
                        } else {
                            "Takes the No path"
                        },
                    );
                }
            });
        } else if !rule.outcome() {
            note(
                ui,
                if rule.test.takes_value() && !tests.contains(&Test::Greater) {
                    "Case-sensitive. Retry failed steps to get an output."
                } else {
                    "A failed step waits for retry."
                },
            );
        } else {
            note(
                ui,
                match source.kind {
                    Kind::Approval => "Choose where approval and rejection lead.",
                    Kind::Command => "Checks the exit status. Command output is discarded.",
                    _ => "Checks whether the agent step passed.",
                },
            );
        }
    } else {
        note(ui, "Choose a step here or connect it on the canvas.");
    }
    ui.add_space(4.);
    ui.separator();
    ui.horizontal(|ui| {
        ui.label(RichText::new("Paths").strong());
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            if g.edges.iter().any(|e| e.from == id) && ui.small_button("Swap paths").clicked() {
                for e in g.edges.iter_mut().filter(|e| e.from == id) {
                    e.no = !e.no;
                }
            }
        });
    });
    for (no, name, c) in [(false, "Yes", theme::live()), (true, "No", theme::red())] {
        ui.push_id(no, |ui| {
            egui::Frame::new()
                .fill(c.gamma_multiply(0.055))
                .stroke(Stroke::new(1., c.gamma_multiply(0.23)))
                .inner_margin(10)
                .corner_radius(9)
                .show(ui, |ui| {
                    ui.set_min_width(ui.available_width());
                    ui.horizontal(|ui| {
                        theme::dot(ui, c);
                        ui.label(RichText::new(name).strong().color(c));
                        note(ui, if no { "Lower port" } else { "Upper port" });
                    });
                    destinations(ui, g, id, no);
                });
        });
    }
}

pub(super) fn destinations(ui: &mut Ui, g: &mut Graph, id: u32, no: bool) {
    let targets: Vec<_> = g
        .edges
        .iter()
        .filter(|e| e.from == id && e.no == no)
        .map(|e| e.to)
        .collect();
    let mut change = None;
    let mut new = None;
    let mut picker = |ui: &mut Ui, old: Option<u32>| {
        let mut choice = old;
        theme::combo_box(("dest", no, old))
            .width(ui.available_width())
            .selected_text(old.and_then(|to| g.node(to)).map_or_else(
                || "Choose next step".into(),
                |n| short(&n.display_title(), 25),
            ))
            .show_ui(ui, |ui| {
                let mut any = false;
                for n in &g.nodes {
                    let edge = Edge {
                        from: id,
                        to: n.id,
                        no,
                    };
                    if old == Some(n.id) || g.check_edge(edge).is_ok() {
                        ui.selectable_value(&mut choice, Some(n.id), short(&n.display_title(), 30));
                        any = true;
                    }
                }
                if old.is_none() {
                    if any {
                        ui.separator();
                    }
                    label(ui, "Create and connect");
                    for kind in [
                        Kind::Agent,
                        Kind::Command,
                        Kind::Approval,
                        Kind::Branch,
                        Kind::Worktree,
                        Kind::Join,
                        Kind::Checkpoint,
                        Kind::Compare,
                        Kind::Merge,
                        Kind::Notify,
                    ] {
                        if kind == Kind::Branch
                            && !g.node(id).is_some_and(|n| {
                                matches!(
                                    n.kind,
                                    Kind::Start | Kind::Agent | Kind::Command | Kind::Approval
                                )
                            })
                        {
                            continue;
                        }
                        if ui
                            .selectable_label(
                                false,
                                RichText::new(format!("+ {}", kind.label())).color(color(kind)),
                            )
                            .clicked()
                        {
                            new = Some(kind);
                            ui.close();
                        }
                    }
                }
                if old.is_some() {
                    ui.separator();
                    ui.selectable_value(&mut choice, None, "Disconnect");
                }
            });
        if choice != old {
            change = Some((old, choice));
        }
    };
    if targets.is_empty() {
        picker(ui, None);
    } else {
        for target in targets {
            picker(ui, Some(target));
        }
        ui.collapsing("Add another path", |ui| picker(ui, None));
    }
    if let Some(kind) = new
        && let Err(e) = workflow::add_destination(g, id, no, kind)
    {
        ui.colored_label(theme::red(), e);
    }
    if let Some((old, next)) = change {
        if let Some(to) = next
            && let Err(e) = g.connect(Edge { from: id, to, no })
        {
            ui.colored_label(theme::red(), e.to_string());
            return;
        }
        g.edges
            .retain(|e| !(e.from == id && e.no == no && old == Some(e.to)));
    }
}
