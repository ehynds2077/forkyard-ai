//! Per-step live controls and a read-only record of past runs.
use super::*;
impl Editor {
    pub(super) fn focus(&self, r: &Run) -> Option<u32> {
        self.doc
            .single()
            .filter(|id| r.steps.contains_key(id))
            .or_else(|| {
                r.graph
                    .nodes
                    .iter()
                    .find(|n| {
                        r.retryable(n.id)
                            || matches!(r.steps[&n.id].phase, Phase::Ready | Phase::Starting)
                    })
                    .or_else(|| {
                        r.graph
                            .nodes
                            .iter()
                            .find(|n| r.steps[&n.id].phase == Phase::Running)
                    })
                    .map(|n| n.id)
            })
    }

    pub(super) fn run_panel(&mut self, ui: &mut Ui, r: &Run, input: &Input<'_>, dry: bool) {
        let heading = if self.detail_page && input.sample {
            "Sample run"
        } else if r.cancelled {
            "Cancelled"
        } else if !r.active() {
            "Run complete"
        } else if dry {
            "Rehearsal"
        } else {
            "Live run"
        };
        ui.label(RichText::new(heading).font(theme::font(18., Weight::Semibold)));
        if dry {
            note(ui, "Simulation only. No sessions, commands or merges.");
        } else if !self.detail_page {
            ui.collapsing(short(&r.task, 26), |ui| {
                ui.label(&r.task);
            });
        }
        let focus = self.focus(r);
        if !dry && !self.detail_page && ui.button("Run overview").clicked() {
            self.event = Some(Event::Navigate(Action::WorkflowRun(r.id)));
        }
        if let Some(id) = focus {
            let s = &r.steps[&id];
            let n = r.graph.node(id).unwrap();
            ui.separator();
            label(ui, n.kind.label());
            ui.label(RichText::new(n.display_title()).strong());
            let worker = s
                .current
                .session
                .and_then(|id| input.sessions.iter().find(|s| s.id == id));
            let (name, c) = run_status(r, n, worker);
            theme::badge(ui, name, c);
            if n.kind == Kind::Branch
                && let Some(source) = r.graph.condition_source(n.id)
            {
                note(
                    ui,
                    format!(
                        "{} · {}",
                        source.display_title(),
                        n.options.condition.summary(source)
                    ),
                );
                if s.phase == Phase::Passed {
                    let names = r
                        .graph
                        .edges
                        .iter()
                        .filter(|e| e.from == id && e.no == s.failure_path)
                        .filter_map(|e| r.graph.node(e.to))
                        .map(|node| node.display_title().into_owned())
                        .collect::<Vec<_>>()
                        .join(", ");
                    ui.colored_label(
                        if s.failure_path {
                            theme::red()
                        } else {
                            theme::live()
                        },
                        format!("{} → {names}", if s.failure_path { "No" } else { "Yes" }),
                    );
                }
            }
            if n.kind == Kind::Agent {
                note(
                    ui,
                    format!(
                        "{} · {}",
                        n.preset.as_deref().unwrap_or(n.provider.label()),
                        n.options.mode.label()
                    ),
                );
            }
            if n.one_shot() {
                if n.options.strict {
                    ui.colored_label(theme::wait(), "Direct API · separately billed");
                } else {
                    note(ui, "Restricted local CLI");
                }
                if n.reads_tree() {
                    if !n.options.write.is_empty() {
                        ui.colored_label(
                            theme::orange(),
                            format!("Read & write · {}", n.options.write),
                        );
                    }
                    if !n.options.read.is_empty() {
                        note(ui, format!("Read only · {}", n.options.read));
                    }
                    if s.phase == Phase::Ready {
                        note(
                            ui,
                            "Selected files are sent to the provider. Check your paths for sensitive data.",
                        );
                    }
                }
                if !n.options.inputs.is_empty() {
                    ui.collapsing("Selected inputs", |ui| {
                        for (&from, fields) in &n.options.inputs {
                            ui.label(format!(
                                "{} · {}",
                                r.graph.node(from).unwrap().title,
                                if fields.is_empty() {
                                    "All".into()
                                } else {
                                    fields.join(", ")
                                }
                            ));
                        }
                    });
                }
            }
            if let Some(model) = worker
                .and_then(|s| s.model_options.as_ref())
                .and_then(|m| m.model.as_deref())
            {
                note(ui, model);
            }
            if !n.text.is_empty() && n.kind != Kind::Notify && n.display_title() != n.text {
                ui.label(&n.text);
            }
            if !dry && n.kind != Kind::Start {
                let upstream: Vec<_> = r
                    .graph
                    .ancestors(id)
                    .into_iter()
                    .filter(|from| {
                        let step = &r.steps[from];
                        step.current.session.is_some() || !step.current.result.is_empty()
                    })
                    .collect();
                if !upstream.is_empty() {
                    ui.collapsing(format!("Upstream results ({})", upstream.len()), |ui| {
                        for from in upstream {
                            let attempt = &r.steps[&from].current;
                            ui.label(
                                RichText::new(r.graph.node(from).unwrap().display_title()).strong(),
                            );
                            if let Some(session) = attempt
                                .session
                                .and_then(|sid| input.sessions.iter().find(|s| s.id == sid))
                            {
                                if let Some(w) = &session.worktree {
                                    ui.monospace(&w.branch);
                                }
                                if ui.small_button("Open session").clicked() {
                                    self.event = Some(Event::Navigate(Action::Session(session.id)));
                                }
                            }
                            if !attempt.result.is_empty() {
                                note(ui, &attempt.result);
                            }
                        }
                    });
                }
            }
            if let Some(session) = worker {
                if let Some(w) = &session.worktree {
                    ui.monospace(&w.branch)
                        .on_hover_text(w.path.display().to_string());
                }
                if ui
                    .add_enabled(
                        !input.sample,
                        egui::Button::new(format!("Open session · {}", session.status.label())),
                    )
                    .clicked()
                {
                    self.event = Some(Event::Navigate(Action::Session(session.id)));
                }
            }
            if s.current.job.is_some()
                && let Some(p) = self.project
                && ui.button("View merge queue").clicked()
            {
                self.event = Some(Event::Navigate(Action::MergeQueue(p)));
            }
            if s.current.duration_ms > 0 {
                let tokens = s
                    .current
                    .tokens
                    .map(|t| format!("  ·  {t} tokens"))
                    .unwrap_or_default();
                note(
                    ui,
                    format!("{:.1} s{tokens}", s.current.duration_ms as f32 / 1000.),
                );
            }
            if !s.current.changed.is_empty() {
                label(ui, "Applied edits");
                for path in &s.current.changed {
                    ui.monospace(path);
                }
            }
            if !s.current.result.is_empty() && (n.kind != Kind::Branch || s.phase != Phase::Passed)
            {
                if n.kind == Kind::Agent {
                    label(ui, "Handoff");
                }
                if n.kind == Kind::Compare && !s.current.candidates.is_empty() {
                    for (i, from) in [n.source, n.options.other]
                        .into_iter()
                        .flatten()
                        .enumerate()
                    {
                        if let Some(candidate) = s.current.candidates.get(&from) {
                            ui.separator();
                            let accent = if i == 0 {
                                theme::accent()
                            } else {
                                theme::violet()
                            };
                            theme::badge(ui, if i == 0 { "A" } else { "B" }, accent);
                            ui.label(
                                RichText::new(r.graph.node(from).unwrap().display_title()).strong(),
                            );
                            if s.current.winner == Some(from) {
                                ui.colored_label(theme::live(), "Selected");
                            }
                            ui.monospace(&candidate.summary);
                            if !candidate.notes.is_empty() {
                                ui.push_id(from, |ui| {
                                    ui.collapsing("Agent handoffs", |ui| {
                                        ui.label(&candidate.notes);
                                    });
                                });
                            }
                        }
                    }
                } else if n.one_shot()
                    && !n.options.fields.is_empty()
                    && let Ok(serde_json::Value::Object(values)) =
                        serde_json::from_str(&s.current.result)
                {
                    for (field, value) in values {
                        ui.colored_label(theme::violet(), field);
                        if let Some(items) = value.as_array() {
                            for item in items {
                                ui.label(format!("• {}", item.as_str().unwrap_or("")));
                            }
                        } else {
                            ui.label(
                                value
                                    .as_str()
                                    .map_or_else(|| value.to_string(), str::to_owned),
                            );
                        }
                    }
                } else {
                    ui.label(&s.current.result);
                }
                if ui.small_button("Copy result").clicked() {
                    ui.ctx().copy_text(s.current.result.clone());
                }
            }
            for (i, a) in s.previous.iter().enumerate() {
                ui.collapsing(format!("Attempt {}", i + 1), |ui| {
                    ui.label(&a.result);
                    if let Some(session) = a.session
                        && ui.button("Open session").clicked()
                    {
                        self.event = Some(Event::Navigate(Action::Session(session)));
                    }
                });
            }
            if r.active() && (!input.sample || dry) {
                if r.retryable(id) {
                    if ui.button("Retry step").clicked() {
                        if dry {
                            self.simulation = Some(Op::Retry(id));
                        } else {
                            self.update(Op::Retry(id));
                        }
                    }
                } else if s.phase == Phase::Starting {
                    note(
                        ui,
                        "Outcome unknown after interruption. Check for ongoing work before recording a failure.",
                    );
                    if ui.button("Confirm unsuccessful").clicked() {
                        self.update(Op::Decide {
                            node: id,
                            pass: false,
                            result: "Interrupted".into(),
                        });
                    }
                } else if n.kind == Kind::Compare
                    && ((dry && s.phase == Phase::Ready)
                        || (s.phase == Phase::Running && !s.current.result.is_empty()))
                {
                    label(ui, "Choose a workspace");
                    for winner in [n.source, n.options.other].into_iter().flatten() {
                        if ui
                            .button(format!(
                                "Use {}",
                                r.resolved(winner)
                                    .ok()
                                    .and_then(|id| r.graph.node(id))
                                    .unwrap_or_else(|| r.graph.node(winner).unwrap())
                                    .display_title()
                            ))
                            .clicked()
                        {
                            let op = Op::Choose { node: id, winner };
                            if dry {
                                self.simulation = Some(op);
                            } else {
                                self.update(op);
                            }
                        }
                    }
                    note(
                        ui,
                        "Both branches are kept. The next step uses the selected branch.",
                    );
                } else if (n.kind == Kind::Approval && s.phase == Phase::Ready)
                    || (s.phase == Phase::Running
                        && (dry || (n.kind == Kind::Agent && !n.one_shot())))
                {
                    if !dry {
                        label(ui, "Handoff");
                        ui.add(
                            egui::TextEdit::multiline(&mut self.notes)
                                .desired_rows(3)
                                .hint_text("Outcome for downstream agents"),
                        );
                    }
                    let (yes, no) = if n.kind == Kind::Approval {
                        ("Approve", "Reject")
                    } else if dry {
                        ("Pass now", "Simulate failure")
                    } else {
                        ("Mark passed", "Mark failed")
                    };
                    ui.horizontal_wrapped(|ui| {
                        for (pass, title) in [(true, yes), (false, no)] {
                            if ui
                                .button(RichText::new(title).color(if pass {
                                    theme::live()
                                } else {
                                    theme::red()
                                }))
                                .clicked()
                            {
                                let op = Op::Decide {
                                    node: id,
                                    pass,
                                    result: self.notes.clone(),
                                };
                                if dry {
                                    self.simulation = Some(op);
                                } else {
                                    self.update(op);
                                }
                            }
                        }
                    });
                } else if !dry && s.phase == Phase::Ready {
                    let mut cmd = None;
                    if matches!(
                        n.kind,
                        Kind::Command | Kind::Merge | Kind::Checkpoint | Kind::Worktree
                    ) || n.reads_tree()
                    {
                        if let Some(source) = n.source.and_then(|id| r.graph.node(id)) {
                            note(ui, format!("Worktree · {}", source.display_title()));
                            if let Some(worktree) = r.steps
                                [&r.resolved(source.id).unwrap_or(source.id)]
                                .current
                                .session
                                .and_then(|id| input.sessions.iter().find(|s| s.id == id))
                                .and_then(|s| s.worktree.as_ref())
                            {
                                ui.monospace(&worktree.branch);
                            }
                        } else if n.kind == Kind::Worktree {
                            note(
                                ui,
                                if n.options.base.is_empty() {
                                    "Start from project base".into()
                                } else {
                                    format!("Base · {}", n.options.base)
                                },
                            );
                        } else if let Some(p) =
                            input.projects.iter().find(|p| Some(p.id) == self.project)
                        {
                            note(ui, format!("Project checkout · {}", p.repository.display()));
                        }
                    }
                    let title = match n.kind {
                        Kind::Command => {
                            cmd = input
                                .projects
                                .iter()
                                .find(|p| Some(p.id) == self.project)
                                .and_then(|p| p.commands.iter().find(|c| Some(c.id) == n.command))
                                .map(|c| c.command.clone());
                            ui.monospace(cmd.as_deref().unwrap_or("Saved command missing"));
                            "Run command"
                        }
                        Kind::Merge => {
                            note(
                                ui,
                                "Submits committed work for landing and any configured deployment.",
                            );
                            if let Some(from) = n.source
                                && let Ok(Some(head)) = r.reviewed_commit(from)
                            {
                                ui.monospace(format!("Reviewed · {}", short(head, 12)));
                            }
                            "Enqueue merge"
                        }
                        Kind::Worktree => {
                            if n.source.is_some() {
                                "Fork committed tip"
                            } else {
                                "Create worktree"
                            }
                        }
                        Kind::Checkpoint => {
                            note(
                                ui,
                                "Stages and commits all changes in this tree with the step name as the message.",
                            );
                            "Stage all & commit"
                        }
                        Kind::Compare => "Compare worktrees",
                        Kind::Agent if n.options.mode == Mode::Scoped => "Run & apply scoped edits",
                        Kind::Agent if n.one_shot() => "Run once",
                        _ => "Launch agent",
                    };
                    if s.queued {
                        if ui.button("Leave queue").clicked() {
                            self.update(Op::Queue {
                                node: id,
                                enabled: false,
                            });
                        }
                    } else if let Some(other) = r.blocker(n) {
                        ui.colored_label(theme::wait(), format!("Reserved by {}", other.title));
                        if n.reads_tree() && n.options.conflict != Conflict::Deny {
                            let action = if n.options.conflict == Conflict::Ask {
                                "Allow launch when free"
                            } else {
                                "Queue for this worktree"
                            };
                            note(ui, "Starts automatically when the conflicting step ends.");
                            let queue = Op::Queue {
                                node: id,
                                enabled: true,
                            };
                            if n.options.conflict == Conflict::Ask {
                                ui.menu_button("Resolve conflict…", |ui| {
                                    if ui.button(action).clicked() {
                                        self.update(queue);
                                        ui.close();
                                    }
                                    if ui.button("Leave unqueued").clicked() {
                                        ui.close();
                                    }
                                });
                            } else if ui.button(action).clicked() {
                                self.update(queue);
                            }
                        } else {
                            note(
                                ui,
                                "Wait for this step or use a separate branch in your workflow.",
                            );
                        }
                    } else if ui
                        .add_enabled(
                            n.kind != Kind::Command || cmd.is_some(),
                            theme::primary(title),
                        )
                        .clicked()
                    {
                        self.update(Op::Launch {
                            node: id,
                            command: cmd,
                        });
                    }
                }
            }
        }
        ui.separator();
        if self.detail_page {
            return;
        }
        label(ui, "All steps");
        for n in &r.graph.nodes {
            let worker = r.steps[&n.id]
                .current
                .session
                .and_then(|id| input.sessions.iter().find(|s| s.id == id));
            let (name, c) = run_status(r, n, worker);
            ui.horizontal(|ui| {
                theme::dot(ui, c);
                if ui
                    .selectable_label(focus == Some(n.id), short(&n.display_title(), 15))
                    .clicked()
                {
                    self.doc.selected = [n.id].into();
                    self.notes.clear();
                }
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    ui.label(RichText::new(name).font(theme::mono(11.)).color(c));
                });
            });
        }
    }
}
